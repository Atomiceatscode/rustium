//! Making connections and using them again. A host with HTTP/2 gets one that
//! everybody shares; with HTTP/1.1 each request has one for itself.

use crate::h2::{Session, Wire};
use crate::{is_timeout, lock, Connection, Error, Origin, Stream, BLOCKED_PORTS, CONNECT_TIMEOUT, READ_TIMEOUT};
use rustls::pki_types::ServerName;
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Unused connections of a host, and how long they stay.
const MAX_IDLE: usize = 6;
const IDLE: Duration = Duration::from_secs(60);
const SHARED_IDLE: Duration = Duration::from_secs(300);
/// When the next address of a host gets its chance (RFC 8305).
const HEAD_START: Duration = Duration::from_millis(250);

pub enum Lane {
    Shared(Arc<Session>),
    /// The flag says whether it was used before.
    Own(Connection, bool),
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Speaks {
    #[default]
    Unknown,
    Http1,
    Http2,
}

/// What we have for one host.
#[derive(Default)]
struct Slot {
    idle: Vec<(Connection, Instant)>,
    shared: Option<Arc<Session>>,
    speaks: Speaks,
    /// The server does not want HTTP/2 after all.
    only_http1: bool,
    connecting: usize,
    /// The attempts that failed, and why the last one did.
    failures: u64,
    failure: Option<Error>,
}

pub struct Pool {
    /// With and without HTTP/2.
    tls: Arc<rustls::ClientConfig>,
    tls1: Arc<rustls::ClientConfig>,
    slots: Mutex<HashMap<Origin, Slot>>,
    /// A connection is there, or could not be made.
    settled: Condvar,
    /// Tests speak HTTP/2 without encryption.
    #[cfg(test)]
    pub plain_h2: bool,
}

impl Pool {
    /// The settings have to be those for HTTP/1.1.
    pub fn new(tls1: rustls::ClientConfig) -> Self {
        let mut tls = tls1.clone();
        tls.alpn_protocols.insert(0, b"h2".to_vec());
        Pool {
            tls: Arc::new(tls),
            tls1: Arc::new(tls1),
            slots: Mutex::default(),
            settled: Condvar::new(),
            #[cfg(test)]
            plain_h2: false,
        }
    }

    /// A connection for one request.
    pub fn lane(&self, origin: &Origin) -> Result<Lane, Error> {
        let mut slots = lock(&self.slots);
        let mut failures = None;
        let http1 = loop {
            let slot = slots.entry(origin.clone()).or_default();
            if let Some(s) = &slot.shared {
                if s.is_open() {
                    return Ok(Lane::Shared(s.clone()));
                }
                slot.shared = None;
            }
            while let Some((mut c, until)) = slot.idle.pop() {
                if until > Instant::now() && is_alive(&mut c) {
                    return Ok(Lane::Own(c, true));
                }
            }
            #[cfg(test)]
            let secure = origin.0 || self.plain_h2;
            #[cfg(not(test))]
            let secure = origin.0;
            let http1 = !secure || slot.only_http1;
            if http1 || slot.speaks == Speaks::Http1 || slot.connecting == 0 {
                slot.connecting += 1;
                break http1;
            }
            // Someone connects already, and we may be able to share. If that
            // fails, it would fail for us, too.
            let before = *failures.get_or_insert(slot.failures);
            if slot.failures != before {
                return Err(slot.failure.as_ref().map_or(Error::BadUrl, copy));
            }
            slots = self.settled.wait(slots).unwrap_or_else(|e| e.into_inner());
        };
        drop(slots);
        let result = self.connect(origin, http1);
        let mut slots = lock(&self.slots);
        let slot = slots.entry(origin.clone()).or_default();
        slot.connecting -= 1;
        match &result {
            Ok(Lane::Shared(s)) => {
                slot.speaks = Speaks::Http2;
                slot.shared = Some(s.clone());
            }
            Ok(Lane::Own(..)) => slot.speaks = Speaks::Http1,
            Err(e) => {
                slot.failures += 1;
                slot.failure = Some(copy(e));
            }
        }
        // A good time to say goodbye to those who are not needed any more.
        for s in slots.values_mut() {
            if s.shared.as_ref().is_some_and(|s| s.idle().is_some_and(|i| i > SHARED_IDLE)) {
                s.shared.take().iter().for_each(|s| s.close());
            }
            s.idle.retain(|c| c.1 > Instant::now());
        }
        drop(slots);
        self.settled.notify_all();
        result
    }

    /// Keeps a connection for the next request. The server may tell how long
    /// it does the same.
    pub fn give_back(&self, origin: &Origin, c: Connection, limit: Option<Duration>) {
        // Closing takes time, too, so stop a little earlier.
        let time = limit.map_or(IDLE, |l| l.saturating_sub(Duration::from_millis(500)).min(IDLE));
        let mut slots = lock(&self.slots);
        let slot = slots.entry(origin.clone()).or_default();
        if slot.idle.len() < MAX_IDLE && !time.is_zero() {
            slot.idle.push((c, Instant::now() + time));
        }
    }

    pub fn only_http1(&self, origin: &Origin) {
        let mut slots = lock(&self.slots);
        let slot = slots.entry(origin.clone()).or_default();
        (slot.only_http1, slot.speaks, slot.shared) = (true, Speaks::Http1, None);
    }

    /// A new connection for HTTP/1.1, such as WebSockets need.
    pub fn connect_http1(&self, origin: &Origin) -> Result<Connection, Error> {
        match self.connect(origin, true)? {
            Lane::Own(c, _) => Ok(c),
            Lane::Shared(_) => Err(Error::Protocol("the server only speaks HTTP/2")),
        }
    }

    fn connect(&self, origin: &Origin, http1: bool) -> Result<Lane, Error> {
        let (secure, host, port) = origin;
        if BLOCKED_PORTS.binary_search(port).is_ok() {
            return Err(Error::BlockedPort(*port));
        }
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        // Names under localhost never leave this machine (RFC 6761).
        let bare = if bare.to_ascii_lowercase().ends_with(".localhost") { "localhost" } else { bare };
        let began = Instant::now();
        crate::mark(|m| m.connect = Some((began, began)));
        let mapped = crate::mapped(bare);
        let bare_or = mapped.as_deref().unwrap_or(bare);
        let mut tcp = dial((bare_or, *port).to_socket_addrs()?.collect())?;
        tcp.set_read_timeout(Some(CONNECT_TIMEOUT))?;
        tcp.set_write_timeout(Some(READ_TIMEOUT))?;
        tcp.set_nodelay(true)?;
        let stream = if *secure {
            crate::mark(|m| m.secure = Some(Instant::now()));
            let name = ServerName::try_from(bare.to_string()).map_err(|_| Error::BadUrl)?;
            let config = if http1 { &self.tls1 } else { &self.tls };
            let mut c = rustls::ClientConnection::new(config.clone(), name).map_err(Error::Tls)?;
            while c.is_handshaking() {
                c.complete_io(&mut tcp)?;
            }
            crate::mark(|m| m.connect = Some((began, Instant::now())));
            if c.alpn_protocol() == Some(b"h2") {
                return Ok(Lane::Shared(Session::start(tcp, Wire::Tls(Box::new(c)))?));
            }
            Stream::Tls(Box::new(rustls::StreamOwned::new(c, tcp)))
        } else {
            #[cfg(test)]
            if !http1 {
                return Ok(Lane::Shared(Session::start(tcp, Wire::Plain)?));
            }
            Stream::Plain(tcp)
        };
        Ok(Lane::Own(Connection(BufReader::with_capacity(32 * 1024, stream)), false))
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        // Otherwise their threads would wait forever.
        lock(&self.slots).values().filter_map(|s| s.shared.as_ref()).for_each(|s| s.close());
    }
}

/// Whether the other side has neither closed a connection nor sent something
/// that nobody asked for.
fn is_alive(c: &mut Connection) -> bool {
    let quiet = |c: &mut Connection| {
        c.0.get_ref().tcp().set_nonblocking(true)?;
        let r = c.0.fill_buf().map(|_| ());
        c.0.get_ref().tcp().set_nonblocking(false)?;
        r
    };
    matches!(quiet(c), Err(e) if is_timeout(&e))
}

/// Errors cannot be cloned, but those of connections are simple.
fn copy(e: &Error) -> Error {
    match e {
        Error::Io(e) => Error::Io(io::Error::new(e.kind(), e.to_string())),
        Error::Tls(e) => Error::Tls(e.clone()),
        Error::Protocol(m) => Error::Protocol(m),
        Error::BlockedPort(p) => Error::BlockedPort(*p),
        _ => Error::BadUrl,
    }
}

/// Connects to the first address that answers. Each one gets a head start.
fn dial(addresses: Vec<SocketAddr>) -> io::Result<TcpStream> {
    if let [one] = addresses[..] {
        return TcpStream::connect_timeout(&one, CONNECT_TIMEOUT);
    }
    // Take turns between both kinds, as often only one of them works.
    let first_kind = addresses.first().is_some_and(SocketAddr::is_ipv6);
    let (a, b): (Vec<_>, Vec<_>) = addresses.into_iter().partition(|a| a.is_ipv6() == first_kind);
    let longest = a.len().max(b.len());
    let mut queue = (0..longest).flat_map(|i| [a.get(i), b.get(i)]).flatten().copied().take(8);
    let (tx, rx) = channel();
    let mut running = 0;
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no addresses found for the server");
    loop {
        let next = queue.next();
        let more = next.is_some();
        if let Some(address) = next {
            let tx = tx.clone();
            std::thread::Builder::new().name("connect".into()).stack_size(128 * 1024).spawn(move || {
                let _ = tx.send(TcpStream::connect_timeout(&address, CONNECT_TIMEOUT));
            })?;
            running += 1;
        }
        if running == 0 {
            return Err(last);
        }
        match rx.recv_timeout(if more { HEAD_START } else { CONNECT_TIMEOUT * 2 }) {
            Ok(Ok(s)) => return Ok(s),
            Ok(Err(e)) => {
                running -= 1;
                last = e;
            }
            Err(RecvTimeoutError::Timeout) if more => {}
            Err(_) => return Err(last),
        }
    }
}
