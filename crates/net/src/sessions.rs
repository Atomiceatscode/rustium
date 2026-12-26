//! WebTransport over HTTP/3 (draft-ietf-webtrans-http3): sessions in which
//! both sides can open streams and send datagrams. Each one has a connection
//! of its own.

use crate::far::{self, At};
use crate::h2::response;
use crate::h3::{frame, put_number, take, take_number, End, Fatal, Frames, Inner, Link, Peer, Way, CARRIED};
use crate::{lock, Client, Error, Headers, BLOCKED_PORTS, MAX_HEAD};
use bytes::Bytes;
use quinn_proto::{Connection, Dir, SendDatagramError, Side, StreamEvent, StreamId, VarInt, WriteError};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustium_url::Url;
use std::collections::{HashMap, VecDeque};
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CLOSE_SESSION: u64 = 0x2843;
const DRAIN_SESSION: u64 = 0x78ae;
/// The error of streams whose session is over.
const SESSION_GONE: u64 = 0x170d_7b68;
/// The errors of applications begin here among those of HTTP/3.
const FIRST_ERROR: u64 = 0x52e4_a40f_a8db;
/// What a stream may bring before somebody wants it.
const AHEAD: usize = 256 * 1024;
const MAX_REASON: usize = 1024;
/// How long the other side has to hear that a session is over.
const GOODBYE: Duration = Duration::from_secs(3);

fn to_http(n: u32) -> VarInt {
    let n = n as u64;
    VarInt::from_u64(FIRST_ERROR + n + n / 0x1e).unwrap_or(VarInt::MAX)
}
fn from_http(e: u64) -> Option<u32> {
    let n = e.checked_sub(FIRST_ERROR)?;
    // Some numbers between them are reserved.
    if e.wrapping_sub(0x21) % 0x1f == 0 {
        return None;
    }
    u32::try_from(n - n / 0x1f).ok()
}

/// Gives up one direction of a stream, if it has that.
fn reset(conn: &mut Connection, id: StreamId, code: VarInt) {
    if id.dir() == Dir::Bi || id.initiator() == Side::Client {
        let _ = conn.send_stream(id).reset(code);
    }
}
fn stop(conn: &mut Connection, id: StreamId, code: VarInt) {
    if id.dir() == Dir::Bi || id.initiator() == Side::Server {
        let _ = conn.recv_stream(id).stop(code);
    }
}

/// What happens in a session. Streams have the numbers that the one who
/// opened them gave, or even ones if the server did.
#[derive(Debug, Clone, PartialEq)]
pub enum CarrierEvent {
    /// It has begun, with the largest datagram that can be sent.
    Ready { headers: Headers, protocol: String, most: usize },
    /// It could not begin.
    Failed(String),
    Opened(u32),
    /// The server allows no more streams now.
    Refused(u32),
    /// The server has opened a stream, maybe for both directions.
    Came(u32, bool),
    /// Bytes, and whether they were the last ones.
    Data(u32, Vec<u8>, bool),
    /// The server will not send more. The code is missing if it was not one
    /// of an application.
    Reset(u32, Option<u32>),
    /// The server does not want more.
    Stopped(u32, Option<u32>),
    /// The next of the parts to be written is on its way.
    Wrote(u32),
    /// The server has everything.
    Done(u32),
    Datagram(Vec<u8>),
    /// The next datagram is on its way, or was too old.
    DatagramGone,
    Most(usize),
    Draining,
    Closed(u32, String),
    /// The connection broke.
    Lost(String),
    Keys(u32, Option<Vec<u8>>),
}

/// What can be done in a session.
#[derive(Debug, Clone)]
pub enum CarrierDo {
    /// Number, both directions, order, and whether to wait until it is allowed.
    Open(u32, bool, i64, bool),
    Write(u32, Vec<u8>, bool),
    Reset(u32, u32),
    Stop(u32, u32),
    /// Another so many bytes are welcome.
    Want(u32, usize),
    Order(u32, i64),
    /// With the milliseconds after which nobody needs it any more.
    Datagram(Vec<u8>, Option<f64>),
    Close(u32, String),
    /// Number of the question, label, context and length.
    Keys(u32, Vec<u8>, Vec<u8>, usize),
}

/// How to begin a session.
#[derive(Debug, Clone, Default)]
pub struct CarrierOptions {
    pub origin: String,
    pub headers: Vec<(String, String)>,
    pub protocols: Vec<String>,
    /// SHA-256 of the certificates that are good without anybody's signature.
    pub hashes: Vec<Vec<u8>>,
    /// Streams that the server may have open at a time, for one direction and
    /// for both.
    pub expects: (u32, u32),
}

/// One stream.
struct One {
    id: Option<StreamId>,
    both: bool,
    order: i64,
    credit: usize,
    /// What is to be written, how much of it was, and whether to tell that.
    queue: VecDeque<(Bytes, bool)>,
    ends: bool,
    /// Whether it may wait until the server allows it.
    waits: bool,
    /// Nothing can be sent any more.
    shut: bool,
}

pub(crate) struct Session {
    pub expects: (u32, u32),
    fields: Vec<(String, String)>,
    protocols: Vec<String>,
    tell: Box<dyn Fn(CarrierEvent) + Send>,
    id: Option<StreamId>,
    frames: Frames,
    capsules: Vec<u8>,
    ready: bool,
    pub over: bool,
    /// What happened before the server agreed.
    early: Vec<CarrierEvent>,
    streams: HashMap<u32, One>,
    numbers: HashMap<StreamId, u32>,
    /// Those that wait until they are allowed.
    waiting: VecDeque<u32>,
    came: u32,
    datagrams: VecDeque<(Bytes, Option<Instant>)>,
    /// Questions about keys that there are not yet.
    asked: Vec<CarrierDo>,
    most: usize,
}

impl Session {
    pub fn new(url: &Url, o: &CarrierOptions, tell: Box<dyn Fn(CarrierEvent) + Send>) -> Session {
        let mut fields: Vec<(String, String)> = [
            (":method", "CONNECT".to_string()),
            (":protocol", "webtransport".into()),
            (":scheme", "https".into()),
            (":authority", crate::authority(url)),
            (":path", url.request_target()),
            ("sec-webtransport-http3-draft02", "1".into()),
            ("origin", o.origin.clone()),
        ].map(|(k, v)| (k.to_string(), v)).to_vec();
        if !o.protocols.is_empty() {
            let list: Vec<String> = o.protocols.iter().map(|p| format!("\"{}\"", p.replace('\\', "\\\\").replace('"', "\\\""))).collect();
            fields.push(("wt-available-protocols".into(), list.join(", ")));
        }
        for (n, v) in &o.headers {
            let n = n.to_ascii_lowercase();
            if !v.contains(['\r', '\n', '\0']) && !n.is_empty() && !n.contains(['\r', '\n', ':', ' ', '\0']) {
                fields.push((n, v.trim().to_string()));
            }
        }
        Session {
            expects: o.expects,
            fields,
            protocols: o.protocols.clone(),
            tell,
            id: None,
            frames: Frames::default(),
            capsules: Vec::new(),
            ready: false,
            over: false,
            early: Vec::new(),
            streams: HashMap::new(),
            numbers: HashMap::new(),
            waiting: VecDeque::new(),
            came: 0,
            datagrams: VecDeque::new(),
            asked: Vec::new(),
            most: 0,
        }
    }
    fn say(&mut self, e: CarrierEvent) {
        if self.over {
        } else if self.ready {
            (self.tell)(e);
        } else {
            self.early.push(e);
        }
    }
    /// The last thing that is told.
    fn end(&mut self, e: CarrierEvent) {
        if !self.over {
            self.over = true;
            (self.tell)(e);
        }
    }
    pub fn lost(&mut self, why: &str) {
        self.end(if self.ready { CarrierEvent::Lost(why.into()) } else { CarrierEvent::Failed(why.into()) });
    }

    /// Asks for the session, now that it is known what the server can do.
    pub fn begin(&mut self, conn: &mut Connection, peer: Peer) -> Option<StreamId> {
        if !(peer.connects && peer.datagrams && peer.transports) {
            self.end(CarrierEvent::Failed("the server does not support WebTransport".into()));
            return None;
        }
        let id = conn.streams().open(Dir::Bi)?;
        let fields: Vec<(&str, &str)> = self.fields.iter().map(|f| (&*f.0, &*f.1)).collect();
        let _ = conn.send_stream(id).set_priority(i32::MAX);
        let _ = conn.send_stream(id).write(&frame(1, &crate::qpack::encode(&fields)));
        self.id = Some(id);
        Some(id)
    }

    /// Reads what the server says about the session. True if it is over.
    pub fn read_session(&mut self, conn: &mut Connection) -> Result<bool, Fatal> {
        let Some(id) = self.id else { return Ok(false) };
        let (b, end) = take(conn, id, usize::MAX);
        self.frames.buffer.extend_from_slice(&b);
        while let Some((kind, body)) = self.frames.next()? {
            match kind {
                0 if self.ready => self.capsules.extend_from_slice(&body),
                1 if !self.ready => {
                    let Ok((fields, _)) = crate::qpack::decode(&body, MAX_HEAD as usize) else { return Err((0x200, "bad header compression")) };
                    let Some((status, headers)) = response(fields, false) else { return Err((0x10e, "malformed headers")) };
                    if (100..200).contains(&status) {
                        continue;
                    }
                    if !(200..300).contains(&status) {
                        self.end(CarrierEvent::Failed(format!("the server answered with status {status}")));
                        return Ok(true);
                    }
                    let protocol = headers.get("wt-protocol").and_then(string_item).filter(|p| self.protocols.contains(p)).unwrap_or_default();
                    self.most = self.largest(conn);
                    self.ready = true;
                    (self.tell)(CarrierEvent::Ready { headers, protocol, most: self.most });
                    for e in std::mem::take(&mut self.early) {
                        (self.tell)(e);
                    }
                }
                0 | 1 | 3 | 4 | 5 | 7 => return Err((0x105, "a frame that does not belong there")),
                _ => {}
            }
        }
        while !self.over {
            let mut b = &self.capsules[..];
            let (Some(kind), Some(size)) = (take_number(&mut b), take_number(&mut b)) else { break };
            if size > MAX_HEAD {
                return Err((0x10e, "a capsule that is too large"));
            }
            let Some(body) = b.get(..size as usize).map(<[u8]>::to_vec) else { break };
            let used = self.capsules.len() - b.len() + size as usize;
            self.capsules.drain(..used);
            match kind {
                CLOSE_SESSION => {
                    let Some((code, reason)) = body.split_at_checked(4).filter(|b| b.1.len() <= MAX_REASON) else { return Err((0x10e, "a bad capsule")) };
                    let code = u32::from_be_bytes([code[0], code[1], code[2], code[3]]);
                    self.end(CarrierEvent::Closed(code, String::from_utf8_lossy(reason).into_owned()));
                }
                DRAIN_SESSION => self.say(CarrierEvent::Draining),
                _ => {}
            }
        }
        match end {
            Some(End::Whole) if self.ready => self.end(CarrierEvent::Closed(0, String::new())),
            Some(_) => self.lost("the server has given up the session"),
            None => {}
        }
        if self.over {
            self.leave(conn, None);
        } else if self.ready {
            self.open_waiting(conn);
            self.datagrams(conn);
            for q in std::mem::take(&mut self.asked) {
                self.act(conn, q);
            }
        }
        Ok(self.over)
    }
    /// Gives up all streams, and says goodbye.
    fn leave(&mut self, conn: &mut Connection, words: Option<Vec<u8>>) {
        let gone = VarInt::from_u64(SESSION_GONE).unwrap_or(VarInt::MAX);
        for id in self.numbers.keys() {
            stop(conn, *id, gone);
            reset(conn, *id, gone);
        }
        self.streams.clear();
        self.numbers.clear();
        self.waiting.clear();
        self.datagrams.clear();
        if let Some(id) = self.id {
            if let Some(w) = words {
                let _ = conn.send_stream(id).write(&w);
            }
            let _ = conn.send_stream(id).finish();
        }
    }

    /// A stream of the server says that it belongs to a session.
    pub fn arrive(&mut self, session: u64, id: StreamId) -> bool {
        if self.over || self.id.is_none_or(|s| VarInt::from(s).into_inner() != session) {
            return false;
        }
        self.came += 2;
        let (n, both) = (self.came, id.dir() == Dir::Bi);
        self.streams.insert(n, One { id: Some(id), both, order: 0, credit: AHEAD, queue: VecDeque::new(), ends: false, waits: false, shut: !both });
        self.numbers.insert(id, n);
        self.say(CarrierEvent::Came(n, both));
        true
    }
    pub fn read(&mut self, conn: &mut Connection, id: StreamId) {
        let Some(&n) = self.numbers.get(&id) else { return };
        let Some(one) = self.streams.get_mut(&n) else { return };
        let (b, end) = take(conn, id, one.credit);
        one.credit -= b.len().min(one.credit);
        if !b.is_empty() || end == Some(End::Whole) {
            self.say(CarrierEvent::Data(n, b, end == Some(End::Whole)));
        }
        if let Some(End::Reset(code)) = end {
            self.say(CarrierEvent::Reset(n, from_http(code)));
        }
    }

    /// Something about the streams. True if there is nothing left to do.
    pub fn event(&mut self, conn: &mut Connection, e: &StreamEvent) -> bool {
        match e {
            StreamEvent::Finished { id } if Some(*id) == self.id => return self.over,
            StreamEvent::Stopped { id, .. } if Some(*id) == self.id => return self.over,
            StreamEvent::Finished { id } => {
                if let Some(&n) = self.numbers.get(id) {
                    self.say(CarrierEvent::Done(n));
                }
            }
            StreamEvent::Stopped { id, error_code } => {
                if let Some(&n) = self.numbers.get(id) {
                    self.stopped(conn, n, error_code.into_inner());
                }
            }
            StreamEvent::Writable { id } => {
                if let Some(&n) = self.numbers.get(id) {
                    self.write(conn, n);
                }
            }
            StreamEvent::Available { .. } => self.open_waiting(conn),
            _ => {}
        }
        false
    }
    fn open_waiting(&mut self, conn: &mut Connection) {
        for n in std::mem::take(&mut self.waiting) {
            let Some(waits) = self.streams.get(&n).map(|o| o.waits) else { continue };
            if self.open(conn, n) {
            } else if waits || !self.ready {
                self.waiting.push_back(n);
            } else {
                self.streams.remove(&n);
                self.say(CarrierEvent::Refused(n));
            }
        }
    }
    fn stopped(&mut self, conn: &mut Connection, n: u32, code: u64) {
        let Some(one) = self.streams.get_mut(&n).filter(|o| !o.shut) else { return };
        one.shut = true;
        one.queue.clear();
        if let Some(id) = one.id {
            reset(conn, id, VarInt::from_u64(code).unwrap_or(VarInt::MAX));
        }
        self.say(CarrierEvent::Stopped(n, from_http(code)));
    }
    fn open(&mut self, conn: &mut Connection, n: u32) -> bool {
        let (Some(one), Some(session)) = (self.streams.get_mut(&n), self.id.filter(|_| self.ready)) else { return false };
        let Some(id) = conn.streams().open(if one.both { Dir::Bi } else { Dir::Uni }) else { return false };
        one.id = Some(id);
        let mut head = Vec::new();
        put_number(&mut head, if one.both { CARRIED } else { 0x54 });
        put_number(&mut head, VarInt::from(session).into_inner());
        one.queue.push_front((head.into(), false));
        let _ = conn.send_stream(id).set_priority(priority(one.order));
        self.numbers.insert(id, n);
        self.say(CarrierEvent::Opened(n));
        self.write(conn, n);
        true
    }
    fn write(&mut self, conn: &mut Connection, n: u32) {
        loop {
            let Some(one) = self.streams.get_mut(&n).filter(|o| !o.shut) else { return };
            let Some(id) = one.id else { return };
            let Some((b, tells)) = one.queue.front_mut() else {
                if one.ends {
                    one.shut = true;
                    let _ = conn.send_stream(id).finish();
                }
                return;
            };
            if !b.is_empty() {
                match conn.send_stream(id).write_chunks(std::slice::from_mut(b)) {
                    Ok(_) => {}
                    Err(WriteError::Stopped(code)) => return self.stopped(conn, n, code.into_inner()),
                    Err(_) => return,
                }
            }
            if b.is_empty() {
                let tells = *tells;
                one.queue.pop_front();
                if tells {
                    self.say(CarrierEvent::Wrote(n));
                }
            }
        }
    }

    fn largest(&self, conn: &mut Connection) -> usize {
        let quarter = self.id.map_or(0, |i| VarInt::from(i).into_inner() / 4);
        let mut head = Vec::new();
        put_number(&mut head, quarter);
        conn.datagrams().max_size().unwrap_or(0).saturating_sub(head.len())
    }
    /// Takes datagrams that have come, and sends those that wait.
    pub fn datagrams(&mut self, conn: &mut Connection) {
        while let Some(d) = conn.datagrams().recv() {
            let mut b = &d[..];
            if self.id.is_some() && take_number(&mut b) == self.id.map(|i| VarInt::from(i).into_inner() / 4) {
                self.say(CarrierEvent::Datagram(b.to_vec()));
            }
        }
        if !self.ready {
            return;
        }
        while let Some((b, until)) = self.datagrams.pop_front() {
            if until.is_none_or(|u| u > Instant::now()) {
                let mut all = Vec::with_capacity(b.len() + 8);
                put_number(&mut all, self.id.map_or(0, |i| VarInt::from(i).into_inner() / 4));
                all.extend_from_slice(&b);
                if let Err(SendDatagramError::Blocked(_)) = conn.datagrams().send(all.into(), false) {
                    self.datagrams.push_front((b, until));
                    return;
                }
            }
            self.say(CarrierEvent::DatagramGone);
        }
    }
    /// The network may take larger or only smaller packets than before.
    pub fn look(&mut self, conn: &mut Connection) {
        let most = self.largest(conn);
        if self.ready && !self.over && most != self.most {
            self.most = most;
            self.say(CarrierEvent::Most(most));
        }
    }

    fn act(&mut self, conn: &mut Connection, what: CarrierDo) -> Option<Instant> {
        if self.over {
            return None;
        }
        match what {
            CarrierDo::Open(n, both, order, waits) => {
                self.streams.insert(n, One { id: None, both, order, credit: AHEAD, queue: VecDeque::new(), ends: false, waits, shut: false });
                self.waiting.push_back(n);
                self.open_waiting(conn);
            }
            CarrierDo::Write(n, b, ends) => {
                if let Some(one) = self.streams.get_mut(&n).filter(|o| !o.shut) {
                    if !b.is_empty() || !ends {
                        one.queue.push_back((b.into(), true));
                    }
                    one.ends |= ends;
                    self.write(conn, n);
                }
            }
            CarrierDo::Reset(n, code) => {
                if let Some(one) = self.streams.get_mut(&n) {
                    // Whatever waits is not sent any more.
                    one.shut = true;
                    one.queue.clear();
                    if let Some(id) = one.id {
                        reset(conn, id, to_http(code));
                    }
                }
            }
            CarrierDo::Stop(n, code) => {
                if let Some(id) = self.streams.get(&n).and_then(|o| o.id) {
                    stop(conn, id, to_http(code));
                }
            }
            CarrierDo::Want(n, more) => {
                if let Some(one) = self.streams.get_mut(&n) {
                    one.credit = one.credit.saturating_add(more);
                    if let Some(id) = one.id.filter(|i| i.dir() == Dir::Bi || i.initiator() == Side::Server) {
                        self.read(conn, id);
                    }
                }
            }
            CarrierDo::Order(n, order) => {
                if let Some(one) = self.streams.get_mut(&n) {
                    one.order = order;
                    if let Some(id) = one.id {
                        let _ = conn.send_stream(id).set_priority(priority(order));
                    }
                }
            }
            CarrierDo::Datagram(b, age) => {
                let until = age.filter(|a| *a < 1e9).map(|a| Instant::now() + Duration::from_secs_f64(a.max(0.0) / 1000.0));
                self.datagrams.push_back((b.into(), until));
                self.datagrams(conn);
            }
            CarrierDo::Close(code, reason) => {
                let mut end = reason.len().min(MAX_REASON);
                while !reason.is_char_boundary(end) {
                    end -= 1;
                }
                let body = [&code.to_be_bytes()[..], &reason.as_bytes()[..end]].concat();
                self.over = true;
                self.leave(conn, Some(frame(0, &frame(CLOSE_SESSION, &body))));
                return Some(Instant::now() + if self.ready { GOODBYE } else { Duration::ZERO });
            }
            CarrierDo::Keys(..) if !self.ready => self.asked.push(what),
            CarrierDo::Keys(question, label, context, size) => {
                let session = self.id.map_or(0, |i| VarInt::from(i).into_inner());
                let mut all = session.to_be_bytes().to_vec();
                for b in [&label, &context] {
                    all.push(b.len() as u8);
                    all.extend(b);
                }
                let mut out = vec![0; size];
                let good = conn.crypto_session().export_keying_material(&mut out, b"EXPORTER-WebTransport", &all).is_ok();
                self.say(CarrierEvent::Keys(question, good.then_some(out)));
            }
        }
        None
    }
}

fn priority(order: i64) -> i32 {
    order.clamp(i32::MIN as i64, i32::MAX as i64 - 1) as i32
}

/// A text in quotes, as header fields have it (RFC 9651).
fn string_item(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut all = s.trim().strip_prefix('"')?.chars();
    loop {
        match all.next()? {
            '\\' => out.push(all.next()?),
            '"' => return Some(out),
            c => out.push(c),
        }
    }
}

/// Believes certificates that somebody has named by their hashes.
#[derive(Debug)]
struct Named {
    hashes: Vec<Vec<u8>>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}
impl ServerCertVerifier for Named {
    fn verify_server_cert(&self, cert: &CertificateDer, _: &[CertificateDer], _: &ServerName, _: &[u8], now: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        let bad = |e| Err(rustls::Error::InvalidCertificate(e));
        let hash = rustls::crypto::aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256.tls13().map(|s| s.common.hash_provider.hash(cert));
        if !hash.is_some_and(|h| self.hashes.iter().any(|x| x == h.as_ref())) {
            return bad(rustls::CertificateError::UnknownIssuer);
        }
        let Some((from, to, curve)) = about(cert) else { return bad(rustls::CertificateError::BadEncoding) };
        let now = now.as_secs() as i64;
        // They must not be good for more than two weeks, and not use RSA.
        if now < from || now > to || to - from > 14 * 86_400 || !curve {
            return bad(rustls::CertificateError::ApplicationVerificationFailure);
        }
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer, d: &rustls::DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.provider.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer, d: &rustls::DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.provider.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}
/// When a certificate is good, in seconds since 1970, and whether its key is
/// one of an elliptic curve.
fn about(cert: &[u8]) -> Option<(i64, i64, bool)> {
    /// The kind and the contents of the next thing in DER.
    fn next<'a>(b: &mut &'a [u8]) -> Option<(u8, &'a [u8])> {
        let (kind, first) = (*b.first()?, *b.get(1)? as usize);
        let more = if first < 0x80 { 0 } else { first & 0x7f };
        if more > 4 {
            return None;
        }
        let size = if first < 0x80 { first } else { b.get(2..2 + more)?.iter().fold(0, |n, x| n << 8 | *x as usize) };
        let (body, rest) = b.get(2 + more..)?.split_at_checked(size)?;
        *b = rest;
        Some((kind, body))
    }
    fn time((kind, b): (u8, &[u8])) -> Option<i64> {
        let s = std::str::from_utf8(b).ok()?.strip_suffix('Z')?;
        let (year, rest) = s.split_at_checked(if kind == 0x18 { 4 } else { 2 })?;
        let mut year: i64 = year.parse().ok()?;
        if kind != 0x18 {
            year += if year < 50 { 2000 } else { 1900 };
        }
        let n = |i: usize| rest.get(i * 2..i * 2 + 2)?.parse::<i64>().ok();
        let (month, day) = (n(0)?, n(1)?);
        // Years that begin in March have their odd day at the end.
        let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
        let days = y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (m * 153 + 2) / 5 + day - 1 - 719_468;
        Some(days * 86_400 + n(2)? * 3600 + n(3)? * 60 + n(4)?)
    }
    let mut b = cert;
    let mut whole = next(&mut b)?.1;
    let mut tbs = next(&mut whole)?.1;
    if tbs.first() == Some(&0xa0) {
        next(&mut tbs)?;
    }
    for _ in 0..3 {
        next(&mut tbs)?;
    }
    let mut dates = next(&mut tbs)?.1;
    let (from, to) = (time(next(&mut dates)?)?, time(next(&mut dates)?)?);
    next(&mut tbs)?;
    let mut key = next(&mut tbs)?.1;
    let mut kind = next(&mut key)?.1;
    Some((from, to, next(&mut kind)?.1 == [0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1]))
}

/// Finds where a server is. The older kind of addresses works more often.
pub(crate) fn address(host: &str, port: u16) -> Result<SocketAddr, Error> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let bare = if bare.to_ascii_lowercase().ends_with(".localhost") { "localhost" } else { bare };
    let mapped = crate::mapped(bare);
    let all: Vec<SocketAddr> = (mapped.as_deref().unwrap_or(bare), port).to_socket_addrs()?.collect();
    all.iter().find(|a| a.is_ipv4()).or(all.first()).copied().ok_or(Error::BadUrl)
}

/// The connection, or what is to be done once it is there.
enum State {
    Coming(Vec<CarrierDo>),
    There(Arc<Link>),
    Over,
}

/// A session as its user sees it. It ends when this is dropped.
pub struct Carrier {
    state: Arc<Mutex<State>>,
    far: Option<(Arc<rustium_gate::Gate>, u32)>,
}
impl Carrier {
    /// Connects in the background. `tell` is called on other threads.
    pub fn open(client: Arc<Client>, url: Url, options: CarrierOptions, tell: impl Fn(CarrierEvent) + Send + 'static) -> Carrier {
        let Some(g) = rustium_gate::gate() else { return Self::open_with(client, url, options, tell) };
        let tell = Mutex::new(tell);
        let ear = g.hear(move |e: CarrierEvent| {
            let more = !matches!(e, CarrierEvent::Closed(..) | CarrierEvent::Lost(_) | CarrierEvent::Failed(_));
            lock(&tell)(e);
            more
        });
        far::open_carrier(g, ear, url, options);
        Carrier { state: Arc::new(Mutex::new(State::Over)), far: Some((g.clone(), ear)) }
    }
    pub(crate) fn open_with(client: Arc<Client>, url: Url, options: CarrierOptions, tell: impl Fn(CarrierEvent) + Send + 'static) -> Carrier {
        let state = Arc::new(Mutex::new(State::Coming(Vec::new())));
        let own = state.clone();
        std::thread::spawn(move || {
            let tell: Arc<Mutex<dyn Fn(CarrierEvent) + Send>> = Arc::new(Mutex::new(tell));
            let teller = tell.clone();
            let link = start(&client, &url, &options, Box::new(move |e| lock(&teller)(e)));
            let mut s = lock(&own);
            match link {
                Err(e) => {
                    *s = State::Over;
                    drop(s);
                    lock(&tell)(CarrierEvent::Failed(e.to_string()));
                }
                Ok(l) => match std::mem::replace(&mut *s, State::There(l.clone())) {
                    State::Coming(all) => all.into_iter().for_each(|d| act(&l, d)),
                    _ => {
                        *s = State::Over;
                        l.close();
                    }
                },
            }
        });
        Carrier { state, far: None }
    }
    pub fn act(&self, what: CarrierDo) {
        if let Some((g, id)) = &self.far {
            return g.tell("net carrier do", &(*id, what));
        }
        match &mut *lock(&self.state) {
            State::Coming(all) => all.push(what),
            State::There(l) => act(l, what),
            State::Over => {}
        }
    }
}
impl Drop for Carrier {
    fn drop(&mut self) {
        if let Some((g, id)) = &self.far {
            g.forget(*id);
            return g.tell("net carrier drop", id);
        }
        if let State::There(l) = std::mem::replace(&mut *lock(&self.state), State::Over) {
            // One that was closed properly still says goodbye.
            l.with(|g: &mut Inner| match &g.session {
                Some(s) if s.over => {
                    g.quits.get_or_insert(Instant::now() + GOODBYE);
                }
                _ => g.quits = Some(Instant::now()),
            });
        }
    }
}
fn act(l: &Link, what: CarrierDo) {
    l.with(|g| {
        let quits = g.session.as_mut().and_then(|s| s.act(&mut g.conn, what));
        g.quits = quits.or(g.quits);
    });
}
fn start(client: &Client, url: &Url, o: &CarrierOptions, tell: Box<dyn Fn(CarrierEvent) + Send>) -> Result<Arc<Link>, Error> {
    let (_, host, port) = crate::origin(url)?;
    if BLOCKED_PORTS.binary_search(&port).is_ok() {
        return Err(Error::BlockedPort(port));
    }
    let tls = if o.hashes.is_empty() {
        client.pool.tls()
    } else {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(Error::Tls)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Named { hashes: o.hashes.clone(), provider }))
            .with_no_client_auth()
    };
    let name = host.trim_start_matches('[').trim_end_matches(']');
    Link::start(Way { address: address(&host, port)?, name, tls, session: Some(Session::new(url, o, tell)) })
}

mod packs {
    use super::*;
    use rustium_gate::Pack;

    impl Pack for CarrierEvent {
        fn put(&self, out: &mut Vec<u8>) {
            use CarrierEvent::*;
            match self {
                Ready { headers, protocol, most } => (0u8, headers.clone(), protocol.clone(), *most).put(out),
                Failed(s) => (1u8, s.clone()).put(out),
                Opened(n) => (2u8, *n).put(out),
                Refused(n) => (3u8, *n).put(out),
                Came(n, both) => (4u8, *n, *both).put(out),
                Data(n, b, end) => {
                    (5u8, *n, *end).put(out);
                    b.put(out);
                }
                Reset(n, c) => (6u8, *n, *c).put(out),
                Stopped(n, c) => (7u8, *n, *c).put(out),
                Wrote(n) => (8u8, *n).put(out),
                Done(n) => (9u8, *n).put(out),
                Datagram(b) => {
                    out.push(10);
                    b.put(out);
                }
                DatagramGone => out.push(11),
                Most(n) => (12u8, *n).put(out),
                Draining => out.push(13),
                Closed(c, s) => (14u8, *c, s.clone()).put(out),
                Lost(s) => (15u8, s.clone()).put(out),
                Keys(n, b) => (16u8, *n, b.clone()).put(out),
            }
        }
        fn get(from: &mut &[u8]) -> Option<Self> {
            use CarrierEvent::*;
            Some(match u8::get(from)? {
                0 => Ready { headers: Pack::get(from)?, protocol: Pack::get(from)?, most: Pack::get(from)? },
                1 => Failed(Pack::get(from)?),
                2 => Opened(Pack::get(from)?),
                3 => Refused(Pack::get(from)?),
                4 => Came(Pack::get(from)?, Pack::get(from)?),
                5 => {
                    let (n, end) = Pack::get(from)?;
                    Data(n, Pack::get(from)?, end)
                }
                6 => Reset(Pack::get(from)?, Pack::get(from)?),
                7 => Stopped(Pack::get(from)?, Pack::get(from)?),
                8 => Wrote(Pack::get(from)?),
                9 => Done(Pack::get(from)?),
                10 => Datagram(Pack::get(from)?),
                11 => DatagramGone,
                12 => Most(Pack::get(from)?),
                13 => Draining,
                14 => Closed(Pack::get(from)?, Pack::get(from)?),
                15 => Lost(Pack::get(from)?),
                16 => Keys(Pack::get(from)?, Pack::get(from)?),
                _ => return None,
            })
        }
    }
    impl Pack for CarrierDo {
        fn put(&self, out: &mut Vec<u8>) {
            use CarrierDo::*;
            match self {
                Open(n, both, order, waits) => (0u8, *n, *both, (*order, *waits)).put(out),
                Write(n, b, end) => {
                    (1u8, *n, *end).put(out);
                    b.put(out);
                }
                Reset(n, c) => (2u8, *n, *c).put(out),
                Stop(n, c) => (3u8, *n, *c).put(out),
                Want(n, m) => (4u8, *n, *m).put(out),
                Order(n, o) => (5u8, *n, *o).put(out),
                Datagram(b, age) => (6u8, *age, b.clone()).put(out),
                Close(c, s) => (7u8, *c, s.clone()).put(out),
                Keys(n, l, c, size) => (8u8, *n, *size, (l.clone(), c.clone())).put(out),
            }
        }
        fn get(from: &mut &[u8]) -> Option<Self> {
            use CarrierDo::*;
            Some(match u8::get(from)? {
                0 => Open(Pack::get(from)?, Pack::get(from)?, Pack::get(from)?, Pack::get(from)?),
                1 => {
                    let (n, end) = Pack::get(from)?;
                    Write(n, Pack::get(from)?, end)
                }
                2 => Reset(Pack::get(from)?, Pack::get(from)?),
                3 => Stop(Pack::get(from)?, Pack::get(from)?),
                4 => Want(Pack::get(from)?, Pack::get(from)?),
                5 => Order(Pack::get(from)?, Pack::get(from)?),
                6 => {
                    let age = Pack::get(from)?;
                    Datagram(Pack::get(from)?, age)
                }
                7 => Close(Pack::get(from)?, Pack::get(from)?),
                8 => {
                    let (n, size) = Pack::get(from)?;
                    // Nobody needs more than that.
                    Keys(n, Pack::get(from)?, Pack::get(from)?, usize::min(size, 1 << 16))
                }
                _ => return None,
            })
        }
    }
    impl Pack for CarrierOptions {
        fn put(&self, out: &mut Vec<u8>) {
            (self.origin.clone(), self.headers.clone(), self.protocols.clone(), self.hashes.clone(), self.expects).put(out);
        }
        fn get(from: &mut &[u8]) -> Option<Self> {
            let (origin, headers, protocols, hashes, expects) = Pack::get(from)?;
            Some(CarrierOptions { origin, headers, protocols, hashes, expects })
        }
    }
    /// What opens a session on the other side.
    pub(crate) type Opening = (u32, At, CarrierOptions);
}
pub(crate) use packs::Opening;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_go_both_ways() {
        for n in [0, 1, 29, 30, 31, 255, 256, 65_535, u32::MAX] {
            assert_eq!(from_http(to_http(n).into_inner()), Some(n));
        }
        assert_eq!(from_http(0x100), None);
        assert_eq!(to_http(u32::MAX).into_inner(), 0x52e5_ac98_3162);
        assert_eq!(string_item(r#" "a\"b" "#).as_deref(), Some("a\"b"));
    }
}
