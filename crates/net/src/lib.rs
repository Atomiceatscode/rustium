//! Networking: fetching `http`, `https`, `file`, `data` and `about` URLs.
//!
//! The client is blocking and can be shared between threads. It speaks
//! HTTP/1.1 (RFC 9112) with keep-alive; HTTP/2, HTTP/3, an HTTP cache and HSTS
//! are not implemented. Cross-origin checks are up to the caller.

pub mod blobs;
mod cookies;
mod data;
mod socket;
pub mod text;

pub use socket::{Socket, SocketEvent};
pub use text::{decode_css, decode_sheet, decode_xml, mime_essence};

use cookies::Jar;
use rustium_url::Url;
use rustls::pki_types::ServerName;
use std::collections::HashMap;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Rustium/0.1";

const MAX_REDIRECTS: usize = 20;
const MAX_HEAD: u64 = 256 * 1024;
const MAX_BODY: u64 = 512 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(30);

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
    UnsupportedScheme(String),
    /// A port that belongs to another protocol.
    BlockedPort(u16),
    BadUrl,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Tls(e) => write!(f, "secure connection failed: {e}"),
            Error::Protocol(m) => write!(f, "invalid response: {m}"),
            Error::TooManyRedirects => f.write_str("too many redirects"),
            Error::UnsupportedScheme(s) => write!(f, "cannot open {s}: URLs"),
            Error::BlockedPort(p) => write!(f, "port {p} is not used for the web"),
            Error::BadUrl => f.write_str("invalid URL"),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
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
}

impl Response {
    pub fn content_type(&self) -> &str {
        self.headers.get("content-type").unwrap_or("")
    }
    fn local(url: &Url, content_type: &str, body: Vec<u8>) -> Self {
        let headers = Headers(vec![("Content-Type".into(), content_type.into())]);
        Response { url: url.clone(), status: 200, headers, body }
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
    /// Neither sends cookies nor keeps the ones that come back.
    pub anonymous: bool,
    /// Redirects are returned as they are instead of being followed.
    pub keep_redirects: bool,
}

type Origin = (bool, String, u16);

pub struct Client {
    tls: Arc<rustls::ClientConfig>,
    idle: Mutex<HashMap<Origin, Vec<Connection>>>,
    cookies: Mutex<Jar>,
}

enum Stream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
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
        Client { tls: Arc::new(tls), idle: Mutex::default(), cookies: Mutex::default() }
    }

    /// What `document.cookie` shows for a page.
    pub fn script_cookies(&self, url: &Url) -> String {
        let jar = self.cookies.lock().unwrap_or_else(|e| e.into_inner());
        jar.header(url, url.scheme == "https", true).unwrap_or_default()
    }
    /// Sets a cookie from a script.
    pub fn set_script_cookie(&self, url: &Url, cookie: &str) {
        self.cookies.lock().unwrap_or_else(|e| e.into_inner()).store_from(url, cookie, true);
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
            let location = match r.status {
                301 | 302 | 303 | 307 | 308 => r.headers.get("location"),
                _ => None,
            };
            let Some(location) = location.filter(|_| !request.keep_redirects) else {
                r.body = decode_content(&r.headers, r.body)?;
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
            url = next;
        }
        Err(Error::TooManyRedirects)
    }

    /// One request and response, without following redirects.
    fn exchange(&self, url: &Url, request: &Request) -> Result<Response, Error> {
        let origin = origin(url)?;
        let head = self.request_head(url, request, &origin);
        let reused = self.idle.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&origin).and_then(Vec::pop);
        if let Some(c) = reused {
            // The server may have closed an idle connection; retry on a fresh
            // one if nothing came back and repeating is harmless.
            match self.exchange_on(c, url, request, &head, &origin) {
                Err(Error::Io(_)) if matches!(request.method.as_str(), "GET" | "HEAD") => {}
                r => return r,
            }
        }
        let c = self.connect(&origin)?;
        self.exchange_on(c, url, request, &head, &origin)
    }

    fn request_head(&self, url: &Url, r: &Request, origin: &Origin) -> Vec<u8> {
        let mut head = format!("{} {} HTTP/1.1\r\n", r.method, url.request_target());
        let mut host = url.host_str();
        if let Some(p) = url.port {
            host = format!("{host}:{p}");
        }
        let mut add = |name: &str, value: &str| {
            // Values never contain line breaks, which would split the request.
            if !value.contains(['\r', '\n']) && !name.contains(['\r', '\n', ':']) {
                head.push_str(&format!("{name}: {value}\r\n"));
            }
        };
        add("Host", &host);
        add("User-Agent", USER_AGENT);
        if !r.headers.iter().any(|h| h.0.eq_ignore_ascii_case("accept")) {
            add("Accept", "*/*");
        }
        add("Accept-Encoding", "gzip, deflate, br");
        add("Accept-Language", "en-US,en;q=0.9");
        for (n, v) in &r.headers {
            add(n, v);
        }
        if let Some(v) = r.referrer.as_ref().and_then(|from| referrer(from, url)) {
            add("Referer", &v);
        }
        let cookie = self.cookies.lock().unwrap_or_else(|e| e.into_inner()).header(url, origin.0, false);
        if let Some(c) = cookie.filter(|_| !r.anonymous) {
            add("Cookie", &c);
        }
        if !r.body.is_empty() || matches!(r.method.as_str(), "POST" | "PUT" | "PATCH") {
            add("Content-Length", &r.body.len().to_string());
        }
        head.push_str("\r\n");
        head.into_bytes()
    }

    fn connect(&self, origin: &Origin) -> Result<Connection, Error> {
        let (secure, host, port) = origin;
        if BLOCKED_PORTS.binary_search(port).is_ok() {
            return Err(Error::BlockedPort(*port));
        }
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        let mut last = io::Error::new(io::ErrorKind::NotFound, "no addresses found for the server");
        // Names under localhost never leave this machine (RFC 6761).
        let bare = if bare.to_ascii_lowercase().ends_with(".localhost") { "localhost" } else { bare };
        for addr in (bare, *port).to_socket_addrs()? {
            let tcp = match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
                Ok(s) => s,
                Err(e) => {
                    last = e;
                    continue;
                }
            };
            tcp.set_read_timeout(Some(READ_TIMEOUT))?;
            tcp.set_write_timeout(Some(READ_TIMEOUT))?;
            tcp.set_nodelay(true)?;
            let stream = if *secure {
                let name = ServerName::try_from(bare.to_string()).map_err(|_| Error::BadUrl)?;
                let c = rustls::ClientConnection::new(self.tls.clone(), name).map_err(Error::Tls)?;
                Stream::Tls(Box::new(rustls::StreamOwned::new(c, tcp)))
            } else {
                Stream::Plain(tcp)
            };
            return Ok(Connection(BufReader::with_capacity(32 * 1024, stream)));
        }
        Err(last.into())
    }

    fn exchange_on(
        &self,
        mut c: Connection,
        url: &Url,
        request: &Request,
        head: &[u8],
        origin: &Origin,
    ) -> Result<Response, Error> {
        let w = c.0.get_mut();
        w.write_all(head)?;
        w.write_all(&request.body)?;
        w.flush()?;
        // Skip interim responses such as 103 Early Hints.
        let (status, headers, http11) = loop {
            let h = read_head(&mut c.0)?;
            if !(100..200).contains(&h.0) {
                break h;
            }
            if h.0 == 101 {
                return Err(Error::Protocol("unexpected protocol switch"));
            }
        };
        if !request.anonymous {
            let mut jar = self.cookies.lock().unwrap_or_else(|e| e.into_inner());
            for (_, v) in headers.0.iter().filter(|h| h.0.eq_ignore_ascii_case("set-cookie")) {
                jar.store(url, v);
            }
        }
        let (body, delimited) = read_body(&mut c.0, &request.method, status, &headers)?;
        let keep = delimited && !headers.has_token("connection", "close")
            && (http11 || headers.has_token("connection", "keep-alive"));
        if keep && c.0.buffer().is_empty() {
            let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
            let list = idle.entry(origin.clone()).or_default();
            if list.len() < 6 {
                list.push(c);
            }
        }
        Ok(Response { url: url.clone(), status, headers, body })
    }
}

fn origin(url: &Url) -> Result<Origin, Error> {
    let secure = url.scheme == "https";
    let host = url.host_str();
    if host.is_empty() {
        return Err(Error::BadUrl);
    }
    Ok((secure, host, url.port.unwrap_or(if secure { 443 } else { 80 })))
}

/// The `Referer` value under `strict-origin-when-cross-origin`.
fn referrer(from: &Url, to: &Url) -> Option<String> {
    if !matches!(from.scheme.as_str(), "http" | "https") || (from.scheme == "https" && to.scheme != "https") {
        return None;
    }
    let mut from = from.without_fragment();
    from.username.clear();
    from.password.clear();
    if origin(&from).ok()? == origin(to).ok()? {
        return Some(from.to_string());
    }
    from.query = None;
    from.path = rustium_url::Path::List(vec![String::new()]);
    Some(from.to_string())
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
        let line = match String::from_utf8(line) {
            Ok(s) => s,
            // Fall back to Latin-1, which cannot fail.
            Err(e) => e.into_bytes().iter().map(|&b| b as char).collect(),
        };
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
    Ok(Response { url: url.clone(), status, headers: Headers(headers), body: bytes })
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
