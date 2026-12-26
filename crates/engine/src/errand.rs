//! Requests that go on when the page that made them has gone: beacons and
//! what `fetchLater` sends. What scripts do for `fetch` otherwise is done
//! here again, from the check of the first address to the last redirect.

use rustium_net::{Client, Request, Response};
use rustium_url::Url;

pub(crate) struct Errand {
    pub url: Url,
    pub request: Request,
    /// Whether the answer has to say that the origin may see it.
    pub cors: bool,
    /// Whether cookies go to other origins too, or to none.
    pub include: bool,
    pub omit: bool,
    pub origin: String,
}

/// Header names that are always fine with others, for the types of forms.
fn is_simple(h: &(String, String)) -> bool {
    let v = h.1.trim().to_ascii_lowercase();
    match h.0.to_ascii_lowercase().as_str() {
        "accept" | "accept-language" | "content-language" => h.1.len() <= 128,
        "content-type" => {
            let kind = v.split(';').next().unwrap_or("").trim();
            h.1.len() <= 128 && ["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"].contains(&kind)
        }
        _ => false,
    }
}

impl Errand {
    /// Blocks until it is done.
    pub fn run(mut self, client: &Client) -> Result<Response, String> {
        let guard = self.request.guard.take();
        let (mut hops, mut far, mut tainted) = (0, false, false);
        loop {
            let to = self.url.origin();
            far |= to != self.origin || self.origin == "null";
            let me = if tainted { "null" } else { &self.origin }.to_string();
            let cookies = self.include || !far && !self.omit;
            let checked = far && self.cors;
            let mut r = self.request.clone();
            (r.anonymous, r.keep_redirects) = (!cookies, true);
            r.headers.retain(|h| !h.0.eq_ignore_ascii_case("origin"));
            let mode = if self.cors { "cors" } else { "no-cors" };
            r.headers.push(("sec-fetch-dest".into(), "empty".into()));
            r.headers.push(("sec-fetch-mode".into(), mode.into()));
            if checked || !matches!(r.method.as_str(), "" | "GET" | "HEAD") {
                let from = Url::parse(&me).ok();
                let hides = !self.cors && from.as_ref().is_none_or(|f| r.policy.hides_origin(f, &self.url));
                r.headers.push(("Origin".into(), if hides { "null".into() } else { me.clone() }));
            }
            let allows = |a: &Response| {
                let o = a.headers.get("access-control-allow-origin").unwrap_or("").trim().to_string();
                (o == me || o == "*" && !cookies) && (!cookies || a.headers.get("access-control-allow-credentials").is_some_and(|v| v.trim() == "true"))
            };
            let mut odd: Vec<String> = self.request.headers.iter().filter(|h| !is_simple(h)).map(|h| h.0.to_ascii_lowercase()).collect();
            odd.sort();
            odd.dedup();
            let plain = matches!(r.method.as_str(), "" | "GET" | "HEAD" | "POST");
            if checked && (!odd.is_empty() || !plain) {
                let mut ask = Request { method: "OPTIONS".into(), body: Vec::new(), anonymous: true, ..r.clone() };
                ask.headers = vec![("accept".into(), "*/*".into()), ("origin".into(), me.clone()), ("sec-fetch-dest".into(), "empty".into()), ("sec-fetch-mode".into(), "cors".into()), ("access-control-request-method".into(), r.method.clone())];
                if !odd.is_empty() {
                    ask.headers.push(("access-control-request-headers".into(), odd.join(",")));
                }
                let a = client.fetch(&self.url, &ask).map_err(|e| e.to_string())?;
                let list = |n: &str| a.headers.all(n).unwrap_or_default().split(',').map(|x| x.trim().to_ascii_lowercase()).collect::<Vec<_>>();
                let (methods, names) = (list("access-control-allow-methods"), list("access-control-allow-headers"));
                let any = |l: &[String]| !cookies && l.iter().any(|x| x == "*");
                let fine = (200..300).contains(&a.status) && allows(&a) && (plain || methods.contains(&r.method.to_ascii_lowercase()) || any(&methods)) && odd.iter().all(|n| names.contains(n) || any(&names) && n != "authorization");
                if !fine {
                    return Err("the other site did not allow it".into());
                }
            }
            let a = client.fetch(&self.url, &r).map_err(|e| e.to_string())?;
            if checked && !allows(&a) {
                return Err("the other site did not allow it".into());
            }
            let next = Some(&a).filter(|a| matches!(a.status, 301 | 302 | 303 | 307 | 308)).and_then(|a| a.headers.get("location"));
            let Some(next) = next else { return Ok(a) };
            let mut next = self.url.join(next).map_err(|_| "a redirect goes nowhere")?;
            hops += 1;
            let named = !next.username.is_empty() || !next.password.is_empty();
            let away = next.origin() != to;
            if hops > 20 || !matches!(next.scheme.as_str(), "http" | "https") || self.cors && named && (far || away) || guard.as_ref().is_some_and(|g| !(g.0)(&next)) {
                return Err("a redirect is not allowed".into());
            }
            if next.fragment.is_none() {
                next.fragment = self.url.fragment.clone();
            }
            if let Some(p) = a.headers.all("referrer-policy").and_then(|p| rustium_net::ReferrerPolicy::from_header(&p)) {
                self.request.policy = p;
            }
            if a.status == 303 && !matches!(r.method.as_str(), "" | "GET" | "HEAD") || matches!(a.status, 301 | 302) && r.method == "POST" {
                self.request.method = "GET".into();
                self.request.body.clear();
                self.request.headers.retain(|h| !h.0.to_ascii_lowercase().starts_with("content-"));
            }
            if away {
                self.request.headers.retain(|h| !h.0.eq_ignore_ascii_case("authorization"));
            }
            if let Some(from) = &self.request.initiator {
                self.request.crossed = self.request.crossed.max(rustium_net::Crossed::between(from, &self.url));
            }
            self.request.first.get_or_insert_with(|| self.url.clone());
            tainted |= away && to != self.origin;
            self.url = next;
        }
    }
}
