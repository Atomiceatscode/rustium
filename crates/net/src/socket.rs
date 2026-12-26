//! WebSocket connections (RFC 6455). One thread reads and one writes, so that
//! neither has to wait for the other.

use crate::cookies::{self, From};
use crate::far::{self, FromSocket};
use crate::{lock, origin, read_head, request_head, Client, Error, Stream};
use rustium_url::Url;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

/// What happens on a connection.
#[derive(Debug, PartialEq)]
pub enum SocketEvent {
    Open { protocol: String },
    Text(String),
    Binary(Vec<u8>),
    /// That many bytes of a message are on their way. Only told to those who
    /// take messages one by one.
    Sent(usize),
    /// The last event. A connection that failed is not clean.
    Closed { code: u16, reason: String, clean: bool },
}

enum Command {
    Frame(u8, Vec<u8>),
    Close(Option<u16>, String),
}

/// A connection as its user sees it. It ends when this is dropped.
pub struct Socket {
    commands: Sender<Command>,
    waiting: Arc<Waiting>,
    dropped: Arc<AtomicBool>,
    tcp: Arc<Mutex<Option<TcpStream>>>,
    taking: Option<Arc<Taking>>,
    /// Who has the connection, if not this process, and its number there.
    far: Option<(Arc<rustium_gate::Gate>, u32)>,
}
/// How many bytes have not been sent yet, and who wants to know of the rest.
#[derive(Default)]
pub(crate) struct Waiting(AtomicUsize, Option<Box<dyn Fn(usize) + Send + Sync>>);
impl Waiting {
    fn less(&self, n: usize) {
        self.0.fetch_sub(n, Ordering::SeqCst);
        if let Some(tell) = &self.1 {
            tell(n);
        }
    }
}
/// How many more messages somebody wants, for those who say so.
#[derive(Default)]
struct Taking {
    wanted: Mutex<usize>,
    more: Condvar,
}
impl Taking {
    /// Waits until another message is wanted, but not if all is over.
    fn wait(&self, dropped: &AtomicBool) {
        let mut n = self.wanted.lock().unwrap_or_else(|e| e.into_inner());
        while *n == 0 && !dropped.load(Ordering::SeqCst) {
            n = self.more.wait(n).unwrap_or_else(|e| e.into_inner());
        }
        *n = n.saturating_sub(1);
    }
}

impl Socket {
    /// Connects in the background. `tell` is called on other threads. With
    /// `one_by_one` messages only come after `take`.
    pub fn open(client: Arc<Client>, url: Url, protocols: Vec<String>, from: (String, Vec<String>), one_by_one: bool, tell: impl Fn(SocketEvent) + Send + 'static) -> Socket {
        let Some(g) = rustium_gate::gate() else { return Self::open_with(client, url, protocols, from, one_by_one, tell, None) };
        let waiting = Arc::new(Waiting::default());
        let (left, tell) = (waiting.clone(), Mutex::new(tell));
        let ear = g.hear(move |e: FromSocket| match e {
            FromSocket::Wrote(n) => {
                left.less(n);
                true
            }
            FromSocket::Event(e) => {
                let more = !matches!(e, SocketEvent::Closed { .. });
                lock(&tell)(e);
                more
            }
        });
        far::open_socket(g, ear, url, protocols, from, one_by_one);
        Socket { commands: channel().0, waiting, dropped: Arc::default(), tcp: Arc::default(), taking: None, far: Some((g.clone(), ear)) }
    }
    pub(crate) fn open_with(client: Arc<Client>, url: Url, protocols: Vec<String>, from: (String, Vec<String>), one_by_one: bool, tell: impl Fn(SocketEvent) + Send + 'static, wrote: Option<Box<dyn Fn(usize) + Send + Sync>>) -> Socket {
        let (commands, rx) = channel();
        let (waiting, dropped, tcp) = (Arc::new(Waiting(AtomicUsize::new(0), wrote)), Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
        let s = Socket { commands: commands.clone(), waiting: waiting.clone(), dropped: dropped.clone(), tcp: tcp.clone(), taking: one_by_one.then(Arc::default), far: None };
        let taking = s.taking.clone();
        std::thread::spawn(move || {
            let tell = Arc::new(Mutex::new(tell));
            let end = run(&client, &url, &protocols, &from, tell.clone(), commands, rx, waiting, &dropped, &tcp, taking.as_deref());
            let tell = tell.lock().unwrap_or_else(|e| e.into_inner());
            let (code, reason, clean) = end.unwrap_or((1006, String::new(), false));
            tell(SocketEvent::Closed { code, reason, clean });
        });
        s
    }
    /// Wants one more message.
    pub fn take(&self) {
        if let Some((g, id)) = &self.far {
            g.tell("net socket take", id);
        }
        if let Some(t) = &self.taking {
            *t.wanted.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            t.more.notify_all();
        }
    }
    pub fn send_text(&self, s: &str) {
        self.send(1, s.as_bytes().to_vec());
    }
    pub fn send_binary(&self, b: Vec<u8>) {
        self.send(2, b);
    }
    pub(crate) fn send(&self, op: u8, b: Vec<u8>) {
        self.waiting.0.fetch_add(b.len(), Ordering::SeqCst);
        if let Some((g, id)) = &self.far {
            return g.tell("net socket send", &((*id, op), b));
        }
        let _ = self.commands.send(Command::Frame(op, b));
    }
    /// Starts the closing handshake.
    pub fn close(&self, code: Option<u16>, reason: &str) {
        if let Some((g, id)) = &self.far {
            g.tell("net socket close", &(*id, code, reason.to_string()));
        }
        let _ = self.commands.send(Command::Close(code, reason.to_string()));
    }
    /// Gives up a connection that is not there yet.
    pub fn abort(&self) {
        if let Some((g, id)) = &self.far {
            g.tell("net socket abort", id);
        }
        self.dropped.store(true, Ordering::SeqCst);
        if let Some(t) = &*self.tcp.lock().unwrap_or_else(|e| e.into_inner()) {
            let _ = t.shutdown(Shutdown::Both);
        }
    }
    /// Bytes that have not been sent yet.
    pub fn buffered(&self) -> usize {
        self.waiting.0.load(Ordering::SeqCst)
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        if let Some((g, id)) = &self.far {
            return g.tell("net socket drop", id);
        }
        self.dropped.store(true, Ordering::SeqCst);
        self.take();
        let _ = self.commands.send(Command::Close(Some(1001), String::new()));
    }
}

/// The connection for writing, and for both directions with TLS.
enum Out {
    Plain(TcpStream),
    Tls(Box<rustls::ClientConnection>, TcpStream),
}

impl Out {
    fn write(&mut self, b: &[u8]) -> io::Result<()> {
        match self {
            Out::Plain(s) => s.write_all(b),
            Out::Tls(c, s) => {
                for part in b.chunks(16 * 1024) {
                    c.writer().write_all(part)?;
                    while c.wants_write() {
                        c.write_tls(s)?;
                    }
                }
                Ok(())
            }
        }
    }
}

/// Reads from a connection without holding on to it while waiting.
struct In {
    tcp: TcpStream,
    out: Arc<Mutex<Out>>,
    plain: Vec<u8>,
    at: usize,
}

impl Read for In {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.at < self.plain.len() {
                let n = buf.len().min(self.plain.len() - self.at);
                buf[..n].copy_from_slice(&self.plain[self.at..self.at + n]);
                self.at += n;
                return Ok(n);
            }
            (self.plain, self.at) = (Vec::new(), 0);
            let mut raw = [0; 16 * 1024];
            let n = self.tcp.read(&mut raw)?;
            let mut out = self.out.lock().unwrap_or_else(|e| e.into_inner());
            let Out::Tls(c, s) = &mut *out else {
                if n == 0 {
                    return Ok(0);
                }
                self.plain = raw[..n].to_vec();
                continue;
            };
            let mut left = &raw[..n];
            loop {
                c.read_tls(&mut left)?;
                let state = c.process_new_packets().map_err(io::Error::other)?;
                let more = state.plaintext_bytes_to_read();
                let start = self.plain.len();
                self.plain.resize(start + more, 0);
                c.reader().read_exact(&mut self.plain[start..])?;
                while c.wants_write() {
                    c.write_tls(s)?;
                }
                if left.is_empty() {
                    break;
                }
            }
            if n == 0 && self.plain.is_empty() {
                return Ok(0);
            }
        }
    }
}

type End = (u16, String, bool);
type Tell<F> = Arc<Mutex<F>>;
fn say(tell: &Mutex<impl Fn(SocketEvent)>, e: SocketEvent) {
    tell.lock().unwrap_or_else(|e| e.into_inner())(e);
}

#[allow(clippy::too_many_arguments)]
fn run(
    client: &Client,
    url: &Url,
    protocols: &[String],
    (from, around): &(String, Vec<String>),
    tell: Tell<impl Fn(SocketEvent) + Send + 'static>,
    commands: Sender<Command>,
    rx: Receiver<Command>,
    waiting: Arc<Waiting>,
    dropped: &AtomicBool,
    abort: &Mutex<Option<TcpStream>>,
    taking: Option<&Taking>,
) -> Result<End, Error> {
    // Everything but the scheme is as for a page.
    let mut http = url.clone();
    http.scheme = if url.scheme == "wss" || url.scheme == "https" { "https" } else { "http" }.into();
    lock(&client.hsts).upgrade(&mut http, SystemTime::now());
    let mut c = client.pool.connect_http1(&origin(&http)?)?;
    let tcp = match c.0.get_ref() {
        Stream::Plain(s) => s.try_clone()?,
        Stream::Tls(s) => s.sock.try_clone()?,
    };
    *abort.lock().unwrap_or_else(|e| e.into_inner()) = Some(tcp.try_clone()?);
    if dropped.load(Ordering::SeqCst) {
        return Err(Error::Protocol("given up"));
    }
    let random = rustls::crypto::aws_lc_rs::default_provider().secure_random;
    let mut key = [0; 16];
    random.fill(&mut key).map_err(|_| Error::Protocol("no random numbers"))?;
    let key = base64(&key);
    let mut request = crate::Request { method: "GET".into(), ..Default::default() };
    for (k, v) in [("Connection", "Upgrade"), ("Pragma", "no-cache"), ("Cache-Control", "no-cache"), ("Upgrade", "websocket"),
        ("Origin", from), ("Sec-WebSocket-Version", "13"), ("Sec-WebSocket-Key", &key)]
    {
        request.headers.push((k.into(), v.into()));
    }
    if !protocols.is_empty() {
        request.headers.push(("Sec-WebSocket-Protocol".into(), protocols.join(", ")));
    }
    let near = Url::parse(from).is_ok_and(|f| cookies::same_site(&f, &http));
    let near = near && around.iter().all(|a| a.split('!').next() == Some(&cookies::site(&http)));
    let spot = cookies::Spot::new(&http, around, Url::parse(from).ok().as_ref());
    request.place.around = around.to_vec();
    request.initiator = Url::parse(from).ok();
    let from = if near { From::SameSite } else { From::OtherSite };
    let head = request_head(&http, &request, &client.fields(&http, &request, from));
    c.0.get_mut().write_all(&head)?;
    let (status, headers, _) = read_head(&mut c.0)?;
    {
        let mut jar = lock(&client.cookies);
        for (_, v) in headers.0.iter().filter(|h| h.0.eq_ignore_ascii_case("set-cookie")) {
            jar.store(&http, &spot, v, from);
        }
    }
    let accept = base64(&sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()));
    let protocol = headers.get("sec-websocket-protocol").unwrap_or("").to_string();
    let several = headers.0.iter().filter(|h| h.0.eq_ignore_ascii_case("sec-websocket-protocol")).count() > 1;
    let good = status == 101
        && headers.has_token("connection", "upgrade")
        && headers.get("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"))
        && headers.get("sec-websocket-accept").is_some_and(|a| a.trim() == accept)
        && headers.get("sec-websocket-extensions").is_none_or(|e| e.trim().is_empty())
        && !several
        && if headers.get("sec-websocket-protocol").is_some() { protocols.contains(&protocol) } else { true };
    if !good {
        return Err(Error::Protocol("the server does not agree to a WebSocket"));
    }
    let early = c.0.buffer().to_vec();
    c.0.consume(early.len());
    tcp.set_read_timeout(None)?;
    let out = match c.0.into_inner() {
        Stream::Plain(s) => Out::Plain(s),
        Stream::Tls(s) => Out::Tls(Box::new(s.conn), s.sock),
    };
    let out = Arc::new(Mutex::new(out));
    say(&tell, SocketEvent::Open { protocol });
    let closing = Arc::new(AtomicBool::new(false));
    let writer = {
        let (out, closing, tcp, waiting, tell) = (out.clone(), closing.clone(), tcp.try_clone()?, waiting.clone(), tell.clone());
        let sent = taking.map(|_| move |n| say(&tell, SocketEvent::Sent(n)));
        std::thread::spawn(move || write(&rx, &out, &waiting, &closing, &tcp, &*random, sent))
    };
    let input = BufReader::with_capacity(32 * 1024, In { tcp: tcp.try_clone()?, out, plain: early, at: 0 });
    let hand = |e| {
        if let Some(t) = taking {
            t.wait(dropped);
        }
        say(&tell, e);
    };
    let mut end = read(input, &hand, &commands, &closing);
    // Those who wait for what they have written learn that it was in vain.
    if taking.is_some() && waiting.0.load(Ordering::SeqCst) > 0 {
        let _ = tcp.shutdown(Shutdown::Both);
        if let Ok(e) = &mut end {
            e.2 = false;
        }
        return end;
    }
    // The reader's answer to a close is sent before the connection ends.
    drop(commands);
    if end.is_ok() {
        let _ = writer.join();
    }
    let _ = tcp.shutdown(Shutdown::Both);
    end
}

fn write(
    rx: &Receiver<Command>,
    out: &Mutex<Out>,
    waiting: &Waiting,
    closing: &AtomicBool,
    tcp: &TcpStream,
    random: &dyn rustls::crypto::SecureRandom,
    told: Option<impl Fn(usize)>,
) {
    while let Ok(c) = rx.recv() {
        let (op, body, size) = match c {
            Command::Frame(op, b) => {
                let n = b.len();
                (op, b, n)
            }
            Command::Close(code, reason) => {
                let mut b = code.map_or(Vec::new(), |c| c.to_be_bytes().to_vec());
                b.extend(reason.bytes());
                (8, b, 0)
            }
        };
        let mut mask = [0; 4];
        if random.fill(&mut mask).is_err() {
            break;
        }
        let f = frame(op, body, mask);
        let sent = out.lock().unwrap_or_else(|e| e.into_inner()).write(&f);
        if op < 8 {
            waiting.less(size);
        }
        if sent.is_err() {
            break;
        }
        if let Some(t) = told.as_ref().filter(|_| op < 8) {
            t(size);
        }
        if op == 8 {
            // The other side gets some time to agree.
            closing.store(true, Ordering::SeqCst);
            let _ = tcp.set_read_timeout(Some(Duration::from_secs(10)));
            break;
        }
    }
}

fn frame(op: u8, mut body: Vec<u8>, mask: [u8; 4]) -> Vec<u8> {
    let mut f = Vec::with_capacity(body.len() + 14);
    f.push(0x80 | op);
    match body.len() {
        n @ 0..=125 => f.push(0x80 | n as u8),
        n @ 126..=0xffff => {
            f.push(0x80 | 126);
            f.extend((n as u16).to_be_bytes());
        }
        n => {
            f.push(0x80 | 127);
            f.extend((n as u64).to_be_bytes());
        }
    }
    f.extend(mask);
    body.iter_mut().enumerate().for_each(|(i, b)| *b ^= mask[i % 4]);
    f.append(&mut body);
    f
}

/// Reads frames until the connection ends.
fn read(mut r: impl Read, tell: &dyn Fn(SocketEvent), commands: &Sender<Command>, closing: &AtomicBool) -> Result<End, Error> {
    const LIMIT: usize = 512 << 20;
    let bad = |code: u16, why: &'static str| {
        let _ = commands.send(Command::Close(Some(code), why.into()));
        Err(Error::Protocol(why))
    };
    // The kind and content of a message that comes in parts.
    let mut message: Option<(u8, Vec<u8>)> = None;
    loop {
        let mut head = [0; 2];
        r.read_exact(&mut head)?;
        let (last, op) = (head[0] & 0x80 != 0, head[0] & 0x0f);
        if head[0] & 0x70 != 0 || head[1] & 0x80 != 0 {
            return bad(1002, "bad frame");
        }
        let n = match head[1] {
            126 => {
                let mut b = [0; 2];
                r.read_exact(&mut b)?;
                u16::from_be_bytes(b) as u64
            }
            127 => {
                let mut b = [0; 8];
                r.read_exact(&mut b)?;
                u64::from_be_bytes(b)
            }
            n => n as u64,
        };
        if op >= 8 && (!last || n > 125) {
            return bad(1002, "bad control frame");
        }
        let so_far = message.as_ref().map_or(0, |m| m.1.len());
        if n > (LIMIT - so_far.min(LIMIT)) as u64 {
            return bad(1009, "message too big");
        }
        let mut body = Vec::new();
        r.by_ref().take(n).read_to_end(&mut body)?;
        if (body.len() as u64) < n {
            return Err(Error::Io(io::ErrorKind::UnexpectedEof.into()));
        }
        match op {
            0 => match &mut message {
                Some(m) => m.1.append(&mut body),
                None => return bad(1002, "unexpected continuation"),
            },
            1 | 2 if message.is_none() => message = Some((op, body)),
            8 => {
                let code = match body.len() {
                    0 => 1005,
                    1 => return bad(1002, "bad close frame"),
                    _ => u16::from_be_bytes([body[0], body[1]]),
                };
                let allowed = matches!(code, 1000..=1003 | 1005 | 1007..=1014 | 3000..=4999);
                let Ok(reason) = String::from_utf8(body.get(2..).unwrap_or(&[]).to_vec()) else {
                    return bad(1007, "bad close reason");
                };
                if !allowed || (code == 1005 && !body.is_empty()) {
                    return bad(1002, "bad close code");
                }
                if !closing.load(Ordering::SeqCst) {
                    let _ = commands.send(Command::Close((code != 1005).then_some(code), String::new()));
                }
                return Ok((code, reason, true));
            }
            9 => drop(commands.send(Command::Frame(10, body))),
            10 => {}
            _ => return bad(1002, "unexpected frame"),
        }
        if op < 8 && last {
            match message.take() {
                Some((1, b)) => match String::from_utf8(b) {
                    Ok(s) => tell(SocketEvent::Text(s)),
                    Err(_) => return bad(1007, "text that is not UTF-8"),
                },
                Some((_, b)) => tell(SocketEvent::Binary(b)),
                None => {}
            }
        }
    }
}

pub(crate) fn base64(b: &[u8]) -> String {
    const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    b.chunks(3)
        .flat_map(|c| {
            let v = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            let digit = move |i: usize| if i <= c.len() { SET[(v >> (18 - 6 * i) & 63) as usize] as char } else { '=' };
            [digit(0), digit(1), digit(2), digit(3)]
        })
        .collect()
}

/// SHA-1 (RFC 3174), which the handshake uses to show that both sides know
/// the protocol. It protects nothing.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let mut m = data.to_vec();
    m.push(0x80);
    while m.len() % 64 != 56 {
        m.push(0);
    }
    m.extend((data.len() as u64 * 8).to_be_bytes());
    for block in m.chunks(64) {
        let mut w = [0u32; 80];
        for (i, b) in block.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, w) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5a827999),
                20..=39 => (b ^ c ^ d, 0x6ed9eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*w);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        for (h, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *h = h.wrapping_add(v);
        }
    }
    let mut out = [0; 20];
    out.chunks_mut(4).zip(h).for_each(|(o, h)| o.copy_from_slice(&h.to_be_bytes()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_key() {
        // The example of RFC 6455 §1.3.
        let a = base64(&sha1(b"dGhlIHNhbXBsZSBub25jZQ==258EAFA5-E914-47DA-95CA-C5AB0DC85B11"));
        assert_eq!(a, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        assert_eq!((base64(b"a"), base64(b"ab")), ("YQ==".into(), "YWI=".into()));
    }

    #[test]
    fn frames() {
        // RFC 6455 §5.7.
        assert_eq!(
            frame(1, b"Hello".to_vec(), [0x37, 0xfa, 0x21, 0x3d]),
            [0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58]
        );
        let input = [&[0x01, 3][..], b"Hel", &[0x89, 1], b"x", &[0x80, 2], b"lo", &[0x88, 5, 3, 0xe8], b"bye"].concat();
        let (tx, rx) = channel();
        let (etx, erx) = channel();
        let end = read(&input[..], &|e| drop(etx.send(e)), &tx, &AtomicBool::new(false));
        assert_eq!(end.ok(), Some((1000, "bye".to_string(), true)));
        assert_eq!(erx.try_recv().ok(), Some(SocketEvent::Text("Hello".into())));
        assert!(matches!(rx.try_recv(), Ok(Command::Frame(10, b)) if b == b"x"));
        assert!(matches!(rx.try_recv(), Ok(Command::Close(Some(1000), _))));
        assert!(read(&[0x81, 1, 0xff][..], &|_| (), &tx, &AtomicBool::new(false)).is_err());
    }
}
