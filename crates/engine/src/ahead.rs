//! Loading things before they are needed: `preload`, `prefetch` and
//! `modulepreload`, from `<link>` elements and `Link` headers.

use crate::core::{Core, Cors, Preload};
use crate::fetcher::{Kind, Payload, Reply};
use crate::policy::{self, Asker, Use};
use crate::script;
use rustium_css::tokenizer::tokenize;
use rustium_dom::NodeId;
use rustium_js::vm::Vm;
use rustium_net::{mime_essence, ReferrerPolicy};

/// What things can be for.
pub(crate) const DESTINATIONS: &[&str] = &[
    "audio", "audioworklet", "document", "embed", "fetch", "font", "frame", "iframe", "image", "json", "manifest", "object", "paintworklet", "report",
    "script", "serviceworker", "sharedworker", "style", "text", "track", "video", "webidentity", "worker", "xslt",
];

/// What a link says.
#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct Link {
    pub rel: String,
    href: String,
    what: String,
    mime: String,
    media: String,
    cors: Option<String>,
    nonce: String,
    integrity: String,
    policy: Option<ReferrerPolicy>,
    set: String,
    sizes: String,
}
/// Someone who waits for a response.
pub(crate) struct Waiting {
    pub node: Option<NodeId>,
    pub integrity: String,
    pub cors: Cors,
}

/// Whether a link may ask for something ahead.
pub(crate) fn is_ahead(rel: &str) -> bool {
    rel.split_ascii_whitespace().any(|r| ["preload", "prefetch", "modulepreload"].iter().any(|k| r.eq_ignore_ascii_case(k)))
}

impl Link {
    fn of(core: &Core, n: NodeId) -> Option<Link> {
        let e = core.doc.element(n)?;
        let get = |a: &str| e.attr(a).unwrap_or("").to_string();
        Some(Link {
            rel: get("rel"),
            href: get("href"),
            what: get("as"),
            mime: get("type"),
            media: get("media"),
            cors: e.attr("crossorigin").map(str::to_string),
            nonce: e.state.nonce.clone().unwrap_or(get("nonce")),
            integrity: get("integrity"),
            policy: core.policy_of(n),
            set: get("imagesrcset"),
            sizes: get("imagesizes"),
        })
    }
    /// Reads a `Link` header.
    fn of_header(text: &str) -> Vec<Link> {
        let mut out = Vec::new();
        for part in split(text, ',') {
            let mut fields = split(part, ';').into_iter();
            let Some(url) = fields.next().and_then(|u| u.trim().strip_prefix('<')?.strip_suffix('>')) else { continue };
            let mut l = Link { href: url.trim().to_string(), ..Default::default() };
            let mut elsewhere = false;
            for f in fields {
                let (name, value) = f.split_once('=').unwrap_or((f, ""));
                let value = value.trim();
                let value = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).map_or(value.to_string(), |v| v.replace('\\', ""));
                match name.trim().to_ascii_lowercase().as_str() {
                    "rel" if l.rel.is_empty() => l.rel = value,
                    "as" => l.what = value,
                    "type" => l.mime = value,
                    "media" => l.media = value,
                    "crossorigin" => l.cors = Some(value),
                    "nonce" => l.nonce = value,
                    "integrity" => l.integrity = value,
                    "referrerpolicy" => l.policy = ReferrerPolicy::parse(&value),
                    "imagesrcset" => l.set = value,
                    "imagesizes" => l.sizes = value,
                    "anchor" => elsewhere = true,
                    _ => {}
                }
            }
            if !elsewhere {
                out.push(l);
            }
        }
        out
    }
}
/// Splits at a character that is not in quotes or an address.
fn split(text: &str, at: char) -> Vec<&str> {
    let (mut quoted, mut inside, mut from, mut out) = (false, false, 0, Vec::new());
    for (i, c) in text.char_indices() {
        match c {
            '"' if !inside => quoted = !quoted,
            '<' if !quoted => inside = true,
            '>' if !quoted => inside = false,
            c if c == at && !quoted && !inside => {
                out.push(&text[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(&text[from..]);
    out
}

/// Whether a type is one that could be used for a purpose.
fn is_supported(what: &str, mime: &str) -> bool {
    let m = mime_essence(mime);
    if m.is_empty() {
        return true;
    }
    match what {
        "script" => script::JAVASCRIPT.contains(&m.as_str()),
        "style" => m == "text/css",
        "image" => crate::images::is_supported(&m),
        "track" => m == "text/vtt",
        "font" => m.starts_with("font/") || m.starts_with("application/font-") || m.starts_with("application/x-font-") || m == "application/vnd.ms-fontobject",
        _ => true,
    }
}

/// Handles a link in the page that is new (`fresh`) or was changed.
pub(crate) fn element(vm: &mut Vm, n: NodeId, fresh: bool) {
    let core = crate::js::core(vm);
    let Some(l) = Link::of(core, n).filter(|_| core.in_page(n)) else { return };
    if core.links.insert(n, l.clone()).is_some_and(|old| old == l && !fresh) || !is_ahead(&l.rel) {
        return;
    }
    start(vm, Some(n), l);
}
/// Handles the `Link` header of the page.
pub(crate) fn header(vm: &mut Vm) {
    let text = std::mem::take(&mut crate::js::core(vm).rules.links);
    for l in Link::of_header(&text) {
        start(vm, None, l);
    }
}

fn start(vm: &mut Vm, node: Option<NodeId>, l: Link) {
    let core = crate::js::core(vm);
    if !l.media.trim().is_empty() && !rustium_css::media::matches(&tokenize(&l.media), &core.viewport) {
        return;
    }
    let what = l.what.trim().to_ascii_lowercase();
    let mut href = l.href.trim().to_string();
    for rel in l.rel.to_ascii_lowercase().split_ascii_whitespace() {
        let asker = Asker { node: None, nonce: l.nonce.trim().to_string(), integrity: l.integrity.clone(), ..Default::default() };
        let cors = Cors::from_attr(l.cors.as_deref());
        match rel {
            "modulepreload" => {
                if href.is_empty() {
                    continue;
                }
                let ty = match what.as_str() {
                    "json" | "text" => what.as_str(),
                    "style" => "css",
                    w if DESTINATIONS.contains(&w) && !matches!(w, "script" | "audioworklet" | "paintworklet" | "serviceworker" | "sharedworker" | "worker") => {
                        told(crate::js::core(vm), node, false);
                        continue;
                    }
                    _ => "",
                };
                let core = crate::js::core(vm);
                let Ok(url) = core.resolve(&href) else { continue };
                (core.asker, core.asker_policy) = (asker, l.policy);
                script::want_ahead(vm, node, url, ty, Cors::of_module(l.cors.as_deref()));
            }
            "preload" => {
                let core = crate::js::core(vm);
                let purpose = match what.as_str() {
                    "script" => Use::Script,
                    "style" => Use::Style,
                    "image" => Use::Image,
                    "font" => Use::Font,
                    "track" | "video" | "audio" => Use::Media,
                    "fetch" => Use::Connect,
                    _ => {
                        core.log("warn", "<link rel=preload> must have a valid `as` value");
                        continue;
                    }
                };
                if !is_supported(&what, &l.mime) {
                    continue;
                }
                if what == "image" && !l.set.trim().is_empty() {
                    let one = crate::images::from_set(&l.set, &l.sizes, Some(&href), &core.viewport);
                    href = one.map(|s| s.url).unwrap_or_default();
                }
                if href.is_empty() {
                    continue;
                }
                let Ok(url) = core.resolve(&href) else { continue };
                if what == "image" {
                    let is_new = !core.images.contains_key(&href);
                    (core.asker, core.asker_policy) = (asker, l.policy);
                    core.request_image(&href);
                    (core.asker, core.asker_policy) = Default::default();
                    let state = core.images.get_mut(&href);
                    let done = state.as_ref().and_then(|i| i.loaded);
                    match (done, state) {
                        (Some(ok), _) => told(core, node, ok),
                        (None, Some(i)) => {
                            i.waiting.extend(node);
                            if is_new {
                                core.set_aside(Kind::Image(href.clone()));
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                let key = url.to_string();
                let dest = ["track", "audio"].into_iter().find(|w| *w == what);
                ask(core, node, key, url, Some(purpose), Asker { dest, ..asker }, l.policy, cors);
            }
            "prefetch" => {
                let core = crate::js::core(vm);
                if href.is_empty() {
                    continue;
                }
                let Ok(url) = core.resolve(&href) else { continue };
                let key = format!("prefetch:{url}");
                ask(core, node, key, url, None, asker, l.policy, cors);
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn ask(core: &mut Core, node: Option<NodeId>, key: String, url: rustium_url::Url, purpose: Option<Use>, asker: Asker, policy: Option<ReferrerPolicy>, cors: Cors) {
    core.waiting.push(Waiting { node, integrity: asker.integrity.clone(), cors });
    let kind = Kind::Ahead(core.waiting.len() as u32 - 1);
    if !core.preloads.contains_key(&key) {
        core.preloads.insert(key.clone(), Preload::Pending(Vec::new()));
        core.asker = Asker { what: purpose, ..asker };
        core.asker_policy = policy;
        let sent = core.request_as(Kind::Preload(key.clone()), url, "*/*", cors);
        if !sent {
            core.preloads.remove(&key);
            return told(core, node, false);
        }
        core.set_aside(Kind::Preload(key.clone()));
    }
    core.pending += 1;
    core.set_aside(kind.clone());
    match core.preloads.get_mut(&key) {
        Some(Preload::Pending(waiting)) => waiting.push(kind),
        Some(Preload::Done(r)) => {
            let result = r.clone().map(Payload::Response);
            core.env.fetcher.answer(Reply { load: core.load, kind, result });
        }
        None => {}
    }
}
/// Handles the response for someone who waits.
pub(crate) fn arrived(core: &mut Core, id: u32, result: Result<Payload, String>) {
    let Some(w) = core.waiting.get(id as usize) else { return };
    let ok = match &result {
        Ok(Payload::Response(r)) => {
            let known = w.integrity.trim().is_empty() || (w.cors != Cors::No || r.url.origin() == core.origin) && policy::is_intact(&w.integrity, &r.body);
            known && (w.cors == Cors::No || core.may_read(r, w.cors))
        }
        _ => false,
    };
    let node = w.node;
    told(core, node, ok);
}
pub(crate) fn told(core: &mut Core, node: Option<NodeId>, ok: bool) {
    if let Some(n) = node {
        core.image_event(n, ok);
    }
}

impl Core {
    /// Keeps the `load` event from waiting for a request.
    pub(crate) fn set_aside(&mut self, kind: Kind) {
        self.aside.push(kind);
        self.pending = self.pending.saturating_sub(1);
        self.background += 1;
    }
    /// The opposite, for something that is needed now or has arrived.
    pub(crate) fn promote(&mut self, kind: &Kind) {
        if let Some(i) = self.aside.iter().position(|k| k == kind) {
            self.aside.swap_remove(i);
            self.background = self.background.saturating_sub(1);
            self.pending += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers() {
        let l = Link::of_header("</a,b.js>; rel=preload; as=\"script\"; nonce=x, <c;d>;rel=\"prefetch\";crossorigin, bad");
        assert_eq!(l.len(), 2);
        assert_eq!((l[0].href.as_str(), l[0].what.as_str(), l[0].nonce.as_str()), ("/a,b.js", "script", "x"));
        assert_eq!((l[1].href.as_str(), l[1].cors.as_deref()), ("c;d", Some("")));
    }
}
