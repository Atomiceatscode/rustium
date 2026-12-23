//! Networking: fetching `http`, `https`, `file`, `data` and `about` URLs.
//!
//! The client is blocking and can be shared between threads. It speaks
//! HTTP/1.1 (RFC 9112) with keep-alive and HTTP/2 (RFC 9113), and keeps a
//! cache, cookies and HSTS in memory. HTTP/3 is not implemented. Cross-origin
//! checks are up to the caller.

pub mod blobs;
mod cache;
pub mod coding;
mod cookies;
pub mod data;
mod h2;
mod hpack;
mod hsts;
pub mod parts;
mod pool;
mod socket;
pub mod text;

pub use cache::CacheMode;
pub use socket::{Socket, SocketEvent};
pub use text::{decode_css, decode_sheet, decode_xml, mime_essence};

use cache::{Cache, Found};
use cookies::{From, Jar};
use hsts::Hsts;
use parts::Passer;
use pool::{Lane, Pool};
use rustium_url::Url;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Rustium/0.1";

const MAX_REDIRECTS: usize = 20;
const MAX_HEAD: u64 = 256 * 1024;
const MAX_BODY: u64 = 512 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a server can think, and then pause within a body.
const HEAD_TIMEOUT: Duration = Duration::from_secs(60);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// How often a request is sent when connections turn out to be closed.
const ATTEMPTS: usize = 4;

/// Ports of other protocols (Fetch, "port blocking"), in order: a page must
/// not be able to talk to a mail or IRC server in the user's name.
const BLOCKED_PORTS: [u16; 83] = [
    0, 1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42, 43, 53, 69, 77, 79, 87, 95, 101, 102, 103, 104, 109,
    110, 111, 113, 115, 117, 119, 123, 135, 137, 139, 143, 161, 179, 389, 427, 465, 512, 513, 514, 515, 526, 530, 531,
    532, 540, 548, 554, 556, 563, 587, 601, 636, 989, 990, 993, 995, 1719, 1720, 1723, 2049, 3659, 4045, 4190, 5060,
    5061, 6000, 6566, 6665, 6666, 6667, 6668, 6669, 6679, 6697, 10080,
];

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Tls(rustls::Error),
    /// The server's reply was not valid HTTP.
    Protocol(&'static str),
    TooManyRedirects,
    /// A policy of the page forbids it.
    Blocked,
    UnsupportedScheme(String),
    /// A port that belongs to another protocol.
    BlockedPort(u16),
    BadUrl,
    /// The request wanted only what is in the cache.
    NotCached,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Tls(e) => write!(f, "secure connection failed: {e}"),
            Error::Protocol(m) => write!(f, "invalid response: {m}"),
            Error::TooManyRedirects => f.write_str("too many redirects"),
            Error::Blocked => f.write_str("blocked by a policy"),
            Error::UnsupportedScheme(s) => write!(f, "cannot open {s}: URLs"),
            Error::BlockedPort(p) => write!(f, "port {p} is not used for the web"),
            Error::BadUrl => f.write_str("invalid URL"),
            Error::NotCached => f.write_str("the cache does not have it"),
        }
    }
}
impl std::error::Error for Error {}
impl std::convert::From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        // rustls reports certificate problems through I/O errors.
        match e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>()) {
            Some(t) => Error::Tls(t.clone()),
            None => Error::Io(e),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Headers(pub Vec<(String, String)>);

impl Headers {
    /// The first value of a header, matched case-insensitively.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|h| h.0.eq_ignore_ascii_case(name)).map(|h| h.1.as_str())
    }
    /// All values of a header, as one list.
    pub fn all(&self, name: &str) -> Option<String> {
        let l: Vec<&str> = self.0.iter().filter(|h| h.0.eq_ignore_ascii_case(name)).map(|h| h.1.as_str()).collect();
        (!l.is_empty()).then(|| l.join(", "))
    }
    fn has_token(&self, name: &str, token: &str) -> bool {
        self.0
            .iter()
            .filter(|h| h.0.eq_ignore_ascii_case(name))
            .flat_map(|h| h.1.split(','))
            .any(|t| t.trim().eq_ignore_ascii_case(token))
    }
}

#[derive(Clone, Debug)]
pub struct Response {
    /// The URL after redirects.
    pub url: Url,
    pub status: u16,
    pub headers: Headers,
    pub body: Vec<u8>,
    /// What the last request told about where it came from.
    pub referrer: Option<String>,
}

impl Response {
    pub fn content_type(&self) -> &str {
        self.headers.get("content-type").unwrap_or("")
    }
    fn local(url: &Url, content_type: &str, body: Vec<u8>) -> Self {
        let headers = Headers(vec![("Content-Type".into(), content_type.into())]);
        Response { url: url.clone(), status: 200, headers, body, referrer: None }
    }
}

/// How much a request tells about the page that it comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReferrerPolicy {
    NoReferrer,
    NoReferrerWhenDowngrade,
    Origin,
    OriginWhenCrossOrigin,
    SameOrigin,
    StrictOrigin,
    #[default]
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}
impl ReferrerPolicy {
    pub fn parse(s: &str) -> Option<ReferrerPolicy> {
        use ReferrerPolicy::*;
        Some(match s.trim_matches([' ', '\t', '\n', '\r', '\x0c']).to_ascii_lowercase().as_str() {
            "no-referrer" => NoReferrer,
            "no-referrer-when-downgrade" => NoReferrerWhenDowngrade,
            "origin" => Origin,
            "origin-when-cross-origin" => OriginWhenCrossOrigin,
            "same-origin" => SameOrigin,
            "strict-origin" => StrictOrigin,
            "strict-origin-when-cross-origin" => StrictOriginWhenCrossOrigin,
            "unsafe-url" => UnsafeUrl,
            _ => return None,
        })
    }
    /// The last one that is known in a list.
    pub fn from_header(list: &str) -> Option<ReferrerPolicy> {
        list.split(',').filter_map(ReferrerPolicy::parse).next_back()
    }
}

/// Decides whether a request may go on to another address.
#[derive(Clone)]
pub struct Guard(pub std::sync::Arc<dyn Fn(&Url) -> bool + Send + Sync>);
impl std::fmt::Debug for Guard {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Guard")
    }
}

#[derive(Clone, Debug, Default)]
pub struct Request {
    /// `GET` when empty.
    pub method: String,
    /// Extra headers, such as `Accept`.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub referrer: Option<Url>,
    /// How much of it is sent. Redirects can change it.
    pub policy: ReferrerPolicy,
    /// Asked before each redirect is followed.
    pub guard: Option<Guard>,
    /// Neither sends cookies nor keeps the ones that come back.
    pub anonymous: bool,
    /// Redirects are returned as they are instead of being followed.
    pub keep_redirects: bool,
    pub cache: CacheMode,
    /// The response becomes the page itself, which lets some cookies follow
    /// links from other sites.
    pub navigation: bool,
    /// Who gets the body while it loads.
    pub sink: Option<parts::Sink>,
}

type Fields = Vec<(String, String)>;
type Origin = (bool, String, u16);

pub struct Client {
    pool: Pool,
    cookies: Mutex<Jar>,
    cache: Mutex<Cache>,
    hsts: Mutex<Hsts>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

enum Stream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Stream {
    fn tcp(&self) -> &TcpStream {
        match self {
            Stream::Plain(s) => s,
            Stream::Tls(s) => &s.sock,
        }
    }
}
impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s) => match s.read(buf) {
                // Many servers close without the TLS closing alert. Lengths
                // are checked wherever the protocol gives one.
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(0),
                r => r,
            },
        }
    }
}
impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

struct Connection(BufReader<Stream>);

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    pub fn new() -> Self {
        let mut roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        // Certificates of the user's own, for tests and companies.
        if let Some(path) = std::env::var_os("SSL_CERT_FILE") {
            use rustls::pki_types::{pem::PemObject, CertificateDer};
            if let Ok(all) = CertificateDer::pem_file_iter(path) {
                roots.add_parsable_certificates(all.flatten());
            }
        }
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("the provider supports the default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        Client { pool: Pool::new(tls), cookies: Mutex::default(), cache: Mutex::default(), hsts: Mutex::default() }
    }

    /// What `document.cookie` shows for a page.
    pub fn script_cookies(&self, url: &Url) -> String {
        lock(&self.cookies).header(url, From::Script).unwrap_or_default()
    }
    /// Sets a cookie from a script.
    pub fn set_script_cookie(&self, url: &Url, cookie: &str) {
        lock(&self.cookies).store(url, cookie, From::Script);
    }

    pub fn get(&self, url: &Url) -> Result<Response, Error> {
        self.fetch(url, &Request::default())
    }

    /// Fetches a URL, following redirects.
    pub fn fetch(&self, url: &Url, request: &Request) -> Result<Response, Error> {
        let mut url = url.clone();
        let mut request = request.clone();
        if request.method.is_empty() {
            request.method = "GET".into();
        }
        for _ in 0..=MAX_REDIRECTS {
            lock(&self.hsts).upgrade(&mut url, SystemTime::now());
            match url.scheme.as_str() {
                "http" | "https" => {}
                "data" => {
                    let (mime, body) = data::parse(&url).ok_or(Error::BadUrl)?;
                    return Ok(Response::local(&url, &mime, body));
                }
                "file" => return fetch_file(&url),
                "blob" => return fetch_blob(&url, &request),
                "about" => return Ok(Response::local(&url, "text/html;charset=utf-8", Vec::new())),
                s => return Err(Error::UnsupportedScheme(s.to_string())),
            }
            let mut r = self.exchange(&url, &request)?;
            r.referrer = request.referrer.as_ref().and_then(|from| referrer(from, &url, request.policy));
            let location = match r.status {
                301 | 302 | 303 | 307 | 308 => r.headers.get("location"),
                _ => None,
            };
            let Some(location) = location.filter(|_| !request.keep_redirects) else {
                return Ok(r);
            };
            // Header bytes outside ASCII are read as UTF-8 where possible.
            let mut next = url.join(location).map_err(|_| Error::BadUrl)?;
            if !matches!(next.scheme.as_str(), "http" | "https") {
                return Err(Error::UnsupportedScheme(next.scheme));
            }
            if next.fragment.is_none() {
                next.fragment = url.fragment.clone();
            }
            let is_post = request.method == "POST";
            if (r.status == 303 && request.method != "HEAD") || (matches!(r.status, 301 | 302) && is_post) {
                request.method = "GET".into();
                request.body.clear();
                request.headers.retain(|h| !h.0.to_ascii_lowercase().starts_with("content-"));
            }
            if origin(&next)? != origin(&url)? {
                request.headers.retain(|h| !h.0.eq_ignore_ascii_case("authorization"));
            }
            if let Some(p) = r.headers.all("referrer-policy").and_then(|p| ReferrerPolicy::from_header(&p)) {
                request.policy = p;
            }
            if request.guard.as_ref().is_some_and(|g| !(g.0)(&next)) {
                return Err(Error::Blocked);
            }
            url = next;
        }
        Err(Error::TooManyRedirects)
    }

    /// One request and response, without following redirects. The body comes
    /// unpacked, from the server or the cache.
    fn exchange(&self, url: &Url, request: &Request) -> Result<Response, Error> {
        let from = source(url, request);
        let mut fields = self.fields(url, request, from);
        let has = |fields: &Fields, names: &[&str]| fields.iter().any(|f| names.iter().any(|n| f.0.eq_ignore_ascii_case(n)));
        let is_get = request.method == "GET";
        // Those who ask with conditions of their own do their own caching.
        let own = has(&fields, &["if-none-match", "if-modified-since", "if-match", "if-unmodified-since", "if-range", "range"]);
        let mode = if own { CacheMode::NoStore } else { request.cache };
        let mut add = |name: &str, value: &str| {
            if !has(&fields, &[name]) {
                fields.push((name.into(), value.into()));
            }
        };
        match request.cache {
            CacheMode::NoStore | CacheMode::Reload => {
                add("Pragma", "no-cache");
                add("Cache-Control", "no-cache");
            }
            CacheMode::NoCache => add("Cache-Control", "max-age=0"),
            _ => {}
        }
        let make = |(status, headers, body)| Response { url: url.clone(), status, headers, body, referrer: None };
        let asked = SystemTime::now();
        let found = if is_get { lock(&self.cache).find(url, request.anonymous, &fields, mode, asked) } else { Found::Nothing };
        let mut stale = None;
        match found {
            Found::Fresh(e) => return Ok(make((e.status, e.headers.clone(), e.body.clone()))),
            Found::Stale(e) if !e.conditions().is_empty() => stale = Some(e),
            _ if mode == CacheMode::OnlyIfCached => return Err(Error::NotCached),
            _ => {}
        }
        let sent = match &stale {
            Some(e) => fields.iter().cloned().chain(e.conditions()).collect(),
            None => fields.clone(),
        };
        let mut to = request.sink.as_ref().map(|s| Passer::new(s, url, is_get && mode != CacheMode::NoStore));
        let (status, headers, body) = self.send(url, request, &sent, &mut to)?;
        let now = SystemTime::now();
        if !request.anonymous {
            let mut jar = lock(&self.cookies);
            for (_, v) in headers.0.iter().filter(|h| h.0.eq_ignore_ascii_case("set-cookie")) {
                jar.store(url, v, from);
            }
        }
        if let Some(v) = headers.get("strict-transport-security") {
            lock(&self.hsts).note(url, v, now);
        }
        if let Some(e) = stale.filter(|_| status == 304) {
            return Ok(make(lock(&self.cache).refresh(url, request.anonymous, &fields, &e, &headers, asked, now)));
        }
        let begun = to.as_ref().is_some_and(|t| t.begun());
        let copy = to.and_then(|t| t.copy);
        let body = match if begun { Ok(Vec::new()) } else { decode_content(&headers, body) } {
            // Nobody reads the bodies of redirects.
            Err(_) if (300..400).contains(&status) => Vec::new(),
            r => r?,
        };
        if is_get && mode != CacheMode::NoStore {
            let whole = if begun { copy.as_ref() } else { Some(&body) };
            if let Some(b) = whole {
                lock(&self.cache).store(url, request.anonymous, &fields, status, &headers, b, asked, now);
            }
        } else if !matches!(request.method.as_str(), "GET" | "HEAD" | "OPTIONS" | "TRACE") && (200..400).contains(&status) {
            // It may have changed what we know.
            let mut cache = lock(&self.cache);
            cache.forget(url);
            for name in ["location", "content-location"] {
                let other = headers.get(name).and_then(|l| url.join(l).ok());
                if let Some(u) = other.filter(|u| u.origin() == url.origin()) {
                    cache.forget(&u);
                }
            }
        }
        Ok(make((status, headers, body)))
    }

    /// Asks the server, again if that is safe when a connection breaks.
    fn send(&self, url: &Url, request: &Request, fields: &Fields, to: &mut Option<Passer>) -> Result<(u16, Headers, Vec<u8>), Error> {
        let origin = origin(url)?;
        let harmless = matches!(request.method.as_str(), "GET" | "HEAD" | "OPTIONS" | "TRACE" | "PUT" | "DELETE");
        let mut last = Error::BadUrl;
        for _ in 0..ATTEMPTS {
            match self.pool.lane(&origin)? {
                Lane::Shared(s) => {
                    let own = h2_fields(url, request, fields);
                    let own: Vec<(&str, &str)> = own.iter().map(|f| (&*f.0, &*f.1)).collect();
                    let f = match s.exchange(&own, &request.body, to) {
                        Ok(r) => return Ok(r),
                        Err(f) => f,
                    };
                    // A server that makes mistakes would make them again.
                    let begun = to.as_ref().is_some_and(|t| t.begun());
                    let invalid = matches!(&f.error, Error::Io(e) if e.kind() == io::ErrorKind::InvalidData);
                    match f.again {
                        _ if begun => return Err(f.error),
                        h2::Again::Always => {}
                        h2::Again::IfHarmless if harmless && !invalid => {}
                        h2::Again::Http1 => self.pool.only_http1(&origin),
                        _ => return Err(f.error),
                    }
                    last = f.error;
                }
                Lane::Own(c, reused) => {
                    let head = request_head(url, request, fields);
                    match self.exchange_on(c, request, &head, &origin, to) {
                        // The server may have closed an idle connection.
                        Err(Error::Io(e)) if !to.as_ref().is_some_and(|t| t.begun()) && reused && harmless && !is_timeout(&e) => last = Error::Io(e),
                        r => return r,
                    }
                }
            }
        }
        Err(last)
    }

    /// The header fields that do not depend on the version of HTTP.
    fn fields(&self, url: &Url, r: &Request, from: From) -> Fields {
        let mut fields = Fields::new();
        let mut add = |name: &str, value: &str| {
            // Values never contain line breaks, which would split the request.
            if !value.contains(['\r', '\n', '\0']) && !name.contains(['\r', '\n', ':', ' ', '\0']) && !name.is_empty() {
                fields.push((name.into(), value.into()));
            }
        };
        add("User-Agent", USER_AGENT);
        if !r.headers.iter().any(|h| h.0.eq_ignore_ascii_case("accept")) {
            add("Accept", "*/*");
        }
        add("Accept-Encoding", "gzip, deflate, br");
        add("Accept-Language", "en-US,en;q=0.9");
        for (n, v) in &r.headers {
            add(n, v);
        }
        if let Some(v) = r.referrer.as_ref().and_then(|from| referrer(from, url, r.policy)) {
            add("Referer", &v);
        }
        if let Some(c) = (!r.anonymous).then(|| lock(&self.cookies).header(url, from)).flatten() {
            add("Cookie", &c);
        }
        fields
    }

    fn exchange_on(&self, mut c: Connection, request: &Request, head: &[u8], origin: &Origin, to: &mut Option<Passer>) -> Result<(u16, Headers, Vec<u8>), Error> {
        let w = c.0.get_mut();
        w.tcp().set_read_timeout(Some(HEAD_TIMEOUT))?;
        // Small bodies travel with the headers.
        let sent = if request.body.len() < 16 * 1024 {
            w.write_all(&[head, &request.body].concat())
        } else {
            w.write_all(head).and_then(|_| w.write_all(&request.body))
        };
        let sent = sent.and_then(|_| w.flush());
        // Skip interim responses such as 103 Early Hints.
        let (status, headers, http11) = loop {
            let h = match (read_head(&mut c.0), &sent) {
                (Ok(h), _) => h,
                // A server can refuse a body before it has all of it. Only
                // without an answer is it an error that we could not send.
                (Err(_), Err(e)) => return Err(io::Error::new(e.kind(), e.to_string()).into()),
                (Err(e), _) => return Err(e),
            };
            if !(100..200).contains(&h.0) {
                break h;
            }
            if h.0 == 101 {
                return Err(Error::Protocol("unexpected protocol switch"));
            }
        };
        c.0.get_ref().tcp().set_read_timeout(Some(READ_TIMEOUT))?;
        let (body, delimited) = match to {
            Some(to) => parts::pass_body(&mut c.0, &request.method, status, &headers, to)?,
            None => read_body(&mut c.0, &request.method, status, &headers)?,
        };
        let keep = sent.is_ok() && delimited && !headers.has_token("connection", "close")
            && (http11 || headers.has_token("connection", "keep-alive"));
        if keep && c.0.buffer().is_empty() {
            // `Keep-Alive: timeout=5` tells how long it will be there.
            let limit = headers.get("keep-alive").and_then(|k| {
                let t = k.split([',', ';']).find_map(|p| p.trim().strip_prefix("timeout="))?;
                t.trim().parse().ok().map(Duration::from_secs)
            });
            self.pool.give_back(origin, c, limit);
        }
        Ok((status, headers, body))
    }
}

fn is_timeout(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock)
}

/// How a request looks to the cookies of its target.
fn source(url: &Url, r: &Request) -> From {
    match &r.referrer {
        // Empty pages belong to the one that made them.
        Some(p) if p.scheme != "about" && !cookies::same_site(p, url) => {
            let harmless = matches!(r.method.as_str(), "GET" | "HEAD" | "OPTIONS" | "TRACE");
            if r.navigation { From::Link(harmless) } else { From::OtherSite }
        }
        _ => From::SameSite,
    }
}

fn authority(url: &Url) -> String {
    match url.port {
        Some(p) => format!("{}:{p}", url.host_str()),
        None => url.host_str(),
    }
}

fn has_length(r: &Request) -> bool {
    !r.body.is_empty() || matches!(r.method.as_str(), "POST" | "PUT" | "PATCH")
}

/// The start of a request in HTTP/1.1.
fn request_head(url: &Url, r: &Request, fields: &Fields) -> Vec<u8> {
    let mut head = format!("{} {} HTTP/1.1\r\nHost: {}\r\nConnection: keep-alive\r\n", r.method, url.request_target(), authority(url));
    for (n, v) in fields {
        head.push_str(&format!("{n}: {v}\r\n"));
    }
    if has_length(r) {
        head.push_str(&format!("Content-Length: {}\r\n", r.body.len()));
    }
    head.push_str("\r\n");
    head.into_bytes()
}

/// The fields of a request as HTTP/2 wants them (RFC 9113 §8.3.1).
fn h2_fields(url: &Url, r: &Request, fields: &Fields) -> Fields {
    let first = [(":method", r.method.clone()), (":authority", authority(url)), (":scheme", url.scheme.clone()), (":path", url.request_target())];
    let mut out: Fields = first.map(|(k, v)| (k.to_string(), v)).to_vec();
    for (n, v) in fields {
        let n = n.to_ascii_lowercase();
        match &*n {
            "connection" | "keep-alive" | "proxy-connection" | "transfer-encoding" | "upgrade" | "te" | "host" => {}
            // One by one, most of them are the same in the next request.
            "cookie" => out.extend(v.split("; ").map(|c| (n.clone(), c.to_string()))),
            _ => out.push((n, v.trim().to_string())),
        }
    }
    if has_length(r) {
        out.push(("content-length".into(), r.body.len().to_string()));
    }
    out
}

/// Header bytes are UTF-8, or else Latin-1, which cannot fail.
fn text_of(b: Vec<u8>) -> String {
    String::from_utf8(b).unwrap_or_else(|e| e.into_bytes().iter().map(|&b| b as char).collect())
}

fn origin(url: &Url) -> Result<Origin, Error> {
    let secure = url.scheme == "https";
    let host = url.host_str();
    if host.is_empty() {
        return Err(Error::BadUrl);
    }
    Ok((secure, host, url.port.unwrap_or(if secure { 443 } else { 80 })))
}

/// The `Referer` value for a request.
pub fn referrer(from: &Url, to: &Url, policy: ReferrerPolicy) -> Option<String> {
    use ReferrerPolicy::*;
    if !matches!(from.scheme.as_str(), "http" | "https") {
        return None;
    }
    let mut from = from.without_fragment();
    from.username.clear();
    from.password.clear();
    let same = origin(&from).ok()? == origin(to).ok()?;
    let unsafer = is_trustworthy(&from) && !is_trustworthy(to);
    let whole = match policy {
        NoReferrer => return None,
        NoReferrerWhenDowngrade | StrictOrigin if unsafer => return None,
        SameOrigin if !same => return None,
        StrictOriginWhenCrossOrigin if !same && unsafer => return None,
        NoReferrerWhenDowngrade | SameOrigin | UnsafeUrl => true,
        Origin | StrictOrigin => false,
        OriginWhenCrossOrigin | StrictOriginWhenCrossOrigin => same,
    };
    let text = from.to_string();
    if whole && text.len() <= 4096 {
        return Some(text);
    }
    from.query = None;
    from.path = rustium_url::Path::List(vec![String::new()]);
    Some(from.to_string())
}
/// Whether nobody on the way can change what comes from an address.
pub fn is_trustworthy(url: &Url) -> bool {
    let host = url.host_str();
    matches!(url.scheme.as_str(), "https" | "wss" | "file" | "about" | "data")
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.starts_with("127.") && host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        || host == "[::1]"
}

/// Reads a line, without its terminator, against a byte budget.
fn read_line(r: &mut impl BufRead, budget: &mut u64) -> Result<Vec<u8>, Error> {
    let mut line = Vec::new();
    let n = r.take(*budget).read_until(b'\n', &mut line)?;
    *budget -= n as u64;
    if line.pop() != Some(b'\n') {
        if n == 0 {
            return Err(Error::Io(io::ErrorKind::UnexpectedEof.into()));
        }
        return Err(Error::Protocol("headers too long or truncated"));
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(line)
}

fn read_head(r: &mut impl BufRead) -> Result<(u16, Headers, bool), Error> {
    let mut budget = MAX_HEAD;
    let status = read_line(r, &mut budget)?;
    let status = String::from_utf8_lossy(&status).into_owned();
    let mut parts = status.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        return Err(Error::Protocol("not an HTTP/1 response"));
    }
    let code = parts.next().and_then(|c| c.parse().ok()).ok_or(Error::Protocol("bad status line"))?;
    let mut headers = Headers::default();
    loop {
        let line = read_line(r, &mut budget)?;
        if line.is_empty() {
            return Ok((code, headers, version != "HTTP/1.0"));
        }
        let line = text_of(line);
        if line.starts_with([' ', '\t']) {
            // Obsolete line folding.
            if let Some(last) = headers.0.last_mut() {
                last.1.push(' ');
                last.1.push_str(line.trim());
            }
            continue;
        }
        if let Some((n, v)) = line.split_once(':') {
            headers.0.push((n.trim().to_string(), v.trim().to_string()));
        }
    }
}

/// Reads a message body. The flag says whether its end was marked, so that
/// the connection can be used again.
fn read_body(r: &mut impl BufRead, method: &str, status: u16, h: &Headers) -> Result<(Vec<u8>, bool), Error> {
    if method == "HEAD" || matches!(status, 204 | 304) {
        return Ok((Vec::new(), true));
    }
    let mut body = Vec::new();
    if h.has_token("transfer-encoding", "chunked") {
        loop {
            let line = read_line(r, &mut 4096)?;
            let line = String::from_utf8_lossy(&line);
            let size = line.split(';').next().unwrap_or("").trim();
            let size = u64::from_str_radix(size, 16).map_err(|_| Error::Protocol("bad chunk size"))?;
            if size == 0 {
                // Trailers are discarded.
                let mut budget = MAX_HEAD;
                while !read_line(r, &mut budget)?.is_empty() {}
                return Ok((body, true));
            }
            if size > MAX_BODY || body.len() as u64 + size > MAX_BODY {
                return Err(Error::Protocol("body too large"));
            }
            if r.take(size).read_to_end(&mut body)? as u64 != size {
                return Err(Error::Io(io::ErrorKind::UnexpectedEof.into()));
            }
            if !read_line(r, &mut 16)?.is_empty() {
                return Err(Error::Protocol("bad chunk"));
            }
        }
    }
    if let Some(l) = h.get("content-length") {
        // Repeated identical values may be merged into a list.
        let n: u64 = l.split(',').next().unwrap_or("").trim().parse().map_err(|_| Error::Protocol("bad length"))?;
        if n > MAX_BODY {
            return Err(Error::Protocol("body too large"));
        }
        if r.take(n).read_to_end(&mut body)? as u64 != n {
            return Err(Error::Io(io::ErrorKind::UnexpectedEof.into()));
        }
        return Ok((body, true));
    }
    r.take(MAX_BODY).read_to_end(&mut body)?;
    Ok((body, false))
}

fn decode_content(h: &Headers, mut body: Vec<u8>) -> Result<Vec<u8>, Error> {
    let Some(codings) = h.get("content-encoding") else { return Ok(body) };
    for c in codings.rsplit(',') {
        let mut out = Vec::new();
        if body.is_empty() {
            break;
        }
        match c.trim().to_ascii_lowercase().as_str() {
            "gzip" | "x-gzip" => {
                flate2::read::MultiGzDecoder::new(&body[..]).take(MAX_BODY).read_to_end(&mut out)?;
            }
            "deflate" => {
                // Officially zlib, but some servers send raw deflate.
                if flate2::read::ZlibDecoder::new(&body[..]).take(MAX_BODY).read_to_end(&mut out).is_err() {
                    out.clear();
                    flate2::read::DeflateDecoder::new(&body[..]).take(MAX_BODY).read_to_end(&mut out)?;
                }
            }
            "br" => {
                brotli::Decompressor::new(&body[..], 64 * 1024).take(MAX_BODY).read_to_end(&mut out)?;
            }
            _ => continue,
        }
        body = out;
    }
    Ok(body)
}

fn fetch_blob(url: &Url, request: &Request) -> Result<Response, Error> {
    let gone = || Error::Io(io::Error::new(io::ErrorKind::NotFound, "the blob is gone"));
    let b = blobs::get(&url.to_string()).filter(|_| request.method == "GET").ok_or_else(gone)?;
    let (status, bytes, part) = match request.headers.iter().find(|h| h.0.eq_ignore_ascii_case("range")) {
        Some((_, r)) => {
            let r = blobs::range(r, b.bytes.len()).ok_or_else(gone)?;
            let part = format!("bytes {}-{}/{}", r.start, r.end - 1, b.bytes.len());
            (206, b.bytes[r].to_vec(), Some(part))
        }
        None => (200, b.bytes.to_vec(), None),
    };
    let mut headers = vec![("Content-Length".to_string(), bytes.len().to_string()), ("Content-Type".to_string(), b.mime)];
    headers.extend(part.map(|p| ("Content-Range".to_string(), p)));
    Ok(Response { url: url.clone(), status, headers: Headers(headers), body: bytes, referrer: None })
}

fn fetch_file(url: &Url) -> Result<Response, Error> {
    let path = file_path(url).ok_or(Error::BadUrl)?;
    if std::fs::metadata(&path)?.is_dir() {
        return directory_listing(url, &path);
    }
    let mime = match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html",
        "xhtml" | "xht" => "application/xhtml+xml",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "xml" => "text/xml",
        "txt" | "md" | "rs" | "toml" | "log" => "text/plain;charset=utf-8",
        _ => "",
    };
    Ok(Response::local(url, mime, std::fs::read(path)?))
}

/// Converts a `file:` URL to a path.
pub fn file_path(url: &Url) -> Option<std::path::PathBuf> {
    let path = String::from_utf8(rustium_url::percent_decode(url.pathname().as_bytes())).ok()?;
    if !url.host_str().is_empty() {
        return None;
    }
    if cfg!(windows) {
        // Requiring a drive letter also rules out network shares, which would
        // hand the user's credentials to another machine.
        let b = path.as_bytes();
        let has_drive = b.len() >= 3 && b[1].is_ascii_alphabetic() && b[2] == b':';
        return has_drive.then(|| path[1..].replace('/', "\\").into());
    }
    Some(path.into())
}

fn directory_listing(url: &Url, path: &std::path::Path) -> Result<Response, Error> {
    let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;");
    let mut names: Vec<(bool, String)> = std::fs::read_dir(path)?
        .flatten()
        .map(|e| (!e.path().is_dir(), e.file_name().to_string_lossy().into_owned()))
        .collect();
    names.sort_by_key(|n| (n.0, n.1.to_lowercase()));
    let title = escape(&path.display().to_string());
    let mut base = url.to_string();
    if !base.ends_with('/') {
        base.push('/');
    }
    let mut html = format!(
        "<!doctype html><meta charset=utf-8><base href=\"{}\"><title>{title}</title><h1>{title}</h1><ul><li><a href=\"../\">..</a>",
        escape(&base)
    );
    for (is_file, n) in names {
        let slash = if is_file { "" } else { "/" };
        let href = rustium_url::percent_encode(&n, rustium_url::component_set);
        html.push_str(&format!("<li><a href=\"./{href}{slash}\">{}{slash}</a>", escape(&n)));
    }
    Ok(Response::local(url, "text/html;charset=utf-8", html.into_bytes()))
}

#[cfg(test)]
mod tests;
