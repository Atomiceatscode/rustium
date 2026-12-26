//! Passing on the body of a response while it still comes in.

use crate::coding::{Format, Unpacker};
use crate::{checks, length_of, read_body, read_line, Error, Headers, Request, Response, MAX_BODY, MAX_HEAD};
use rustium_url::Url;
use std::io::{self, BufRead};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub enum Part {
    /// The response, without its body.
    Head(Response),
    Bytes(Vec<u8>),
}

/// Who wants the parts of a response. A `fetch` may still return a whole
/// response instead, where there is nothing to wait for; if it has called
/// this, the body that it returns is empty.
#[derive(Clone)]
pub struct Sink {
    tell: Arc<dyn Fn(Part) + Send + Sync>,
    begun: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
}

impl std::fmt::Debug for Sink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sink")
    }
}

impl Sink {
    /// The request ends early once `stopped` is set.
    pub fn new(stopped: Arc<AtomicBool>, tell: impl Fn(Part) + Send + Sync + 'static) -> Sink {
        Sink { tell: Arc::new(tell), begun: Arc::default(), stopped }
    }
    /// Hands on a part that came from elsewhere.
    pub(crate) fn pass(&self, p: Part) {
        self.begun.store(true, Ordering::Relaxed);
        (self.tell)(p);
    }
    pub(crate) fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }
    /// Whether it has got anything, so that the request cannot be repeated.
    pub fn begun(&self) -> bool {
        self.begun.load(Ordering::Relaxed)
    }
}

/// Hands the body of one response to a sink, unpacked.
pub(crate) struct Passer<'a> {
    sink: &'a Sink,
    url: &'a Url,
    request: &'a Request,
    unpacker: Option<Unpacker>,
    packed: bool,
    /// All that went by, for the cache, unless it is too much.
    pub copy: Option<Vec<u8>>,
}

/// Longer bodies than this are not kept for the cache.
const MAX_COPY: usize = 64 << 20;

impl<'a> Passer<'a> {
    pub fn new(sink: &'a Sink, url: &'a Url, request: &'a Request, keep: bool) -> Passer<'a> {
        Passer { sink, url, request, unpacker: None, packed: false, copy: keep.then(Vec::new) }
    }
    pub fn begun(&self) -> bool {
        self.sink.begun()
    }
    pub fn stopped(&self) -> bool {
        self.sink.stopped.load(Ordering::Relaxed)
    }
    /// Tells the sink about the response, unless it has to be read as a whole.
    pub fn begin(&mut self, method: &str, status: u16, h: &Headers) -> bool {
        if method == "HEAD" || matches!(status, 204 | 304) || (300..400).contains(&status) && h.get("location").is_some() {
            return false;
        }
        self.unpacker = match h.get("content-encoding").unwrap_or("").trim().to_ascii_lowercase().as_str() {
            "" | "identity" => None,
            "gzip" | "x-gzip" => Some(Unpacker::new(Format::Gzip, true)),
            "br" => Some(Unpacker::new(Format::Brotli, true)),
            "zstd" => Some(Unpacker::new(Format::Zstd, true)),
            _ => return false,
        };
        let mut head = Response { url: self.url.clone(), status, headers: h.clone(), body: Vec::new(), referrer: None, timing: None };
        // Who asks finds out about that at the end.
        if checks::after(self.url, self.request, &mut head).is_err() {
            return false;
        }
        self.sink.begun.store(true, Ordering::Relaxed);
        (self.sink.tell)(Part::Head(head));
        true
    }
    pub fn push(&mut self, b: &[u8]) -> Result<(), Error> {
        if self.stopped() {
            return Err(Error::Io(io::ErrorKind::Interrupted.into()));
        }
        self.packed = true;
        crate::mark(|m| m.encoded += b.len());
        let mut out = Vec::new();
        let ok = match &mut self.unpacker {
            Some(u) => u.push(b, &mut out).is_ok(),
            None => {
                out.push(b.to_vec());
                true
            }
        };
        for b in out {
            crate::mark(|m| m.decoded += b.len());
            match &mut self.copy {
                Some(c) if c.len() + b.len() <= MAX_COPY => c.extend_from_slice(&b),
                c => *c = None,
            }
            (self.sink.tell)(Part::Bytes(b));
        }
        if ok { Ok(()) } else { Err(Error::Protocol("bad content encoding")) }
    }
    /// Checks that the packed body was complete.
    pub fn end(&self) -> Result<(), Error> {
        match &self.unpacker {
            Some(u) if self.packed && !u.is_done() => Err(Error::Protocol("the body is cut off")),
            _ => Ok(()),
        }
    }
}

/// Reads a body like `read_body`, but passes its parts on unless all of it is
/// there already. Returns what it has not given away.
pub(crate) fn pass_body(r: &mut impl Buffered, method: &str, status: u16, h: &Headers, to: &mut Passer) -> Result<(Vec<u8>, bool), Error> {
    let chunked = h.has_token("transfer-encoding", "chunked");
    let length = if chunked { None } else { length_of(h)? };
    // Waiting for bytes that will not come is up to `read_body`.
    let whole = length.is_some_and(|n| n > MAX_BODY || n <= r.buffered());
    if whole || !to.begin(method, status, h) {
        return read_body(r, method, status, h);
    }
    let delimited = chunked || length.is_some();
    // How much is left of the body, or of the chunk.
    let mut left = if chunked { 0 } else { length.unwrap_or(u64::MAX) };
    loop {
        if chunked && left == 0 {
            let line = read_line(r, &mut 4096)?;
            let line = String::from_utf8_lossy(&line);
            left = u64::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16).map_err(|_| Error::Protocol("bad chunk size"))?;
            if left == 0 {
                let mut budget = MAX_HEAD;
                while !read_line(r, &mut budget)?.is_empty() {}
                break;
            }
        }
        while left > 0 {
            let b = r.fill_buf()?;
            if b.is_empty() {
                if delimited {
                    return Err(Error::Io(io::ErrorKind::UnexpectedEof.into()));
                }
                break;
            }
            let n = (b.len() as u64).min(left) as usize;
            to.push(&b[..n])?;
            r.consume(n);
            left -= n as u64;
        }
        if !chunked {
            break;
        }
        if !read_line(r, &mut 16)?.is_empty() {
            return Err(Error::Protocol("bad chunk"));
        }
    }
    to.end()?;
    Ok((Vec::new(), delimited))
}

/// A reader that knows how much is there without waiting.
pub(crate) trait Buffered: BufRead {
    fn buffered(&self) -> u64;
}
impl<R: io::Read> Buffered for io::BufReader<R> {
    fn buffered(&self) -> u64 {
        self.buffer().len() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn run(headers: &[(&str, &str)], body: &[u8]) -> (Result<(Vec<u8>, bool), Error>, Vec<Vec<u8>>, bool) {
        let headers = Headers(headers.iter().map(|h| (h.0.to_string(), h.1.to_string())).collect());
        let url = Url::parse("http://h/").unwrap();
        let got = Arc::new(Mutex::new(Vec::new()));
        let to = got.clone();
        let sink = Sink::new(Arc::default(), move |p| {
            if let Part::Bytes(b) = p {
                to.lock().unwrap().push(b);
            }
        });
        let mut r = io::BufReader::with_capacity(4, body);
        r.fill_buf().unwrap();
        let request = Request::default();
        let mut to = Passer::new(&sink, &url, &request, true);
        let r = pass_body(&mut r, "GET", 200, &headers, &mut to);
        let got = got.lock().unwrap().clone();
        (r, got, sink.begun())
    }

    #[test]
    fn parts() {
        let (r, got, _) = run(&[("Transfer-Encoding", "chunked")], b"3\r\nabc\r\n5\r\ndefgh\r\n0\r\n\r\n");
        assert_eq!((r.unwrap(), got.concat()), ((Vec::new(), true), b"abcdefgh".to_vec()));
        let (r, got, _) = run(&[("Content-Length", "6")], b"abcdefgh");
        assert_eq!((r.unwrap(), got.concat()), ((Vec::new(), true), b"abcdef".to_vec()));
        let (r, got, _) = run(&[("Content-Length", "9")], b"abcdefgh");
        assert_eq!((r.is_err(), got.concat()), (true, b"abcdefgh".to_vec()));
        let (r, got, begun) = run(&[("Content-Length", "3")], b"abc");
        assert_eq!((r.unwrap(), got.len(), begun), ((b"abc".to_vec(), true), 0, false));
        let (r, got, _) = run(&[], b"abcdefgh");
        assert_eq!((r.unwrap(), got.concat()), ((Vec::new(), false), b"abcdefgh".to_vec()));
    }
}
