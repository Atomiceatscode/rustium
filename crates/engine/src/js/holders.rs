//! What `<object>` and `<embed>` elements show: an image, a document of their
//! own, or, for `<object>`, what is written between its tags (HTML Standard
//! §4.8.6 and §4.8.7).

use super::{core, frames, Vm};
use crate::core::{Core, Dirty, Task};
use crate::fetcher::Payload;
use rustium_css::style::Display;
use rustium_dom::NodeId;
use rustium_net::mime_essence;
use rustium_url::Url;

enum Shown {
    /// Nothing, or what is between the tags. The flag is for an `error` event.
    Nothing(bool),
    Image,
    Frame,
}

impl Core {
    pub(crate) fn is_holder(&self, n: NodeId) -> bool {
        self.doc.is_html(n, "object") || self.doc.is_html(n, "embed")
    }
    /// An `<object>` or `<embed>` may have to show something else.
    pub(crate) fn hold(&mut self, n: NodeId) {
        if !self.tasks.iter().any(|t| matches!(t, Task::Hold(m) if *m == n)) {
            self.tasks.push_back(Task::Hold(n));
        }
    }
    /// The same for those inside of another one.
    pub(crate) fn hold_inner(&mut self, n: NodeId) {
        for i in self.doc.descendants(n).filter(|&i| i != n && self.is_holder(i)).collect::<Vec<_>>() {
            self.hold(i);
        }
    }
    fn is_displayed(&self, n: NodeId) -> bool {
        self.ancestors(Some(n)).into_iter().filter(|&a| self.doc.element(a).is_some()).all(|a| self.styles.get(a).is_some_and(|s| s.display != Display::None))
    }
    fn what_it_holds(&self, n: NodeId) -> Shown {
        let Some(e) = self.doc.element(n) else { return Shown::Nothing(false) };
        let object = e.name == "object";
        let is_busy = |a: NodeId| {
            let Some(e) = self.doc.element(a) else { return false };
            e.is_html("video") || e.is_html("audio") || e.is_html("object") && (e.state.framed || e.current_src.is_some())
        };
        if !self.in_page(n) || self.ancestors(self.doc.parent(n)).into_iter().any(is_busy) {
            return Shown::Nothing(false);
        }
        let Some(address) = e.attr(if object { "data" } else { "src" }).map(str::trim) else { return Shown::Nothing(false) };
        let kind = e.attr("type").map(mime_essence).unwrap_or_default();
        let url = self.resolve(address).ok().filter(|u| !address.is_empty() && u.scheme != "javascript");
        let Some(url) = url.filter(|_| can_show(&kind)) else { return Shown::Nothing(object) };
        let kind = if url.scheme == "data" { rustium_net::data::parse(&url).map(|d| mime_essence(&d.0)).unwrap_or_default() } else { kind };
        if !can_show(&kind) {
            return Shown::Nothing(object);
        }
        if crate::core::held_image(e, false).is_some() { Shown::Image } else { Shown::Frame }
    }
}

/// Whether a type can be shown at all. An empty one is not known yet.
fn can_show(kind: &str) -> bool {
    let image = kind.strip_prefix("image/").is_some();
    if image {
        return crate::images::is_supported(kind);
    }
    kind.is_empty() || kind.starts_with("text/") || ["xml", "json", "javascript"].iter().any(|k| kind.contains(k))
}

/// Decides what an element shows, and begins to load it.
pub(crate) fn update(vm: &mut Vm, n: NodeId) {
    let core_ = core(vm);
    core_.holders.retain(|&h| h != n);
    if core_.in_page(n) {
        core_.update();
        if !core_.is_displayed(n) {
            core_.holders.push(n);
            return;
        }
    }
    let shown = core_.what_it_holds(n);
    if !matches!(shown, Shown::Frame) {
        frames::shut(vm, n);
    }
    let core_ = core(vm);
    let framed = matches!(shown, Shown::Frame);
    if let Some(e) = core_.doc.element_mut(n) {
        e.state.framed = framed;
        if !matches!(shown, Shown::Image) {
            e.current_src = None;
        }
    }
    core_.framed.remove(&n);
    core_.mark(Dirty::Layout);
    core_.hold_inner(n);
    match shown {
        Shown::Nothing(true) => core_.image_event(n, false),
        Shown::Nothing(false) => {}
        Shown::Image => core_.refresh_image(n),
        Shown::Frame => frames::arrived(vm, n),
    }
}

/// Looks again at those that were not displayed.
pub(crate) fn step(vm: &mut Vm) {
    let core_ = core(vm);
    if core_.holders.is_empty() {
        return;
    }
    core_.update();
    for n in core_.holders.clone() {
        if core(vm).is_displayed(n) {
            update(vm, n);
        }
    }
}

/// The answer to what an element has asked for is there. Tells whether the
/// element makes something else of it than a document.
pub(super) fn came(vm: &mut Vm, n: NodeId, result: &Result<Payload, String>) -> bool {
    let core_ = core(vm);
    let object = core_.doc.is_html(n, "object");
    let (kind, url) = match result {
        Ok(Payload::Response(r)) if !object || r.status < 400 => (mime_essence(&r.content_type()), r.url.clone()),
        _ if object => return fail(vm, n),
        _ => return false,
    };
    let forced = matches!(result, Ok(Payload::Response(r)) if r.headers.get("content-disposition").is_some_and(|d| d.trim_start().to_ascii_lowercase().starts_with("attachment")));
    if forced || !can_show(&kind) {
        return fail(vm, n);
    }
    if kind.starts_with("image/") && kind != "image/svg+xml" {
        frames::shut(vm, n);
        let core_ = core(vm);
        if let Some(e) = core_.doc.element_mut(n) {
            e.state.framed = false;
        }
        core_.show_held(n, &url);
        return true;
    }
    false
}
/// Nothing could be loaded: an `<object>` shows its contents.
pub(super) fn fail(vm: &mut Vm, n: NodeId) -> bool {
    frames::shut(vm, n);
    let core_ = core(vm);
    if let Some(e) = core_.doc.element_mut(n) {
        e.state.framed = false;
    }
    core_.mark(Dirty::Layout);
    core_.hold_inner(n);
    core_.image_event(n, false);
    true
}

/// A drawing in an `<object>` or `<embed>` fills it, whatever its own size.
pub(super) fn fill(core: &mut Core) {
    let root = core.doc.children(core.doc.page).iter().copied().find(|&c| core.doc.element(c).is_some());
    if let Some(e) = root.and_then(|n| core.doc.element_mut(n)).filter(|e| e.ns == rustium_dom::Namespace::Svg && e.name == "svg") {
        e.state.framed = true;
        core.mark(Dirty::Layout);
    }
}

/// How large the drawing in a frame wants to be, if there is one.
pub(super) fn drawn_size(core: &Core) -> Option<rustium_layout::Outline> {
    let root = core.doc.element(core.doc.children(core.doc.page).iter().copied().find(|&c| core.doc.element(c).is_some())?)?;
    (root.ns == rustium_dom::Namespace::Svg && root.name == "svg").then(|| rustium_paint::svg_outline(root))
}

impl Core {
    fn show_held(&mut self, n: NodeId, url: &Url) {
        self.show_held_image(n, crate::images::Source { url: url.to_string(), density: 1.0 });
    }
}
