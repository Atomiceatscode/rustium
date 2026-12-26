//! HTTP/2 connections (RFC 9113). The threads that want something share one
//! connection. It has a thread that reads and handles what comes, and one
//! that writes, so that nobody holds the lock while waiting for the network.

use crate::hpack::{Decoder, Encoder};
use crate::parts::Passer;
use crate::{text_of, Error, Headers, MAX_BODY, MAX_HEAD, READ_TIMEOUT, HEAD_TIMEOUT};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
/// Bytes that the server may send ahead on a stream, and on all together.
const STREAM_WINDOW: i64 = 6 << 20;
const WINDOW: i64 = 16 << 20;
const START_WINDOW: i64 = 65_535;
const MAX_WINDOW: i64 = (1 << 31) - 1;
const MAX_ID: u32 = (1 << 31) - 1;
/// The largest frame we take; nobody has to send larger ones.
const MAX_FRAME: usize = 16_384;
const TABLE: usize = 65_536;
/// Bodies wait while this much is still on its way out.
const MAX_QUEUE: usize = 256 * 1024;
/// How long a connection can be silent before we ask if it is still there.
const SILENCE: Duration = Duration::from_secs(10);
/// After a pause this long the network may be another one.
const PAUSE: Duration = Duration::from_secs(15);

const DATA: u8 = 0;
const HEADERS: u8 = 1;
const RST_STREAM: u8 = 3;
const SETTINGS: u8 = 4;
const PUSH_PROMISE: u8 = 5;
const PING: u8 = 6;
const GOAWAY: u8 = 7;
const WINDOW_UPDATE: u8 = 8;
const CONTINUATION: u8 = 9;

const END_STREAM: u8 = 1;
const ACK: u8 = 1;
const END_HEADERS: u8 = 4;
const PADDED: u8 = 8;
const PRIORITY: u8 = 32;

const NO_ERROR: u32 = 0;
const PROTOCOL_ERROR: u32 = 1;
const FLOW_CONTROL_ERROR: u32 = 3;
const STREAM_CLOSED: u32 = 5;
const FRAME_SIZE_ERROR: u32 = 6;
const REFUSED_STREAM: u32 = 7;
const CANCEL: u32 = 8;
const COMPRESSION_ERROR: u32 = 9;
const ENHANCE_YOUR_CALM: u32 = 11;
const HTTP_1_1_REQUIRED: u32 = 13;

/// Whether a request that failed can be sent again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Again {
    Never,
    /// The server may have seen it.
    IfHarmless,
    /// The server has not looked at it.
    Always,
    /// The server wants it in HTTP/1.1.
    Http1,
}

#[derive(Debug)]
pub struct Failure {
    pub error: Error,
    pub again: Again,
}

/// How the bytes travel.
pub enum Wire {
    #[cfg_attr(not(test), allow(dead_code))]
    Plain,
    Tls(Box<rustls::ClientConnection>),
}

pub struct Session {
    state: Mutex<State>,
    /// Something happened that a request may wait for.
    changed: Condvar,
    /// There is something to write.
    filled: Condvar,
    tcp: TcpStream,
}

struct State {
    wire: Wire,
    /// Bytes for the network.
    out: Vec<u8>,
    encoder: Encoder,
    streams: HashMap<u32, Stream>,
    next: u32,
    /// What we may still send, on all streams, and at first on a new one.
    window: i64,
    first_window: i64,
    max_streams: usize,
    max_frame: usize,
    /// What the server may still send, and what we have not given back yet.
    credit: i64,
    owed: i64,
    /// No new requests, though those that run go on.
    leaving: bool,
    /// The connection is over, and why.
    end: Option<(io::ErrorKind, String)>,
    heard: Instant,
    used: Instant,
    /// When we asked for a sign of life, and how long we wait for it.
    ping: Option<(Instant, Duration)>,
}

/// One request and its response.
struct Stream {
    window: i64,
    credit: i64,
    owed: i64,
    status: u16,
    headers: Headers,
    body: Vec<u8>,
    /// How much of the body has been taken away.
    passed: u64,
    /// The length that the headers promise.
    length: Option<u64>,
    is_head: bool,
    done: bool,
    failed: Option<(u32, &'static str, Again)>,
    heard: Instant,
}

/// A violation of the protocol that ends the connection.
type Fatal = (u32, &'static str);

fn frame(out: &mut Vec<u8>, kind: u8, flags: u8, id: u32, body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
    out.extend_from_slice(&[kind, flags]);
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(body);
}

fn number(b: &[u8]) -> u32 {
    b.iter().take(4).fold(0, |n, &b| n << 8 | b as u32)
}

impl State {
    /// Hands bytes to the thread that writes.
    fn send(&mut self, b: &[u8]) {
        match &mut self.wire {
            Wire::Plain => self.out.extend_from_slice(b),
            Wire::Tls(c) => {
                for part in b.chunks(16 * 1024) {
                    // Writing to memory does not fail.
                    let _ = c.writer().write_all(part);
                    while c.wants_write() && c.write_tls(&mut self.out).is_ok() {}
                }
            }
        }
    }
    fn send_frame(&mut self, kind: u8, flags: u8, id: u32, body: &[u8]) {
        let mut b = Vec::with_capacity(body.len() + 9);
        frame(&mut b, kind, flags, id, body);
        self.send(&b);
    }
    fn reset(&mut self, id: u32, code: u32) {
        self.send_frame(RST_STREAM, 0, id, &code.to_be_bytes());
    }
    /// A stream that cannot go on, though the others can.
    fn fail(&mut self, id: u32, code: u32, why: &'static str) {
        if let Some(s) = self.streams.get_mut(&id).filter(|s| !s.done && s.failed.is_none()) {
            s.failed = Some((code, why, Again::Never));
            self.reset(id, code);
        }
    }
    fn finish(&mut self, kind: io::ErrorKind, why: String) {
        self.end.get_or_insert((kind, why));
        self.leaving = true;
    }

    fn give_back(&mut self, id: u32, n: i64, ended: bool) {
        self.owed += n;
        if self.owed >= WINDOW / 2 {
            let n = std::mem::take(&mut self.owed);
            self.credit += n;
            self.send_frame(WINDOW_UPDATE, 0, 0, &(n as u32).to_be_bytes());
        }
        let Some(s) = self.streams.get_mut(&id).filter(|s| !ended && s.failed.is_none()) else { return };
        s.owed += n;
        if s.owed >= STREAM_WINDOW / 2 {
            let n = std::mem::take(&mut s.owed);
            s.credit += n;
            self.send_frame(WINDOW_UPDATE, 0, id, &(n as u32).to_be_bytes());
        }
    }

    fn finish_stream(&mut self, id: u32) {
        let Some(s) = self.streams.get_mut(&id) else { return };
        let empty = s.is_head || matches!(s.status, 204 | 304);
        if s.length.is_some_and(|l| l != s.passed + s.body.len() as u64 && !(empty && s.passed == 0 && s.body.is_empty())) {
            return self.fail(id, PROTOCOL_ERROR, "the body has another length than promised");
        }
        s.done = true;
    }

    fn data(&mut self, flags: u8, id: u32, body: &[u8]) -> Result<(), Fatal> {
        let all = body.len() as i64;
        self.credit -= all;
        if self.credit < 0 {
            return Err((FLOW_CONTROL_ERROR, "the server sent more than allowed"));
        }
        let body = unpad(flags, body)?;
        let ended = flags & END_STREAM != 0;
        if let Some(s) = self.streams.get_mut(&id).filter(|s| s.failed.is_none()) {
            s.heard = self.heard;
            s.credit -= all;
            if s.done {
                self.fail_closed(id);
            } else if s.credit < 0 {
                self.fail(id, FLOW_CONTROL_ERROR, "the server sent more than allowed");
            } else if s.status == 0 {
                self.fail(id, PROTOCOL_ERROR, "a body without headers");
            } else if s.passed + (s.body.len() + body.len()) as u64 > MAX_BODY {
                self.fail(id, CANCEL, "body too large");
            } else {
                s.body.extend_from_slice(body);
                if ended {
                    self.finish_stream(id);
                }
            }
        }
        self.give_back(id, all, ended);
        Ok(())
    }
    /// More came after the end. We have the response, so this only stops it.
    fn fail_closed(&mut self, id: u32) {
        self.reset(id, STREAM_CLOSED);
    }

    fn head(&mut self, id: u32, ended: bool, fields: Vec<(Vec<u8>, Vec<u8>)>, too_long: bool) {
        let now = self.heard;
        let Some(s) = self.streams.get_mut(&id).filter(|s| s.failed.is_none() && !s.done) else { return };
        s.heard = now;
        if too_long {
            return self.fail(id, CANCEL, "headers too long");
        }
        let trailers = s.status != 0;
        let Some((status, headers)) = response(fields, trailers).filter(|_| ended || !trailers) else {
            return self.fail(id, PROTOCOL_ERROR, "malformed headers");
        };
        if trailers {
            // Nobody asks for their content.
            return self.finish_stream(id);
        }
        if (100..200).contains(&status) {
            if ended || status == 101 {
                self.fail(id, PROTOCOL_ERROR, "unexpected interim response");
            }
            return;
        }
        let length = headers.get("content-length").map(|l| l.split(',').next().unwrap_or("").trim().parse());
        match length {
            Some(Err(_)) => return self.fail(id, PROTOCOL_ERROR, "bad length"),
            Some(Ok(l)) => s.length = Some(l),
            None => {}
        }
        (s.status, s.headers) = (status, headers);
        if ended {
            self.finish_stream(id);
        }
    }

    fn settings(&mut self, flags: u8, id: u32, body: &[u8]) -> Result<(), Fatal> {
        if id != 0 {
            return Err((PROTOCOL_ERROR, "settings of a stream"));
        }
        if body.len() % 6 != 0 || flags & ACK != 0 && !body.is_empty() {
            return Err((FRAME_SIZE_ERROR, "settings of a wrong size"));
        }
        if flags & ACK != 0 {
            return Ok(());
        }
        for s in body.chunks(6) {
            let v = number(&s[2..]);
            match number(&s[..2]) {
                1 => self.encoder.allow(v as usize),
                2 if v > 0 => return Err((PROTOCOL_ERROR, "a client cannot push")),
                3 => self.max_streams = v as usize,
                4 => {
                    let v = v as i64;
                    let more = v - self.first_window;
                    self.first_window = v;
                    self.streams.values_mut().for_each(|s| s.window += more);
                    if v > MAX_WINDOW || self.streams.values().any(|s| s.window > MAX_WINDOW) {
                        return Err((FLOW_CONTROL_ERROR, "a window that is too large"));
                    }
                }
                5 if !(16_384..1 << 24).contains(&v) => return Err((PROTOCOL_ERROR, "bad frame size")),
                // Frames of ours need not be larger, but this is no reason
                // to split them.
                5 => self.max_frame = v.min(65_536) as usize,
                _ => {}
            }
        }
        self.send_frame(SETTINGS, ACK, 0, &[]);
        Ok(())
    }

    fn window_update(&mut self, id: u32, body: &[u8]) -> Result<(), Fatal> {
        if body.len() != 4 {
            return Err((FRAME_SIZE_ERROR, "a window update of a wrong size"));
        }
        let n = (number(body) & MAX_ID) as i64;
        if id == 0 {
            self.window += n;
            if n == 0 || self.window > MAX_WINDOW {
                return Err((if n == 0 { PROTOCOL_ERROR } else { FLOW_CONTROL_ERROR }, "bad window update"));
            }
        } else if let Some(s) = self.streams.get_mut(&id) {
            s.window += n;
            if n == 0 {
                self.fail(id, PROTOCOL_ERROR, "bad window update");
            } else if s.window > MAX_WINDOW {
                self.fail(id, FLOW_CONTROL_ERROR, "bad window update");
            }
        }
        Ok(())
    }
}

fn unpad(flags: u8, body: &[u8]) -> Result<&[u8], Fatal> {
    if flags & PADDED == 0 {
        return Ok(body);
    }
    let bad = (PROTOCOL_ERROR, "bad padding");
    let (&n, rest) = body.split_first().ok_or((FRAME_SIZE_ERROR, "a frame without its padding"))?;
    rest.len().checked_sub(n as usize).map(|n| &rest[..n]).ok_or(bad)
}

/// Checks the fields of a response (RFC 9113 §8.2 and §8.3).
pub(crate) fn response(fields: Vec<(Vec<u8>, Vec<u8>)>, trailers: bool) -> Option<(u16, Headers)> {
    let (mut status, mut headers) = (None, Headers::default());
    for (n, v) in fields {
        if n == b":status" && !trailers {
            let digits = v.len() == 3 && v.iter().all(u8::is_ascii_digit);
            let code = std::str::from_utf8(&v).ok().filter(|_| digits)?.parse().ok()?;
            if code < 100 || !headers.0.is_empty() || status.replace(code).is_some() {
                return None;
            }
            continue;
        }
        let bad_name = n.is_empty() || n.iter().any(|b| b.is_ascii_uppercase() || *b <= b' ' || *b >= 127 || *b == b':');
        let of_connection: [&[u8]; 5] = [b"connection", b"keep-alive", b"proxy-connection", b"transfer-encoding", b"upgrade"];
        if bad_name || v.iter().any(|b| matches!(b, 0 | b'\r' | b'\n')) || of_connection.contains(&&n[..]) {
            return None;
        }
        headers.0.push((text_of(n), text_of(v).trim().to_string()));
    }
    Some((if trailers { 0 } else { status? }, headers))
}

/// The side of the thread that reads.
struct Reader {
    buffer: Vec<u8>,
    decoder: Decoder,
    /// Headers whose end is still missing: the stream, whether it ends with
    /// them, and what is there.
    block: Option<(u32, bool, Vec<u8>)>,
    greeted: bool,
}

impl Reader {
    /// Handles the frames that are complete.
    fn frames(&mut self, st: &mut State) -> Result<(), Fatal> {
        let buffer = std::mem::take(&mut self.buffer);
        let mut b = &buffer[..];
        while b.len() >= 9 {
            let (len, kind, flags) = (number(&b[..3]) as usize, b[3], b[4]);
            if len > MAX_FRAME {
                return Err((FRAME_SIZE_ERROR, "a frame that is too large"));
            }
            if b.len() < 9 + len {
                break;
            }
            self.frame(st, kind, flags, number(&b[5..9]) & MAX_ID, &b[9..9 + len])?;
            b = &b[9 + len..];
        }
        self.buffer = b.to_vec();
        Ok(())
    }

    fn frame(&mut self, st: &mut State, kind: u8, flags: u8, id: u32, body: &[u8]) -> Result<(), Fatal> {
        if !self.greeted && (kind != SETTINGS || flags & ACK != 0) {
            return Err((PROTOCOL_ERROR, "the server does not speak HTTP/2"));
        }
        self.greeted = true;
        if self.block.as_ref().is_some_and(|b| kind != CONTINUATION || b.0 != id) {
            return Err((PROTOCOL_ERROR, "headers were interrupted"));
        }
        // Only streams of ours exist, as we allow no pushes.
        let of_stream = matches!(kind, DATA | HEADERS | RST_STREAM | CONTINUATION) || kind == WINDOW_UPDATE && id != 0;
        if of_stream && (id % 2 == 0 || id >= st.next) {
            return Err((PROTOCOL_ERROR, "a frame of a stream that does not exist"));
        }
        match kind {
            DATA => st.data(flags, id, body)?,
            HEADERS => {
                let mut body = unpad(flags, body)?;
                if flags & PRIORITY != 0 {
                    body = body.get(5..).ok_or((FRAME_SIZE_ERROR, "headers of a wrong size"))?;
                }
                self.block = Some((id, flags & END_STREAM != 0, body.to_vec()));
            }
            CONTINUATION => match &mut self.block {
                Some(b) if (b.2.len() + body.len()) as u64 <= MAX_HEAD => b.2.extend_from_slice(body),
                Some(_) => return Err((ENHANCE_YOUR_CALM, "headers too long")),
                None => return Err((PROTOCOL_ERROR, "headers without a start")),
            },
            RST_STREAM => {
                if body.len() != 4 {
                    return Err((FRAME_SIZE_ERROR, "a reset of a wrong size"));
                }
                if let Some(s) = st.streams.get_mut(&id).filter(|s| !s.done && s.failed.is_none()) {
                    let code = number(body);
                    let again = match code {
                        REFUSED_STREAM => Again::Always,
                        HTTP_1_1_REQUIRED => Again::Http1,
                        _ => Again::Never,
                    };
                    s.failed = Some((code, "the server cancelled the response", again));
                }
            }
            SETTINGS => st.settings(flags, id, body)?,
            PUSH_PROMISE => return Err((PROTOCOL_ERROR, "a push that nobody allowed")),
            PING => {
                if body.len() != 8 {
                    return Err((FRAME_SIZE_ERROR, "a ping of a wrong size"));
                }
                if id != 0 {
                    return Err((PROTOCOL_ERROR, "a ping of a stream"));
                }
                if flags & ACK == 0 {
                    // Answers that nobody fetches must not pile up.
                    if st.out.len() > 4 * MAX_QUEUE {
                        return Err((ENHANCE_YOUR_CALM, "too many pings"));
                    }
                    st.send_frame(PING, ACK, 0, body);
                }
            }
            GOAWAY => {
                if id != 0 || body.len() < 8 {
                    return Err((PROTOCOL_ERROR, "a bad goodbye"));
                }
                st.leaving = true;
                let last = number(body) & MAX_ID;
                let again = if number(&body[4..]) == HTTP_1_1_REQUIRED { Again::Http1 } else { Again::Always };
                for (_, s) in st.streams.iter_mut().filter(|(id, s)| **id > last && !s.done) {
                    s.failed.get_or_insert((REFUSED_STREAM, "the server closes the connection", again));
                }
            }
            WINDOW_UPDATE => st.window_update(id, body)?,
            _ => {}
        }
        if matches!(kind, HEADERS | CONTINUATION) && flags & END_HEADERS != 0 {
            if let Some((id, ended, block)) = self.block.take() {
                let (fields, long) = self.decoder.decode(&block, MAX_HEAD as usize).map_err(|_| (COMPRESSION_ERROR, "bad header compression"))?;
                st.head(id, ended, fields, long);
            }
        }
        Ok(())
    }
}

impl Session {
    /// Greets the server on a connection that has agreed on HTTP/2.
    pub fn start(tcp: TcpStream, wire: Wire) -> io::Result<Arc<Session>> {
        // The thread that reads waits as long as it takes. Those who want
        // something look at the clock.
        tcp.set_read_timeout(None)?;
        let now = Instant::now();
        let mut state = State {
            wire,
            out: Vec::new(),
            encoder: Encoder::new(),
            streams: HashMap::new(),
            next: 1,
            window: START_WINDOW,
            first_window: START_WINDOW,
            max_streams: 100,
            max_frame: MAX_FRAME,
            credit: WINDOW,
            owed: 0,
            leaving: false,
            end: None,
            heard: now,
            used: now,
            ping: None,
        };
        let mut hello = PREFACE.to_vec();
        let mut settings = Vec::new();
        for (k, v) in [(1u16, TABLE as u32), (2, 0), (4, STREAM_WINDOW as u32), (6, MAX_HEAD as u32)] {
            settings.extend_from_slice(&k.to_be_bytes());
            settings.extend_from_slice(&v.to_be_bytes());
        }
        frame(&mut hello, SETTINGS, 0, 0, &settings);
        frame(&mut hello, WINDOW_UPDATE, 0, 0, &((WINDOW - START_WINDOW) as u32).to_be_bytes());
        state.send(&hello);
        let (mut input, mut output) = (tcp.try_clone()?, tcp.try_clone()?);
        let me = Arc::new(Session { state: Mutex::new(state), changed: Condvar::new(), filled: Condvar::new(), tcp });
        let (reader, writer) = (me.clone(), me.clone());
        let thread = |name: &str| std::thread::Builder::new().name(name.into()).stack_size(256 * 1024);
        thread("h2 write").spawn(move || writer.write(&mut output))?;
        let started = thread("h2 read").spawn(move || reader.read(&mut input));
        if let Err(e) = started {
            me.close();
            return Err(e);
        }
        Ok(me)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Whether it takes new requests.
    pub fn is_open(&self) -> bool {
        !self.lock().leaving
    }
    /// How long nobody has used it.
    pub fn idle(&self) -> Option<Duration> {
        let st = self.lock();
        st.streams.is_empty().then(|| st.used.elapsed())
    }
    /// Says goodbye. Requests that still run fail.
    pub fn close(&self) {
        self.quit(&mut self.lock(), NO_ERROR, io::ErrorKind::ConnectionAborted, "closed");
    }
    fn quit(&self, st: &mut State, code: u32, kind: io::ErrorKind, why: &str) {
        if st.end.is_none() {
            // We know of no streams that the server started.
            st.send_frame(GOAWAY, 0, 0, &[[0; 4], code.to_be_bytes()].concat());
            st.finish(kind, why.into());
        }
        self.filled.notify_all();
        self.changed.notify_all();
    }

    fn write(&self, tcp: &mut TcpStream) {
        let mut st = self.lock();
        loop {
            while st.out.is_empty() {
                if st.end.is_some() {
                    let _ = tcp.shutdown(Shutdown::Both);
                    return;
                }
                st = self.filled.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            let b = std::mem::take(&mut st.out);
            self.changed.notify_all();
            drop(st);
            let r = tcp.write_all(&b);
            st = self.lock();
            if let Err(e) = r {
                st.finish(e.kind(), e.to_string());
                st.out.clear();
                self.changed.notify_all();
            }
        }
    }

    fn read(&self, tcp: &mut TcpStream) {
        let mut reader = Reader { buffer: Vec::new(), decoder: Decoder::new(TABLE), block: None, greeted: false };
        let mut raw = vec![0; 64 * 1024];
        // The handshake may have brought the first frames along.
        let mut n: io::Result<usize> = Ok(0);
        let mut first = true;
        loop {
            let mut st = self.lock();
            let result = match n {
                Ok(0) if !first => Err((io::ErrorKind::UnexpectedEof, "the server closed the connection".to_string())),
                Ok(n) => self.take(&mut st, &mut reader, &raw[..n]),
                Err(e) => Err((e.kind(), e.to_string())),
            };
            first = false;
            if let Err((kind, why)) = result {
                st.finish(kind, why);
            }
            self.changed.notify_all();
            if !st.out.is_empty() || st.end.is_some() {
                self.filled.notify_all();
            }
            if st.end.is_some() {
                return;
            }
            drop(st);
            n = loop {
                match tcp.read(&mut raw) {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    r => break r,
                }
            };
        }
    }
    fn take(&self, st: &mut State, reader: &mut Reader, mut raw: &[u8]) -> Result<(), (io::ErrorKind, String)> {
        if !raw.is_empty() {
            st.heard = Instant::now();
            st.ping = None;
        }
        loop {
            let State { wire, out, .. } = st;
            let mut closed = false;
            match wire {
                Wire::Plain => reader.buffer.extend_from_slice(std::mem::take(&mut raw)),
                Wire::Tls(c) => {
                    // Reading nothing would count as the end.
                    if !raw.is_empty() {
                        c.read_tls(&mut raw).map_err(|e| (e.kind(), e.to_string()))?;
                    }
                    let state = c.process_new_packets();
                    while c.wants_write() && c.write_tls(out).is_ok() {}
                    let state = state.map_err(|e| (io::ErrorKind::InvalidData, e.to_string()))?;
                    let start = reader.buffer.len();
                    reader.buffer.resize(start + state.plaintext_bytes_to_read(), 0);
                    c.reader().read_exact(&mut reader.buffer[start..]).map_err(|e| (e.kind(), e.to_string()))?;
                    closed = state.peer_has_closed();
                }
            }
            if let Err((code, why)) = reader.frames(st) {
                self.quit(st, code, io::ErrorKind::InvalidData, &format!("invalid response: {why}"));
                return Ok(());
            }
            if closed {
                return Err((io::ErrorKind::UnexpectedEof, "the server closed the connection".into()));
            }
            if raw.is_empty() {
                return Ok(());
            }
        }
    }

    /// Asks for a sign of life.
    fn probe(&self, st: &mut State, patience: Duration) {
        if st.ping.is_none() {
            st.ping = Some((Instant::now(), patience));
            st.send_frame(PING, 0, 0, b"are you?");
            self.filled.notify_all();
        }
    }
    /// Waits until something happens, and gives up a connection that is dead.
    fn wait<'a>(&self, st: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        let (mut st, _) = self.changed.wait_timeout(st, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner());
        if st.end.is_some() {
            return st;
        }
        if st.ping.is_some_and(|(at, patience)| at.elapsed() > patience) {
            st.finish(io::ErrorKind::TimedOut, "the server does not answer".into());
            let _ = self.tcp.shutdown(Shutdown::Both);
            self.filled.notify_all();
            self.changed.notify_all();
        } else if st.heard.elapsed() > SILENCE && st.used.elapsed() > SILENCE {
            self.probe(&mut st, SILENCE);
        }
        st
    }

    /// Sends a request and waits for all of the response, whose parts it may
    /// pass on. The fields have to be right for HTTP/2 already.
    pub fn exchange(&self, fields: &[(&str, &str)], body: &[u8], to: &mut Option<Passer>) -> Result<(u16, Headers, Vec<u8>), Failure> {
        let mut st = self.lock();
        let began = Instant::now();
        loop {
            if st.leaving {
                return Err(Failure { error: Error::Io(io::ErrorKind::ConnectionAborted.into()), again: Again::Always });
            }
            if st.streams.len() < st.max_streams {
                break;
            }
            if began.elapsed() > HEAD_TIMEOUT {
                return Err(timeout());
            }
            st = self.wait(st);
        }
        if st.heard.elapsed() > PAUSE && st.streams.is_empty() {
            self.probe(&mut st, Duration::from_secs(5));
        }
        crate::mark(|m| (m.request, m.response, m.protocol) = (Some(Instant::now()), None, "h2"));
        let id = st.next;
        st.next += 2;
        st.leaving = st.next > MAX_ID - 2;
        let block = st.encoder.encode(fields);
        let mut frames = Vec::with_capacity(block.len() + 9);
        let count = block.len().div_ceil(st.max_frame);
        for (i, part) in block.chunks(st.max_frame).enumerate() {
            let last = if i + 1 == count { END_HEADERS } else { 0 };
            let ended = if i == 0 && body.is_empty() { END_STREAM } else { 0 };
            frame(&mut frames, if i == 0 { HEADERS } else { CONTINUATION }, last | ended, id, part);
        }
        st.send(&frames);
        let (now, window) = (Instant::now(), st.first_window);
        st.used = now;
        st.streams.insert(id, Stream {
            window,
            credit: STREAM_WINDOW,
            owed: 0,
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
        self.filled.notify_all();
        let mut left = body;
        loop {
            let max_frame = st.max_frame;
            let (window, full, over) = (st.window, st.out.len() >= MAX_QUEUE, st.end.is_some());
            let Some(s) = st.streams.get_mut(&id) else { return Err(timeout()) };
            if s.status != 0 {
                crate::mark(|m| m.response = m.response.or(Some(Instant::now())));
            }
            if s.done || s.failed.is_some() || over {
                break;
            }
            if s.status != 0 && !s.body.is_empty() && to.is_some() {
                let part = std::mem::take(&mut s.body);
                s.passed += part.len() as u64;
                let head = (s.passed == part.len() as u64).then(|| (s.status, s.headers.clone()));
                drop(st);
                let method = fields.iter().find(|f| f.0 == ":method").map_or("", |f| f.1);
                let passed = to.as_mut().map(|t| {
                    if head.is_some_and(|(status, h)| !t.begin(method, status, &h)) { Ok(false) } else { t.push(&part).map(|_| true) }
                });
                st = self.lock();
                match passed {
                    Some(Ok(true)) => {}
                    Some(Err(error)) => {
                        st.streams.remove(&id);
                        st.reset(id, CANCEL);
                        self.filled.notify_all();
                        self.changed.notify_all();
                        return Err(Failure { error, again: Again::Never });
                    }
                    _ => {
                        // It wants this one whole after all.
                        *to = None;
                        if let Some(s) = st.streams.get_mut(&id) {
                            s.passed = 0;
                            s.body.splice(0..0, part);
                        }
                    }
                }
                continue;
            }
            let n = (left.len() as i64).min(window).min(s.window).min(max_frame as i64);
            if n > 0 && !full {
                let (part, rest) = left.split_at(n as usize);
                left = rest;
                s.window -= n;
                s.heard = Instant::now();
                st.window -= n;
                st.send_frame(DATA, if left.is_empty() { END_STREAM } else { 0 }, id, part);
                self.filled.notify_all();
                continue;
            }
            let patience = if s.status == 0 { HEAD_TIMEOUT } else { READ_TIMEOUT };
            if s.heard.elapsed() > patience {
                st.streams.remove(&id);
                st.reset(id, CANCEL);
                self.filled.notify_all();
                self.changed.notify_all();
                return Err(timeout());
            }
            st = self.wait(st);
        }
        st.used = Instant::now();
        let Some(s) = st.streams.remove(&id) else { return Err(timeout()) };
        if !left.is_empty() && s.failed.is_none() && st.end.is_none() {
            // The server has answered without the rest.
            st.reset(id, NO_ERROR);
            self.filled.notify_all();
        }
        // Someone may wait for the place.
        self.changed.notify_all();
        if s.done {
            if let Some(t) = to.as_mut().filter(|_| s.passed > 0) {
                drop(st);
                let end = if s.body.is_empty() { Ok(()) } else { t.push(&s.body) };
                end.and_then(|_| t.end()).map_err(|error| Failure { error, again: Again::Never })?;
                return Ok((s.status, s.headers, Vec::new()));
            }
            return Ok((s.status, s.headers, s.body));
        }
        let end = st.end.clone();
        drop(st);
        if let Some((code, why, again)) = s.failed {
            let error = Error::Io(io::Error::new(io::ErrorKind::ConnectionReset, format!("{why} (error {code})")));
            return Err(Failure { error, again });
        }
        let (kind, why) = end.unwrap_or((io::ErrorKind::ConnectionAborted, String::new()));
        Err(Failure { error: Error::Io(io::Error::new(kind, why)), again: Again::IfHarmless })
    }
}

pub(crate) fn timeout() -> Failure {
    Failure { error: Error::Io(io::Error::new(io::ErrorKind::TimedOut, "the server takes too long")), again: Again::Never }
}

#[cfg(test)]
#[path = "h2_tests.rs"]
mod tests;
