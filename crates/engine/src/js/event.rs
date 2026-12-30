//! Events and their dispatch (DOM Standard §2, UI Events, HTML §8.1.8).

use super::classes as c;
use super::*;
use std::cell::{Cell, RefCell};

/// Something that events are sent to.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Target {
    Node(NodeId),
    Window,
    /// Any other `EventTarget`.
    Object(ObjId),
}

struct Listener {
    kind: Str,
    callback: Value,
    capture: bool,
    once: bool,
    passive: bool,
    /// Calls the event handler of this type, such as `onclick`.
    handler: bool,
    removed: Cell<bool>,
}

enum Handler {
    /// The code of an attribute that has not been compiled yet.
    Code(String),
    Function(Value),
}

#[derive(Default)]
struct Listeners {
    list: RefCell<Vec<Rc<Listener>>>,
    handlers: RefCell<HashMap<Str, Handler>>,
}

impl HostData for Listeners {
    fn trace(&self, f: &mut dyn FnMut(Value)) {
        self.list.borrow().iter().for_each(|l| f(l.callback));
        for h in self.handlers.borrow().values() {
            if let Handler::Function(v) = h {
                f(*v);
            }
        }
    }
}

pub(crate) struct EventData {
    pub kind: RefCell<Str>,
    pub bubbles: Cell<bool>,
    pub cancelable: Cell<bool>,
    pub composed: Cell<bool>,
    pub trusted: Cell<bool>,
    pub target: Cell<Value>,
    pub related: Cell<Option<NodeId>>,
    /// What caused the event. It does not leave the tree of that.
    source: Cell<Option<NodeId>>,
    current: Cell<Value>,
    phase: Cell<u8>,
    stop: Cell<bool>,
    stop_now: Cell<bool>,
    pub canceled: Cell<bool>,
    passive: Cell<bool>,
    initialized: Cell<bool>,
    dispatching: Cell<bool>,
    /// The rarer keys that were held, as places in [`RARE_KEYS`].
    keys: Cell<u16>,
    time: Cell<f64>,
    path: RefCell<Vec<Step>>,
    /// Where the event goes, for targets that are not in the document.
    route: RefCell<Vec<ObjId>>,
    /// Values of the members that subclasses add, in the order of their
    /// tables.
    pub fields: RefCell<Vec<Value>>,
}

#[derive(Clone, Copy)]
struct Step {
    at: Target,
    /// The target as this step may see it. Set where the event is "at
    /// target".
    target: Option<Target>,
    related: Option<NodeId>,
    /// The root of a closed shadow tree, or a slot in one that the step
    /// before is shown in.
    closed: [bool; 2],
}

impl HostData for EventData {
    fn trace(&self, f: &mut dyn FnMut(Value)) {
        f(self.target.get());
        f(self.current.get());
        self.fields.borrow().iter().for_each(|&v| f(v));
        self.route.borrow().iter().for_each(|&o| f(Value::Obj(o)));
        for s in self.path.borrow().iter() {
            for t in [Some(s.at), s.target].into_iter().flatten() {
                if let Target::Object(o) = t {
                    f(Value::Obj(o));
                }
            }
        }
    }
    fn needs(&self, f: &mut dyn FnMut(u32)) {
        self.related.get().iter().chain(self.source.get().iter()).for_each(|n| f(n.0));
        for s in self.path.borrow().iter() {
            s.related.iter().for_each(|n| f(n.0));
            for t in [Some(s.at), s.target].into_iter().flatten() {
                if let Target::Node(n) = t {
                    f(n.0);
                }
            }
        }
    }
}

impl EventData {
    fn new(vm: &mut Vm, kind: Str) -> EventData {
        EventData {
            kind: RefCell::new(kind),
            bubbles: Cell::new(false),
            cancelable: Cell::new(false),
            composed: Cell::new(false),
            trusted: Cell::new(false),
            target: Cell::new(Value::Null),
            related: Cell::new(None),
            source: Cell::new(None),
            current: Cell::new(Value::Null),
            phase: Cell::new(0),
            stop: Cell::new(false),
            stop_now: Cell::new(false),
            canceled: Cell::new(false),
            passive: Cell::new(false),
            initialized: Cell::new(true),
            dispatching: Cell::new(false),
            keys: Cell::new(0),
            time: Cell::new(vitals::event_time(vm)),
            path: RefCell::default(),
            route: RefCell::default(),
            fields: RefCell::default(),
        }
    }
}

/// The type of a member that a subclass of `Event` adds.
#[derive(Clone, Copy)]
enum F {
    Num,
    /// A number that has to be finite.
    Real,
    Text,
    Flag,
    /// Anything, by default `null`.
    Any,
    /// Anything, by default `undefined`.
    Undef,
    /// A node that has to be adjusted for shadow trees.
    Related,
    /// An element of HTML.
    Element,
    List,
    /// The pseudo-element it happened to, which scripts can't set. Inside it
    /// is a list of the element and the name of the pseudo-element.
    Part,
}

/// The members that each class adds to those of its parent.
fn own_fields(class: u32) -> &'static [(&'static str, F)] {
    use F::*;
    match class {
        c::CUSTOM_EVENT => &[("detail", Any)],
        c::UI_EVENT => &[("view", Any), ("detail", Num), ("sourceCapabilities", Any), ("which", Num), ("pseudoTarget", Part)],
        c::MOUSE_EVENT => &[
            ("screenX", Num), ("screenY", Num), ("clientX", Num), ("clientY", Num), ("ctrlKey", Flag),
            ("shiftKey", Flag), ("altKey", Flag), ("metaKey", Flag), ("button", Num), ("buttons", Num),
            ("relatedTarget", Related), ("movementX", Num), ("movementY", Num),
        ],
        c::WHEEL_EVENT => &[("deltaX", Num), ("deltaY", Num), ("deltaZ", Num), ("deltaMode", Num)],
        c::POINTER_EVENT => &[
            ("pointerId", Num), ("width", Num), ("height", Num), ("pressure", Num), ("tangentialPressure", Num),
            ("tiltX", Num), ("tiltY", Num), ("twist", Num), ("altitudeAngle", Num), ("azimuthAngle", Num),
            ("pointerType", Text), ("isPrimary", Flag), ("persistentDeviceId", Num),
        ],
        c::DRAG_EVENT => &[("dataTransfer", Any)],
        c::KEYBOARD_EVENT => &[
            ("key", Text), ("code", Text), ("location", Num), ("ctrlKey", Flag), ("shiftKey", Flag),
            ("altKey", Flag), ("metaKey", Flag), ("repeat", Flag), ("isComposing", Flag), ("charCode", Num),
            ("keyCode", Num),
        ],
        c::FOCUS_EVENT => &[("relatedTarget", Related)],
        c::INPUT_EVENT => &[("data", Any), ("isComposing", Flag), ("inputType", Text), ("dataTransfer", Any)],
        c::COMPOSITION_EVENT => &[("data", Text)],
        c::TOUCH_EVENT => &[
            ("touches", List), ("targetTouches", List), ("changedTouches", List), ("altKey", Flag),
            ("metaKey", Flag), ("ctrlKey", Flag), ("shiftKey", Flag),
        ],
        c::ERROR_EVENT => &[("message", Text), ("filename", Text), ("lineno", Num), ("colno", Num), ("error", Undef)],
        c::PROMISE_REJECTION_EVENT => &[("promise", Undef), ("reason", Undef)],
        c::MESSAGE_EVENT => &[("data", Any), ("origin", Text), ("lastEventId", Text), ("source", Any), ("ports", List)],
        c::HASH_CHANGE_EVENT => &[("oldURL", Text), ("newURL", Text)],
        c::POP_STATE_EVENT => &[("state", Any), ("hasUAVisualTransition", Flag)],
        c::PAGE_TRANSITION_EVENT => &[("persisted", Flag)],
        c::BEFORE_UNLOAD_EVENT => &[("returnValue", Text)],
        c::PROGRESS_EVENT => &[("lengthComputable", Flag), ("loaded", Num), ("total", Num)],
        c::CLOSE_EVENT => &[("wasClean", Flag), ("code", Num), ("reason", Text)],
        c::STORAGE_EVENT => &[("key", Any), ("oldValue", Any), ("newValue", Any), ("url", Text), ("storageArea", Any)],
        c::SUBMIT_EVENT => &[("submitter", Element)],
        c::FORM_DATA_EVENT => &[("formData", Undef)],
        c::TOGGLE_EVENT => &[("oldState", Text), ("newState", Text), ("source", Any)],
        c::ANIMATION_EVENT => &[("animationName", Text), ("elapsedTime", Real), ("pseudoElement", Text), ("pseudoTarget", Part), ("animation", Any)],
        c::TRANSITION_EVENT => &[("propertyName", Text), ("elapsedTime", Real), ("pseudoElement", Text), ("pseudoTarget", Part), ("animation", Any)],
        c::CLIPBOARD_EVENT => &[("clipboardData", Any)],
        c::MEDIA_QUERY_LIST_EVENT => &[("media", Text), ("matches", Flag)],
        c::SECURITY_POLICY_EVENT => &[("blockedURI", Text), ("violatedDirective", Text), ("effectiveDirective", Text)],
        c::TRACK_EVENT => &[("track", Any)],
        c::SKIPPED_EVENT => &[("skipped", Flag)],
        _ => &[],
    }
}

/// The classes that an event class inherits from, outermost first.
fn lineage(mut class: u32) -> Vec<u32> {
    let mut v = Vec::new();
    while class != 0 {
        v.push(class);
        class = c::CLASSES[class as usize].1;
    }
    v.reverse();
    v
}
fn field_index(class: u32, name: &str) -> Option<usize> {
    lineage(class).into_iter().flat_map(own_fields).position(|f| f.0 == name)
}
fn default_of(vm: &mut Vm, name: &str, f: F) -> Value {
    match f {
        F::Num if matches!(name, "width" | "height") => Value::Num(1.0),
        F::Num if name == "altitudeAngle" => Value::Num(std::f64::consts::FRAC_PI_2),
        F::Num | F::Real => Value::Num(0.0),
        F::Text => vm.new_str(""),
        F::Flag => Value::Bool(false),
        F::Undef => Value::Undefined,
        F::List => {
            let l = vm.new_array(Vec::new());
            let _ = vm.freeze(l);
            Value::Obj(l)
        }
        F::Any | F::Related | F::Element | F::Part => Value::Null,
    }
}

/// Makes an event count as one of the browser's own.
pub(super) fn trust(vm: &mut Vm, e: Value) {
    if let Ok(d) = data(vm, e) {
        d.trusted.set(true);
    }
}

/// Creates an event that the browser sends.
pub(crate) fn new_event(vm: &mut Vm, class: u32, kind: &str, bubbles: bool, cancelable: bool, fields: &[(&str, Value)]) -> ObjId {
    fields.iter().for_each(|f| vm.keep(f.1));
    let d = EventData::new(vm, kind.into());
    d.bubbles.set(bubbles);
    d.cancelable.set(cancelable);
    d.trusted.set(true);
    // Interaction with the page is visible outside of shadow trees.
    d.composed.set(c::is_a(class, c::UI_EVENT));
    for k in lineage(class) {
        for (name, f) in own_fields(k) {
            let v = match fields.iter().find(|x| x.0 == *name) {
                Some(x) => x.1,
                None => default_of(vm, name, *f),
            };
            if let F::Related = f {
                d.related.set(as_node(vm, v));
            }
            vm.keep(v);
            d.fields.borrow_mut().push(v);
        }
    }
    let o = new_object(vm, class, 0, Some(Rc::new(d)));
    own_trust(vm, o);
    o
}
/// Gives an event its own `isTrusted`, which nobody can change.
fn own_trust(vm: &mut Vm, o: ObjId) {
    let v = match js(vm).is_trusted {
        Some(v) => v,
        None => {
            let f = vm.new_native("get isTrusted", 0, |vm, this, _| Ok(Value::Bool(data(vm, this)?.trusted.get())));
            let v = vm.accessor(Value::Obj(f), Value::Undefined);
            js(vm).is_trusted = Some(v);
            v
        }
    };
    let key = vm.heap.key("isTrusted");
    vm.put(o, key, v, rustium_js::heap::E | rustium_js::heap::ACCESSOR);
}

/// The constructors of all event classes.
pub(super) fn construct(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let Value::Num(class) = vm.captured(0) else { return Ok(Value::Undefined) };
    let class = class as u32;
    let kind = vm.to_str(arg(args, 0))?;
    let init = arg(args, 1);
    if !init.is_nullish() && init.as_obj().is_none() {
        let what = call_context(vm);
        return Err(vm.type_error(format!("{what}: The provided value is not of type '{}Init'.", c::CLASSES[class as usize].0)));
    }
    let d = EventData::new(vm, kind);
    d.bubbles.set(flag(vm, init, "bubbles")?);
    d.cancelable.set(flag(vm, init, "cancelable")?);
    d.composed.set(flag(vm, init, "composed")?);
    if !init.is_nullish() && (c::is_a(class, c::MOUSE_EVENT) || c::is_a(class, c::KEYBOARD_EVENT)) {
        for (i, k) in RARE_KEYS.iter().enumerate() {
            if flag(vm, init, k.0)? {
                d.keys.set(d.keys.get() | 1 << i);
            }
        }
    }
    for k in lineage(class) {
        for (name, f) in own_fields(k) {
            let v = if let F::Part = f { Value::Undefined } else { member(vm, init, name)? };
            let v = match f {
                _ if v.is_undefined() => default_of(vm, name, *f),
                F::Num => {
                    let n = vm.to_number(v)?;
                    Value::Num(if n.is_finite() { n } else { 0.0 })
                }
                F::Real => {
                    let n = vm.to_number(v)?;
                    if !n.is_finite() {
                        let (what, class) = (call_context(vm), c::CLASSES[class as usize].0);
                        return Err(vm.type_error(format!(
                            "{what}: Failed to read the '{name}' property from '{class}Init': The provided double value is non-finite."
                        )));
                    }
                    Value::Num(n)
                }
                F::Any if *name == "view" && !v.is_nullish() && v.as_obj().is_none() => {
                    let what = call_context(vm);
                    return Err(vm.type_error(format!("{what}: Failed to read the 'view' property from 'UIEventInit': Failed to convert value to 'Window'.")));
                }
                F::Text => Value::Str(vm.to_string(v)?),
                F::Flag => Value::Bool(vm.truthy(v)),
                F::Element if v.is_nullish() => Value::Null,
                F::Element => {
                    let of = as_node(vm, v).map(|n| super::class_of(core(vm), n));
                    if !of.is_some_and(|k| c::is_a(k, c::HTML_ELEMENT)) {
                        let what = call_context(vm);
                        return Err(vm.type_error(format!("{what}: Failed to read the '{name}' property from '{}Init': Failed to convert value to 'HTMLElement'.", c::CLASSES[class as usize].0)));
                    }
                    v
                }
                F::Related => {
                    d.related.set(as_node(vm, v));
                    v
                }
                F::List => {
                    let l = vm.array_like(v)?;
                    let l = vm.new_array(l);
                    vm.keep(Value::Obj(l));
                    vm.freeze(l)?;
                    Value::Obj(l)
                }
                _ => v,
            };
            vm.keep(v);
            d.fields.borrow_mut().push(v);
        }
    }
    let e = super::construct(vm, class, 0, Some(Rc::new(d)))?;
    if let Value::Obj(o) = e {
        own_trust(vm, o);
    }
    Ok(e)
}

fn data(vm: &mut Vm, this: Value) -> Res<Rc<EventData>> {
    host_data(vm, this)
}
fn get_field(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let d = data(vm, this)?;
    let Value::Num(i) = vm.captured(0) else { return Ok(Value::Undefined) };
    let v = d.fields.borrow().get(i as usize).copied();
    match v {
        Some(v) => Ok(v),
        None => Err(illegal(vm)),
    }
}
/// A field of an event by name.
pub(crate) fn field(vm: &mut Vm, e: Value, name: &str) -> Value {
    let Some(class) = host_object(vm, e).map(|h| h.class) else { return Value::Undefined };
    let i = field_index(class, name);
    match (data(vm, e), i) {
        (Ok(d), Some(i)) => d.fields.borrow().get(i).copied().unwrap_or_default(),
        _ => Value::Undefined,
    }
}

pub(crate) fn target_value(vm: &mut Vm, t: Target) -> Value {
    match t {
        Target::Node(n) => wrap(vm, n),
        Target::Window => Value::Obj(vm.global_this),
        Target::Object(o) => Value::Obj(o),
    }
}
/// What an event target object stands for.
pub(super) fn target_of(vm: &mut Vm, v: Value) -> Res<Target> {
    if v.is_nullish() {
        return Ok(Target::Window);
    }
    match host_object(vm, v) {
        Some(h) if h.class == c::WINDOW => Ok(Target::Window),
        Some(h) if c::is_node(h.class) && h.class != c::ATTR => Ok(Target::Node(NodeId(h.id as u32))),
        Some(h) if c::is_a(h.class, c::EVENT_TARGET) => Ok(Target::Object(v.as_obj().unwrap_or(vm.global))),
        _ => Err(illegal(vm)),
    }
}

/// The listeners of a target, if it has any.
fn listeners(vm: &mut Vm, t: Target) -> Option<Rc<Listeners>> {
    let o = match t {
        Target::Node(n) => (*js(vm).wrappers.get(n.0 as usize))?,
        Target::Window => vm.global,
        Target::Object(o) => o,
    };
    host_object(vm, Value::Obj(o))?.get()
}
/// Whether an object has any listeners or handlers.
pub(super) fn is_heard(vm: &mut Vm, o: ObjId) -> bool {
    listeners(vm, Target::Object(o)).is_some_and(|l| !l.handlers.borrow().is_empty() || l.list.borrow().iter().any(|x| !x.removed.get()))
}
/// The listeners of the window, for the one that takes its place.
pub(super) fn window_listeners(vm: &mut Vm) -> Option<Rc<dyn HostData>> {
    let g = vm.global;
    listeners_on(vm, g)
}
/// The listeners of any target that is not a node.
pub(super) fn listeners_on(vm: &Vm, g: ObjId) -> Option<Rc<dyn HostData>> {
    match &vm.heap[g].kind {
        Kind::Platform(h) | Kind::Host(h) => h.data.clone(),
        _ => None,
    }
}
pub(super) fn give_listeners(vm: &mut Vm, g: ObjId, l: Rc<dyn HostData>) {
    if let Kind::Platform(h) | Kind::Host(h) = &mut vm.heap[g].kind {
        h.data = Some(l);
    }
}
/// Takes all listeners and handlers away from a target.
pub(crate) fn forget_listeners(vm: &mut Vm, t: Target) {
    if let Some(l) = listeners(vm, t) {
        l.handlers.borrow_mut().clear();
        l.list.borrow_mut().drain(..).for_each(|x| x.removed.set(true));
    }
}
fn listeners_mut(vm: &mut Vm, t: Target) -> Rc<Listeners> {
    if let Some(l) = listeners(vm, t) {
        return l;
    }
    let l = Rc::new(Listeners::default());
    let o = match t {
        Target::Node(n) => wrap(vm, n).as_obj().unwrap_or(vm.global),
        Target::Window => vm.global,
        Target::Object(o) => o,
    };
    if let Kind::Platform(h) | Kind::Host(h) = &mut vm.heap[o].kind {
        h.data = Some(l.clone());
    }
    l
}

fn add_listener(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let t = target_of(vm, this)?;
    let kind = vm.to_str(arg(args, 0))?;
    let callback = arg(args, 1);
    let o = arg(args, 2);
    let (mut capture, mut once, mut passive, mut signal) = (false, false, None, Value::Undefined);
    if o.as_obj().is_some() {
        capture = flag(vm, o, "capture")?;
        once = flag(vm, o, "once")?;
        let p = member(vm, o, "passive")?;
        passive = (!p.is_undefined()).then(|| vm.truthy(p));
        signal = member(vm, o, "signal")?;
        if !signal.is_undefined() && signal.as_obj().is_none() {
            let what = call_context(vm);
            return Err(vm.type_error(format!("{what}: Failed to read the 'signal' property from 'AddEventListenerOptions': Failed to convert value to 'AbortSignal'.")));
        }
    } else {
        capture |= vm.truthy(o);
    }
    if callback.is_nullish() {
        return Ok(Value::Undefined);
    }
    if callback.as_obj().is_none() {
        return Err(wrong_type(vm, 1, "EventListener"));
    }
    if !signal.is_undefined() && flag(vm, signal, "aborted")? {
        return Ok(Value::Undefined);
    }
    let touch = ["touchstart", "touchmove", "wheel", "mousewheel"].iter().any(|k| kind.is(k));
    let top = match t {
        Target::Window => true,
        Target::Node(n) => {
            n == page(vm) || core(vm).doc.document_element() == Some(n) || core(vm).doc.is_html(n, "body")
        }
        Target::Object(_) => false,
    };
    let passive = passive.unwrap_or(touch && top);
    let l = listeners_mut(vm, t);
    let known = l.list.borrow().iter().any(|x| {
        !x.handler && x.capture == capture && x.kind == kind && x.callback.as_obj() == callback.as_obj()
    });
    if known {
        return Ok(Value::Undefined);
    }
    let pads = kind.is("gamepadconnected") || kind.is("gamepaddisconnected");
    js(vm).listened.insert(kind.clone());
    l.list.borrow_mut().push(Rc::new(Listener {
        kind,
        callback,
        capture,
        once,
        passive,
        handler: false,
        removed: Cell::new(false),
    }));
    if pads {
        frames::told(vm, "padsWanted", &[]);
    }
    if !signal.is_undefined() {
        fn stop(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
            let all: Vec<Value> = (0..4).map(|i| vm.captured(i)).collect();
            remove_listener(vm, all[0], &all[1..])
        }
        let this = target_value(vm, t);
        let f = vm.new_native_with("", 0, stop, vec![this, arg(args, 0), callback, Value::Bool(capture)], false);
        vm.keep(Value::Obj(f));
        hosted(vm, "onAbort", &[signal, Value::Obj(f)])?;
    }
    Ok(Value::Undefined)
}

fn remove_listener(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let t = target_of(vm, this)?;
    let kind = vm.to_str(arg(args, 0))?;
    let callback = arg(args, 1).as_obj();
    let o = arg(args, 2);
    let capture = if o.as_obj().is_some() { flag(vm, o, "capture")? } else { vm.truthy(o) };
    if let Some(l) = listeners(vm, t) {
        l.list.borrow_mut().retain(|x| {
            let gone = !x.handler && x.capture == capture && x.kind == kind && x.callback.as_obj() == callback;
            x.removed.set(x.removed.get() || gone);
            !gone
        });
    }
    Ok(Value::Undefined)
}

fn dispatch_event(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let t = target_of(vm, this)?;
    let Some(e) = arg(args, 0).as_obj() else { return Err(wrong_type(vm, 0, "Event")) };
    let Some(d) = host_object(vm, Value::Obj(e)).and_then(|h| h.get::<EventData>()) else {
        return Err(wrong_type(vm, 0, "Event"));
    };
    if d.dispatching.get() || !d.initialized.get() {
        let m = if d.initialized.get() { "The event is already being dispatched." } else { "The event provided is uninitialized." };
        return Err(failed(vm, "InvalidStateError", m));
    }
    d.trusted.set(false);
    // A click made by a script still does what a click does.
    if let Target::Node(n) = t {
        let is_mouse = host_object(vm, Value::Obj(e)).is_some_and(|h| c::is_a(h.class, c::MOUSE_EVENT));
        if is_mouse && d.kind.borrow().is("click") {
            return Ok(Value::Bool(crate::interact::click_with(vm, n, e)));
        }
    }
    Ok(Value::Bool(fire(vm, t, e)))
}

/// Whether anyone could notice an event of this type.
pub(crate) fn is_listened(vm: &mut Vm, kind: &str) -> bool {
    let kind_ = Str::from(kind);
    js(vm).listened.contains(&kind_) || old_name(&kind_).is_some_and(|k| js(vm).listened.contains(&Str::from(k))) || core(vm).animations_hear(kind)
}

/// Whether no script has been in this realm that could listen.
pub(crate) fn is_deaf(vm: &mut Vm, kind: &str) -> bool {
    js(vm).asleep.is_some() && !core(vm).animations_hear(kind)
}
/// Fires an event of a class. Returns false if it was cancelled.
pub(crate) fn fire_of(vm: &mut Vm, t: Target, class: u32, kind: &str, fields: &[(&str, Value)]) -> bool {
    if !is_listened(vm, kind) || is_deaf(vm, kind) {
        return true;
    }
    let mark = vm.mark();
    let e = new_event(vm, class, kind, class == c::PAGE_TRANSITION_EVENT, class != c::POP_STATE_EVENT, fields);
    let r = fire(vm, t, e);
    vm.release(mark);
    r
}
/// Fires an event without details. Returns false if it was cancelled.
pub(crate) fn fire_simple(vm: &mut Vm, t: Target, kind: &str, bubbles: bool, cancelable: bool) -> bool {
    if !is_listened(vm, kind) || is_deaf(vm, kind) {
        return true;
    }
    let mark = vm.mark();
    let e = new_event(vm, c::EVENT, kind, bubbles, cancelable, &[]);
    let r = fire(vm, t, e);
    vm.release(mark);
    r
}

/// Dispatches an event of the browser to the first of some objects, of which
/// each is the parent of the one before.
pub(crate) fn fire_along(vm: &mut Vm, e: ObjId, route: &[ObjId]) -> bool {
    let (Ok(d), Some(&first)) = (data(vm, Value::Obj(e)), route.first()) else { return true };
    d.trusted.set(true);
    *d.route.borrow_mut() = route.to_vec();
    let r = fire(vm, Target::Object(first), e);
    d.route.borrow_mut().clear();
    r
}

/// Dispatches an event. Returns false if it was cancelled.
pub(crate) fn fire(vm: &mut Vm, t: Target, e: ObjId) -> bool {
    vm.keep(Value::Obj(e));
    let Ok(d) = data(vm, Value::Obj(e)) else { return true };
    let kind = d.kind.borrow().clone();
    let begin = window::now(vm);
    d.dispatching.set(true);
    let path = path(vm, t, &d, &kind);
    *d.path.borrow_mut() = path.clone();
    let mark = vm.mark();
    let last = path.iter().rev().find(|s| s.target.is_some()).copied();
    let last_target = last.and_then(|s| s.target).unwrap_or(t);
    // Scripts outside of a shadow tree must not learn what is inside.
    let inside = |vm: &mut Vm, n: NodeId| {
        let doc = &core(vm).doc;
        doc.shadow(doc.root(n)).is_some()
    };
    let hides = matches!(last_target, Target::Node(n) if inside(vm, n)) || last.and_then(|s| s.related).is_some_and(|r| inside(vm, r));
    if js(vm).listened.contains(&kind) || d.trusted.get() && old_name(&kind).is_some_and(|k| js(vm).listened.contains(&Str::from(k))) {
        for (i, s) in path.iter().enumerate().rev() {
            let phase = if s.target.is_some() { 2 } else { 1 };
            invoke(vm, e, &d, &kind, &path, i, phase, true);
        }
        let of_form = kind.is("submit") || kind.is("reset");
        for (i, s) in path.iter().enumerate() {
            // Forms keep such events of forms inside of them.
            if of_form && s.target.is_none() && matches!(s.at, Target::Node(n) if core(vm).doc.is_html(n, "form")) {
                break;
            }
            if s.target.is_some() {
                invoke(vm, e, &d, &kind, &path, i, 2, false);
            } else if d.bubbles.get() {
                invoke(vm, e, &d, &kind, &path, i, 3, false);
            }
        }
    }
    let name = kind.to_string();
    if core(vm).animations_hear(&name) {
        let steps = path.iter().filter(|s| s.target.is_some() || d.bubbles.get());
        let nodes: Vec<NodeId> = steps.filter_map(|s| if let Target::Node(n) = s.at { Some(n) } else { None }).collect();
        core(vm).animations_heard(&name, &nodes);
    }
    let target = if hides { Value::Null } else { target_value(vm, last_target) };
    if !path.is_empty() {
        d.target.set(target);
    }
    let end = if d.bubbles.get() { path.last().copied() } else { last };
    let related = end.and_then(|s| s.related).filter(|_| d.related.get().is_some());
    if related.is_some() || hides {
        let r = if let Some(r) = related.filter(|_| !hides) { wrap(vm, r) } else { Value::Null };
        let class = host_object(vm, Value::Obj(e)).map_or(0, |h| h.class);
        if let Some(i) = field_index(class, "relatedTarget") {
            d.fields.borrow_mut()[i] = r;
        }
    }
    vm.release(mark);
    d.phase.set(0);
    d.current.set(Value::Null);
    d.path.borrow_mut().clear();
    d.dispatching.set(false);
    d.stop.set(false);
    d.stop_now.set(false);
    if d.trusted.get() && core(vm).worker.is_none() {
        let key = if name.starts_with("key") { { let v = field(vm, Value::Obj(e), "code"); vm.to_text(v).ok() } } else { None };
        vitals::heard(vm, &name, last_target, d.time.get(), begin, d.cancelable.get(), key.as_deref());
    }
    !d.canceled.get()
}

/// `n` as seen from the tree of `from`: its host, for nodes in shadow trees
/// that `from` cannot see into.
pub(crate) fn retarget(core: &Core, mut n: NodeId, from: Option<NodeId>) -> NodeId {
    loop {
        let root = core.doc.root(n);
        let Some(s) = core.doc.shadow(root) else { return n };
        let mut seen = from;
        while let Some(f) = seen {
            if f == root {
                return n;
            }
            seen = core.doc.composed_parent(f);
        }
        n = s.host;
    }
}

/// Whether a node is in a tree or in shadow trees in it.
fn within_deeply(core: &Core, root: NodeId, n: NodeId) -> bool {
    std::iter::successors(Some(n), |&n| core.doc.shadow(n).map(|s| s.host).or_else(|| core.doc.parent(n))).any(|n| n == root)
}
/// Notes what an event comes from.
pub(super) fn comes_from(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let n = super::optional_node(vm, args, 1)?;
    data(vm, arg(args, 0))?.source.set(n);
    Ok(Value::Undefined)
}

fn path(vm: &mut Vm, t: Target, d: &EventData, kind: &Str) -> Vec<Step> {
    let related = d.related.get();
    let route = d.route.borrow();
    if !route.is_empty() {
        let step = |(i, &o): (usize, &ObjId)| Step { at: Target::Object(o), target: (i == 0).then_some(t), related, closed: [false; 2] };
        return route.iter().enumerate().map(step).collect();
    }
    let Target::Node(start) = t else { return vec![Step { at: t, target: Some(t), related, closed: [false; 2] }] };
    let core = core(vm);
    let is_closed = |n: NodeId| core.doc.shadow(n).is_some_and(|s| !s.open);
    let first = related.map(|r| retarget(core, r, Some(start)));
    // Nothing happens between a node and itself.
    if first == Some(start) && related != Some(start) {
        return Vec::new();
    }
    let mut out = vec![Step { at: t, target: Some(t), related: first, closed: [is_closed(start), false] }];
    let root = core.doc.root(start);
    let mut cur = start;
    let mut target = start;
    loop {
        let next = match core.doc.shadow(cur) {
            Some(_) if d.source.get().is_some_and(|s| within_deeply(core, cur, s)) => None,
            Some(s) => (d.composed.get() || cur != root).then_some(s.host),
            None => core.doc.assigned_slot(cur).or_else(|| core.doc.parent(cur)),
        };
        let Some(next) = next else { break };
        let slotted = core.doc.parent(cur) != Some(next) && core.doc.shadow(cur).is_none();
        cur = next;
        let visible = retarget(core, start, Some(next));
        let related_here = related.map(|r| retarget(core, r, Some(next)));
        let mut at_target = None;
        if visible != target && visible == next {
            target = visible;
            at_target = Some(Target::Node(target));
            if related_here == Some(target) {
                break;
            }
        }
        let closed = [is_closed(next), slotted && is_closed(core.doc.root(next))];
        out.push(Step { at: Target::Node(next), target: at_target, related: related_here, closed });
    }
    if cur == core.doc.page && !kind.is("load") {
        let related = related.map(|r| retarget(core, r, None));
        out.push(Step { at: Target::Window, target: None, related, closed: [false; 2] });
    }
    out
}

/// What events were called before, for those who still listen for that.
fn old_name(kind: &Str) -> Option<&'static str> {
    const ALL: [(&str, &str); 4] = [
        ("animationend", "webkitAnimationEnd"), ("animationiteration", "webkitAnimationIteration"),
        ("animationstart", "webkitAnimationStart"), ("transitionend", "webkitTransitionEnd"),
    ];
    ALL.iter().find(|k| kind.is(k.0)).map(|k| k.1)
}

#[allow(clippy::too_many_arguments)]
fn invoke(vm: &mut Vm, e: ObjId, d: &Rc<EventData>, kind: &Str, path: &[Step], i: usize, phase: u8, capture: bool) {
    if d.stop.get() {
        return;
    }
    let s = path[i];
    let Some(all) = listeners(vm, s.at) else { return };
    let list: Vec<Rc<Listener>> =
        all.list.borrow().iter().filter(|l| l.capture == capture && l.kind == *kind).cloned().collect();
    if list.is_empty() {
        if let Some(old) = old_name(kind).filter(|_| d.trusted.get()) {
            let old = Str::from(old);
            if all.list.borrow().iter().any(|l| l.capture == capture && l.kind == old) {
                *d.kind.borrow_mut() = old.clone();
                invoke(vm, e, d, &old, path, i, phase, capture);
                *d.kind.borrow_mut() = kind.clone();
            }
        }
        return;
    }
    let target = path[..=i].iter().rev().find_map(|s| s.target).unwrap_or(s.at);
    let target = target_value(vm, target);
    d.target.set(target);
    let this = target_value(vm, s.at);
    d.current.set(this);
    d.phase.set(phase);
    if let Some(r) = s.related {
        // Members that show another node change along with the target.
        let (r, class) = (wrap(vm, r), host_object(vm, Value::Obj(e)).map_or(0, |h| h.class));
        if let Some(i) = field_index(class, "relatedTarget") {
            d.fields.borrow_mut()[i] = r;
        }
    }
    let hidden = matches!(s.at, Target::Node(n) if { let doc = &core(vm).doc; doc.shadow(doc.root(n)).is_some() });
    for l in list {
        if l.removed.get() {
            continue;
        }
        // What is left of a page that is gone hears nothing.
        if !super::frames::is_active_for(vm, if let Target::Node(n) = s.at { Some(n) } else { None }) {
            break;
        }
        if l.once {
            l.removed.set(true);
            all.list.borrow_mut().retain(|x| !Rc::ptr_eq(x, &l));
        }
        d.passive.set(l.passive);
        let f = if !l.handler { l.callback } else if let Some(Handler::Function(f)) = all.handlers.borrow().get(kind) { *f } else { Value::Null };
        // `window.event` is that of the window where the listener is from. It
        // tells nothing of what happens in shadow trees.
        let home = f.as_obj().map_or(vm.realm, |f| vm.realm_of_function(f));
        let before = (!hidden).then(|| swap_event(vm, home, Value::Obj(e)));
        if l.handler {
            vitals::ran(vm, f, "event-listener", |vm| vitals::listener_name(vm, s.at, &kind.to_string()), |vm| run_handler(vm, s.at, &all, kind, this, e, d));
        } else {
            vitals::ran(vm, l.callback, "event-listener", |vm| vitals::listener_name(vm, s.at, &kind.to_string()), |vm| run_listener(vm, l.callback, this, e));
        }
        d.passive.set(false);
        if let Some(before) = before {
            swap_event(vm, home, before);
        }
        if d.stop_now.get() {
            break;
        }
    }
}
fn swap_event(vm: &mut Vm, home: u32, e: Value) -> Value {
    if home == vm.realm {
        return std::mem::replace(&mut js(vm).event, e);
    }
    super::frames::within(vm, home, |vm| std::mem::replace(&mut js(vm).event, e))
}

fn run_listener(vm: &mut Vm, f: Value, this: Value, e: ObjId) {
    let mark = vm.mark();
    if vm.is_callable(f) {
        callback(vm, f, this, &[Value::Obj(e)]);
    } else if let Value::Obj(o) = f {
        let key = vm.heap.key("handleEvent");
        match vm.get(o, key) {
            Ok(h) if vm.is_callable(h) => drop(callback(vm, h, f, &[Value::Obj(e)])),
            Ok(_) => {
                let e = vm.type_error("Failed to execute 'handleEvent' on 'EventListener': The provided callback is not callable.");
                js(vm).thrown += 1;
                report(vm, e);
            }
            Err(e) => {
                js(vm).thrown += 1;
                report(vm, e);
            }
        }
    }
    vm.release(mark);
}

fn run_handler(vm: &mut Vm, at: Target, all: &Rc<Listeners>, kind: &Str, this: Value, e: ObjId, d: &EventData) {
    let f = handler_function(vm, at, all, kind);
    if !vm.is_callable(f) {
        return;
    }
    let is_error = kind.is("error")
        && at == Target::Window
        && host_object(vm, Value::Obj(e)).is_some_and(|h| h.class == c::ERROR_EVENT);
    let args: Vec<Value> = if is_error { d.fields.borrow().clone() } else { vec![Value::Obj(e)] };
    let mark = vm.mark();
    if let Some(r) = callback(vm, f, this, &args) {
        if kind.is("beforeunload") {
            // Only the real event asks, and with a text.
            let ask = !r.is_nullish() && host_object(vm, Value::Obj(e)).is_some_and(|h| h.class == c::BEFORE_UNLOAD_EVENT);
            if let Some(Ok(s)) = ask.then(|| vm.to_string(r)) {
                if d.cancelable.get() {
                    d.canceled.set(true);
                }
                let known = d.fields.borrow().first().copied();
                if known.is_none_or(|v| !vm.truthy(v)) {
                    if let Some(f) = d.fields.borrow_mut().first_mut() {
                        *f = Value::Str(s);
                    }
                }
            }
        } else if matches!(r, Value::Bool(b) if b == is_error) && d.cancelable.get() {
            d.canceled.set(true);
        }
    }
    vm.release(mark);
}

/// The function of an event handler, compiled if it is still text.
fn handler_function(vm: &mut Vm, at: Target, all: &Rc<Listeners>, kind: &Str) -> Value {
    let code = match all.handlers.borrow().get(kind) {
        Some(Handler::Function(f)) => return *f,
        Some(Handler::Code(c)) => c.clone(),
        None => return Value::Null,
    };
    let params =
        if kind.is("error") && at == Target::Window { "event,source,lineno,colno,error" } else { "event" };
    let doc = page(vm);
    let doc = wrap(vm, doc);
    let (form, el) = match at {
        Target::Node(n) => {
            let form = crate::forms::form_of(&core(vm).doc, n);
            (wrap_opt(vm, form), wrap(vm, n))
        }
        _ => (Value::Null, Value::Null),
    };
    let body = format!(
        "with(arguments[0]||{{}})with(arguments[1]||{{}})with(arguments[2]||{{}})return function on{kind}({params}){{\n{code}\n}}"
    );
    let body = vm.new_str(body);
    let made = vm
        .new_function(&[body], "function", Value::Undefined, P::Function)
        .and_then(|f| vm.call(f, Value::Undefined, &[doc, form, el]));
    let f = match made {
        Ok(f) => f,
        Err(e) => {
            report(vm, e);
            Value::Null
        }
    };
    all.handlers.borrow_mut().insert(kind.clone(), Handler::Function(f));
    f
}

fn put_handler(vm: &mut Vm, t: Target, kind: Str, h: Option<Handler>) {
    let l = listeners_mut(vm, t);
    let Some(h) = h else {
        l.handlers.borrow_mut().remove(&kind);
        l.list.borrow_mut().retain(|x| {
            let gone = x.handler && x.kind == kind;
            x.removed.set(x.removed.get() || gone);
            !gone
        });
        return;
    };
    let new = l.handlers.borrow_mut().insert(kind.clone(), h).is_none();
    if new {
        js(vm).listened.insert(kind.clone());
        l.list.borrow_mut().push(Rc::new(Listener {
            kind,
            callback: Value::Null,
            capture: false,
            once: false,
            passive: false,
            handler: true,
            removed: Cell::new(false),
        }));
    }
}

/// Handlers that `<body>` sets on the window.
const WINDOW_HANDLERS: &[&str] = &[
    "blur", "error", "focus", "load", "resize", "scroll", "afterprint", "beforeprint", "beforeunload", "gamepadconnected", "gamepaddisconnected",
    "hashchange", "languagechange", "message", "messageerror", "offline", "online", "pagehide", "pagereveal", "pageshow", "pageswap", "popstate",
    "rejectionhandled", "storage", "unhandledrejection", "unload",
];
const HANDLERS: &[&str] = &[
    "abort", "animationcancel", "animationend", "animationiteration", "animationstart", "auxclick", "beforeinput",
    "beforematch", "beforetoggle", "blur", "cancel", "canplay", "canplaythrough", "change", "click", "close", "command",
    "contentvisibilityautostatechange", "contextlost", "contextmenu", "contextrestored", "copy", "cuechange", "cut",
    "dblclick", "drag", "dragend", "dragenter", "dragleave", "dragover", "dragstart", "drop", "durationchange",
    "emptied", "ended", "error", "focus", "formdata", "gotpointercapture", "input", "invalid", "keydown", "keypress",
    "keyup", "load", "loadeddata", "loadedmetadata", "loadstart", "lostpointercapture", "mousedown", "mouseenter",
    "mouseleave", "mousemove", "mouseout", "mouseover", "mouseup", "mousewheel", "paste", "pause", "play", "playing",
    "pointercancel", "pointerdown", "pointerenter", "pointerleave", "pointermove", "pointerout", "pointerover",
    "pointerup", "progress", "ratechange", "reset", "resize", "scroll", "scrollend", "scrollsnapchange", "scrollsnapchanging", "securitypolicyviolation",
    "seeked", "seeking", "select", "selectionchange", "selectstart", "slotchange", "stalled", "submit", "suspend",
    "timeupdate", "toggle", "transitioncancel", "transitionend", "transitionrun", "transitionstart", "volumechange",
    "waiting", "wheel",
];

/// Handlers whose events are written with capitals.
const OLD_HANDLERS: [(&str, &str); 4] = [
    ("webkitanimationend", "webkitAnimationEnd"), ("webkitanimationiteration", "webkitAnimationIteration"),
    ("webkitanimationstart", "webkitAnimationStart"), ("webkittransitionend", "webkitTransitionEnd"),
];
/// Those that only media elements have.
const MEDIA_HANDLERS: &[&str] = &["encrypted", "enterpictureinpicture", "leavepictureinpicture", "waitingforkey"];
/// Those of buttons that ask for a permission.
const ASKER_HANDLERS: &[&str] = &["stream", "track", "location", "promptaction", "promptdismiss", "validationstatuschange"];

/// Where the handler of a type set on a target really goes.
fn handler_target(vm: &mut Vm, t: Target, kind: &Str) -> Target {
    match t {
        Target::Node(n)
            if (core(vm).doc.is_html(n, "body") || core(vm).doc.is_html(n, "frameset"))
                && WINDOW_HANDLERS.iter().any(|w| kind.is(w)) =>
        {
            Target::Window
        }
        t => t,
    }
}

/// The names of all attributes that can have code for events.
pub(super) fn handler_names() -> impl Iterator<Item = &'static str> {
    HANDLERS.iter().chain(WINDOW_HANDLERS.iter().filter(|w| !HANDLERS.contains(w))).chain(MEDIA_HANDLERS).chain(ASKER_HANDLERS).copied().chain(OLD_HANDLERS.iter().map(|h| h.0))
}
/// Whether there are events of a type that attributes can have code for.
pub(super) fn is_handler(kind: &str) -> bool {
    HANDLERS.contains(&kind) || OLD_HANDLERS.iter().any(|h| h.0 == kind) || WINDOW_HANDLERS.contains(&kind) || MEDIA_HANDLERS.contains(&kind) || ASKER_HANDLERS.contains(&kind)
}
/// An `on…` attribute was set or removed.
pub(super) fn attribute_handler(vm: &mut Vm, n: NodeId, name: &str) {
    let kind = &name[2..];
    // Their events have longer names than these attributes.
    let kind = match (kind, core(vm).doc.element(n).is_some_and(crate::smil::is_animation)) {
        ("begin", true) => "beginEvent",
        ("end", true) => "endEvent",
        ("repeat", true) => "repeatEvent",
        _ => OLD_HANDLERS.iter().find(|h| h.0 == kind).map_or(kind, |h| h.1),
    };
    let media = MEDIA_HANDLERS.contains(&kind);
    if ASKER_HANDLERS.contains(&kind) && !core(vm).doc.element(n).is_some_and(rustium_dom::is_asker) {
        return;
    }
    if !kind.ends_with("Event") && !is_handler(&name[2..]) || media && !["audio", "video"].iter().any(|m| core(vm).doc.is_html(n, m)) {
        return;
    }
    let kind = Str::from(kind);
    let t = handler_target(vm, Target::Node(n), &kind);
    let mut code = core(vm).doc.attr(n, name).map(str::to_string);
    if let Some(c) = code.clone() {
        let asker = crate::policy::Asker { node: Some(n), ..Default::default() };
        core(vm).at = if core(vm).rules.csp.is_empty() { None } else { vm.position() };
        code = code.filter(|_| core(vm).may_inline(crate::policy::Inline::ScriptAttr, &asker, &c));
    }
    let code = code.map(Handler::Code);
    super::ready(vm);
    put_handler(vm, t, kind, code);
}

/// Attributes that do nothing on objects without them, instead of throwing.
fn is_lenient(kind: &Str) -> bool {
    kind.is("mouseenter") || kind.is("mouseleave") || kind.is("readystatechange")
}

fn get_handler(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let kind = vm.captured(0);
    let kind = vm.text(kind);
    let t = match target_of(vm, this) {
        // Pages used to look at these on prototypes.
        Err(_) if is_lenient(&kind) => return Ok(Value::Undefined),
        t => t?,
    };
    let t = handler_target(vm, t, &kind);
    Ok(match listeners(vm, t) {
        Some(l) => handler_function(vm, t, &l, &kind),
        None => Value::Null,
    })
}
fn set_handler(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let kind = vm.captured(0);
    let kind = vm.text(kind);
    let t = match target_of(vm, this) {
        Err(_) if is_lenient(&kind) => return Ok(Value::Undefined),
        t => t?,
    };
    let t = handler_target(vm, t, &kind);
    let v = arg(args, 0);
    let h = v.as_obj().map(|_| Handler::Function(v));
    put_handler(vm, t, kind, h);
    Ok(Value::Undefined)
}

pub(super) fn install(vm: &mut Vm) {
    // The members of event classes come from the tables above.
    for class in c::EVENT..=c::WINDOW_CONTROLS_EVENT {
        let proto = js(vm).protos[class as usize];
        let own = own_fields(class);
        let first = lineage(class).into_iter().map(|k| own_fields(k).len()).sum::<usize>() - own.len();
        for (i, (name, _)) in own.iter().enumerate() {
            if *name == "returnValue" {
                continue;
            }
            let place = vec![Value::Num((first + i) as f64)];
            let g = vm.new_native_with(format!("get {name}").as_str(), 0, get_field, place, false);
            let v = vm.accessor(Value::Obj(g), Value::Undefined);
            let key = vm.heap.key(name);
            vm.put(proto, key, v, E | C | ACCESSOR);
        }
    }
    let protos = [c::HTML_ELEMENT, c::SVG_ELEMENT, c::MATHML_ELEMENT, c::DOCUMENT].map(|k| js(vm).protos[k as usize]);
    let global = vm.global;
    let mut everywhere: Vec<(&str, Vec<ObjId>)> =
        HANDLERS.iter().map(|&h| (h, protos.iter().copied().chain([global]).collect())).collect();
    let body = [c::HTML_BODY, c::HTML_FRAME_SET].map(|k| js(vm).protos[k as usize]);
    for &h in WINDOW_HANDLERS {
        everywhere.push((h, body.iter().copied().chain((!HANDLERS.contains(&h)).then_some(global)).collect()));
    }
    let doc = js(vm).protos[c::DOCUMENT as usize];
    for h in ["readystatechange", "visibilitychange", "fullscreenchange", "fullscreenerror"] {
        everywhere.push((h, vec![doc]));
    }
    for (h, places) in everywhere {
        add_handler(vm, h, &places);
    }
    for (h, kind) in OLD_HANDLERS {
        add_handler_for(vm, h, kind, &protos.iter().copied().chain([global]).collect::<Vec<_>>());
    }
    let animation = js(vm).protos[c::SVG_ANIMATION as usize];
    for h in ["begin", "end", "repeat"] {
        add_handler_for(vm, h, &format!("{h}Event"), &[animation]);
    }
}

/// Gives objects the `on…` attribute for a type of event.
pub(super) fn add_handler(vm: &mut Vm, h: &str, places: &[ObjId]) {
    add_handler_for(vm, h, h, places);
}
fn add_handler_for(vm: &mut Vm, h: &str, kind: &str, places: &[ObjId]) {
    let mark = vm.mark();
    let kind = vm.new_str(kind);
    vm.keep(kind);
    let g = vm.new_native_with(format!("get on{h}").as_str(), 0, get_handler, vec![kind], false);
    vm.keep(Value::Obj(g));
    let s = vm.new_native_with(format!("set on{h}").as_str(), 1, set_handler, vec![kind], false);
    let v = vm.accessor(Value::Obj(g), Value::Obj(s));
    vm.keep(v);
    let key = vm.heap.key(&format!("on{h}"));
    for &o in places {
        vm.put(o, key, v, E | C | ACCESSOR);
    }
    vm.release(mark);
}

/// Reports an exception that nothing caught.
pub(crate) fn report(vm: &mut Vm, e: Value) {
    if e.is_empty() {
        return;
    }
    let (first, text, file, line, column) = about(vm, e);
    report_as(vm, &format!("Uncaught {first}"), &format!("Uncaught {text}"), &file, line, column, e);
}
/// `errorInfo(e)`: the message, file, line and column for an error event.
pub(super) fn error_info(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let e = super::arg(args, 0);
    let (first, _, mut file, line, column) = about(vm, e);
    if file.is_empty() {
        file = core(vm).url.to_string();
    }
    let (m, f) = (vm.new_str(format!("Uncaught {first}")), vm.new_str(file));
    Ok(Value::Obj(vm.new_array(vec![m, f, Value::Num(line), Value::Num(column)])))
}
/// `cancel(event)`: cancels an event, even one that can't be.
pub(super) fn cancel(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    data(vm, super::arg(args, 0))?.canceled.set(true);
    Ok(Value::Undefined)
}
/// The message of an error, all that can be said about it, and where it was
/// made.
fn about(vm: &mut Vm, e: Value) -> (String, String, String, f64, f64) {
    vm.keep(e);
    let text = vm.error_text(e);
    let first = match e {
        Value::Obj(o) if !matches!(vm.heap[o].kind, Kind::Error(_)) => vm.describe(e),
        _ => text.lines().next().unwrap_or("").to_string(),
    };
    // The innermost place that the trace names.
    let place = text.lines().nth(1).map(|l| l.trim().trim_start_matches("at ").to_string()).unwrap_or_default();
    let place = place.rsplit_once('(').map_or(place.as_str(), |(_, p)| p.trim_end_matches(')')).to_string();
    let mut parts = place.rsplitn(3, ':');
    let column = parts.next().and_then(|p| p.parse::<f64>().ok());
    let line = parts.next().and_then(|p| p.parse::<f64>().ok());
    let file = parts.next().filter(|_| line.is_some()).unwrap_or("").to_string();
    (first, text, file, line.unwrap_or(0.0), column.unwrap_or(0.0))
}
/// Reports an error of which this much is known.
#[allow(clippy::too_many_arguments)]
pub(crate) fn report_as(vm: &mut Vm, message: &str, text: &str, file: &str, line: f64, column: f64, e: Value) {
    // Pages do not get to know what is wrong with scripts of others.
    let s = &js(vm).scripts;
    let muted = if file.is_empty() { s.is_muted } else { s.muted.contains(file) };
    let (message, file, line, column, e) = if muted { ("Script error.", "", 0.0, 0.0, Value::Null) } else { (message, file, line, column, e) };
    let mut handled = false;
    if is_listened(vm, "error") && !js(vm).reporting {
        js(vm).reporting = true;
        let (m, f) = (vm.new_str(message), vm.new_str(file));
        let fields = [
            ("message", m),
            ("filename", f),
            ("lineno", Value::Num(line)),
            ("colno", Value::Num(column)),
            ("error", e),
        ];
        let ev = new_event(vm, c::ERROR_EVENT, "error", false, true, &fields);
        handled = !fire(vm, Target::Window, ev);
        js(vm).reporting = false;
    }
    if handled {
        return;
    }
    match &core(vm).worker {
        Some(w) if !w.shared => {
            w.tell(crate::worker::WorkerEvent::Error { message: message.into(), file: file.into(), line, column });
        }
        _ => core(vm).log("error", text),
    }
}

fn composed_path(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let d = data(vm, this)?;
    let path = d.path.borrow().clone();
    let current = d.current.get();
    let same = |a: Value, b: Value| matches!((a.as_obj(), b.as_obj()), (Some(a), Some(b)) if a == b);
    let at = path.iter().position(|s| same(target_value(vm, s.at), current)).unwrap_or(0);
    // Closed shadow trees stay hidden from what is outside of them. How deep
    // each step is in them, from the one that the event is at.
    let mut shown = vec![false; path.len()];
    if let Some(s) = shown.get_mut(at) {
        *s = true;
    }
    let (mut level, mut limit) = (0, 0);
    for i in (0..at).rev() {
        level += path[i].closed[0] as i32;
        shown[i] = level <= limit;
        if path[i].closed[1] {
            level -= 1;
            limit = limit.min(level);
        }
    }
    let (mut level, mut limit) = (0, 0);
    for i in at + 1..path.len() {
        level += path[i].closed[1] as i32;
        shown[i] = level <= limit;
        if path[i].closed[0] {
            level -= 1;
            limit = limit.min(level);
        }
    }
    let mut out = Vec::new();
    for (s, _) in path.into_iter().zip(shown).filter(|s| s.1) {
        let v = target_value(vm, s.at);
        out.push(v);
    }
    Ok(Value::Obj(vm.new_array(out)))
}

fn init_event(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let d = data(vm, this)?;
    if d.dispatching.get() {
        return Ok(Value::Undefined);
    }
    *d.kind.borrow_mut() = vm.to_str(arg(args, 0))?;
    d.bubbles.set(vm.truthy(arg(args, 1)));
    d.cancelable.set(vm.truthy(arg(args, 2)));
    d.initialized.set(true);
    d.canceled.set(false);
    d.stop.set(false);
    d.stop_now.set(false);
    d.trusted.set(false);
    d.target.set(Value::Null);
    Ok(Value::Undefined)
}

/// The older `init…Event` methods, which take members in a fixed order.
fn init_fields(vm: &mut Vm, this: Value, args: &[Value], names: &[&str]) -> Res {
    let d = data(vm, this)?;
    if d.dispatching.get() {
        return Ok(Value::Undefined);
    }
    init_event(vm, this, args)?;
    let class = host_object(vm, this).map_or(0, |h| h.class);
    for (i, name) in names.iter().enumerate() {
        let v = arg(args, i + 3);
        if let Some(k) = field_index(class, name).filter(|_| !v.is_undefined()) {
            d.fields.borrow_mut()[k] = v;
        }
    }
    Ok(Value::Undefined)
}

pub(super) fn create_event(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let name = text(vm, args, 0)?.to_ascii_lowercase();
    let class = match name.as_str() {
        "event" | "events" | "htmlevents" | "svgevents" => c::EVENT,
        "customevent" => c::CUSTOM_EVENT,
        "uievent" | "uievents" => c::UI_EVENT,
        "mouseevent" | "mouseevents" => c::MOUSE_EVENT,
        "keyboardevent" => c::KEYBOARD_EVENT,
        "compositionevent" => c::COMPOSITION_EVENT,
        "focusevent" => c::FOCUS_EVENT,
        "messageevent" => c::MESSAGE_EVENT,
        "hashchangeevent" => c::HASH_CHANGE_EVENT,
        "beforeunloadevent" => c::BEFORE_UNLOAD_EVENT,
        "storageevent" => c::STORAGE_EVENT,
        // Those that scripts of ours make.
        "dragevent" | "textevent" | "devicemotionevent" | "deviceorientationevent" => {
            let name = vm.new_str(name);
            vm.keep(name);
            let e = hosted(vm, "legacyEvent", &[name])?;
            let d = data(vm, e)?;
            d.initialized.set(false);
            return Ok(e);
        }
        _ => {
            let m = format!("The provided event type ('{name}') is invalid.");
            return Err(failed(vm, "NotSupportedError", &m));
        }
    };
    let e = new_event(vm, class, "", false, false, &[]);
    let d = data(vm, Value::Obj(e))?;
    d.initialized.set(false);
    d.trusted.set(false);
    d.composed.set(false);
    Ok(Value::Obj(e))
}

fn mouse_position(vm: &mut Vm, this: Value) -> (f64, f64) {
    let get = |vm: &mut Vm, k: &str| match field(vm, this, k) {
        Value::Num(n) => n,
        _ => 0.0,
    };
    (get(vm, "clientX"), get(vm, "clientY"))
}
/// The position relative to the padding box of the target.
fn mouse_offset(vm: &mut Vm, this: Value) -> Res<(f64, f64)> {
    let (x, y) = mouse_position(vm, this);
    let target = data(vm, this)?.target.get();
    let target = as_node(vm, target);
    let core = super::frames::fitted(vm);
    core.update();
    let Some(n) = target else {
        let (sx, sy) = core.scroll.page;
        return Ok((x + sx as f64, y + sy as f64));
    };
    Ok(core.element_rect(n).map_or((x, y), |r| {
        let (sx, sy) = core.scroll.page;
        let border = core.styles.get(n).map_or((0.0, 0.0), |s| (s.border(3), s.border(0)));
        (x + (sx - r.x0 - border.0) as f64, y + (sy - r.y0 - border.1) as f64)
    }))
}
/// Keys that events only tell of when asked: how they are called in the init
/// dictionaries, after `modifier`, and by `getModifierState`.
const RARE_KEYS: [(&str, &str); 10] = [
    ("modifierAltGraph", "AltGraph"), ("modifierCapsLock", "CapsLock"), ("modifierFn", "Fn"), ("modifierFnLock", "FnLock"),
    ("modifierHyper", "Hyper"), ("modifierNumLock", "NumLock"), ("modifierScrollLock", "ScrollLock"), ("modifierSuper", "Super"),
    ("modifierSymbol", "Symbol"), ("modifierSymbolLock", "SymbolLock"),
];

fn modifier_state(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let asked = text(vm, args, 0)?;
    if let Some(i) = RARE_KEYS.iter().position(|k| k.1 == asked) {
        return Ok(Value::Bool(data(vm, this)?.keys.get() >> i & 1 != 0));
    }
    let name = match asked.as_str() {
        "Alt" => "altKey",
        "Control" => "ctrlKey",
        "Shift" => "shiftKey",
        "Meta" => "metaKey",
        _ => return Ok(Value::Bool(false)),
    };
    Ok(field(vm, this, name))
}

const EXCEPTIONS: &[(&str, i32)] = &[
    ("IndexSizeError", 1),
    ("HierarchyRequestError", 3),
    ("WrongDocumentError", 4),
    ("InvalidCharacterError", 5),
    ("NoModificationAllowedError", 7),
    ("NotFoundError", 8),
    ("NotSupportedError", 9),
    ("InUseAttributeError", 10),
    ("InvalidStateError", 11),
    ("SyntaxError", 12),
    ("InvalidModificationError", 13),
    ("NamespaceError", 14),
    ("InvalidAccessError", 15),
    ("TypeMismatchError", 17),
    ("SecurityError", 18),
    ("NetworkError", 19),
    ("AbortError", 20),
    ("URLMismatchError", 21),
    ("QuotaExceededError", 22),
    ("TimeoutError", 23),
    ("InvalidNodeTypeError", 24),
    ("DataCloneError", 25),
];

fn exception_part(vm: &mut Vm, this: Value, key: Option<SymId>) -> Res {
    let (Value::Obj(o), Some(k)) = (this, key) else { return Err(illegal(vm)) };
    match vm.slot(o, PropKey::Sym(k)) {
        Some(p) => Ok(p.value),
        None => Err(illegal(vm)),
    }
}

fn new_exception(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let message = if arg(args, 0).is_undefined() { String::new() } else { text(vm, args, 0)? };
    let name = match arg(args, 1) {
        Value::Undefined => "Error".to_string(),
        Value::Obj(_) => {
            let n = member(vm, arg(args, 1), "name")?;
            if n.is_undefined() { "Error".to_string() } else { vm.to_text(n)? }
        }
        _ => text(vm, args, 1)?,
    };
    let e = plain_error(vm, &name, message);
    if let (Value::Obj(t), Some(o)) = (vm.new_target, e.as_obj()) {
        let key = vm.heap.key("prototype");
        if let Value::Obj(p) = vm.get(t, key)? {
            vm.force_proto(o, Some(p));
        }
    }
    Ok(e)
}

macro_rules! cell {
    ($name:ident) => {
        |vm, this, _| Ok(Value::Bool(data(vm, this)?.$name.get()))
    };
}

pub(super) const DEFS: &[Def] = &[
    Def {
        class: c::EVENT_TARGET,
        ctor: Some((0, |vm, _, _| super::construct(vm, c::EVENT_TARGET, 0, None))),
        members: &[
            M::Fn("addEventListener", 2, add_listener),
            M::Fn("removeEventListener", 2, remove_listener),
            M::Fn("dispatchEvent", 1, dispatch_event),
        ],
    },
    Def {
        class: c::EVENT,
        ctor: None,
        members: &[
            M::Get("type", |vm, this, _| {
                let k = data(vm, this)?.kind.borrow().clone();
                string(vm, k)
            }),
            M::Get("target", |vm, this, _| Ok(data(vm, this)?.target.get())),
            M::Get("srcElement", |vm, this, _| Ok(data(vm, this)?.target.get())),
            M::Get("currentTarget", |vm, this, _| Ok(data(vm, this)?.current.get())),
            M::Get("eventPhase", |vm, this, _| Ok(Value::Num(data(vm, this)?.phase.get() as f64))),
            M::Get("bubbles", cell!(bubbles)),
            M::Get("cancelable", cell!(cancelable)),
            M::Get("composed", cell!(composed)),
            M::Get("defaultPrevented", cell!(canceled)),
            M::Get("timeStamp", |vm, this, _| Ok(Value::Num(data(vm, this)?.time.get()))),
            M::GetSet(
                "returnValue",
                |vm, this, _| Ok(Value::Bool(!data(vm, this)?.canceled.get())),
                |vm, this, args| {
                    let d = data(vm, this)?;
                    if !vm.truthy(arg(args, 0)) && d.cancelable.get() && !d.passive.get() {
                        d.canceled.set(true);
                    }
                    Ok(Value::Undefined)
                },
            ),
            M::GetSet("cancelBubble", cell!(stop), |vm, this, args| {
                if vm.truthy(arg(args, 0)) {
                    data(vm, this)?.stop.set(true);
                }
                Ok(Value::Undefined)
            }),
            M::Fn("preventDefault", 0, |vm, this, _| {
                let d = data(vm, this)?;
                if d.cancelable.get() && !d.passive.get() {
                    d.canceled.set(true);
                }
                Ok(Value::Undefined)
            }),
            M::Fn("stopPropagation", 0, |vm, this, _| {
                data(vm, this)?.stop.set(true);
                Ok(Value::Undefined)
            }),
            M::Fn("stopImmediatePropagation", 0, |vm, this, _| {
                let d = data(vm, this)?;
                d.stop.set(true);
                d.stop_now.set(true);
                Ok(Value::Undefined)
            }),
            M::Fn("composedPath", 0, composed_path),
            M::Fn("initEvent", 1, init_event),
            M::Const("NONE", 0),
            M::Const("CAPTURING_PHASE", 1),
            M::Const("AT_TARGET", 2),
            M::Const("BUBBLING_PHASE", 3),
        ],
    },
    Def {
        class: c::CUSTOM_EVENT,
        ctor: None,
        members: &[M::Fn("initCustomEvent", 1, |vm, this, args| init_fields(vm, this, args, &["detail"]))],
    },
    Def {
        class: c::UI_EVENT,
        ctor: None,
        members: &[M::Fn("initUIEvent", 1, |vm, this, args| init_fields(vm, this, args, &["view", "detail"]))],
    },
    Def {
        class: c::MOUSE_EVENT,
        ctor: None,
        members: &[
            M::Get("x", |vm, this, _| data(vm, this).map(|_| Value::Num(mouse_position(vm, this).0))),
            M::Get("y", |vm, this, _| data(vm, this).map(|_| Value::Num(mouse_position(vm, this).1))),
            M::Get("pageX", |vm, this, _| data(vm, this).map(|_| Value::Num(mouse_position(vm, this).0 + core(vm).scroll.page.0 as f64))),
            M::Get("pageY", |vm, this, _| data(vm, this).map(|_| Value::Num(mouse_position(vm, this).1 + core(vm).scroll.page.1 as f64))),
            M::Get("layerX", |vm, this, _| Ok(Value::Num(mouse_offset(vm, this)?.0))),
            M::Get("layerY", |vm, this, _| Ok(Value::Num(mouse_offset(vm, this)?.1))),
            M::Get("offsetX", |vm, this, _| Ok(Value::Num(mouse_offset(vm, this)?.0))),
            M::Get("offsetY", |vm, this, _| Ok(Value::Num(mouse_offset(vm, this)?.1))),
            M::Fn("getModifierState", 1, modifier_state),
            M::Fn("initMouseEvent", 1, |vm, this, args| {
                init_fields(
                    vm,
                    this,
                    args,
                    &[
                        "view", "detail", "screenX", "screenY", "clientX", "clientY", "ctrlKey", "altKey", "shiftKey",
                        "metaKey", "button", "relatedTarget",
                    ],
                )
            }),
        ],
    },
    Def {
        class: c::WHEEL_EVENT,
        ctor: None,
        members: &[M::Const("DOM_DELTA_PIXEL", 0), M::Const("DOM_DELTA_LINE", 1), M::Const("DOM_DELTA_PAGE", 2)],
    },
    Def {
        class: c::POINTER_EVENT,
        ctor: None,
        members: &[
            M::Fn("getCoalescedEvents", 0, |vm, _, _| Ok(Value::Obj(vm.new_array(Vec::new())))),
            M::Fn("getPredictedEvents", 0, |vm, _, _| Ok(Value::Obj(vm.new_array(Vec::new())))),
        ],
    },
    Def {
        class: c::KEYBOARD_EVENT,
        ctor: None,
        members: &[
            M::Fn("getModifierState", 1, modifier_state),
            M::Fn("initKeyboardEvent", 1, |vm, this, args| {
                init_fields(vm, this, args, &["view", "key", "location", "ctrlKey", "altKey", "shiftKey", "metaKey"])
            }),
            M::Const("DOM_KEY_LOCATION_STANDARD", 0),
            M::Const("DOM_KEY_LOCATION_LEFT", 1),
            M::Const("DOM_KEY_LOCATION_RIGHT", 2),
            M::Const("DOM_KEY_LOCATION_NUMPAD", 3),
        ],
    },
    Def {
        class: c::COMPOSITION_EVENT,
        ctor: None,
        members: &[M::Fn("initCompositionEvent", 1, |vm, this, args| init_fields(vm, this, args, &["view", "data"]))],
    },
    Def {
        class: c::MESSAGE_EVENT,
        ctor: None,
        members: &[M::Fn("initMessageEvent", 1, |vm, this, args| {
            init_fields(vm, this, args, &["data", "origin", "lastEventId", "source", "ports"])
        })],
    },
    Def {
        class: c::STORAGE_EVENT,
        ctor: None,
        members: &[M::Fn("initStorageEvent", 1, |vm, this, args| {
            init_fields(vm, this, args, &["key", "oldValue", "newValue", "url", "storageArea"])
        })],
    },
    Def {
        class: c::BEFORE_UNLOAD_EVENT,
        ctor: None,
        members: &[M::GetSet(
            "returnValue",
            |vm, this, _| Ok(field(vm, this, "returnValue")),
            |vm, this, args| {
                let d = data(vm, this)?;
                let v = vm.to_string(arg(args, 0))?;
                d.fields.borrow_mut()[0] = Value::Str(v);
                Ok(Value::Undefined)
            },
        )],
    },
    Def {
        class: c::DOM_EXCEPTION,
        ctor: Some((0, new_exception)),
        members: &[
            M::Get("name", |vm, this, _| {
                let k = js(vm).name_key;
                exception_part(vm, this, k)
            }),
            M::Get("message", |vm, this, _| {
                let k = js(vm).message_key;
                exception_part(vm, this, k)
            }),
            M::Get("code", |vm, this, _| {
                let k = js(vm).name_key;
                let name = exception_part(vm, this, k)?;
                let name = vm.text(name).to_string();
                Ok(Value::Num(EXCEPTIONS.iter().find(|e| e.0 == name).map_or(0, |e| e.1) as f64))
            }),
            M::Const("INDEX_SIZE_ERR", 1),
            M::Const("DOMSTRING_SIZE_ERR", 2),
            M::Const("HIERARCHY_REQUEST_ERR", 3),
            M::Const("WRONG_DOCUMENT_ERR", 4),
            M::Const("INVALID_CHARACTER_ERR", 5),
            M::Const("NO_DATA_ALLOWED_ERR", 6),
            M::Const("NO_MODIFICATION_ALLOWED_ERR", 7),
            M::Const("NOT_FOUND_ERR", 8),
            M::Const("NOT_SUPPORTED_ERR", 9),
            M::Const("INUSE_ATTRIBUTE_ERR", 10),
            M::Const("INVALID_STATE_ERR", 11),
            M::Const("SYNTAX_ERR", 12),
            M::Const("INVALID_MODIFICATION_ERR", 13),
            M::Const("NAMESPACE_ERR", 14),
            M::Const("INVALID_ACCESS_ERR", 15),
            M::Const("VALIDATION_ERR", 16),
            M::Const("TYPE_MISMATCH_ERR", 17),
            M::Const("SECURITY_ERR", 18),
            M::Const("NETWORK_ERR", 19),
            M::Const("ABORT_ERR", 20),
            M::Const("URL_MISMATCH_ERR", 21),
            M::Const("QUOTA_EXCEEDED_ERR", 22),
            M::Const("TIMEOUT_ERR", 23),
            M::Const("INVALID_NODE_TYPE_ERR", 24),
            M::Const("DATA_CLONE_ERR", 25),
        ],
    },
];
