use super::*;
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Serves scripted responses, one connection per inner list, and returns the
/// requests that were received.
fn serve(script: Vec<Vec<Vec<u8>>>) -> (Url, std::thread::JoinHandle<Vec<String>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/dir/page?q=1#frag", l.local_addr().unwrap())).unwrap();
    let t = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for responses in script {
            let (s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s);
            for body in responses {
                let mut req = String::new();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    if let Some(v) = line.strip_prefix("Content-Length: ") {
                        length = v.trim().parse().unwrap();
                    }
                    req.push_str(&line);
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let mut b = vec![0; length];
                r.read_exact(&mut b).unwrap();
                req.push_str(&String::from_utf8(b).unwrap());
                seen.push(req);
                r.get_mut().write_all(&body).unwrap();
            }
        }
        seen
    });
    (url, t)
}

fn text(s: &str) -> Vec<u8> {
    s.replace('\n', "\r\n").into_bytes()
}

#[test]
fn keep_alive_chunked_and_cookies() {
    let (url, t) = serve(vec![vec![
        text("HTTP/1.1 103 Early Hints\nLink: x\n\nHTTP/1.1 200 OK\nSet-Cookie: a=b\nTransfer-Encoding: chunked\n\n5;x=y\nhello\n6\n world\n0\nTrailer: 1\n\n"),
        text("HTTP/1.1 200 OK\nContent-Length: 2\n\nok"),
    ]]);
    let c = Client::new();
    assert_eq!(c.get(&url).unwrap().body, b"hello world");
    assert_eq!(c.get(&url).unwrap().body, b"ok");
    let seen = t.join().unwrap();
    assert!(seen[0].starts_with("GET /dir/page?q=1 HTTP/1.1\r\nHost: 127.0.0.1:"), "{}", seen[0]);
    assert!(!seen[0].contains("Cookie") && seen[1].contains("\r\nCookie: a=b\r\n"));
}

#[test]
fn redirects() {
    let (url, t) = serve(vec![
        vec![text("HTTP/1.1 302 Found\nLocation: ../next\nConnection: close\nContent-Length: 0\n\n")],
        vec![text("HTTP/1.0 200 OK\n\nuntil close")],
    ]);
    let r = Request { method: "POST".into(), body: b"x=1".to_vec(), ..Request::default() };
    let r = Client::new().fetch(&url, &r).unwrap();
    assert_eq!((r.url.pathname().as_str(), r.url.fragment.as_deref()), ("/next", Some("frag")));
    assert_eq!(r.body, b"until close");
    let seen = t.join().unwrap();
    assert!(seen[0].starts_with("POST ") && seen[0].ends_with("x=1"));
    assert!(seen[1].starts_with("GET /next ") && !seen[1].contains("Content-Length"));
}

#[test]
fn compression() {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(b"squeezed").unwrap();
    let body = gz.finish().unwrap();
    let mut res = text(&format!("HTTP/1.1 200 OK\nContent-Encoding: gzip\nContent-Length: {}\n\n", body.len()));
    res.extend(body);
    let (url, t) = serve(vec![vec![res]]);
    assert_eq!(Client::new().get(&url).unwrap().body, b"squeezed");
    t.join().unwrap();
}

#[test]
fn stale_connections_are_retried() {
    let ok = || text("HTTP/1.1 200 OK\nContent-Length: 2\n\nok");
    // Each connection closes after one response without saying so.
    let (url, t) = serve(vec![vec![ok()], vec![ok()]]);
    let c = Client::new();
    c.get(&url).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(c.get(&url).unwrap().body, b"ok");
    t.join().unwrap();
}

#[test]
fn bad_responses() {
    for bad in ["nonsense\n\n", "HTTP/1.1 200 OK\nContent-Length: 10\n\nshort", "HTTP/1.1 200 OK\nTransfer-Encoding: chunked\n\nzz\n"] {
        let (url, t) = serve(vec![vec![text(bad)]]);
        assert!(Client::new().get(&url).is_err(), "{bad}");
        t.join().unwrap();
    }
}

#[test]
fn referrers() {
    let u = |s| Url::parse(s).unwrap();
    let from = u("https://user:pw@a.com/p?q#f");
    assert_eq!(referrer(&from, &u("https://a.com/x"), ReferrerPolicy::default()).as_deref(), Some("https://a.com/p?q"));
    assert_eq!(referrer(&from, &u("https://b.com/x"), ReferrerPolicy::default()).as_deref(), Some("https://a.com/"));
    assert_eq!(referrer(&from, &u("http://a.com/x"), ReferrerPolicy::default()), None);
    assert_eq!(referrer(&from, &u("http://b.com/x"), ReferrerPolicy::UnsafeUrl).as_deref(), Some("https://a.com/p?q"));
    assert_eq!(referrer(&from, &u("https://a.com/x"), ReferrerPolicy::Origin).as_deref(), Some("https://a.com/"));
    assert_eq!(referrer(&from, &u("https://a.com/x"), ReferrerPolicy::from_header("no-referrer, what").unwrap()), None);
}

#[test]
fn file_urls() {
    let u = |s| Url::parse(s).unwrap();
    if cfg!(windows) {
        assert_eq!(file_path(&u("file:///C:/a%20b/c.html")), Some("C:\\a b\\c.html".into()));
        assert_eq!(file_path(&u("file:////server/share/x")), None);
    }
    assert_eq!(file_path(&u("file://server/share/x")), None);
}

/// Runs a server that counts its requests and answers each one by its path
/// and validators.
fn counting(answer: fn(&str) -> String) -> (Url, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", l.local_addr().unwrap())).unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let mut r = BufReader::new(s.unwrap());
            let mut req = String::new();
            while !req.ends_with("\r\n\r\n") && r.read_line(&mut req).unwrap() > 0 {}
            seen.fetch_add(1, Ordering::SeqCst);
            r.get_mut().write_all(&text(&format!("{}\n\n", answer(&req)))).unwrap();
        }
    });
    (url, count)
}

#[test]
fn caching() {
    let (url, count) = counting(|req| {
        if req.contains("If-None-Match: \"v1\"\r\n") {
            return "HTTP/1.1 304 Not Modified\nConnection: close\nX-New: 1".into();
        }
        let extra = match req.split(' ').nth(1).unwrap() {
            "/fresh" => "Cache-Control: max-age=100",
            "/etag" => "ETag: \"v1\"\nCache-Control: no-cache",
            "/moved" => return "HTTP/1.1 301 Moved\nConnection: close\nLocation: /fresh".into(),
            _ => "Cache-Control: no-store",
        };
        format!("HTTP/1.1 200 OK\nConnection: close\n{extra}\nContent-Length: 0")
    });
    let c = Client::new();
    let ask = |method: &str, path: &str, cache| {
        let before = count.load(Ordering::SeqCst);
        let r = c.fetch(&url.join(path).unwrap(), &Request { method: method.into(), cache, ..Request::default() });
        (r.map(|r| (r.status, r.headers.get("x-new").is_some())).ok(), count.load(Ordering::SeqCst) - before)
    };
    let ok = Some((200, false));
    use CacheMode::*;
    assert_eq!(ask("GET", "/fresh", OnlyIfCached), (None, 0));
    assert_eq!(ask("GET", "/moved", Default), (ok, 2));
    assert_eq!(ask("GET", "/moved", Default), (ok, 0));
    assert_eq!(ask("GET", "/fresh", NoStore), (ok, 1));
    assert_eq!(ask("GET", "/fresh", Reload), (ok, 1));
    assert_eq!(ask("GET", "/fresh", OnlyIfCached), (ok, 0));
    assert_eq!(ask("POST", "/fresh", Default), (ok, 1));
    assert_eq!(ask("GET", "/fresh", Default), (ok, 1));
    assert_eq!(ask("GET", "/etag", Default), (ok, 1));
    assert_eq!(ask("GET", "/etag", Default), (Some((200, true)), 1));
    assert_eq!(ask("GET", "/etag", ForceCache), (Some((200, true)), 0));
    assert_eq!(ask("GET", "/other", Default), (ok, 1));
    assert_eq!(ask("GET", "/other", Default), (ok, 1));
}

/// Asks real servers, whose addresses are in `RUSTIUM_LIVE`, several times,
/// and shows how: `cargo test -p rustium-net live -- --ignored --nocapture`.
#[test]
#[ignore = "needs the network"]
fn live() {
    let c = Client::new();
    for u in std::env::var("RUSTIUM_LIVE").unwrap_or_default().split_whitespace() {
        let url = Url::parse(u).unwrap();
        for _ in 0..5 {
            let r = c.fetch(&url, &Request { method: "GET".into(), cache: CacheMode::NoStore, ..Default::default() });
            let t = r.as_ref().ok().and_then(|r| r.timing.clone());
            let marks = MARKS.with(|m| m.get());
            println!("{u} {:?} {} {:?}", r.map(|r| (r.status, r.body.len())), marks.protocol, t.map(|t| t.end - t.fetch));
            std::thread::sleep(Duration::from_millis(400));
        }
    }
}
