//! The web platform's interfaces for scripts.

pub mod classes;
mod canvas;
pub(crate) mod capture;
pub(crate) mod device;
pub(crate) mod vitals;
pub(crate) mod locks;
pub(crate) mod codecs;
pub(crate) mod gpu;
pub(crate) mod rtc;
mod collection;
mod crypto;
pub(crate) use crypto::plain as digest;
pub(crate) mod css;
pub(crate) mod custom;
mod event;
pub(crate) mod frames;
pub(crate) mod geometry;
pub(crate) mod holders;
pub(crate) mod html;
pub(crate) mod markup;
mod caches;
pub(crate) mod carry;
mod audio;
pub(crate) mod drawing;
mod webgl;
mod service;
mod files;
mod idb;
mod media;
pub(crate) mod motion;
pub(crate) mod node;
mod streams;
pub(crate) mod range;
pub(crate) mod reclaim;
mod stride;
pub(crate) mod window;
mod worker;

use crate::core::{After, Core, Task};
use crate::script;
use classes as c;
use rustium_dom::{Document, Namespace, NodeData, NodeId};
use rustium_js::heap::*;
use rustium_js::string::Str;
use rustium_js::vm::*;
use rustium_dom::quick::HashMap;
use std::rc::Rc;

pub(crate) use canvas::{canvas_size, straight, Surface};
pub(crate) use frames::Frames;
pub(crate) use node::{keep_from_running, own};
pub(crate) use event::{is_deaf, field, fire_of, forget_listeners, fire, fire_simple, is_listened, new_event, report, EventData, Target};
pub(crate) use html::{is_blocked, is_focusable, labeled_control, select_index, selected_index, set_checked};
pub(crate) use geometry::{scroll_into_view, scroll_rect_into_view, Align};
pub(crate) use node::{byte_at, units};
pub(crate) use geometry::{client_rect, sides_of};
pub(crate) use window::{enter, fetched, go_to, is_busy, later, next_wake, socket_event, tick, Timers};
pub(crate) use idb::idb_news;
pub(crate) use audio::audio_news;
pub(crate) use media::divert;
pub(crate) use service::service_news;
pub(crate) use worker::from_items;
pub(crate) use media::{media_click, media_news, Media};
pub(crate) use worker::{mail, worker_event};

/// How a property reflects a content attribute.
#[derive(Clone, Copy)]
pub(crate) enum Reflect {
    Text,
    /// `null` when the attribute is missing.
    Nullable,
    /// `crossorigin`, whose unknown values mean `anonymous`.
    Cors,
    Flag,
    Int(i32),
    /// A number that is not negative.
    Count(i32),
    /// One that is kept between two others: the least, the usual, the most.
    Clamped(i32, i32, i32),
    Float(f64),
    Url,
    /// Known keywords, then what a missing and an invalid value mean.
    Keyword(&'static [&'static str], &'static str, &'static str),
}

/// A member of an interface.
pub(crate) enum M {
    Get(&'static str, Native),
    GetSet(&'static str, Native, Native),
    /// A method with the number of arguments it insists on.
    Fn(&'static str, u8, Native),
    Static(&'static str, u8, Native),
    Const(&'static str, i32),
    /// Name of the property and of the attribute.
    Attr(&'static str, &'static str, Reflect),
}

/// The members of a class, with its constructor and the arguments that takes.
pub(crate) struct Def {
    pub class: u32,
    pub ctor: Option<(u8, Native)>,
    pub members: &'static [M],
}

/// What the bindings remember.
#[derive(Default)]
pub(crate) struct Js {
    /// The interfaces of the web are not here yet, as nothing has asked for
    /// them, but these requests have been made.
    pub asleep: Option<Vec<crate::fetcher::Timed>>,
    /// Whether the boot code has to know what the user turns to.
    pub attending: bool,
    pub protos: Vec<ObjId>,
    pub ctors: Vec<ObjId>,
    pub wrappers: rustium_dom::by_node::ByNode<Option<ObjId>>,
    /// How many nodes there have to be for the next look for lost ones, and,
    /// during that, for each node whether it is in no document.
    pub reclaim_at: usize,
    pub alone: Vec<bool>,
    /// Objects that a property returns every time, by owner and purpose.
    pub same: HashMap<(u32, u8), ObjId>,
    /// Lists of elements by name, by root and what is asked for. This doesn't
    /// keep them.
    pub lists: HashMap<(NodeId, u8, String), ObjId>,
    /// Nodes whose objects go with a realm that is no longer in use.
    pub faded: HashMap<u32, rustium_dom::quick::HashSet<NodeId>>,
    pub reflected: Vec<(&'static str, Reflect)>,
    pub custom: custom::Registry,
    pub streams: markup::Streams,
    pub timers: Timers,
    pub vitals: vitals::Vitals,
    pub scripts: script::Scripts,
    /// Event types that anyone has ever listened for.
    pub listened: rustium_dom::quick::HashSet<Str>,
    /// Functions of the self-hosted part, by name.
    pub hosted: HashMap<&'static str, Value>,
    /// Properties of the global object that parts of the boot code have,
    /// which have not run yet.
    pub later: HashMap<PropKey, usize>,
    /// The prototypes of WebGL's objects.
    pub gl_protos: Vec<ObjId>,
    /// What becomes known in the next task.
    pub gl_waiting: Vec<Rc<webgl::Obj>>,
    /// Callbacks of requests by number.
    pub fetches: HashMap<u32, Value>,
    /// Ends requests whose answers come in parts.
    /// The flag says whether they have begun to come.
    pub stops: HashMap<u32, (std::sync::Arc<std::sync::atomic::AtomicBool>, bool)>,
    /// An object that is the same in all realms.
    pub shared: Option<ObjId>,
    /// Open connections, and whether they were ever open.
    pub sockets: HashMap<u32, (rustium_net::Socket, bool)>,
    /// Those of WebTransport, and whether something has come of them.
    pub carriers: HashMap<u32, (rustium_net::Carrier, bool)>,
    pub workers: HashMap<u32, crate::worker::Handle>,
    /// Something else that answers from outside has been asked, as a database.
    pub asked: bool,
    pub ports: crate::post::Ports,
    pub blobs: crate::post::BlobUrls,
    /// What the page does with databases, and whether it has just made a
    /// transaction.
    pub idb: crate::idb::Client,
    pub idb_fresh: bool,
    /// How many callbacks have thrown something.
    pub thrown: u32,
    /// Some offscreen canvas belongs to an element, and one was drawn on.
    pub showing: bool,
    pub drawn: bool,
    pub next_id: u32,
    pub observers_queued: bool,
    /// Reads `isTrusted`, which each event has as its own.
    pub is_trusted: Option<Value>,
    /// The event that listeners are handling, for `window.event`.
    pub event: Value,
    pub depth: u32,
    pub selection: Option<ObjId>,
    /// What `find` has come to.
    pub found: Option<((NodeId, u32), (NodeId, u32))>,
    pub selection_backwards: bool,
    /// Where moving the caret by lines wants to stay, with the ends of the
    /// selection that this is for.
    stride: Option<((NodeId, u32), (NodeId, u32), f32)>,
    /// Private symbols for hidden properties of errors.
    pub name_key: Option<SymId>,
    /// Questions to the user and their answers.
    pub consents: HashMap<u32, std::sync::Arc<std::sync::Mutex<Option<bool>>>>,
    /// The bucket that storage is looked for in now; 0 is the usual one.
    pub bucket: u32,
    picks: files::Answers<Vec<std::path::PathBuf>>,
    colours: files::Answers<Option<[u8; 3]>>,
    /// How the last response to a script came about.
    pub timing: Option<(Box<rustium_net::Timing>, u16, String)>,
    pub message_key: Option<SymId>,
    /// An error is being reported, whose handlers must not cause more.
    pub reporting: bool,
    /// Objects for attributes, by element, namespace and name.
    pub attributes: HashMap<(u32, Namespace, String), ObjId>,
    /// Elements by the names that the window has for them, for a version of
    /// the document.
    pub names: (u64, HashMap<String, Vec<NodeId>>),
    /// Properties of the document that no element had the name of, with how
    /// many had got names by then.
    pub unnamed: rustium_js::string::FastMap<rustium_js::atoms::Atom, u64>,
    pub selectors: HashMap<String, Rc<Vec<rustium_css::selector::Selector>>>,
    pub style_names: HashMap<rustium_js::atoms::Atom, Option<&'static str>>,
}

pub(crate) fn core(vm: &mut Vm) -> &mut Core {
    vm.host.as_mut().and_then(|h| h.downcast_mut::<Core>()).expect("the page belongs to its scripts")
}
pub(crate) fn core_ref(vm: &Vm) -> &Core {
    vm.host.as_ref().and_then(|h| h.downcast_ref::<Core>()).expect("the page belongs to its scripts")
}
/// The document of the current realm.
pub(crate) fn page(vm: &Vm) -> NodeId {
    core_ref(vm).doc.page
}
pub(crate) fn js(vm: &mut Vm) -> &mut Js {
    &mut core(vm).js
}

/// The embedder's part of an object.
pub(crate) fn host_object(vm: &Vm, v: Value) -> Option<&HostObject> {
    match &vm.heap[v.as_obj()?].kind {
        Kind::Platform(h) | Kind::Host(h) => Some(h),
        _ => None,
    }
}
pub(crate) fn host_data<T: HostData>(vm: &mut Vm, v: Value) -> Res<Rc<T>> {
    match host_object(vm, v).and_then(|h| h.get::<T>()) {
        Some(d) => Ok(d),
        None => Err(illegal(vm)),
    }
}
pub(crate) fn illegal(vm: &mut Vm) -> Value {
    vm.type_error("Illegal invocation")
}

pub(crate) fn as_node(vm: &Vm, v: Value) -> Option<NodeId> {
    host_object(vm, v).filter(|h| c::is_node(h.class) && h.class != c::ATTR).map(|h| NodeId(h.id as u32))
}
/// The node that a method is called on.
pub(crate) fn node(vm: &mut Vm, v: Value) -> Res<NodeId> {
    match as_node(vm, v) {
        Some(n) => Ok(n),
        // Functions called without an object belong to the window.
        None => Err(illegal(vm)),
    }
}
/// The element that a method is called on.
pub(crate) fn element(vm: &mut Vm, v: Value) -> Res<NodeId> {
    let n = node(vm, v)?;
    if core(vm).doc.element(n).is_none() {
        return Err(illegal(vm));
    }
    Ok(n)
}
/// An argument that has to be a node.
pub(crate) fn node_arg(vm: &mut Vm, args: &[Value], i: usize) -> Res<NodeId> {
    match as_node(vm, arg(args, i)) {
        Some(n) => Ok(n),
        None => Err(wrong_type(vm, i, "Node")),
    }
}
pub(crate) fn optional_node(vm: &mut Vm, args: &[Value], i: usize) -> Res<Option<NodeId>> {
    if arg(args, i).is_nullish() {
        return Ok(None);
    }
    if collection::attr_of(vm, arg(args, i)).is_some() {
        return Ok(None);
    }
    node_arg(vm, args, i).map(Some)
}
/// The error for an argument that is not of an interface type.
pub(crate) fn wrong_type(vm: &mut Vm, i: usize, ty: &str) -> Value {
    let what = call_context(vm);
    vm.type_error(format!("{what}: parameter {} is not of type '{ty}'.", i + 1))
}
/// "Failed to execute 'x' on 'Y'", for the running function.
pub(crate) fn call_context(vm: &mut Vm) -> String {
    let f = vm.callee;
    let owner = match &vm.heap[f].kind {
        Kind::Native(n) => n.owner,
        _ => "",
    };
    let name = vm.function_name(f).to_string();
    match name.split_once(' ') {
        Some(("get", p)) => format!("Failed to read the '{p}' property from '{owner}'"),
        Some(("set", p)) => format!("Failed to set the '{p}' property on '{owner}'"),
        _ if vm.new_target.as_obj().is_some() => format!("Failed to construct '{name}'"),
        _ if owner.is_empty() => format!("Failed to execute '{name}'"),
        _ => format!("Failed to execute '{name}' on '{owner}'"),
    }
}

/// The text of an argument; missing ones are "undefined".
pub(crate) fn text(vm: &mut Vm, args: &[Value], i: usize) -> Res<String> {
    vm.to_text(arg(args, i))
}
/// An argument that is `null` or a string.
pub(crate) fn nullable_text(vm: &mut Vm, args: &[Value], i: usize) -> Res<Option<String>> {
    match arg(args, i) {
        Value::Null | Value::Undefined => Ok(None),
        v => vm.to_text(v).map(Some),
    }
}
/// An argument where `null` means the empty string.
pub(crate) fn text_or_empty(vm: &mut Vm, args: &[Value], i: usize) -> Res<String> {
    match arg(args, i) {
        Value::Null => Ok(String::new()),
        v => vm.to_text(v),
    }
}
pub(crate) fn number(vm: &mut Vm, args: &[Value], i: usize) -> Res<f64> {
    vm.to_number(arg(args, i))
}
/// A member of a dictionary, `undefined` if there is no dictionary.
pub(crate) fn member(vm: &mut Vm, dict: Value, name: &str) -> Res {
    match dict {
        Value::Obj(o) => {
            let key = vm.heap.key(name);
            vm.get(o, key)
        }
        _ => Ok(Value::Undefined),
    }
}
pub(crate) fn flag(vm: &mut Vm, dict: Value, name: &str) -> Res<bool> {
    let v = member(vm, dict, name)?;
    Ok(vm.truthy(v))
}

pub(crate) fn string(vm: &mut Vm, s: impl Into<Str>) -> Res {
    Ok(vm.new_str(s))
}
pub(crate) fn nullable_string(vm: &mut Vm, s: Option<String>) -> Res {
    Ok(match s {
        Some(s) => vm.new_str(s),
        None => Value::Null,
    })
}

/// A `DOMException`.
pub(crate) fn dom_error(vm: &mut Vm, name: &str, message: impl Into<String>) -> Value {
    let message: String = message.into();
    if name == "QuotaExceededError" {
        let m = vm.new_str(message.as_str());
        if let Ok(e) = hosted(vm, "quotaError", &[m]) {
            return e;
        }
    }
    plain_error(vm, name, message)
}
/// The same without a class of its own for the quota, whose constructor
/// builds on this.
pub(crate) fn plain_error(vm: &mut Vm, name: &str, message: String) -> Value {
    let proto = proto(vm, c::DOM_EXCEPTION);
    let mark = vm.mark();
    let o = vm.error_object(proto, None);
    vm.keep(Value::Obj(o));
    let trace = vm.trace(format!("{name}: {message}").as_str().into());
    vm.heap[o].kind = Kind::Error(Some(Rc::new(trace)));
    let (n, m) = (vm.new_str(name), vm.new_str(message));
    let (name_key, message_key) = (js(vm).name_key, js(vm).message_key);
    for (k, v) in [(name_key, n), (message_key, m)] {
        if let Some(k) = k {
            vm.put(o, PropKey::Sym(k), v, W);
        }
    }
    vm.release(mark);
    vm.keep(Value::Obj(o));
    Value::Obj(o)
}
/// A `DOMException` that says which call failed.
pub(crate) fn failed(vm: &mut Vm, name: &str, message: &str) -> Value {
    let what = call_context(vm);
    dom_error(vm, name, format!("{what}: {message}"))
}

/// The prototype for objects of a class.
pub(crate) fn proto(vm: &mut Vm, class: u32) -> ObjId {
    ready(vm);
    js(vm).protos[class as usize]
}
/// A new object of a class.
pub(crate) fn new_object(vm: &mut Vm, class: u32, id: u64, data: Option<Rc<dyn HostData>>) -> ObjId {
    let proto = proto(vm, class);
    let o = vm.new_with(Some(proto), Kind::Platform(HostObject { class, id, data }));
    vm.keep(Value::Obj(o));
    o
}
/// A new object whose properties can come from `hooks`.
pub(crate) fn new_exotic(vm: &mut Vm, class: u32, id: u64, data: Option<Rc<dyn HostData>>) -> ObjId {
    let proto = proto(vm, class);
    let o = vm.new_with(Some(proto), Kind::Host(HostObject { class, id, data }));
    vm.keep(Value::Obj(o));
    o
}
/// The object for `new C()`, which may be a subclass.
pub(crate) fn construct(vm: &mut Vm, class: u32, id: u64, data: Option<Rc<dyn HostData>>) -> Res {
    let Value::Obj(target) = vm.new_target else {
        let name = c::CLASSES[class as usize].0;
        return Err(vm.type_error(format!(
            "Failed to construct '{name}': Please use the 'new' operator, this DOM object constructor cannot be called as a function."
        )));
    };
    let key = vm.heap.key("prototype");
    let proto = match vm.get(target, key)? {
        Value::Obj(p) => p,
        _ => proto(vm, class),
    };
    Ok(Value::Obj(vm.new_with(Some(proto), Kind::Platform(HostObject { class, id, data }))))
}

/// An object that `owner` returns every time it is asked.
pub(crate) fn same(vm: &mut Vm, owner: NodeId, purpose: u8, make: impl FnOnce(&mut Vm) -> ObjId) -> Value {
    ready(vm);
    if let Some(&o) = js(vm).same.get(&(owner.0, purpose)) {
        return Value::Obj(o);
    }
    let o = make(vm);
    js(vm).same.insert((owner.0, purpose), o);
    Value::Obj(o)
}

/// The class of a node.
fn class_of(core: &Core, n: NodeId) -> u32 {
    match &core.doc.node(n).data {
        NodeData::Document => {
            if core.is_xml(n) {
                c::XML_DOCUMENT
            } else {
                c::HTML_DOCUMENT
            }
        }
        NodeData::Fragment => c::DOCUMENT_FRAGMENT,
        NodeData::Shadow(_) => c::SHADOW_ROOT,
        NodeData::Doctype(_) => c::DOCUMENT_TYPE,
        NodeData::Text(_) if core.doc.cdata.contains(&n) => c::CDATA_SECTION,
        NodeData::Text(_) => c::TEXT,
        NodeData::Comment(_) => c::COMMENT,
        NodeData::ProcessingInstruction { .. } => c::PROCESSING_INSTRUCTION,
        NodeData::Element(e) => match e.ns {
            Namespace::Html => c::html_class(&e.name),
            Namespace::Svg => c::svg_class(&e.name),
            Namespace::MathMl => c::MATHML_ELEMENT,
            _ => c::ELEMENT,
        },
    }
}

/// The object that stands for a node.
pub(crate) fn wrap(vm: &mut Vm, n: NodeId) -> Value {
    let i = n.0 as usize;
    if let Some(o) = js(vm).wrappers.get(i) {
        return Value::Obj(*o);
    }
    // It gets the prototypes of its document's realm.
    if let Some(r) = frames::realm_of_node(vm, n).filter(|&r| r != vm.realm) {
        return frames::within(vm, r, |vm| wrap(vm, n));
    }
    if js(vm).asleep.is_some() {
        // Starting makes objects of its own.
        ready(vm);
        return wrap(vm, n);
    }
    let class = class_of(core(vm), n);
    // These have properties for their controls and what has a name.
    let make = if matches!(class, c::HTML_FORM | c::HTML_SELECT | c::HTML_DOCUMENT) { new_exotic } else { new_object };
    let o = make(vm, class, n.0 as u64, None);
    set_wrapper(vm, n, o);
    Value::Obj(o)
}
pub(crate) fn set_wrapper(vm: &mut Vm, n: NodeId, o: ObjId) {
    js(vm).wrappers[n.0 as usize] = Some(o);
}
pub(crate) fn wrap_opt(vm: &mut Vm, n: Option<NodeId>) -> Value {
    n.map_or(Value::Null, |n| wrap(vm, n))
}
pub(crate) fn wrap_all(vm: &mut Vm, nodes: &[NodeId]) -> Vec<Value> {
    nodes.iter().map(|&n| wrap(vm, n)).collect()
}

/// Calls a function of the self-hosted part.
pub(crate) fn hosted(vm: &mut Vm, name: &str, args: &[Value]) -> Res {
    ready(vm);
    match js(vm).hosted.get(name).copied() {
        Some(f) => vm.call(f, Value::Undefined, args),
        None => Err(vm.type_error(format!("{name} is not available"))),
    }
}

/// Does what changes of the document have caused: running scripts, custom
/// element reactions, notifying observers.
pub(crate) fn settle(vm: &mut Vm) {
    // What scripts cause in turn is done before they go on.
    while !core(vm).after.is_empty() {
        for a in std::mem::take(&mut core(vm).after) {
            match a {
                After::Script(n) => script::prepare(vm, n),
                After::Ahead(n, fresh) => crate::ahead::element(vm, n, fresh),
                After::Handler(n, name) => event::attribute_handler(vm, n, &name),
                After::React(n) => custom::react(vm, n),
                After::Observers => queue_observers(vm),
                After::Media(n, why) => {
                    let args = [wrap(vm, n), vm.new_str(why)];
                    if let Err(e) = hosted(vm, "mediaChanged", &args) {
                        report(vm, e);
                    }
                }
                After::Details(n, new) => {
                    let d = [wrap(vm, n), Value::Bool(new)];
                    if let Err(e) = hosted(vm, "detailsChanged", &d) {
                        report(vm, e);
                    }
                }
                After::Layer(n, gone) => {
                    let args = [wrap(vm, n), Value::Bool(gone)];
                    if let Err(e) = hosted(vm, "leftLayer", &args) {
                        report(vm, e);
                    }
                }
                After::Image(n) => {
                    let args = [wrap(vm, n)];
                    if let Err(e) = hosted(vm, "imageSoon", &args) {
                        report(vm, e);
                    }
                }
                After::Decoded(n) => {
                    let args = [wrap(vm, n)];
                    if let Err(e) = hosted(vm, "imageDecoded", &args) {
                        report(vm, e);
                    }
                }
                After::Wake(n) => drop(frames::wake(vm, n)),
                After::Margins(n) => frames::set_margins(vm, n),
                After::Lazy(n) => {
                    let realm = frames::realm_of_node(vm, n).unwrap_or(vm.realm);
                    frames::within(vm, realm, |vm| {
                        let args = [wrap(vm, n)];
                        if let Err(e) = hosted(vm, "watchLazy", &args) {
                            report(vm, e);
                        }
                    });
                }
                After::Options(n) => crate::picker::options_changed(vm, n),
                After::OptionsLater(n) => crate::picker::options_later(vm, n),
                After::Frame(n) => frames::arrived(vm, n),
                After::FrameGone(n) => frames::departed(vm, n),
            }
        }
    }
}

fn queue_observers(vm: &mut Vm) {
    if std::mem::replace(&mut js(vm).observers_queued, true) {
        return;
    }
    fn deliver(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
        js(vm).observers_queued = false;
        let slots = std::mem::take(&mut core(vm).slot_watch.signals);
        let mut waiting = Vec::new();
        for (&id, o) in &mut core(vm).observers {
            o.targets.retain(|t| t.2.is_none());
            if !o.records.is_empty() {
                waiting.push(id);
            }
        }
        for id in waiting {
            if let Err(e) = hosted(vm, "deliverMutations", &[Value::Num(id as f64)]) {
                report(vm, e);
            }
        }
        for s in slots {
            event::fire_simple(vm, event::Target::Node(s), "slotchange", true, false);
        }
        Ok(Value::Undefined)
    }
    let f = vm.new_native("", 0, deliver);
    vm.jobs.push_back(Job::Call(Value::Obj(f), Vec::new()));
}

/// Calls back into a script, reports what it throws, and lets promises
/// react if nothing else is running.
pub(crate) fn callback(vm: &mut Vm, f: Value, this: Value, args: &[Value]) -> Option<Value> {
    let r = match vm.call(f, this, args) {
        Ok(v) => Some(v),
        Err(e) => {
            js(vm).thrown += 1;
            // The window that the function is from hears of it.
            match f.as_obj().map_or(vm.realm, |f| vm.realm_of_function(f)) {
                home if home != vm.realm && frames::is_active_in(vm, home) => frames::within(vm, home, |vm| report(vm, e)),
                _ => report(vm, e),
            }
            None
        }
    };
    // While an error is reported, the script that threw it is not over.
    if js(vm).depth == 0 && !js(vm).reporting && vm.is_internal() {
        perform_checkpoint(vm);
    }
    r
}

/// Performs a microtask checkpoint, unless a script is running.
pub(crate) fn checkpoint(vm: &mut Vm) {
    if vm.is_idle() && js(vm).depth == 0 {
        perform_checkpoint(vm);
    }
}
fn perform_checkpoint(vm: &mut Vm) {
    js(vm).depth += 1;
    settle(vm);
    vitals::jobs(vm);
    js(vm).depth -= 1;
    // Transactions can be used until the task that made them is over.
    if std::mem::take(&mut js(vm).idb_fresh) {
        if let Err(e) = hosted(vm, "idbSettle", &[]) {
            report(vm, e);
        }
    }
    for e in std::mem::take(&mut vm.uncaught) {
        report(vm, e);
    }
    for p in std::mem::take(&mut vm.unhandled) {
        let Some(promise) = vm.promise(p).filter(|p| !p.handled) else { continue };
        let reason = promise.value;
        window::unhandled_rejection(vm, p, reason);
    }
}

fn illegal_constructor(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
    Err(vm.type_error("Illegal constructor"))
}

fn get_reflected(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let n = element(vm, this)?;
    let Value::Num(i) = vm.captured(0) else { return Ok(Value::Undefined) };
    let core = core(vm);
    let (name, how) = core.js.reflected[i as usize];
    let v = core.doc.attr(n, name);
    Ok(match how {
        Reflect::Flag => Value::Bool(v.is_some()),
        Reflect::Int(d) => Value::Num(v.and_then(html::parse_int).unwrap_or(d) as f64),
        Reflect::Count(d) => Value::Num(v.and_then(html::parse_int).filter(|i| *i >= matches!(name, "cols" | "rows" | "size") as i32).unwrap_or(d) as f64),
        Reflect::Clamped(lo, d, hi) => Value::Num(v.and_then(html::parse_whole).filter(|i| *i >= 0).map_or(d, |i| i.clamp(lo, hi)) as f64),
        Reflect::Float(d) => Value::Num(v.and_then(html::parse_float).filter(|x| x.is_finite()).unwrap_or(d)),
        Reflect::Text => {
            let v = v.unwrap_or("").to_string();
            vm.new_str(v)
        }
        Reflect::Nullable => {
            let v = v.map(str::to_string);
            return nullable_string(vm, v);
        }
        Reflect::Cors => {
            let k = v.map(|v| if v.eq_ignore_ascii_case("use-credentials") { "use-credentials" } else { "anonymous" }.to_string());
            return nullable_string(vm, k);
        }
        Reflect::Url => {
            let v = v.unwrap_or("");
            let url = if name == "action" || name == "formaction" {
                if v.is_empty() { core.url.to_string() } else { core.resolve(v).map_or(v.to_string(), |u| u.to_string()) }
            } else if core.doc.attr(n, name).is_none() {
                String::new()
            } else {
                core.resolve(v).map_or(v.to_string(), |u| u.to_string())
            };
            vm.new_str(url)
        }
        Reflect::Keyword(known, missing, invalid) => {
            let k = match v {
                None => missing,
                Some(v) => known.iter().find(|k| k.eq_ignore_ascii_case(v)).copied().unwrap_or(invalid),
            };
            vm.new_str(k)
        }
    })
}

/// The text of a value for a place where text can turn into code.
pub(crate) fn trusted(vm: &mut Vm, v: Value, kind: &str, sink: &str) -> Res<String> {
    if crate::policy::trusted_state(&core(vm).rules.csp) == 0 {
        return vm.to_text(v);
    }
    let mark = vm.mark();
    vm.keep(v);
    let (k, s) = (vm.new_str(kind), vm.new_str(sink));
    vm.keep(k);
    vm.keep(s);
    let r = hosted(vm, "trust", &[k, v, s]);
    vm.release(mark);
    Ok(vm.text(r?).to_string())
}
/// The same for markup, for which a policy can have a sanitizer as well.
/// Gives the text, the sanitizer and whether scripts in it run.
pub(crate) fn trusted_markup(vm: &mut Vm, v: Value, sink: &str, runs: bool) -> Res<(String, Option<Rc<rustium_html::sieve::Sieve>>, bool)> {
    if crate::policy::trusted_state(&core(vm).rules.csp) == 0 {
        return Ok((vm.to_text(v)?, None, runs));
    }
    let mark = vm.mark();
    vm.keep(v);
    let s = vm.new_str(sink);
    vm.keep(s);
    let r = hosted(vm, "trustMarkup", &[v, s, Value::Bool(runs)]);
    vm.release(mark);
    let l = vm.array_like(r?)?;
    let html = vm.text(l[0]).to_string();
    let sieve = if l[1].is_nullish() { None } else { Some(vm.text(l[1]).to_string()) };
    let sieve = sieve.map(|k| markup::sieve(core(vm), &k));
    let runs = vm.truthy(l[2]);
    Ok((html, sieve, runs))
}
/// The kind of value that an attribute needs, with the name of the place.
pub(crate) fn trusted_attribute(of: Namespace, element: &str, ns: Namespace, name: &str) -> Option<(&'static str, String)> {
    let (html, svg) = (of == Namespace::Html, of == Namespace::Svg);
    if (html || svg || of == Namespace::MathMl) && ns == Namespace::Null && name.starts_with("on") && event::is_handler(&name[2..]) {
        return Some(("TrustedScript", format!("Element {name}")));
    }
    Some(match (element, name) {
        ("iframe", "srcdoc") if html && ns == Namespace::Null => ("TrustedHTML", "HTMLIFrameElement srcdoc".into()),
        ("script", "src") if html && ns == Namespace::Null => ("TrustedScriptURL", "HTMLScriptElement src".into()),
        ("script", "href" | "xlink:href") if svg && matches!(ns, Namespace::Null | Namespace::XLink) => ("TrustedScriptURL", "SVGScriptElement href".into()),
        _ => return None,
    })
}
/// The text for an attribute, which may have to be a trusted one.
pub(crate) fn trusted_value(vm: &mut Vm, n: NodeId, ns: Namespace, name: &str, v: Value) -> Res<String> {
    if crate::policy::trusted_state(&core(vm).rules.csp) == 0 {
        return vm.to_text(v);
    }
    let sink = core(vm).doc.element(n).and_then(|e| trusted_attribute(e.ns, &e.name, ns, name));
    match sink {
        Some((kind, sink)) => trusted(vm, v, kind, &sink),
        None => vm.to_text(v),
    }
}

fn set_reflected(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let n = element(vm, this)?;
    let Value::Num(i) = vm.captured(0) else { return Ok(Value::Undefined) };
    let (name, how) = js(vm).reflected[i as usize];
    let v = arg(args, 0);
    let value = match how {
        Reflect::Flag => vm.truthy(v).then(String::new),
        Reflect::Int(_) => Some(vm.to_int32(v)?.to_string()),
        Reflect::Count(-1) => {
            let n = vm.to_int32(v)?;
            if n < 0 {
                return Err(failed(vm, "IndexSizeError", &format!("The value provided ({n}) is not positive or 0.")));
            }
            Some(n.to_string())
        }
        Reflect::Text if matches!(v, Value::Null) && matches!(name, "bgcolor" | "text" | "link" | "alink" | "vlink" | "cellpadding" | "cellspacing" | "marginheight" | "marginwidth") || matches!((v, name), (Value::Null, "color")) && core(vm).doc.is_html(n, "font") || matches!((v, name), (Value::Null, "border")) && !core(vm).doc.is_html(n, "table") => {
            Some(String::new())
        }
        Reflect::Count(d) | Reflect::Clamped(_, d, _) => {
            let n = vm.to_uint32(v)?;
            if n == 0 && d == 20 && name == "size" {
                return Err(failed(vm, "IndexSizeError", "The value provided is 0, which is an invalid size."));
            }
            let odd = n > i32::MAX as u32 || n == 0 && matches!(name, "cols" | "rows");
            Some(if odd { d.to_string() } else { n.to_string() })
        }
        Reflect::Float(_) => Some(rustium_js::number::to_string(vm.to_number(v)?)),
        Reflect::Nullable | Reflect::Cors if v.is_nullish() => None,
        _ => Some(trusted_value(vm, n, Namespace::Null, name, v)?),
    };
    match value {
        Some(v) => core(vm).set_attribute(n, name, &v),
        None => drop(core(vm).remove_attribute(n, Namespace::Null, name)),
    }
    settle(vm);
    Ok(Value::Undefined)
}

pub(crate) fn define(vm: &mut Vm, o: ObjId, owner: &'static str, members: &'static [M], ctor: Option<ObjId>) {
    define_for(vm, o, owner, 0, members, ctor)
}
/// Members that only work on objects of a class, unless that is 0.
fn define_for(vm: &mut Vm, o: ObjId, owner: &'static str, class: u32, members: &'static [M], ctor: Option<ObjId>) {
    let native = |vm: &mut Vm, name: String, required: u8, f: Native| {
        let m = vm.new_native(name.as_str(), required as u32, f);
        if let Kind::Native(n) = &mut vm.heap[m].kind {
            (n.owner, n.required, n.guard) = (owner, required, class);
        }
        Value::Obj(m)
    };
    for m in members {
        match *m {
            M::Get(name, get) => {
                let g = native(vm, format!("get {name}"), 0, get);
                let v = vm.accessor(g, Value::Undefined);
                let key = vm.heap.key(name);
                vm.put(o, key, v, E | C | ACCESSOR);
            }
            M::GetSet(name, get, set) => {
                let g = native(vm, format!("get {name}"), 0, get);
                let s = native(vm, format!("set {name}"), 1, set);
                let v = vm.accessor(g, s);
                let key = vm.heap.key(name);
                vm.put(o, key, v, E | C | ACCESSOR);
            }
            M::Attr(name, attribute, how) => {
                let i = js(vm).reflected.len() as f64;
                js(vm).reflected.push((attribute, how));
                let g = native(vm, format!("get {name}"), 0, get_reflected);
                let s = native(vm, format!("set {name}"), 1, set_reflected);
                for f in [g, s] {
                    if let Some(Kind::Native(n)) = f.as_obj().map(|f| &mut vm.heap[f].kind) {
                        n.data.push(Value::Num(i));
                    }
                }
                let v = vm.accessor(g, s);
                let key = vm.heap.key(name);
                vm.put(o, key, v, E | C | ACCESSOR);
            }
            M::Fn(name, required, f) => {
                let f = native(vm, name.to_string(), required, f);
                // These say in a promise what is wrong.
                if let Some(Kind::Native(n)) = f.as_obj().map(|f| &mut vm.heap[f].kind).filter(|_| name.starts_with("scroll")) {
                    n.guard = 0;
                }
                let key = vm.heap.key(name);
                vm.put(o, key, f, WEC);
            }
            M::Static(name, required, f) => {
                let f = native(vm, name.to_string(), required, f);
                if let Some(Kind::Native(n)) = f.as_obj().map(|f| &mut vm.heap[f].kind) {
                    n.guard = 0;
                }
                let key = vm.heap.key(name);
                vm.put(ctor.unwrap_or(o), key, f, WEC);
            }
            M::Const(name, v) => {
                for o in [Some(o), ctor].into_iter().flatten() {
                    vm.constant(o, name, Value::Num(v as f64), E);
                }
            }
        }
    }
}

const BOOT: &str = concat!(
    include_str!("boot/0-tools.js"),
    include_str!("boot/1-streams.js"),
    include_str!("boot/1-fetch.js"),
    include_str!("boot/1-trusted.js"),
    include_str!("boot/2-typed.js"),
    include_str!("boot/2-window.js"),
    include_str!("boot/2-performance.js"),
    include_str!("boot/2-transfer.js"),
    include_str!("boot/2-canvas.js"),
    include_str!("boot/3-dom.js"),
    include_str!("boot/3-markup.js"),
    include_str!("boot/3-popover.js"),
    include_str!("boot/4-interest.js"),
    include_str!("boot/4-small.js"),
    include_str!("boot/3-navigation.js"),
    include_str!("boot/3-media.js"),
    include_str!("boot/3-tracks.js"),
    include_str!("boot/4-svg.js"),
    include_str!("boot/4-highlight.js"),
    include_str!("boot/5-animation.js"),
    include_str!("boot/5-idb.js"),
    include_str!("boot/5-caches.js"),
    include_str!("boot/6-service.js"),
    include_str!("boot/6-worker.js"),
    include_str!("boot/6-capture.js"),
    include_str!("boot/7-audio.js"),
);
/// A script that only runs once a page looks for something in it.
struct Part {
    source: &'static str,
    url: &'static str,
    /// Whether workers have it as well.
    everywhere: bool,
    /// The names that it puts on the global object.
    names: &'static [&'static str],
    /// Those that only secure pages have.
    secure: &'static [&'static str],
}
const PARTS: &[Part] = &[
    Part {
        source: include_str!("boot/webgl.js"),
        url: "internal:webgl.js",
        everywhere: true,
        names: &[
            "WebGLObject", "WebGLBuffer", "WebGLFramebuffer", "WebGLProgram", "WebGLQuery", "WebGLRenderbuffer", "WebGLSampler",
            "WebGLShader", "WebGLSync", "WebGLTexture", "WebGLTransformFeedback", "WebGLVertexArrayObject", "WebGLUniformLocation",
            "WebGLActiveInfo", "WebGLShaderPrecisionFormat", "WebGLContextEvent", "WebGLRenderingContext", "WebGL2RenderingContext",
        ],
        secure: &[],
    },
    Part { source: include_str!("boot/record.js"), url: "internal:record.js", everywhere: false, names: &["MediaRecorder", "BlobEvent"], secure: &[] },
    Part {
        source: include_str!("boot/platform.js"),
        url: "internal:platform.js",
        everywhere: true,
        names: &["URLPattern", "Scheduler", "TaskController", "TaskSignal", "TaskPriorityChangeEvent", "MediaCapabilities"],
        secure: &["Lock", "LockManager", "StorageManager", "NavigatorUAData", "CookieStore", "CookieChangeEvent"],
    },
    Part {
        source: include_str!("boot/device.js"),
        url: "internal:device.js",
        everywhere: false,
        names: &[
            "NetworkInformation", "Gamepad", "GamepadButton", "GamepadEvent", "GamepadHapticActuator", "MediaSession", "MediaMetadata",
            "ChapterInformation", "Geolocation", "GeolocationCoordinates", "GeolocationPosition", "GeolocationPositionError", "Plugin",
            "PluginArray", "MimeType", "MimeTypeArray", "SpeechSynthesis", "SpeechSynthesisUtterance", "SpeechSynthesisVoice",
            "SpeechSynthesisEvent", "SpeechSynthesisErrorEvent", "SpeechRecognition", "SpeechGrammar", "SpeechGrammarList",
            "SpeechRecognitionEvent", "SpeechRecognitionErrorEvent", "webkitSpeechRecognition",
            "webkitSpeechGrammar", "webkitSpeechGrammarList", "webkitSpeechRecognitionError", "webkitSpeechRecognitionEvent",
            "ClipboardChangeEvent", "Touch", "TouchList", "TextEvent", "RemotePlayback", "InputDeviceCapabilities", "Scheduling", "Ink",
            "DelegatedInkTrailPresenter", "DeviceMotionEvent", "DeviceMotionEventAcceleration", "DeviceMotionEventRotationRate",
            "DeviceOrientationEvent", "External", "VideoPlaybackQuality", "FeaturePolicy", "PermissionsPolicy",
        ],
        secure: &[
            "BatteryManager", "WakeLock", "WakeLockSentinel", "Credential", "CredentialsContainer", "PasswordCredential",
            "FederatedCredential", "PublicKeyCredential", "AuthenticatorResponse", "AuthenticatorAttestationResponse",
            "AuthenticatorAssertionResponse", "Keyboard", "KeyboardLayoutMap", "VirtualKeyboard", "VirtualKeyboardGeometryChangeEvent",
            "ClipboardItem", "IdleDetector", "SpeechRecognitionPhrase", "DevicePosture",
        ],
    },
    Part { source: include_str!("boot/notify.js"), url: "internal:notify.js", everywhere: true, names: &["Notification"], secure: &[] },
    Part { source: include_str!("boot/observable.js"), url: "internal:observable.js", everywhere: true, names: &["Observable", "Subscriber"], secure: &[] },
    Part {
        source: include_str!("boot/vitals.js"),
        url: "internal:vitals.js",
        everywhere: false,
        names: &[
            "PerformancePaintTiming", "LargestContentfulPaint", "PerformanceElementTiming", "LayoutShift", "LayoutShiftAttribution",
            "PerformanceEventTiming", "EventCounts", "PerformanceLongTaskTiming", "TaskAttributionTiming",
            "PerformanceLongAnimationFrameTiming", "PerformanceScriptTiming", "VisibilityStateEntry",
        ],
        secure: &[],
    },
    Part {
        source: include_str!("boot/files.js"),
        url: "internal:files.js",
        everywhere: true,
        names: &[],
        secure: &[
            "FileSystemHandle", "FileSystemFileHandle", "FileSystemDirectoryHandle", "FileSystemWritableFileStream", "FileSystemSyncAccessHandle",
            "FileSystemObserver", "StorageBucket", "StorageBucketManager",
        ],
    },
    Part {
        source: include_str!("boot/edit.js"),
        url: "internal:edit.js",
        everywhere: false,
        names: &["EditContext", "TextUpdateEvent", "TextFormat", "TextFormatUpdateEvent", "CharacterBoundsUpdateEvent"],
        secure: &[],
    },
    Part {
        source: include_str!("boot/transition.js"),
        url: "internal:transition.js",
        everywhere: false,
        names: &["ViewTransition", "ViewTransitionTypeSet", "CSSViewTransitionRule"],
        secure: &[],
    },
    Part { source: include_str!("boot/makers.js"), url: "internal:makers.js", everywhere: true, names: &[], secure: &[] },
    Part {
        source: include_str!("boot/ports.js"),
        url: "internal:ports.js",
        everywhere: true,
        names: &[
            "PushManager", "PushSubscription", "PushSubscriptionOptions", "SyncManager", "PeriodicSyncManager", "BackgroundFetchManager",
            "BackgroundFetchRecord", "BackgroundFetchRegistration",
        ],
        secure: &[
            "USB", "USBDevice", "USBConfiguration", "USBInterface", "USBAlternateInterface", "USBEndpoint", "USBInTransferResult",
            "USBOutTransferResult", "USBIsochronousInTransferPacket", "USBIsochronousInTransferResult", "USBIsochronousOutTransferPacket",
            "USBIsochronousOutTransferResult", "HID", "HIDDevice", "Serial", "SerialPort", "PressureRecord", "PressureObserver",
            "CookieStoreManager", "PaymentManager", "USBConnectionEvent", "HIDConnectionEvent", "HIDInputReportEvent",
        ],
    },
    Part { source: include_str!("boot/wire.js"), url: "internal:wire.js", everywhere: true, names: &["WebSocketError", "WebSocketStream"], secure: &["FetchLaterResult"] },
    Part {
        source: include_str!("boot/offers.js"),
        url: "internal:offers.js",
        everywhere: false,
        names: &[
            "NotRestoredReasonDetails", "NotRestoredReasons", "PerformanceTimingConfidence", "PerformanceSoftNavigation",
            "InteractionContentfulPaint", "Viewport", "DOMError", "MediaStreamEvent", "BeforeInstallPromptEvent", "BluetoothUUID",
            "LaunchQueue", "LaunchParams", "WindowControlsOverlay", "CrashReportContext", "Profiler", "CropTarget", "RestrictionTarget",
            "InstallResultEvent",
        ],
        secure: &[
            "Sensor", "Accelerometer", "GravitySensor", "LinearAccelerationSensor", "Gyroscope", "OrientationSensor",
            "AbsoluteOrientationSensor", "RelativeOrientationSensor", "Bluetooth", "BluetoothDevice", "BluetoothRemoteGATTServer",
            "BluetoothRemoteGATTService", "BluetoothRemoteGATTCharacteristic", "BluetoothRemoteGATTDescriptor",
            "BluetoothCharacteristicProperties", "MIDIAccess", "MIDIPort", "MIDIInput", "MIDIOutput", "MIDIInputMap", "MIDIOutputMap",
            "XRLayer", "XRCompositionLayer", "XRCubeLayer", "XRCylinderLayer", "XREquirectLayer", "XRProjectionLayer", "XRQuadLayer",
            "XRAnchor", "XRAnchorSet", "XRDepthInformation", "XRCPUDepthInformation", "XRWebGLDepthInformation", "XRCamera", "XRHand",
            "XRHitTestResult", "XRHitTestSource", "XRTransientInputHitTestResult", "XRTransientInputHitTestSource", "XRInputSource",
            "XRInputSourceArray", "XRJointSpace", "XRJointPose", "XRLightEstimate", "XRLightProbe", "XRPlane", "XRPlaneSet", "XRSubImage",
            "XRWebGLSubImage", "XRBoundedReferenceSpace", "XRDOMOverlayState", "XRWebGLBinding", "XRSystem", "XRRigidTransform", "XRRay",
            "XRSpace", "XRReferenceSpace", "XRPose", "XRViewerPose", "XRView", "XRViewport", "XRRenderState", "XRFrame", "XRSession",
            "XRWebGLLayer", "Presentation", "PresentationRequest", "PresentationAvailability", "PresentationConnection", "PresentationReceiver",
            "PresentationConnectionList", "PaymentRequest", "PaymentResponse", "PaymentAddress", "PaymentRequestUpdateEvent",
            "PaymentMethodChangeEvent", "EyeDropper", "ScreenDetails", "ScreenDetailed", "NavigatorLogin", "NavigatorManagedData", "Translator",
            "LanguageDetector", "LanguageModel", "Summarizer", "CreateMonitor", "SensorErrorEvent", "MIDIConnectionEvent", "MIDIMessageEvent",
            "XRSessionEvent", "XRInputSourceEvent", "XRInputSourcesChangeEvent", "XRReferenceSpaceEvent", "XRLayerEvent",
            "XRVisibilityMaskChangeEvent", "PresentationConnectionAvailableEvent", "PresentationConnectionCloseEvent", "OTPCredential",
            "BrowserCaptureMediaStreamTrack", "FontData", "CaptureController",
        ],
    },
    Part {
        source: include_str!("boot/codecs.js"),
        url: "internal:codecs.js",
        everywhere: true,
        names: &["VideoFrame", "VideoColorSpace", "AudioData", "EncodedAudioChunk", "EncodedVideoChunk"],
        secure: &[
            "AudioDecoder", "VideoDecoder", "AudioEncoder", "VideoEncoder", "ImageDecoder", "ImageTrackList", "ImageTrack",
            "MediaStreamTrackProcessor", "MediaStreamTrackGenerator",
        ],
    },
    Part {
        source: include_str!("boot/float.js"),
        url: "internal:float.js",
        everywhere: false,
        names: &["PictureInPictureWindow", "PictureInPictureEvent"],
        secure: &["DocumentPictureInPicture", "DocumentPictureInPictureEvent"],
    },
    Part {
        source: include_str!("boot/keys.js"),
        url: "internal:keys.js",
        everywhere: false,
        names: &["MediaEncryptedEvent"],
        secure: &["MediaKeyMessageEvent", "MediaKeySystemAccess", "MediaKeys", "MediaKeySession", "MediaKeyStatusMap"],
    },
    Part {
        source: include_str!("boot/calls.js"),
        url: "internal:calls.js",
        everywhere: false,
        names: &[
            "RTCError", "RTCIceCandidate", "RTCSessionDescription", "RTCCertificate", "RTCErrorEvent", "RTCPeerConnectionIceEvent", "RTCPeerConnectionIceErrorEvent", "RTCDataChannelEvent", "RTCTrackEvent",
            "RTCDTMFToneChangeEvent", "RTCIceTransport", "RTCDtlsTransport", "RTCSctpTransport", "RTCPeerConnection", "RTCRtpSender", "RTCRtpReceiver", "RTCRtpTransceiver",
            "RTCDTMFSender", "RTCStatsReport", "webkitRTCPeerConnection", "RTCIceCandidatePair",
        ],
        secure: &[],
    },
    Part {
        source: include_str!("boot/through.js"),
        url: "internal:through.js",
        everywhere: true,
        names: &["RTCDataChannel", "RTCEncodedVideoFrame", "RTCEncodedAudioFrame", "RTCRtpScriptTransform", "RTCRtpScriptTransformer", "RTCTransformEvent", "KeyFrameRequestEvent"],
        secure: &[],
    },
    Part {
        source: include_str!("boot/gpu.js"),
        url: "internal:gpu.js",
        everywhere: true,
        names: &[],
        secure: &[
            "GPU", "GPUAdapter", "GPUAdapterInfo", "GPUBindGroup", "GPUBindGroupLayout", "GPUBuffer", "GPUBufferUsage", "GPUCanvasContext", "GPUColorWrite", "GPUCommandBuffer",
            "GPUCommandEncoder", "GPUCompilationInfo", "GPUCompilationMessage", "GPUComputePassEncoder", "GPUComputePipeline", "GPUDevice", "GPUDeviceLostInfo", "GPUError",
            "GPUExternalTexture", "GPUInternalError", "GPUMapMode", "GPUOutOfMemoryError", "GPUPipelineError", "GPUPipelineLayout", "GPUQuerySet", "GPUQueue", "GPURenderBundle",
            "GPURenderBundleEncoder", "GPURenderPassEncoder", "GPURenderPipeline", "GPUSampler", "GPUShaderModule", "GPUShaderStage", "GPUSupportedFeatures", "GPUSupportedLimits",
            "GPUTexture", "GPUTextureUsage", "GPUTextureView", "GPUUncapturedErrorEvent", "GPUValidationError", "WGSLLanguageFeatures",
        ],
    },
    Part {
        source: include_str!("boot/carry.js"),
        url: "internal:carry.js",
        everywhere: true,
        names: &[],
        secure: &[
            "WebTransport", "WebTransportBidirectionalStream", "WebTransportDatagramDuplexStream", "WebTransportDatagramsWritable", "WebTransportError",
            "WebTransportReceiveStream", "WebTransportSendGroup", "WebTransportSendStream",
        ],
    },
    Part { source: include_str!("boot/crypto.js"), url: "internal:crypto.js", everywhere: true, names: &["Crypto"], secure: &["CryptoKey", "SubtleCrypto"] },
    Part {
        source: include_str!("boot/audio.js"),
        url: "internal:audio.js",
        everywhere: false,
        names: &[
            "BaseAudioContext", "AudioContext", "OfflineAudioContext", "OfflineAudioCompletionEvent", "AudioProcessingEvent", "AudioBuffer",
            "AudioParam", "AudioNode", "AudioDestinationNode", "AudioListener", "GainNode", "DelayNode", "StereoPannerNode", "ChannelMergerNode",
            "ChannelSplitterNode", "BiquadFilterNode", "IIRFilterNode", "DynamicsCompressorNode", "ConvolverNode", "WaveShaperNode", "AnalyserNode",
            "PannerNode", "AudioScheduledSourceNode", "ConstantSourceNode", "OscillatorNode", "PeriodicWave", "AudioBufferSourceNode",
            "ScriptProcessorNode", "MediaElementAudioSourceNode", "MediaStreamAudioSourceNode", "MediaStreamAudioDestinationNode",
            "AudioWorkletNode", "AudioParamMap", "AudioSinkInfo",
        ],
        secure: &["Worklet", "AudioWorklet", "AudioPlaybackStats"],
    },
    Part {
        source: include_str!("boot/idb.js"),
        url: "internal:idb.js",
        everywhere: true,
        names: &[
            "IDBKeyRange", "IDBRecord", "IDBRequest", "IDBOpenDBRequest", "IDBVersionChangeEvent", "IDBTransaction", "IDBDatabase",
            "IDBObjectStore", "IDBIndex", "IDBCursor", "IDBCursorWithValue", "IDBFactory",
        ],
        secure: &[],
    },
];
/// Names in parts that workers do not have, or only some of them.
const NOT_IN_WORKERS: &[&str] = &[
    "CookieChangeEvent", "FetchLaterResult", "HID", "HIDDevice", "HIDConnectionEvent", "HIDInputReportEvent", "CookieStoreManager", "PaymentManager",
    "PeriodicSyncManager", "CookieStore", "MediaStreamTrackProcessor", "MediaStreamTrackGenerator",
    "RTCRtpScriptTransform",
];
/// Names that only they have.
const ONLY_IN_WORKERS: &[&str] = &["RTCRtpScriptTransformer", "RTCTransformEvent", "KeyFrameRequestEvent"];
/// Those of them that service workers do have.
const FOR_SERVICE: &[&str] = &["HID", "HIDDevice", "HIDConnectionEvent", "HIDInputReportEvent", "CookieStoreManager", "PaymentManager", "PeriodicSyncManager", "CookieStore"];

/// Announces what the parts have.
fn announce(vm: &mut Vm) {
    let global = vm.global;
    let (worker, secure) = (core(vm).worker.is_some(), core(vm).is_secure());
    let (dedicated, serves) = core(vm).worker.as_ref().map_or((false, false), |w| (!w.shared && w.service.is_none(), w.service.is_some()));
    for (i, p) in PARTS.iter().enumerate().filter(|p| !worker || p.1.everywhere && (dedicated || !matches!(p.1.url, "internal:codecs.js" | "internal:through.js"))) {
        for name in p.names.iter().chain(p.secure.iter().filter(|_| secure)) {
            if !worker && ONLY_IN_WORKERS.contains(name) {
                continue;
            }
            if worker && NOT_IN_WORKERS.contains(name) && !(serves && FOR_SERVICE.contains(name)) {
                continue;
            }
            if *name == "FileSystemSyncAccessHandle" && !dedicated || serves && (name.starts_with("USB") || name.starts_with("Serial")) || matches!(*name, "FileSystemObserver" | "PressureObserver" | "PressureRecord") && serves {
                continue;
            }
            let key = vm.heap.key(name);
            vm.put(global, key, Value::Empty, WC);
            js(vm).later.insert(key, i);
        }
    }
}
/// Runs the part that has a property of the global object.
fn materialize(vm: &mut Vm, o: ObjId, key: PropKey) -> Value {
    let owner = (0..vm.parked.len() as u32).find(|&r| r != vm.realm && vm.parked[r as usize].global == o).unwrap_or(vm.realm);
    frames::within(vm, owner, |vm| {
        if let Some(i) = js(vm).later.get(&key).copied() {
            run_part(vm, i);
        }
        let shape = vm.heap[o].shape;
        let slot = vm.heap.shapes.find(shape, key).map(|s| vm.heap[o].slots[s.0]);
        slot.filter(|v| !v.is_empty()).unwrap_or(Value::Undefined)
    })
}
fn run_part(vm: &mut Vm, i: usize) {
    js(vm).later.retain(|_, p| *p != i);
    let mark = vm.mark();
    if let Err(e) = hosted(vm, "part", &[Value::Num(i as f64)]) {
        let e = vm.error_text(e);
        eprintln!("rustium: {} failed to start: {e}", PARTS[i].url);
    }
    vm.release(mark);
}

/// Makes sure that the current realm has the interfaces of the web. Frames
/// get them when a script first looks at them, which may be never.
pub(crate) fn ready(vm: &mut Vm) {
    let Some(made) = js(vm).asleep.take() else { return };
    install(vm);
    frames::dress(vm);
    for t in made {
        window::timed(vm, t);
    }
}
/// Gives a new world the interfaces of the web.
thread_local!(static READY: std::cell::RefCell<Option<Box<Vm>>> = const { std::cell::RefCell::new(None) });
/// Does some of the work for the next page on this thread while there is
/// nothing else to do, as when its document is on the way.
pub fn prepare() {
    READY.with_borrow_mut(|r| {
        r.get_or_insert_with(|| {
            let mut vm = Box::new(Vm::new());
            vm.prepare_internal(BOOT, "internal:boot.js");
            vm
        });
    });
}
pub(crate) fn new_vm() -> Box<Vm> {
    READY.take().unwrap_or_else(|| Box::new(Vm::new()))
}

pub(crate) fn install(vm: &mut Vm) {
    // A running script may be making this world for a frame.
    let mark = vm.mark();
    vm.hooks.trace = Some(trace);
    vm.hooks.probes = Some(frames::probes);
    vm.hooks.swept = Some(swept);
    vm.hooks.get_own = Some(collection::get_own);
    vm.hooks.set = Some(collection::set);
    vm.hooks.define = Some(frames::define);
    vm.hooks.foreign = Some(|vm, o| frames::is_foreign(vm, o));
    vm.hooks.denied = Some(frames::blocked);
    vm.hooks.realm_of = Some(frames::realm_of);
    vm.hooks.switched = Some(frames::switched);
    vm.hooks.delete = Some(collection::delete);
    vm.hooks.own_keys = Some(collection::own_keys);
    vm.hooks.import = Some(script::import);
    vm.hooks.materialize = Some(materialize);
    vm.hooks.code_text = Some(|vm, v| {
        let r = hosted(vm, "codeText", &[v]).ok()?;
        matches!(r, Value::Str(_)).then(|| vm.text(r).to_string())
    });
    vm.hooks.code = Some(|vm, args, text, eval| {
        let plain = args.iter().all(|a| !matches!(a, Value::Obj(_)));
        let mut other = None;
        if eval && !plain || crate::policy::trusted_state(&core(vm).rules.csp) > 0 {
            let mark = vm.mark();
            let l = Value::Obj(vm.new_array(args.to_vec()));
            vm.keep(l);
            let t = vm.new_str(text);
            vm.keep(t);
            let r = hosted(vm, "trustCode", &[l, t, Value::Num(if eval { 0.0 } else { 1.0 })]);
            vm.release(mark);
            match r? {
                Value::Null => return Ok(None),
                Value::Undefined => {}
                v => other = Some(vm.text(v).to_string()),
            }
        }
        let text = other.as_deref().unwrap_or(text);
        let c = core(vm);
        if c.rules.csp.is_empty() {
            return Ok(other);
        }
        let r = crate::policy::allows_eval(&c.rules.csp, &c.violations, text);
        let at = vm.position();
        core(vm).tell_violations(at);
        let text = text.to_string();
        let _ = text;
        match r {
            Ok(()) => Ok(other),
            Err(p) => Err(vm.make_error(P::EvalError, format!("Refused to evaluate a string as JavaScript because 'unsafe-eval' is not an allowed source of script in the following Content Security Policy directive: \"{p}\"."))),
        }
    });
    vm.hooks.wasm = Some(|vm| {
        let c = core(vm);
        if c.rules.csp.is_empty() {
            return None;
        }
        let r = crate::policy::allows_wasm(&c.rules.csp, &c.violations);
        let at = vm.position();
        core(vm).tell_violations(at);
        r.err().map(|p| format!("Refused to compile or instantiate WebAssembly module because neither 'wasm-eval' nor 'unsafe-eval' is an allowed source of script in the following Content Security Policy directive: \"{p}\""))
    });
    vm.hooks.import_meta = Some(script::import_meta);
    // Exceptions keep what they are in other realms.
    let known = vm.parked.first().and_then(|r| r.host.as_ref()?.downcast_ref::<Core>());
    let (n, m) = match known.and_then(|c| c.js.name_key.zip(c.js.message_key)) {
        Some(k) => k,
        None => (vm.heap.new_symbol(Some("name".into()), true), vm.heap.new_symbol(Some("message".into()), true)),
    };
    (js(vm).name_key, js(vm).message_key) = (Some(n), Some(m));

    vm.stress = false;
    let object = vm.p(P::Object);
    let function = vm.p(P::Function);
    let mut defs: HashMap<u32, Vec<&'static Def>> = HashMap::default();
    let all = [event::DEFS, node::DEFS, html::DEFS, collection::DEFS, css::DEFS, geometry::DEFS, range::DEFS, canvas::DEFS, window::DEFS];
    for d in all.into_iter().flatten() {
        defs.entry(d.class).or_default().push(d);
    }
    vm.is_class = c::is_a;
    js(vm).protos = vec![object];
    js(vm).ctors = vec![function];
    let global = vm.global;
    for (i, &(name, parent)) in c::CLASSES.iter().enumerate().skip(1) {
        let i = i as u32;
        let parent_proto = match i {
            c::DOM_EXCEPTION => vm.p(P::Error),
            _ => js(vm).protos[parent as usize],
        };
        let parent_ctor = js(vm).ctors[parent as usize];
        let proto = vm.new_prototype(Some(parent_proto));
        let own = defs.remove(&i).unwrap_or_default();
        let (required, f) = match own.iter().find_map(|d| d.ctor) {
            Some(x) => x,
            None if i == c::BEFORE_UNLOAD_EVENT => (0, illegal_constructor as Native),
            None if c::is_event(i) => (if matches!(i, c::FORM_DATA_EVENT | c::PROMISE_REJECTION_EVENT) { 2 } else { 1 }, event::construct as Native),
            None if c::is_a(i, c::HTML_ELEMENT) => (0, custom::construct as Native),
            None => (0, illegal_constructor as Native),
        };
        let ctor = vm.new_native_with(name, required as u32, f, vec![Value::Num(i as f64)], true);
        if let Kind::Native(n) = &mut vm.heap[ctor].kind {
            n.required = required;
        }
        vm.force_proto(ctor, Some(parent_ctor));
        js(vm).protos.push(proto);
        js(vm).ctors.push(ctor);
        vm.link_class(ctor, proto);
        vm.constant(global, name, ctor, WC);
        for d in own {
            // Functions of the window go without an object as well, and both
            // kinds of canvas share theirs.
            let class = if matches!(i, c::EVENT_TARGET | c::WINDOW | c::DOM_EXCEPTION | c::CANVAS_2D) { 0 } else { i };
            define_for(vm, proto, name, class, d.members, Some(ctor));
        }
        vm.tag(proto, name);
    }
    event::install(vm);
    node::install(vm);
    html::install(vm);
    collection::install(vm);
    window::install(vm);
    let natives = vm.new_object();
    vm.permanent.push(Value::Obj(natives));
    window::natives(vm, natives);
    css::natives(vm, natives);
    geometry::natives(vm, natives);
    canvas::natives(vm, natives);
    motion::natives(vm, natives);
    markup::natives(vm, natives);
    range::natives(vm, natives);
    worker::natives(vm, natives);
    streams::natives(vm, natives);
    media::natives(vm, natives);
    capture::natives(vm, natives);
    codecs::natives(vm, natives);
    rtc::natives(vm, natives);
    gpu::natives(vm, natives);
    locks::natives(vm, natives);
    carry::natives(vm, natives);
    device::natives(vm, natives);
    vitals::natives(vm, natives);
    idb::natives(vm, natives);
    caches::natives(vm, natives);
    files::natives(vm, natives);
    service::natives(vm, natives);
    audio::natives(vm, natives);
    drawing::natives(vm, natives);
    crypto::natives(vm, natives);
    custom::natives(vm, natives);
    webgl::natives(vm, natives);
    announce(vm);
    match vm.run_internal(BOOT, "internal:boot.js") {
        Ok(boot) => {
            let g = Value::Obj(vm.global);
            if let Err(e) = vm.call(boot, Value::Undefined, &[Value::Obj(natives), g]) {
                let e = vm.error_text(e);
                eprintln!("rustium: the web interfaces failed to start: {e}");
            }
        }
        Err(e) => {
            let e = vm.error_text(e);
            eprintln!("rustium: the web interfaces failed to start: {e}");
        }
    }
    vm.release(mark);
    // Half of what this has made is garbage. With many frames that adds up.
    thread_local!(static BOOTS: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((0, 0)) });
    let (all, last) = BOOTS.get();
    let due = all > 0 && all + 1 - last > last / 4;
    BOOTS.set((all + 1, if due { all + 1 } else { last }));
    if due {
        // Whoever has asked for this realm may hold objects that nothing else does.
        vm.heap.ask_if_grown();
    }
    // For finding what the collector does not know of.
    vm.stress = std::env::var_os("RUSTIUM_STRESS").is_some();
    if std::env::var_os("RUSTIUM_HEAP").is_some() {
        eprintln!("{}", vm.heap.stats());
    }
    if core_ref(vm).worker.is_some() {
        tidy();
    }
}
/// What a page asks the user while it waits.
pub struct Dialog {
    /// `alert`, `confirm`, `prompt` or `leave`.
    pub kind: &'static str,
    /// The host that the page is from.
    pub who: String,
    pub text: String,
    /// What is in the field at first.
    pub value: String,
}
static ASK: std::sync::OnceLock<fn(&Dialog) -> Option<String>> = std::sync::OnceLock::new();
/// Says how to ask the user. Without that, nobody is there to agree.
pub fn ask_with(f: fn(&Dialog) -> Option<String>) {
    let _ = ASK.set(f);
}
/// Asks the user, or gives nothing at all if there is nobody to ask.
pub(crate) fn ask(vm: &mut Vm, kind: &'static str, text: String, value: String) -> Option<Option<String>> {
    let f = ASK.get()?;
    let who = core_ref(vm).url.host.as_ref().map_or(String::new(), |h| h.to_string());
    Some(f(&Dialog { kind, who, text, value }))
}
static TIDY: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();
/// Says how the allocator gives back what the current thread has freed.
pub fn tidy_with(f: fn()) {
    let _ = TIDY.set(f);
}
/// Making a realm takes far more memory than the realm.
pub(crate) fn tidy() {
    if let Some(f) = TIDY.get() {
        f();
    }
}

/// What the bindings keep alive for a realm.
fn trace(vm: &Vm, realm: u32, out: &mut Vec<Value>) {
    let shared = vm.host.as_ref().and_then(|h| h.downcast_ref::<Core>());
    let host = if realm == vm.realm { &vm.host } else { &vm.parked[realm as usize].host };
    if let Some(core) = host.as_ref().and_then(|h| h.downcast_ref::<Core>()) {
        trace_core(core, out);
    }
    let Some(shared) = shared else { return };
    // Realms that are about to go keep what they have to themselves.
    let faded = &shared.js.faded;
    shared.js.custom.trace(|r| if realm == vm.realm { !faded.contains_key(&r) } else { r == realm && faded.contains_key(&r) }, out);
    shared.frames.trace_foreign(realm, out);
    if realm != vm.realm {
        if let Some(nodes) = shared.js.faded.get(&realm) {
            nodes.iter().for_each(|n| out.extend(shared.js.wrappers[n.0 as usize].map(Value::Obj)));
            out.extend(shared.js.same.iter().filter(|(k, _)| nodes.contains(&NodeId(k.0))).map(|(_, &o)| Value::Obj(o)));
            out.extend(shared.js.attributes.iter().filter(|(k, _)| nodes.contains(&NodeId(k.0))).map(|(_, &o)| Value::Obj(o)));
        }
    }
}
/// Notes the objects of nodes that go with a realm.
pub(crate) fn fade(vm: &mut Vm, realm: u32) {
    let protos: rustium_dom::quick::HashSet<ObjId> = js(vm).protos.iter().copied().collect();
    let core = core_ref(vm);
    let mut nodes = rustium_dom::quick::HashSet::default();
    for (n, w) in core.js.wrappers.iter() {
        let mut o = *w;
        while let Some(p) = o {
            if !vm.heap.is_live(Value::Obj(p)) {
                break;
            }
            if protos.contains(&p) {
                nodes.insert(n);
                break;
            }
            o = vm.proto_of(p);
        }
    }
    js(vm).faded.insert(realm, nodes);
}
/// Whether an object goes with a realm. It doesn't if its node has found a
/// home elsewhere.
fn is_faded(core: &Core, n: NodeId) -> bool {
    core.js.faded.values().any(|f| f.contains(&n)) && !core.frames.shows(node::doc_of(core, n))
}
/// Forgets what was collected.
fn swept(vm: &mut Vm, gone: &[u32]) {
    use rustium_js::heap::Kind;
    if vm.host.is_none() {
        return;
    }
    frames::swept(vm, gone);
    gone.iter().for_each(|r| js(vm).custom.forget(*r));
    if !js(vm).lists.is_empty() {
        let mut lists = std::mem::take(&mut js(vm).lists);
        lists.retain(|_, o| !matches!(vm.heap[*o].kind, Kind::Free));
        js(vm).lists = lists;
    }
    // Objects also go one by one while their realm is still in use.
    let core = core_ref(vm);
    let nodes = core.js.faded.values().flatten();
    let dead = nodes.filter(|n| core.js.wrappers[n.0 as usize].is_some_and(|o| matches!(vm.heap[o].kind, Kind::Free)));
    let dead: rustium_dom::quick::HashSet<u32> = dead.map(|n| n.0).collect();
    let js = js(vm);
    gone.iter().for_each(|r| drop(js.faded.remove(r)));
    if !dead.is_empty() {
        dead.iter().for_each(|&n| js.wrappers[n as usize] = None);
        js.same.retain(|k, _| !dead.contains(&k.0));
        js.attributes.retain(|k, _| !dead.contains(&k.0));
    }
}
fn trace_core(core: &Core, out: &mut Vec<Value>) {
    core.frames.trace(out);
    let js = &core.js;
    out.extend(js.protos.iter().chain(&js.ctors).map(|&o| Value::Obj(o)));
    if !js.alone.is_empty() {
        // Whether these stay is what the collector is to find out.
        let stays = |n: u32| js.alone.get(n as usize) != Some(&true) && (js.faded.is_empty() || !is_faded(core, NodeId(n)));
        out.extend(js.wrappers.iter().filter_map(|(n, w)| w.filter(|_| stays(n.0))).map(Value::Obj));
        out.extend(js.same.iter().filter(|(k, _)| stays(k.0)).map(|(_, &o)| Value::Obj(o)));
        out.extend(js.attributes.iter().filter(|(k, _)| stays(k.0)).map(|(_, &o)| Value::Obj(o)));
    } else if js.faded.is_empty() {
        out.extend(js.wrappers.iter().filter_map(|w| *w.1).map(Value::Obj));
        out.extend(js.same.values().map(|&o| Value::Obj(o)));
        out.extend(js.attributes.values().map(|&o| Value::Obj(o)));
    } else {
        let stays = |n: u32| !is_faded(core, NodeId(n));
        out.extend(js.wrappers.iter().filter_map(|(n, w)| w.filter(|_| stays(n.0))).map(Value::Obj));
        out.extend(js.same.iter().filter(|(k, _)| stays(k.0)).map(|(_, &o)| Value::Obj(o)));
        out.extend(js.attributes.iter().filter(|(k, _)| stays(k.0)).map(|(_, &o)| Value::Obj(o)));
    }
    out.extend(js.hosted.values().chain(js.fetches.values()).copied());
    out.push(js.event);
    out.extend(js.is_trusted);
    out.extend(js.gl_protos.iter().map(|&o| Value::Obj(o)));
    out.extend(js.selection.into_iter().chain(js.shared).map(Value::Obj));
    js.scripts.trace(out);
    js.timers.trace(out);
}

/// Runs a task from the event loop.
pub(crate) fn run_task(vm: &mut Vm, t: Task) {
    webgl::next_task(vm);
    match t {
        Task::Focus(kind) => crate::interact::window_focus(vm, kind),
        Task::Event { target, kind, bubbles } => {
            let target = target.map_or(Target::Window, Target::Node);
            fire_simple(vm, target, kind, bubbles, false);
        }
        Task::Snap { at, kind, block, inline } => {
            if !is_listened(vm, kind) {
                return;
            }
            let args = [Some(at), Some(block), Some(inline)].map(|n| n.flatten().map_or(Value::Null, |n| wrap(vm, n)));
            let kind = vm.new_str(kind);
            vm.keep(kind);
            let _ = hosted(vm, "snapped", &[kind, args[0], args[1], args[2]]);
        }
        Task::Run(n, url, first) => frames::run_address(vm, n, &url, first),
        Task::Code(url) => drop(window::run_url(vm, &url)),
        Task::Hold(n) => holders::update(vm, n),
        Task::Reveal => crate::pointed::reveal(vm),
        Task::Violation(v, at) => window::violated(vm, *v, at),
        Task::Submit(s) => {
            let entries = if s.reason.form { frames::told(vm, "lastEntries", &[]) } else { Value::Undefined };
            vm.keep(entries);
            core(vm).frames.reason = frames::Reason { entries: Some(entries), ..s.reason };
            frames::follow(vm, &s.target, &s.rel, s.url, s.request);
            core(vm).frames.reason = Default::default();
        }
    }
    checkpoint(vm);
}
