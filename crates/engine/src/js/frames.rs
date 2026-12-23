//! Documents within documents (HTML Standard §4.8.5 and §7).
//!
//! All frames of a page share one JavaScript heap and one arena of nodes.
//! Each document has a realm with a [`Core`] of its own. The parts of it that
//! belong to all of them move to the one that is current, see [`switched`].

use super::classes as c;
use super::*;
use crate::core::{Action, Markup};
use crate::fetcher::{Job as Send, Kind as Load, LoadId, Payload, Reply};
use rustium_css::Viewport;
use rustium_dom::QuirksMode;
use rustium_js::object::{Desc, Prop};
use rustium_net::{CacheMode, Request};
use rustium_paint::{Bitmap, Canvas};
use rustium_url::Url;
use std::cell::RefCell;
use std::collections::HashSet;

/// A place that shows one document after another: the page or a frame.
struct Context {
    /// The `<iframe>`, for all but the page.
    element: Option<NodeId>,
    parent: u32,
    /// The realm of the document that is there now.
    realm: u32,
    /// What scripts have for its window, whatever the document.
    proxy: Option<ObjId>,
    name: String,
    open: bool,
    /// The document that has been asked for.
    loading: Option<LoadId>,
    /// Its `load` event is over, so that the parent's can come.
    loaded: bool,
    /// Its size has been settled at least once.
    fitted: bool,
}

/// The frames of a page. The first context is the page itself. Empty as long
/// as there are no others.
#[derive(Default)]
pub(crate) struct Frames {
    contexts: Vec<Context>,
    /// Contexts by realm.
    of_realm: Vec<u32>,
    /// Realms by document.
    of_document: HashMap<NodeId, u32>,
    of_element: HashMap<NodeId, u32>,
    /// Stand-ins for windows of other origins, by realm and context.
    foreign: HashMap<(u32, u32), ObjId>,
    /// Realms with documents that were changed from another one.
    strays: RefCell<HashSet<u32>>,
    /// The context under the pointer, that with the focus, and where a
    /// button went down.
    over: u32,
    focus: u32,
    pressed: u32,
}

impl Frames {
    pub fn is_empty(&self) -> bool {
        self.contexts.is_empty()
    }
    pub fn trace(&self, out: &mut Vec<Value>) {
        out.extend(self.contexts.iter().filter_map(|c| c.proxy).chain(self.foreign.values().copied()).map(Value::Obj));
    }
    /// Remembers that a document other than the current one has changed.
    pub fn stray(&self, document: NodeId) {
        if let Some(&r) = self.of_document.get(&document) {
            self.strays.borrow_mut().insert(r);
        }
    }
    pub fn rename(&mut self, element: NodeId, name: String) {
        if let Some(&c) = self.of_element.get(&element) {
            self.contexts[c as usize].name = name;
        }
    }
    pub fn is_frame(&self, element: NodeId) -> bool {
        self.of_element.contains_key(&element)
    }
}

/// Moves what all frames share to the realm that is now current.
pub(super) fn switched(vm: &mut Vm, from: u32) {
    use std::mem::swap;
    let Some(mut host) = vm.parked[from as usize].host.take() else { return };
    if let Some(old) = host.downcast_mut::<Core>() {
        let new = core(vm);
        swap(&mut old.doc, &mut new.doc);
        old.view = (new.doc.page, new.doc.quirks);
        (new.doc.page, new.doc.quirks) = new.view;
        swap(&mut old.frames, &mut new.frames);
        swap(&mut old.owners, &mut new.owners);
        swap(&mut old.ranges, &mut new.ranges);
        swap(&mut old.iterators, &mut new.iterators);
        swap(&mut old.canvases, &mut new.canvases);
        swap(&mut old.documents, &mut new.documents);
        swap(&mut old.started, &mut new.started);
        swap(&mut old.declared_shadows, &mut new.declared_shadows);
        swap(&mut old.console, &mut new.console);
        swap(&mut old.js.wrappers, &mut new.js.wrappers);
        swap(&mut old.js.same, &mut new.js.same);
        swap(&mut old.js.attributes, &mut new.js.attributes);
        swap(&mut old.js.listened, &mut new.js.listened);
        new.js.depth = old.js.depth;
        new.js.timers.entered = old.js.timers.entered;
    }
    vm.parked[from as usize].host = Some(host);
}

/// Does something in another realm.
pub(crate) fn within<R>(vm: &mut Vm, realm: u32, f: impl FnOnce(&mut Vm) -> R) -> R {
    let before = vm.switch(realm);
    let r = f(vm);
    vm.switch(before);
    r
}

fn frames(vm: &mut Vm) -> &mut Frames {
    &mut core(vm).frames
}
/// The core of a realm.
fn core_of(vm: &Vm, realm: u32) -> Option<&Core> {
    if realm == vm.realm {
        return Some(core_ref(vm));
    }
    vm.parked.get(realm as usize)?.host.as_ref()?.downcast_ref()
}
/// The context whose document the current realm belongs to.
fn here(vm: &Vm) -> u32 {
    core_ref(vm).frames.of_realm.get(vm.realm as usize).copied().unwrap_or(0)
}
fn realm_of_context(vm: &Vm, ctx: u32) -> u32 {
    core_ref(vm).frames.contexts.get(ctx as usize).map_or(0, |c| c.realm)
}

/// The realm of the document that a node belongs to, if that is shown.
pub(crate) fn realm_of_node(vm: &Vm, n: NodeId) -> Option<u32> {
    let core = core_ref(vm);
    if core.frames.is_empty() {
        return None;
    }
    core.frames.of_document.get(&node::doc_of(core, n)).copied()
}
/// Where a native function should run because of its `this`.
pub(super) fn realm_of(vm: &Vm, this: Value) -> Option<u32> {
    let h = host_object(vm, this)?;
    match h.class {
        c::WINDOW if h.id >= FOREIGN => None,
        c::WINDOW if matches!(vm.heap[this.as_obj()?].kind, Kind::Platform(_)) => Some(h.id as u32),
        c::WINDOW => Some(realm_of_context(vm, h.id as u32)),
        c::ATTR => None,
        c::CSS_STYLE_DECLARATION => realm_of_node(vm, css::styled(vm, h)?),
        k if c::is_node(k) => realm_of_node(vm, NodeId(h.id as u32)),
        _ => None,
    }
}

/// The realm where the properties of an exotic object are, if that is another
/// one.
pub(super) fn home(vm: &Vm, o: ObjId) -> Option<u32> {
    if core_ref(vm).frames.is_empty() || host_object(vm, Value::Obj(o))?.class == c::WINDOW {
        return None;
    }
    realm_of(vm, Value::Obj(o)).filter(|&r| r != vm.realm)
}

// ---- coming and going --------------------------------------------------

/// Whether an element has a document of its own in it.
pub(crate) fn is_container(core: &Core, n: NodeId) -> bool {
    core.doc.is_html(n, "iframe") || core.doc.is_html(n, "frame")
}

/// An `<iframe>` was inserted, or its address has changed.
pub(super) fn arrived(vm: &mut Vm, n: NodeId) {
    let core_ = core(vm);
    if !core_.in_page(n) || !is_container(core_, n) || !core_.scripting {
        return;
    }
    let known = core_.frames.of_element.get(&n).copied();
    let ctx = match known {
        Some(c) => c,
        None => match create(vm, n) {
            Some(c) => c,
            None => return,
        },
    };
    let core_ = core(vm);
    let e = core_.doc.element(n);
    let lazy = e.and_then(|e| e.attr("loading")).is_some_and(|l| l.eq_ignore_ascii_case("lazy"));
    let srcdoc = e.and_then(|e| e.attr("srcdoc")).map(str::to_string);
    let src = e.and_then(|e| e.attr("src")).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let url = src.and_then(|s| core_.resolve(&s).ok());
    if let Some(html) = srcdoc {
        if let Ok(url) = Url::parse("about:srcdoc") {
            frames(vm).contexts[ctx as usize].loaded = false;
            show(vm, ctx, None, &url, &Markup::html(html), true);
        }
        return;
    }
    let blank = |u: &Url| u.scheme == "about" && u.to_string().starts_with("about:blank");
    match url {
        Some(u) if !blank(&u) => {
            // A document within itself would never end.
            let mut around = Some(here(vm));
            while let Some(c) = around {
                let r = realm_of_context(vm, c);
                if core_of(vm, r).is_some_and(|c| c.url.without_fragment() == u.without_fragment()) {
                    fire_load(vm, n);
                    return;
                }
                around = (c != 0).then(|| core_ref(vm).frames.contexts[c as usize].parent);
            }
            if u.scheme == "javascript" {
                let r = realm_of_context(vm, ctx);
                within(vm, r, |vm| window::go_to(vm, u, true));
                fire_load(vm, n);
                return;
            }
            let referrer = Some(core(vm).url.clone());
            load(vm, ctx, u, Request { referrer, ..Default::default() });
            frames(vm).contexts[ctx as usize].loaded = lazy;
        }
        _ if known.is_some() => {
            if let Some(u) = url.or(Url::parse("about:blank").ok()) {
                load(vm, ctx, u, Request::default());
            }
        }
        _ => fire_load(vm, n),
    }
}
fn fire_load(vm: &mut Vm, n: NodeId) {
    fire_simple(vm, Target::Node(n), "load", false, false);
}

/// Makes a context with an empty document for an element.
fn create(vm: &mut Vm, n: NodeId) -> Option<u32> {
    let name = core(vm).doc.attr(n, "name").unwrap_or("").to_string();
    let page = core(vm).doc.page;
    let f = frames(vm);
    if f.is_empty() {
        f.contexts.push(Context {
            element: None, parent: 0, realm: 0, proxy: None, name: String::new(), open: true, loading: None, loaded: false, fitted: true,
        });
        f.of_realm.push(0);
        f.of_document.insert(page, 0);
    }
    let parent = here(vm);
    let f = frames(vm);
    let mut depth = 0;
    let mut c = parent;
    while c != 0 {
        depth += 1;
        c = f.contexts[c as usize].parent;
    }
    if depth > 12 || f.contexts.iter().filter(|c| c.open).count() > 300 {
        return None;
    }
    let ctx = f.contexts.len() as u32;
    let realm = f.contexts[parent as usize].realm;
    let proxy = vm.new_with(None, Kind::Host(HostObject { class: c::WINDOW, id: ctx as u64, data: None }));
    let f = frames(vm);
    f.contexts.push(Context {
        element: Some(n), parent, realm, proxy: Some(proxy), name, open: true, loading: None, loaded: true, fitted: false,
    });
    f.of_element.insert(n, ctx);
    let url = Url::parse("about:blank").ok()?;
    show(vm, ctx, None, &url, &Markup::html(""), true);
    finish(vm, ctx);
    count_children(vm);
    Some(ctx)
}

/// Parses an empty document at once, as if it had always been there.
fn finish(vm: &mut Vm, ctx: u32) {
    let r = realm_of_context(vm, ctx);
    within(vm, r, |vm| {
        let core = core(vm);
        while core.parse().is_some_and(|s| s != rustium_html::Step::Done) {}
        core.after.clear();
        core.doc.quirks = QuirksMode::Quirks;
        core.js.scripts.finish();
    });
    frames(vm).contexts[ctx as usize].loaded = true;
}

/// Puts a new document into a context.
fn show(vm: &mut Vm, ctx: u32, load: Option<LoadId>, url: &Url, html: &Markup, inherits: bool) {
    let c = &core_ref(vm).frames.contexts[ctx as usize];
    let (element, parent, old, proxy) = (c.element, realm_of_context(vm, c.parent), c.realm, c.proxy);
    let sandbox = element.and_then(|n| core(vm).doc.attr(n, "sandbox")).map(|s| s.to_ascii_lowercase());
    let allows = |what: &str| sandbox.as_ref().is_none_or(|s| s.split_ascii_whitespace().any(|t| t == what));
    if old != parent {
        within(vm, old, |vm| fire_simple(vm, Target::Window, "beforeunload", false, true));
        if !core_ref(vm).frames.contexts[ctx as usize].open {
            return;
        }
        leave(vm, ctx);
    }
    let document = core(vm).doc.create(NodeData::Document);
    let element = frames(vm).contexts[ctx as usize].element;
    let Some(outer) = core_of(vm, parent) else { return };
    // All nodes are with the current realm.
    let bars = element.and_then(|n| core_ref(vm).doc.attr(n, "scrolling").map(str::to_ascii_lowercase));
    let scripting = outer.scripting && allows("allow-scripts");
    let mut viewport = outer.viewport();
    if let Some(b) = core_of(vm, old).filter(|_| old != parent) {
        viewport = b.viewport();
    } else {
        (viewport.width, viewport.height) = (300.0, 150.0);
    }
    let load = load.unwrap_or_else(|| outer.env.new_load());
    let mut new = Core::new(load, url, html, scripting, viewport, &outer.env.clone());
    new.view = (document, QuirksMode::NoQuirks);
    new.no_bars = matches!(bars.as_deref(), Some("no" | "off" | "noscroll"));
    if inherits {
        new.base = outer.base.clone();
        new.fallback_base = Some(outer.base.clone());
        new.origin = outer.origin.clone();
        new.referrer = outer.url.to_string();
    }
    if !allows("allow-same-origin") {
        new.origin = new.env.opaque_origin();
    }
    let realm = vm.new_realm(Some(Box::new(new)));
    let f = frames(vm);
    f.of_realm.resize(realm as usize + 1, 0);
    f.of_realm[realm as usize] = ctx;
    f.of_document.insert(document, realm);
    let c = &mut f.contexts[ctx as usize];
    c.realm = realm;
    within(vm, realm, |vm| {
        if let Some(p) = proxy {
            vm.global_this = p;
        }
        install(vm);
        if let Some(p) = proxy {
            let proto = js(vm).protos[c::WINDOW as usize];
            vm.force_proto(p, Some(proto));
        }
    });
}

/// Tells a document that it is about to go, and stops what it does.
fn leave(vm: &mut Vm, ctx: u32) {
    let realm = realm_of_context(vm, ctx);
    within(vm, realm, |vm| js(vm).scripts.leaving = true);
    let inner: Vec<u32> = children(vm, ctx);
    for c in inner {
        close(vm, c);
    }
    within(vm, realm, |vm| {
        fire_simple(vm, Target::Window, "pagehide", false, false);
        let page = core(vm).doc.page;
        fire_simple(vm, Target::Node(page), "visibilitychange", true, false);
        fire_simple(vm, Target::Window, "unload", false, false);
        let core = core(vm);
        core.stop();
        let page = core.doc.page;
        core.frames.of_document.remove(&page);
    });
}
/// Ends a context for good.
fn close(vm: &mut Vm, ctx: u32) {
    if !frames(vm).contexts[ctx as usize].open {
        return;
    }
    leave(vm, ctx);
    let f = frames(vm);
    let c = &mut f.contexts[ctx as usize];
    (c.open, c.loaded, c.loading) = (false, true, None);
    let n = c.element;
    n.map(|n| f.of_element.remove(&n));
    for at in [&mut f.over, &mut f.focus, &mut f.pressed] {
        if *at == ctx {
            *at = 0;
        }
    }
}
/// An `<iframe>` was taken out of its document.
pub(super) fn departed(vm: &mut Vm, n: NodeId) {
    if core(vm).in_page(n) {
        return;
    }
    if let Some(&ctx) = frames(vm).of_element.get(&n) {
        close(vm, ctx);
        count_children(vm);
    }
}

/// The frames directly in a document, in the order of the document.
fn children(vm: &Vm, ctx: u32) -> Vec<u32> {
    let core = core_ref(vm);
    let f = &core.frames;
    let list = f.contexts.iter().enumerate().skip(1).filter(|(_, c)| c.open && c.parent == ctx);
    let mut list: Vec<(u32, NodeId)> = list.filter_map(|(i, c)| Some((i as u32, c.element?))).collect();
    if list.len() > 1 {
        let root = f.of_document.iter().find(|d| *d.1 == f.contexts[ctx as usize].realm).map(|d| *d.0);
        let order: HashMap<NodeId, usize> = root.map_or(HashMap::new(), |r| core.doc.descendants(r).enumerate().map(|(i, n)| (n, i)).collect());
        list.sort_by_key(|(_, n)| order.get(n).copied().unwrap_or(usize::MAX));
    }
    list.into_iter().map(|c| c.0).collect()
}
/// Gives the window a property for each frame: `window[0]` and so on.
fn count_children(vm: &mut Vm) {
    let n = children(vm, here(vm)).len() as u32;
    let global = vm.global;
    for i in 0..n {
        if vm.heap[global].elem(i).is_none() {
            let g = vm.new_native_with("", 0, |vm, _, _| {
                let Value::Num(i) = vm.captured(0) else { return Ok(Value::Undefined) };
                let c = children(vm, here(vm)).get(i as usize).copied();
                Ok(c.map_or(Value::Undefined, |c| window_for(vm, c)))
            }, vec![Value::Num(i as f64)], false);
            let v = vm.accessor(Value::Obj(g), Value::Undefined);
            vm.put(global, PropKey::Index(i), v, E | C | ACCESSOR);
        }
    }
    let mut i = n;
    while vm.heap[global].elem(i).is_some() {
        let _ = vm.delete(global, PropKey::Index(i));
        i += 1;
    }
}

// ---- loading -----------------------------------------------------------

/// Requests a document for a context.
fn load(vm: &mut Vm, ctx: u32, url: Url, mut request: Request) {
    let core_ = core(vm);
    let id = core_.env.new_load();
    request.headers.push(("Accept".into(), "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8".into()));
    let allowed = core_.may_load(&url);
    let env = core_.env.clone();
    let c = &mut core_.frames.contexts[ctx as usize];
    (c.loading, c.loaded) = (Some(id), false);
    let kind = Load::Document;
    if allowed {
        env.fetcher.send(Send { load: id, kind, url, request });
    } else {
        env.fetcher.answer(Reply { load: id, kind, result: Err("not allowed".into()) });
    }
}

/// Hands a reply to the frame that waits for it. Gives it back if there is
/// none.
pub(crate) fn receive(vm: &mut Vm, reply: Reply) -> Option<Reply> {
    if let Load::Document = reply.kind {
        let ctx = frames(vm).contexts.iter().position(|c| c.open && c.loading == Some(reply.load))? as u32;
        frames(vm).contexts[ctx as usize].loading = None;
        document_came(vm, ctx, reply.load, reply.result);
        return None;
    }
    let realm = (0..vm.parked.len() as u32).find(|&r| core_of(vm, r).is_some_and(|c| c.load == reply.load));
    match realm {
        Some(r) if r != vm.realm => {
            within(vm, r, |vm| crate::page::deliver(vm, reply));
            None
        }
        Some(_) => Some(reply),
        None => None,
    }
}

fn document_came(vm: &mut Vm, ctx: u32, load: LoadId, result: Result<Payload, String>) {
    let (origin, charset) = {
        let parent = frames(vm).contexts[ctx as usize].parent;
        core_of(vm, realm_of_context(vm, parent)).map_or((String::new(), "UTF-8"), |c| (c.origin.clone(), c.charset()))
    };
    match result {
        Ok(Payload::Response(r)) => {
            if matches!(r.status, 204 | 205) {
                frames(vm).contexts[ctx as usize].loaded = true;
                return;
            }
            let around = (r.url.origin() == origin).then_some(charset);
            let denied = r.headers.get("x-frame-options").map(|v| v.trim().to_ascii_lowercase()).is_some_and(|v| match v.as_str() {
                "deny" => true,
                "sameorigin" => r.url.origin() != origin,
                _ => false,
            });
            if denied {
                let html = crate::page::message_page("This content is blocked", &format!("{} refused to connect.", r.url.host_str()));
                return show(vm, ctx, Some(load), &r.url, &Markup::html(html), false);
            }
            let blank = r.url.scheme == "about";
            let html = if blank { Markup::html("") } else { crate::page::to_markup(&r, around) };
            show(vm, ctx, Some(load), &r.url, &html, blank);
            if blank {
                // It is there at once, but its `load` event comes as usual.
                finish(vm, ctx);
                frames(vm).contexts[ctx as usize].loaded = false;
                let r = realm_of_context(vm, ctx);
                within(vm, r, completed);
            }
        }
        other => {
            let e = other.err().unwrap_or_default();
            if let Ok(u) = Url::parse("about:blank#blocked") {
                let html = crate::page::message_page("This page can't be reached", &e.replace('<', "&lt;"));
                show(vm, ctx, Some(load), &u, &Markup::html(html), false);
            }
        }
    }
}

/// The document of this realm has loaded: its element hears of it.
pub(crate) fn completed(vm: &mut Vm) {
    if core(vm).frames.is_empty() {
        return;
    }
    let ctx = here(vm);
    let c = &mut frames(vm).contexts[ctx as usize];
    if ctx == 0 || !c.open || std::mem::replace(&mut c.loaded, true) {
        return;
    }
    let (n, parent) = (c.element, c.parent);
    let parent = realm_of_context(vm, parent);
    within(vm, parent, |vm| core(vm).tasks.push_back(Task::Event { target: n, kind: "load", bubbles: false }));
}
/// Whether the document of the current realm is the one that its context shows.
pub(crate) fn is_shown(vm: &Vm) -> bool {
    let f = &core_ref(vm).frames;
    f.is_empty() || f.contexts.get(here(vm) as usize).is_some_and(|c| c.open && c.realm == vm.realm)
}
/// `document.open` ends the navigation of its frame, which loads again.
pub(crate) fn reopened(vm: &mut Vm) {
    let ctx = here(vm);
    if let Some(c) = frames(vm).contexts.get_mut(ctx as usize).filter(|_| ctx != 0) {
        c.loading = None;
        c.loaded = false;
    }
}
/// Whether the `load` event has to wait for frames.
pub(crate) fn waiting(vm: &Vm) -> bool {
    let me = here(vm);
    core_ref(vm).frames.contexts.iter().skip(1).any(|c| c.open && c.parent == me && !c.loaded)
}

/// The realms of all frames, outer ones first.
fn open_realms(vm: &Vm) -> Vec<(u32, u32)> {
    let all = core_ref(vm).frames.contexts.iter().enumerate().skip(1);
    all.filter(|(_, c)| c.open).map(|(i, c)| (i as u32, c.realm)).collect()
}
/// Does something with every document but the page's.
pub(crate) fn each(vm: &mut Vm, mut f: impl FnMut(&mut Vm)) {
    if core(vm).frames.is_empty() {
        return;
    }
    for (ctx, realm) in open_realms(vm) {
        // Others can go while one runs.
        if frames(vm).contexts[ctx as usize].open && realm_of_context(vm, ctx) == realm {
            within(vm, realm, &mut f);
        }
    }
}
/// The cores of all frames.
pub(crate) fn cores(vm: &Vm) -> Vec<&Core> {
    if core_ref(vm).frames.is_empty() {
        return Vec::new();
    }
    open_realms(vm).into_iter().filter_map(|(_, r)| core_of(vm, r)).collect()
}
/// Whether something about the frames is on its way.
pub(crate) fn is_loading(vm: &Vm) -> bool {
    core_ref(vm).frames.contexts.iter().any(|c| c.open && c.loading.is_some())
}

/// Whether a request was made by a frame, or for one.
pub(crate) fn expects(vm: &Vm, load: LoadId) -> bool {
    core_ref(vm).frames.contexts.iter().any(|c| c.open && c.loading == Some(load)) || cores(vm).iter().any(|c| c.load == load)
}

/// One turn of the event loops of all frames.
pub(crate) fn tick(vm: &mut Vm) {
    if core(vm).frames.is_empty() {
        return;
    }
    for (ctx, realm) in open_realms(vm) {
        let c = &mut frames(vm).contexts[ctx as usize];
        if !c.open || c.realm != realm {
            continue;
        }
        if !std::mem::replace(&mut c.fitted, true) {
            fit(vm, ctx);
        }
        within(vm, realm, window::tick);
    }
    carry_out(vm);
}

/// Does what frames ask of the browser, if it is about themselves.
pub(crate) fn carry_out(vm: &mut Vm) {
    if core(vm).frames.is_empty() {
        return;
    }
    for (ctx, realm) in open_realms(vm) {
        for a in within(vm, realm, |vm| std::mem::take(&mut core(vm).actions)) {
            match a {
                Action::Navigate { url, request, .. } => load(vm, ctx, url, request),
                Action::Reload => {
                    if let Some(u) = core_of(vm, realm).map(|c| c.url.clone()) {
                        load(vm, ctx, u, Request { cache: CacheMode::NoCache, ..Default::default() });
                    }
                }
                Action::SetUrl { .. } | Action::Close => {}
                a => core(vm).actions.push(a),
            }
        }
    }
}

// ---- rendering ---------------------------------------------------------

/// Gives a frame the size of its element.
fn fit(vm: &mut Vm, ctx: u32) {
    let c = &core_ref(vm).frames.contexts[ctx as usize];
    let (Some(n), realm, outer) = (c.element, c.realm, realm_of_context(vm, c.parent)) else { return };
    let size = within(vm, outer, |vm| {
        let core = core(vm);
        core.update();
        core.content_size(n)
    });
    let Some((w, h)) = size else { return };
    within(vm, realm, |vm| {
        let core = core(vm);
        let v = core.viewport();
        if (v.width, v.height) != (w, h) {
            core.set_viewport(Viewport { width: w, height: h, ..v });
            if core.js.scripts.is_complete() {
                core.tasks.push_back(Task::Event { target: None, kind: "resize", bubbles: false });
            }
        }
    });
}
/// Gives the current document the size that its frame has by now, before a
/// script asks for something that depends on it.
pub(crate) fn refit(vm: &mut Vm) {
    let mut chain = Vec::new();
    let mut ctx = here(vm);
    while ctx != 0 && chain.len() < 64 {
        chain.push(ctx);
        ctx = core_ref(vm).frames.contexts.get(ctx as usize).map_or(0, |c| c.parent);
    }
    chain.into_iter().rev().for_each(|c| fit(vm, c));
}
/// The document, in the size that it has by now.
pub(crate) fn fitted(vm: &mut Vm) -> &mut Core {
    refit(vm);
    core(vm)
}
/// Brings the layouts of all frames up to date.
pub(crate) fn update(vm: &mut Vm) {
    let strays = std::mem::take(&mut *frames(vm).strays.borrow_mut());
    for r in strays {
        within(vm, r, |vm| core(vm).mark(crate::core::Dirty::Sheets));
    }
    core(vm).update();
    for (ctx, realm) in open_realms(vm) {
        fit(vm, ctx);
        within(vm, realm, |vm| core(vm).update());
    }
}
/// Paints all frames, inner ones first, for the documents around them.
pub(crate) fn paint(vm: &mut Vm) {
    for (ctx, realm) in open_realms(vm).into_iter().rev() {
        let c = &core_ref(vm).frames.contexts[ctx as usize];
        let (Some(n), outer) = (c.element, realm_of_context(vm, c.parent)) else { continue };
        let b = within(vm, realm, |vm| {
            let core = core(vm);
            let v = core.viewport();
            let (w, h) = ((v.width * v.scale).round() as i32, (v.height * v.scale).round() as i32);
            if w <= 0 || h <= 0 || w > 16384 || h > 16384 {
                return None;
            }
            let mut canvas = Canvas::new(w, h);
            core.paint_over(&mut canvas);
            Some(Bitmap { width: w as u32, height: h as u32, size: (v.width, v.height), pixels: canvas.pixels, vector: None })
        });
        if let Some(b) = b {
            within(vm, outer, |vm| core(vm).res.set_canvas(&format!("canvas:{}", n.0), b));
        }
    }
}

// ---- input -------------------------------------------------------------

/// The context at a point of the page, and the point within it.
pub(crate) fn at(vm: &mut Vm, x: f32, y: f32) -> (u32, f32, f32) {
    let (mut ctx, mut x, mut y) = (0, x, y);
    if core(vm).frames.is_empty() {
        return (0, x, y);
    }
    loop {
        let realm = realm_of_context(vm, ctx);
        let next = within(vm, realm, |vm| {
            let core = core(vm);
            core.update();
            let n = core.hit(x, y).node?;
            let c = *core.frames.of_element.get(&n)?;
            let (ox, oy) = core.content_origin(n)?;
            Some((c, x - ox, y - oy))
        });
        match next {
            Some(n) => (ctx, x, y) = n,
            None => return (ctx, x, y),
        }
    }
}
/// Where a point of the page is in the frame where a button went down.
pub(crate) fn pressed_at(vm: &mut Vm, x: f32, y: f32) -> (u32, f32, f32) {
    let ctx = frames(vm).pressed;
    let (mut x, mut y) = (x, y);
    let mut c = ctx;
    while c != 0 {
        let Context { element: Some(n), parent, .. } = frames(vm).contexts[c as usize] else { break };
        let realm = realm_of_context(vm, parent);
        if let Some((ox, oy)) = within(vm, realm, |vm| core(vm).content_origin(n)) {
            (x, y) = (x - ox, y - oy);
        }
        c = parent;
    }
    (ctx, x, y)
}
pub(crate) fn enter_context<R>(vm: &mut Vm, ctx: u32, f: impl FnOnce(&mut Vm) -> R) -> R {
    if core(vm).frames.is_empty() {
        return f(vm);
    }
    let realm = realm_of_context(vm, ctx);
    within(vm, realm, |vm| {
        window::enter(vm);
        f(vm)
    })
}
/// Notes where the pointer is. Returns where it was if that has changed.
pub(crate) fn pointer_over(vm: &mut Vm, ctx: u32) -> Option<u32> {
    let old = std::mem::replace(&mut frames(vm).over, ctx);
    (old != ctx).then_some(old)
}
/// A button went down in a context, which gets the focus.
pub(crate) fn press(vm: &mut Vm, ctx: u32) {
    let f = frames(vm);
    f.pressed = ctx;
    let old = std::mem::replace(&mut f.focus, ctx);
    if old != ctx {
        enter_context(vm, old, |vm| crate::interact::set_focus(vm, None));
        let mut c = ctx;
        while c != 0 {
            let Context { element, parent, .. } = frames(vm).contexts[c as usize];
            enter_context(vm, parent, |vm| crate::interact::set_focus(vm, element));
            c = parent;
        }
    }
}
/// Tab has reached an element: if it is a frame, the focus goes to what is in
/// there.
pub(crate) fn tab_into(vm: &mut Vm, n: NodeId, back: bool) {
    if core(vm).frames.is_empty() {
        return;
    }
    let me = here(vm);
    let inner = frames(vm).contexts.iter().position(|c| c.open && c.element == Some(n) && c.parent == me);
    let Some(ctx) = inner.map(|i| i as u32).filter(|&c| c != 0) else { return };
    frames(vm).focus = ctx;
    enter_context(vm, ctx, |vm| crate::interact::enter_frame(vm, back));
}
/// Tab has left the last element of a document. Returns whether there is a
/// document around it that goes on.
pub(crate) fn tab_out(vm: &mut Vm, back: bool) -> bool {
    if core(vm).frames.is_empty() {
        return false;
    }
    let me = here(vm);
    if me == 0 {
        return false;
    }
    let parent = frames(vm).contexts[me as usize].parent;
    crate::interact::set_focus(vm, None);
    frames(vm).focus = parent;
    enter_context(vm, parent, |vm| crate::interact::leave_frame(vm, back));
    true
}
/// How long what the user did counts.
const ACTIVE: std::time::Duration = std::time::Duration::from_secs(5);
/// That the user has done something in a page, and until when that counts.
pub(crate) struct Activation {
    pub until: Option<std::time::Instant>,
}
/// The user did something in a context: scripts there, in what is around it
/// and in the frames of the same origin may now do more (HTML §6.4.1).
pub(crate) fn activate(vm: &mut Vm, ctx: u32) {
    let now = std::time::Instant::now();
    if core(vm).frames.is_empty() {
        core(vm).activation = Some(Activation { until: Some(now + ACTIVE) });
        return;
    }
    let origin = enter_context(vm, ctx, |vm| core(vm).origin.clone());
    let mut around = vec![ctx];
    while let Some(&c) = around.last().filter(|&&c| c != 0) {
        around.push(frames(vm).contexts[c as usize].parent);
    }
    for c in 0..frames(vm).contexts.len() as u32 {
        if !frames(vm).contexts[c as usize].open {
            continue;
        }
        enter_context(vm, c, |vm| {
            let core = core(vm);
            if around.contains(&c) || core.origin == origin {
                core.activation = Some(Activation { until: Some(now + ACTIVE) });
            }
        });
    }
}
/// Uses up what the user allowed, for all frames.
pub(crate) fn use_activation(vm: &mut Vm) {
    let mut end = |vm: &mut Vm| {
        if let Some(a) = &mut core(vm).activation {
            a.until = None;
        }
    };
    end(vm);
    each(vm, &mut end);
    enter_context(vm, 0, end);
}

/// The context that gets what is typed.
pub(crate) fn focused(vm: &mut Vm) -> u32 {
    let f = frames(vm);
    if f.contexts.get(f.focus as usize).is_some_and(|c| c.open) { f.focus } else { 0 }
}

// ---- windows -----------------------------------------------------------

/// Marks stand-ins for windows of other origins.
const FOREIGN: u64 = 1 << 40;
/// Marks the objects that have the named elements of a realm's window.
pub(super) const NAMES: u64 = 1 << 41;

fn is_same_origin(vm: &Vm, realm: u32) -> bool {
    realm == vm.realm || core_of(vm, realm).is_some_and(|c| c.origin == core_ref(vm).origin)
}

/// The window of a context as the current realm may see it.
pub(super) fn window_for(vm: &mut Vm, ctx: u32) -> Value {
    if core(vm).frames.is_empty() {
        return Value::Obj(vm.global_this);
    }
    let realm = realm_of_context(vm, ctx);
    if is_same_origin(vm, realm) {
        return match frames(vm).contexts[ctx as usize].proxy {
            Some(p) => Value::Obj(p),
            None => Value::Obj(if vm.realm == 0 { vm.global } else { vm.parked[0].global }),
        };
    }
    let key = (vm.realm, ctx);
    if let Some(&o) = frames(vm).foreign.get(&key) {
        return Value::Obj(o);
    }
    let o = vm.new_with(None, Kind::Host(HostObject { class: c::WINDOW, id: FOREIGN | ctx as u64, data: None }));
    frames(vm).foreign.insert(key, o);
    Value::Obj(o)
}

/// The window of the document in an element.
fn content_window(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let n = node_arg(vm, args, 0)?;
    let ctx = frames(vm).of_element.get(&n).copied();
    Ok(ctx.map_or(Value::Null, |c| window_for(vm, c)))
}
fn content_document(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let n = node_arg(vm, args, 0)?;
    let Some(&ctx) = frames(vm).of_element.get(&n) else { return Ok(Value::Null) };
    let realm = realm_of_context(vm, ctx);
    if !is_same_origin(vm, realm) {
        return Ok(Value::Null);
    }
    Ok(within(vm, realm, |vm| {
        let d = page(vm);
        wrap(vm, d)
    }))
}
/// One of the windows around this one, or its element.
fn relative(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let what = text(vm, args, 0)?;
    if core(vm).frames.is_empty() {
        return Ok(match what.as_str() {
            "element" => Value::Null,
            "length" => Value::Num(0.0),
            "closed" => Value::Bool(false),
            _ => Value::Obj(vm.global_this),
        });
    }
    let me = here(vm);
    let c = &frames(vm).contexts[me as usize];
    let (parent, element, open) = (c.parent, c.element, c.open);
    Ok(match what.as_str() {
        "parent" if open => window_for(vm, parent),
        "top" if open => window_for(vm, 0),
        "parent" | "top" => Value::Null,
        "closed" => Value::Bool(!open),
        "length" => Value::Num(children(vm, me).len() as f64),
        "element" => {
            let realm = realm_of_context(vm, parent);
            if me == 0 || !open || !is_same_origin(vm, realm) {
                return Ok(Value::Null);
            }
            within(vm, realm, |vm| wrap_opt(vm, element))
        }
        _ => Value::Obj(vm.global_this),
    })
}
/// The name of the window, changed if there is an argument.
fn window_name(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let me = here(vm);
    if let Some(&v) = args.first() {
        let v = vm.to_text(v)?;
        match frames(vm).contexts.get_mut(me as usize) {
            Some(c) => c.name = v,
            None => core(vm).name = v,
        }
        return Ok(Value::Undefined);
    }
    let core = core(vm);
    let s = core.frames.contexts.get(me as usize).map_or(core.name.clone(), |c| c.name.clone());
    string(vm, s)
}

/// The context that a link's or form's `target` names. `None` stands for a
/// new one.
pub(crate) fn find(vm: &mut Vm, name: &str) -> Option<u32> {
    let me = here(vm);
    let parent = frames(vm).contexts.get(me as usize).map_or(0, |c| c.parent);
    match name.to_ascii_lowercase().as_str() {
        "" | "_self" => Some(me),
        "_parent" => Some(parent),
        "_top" => Some(0),
        "_blank" => None,
        _ => {
            let f = frames(vm);
            // A name stays with its element until a script changes it.
            f.contexts.iter().position(|c| c.open && c.name == name).map(|i| i as u32)
        }
    }
}
/// Navigates another context on behalf of the current document.
pub(crate) fn navigate(vm: &mut Vm, ctx: u32, url: Url, mut request: Request) {
    if frames(vm).contexts.get(ctx as usize).is_none_or(|c| !c.open) {
        return;
    }
    request.referrer = Some(core(vm).url.clone());
    let me = core(vm).origin.clone();
    enter_context(vm, ctx, |vm| {
        if url.scheme == "javascript" {
            if core(vm).origin == me {
                window::go_to(vm, url, false);
            }
        } else if request.body.is_empty() && core(vm).url.without_fragment() == url.without_fragment() && url.fragment.is_some() {
            window::go_to(vm, url, false);
        } else if core(vm).may_load(&url) {
            core(vm).actions.push(Action::navigate(url, request));
        }
    });
}

/// Goes to an address in the window that a link or form names.
pub(crate) fn follow(vm: &mut Vm, target: &str, url: Url, request: Request) {
    let me = here(vm);
    match find(vm, target) {
        None if url.scheme == "javascript" || !core(vm).may_load(&url) => {}
        None => core(vm).actions.push(Action::OpenTab(url)),
        Some(c) if c != me => navigate(vm, c, url, request),
        Some(_) if request.body.is_empty() || url.scheme == "javascript" => window::go_to(vm, url, false),
        Some(_) if core(vm).may_load(&url) => core(vm).actions.push(Action::navigate(url, request)),
        Some(_) => {}
    }
}

/// `postTo(window, message, origin, transfer)`, for windows of all origins.
fn post(vm: &mut Vm, target: u32, args: &[Value]) -> Res {
    let from = vm.realm;
    let origin = core(vm).origin.clone();
    let origin = if origin.starts_with("null") { "null".to_string() } else { origin };
    let me = here(vm);
    let realm = realm_of_context(vm, target);
    let packed = hosted(vm, "packMessage", args)?;
    vm.keep(packed);
    let [to, list] = vm.array_like(packed)?[..] else { return Ok(Value::Undefined) };
    let items = super::worker::to_items(vm, list)?;
    within(vm, realm, |vm| {
        let source = within_as(vm, from, me);
        let o = vm.new_str(origin);
        vm.keep(o);
        let list = super::worker::from_items(vm, items);
        vm.keep(list);
        hosted(vm, "postMessage", &[source, o, to, list])
    })
}
/// The window of a context as the current realm sees it, for a sender that
/// may be gone.
fn within_as(vm: &mut Vm, from: u32, ctx: u32) -> Value {
    if from == vm.realm {
        return Value::Obj(vm.global_this);
    }
    window_for(vm, ctx)
}

fn blocked(vm: &mut Vm) -> Value {
    let o = core(vm).origin.clone();
    let o = if o.starts_with("null") { "null".to_string() } else { o };
    dom_error(vm, "SecurityError", format!("Blocked a frame with origin \"{o}\" from accessing a cross-origin frame."))
}

fn context_of(vm: &Vm, o: ObjId) -> (u32, bool) {
    let id = host_object(vm, Value::Obj(o)).map_or(0, |h| h.id);
    ((id & (FOREIGN - 1)) as u32, id >= FOREIGN)
}
fn global_of(vm: &Vm, realm: u32) -> ObjId {
    if realm == vm.realm { vm.global } else { vm.parked[realm as usize].global }
}
/// The global object behind a window, or `None` if it belongs to others.
fn behind(vm: &Vm, o: ObjId) -> Option<ObjId> {
    if core_ref(vm).frames.is_empty() {
        return Some(vm.global);
    }
    let (ctx, foreign) = context_of(vm, o);
    let realm = realm_of_context(vm, ctx);
    (!foreign && is_same_origin(vm, realm)).then(|| global_of(vm, realm))
}

pub(super) fn get_own(vm: &mut Vm, o: ObjId, key: PropKey) -> Res<Option<Prop>> {
    if let Some(g) = behind(vm, o) {
        if let Some(p) = vm.get_own(g, key)? {
            return Ok(Some(p));
        }
        return Ok(None);
    }
    let (ctx, _) = context_of(vm, o);
    let fixed = |value: Value| Ok(Some(Prop { value, attrs: C }));
    let name = match key {
        PropKey::Index(i) => {
            return match children(vm, ctx).get(i as usize).copied() {
                Some(c) => {
                    let w = window_for(vm, c);
                    fixed(w)
                }
                None => Err(blocked(vm)),
            };
        }
        PropKey::Str(_) => vm.key_text(key).to_string(),
        PropKey::Sym(s) if s == SYM_TO_STRING_TAG || s == SYM_HAS_INSTANCE || s == SYM_IS_CONCAT_SPREADABLE => return fixed(Value::Undefined),
        PropKey::Sym(_) => return Err(blocked(vm)),
    };
    let getter = |vm: &mut Vm, f: Native, set: Value| {
        let g = vm.new_native_with("", 0, f, vec![Value::Num(ctx as f64)], false);
        let v = vm.accessor(Value::Obj(g), set);
        Ok(Some(Prop { value: v, attrs: C | ACCESSOR }))
    };
    fn target(vm: &Vm) -> u32 {
        match vm.captured(0) {
            Value::Num(n) => n as u32,
            _ => 0,
        }
    }
    match name.as_str() {
        "window" | "self" | "frames" => fixed(Value::Obj(o)),
        "top" => getter(vm, |vm, _, _| Ok(window_for(vm, 0)), Value::Undefined),
        "parent" => getter(vm, |vm, _, _| {
            let c = target(vm);
            let p = frames(vm).contexts[c as usize].parent;
            Ok(window_for(vm, p))
        }, Value::Undefined),
        "opener" => fixed(Value::Null),
        "closed" => {
            let open = frames(vm).contexts[ctx as usize].open;
            fixed(Value::Bool(!open))
        }
        "length" => {
            let n = children(vm, ctx).len();
            fixed(Value::Num(n as f64))
        }
        "location" => {
            let set = vm.new_native_with("set location", 1, go, vec![Value::Num(ctx as f64)], false);
            vm.keep(Value::Obj(set));
            getter(vm, |vm, _, _| {
                // All that is left of `Location`.
                let data = vec![vm.captured(0)];
                let l = vm.new_with(None, Kind::Ordinary);
                vm.keep(Value::Obj(l));
                let set = vm.new_native_with("set href", 1, go, data.clone(), false);
                let v = vm.accessor(Value::Undefined, Value::Obj(set));
                let key = vm.heap.key("href");
                vm.put(l, key, v, C | ACCESSOR);
                let replace = vm.new_native_with("replace", 1, go, data, false);
                let key = vm.heap.key("replace");
                vm.put(l, key, Value::Obj(replace), C);
                Ok(Value::Obj(l))
            }, Value::Obj(set))
        }
        "postMessage" => {
            let f = vm.new_native_with("postMessage", 1, |vm, _, args| {
                let c = target(vm);
                post(vm, c, args)
            }, vec![Value::Num(ctx as f64)], false);
            fixed(Value::Obj(f))
        }
        "close" | "focus" | "blur" => {
            let f = vm.new_native(name.as_str(), 0, |_, _, _| Ok(Value::Undefined));
            fixed(Value::Obj(f))
        }
        "then" => fixed(Value::Undefined),
        _ => {
            let inner = children(vm, ctx).into_iter().find(|&c| frames(vm).contexts[c as usize].name == name);
            match inner {
                Some(c) => {
                    let w = window_for(vm, c);
                    fixed(w)
                }
                None => Err(blocked(vm)),
            }
        }
    }
}
/// Navigates the window that a function belongs to.
fn go(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let Value::Num(ctx) = vm.captured(0) else { return Ok(Value::Undefined) };
    let to = text(vm, args, 0)?;
    match core(vm).resolve(&to) {
        Ok(url) => navigate(vm, ctx as u32, url, Request::default()),
        Err(_) => return Err(dom_error(vm, "SyntaxError", format!("'{to}' is not a valid URL."))),
    }
    Ok(Value::Undefined)
}
pub(super) fn set(vm: &mut Vm, o: ObjId, key: PropKey, v: Value) -> Res<Option<bool>> {
    if let Some(g) = behind(vm, o) {
        vm.set(g, key, v)?;
        return Ok(Some(true));
    }
    if matches!(key, PropKey::Str(_)) && &*vm.key_text(key).to_string() == "location" {
        let (ctx, _) = context_of(vm, o);
        let to = vm.to_text(v)?;
        if let Ok(url) = core(vm).resolve(&to) {
            navigate(vm, ctx, url, Request::default());
        }
        return Ok(Some(true));
    }
    Err(blocked(vm))
}
pub(super) fn define(vm: &mut Vm, o: ObjId, key: PropKey, d: &Desc) -> Res<Option<bool>> {
    if host_object(vm, Value::Obj(o)).is_none_or(|h| h.class != c::WINDOW || h.id >= NAMES) {
        return Ok(None);
    }
    match behind(vm, o) {
        Some(g) => vm.define(g, key, d.clone()).map(Some),
        None => Err(blocked(vm)),
    }
}
pub(super) fn delete(vm: &mut Vm, o: ObjId, key: PropKey) -> Res<Option<bool>> {
    match behind(vm, o) {
        Some(g) => vm.delete(g, key).map(Some),
        None => Err(blocked(vm)),
    }
}
pub(super) fn own_keys(vm: &mut Vm, o: ObjId) -> Res<Vec<PropKey>> {
    if let Some(g) = behind(vm, o) {
        return vm.own_keys(g);
    }
    let (ctx, _) = context_of(vm, o);
    let mut keys: Vec<PropKey> = (0..children(vm, ctx).len() as u32).map(PropKey::Index).collect();
    let names = [
        "window", "self", "location", "close", "closed", "focus", "blur", "frames", "length", "top", "opener", "parent", "postMessage", "then",
    ];
    keys.extend(names.map(|n| vm.heap.key(n)));
    keys.extend([SYM_TO_STRING_TAG, SYM_HAS_INSTANCE, SYM_IS_CONCAT_SPREADABLE].map(PropKey::Sym));
    Ok(keys)
}

/// The frame with a name in the current document.
fn child_named(vm: &mut Vm, name: &str) -> Option<Value> {
    if name.is_empty() || core(vm).frames.is_empty() {
        return None;
    }
    let me = here(vm);
    let c = children(vm, me).into_iter().find(|&c| core_ref(vm).frames.contexts[c as usize].name == name)?;
    Some(window_for(vm, c))
}
/// What a window has under a name besides its properties.
pub(super) fn named(vm: &mut Vm, names: u64, name: &str) -> Option<Value> {
    let realm = (names & !NAMES) as u32;
    if realm != vm.realm {
        return is_same_origin(vm, realm).then(|| within(vm, realm, |vm| named(vm, names, name))).flatten();
    }
    child_named(vm, name).or_else(|| collection::window_named(vm, name))
}

pub(super) const NATIVES: &[M] = &[
    M::Fn("contentWindow", 1, content_window),
    M::Fn("contentDocument", 1, content_document),
    M::Fn("window", 1, relative),
    M::Fn("windowName", 0, window_name),
    // Sends a message to this window from the one whose code called.
    M::Fn("post", 1, |vm, _, args| {
        let me = here(vm);
        let from = vm.caller;
        if from == vm.realm || core(vm).frames.is_empty() {
            return post(vm, me, args);
        }
        within(vm, from, |vm| post(vm, me, args))
    }),
    // Navigates the window with a name. False if there is none.
    M::Fn("navigateNamed", 2, |vm, _, args| {
        let (name, url) = (text(vm, args, 0)?, text(vm, args, 1)?);
        let Ok(url) = Url::parse(&url) else { return Ok(Value::Null) };
        let Some(ctx) = find(vm, &name) else { return Ok(Value::Null) };
        if core(vm).frames.is_empty() {
            window::go_to(vm, url, false);
        } else {
            navigate(vm, ctx, url, Request::default());
        }
        Ok(window_for(vm, ctx))
    }),
    M::Fn("origin", 0, |vm, _, _| {
        let o = core(vm).origin.clone();
        string(vm, if o.starts_with("null") { "null".to_string() } else { o })
    }),
];
