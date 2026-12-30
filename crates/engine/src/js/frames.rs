//! Documents within documents (HTML Standard §4.8.5 and §7).
//!
//! All frames of a page share one JavaScript heap and one arena of nodes.
//! Each document has a realm with a [`Core`] of its own. The parts of it that
//! belong to all of them move to the one that is current, see [`switched`].

use crate::policy::{Asker, Use};
use rustium_net::ReferrerPolicy;
use super::classes as c;
use super::*;
use crate::core::{Action, Markup};
use crate::fetcher::{Job as Send, Kind as Load, LoadId, Payload, Reply};
use rustium_css::Viewport;
use rustium_dom::QuirksMode;
use rustium_js::object::{Desc, Prop};
use rustium_net::{CacheMode, Request};
use rustium_paint::{Bitmap, Canvas, Rect};
use rustium_url::Url;
use crate::post::Item;
use std::cell::RefCell;
use rustium_dom::quick::HashSet;

/// Scrolls the documents around this one so that an element in it can be seen,
/// as far as they have the same origin.
pub(super) fn bubble(vm: &mut Vm, n: NodeId, block: Align, inline: Align) {
    let ctx = here(vm);
    let Some(c) = frames(vm).contexts.get(ctx as usize) else { return };
    let (Some(frame), parent) = (c.element, c.parent) else { return };
    let origin = core(vm).origin.clone();
    let Some(r) = client_rect(fitted(vm), n) else { return };
    enter_context(vm, parent, |vm| {
        let core_ = fitted(vm);
        if core_.origin != origin {
            return;
        }
        let (Some(at), Some(s)) = (client_rect(core_, frame), core_.styles.get(frame).cloned()) else { return };
        let (x, y) = (at.x0 + s.border(3) + s.padding[3].resolve(at.w()), at.y0 + s.border(0) + s.padding[0].resolve(at.w()));
        let r = Rect { x0: r.x0 + x, y0: r.y0 + y, x1: r.x1 + x, y1: r.y1 + y };
        scroll_rect_into_view(core_, frame, r, block, inline, crate::glide::Pace::Instant);
        bubble(vm, frame, block, inline);
    });
}

/// How a document that comes changes the history.
#[derive(Clone, Copy, PartialEq)]
enum How {
    Push,
    Replace,
    /// It is one that the history already has.
    Travel,
}

/// A place that shows one document after another: the page, a frame, or a
/// window that a script has opened.
struct Context {
    /// The `<iframe>`, for all but the page and other windows.
    element: Option<NodeId>,
    /// The context around it, or itself if there is none.
    parent: u32,
    /// The window that opened this one.
    opener: Option<u32>,
    /// Windows that know each other have the same number.
    group: u32,
    /// The restrictions of a window that a sandboxed frame has opened.
    sandbox: Option<String>,
    /// The realm that sent it where it is going.
    source: Option<u32>,
    /// What it takes from there, if it gets an empty document.
    heir: Option<Rc<Heir>>,
    how: How,
    /// The `referrerpolicy` of the element when this began.
    policy: Option<ReferrerPolicy>,
    /// There has only been the first empty document.
    fresh: bool,
    /// A script has closed the window, which will go soon.
    closing: bool,
    /// Where the window was to be on the screen, and whether it was to have
    /// no more than a title.
    place: [f64; 2],
    popup: bool,
    /// It is a small window above the others, with a document that its opener
    /// fills.
    floats: bool,
    /// What had the focus before this window was opened.
    left: u32,
    /// The realm of the document that is there now.
    realm: u32,
    /// What scripts have for its window, whatever the document.
    proxy: Option<ObjId>,
    /// Scripts have seen its window.
    seen: bool,
    name: String,
    open: bool,
    /// What its element has asked for, why, and when.
    timed: Option<(Url, &'static str, std::time::Instant)>,
    /// It is its element that has asked for it, and may show something else.
    held: bool,
    /// The document that has been asked for.
    loading: Option<LoadId>,
    /// Its `load` event is over, so that the parent's can come.
    loaded: bool,
    /// The parent's does not wait for it.
    aside: bool,
    /// Where it goes once it comes near the viewport.
    put_off: Option<(Url, ReferrerPolicy)>,
    /// The text of its `srcdoc` it is about to show, and whether something
    /// else had been in it.
    text: Option<(String, bool)>,
    /// Its size has been settled at least once.
    fitted: bool,
    /// Its realm, the one around it, and how often that had been laid out
    /// when the size was last looked at.
    fit: Option<(u32, u32, u64)>,
    /// The kind of navigation that brought the document, and the entry before.
    came: Came,
    /// The same for the document that is on its way.
    before: Came,
    /// The Navigation API's state for the document that is on its way.
    note: Option<Vec<Item>>,
    /// The document knows that it is about to go.
    asked: bool,
    /// A user has asked for this window, so that it may go to a text.
    free: bool,
    /// Where to scroll to when it is there.
    back_to: Option<(f32, f32)>,
}

/// What an empty document takes over from the document that asked for it.
struct Heir {
    origin: String,
    domain: Rc<RefCell<Option<String>>>,
    base: Url,
    address: Url,
    rules: crate::policy::Rules,
}
impl Heir {
    fn of(core: &Core) -> Rc<Heir> {
        Rc::new(Heir { origin: core.origin.clone(), domain: core.domain.clone(), base: core.base.clone(), address: core.source_url(), rules: core.rules.clone() })
    }
}

type Came = Option<(&'static str, (u64, u64, String, String))>;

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
    /// The window that the browser currently deals with.
    top: u32,
    /// How many documents are being told that they are about to go.
    leaving: u32,
    /// Which origins the windows of a group have on their own. The first
    /// document decides.
    keyed: HashMap<(u32, String), bool>,
    /// Whether a document was just sent somewhere by one that may not do so.
    refused: bool,
    /// The contexts whose documents are being asked whether they may go.
    asked: Vec<u32>,
    /// Who sends a context somewhere, if not its own document.
    sender: Option<Rc<Heir>>,
    /// The size that a floating window had last.
    float_size: Option<(f32, f32)>,
    /// The histories of windows.
    sessions: HashMap<u32, Session>,
    pub reason: Reason,
    /// The user has asked for the window that is opening.
    by_user: bool,
    /// How many entries the page's history had before it.
    pub before: u32,
}

/// A document, with its state, that a context had or has.
struct Entry {
    url: Url,
    realm: u32,
    /// The number and the serialized form of `history.state`.
    state: u32,
    data: Option<Vec<Item>>,
    origin: String,
    /// What the Navigation API calls it. An entry that takes the place of
    /// another gets the key of that.
    key: u64,
    id: u64,
    /// The state that the Navigation API keeps for it.
    note: Option<Vec<Item>>,
    scroll: Option<(f32, f32)>,
    heir: Option<Rc<Heir>>,
    /// Its document does not want others to know its address.
    quiet: bool,
}
impl Entry {
    fn new(url: Url, realm: u32, origin: String) -> Entry {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        Entry { url, realm, state: 0, data: None, origin, key: id, id, note: None, scroll: None, heir: None, quiet: false }
    }
}
impl Entry {
    fn ids(&self) -> (u64, u64) {
        (self.key, self.id)
    }
    fn names(&self) -> (u64, u64, String, String) {
        (self.key, self.id, self.url.to_string(), self.origin.clone())
    }
}
/// A random UUID for a number.
pub(super) fn uuid_of(n: u64) -> String {
    use std::hash::{BuildHasher, RandomState};
    static KEY: std::sync::OnceLock<RandomState> = std::sync::OnceLock::new();
    let key = KEY.get_or_init(RandomState::new);
    let (a, b) = (key.hash_one((n, 0)), key.hash_one((n, 1)));
    format!("{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}", a >> 32, a >> 16 & 0xffff, a & 0xfff, b >> 48 & 0x3fff | 0x8000, b & 0xffff_ffff_ffff)
}

/// What is known about the reason for a navigation that is about to begin.
#[derive(Default)]
pub(crate) struct Reason {
    pub user: bool,
    /// The link, button or form.
    pub source: Option<NodeId>,
    pub form: bool,
    /// What the form sends, as long as something else holds it.
    pub entries: Option<Value>,
    pub download: Option<String>,
    /// It comes too early to make an entry in the history.
    pub early: bool,
}
/// The history of a window and the frames in it.
#[derive(Default)]
struct Session {
    entries: Vec<Entry>,
    /// What contexts showed at each step, as numbers of entries.
    steps: Vec<Vec<(u32, usize)>>,
    at: usize,
}

impl Frames {
    pub fn is_empty(&self) -> bool {
        self.contexts.is_empty()
    }
    pub fn trace(&self, out: &mut Vec<Value>) {
        out.extend(self.contexts.iter().filter(|c| c.open).filter_map(|c| c.proxy).map(Value::Obj));
    }
    /// What a realm has of windows from other origins. Its functions are in
    /// there, so nothing else may hold on to it.
    pub fn trace_foreign(&self, realm: u32, out: &mut Vec<Value>) {
        let seen = |k: &(u32, u32)| k.0 == realm && self.contexts[(k.1 & !(PLACE | VIEW)) as usize].open;
        out.extend(self.foreign.iter().filter(|(k, _)| seen(k)).map(|(_, &o)| Value::Obj(o)));
    }
    /// Whether a document is that of a realm in use.
    pub fn shows(&self, document: NodeId) -> bool {
        self.of_document.contains_key(&document)
    }
    /// Remembers that a document other than the current one has changed.
    pub fn stray(&self, document: NodeId) {
        if let Some(&r) = self.of_document.get(&document) {
            self.strays.borrow_mut().insert(r);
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
        swap(&mut old.crossed.0, &mut new.doc.overlay);
        swap(&mut old.crossed.1, &mut new.doc.moving);
        swap(&mut new.crossed.0, &mut new.doc.overlay);
        swap(&mut new.crossed.1, &mut new.doc.moving);
        swap(&mut old.frames, &mut new.frames);
        swap(&mut old.owners, &mut new.owners);
        swap(&mut old.ranges, &mut new.ranges);
        swap(&mut old.iterators, &mut new.iterators);
        swap(&mut old.canvases, &mut new.canvases);
        swap(&mut old.documents, &mut new.documents);
        swap(&mut old.started, &mut new.started);
        swap(&mut old.slot_watch, &mut new.slot_watch);
        swap(&mut old.console, &mut new.console);
        swap(&mut old.references, &mut new.references);
        swap(&mut old.js.custom, &mut new.js.custom);
        swap(&mut old.js.wrappers, &mut new.js.wrappers);
        swap(&mut old.js.same, &mut new.js.same);
        swap(&mut old.js.lists, &mut new.js.lists);
        swap(&mut old.js.attributes, &mut new.js.attributes);
        swap(&mut old.js.faded, &mut new.js.faded);
        swap(&mut old.js.listened, &mut new.js.listened);
        new.js.depth = old.js.depth;
        new.js.timers.entered = old.js.timers.entered;
    }
    vm.parked[from as usize].host = Some(host);
}

/// Does something in another realm.
pub(crate) fn within<R>(vm: &mut Vm, realm: u32, f: impl FnOnce(&mut Vm) -> R) -> R {
    vm.held.extend([vm.realm, realm]);
    let before = vm.switch(realm);
    let r = f(vm);
    vm.switch(before);
    vm.held.truncate(vm.held.len() - 2);
    r
}

/// The windows through which a retired realm can still be reached.
pub(super) fn probes(vm: &Vm, realm: u32, out: &mut Vec<ObjId>) {
    let f = &core_ref(vm).frames;
    out.extend(f.contexts.iter().filter(|c| c.realm == realm).filter_map(|c| c.proxy));
    out.extend(f.foreign.iter().filter(|(k, _)| f.contexts[(k.1 & !(PLACE | VIEW)) as usize].realm == realm).map(|(_, &o)| o));
}
/// Forgets the windows that were collected.
pub(super) fn swept(vm: &mut Vm, gone: &[u32]) {
    let free: HashSet<ObjId> = {
        let f = &core_ref(vm).frames;
        let all = f.contexts.iter().filter_map(|c| c.proxy).chain(f.foreign.values().copied());
        all.filter(|&o| matches!(vm.heap[o].kind, Kind::Free)).collect()
    };
    let f = frames(vm);
    f.foreign.retain(|k, o| !free.contains(o) && !gone.contains(&k.0));
    for c in &mut f.contexts {
        c.proxy = c.proxy.filter(|p| !free.contains(p));
        if gone.contains(&c.realm) {
            c.realm = 0;
        }
    }
}

fn frames(vm: &mut Vm) -> &mut Frames {
    &mut core(vm).frames
}
/// Whether the document of the current realm is one that is shown: it has not
/// been left, and neither have those around it.
pub(super) fn is_active(vm: &mut Vm) -> bool {
    let realm = vm.realm;
    is_active_in(vm, realm)
}
/// The same for the document with a node, or the current realm without one.
pub(super) fn is_active_for(vm: &mut Vm, n: Option<NodeId>) -> bool {
    let realm = n.and_then(|n| realm_of_node(vm, n)).unwrap_or(vm.realm);
    is_active_in(vm, realm)
}
pub(super) fn is_active_in(vm: &mut Vm, realm: u32) -> bool {
    let l = &frames(vm).contexts;
    if l.is_empty() {
        return true;
    }
    let Some(mut i) = l.iter().position(|c| c.realm == realm && c.open) else { return false };
    loop {
        let up = l[i].parent as usize;
        if up == i {
            return true;
        }
        if !l[up].open {
            return false;
        }
        i = up;
    }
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
        c::WINDOW => Some(realm_of_context(vm, h.id as u32)).filter(|&r| is_same_origin(vm, r)),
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

fn element_name(core: &Core, n: NodeId) -> &'static str {
    ["frame", "object", "embed"].into_iter().find(|t| core.doc.is_html(n, t)).unwrap_or("iframe")
}
/// The realm of the document around a frame.
fn c_parent(vm: &Vm, ctx: u32) -> u32 {
    realm_of_context(vm, core_ref(vm).frames.contexts[ctx as usize].parent)
}
/// Takes away the document that an element has.
pub(super) fn shut(vm: &mut Vm, n: NodeId) {
    if let Some(&ctx) = frames(vm).of_element.get(&n) {
        close(vm, ctx);
        count_children(vm);
    }
}
/// Whether an element has a document of its own in it.
pub(crate) fn is_container(core: &Core, n: NodeId) -> bool {
    core.doc.is_html(n, "iframe") || core.doc.is_html(n, "frame") || core.is_holder(n) && core.doc.element(n).is_some_and(|e| e.state.framed)
}

/// An `<iframe>` was inserted, or its address has changed.
pub(super) fn arrived(vm: &mut Vm, n: NodeId) {
    let core_ = core(vm);
    if !core_.in_page(n) || !is_container(core_, n) {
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
    let srcdoc = e.filter(|e| e.name == "iframe").and_then(|e| e.attr("srcdoc")).map(str::to_string);
    let src = e.and_then(|e| e.attr(if e.name == "object" { "data" } else { "src" })).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let url = src.and_then(|s| core_.resolve(&s).ok());
    let policy = core_.policy_of(n).unwrap_or(core_.referral());
    let lazy = core_.is_lazy(n);
    // It has been told where to go before, when things may have been different.
    let put_off = core_.frames.contexts[ctx as usize].put_off.take().filter(|_| core_.waking == Some(n));
    let (url, policy) = put_off.map_or((url, policy), |(u, p)| (Some(u), p));
    let blank = |u: &Url| u.scheme == "about" && u.to_string().starts_with("about:blank");
    if (srcdoc.is_some() || url.as_ref().is_some_and(|u| !blank(u))) && core_.defers(n) {
        frames(vm).contexts[ctx as usize].put_off = url.map(|u| (u, policy));
        return;
    }
    frames(vm).contexts[ctx as usize].aside = lazy;
    if let Some(html) = srcdoc {
        if let Ok(url) = Url::parse("about:srcdoc") {
            if known.is_some() && !hears(vm, ctx, &url) {
                return;
            }
            let how = manner(vm, ctx, &url, false);
            // Not before the current script is over.
            let env = core(vm).env.clone();
            let id = env.new_load();
            let c = &mut frames(vm).contexts[ctx as usize];
            (c.loaded, c.loading, c.how) = (false, Some(id), how);
            c.text = Some((html, known.is_some()));
            env.fetcher.answer(Reply { load: id, kind: Load::Document, result: Err(String::new().into()) });
        }
        return;
    }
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
                around = outside(vm, c);
            }
            if u.scheme == "javascript" {
                let Some(u) = window::vet(vm, u, Some(n)) else { return fire_load(vm, n) };
                if frames(vm).of_element.get(&n) != Some(&ctx) {
                    return;
                }
                // Not before the current script is over.
                core(vm).tasks.push_back(Task::Run(n, u, known.is_none()));
                return;
            }
            if known.is_some() && move_within(vm, ctx, &u) {
                return;
            }
            if known.is_some() && !hears(vm, ctx, &u) {
                return;
            }
            let core_ = core(vm);
            let (referrer, initiator) = (Some(core_.source_url()), core_.initiator());
            let how = manner(vm, ctx, &u, false);
            let name = element_name(core(vm), n);
            frames(vm).contexts[ctx as usize].heir = None;
            frames(vm).contexts[ctx as usize].held = true;
            frames(vm).contexts[ctx as usize].timed = matches!(u.scheme.as_str(), "http" | "https").then(|| (u.clone(), name, std::time::Instant::now()));
            load(vm, ctx, u, Request { referrer, initiator, policy, ..Default::default() }, how);
        }
        _ if known.is_some() => {
            if let Some(u) = url.or(Url::parse("about:blank").ok()) {
                if move_within(vm, ctx, &u) {
                    return;
                }
                let how = manner(vm, ctx, &u, false);
                frames(vm).contexts[ctx as usize].heir = None;
                load(vm, ctx, u, Request::default(), how);
            }
        }
        _ => fire_load(vm, n),
    }
}
/// An element with `loading=lazy` has come near the viewport, or is not lazy
/// any more. Tells whether it has waited for that.
pub(super) fn wake(vm: &mut Vm, n: NodeId) -> bool {
    if !core(vm).doc.element(n).is_some_and(|e| e.state.deferred) {
        return false;
    }
    let realm = realm_of_node(vm, n).unwrap_or(vm.realm);
    within(vm, realm, |vm| {
        let core_ = core(vm);
        core_.waking = Some(n);
        if let Some(e) = core_.doc.element_mut(n) {
            e.state.deferred = false;
        }
        if core_.doc.is_html(n, "img") {
            core_.wake_image(n);
        } else if is_container(core_, n) {
            arrived(vm, n);
        } else {
            core_.request_poster(n);
        }
        core(vm).waking = None;
    });
    true
}
/// Follows a new address of a frame that only differs in the fragment.
fn move_within(vm: &mut Vm, ctx: u32, url: &Url) -> bool {
    let realm = realm_of_context(vm, ctx);
    let near = |c: &Core| c.url.without_fragment() == url.without_fragment();
    if url.fragment.is_none() || frames(vm).contexts[ctx as usize].loading.is_some() || !core_of(vm, realm).is_some_and(near) {
        return false;
    }
    let heir = Heir::of(core(vm));
    frames(vm).reason = Reason::default();
    enter_context(vm, ctx, |vm| {
        frames(vm).sender = Some(heir);
        begin_navigation(vm, url.clone(), Request::default(), None);
        frames(vm).sender = None;
    });
    // Others must not learn that it was the same page.
    let c = &frames(vm).contexts[ctx as usize];
    let (realm, element) = (c.realm, c.element);
    if !is_same_origin(vm, realm) {
        core(vm).tasks.push_back(Task::Event { target: element, kind: "load", bubbles: false });
    }
    true
}
/// Tells the document in a frame that its element brings another one.
fn hears(vm: &mut Vm, ctx: u32, url: &Url) -> bool {
    if frames(vm).contexts[ctx as usize].fresh {
        return true;
    }
    let kind = if manner(vm, ctx, url, false) == How::Replace { "replace" } else { "push" };
    frames(vm).reason = Reason::default();
    enter_context(vm, ctx, |vm| announce(vm, kind, url, false)) && frames(vm).contexts[ctx as usize].open
}
/// Runs the code in the address of a frame. `first` is for the first address
/// that it has, where a `load` event comes even without a new document.
pub(super) fn run_address(vm: &mut Vm, n: NodeId, url: &Url, first: bool) {
    let Some(&ctx) = frames(vm).of_element.get(&n) else { return };
    let r = realm_of_context(vm, ctx);
    if !is_same_origin(vm, r) {
        return core(vm).log("error", "Blocked a frame from running code in a cross-origin frame.");
    }
    let shown = within(vm, r, |vm| window::run_url(vm, url));
    if first && !shown && frames(vm).of_element.get(&n) == Some(&ctx) {
        fire_load(vm, n);
    }
}
fn fire_load(vm: &mut Vm, n: NodeId) {
    fire_simple(vm, Target::Node(n), "load", false, false);
}

impl Context {
    fn new(realm: u32, proxy: Option<ObjId>, name: String) -> Context {
        Context {
            timed: None, held: false,
            element: None, parent: 0, opener: None, group: 0, sandbox: None, source: None, heir: None, how: How::Replace, policy: None, fresh: true, closing: false, place: [0.0; 2], popup: false, floats: false, left: 0,
            realm, proxy, seen: false, name, open: true, loading: None, loaded: true, aside: false, put_off: None, text: None, fitted: true, fit: None, came: None, before: None, note: None, asked: false, free: true, back_to: None,
        }
    }
}
/// Makes the context of the page itself, before there are others.
fn begin(vm: &mut Vm) {
    let core = core(vm);
    if core.frames.is_empty() {
        let page = core.doc.page;
        core.frames.contexts.push(Context { loaded: false, fresh: false, ..Context::new(0, None, core.name.clone()) });
        core.frames.of_realm.push(0);
        core.frames.of_document.insert(page, 0);
        core.frames.keyed.insert((0, core.origin.clone()), core.rules.keyed);
    }
}
/// The context around another one.
fn outside(vm: &Vm, ctx: u32) -> Option<u32> {
    core_ref(vm).frames.contexts.get(ctx as usize).filter(|c| c.element.is_some()).map(|c| c.parent)
}
/// The `<iframe>` that shows the document of a realm, and the realm that has it.
pub(super) fn frame_around(vm: &Vm, realm: u32) -> Option<(NodeId, u32)> {
    let f = &core_ref(vm).frames;
    let c = f.contexts.get(*f.of_realm.get(realm as usize)? as usize)?;
    Some((c.element?, f.contexts.get(c.parent as usize)?.realm))
}
/// A number that changes with the looks of any of the documents.
pub(super) fn generations(vm: &Vm) -> u64 {
    if core_ref(vm).frames.is_empty() {
        return core_ref(vm).generation;
    }
    core_ref(vm).frames.contexts.iter().enumerate().filter(|(_, c)| c.open).filter_map(|(c, x)| Some((core_of(vm, x.realm)?.generation).wrapping_add(c as u64 + 1))).fold(0, u64::wrapping_add)
}
/// The window that a context is in.
fn top_of(vm: &Vm, mut ctx: u32) -> u32 {
    while let Some(c) = outside(vm, ctx) {
        ctx = c;
    }
    ctx
}
/// The window that the browser currently deals with.
pub(crate) fn top(vm: &Vm) -> u32 {
    core_ref(vm).frames.top
}

/// Opens a window with an empty document.
fn open_window(vm: &mut Vm, opened: bool, name: String, size: Option<(f32, f32)>, sandbox: Option<String>) -> Option<u32> {
    begin(vm);
    let me = here(vm);
    let (realm, viewport) = (vm.realm, core_of(vm, realm_of_context(vm, 0))?.viewport());
    let f = frames(vm);
    if f.contexts.iter().filter(|c| c.open).count() > 300 {
        return None;
    }
    let ctx = f.contexts.len() as u32;
    let proxy = vm.new_with(None, Kind::Host(HostObject { class: c::WINDOW, id: ctx as u64, data: None }));
    vm.heap[proxy].closed |= rustium_js::heap::LOCKED;
    let f = frames(vm);
    let (group, opener) = if opened { (f.contexts[me as usize].group, Some(me)) } else { (ctx, None) };
    f.contexts.push(Context { parent: ctx, opener, group, sandbox, ..Context::new(realm, Some(proxy), name) });
    let url = Url::parse("about:blank").ok()?;
    show(vm, ctx, None, &url, &Markup::html(""), true);
    finish(vm, ctx);
    let r = realm_of_context(vm, ctx);
    within(vm, r, |vm| {
        let core = core(vm);
        let (width, height) = size.unwrap_or((viewport.width, viewport.height));
        core.set_viewport(Viewport { width, height, screen: viewport.device(), ..viewport });
        if !opened {
            core.origin = core.env.opaque_origin();
        }
    });
    within(vm, 0, |vm| core(vm).actions.push(Action::Popup(ctx)));
    frames(vm).contexts[ctx as usize].left = frames(vm).focus;
    move_focus(vm, ctx);
    Some(ctx)
}
/// The size of a floating window: neither too small nor all of the screen.
fn float_size(vm: &Vm, (w, h): (f32, f32)) -> (f32, f32) {
    let screen = core_ref(vm).viewport().device();
    (w.min((screen.0 * 0.8).floor()).max(240.0), h.min((screen.1 * 0.8).floor()).max(52.0))
}
/// The window that floats above others for one.
fn float_of(vm: &Vm, ctx: u32) -> Option<u32> {
    core_ref(vm).frames.contexts.iter().position(|c| c.open && c.floats && c.opener == Some(ctx)).map(|c| c as u32)
}
/// `floatWindow(width, height, fresh, quirks)`: opens a window with an empty
/// document that floats above the others, in place of the one before.
fn float_window(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    begin(vm);
    let me = here(vm);
    if let Some(old) = float_of(vm, me) {
        close(vm, old);
        frames(vm).sessions.remove(&old);
    }
    let (w, h) = (number(vm, args, 0)? as f32, number(vm, args, 1)? as f32);
    let (fresh, quirks) = (vm.truthy(arg(args, 2)), vm.truthy(arg(args, 3)));
    let last = frames(vm).float_size.filter(|_| !fresh);
    let wanted = if w > 0.0 { (w, h) } else { (400.0, 300.0) };
    let size = float_size(vm, last.unwrap_or(wanted));
    let Some(ctx) = open_window(vm, true, String::new(), Some(size), None) else { return Ok(Value::Null) };
    let c = &mut frames(vm).contexts[ctx as usize];
    (c.floats, c.popup) = (true, true);
    frames(vm).float_size = Some(size);
    enter_context(vm, ctx, |vm| {
        let core = core(vm);
        if !quirks {
            core.doc.quirks = QuirksMode::NoQuirks;
        }
        let v = core.viewport();
        core.set_viewport(Viewport { floats: true, ..v });
    });
    Ok(window_for(vm, ctx))
}
/// Gives this floating window another size.
fn resize_float(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let size = (number(vm, args, 0)? as f32, number(vm, args, 1)? as f32);
    let (width, height) = float_size(vm, size);
    frames(vm).float_size = Some((width, height));
    let core = core(vm);
    let v = core.viewport();
    if (v.width, v.height) != (width, height) {
        core.set_viewport(Viewport { width, height, ..v });
        core.tasks.push_back(Task::Event { target: None, kind: "resize", bubbles: false });
    }
    Ok(Value::Undefined)
}
/// Shows an address in a new window that nobody has a handle for.
pub(crate) fn open_alone(vm: &mut Vm, url: Url) {
    if let Some(ctx) = open_window(vm, false, String::new(), None, None) {
        load(vm, ctx, url, Request::default(), How::Replace);
    }
}
/// The restrictions of the sandboxes around the current document. `None` if
/// it may not open windows at all.
fn may_open(vm: &mut Vm) -> Option<Option<String>> {
    if js(vm).scripts.leaving || frames(vm).leaving > 0 {
        return None;
    }
    let rules = &core_ref(vm).rules;
    if !rules.permits("allow-popups") {
        return None;
    }
    Some(rules.sandbox.clone().filter(|_| !rules.permits("allow-popups-to-escape-sandbox")))
}
/// `open(url, name, flags, width, height)`. The flags are 1 for `noopener` and
/// 2 for `noreferrer`.
fn open(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let url = match arg(args, 0) {
        Value::Null => None,
        v => Url::parse(&vm.to_text(v)?).ok(),
    };
    let mut name = text(vm, args, 1)?;
    if name.is_empty() || name.eq_ignore_ascii_case("_blank") {
        name = "_blank".into();
    }
    let flags = vm.to_uint32(arg(args, 2))?;
    let size = match (arg(args, 3), arg(args, 4)) {
        (Value::Num(w), Value::Num(h)) => Some((w as f32, h as f32)),
        _ => None,
    };
    let alone = flags & 1 != 0 || core(vm).is_alone() || is_apart(vm);
    if let Some(ctx) = find(vm, &name) {
        let me = here(vm);
        if let Some(url) = url {
            if core(vm).frames.is_empty() {
                window::go_with(vm, url, None);
            } else {
                navigate(vm, ctx, url, Request::default());
            }
        }
        if alone && !name.starts_with('_') {
            return Ok(Value::Null);
        }
        if let Some(c) = frames(vm).contexts.get_mut(ctx as usize).filter(|_| ctx != me && ctx != 0) {
            c.opener = Some(me);
        }
        return Ok(window_for(vm, ctx));
    }
    let Some(sandbox) = may_open(vm) else { return Ok(Value::Null) };
    if !allowed(vm) || url.as_ref().is_some_and(|u| u.scheme != "javascript" && !core(vm).may_load(u)) {
        return Ok(Value::Null);
    }
    if alone && !core(vm).env.popups.get() {
        if let Some(u) = url.or(Url::parse("about:blank").ok()).filter(|u| u.scheme != "javascript") {
            core(vm).actions.push(Action::OpenTab(u));
        }
        return Ok(Value::Null);
    }
    let name = if name == "_blank" || is_apart(vm) { String::new() } else { name };
    let free = core(vm).activation.is_some();
    let Some(ctx) = open_window(vm, !alone, name, size, sandbox) else { return Ok(Value::Null) };
    let place = [arg(args, 5), arg(args, 6)].map(|v| if let Value::Num(n) = v { n } else { 0.0 });
    let c = &mut frames(vm).contexts[ctx as usize];
    (c.free, c.place, c.popup) = (free, place, flags & 4 != 0);
    if let Some(url) = url {
        let core_ = core(vm);
        let policy = if flags & 2 == 0 { core_.referral() } else { ReferrerPolicy::NoReferrer };
        let (referrer, initiator) = (Some(core_.source_url()), core_.initiator());
        first(vm, ctx, url, Request { referrer, initiator, policy, ..Default::default() });
    }
    if alone {
        return Ok(Value::Null);
    }
    Ok(window_for(vm, ctx))
}
/// Whether this is a frame of another origin in a page that keeps its windows
/// to its own.
fn is_apart(vm: &Vm) -> bool {
    use crate::policy::Opening;
    let top = core_of(vm, realm_of_context(vm, top_of(vm, here(vm))));
    top.is_some_and(|t| matches!(t.rules.opening, Opening::Same | Opening::Isolated) && t.origin != core_ref(vm).origin)
}
/// Whether a window may open now, which uses up what the user has done.
fn allowed(vm: &mut Vm) -> bool {
    let now = std::time::Instant::now();
    let active = core(vm).activation.as_ref().and_then(|a| a.until).is_some_and(|t| t > now);
    frames(vm).by_user = active;
    if active {
        use_activation(vm);
    }
    active || core(vm).env.popups.get()
}
/// Sends a new window to its address.
fn first(vm: &mut Vm, ctx: u32, url: Url, request: Request) {
    let from = vm.realm;
    if url.scheme == "javascript" {
        if let Some(url) = window::vet(vm, url, None) {
            enter_context(vm, ctx, |vm| window::run_url(vm, &url));
        }
    } else if url.to_string() != "about:blank" {
        frames(vm).reason = Reason::default();
        let heir = Heir::of(core(vm));
        let c = &mut frames(vm).contexts[ctx as usize];
        (c.source, c.heir) = (Some(from), Some(heir));
        load(vm, ctx, url, request, How::Replace);
        frames(vm).by_user = false;
    }
}

// ---- history -----------------------------------------------------------

/// The history that the current document is in.
fn session(vm: &mut Vm) -> (u32, &mut Session) {
    let top = top_of(vm, here(vm));
    let s = frames(vm).sessions.entry(top).or_default();
    if s.steps.is_empty() {
        s.steps.push(Vec::new());
    }
    (top, s)
}
/// The number of the entry that a context is at. If it has none yet, it gets
/// the given one.
fn entry_of(s: &mut Session, ctx: u32, first: impl FnOnce() -> Entry) -> usize {
    let known = |step: &Vec<(u32, usize)>| step.iter().find(|e| e.0 == ctx).map(|e| e.1);
    if let Some(e) = known(&s.steps[s.at]) {
        return e;
    }
    s.entries.push(first());
    let e = s.entries.len() - 1;
    for step in s.steps.iter_mut().filter(|s| known(s).is_none()) {
        step.push((ctx, e));
    }
    e
}
/// A context, whose realm this is, went from one entry to another.
fn record(vm: &mut Vm, ctx: u32, old: Entry, new: Entry, replace: bool) {
    let page = core_of(vm, 0).map(|c| c.url.clone());
    // Entries of others that come later go as well.
    let (top, s) = session(vm);
    let mut others = Vec::new();
    if !replace && s.at + 1 < s.steps.len() {
        others = open_realms(vm).into_iter().filter(|&(c, _)| c != ctx && top_of(vm, c) == top).collect();
    }
    for &(_, r) in &others {
        within(vm, r, |vm| told(vm, "pruning", &[]));
    }
    record_in(vm, ctx, old, new, replace, page);
    for (_, r) in others {
        within(vm, r, |vm| told(vm, "pruned", &[]));
    }
}
fn record_in(vm: &mut Vm, ctx: u32, old: Entry, mut new: Entry, replace: bool, page: Option<Url>) {
    let (top, s) = session(vm);
    let at = entry_of(s, ctx, || old);
    if replace {
        if s.entries[at].origin == new.origin {
            new.key = s.entries[at].key;
        }
        s.entries[at] = new;
    } else {
        s.entries.push(new);
        s.steps.truncate(s.at + 1);
        let mut step = s.steps[s.at].clone();
        if let Some(e) = step.iter_mut().find(|e| e.0 == ctx) {
            e.1 = s.entries.len() - 1;
        }
        s.steps.push(step);
        s.at += 1;
    }
    let state = s.at as u32;
    if let Some(url) = page.filter(|_| top == 0 && (ctx == 0 || !replace)) {
        within(vm, 0, |vm| core(vm).actions.push(Action::SetUrl { url, replace, state }));
    }
}
/// The current document has changed its address, which was the first one.
pub(super) fn moved(vm: &mut Vm, old: Url, replace: bool, state: u32, data: Option<Vec<Item>>) {
    if !is_shown(vm) {
        return;
    }
    let ctx = here(vm);
    let (realm, url, origin) = (vm.realm, core(vm).url.clone(), core(vm).origin.clone());
    let replace = replace || ctx != 0 && frames(vm).contexts[ctx as usize].fresh;
    let new = Entry { state, data, ..Entry::new(url, realm, origin.clone()) };
    record(vm, ctx, Entry::new(old, realm, origin), new, replace);
}
/// The entry that the current document is at.
fn current_entry(vm: &mut Vm) -> &mut Entry {
    let (ctx, realm) = (here(vm), vm.realm);
    let (url, origin) = (core(vm).url.clone(), core(vm).origin.clone());
    let (_, s) = session(vm);
    let e = entry_of(s, ctx, || Entry::new(url, realm, origin));
    &mut s.entries[e]
}
/// Notes how far the document is scrolled, before it goes to another entry.
pub(super) fn keep_scroll(vm: &mut Vm) {
    if is_shown(vm) {
        let core = core(vm);
        let at = Some(core.scroll.page).filter(|_| !core.keeps_scroll);
        current_entry(vm).scroll = at;
    }
}
/// Where the document was scrolled when it was at this entry.
pub(super) fn known_scroll(vm: &mut Vm) -> Option<(f32, f32)> {
    is_shown(vm).then(|| current_entry(vm).scroll).flatten()
}
/// Goes to an address in the current window. `replace` is `None` to go by the
/// circumstances.
pub(super) fn begin_navigation(vm: &mut Vm, url: Url, mut request: Request, replace: Option<bool>) {
    let ctx = here(vm);
    // It cannot choose another way while it is asked whether it may go.
    if frames(vm).asked.contains(&ctx) {
        frames(vm).reason = Reason::default();
        return;
    }
    let fresh = frames(vm).contexts.get(ctx as usize).is_some_and(|c| c.fresh && ctx != 0);
    let core_ = core(vm);
    let near = core_.frames.sender.as_ref().is_none_or(|s| s.origin == core_.origin);
    let early = request.method != "POST" && core_.url.to_string() == url.to_string() && near;
    let replace = fresh || std::mem::take(&mut core_.frames.reason.early) || replace.unwrap_or(early);
    let within_page = request.body.is_empty() && url.fragment.is_some() && core_.url.without_fragment() == url.without_fragment();
    if !within_page && !core_.may_load(&url) {
        frames(vm).reason = Reason::default();
        return core(vm).log("error", &format!("Not allowed to load local resource: {url}"));
    }
    let download = frames(vm).reason.download.clone();
    let go = announce(vm, if replace { "replace" } else { "push" }, &url, within_page) && is_shown(vm);
    if let Some(c) = frames(vm).contexts.get_mut(ctx as usize).filter(|_| !go || within_page) {
        c.note = None;
    }
    if !go {
        return;
    }
    if let Some(name) = download {
        told(vm, "stopped", &[]);
        return core(vm).actions.push(Action::Download { url, name });
    }
    if !within_page {
        core(vm).tasks.retain(|t| !matches!(t, Task::Code(_)));
        unplan(vm, ctx);
        if !about_to_leave(vm, ctx) {
            told(vm, "stopped", &[]);
            return;
        }
        if !is_shown(vm) {
            return;
        }
        if let Some(c) = frames(vm).contexts.get_mut(ctx as usize) {
            c.asked = true;
        }
    }
    if within_page {
        keep_scroll(vm);
        let old = core(vm).url.clone();
        let known = core_ref(vm).frames.sender.as_ref().is_none_or(|s| s.origin == core_ref(vm).origin);
        core(vm).navigate_within(&url, known);
        crate::pointed::reveal(vm);
        if let Some(n) = core(vm).target {
            let block = if core(vm).pointed_at.found.is_empty() { Align::Start } else { Align::Center };
            bubble(vm, n, block, Align::Nearest);
            // The focus goes there as well.
            let to = Some(n).filter(|&n| super::html::is_focusable(core_ref(vm), n));
            crate::interact::set_focus(vm, to);
            if !is_shown(vm) {
                return;
            }
        }
        let url = core(vm).url.clone();
        moved(vm, old.clone(), replace, 0, None);
        if !matches!(told(vm, "navigated", &[]), Value::Bool(true)) {
            super::event::fire_of(vm, Target::Window, c::POP_STATE_EVENT, "popstate", &[("state", Value::Null)]);
        }
        if old.to_string() != url.to_string() {
            window::hash_changed(vm, &old, &url);
        }
        return;
    }
    if request.referrer.is_none() {
        let by = vm.calling_realm().unwrap_or(vm.realm);
        within(vm, by, |vm| {
            let core = core(vm);
            (request.referrer, request.initiator, request.policy) = (Some(core.source_url()), core.initiator(), core.referral());
        });
    }
    // A script may set the `location` of another window.
    let by = vm.calling_realm().unwrap_or(vm.realm);
    let heir = frames(vm).sender.take().or_else(|| core_of(vm, by).map(Heir::of)).unwrap_or_else(|| Heir::of(core(vm)));
    if let Some(c) = frames(vm).contexts.get_mut(ctx as usize) {
        c.heir = Some(heir);
    }
    let actions = &mut core(vm).actions;
    // The latest one wins.
    actions.retain(|a| !matches!(a, Action::Navigate { .. } | Action::Reload));
    actions.push(Action::Navigate { url, request, replace });
}
/// Forgets the forms that were to go to a context a moment later, as it goes
/// somewhere else.
fn unplan(vm: &mut Vm, ctx: u32) {
    // A form does not keep others from going.
    if core(vm).frames.reason.entries.is_some() {
        return;
    }
    let tasks = std::mem::take(&mut core(vm).tasks);
    let stay = |t: &Task| !matches!(t, Task::Submit(s) if find(vm, &s.target) == Some(ctx));
    let left = tasks.into_iter().filter(stay).collect();
    core(vm).tasks = left;
}
/// Whether the document is not in a frame.
pub(crate) fn is_outermost(vm: &Vm) -> bool {
    outside(vm, here(vm)).is_none()
}
/// Whether the document is about to be replaced, so that it has no `load`.
pub(crate) fn departing(vm: &Vm) -> bool {
    let core = core_ref(vm);
    let c = core.frames.contexts.get(here(vm) as usize).filter(|c| c.element.is_some());
    c.is_some_and(|c| c.loading.is_some() || core.actions.iter().any(|a| matches!(a, Action::Navigate { .. })))
}
/// Loads the document again.
pub(super) fn reload(vm: &mut Vm) {
    let url = core(vm).url.clone();
    if announce(vm, "reload", &url, false) {
        core(vm).actions.push(Action::Reload);
    }
}
/// `stop(only)`: also in frames, unless `only` is set.
fn stop(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    if !is_shown(vm) {
        return Ok(Value::Undefined);
    }
    let ctx = here(vm);
    core(vm).actions.retain(|a| !matches!(a, Action::Navigate { .. } | Action::Reload));
    if let Some(c) = frames(vm).contexts.get_mut(ctx as usize).filter(|c| c.loading.is_some()) {
        c.loading = None;
        c.loaded = true;
        c.note = None;
    }
    if vm.truthy(arg(args, 0)) {
        return Ok(Value::Undefined);
    }
    core(vm).tasks.retain(|t| !matches!(t, Task::Code(_)));
    unplan(vm, ctx);
    if !js(vm).scripts.is_complete() {
        core(vm).parser = None;
        js(vm).scripts.finish();
        if let Some(c) = frames(vm).contexts.get_mut(ctx as usize) {
            c.loaded = true;
        }
        let page = core(vm).doc.page;
        fire_simple(vm, Target::Node(page), "readystatechange", false, false);
    }
    for c in children(vm, ctx) {
        let r = realm_of_context(vm, c);
        within(vm, r, |vm| {
            told(vm, "stopped", &[]);
            stop(vm, Value::Undefined, &[])
        })?;
    }
    Ok(Value::Undefined)
}
/// Whether the document is one that the Navigation API is there for.
fn has_entries(vm: &mut Vm) -> bool {
    is_shown(vm) && !core(vm).origin.starts_with("null") && !is_initial(vm)
}
/// The first document has got content of its own.
pub(super) fn settled(vm: &mut Vm) {
    let ctx = here(vm);
    if let Some(c) = frames(vm).contexts.get_mut(ctx as usize) {
        c.fresh = false;
    }
}
/// Whether this is the empty document that a window begins with.
fn is_initial(vm: &mut Vm) -> bool {
    let ctx = here(vm);
    frames(vm).contexts.get(ctx as usize).is_some_and(|c| ctx != 0 && c.fresh) && core(vm).url.without_fragment().to_string() == "about:blank"
}
/// The entries of the current context with the origin of its document that
/// follow each other, as their step and number, and which of them is current.
fn own_entries(vm: &mut Vm) -> (Vec<(usize, usize)>, usize) {
    current_entry(vm);
    let ctx = here(vm);
    let (_, s) = session(vm);
    let mut list: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    for (i, step) in s.steps.iter().enumerate() {
        let Some(e) = step.iter().find(|e| e.0 == ctx).map(|e| e.1) else { continue };
        if list.last().is_none_or(|l| l.1 != e) {
            list.push((i, e));
        }
        if i == s.at {
            at = list.len() - 1;
        }
    }
    let origin = &s.entries[list[at].1].origin;
    let other = |l: &(usize, usize)| s.entries[l.1].origin != *origin;
    let end = list[at..].iter().position(other).map_or(list.len(), |i| at + i);
    let start = list[..at].iter().rposition(other).map_or(0, |i| i + 1);
    (list[start..end].to_vec(), at - start)
}
fn entry_list(vm: &mut Vm, key: u64, id: u64, url: Option<&str>, same: bool) -> Value {
    let mark = vm.mark();
    let mut l = Vec::new();
    for s in [Some(uuid_of(key)), Some(uuid_of(id)), url.map(str::to_string)] {
        let s = s.map_or(Value::Null, |s| vm.new_str(s));
        vm.keep(s);
        l.push(s);
    }
    l.push(Value::Bool(same));
    let a = vm.new_array(l);
    vm.release(mark);
    Value::Obj(a)
}
/// `navEntries()`: the number of the current one, then all, each with key, ID,
/// address and whether it has this document; or null.
fn nav_entries(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
    if !has_entries(vm) {
        return Ok(Value::Null);
    }
    let (list, at) = own_entries(vm);
    let realm = vm.realm;
    let (_, s) = session(vm);
    let list: Vec<_> = list.iter().map(|l| &s.entries[l.1]).map(|e| (e.key, e.id, Some(e.url.to_string()).filter(|_| !e.quiet || e.realm == realm), e.realm == realm)).collect();
    let mut out = vec![Value::Num(at as f64)];
    for (key, id, url, same) in list {
        let v = entry_list(vm, key, id, url.as_deref(), same);
        vm.keep(v);
        out.push(v);
    }
    Ok(Value::Obj(vm.new_array(out)))
}
/// `navState(id, list)`: the state of an entry, or sets it.
fn nav_state(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let id = super::text(vm, args, 0)?;
    let new = match arg(args, 1) {
        Value::Undefined => None,
        l => Some(super::worker::to_items(vm, l)?),
    };
    let (_, s) = session(vm);
    let Some(e) = s.entries.iter_mut().find(|e| uuid_of(e.id) == id) else { return Ok(Value::Undefined) };
    if new.is_some() {
        e.note = new;
        return Ok(Value::Undefined);
    }
    Ok(match e.note.clone() {
        Some(l) => super::worker::from_items(vm, l),
        None => Value::Undefined,
    })
}
/// `navGo(id)`: asks to go to an entry.
fn nav_go(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let id = super::text(vm, args, 0)?;
    let (list, at) = own_entries(vm);
    let (_, s) = session(vm);
    let Some(i) = list.iter().position(|l| uuid_of(s.entries[l.1].id) == id) else { return Ok(Value::Bool(false)) };
    // The last step of an earlier entry is the nearest.
    let step = if i < at { list[i + 1].0 - 1 } else { list[i].0 };
    let n = step as i32 - s.at as i32;
    if n != 0 && !may_travel(vm, n) {
        let m = "The current window does not have permission to go to this entry.";
        return Err(dom_error(vm, "SecurityError", m));
    }
    if n != 0 {
        core(vm).actions.push(Action::Go(n));
    }
    Ok(Value::Bool(true))
}
/// `navCame()`: how the document came here, and the entry before it.
/// The kind of the navigation that brought the document, for its timing.
pub(super) fn kind(vm: &mut Vm) -> &'static str {
    let ctx = here(vm);
    match frames(vm).contexts.get(ctx as usize).and_then(|c| c.came.as_ref()).map(|c| c.0) {
        Some("reload") => "reload",
        Some("traverse") => "back_forward",
        _ => "navigate",
    }
}
fn nav_came(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
    let ctx = here(vm);
    let origin = core(vm).origin.clone();
    let Some((kind, (key, id, url, from))) = frames(vm).contexts.get(ctx as usize).and_then(|c| c.came.clone()) else { return Ok(Value::Null) };
    let kind = vm.new_str(kind);
    vm.keep(kind);
    let from = if from == origin { entry_list(vm, key, id, Some(&url), false) } else { Value::Null };
    vm.keep(from);
    Ok(Value::Obj(vm.new_array(vec![kind, from])))
}

/// Tells the Navigation API of the current document that it is about to go
/// somewhere. Returns whether it may.
pub(super) fn announce(vm: &mut Vm, kind: &str, url: &Url, same: bool) -> bool {
    let r = std::mem::take(&mut frames(vm).reason);
    if !is_shown(vm) || js(vm).asleep.is_some() {
        return true;
    }
    let mark = vm.mark();
    let mine = core(vm).doc.page;
    let source = r.source.filter(|&n| {
        let core = core_ref(vm);
        node::doc_of(core, n) == mine || realm_of_node(vm, n).is_some_and(|r| is_same_origin(vm, r))
    });
    let source = source.map(|n| super::event::retarget(core_ref(vm), n, None));
    let mut args = vec![vm.new_str(kind)];
    vm.keep(args[0]);
    args.push(vm.new_str(url.to_string()));
    vm.keep(args[1]);
    args.extend([Value::Bool(same), Value::Bool(r.user)]);
    let source = super::wrap_opt(vm, source);
    vm.keep(source);
    args.extend([source, r.entries.unwrap_or(Value::Undefined)]);
    let d = match r.download {
        Some(d) => vm.new_str(d),
        None => Value::Null,
    };
    vm.keep(d);
    args.push(d);
    let go = told(vm, "navigating", &args);
    vm.release(mark);
    matches!(go, Value::Num(1.0))
}
/// Calls a part of the Navigation API.
pub(crate) fn told(vm: &mut Vm, what: &'static str, args: &[Value]) -> Value {
    if js(vm).asleep.is_some() {
        // Without scripts nobody has asked for these.
        match what {
            "navigated" => return Value::Bool(false),
            "travelling" => return Value::Num(1.0),
            "attends" | "endFloat" | "stopped" | "pruning" | "pruned" | "travelEnded" | "swapping" | "pageLoaded" | "closeRequest" => return Value::Undefined,
            _ => {}
        }
    }
    hosted(vm, what, args).unwrap_or_else(|e| {
        report(vm, e);
        Value::Undefined
    })
}
fn history_length(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
    let before = frames(vm).before;
    let (top, s) = session(vm);
    let n = s.steps.len() as u32;
    Ok(Value::Num((n + if top == 0 { before } else { 0 }) as f64))
}
/// Goes a number of steps through the history of the current window.
pub(crate) fn travel_by(vm: &mut Vm, delta: i32) {
    let at = session(vm).1.at;
    if let Some(to) = at.checked_add_signed(delta as isize) {
        travel(vm, to);
    }
}
/// Whether the current document may do that. In a sandbox, it cannot change
/// what is around it.
pub(crate) fn may_travel(vm: &mut Vm, delta: i32) -> bool {
    let r = &core(vm).rules;
    if r.sandbox.is_none() || r.permits("allow-top-navigation") || core(vm).frames.is_empty() {
        return true;
    }
    let (me, (_, s)) = (here(vm), session(vm));
    let Some(to) = s.at.checked_add_signed(delta as isize).and_then(|to| s.steps.get(to)) else { return true };
    let moved: Vec<u32> = to.iter().filter(|e| s.steps[s.at].iter().any(|o| o.0 == e.0 && o.1 != e.1)).map(|e| e.0).collect();
    moved.into_iter().all(|c| std::iter::successors(Some(c), |&c| outside(vm, c)).any(|c| c == me))
}
/// Goes to a step in the history of the window of the current document.
pub(crate) fn travel(vm: &mut Vm, to: usize) {
    let (_, s) = session(vm);
    if to == s.at || to >= s.steps.len() {
        return;
    }
    let from = s.at;
    let mut todo = Vec::new();
    for &(ctx, e) in &s.steps[to] {
        if s.steps[from].iter().any(|o| o.0 == ctx && o.1 != e) {
            let e = &s.entries[e];
            todo.push((ctx, e.url.clone(), e.realm, (e.state, e.data.clone()), uuid_of(e.id), e.scroll));
        }
    }
    let gone = |vm: &mut Vm, ctx: u32| frames(vm).contexts.get(ctx as usize).is_some_and(|c| !c.open);
    // The documents hear of it first. That of the window can forbid it.
    let mut taken = HashSet::default();
    todo.sort_by_key(|t| t.0);
    for (ctx, url, realm, _, id, _) in &todo {
        if gone(vm, *ctx) {
            continue;
        }
        let now = realm_of_context(vm, *ctx);
        if now != *realm && frames(vm).contexts.get(*ctx as usize).is_some_and(|c| !c.fresh) {
            if !about_to_leave(vm, *ctx) {
                return;
            }
            if gone(vm, *ctx) {
                continue;
            }
            frames(vm).contexts[*ctx as usize].asked = true;
        }
        let answer = within(vm, now, |vm| {
            let mark = vm.mark();
            let a = [vm.new_str(id.clone()), vm.new_str(url.to_string())];
            a.iter().for_each(|&v| vm.keep(v));
            let top = outside(vm, *ctx).is_none();
            let v = told(vm, "travelling", &[a[0], a[1], Value::Bool(now == *realm), Value::Bool(top)]);
            vm.release(mark);
            v
        });
        checkpoint(vm);
        match answer {
            Value::Num(0.0) => {
                for (c, .., id, _) in todo.iter().filter(|t| t.0 != *ctx) {
                    if !gone(vm, *c) {
                        let r = realm_of_context(vm, *c);
                        let id = vm.new_str(id.clone());
                        within(vm, r, |vm| told(vm, "travelEnded", &[id]));
                    }
                }
                return checkpoint(vm);
            }
            Value::Num(2.0) => {
                taken.insert(*ctx);
            }
            _ => {}
        }
    }
    let mut left = HashMap::default();
    for t in &todo {
        if !gone(vm, t.0) {
            let r = realm_of_context(vm, t.0);
            within(vm, r, keep_scroll);
            left.insert(t.0, within(vm, r, |vm| current_entry(vm).names()));
        }
    }
    let (_, s) = session(vm);
    if s.at != from || to >= s.steps.len() {
        return;
    }
    s.at = to;
    for (ctx, url, realm, state, _, scroll) in todo {
        if gone(vm, ctx) {
            continue;
        }
        if realm_of_context(vm, ctx) == realm {
            let scroll = scroll.filter(|_| !taken.contains(&ctx));
            within(vm, realm, |vm| window::restore(vm, &url, state, scroll));
        } else {
            let before = left.remove(&ctx);
            let (_, s) = session(vm);
            let entry = s.steps[to].iter().find(|e| e.0 == ctx).map(|e| e.1);
            let heir = entry.and_then(|e| s.entries[e].heir.clone());
            frames(vm).contexts[ctx as usize].heir = heir;
            load(vm, ctx, url, Request::default(), How::Travel);
            let c = &mut frames(vm).contexts[ctx as usize];
            (c.back_to, c.before) = (scroll, before.map(|b| ("traverse", b)));
        }
    }
}
/// A document has come into a context that showed another one.
fn arrived_at(vm: &mut Vm, ctx: u32, old: (Url, u32), was_fresh: bool) {
    let realm = realm_of_context(vm, ctx);
    let Some(url) = core_of(vm, realm).map(|c| c.url.clone()) else { return };
    let c = &mut frames(vm).contexts[ctx as usize];
    let how = std::mem::replace(&mut c.how, How::Replace);
    let quiet = core_of(vm, old.1).is_some_and(|c| matches!(c.referral(), ReferrerPolicy::NoReferrer | ReferrerPolicy::Origin));
    within(vm, realm, |vm| {
        session(vm).1.entries.iter_mut().filter(|e| e.realm == old.1).for_each(|e| e.quiet = quiet);
        if frames(vm).contexts[ctx as usize].opener.is_none() && outside(vm, ctx).is_none() && core_of(vm, old.1).is_some_and(|o| o.origin != core_ref(vm).origin && !o.origin.starts_with("null")) {
            frames(vm).contexts[ctx as usize].name.clear();
        }
        if how != How::Travel {
            let before = core_of(vm, old.1).map(|c| c.origin.clone()).unwrap_or_default();
            let origin = core(vm).origin.clone();
            let note = frames(vm).contexts[ctx as usize].note.take();
            let (_, s) = session(vm);
            let e = entry_of(s, ctx, || Entry::new(old.0.clone(), old.1, before.clone()));
            let e = &s.entries[e];
            let came = e.names();
            let blank = came.2 == "about:blank" && was_fresh;
            frames(vm).contexts[ctx as usize].came = Some((if how == How::Replace { "replace" } else { "push" }, if blank { (0, 0, String::new(), String::new()) } else { came }));
            let heir = core(vm).frames.contexts[ctx as usize].heir.clone();
            let new = Entry { note, heir, ..Entry::new(url, realm, origin) };
            return record(vm, ctx, Entry::new(old.0, old.1, before), new, how == How::Replace);
        }
        let before = std::mem::take(&mut frames(vm).contexts[ctx as usize].before);
        frames(vm).contexts[ctx as usize].came = before;
        let origin = core(vm).origin.clone();
        let (_, s) = session(vm);
        let Some(e) = s.steps[s.at].iter().find(|e| e.0 == ctx).map(|e| e.1) else { return };
        let (gone, same) = (s.entries[e].realm, s.entries[e].origin == origin);
        // Other entries of the document come back with it.
        s.entries.iter_mut().filter(|e| e.realm == gone).for_each(|e| e.realm = realm);
        let e = &mut s.entries[e];
        if !same {
            // Nothing may leak to another site.
            *e = Entry::new(url, realm, origin);
        }
        let (data, state) = (e.data.clone(), e.state);
        if let Some(d) = data {
            let mark = vm.mark();
            let list = super::worker::from_items(vm, d);
            vm.keep(list);
            if let Err(e) = hosted(vm, "giveState", &[list, Value::Num(state as f64)]) {
                report(vm, e);
            }
            vm.release(mark);
        }
    });
}

/// Makes a context with an empty document for an element.
fn create(vm: &mut Vm, n: NodeId) -> Option<u32> {
    let name = core(vm).doc.attr(n, "name").unwrap_or("").to_string();
    begin(vm);
    let parent = here(vm);
    let mut depth = 0;
    let mut c = Some(parent);
    while let Some(i) = c {
        depth += 1;
        c = outside(vm, i);
    }
    let f = frames(vm);
    if depth > 13 || f.contexts.iter().filter(|c| c.open).count() > 300 {
        return None;
    }
    let ctx = f.contexts.len() as u32;
    let realm = f.contexts[parent as usize].realm;
    let proxy = vm.new_with(None, Kind::Host(HostObject { class: c::WINDOW, id: ctx as u64, data: None }));
    vm.heap[proxy].closed |= rustium_js::heap::LOCKED;
    let f = frames(vm);
    let group = f.contexts[parent as usize].group;
    let policy = core_ref(vm).policy_of(n);
    let f = frames(vm);
    f.contexts.push(Context { element: Some(n), policy, parent, group, fitted: false, ..Context::new(realm, Some(proxy), name) });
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
    let mark = vm.mark();
    show_new(vm, ctx, load, url, html, inherits);
    // What was made for a window may go with it.
    vm.release(mark);
}
/// Fires `pageswap` before another document takes the place of one.
/// Returns what the next one needs to show a view transition.
fn tell_swap(vm: &mut Vm, ctx: u32, url: &Url, known: bool) -> Option<crate::transition::Crossing> {
    let old = realm_of_context(vm, ctx);
    let c = &frames(vm).contexts[ctx as usize];
    let kind = match &c.before {
        Some(b) => b.0,
        None if c.how == How::Replace => "replace",
        None if c.how == How::Travel => "traverse",
        None => "push",
    };
    let crosses = known && kind != "reload";
    within(vm, old, |vm| {
        let types = core(vm).crossing().filter(|_| crosses && !js(vm).scripts.hidden && core(vm).layout.is_some());
        if types.is_none() && !super::is_listened(vm, "pageswap") {
            return None;
        }
        let (_, s) = session(vm);
        let there = s.steps[s.at].iter().find(|e| e.0 == ctx).map(|e| &s.entries[e.1]).filter(|_| kind == "traverse");
        let (key, id) = there.map_or_else(|| Entry::new(url.clone(), 0, String::new()), |e| Entry { key: e.key, id: e.id, ..Entry::new(url.clone(), 0, String::new()) }).ids();
        let kind = vm.new_str(kind);
        vm.keep(kind);
        let entry = if known { entry_list(vm, key, id, Some(&url.to_string()), false) } else { Value::Null };
        vm.keep(entry);
        let types = types.map_or(Value::Null, |t| super::window::strings(vm, t));
        vm.keep(types);
        let r = told(vm, "swapping", &[kind, entry, types]);
        checkpoint(vm);
        if r.is_nullish() { None } else { core(vm).cross() }
    })
}
fn show_new(vm: &mut Vm, ctx: u32, load: Option<LoadId>, url: &Url, html: &Markup, inherits: bool) {
    let c = &core_ref(vm).frames.contexts[ctx as usize];
    let (element, old, proxy, seen) = (c.element, c.realm, c.proxy, c.seen);
    let first = core_ref(vm).frames.of_realm.get(old as usize) != Some(&ctx);
    let sandbox = match element {
        Some(n) => core_ref(vm).doc.attr(n, "sandbox").map(str::to_ascii_lowercase),
        None => c.sandbox.clone(),
    };
    // The one whose origin it can have.
    let parent = match element {
        Some(_) => realm_of_context(vm, c.parent),
        None => c.source.filter(|&s| core_of(vm, s).is_some()).unwrap_or(old),
    };
    let mut rules = html.rules.clone();
    if element.is_some() {
        if let Some(o) = core_of(vm, parent) {
            rules.confine(o.rules.sandbox.as_deref());
        }
    }
    rules.confine(sandbox.as_deref());
    let sandbox = rules.sandbox.clone();
    let allows = |what: &str| sandbox.as_ref().is_none_or(|s| s.split_ascii_whitespace().any(|t| t == what));
    // The window of the first empty document goes on in the next one, if that
    // has the same origin.
    let origin = core_of(vm, old).map(|c| c.origin.clone()).unwrap_or_default();
    let heir = core_ref(vm).frames.contexts[ctx as usize].heir.clone().filter(|_| inherits && url.pathname() == "blank");
    let same = heir.as_ref().map_or(inherits || url.origin() == origin, |h| h.origin == origin);
    let alone = element.zip(core_of(vm, parent)).is_some_and(|(n, c)| c.ring_of(n, &core_ref(vm).doc).last().is_some_and(|t| t.contains('!')));
    let same = same && (first || core_of(vm, old).is_none_or(|c| c.is_alone() == alone));
    let goes_on = !first && core_ref(vm).frames.contexts[ctx as usize].fresh && same && allows("allow-same-origin");
    let mut kept = None;
    let asleep = core_of(vm, old).is_some_and(|c| c.js.asleep.is_some());
    if goes_on && !asleep {
        let global = global_of(vm, old);
        let navigation = within(vm, old, |vm| told(vm, "navigationObject", &[Value::Bool(false)]));
        let navigation = navigation.as_obj().and_then(|o| event::listeners_on(vm, o));
        kept = Some((within(vm, old, event::window_listeners), global, navigation));
    }
    let mut crossing = None;
    if goes_on {
        leave(vm, ctx, true);
    } else if !first {
        crossing = tell_swap(vm, ctx, url, same);
        leave(vm, ctx, false);
    }
    let document = core(vm).doc.create(NodeData::Document);
    let element = frames(vm).contexts[ctx as usize].element;
    let Some(outer) = core_of(vm, parent) else { return };
    // All nodes are with the current realm.
    let bars = element.and_then(|n| core_ref(vm).doc.attr(n, "scrolling").map(str::to_ascii_lowercase));
    let scripting = outer.scripting && allows("allow-scripts");
    let mut viewport = outer.viewport();
    if let Some(b) = core_of(vm, old).filter(|_| !first) {
        viewport = b.viewport();
    } else {
        viewport.screen = viewport.device();
        (viewport.width, viewport.height) = (300.0, 150.0);
    }
    let load = load.unwrap_or_else(|| outer.env.new_load());
    let mut new = Core::new(load, url, html, scripting, viewport, &outer.env.clone());
    let c = &core_ref(vm).frames.contexts[ctx as usize];
    let source = c.source.and_then(|s| core_of(vm, s));
    // Who may share memory depends on the window it is in.
    if element.is_some() {
        rules.isolated = outer.rules.isolated;
        rules.keyed |= rules.isolated;
    }
    let near = c.opener.is_none() || source.is_some_and(|s| s.origin == new.origin);
    new.pointed_at.scrolls = c.free && c.element.is_none() && near;
    new.view = (document, QuirksMode::NoQuirks);
    new.no_bars = matches!(bars.as_deref(), Some("no" | "off" | "noscroll"));
    // A window takes this from the page that opened it, if it is a part of
    // that of the same origin.
    let above = element.is_none().then(|| {
        let ctx = core_ref(vm).frames.of_realm.get(parent as usize).copied().unwrap_or(0);
        let top = core_of(vm, realm_of_context(vm, top_of(vm, ctx))).filter(|t| t.origin == outer.origin);
        top.map(|t| (t.rules.isolated, t.rules.opening)).unwrap_or_default()
    });
    if inherits {
        let heir = heir.unwrap_or_else(|| Heir::of(outer));
        new.base = heir.base.clone();
        new.fallback_base = Some(heir.base.clone());
        new.origin = heir.origin.clone();
        new.referrer = heir.address.to_string();
        new.creator = Some(heir.address.clone());
        new.domain = heir.domain.clone();
        rules.referrer = heir.rules.referrer;
        rules.keyed = heir.rules.keyed;
        (rules.isolated, rules.opening) = above.unwrap_or((heir.rules.isolated, heir.rules.opening));
        rules.embed_like(&heir.rules);
        rules.csp.splice(0..0, heir.rules.csp.iter().cloned());
    } else if matches!(url.scheme.as_str(), "blob" | "data") {
        rules.csp.splice(0..0, outer.rules.csp.iter().cloned());
        rules.embed_like(&outer.rules);
        if let Some(a) = above.filter(|_| url.scheme == "blob") {
            (rules.isolated, rules.opening) = a;
        }
    }
    rules.upgrade = (inherits || element.is_some()) && crate::policy::upgrades(&outer.rules);
    new.rules = rules;
    new.set_clock();
    if !allows("allow-same-origin") {
        new.origin = new.env.opaque_origin();
    }
    if let Some(n) = element {
        let c = &core_ref(vm).frames.contexts[ctx as usize];
        if let Some(outer) = core_of(vm, parent) {
            let around = outer.origin_text().to_string();
            let mut hidden = match c.policy {
                Some(ReferrerPolicy::NoReferrer) => true,
                Some(ReferrerPolicy::SameOrigin) => outer.origin != new.origin,
                _ => false,
            };
            let shown = |hidden: bool, o: &str| if hidden { "null".to_string() } else { o.to_string() };
            new.ancestors.push(shown(hidden, &around));
            new.around = outer.ring_of(n, &core_ref(vm).doc);
            new.nonce = outer.nonce;
            for o in &outer.ancestors {
                hidden &= *o == around;
                new.ancestors.push(shown(hidden, o));
            }
        }
    }
    if let (Some(n), Some(outer)) = (element, core_of(vm, parent)) {
        let own = outer.origin.clone();
        new.rules.insecure = !outer.is_secure();
        if new.rules.insecure {
            new.rules.embed_like(&Default::default());
        }
        let doc = &core_ref(vm).doc;
        // Where a page goes that has no address of its own is up to it.
        let given = doc.attr(n, "src").and_then(|s| outer.base.join(s.trim()).ok()).filter(|u| matches!(u.scheme.as_str(), "http" | "https"));
        let given = given.filter(|_| !new.origin.starts_with("null") && doc.attr(n, "srcdoc").is_none()).map(|u| u.origin());
        let frame = crate::features::Frame::new(doc.attr(n, "allow"), doc.attr(n, "allowfullscreen").is_some(), given);
        let inner = new.origin.clone();
        new.rules.features.enclose(&outer.rules.features, &own, &inner, &frame);
        new.rules.hints = outer.rules.hints.clone();
    }
    // What the user has done lasts within an origin, but not for long.
    let before = core_of(vm, old).filter(|c| !first && c.activation.is_some() && c.origin == new.origin);
    let source = c_source(vm, ctx).and_then(|s| core_of(vm, s)).is_none_or(|s| s.origin == new.origin);
    if before.is_some() && source {
        new.activation = Some(Activation { until: None });
    }
    if !inherits {
        let group = core_ref(vm).frames.contexts[ctx as usize].group;
        let wants = new.rules.keyed && Url::parse(&new.origin).is_ok_and(|u| rustium_net::is_trustworthy(&u));
        new.rules.keyed = *frames(vm).keyed.entry((group, new.origin.clone())).or_insert(wants);
    }
    let place = if element.is_some() { "nested" } else if core_ref(vm).frames.contexts[ctx as usize].opener.is_some() { "auxiliary" } else { "top-level" };
    let from = core_of(vm, parent).map(|c| c.load);
    let was = core_of(vm, old).map(|c| c.load);
    new.seat = crate::service::arrive(&new, "window", place, from, was);
    if let Some(c) = crossing {
        new.arrive(c);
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
            let key = vm.heap.key("globalThis");
            vm.put(vm.global, key, Value::Obj(p), W | C);
        }
        js(vm).asleep = Some(Vec::new());
        if seen || kept.is_some() || element.is_none() {
            super::ready(vm);
        }
        if let Some(n) = element {
            set_margins(vm, n);
        }
        if let Some((listeners, global, navigation)) = kept {
            if let Some(l) = listeners {
                event::give_listeners(vm, vm.global, l);
            }
            if let Some(l) = navigation {
                if let Value::Obj(o) = told(vm, "navigationObject", &[Value::Bool(true)]) {
                    event::give_listeners(vm, o, l);
                }
            }
            let known = vm.own_keys(vm.global).unwrap_or_default();
            let known: HashSet<PropKey> = known.into_iter().collect();
            for k in vm.own_keys(global).unwrap_or_default().into_iter().filter(|k| !known.contains(k)) {
                if let Ok(Some(p)) = vm.get_own(global, k) {
                    vm.put(vm.global, k, p.value, p.attrs);
                }
            }
        }
    });
}
fn c_source(vm: &Vm, ctx: u32) -> Option<u32> {
    core_ref(vm).frames.contexts[ctx as usize].source
}

/// Asks a document and those in it whether it may go, and the user if it had
/// rather not. Says whether it goes.
fn about_to_leave(vm: &mut Vm, ctx: u32) -> bool {
    let fine = tell_leaving(vm, ctx);
    fine || super::ask(vm, "leave", String::new(), String::new()).is_none_or(|a| a.is_some())
}
fn tell_leaving(vm: &mut Vm, ctx: u32) -> bool {
    let realm = realm_of_context(vm, ctx);
    frames(vm).leaving += 1;
    frames(vm).asked.push(ctx);
    // Pages that nobody has touched have no say.
    let mut fine = within(vm, realm, |vm| super::event::fire_of(vm, Target::Window, c::BEFORE_UNLOAD_EVENT, "beforeunload", &[]) || core(vm).activation.is_none());
    frames(vm).asked.pop();
    frames(vm).leaving -= 1;
    for c in children(vm, ctx) {
        fine &= tell_leaving(vm, c);
    }
    fine
}
/// Tells a document that it is about to go, and stops what it does.
fn leave(vm: &mut Vm, ctx: u32, quietly: bool) {
    frames(vm).leaving += 1;
    let realm = realm_of_context(vm, ctx);
    say_goodbye(vm, ctx, quietly);
    if realm != 0 {
        within(vm, realm, |vm| super::fade(vm, realm));
        vm.retire(realm);
    }
    frames(vm).leaving -= 1;
}
fn say_goodbye(vm: &mut Vm, ctx: u32, quietly: bool) {
    let realm = realm_of_context(vm, ctx);
    within(vm, realm, |vm| {
        told(vm, "endFloat", &[]);
        js(vm).scripts.leaving = true;
    });
    let mut inner: Vec<u32> = children(vm, ctx);
    inner.extend(float_of(vm, ctx));
    for c in inner {
        close(vm, c);
    }
    within(vm, realm, |vm| {
        if !quietly {
            super::event::fire_of(vm, Target::Window, c::PAGE_TRANSITION_EVENT, "pagehide", &[]);
            let page = core(vm).doc.page;
            js(vm).scripts.hidden = true;
            fire_simple(vm, Target::Node(page), "visibilitychange", true, false);
            let began = std::time::Instant::now();
            fire_simple(vm, Target::Window, "unload", false, false);
            core(vm).unloaded = Some((began, std::time::Instant::now()));
        }
        let core = core(vm);
        core.stop();
        core.seat = None;
        let page = core.doc.page;
        core.frames.of_document.remove(&page);
    });
}
/// Ends a context for good.
fn close(vm: &mut Vm, ctx: u32) {
    if !frames(vm).contexts[ctx as usize].open {
        return;
    }
    let realm = realm_of_context(vm, ctx);
    within(vm, realm, |vm| told(vm, "stopped", &[Value::Bool(true)]));
    if !frames(vm).contexts[ctx as usize].open {
        return;
    }
    leave(vm, ctx, false);
    let f = frames(vm);
    let c = &mut f.contexts[ctx as usize];
    (c.open, c.closing, c.loaded, c.loading) = (false, true, true, None);
    let n = c.element;
    n.map(|n| f.of_element.remove(&n));
    for at in [&mut f.over, &mut f.pressed] {
        if *at == ctx {
            *at = 0;
        }
    }
    let before = focus_after(f, ctx);
    // The focus goes back to the window before it, or to what is around it.
    if f.focus == ctx {
        move_focus(vm, before);
    }
}
/// What gets the focus when this context, which has it, goes.
fn focus_after(f: &Frames, ctx: u32) -> u32 {
    let c = &f.contexts[ctx as usize];
    let next = if c.element.is_some() { c.parent } else { c.left };
    if f.contexts[next as usize].open { next } else { 0 }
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

/// The frames directly in a document, in the order in which they came.
fn children(vm: &Vm, ctx: u32) -> Vec<u32> {
    let core = core_ref(vm);
    let f = &core.frames;
    let list = f.contexts.iter().enumerate().skip(1).filter(|(_, c)| c.open && c.parent == ctx && c.element.is_some());
    list.map(|(i, _)| i as u32).collect()
}
/// Those that the window shows: the ones outside of shadow trees.
fn known_children(vm: &Vm, ctx: u32) -> Vec<u32> {
    let core = core_ref(vm);
    let out = |c: &u32| {
        let element = core.frames.contexts[*c as usize].element;
        !core.doc.has_shadow || element.is_none_or(|n| core.doc.shadow(core.doc.root(n)).is_none())
    };
    children(vm, ctx).into_iter().filter(out).collect()
}
/// Gives the window a property for each frame: `window[0]` and so on.
fn count_children(vm: &mut Vm) {
    let n = known_children(vm, here(vm)).len() as u32;
    let global = vm.global;
    for i in 0..n {
        if vm.heap[global].elem(i).is_none() {
            let g = vm.new_native_with("", 0, |vm, _, _| {
                let Value::Num(i) = vm.captured(0) else { return Ok(Value::Undefined) };
                let c = known_children(vm, here(vm)).get(i as usize).copied();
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

/// Whether going to an address makes an entry in the history.
fn manner(vm: &Vm, ctx: u32, url: &Url, replace: bool) -> How {
    let c = &core_ref(vm).frames.contexts[ctx as usize];
    let me = &core_ref(vm).origin;
    let early = core_of(vm, c.realm).is_none_or(|c| !c.js.scripts.load_over || c.url.to_string() == url.to_string() && c.origin == *me);
    if replace || c.fresh || early { How::Replace } else { How::Push }
}
/// Requests a document for a context.
fn load(vm: &mut Vm, ctx: u32, mut url: Url, mut request: Request, how: How) {
    let mut permitted = true;
    if let Some(n) = frames(vm).contexts[ctx as usize].element {
        // Whatever the element was going to load is not wanted any more.
        if let Some(e) = core(vm).doc.element_mut(n) {
            e.state.deferred = false;
        }
        let policy = core(vm).policy_of(n);
        frames(vm).contexts[ctx as usize].policy = policy;
        // The document around it decides what may be in its frames.
        let parent = frames(vm).contexts[ctx as usize].parent;
        let parent = realm_of_context(vm, parent);
        within(vm, parent, |vm| {
            let core = core(vm);
            let using = if core.is_holder(n) { Use::Object } else { Use::Frame };
            request.place = core.place_within(n, &core.doc);
            super::device::hoped(vm, n);
            let core = super::core(vm);
            if url.scheme == "http" && crate::policy::upgrades(&core.rules) {
                url.scheme = "https".into();
            }
            permitted = url.scheme == "about" || core.may_use(using, &url, &url, &Asker::default());
            if request.guard.is_none() {
                request.guard = core.guard(using, &url, &Asker::default());
            }
        });
    }
    if frames(vm).by_user || core(vm).activation.as_ref().and_then(|a| a.until).is_some_and(|t| t > std::time::Instant::now()) {
        request.headers.push(("Sec-Fetch-User".into(), "?1".into()));
    }
    let c = &mut frames(vm).contexts[ctx as usize];
    if !std::mem::take(&mut c.asked) {
        if !about_to_leave(vm, ctx) {
            return;
        }
        if !frames(vm).contexts[ctx as usize].open {
            return;
        }
    }
    let core_ = core(vm);
    let id = core_.env.new_load();
    request.headers.push(("Accept".into(), "text/html,application/xhtml+xml,application/xml;q=0.9,image/jxl,image/avif,image/webp,image/apng,*/*;q=0.8".into()));
    let allowed = permitted && core_.may_load(&url);
    let element = core_.frames.contexts[ctx as usize].element;
    // What is in a frame without an origin of its own is no better off.
    let apart = core_.rules.sandbox.as_ref().is_some_and(|s| !s.split_ascii_whitespace().any(|t| t == "allow-same-origin"));
    let confined = element.is_some() && apart || element.and_then(|n| core_.doc.attr(n, "sandbox")).is_some_and(|s| !s.to_ascii_lowercase().split_ascii_whitespace().any(|t| t == "allow-same-origin"));
    let env = core_.env.clone();
    let c = &mut core_.frames.contexts[ctx as usize];
    (c.loading, c.loaded, c.how) = (Some(id), false, how);
    c.text = None;
    let kind = Load::Document;
    if allowed {
        if let Some(n) = core_.frames.contexts[ctx as usize].element {
            let dest = element_name(core_ref(vm), n);
            for (k, v) in [("Sec-Fetch-Dest", dest), ("Sec-Fetch-Mode", "navigate"), ("Upgrade-Insecure-Requests", "1")] {
                request.headers.push((k.into(), v.into()));
            }
        }
        if confined {
            crate::service::keep_apart(id);
        } else if how == How::Travel {
            crate::service::note_way(id, request.cache == CacheMode::NoCache);
        }
        env.fetcher.send(Send { load: id, kind, url, request, initiator: None });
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
        let realm = realm_of_context(vm, ctx);
        let old = core_of(vm, realm).map(|c| (c.url.clone(), realm));
        let from = match &reply.result {
            Ok(Payload::Response(r)) => r.referrer.clone(),
            _ => None,
        };
        let parent = frames(vm).contexts[ctx as usize].parent;
        let parent = realm_of_context(vm, parent);
        if let Some((html, replaces)) = frames(vm).contexts[ctx as usize].text.take() {
            let Ok(url) = Url::parse("about:srcdoc") else { return None };
            within(vm, parent, |vm| {
                show(vm, ctx, None, &url, &Markup::html(html), true);
                if let Some(old) = old.filter(|_| replaces && frames(vm).contexts[ctx as usize].open) {
                    let was_fresh = std::mem::replace(&mut frames(vm).contexts[ctx as usize].fresh, false);
                    arrived_at(vm, ctx, old, was_fresh);
                }
            });
            return None;
        }
        within(vm, parent, |vm| core(vm).tell_violations(None));
        let mut first = None;
        if let Some((url, initiator, start)) = frames(vm).contexts[ctx as usize].timed.take() {
            first = Some(url.clone());
            let rest = match &reply.result {
                Ok(Payload::Response(r)) => r.timing.clone().map(|t| (t, r.status, r.content_type().to_string())),
                _ => None,
            };
            let start = rest.as_ref().map_or(start, |r| r.0.start);
            let end = rest.as_ref().map_or_else(std::time::Instant::now, |r| r.0.end);
            let t = crate::fetcher::Timed { url, initiator, cors: false, blocking: false, start, end, rest };
            within(vm, parent, |vm| window::timed(vm, t));
        }
        // What it says about being embedded, which the page around it demands.
        if let Some(u) = first.as_ref().and_then(|u| {
            let plain = Request::default();
            match &reply.result {
                Ok(Payload::Response(r)) if r.headers.get(":unwelcome").is_some() => Some(crate::fetcher::Unwelcome { url: u.clone(), dest: String::new(), told: [true, false] }),
                Err(e) => crate::fetcher::Unwelcome::of(u, &plain, &Err(e.clone())),
                _ => None,
            }
        }) {
            let dest = frames(vm).contexts[ctx as usize].element.map_or("iframe", |n| element_name(core_ref(vm), n));
            within(vm, parent, |vm| window::unwelcome(vm, "corp", &u.url, dest, u.told));
        }
        document_came(vm, ctx, reply.load, reply.result, first);
        let c = &mut frames(vm).contexts[ctx as usize];
        if let Some(old) = old.filter(|_| c.open && c.realm != realm) {
            let was_fresh = std::mem::replace(&mut c.fresh, false);
            let back_to = c.back_to.take();
            let new = c.realm;
            within(vm, new, |vm| {
                let core = core(vm);
                if matches!(core.url.scheme.as_str(), "http" | "https") {
                    core.referrer = from.unwrap_or_default();
                }
            });
            within(vm, new, |vm| core(vm).back_to = back_to);
            let gone = core_of(vm, realm).map(|c| (c.unloaded, c.origin.clone()));
            within(vm, new, |vm| {
                let core = core(vm);
                core.unloaded = gone.filter(|g| g.1 == core.origin).and_then(|g| g.0);
            });
            arrived_at(vm, ctx, old, was_fresh);
        }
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

fn document_came(vm: &mut Vm, ctx: u32, load: LoadId, result: Result<Payload, String>, first: Option<Url>) {
    let framed = outside(vm, ctx).is_some();
    let (origin, charset) = {
        let parent = frames(vm).contexts[ctx as usize].parent;
        core_of(vm, realm_of_context(vm, parent)).filter(|_| framed).map_or((String::new(), "UTF-8"), |c| (c.origin.clone(), c.charset()))
    };
    let c = &mut frames(vm).contexts[ctx as usize];
    let holder = c.element.filter(|_| std::mem::take(&mut c.held));
    let outer = c_parent(vm, ctx);
    let holder = holder.filter(|&n| core_ref(vm).is_holder(n));
    if holder.is_some_and(|n| within(vm, outer, |vm| super::holders::came(vm, n, &result))) {
        return;
    }
    match result {
        Ok(Payload::Response(r)) => {
            let file = crate::page::attachment(&r);
            if matches!(r.status, 204 | 205) || file.is_some() {
                if let Some(name) = file {
                    core(vm).actions.push(Action::Save { url: r.url, name, body: r.body });
                }
                frames(vm).contexts[ctx as usize].loaded = true;
                return;
            }
            let around = (r.url.origin() == origin).then_some(charset);
            // A page that lets only willing data in wants the same of its frames.
            let plain = matches!(r.url.scheme.as_str(), "http" | "https");
            let rules = crate::policy::Rules::of(&r);
            let mut above = Vec::new();
            let mut next = outside(vm, ctx);
            while let Some(c) = next {
                let realm = realm_of_context(vm, c);
                above.push(core_of(vm, realm).filter(|c| !c.origin.starts_with("null")).and_then(|c| Url::parse(&c.origin).ok()));
                next = outside(vm, c);
            }
            let framing = r.headers.all("x-frame-options").unwrap_or_default().to_ascii_lowercase();
            let mut framing: Vec<&str> = framing.split(',').map(|v| v.trim_matches([' ', '\t'])).collect();
            framing.sort_unstable();
            framing.dedup();
            let own = r.url.origin();
            let denied = match framing[..] {
                ["deny"] => true,
                ["sameorigin"] => above.iter().any(|a| a.as_ref().is_none_or(|a| a.origin() != own)),
                ref l => l.len() > 1 && l.iter().any(|v| matches!(*v, "deny" | "sameorigin" | "allowall")),
            };
            let welcome = crate::policy::allows_ancestors(&rules.csp, &Default::default(), &r.url, &above);
            let denied = if crate::policy::names_ancestors(&rules.csp) { !welcome } else { denied };
            let mut unfit = false;
            let element = frames(vm).contexts[ctx as usize].element;
            let free = element.is_some_and(|n| core_of(vm, outer).is_some_and(|c| c.place_within(n, &core_ref(vm).doc).is_free()));
            let shut = crate::policy::names_ancestors(&rules.csp) && denied;
            if framed && plain && !shut && !free && rules.embed == rustium_net::Embed::Any {
                let demands = core_of(vm, outer).map(|c| [c.rules.watch, c.rules.embed].map(|e| e != rustium_net::Embed::Any)).unwrap_or_default();
                unfit = demands[1];
                let dest = frames(vm).contexts[ctx as usize].element.map_or("iframe", |n| element_name(core_ref(vm), n));
                let at = first.unwrap_or_else(|| r.url.clone());
                within(vm, outer, |vm| window::unwelcome(vm, "navigation", &at, dest, demands));
            }
            let denied = denied || unfit;
            if let Some(n) = holder.filter(|&n| denied && core_ref(vm).doc.is_html(n, "object")) {
                within(vm, outer, |vm| super::holders::fail(vm, n));
                return;
            }
            if denied && framed {
                let html = crate::page::message_page("This content is blocked", &format!("{} refused to connect.", r.url.host_str()));
                let mut html = Markup::html(html);
                // Nobody gets to see its origin.
                html.rules.confine(Some(""));
                return show(vm, ctx, Some(load), &r.url, &html, false);
            }
            let blank = r.url.scheme == "about";
            let mut ctx = ctx;
            if !framed && ctx != 0 && !blank {
                let from = core_of(vm, realm_of_context(vm, ctx)).map(|c| (c.rules.opening, c.origin.clone())).unwrap_or_default();
                let shut = rules.sandbox.as_ref().is_some_and(|s| !s.split_ascii_whitespace().any(|w| w == "allow-same-origin"));
                // Each step on the way counts.
                let hops = r.timing.as_ref().map(|t| t.hops.iter().zip(&t.openings).map(|((u, _), [a, b])| (crate::policy::Opening::read(u, a.as_deref(), b.as_deref()), u.origin())).collect::<Vec<_>>());
                let mut steps = hops.unwrap_or_default();
                steps.pop();
                let local = r.url.scheme == "blob";
                steps.push((if local { from.0 } else { rules.opening }, if shut { "null".into() } else { r.url.origin() }));
                let c = &frames(vm).contexts[ctx as usize];
                if c.sandbox.is_some() && steps.iter().any(|s| s.0 != crate::policy::Opening::Any) {
                    let html = crate::page::message_page("This page can't be reached", "It does not let itself be opened in a sandbox.");
                    let mut html = Markup::html(html);
                    html.rules.confine(Some(""));
                    let new = open_window(vm, false, String::new(), None, None);
                    if new.is_some() {
                        close(vm, ctx);
                    }
                    return show(vm, new.unwrap_or(ctx), Some(load), &r.url, &html, false);
                }
                let (mut last, mut parts) = (from, false);
                for to in steps {
                    parts |= crate::policy::Opening::parts((last.0, &last.1), (to.0, &to.1), c.fresh);
                    last = to;
                }
                if parts {
                    // It goes on in a window that nobody knows, and the one
                    // that they knew looks closed.
                    let (place, popup, how) = (c.place, c.popup, c.how);
                    if let Some(new) = open_window(vm, false, String::new(), None, None) {
                        close(vm, ctx);
                        let c = &mut frames(vm).contexts[new as usize];
                        (c.place, c.popup, c.how) = (place, popup, how);
                        ctx = new;
                    }
                }
            }
            let html = if blank { Markup::html("") } else { crate::page::to_markup(&r, around) };
            show(vm, ctx, Some(load), &r.url, &html, blank);
            let realm = realm_of_context(vm, ctx);
            within(vm, realm, |vm| core(vm).status = r.status);
            if blank {
                // It is there at once, but its `load` event comes as usual.
                finish(vm, ctx);
                frames(vm).contexts[ctx as usize].loaded = false;
                let r = realm_of_context(vm, ctx);
                within(vm, r, |vm| {
                    let core = core(vm);
                    // The empty page is never of the same origin as an address.
                    if let Some(c) = core.creator.as_ref().filter(|c| matches!(c.scheme.as_str(), "http" | "https")) {
                        core.referrer = if matches!(core.referral(), ReferrerPolicy::NoReferrer) { String::new() } else { format!("{}/", c.origin()) };
                    }
                    completed(vm, false)
                });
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
pub(crate) fn completed(vm: &mut Vm, at_once: bool) {
    if core(vm).frames.is_empty() {
        return;
    }
    let ctx = here(vm);
    let c = &mut frames(vm).contexts[ctx as usize];
    if ctx == 0 || !c.open || std::mem::replace(&mut c.loaded, true) || c.element.is_none() {
        return;
    }
    let (n, parent) = (c.element, c.parent);
    let parent = realm_of_context(vm, parent);
    if let Some(n) = n.filter(|&n| core_ref(vm).is_holder(n)) {
        let size = super::holders::drawn_size(core(vm));
        super::holders::fill(core(vm));
        within(vm, parent, |vm| {
            let core = core(vm);
            match size {
                Some(s) => core.framed.insert(n, s),
                None => core.framed.remove(&n),
            };
            core.mark(crate::core::Dirty::Layout);
        });
    }
    within(vm, parent, |vm| match n {
        Some(n) if at_once => {
            fire_simple(vm, Target::Node(n), "load", false, false);
            checkpoint(vm);
            // It may be what the `load` event of the page waited for.
            js(vm).scripts.hurry = true;
        }
        _ => core(vm).tasks.push_back(Task::Event { target: n, kind: "load", bubbles: false }),
    });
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
    core_ref(vm).frames.contexts.iter().skip(1).any(|c| {
        let busy = || core_of(vm, c.realm).is_some_and(|c| c.tasks.iter().any(|t| matches!(t, Task::Code(_) | Task::Run(..))));
        c.open && c.parent == me && c.element.is_some() && !c.aside && (!c.loaded || busy())
    })
}

/// Makes a window the one that the browser deals with, and its realm the
/// current one.
pub(crate) fn select(vm: &mut Vm, ctx: u32) -> Option<(u32, u32)> {
    let f = frames(vm);
    f.contexts.get(ctx as usize).filter(|c| c.open)?;
    let before = std::mem::replace(&mut f.top, ctx);
    let realm = realm_of_context(vm, ctx);
    vm.held.extend([vm.realm, realm]);
    Some((before, vm.switch(realm)))
}
pub(crate) fn deselect(vm: &mut Vm, before: (u32, u32)) {
    vm.switch(before.1);
    vm.held.truncate(vm.held.len() - 2);
    frames(vm).top = before.0;
}

/// The windows that scripts have opened.
pub(crate) fn windows(vm: &Vm) -> Vec<u32> {
    open_realms(vm).into_iter().map(|r| r.0).filter(|&c| outside(vm, c).is_none()).collect()
}
/// The realms of all frames, outer ones first.
fn open_realms(vm: &Vm) -> Vec<(u32, u32)> {
    let all = core_ref(vm).frames.contexts.iter().enumerate().skip(1);
    all.filter(|(_, c)| c.open).map(|(i, c)| (i as u32, c.realm)).collect()
}
/// Does something with the state of every realm that has one.
pub(crate) fn every_core(vm: &mut Vm, mut f: impl FnMut(&mut Core)) {
    f(core(vm));
    let parked = vm.parked.iter_mut().filter_map(|r| r.host.as_mut()?.downcast_mut::<Core>());
    parked.for_each(f);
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
/// The cores of the frames in the window that the browser deals with.
pub(crate) fn cores_shown(vm: &Vm) -> Vec<&Core> {
    let top = top(vm);
    open_realms(vm).into_iter().filter(|r| top_of(vm, r.0) == top).filter_map(|(_, r)| core_of(vm, r)).collect()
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
    let begin = std::time::Instant::now();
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
        within(vm, realm, |vm| window::tick_until(vm, Some(begin)));
    }
    carry_out(vm);
}

/// Does what frames ask of the browser, if it is about themselves.
pub(crate) fn carry_out(vm: &mut Vm) {
    if core(vm).frames.is_empty() {
        return;
    }
    for (ctx, realm) in open_realms(vm) {
        if core_of(vm, realm).is_some_and(|c| c.actions.is_empty()) {
            continue;
        }
        for a in within(vm, realm, |vm| std::mem::take(&mut core(vm).actions)) {
            if !frames(vm).contexts[ctx as usize].open {
                break;
            }
            match a {
                // Floating windows only ever show what their openers put there.
                Action::Navigate { .. } | Action::Reload if frames(vm).contexts[ctx as usize].floats => {
                    close(vm, ctx);
                    frames(vm).sessions.remove(&ctx);
                }
                Action::Navigate { url, request, replace } => {
                    let how = if replace { How::Replace } else { How::Push };
                    load(vm, ctx, url, request, how);
                }
                Action::Reload => {
                    if let Some(u) = core_of(vm, realm).map(|c| c.url.clone()) {
                        let how = if core_ref(vm).frames.sessions.contains_key(&top_of(vm, ctx)) { How::Travel } else { How::Replace };
                        let (before, heir) = within(vm, realm, |vm| (current_entry(vm).names(), current_entry(vm).heir.clone()));
                        frames(vm).contexts[ctx as usize].heir = heir;
                        load(vm, ctx, u, Request { cache: CacheMode::NoCache, ..Default::default() }, how);
                        frames(vm).contexts[ctx as usize].before = Some(("reload", before));
                    }
                }
                Action::Close if ctx != 0 && outside(vm, ctx).is_none() => {
                    if !frames(vm).contexts[ctx as usize].floats && !about_to_leave(vm, ctx) {
                        continue;
                    }
                    close(vm, ctx);
                    frames(vm).sessions.remove(&ctx);
                }
                Action::Close => {}
                Action::Go(n) if top_of(vm, ctx) != 0 => within(vm, realm, |vm| travel_by(vm, n)),
                a => within(vm, 0, |vm| core(vm).actions.push(a)),
            }
        }
    }
}

// ---- rendering ---------------------------------------------------------

/// Gives a frame the size of its element.
fn fit(vm: &mut Vm, ctx: u32) {
    let c = &core_ref(vm).frames.contexts[ctx as usize];
    let (Some(n), realm, outer) = (c.element, c.realm, realm_of_context(vm, c.parent)) else { return };
    // Nothing has changed around it since the last time.
    let current = core_of(vm, outer).filter(|o| o.is_current()).map(|o| (realm, outer, o.generation));
    if current.is_some() && c.fit == current {
        return;
    }
    let size = within(vm, outer, |vm| {
        let core = core(vm);
        core.update();
        let own = core.styles.get(n).filter(|s| s.text.dark || s.raw("color-scheme").is_some_and(|t| !t.iter().any(|t| t.is_ident("normal"))));
        let dark = own.map_or(core.viewport().dark, |s| s.text.dark);
        // Frames that are left out have no room at all.
        let gone = |core: &Core| core.ancestors(Some(n)).into_iter().any(|a| core.styles.get(a).is_some_and(|s| s.display == rustium_css::style::Display::None));
        core.content_size(n).map(|s| (s, false)).or_else(|| gone(core).then_some(((0.0, 0.0), true))).map(|(s, gone)| (s, dark, gone))
    });
    let Some(((w, h), dark, gone)) = size else { return };
    let now = core_of(vm, outer).filter(|o| o.is_current()).map(|o| (realm, outer, o.generation));
    frames(vm).contexts[ctx as usize].fit = now;
    within(vm, realm, |vm| {
        let core = core(vm);
        let v = core.viewport();
        if v.dark != dark {
            core.set_viewport(Viewport { dark, ..v });
        }
        if core.boxless != gone {
            core.boxless = gone;
            core.mark(crate::core::Dirty::Layout);
        }
        let v = core.viewport();
        if (v.width, v.height) != (w, h) {
            core.set_viewport(Viewport { width: w, height: h, screen: v.device(), ..v });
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
    while let Some(c) = outside(vm, ctx) {
        chain.push(ctx);
        ctx = c;
    }
    chain.into_iter().rev().for_each(|c| fit(vm, c));
    remeasure(vm);
}
/// Hears how large the drawings in this page's `<object>`s want to be by now.
fn remeasure(vm: &mut Vm) {
    if core_ref(vm).framed.is_empty() {
        return;
    }
    let held: Vec<_> = core_ref(vm).framed.iter().map(|(n, s)| (*n, *s)).collect();
    for (n, was) in held {
        let Some(&ctx) = frames(vm).of_element.get(&n) else { continue };
        let realm = realm_of_context(vm, ctx);
        if core_of(vm, realm).is_none() {
            continue;
        }
        let Some(now) = within(vm, realm, |vm| super::holders::drawn_size(core(vm))) else { continue };
        if now != was {
            let core = core(vm);
            core.framed.insert(n, now);
            core.mark(crate::core::Dirty::Layout);
        }
    }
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
        if core_of(vm, r).is_none() {
            continue;
        }
        within(vm, r, |vm| core(vm).mark(crate::core::Dirty::Sheets));
    }
    remeasure(vm);
    core(vm).update();
    core(vm).settle_timelines();
    let top = top(vm);
    for (ctx, realm) in open_realms(vm) {
        if top_of(vm, ctx) != top {
            continue;
        }
        fit(vm, ctx);
        if core_of(vm, realm).is_some_and(|c| c.is_current()) {
            continue;
        }
        within(vm, realm, |vm| {
            core(vm).update();
            core(vm).settle_timelines();
        });
    }
}
/// Paints all frames, inner ones first, for the documents around them.
pub(crate) fn paint(vm: &mut Vm) {
    let top = top(vm);
    for (ctx, realm) in open_realms(vm).into_iter().rev() {
        if top_of(vm, ctx) != top {
            continue;
        }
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
            Some(Bitmap { width: w as u32, height: h as u32, size: (v.width, v.height), pixels: std::mem::take(&mut canvas.pixels), vector: None, turned: 0, exact: None, wide: None })
        });
        if let Some(b) = b {
            within(vm, outer, |vm| core(vm).res.set_canvas(&format!("canvas:{}", n.0), b));
        }
    }
}

// ---- input -------------------------------------------------------------

/// The context at a point of the page, and the point within it.
pub(crate) fn at(vm: &mut Vm, x: f32, y: f32) -> (u32, f32, f32) {
    let (mut ctx, mut x, mut y) = (top(vm), x, y);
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
    let mut ctx = frames(vm).pressed;
    if top_of(vm, ctx) != top(vm) {
        ctx = top(vm);
    }
    let (mut x, mut y) = (x, y);
    let mut c = ctx;
    loop {
        let Some(&Context { element: Some(n), parent, .. }) = frames(vm).contexts.get(c as usize) else { break };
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
    move_focus(vm, ctx);
}
/// Gives a context the focus, with the events that tell of it. Those of the
/// current document come at once, the others soon.
fn move_focus(vm: &mut Vm, ctx: u32) {
    let old = std::mem::replace(&mut frames(vm).focus, ctx);
    if old == ctx {
        return;
    }
    let way = |vm: &Vm, c: u32| std::iter::successors(Some(c), |&c| outside(vm, c)).collect::<Vec<_>>();
    let (from, to) = (way(vm, old), way(vm, ctx));
    let open = |vm: &Vm, c: u32| core_ref(vm).frames.contexts[c as usize].open;
    if from.last() == to.last() {
        for &c in from.iter().filter(|c| !to.contains(c)) {
            if open(vm, c) {
                enter_context(vm, c, |vm| crate::interact::set_focus(vm, None));
            }
        }
        for pair in to.windows(2) {
            let element = frames(vm).contexts[pair[0] as usize].element;
            enter_context(vm, pair[1], |vm| crate::interact::set_focus(vm, element));
        }
    } else if open(vm, old) {
        // A window that is left keeps its focused element.
        enter_context(vm, old, |vm| crate::interact::element_focus(vm, false));
    }
    let me = here(vm);
    for (c, kind) in [(old, "blur"), (ctx, "focus")] {
        if !open(vm, c) {
            continue;
        }
        enter_context(vm, c, |vm| match c == me {
            true => crate::interact::window_focus(vm, kind),
            false => core(vm).tasks.push_back(Task::Focus(kind)),
        });
    }
    if from.last() != to.last() && frames(vm).focus == ctx {
        enter_context(vm, ctx, |vm| crate::interact::element_focus(vm, true));
    }
}
/// An element of this document gets the focus, and with it the document, if it
/// belongs to the window that has the focus.
pub(crate) fn take_focus(vm: &mut Vm, n: NodeId) {
    // Frames pass it on.
    if core(vm).frames.is_empty() || frames(vm).of_element.contains_key(&n) {
        return;
    }
    let (me, focus) = (here(vm), frames(vm).focus);
    if top_of(vm, me) == top_of(vm, focus) {
        move_focus(vm, me);
    }
}
/// Whether this document or one in it has the focus.
fn has_focus(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
    if core(vm).frames.is_empty() {
        return Ok(Value::Bool(true));
    }
    let (me, focus) = (here(vm), frames(vm).focus);
    Ok(Value::Bool(std::iter::successors(Some(focus), |&c| outside(vm, c)).any(|c| c == me)))
}
/// A service worker has the document go elsewhere.
pub(super) fn send_on(vm: &mut Vm, url: Url) {
    if core(vm).frames.is_empty() {
        return window::go_with(vm, url, None);
    }
    let me = here(vm);
    navigate(vm, me, url, Request::default());
}
/// A script gives an element the focus: a frame passes it on.
pub(crate) fn focus_on(vm: &mut Vm, n: NodeId) {
    if core(vm).frames.is_empty() {
        return;
    }
    let me = here(vm);
    let inner = frames(vm).contexts.iter().position(|c| c.open && c.element == Some(n) && c.parent == me);
    if let Some(ctx) = inner.map(|i| i as u32).filter(|&c| c != 0) {
        move_focus(vm, ctx);
        enter_context(vm, ctx, focus_window);
    }
}
/// Whether all documents around this one have its origin.
pub(crate) fn all_around_same(vm: &Vm) -> bool {
    core_ref(vm).frames.is_empty() || std::iter::successors(Some(here(vm)), |&c| outside(vm, c)).all(|c| is_same_origin(vm, realm_of_context(vm, c)))
}
/// `window.focus()`: what is typed goes to this document.
pub(super) fn focus_window(vm: &mut Vm) {
    let me = here(vm);
    if !core(vm).frames.is_empty() && frames(vm).contexts[me as usize].open {
        let old = frames(vm).focus;
        move_focus(vm, me);
        // It is the document that has it then, not a frame in it.
        let frame = core(vm).focused.filter(|n| frames(vm).of_element.contains_key(n));
        if old != me && frame.is_some() {
            crate::interact::set_focus(vm, None);
        }
    }
    crate::service::focused(core(vm).load);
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
    move_focus(vm, ctx);
    enter_context(vm, ctx, |vm| {
        crate::service::focused(core(vm).load);
        crate::interact::enter_frame(vm, back)
    });
}
/// Tab has left the last element of a document. Returns whether there is a
/// document around it that goes on.
pub(crate) fn tab_out(vm: &mut Vm, back: bool) -> bool {
    if core(vm).frames.is_empty() {
        return false;
    }
    let me = here(vm);
    let Some(parent) = outside(vm, me) else { return false };
    move_focus(vm, parent);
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
        let core = core(vm);
        core.activation = Some(Activation { until: Some(now + ACTIVE) });
        core.activations += 1;
        return;
    }
    let origin = enter_context(vm, ctx, |vm| core(vm).origin.clone());
    let mut around = vec![ctx];
    while let Some(c) = around.last().and_then(|&c| outside(vm, c)) {
        around.push(c);
    }
    let window = around[around.len() - 1];
    // A floating window and its opener count as one, but for the opener's frames.
    let float = float_of(vm, window);
    let opener = Some(&frames(vm).contexts[window as usize]).filter(|c| c.floats).and_then(|c| c.opener);
    for c in 0..frames(vm).contexts.len() as u32 {
        if !frames(vm).contexts[c as usize].open {
            continue;
        }
        let above = top_of(vm, c);
        let inside = above == window || float == Some(above);
        let near = float == Some(c) || opener == Some(c);
        enter_context(vm, c, |vm| {
            let core = core(vm);
            if near || around.contains(&c) || core.origin == origin && inside {
                core.activation = Some(Activation { until: Some(now + ACTIVE) });
                core.activations += 1;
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
    let (top, f) = (top(vm), frames(vm));
    let focus = f.focus;
    if f.contexts.get(focus as usize).is_some_and(|c| c.open) && top_of(vm, focus) == top { focus } else { top }
}

// ---- windows -----------------------------------------------------------

/// Marks stand-ins for windows of other origins.
const FOREIGN: u64 = 1 << 40;
/// Marks the numbers of contexts that stand for their `Location`.
const PLACE: u32 = 1 << 31;
/// Marks what a document has seen of them.
const VIEW: u32 = 1 << 30;
/// Marks the objects that have the named elements of a realm's window.
pub(super) const NAMES: u64 = 1 << 41;

pub(super) fn is_same_origin(vm: &Vm, realm: u32) -> bool {
    let same = |a: &Core, b: &Core| match (&*a.domain.borrow(), &*b.domain.borrow()) {
        (None, None) => a.origin == b.origin,
        // Both have agreed on a part of their names.
        (Some(x), Some(y)) => x == y && a.origin.split(':').next() == b.origin.split(':').next(),
        _ => false,
    };
    realm == vm.realm || core_of(vm, realm).is_some_and(|c| same(c, core_ref(vm)))
}

/// The window of a context as the current realm may see it.
pub(super) fn window_for(vm: &mut Vm, ctx: u32) -> Value {
    if core(vm).frames.is_empty() {
        return Value::Obj(vm.global_this);
    }
    let c = &frames(vm).contexts[ctx as usize];
    if !c.open && c.proxy.is_none() {
        return Value::Null;
    }
    let (realm, proxy) = (c.realm, c.proxy);
    match proxy {
        // It knows by itself what others may see.
        Some(p) => {
            frames(vm).contexts[ctx as usize].seen = true;
            if is_same_origin(vm, realm) && core_of(vm, realm).is_some_and(|c| c.js.asleep.is_some()) {
                within(vm, realm, super::ready);
            }
            Value::Obj(p)
        }
        None if is_same_origin(vm, realm) => Value::Obj(if vm.realm == 0 { vm.global } else { vm.parked[0].global }),
        None => stand_in(vm, ctx),
    }
}
fn place_of(vm: &mut Vm, ctx: u32) -> Value {
    stand_in(vm, ctx | PLACE)
}
/// What the current document has been shown of a window or location of another
/// origin. Each has functions of its own for them.
fn view(vm: &mut Vm, id: u32) -> ObjId {
    let key = (vm.realm, id | VIEW);
    if let Some(&o) = frames(vm).foreign.get(&key) {
        return o;
    }
    let o = vm.new_with(None, Kind::Host(HostObject { class: c::WINDOW, id: FOREIGN | id as u64, data: None }));
    frames(vm).foreign.insert(key, o);
    o
}
/// Stands for a window or location of another origin.
fn stand_in(vm: &mut Vm, id: u32) -> Value {
    let key = (vm.realm, id);
    if let Some(&o) = frames(vm).foreign.get(&key) {
        return Value::Obj(o);
    }
    // Documents of one origin can compare what they have, so it is the same for all of them.
    let others: Vec<(u32, ObjId)> = frames(vm).foreign.iter().filter(|(k, _)| k.1 == id).map(|(k, &o)| (k.0, o)).collect();
    if let Some(&(_, o)) = others.iter().find(|&&(realm, _)| is_same_origin(vm, realm)) {
        frames(vm).foreign.insert(key, o);
        return Value::Obj(o);
    }
    let o = vm.new_with(None, Kind::Host(HostObject { class: c::WINDOW, id: FOREIGN | id as u64, data: None }));
    vm.heap[o].closed |= rustium_js::heap::LOCKED;
    frames(vm).foreign.insert(key, o);
    Value::Obj(o)
}

/// Gives the window that scripts see what is known of windows by now.
pub(super) fn dress(vm: &mut Vm) {
    let realm = vm.realm;
    let f = frames(vm);
    let Some(&ctx) = f.of_realm.get(realm as usize) else { return };
    let Some(p) = f.contexts.get(ctx as usize).filter(|c| c.realm == realm).and_then(|c| c.proxy) else { return };
    let proto = js(vm).protos[c::WINDOW as usize];
    vm.force_proto(p, Some(proto));
}
/// The window of the document in an element.
fn content_window_of(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let n = node_arg(vm, args, 0)?;
    Ok(content_window(vm, n))
}
pub(super) fn content_window(vm: &mut Vm, n: NodeId) -> Value {
    let ctx = frames(vm).of_element.get(&n).copied();
    ctx.map_or(Value::Null, |c| window_for(vm, c))
}
/// Tells the document in a frame about the margins that its element asks for.
pub(crate) fn set_margins(vm: &mut Vm, n: NodeId) {
    let margins = ["marginwidth", "marginheight"].map(|a| core_ref(vm).doc.attr(n, a).map(str::to_string));
    let Some(&ctx) = frames(vm).of_element.get(&n) else { return };
    let realm = realm_of_context(vm, ctx);
    within(vm, realm, |vm| {
        let d = page(vm);
        let c = core(vm);
        if margins == [None, None] && c.doc.margins.is_empty() || c.doc.margins.get(&d) == Some(&margins) {
            return;
        }
        c.doc.margins.insert(d, margins);
        let body = c.doc.document_element().and_then(|r| c.doc.children(r).iter().copied().find(|&b| c.doc.is_html(b, "body")));
        if let Some(b) = body {
            c.touched.mark(b, true);
            c.mark(crate::core::Dirty::Some);
        }
    })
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
            "closed" | "popup" | "floats" => Value::Bool(false),
            "left" | "top edge" => Value::Num(0.0),
            "opener" | "disown" => Value::Null,
            _ => Value::Obj(vm.global_this),
        });
    }
    let me = here(vm);
    let c = &frames(vm).contexts[me as usize];
    let (parent, element, open, closing) = (c.parent, c.element, c.open, c.closing);
    Ok(match what.as_str() {
        "parent" if open => window_for(vm, parent),
        "top" if open => {
            let top = top_of(vm, me);
            window_for(vm, top)
        }
        "parent" | "top" => Value::Null,
        "closed" => Value::Bool(!open || closing),
        "opener" => opener(vm, me),
        "popup" | "left" | "top edge" => {
            let top = top_of(vm, me);
            let c = &frames(vm).contexts[top as usize];
            match what.as_str() {
                "popup" => Value::Bool(c.popup || !open),
                "left" => Value::Num(c.place[0]),
                _ => Value::Num(c.place[1]),
            }
        }
        "floats" => {
            let top = top_of(vm, me);
            Value::Bool(frames(vm).contexts[top as usize].floats)
        }
        "disown" => {
            frames(vm).contexts[me as usize].opener = None;
            Value::Null
        }
        "length" => Value::Num(known_children(vm, me).len() as f64),
        "element" => {
            let realm = realm_of_context(vm, parent);
            if element.is_none() || !open || !is_same_origin(vm, realm) {
                return Ok(Value::Null);
            }
            within(vm, realm, |vm| wrap_opt(vm, element))
        }
        _ => Value::Obj(vm.global_this),
    })
}
/// The window that opened another one.
fn opener(vm: &mut Vm, ctx: u32) -> Value {
    let f = frames(vm);
    let c = &f.contexts[ctx as usize];
    let by = c.opener.filter(|&o| c.open && f.contexts[o as usize].open);
    by.map_or(Value::Null, |o| window_for(vm, o))
}
/// A script closes a window, if it is one that a script has opened.
fn close_window(vm: &mut Vm, ctx: u32) {
    if ctx == 0 || outside(vm, ctx).is_some() {
        return;
    }
    let c = &mut frames(vm).contexts[ctx as usize];
    if c.open && !std::mem::replace(&mut c.closing, true) {
        enter_context(vm, ctx, |vm| core(vm).actions.push(Action::Close));
    }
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
    let s = core.frames.contexts.get(me as usize).map_or(core.name.clone(), |c| if c.open { c.name.clone() } else { String::new() });
    string(vm, s)
}

/// The context that a link's or form's `target` names. `None` stands for a
/// new one.
pub(crate) fn find(vm: &mut Vm, name: &str) -> Option<u32> {
    let me = here(vm);
    let (parent, top) = (outside(vm, me).unwrap_or(me), top_of(vm, me));
    let alone = core(vm).frames.is_empty() && core(vm).name == name;
    match name.to_ascii_lowercase().as_str() {
        "" | "_self" => Some(me),
        "_parent" => Some(parent),
        "_top" => Some(top),
        "_blank" => None,
        _ if alone => Some(me),
        _ => {
            // A name stays with its element until a script changes it.
            let f = &core_ref(vm).frames;
            let group = f.contexts.get(me as usize).map_or(0, |c| c.group);
            let named = |i: &u32| {
                let c = &f.contexts[*i as usize];
                c.open && !c.closing && c.group == group && c.name == name
            };
            let mut all = [me].into_iter().chain(0..f.contexts.len() as u32).filter(|_| !f.is_empty());
            // What is in the document goes first, then what is in the window.
            let within = |&c: &u32| std::iter::successors(Some(c), |&c| outside(vm, c)).any(|c| c == me);
            let near = all.clone().find(|c| named(c) && within(c)).or_else(|| all.clone().find(|c| named(c) && top_of(vm, *c) == top));
            near.or_else(|| all.find(named))
        }
    }
}
/// Whether the current document may send another context somewhere.
fn may_steer(vm: &mut Vm, ctx: u32) -> bool {
    let me = here(vm);
    let mut up = Some(ctx);
    while let Some(c) = up {
        if c == me {
            return true;
        }
        up = outside(vm, c);
    }
    let above = top_of(vm, me) == ctx;
    let opened = frames(vm).contexts[ctx as usize].opener == Some(me);
    let realm = realm_of_context(vm, ctx);
    let same = core_of(vm, realm).is_some_and(|c| c.origin == core_ref(vm).origin);
    let core = core_ref(vm);
    let now = std::time::Instant::now();
    let active = core.activation.as_ref().and_then(|a| a.until).is_some_and(|t| t > now);
    let known = core.rules.sandbox.is_none() && std::iter::successors(Some(ctx), |&c| outside(vm, c)).any(|c| is_same_origin(vm, realm_of_context(vm, c)));
    if core.rules.sandbox.is_some() {
        let r = &core.rules;
        return if above { r.permits("allow-top-navigation") || r.permits("allow-top-navigation-by-user-activation") && active } else { opened };
    }
    // Frames of others belong to what is around them.
    known || same || if above { core.activation.is_some() } else { outside(vm, ctx).is_none() }
}
/// Navigates another context on behalf of the current document.
pub(crate) fn navigate(vm: &mut Vm, ctx: u32, url: Url, mut request: Request) {
    if frames(vm).contexts.get(ctx as usize).is_none_or(|c| !c.open) {
        return;
    }
    if request.referrer.is_none() {
        let core = core(vm);
        (request.referrer, request.initiator, request.policy) = (Some(core.source_url()), core.initiator(), core.referral());
    }
    if !may_steer(vm, ctx) {
        frames(vm).refused = true;
        return core(vm).log("error", &format!("Unsafe attempt to initiate navigation to '{url}'. The frame attempting it is not allowed to."));
    }
    let url = if url.scheme == "javascript" {
        let Some(u) = window::vet(vm, url, None) else { return };
        u
    } else {
        url
    };
    let me = core(vm).origin.clone();
    let realm = realm_of_context(vm, ctx);
    let near = |c: &Core| url.fragment.is_some() && c.url.without_fragment() == url.without_fragment();
    if url.scheme != "javascript" && !core_of(vm, realm).is_some_and(near) {
        unplan(vm, ctx);
    }
    frames(vm).contexts[ctx as usize].source = Some(vm.realm);
    let heir = Heir::of(core(vm));
    enter_context(vm, ctx, |vm| {
        if url.scheme == "javascript" {
            if core(vm).origin == me {
                core(vm).tasks.push_back(Task::Code(url));
            }
        } else {
            frames(vm).sender = Some(heir);
            begin_navigation(vm, url, request, None);
            frames(vm).sender = None;
        }
    });
}

/// Goes to an address in the window that a link or form names.
pub(crate) fn follow(vm: &mut Vm, target: &str, rel: &str, url: Url, mut request: Request) {
    let me = here(vm);
    let core_ = core(vm);
    let own = core_.frames.reason.source.filter(|_| !core_.frames.reason.form).and_then(|n| core_.policy_of(n));
    let quiet = rel.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("noreferrer"));
    let told = core_.frames.reason.source.filter(|_| !core_.frames.reason.form).and_then(|n| core_.doc.attr(n, "ping")).map(str::to_string);
    if let Some(told) = told.filter(|p| !p.trim().is_empty() && matches!(&*url.scheme, "http" | "https")) {
        let (to, list) = (vm.new_str(url.to_string()), vm.new_str(told));
        let _ = super::hosted(vm, "ping", &[to, list]);
    }
    let core_ = core(vm);
    request.referrer = Some(core_.source_url());
    request.initiator = core_.initiator();
    request.policy = if quiet { ReferrerPolicy::NoReferrer } else { own.unwrap_or(core_.referral()) };
    match find(vm, target) {
        None if url.scheme != "javascript" && !core(vm).may_load(&url) => {}
        None => {
            let has = |w: &str| rel.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case(w));
            let blank = target.eq_ignore_ascii_case("_blank");
            let known = !core(vm).is_alone() && !is_apart(vm) && !has("noopener") && !has("noreferrer") && (!blank || has("opener"));
            let Some(sandbox) = may_open(vm).filter(|_| allowed(vm)) else { return };
            if !known && request.body.is_empty() && sandbox.is_none() && !core(vm).env.popups.get() {
                if url.scheme != "javascript" {
                    core(vm).actions.push(Action::OpenTab(url));
                }
                return;
            }
            let name = if blank || is_apart(vm) { String::new() } else { target.to_string() };
            if let Some(ctx) = open_window(vm, known, name, None, sandbox) {
                first(vm, ctx, url, request);
            }
        }
        Some(c) if c != me => {
            frames(vm).reason.early = false;
            navigate(vm, c, url, request);
        }
        Some(_) if url.scheme == "javascript" => window::go_to(vm, url, false),
        Some(_) => begin_navigation(vm, url, request, None),
    }
}

/// `postTo(window, message, origin, transfer)`, for windows of all origins.
fn post(vm: &mut Vm, target: u32, args: &[Value]) -> Res {
    let from = vm.realm;
    let origin = core(vm).origin.clone();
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

pub(super) fn blocked(vm: &mut Vm) -> Value {
    let o = core(vm).origin.clone();
    let o = if o.starts_with("null") { "null".to_string() } else { o };
    dom_error(vm, "SecurityError", format!("Blocked a frame with origin \"{o}\" from accessing a cross-origin frame."))
}

fn context_of(vm: &Vm, o: ObjId) -> (u32, bool) {
    let id = host_object(vm, Value::Obj(o)).map_or(0, |h| h.id);
    ((id & (FOREIGN - 1)) as u32 & !PLACE, id >= FOREIGN)
}
/// Whether an object is all that is left of a `Location`.
fn is_place(vm: &Vm, o: ObjId) -> bool {
    host_object(vm, Value::Obj(o)).is_some_and(|h| h.id >= FOREIGN && h.id as u32 & PLACE != 0)
}
fn global_of(vm: &Vm, realm: u32) -> ObjId {
    if realm == vm.realm { vm.global } else { vm.parked[realm as usize].global }
}
/// Whether a window or location only shows what other origins may see.
pub(super) fn is_foreign(vm: &Vm, o: ObjId) -> bool {
    host_object(vm, Value::Obj(o)).is_some_and(|h| h.class == c::WINDOW && h.id < NAMES) && behind(vm, o).is_none()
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
    let ((ctx, _), place) = (context_of(vm, o), is_place(vm, o));
    let o = view(vm, if place { ctx | PLACE } else { ctx });
    // What was made for the page stays the same.
    if let Some(p) = vm.slot(o, key) {
        return Ok(Some(p));
    }
    let fixed = |value: Value| Ok(Some(Prop { value, attrs: C }));
    let name = match key {
        PropKey::Index(i) => {
            return match known_children(vm, ctx).get(i as usize).copied().filter(|_| !place) {
                Some(c) => {
                    let value = window_for(vm, c);
                    Ok(Some(Prop { value, attrs: C | E }))
                }
                None => Err(blocked(vm)),
            };
        }
        PropKey::Str(_) => vm.key_text(key).to_string(),
        PropKey::Sym(s) if s == SYM_TO_STRING_TAG || s == SYM_HAS_INSTANCE || s == SYM_IS_CONCAT_SPREADABLE => return fixed(Value::Undefined),
        PropKey::Sym(_) => return Err(blocked(vm)),
    };
    fn target(vm: &Vm) -> u32 {
        match vm.captured(0) {
            Value::Num(n) => n as u32,
            _ => 0,
        }
    }
    let to = Value::Num(ctx as f64);
    let get: Option<Native> = match name.as_str() {
        _ if place => None,
        "top" => Some(|vm, _, _| {
            let t = top_of(vm, target(vm));
            Ok(window_for(vm, t))
        }),
        "parent" => Some(|vm, _, _| {
            let c = target(vm);
            let p = frames(vm).contexts[c as usize].parent;
            Ok(window_for(vm, p))
        }),
        "opener" => Some(|vm, _, _| {
            let c = target(vm);
            Ok(opener(vm, c))
        }),
        "window" | "self" | "frames" => Some(|vm, _, _| {
            let c = target(vm);
            Ok(window_for(vm, c))
        }),
        "closed" => Some(|vm, _, _| {
            let c = target(vm);
            let c = &frames(vm).contexts[c as usize];
            Ok(Value::Bool(!c.open || c.closing))
        }),
        "length" => Some(|vm, _, _| {
            let c = target(vm);
            Ok(Value::Num(known_children(vm, c).len() as f64))
        }),
        "location" => Some(|vm, _, _| {
            let c = target(vm);
            Ok(place_of(vm, c))
        }),
        _ => None,
    };
    let method: Option<(Native, u32)> = match name.as_str() {
        "replace" if place => Some((go, 1)),
        _ if place => None,
        "postMessage" => Some((|vm, _, args| {
            let c = target(vm);
            post(vm, c, args)
        }, 1)),
        "close" => Some((|vm, _, _| {
            let c = target(vm);
            close_window(vm, c);
            Ok(Value::Undefined)
        }, 0)),
        "focus" => Some((|vm, _, _| {
            let c = target(vm);
            enter_context(vm, c, focus_window);
            Ok(Value::Undefined)
        }, 0)),
        "blur" => Some((|_, _, _| Ok(Value::Undefined), 0)),
        _ => None,
    };
    let set = if place { name == "href" } else { name == "location" };
    if get.is_some() || set {
        let set = if set { Value::Obj(vm.new_native_with(format!("set {name}"), 1, go, vec![to], false)) } else { Value::Undefined };
        vm.keep(set);
        let get = match get {
            Some(f) => Value::Obj(vm.new_native_with(format!("get {name}"), 0, f, vec![to], false)),
            None => Value::Undefined,
        };
        vm.keep(get);
        let v = vm.accessor(get, set);
        vm.put(o, key, v, C | ACCESSOR);
        return Ok(vm.slot(o, key));
    }
    if let Some((f, n)) = method {
        let f = vm.new_native_with(name.as_str(), n, f, vec![to, Value::Bool(name == "replace")], false);
        vm.put(o, key, Value::Obj(f), C);
        return Ok(vm.slot(o, key));
    }
    let inner = known_children(vm, ctx).into_iter().filter(|_| !place).find(|&c| shows_name(vm, c, &name));
    match inner {
        Some(c) => {
            let w = window_for(vm, c);
            fixed(w)
        }
        None if name == "then" => fixed(Value::Undefined),
        None => Err(blocked(vm)),
    }
}
/// Navigates the window that a function belongs to.
fn go(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let Value::Num(ctx) = vm.captured(0) else { return Ok(Value::Undefined) };
    let to = text(vm, args, 0)?;
    frames(vm).reason = Reason { early: matches!(vm.captured(1), Value::Bool(true)), ..Default::default() };
    match core(vm).resolve(&to) {
        Ok(url) => {
            frames(vm).refused = false;
            navigate(vm, ctx as u32, url, Request::default());
            if std::mem::take(&mut frames(vm).refused) {
                let m = "The current window does not have permission to navigate the target frame.";
                return Err(dom_error(vm, "SecurityError", m));
            }
        }
        Err(_) => return Err(dom_error(vm, "SyntaxError", format!("'{to}' is not a valid URL."))),
    }
    Ok(Value::Undefined)
}
pub(super) fn set(vm: &mut Vm, o: ObjId, key: PropKey, v: Value) -> Res<Option<bool>> {
    if let Some(g) = behind(vm, o) {
        return vm.set_with(g, key, v, Value::Obj(g)).map(Some);
    }
    let set = get_own(vm, o, key)?.filter(|p| p.is_accessor()).map(|p| vm.accessor_parts(p.value).1);
    if let Some(f @ Value::Obj(_)) = set {
        vm.call(f, Value::Obj(o), &[v])?;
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
    let symbols = [SYM_TO_STRING_TAG, SYM_HAS_INSTANCE, SYM_IS_CONCAT_SPREADABLE].map(PropKey::Sym);
    if is_place(vm, o) {
        return Ok(["href", "replace", "then"].map(|n| vm.heap.key(n)).into_iter().chain(symbols).collect());
    }
    let (ctx, _) = context_of(vm, o);
    let mut keys: Vec<PropKey> = (0..known_children(vm, ctx).len() as u32).map(PropKey::Index).collect();
    let names = [
        "window", "self", "location", "close", "closed", "focus", "blur", "frames", "length", "top", "opener", "parent", "postMessage", "then",
    ];
    keys.extend(names.map(|n| vm.heap.key(n)));
    keys.extend(symbols);
    Ok(keys)
}

/// Whether a frame has a name, and has not got it from another origin.
fn shows_name(vm: &Vm, ctx: u32, name: &str) -> bool {
    let core = core_ref(vm);
    let c = &core.frames.contexts[ctx as usize];
    let given = || c.element.and_then(|n| core.doc.attr(n, "name")) == Some(name);
    c.name == name && (is_same_origin(vm, c.realm) || given())
}
/// The frame with a name in the current document.
fn child_named(vm: &mut Vm, name: &str) -> Option<Value> {
    if name.is_empty() || core(vm).frames.is_empty() {
        return None;
    }
    let me = here(vm);
    let c = known_children(vm, me).into_iter().find(|&c| shows_name(vm, c, name))?;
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

/// Which agents a page or worker could share memory with, as a name.
pub(crate) fn cluster(c: &Core) -> String {
    if let Some(s) = &c.rules.cluster {
        return s.clone();
    }
    format!("{}{}", if c.rules.keyed && c.is_secure() { "keyed " } else { "" }, c.origin)
}
pub(super) const NATIVES: &[M] = &[
    M::Fn("contentWindow", 1, content_window_of),
    M::Fn("contentDocument", 1, content_document),
    M::Fn("window", 1, relative),
    M::Fn("navEntries", 0, nav_entries),
    // Runs a function without letting promises react before its end.
    M::Fn("atOnce", 1, |vm, _, args| {
        js(vm).depth += 1;
        let r = vm.call(arg(args, 0), Value::Undefined, &[]);
        js(vm).depth -= 1;
        r
    }),
    M::Fn("navState", 1, nav_state),
    M::Fn("navGo", 1, nav_go),
    M::Fn("navCame", 0, nav_came),
    // Whether the document is there, is about to go, and is the first one.
    M::Fn("navStage", 0, |vm, _, _| {
        let n = is_shown(vm) as u8 | if frames(vm).leaving > 0 { 2 } else { 0 } | if is_initial(vm) { 4 } else { 0 };
        Ok(Value::Num(n as f64))
    }),
    // Goes to an address: 0 as the circumstances are, 1 to add an entry, 2 to
    // replace it. The state is for the document that comes.
    M::Fn("navTo", 2, |vm, _, args| {
        let url = window::url_arg(vm, args, 0)?;
        let how = match vm.to_uint32(arg(args, 1))? {
            0 if !core(vm).js.scripts.load_over => 2,
            n => n,
        };
        if let l @ Value::Obj(_) = arg(args, 2) {
            let l = super::worker::to_items(vm, l)?;
            let ctx = here(vm);
            if let Some(c) = frames(vm).contexts.get_mut(ctx as usize) {
                c.note = Some(l);
            }
        }
        frames(vm).reason = Reason::default();
        window::go_with(vm, url, [None, Some(false), Some(true)][how.min(2) as usize]);
        Ok(Value::Undefined)
    }),
    M::Fn("stop", 0, stop),
    M::Fn("scrollMode", 1, |vm, _, args| {
        core(vm).keeps_scroll = vm.truthy(arg(args, 0));
        Ok(Value::Undefined)
    }),
    // Scrolls to where an entry was, or to the fragment, or to the top.
    M::Fn("scrollBack", 1, |vm, _, args| {
        let back = vm.truthy(arg(args, 0));
        let to = known_scroll(vm);
        let core = core(vm);
        core.update();
        if back {
            if let Some((x, y)) = to.filter(|_| !core.keeps_scroll) {
                core.scroll_to(x, y);
            }
        } else {
            core.scroll_to_fragment();
            if core.target.is_none() {
                core.scroll_to(0.0, 0.0);
            }
        }
        Ok(Value::Undefined)
    }),
    M::Fn("domain", 0, |vm, _, _| {
        let core = core(vm);
        let host = Url::parse(&core.origin).map(|u| u.host_str()).unwrap_or_default();
        let d = core.domain.borrow().clone().unwrap_or(host);
        Ok(vm.new_str(d))
    }),
    M::Fn("setDomain", 1, |vm, _, args| {
        let to = text(vm, args, 0)?.to_ascii_lowercase();
        let shown = is_shown(vm) || core(vm).frames.is_empty();
        let core_ = core(vm);
        let host = Url::parse(&core_.origin).map(|u| u.host_str()).unwrap_or_default();
        let now = core_.domain.borrow().clone().unwrap_or(host);
        let boxed = core_.rules.sandbox.is_some();
        if !shown || boxed || now.is_empty() || !rustium_net::may_relax(&now, &to) {
            return Err(dom_error(vm, "SecurityError", format!("Failed to set the 'domain' property on 'Document': '{to}' is not a suffix of '{now}'.")));
        }
        if !core_.rules.keyed {
            *core_.domain.borrow_mut() = Some(to);
        } else {
            core_.log("warning", "document.domain mutation is ignored because the surrounding agent cluster is origin-keyed.");
        }
        Ok(Value::Undefined)
    }),
    M::Fn("windowName", 0, window_name),
    M::Fn("floatWindow", 4, float_window),
    M::Fn("floatSize", 2, resize_float),
    M::Fn("hasFocus", 0, has_focus),
    // Whether videos can float. There is no window for them yet where somebody
    // would see it.
    M::Fn("mayFloat", 0, |_, _, _| Ok(Value::Bool(rustium_media::is_silent()))),
    // Sends a message to this window from the one whose code called.
    M::Fn("post", 1, |vm, _, args| {
        let me = here(vm);
        let from = vm.caller;
        if from == vm.realm || core(vm).frames.is_empty() {
            return post(vm, me, args);
        }
        within(vm, from, |vm| post(vm, me, args))
    }),
    M::Fn("open", 2, open),
    // Runs a hosted function for the element that this document is in. False
    // if there is none.
    M::Fn("aroundFrame", 1, |vm, _, args| {
        let name = text(vm, args, 0)?;
        let me = here(vm);
        let Some(parent) = outside(vm, me).filter(|_| is_shown(vm)) else { return Ok(Value::Bool(false)) };
        let element = frames(vm).contexts[me as usize].element;
        let realm = realm_of_context(vm, parent);
        within(vm, realm, |vm| {
            let e = wrap_opt(vm, element);
            hosted(vm, &name, &[e])
        })?;
        Ok(Value::Bool(true))
    }),
    // Runs one in all documents within this one.
    M::Fn("insideFrames", 1, |vm, _, args| {
        let name = text(vm, args, 0)?;
        let mut all = children(vm, here(vm));
        let mut i = 0;
        while i < all.len() {
            all.extend(children(vm, all[i]));
            i += 1;
        }
        for c in all.into_iter().rev() {
            let realm = realm_of_context(vm, c);
            within(vm, realm, |vm| hosted(vm, &name, &[]))?;
        }
        Ok(Value::Undefined)
    }),
    // Whether the frames around this document let it fill the screen.
    M::Fn("mayFullscreen", 0, |vm, _, _| {
        if !core(vm).frames.is_empty() && !is_shown(vm) {
            return Ok(Value::Bool(false));
        }
        if !core(vm).frames.is_empty() {
            let top = top_of(vm, here(vm));
            if frames(vm).contexts[top as usize].floats {
                return Ok(Value::Bool(false));
            }
        }
        let c = core_ref(vm);
        Ok(Value::Bool(c.rules.features.allows("fullscreen", &c.origin, &c.origin)))
    }),
    M::Fn("historyLength", 0, history_length),
    M::Fn("close", 0, |vm, _, _| {
        let me = here(vm);
        if me == 0 {
            core(vm).actions.push(Action::Close);
        }
        close_window(vm, me);
        Ok(Value::Undefined)
    }),
    // An origin with the number that tells opaque ones apart: that of a window
    // of the same origin, or else of this document or worker.
    M::Fn("originKey", 0, |vm, _, args| {
        let o = match arg(args, 0) {
            Value::Undefined => core(vm).origin.clone(),
            v => {
                let window = v.as_obj().filter(|_| host_object(vm, v).is_some_and(|h| h.class == c::WINDOW && (h.id < NAMES)));
                let Some(o) = window else { return Ok(Value::Undefined) };
                let realm = match &vm.heap[o].kind {
                    Kind::Platform(h) => h.id as u32,
                    _ if is_foreign(vm, o) => return Ok(Value::Undefined),
                    _ => realm_of_context(vm, context_of(vm, o).0),
                };
                match core_of(vm, realm) {
                    Some(c) => c.origin.clone(),
                    None => return Ok(Value::Undefined),
                }
            }
        };
        string(vm, o)
    }),
    // Whether no document of another origin can come near this one.
    M::Fn("isKeyed", 0, |vm, _, _| Ok(Value::Bool(core(vm).rules.keyed))),
    // The agents that this one could share memory with.
    M::Fn("cluster", 0, |vm, _, _| {
        let s = cluster(core(vm));
        string(vm, s)
    }),
    M::Fn("newOrigin", 0, |vm, _, _| {
        let o = core(vm).env.opaque_origin();
        string(vm, o)
    }),
    M::Fn("sameSite", 2, |vm, _, args| {
        let (a, b) = (text(vm, args, 0)?, text(vm, args, 1)?);
        Ok(Value::Bool(Url::parse(&a).is_ok_and(|a| Url::parse(&b).is_ok_and(|b| rustium_net::same_site(&a, &b)))))
    }),
    M::Fn("origin", 0, |vm, _, _| {
        let o = core(vm).origin.clone();
        string(vm, if o.starts_with("null") { "null".to_string() } else { o })
    }),
];
