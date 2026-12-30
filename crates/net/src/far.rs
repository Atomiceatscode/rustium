//! The client of a process that has no network: another one, which started it,
//! loads things for it (see `rustium_gate`).

use crate::cache::CacheMode;
use crate::parts::{Part, Sink};
use crate::sessions::{Carrier, CarrierDo, CarrierEvent, CarrierOptions, Opening};
use crate::{lock, Client, Crossed, Embed, Place, Error, Headers, Marks, ReferrerPolicy, Request, Response, Socket, SocketEvent, MARKS};
use rustium_gate::{names, pack, unpack, Gate, Pack};
use rustium_url::Url;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

names! {
    CacheMode { Default, NoStore, Reload, NoCache, ForceCache, OnlyIfCached }
    ReferrerPolicy { NoReferrer, NoReferrerWhenDowngrade, Origin, OriginWhenCrossOrigin, SameOrigin, StrictOrigin, StrictOriginWhenCrossOrigin, UnsafeUrl }
    Crossed { No, Origin, Site }
    Embed { Any, Allowed, Plain }
}
impl Pack for Headers {
    fn put(&self, out: &mut Vec<u8>) {
        self.0.put(out);
    }
    fn get(from: &mut &[u8]) -> Option<Headers> {
        Vec::get(from).map(Headers)
    }
}
/// An address as text.
#[derive(Clone, Debug)]
pub struct At(pub Url);
impl Pack for At {
    fn put(&self, out: &mut Vec<u8>) {
        self.0.to_string().put(out);
    }
    fn get(from: &mut &[u8]) -> Option<At> {
        Url::parse(&String::get(from)?).ok().map(At)
    }
}
/// What matters of a request on the other side.
impl Pack for Request {
    fn put(&self, out: &mut Vec<u8>) {
        let at = |u: &Option<Url>| u.clone().map(At);
        (self.method.clone(), self.headers.clone(), at(&self.referrer), at(&self.initiator), self.policy, self.anonymous).put(out);
        (self.crossed, self.keep_redirects, self.cache, self.navigation, self.set).put(out);
        (self.place.around.clone(), self.place.strict, self.place.upgrade, self.place.embed, self.place.watch, self.place.hints.clone()).put(out);
        self.body.put(out);
    }
    fn get(from: &mut &[u8]) -> Option<Request> {
        type First = (String, Vec<(String, String)>, Option<At>, Option<At>, ReferrerPolicy, bool);
        let (method, headers, referrer, initiator, policy, anonymous) = First::get(from)?;
        let (crossed, keep_redirects, cache, navigation, set) = Pack::get(from)?;
        let (around, strict, upgrade, embed, watch, hints) = Pack::get(from)?;
        let place = Place { around, strict, upgrade, embed, watch, hints };
        let (referrer, initiator) = (referrer.map(|a| a.0), initiator.map(|a| a.0));
        Some(Request { method, headers, referrer, initiator, policy, anonymous, crossed, keep_redirects, cache, navigation, set, place, body: Pack::get(from)?, ..Default::default() })
    }
}
/// Without what only the side that asks knows.
impl Pack for Response {
    fn put(&self, out: &mut Vec<u8>) {
        At(self.url.clone()).put(out);
        self.status.put(out);
        self.headers.put(out);
        self.body.put(out);
    }
    fn get(from: &mut &[u8]) -> Option<Response> {
        Some(Response { url: At::get(from)?.0, status: Pack::get(from)?, headers: Pack::get(from)?, body: Pack::get(from)?, referrer: None, timing: None })
    }
}
impl Pack for Marks {
    fn put(&self, out: &mut Vec<u8>) {
        (self.connect, self.secure, self.request, self.response).put(out);
        (self.protocol.to_string(), self.encoded, self.decoded, self.cached).put(out);
    }
    fn get(from: &mut &[u8]) -> Option<Marks> {
        let (connect, secure, request, response) = Pack::get(from)?;
        let (protocol, encoded, decoded, cached): (String, _, _, _) = Pack::get(from)?;
        let protocol = ["http/1.1", "h2", "http/1.0", "h3"].into_iter().find(|p| *p == protocol).unwrap_or("");
        Some(Marks { connect, secure, request, response, protocol, encoded, decoded, cached })
    }
}
impl Pack for Error {
    fn put(&self, out: &mut Vec<u8>) {
        let kind = match self {
            Error::Blocked => 1u8,
            Error::NotCached => 2,
            Error::BadUrl => 3,
            Error::Unwelcome(false) => 4,
            Error::Unwelcome(true) => 5,
            _ => 0,
        };
        (kind, self.to_string()).put(out);
    }
    fn get(from: &mut &[u8]) -> Option<Error> {
        let (kind, text): (u8, String) = Pack::get(from)?;
        Some(match kind {
            1 => Error::Blocked,
            2 => Error::NotCached,
            3 => Error::BadUrl,
            4 => Error::Unwelcome(false),
            5 => Error::Unwelcome(true),
            _ => Error::Told(text),
        })
    }
}
impl Pack for Part {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            Part::Head(_) => true.put(out),
            Part::Bytes(_) => false.put(out),
        }
        match self {
            Part::Head(r) => r.put(out),
            Part::Bytes(b) => b.put(out),
        }
    }
    fn get(from: &mut &[u8]) -> Option<Part> {
        Some(if bool::get(from)? { Part::Head(Pack::get(from)?) } else { Part::Bytes(Pack::get(from)?) })
    }
}
/// What the other side says about a connection.
pub(crate) enum FromSocket {
    Event(SocketEvent),
    /// So many bytes have been sent.
    Wrote(usize),
}
impl Pack for FromSocket {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            FromSocket::Event(SocketEvent::Open { protocol }) => (0u8, protocol.clone()).put(out),
            FromSocket::Event(SocketEvent::Text(t)) => {
                out.push(1);
                t.put(out);
            }
            FromSocket::Event(SocketEvent::Binary(b)) => {
                out.push(2);
                b.put(out);
            }
            FromSocket::Event(SocketEvent::Sent(n)) => (3u8, *n).put(out),
            FromSocket::Event(SocketEvent::Closed { code, reason, clean }) => (4u8, *code, reason.clone(), *clean).put(out),
            FromSocket::Wrote(n) => (5u8, *n).put(out),
        }
    }
    fn get(from: &mut &[u8]) -> Option<FromSocket> {
        Some(FromSocket::Event(match u8::get(from)? {
            0 => SocketEvent::Open { protocol: Pack::get(from)? },
            1 => SocketEvent::Text(Pack::get(from)?),
            2 => SocketEvent::Binary(Pack::get(from)?),
            3 => SocketEvent::Sent(Pack::get(from)?),
            4 => SocketEvent::Closed { code: Pack::get(from)?, reason: Pack::get(from)?, clean: Pack::get(from)? },
            5 => return Pack::get(from).map(FromSocket::Wrote),
            _ => return None,
        }))
    }
}

fn gone() -> Error {
    Error::Told("the browser is gone".into())
}

/// One request and response. Changes the address if its site wants TLS.
pub(crate) fn exchange(g: &Arc<Gate>, url: &mut Url, request: &Request) -> Result<Response, Error> {
    let ear = request.sink.clone().map(|s| {
        let to = g.clone();
        let own = Arc::new(std::sync::OnceLock::new());
        let known = own.clone();
        let ear = g.hear(move |p: Part| {
            s.pass(p);
            if s.stopped() {
                if let Some(ear) = known.get() {
                    to.tell("net stop", ear);
                }
            }
            true
        });
        let _ = own.set(ear);
        ear
    });
    let r = g.ask::<(Result<Response, Error>, At, Marks)>("net fetch", &(At(url.clone()), ear, request.clone()));
    if let Some(ear) = ear {
        g.forget(ear);
    }
    let (r, at, marks) = r.ok_or_else(gone)?;
    *url = at.0;
    crate::mark(|m| *m = marks);
    r
}
pub(crate) fn file(g: &Gate, url: &Url) -> Result<Response, Error> {
    g.ask("net file", &At(url.clone())).ok_or(Error::Blocked)?
}
pub(crate) fn script_cookies(g: &Gate, url: &Url, around: &[String]) -> String {
    g.ask("net cookies", &(At(url.clone()), around.to_vec())).unwrap_or_default()
}
pub(crate) fn clear_cookies(g: &Gate) {
    g.ask::<()>("net cookies clear", &());
}
pub(crate) fn set_script_cookie(g: &Gate, url: &Url, around: &[String], cookie: &str) -> bool {
    g.ask("net cookie", &(At(url.clone()), around.to_vec(), cookie.to_string())).unwrap_or(false)
}
pub(crate) fn cookie_list(g: &Gate, url: &Url, around: &[String]) -> Vec<(String, String)> {
    g.ask("net cookie list", &(At(url.clone()), around.to_vec())).unwrap_or_default()
}
pub(crate) fn watch_cookies(g: &Arc<Gate>, url: Url, around: &[String], w: crate::cookies::Watcher) {
    let w = Mutex::new(w);
    let (to, own) = (g.clone(), Arc::new(std::sync::OnceLock::new()));
    let known = own.clone();
    let ear = g.hear(move |(name, value): (String, Option<String>)| {
        let more = lock(&w)(&name, value.as_deref());
        if let Some(ear) = known.get().filter(|_| !more) {
            to.tell("net cookies unwatch", ear);
        }
        more
    });
    let _ = own.set(ear);
    g.ask::<()>("net cookies watch", &(At(url), around.to_vec(), ear));
}
pub(crate) fn open_socket(g: &Gate, ear: u32, url: Url, protocols: Vec<String>, from: (String, Vec<String>), one_by_one: bool) {
    g.tell("net socket", &(ear, At(url), protocols, from, one_by_one));
}
pub(crate) fn open_carrier(g: &Gate, ear: u32, url: Url, options: CarrierOptions) {
    g.tell("net carrier", &(ear, At(url), options));
}

/// The side that has the network.
#[derive(Default)]
pub struct Server {
    pub client: Arc<Client>,
    /// Requests whose bodies nobody wants any more can be stopped.
    loads: Mutex<HashMap<u32, Arc<AtomicBool>>>,
    sockets: Arc<Mutex<HashMap<u32, Socket>>>,
    carriers: Mutex<HashMap<u32, Carrier>>,
    /// The page may see files, as it is one itself.
    pub files: AtomicBool,
    /// Asks the user about that when it is needed.
    pub ask: Option<Box<dyn Fn(&Url) -> bool + Send + Sync>>,
    /// Who no longer cares about cookies.
    deaf: Arc<Mutex<HashSet<u32>>>,
}
impl Server {
    /// Does what a message says whose topic begins with `net `.
    pub fn handle(&self, g: &Arc<Gate>, topic: &str, body: &[u8]) -> Option<Vec<u8>> {
        let cookies = |url: &Url| matches!(url.scheme.as_str(), "http" | "https" | "ws" | "wss");
        match topic {
            "net fetch" => {
                let (At(mut url), ear, mut request): (At, Option<u32>, Request) = unpack(body)?;
                request.sink = ear.map(|ear| {
                    let stopped = Arc::new(AtomicBool::new(false));
                    lock(&self.loads).insert(ear, stopped.clone());
                    let g = g.clone();
                    Sink::new(stopped, move |p| g.news(ear, &p))
                });
                crate::mark(|m| *m = Marks::default());
                self.client.share();
                let r = self.client.hop(&mut url, &request);
                if let Some(ear) = ear {
                    lock(&self.loads).remove(&ear);
                }
                Some(pack(&(r, At(url), MARKS.with(|m| m.get()))))
            }
            "net stop" => {
                if let Some(s) = lock(&self.loads).get(&unpack(body)?) {
                    s.store(true, Ordering::Relaxed);
                }
                None
            }
            "net file" => {
                let At(url) = unpack(body)?;
                let may = self.files.load(Ordering::Relaxed) || self.ask.as_ref().is_some_and(|a| a(&url));
                self.files.fetch_or(may, Ordering::Relaxed);
                may.then(|| pack(&crate::fetch_file(&url)))
            }
            "net cookies" => {
                let (At(url), around): (At, Vec<String>) = unpack(body)?;
                Some(pack(&self.client.script_cookies(&url, &around)))
            }
            "net cookies clear" => {
                self.client.clear_cookies();
                Some(Vec::new())
            }
            "net cookie" => {
                let (At(url), around, s): (At, Vec<String>, String) = unpack(body)?;
                Some(pack(&(cookies(&url) && self.client.set_script_cookie(&url, &around, &s))))
            }
            "net cookie list" => {
                let (At(url), around): (At, Vec<String>) = unpack(body)?;
                Some(pack(&self.client.cookie_list(&url, &around)))
            }
            "net cookies watch" => {
                let (At(url), around, ear): (At, Vec<String>, u32) = unpack(body)?;
                let (g, gone) = (g.clone(), self.deaf.clone());
                self.client.watch_cookies(url, &around, Box::new(move |name, value| {
                    if lock(&gone).contains(&ear) {
                        return false;
                    }
                    g.news(ear, &(name.to_string(), value.map(str::to_string)));
                    true
                }));
                Some(Vec::new())
            }
            "net cookies unwatch" => {
                lock(&self.deaf).insert(unpack(body)?);
                None
            }
            "net socket" => {
                let (ear, At(url), protocols, from, one_by_one): (u32, At, _, _, _) = unpack(body)?;
                let (to, all, wrote) = (g.clone(), self.sockets.clone(), g.clone());
                let s = Socket::open_with(self.client.clone(), url, protocols, from, one_by_one, move |e| {
                    let last = matches!(e, SocketEvent::Closed { .. });
                    to.news(ear, &FromSocket::Event(e));
                    if last {
                        // Its thread is this one, and need not wait for itself.
                        drop(lock(&all).remove(&ear));
                    }
                }, Some(Box::new(move |n| wrote.news(ear, &FromSocket::Wrote(n)))));
                lock(&self.sockets).insert(ear, s);
                None
            }
            "net carrier" => {
                let (ear, At(url), options): Opening = unpack(body)?;
                let to = g.clone();
                let c = Carrier::open_with(self.client.clone(), url, options, move |e: CarrierEvent| to.news(ear, &e));
                lock(&self.carriers).insert(ear, c);
                None
            }
            "net carrier do" => {
                let (ear, what): (u32, CarrierDo) = unpack(body)?;
                lock(&self.carriers).get(&ear)?.act(what);
                None
            }
            "net carrier drop" => {
                let gone = lock(&self.carriers).remove(&unpack(body)?);
                drop(gone);
                None
            }
            "net socket send" => {
                let mut b = body;
                let (ear, op): (u32, u8) = Pack::get(&mut b)?;
                lock(&self.sockets).get(&ear)?.send(op, Pack::get(&mut b)?);
                None
            }
            "net socket close" => {
                let (ear, code, reason): (u32, Option<u16>, String) = unpack(body)?;
                lock(&self.sockets).get(&ear)?.close(code, &reason);
                None
            }
            "net socket abort" => {
                lock(&self.sockets).get(&unpack(body)?)?.abort();
                None
            }
            "net socket take" => {
                lock(&self.sockets).get(&unpack(body)?)?.take();
                None
            }
            "net socket drop" => {
                drop(lock(&self.sockets).remove(&unpack(body)?));
                None
            }
            _ => None,
        }
    }
}
