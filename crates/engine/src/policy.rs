//! What a document has been told not to do: its Content Security Policy, its
//! sandbox, how much its requests tell about where they come from, and the
//! integrity that it expects of what it loads.

use rustium_dom::NodeId;
use rustium_net::{Embed, ReferrerPolicy};
use rustium_url::Url;
use std::sync::{Arc, Mutex};

/// The rules of a document, which the documents that it makes inherit.
#[derive(Clone, Default)]
pub(crate) struct Rules {
    pub referrer: ReferrerPolicy,
    pub csp: Vec<Arc<Csp>>,
    /// What a sandbox around the document still allows, if there is one.
    pub sandbox: Option<String>,
    /// `document.domain` may widen the origin.
    pub keyed: bool,
    /// The `Reporting-Endpoints` header, `Integrity-Policy` with whether it
    /// only reports, and `Link`.
    pub endpoints: String,
    /// The older `Report-To` header.
    pub groups: String,
    pub integrity: Vec<(IntegrityPolicy, bool)>,
    pub links: String,
    /// How the response came about, with its status and type.
    pub timing: Option<(Box<rustium_net::Timing>, u16, String)>,
    /// The `Refresh` header.
    pub refresh: Option<String>,
    pub features: crate::features::Features,
    /// What it would not be allowed to use, which is only reported.
    pub features_watch: crate::features::Features,
    /// What the page has asked to be told about the browser.
    pub hints: Vec<&'static str>,
    /// Whether it is within or belongs to something that is not secure.
    pub insecure: bool,
    /// For the worker of a page: which agents it could share memory with.
    pub cluster: Option<String>,
    /// A document around it upgrades its requests.
    pub upgrade: bool,
    /// What it demands of what is in it.
    pub embed: Embed,
    /// What it would demand, and where both kinds of reports go.
    pub watch: Embed,
    pub embed_to: [String; 2],
    /// Who may share a group of windows with it.
    pub opening: Opening,
    /// Its window has kept others out, so that it could share memory.
    pub isolated: bool,
}

/// What `Cross-Origin-Opener-Policy` says.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(crate) enum Opening {
    #[default]
    Any,
    /// Windows of the same origin with the same policy.
    Same,
    /// These, and nothing that hasn't said what it may embed.
    Isolated,
    /// The same, but it may open others.
    Popups,
    /// Nobody that opens it, but it may open others.
    Alone,
}
impl Opening {
    /// What the two headers of a response mean.
    pub fn read(url: &Url, opener: Option<&str>, embedder: Option<&str>) -> Opening {
        let Some((word, _)) = opener.filter(|_| rustium_net::is_trustworthy(url)).and_then(rustium_net::mime::word) else { return Opening::Any };
        let embeds = embedder.and_then(rustium_net::mime::word).and_then(|w| Embed::named(w.0)).is_some_and(|e| e != Embed::Any);
        match word {
            "same-origin" if embeds => Opening::Isolated,
            "same-origin" => Opening::Same,
            "same-origin-allow-popups" => Opening::Popups,
            "noopener-allow-popups" => Opening::Alone,
            _ => Opening::Any,
        }
    }
    /// Whether a window has to leave its group when it goes from one document
    /// to another. Each comes with its origin.
    pub fn parts(from: (Opening, &str), to: (Opening, &str), first: bool) -> bool {
        let same = from == to || from.0 == Opening::Any && to.0 == Opening::Any;
        let popup = first && matches!(from.0, Opening::Popups | Opening::Alone) && to.0 == Opening::Any;
        to.0 == Opening::Alone || !same && !popup
    }
}

impl Rules {
    /// The rules that come with a response.
    pub fn of(r: &rustium_net::Response) -> Rules {
        let mut rules = Rules::default();
        if let Some(p) = r.headers.all("referrer-policy").and_then(|p| ReferrerPolicy::from_header(&p)) {
            rules.referrer = p;
        }
        rules.keyed = r.headers.get("origin-agent-cluster").and_then(|v| v.trim().strip_prefix("?1")).is_some_and(|v| v.is_empty() || v.starts_with(';'));
        if rustium_net::is_trustworthy(&r.url) {
            for (i, name) in ["cross-origin-embedder-policy", "cross-origin-embedder-policy-report-only"].into_iter().enumerate() {
                let Some(v) = r.headers.all(name) else { continue };
                let Some((word, params)) = rustium_net::mime::word(&v) else { continue };
                *[&mut rules.embed, &mut rules.watch][i] = Embed::named(word).unwrap_or_default();
                rules.embed_to[i] = params.into_iter().find(|p| p.0 == "report-to").and_then(|p| p.1).unwrap_or_default();
            }
        }
        rules.opening = Opening::read(&r.url, r.headers.all("cross-origin-opener-policy").as_deref(), r.headers.all("cross-origin-embedder-policy").as_deref());
        rules.isolated = rules.opening == Opening::Isolated;
        rules.keyed |= rules.isolated;
        rules.endpoints = r.headers.all("reporting-endpoints").unwrap_or_default();
        rules.groups = r.headers.all("report-to").unwrap_or_default();
        rules.links = r.headers.all("link").unwrap_or_default();
        rules.features = r.headers.all("permissions-policy").map(|p| crate::features::Features::of_header(&p)).unwrap_or_default();
        rules.features_watch = r.headers.all("permissions-policy-report-only").map(|p| crate::features::Features::of_header(&p)).unwrap_or_default();
        rules.hints = r.headers.get(":hints").map(crate::hints::named).unwrap_or_default();
        for (name, report_only) in [("integrity-policy", false), ("integrity-policy-report-only", true)] {
            rules.integrity.extend(r.headers.all(name).and_then(|t| IntegrityPolicy::parse(&t)).map(|p| (p, report_only)));
        }
        rules.timing = r.timing.clone().map(|t| (t, r.status, r.content_type().to_string()));
        rules.refresh = r.headers.get("refresh").map(str::to_string);
        for (name, value) in &r.headers.0 {
            let report_only = name.eq_ignore_ascii_case("content-security-policy-report-only");
            if report_only || name.eq_ignore_ascii_case("content-security-policy") {
                rules.csp.extend(Csp::parse_list(value, report_only, Some(&r.url)));
            }
        }
        let boxes: Vec<String> = rules.csp.iter().filter(|c| !c.report_only).filter_map(|c| c.get("sandbox").map(|l| l.join(" ").to_ascii_lowercase())).collect();
        boxes.iter().for_each(|b| rules.confine(Some(b)));
        rules
    }
    /// Adds a sandbox to the ones that are there.
    pub fn confine(&mut self, allowed: Option<&str>) {
        let Some(new) = allowed else { return };
        self.sandbox = Some(match &self.sandbox {
            Some(old) => old.split_ascii_whitespace().filter(|w| has(new, w)).collect::<Vec<_>>().join(" "),
            None => new.to_string(),
        });
    }
    /// What a document or worker without a response of its own takes over.
    pub fn embed_like(&mut self, other: &Rules) {
        (self.embed, self.watch, self.embed_to) = (other.embed, other.watch, other.embed_to.clone());
    }
    /// Whether the sandbox lets the document do something.
    pub fn permits(&self, what: &str) -> bool {
        self.sandbox.as_ref().is_none_or(|s| has(s, what))
    }
}
fn has(list: &str, word: &str) -> bool {
    list.split_ascii_whitespace().any(|w| w == word)
}

/// One policy: the names of its directives with their values.
#[derive(Debug, Default)]
pub(crate) struct Csp {
    directives: Vec<(String, Vec<String>)>,
    pub report_only: bool,
    pub by_header: bool,
    pub text: String,
    /// What `'self'` stands for.
    own: Option<Url>,
}

/// What a policy decides about.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Use {
    Connect,
    Font,
    Frame,
    Image,
    Media,
    Object,
    Script,
    Style,
    Worker,
    FormAction,
    BaseUri,
}
/// Code or style in the document itself.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Inline {
    Script,
    ScriptAttr,
    Style,
    StyleAttr,
    /// The address of a `javascript:` navigation.
    Navigation,
}

impl Use {
    /// The directives that decide, the first of which is reported.
    fn chain(self) -> &'static [&'static str] {
        match self {
            Use::Connect => &["connect-src", "default-src"],
            Use::Font => &["font-src", "default-src"],
            Use::Frame => &["frame-src", "child-src", "default-src"],
            Use::Image => &["img-src", "default-src"],
            Use::Media => &["media-src", "default-src"],
            Use::Object => &["object-src", "default-src"],
            Use::Script => &["script-src-elem", "script-src", "default-src"],
            Use::Style => &["style-src-elem", "style-src", "default-src"],
            Use::Worker => &["worker-src", "child-src", "script-src", "default-src"],
            Use::FormAction => &["form-action"],
            Use::BaseUri => &["base-uri"],
        }
    }
}
impl Inline {
    fn chain(self) -> &'static [&'static str] {
        match self {
            Inline::Script | Inline::Navigation => &["script-src-elem", "script-src", "default-src"],
            Inline::ScriptAttr => &["script-src-attr", "script-src", "default-src"],
            Inline::Style => &["style-src-elem", "style-src", "default-src"],
            Inline::StyleAttr => &["style-src-attr", "style-src", "default-src"],
        }
    }
}

/// What is known about the element that asks for something.
#[derive(Clone, Debug, Default)]
pub(crate) struct Asker {
    pub node: Option<NodeId>,
    pub nonce: String,
    pub parser_inserted: bool,
    pub integrity: String,
    /// What a script or module is, if it is something else.
    pub what: Option<Use>,
    /// The destination, if that does not say it all.
    pub dest: Option<&'static str>,
    /// How wide a picture will be.
    pub width: Option<f32>,
}

/// Something that a policy has forbidden, or would have.
#[derive(Clone, Debug, Default)]
pub(crate) struct Violation {
    pub directive: &'static str,
    /// An address, or a word such as `inline`.
    pub blocked: String,
    pub policy: String,
    pub report_only: bool,
    pub sample: String,
    pub node: Option<NodeId>,
    /// Where reports go.
    pub reports: Vec<String>,
    pub group: String,
    /// It was against an `Integrity-Policy`.
    pub integrity: bool,
}
pub(crate) type Violations = Arc<Mutex<Vec<Violation>>>;

const HASHES: [&str; 3] = ["'sha256-", "'sha384-", "'sha512-"];

impl Csp {
    pub fn parse_list(text: &str, report_only: bool, own: Option<&Url>) -> Vec<Arc<Csp>> {
        text.split(',').filter_map(|t| Csp::parse(t, report_only, own)).map(Arc::new).collect()
    }
    /// The policy of a `<meta>`, where some directives mean nothing.
    pub fn of_meta(text: &str, own: Option<&Url>) -> Vec<Arc<Csp>> {
        let parsed = text.split(',').filter_map(|t| Csp::parse(t, false, own));
        let clean = parsed.map(|mut c| {
            c.by_header = false;
            c.directives.retain(|d| !matches!(d.0.as_str(), "report-uri" | "frame-ancestors" | "sandbox"));
            c
        });
        clean.filter(|c| !c.directives.is_empty()).map(Arc::new).collect()
    }
    fn parse(text: &str, report_only: bool, own: Option<&Url>) -> Option<Csp> {
        let mut c = Csp { report_only, by_header: true, text: text.trim_matches([' ', '\t', '\n', '\r', '\x0c']).to_string(), own: own.cloned(), ..Default::default() };
        for d in text.split(';') {
            let mut words = d.split_ascii_whitespace();
            let Some(name) = words.next().filter(|_| d.bytes().all(|b| b.is_ascii_graphic() || b.is_ascii_whitespace())) else { continue };
            let name = name.to_ascii_lowercase();
            if !c.directives.iter().any(|d| d.0 == name) {
                c.directives.push((name, words.map(str::to_string).collect()));
            }
        }
        (!c.directives.is_empty()).then_some(c)
    }
    pub fn get(&self, name: &str) -> Option<&[String]> {
        self.directives.iter().find(|d| d.0 == name).map(|d| &d.1[..])
    }
    fn first(&self, chain: &[&str]) -> Option<&[String]> {
        chain.iter().find_map(|n| self.get(n))
    }

    fn violation(&self, directive: &'static str, blocked: String, list: &[String], sample: &str, node: Option<NodeId>) -> Violation {
        let quoted = list.iter().any(|s| s.eq_ignore_ascii_case("'report-sample'"));
        Violation {
            directive,
            blocked,
            policy: self.text.clone(),
            report_only: self.report_only,
            sample: if quoted { sample.chars().take(40).collect() } else { String::new() },
            node,
            reports: if self.get("report-to").is_some() { Vec::new() } else { self.get("report-uri").unwrap_or(&[]).to_vec() },
            group: self.get("report-to").and_then(|g| g.first()).cloned().unwrap_or_default(),
            integrity: false,
        }
    }

    /// Whether something may come from an address.
    fn url(&self, what: Use, url: &Url, redirected: bool, asker: &Asker) -> Result<(), &[String]> {
        let Some(list) = self.first(what.chain()) else { return Ok(()) };
        if matches!(what, Use::Script | Use::Style) && nonce_matches(list, &asker.nonce) {
            return Ok(());
        }
        if matches!(what, Use::Script) {
            // A script whose contents are known is as good as one in the page.
            let known = asker.integrity.split_ascii_whitespace().map(|h| h.split('?').next().unwrap_or("")).collect::<Vec<_>>();
            let hashes: Vec<&str> = known.into_iter().filter(|h| HASHES.iter().any(|p| starts(h, &p[1..]))).collect();
            if !hashes.is_empty() && hashes.iter().all(|h| list.iter().any(|s| same_hash(s, h))) {
                return Ok(());
            }
        }
        if matches!(what, Use::Script | Use::Worker) && list.iter().any(|s| s.eq_ignore_ascii_case("'strict-dynamic'")) {
            return if asker.parser_inserted { Err(list) } else { Ok(()) };
        }
        if list.iter().any(|s| self.matches(s, url, redirected)) { Ok(()) } else { Err(list) }
    }

    /// Whether an expression in a list of sources stands for an address.
    fn matches(&self, source: &str, url: &Url, redirected: bool) -> bool {
        let scheme = url.scheme.as_str();
        if source == "*" {
            return matches!(scheme, "http" | "https" | "ws" | "wss") || self.own.as_ref().is_some_and(|o| o.scheme == scheme);
        }
        if source.eq_ignore_ascii_case("'self'") {
            let Some(own) = &self.own else { return false };
            // The origin of these is that of who made them.
            if matches!(scheme, "blob" | "filesystem") {
                return false;
            }
            if own.origin() == url.origin() && own.origin() != "null" {
                return true;
            }
            let ports = port(own) == port(url) || is_default(own) && is_default(url);
            return own.host.is_some() && own.host_str() == url.host_str() && ports && (matches!(scheme, "https" | "wss") || own.scheme == "http" && scheme == "ws");
        }
        if source.starts_with('\'') {
            return false;
        }
        if let Some(s) = source.strip_suffix(':').filter(|s| is_scheme(s)) {
            return scheme_matches(&s.to_ascii_lowercase(), scheme);
        }
        let (want, rest) = match source.split_once("://") {
            Some((s, r)) => (Some(s.to_ascii_lowercase()), r),
            None => (None, source),
        };
        let (host, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        let (host, want_port) = match host.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (host, None),
        };
        let by_scheme = match &want {
            Some(w) => scheme_matches(w, scheme),
            None => self.own.as_ref().is_some_and(|o| scheme_matches(&o.scheme, scheme)),
        };
        let name = url.host_str().to_ascii_lowercase();
        let host = host.to_ascii_lowercase();
        let by_host = !name.is_empty() && match host.strip_prefix('*') {
            Some("") => true,
            Some(tail) => name.len() > tail.len() && name.ends_with(tail),
            None => host == name,
        };
        let by_port = match want_port {
            Some("*") => true,
            Some(p) => p.parse::<u16>().ok().is_some_and(|p| Some(p) == port(url) || p == 80 && port(url) == Some(443) && matches!(scheme, "https" | "wss")),
            None => is_default(url),
        };
        let by_path = redirected || path.is_empty() || {
            let decode = |s: &str| rustium_url::percent_decode(s.as_bytes());
            let (want, is) = (decode(path.split(['?', '#']).next().unwrap_or("")), decode(&url.pathname()));
            if want.ends_with(b"/") { is.starts_with(&want) } else { is == want }
        };
        by_scheme && by_host && by_port && by_path
    }

    fn inline(&self, what: Inline, asker: &Asker, text: &str) -> Result<(), &[String]> {
        let Some(list) = self.first(what.chain()) else { return Ok(()) };
        let word = |w: &str| list.iter().any(|s| s.eq_ignore_ascii_case(w));
        let strict = word("'strict-dynamic'") && !matches!(what, Inline::Style | Inline::StyleAttr);
        let exact = |s: &String| starts(s, "'nonce-") && s.ends_with('\'') && s.len() > 8 || HASHES.iter().any(|h| starts(s, h));
        if word("'unsafe-inline'") && !strict && !list.iter().any(exact) {
            return Ok(());
        }
        // Scripts that are trusted may bring in others.
        if strict && matches!(what, Inline::Script) && asker.node.is_some() && !asker.parser_inserted {
            return Ok(());
        }
        let whole = matches!(what, Inline::Script | Inline::Style);
        if whole && nonce_matches(list, &asker.nonce) {
            return Ok(());
        }
        if whole || word("'unsafe-hashes'") {
            for s in list {
                let Some(h) = HASHES.iter().find(|h| starts(s, h)) else { continue };
                if digest(&h[1..7], text.as_bytes()).is_some_and(|d| same_hash(s, &format!("{}{d}", &h[1..]))) {
                    return Ok(());
                }
            }
        }
        Err(list)
    }
}

fn starts(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix))
}
fn nonce_matches(list: &[String], nonce: &str) -> bool {
    !nonce.is_empty() && list.iter().any(|s| starts(s, "'nonce-") && s.ends_with('\'') && s.get(7..s.len() - 1) == Some(nonce))
}
/// Compares `'sha256-…'` in a policy with a hash. Both alphabets of base64
/// are fine.
fn same_hash(source: &str, hash: &str) -> bool {
    let Some(s) = source.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) else { return false };
    s.len() > 7 && hash.len() > 7 && starts(hash, &s[..s.char_indices().nth(7).map_or(0, |c| c.0)]) && standard(&s[7..]) == standard(&hash[7..])
}
fn standard(s: &str) -> String {
    s.trim_end_matches('=').replace('-', "+").replace('_', "/")
}
fn is_scheme(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}
fn scheme_matches(want: &str, is: &str) -> bool {
    want == is || matches!((want, is), ("http", "https") | ("ws", "wss" | "http" | "https") | ("wss", "https"))
}
fn port(url: &Url) -> Option<u16> {
    url.port.or(match url.scheme.as_str() {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        _ => None,
    })
}
fn is_default(url: &Url) -> bool {
    url.port.is_none() || matches!((url.scheme.as_str(), url.port), ("http" | "ws", Some(80)) | ("https" | "wss", Some(443)))
}

/// The base64 of a digest, with an algorithm such as `sha256`.
fn digest(name: &str, data: &[u8]) -> Option<String> {
    let name = match name.to_ascii_lowercase().as_str() {
        "sha256" => "SHA-256",
        "sha384" => "SHA-384",
        "sha512" => "SHA-512",
        _ => return None,
    };
    Some(base64(&crate::js::digest(name, data)?))
}
fn base64(data: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { LETTERS[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// Whether data is what an `integrity` attribute expects: one of the hashes
/// of the strongest kind that is there.
pub(crate) fn is_intact(integrity: &str, data: &[u8]) -> bool {
    let known: Vec<(&str, &str)> = integrity
        .split_ascii_whitespace()
        .filter_map(|h| h.split('?').next()?.split_once('-'))
        .filter(|h| matches!(h.0.to_ascii_lowercase().as_str(), "sha256" | "sha384" | "sha512"))
        .filter(|h| !h.1.is_empty() && h.1.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/-_=".contains(&b)))
        .collect();
    let Some(best) = known.iter().map(|h| h.0.to_ascii_lowercase()).max() else { return true };
    let is = digest(&best, data).unwrap_or_default();
    known.iter().any(|h| h.0.eq_ignore_ascii_case(&best) && standard(h.1) == standard(&is))
}

/// How reports name what was blocked.
pub(crate) fn blocked_name(url: &Url) -> String {
    if !matches!(url.scheme.as_str(), "http" | "https" | "ws" | "wss") {
        return url.scheme.clone();
    }
    let mut u = url.without_fragment();
    u.username.clear();
    u.password.clear();
    u.to_string()
}

/// Decides about an address, and notes what is against the policies.
pub(crate) fn allows_url(csp: &[Arc<Csp>], out: &Violations, what: Use, url: &Url, first: &Url, asker: &Asker) -> bool {
    let redirected = !std::ptr::eq(url, first) && url != first;
    let mut ok = true;
    for c in csp {
        if let Err(list) = c.url(what, url, redirected, asker) {
            ok &= c.report_only;
            let v = c.violation(what.chain()[0], blocked_name(first), list, "", asker.node);
            out.lock().unwrap_or_else(|e| e.into_inner()).push(v);
        }
    }
    ok
}
/// The same for code in the document.
pub(crate) fn allows_inline(csp: &[Arc<Csp>], out: &Violations, what: Inline, asker: &Asker, text: &str) -> bool {
    let mut ok = true;
    for c in csp {
        if let Err(list) = c.inline(what, asker, text) {
            ok &= c.report_only;
            let v = c.violation(what.chain()[0], "inline".into(), list, text, asker.node);
            out.lock().unwrap_or_else(|e| e.into_inner()).push(v);
        }
    }
    ok
}
/// Whether text may become code. If not, gives the policy that forbids it.
pub(crate) fn allows_eval(csp: &[Arc<Csp>], out: &Violations, text: &str) -> Result<(), String> {
    let trusted = trusted_state(csp) == 2;
    allows_making(csp, out, "eval", text, &|w| w("'unsafe-eval'") || trusted && w("'trusted-types-eval'"))
}
/// The same for WebAssembly.
pub(crate) fn allows_wasm(csp: &[Arc<Csp>], out: &Violations) -> Result<(), String> {
    allows_making(csp, out, "wasm-eval", "", &|w| w("'unsafe-eval'") || w("'wasm-unsafe-eval'"))
}
fn allows_making(csp: &[Arc<Csp>], out: &Violations, what: &str, text: &str, fine: &dyn Fn(&dyn Fn(&str) -> bool) -> bool) -> Result<(), String> {
    let mut r = Ok(());
    for c in csp {
        let Some(list) = c.first(&["script-src", "default-src"]) else { continue };
        let word = |w: &str| list.iter().any(|s| s.eq_ignore_ascii_case(w));
        if !fine(&word) {
            let v = c.violation("script-src", what.into(), list, text, None);
            out.lock().unwrap_or_else(|e| e.into_inner()).push(v);
            if !c.report_only && r.is_ok() {
                r = Err(c.text.clone());
            }
        }
    }
    r
}
/// Whether a document may be in frames of documents with these addresses.
pub(crate) fn allows_ancestors(csp: &[Arc<Csp>], out: &Violations, url: &Url, around: &[Option<Url>]) -> bool {
    let mut ok = true;
    for c in csp {
        let Some(list) = c.get("frame-ancestors") else { continue };
        let fits = |u: &Option<Url>| u.as_ref().is_some_and(|u| list.iter().any(|s| c.matches(s, u, true)));
        if !around.iter().all(fits) {
            ok &= c.report_only;
            let v = c.violation("frame-ancestors", blocked_name(url), list, "", None);
            out.lock().unwrap_or_else(|e| e.into_inner()).push(v);
        }
    }
    ok
}
/// Whether there are `frame-ancestors`, which make `X-Frame-Options` moot.
pub(crate) fn names_ancestors(csp: &[Arc<Csp>]) -> bool {
    csp.iter().any(|c| !c.report_only && c.get("frame-ancestors").is_some())
}
/// Which scripts and styles must have an `integrity` attribute.
#[derive(Clone, Debug)]
pub(crate) struct IntegrityPolicy {
    destinations: Vec<String>,
    endpoints: Vec<String>,
}
impl IntegrityPolicy {
    /// Reads a dictionary of lists of words.
    fn parse(text: &str) -> Option<IntegrityPolicy> {
        let mut all: Vec<(String, Vec<String>)> = Vec::new();
        let mut rest = text.trim();
        while !rest.is_empty() {
            let end = rest.find(['=', ',']).unwrap_or(rest.len());
            let key = rest[..end].trim().to_string();
            rest = rest[end..].strip_prefix('=').unwrap_or(&rest[end..]);
            let mut list = Vec::new();
            if let Some(inner) = rest.strip_prefix('(') {
                let end = inner.find(')')?;
                list = inner[..end].split_ascii_whitespace().map(str::to_string).collect();
                rest = &inner[end + 1..];
            } else if !rest.is_empty() && !rest.starts_with(',') {
                let end = rest.find(',').unwrap_or(rest.len());
                rest = &rest[end..];
            }
            rest = rest.trim_start();
            rest = if rest.is_empty() { rest } else { rest.strip_prefix(',')?.trim_start() };
            all.push((key, list));
        }
        let take = |k: &str| all.iter().find(|a| a.0 == k).map(|a| a.1.clone());
        // The only source that there is stands for all if none is named.
        if take("sources").is_some_and(|s| !s.iter().any(|s| s == "inline")) {
            return None;
        }
        let destinations: Vec<String> = take("blocked-destinations")?.into_iter().filter(|d| d == "script" || d == "style").collect();
        (!destinations.is_empty()).then(|| IntegrityPolicy { destinations, endpoints: take("endpoints").unwrap_or_default() })
    }
}
/// Whether a script or style may be loaded without knowing what it is.
/// `checked` is whether its contents will be.
pub(crate) fn allows_unchecked(rules: &Rules, out: &Violations, what: Use, url: &Url, checked: bool) -> bool {
    let name = match what {
        Use::Script => "script",
        Use::Style => "style",
        _ => return true,
    };
    if checked || !matches!(url.scheme.as_str(), "http" | "https") {
        return true;
    }
    let mut ok = true;
    for (p, report_only) in &rules.integrity {
        if p.destinations.iter().any(|d| d == name) {
            ok &= report_only;
            let v = Violation { directive: name, blocked: blocked_name(url), report_only: *report_only, group: p.endpoints.join(" "), integrity: true, ..Default::default() };
            out.lock().unwrap_or_else(|e| e.into_inner()).push(v);
        }
    }
    ok
}
/// Whether an `integrity` attribute says anything.
pub(crate) fn is_known(integrity: &str) -> bool {
    integrity.split_ascii_whitespace().any(|h| HASHES.iter().any(|p| starts(h, &p[1..])))
}
fn for_script(c: &Csp) -> bool {
    c.get("require-trusted-types-for").is_some_and(|l| l.iter().any(|s| s == "'script'"))
}
/// Whether scripts need trusted values: 0 no, 1 it is only reported, 2 yes.
pub(crate) fn trusted_state(csp: &[Arc<Csp>]) -> u8 {
    csp.iter().filter(|c| for_script(c)).map(|c| if c.report_only { 1 } else { 2 }).max().unwrap_or(0)
}
/// Notes that text was used where a trusted value belongs. Gives whether that
/// is forbidden.
pub(crate) fn untrusted(csp: &[Arc<Csp>], out: &Violations, sink: &str, text: &str) -> bool {
    let mut no = false;
    for c in csp.iter().filter(|c| for_script(c)) {
        no |= !c.report_only;
        let mut v = c.violation("require-trusted-types-for", "trusted-types-sink".into(), &[], "", None);
        let text = if sink == "Function" { ["function", "function*", "async function", "async function*"].iter().find_map(|p| text.strip_prefix(p)?.strip_prefix(" anonymous")).unwrap_or(text) } else { text };
        v.sample = format!("{sink}|{}", text.chars().take(40).collect::<String>());
        out.lock().unwrap_or_else(|e| e.into_inner()).push(v);
    }
    no
}
/// Whether a list can name a policy of trusted types.
fn is_policy_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "-#=_/@.%".contains(c))
}
/// Whether there may be a policy for trusted types with this name.
pub(crate) fn allows_policy(csp: &[Arc<Csp>], out: &Violations, name: &str, exists: bool) -> bool {
    let mut ok = true;
    for c in csp {
        let Some(list) = c.get("trusted-types") else { continue };
        let word = |w: &str| list.iter().any(|s| s.eq_ignore_ascii_case(w));
        let fine = !(list.len() == 1 && word("'none'")) && (!exists || word("'allow-duplicates'")) && (word("*") || is_policy_name(name) && list.iter().any(|s| s == name));
        if !fine {
            ok &= c.report_only;
            let mut v = c.violation("trusted-types", "trusted-types-policy".into(), list, "", None);
            v.sample = name.chars().take(40).collect();
            out.lock().unwrap_or_else(|e| e.into_inner()).push(v);
        }
    }
    ok
}
/// Whether requests go to the secure address of the same place.
pub(crate) fn upgrades(rules: &Rules) -> bool {
    rules.upgrade || rules.csp.iter().any(|c| !c.report_only && c.get("upgrade-insecure-requests").is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(policy: &str, what: Use, url: &str) -> bool {
        let own = Url::parse("http://example.com/page").unwrap();
        let url = Url::parse(url).unwrap();
        allows_url(&Csp::parse_list(policy, false, Some(&own)), &Violations::default(), what, &url, &url, &Asker { parser_inserted: true, ..Default::default() })
    }
    fn inline(policy: &str, what: Inline, nonce: &str, text: &str) -> bool {
        allows_inline(&Csp::parse_list(policy, false, None), &Violations::default(), what, &Asker { nonce: nonce.into(), ..Default::default() }, text)
    }

    #[test]
    fn addresses() {
        assert!(allowed("img-src 'self'", Use::Image, "http://example.com/a.png"));
        assert!(allowed("img-src 'self'", Use::Image, "https://example.com/a.png"));
        assert!(!allowed("img-src 'self'", Use::Image, "http://other.com/a.png"));
        assert!(!allowed("default-src 'none'", Use::Font, "http://example.com/a.woff"));
        assert!(allowed("default-src 'none'; font-src *", Use::Font, "http://example.com/a.woff"));
        assert!(allowed("img-src *.cdn.com", Use::Image, "http://a.cdn.com/x"));
        assert!(!allowed("img-src *.cdn.com", Use::Image, "http://cdn.com/x"));
        assert!(!allowed("img-src *", Use::Image, "data:image/png,x"));
        assert!(allowed("img-src data:", Use::Image, "data:image/png,x"));
        assert!(allowed("script-src cdn.com/js/", Use::Script, "http://cdn.com/js/a.js"));
        assert!(!allowed("script-src cdn.com/js", Use::Script, "http://cdn.com/js/a.js"));
        assert!(!allowed("script-src cdn.com", Use::Script, "http://cdn.com:81/a.js"));
        assert!(allowed("script-src cdn.com:*", Use::Script, "http://cdn.com:81/a.js"));
        assert!(!allowed("script-src * 'strict-dynamic'", Use::Script, "http://cdn.com/a.js"));
        assert!(!allowed("child-src 'none'", Use::Worker, "http://example.com/w.js"));
        assert!(!allowed("img-src *, img-src 'none'", Use::Image, "http://example.com/a.png"));
    }

    #[test]
    fn code_in_the_page() {
        assert!(inline("img-src 'none'", Inline::Script, "", "x"));
        assert!(!inline("script-src 'self'", Inline::Script, "", "x"));
        assert!(inline("script-src 'unsafe-inline'", Inline::ScriptAttr, "", "x"));
        assert!(!inline("script-src 'unsafe-inline' 'nonce-abc'", Inline::Script, "", "x"));
        assert!(inline("script-src 'nonce-abc'", Inline::Script, "abc", "x"));
        assert!(!inline("script-src 'nonce-abc'", Inline::ScriptAttr, "abc", "x"));
        let hash = format!("'sha256-{}'", digest("sha256", b"alert(1)").unwrap());
        assert!(inline(&format!("script-src {hash}"), Inline::Script, "", "alert(1)"));
        assert!(!inline(&format!("script-src {hash}"), Inline::ScriptAttr, "", "alert(1)"));
        assert!(inline(&format!("script-src 'unsafe-hashes' {hash}"), Inline::ScriptAttr, "", "alert(1)"));
    }

    #[test]
    fn integrity() {
        let good = format!("sha256-{}", digest("sha256", b"abc").unwrap());
        assert!(is_intact(&good, b"abc"));
        assert!(!is_intact(&good, b"abd"));
        assert!(!is_intact(&format!("{good} sha512-AAAA"), b"abc"));
        assert!(is_intact("md5-xyz", b"abc") && is_intact("", b"abc"));
    }
}
