//! What requests and responses have to do with the page that asks: mixed
//! content, `Cross-Origin-Resource-Policy`, `nosniff`, and keeping data of
//! other sites away from pages that could not use it anyway.

use crate::mime::{self, Mime};
use crate::{cookies, is_redirect, is_trustworthy, Crossed, Error, Request, Response};
use rustium_url::{Host, Url};

/// `Cross-Origin-Embedder-Policy`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Embed {
    #[default]
    Any,
    /// Others have to allow it.
    Allowed,
    /// Others get no cookies.
    Plain,
}
impl Embed {
    pub fn named(s: &str) -> Option<Embed> {
        match s {
            "unsafe-none" => Some(Embed::Any),
            "require-corp" => Some(Embed::Allowed),
            "credentialless" => Some(Embed::Plain),
            _ => None,
        }
    }
}

/// What a document or worker is part of.
#[derive(Clone, Debug, Default)]
pub struct Place {
    /// The sites of the documents around it, the nearest first.
    pub around: Vec<String>,
    /// It is safe, and so must be all that it loads.
    pub strict: bool,
    /// It asks for the safe address of the same place.
    pub upgrade: bool,
    pub embed: Embed,
    /// What is only reported.
    pub watch: Embed,
    /// What requests tell about the browser. For a new page it is what its site
    /// would get if it has asked for it.
    pub hints: Vec<Hint>,
}
/// The header, its value, and the origins that get it.
pub type Hint = (String, String, Vec<String>);

/// The names in `Accept-CH` and `Critical-CH`, unless the list is broken.
pub fn hint_names(list: &str) -> Vec<String> {
    let mut out = Vec::new();
    for w in list.split(',').map(|w| w.trim_matches([' ', '\t'])) {
        let name = w.split(';').next().unwrap_or("").trim_end();
        let fine = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~:/".contains(&b));
        if !fine {
            return Vec::new();
        }
        out.push(name.to_ascii_lowercase());
    }
    out
}
/// Whether something like `https://*.example.com` has an origin.
pub fn is_wild_for(rule: &str, origin: &str) -> bool {
    let Some((scheme, rest)) = rule.split_once("://*.") else { return false };
    let Some(o) = origin.strip_prefix(scheme).and_then(|o| o.strip_prefix("://")) else { return false };
    o.strip_suffix(rest).is_some_and(|h| h.ends_with('.'))
}
/// What everyone gets who can be trusted, without asking for it.
const FREE: [(&str, &str); 3] = [("sec-ch-ua", ""), ("sec-ch-ua-mobile", "?0"), ("sec-ch-ua-platform", "\"Windows\"")];

/// Whether a request is for the page in a window.
pub(crate) fn is_top(r: &Request) -> bool {
    r.navigation && r.place.around.is_empty()
}
/// The hints for an address, whose site has asked for some of them.
pub(crate) fn hints<'a>(url: &Url, r: &'a Request, asked: &[String]) -> Vec<(&'a str, String)> {
    let has = |n: &str| r.headers.iter().any(|h| h.0.eq_ignore_ascii_case(n));
    // Asking for permission says nothing yet.
    if !is_trustworthy(url) || has("access-control-request-method") || has("service-worker") {
        return Vec::new();
    }
    let (top, origin) = (is_top(r), url.origin());
    let given = |n: &str| r.place.hints.iter().find(|h| h.0 == n);
    let mut out = Vec::new();
    for (n, v) in FREE {
        if !has(n) && (top || given(n).is_none()) {
            out.push((n, if v.is_empty() { crate::brands() } else { v.to_string() }));
        }
    }
    for (n, v, to) in &r.place.hints {
        let wanted = if top { asked.contains(n) && !FREE.iter().any(|f| f.0 == n) } else { to.iter().any(|o| o == "*" || *o == origin || is_wild_for(o, &origin)) };
        if wanted && !has(n) {
            out.push((n, v.clone()));
        }
    }
    out
}
impl Place {
    /// Whether it is in a frame without credentials.
    pub fn is_free(&self) -> bool {
        self.around.last().is_some_and(|t| t.contains('!'))
    }
}

fn header<'a>(r: &'a Request, name: &str) -> &'a str {
    r.headers.iter().find(|h| h.0.eq_ignore_ascii_case(name)).map_or("", |h| &h.1)
}
/// Who asks.
fn asker(r: &Request) -> Option<&Url> {
    r.initiator.as_ref().or(r.referrer.as_ref())
}
fn is_blind(r: &Request) -> bool {
    !r.navigation && header(r, "sec-fetch-mode") == "no-cors"
}

/// Before each step of a request.
pub(crate) fn before(url: &mut Url, r: &mut Request) -> Result<(), Error> {
    let top = r.navigation && r.place.around.is_empty();
    if r.place.upgrade && url.scheme == "http" {
        url.scheme = "https".into();
    }
    if r.place.strict && !top && url.scheme == "http" && !is_trustworthy(url) {
        let picture = matches!(header(r, "sec-fetch-dest"), "image" | "audio" | "video");
        if !picture || r.set || !matches!(url.host, Some(Host::Domain(_))) {
            return Err(Error::Blocked);
        }
        url.scheme = "https".into();
    }
    if r.place.embed == Embed::Plain && is_blind(r) && asker(r).is_some_and(|a| Crossed::between(a, url) != Crossed::No) {
        r.anonymous = true;
    }
    Ok(())
}

/// After each step.
pub(crate) fn after(url: &Url, r: &Request, a: &mut Response) -> Result<(), Error> {
    if !is_welcome(url, r, a, Embed::Any) {
        return Err(Error::Blocked);
    }
    demand(url, r, a)?;
    let dest = header(r, "sec-fetch-dest");
    let kind = mime::of(&a.headers);
    if mime::is_strict(&a.headers) && !is_redirect(a) {
        let wrong = match dest {
            "script" | "worker" | "sharedworker" | "serviceworker" | "audioworklet" | "paintworklet" => !kind.as_ref().is_some_and(|k| k.is_javascript() || k.is_json() || k.essence == "text/css"),
            "style" => kind.as_ref().is_none_or(|k| k.essence != "text/css"),
            _ => false,
        };
        if wrong {
            return Err(Error::Blocked);
        }
    }
    let foreign = asker(r).is_some_and(|f| r.crossed != Crossed::No || Crossed::between(f, url) != Crossed::No);
    // `<object>` is a document.
    if foreign && is_blind(r) && !is_redirect(a) && !matches!(dest, "object" | "embed") && is_private(kind.as_ref(), a) {
        // Scripts would not get to see it.
        if !matches!(dest, "empty" | "") {
            return Err(Error::Blocked);
        }
        a.body.clear();
    }
    Ok(())
}

/// Whether a response is something that the page may let in. It gets a header
/// if that would be reported.
pub fn demand(url: &Url, r: &Request, a: &mut Response) -> Result<(), Error> {
    let watched = !is_welcome(url, r, a, r.place.watch);
    if !is_welcome(url, r, a, r.place.embed) {
        return Err(Error::Unwelcome(watched));
    }
    if watched {
        a.headers.0.push((":unwelcome".into(), String::new()));
    }
    Ok(())
}

/// The cross-origin resource policy check.
fn is_welcome(url: &Url, r: &Request, a: &Response, embed: Embed) -> bool {
    let framed = r.navigation && !r.place.around.is_empty() && embed != Embed::Any;
    let Some(from) = asker(r).filter(|_| framed || is_blind(r)) else { return true };
    let apart = Crossed::between(from, url);
    if apart == Crossed::No {
        return true;
    }
    let told = a.headers.all("cross-origin-resource-policy");
    let policy = match told.as_deref() {
        Some(p @ ("same-origin" | "same-site" | "cross-origin")) => p,
        _ => match embed {
            Embed::Allowed => "same-origin",
            Embed::Plain if framed || !r.anonymous => "same-origin",
            _ => "cross-origin",
        },
    };
    match policy {
        "cross-origin" => true,
        // The scheme does not matter unless the answer was a safe one.
        "same-site" => {
            let mut near = from.clone();
            if from.scheme == "https" && url.scheme == "http" {
                near.scheme = url.scheme.clone();
            }
            cookies::same_site(&near, url)
        }
        _ => false,
    }
}

/// Kinds that nothing but a script or a frame could use, and that are not
/// looked into (opaque-response-blocklisted-never-sniffed).
const NEVER: [&str; 9] =
    ["application/gzip", "application/x-gzip", "application/x-protobuf", "application/zip", "application/pdf", "text/csv", "text/event-stream", "multipart/byteranges", "multipart/signed"];
const OFFICE: [&str; 6] = ["application/msexcel", "application/mspowerpoint", "application/msword", "application/vnd.ces-quick", "application/vnd.ms-", "application/vnd.msword"];
const OFFICE_NEW: [&str; 4] = ["application/vnd.openxmlformats-", "application/vnd.presentation-openxml", "application/vnd.spreadsheet-openxml", "application/vnd.wordprocessing-openxml"];

/// Whether a response of another origin is something that only its own pages
/// should see (opaque response blocking).
fn is_private(kind: Option<&Mime>, a: &Response) -> bool {
    let b = &a.body[..a.body.len().min(1024)];
    let b = b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(b);
    let text = &b[b.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(b.len())..];
    let guarded = [&b")]}'"[..], b"{}&&", b"{} &&"].iter().any(|p| text.starts_with(p));
    let essence = kind.map_or("", |k| k.essence.as_str());
    if essence == "text/css" {
        return false;
    }
    if guarded {
        return true;
    }
    if essence == "image/svg+xml" || kind.is_some_and(Mime::is_javascript) {
        return false;
    }
    if NEVER.contains(&essence) || OFFICE.iter().chain(&OFFICE_NEW).any(|p| essence.starts_with(p)) {
        return true;
    }
    let (html, json, xml) = (essence == "text/html", kind.is_some_and(Mime::is_json), kind.is_some_and(Mime::is_xml));
    let listed = html || json || xml;
    if listed && a.status == 206 || mime::is_strict(&a.headers) && (listed || essence == "text/plain") {
        return true;
    }
    if is_picture(b) {
        return false;
    }
    let plain = essence == "text/plain";
    (html || plain) && looks_like_html(text) || (xml || plain) && text.starts_with(b"<?xml") || (json || plain) && looks_like_json(text)
}
/// Whether bytes begin like a picture, sound or video.
fn is_picture(b: &[u8]) -> bool {
    let known: [&[u8]; 14] = [
        b"\x89PNG", b"\xff\xd8\xff", b"GIF8", b"BM", b"\0\0\x01\0", b"\0\0\x02\0", b"RIFF", b"OggS", b"ID3", b"fLaC", b"\x1a\x45\xdf\xa3", b"\xff\x0a", b"FORM", b".snd",
    ];
    known.iter().any(|k| b.starts_with(k)) || b.get(4..8) == Some(b"ftyp") || matches!(b, [0xff, x, ..] if x & 0xe0 == 0xe0)
}
pub(crate) fn looks_like_html(b: &[u8]) -> bool {
    let mut b = b;
    // Comments say nothing.
    while let Some(rest) = b.strip_prefix(b"<!--") {
        let Some(i) = rest.windows(3).position(|w| w == b"-->") else { return false };
        b = rest[i + 3..].trim_ascii_start();
    }
    let tags = ["<!doctype html", "<script", "<html", "<head", "<iframe", "<h1", "<div", "<font", "<table", "<a", "<style", "<title", "<b", "<body", "<br", "<p"];
    tags.iter().any(|t| {
        b.get(..t.len()).is_some_and(|s| s.eq_ignore_ascii_case(t.as_bytes())) && b.get(t.len()).is_none_or(|c| matches!(c, b' ' | b'>' | b'\t' | b'\n' | b'\r'))
    })
}
/// Whether it begins with an object that has a name, which no script does.
fn looks_like_json(b: &[u8]) -> bool {
    let Some(b) = b.strip_prefix(b"{") else { return false };
    let Some(b) = b.trim_ascii_start().strip_prefix(b"\"") else { return false };
    let (mut escaped, mut i) = (false, 0);
    while let Some(c) = b.get(i) {
        match c {
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'"' => return b[i + 1..].trim_ascii_start().starts_with(b":"),
            b'\n' | b'\r' => return false,
            _ => {}
        }
        i += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Headers;

    #[test]
    fn data_of_others() {
        let private = |kind: &str, body: &str| {
            let mut a = Response::local(&Url::parse("https://a.com/").unwrap(), kind, body.into());
            a.headers = Headers(vec![("Content-Type".into(), kind.into())]);
            is_private(mime::of(&a.headers).as_ref(), &a)
        };
        assert!(private("application/json", "{ \"a\" : 1 }") && !private("application/json", "[1]") && !private("application/json", "{a: 1}"));
        assert!(private("text/html", " <!-- x --> <!DOCTYPE html>") && !private("text/html", "var a = 1") && !private("text/html", "\u{feff}/*<html>*/"));
        assert!(private("image/png", ")]}'\n[1]") && !private("text/css", ")]}'\n[1]") && !private("text/javascript", "{\"a\": 1}"));
        assert!(private("text/plain", "<?xml version=\"1.0\"?>") && private("application/pdf", "") && !private("", "<html>"));
    }

    #[test]
    fn mixed_content() {
        let go = |url: &str, dest: &str, strict: bool, set: bool| {
            let mut u = Url::parse(url).unwrap();
            let mut r = Request { headers: vec![("Sec-Fetch-Dest".into(), dest.into())], set, ..Default::default() };
            r.place.strict = strict;
            before(&mut u, &mut r).ok().map(|_| u.to_string())
        };
        assert_eq!(go("http://a.com/", "image", true, false).as_deref(), Some("https://a.com/"));
        assert_eq!(go("http://a.com/", "image", false, false).as_deref(), Some("http://a.com/"));
        assert_eq!((go("http://a.com/", "image", true, true), go("http://1.2.3.4/", "image", true, false), go("http://a.com/", "script", true, false)), (None, None, None));
        assert_eq!(go("http://localhost/", "script", true, false).as_deref(), Some("http://localhost/"));
    }
}
