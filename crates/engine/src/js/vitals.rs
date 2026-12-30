//! What a page can learn about how it does (Paint Timing, Largest Contentful
//! Paint, Element Timing, Layout Instability, Event Timing, Long Tasks and
//! Long Animation Frames). Notes are taken here, and `boot/vitals.js` makes
//! objects of them once someone asks.

use super::event::Target;
use super::*;
use rustium_css::style::Image;
use rustium_css::tokenizer::Token;
use rustium_css::PseudoElement;
use rustium_layout::{Fragment, FragmentKind, Replaced};
use rustium_paint::{space_below, Rect, Space};
use std::cell::Cell;
use rustium_dom::quick::HashSet;
use std::time::Instant;

/// The kinds of notes, as bits for what observers want.
const PAINT: u32 = 1;
const LARGEST: u32 = 2;
const ELEMENT: u32 = 4;
const SHIFT: u32 = 8;
const EVENT: u32 = 16;
const FIRST_INPUT: u32 = 32;
const LONG_TASK: u32 = 64;
const LONG_FRAME: u32 = 128;

/// How many notes of each kind are kept for those who ask later.
const LIMITS: [usize; 8] = [2, 150, 150, 150, 150, 1, 200, 200];
/// Anything longer than this many milliseconds is long.
const LONG: f64 = 50.0;
/// How long scripts in a frame have to be to be told of.
const LONG_SCRIPT: f64 = 5.0;
/// How long input has to take to be told of by itself.
const SLOW: f64 = 104.0;
/// How long a shift counts as an answer to input.
const ANSWER: f64 = 500.0;
/// Shifts by fewer pixels are none.
const NOTICEABLE: f32 = 3.0;

/// The events that Event Timing is about.
const EVENTS: [&str; 36] = [
    "auxclick", "beforeinput", "click", "compositionend", "compositionstart", "compositionupdate", "contextmenu", "dblclick",
    "dragend", "dragenter", "dragleave", "dragover", "dragstart", "drop", "gotpointercapture", "input", "keydown", "keypress",
    "keyup", "lostpointercapture", "mousedown", "mouseenter", "mouseleave", "mouseout", "mouseover", "mouseup", "pointercancel",
    "pointerdown", "pointerenter", "pointerleave", "pointerout", "pointerover", "pointerup", "touchcancel", "touchend", "touchstart",
];

/// A value for scripts.
#[derive(Clone)]
pub enum Bit {
    Num(f64),
    Flag(bool),
    Text(String),
    Node(Option<NodeId>),
    List(Vec<Bit>),
}
impl From<f64> for Bit {
    fn from(v: f64) -> Bit {
        Bit::Num(v)
    }
}
impl From<bool> for Bit {
    fn from(v: bool) -> Bit {
        Bit::Flag(v)
    }
}
impl From<&str> for Bit {
    fn from(v: &str) -> Bit {
        Bit::Text(v.into())
    }
}
impl From<String> for Bit {
    fn from(v: String) -> Bit {
        Bit::Text(v)
    }
}
impl From<Option<NodeId>> for Bit {
    fn from(v: Option<NodeId>) -> Bit {
        Bit::Node(v)
    }
}
impl From<Rect> for Bit {
    fn from(r: Rect) -> Bit {
        Bit::List([r.x0, r.y0, r.w(), r.h()].map(|v| Bit::Num(v as f64)).into())
    }
}
macro_rules! bits {
    ($($v:expr),* $(,)?) => { vec![$(Bit::from($v)),*] };
}

type Key = (NodeId, Option<PseudoElement>, u32);
/// Where a box was in a frame.
#[derive(Clone)]
struct Spot {
    /// Where it starts: as laid out, the same however far things are
    /// scrolled, and with transforms.
    starts: [(f32, f32); 3],
    by: (f32, f32),
    /// All of it, and what surrounds that lets one see.
    whole: Rect,
    clip: Rect,
    /// Whether it stays where it is when the page is scrolled.
    fixed: bool,
    upright: bool,
}
impl Spot {
    fn seen(&self) -> Option<Rect> {
        Some(common(self.whole, self.clip)).filter(|r| is_there(*r))
    }
}

/// An event that waits for the next frame.
struct Heard {
    kind: String,
    start: f64,
    begin: f64,
    end: f64,
    cancelable: bool,
    target: Option<NodeId>,
    /// The frame has come, and it took this long.
    took: Option<f64>,
    /// Zero for those that are not part of any, nothing while that is open.
    interaction: Option<u64>,
}
/// A script that took long.
struct Ran {
    start: f64,
    end: f64,
    how: &'static str,
    invoker: String,
    place: Place,
    /// Styling and layout that it asked for.
    forced: (f64, f64),
}
/// URL, name of the function, and where that is.
type Place = Option<(String, String, u32, u32, u32)>;

#[derive(Default)]
pub struct Vitals {
    /// The kinds that observers want at once.
    wanted: u32,
    /// The shortest events that they want.
    threshold: f64,
    notes: Vec<(usize, Vec<Bit>)>,
    counts: [usize; 8],
    dropped: [usize; 8],
    // What has been painted.
    fresh: Option<(u64, u64)>,
    /// When it may be looked at again.
    next_look: f64,
    painted: bool,
    pub(crate) contentful: bool,
    largest: f64,
    /// Input or scrolling has ended the search for the largest thing.
    settled: bool,
    told: HashSet<(NodeId, String)>,
    texts: HashSet<NodeId>,
    /// When images came for elements.
    pub came: HashMap<NodeId, Instant>,
    /// Text looks different since the last time, with a font that came.
    pub refonted: bool,
    spots: HashMap<Key, Spot>,
    // Input.
    heard: Vec<Heard>,
    last_input: Option<f64>,
    first_input: bool,
    pub counted: HashMap<String, u64>,
    interactions: u64,
    number: u64,
    /// The interactions that a pointer and keys are in.
    pressed: Option<u64>,
    clicked: Option<u64>,
    keys: HashMap<String, u64>,
    // Frames.
    work: Option<f64>,
    /// How long tasks since the last frame took.
    tasks: Vec<f64>,
    first_event: f64,
    rendering: Option<(f64, f64)>,
    ran: Vec<Ran>,
    /// What styling and layout had taken before the script that runs, and
    /// before the frame.
    forced: (f64, f64),
    before: (f64, f64),
    /// A script runs that will be told of.
    pub within: bool,
    depth: u32,
}

thread_local! {
    /// When the input that is being dealt with came.
    static INPUT: Cell<Option<Instant>> = const { Cell::new(None) };
}
/// Does something because of input. Events in it count from now on.
pub(crate) fn at_input<R>(f: impl FnOnce() -> R) -> R {
    let before = INPUT.replace(Some(INPUT.get().unwrap_or_else(Instant::now)));
    let r = f();
    INPUT.set(before);
    r
}
/// The time that a new event gets.
pub(crate) fn event_time(vm: &mut Vm) -> f64 {
    let start = js(vm).timers.start;
    match INPUT.get() {
        Some(t) => (t.saturating_duration_since(start).as_secs_f64() * 10_000.0).floor() / 10.0,
        None => window::now(vm),
    }
}

/// When there is something to do, in milliseconds.
pub(crate) fn wake(core: &Core) -> Option<f64> {
    let v = &core.js.vitals;
    if core.worker.is_some() {
        return None;
    }
    let events = (v.heard.iter().any(|h| h.took.is_none())).then_some(0.0);
    let look = (looks(core) && v.is_stale(core)).then_some(v.next_look);
    events.into_iter().chain(look).reduce(f64::min)
}
/// Whether anything still depends on what is painted.
fn looks(core: &Core) -> bool {
    let v = &core.js.vitals;
    core.scripting && core.pending_sheets == 0 && (!v.contentful || !v.settled || v.wants(ELEMENT | SHIFT) || v.counts[3] < LIMITS[3])
}

impl Vitals {
    /// How often canvases were drawn on, while that matters.
    fn drawings(&self, core: &Core) -> u64 {
        if self.contentful { 0 } else { core.canvases.values().map(|c| c.changes() as u64).sum() }
    }
    fn wants(&self, kinds: u32) -> bool {
        self.wanted & kinds != 0
    }
    fn is_stale(&self, core: &Core) -> bool {
        core.dirty != crate::core::Dirty::Clean || self.fresh != Some((core.generation, self.drawings(core)))
    }
    fn note(&mut self, kind: u32, bits: Vec<Bit>) {
        let i = kind.trailing_zeros() as usize;
        if self.counts[i] < LIMITS[i] {
            self.counts[i] += 1;
        } else {
            self.dropped[i] += 1;
            if !self.wants(kind) {
                return;
            }
        }
        self.notes.push((i, bits));
    }
}

fn to_value(vm: &mut Vm, b: &Bit) -> Value {
    match b {
        Bit::Num(v) => Value::Num(*v),
        Bit::Flag(v) => Value::Bool(*v),
        Bit::Text(s) => {
            let v = vm.new_str(s.as_str());
            vm.keep(v);
            v
        }
        Bit::Node(n) => {
            // Those in shadow trees are nobody's business.
            let doc = &core_ref(vm).doc;
            let n = n.filter(|&n| doc.shadow(doc.root(n)).is_none());
            n.map_or(Value::Null, |n| wrap(vm, n))
        }
        Bit::List(l) => {
            let l = l.iter().map(|b| to_value(vm, b)).collect();
            let v = Value::Obj(vm.new_array(l));
            vm.keep(v);
            v
        }
    }
}

/// Tells observers if there is anything for them.
fn tell(vm: &mut Vm) {
    let v = &js(vm).vitals;
    if v.notes.iter().any(|n| v.wanted & (1 << n.0) != 0) {
        if let Err(e) = hosted(vm, "vitals", &[]) {
            report(vm, e);
        }
        checkpoint(vm);
    }
}

// ---- frames --------------------------------------------------------------

/// After everything else in a turn of the event loop that may have a frame.
pub(crate) fn after_frame(vm: &mut Vm) {
    let time = window::now(vm);
    let core_ = core_ref(vm);
    let v = &core_.js.vitals;
    if looks(core_) && v.is_stale(core_) && time >= v.next_look {
        look(vm);
    }
    events_done(vm);
    tell(vm);
}

/// Times one task, timer or callback of the event loop.
pub(crate) fn timed<R>(vm: &mut Vm, f: impl FnOnce(&mut Vm) -> R) -> R {
    timed_as(vm, false, f)
}
/// The same for the making of a frame.
pub(crate) fn timed_frame<R>(vm: &mut Vm, f: impl FnOnce(&mut Vm) -> R) -> R {
    timed_as(vm, true, f)
}
fn timed_as<R>(vm: &mut Vm, frame: bool, f: impl FnOnce(&mut Vm) -> R) -> R {
    if js(vm).vitals.depth > 0 {
        return f(vm);
    }
    let start = window::now(vm);
    js(vm).vitals.depth = 1;
    let r = f(vm);
    let end = window::now(vm);
    let v = &mut js(vm).vitals;
    v.depth = 0;
    v.work.get_or_insert(start);
    let long = end - start;
    if !frame {
        v.tasks.push(long);
    }
    if long >= LONG {
        v.note(LONG_TASK, bits!["self", start, long.round()]);
    }
    r
}
/// The time at which a frame begins to be made, and at which it is laid out.
pub(crate) fn rendering(vm: &mut Vm, laid_out: bool) {
    let time = window::now(vm);
    let v = &mut js(vm).vitals;
    if v.rendering.is_none() {
        v.before = crate::core::times();
    }
    let r = v.rendering.get_or_insert((time, time));
    if laid_out {
        r.1 = time;
    }
}
/// Ends an animation frame: after it was made, or because there is none.
pub(crate) fn end_frame(vm: &mut Vm) {
    let end = window::now(vm);
    let waits = core(vm).dirty != crate::core::Dirty::Clean || js(vm).timers.has_frames();
    let v = &mut js(vm).vitals;
    let Some(start) = v.work else { return };
    if v.rendering.is_none() && waits {
        // Changes will be seen in the next frame, which is a part of this.
        if js(vm).timers.has_frames() && end - start < 1000.0 {
            return;
        }
        if end - start >= LONG {
            rendering(vm, true);
            core(vm).update();
        }
    }
    let end = window::now(vm);
    let v = &mut js(vm).vitals;
    v.work = None;
    let rendering = v.rendering.take();
    let ran = std::mem::take(&mut v.ran);
    let (mut tasks, first) = (std::mem::take(&mut v.tasks), std::mem::take(&mut v.first_event));
    if end - start < LONG {
        return;
    }
    let render_start = rendering.map_or(f64::MAX, |r| r.0);
    let ran_forced = ran.iter().filter(|r| r.start >= render_start).fold((0.0, 0.0), |s, r| (s.0 + r.forced.0, s.1 + r.forced.1));
    let scripts = ran.into_iter().map(|r| {
        let (url, name, at, line, column) = match r.place {
            Some((url, name, at, line, column)) => (url, name, at as f64, line as f64, column as f64),
            None => (String::new(), String::new(), -1.0, -1.0, -1.0),
        };
        Bit::List(bits![r.start, r.end - r.start, r.how, r.invoker, url, name, at, line, column, r.forced.0, r.forced.1])
    });
    let scripts = Bit::List(scripts.collect());
    let (render, layout) = rendering.unwrap_or((0.0, 0.0));
    let took = ((end - start) * 10.0).round() / 10.0;
    let shown = if rendering.is_some() { start + took } else { 0.0 };
    // The frame counts as a part of the longest task.
    tasks.sort_by(|a, b| b.total_cmp(a));
    if rendering.is_some() {
        let made = end - render;
        if let Some(t) = tasks.first_mut() { *t += made } else { tasks.push(made) }
    }
    let busy: f64 = tasks.iter().map(|t| (t - LONG).max(0.0)).sum();
    let done = crate::core::times();
    let forced: (f64, f64) = ran_forced;
    let spent = |i: f64, before: f64, forced: f64| if rendering.is_some() { (i - before - forced).max(0.0) } else { 0.0 };
    let (style, lay) = (spent(done.0, v.before.0, forced.0), spent(done.1, v.before.1, forced.1));
    v.note(LONG_FRAME, bits![start, took, render, layout, first, busy, shown, scripts, style, lay]);
    tell(vm);
}

/// Runs a script or callback, and takes a note if that takes long.
pub(crate) fn ran<R>(vm: &mut Vm, f: Value, how: &'static str, who: impl FnOnce(&mut Vm) -> String, run: impl FnOnce(&mut Vm) -> R) -> R {
    // Only what the browser calls itself, not what is called from there.
    if js(vm).vitals.within {
        return run(vm);
    }
    let start = began(vm);
    js(vm).vitals.within = true;
    let place = if matches!(f, Value::Undefined) { None } else { Some(f) };
    let r = run(vm);
    js(vm).vitals.within = false;
    let end = window::now(vm);
    if end - start >= LONG_SCRIPT {
        let place = place.and_then(|f| vm.whereabouts(f));
        note_script(vm, start, how, who, place);
    }
    r
}
/// Marks the start of a script for `note_script`.
pub(crate) fn began(vm: &mut Vm) -> f64 {
    js(vm).vitals.forced = crate::core::times();
    window::now(vm)
}
/// Runs jobs, which count as a script if nothing else led to them.
pub(crate) fn jobs(vm: &mut Vm) {
    if js(vm).vitals.within || core(vm).worker.is_some() {
        vm.run_jobs();
        return;
    }
    let start = began(vm);
    js(vm).vitals.within = true;
    vm.run_jobs();
    js(vm).vitals.within = false;
    note_script(vm, start, "resolve-promise", |_| "Promise.then".into(), None);
}
pub(crate) fn note_script(vm: &mut Vm, start: f64, how: &'static str, who: impl FnOnce(&mut Vm) -> String, place: Place) {
    let end = window::now(vm);
    if end - start < LONG_SCRIPT {
        return;
    }
    let invoker = who(vm);
    let v = &mut js(vm).vitals;
    let done = crate::core::times();
    let forced = (done.0 - v.forced.0, done.1 - v.forced.1);
    v.forced = done;
    v.ran.push(Ran { start, end, how, invoker, place, forced });
}

// ---- input ---------------------------------------------------------------

/// Notes an event that was dispatched, or would have been if anyone listened.
pub(crate) fn heard(vm: &mut Vm, kind: &str, target: Target, start: f64, begin: f64, cancelable: bool, key: Option<&str>) {
    if !EVENTS.contains(&kind) {
        return;
    }
    let end = window::now(vm);
    let v = &mut js(vm).vitals;
    match v.counted.get_mut(kind) {
        Some(n) => *n += 1,
        None => drop(v.counted.insert(kind.to_string(), 1)),
    }
    if v.first_event == 0.0 {
        v.first_event = start;
    }
    let new = |v: &mut Vitals| {
        v.interactions += 1;
        v.number += 7;
        v.number + 1000
    };
    let interaction = match kind {
        "pointerdown" => {
            let id = new(v);
            (v.pressed, v.clicked) = (Some(id), Some(id));
            Some(id)
        }
        "pointerup" => {
            Some(v.pressed.take().unwrap_or(0))
        }
        // Another one that this leads to is not the user's.
        "click" | "auxclick" => Some(v.clicked.take().or(v.keys.values().next().copied()).unwrap_or(0)),
        "keydown" => {
            let id = new(v);
            v.keys.insert(key.unwrap_or_default().to_string(), id);
            Some(id)
        }
        "keypress" => Some(v.keys.values().max().copied().unwrap_or(0)),
        "keyup" => Some(v.keys.remove(key.unwrap_or_default()).unwrap_or(0)),
        _ => Some(0),
    };
    if matches!(kind, "pointerdown" | "mousedown" | "keydown" | "click") {
        v.last_input = Some(start);
        v.settled = true;
    }
    let target = if let Target::Node(n) = target { Some(n) } else { None };
    v.heard.push(Heard { kind: kind.into(), start, begin, end, cancelable, target, took: None, interaction });
}
/// The page has been scrolled.
pub(crate) fn scrolled(core: &mut Core) {
    core.js.vitals.settled = true;
}

/// After a frame, events have been answered.
fn events_done(vm: &mut Vm) {
    if js(vm).vitals.heard.is_empty() {
        return;
    }
    let end = window::now(vm);
    let v = &mut js(vm).vitals;
    v.heard.iter_mut().filter(|h| h.took.is_none()).for_each(|h| h.took = Some(((end - h.start) / 8.0).round() * 8.0));
    let done = std::mem::take(&mut v.heard);
    for h in done {
        let took = h.took.unwrap_or_default().max(0.0);
        let selector = h.target.map_or(String::new(), |n| selector(core(vm), n));
        let interaction = h.interaction.unwrap_or(0) as f64;
        let b = |cancelable: bool| bits![h.kind.as_str(), h.start, took, h.begin, h.end, cancelable, h.target, selector.as_str(), interaction];
        let v = &mut js(vm).vitals;
        if !v.first_input && matches!(h.kind.as_str(), "pointerdown" | "mousedown" | "keydown" | "click") {
            v.first_input = true;
            v.note(FIRST_INPUT, b(h.cancelable));
        }
        let least = if v.wants(EVENT) { v.threshold.max(16.0) } else { SLOW };
        if took >= least {
            // Only those that are slow by any measure are kept for later.
            if took >= SLOW || v.wants(EVENT) {
                v.note(EVENT, b(h.cancelable));
            }
        }
    }
}
/// How an element is named, roughly.
fn selector(core: &Core, n: NodeId) -> String {
    let Some(e) = core.doc.element(n) else { return String::new() };
    let name = e.name.to_ascii_lowercase();
    match (core.doc.attr(n, "id").filter(|v| !v.is_empty()), core.doc.attr(n, "src").filter(|v| !v.is_empty())) {
        (Some(id), _) => format!("{name}#{id}"),
        (_, Some(src)) => format!("{name}[src=\"{src}\"]"),
        _ => name,
    }
}
/// What an event listener is called in notes: `IMG#logo.onload`.
pub(crate) fn listener_name(vm: &mut Vm, t: Target, kind: &str) -> String {
    let who = match t {
        Target::Window => "Window".to_string(),
        Target::Node(n) => {
            let core = core(vm);
            match core.doc.element(n) {
                None => "Document".into(),
                Some(e) => {
                    let name = if e.ns == rustium_dom::Namespace::Html { e.name.to_ascii_uppercase() } else { e.name.to_string() };
                    match (core.doc.attr(n, "id").filter(|v| !v.is_empty()), core.doc.attr(n, "src").filter(|v| !v.is_empty())) {
                        (Some(id), _) => format!("{name}#{id}"),
                        (_, Some(src)) => format!("{name}[src=\"{src}\"]"),
                        _ => name,
                    }
                }
            }
        }
        Target::Object(o) => class_name(vm, o),
    };
    format!("{who}.on{kind}")
}
fn class_name(vm: &mut Vm, o: ObjId) -> String {
    let mark = vm.mark();
    let name = member(vm, Value::Obj(o), "constructor").and_then(|c| member(vm, c, "name")).and_then(|n| vm.to_text(n)).unwrap_or_default();
    vm.release(mark);
    name
}

// ---- what is painted -----------------------------------------------------

struct Sight {
    node: NodeId,
    url: String,
    seen: Rect,
    /// The size it is shown with, and its own.
    shown: f64,
    natural: (f32, f32),
    loaded: f64,
    /// Whether it is of a background.
    behind: bool,
}
struct Walk<'a> {
    core: &'a Core,
    images: Vec<Sight>,
    /// The text that each block has, in their order.
    texts: Vec<(NodeId, Rect)>,
    text_at: HashMap<NodeId, usize>,
    any: bool,
    content: bool,
    spots: HashMap<Key, Spot>,
    order: Vec<Key>,
    /// Images in drawings, whose places are not known yet.
    drawn: Vec<(NodeId, Rect)>,
}
#[derive(Clone, Copy)]
struct At {
    /// Where the parent starts in the viewport, before transforms.
    x: f32,
    y: f32,
    /// How far everything around is scrolled.
    by: (f32, f32),
    m: Space,
    clip: Rect,
    /// The same for all that one can scroll to.
    wide: Rect,
    fixed: bool,
    owner: Option<NodeId>,
}
fn common(a: Rect, b: Rect) -> Rect {
    let (x0, y0) = (a.x0.max(b.x0), a.y0.max(b.y0));
    Rect { x0, y0, x1: a.x1.min(b.x1).max(x0), y1: a.y1.min(b.y1).max(y0) }
}
fn union(a: Rect, b: Rect) -> Rect {
    Rect { x0: a.x0.min(b.x0), y0: a.y0.min(b.y0), x1: a.x1.max(b.x1), y1: a.y1.max(b.y1) }
}
fn is_there(r: Rect) -> bool {
    r.w() > 0.0 && r.h() > 0.0
}
/// The address in a token, or in a string that is one.
fn url_of(t: &Token) -> Option<String> {
    if let Token::Url(u) = t { Some(u.to_string()) } else { None }
}
fn area(r: Rect) -> f64 {
    r.w() as f64 * r.h() as f64
}

impl Walk<'_> {
    /// Gives the area of a box with all that sticks out of it.
    fn visit(&mut self, c: &Fragment, at: At) -> Option<Rect> {
        let s = &c.style;
        // What is see-through is not there.
        if s.opacity <= 0.0 || c.hidden {
            return None;
        }
        let (x, y, by) = if c.fixed { (c.x, c.y, (0.0, 0.0)) } else { (at.x + c.x, at.y + c.y, (at.by.0 - c.stuck.0, at.by.1 - c.stuck.1)) };
        let is_text = matches!(c.kind, FragmentKind::Text(_));
        let is_box = !matches!(c.kind, FragmentKind::Text(_) | FragmentKind::Shape(_));
        let is_inline = matches!(c.kind, FragmentKind::Inline { .. });
        let r = Rect::new(x, y, c.w, c.h);
        let moved = is_box && !is_inline && s.is_transformed();
        let m = if moved { at.m.then(rustium_paint::box_space(c, r)) } else { at.m };
        let whole = m.projection().bounds(&r);
        let seen = common(whole, at.clip);
        let key = c.node.map(|n| (n, None)).or(c.of.map(|(n, p)| (n, Some(p))));
        let visible = s.text.visible;
        let mut at = At { x, y, by, m, fixed: at.fixed || c.fixed, ..at };
        let outside = at.clip;
        if !is_inline && !is_text {
            at.owner = key.map(|k| k.0).or(at.owner);
        }
        let mut paints = false;
        if visible && (is_there(seen) || is_there(common(whole, at.wide))) {
            paints = self.see(c, &at, r, seen);
        }
        let below = if is_box && m != Space::IDENTITY || !s.raw.is_empty() { space_below(s, &r, m) } else { m };
        let all = self.inside(c, at, below, is_box).map_or(whole, |r| union(whole, r));
        if let Some((n, p)) = key.filter(|_| paints && !is_inline && is_there(whole)) {
            let t = &s.text;
            let far = t.rtl || t.writing_mode == rustium_css::style::WritingMode::VerticalRl;
            let from = |r: Rect| (if far { r.x1 } else { r.x0 }, r.y0);
            let (laid, shown) = (from(r), from(whole));
            let upright = t.writing_mode != rustium_css::style::WritingMode::HorizontalTb;
            let spot = Spot { starts: [laid, (laid.0 + by.0, laid.1 + by.1), shown], by, whole: all, clip: outside, fixed: at.fixed, upright };
            // The pieces of a text are one thing.
            let k = (n, p, 0);
            match self.spots.get_mut(&k) {
                Some(o) => o.whole = union(o.whole, spot.whole),
                None => {
                    self.spots.insert(k, spot);
                    self.order.push(k);
                }
            }
        }
        // What is positioned does not count as a part of what is around it.
        Some(all).filter(|_| !s.is_positioned())
    }
    fn inside(&mut self, c: &Fragment, mut at: At, below: Space, is_box: bool) -> Option<Rect> {
        if c.children.is_empty() {
            return None;
        }
        let At { x, y, m, .. } = at;
        let mut edge = None;
        for cut in rustium_paint::clip_boxes(c).into_iter().flatten() {
            let cut = Rect { x0: cut.x0 + x, y0: cut.y0 + y, x1: cut.x1 + x, y1: cut.y1 + y };
            let cut = m.projection().bounds(&cut);
            (at.clip, at.wide) = (common(at.clip, cut), common(at.wide, cut));
            edge = Some(cut);
        }
        let by = c.node.filter(|_| is_box).and_then(|n| self.core.scroll.elements.get(&n)).copied().unwrap_or_default();
        let inner = At { x: x - by.0, y: y - by.1, by: (at.by.0 + by.0, at.by.1 + by.1), m: below, ..at };
        let mut all: Option<Rect> = None;
        for k in &c.children {
            if let Some(r) = self.visit(k, inner) {
                all = Some(all.map_or(r, |a| union(a, r)));
            }
        }
        match (all, edge) {
            (Some(a), Some(e)) => Some(common(a, e)).filter(|r| is_there(*r)),
            (a, _) => a,
        }
    }

    /// Notes what a box shows itself, and tells whether that is anything.
    fn see(&mut self, c: &Fragment, at: &At, r: Rect, seen: Rect) -> bool {
        let here = is_there(seen);
        let s = &c.style;
        if let FragmentKind::Text(t) = &c.kind {
            let paints = s.text_fill().a > 0 || !s.text.shadow.is_empty() || s.text_stroke().is_some_and(|k| k.1.a > 0);
            if t.ink <= 0.0 || t.glyphs.is_empty() {
                return false;
            }
            // Even text that nobody can read is content.
            (self.any, self.content) = (true, true);
            let Some(owner) = at.owner.filter(|_| paints && here) else { return paints };
            match self.text_at.get(&owner) {
                Some(&i) => self.texts[i].1 = union(self.texts[i].1, seen),
                None => {
                    self.text_at.insert(owner, self.texts.len());
                    self.texts.push((owner, seen));
                }
            }
            return true;
        }
        let mut paints = !matches!(c.kind, FragmentKind::Box | FragmentKind::Inline { .. });
        if s.background_fill().a > 0 || s.background.has_image() || (0..4).any(|i| s.border(i) > 0.0) || !s.box_shadow.is_empty() {
            paints = true;
            self.any |= here;
        }
        let node = c.node.or(c.of.map(|o| o.0)).or(at.owner);
        if let Some(n) = node {
            for (i, image) in s.background.image.iter().enumerate() {
                let (Image::Url(u), k) = (image.shown(), image.density()) else { continue };
                let natural = self.core.res.images.get(&**u).map_or((0.0, 0.0), |b| (b.size.0 / k, b.size.1 / k));
                let Some(tile) = rustium_paint::background_place(s, i, &r, natural) else { continue };
                let whole = at.m.projection().bounds(&tile);
                let shown = common(whole, seen);
                if is_there(shown) || is_there(common(whole, at.wide)) {
                    self.image(n, u, shown, area(whole), true);
                }
            }
            // Borders and masks are content, but never the largest.
            if !s.raw.is_empty() || s.mask.has_image() {
                let urls = |name: &str| s.raw(name).into_iter().flat_map(|v| v.iter()).filter_map(url_of);
                let flat = s.raw("border-image-width").is_some_and(|v| v.iter().all(|t| matches!(t, Token::Whitespace) || matches!(t, Token::Number(n) | Token::Dimension(n, _) if *n == 0.0)));
                let border = urls("border-image-source").filter(|_| !flat);
                let mask = s.mask.image.iter().filter_map(|i| if let Image::Url(u) = i.shown() { Some(u.to_string()) } else { None });
                let there = border.chain(mask).any(|u| self.core.images.get(&u).is_some_and(|i| i.loaded == Some(true)));
                (self.any, self.content) = (self.any | there, self.content | there);
            }
        }
        let FragmentKind::Replaced(what) = &c.kind else { return paints };
        let edge = |i: usize| s.border(i) + c.padding[i];
        let content = Rect { x0: r.x0 + edge(3), y0: r.y0 + edge(0), x1: r.x1 - edge(1), y1: r.y1 - edge(2) };
        match (what, node) {
            (Replaced::Image { url, .. }, Some(n)) => {
                let own = self.core.res.images.get(&**url).map_or((0.0, 0.0), |b| b.size);
                let place = rustium_paint::object_place(s, &content, own);
                let whole = at.m.projection().bounds(&place);
                let shown = common(common(whole, at.m.projection().bounds(&content)), at.clip);
                if is_there(shown) || is_there(common(whole, at.wide)) {
                    self.image(n, url, shown, area(whole), false);
                }
            }
            (Replaced::Video { key, poster }, Some(n)) => {
                let frame = self.core.res.images.contains_key(&**key);
                if !poster.is_empty() && !frame {
                    self.image(n, poster, seen, area(content), false);
                } else if frame {
                    (self.any, self.content) = (true, true);
                    let natural = self.core.res.images.get(&**key).map_or((0.0, 0.0), |b| b.size);
                    let src = self.core.doc.attr(n, "src").and_then(|u| self.core.resolve(u).ok()).map_or(String::new(), |u| u.to_string());
                    self.images.push(Sight { node: n, url: src, seen, shown: area(content), natural, loaded: 0.0, behind: false });
                }
            }
            (Replaced::Canvas { .. }, Some(n)) => {
                let drawn = self.core.canvases.get(&n).is_some_and(|c| c.changes() > 0);
                (self.any, self.content) = (self.any | drawn, self.content | drawn);
            }
            (Replaced::Svg { .. }, Some(n)) => {
                let full = self.is_drawing(n);
                (self.any, self.content) = (self.any | full, self.content | full);
                self.drawn_images(n, at);
            }
            _ => {}
        }
        paints
    }
    /// Whether there is anything to see in a drawing.
    fn is_drawing(&self, n: NodeId) -> bool {
        self.core.doc.children(n).iter().any(|&k| {
            let Some(e) = self.core.doc.element(k) else { return false };
            let shown = self.core.styles.get(k).is_none_or(|s| s.display != rustium_css::style::Display::None && s.text.visible && s.opacity > 0.0);
            match e.name.as_str() {
                _ if !shown => false,
                "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" | "text" | "image" | "use" | "foreignObject" => true,
                "g" | "a" | "svg" | "switch" => self.is_drawing(k),
                _ => false,
            }
        })
    }
    /// The `<image>` elements in a drawing.
    fn drawn_images(&mut self, svg: NodeId, at: &At) {
        let core = self.core;
        for n in core.doc.descendants(svg) {
            if core.doc.element(n).is_none_or(|e| e.name != "image") {
                continue;
            }
            let visible = core.styles.get(n).is_none_or(|s| s.opacity > 0.0 && s.text.visible);
            if visible {
                self.drawn.push((n, at.clip));
            }
        }
    }
    fn image(&mut self, node: NodeId, key: &str, seen: Rect, shown: f64, behind: bool) {
        if let Some(s) = sight(self.core, node, key, seen, shown, behind) {
            (self.any, self.content) = (true, true);
            if is_there(seen) {
                self.images.push(s);
            }
        }
    }
}
/// An image, if it is there already.
fn sight(core: &Core, node: NodeId, key: &str, seen: Rect, shown: f64, behind: bool) -> Option<Sight> {
    let v = &core.js.vitals;
    let i = core.images.get(key).filter(|i| i.loaded == Some(true))?;
    let b = core.res.images.get(key)?;
    let url = core.resolve(crate::pictures::address(key)).map_or_else(|_| key.to_string(), |u| u.to_string());
    let start = core.js.timers.start;
    let loaded = i.when.max(v.came.get(&node).copied()).map_or(0.0, |t| (t.saturating_duration_since(start).as_secs_f64() * 10_000.0).ceil() / 10.0);
    Some(Sight { node, url, seen, shown, natural: b.size, loaded, behind })
}

/// Looks at what is on the page now.
fn look(vm: &mut Vm) {
    let begin = Instant::now();
    let time = window::now(vm);
    super::frames::refit(vm);
    let core_ = core(vm);
    core_.update();
    let core_ = core_ref(vm);
    let Some(l) = &core_.layout else { return };
    let (w, h) = core_.port();
    let view = Rect::new(0.0, 0.0, w, h);
    let mut walk = Walk { core: core_, images: Vec::new(), texts: Vec::new(), text_at: HashMap::default(), any: false, content: false, spots: HashMap::default(), order: Vec::new(), drawn: Vec::new() };
    let page = core_.scroll.page;
    let range = core_.scroll_range();
    let wide = Rect { x0: range.x0 - page.0, y0: range.y0 - page.1, x1: range.x1 + w - page.0, y1: range.y1 + h - page.1 };
    for c in &l.children {
        walk.visit(c, At { x: -page.0, y: -page.1, by: page, m: Space::IDENTITY, clip: view, wide, fixed: false, owner: None });
    }
    let Walk { mut images, texts, any, content, spots, order, drawn, .. } = walk;
    let core_ = core(vm);
    for (n, clip) in drawn {
        let Some(r) = core_.shape_rect(n) else { continue };
        let whole = Rect { x0: r.x0 - page.0, y0: r.y0 - page.1, x1: r.x1 - page.0, y1: r.y1 - page.1 };
        let seen = common(whole, clip);
        let u = core_.doc.attr(n, "href").or_else(|| core_.doc.attr(n, "xlink:href")).unwrap_or("").to_string();
        images.extend(sight(core_, n, &u, seen, area(whole), false).filter(|_| is_there(seen)));
    }
    let fresh = (core_.generation, core_.js.vitals.drawings(core_));
    js(vm).vitals.fresh = Some(fresh);
    let shown = window::now(vm).max(time + 0.1);
    if any && !js(vm).vitals.painted {
        js(vm).vitals.painted = true;
        js(vm).vitals.note(PAINT, bits!["first-paint", shown, 0.0, time, shown]);
    }
    if content && !js(vm).vitals.contentful {
        js(vm).vitals.contentful = true;
        js(vm).vitals.note(PAINT, bits!["first-contentful-paint", shown, 0.0, time, shown]);
    }
    contents(vm, images, texts, view, time, shown);
    shifts(vm, spots, order, view, time);
    // Pages with much on them are not looked at in every frame.
    let cost = begin.elapsed().as_secs_f64() * 1000.0;
    let end = window::now(vm);
    let v = &mut js(vm).vitals;
    let eager = v.wants(PAINT | LARGEST | ELEMENT | SHIFT);
    v.next_look = end + cost * if !v.contentful || eager && cost < 30.0 { 2.0 } else if eager { 4.0 } else { 10.0 };
}

/// The largest thing, and elements that the page is curious about.
fn contents(vm: &mut Vm, images: Vec<Sight>, texts: Vec<(NodeId, Rect)>, view: Rect, time: f64, shown: f64) {
    let mut best: Option<(f64, NodeId, String, f64)> = None;
    // What was away counts again once it is back.
    let core_ = core_ref(vm);
    let gone: Vec<NodeId> = core_.js.vitals.told.iter().map(|t| t.0).filter(|&n| core_.styles.get(n).is_none_or(|s| s.display == rustium_css::style::Display::None)).collect();
    if !gone.is_empty() {
        js(vm).vitals.told.retain(|t| !gone.contains(&t.0));
    }
    let hidden = |vm: &Vm, n: NodeId| core_ref(vm).doc.shadow(core_ref(vm).doc.root(n)).is_some();
    for i in images {
        // A video has its poster or a picture, whichever comes first.
        let key = if core(vm).doc.is_html(i.node, "video") { String::new() } else { i.url.clone() };
        if !js(vm).vitals.told.insert((i.node, key)) {
            continue;
        }
        let secret = hidden(vm, i.node);
        let url: String = if i.url.starts_with("data:") { i.url.chars().take(100).collect() } else { i.url };
        let core_ = core(vm);
        let id = core_.doc.attr(i.node, "id").unwrap_or("").to_string();
        if let Some(name) = core_.doc.attr(i.node, "elementtiming").filter(|_| !url.is_empty() && !secret).map(str::to_string) {
            let (w, h) = (i.natural.0.round() as f64, i.natural.1.round() as f64);
            let b = bits!["image-paint", shown, 0.0, i.loaded, i.seen, name, w, h, id, Some(i.node), url.as_str(), time, shown];
            js(vm).vitals.note(ELEMENT, b);
        }
        // An image does not get more important by being enlarged, and one
        // behind everything is not content.
        let own = i.natural.0 as f64 * i.natural.1 as f64;
        let mut size = i.seen.w().ceil() as f64 * i.seen.h().ceil() as f64;
        if own > 0.0 && i.shown > own + 0.5 {
            size *= own / i.shown;
        }
        if i.behind && size >= area(view) || area(i.seen) >= area(view) {
            continue;
        }
        if best.as_ref().is_none_or(|b| size > b.0) {
            best = Some((size, i.node, url, i.loaded));
        }
    }
    let again = std::mem::take(&mut js(vm).vitals.refonted);
    for (n, r) in texts {
        let new = js(vm).vitals.texts.insert(n);
        if !new && !again {
            continue;
        }
        let secret = hidden(vm, n);
        let core_ = core(vm);
        if let Some(name) = core_.doc.attr(n, "elementtiming").filter(|_| new && !secret).map(str::to_string) {
            let id = core_.doc.attr(n, "id").unwrap_or("").to_string();
            let b = bits!["text-paint", shown, 0.0, 0.0, r, name, 0.0, 0.0, id, Some(n), "", time, shown];
            js(vm).vitals.note(ELEMENT, b);
        }
        if best.as_ref().is_none_or(|b| area(r) > b.0) {
            best = Some((area(r), n, String::new(), 0.0));
        }
    }
    let Some((size, n, url, loaded)) = best.filter(|b| !js(vm).vitals.settled && b.0.floor() > js(vm).vitals.largest) else { return };
    js(vm).vitals.largest = size.floor();
    let id = core(vm).doc.attr(n, "id").unwrap_or("").to_string();
    js(vm).vitals.note(LARGEST, bits!["", shown, 0.0, loaded, size.floor(), id, url, Some(n), time, shown]);
}

/// Compares where boxes are with where they were.
fn shifts(vm: &mut Vm, spots: HashMap<Key, Spot>, order: Vec<Key>, view: Rect, time: f64) {
    let before = std::mem::take(&mut js(vm).vitals.spots);
    let snap = |r: Rect| Rect { x0: r.x0.round(), y0: r.y0.round(), x1: r.x1.round(), y1: r.y1.round() };
    let mut parts: Vec<Rect> = Vec::new();
    let mut sources: Vec<(Option<NodeId>, Rect, Rect)> = Vec::new();
    let mut far = 0.0f32;
    let empty = Rect::new(0.0, 0.0, 0.0, 0.0);
    for k in &order {
        let (Some(old), Some(new)) = (before.get(k), spots.get(k)) else { continue };
        let went = |i: usize| (new.starts[i].0 - old.starts[i].0, new.starts[i].1 - old.starts[i].1);
        let size = |d: (f32, f32)| d.0.abs().max(d.1.abs());
        if (0..3).any(|i| size(went(i)) < NOTICEABLE) || old.fixed != new.fixed {
            continue;
        }
        // Where it would be now if it had not been moved.
        let by = (new.by.0 - old.by.0, new.by.1 - old.by.1);
        let put = |r: Rect| Rect { x0: r.x0 - by.0, y0: r.y0 - by.1, x1: r.x1 - by.0, y1: r.y1 - by.1 };
        let old = Spot { whole: put(old.whole), ..old.clone() };
        // Things that slide in or out at the side do not count.
        let beside = |r: Rect| if new.upright { r.y1 <= view.y0 || r.y0 >= view.y1 } else { r.x1 <= view.x0 || r.x0 >= view.x1 };
        if beside(old.whole) || beside(new.whole) {
            continue;
        }
        let (was, is) = (old.seen(), new.seen());
        let (a, b) = (was.filter(|r| is_there(snap(*r))), is.filter(|r| is_there(snap(*r))));
        if a.is_none() && b.is_none() {
            continue;
        }
        far = far.max(size(went(1)));
        parts.extend(a.into_iter().chain(b).map(snap));
        let node = Some(k.0).filter(|_| k.1.is_none());
        let source = (node, a.unwrap_or(empty), b.unwrap_or(empty));
        // Those that are within others tell nothing new.
        let within = |r: Rect, o: Rect| !is_there(r) || r.x0 >= o.x0 && r.y0 >= o.y0 && r.x1 <= o.x1 && r.y1 <= o.y1;
        let holds = |o: &(Option<NodeId>, Rect, Rect), s: &(Option<NodeId>, Rect, Rect)| within(s.1, o.1) && within(s.2, o.2);
        if sources.iter().any(|o| holds(o, &source)) {
            continue;
        }
        sources.retain(|o| !holds(&source, o));
        sources.push(source);
    }
    js(vm).vitals.spots = spots;
    if parts.is_empty() || area(view) <= 0.0 {
        return;
    }
    let impact = |s: &(Option<NodeId>, Rect, Rect)| area(s.1) + area(s.2) - area(common(s.1, s.2));
    if sources.len() > 5 {
        sources.sort_by(|a, b| impact(b).total_cmp(&impact(a)));
        sources.truncate(5);
    }
    let longest = view.w().max(view.h());
    let value = covered(&parts) / area(view) * (far.min(longest) as f64 / longest as f64);
    if value <= 0.0 {
        return;
    }
    let v = &mut js(vm).vitals;
    let last = v.last_input.unwrap_or(0.0);
    let recent = v.last_input.is_some_and(|t| time - t < ANSWER);
    let sources = sources.into_iter().map(|s| Bit::List(bits![s.0, s.1, s.2])).collect();
    v.note(SHIFT, bits!["", time, 0.0, value, recent, last, Bit::List(sources)]);
}
/// The area that some rectangles cover together.
fn covered(l: &[Rect]) -> f64 {
    let mut xs: Vec<f32> = l.iter().flat_map(|r| [r.x0, r.x1]).collect();
    xs.sort_by(f32::total_cmp);
    xs.dedup();
    let mut sum = 0.0;
    let mut here: Vec<(f32, f32)> = Vec::new();
    for x in xs.windows(2) {
        here.clear();
        here.extend(l.iter().filter(|r| r.x0 <= x[0] && r.x1 >= x[1]).map(|r| (r.y0, r.y1)));
        here.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (mut end, mut high) = (f32::MIN, 0.0);
        for &(a, b) in &here {
            if b > end {
                high += (b - a.max(end)) as f64;
                end = b;
            }
        }
        sum += high * (x[1] - x[0]) as f64;
    }
    sum
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        // The notes since the last time: `[kind, …]` each.
        M::Fn("vitals", 0, |vm, _, _| {
            let notes = std::mem::take(&mut js(vm).vitals.notes);
            let mut out = Vec::new();
            for (kind, bits) in notes {
                let mark = vm.mark();
                let mut l = vec![Value::Num(kind as f64)];
                l.extend(bits.iter().map(|b| to_value(vm, b)));
                let l = Value::Obj(vm.new_array(l));
                vm.release(mark);
                vm.keep(l);
                out.push(l);
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        // What observers want, and the shortest events for them.
        M::Fn("wantVitals", 2, |vm, _, args| {
            let (wanted, threshold) = (vm.to_uint32(arg(args, 0))?, number(vm, args, 1)?);
            let v = &mut js(vm).vitals;
            if wanted & !v.wanted & (LARGEST | ELEMENT | SHIFT | PAINT) != 0 {
                v.next_look = 0.0;
            }
            (v.wanted, v.threshold) = (wanted, threshold);
            Ok(Value::Undefined)
        }),
        // How many notes of a kind nobody will see.
        M::Fn("vitalsDropped", 1, |vm, _, args| {
            let i = number(vm, args, 0)? as usize;
            Ok(Value::Num(js(vm).vitals.dropped.get(i).copied().unwrap_or(0) as f64))
        }),
        M::Fn("eventCounts", 0, |vm, _, _| {
            let l = EVENTS.iter().map(|k| Bit::List(bits![*k, js(vm).vitals.counted.get(*k).copied().unwrap_or(0) as f64])).collect();
            Ok(to_value(vm, &Bit::List(l)))
        }),
        M::Fn("isHidden", 0, |vm, _, _| Ok(Value::Bool(js(vm).scripts.hidden))),
        M::Fn("interactions", 0, |vm, _, _| Ok(Value::Num(js(vm).vitals.interactions as f64))),
        // Marks what a callback of the boot code has done.
        M::Fn("callsBack", 0, |vm, _, _| {
            if js(vm).vitals.within {
                return Ok(Value::Num(-1.0));
            }
            js(vm).vitals.within = true;
            Ok(Value::Num(began(vm)))
        }),
        M::Fn("calledBack", 3, |vm, _, args| {
            js(vm).vitals.within = false;
            let start = number(vm, args, 0)?;
            if window::now(vm) - start < LONG_SCRIPT {
                return Ok(Value::Undefined);
            }
            let who = text(vm, args, 1)?;
            let place = vm.whereabouts(arg(args, 2));
            note_script(vm, start, "user-callback", |_| who, place);
            Ok(Value::Undefined)
        }),
    ];
    define(vm, o, "", NATIVES, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_that_overlap_count_once() {
        let r = |x, y, w, h| Rect::new(x, y, w, h);
        assert_eq!(covered(&[r(0.0, 0.0, 10.0, 10.0), r(5.0, 5.0, 10.0, 10.0)]), 175.0);
        assert_eq!(covered(&[r(0.0, 0.0, 10.0, 10.0), r(20.0, 0.0, 1.0, 1.0), r(2.0, 2.0, 3.0, 3.0)]), 101.0);
        assert_eq!(covered(&[]), 0.0);
    }
}
