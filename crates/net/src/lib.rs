//! Networking: fetching `http`, `https`, `file`, `data` and `about` URLs.
//!
//! The client is blocking and can be shared between threads. It speaks
//! HTTP/1.1 (RFC 9112) with keep-alive, HTTP/2 (RFC 9113) and HTTP/3 (RFC
//! 9114), and keeps a cache, cookies and HSTS. Cross-origin checks are up to
//! the caller.

pub mod blobs;
mod cache;
mod checks;
pub use checks::{demand, hint_names, is_wild_for, Embed, Hint, Place};
pub mod coding;
mod cookies;
pub use cookies::{is_suffix as is_public_suffix, may_relax, same_site, site};
pub mod data;
mod disk;
mod far;
pub use far::{At, Server};
mod h2;
mod h3;
mod hpack;
mod hsts;
mod keep;
pub mod mime;
pub mod parts;
mod pool;
mod qpack;
mod sessions;
mod socket;
pub mod text;
mod zstd;

pub use cache::CacheMode;
pub use sessions::{Carrier, CarrierDo, CarrierEvent, CarrierOptions};
pub use socket::{Socket, SocketEvent};
pub use text::{decode_css, decode_sheet, decode_xml, mime_essence};

use cache::{Cache, Found};
use cookies::{From, Jar, Spot};
use hsts::Hsts;
use parts::Passer;
use pool::{Lane, Pool};
use rustium_url::Url;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36 Rustium/0.1";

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
    /// It does not allow pages like this to have it. One with other demands
    /// may have to be told as well.
    Unwelcome(bool),
    UnsupportedScheme(String),
    /// A port that belongs to another protocol.
    BlockedPort(u16),
    BadUrl,
    /// The request wanted only what is in the cache.
    NotCached,
    /// What another process says about it.
    Told(String),
}

/// What the error says about responses that `Cross-Origin-Embedder-Policy`
/// keeps out.
pub const UNWELCOME: &str = "not allowed to be embedded";

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Tls(e) => write!(f, "secure connection failed: {e}"),
            Error::Protocol(m) => write!(f, "invalid response: {m}"),
            Error::TooManyRedirects => f.write_str("too many redirects"),
            Error::Blocked => f.write_str("blocked by a policy"),
            Error::Unwelcome(false) => f.write_str(UNWELCOME),
            Error::Unwelcome(true) => write!(f, "{UNWELCOME}, reported"),
            Error::UnsupportedScheme(s) => write!(f, "cannot open {s}: URLs"),
            Error::BlockedPort(p) => write!(f, "port {p} is not used for the web"),
            Error::BadUrl => f.write_str("invalid URL"),
            Error::Told(s) => f.write_str(s),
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
    pub timing: Option<Box<Timing>>,
}

/// When the parts of the last request of a chain happened.
#[derive(Clone, Copy, Debug, Default)]
pub struct Marks {
    /// The new connection, if there was one, and its encryption.
    pub connect: Option<(Instant, Instant)>,
    pub secure: Option<Instant>,
    pub request: Option<Instant>,
    pub response: Option<Instant>,
    /// The name of the version of HTTP.
    pub protocol: &'static str,
    /// The size of the body as it came, and unpacked.
    pub encoded: usize,
    pub decoded: usize,
    pub cached: bool,
}
/// How a response came about.
#[derive(Clone, Debug)]
pub struct Timing {
    pub start: Instant,
    /// When the last request of the chain began.
    pub fetch: Instant,
    pub end: Instant,
    pub marks: Marks,
    /// The addresses of the chain, with their `Timing-Allow-Origin`.
    pub hops: Vec<(Url, Option<String>)>,
    /// What each of them said of the windows and embedders of documents.
    pub openings: Vec<[Option<String>; 2]>,
    /// `Content-Encoding` and `Server-Timing`.
    pub coding: String,
    pub server: String,
}
static RULES: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
/// Sets which hosts are looked for under other names: `MAP pattern name`,
/// set apart by commas. A pattern can have a star. Works once.
pub fn map_hosts(rules: &str) {
    let rule = |r: &str| {
        let mut words = r.split_ascii_whitespace();
        words.next().filter(|w| w.eq_ignore_ascii_case("map"))?;
        Some((words.next()?.to_ascii_lowercase(), words.next()?.to_string()))
    };
    let _ = RULES.set(rules.split(',').filter_map(rule).collect());
}
pub(crate) fn mapped(host: &str) -> Option<String> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let fits = |p: &str| match p.split_once('*') {
        Some((a, b)) => host.len() >= a.len() + b.len() && host.starts_with(a) && host.ends_with(b),
        None => p == host,
    };
    RULES.get()?.iter().find(|r| fits(&r.0)).map(|r| r.1.clone())
}
thread_local! {
    static MARKS: std::cell::Cell<Marks> = const { std::cell::Cell::new(Marks { connect: None, secure: None, request: None, response: None, protocol: "", encoded: 0, decoded: 0, cached: false }) };
}
/// Notes something about the request that this thread is making.
pub(crate) fn mark(f: impl FnOnce(&mut Marks)) {
    MARKS.with(|m| {
        let mut new = m.get();
        f(&mut new);
        m.set(new);
    });
}

impl Response {
    /// The type that its headers name, or nothing.
    pub fn content_type(&self) -> String {
        mime::of(&self.headers).map_or(String::new(), |m| m.to_string())
    }
    fn local(url: &Url, content_type: &str, body: Vec<u8>) -> Self {
        let headers = Headers(vec![("Content-Type".into(), content_type.into())]);
        Response { url: url.clone(), status: 200, headers, body, referrer: None, timing: None }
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
    /// Whether a request that isn't a `GET` keeps to itself what origin it is
    /// from.
    pub fn hides_origin(self, from: &Url, to: &Url) -> bool {
        use ReferrerPolicy::*;
        match self {
            NoReferrer => true,
            NoReferrerWhenDowngrade | StrictOrigin | StrictOriginWhenCrossOrigin => from.scheme == "https" && to.scheme != "https",
            SameOrigin => from.origin() != to.origin(),
            _ => false,
        }
    }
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
    /// Who asks, if that is not the address of `referrer`.
    pub initiator: Option<Url>,
    /// How much of it is sent. Redirects can change it.
    pub policy: ReferrerPolicy,
    /// Asked before each redirect is followed.
    pub guard: Option<Guard>,
    /// Neither sends cookies nor keeps the ones that come back.
    pub anonymous: bool,
    /// What a service worker is told about that and about the data that the
    /// page expects.
    pub credentials: &'static str,
    pub integrity: String,
    /// It has gone through another origin, or another site.
    pub crossed: Crossed,
    /// Redirects are returned as they are instead of being followed.
    pub keep_redirects: bool,
    pub cache: CacheMode,
    /// The response becomes the page itself, which lets some cookies follow
    /// links from other sites.
    pub navigation: bool,
    /// Where the document that asks is, or that is asked for. A site can't see
    /// from the cache what others have loaded.
    pub place: Place,
    /// The address that led here by redirects.
    pub first: Option<Url>,
    /// It is one of several pictures that the page gives a choice of.
    pub set: bool,
    /// Who gets the body while it loads.
    pub sink: Option<parts::Sink>,
}

/// How far the addresses of a request are from where it comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Crossed {
    #[default]
    No,
    Origin,
    Site,
}
impl Crossed {
    pub fn between(from: &Url, to: &Url) -> Crossed {
        if !cookies::same_site(from, to) {
            Crossed::Site
        } else if origin(from).ok() != origin(to).ok() {
            Crossed::Origin
        } else {
            Crossed::No
        }
    }
}

type Fields = Vec<(String, String)>;
type Origin = (bool, String, u16);

pub struct Client {
    pool: Pool,
    cookies: Mutex<Jar>,
    cache: Mutex<Cache>,
    /// What the sites that ask who we are were told.
    logins: Mutex<Vec<(Origin, String, String)>>,
    hsts: Mutex<Hsts>,
    /// What sites have asked to be told about the browser.
    hints: Mutex<HashMap<String, Vec<String>>>,
    /// What is being asked for again while the old answer is in use.
    renewing: Mutex<HashSet<disk::Key>>,
    /// This client, for threads of its own.
    me: OnceLock<Weak<Client>>,
    /// Where cookies are saved.
    saved: OnceLock<std::path::PathBuf>,
    /// Who loads for us, if we cannot do it.
    far: Option<Arc<rustium_gate::Gate>>,
}

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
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
        Client { pool: Pool::new(tls), cookies: Mutex::default(), cache: Mutex::default(), logins: Mutex::default(), hsts: Mutex::default(), hints: Mutex::default(), renewing: Mutex::default(), me: OnceLock::new(), saved: OnceLock::new(), far: rustium_gate::gate().cloned() }
    }

    /// What `document.cookie` shows for a page.
    pub fn script_cookies(&self, url: &Url, around: &[String]) -> String {
        if let Some(g) = &self.far {
            return far::script_cookies(g, url, around);
        }
        lock(&self.cookies).header(url, &Spot::new(url, around, None), From::Script).unwrap_or_default()
    }
    pub fn clear_cookies(&self) {
        if let Some(g) = &self.far {
            return far::clear_cookies(g);
        }
        lock(&self.cookies).clear();
    }
    /// Sets a cookie from a script.
    pub fn set_script_cookie(&self, url: &Url, around: &[String], cookie: &str) -> bool {
        if let Some(g) = &self.far {
            return far::set_script_cookie(g, url, around, cookie);
        }
        lock(&self.cookies).store(url, &Spot::new(url, around, None), cookie, From::Script)
    }
    /// Names and values of the cookies that scripts may see.
    pub fn cookie_list(&self, url: &Url, around: &[String]) -> Vec<(String, String)> {
        if let Some(g) = &self.far {
            return far::cookie_list(g, url, around);
        }
        lock(&self.cookies).list(url, &Spot::new(url, around, None))
    }
    /// Has somebody told when cookies that a page sees change: the name, and
    /// the value unless it is gone.
    pub fn watch_cookies(&self, url: Url, around: &[String], w: cookies::Watcher) {
        if let Some(g) = &self.far {
            return far::watch_cookies(g, url, around, w);
        }
        let spot = Spot::new(&url, around, None);
        lock(&self.cookies).watchers.push((url, spot, w));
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
        let start = Instant::now();
        let (mut hops, mut openings) = (Vec::new(), Vec::new());
        for _ in 0..=MAX_REDIRECTS {
            mark(|m| *m = Marks::default());
            let began = Instant::now();
            // Whoever loads it does this otherwise.
            if self.far.is_none() {
                lock(&self.hsts).upgrade(&mut url, SystemTime::now());
            }
            match url.scheme.as_str() {
                "http" | "https" => {}
                "data" => {
                    let (mime, body) = data::parse(&url).ok_or(Error::BadUrl)?;
                    return Ok(Response::local(&url, &mime, body));
                }
                "file" => return self.far.as_ref().map_or_else(|| fetch_file(&url), |g| far::file(g, &url)),
                "blob" => return fetch_blob(&url, &request),
                "about" => return Ok(Response::local(&url, "text/html;charset=utf-8", Vec::new())),
                s => return Err(Error::UnsupportedScheme(s.to_string())),
            }
            if let Some(from) = request.initiator.as_ref().or(request.referrer.as_ref()) {
                request.crossed = request.crossed.max(Crossed::between(from, &url));
            }
            let mut r = match &self.far {
                Some(g) => far::exchange(g, &mut url, &request)?,
                None => self.checked(&mut url, &request)?,
            };
            hops.push((url.clone(), r.headers.all("timing-allow-origin")));
            openings.push(["cross-origin-opener-policy", "cross-origin-embedder-policy"].map(|n| r.headers.all(n)));
            r.referrer = request.referrer.as_ref().and_then(|from| referrer(from, &url, request.policy));
            if request.keep_redirects || !is_redirect(&r) {
                r.timing = Some(Box::new(Timing { start, fetch: began, end: Instant::now(), marks: MARKS.with(|m| m.get()), hops, openings, coding: r.headers.all("content-encoding").unwrap_or_default(), server: r.headers.all("server-timing").unwrap_or_default() }));
                return Ok(r);
            }
            url = redirect(&url, &mut request, &r)?;
        }
        Err(Error::TooManyRedirects)
    }

    /// One request and response for another process.
    pub(crate) fn hop(&self, url: &mut Url, request: &Request) -> Result<Response, Error> {
        lock(&self.hsts).upgrade(url, SystemTime::now());
        if !matches!(url.scheme.as_str(), "http" | "https") {
            return Err(Error::UnsupportedScheme(url.scheme.clone()));
        }
        self.checked(url, request)
    }
    /// One request and response that the page may have.
    fn checked(&self, url: &mut Url, request: &Request) -> Result<Response, Error> {
        let mut request = request.clone();
        checks::before(url, &mut request)?;
        let mut r = self.exchange_as(url, &request)?;
        if checks::is_top(&request) && is_trustworthy(url) {
            let site = url.origin();
            let list = |r: &Response, n: &str| r.headers.all(n).map(|l| hint_names(&l));
            let before = self.asked(url);
            let forgets = r.headers.all("clear-site-data").is_some_and(|v| forgets_hints(&v));
            let over = request.place.hints.iter().any(|h| h.0 == ":again" && h.1 == site);
            r.headers.0.retain(|h| !h.0.starts_with(':'));
            if let Some(l) = list(&r, "accept-ch").filter(|_| !forgets) {
                // Something without which the page would come out wrong is told
                // in a second try.
                let urgent = list(&r, "critical-ch").unwrap_or_default();
                let missing = urgent.iter().any(|h| l.contains(h) && !before.contains(h) && request.place.hints.iter().any(|x| x.0 == *h));
                lock(&self.hints).insert(site, l);
                if missing && !over && matches!(request.method.as_str(), "GET" | "HEAD") {
                    let again = Request { cache: if request.cache == CacheMode::Default { CacheMode::NoCache } else { request.cache }, ..request.clone() };
                    r = self.exchange_as(url, &again)?;
                    if let Some(l) = list(&r, "accept-ch") {
                        lock(&self.hints).insert(url.origin(), l);
                    }
                    r.headers.0.retain(|h| !h.0.starts_with(':'));
                    r.headers.0.push((":again".into(), String::new()));
                }
            }
            r.headers.0.push((":hints".into(), self.asked(url).join(",")));
        }
        checks::after(url, &request, &mut r)?;
        Ok(r)
    }
    /// What a site has asked to be told.
    fn asked(&self, url: &Url) -> Vec<String> {
        lock(&self.hints).get(&url.origin()).cloned().unwrap_or_default()
    }
    /// One request and response with the name and password of the address, or
    /// those that the site got before.
    fn exchange_as(&self, url: &Url, request: &Request) -> Result<Response, Error> {
        let given = request.headers.iter().any(|h| h.0.eq_ignore_ascii_case("authorization"));
        if request.anonymous || given {
            return self.exchange(url, request);
        }
        let place = origin(url)?;
        let target = url.request_target();
        let folder = target.split('?').next().and_then(|p| p.rsplit_once('/')).map_or("", |p| p.0).to_string() + "/";
        let own = (!url.username.is_empty() || !url.password.is_empty()).then(|| {
            let plain = |s: &str| rustium_url::percent_decode(s.as_bytes());
            format!("Basic {}", socket::base64(&[plain(&url.username), plain(&url.password)].join(&b':')))
        });
        let known = || lock(&self.logins).iter().find(|l| l.0 == place && folder.starts_with(&l.1)).map(|l| l.2.clone());
        let with = |login: &str| {
            let mut request = request.clone();
            request.headers.push(("Authorization".into(), login.into()));
            self.exchange(url, &request)
        };
        let first = known();
        let r = match &first {
            Some(l) if own.as_ref().is_none_or(|o| o == l) => with(l)?,
            _ => self.exchange(url, request)?,
        };
        let asks = r.status == 401 && r.headers.all("www-authenticate").is_some_and(|a| a.to_ascii_lowercase().contains("basic"));
        let Some(own) = own.filter(|o| asks && first.as_ref() != Some(o)) else { return Ok(r) };
        let r = with(&own)?;
        if r.status != 401 {
            let mut logins = lock(&self.logins);
            logins.retain(|l| l.0 != place || l.1 != folder);
            logins.push((place, folder, own));
        }
        Ok(r)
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
        // But a part can be taken from the whole.
        let part = fields.iter().find(|f| f.0.eq_ignore_ascii_case("range")).map(|f| f.1.clone());
        let part = part.filter(|_| is_get && !has(&fields, &["if-none-match", "if-modified-since", "if-match", "if-unmodified-since", "if-range"]));
        let mode = if own { CacheMode::NoStore } else { request.cache };
        let key = cache::key(url, request.anonymous, &partition(url, request));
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
        let make = |(status, headers, body)| Response { url: url.clone(), status, headers, body, referrer: None, timing: None };
        let asked = SystemTime::now();
        if let Some(p) = &part {
            let whole = lock(&self.cache).find(&key, &fields, request.cache, asked);
            if let Some(r) = if let Found::Fresh(e) = whole { part_of(&e, p) } else { None } {
                mark(|m| {
                    m.cached = true;
                    (m.decoded, m.encoded) = (r.2.len(), r.2.len());
                });
                return Ok(make(r));
            }
            if request.cache == CacheMode::OnlyIfCached {
                return Err(Error::NotCached);
            }
        }
        let found = if is_get { lock(&self.cache).find(&key, &fields, mode, asked) } else { Found::Nothing };
        let found = match found {
            Found::Late(e) if self.renew(&key, url, request) => Found::Fresh(e),
            Found::Late(e) => Found::Stale(e),
            f => f,
        };
        let mut stale = None;
        // The file of one may be gone.
        let body = match &found {
            Found::Fresh(e) | Found::Stale(e) => e.body.get(),
            _ => None,
        };
        let found = if body.is_some() { found } else { Found::Nothing };
        let body = body.unwrap_or_default();
        match found {
            Found::Fresh(e) => {
                mark(|m| {
                    m.cached = true;
                    m.decoded = body.len();
                    m.encoded = e.headers.get("content-length").filter(|_| e.headers.get("content-encoding").is_some()).and_then(|l| l.trim().parse().ok()).unwrap_or(m.decoded);
                });
                return Ok(make((e.status, e.headers.clone(), body.to_vec())));
            }
            Found::Stale(e) if !e.conditions().is_empty() => stale = Some((e, body)),
            _ if mode == CacheMode::OnlyIfCached => return Err(Error::NotCached),
            _ => {}
        }
        let sent = match &stale {
            Some((e, _)) => fields.iter().cloned().chain(e.conditions()).collect(),
            None => fields.clone(),
        };
        let mut to = request.sink.as_ref().map(|s| Passer::new(s, url, request, is_get && mode != CacheMode::NoStore));
        let (status, headers, body) = self.send(url, request, &sent, &mut to)?;
        let now = SystemTime::now();
        if !request.anonymous {
            let mut jar = lock(&self.cookies);
            for (_, v) in headers.0.iter().filter(|h| h.0.eq_ignore_ascii_case("set-cookie")) {
                jar.store(url, &spot(url, request), v, from);
            }
        }
        if let Some(v) = headers.all("alt-svc").filter(|_| url.scheme == "https") {
            self.pool.offers(&origin(url)?, &v);
        }
        if let Some(v) = headers.get("strict-transport-security") {
            lock(&self.hsts).note(url, v, now);
        }
        let mut cleared = false;
        if let Some(v) = headers.all("clear-site-data").filter(|_| !request.anonymous && is_trustworthy(url)) {
            // What is stored in other ways is not known here.
            if clears(&v, "cookies") {
                lock(&self.cookies).clear_site(url, &spot(url, request));
            }
            if forgets_hints(&v) {
                lock(&self.hints).remove(&url.origin());
            }
            cleared = clears(&v, "cache");
            if cleared {
                lock(&self.cache).clear(&url.origin());
            }
        }
        if let Some((e, old)) = stale.filter(|_| status == 304) {
            mark(|m| m.cached = true);
            let (status, headers) = lock(&self.cache).refresh(key, &fields, &e, &headers, asked, now);
            return Ok(make((status, headers, old.to_vec())));
        }
        let begun = to.as_ref().is_some_and(|t| t.begun());
        let copy = to.and_then(|t| t.copy);
        if !begun {
            mark(|m| m.encoded = body.len());
        }
        let body = match if begun { Ok(Vec::new()) } else { decode_content(&headers, body) } {
            // Nobody reads the bodies of redirects.
            Err(_) if (300..400).contains(&status) => Vec::new(),
            Err(e) => {
                // Only those who read it hear of that.
                if let Some(s) = &request.sink {
                    s.pass(parts::Part::Head(make((status, headers, Vec::new()))));
                }
                return Err(e);
            }
            Ok(b) => b,
        };
        if !begun {
            mark(|m| m.decoded = body.len());
        }
        if is_get && mode != CacheMode::NoStore {
            let copy = copy.filter(|_| !cleared);
            let whole = if begun { copy.as_ref() } else { Some(&body).filter(|_| !cleared) };
            if let Some(b) = whole {
                lock(&self.cache).store(key, &fields, status, &headers, b, asked, now);
            }
        } else if !matches!(request.method.as_str(), "GET" | "HEAD" | "OPTIONS" | "TRACE") && (200..400).contains(&status) {
            // It may have changed what we know.
            let mut cache = lock(&self.cache);
            cache.forget(url, &key.1);
            for name in ["location", "content-location"] {
                let other = headers.get(name).and_then(|l| url.join(l).ok());
                if let Some(u) = other.filter(|u| u.origin() == url.origin()) {
                    cache.forget(&u, &key.1);
                }
            }
        }
        Ok(make((status, headers, body)))
    }

    /// Lets threads of its own use this client.
    pub fn share(self: &Arc<Self>) {
        let _ = self.me.set(Arc::downgrade(self));
    }
    /// Asks for a new version of something while the old one is used. Tells
    /// whether that happens.
    fn renew(&self, key: &disk::Key, url: &Url, request: &Request) -> bool {
        let Some(me) = self.me.get().and_then(Weak::upgrade) else { return false };
        if !lock(&self.renewing).insert(key.clone()) {
            return true;
        }
        let (key, url) = (key.clone(), url.clone());
        let request = Request { cache: CacheMode::NoCache, sink: None, guard: None, ..request.clone() };
        let work = move || {
            let _ = me.exchange(&url, &request);
            lock(&me.renewing).remove(&key);
        };
        std::thread::Builder::new().name("renew".into()).stack_size(1 << 20).spawn(work).is_ok()
    }

    /// Asks the server, again if that is safe when a connection breaks.
    fn send(&self, url: &Url, request: &Request, fields: &Fields, to: &mut Option<Passer>) -> Result<(u16, Headers, Vec<u8>), Error> {
        let origin = origin(url)?;
        let harmless = matches!(request.method.as_str(), "GET" | "HEAD" | "OPTIONS" | "TRACE" | "PUT" | "DELETE");
        let mut last = Error::BadUrl;
        for _ in 0..ATTEMPTS {
            match self.pool.lane(&origin)? {
                Lane::Quic(s) => {
                    let own = h2_fields(url, request, fields);
                    let own: Vec<(&str, &str)> = own.iter().map(|f| (&*f.0, &*f.1)).collect();
                    let f = match s.exchange(&own, &request.body, to) {
                        Ok(r) => return Ok(r),
                        Err(f) => f,
                    };
                    // Whatever is wrong with it, the other versions may work.
                    if to.as_ref().is_some_and(|t| t.begun()) || !harmless && f.again != h2::Again::Always {
                        return Err(f.error);
                    }
                    if f.again != h2::Again::Always || !s.is_open() {
                        self.pool.without_quic(&origin);
                    }
                    last = f.error;
                }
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
        let asked = if checks::is_top(r) { self.asked(url) } else { Vec::new() };
        for (n, v) in checks::hints(url, r, &asked) {
            fields.push((n.into(), v));
        }
        let mut add = |name: &str, value: &str| {
            // Values never contain line breaks, which would split the request.
            if !value.contains(['\r', '\n', '\0']) && !name.contains(['\r', '\n', ':', ' ', '\0']) && !name.is_empty() {
                fields.push((name.into(), value.into()));
            }
        };
        if !r.headers.iter().any(|h| h.0.eq_ignore_ascii_case("user-agent")) {
            add("User-Agent", USER_AGENT);
        }
        if !r.headers.iter().any(|h| h.0.eq_ignore_ascii_case("accept")) {
            add("Accept", "*/*");
        }
        // Parts of packed data are of no use.
        let part = r.headers.iter().any(|h| h.0.eq_ignore_ascii_case("range"));
        add("Accept-Encoding", if part { "identity" } else { "gzip, deflate, br, zstd" });
        if !r.headers.iter().any(|h| h.0.eq_ignore_ascii_case("accept-language")) {
            add("Accept-Language", "en-US,en;q=0.9");
        }
        // Only sites that others cannot listen to are told what it is for.
        let told = is_trustworthy(url);
        for (n, v) in &r.headers {
            let about = n.len() > 9 && n.is_char_boundary(9) && n[..9].eq_ignore_ascii_case("sec-fetch");
            if !about || told {
                add(n, v);
            }
        }
        if told && r.headers.iter().any(|h| h.0.eq_ignore_ascii_case("sec-fetch-mode")) {
            let site = match (r.initiator.as_ref().or(r.referrer.as_ref()), r.crossed) {
                (None, _) => "none",
                (_, Crossed::No) => "same-origin",
                (_, Crossed::Origin) => "same-site",
                _ => "cross-site",
            };
            add("Sec-Fetch-Site", site);
        }
        if let Some(v) = r.referrer.as_ref().and_then(|from| referrer(from, url, r.policy)) {
            add("Referer", &v);
        }
        if let Some(c) = (!r.anonymous).then(|| lock(&self.cookies).header(url, &spot(url, r), from)).flatten() {
            add("Cookie", &c);
        }
        fields
    }

    fn exchange_on(&self, mut c: Connection, request: &Request, head: &[u8], origin: &Origin, to: &mut Option<Passer>) -> Result<(u16, Headers, Vec<u8>), Error> {
        let w = c.0.get_mut();
        w.tcp().set_read_timeout(Some(HEAD_TIMEOUT))?;
        mark(|m| (m.request, m.protocol) = (Some(Instant::now()), "http/1.1"));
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
        mark(|m| m.response = Some(Instant::now()));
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

/// The surroundings of a request.
fn spot(url: &Url, r: &Request) -> Spot {
    let asker = r.initiator.as_ref().or(r.referrer.as_ref()).filter(|u| !r.navigation && u.scheme != "about");
    Spot::new(url, &r.place.around, asker)
}

/// How a request looks to the cookies of its target.
fn source(url: &Url, r: &Request) -> From {
    match r.initiator.as_ref().or(r.referrer.as_ref()) {
        // Empty pages belong to the one that made them.
        Some(p) if p.scheme != "about" && !cookies::same_site(p, url) => {
            let harmless = matches!(r.method.as_str(), "GET" | "HEAD" | "OPTIONS" | "TRACE");
            if r.navigation { From::Link(harmless) } else { From::OtherSite }
        }
        // Not even a frame's own site counts inside of others.
        _ if r.place.around.iter().any(|a| a.split('!').next() != Some(&cookies::site(url))) => From::OtherSite,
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
    let mut head = format!("{} {} HTTP/1.1\r\nHost: {}\r\n", r.method, url.request_target(), authority(url));
    if !fields.iter().any(|f| f.0.eq_ignore_ascii_case("connection")) {
        head.push_str("Connection: keep-alive\r\n");
    }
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

/// The address that a redirect leads to. The request becomes what is sent
/// there.
pub fn redirect(url: &Url, request: &mut Request, r: &Response) -> Result<Url, Error> {
    // A page of a site is only started over once.
    if r.headers.get(":again").is_some() {
        request.place.hints.push((":again".into(), url.origin(), Vec::new()));
    }
    // Header bytes outside ASCII are read as UTF-8 where possible.
    let mut next = url.join(r.headers.get("location").unwrap_or_default()).map_err(|_| Error::BadUrl)?;
    if !matches!(next.scheme.as_str(), "http" | "https") {
        return Err(Error::UnsupportedScheme(next.scheme));
    }
    if next.fragment.is_none() {
        next.fragment = url.fragment.clone();
    }
    if let Some(from) = request.initiator.as_ref().or(request.referrer.as_ref()) {
        request.crossed = request.crossed.max(Crossed::between(from, url));
    }
    // What was sent is all that the next one can know.
    let from = request.referrer.as_ref().and_then(|f| referrer(f, url, request.policy)).and_then(|f| Url::parse(&f).ok());
    let mute = from.is_none() && request.referrer.is_some();
    if (r.status == 303 && !matches!(request.method.as_str(), "" | "GET" | "HEAD")) || (matches!(r.status, 301 | 302) && request.method == "POST") {
        request.method = "GET".into();
        request.body.clear();
        request.headers.retain(|h| !h.0.to_ascii_lowercase().starts_with("content-"));
    }
    if origin(&next)? != origin(url)? {
        request.headers.retain(|h| !h.0.eq_ignore_ascii_case("authorization"));
    }
    // Someone else has sent it here.
    if request.navigation && origin(&next)? != origin(url)? && request.initiator.as_ref().or(request.referrer.as_ref()).is_some_and(|f| origin(f).ok() != origin(url).ok()) {
        for h in request.headers.iter_mut().filter(|h| h.0.eq_ignore_ascii_case("origin")) {
            h.1 = "null".into();
        }
    }
    if let Some(p) = r.headers.all("referrer-policy").and_then(|p| ReferrerPolicy::from_header(&p)) {
        request.policy = p;
    }
    match from {
        Some(f) => request.referrer = Some(f),
        None if mute => request.policy = ReferrerPolicy::NoReferrer,
        None => {}
    }
    if request.guard.as_ref().is_some_and(|g| !(g.0)(&next)) {
        return Err(Error::Blocked);
    }
    Ok(next)
}
/// Whether a response leads elsewhere.
pub fn is_redirect(r: &Response) -> bool {
    matches!(r.status, 301 | 302 | 303 | 307 | 308) && r.headers.get("location").is_some()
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
    let code = parts.next().filter(|c| c.len() == 3).and_then(|c| c.parse().ok()).ok_or(Error::Protocol("bad status line"))?;
    let mut headers = Headers::default();
    // A name that no server can send.
    headers.0.push((":reason".into(), parts.next().unwrap_or("").trim().to_string()));
    loop {
        let line = match read_line(r, &mut budget) {
            // Some end there.
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok((code, headers, false)),
            l => l?,
        };
        if line.contains(&0) {
            return Err(Error::Protocol("a null byte in the headers"));
        }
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
            headers.0.push((n.trim().to_string(), v.trim_matches([' ', '\t']).to_string()));
        }
    }
}

/// The length that the headers name. What is not a number is ignored.
fn length_of(h: &Headers) -> Result<Option<u64>, Error> {
    let Some(all) = h.all("content-length") else { return Ok(None) };
    let mut parts = all.split(',').map(str::trim);
    let first = parts.next().unwrap_or("");
    // Repeated values may be merged into a list.
    if parts.any(|p| p != first) {
        return Err(Error::Protocol("different lengths"));
    }
    Ok(first.parse().ok().filter(|_| first.bytes().all(|b| b.is_ascii_digit())))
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
    if let Some(n) = length_of(h)? {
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
    let Some(codings) = h.all("content-encoding") else { return Ok(body) };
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
            "zstd" => {
                let mut pieces = Vec::new();
                let mut u = coding::Unpacker::new(coding::Format::Zstd, true);
                u.push(&body, &mut pieces).map_err(|_| Error::Protocol("bad content encoding"))?;
                if !u.is_done() {
                    return Err(Error::Protocol("the body is cut off"));
                }
                out = pieces.concat();
            }
            _ => continue,
        }
        body = out;
    }
    Ok(body)
}

/// The sites for which an answer in the cache counts: that of the page and
/// that of the frame which wants it.
fn partition(url: &Url, r: &Request) -> String {
    let from = if r.navigation { Some(url) } else { r.initiator.as_ref().or(r.referrer.as_ref()) };
    let frame = from.map_or(String::new(), cookies::site);
    let top = r.place.around.last().filter(|t| **t != frame);
    top.map_or(frame.clone(), |t| format!("{t} {frame}"))
}
/// Whether a `Clear-Site-Data` header names something.
fn forgets_hints(header: &str) -> bool {
    ["cookies", "cache", "clientHints"].iter().any(|w| clears(header, w))
}
/// The names that the browser goes by, for `Sec-CH-UA`.
fn brands() -> String {
    let version = USER_AGENT.rsplit_once("Rustium/").map_or("1", |v| v.1);
    format!("\"Rustium\";v=\"{}\", \"Not(A:Brand\";v=\"99\"", version.split('.').next().unwrap_or(version))
}
pub fn clears(header: &str, what: &str) -> bool {
    header.split(',').any(|p| p.trim().strip_prefix('"').and_then(|p| p.strip_suffix('"')).is_some_and(|p| p == what || p == "*"))
}
/// A part of a whole response in the cache.
fn part_of(e: &cache::Entry, range: &str) -> Option<(u16, Headers, Vec<u8>)> {
    if e.status != 200 || e.headers.get("content-encoding").is_some() {
        return None;
    }
    let b = e.body.get()?;
    let r = blobs::range(range, b.len())?;
    let mut h = e.headers.clone();
    h.0.retain(|h| !h.0.eq_ignore_ascii_case("content-length") && !h.0.eq_ignore_ascii_case("content-range"));
    h.0.push(("Content-Length".into(), r.len().to_string()));
    h.0.push(("Content-Range".into(), format!("bytes {}-{}/{}", r.start, r.end - 1, b.len())));
    Some((206, h, b[r].to_vec()))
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
    Ok(Response { url: url.clone(), status, headers: Headers(headers), body: bytes, referrer: None, timing: None })
}

fn fetch_file(url: &Url) -> Result<Response, Error> {
    let path = file_path(url).ok_or(Error::BadUrl)?;
    if std::fs::metadata(&path)?.is_dir() {
        return directory_listing(url, &path);
    }
    let mime = match mime_of_name(&path.to_string_lossy()) {
        "text/plain" | "text/markdown" | "text/csv" => "text/plain;charset=utf-8",
        m => m,
    };
    Ok(Response::local(url, mime, std::fs::read(path)?))
}
/// Endings of names and the kinds of files that they are for. The first of a
/// kind is the usual one.
pub const MIMES: &[(&str, &str)] = &[
    ("html", "text/html"),
    ("htm", "text/html"),
    ("xhtml", "application/xhtml+xml"),
    ("xht", "application/xhtml+xml"),
    ("css", "text/css"),
    ("js", "text/javascript"),
    ("mjs", "text/javascript"),
    ("json", "application/json"),
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("bmp", "image/bmp"),
    ("ico", "image/x-icon"),
    ("svg", "image/svg+xml"),
    ("xml", "text/xml"),
    ("txt", "text/plain"),
    ("rs", "text/plain"),
    ("toml", "text/plain"),
    ("log", "text/plain"),
    ("text", "text/plain"),
    ("md", "text/markdown"),
    ("csv", "text/csv"),
    ("pdf", "application/pdf"),
    ("zip", "application/zip"),
    ("gz", "application/gzip"),
    ("wasm", "application/wasm"),
    ("avif", "image/avif"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
    ("mp3", "audio/mpeg"),
    ("wav", "audio/wav"),
    ("ogg", "audio/ogg"),
    ("oga", "audio/ogg"),
    ("opus", "audio/ogg"),
    ("flac", "audio/flac"),
    ("m4a", "audio/x-m4a"),
    ("mp4", "video/mp4"),
    ("m4v", "video/mp4"),
    ("webm", "video/webm"),
    ("mov", "video/quicktime"),
    ("ttf", "font/ttf"),
    ("otf", "font/otf"),
    ("woff", "font/woff"),
    ("woff2", "font/woff2"),
    ("doc", "application/msword"),
    ("docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    ("xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    ("pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
    ("exe", "application/x-msdownload"),
];
/// What kind of file a name is for, or nothing.
pub fn mime_of_name(name: &str) -> &'static str {
    let Some((_, end)) = name.rsplit_once('.') else { return "" };
    MIMES.iter().find(|m| m.0.eq_ignore_ascii_case(end)).map_or("", |m| m.1)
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
