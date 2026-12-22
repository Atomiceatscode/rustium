use super::*;
use crate::{CacheMode, Client, Request, Response};
use rustium_url::Url;
use std::net::TcpListener;
use std::thread::JoinHandle;

/// The other side of a connection, which does what each test wants.
struct Server {
    tcp: TcpStream,
    encoder: Encoder,
    decoder: Decoder,
}

impl Server {
    fn accept(l: &TcpListener, settings: &[(u16, u32)]) -> Server {
        let (mut tcp, _) = l.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut hello = [0; 24];
        tcp.read_exact(&mut hello).unwrap();
        assert_eq!(hello, PREFACE);
        let mut s = Server { tcp, encoder: Encoder::new(), decoder: Decoder::new(TABLE) };
        let body: Vec<u8> = settings.iter().flat_map(|(k, v)| [&k.to_be_bytes()[..], &v.to_be_bytes()].concat()).collect();
        s.send(SETTINGS, 0, 0, &body);
        s
    }
    fn send(&mut self, kind: u8, flags: u8, id: u32, body: &[u8]) {
        let mut b = Vec::new();
        frame(&mut b, kind, flags, id, body);
        // The client may be gone already.
        let _ = self.tcp.write_all(&b);
    }
    fn any(&mut self) -> Option<(u8, u8, u32, Vec<u8>)> {
        let mut h = [0; 9];
        self.tcp.read_exact(&mut h).ok()?;
        let mut body = vec![0; number(&h[..3]) as usize];
        self.tcp.read_exact(&mut body).ok()?;
        Some((h[3], h[4], number(&h[5..]), body))
    }
    /// The next frame of a kind.
    fn next(&mut self, kind: u8) -> (u8, u32, Vec<u8>) {
        loop {
            let f = self.any().expect("the client closed the connection");
            if f.0 == kind {
                return (f.1, f.2, f.3);
            }
        }
    }
    /// The next request: its stream and its fields.
    fn request(&mut self) -> (u32, Vec<(String, String)>) {
        let (flags, id, block) = self.next(HEADERS);
        assert!(flags & END_HEADERS != 0);
        let fields = self.decoder.decode(&block, 1 << 20).unwrap().0;
        (id, fields.into_iter().map(|(k, v)| (text_of(k), text_of(v))).collect())
    }
    fn head(&mut self, id: u32, flags: u8, fields: &[(&str, &str)]) {
        let block = self.encoder.encode(fields);
        self.send(HEADERS, END_HEADERS | flags, id, &block);
    }
    fn answer(&mut self, id: u32, body: &[u8]) {
        self.head(id, 0, &[(":status", "200"), ("x-id", &id.to_string())]);
        self.send(DATA, END_STREAM, id, body);
    }
}

impl Drop for Server {
    /// Closing with something unread would throw away what is on its way.
    fn drop(&mut self) {
        let _ = self.tcp.shutdown(Shutdown::Write);
        let _ = self.tcp.set_read_timeout(Some(Duration::from_millis(300)));
        while matches!(self.tcp.read(&mut [0; 4096]), Ok(1..)) {}
    }
}

fn run<T: Send + 'static>(serve: impl FnOnce(TcpListener) -> T + Send + 'static) -> (Client, Url, JoinHandle<T>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", l.local_addr().unwrap())).unwrap();
    let mut c = Client::new();
    c.pool.plain_h2 = true;
    (c, url, std::thread::spawn(move || serve(l)))
}
fn field<'a>(f: &'a [(String, String)], name: &str) -> &'a str {
    f.iter().find(|f| f.0 == name).map_or("", |f| &f.1)
}
fn post(body: Vec<u8>) -> Request {
    Request { method: "POST".into(), body, ..Default::default() }
}

#[test]
fn many_requests_share_a_connection() {
    let (c, url, t) = run(|l| {
        let mut s = Server::accept(&l, &[(3, 100)]);
        let all: Vec<_> = (0..12).map(|_| s.request()).collect();
        // All of them wait at once, and get their answers in small pieces.
        for (id, _) in all.iter().rev() {
            s.head(*id, 0, &[(":status", "200"), ("content-length", "4")]);
        }
        for i in 0..2 {
            for (id, f) in &all {
                let part = &field(f, ":path").as_bytes()[1 + i * 2..][..2];
                s.send(DATA, if i == 1 { END_STREAM } else { 0 }, *id, part);
            }
        }
        all[0].1.clone()
    });
    std::thread::scope(|s| {
        for i in 1000..1012 {
            let (c, url) = (&c, url.join(&format!("/{i}")).unwrap());
            s.spawn(move || assert_eq!(c.get(&url).unwrap().body, i.to_string().as_bytes()));
        }
    });
    let f = t.join().unwrap();
    assert_eq!((field(&f, ":method"), field(&f, ":scheme"), field(&f, "accept")), ("GET", "http", "*/*"));
    assert_eq!(field(&f, ":authority"), &url.to_string()[7..url.to_string().len() - 1]);
    assert!(f.iter().all(|f| f.0 != "host" && f.0 != "connection"));
}

#[test]
fn uploads_respect_the_windows() {
    let (c, url, t) = run(|l| {
        let mut s = Server::accept(&l, &[(4, 1000)]);
        // Once it has an answer, the client knows the settings too.
        let (id, _) = s.request();
        s.answer(id, b"");
        let (id, f) = s.request();
        assert_eq!(field(&f, "content-length"), "200000");
        let (mut got, mut window, mut all) = (Vec::new(), 1000i64, START_WINDOW);
        loop {
            let (flags, _, b) = s.next(DATA);
            (window, all) = (window - b.len() as i64, all - b.len() as i64);
            assert!(window >= 0 && all >= 0 && !b.is_empty());
            got.extend(b);
            if flags & END_STREAM != 0 {
                break;
            }
            if window == 0 && got.len() < 5000 {
                // A window can grow for all streams at once.
                s.send(SETTINGS, 0, 0, &[&[0, 4][..], &(1000 + got.len() as u32).to_be_bytes()].concat());
                window += 1000;
            } else if window == 0 {
                s.send(WINDOW_UPDATE, 0, id, &30_000u32.to_be_bytes());
                window += 30_000;
            }
            if all < 20_000 {
                s.send(WINDOW_UPDATE, 0, 0, &50_000u32.to_be_bytes());
                all += 50_000;
            }
        }
        s.answer(id, b"ok");
        got
    });
    let body: Vec<u8> = (0..200_000u32).map(|i| (i / 7) as u8).collect();
    c.get(&url).unwrap();
    assert_eq!(c.fetch(&url, &post(body.clone())).unwrap().body, b"ok");
    assert!(t.join().unwrap() == body);
}

#[test]
fn downloads_give_back_the_windows() {
    const SIZE: usize = 40 << 20;
    let (c, url, t) = run(|l| {
        let mut s = Server::accept(&l, &[]);
        let (own, more) = (s.next(SETTINGS).2, s.next(WINDOW_UPDATE).2);
        let start = own.chunks(6).find(|s| s[..2] == [0, 4]).map(|s| number(&s[2..]) as i64).unwrap();
        let (id, _) = s.request();
        s.head(id, 0, &[(":status", "200"), ("content-length", &SIZE.to_string())]);
        let (mut all, mut window, mut left) = (START_WINDOW + number(&more) as i64, start, SIZE);
        while left > 0 {
            while all < MAX_FRAME as i64 || window < MAX_FRAME as i64 {
                let (_, of, n) = s.next(WINDOW_UPDATE);
                *if of == 0 { &mut all } else { &mut window } += number(&n) as i64;
            }
            let n = left.min(MAX_FRAME);
            s.send(DATA, if left == n { END_STREAM } else { 0 }, id, &vec![7; n]);
            (left, all, window) = (left - n, all - n as i64, window - n as i64);
        }
        // Closing with something unread would throw away what is on its way.
        s
    });
    let r = c.get(&url).unwrap();
    assert!(r.body.len() == SIZE && r.body.iter().all(|&b| b == 7));
    drop(t.join().unwrap());
}

#[test]
fn unusual_responses() {
    let (c, url, t) = run(|l| {
        let mut s = Server::accept(&l, &[(1, 0), (99, 5)]);
        s.send(200, 7, 0, b"unknown");
        s.send(PING, 0, 0, b"12345678");
        let (id, _) = s.request();
        s.head(id, 0, &[(":status", "103"), ("link", "x")]);
        // Headers in pieces, with padding and a priority.
        let block = s.encoder.encode(&[(":status", "200"), ("x-long", &"y".repeat(100)), ("set-cookie", "a=b; Path=/"), ("set-cookie", "c=d")]);
        let first = [&[3, 0, 0, 0, 0, 9][..], &block[..5], b"pad"].concat();
        s.send(HEADERS, PADDED | PRIORITY, id, &first);
        s.send(CONTINUATION, 0, id, &block[5..50]);
        s.send(CONTINUATION, END_HEADERS, id, &block[50..]);
        s.send(DATA, PADDED, id, b"\x02hexx");
        s.send(DATA, 0, id, b"y");
        s.head(id, END_STREAM, &[("x-trailer", "1")]);
        // The stream is closed, but this may have been on its way.
        s.send(WINDOW_UPDATE, 0, id, &[0, 0, 0, 1]);
        s.send(RST_STREAM, 0, id, &[0, 0, 0, 0]);
        let (id, f) = s.request();
        // Something else in between, as this side reads slowly.
        s.head(id, END_STREAM, &[(":status", "404"), ("content-length", "77")]);
        let cookies: Vec<_> = f.into_iter().filter(|f| f.0 == "cookie").map(|f| f.1).collect();
        cookies
    });
    let r = c.get(&url).unwrap();
    assert_eq!((r.status, &r.body[..], r.headers.get("x-long").map(str::len), r.headers.get("x-trailer")), (200, &b"hey"[..], Some(100), None));
    let head = Request { method: "HEAD".into(), ..Default::default() };
    assert_eq!(c.fetch(&url, &head).unwrap().status, 404);
    assert_eq!(t.join().unwrap(), ["a=b", "c=d"]);
}

#[test]
fn answers_pings() {
    let (c, url, t) = run(|l| {
        let mut s = Server::accept(&l, &[]);
        let (id, _) = s.request();
        s.send(PING, 0, 0, b"12345678");
        let pong = s.next(PING);
        s.answer(id, b"");
        pong
    });
    c.get(&url).unwrap();
    assert_eq!(t.join().unwrap(), (ACK, 0, b"12345678".to_vec()));
}

#[test]
fn refused_requests_are_repeated() {
    let (c, url, t) = run(|l| {
        let mut s = Server::accept(&l, &[]);
        let (id, _) = s.request();
        s.send(RST_STREAM, 0, id, &REFUSED_STREAM.to_be_bytes());
        let (id, _) = s.request();
        // This one is still answered, the next one goes elsewhere.
        s.send(GOAWAY, 0, 0, &[id.to_be_bytes(), [0; 4]].concat());
        s.answer(id, b"one");
        let mut s = Server::accept(&l, &[]);
        let (id, _) = s.request();
        s.send(GOAWAY, 0, 0, &[[0; 4], [0; 4]].concat());
        let _open = s;
        let mut s = Server::accept(&l, &[]);
        let (again, _) = s.request();
        s.answer(again, b"two");
        (id, again, s)
    });
    assert_eq!(c.fetch(&url, &post(b"x".to_vec())).unwrap().body, b"one");
    assert_eq!(c.fetch(&url, &post(b"x".to_vec())).unwrap().body, b"two");
    let (first, second, _server) = t.join().unwrap();
    assert_eq!((first, second), (1, 1));
}

#[test]
fn broken_connections() {
    let (c, url, t) = run(|l| {
        // The server may have seen these, so only the first can be repeated.
        let mut s = Server::accept(&l, &[]);
        s.request();
        drop(s);
        let mut s = Server::accept(&l, &[]);
        let (id, _) = s.request();
        s.answer(id, b"again");
        s.request();
        drop(s);
        l.set_nonblocking(true).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        l.accept().is_err()
    });
    assert_eq!(c.get(&url).unwrap().body, b"again");
    assert!(c.fetch(&url, &post(b"x".to_vec())).is_err());
    assert!(t.join().unwrap());
}

#[test]
fn falls_back_to_http1() {
    let (c, url, t) = run(|l| {
        let mut s = Server::accept(&l, &[]);
        let (id, _) = s.request();
        s.send(RST_STREAM, 0, id, &HTTP_1_1_REQUIRED.to_be_bytes());
        let (mut tcp, _) = l.accept().unwrap();
        let mut b = [0; 14];
        tcp.read_exact(&mut b).unwrap();
        tcp.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").unwrap();
        std::thread::sleep(Duration::from_millis(100));
        b
    });
    assert_eq!(c.get(&url).unwrap().body, b"ok");
    assert_eq!(&t.join().unwrap(), b"GET / HTTP/1.1");
}

/// What happens to one request after a server does something wrong, and the
/// code with which the client complains.
fn wrong(serve: impl Fn(&mut Server, u32) + Send + 'static) -> (Result<Response, Error>, u8, u32) {
    let (c, url, t) = run(move |l| {
        let mut s = Server::accept(&l, &[]);
        let (id, _) = s.request();
        serve(&mut s, id);
        while let Some((kind, _, _, body)) = s.any() {
            match kind {
                RST_STREAM => return (kind, number(&body)),
                GOAWAY => return (kind, number(&body[4..])),
                _ => {}
            }
        }
        (0, 0)
    });
    let r = c.fetch(&url, &Request { cache: CacheMode::NoStore, ..Default::default() });
    let (kind, code) = t.join().unwrap();
    (r, kind, code)
}

#[test]
fn mistakes_of_servers() {
    let streams: [&[(&str, &str)]; 7] = [
        &[("x", "y")],
        &[(":status", "20")],
        &[("x", "y"), (":status", "200")],
        &[(":status", "200"), ("Upper", "case")],
        &[(":status", "200"), ("connection", "close")],
        &[(":status", "200"), (":path", "/")],
        &[(":status", "200"), ("content-length", "5")],
    ];
    for fields in streams {
        let (r, kind, code) = wrong(move |s, id| {
            s.head(id, 0, fields);
            s.send(DATA, END_STREAM, id, b"four");
        });
        assert!(r.is_err(), "{fields:?}");
        assert_eq!((kind, code), (RST_STREAM, PROTOCOL_ERROR), "{fields:?}");
    }
    type Act = fn(&mut Server, u32);
    let connections: [(Act, u32); 9] = [
        (|s, id| s.send(HEADERS, END_HEADERS, id, &[0x80]), COMPRESSION_ERROR),
        (|s, id| s.send(CONTINUATION, 0, id, &[]), PROTOCOL_ERROR),
        (|s, id| s.send(PUSH_PROMISE, 0, id, &[0; 4]), PROTOCOL_ERROR),
        (|s, _| s.send(DATA, 0, 2, &[]), PROTOCOL_ERROR),
        (|s, _| s.send(SETTINGS, 0, 0, &[0; 5]), FRAME_SIZE_ERROR),
        (|s, _| s.send(WINDOW_UPDATE, 0, 0, &[0x7f, 255, 255, 255]), FLOW_CONTROL_ERROR),
        (|s, _| s.send(PING, 0, 0, &[0; 7]), FRAME_SIZE_ERROR),
        (|s, id| s.send(DATA, 0, id, &[0; MAX_FRAME + 1]), FRAME_SIZE_ERROR),
        (|s, id| {
            s.send(HEADERS, 0, id, &[]);
            for _ in 0..20 {
                s.send(CONTINUATION, 0, id, &[0; MAX_FRAME]);
            }
        }, ENHANCE_YOUR_CALM),
    ];
    for (i, (act, code)) in connections.into_iter().enumerate() {
        let (r, kind, got) = wrong(act);
        assert!(r.is_err(), "{i}");
        // A server that still writes may never see the goodbye.
        assert!((kind, got) == (GOAWAY, code) || code == ENHANCE_YOUR_CALM && kind == 0, "{i}: {kind} {got}");
    }
}

#[test]
fn answers_before_the_end_of_an_upload() {
    let (c, url, t) = run(|l| {
        let mut s = Server::accept(&l, &[]);
        let (id, _) = s.request();
        s.head(id, END_STREAM, &[(":status", "413")]);
        s.next(RST_STREAM).2
    });
    assert_eq!(c.fetch(&url, &post(vec![0; 1 << 20])).unwrap().status, 413);
    assert_eq!(t.join().unwrap(), [0; 4]);
}
