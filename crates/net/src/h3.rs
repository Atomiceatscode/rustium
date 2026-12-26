//! HTTP/3 connections (RFC 9114). `quinn_proto` knows what QUIC packets have
//! to be sent when; this file gives it a socket and the time, and speaks HTTP
//! on its streams. A connection has a thread that reads from the network and
//! one that looks at the clock. Whoever changes something also sends what is
//! to be sent. A connection can carry a WebTransport session (`sessions.rs`).

use crate::h2::{response, timeout, Again, Failure};
use crate::parts::Passer;
use crate::sessions::Session;
use crate::{Error, Headers, HEAD_TIMEOUT, MAX_BODY, MAX_HEAD, READ_TIMEOUT};
use bytes::{Bytes, BytesMut};
use quinn_proto::crypto::rustls::QuicClientConfig;
use quinn_proto::{ClientConfig, Connection, ConnectionError, ConnectionHandle, DatagramEvent, Dir, Endpoint, EndpointConfig, Event, ReadError, StreamEvent, StreamId, TransportConfig, VarInt};
use quinn_udp::{RecvMeta, UdpSocketState};
use std::collections::HashMap;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Bytes that the server may send ahead on a stream, and on all together.
const STREAM_WINDOW: u32 = 6 << 20;
const WINDOW: u32 = 16 << 20;
const SEND_WINDOW: u64 = 8 << 20;
/// How much of a response is taken from the connection before somebody wants it.
const AHEAD: usize = 8 << 20;
const IDLE: Duration = Duration::from_secs(30);

const DATA: u64 = 0;
const HEADERS: u64 = 1;
const PUSH: u64 = 3;
const SETTINGS: u64 = 4;
const PUSH_PROMISE: u64 = 5;
const GOAWAY: u64 = 7;
/// A stream of a WebTransport session, in place of a request.
pub(crate) const CARRIED: u64 = 0x41;

const NO_ERROR: u32 = 0x100;
const STREAM_CREATION_ERROR: u32 = 0x103;
const CLOSED_CRITICAL_STREAM: u32 = 0x104;
const FRAME_UNEXPECTED: u32 = 0x105;
const FRAME_ERROR: u32 = 0x106;
const SETTINGS_ERROR: u32 = 0x109;
const MISSING_SETTINGS: u32 = 0x10a;
const REQUEST_REJECTED: u32 = 0x10b;
const REQUEST_CANCELLED: u32 = 0x10c;
const MESSAGE_ERROR: u32 = 0x10e;
const VERSION_FALLBACK: u32 = 0x110;
const DECOMPRESSION_FAILED: u32 = 0x200;

/// A violation of the protocol that ends the connection.
pub(crate) type Fatal = (u32, &'static str);

pub(crate) fn put_number(out: &mut Vec<u8>, n: u64) {
    match n {
        0..=0x3f => out.push(n as u8),
        0x40..=0x3fff => out.extend_from_slice(&(n as u16 | 1 << 14).to_be_bytes()),
        0x4000..=0x3fff_ffff => out.extend_from_slice(&(n as u32 | 2 << 30).to_be_bytes()),
        _ => out.extend_from_slice(&(n | 3 << 62).to_be_bytes()),
    }
}
/// Reads a number if all of it is there.
pub(crate) fn take_number(b: &mut &[u8]) -> Option<u64> {
    let first = *b.first()?;
    let (number, rest) = b.split_at_checked(1 << (first >> 6))?;
    *b = rest;
    Some(number.iter().fold(0, |n, x| n << 8 | *x as u64) & (u64::MAX >> (66 - number.len() * 8)))
}
pub(crate) fn frame(kind: u64, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 16);
    put_number(&mut out, kind);
    put_number(&mut out, body.len() as u64);
    out.extend_from_slice(body);
    out
}

/// Splits what a stream brings into frames. Data is passed on as it comes.
#[derive(Default)]
pub(crate) struct Frames {
    pub buffer: Vec<u8>,
    /// What is still missing of the data that has begun.
    data: u64,
}
impl Frames {
    pub fn next(&mut self) -> Result<Option<(u64, Vec<u8>)>, Fatal> {
        if self.data == 0 {
            let mut b = &self.buffer[..];
            let (Some(kind), Some(size)) = (take_number(&mut b), take_number(&mut b)) else { return Ok(None) };
            if kind != DATA {
                if size > MAX_HEAD {
                    return Err((FRAME_ERROR, "a frame that is too large"));
                }
                let Some(body) = b.get(..size as usize).map(<[u8]>::to_vec) else { return Ok(None) };
                let used = self.buffer.len() - b.len() + size as usize;
                self.buffer.drain(..used);
                return Ok(Some((kind, body)));
            }
            let used = self.buffer.len() - b.len();
            self.buffer.drain(..used);
            self.data = size;
            if size == 0 {
                return Ok(Some((DATA, Vec::new())));
            }
        }
        if self.buffer.is_empty() {
            return Ok(None);
        }
        let n = self.data.min(self.buffer.len() as u64) as usize;
        let rest = self.buffer.split_off(n);
        self.data -= n as u64;
        Ok(Some((DATA, std::mem::replace(&mut self.buffer, rest))))
    }
    /// Whether nothing is missing.
    pub fn is_whole(&self) -> bool {
        self.data == 0 && self.buffer.is_empty()
    }
}

/// How a stream ends that comes from the other side.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum End {
    Whole,
    Reset(u64),
}
/// Takes up to so many bytes that have come on a stream.
pub(crate) fn take(conn: &mut Connection, id: StreamId, most: usize) -> (Vec<u8>, Option<End>) {
    let (mut out, mut end) = (Vec::new(), None);
    let mut s = conn.recv_stream(id);
    let Ok(mut all) = s.read(true) else { return (out, None) };
    while out.len() < most {
        match all.next(most - out.len()) {
            Ok(Some(c)) => out.extend_from_slice(&c.bytes),
            Ok(None) => {
                end = Some(End::Whole);
                break;
            }
            Err(ReadError::Blocked) => break,
            Err(ReadError::Reset(code)) => {
                end = Some(End::Reset(code.into_inner()));
                break;
            }
        }
    }
    // Whatever that wants to have sent goes out with the rest.
    let _ = all.finalize();
    (out, end)
}

/// What a stream is for.
enum Role {
    /// The other side has not said it yet.
    Unknown(Vec<u8>),
    Control(Frames),
    /// Of no interest.
    Ignored,
    Request,
    Session,
    Carried,
}

/// One request and its response.
struct Exchange {
    frames: Frames,
    status: u16,
    headers: Headers,
    body: Vec<u8>,
    passed: u64,
    length: Option<u64>,
    is_head: bool,
    done: bool,
    failed: Option<(u32, &'static str, Again)>,
    heard: Instant,
}

/// What the server has said that it can do.
#[derive(Clone, Copy, Default)]
pub(crate) struct Peer {
    pub connects: bool,
    pub datagrams: bool,
    pub transports: bool,
}

pub(crate) struct Inner {
    endpoint: Endpoint,
    pub conn: Connection,
    id: ConnectionHandle,
    roles: HashMap<StreamId, Role>,
    requests: HashMap<StreamId, Exchange>,
    pub session: Option<Session>,
    peer: Option<Peer>,
    connected: bool,
    leaving: bool,
    end: Option<(io::ErrorKind, String)>,
    /// When the thread with the clock looks again.
    planned: Option<Instant>,
    used: Instant,
    /// When a connection is closed that has nothing left to do.
    pub quits: Option<Instant>,
    buffer: Vec<u8>,
}

pub struct Link {
    inner: Mutex<Inner>,
    udp: UdpSocket,
    wire: UdpSocketState,
    /// Something happened that a request may wait for.
    changed: Condvar,
    /// The clock is needed earlier than planned.
    sooner: Condvar,
}

impl Inner {
    fn finish(&mut self, kind: io::ErrorKind, why: String) {
        if self.end.is_none() {
            if let Some(s) = &mut self.session {
                s.lost(&why);
            }
            self.end = Some((kind, why));
        }
        self.leaving = true;
    }
    /// Ends the connection because of something that the server did.
    fn quit(&mut self, (code, why): Fatal) {
        self.conn.close(Instant::now(), VarInt::from_u32(code), Bytes::from_static(why.as_bytes()));
        self.finish(if code == NO_ERROR { io::ErrorKind::ConnectionAborted } else { io::ErrorKind::InvalidData }, format!("invalid response: {why}"));
    }
    fn write(&mut self, id: StreamId, b: &[u8]) -> usize {
        self.conn.send_stream(id).write(b).unwrap_or(0)
    }

    fn event(&mut self, e: Event) -> Result<(), Fatal> {
        match e {
            Event::Connected => {
                self.connected = true;
                let mut settings = Vec::new();
                let mut all = vec![(6, MAX_HEAD)];
                if self.session.is_some() {
                    // Datagrams, and WebTransport by the names of several drafts.
                    all.extend([(0x33, 1), (0xffd277, 1), (0x2b60_3742, 1), (0xc671_706a, 1)]);
                }
                for (k, v) in all {
                    put_number(&mut settings, k);
                    put_number(&mut settings, v);
                }
                let id = self.conn.streams().open(Dir::Uni).ok_or((STREAM_CREATION_ERROR, "no control stream allowed"))?;
                let _ = self.conn.send_stream(id).set_priority(i32::MAX);
                self.write(id, &[vec![0], frame(SETTINGS, &settings)].concat());
            }
            Event::ConnectionLost { reason } => {
                let kind = match &reason {
                    ConnectionError::TimedOut => io::ErrorKind::TimedOut,
                    ConnectionError::TransportError(_) => io::ErrorKind::InvalidData,
                    _ => io::ErrorKind::ConnectionReset,
                };
                self.finish(kind, reason.to_string());
            }
            Event::Stream(StreamEvent::Opened { dir }) => {
                while let Some(id) = self.conn.streams().accept(dir) {
                    self.roles.insert(id, Role::Unknown(Vec::new()));
                    self.read(id)?;
                }
            }
            Event::Stream(StreamEvent::Readable { id }) => self.read(id)?,
            Event::Stream(e) => {
                if let Some(s) = &mut self.session {
                    if s.event(&mut self.conn, &e) {
                        self.quits = Some(Instant::now());
                    }
                }
            }
            Event::DatagramReceived | Event::DatagramsUnblocked => {
                if let Some(s) = &mut self.session {
                    s.datagrams(&mut self.conn);
                } else {
                    while self.conn.datagrams().recv().is_some() {}
                }
            }
            Event::HandshakeDataReady => {}
        }
        Ok(())
    }

    fn read(&mut self, id: StreamId) -> Result<(), Fatal> {
        match self.roles.get_mut(&id) {
            // One that the page has opened.
            None => {
                if let Some(s) = &mut self.session {
                    s.read(&mut self.conn, id);
                }
            }
            Some(Role::Ignored) => {
                let (_, end) = take(&mut self.conn, id, usize::MAX);
                if end.is_some() {
                    self.roles.remove(&id);
                }
            }
            Some(Role::Request) => self.read_request(id),
            Some(Role::Session) => {
                let Some(s) = &mut self.session else { return Ok(()) };
                if s.read_session(&mut self.conn)? {
                    self.quits = Some(Instant::now() + Duration::from_millis(500));
                }
            }
            Some(Role::Carried) => {
                if let Some(s) = &mut self.session {
                    s.read(&mut self.conn, id);
                }
            }
            Some(Role::Control(frames)) => {
                let (b, end) = take(&mut self.conn, id, usize::MAX);
                frames.buffer.extend_from_slice(&b);
                let mut all = Vec::new();
                while let Some(f) = frames.next()? {
                    all.push(f);
                }
                for (kind, body) in all {
                    self.control(kind, &body)?;
                }
                if end.is_some() {
                    return Err((CLOSED_CRITICAL_STREAM, "the control stream was closed"));
                }
            }
            Some(Role::Unknown(begun)) => {
                // Not more than that says what it is.
                let (mut b, mut end) = (Vec::new(), None);
                while end.is_none() {
                    let (more, e) = take(&mut self.conn, id, 1);
                    if more.is_empty() && e.is_none() {
                        break;
                    }
                    b.extend(more);
                    end = e;
                    if Self::kind(&[&begun[..], &b].concat(), id.dir()).is_some() {
                        break;
                    }
                }
                begun.extend_from_slice(&b);
                let Some((kind, session)) = Self::kind(begun, id.dir()) else {
                    if end.is_some() {
                        self.roles.remove(&id);
                    }
                    return Ok(());
                };
                let role = match (id.dir(), kind) {
                    (Dir::Uni, 0) => Role::Control(Frames::default()),
                    (Dir::Uni, 1) => return Err((STREAM_CREATION_ERROR, "a push that nobody allowed")),
                    (Dir::Uni, 2 | 3) => Role::Ignored,
                    (Dir::Uni, 0x54) | (Dir::Bi, CARRIED) => {
                        let known = self.session.as_mut().is_some_and(|s| s.arrive(session, id));
                        if !known {
                            // There is no such session, or not any more.
                            let _ = self.conn.recv_stream(id).stop(VarInt::from_u32(0x3994_bd84));
                            if id.dir() == Dir::Bi {
                                let _ = self.conn.send_stream(id).reset(VarInt::from_u32(0x3994_bd84));
                            }
                            self.roles.remove(&id);
                            return Ok(());
                        }
                        Role::Carried
                    }
                    (Dir::Bi, _) => return Err((STREAM_CREATION_ERROR, "a request of the server")),
                    _ => {
                        let _ = self.conn.recv_stream(id).stop(VarInt::from_u32(STREAM_CREATION_ERROR));
                        self.roles.remove(&id);
                        return Ok(());
                    }
                };
                self.roles.insert(id, role);
                return self.read(id);
            }
        }
        Ok(())
    }
    /// What the beginning of a stream says about it: its kind, and the session
    /// that it belongs to.
    fn kind(mut b: &[u8], dir: Dir) -> Option<(u64, u64)> {
        let kind = take_number(&mut b)?;
        let carried = kind == if dir == Dir::Uni { 0x54 } else { CARRIED };
        Some((kind, if carried { take_number(&mut b)? } else { 0 }))
    }

    fn control(&mut self, kind: u64, mut b: &[u8]) -> Result<(), Fatal> {
        match kind {
            SETTINGS if self.peer.is_some() => Err((FRAME_UNEXPECTED, "settings twice")),
            SETTINGS => {
                let mut p = Peer::default();
                while !b.is_empty() {
                    let (Some(k), Some(v)) = (take_number(&mut b), take_number(&mut b)) else { return Err((SETTINGS_ERROR, "bad settings")) };
                    match k {
                        // Those of HTTP/2 must not come back.
                        2..=5 => return Err((SETTINGS_ERROR, "a setting of HTTP/2")),
                        8 => p.connects = v == 1,
                        0x33 | 0xffd277 => p.datagrams |= v == 1,
                        0x2b60_3742 | 0xc671_706a | 0x14e9_cd29 => p.transports |= v > 0,
                        _ => {}
                    }
                }
                self.peer = Some(p);
                let Some(s) = &mut self.session else { return Ok(()) };
                if let Some(id) = s.begin(&mut self.conn, p) {
                    self.roles.insert(id, Role::Session);
                }
                Ok(())
            }
            _ if self.peer.is_none() => Err((MISSING_SETTINGS, "no settings")),
            GOAWAY => {
                self.leaving = true;
                let from = take_number(&mut b).ok_or((FRAME_ERROR, "a bad goodbye"))?;
                for (id, x) in &mut self.requests {
                    if u64::from(VarInt::from(*id)) >= from && !x.done && x.failed.is_none() {
                        x.failed = Some((REQUEST_REJECTED, "the server is leaving", Again::Always));
                    }
                }
                Ok(())
            }
            DATA | HEADERS | PUSH_PROMISE | PUSH => Err((FRAME_UNEXPECTED, "a frame that does not belong there")),
            _ => Ok(()),
        }
    }

    fn fail(&mut self, id: StreamId, code: u32, why: &'static str) {
        self.cancel(id, code);
        if let Some(x) = self.requests.get_mut(&id).filter(|x| !x.done && x.failed.is_none()) {
            x.failed = Some((code, why, Again::Never));
        }
    }
    /// Neither side of a stream is needed any more.
    fn cancel(&mut self, id: StreamId, code: u32) {
        let _ = self.conn.recv_stream(id).stop(VarInt::from_u32(code));
        let _ = self.conn.send_stream(id).reset(VarInt::from_u32(code));
        self.roles.remove(&id);
    }
    fn read_request(&mut self, id: StreamId) {
        let Some(x) = self.requests.get_mut(&id) else { return };
        let room = AHEAD.saturating_sub(x.body.len());
        let (b, end) = take(&mut self.conn, id, room);
        if b.is_empty() && end.is_none() {
            return;
        }
        x.heard = Instant::now();
        x.frames.buffer.extend_from_slice(&b);
        loop {
            let Some(x) = self.requests.get_mut(&id).filter(|x| x.failed.is_none()) else { return };
            let f = match x.frames.next() {
                Ok(Some(f)) => f,
                Ok(None) => break,
                Err((code, why)) => return self.fail(id, code, why),
            };
            match f {
                (DATA, _) if x.status == 0 => return self.fail(id, FRAME_UNEXPECTED, "a body without headers"),
                (DATA, b) => {
                    if x.passed + (x.body.len() + b.len()) as u64 > MAX_BODY {
                        return self.fail(id, REQUEST_CANCELLED, "body too large");
                    }
                    if x.body.is_empty() { x.body = b } else { x.body.extend_from_slice(&b) }
                }
                (HEADERS, b) => {
                    let (fields, cut) = match crate::qpack::decode(&b, MAX_HEAD as usize) {
                        Ok(f) => f,
                        Err(_) => return self.quit((DECOMPRESSION_FAILED, "bad header compression")),
                    };
                    if cut {
                        return self.fail(id, REQUEST_CANCELLED, "headers too long");
                    }
                    let trailers = x.status != 0;
                    let Some((status, headers)) = response(fields, trailers) else { return self.fail(id, MESSAGE_ERROR, "malformed headers") };
                    if trailers || (100..200).contains(&status) && status != 101 {
                        continue;
                    }
                    match headers.get("content-length").map(|l| l.split(',').next().unwrap_or("").trim().parse()) {
                        Some(Err(_)) => return self.fail(id, MESSAGE_ERROR, "bad length"),
                        l => x.length = l.and_then(Result::ok),
                    }
                    (x.status, x.headers) = (status, headers);
                }
                (SETTINGS | GOAWAY | PUSH | PUSH_PROMISE, _) => return self.quit((FRAME_UNEXPECTED, "a frame that does not belong there")),
                _ => {}
            }
        }
        let Some(x) = self.requests.get_mut(&id) else { return };
        match end {
            None => {}
            Some(End::Reset(code)) => {
                let again = match code as u32 {
                    REQUEST_REJECTED => Again::Always,
                    VERSION_FALLBACK => Again::Http1,
                    _ => Again::Never,
                };
                x.failed = Some((code as u32, "the server has stopped the response", again));
                self.roles.remove(&id);
            }
            Some(End::Whole) => {
                let empty = x.is_head || matches!(x.status, 204 | 304);
                let short = x.length.is_some_and(|l| l != x.passed + x.body.len() as u64 && !(empty && x.passed == 0 && x.body.is_empty()));
                if !x.frames.is_whole() || short || x.status == 0 {
                    return self.fail(id, MESSAGE_ERROR, "the body has another length than promised");
                }
                x.done = true;
                self.roles.remove(&id);
            }
        }
    }
}

/// How to reach a server.
pub(crate) struct Way<'a> {
    pub address: SocketAddr,
    pub name: &'a str,
    pub tls: rustls::ClientConfig,
    /// What it is for, if not for requests.
    pub session: Option<Session>,
}

impl Link {
    /// Begins to connect.
    pub(crate) fn start(way: Way) -> Result<Arc<Link>, Error> {
        let other = |e: &dyn std::fmt::Display| Error::Io(io::Error::other(e.to_string()));
        let any: SocketAddr = if way.address.is_ipv6() { ([0u16; 8], 0).into() } else { ([0u8; 4], 0).into() };
        let udp = UdpSocket::bind(any)?;
        let sock = socket2::SockRef::from(&udp);
        let _ = (sock.set_recv_buffer_size(4 << 20), sock.set_send_buffer_size(1 << 20));
        let wire = UdpSocketState::new((&udp).into())?;
        udp.set_nonblocking(false)?;
        let mut t = TransportConfig::default();
        let carries = way.session.as_ref().map(|s| s.expects);
        t.stream_receive_window(VarInt::from_u32(STREAM_WINDOW)).receive_window(VarInt::from_u32(WINDOW)).send_window(SEND_WINDOW);
        t.max_concurrent_bidi_streams(VarInt::from_u32(carries.map_or(0, |c| c.1)));
        t.max_concurrent_uni_streams(VarInt::from_u32(carries.map_or(8, |c| c.0 + 8)));
        t.max_idle_timeout(IDLE.try_into().ok());
        t.datagram_receive_buffer_size(carries.map(|_| 1 << 20)).datagram_send_buffer_size(1 << 18);
        if carries.is_some() {
            t.keep_alive_interval(Some(IDLE / 3));
        }
        let mut tls = way.tls;
        tls.alpn_protocols = vec![b"h3".to_vec()];
        let mut config = ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls).map_err(|e| other(&e))?));
        config.transport_config(Arc::new(t));
        let mut endpoint = Endpoint::new(Arc::new(EndpointConfig::default()), None, !wire.may_fragment(), None);
        let now = Instant::now();
        let (id, conn) = endpoint.connect(now, config, way.address, way.name).map_err(|e| other(&e))?;
        let inner = Inner {
            endpoint,
            conn,
            id,
            roles: HashMap::new(),
            requests: HashMap::new(),
            session: way.session,
            peer: None,
            connected: false,
            leaving: false,
            end: None,
            planned: None,
            used: now,
            quits: None,
            buffer: Vec::new(),
        };
        let me = Arc::new(Link { inner: Mutex::new(inner), udp, wire, changed: Condvar::new(), sooner: Condvar::new() });
        me.with(|_| ());
        let (reader, clock) = (me.clone(), me.clone());
        let thread = |name: &str| std::thread::Builder::new().name(name.into()).stack_size(1 << 20);
        thread("h3 clock").spawn(move || clock.watch())?;
        if let Err(e) = thread("h3 read").spawn(move || reader.listen()) {
            me.close();
            return Err(e.into());
        }
        Ok(me)
    }
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Does something with the connection, and then what follows from it.
    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut Inner) -> R) -> R {
        let mut g = self.lock();
        let r = f(&mut g);
        self.drive(&mut g);
        r
    }
    fn send(&self, to: SocketAddr, ecn: Option<quinn_proto::EcnCodepoint>, contents: &[u8], segment_size: Option<usize>) {
        let ecn = ecn.and_then(|e| quinn_udp::EcnCodepoint::from_bits(e as u8));
        // What is lost is sent again, whatever the reason was.
        let _ = self.wire.try_send((&self.udp).into(), &quinn_udp::Transmit { destination: to, ecn, contents, segment_size, src_ip: None });
    }
    fn drive(&self, g: &mut Inner) {
        let now = Instant::now();
        if g.quits.is_some_and(|q| q <= now) && g.end.is_none() {
            g.quits = None;
            g.quit((NO_ERROR, "done"));
        }
        if g.conn.poll_timeout().is_some_and(|t| t <= now) {
            g.conn.handle_timeout(now);
        }
        let mut buffer = std::mem::take(&mut g.buffer);
        loop {
            let mut more = false;
            while let Some(e) = g.conn.poll_endpoint_events() {
                if let Some(e) = g.endpoint.handle_event(g.id, e) {
                    g.conn.handle_event(e);
                    more = true;
                }
            }
            while let Some(e) = g.conn.poll() {
                more = true;
                if let Err(e) = g.event(e) {
                    g.quit(e);
                }
            }
            loop {
                buffer.clear();
                let Some(t) = g.conn.poll_transmit(now, self.wire.max_gso_segments().max(1), &mut buffer) else { break };
                self.send(t.destination, t.ecn, &buffer[..t.size], t.segment_size);
            }
            if !more {
                break;
            }
        }
        if let Some(s) = &mut g.session {
            s.look(&mut g.conn);
            if s.over && g.quits.is_none() && g.end.is_none() {
                g.quits = Some(now + Duration::from_secs(3));
            }
        }
        g.buffer = buffer;
        let next = [g.conn.poll_timeout(), g.quits.filter(|_| g.end.is_none())].into_iter().flatten().min();
        if g.end.is_some() || next.is_some_and(|n| g.planned.is_none_or(|p| n < p)) {
            self.sooner.notify_all();
        }
        self.changed.notify_all();
    }

    /// The thread with the clock.
    fn watch(&self) {
        /// The system does not wake those who wait more exactly than that.
        const COARSE: Duration = Duration::from_millis(16);
        let mut g = self.lock();
        loop {
            if g.end.is_some() && (g.conn.is_drained() || g.conn.poll_timeout().is_none()) {
                // Wakes the other thread.
                let own = self.udp.local_addr().map(|a| a.port()).unwrap_or(0);
                let to: SocketAddr = if self.udp.local_addr().is_ok_and(|a| a.is_ipv6()) { ([0, 0, 0, 0, 0, 0, 0, 1u16], own).into() } else { ([127, 0, 0, 1], own).into() };
                let _ = self.udp.send_to(&[], to);
                return;
            }
            let next = [g.conn.poll_timeout(), g.quits.filter(|_| g.end.is_none())].into_iter().flatten().min();
            let left = next.map_or(Duration::from_secs(3600), |n| n.saturating_duration_since(Instant::now()));
            if left.is_zero() {
                self.drive(&mut g);
                continue;
            }
            g.planned = next;
            if left < COARSE {
                drop(g);
                std::thread::sleep(left);
                g = self.lock();
            } else {
                g = self.sooner.wait_timeout(g, left - COARSE / 2).unwrap_or_else(|e| e.into_inner()).0;
            }
            g.planned = Some(Instant::now());
        }
    }
    /// The thread that reads.
    fn listen(&self) {
        let mut raw = vec![0; 65_536];
        let mut meta = [RecvMeta::default()];
        loop {
            let r = self.wire.recv((&self.udp).into(), &mut [io::IoSliceMut::new(&mut raw)], &mut meta);
            let mut g = self.lock();
            if g.end.is_some() && (g.conn.is_drained() || g.conn.poll_timeout().is_none()) {
                return;
            }
            // Errors tell of packets that did not arrive, which is no news.
            if r.is_err() {
                drop(g);
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            let (now, m) = (Instant::now(), meta[0]);
            let mut answer = Vec::new();
            for part in raw[..m.len].chunks(m.stride.max(1)) {
                let ecn = m.ecn.and_then(|e| quinn_proto::EcnCodepoint::from_bits(e as u8));
                answer.clear();
                match g.endpoint.handle(now, m.addr, None, ecn, BytesMut::from(part), &mut answer) {
                    Some(DatagramEvent::ConnectionEvent(_, e)) => g.conn.handle_event(e),
                    Some(DatagramEvent::Response(t)) => self.send(t.destination, None, &answer[..t.size], None),
                    _ => {}
                }
            }
            self.drive(&mut g);
        }
    }

    /// Whether it takes new requests.
    pub fn is_open(&self) -> bool {
        let g = self.lock();
        !g.leaving && g.connected
    }
    /// How long nobody has used it.
    pub fn idle(&self) -> Option<Duration> {
        let g = self.lock();
        g.requests.is_empty().then(|| g.used.elapsed())
    }
    pub fn close(&self) {
        self.with(|g| if g.end.is_none() { g.quit((NO_ERROR, "closed")) });
    }
    /// Waits until the connection is there.
    pub fn wait(&self, most: Duration) -> Result<(), Error> {
        let began = Instant::now();
        let mut g = self.lock();
        loop {
            if let Some((kind, why)) = &g.end {
                return Err(Error::Io(io::Error::new(*kind, why.clone())));
            }
            if g.connected {
                return Ok(());
            }
            if began.elapsed() > most {
                g.quit((NO_ERROR, "too slow"));
                self.drive(&mut g);
                return Err(timeout().error);
            }
            g = self.changed.wait_timeout(g, Duration::from_millis(500)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Sends a request and waits for all of the response, whose parts it may
    /// pass on, like `h2::Session::exchange`.
    pub fn exchange(&self, fields: &[(&str, &str)], body: &[u8], to: &mut Option<Passer>) -> Result<(u16, Headers, Vec<u8>), Failure> {
        let mut g = self.lock();
        let began = Instant::now();
        let id = loop {
            if g.leaving {
                return Err(Failure { error: Error::Io(io::ErrorKind::ConnectionAborted.into()), again: Again::Always });
            }
            if let Some(id) = g.conn.streams().open(Dir::Bi) {
                break id;
            }
            if began.elapsed() > HEAD_TIMEOUT {
                return Err(timeout());
            }
            g = self.changed.wait_timeout(g, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner()).0;
        };
        crate::mark(|m| (m.request, m.response, m.protocol) = (Some(Instant::now()), None, "h3"));
        let now = Instant::now();
        g.used = now;
        g.roles.insert(id, Role::Request);
        g.requests.insert(id, Exchange {
            frames: Frames::default(),
            status: 0,
            headers: Headers::default(),
            body: Vec::new(),
            passed: 0,
            length: None,
            is_head: fields.contains(&(":method", "HEAD")),
            done: false,
            failed: None,
            heard: now,
        });
        let mut head = frame(HEADERS, &crate::qpack::encode(fields));
        if !body.is_empty() {
            put_number(&mut head, DATA);
            put_number(&mut head, body.len() as u64);
        }
        let (mut head, mut left, mut open) = (&head[..], body, true);
        let r = loop {
            // First what can be sent, then what has come.
            while open {
                let part = if head.is_empty() { &mut left } else { &mut head };
                if part.is_empty() {
                    let _ = g.conn.send_stream(id).finish();
                    open = false;
                    break;
                }
                match g.conn.send_stream(id).write(part) {
                    Ok(n) => {
                        *part = &part[n..];
                        if let Some(x) = g.requests.get_mut(&id) {
                            x.heard = Instant::now();
                        }
                    }
                    Err(quinn_proto::WriteError::Blocked) => break,
                    // The server has heard enough, and may still answer.
                    Err(_) => open = false,
                }
            }
            g.read_request(id);
            self.drive(&mut g);
            let over = g.end.is_some();
            let Some(x) = g.requests.get_mut(&id) else { break Err(timeout()) };
            if x.status != 0 {
                crate::mark(|m| m.response = m.response.or(Some(Instant::now())));
            }
            if x.failed.is_some() || over || x.done && (to.is_none() || x.passed == 0 && x.body.is_empty()) {
                break Ok(());
            }
            if x.status != 0 && !x.body.is_empty() && to.is_some() && !(x.done && x.passed == 0) {
                let part = std::mem::take(&mut x.body);
                x.passed += part.len() as u64;
                let head = (x.passed == part.len() as u64).then(|| (x.status, x.headers.clone()));
                drop(g);
                let method = fields.iter().find(|f| f.0 == ":method").map_or("", |f| f.1);
                let passed = to.as_mut().map(|t| {
                    if head.is_some_and(|(status, h)| !t.begin(method, status, &h)) { Ok(false) } else { t.push(&part).map(|_| true) }
                });
                g = self.lock();
                match passed {
                    Some(Ok(true)) => {}
                    Some(Err(error)) => {
                        g.cancel(id, REQUEST_CANCELLED);
                        break Err(Failure { error, again: Again::Never });
                    }
                    _ => {
                        // It wants this one whole after all.
                        *to = None;
                        if let Some(x) = g.requests.get_mut(&id) {
                            x.passed = 0;
                            x.body.splice(0..0, part);
                        }
                    }
                }
                continue;
            }
            if x.done {
                break Ok(());
            }
            let patience = if x.status == 0 { HEAD_TIMEOUT } else { READ_TIMEOUT };
            if x.heard.elapsed() > patience {
                g.cancel(id, REQUEST_CANCELLED);
                break Err(timeout());
            }
            g = self.changed.wait_timeout(g, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner()).0;
        };
        g.used = Instant::now();
        let x = g.requests.remove(&id);
        g.roles.remove(&id);
        if open && r.is_ok() {
            let _ = g.conn.send_stream(id).reset(VarInt::from_u32(NO_ERROR));
        }
        self.drive(&mut g);
        let end = g.end.clone();
        drop(g);
        r?;
        let Some(x) = x else { return Err(timeout()) };
        if x.done {
            if let Some(t) = to.as_mut().filter(|_| x.passed > 0) {
                let end = if x.body.is_empty() { Ok(()) } else { t.push(&x.body) };
                end.and_then(|_| t.end()).map_err(|error| Failure { error, again: Again::Never })?;
                return Ok((x.status, x.headers, Vec::new()));
            }
            return Ok((x.status, x.headers, x.body));
        }
        if let Some((code, why, again)) = x.failed {
            let error = Error::Io(io::Error::new(io::ErrorKind::ConnectionReset, format!("{why} (error {code})")));
            return Err(Failure { error, again });
        }
        let (kind, why) = end.unwrap_or((io::ErrorKind::ConnectionAborted, String::new()));
        Err(Failure { error: Error::Io(io::Error::new(kind, why)), again: Again::IfHarmless })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_frames() {
        for n in [0, 63, 64, 16_383, 16_384, 1 << 30, (1 << 62) - 1] {
            let mut b = Vec::new();
            put_number(&mut b, n);
            assert_eq!(take_number(&mut &b[..]), Some(n));
            assert_eq!(take_number(&mut &b[..b.len() - 1]), None);
        }
        // The examples of RFC 9000, A.1.
        assert_eq!(take_number(&mut &[0xc2, 0x19, 0x7c, 0x5e, 0xff, 0x14, 0xe8, 0x8c][..]), Some(151_288_809_941_952_652));
        assert_eq!(take_number(&mut &[0x40, 0x25][..]), Some(37));
        let all = [frame(HEADERS, b"head"), frame(DATA, b"body"), frame(0x21, b""), frame(DATA, b"")].concat();
        let (mut f, mut got) = (Frames::default(), Vec::new());
        for b in &all {
            f.buffer.push(*b);
            while let Some(x) = f.next().unwrap() {
                got.push(x);
            }
        }
        let kinds: Vec<u64> = got.iter().map(|g| g.0).collect();
        assert_eq!(kinds, [1, 0, 0, 0, 0, 0x21, 0]);
        assert_eq!(got[1..5].iter().flat_map(|g| g.1.clone()).collect::<Vec<_>>(), b"body");
        assert!(f.is_whole());
    }
}
