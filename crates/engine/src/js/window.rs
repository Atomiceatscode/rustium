//! The window: timers, animation frames, and what the self-hosted part of
//! the interfaces is built from (HTML Standard §7 and §8).

use crate::policy::{Asker, Inline, Use};
use super::classes as c;
use super::*;
use crate::core::Action;
use crate::fetcher::{Job as Send, Kind as Load};
use crate::mutate::{Change, Interest, Observer};
use rustium_net::{CacheMode, Request};
use rustium_url::{Part, Url};
use std::cell::RefCell;
use std::time::{Duration, Instant};

struct Timer {
    id: u32,
    /// When it is due, in milliseconds since the page began.
    due: f64,
    every: Option<f64>,
    callback: Value,
    args: Vec<Value>,
    /// How many timers led to this one.
    depth: u8,
}

/// Work that waits for its time.
/// When a page got to its stages: interactive, before and after
/// `DOMContentLoaded`, complete, before and after `load`, and its beginning.
pub(crate) type Stages = [f64; 7];
pub(crate) struct Timers {
    pub start: Instant,
    pub stages: Stages,
    list: Vec<Timer>,
    next: u32,
    depth: u8,
    frames: Vec<(u32, Value)>,
    last_frame: f64,
    idle: Vec<(u32, Value)>,
    /// Promises for the end of some scrolling, and whether any of it was
    /// interrupted.
    waits: Vec<(Vec<u32>, bool, ObjId)>,
    /// Someone wants to know about changes of the layout.
    pub watching: bool,
    seen: u64,
    /// When the code that is running began.
    pub entered: Instant,
}

impl Default for Timers {
    fn default() -> Timers {
        let now = Instant::now();
        Timers {
            start: now,
            stages: Stages::default(),
            list: Vec::new(),
            next: 1,
            depth: 0,
            frames: Vec::new(),
            last_frame: -100.0,
            idle: Vec::new(),
            waits: Vec::new(),
            watching: false,
            seen: u64::MAX,
            entered: now,
        }
    }
}

impl Timers {
    pub fn stop(&mut self) {
        self.list.clear();
        self.frames.clear();
        self.idle.clear();
        self.waits.clear();
        self.watching = false;
    }
    pub fn trace(&self, out: &mut Vec<Value>) {
        for t in &self.list {
            out.push(t.callback);
            out.extend(&t.args);
        }
        out.extend(self.frames.iter().chain(&self.idle).map(|f| f.1));
        out.extend(self.waits.iter().map(|w| Value::Obj(w.2)));
    }
    pub fn has_frames(&self) -> bool {
        !self.frames.is_empty()
    }
    /// Notes that the page has got to a stage.
    pub fn reach(&mut self, stage: usize) {
        self.stages[stage] = self.now();
    }
    pub fn now(&self) -> f64 {
        // Browsers show a tenth of a millisecond to pages that share their process.
        (self.start.elapsed().as_secs_f64() * 10_000.0).floor() / 10.0
    }
}

use crate::motion::FRAME;
/// Code that runs longer than this is stopped.
const PATIENCE: Duration = Duration::from_secs(60);

/// Milliseconds since the page began.
pub(crate) fn now(vm: &mut Vm) -> f64 {
    js(vm).timers.now()
}

/// When a page has something to do again.
pub(crate) fn next_wake(core: &Core) -> Option<Instant> {
    let t = &core.js.timers;
    let first = script::comes_first(core);
    if !core.tasks.is_empty() || !core.actions.is_empty() || !t.idle.is_empty() || core.js.scripts.hurry || core.js.scripts.has_late() && !first || core.has_storage_news() {
        return Some(Instant::now());
    }
    let refits = core.refitted && !core.choosing.is_empty();
    // Nobody sees frames of a hidden page.
    let holds = core.transition.holds() || core.js.scripts.hidden;
    let frame = !holds && (first || core.is_crossing() || refits || core.wonders() || !t.frames.is_empty() || (t.watching && t.seen != core.generation));
    let frame = frame.then_some(t.last_frame + FRAME);
    let glide = core.is_moving().then_some(core.motion.now + FRAME);
    let glide = glide.filter(|_| !core.js.scripts.hidden);
    let vitals = super::vitals::wake(core).filter(|_| !core.js.scripts.hidden).map(|w| w.max(t.last_frame + FRAME));
    let frame = [frame, glide, vitals, super::motion::wake(core).filter(|_| !holds)].into_iter().flatten().reduce(f64::min);
    let frame = frame.map(|f| if core.awaits_looks() { f.max(LOOKS) } else { f });
    let timer = t.list.iter().map(|t| t.due).reduce(f64::min);
    let due = match (frame, timer) {
        (Some(a), Some(b)) => a.min(b),
        (a, b) => a.or(b)?,
    };
    Some(t.start + Duration::from_secs_f64((due / 1000.0).max(0.0)))
}

/// How long into a page's life style sheets that are still to come keep it from
/// having frames, in milliseconds.
pub(crate) const LOOKS: f64 = 5000.0;

/// Whether a page has work left that will finish soon.
pub(crate) fn is_busy(core: &Core, within: f64) -> bool {
    let t = &core.js.timers;
    let soon = t.now() + within;
    !core.tasks.is_empty() || core.drawing.is_busy() || core.is_moving() || core.motion.is_busy(within) || t.list.iter().any(|t| t.every.is_none() && t.due <= soon)
}

/// Marks the start of code that the event loop runs.
pub(crate) fn enter(vm: &mut Vm) {
    js(vm).timers.entered = Instant::now();
}
/// With `RUSTIUM_SAMPLE` set to a number of milliseconds, scripts that run for
/// long show that often where they are.
fn sample(vm: &mut Vm) {
    thread_local! {
        static EVERY: Option<Duration> = std::env::var("RUSTIUM_SAMPLE").ok().and_then(|v| v.parse().ok()).map(Duration::from_millis);
        static LAST: std::cell::Cell<Instant> = std::cell::Cell::new(Instant::now());
    }
    let Some(every) = EVERY.with(|e| *e) else { return };
    if LAST.get().elapsed() >= every && core_ref(vm).js.timers.entered.elapsed() > every * 4 {
        LAST.set(Instant::now());
        let at = vm.trace("sample".into());
        eprintln!("{}", vm.format_trace(&at));
    }
}
fn patience(vm: &mut Vm) -> bool {
    sample(vm);
    let on = match &core_ref(vm).worker {
        // Nobody waits for a worker.
        Some(w) => !w.is_killed(),
        None => core_ref(vm).js.timers.entered.elapsed() < PATIENCE,
    };
    if !on && core_ref(vm).worker.is_none() {
        let at = vm.trace("a script was stopped, as it ran for too long".into());
        eprintln!("rustium: {}", vm.format_trace(&at));
    }
    on
}

/// One turn of the event loop: tasks, timers that are due, then a frame.
pub(crate) fn tick(vm: &mut Vm) {
    tick_until(vm, None);
}
/// The same, but timers that are due after a moment wait for the next turn, so
/// that messages to several frames come in the order they were sent in.
pub(super) fn tick_until(vm: &mut Vm, end: Option<Instant>) {
    let begin = Instant::now();
    let budget = Duration::from_millis(12);
    enter(vm);
    if vm.is_waiting() {
        vm.settle_waits();
        checkpoint(vm);
    }
    super::vitals::timed(vm, script::advance);
    super::drawing::tick(vm);
    if core(vm).has_storage_news() {
        storage_news(vm);
    }
    while let Some(t) = core(vm).tasks.pop_front() {
        enter(vm);
        super::vitals::timed(vm, |vm| {
            run_task(vm, t);
            script::advance(vm);
        });
        if begin.elapsed() > budget {
            break;
        }
    }
    let start = js(vm).timers.start;
    let limit = end.map_or(now(vm), |e| e.saturating_duration_since(start).as_secs_f64() * 1000.0);
    super::webgl::next_task(vm);
    loop {
        let list = &js(vm).timers.list;
        let next = list.iter().enumerate().filter(|t| t.1.due <= limit).min_by(|a, b| {
            a.1.due.total_cmp(&b.1.due).then(a.1.id.cmp(&b.1.id))
        });
        let Some(i) = next.map(|t| t.0) else { break };
        enter(vm);
        super::vitals::timed(vm, |vm| {
            run_timer(vm, i);
            script::advance(vm);
        });
        if begin.elapsed() > budget {
            break;
        }
    }
    let time = now(vm);
    let holds = core(vm).transition.holds() || js(vm).scripts.hidden || core(vm).awaits_looks() && time < LOOKS;
    if time - core(vm).motion.now >= FRAME - 1.0 && !holds {
        super::motion::frame(vm, time);
        core(vm).step_glides(time);
        end_glides(vm);
    }
    if time - js(vm).timers.last_frame >= FRAME - 1.0 && !holds {
        crate::interact::autofocus(vm);
        crate::interact::askers_came(vm);
        core(vm).step_animations(time);
        super::vitals::timed_frame(vm, |vm| frame(vm, time));
        core(vm).show_contexts();
        if (core(vm).motion.now - time).abs() < FRAME {
            core(vm).motion.start_new();
            super::motion::tell(vm);
        }
        crate::interact::settle_focus(vm);
        if core(vm).worker.is_none() {
            super::vitals::after_frame(vm);
        }
    }
    if js(vm).showing && std::mem::take(&mut js(vm).drawn) {
        if let Err(e) = hosted(vm, "showCanvases", &[]) {
            report(vm, e);
        }
        checkpoint(vm);
    }
    if core(vm).tasks.is_empty() {
        // Those asked for by these wait for the next time.
        let ids: Vec<u32> = js(vm).timers.idle.iter().map(|t| t.0).collect();
        for id in ids {
            let idle = &mut js(vm).timers.idle;
            let Some(i) = idle.iter().position(|t| t.0 == id) else { continue };
            let f = idle.remove(i).1;
            enter(vm);
            let mark = vm.mark();
            vm.keep(f);
            let d = match hosted(vm, "idleDeadline", &[]) {
                Ok(d) => d,
                Err(_) => Value::Undefined,
            };
            vm.keep(d);
            super::vitals::timed(vm, |vm| super::vitals::ran(vm, f, "user-callback", |_| "IdleRequestCallback".into(), |vm| callback(vm, f, Value::Undefined, &[d])));
            vm.release(mark);
        }
    }
    if core(vm).worker.is_none() {
        super::vitals::end_frame(vm);
    }
}

/// A promise for the end of some scrolling.
pub(super) fn when_scrolled(vm: &mut Vm, ids: Vec<u32>) -> Res {
    let p = vm.new_promise();
    let mark = vm.mark();
    vm.keep(Value::Obj(p));
    if ids.is_empty() {
        scroll_over(vm, p, false)?;
    } else {
        js(vm).timers.waits.push((ids, false, p));
    }
    vm.release(mark);
    Ok(Value::Obj(p))
}
fn scroll_over(vm: &mut Vm, p: ObjId, early: bool) -> Res<()> {
    let o = vm.new_object();
    vm.keep(Value::Obj(o));
    let key = vm.heap.key("interrupted");
    vm.set(o, key, Value::Bool(early))?;
    vm.resolve_promise(p, Value::Obj(o));
    Ok(())
}
/// Tells those who wait that something has stopped scrolling.
fn end_glides(vm: &mut Vm) {
    let done = std::mem::take(&mut core(vm).glides.done);
    if done.is_empty() {
        return;
    }
    let mut over = Vec::new();
    js(vm).timers.waits.retain_mut(|(ids, early, p)| {
        for d in done.iter().filter(|d| ids.contains(&d.0)) {
            *early |= d.1;
        }
        ids.retain(|i| !done.iter().any(|d| d.0 == *i));
        if ids.is_empty() {
            over.push((*p, *early));
        }
        !ids.is_empty()
    });
    let mark = vm.mark();
    over.iter().for_each(|o| vm.keep(Value::Obj(o.0)));
    for (p, early) in over {
        if let Err(e) = scroll_over(vm, p, early) {
            report(vm, e);
        }
    }
    vm.release(mark);
    checkpoint(vm);
}

/// Fires events for what other documents have stored.
fn storage_news(vm: &mut Vm) {
    for c in core(vm).storage_news() {
        if !super::is_listened(vm, "storage") {
            return;
        }
        let mark = vm.mark();
        let mut args = vec![Value::Bool(c.local)];
        for s in [&c.key, &c.old, &c.new, &Some(c.url.clone())] {
            let v = s.as_ref().map_or(Value::Null, |s| vm.new_str(s.as_str()));
            vm.keep(v);
            args.push(v);
        }
        if let Err(e) = hosted(vm, "stored", &args) {
            report(vm, e);
        }
        vm.release(mark);
        checkpoint(vm);
    }
}

fn run_timer(vm: &mut Vm, i: usize) {
    let mark = vm.mark();
    let time = now(vm);
    let t = &mut js(vm).timers.list[i];
    let (f, args, depth, repeats) = (t.callback, t.args.clone(), t.depth, t.every.is_some());
    match t.every {
        Some(every) => {
            t.depth = t.depth.saturating_add(1);
            t.due = time + if t.depth > 5 { every.max(4.0) } else { every.max(1.0) };
        }
        None => drop(js(vm).timers.list.swap_remove(i)),
    }
    vm.keep(f);
    args.iter().for_each(|&a| vm.keep(a));
    js(vm).timers.depth = depth;
    let this = Value::Obj(vm.global_this);
    let who = if repeats { "TimerHandler:setInterval" } else { "TimerHandler:setTimeout" };
    if vm.is_callable(f) {
        super::vitals::ran(vm, f, "user-callback", |_| who.into(), |vm| callback(vm, f, this, &args));
    } else {
        let code = vm.text(f).to_string();
        let url = core(vm).url.to_string();
        super::vitals::ran(vm, Value::Undefined, "user-callback", |_| who.into(), |vm| {
            if let Err(e) = vm.run_script(&code, &url) {
                report(vm, e);
            }
            checkpoint(vm);
        });
    }
    js(vm).timers.depth = 0;
    vm.release(mark);
}

/// Marks what is to be done at the start of a frame.
const EARLY: u32 = u32::MAX;

/// Tells an element whether its contents are left out, in a moment.
pub(crate) fn later(vm: &mut Vm, n: NodeId, skipped: bool) {
    let target = wrap(vm, n);
    if let Err(e) = hosted(vm, "skippingChanged", &[target, Value::Bool(skipped)]) {
        report(vm, e);
    }
    checkpoint(vm);
}

/// Animation frame callbacks, then observers of the layout.
pub(super) fn frame(vm: &mut Vm, time: f64) {
    // Not before there is something to see.
    let started = |c: &Core| c.js.scripts.readiness() != "loading" || c.doc.document_element().is_some_and(|h| c.doc.children(h).iter().any(|&k| c.doc.is_html(k, "body")));
    let reveals = !core(vm).revealed && started(core(vm));
    let t = &mut js(vm).timers;
    let is_idle = t.frames.is_empty() && !t.watching && !reveals;
    let first = script::comes_first(core(vm));
    let is_idle = is_idle && !first && !core(vm).is_crossing();
    if is_idle && core(vm).placed.is_empty() && !core(vm).has_skipping() && !core(vm).refitted && core(vm).choosing.is_empty() && core(vm).holders.is_empty() && !core(vm).wonders() {
        return;
    }
    super::vitals::rendering(vm, false);
    let t = &mut js(vm).timers;
    t.last_frame = time;
    // The browser's own come first, and may ask for more in this frame.
    let (early, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut t.frames).into_iter().partition(|f| f.0 == EARLY);
    t.frames = rest;
    let mark = vm.mark();
    early.iter().for_each(|f| vm.keep(f.1));
    for (_, f) in early {
        enter(vm);
        callback(vm, f, Value::Undefined, &[]);
    }
    if reveals && core(vm).pending_sheets == 0 {
        core(vm).revealed = true;
        let types = core(vm).uncover();
        if types.is_some() || super::is_listened(vm, "pagereveal") {
            let types = types.map_or(Value::Null, |t| strings(vm, t));
            vm.keep(types);
            super::frames::told(vm, "revealed", &[types]);
            checkpoint(vm);
        }
    }
    let frames = std::mem::take(&mut js(vm).timers.frames);
    frames.iter().for_each(|f| vm.keep(f.1));
    for (id, f) in frames {
        if id == 0 {
            continue;
        }
        enter(vm);
        super::vitals::ran(vm, f, "user-callback", |_| "FrameRequestCallback".into(), |vm| callback(vm, f, Value::Undefined, &[Value::Num(time)]));
    }
    vm.release(mark);
    super::vitals::rendering(vm, true);
    // What a frame shows is what boxes with fallbacks stay with.
    super::frames::refit(vm);
    core(vm).update();
    if first {
        // The scripts that waited go on.
        let s = &mut js(vm).scripts;
        (s.seen, s.glimpsed, s.hurry) = (s.is_parsed(), true, true);
    }
    if core(vm).look_at_scrolling() {
        core(vm).update();
    }
    core(vm).keep_places();
    if core(vm).has_skipping() || !core(vm).bars.remembered.is_empty() {
        crate::skipping::step(vm);
    }
    if std::mem::take(&mut core(vm).refitted) {
        core(vm).images_react();
    }
    settle(vm);
    if js(vm).timers.watching {
        let now = super::frames::generations(vm);
        if js(vm).timers.seen != now {
            js(vm).timers.seen = now;
            if let Err(e) = hosted(vm, "layoutChanged", &[Value::Num(time)]) {
                report(vm, e);
            }
            checkpoint(vm);
        }
    }
    core(vm).auto_sizes_react();
    super::holders::step(vm);
    settle(vm);
    if core(vm).is_crossing() {
        if let Err(e) = hosted(vm, "transitionStep", &[]) {
            report(vm, e);
        }
        checkpoint(vm);
    }
}

fn add_timer(vm: &mut Vm, args: &[Value], repeat: bool) -> Res {
    let mut f = arg(args, 0);
    if !vm.is_callable(f) {
        let who = if core(vm).worker.is_some() { "WorkerGlobalScope" } else { "Window" };
        let code = super::trusted(vm, f, "TrustedScript", &format!("{who} {}", if repeat { "setInterval" } else { "setTimeout" }))?;
        f = vm.new_str(code.as_str());
        let core = core(vm);
        if !core.rules.csp.is_empty() && crate::policy::allows_eval(&core.rules.csp, &core.violations, &code).is_err() {
            let at = vm.position();
            super::core(vm).tell_violations(at);
            return Ok(Value::Num(0.0));
        }
    }
    let delay = if arg(args, 1).is_undefined() { 0.0 } else { vm.to_int32(arg(args, 1))? as f64 };
    let time = now(vm);
    let t = &mut js(vm).timers;
    let depth = t.depth.saturating_add(1);
    let delay = if depth > 5 { delay.max(4.0) } else { delay.max(0.0) };
    let id = t.next;
    t.next += 1;
    let args = args.get(2..).unwrap_or(&[]).to_vec();
    t.list.push(Timer { id, due: time + delay, every: repeat.then_some(delay), callback: f, args, depth });
    Ok(Value::Num(id as f64))
}
fn clear_timer(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let id = vm.to_uint32(arg(args, 0))?;
    js(vm).timers.list.retain(|t| t.id != id);
    Ok(Value::Undefined)
}
fn function_arg(vm: &mut Vm, args: &[Value]) -> Res {
    if !vm.is_callable(arg(args, 0)) {
        let what = call_context(vm);
        return Err(vm.type_error(format!("{what}: parameter 1 is not of type 'Function'.")));
    }
    Ok(arg(args, 0))
}

/// Nobody handled the rejection of a promise.
pub(super) fn unhandled_rejection(vm: &mut Vm, p: ObjId, reason: Value) {
    let mark = vm.mark();
    vm.keep(Value::Obj(p));
    vm.keep(reason);
    let fields = [("promise", Value::Obj(p)), ("reason", reason)];
    let e = new_event(vm, c::PROMISE_REJECTION_EVENT, "unhandledrejection", false, true, &fields);
    if fire(vm, Target::Window, e) {
        let text = vm.error_text(reason);
        core(vm).log("error", &format!("Uncaught (in promise) {text}"));
    }
    vm.release(mark);
}

// ---- natives for the self-hosted part ----------------------------------

pub(super) fn strings(vm: &mut Vm, l: Vec<String>) -> Value {
    let l = l.into_iter().map(|s| vm.new_str(s)).collect();
    Value::Obj(vm.new_array(l))
}
/// All parts of a URL that scripts can see.
fn url_parts(vm: &mut Vm, u: &Url) -> Value {
    use Part::*;
    let mut l = vec![u.to_string(), u.origin()];
    l.extend([Protocol, Username, Password, Host, Hostname, Port, Pathname, Search, Hash].map(|p| u.part(p)));
    strings(vm, l)
}
fn parse_url(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let s = text(vm, args, 0)?;
    let u = match arg(args, 1) {
        Value::Undefined => Url::parse(&s),
        b => {
            let base = vm.to_text(b)?;
            match Url::parse(&base) {
                Ok(b) => b.join(&s),
                Err(_) => return Ok(Value::Null),
            }
        }
    };
    Ok(u.map_or(Value::Null, |u| url_parts(vm, &u)))
}
fn set_url_part(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let (href, part, value) = (text(vm, args, 0)?, text(vm, args, 1)?, text(vm, args, 2)?);
    let (Ok(mut u), Some(p)) = (Url::parse(&href), Part::from_name(&part)) else { return Ok(Value::Null) };
    u.set_part(p, &value);
    Ok(url_parts(vm, &u))
}
pub(super) fn url_arg(vm: &mut Vm, args: &[Value], i: usize) -> Res<Url> {
    let s = text(vm, args, i)?;
    Url::parse(&s).map_err(|_| vm.type_error("Invalid URL"))
}

fn navigate(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let url = url_arg(vm, args, 0)?;
    let replace = vm.truthy(arg(args, 1));
    // The one who wants to go there answers for a script.
    if url.scheme == "javascript" && vm.caller != vm.realm && !core(vm).frames.is_empty() {
        let from = vm.caller;
        if let Some(u) = frames::within(vm, from, |vm| vet(vm, url, None)) {
            core(vm).tasks.push_back(Task::Code(u));
        }
        return Ok(Value::Undefined);
    }
    go_to(vm, url, replace);
    Ok(Value::Undefined)
}
/// Navigates the page, which for `javascript:` URLs runs them.
pub(crate) fn go_to(vm: &mut Vm, url: Url, replace: bool) {
    let early = !core(vm).js.scripts.load_over;
    go_with(vm, url, (replace || early).then_some(true));
}
pub(super) fn go_with(vm: &mut Vm, url: Url, replace: Option<bool>) {
    if url.scheme == "javascript" {
        // Not before the current script is over.
        if let Some(u) = vet(vm, url, None) {
            core(vm).tasks.push_back(Task::Code(u));
        }
        return;
    }
    frames::begin_navigation(vm, url, Request::default(), replace);
}
/// Looks at a `javascript:` URL that the page wants to use, and gives the one
/// to use instead, if it may.
pub(super) fn vet(vm: &mut Vm, url: Url, node: Option<NodeId>) -> Option<Url> {
    let code = url.to_string();
    let asker = Asker { node, ..Default::default() };
    if !core(vm).may_inline(Inline::Navigation, &asker, &code) {
        return None;
    }
    if crate::policy::trusted_state(&core(vm).rules.csp) == 0 {
        return Some(url);
    }
    let v = vm.new_str(code);
    match hosted(vm, "trustUrl", &[v]) {
        Ok(v @ Value::Str(_)) => Url::parse(&vm.text(v).to_string()).ok(),
        _ => None,
    }
}
/// Runs a `javascript:` URL.
/// Tells whether that made a new document.
pub(super) fn run_url(vm: &mut Vm, url: &Url) -> bool {
    let mut shown = false;
    if core(vm).scripting {
        let code = url.to_string();
        let code = rustium_url::percent_decode(&code.as_bytes()["javascript:".len()..]);
        let code = String::from_utf8_lossy(&code).into_owned();
        let page = core(vm).url.to_string();
        super::ready(vm);
        match vm.run_script(&code, &page) {
            Ok(v @ Value::Str(_)) => {
                let html = vm.text(v).to_string();
                frames::settled(vm);
                script::replace_document(vm, &html);
                shown = true;
            }
            Ok(_) => {}
            Err(e) => report(vm, e),
        }
        checkpoint(vm);
    }
    shown
}
pub(super) fn hash_changed(vm: &mut Vm, old: &Url, new: &Url) {
    let args = [vm.new_str(old.to_string()), vm.new_str(new.to_string())];
    if let Err(e) = hosted(vm, "hashChanged", &args) {
        report(vm, e);
    }
}
/// The browser went to another history entry of the same document.
pub(crate) fn restore(vm: &mut Vm, url: &Url, (state, data): (u32, Option<Vec<crate::post::Item>>), scroll: Option<(f32, f32)>) {
    let old = core(vm).url.clone();
    core(vm).url = url.clone();
    core(vm).rebase();
    enter(vm);
    // The document may have been loaded again since.
    let mark = vm.mark();
    let data = data.map_or(Value::Undefined, |d| super::worker::from_items(vm, d));
    vm.keep(data);
    let r = hosted(vm, "popState", &[Value::Num(state as f64), data]);
    vm.release(mark);
    if let Err(e) = r {
        report(vm, e);
    }
    checkpoint(vm);
    if !frames::is_shown(vm) {
        return;
    }
    if let Err(e) = hosted(vm, "poppedState", &[]) {
        report(vm, e);
    }
    checkpoint(vm);
    if let Some((x, y)) = scroll {
        core(vm).update();
        core(vm).scroll_to(x, y);
    }
    if old.fragment != url.fragment {
        let (x, y) = core(vm).scroll.page;
        core(vm).scroll_to_fragment();
        core(vm).scroll_to(x, y);
        hash_changed(vm, &old, url);
    }
}

/// `fetch(url, method, headers, body, flags, callback)`. The flags are 1 to
/// leave out cookies, 2 to keep redirects, 4 not to delay `load`, 8 to get the
/// body in parts, and 16 times the number of the cache mode. The callback gets an error, or the status, address, headers
/// and body. In place of the body there can be null and true: then more calls
/// follow with null and a buffer, or null at the end.
fn fetch(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let (url, mut request) = request_arg(vm, args)?;
    let parts = vm.to_uint32(arg(args, 4))? & 8 != 0;
    let core_ = core(vm);
    core_.js.next_id += 1;
    let id = core_.js.next_id;
    if parts {
        let (stop, deliver, load) = (std::sync::Arc::default(), core_.env.fetcher.deliver(), core_.load);
        core_.js.stops.insert(id, (std::sync::Arc::clone(&stop), false));
        request.sink = Some(rustium_net::parts::Sink::new(stop, move |p| {
            deliver(crate::fetcher::Reply { load, kind: Load::Fetch(id), result: Ok(crate::fetcher::Payload::Part(p)) });
        }));
    }
    core_.js.fetches.insert(id, arg(args, 5));
    core_.background += 1;
    if !may_fetch(vm, args, &url)? {
        let core_ = core(vm);
        let reply = crate::fetcher::Reply { load: core_.load, kind: Load::Fetch(id), result: Err("not allowed".into()) };
        core_.env.fetcher.answer(reply);
        return Ok(Value::Num(id as f64));
    }
    let core_ = core(vm);
    core_.env.fetcher.send(Send { load: core_.load, kind: Load::Fetch(id), url, request, initiator: None });
    Ok(Value::Num(id as f64))
}
/// `errand(…, cors, credentials)`: like `fetch`, but it goes on when the page is
/// gone, follows redirects, and asks other sites first if that is needed.
fn errand(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let (url, mut request) = request_arg(vm, args)?;
    let (cors, credentials) = (vm.truthy(arg(args, 10)), text(vm, args, 11)?);
    if !may_fetch(vm, args, &url)? {
        return Ok(Value::Bool(false));
    }
    let core_ = core(vm);
    core_.js.next_id += 1;
    let id = core_.js.next_id;
    request.guard = core_.guard(Use::Connect, &url, &Asker::default());
    let origin = if core_.origin.starts_with("null") { "null".into() } else { core_.origin.clone() };
    let job = crate::errand::Errand { url, request, cors, include: credentials == "include", omit: credentials == "omit", origin };
    let (client, deliver, load) = (core_.env.fetcher.client.clone(), core_.env.fetcher.deliver(), core_.load);
    core_.js.fetches.insert(id, arg(args, 5));
    std::thread::spawn(move || {
        let r = job.run(&client).map(crate::fetcher::Payload::Response);
        deliver(crate::fetcher::Reply { load, kind: Load::Fetch(id), result: r });
    });
    Ok(Value::Bool(true))
}
/// Like `fetch`, but waits for the answer and returns a list of what the
/// callback would get.
fn fetch_now(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let (url, request) = request_arg(vm, args)?;
    let result = if may_fetch(vm, args, &url)? {
        let import = vm.to_uint32(arg(args, 4))? & 1024 != 0;
        let core = core(vm);
        let f = &core.env.fetcher;
        let r = match f.scripts.as_ref().filter(|_| import) {
            Some(s) => s.get(&url).unwrap_or_else(|| {
                let r = f.client.fetch(&url, &request).map_err(|e| e.to_string());
                r.inspect(|r| s.put(&url, r))
            }),
            None if import => crate::service::fetch(f, core.load, false, &url, &request),
            None => f.client.fetch(&url, &request).map_err(|e| e.to_string()),
        };
        if let Some(u) = crate::fetcher::Unwelcome::of(&url, &request, &r) {
            unwelcome(vm, "corp", &u.url, &u.dest, u.told);
        }
        r.map(crate::fetcher::Payload::Response)
    } else {
        Err("not allowed".into())
    };
    let mark = vm.mark();
    let l = answer(vm, result);
    let l = Value::Obj(vm.new_array(l));
    vm.release(mark);
    // The time that went by was not the script's fault.
    enter(vm);
    Ok(l)
}
/// Whether the policies allow a request of a script. After the usual
/// arguments come where it says that it comes from, how much of that is sent,
/// and the address that led here by redirects.
fn may_fetch(vm: &mut Vm, args: &[Value], url: &Url) -> Res<bool> {
    let flags = vm.to_uint32(arg(args, 4))?;
    let first = match arg(args, 8) {
        Value::Str(_) => url_arg(vm, args, 8)?,
        _ => url.clone(),
    };
    let at = if core(vm).rules.csp.is_empty() { None } else { vm.position() };
    let core = core(vm);
    let what = match flags & 1536 {
        512 => Use::Media,
        1024 => Use::Script,
        _ => Use::Connect,
    };
    // 256 is for what the browser itself has to say.
    if flags & 256 == 0 && !core.rules.csp.is_empty() && !crate::policy::allows_url(&core.rules.csp, &core.violations, what, url, &first, &Asker::default()) {
        core.log("error", &format!("Refused to connect to '{url}' because it violates the document's Content Security Policy."));
        core.tell_violations(at);
        return Ok(false);
    }
    core.tell_violations(at);
    Ok(core.may_load(url))
}
/// Tells a document what was against its policies.
pub(super) fn violated(vm: &mut Vm, v: crate::policy::Violation, at: Option<(String, u32, u32)>) {
    let mark = vm.mark();
    let node = v.node.filter(|&n| core(vm).in_page(n));
    let node = super::wrap_opt(vm, node);
    vm.keep(node);
    let core_ = core(vm);
    let (url, referrer, status) = (core_.source_url().without_fragment().to_string(), core_.referrer.clone(), core_.status);
    let (file, line, column) = at.unwrap_or_default();
    let file = Url::parse(&file).map_or(file, |u| crate::policy::blocked_name(&u));
    let mut args = vec![node, Value::Bool(v.report_only)];
    for s in [v.directive, &v.blocked, &v.policy, &v.sample, &url, &referrer, &file, &v.group] {
        let s = vm.new_str(s);
        vm.keep(s);
        args.push(s);
    }
    let reports = strings(vm, v.reports);
    vm.keep(reports);
    args.extend([reports, Value::Num(line as f64), Value::Num(column as f64), Value::Num(status as f64), Value::Bool(v.integrity)]);
    if let Err(e) = hosted(vm, "violated", &args) {
        report(vm, e);
    }
    vm.release(mark);
}
/// Reports what could not be embedded. `told` says whether that is for the
/// header which only reports, and for the one that counts.
pub(crate) fn unwelcome(vm: &mut Vm, kind: &str, url: &Url, dest: &str, told: [bool; 2]) {
    for (told, enforced) in told.into_iter().zip([false, true]) {
        if !told {
            continue;
        }
        let mark = vm.mark();
        let group = core(vm).rules.embed_to[!enforced as usize].clone();
        let url = crate::policy::blocked_name(url);
        let args = [kind, &url, dest, &group].map(|s| {
            let s = vm.new_str(s);
            vm.keep(s);
            s
        });
        let [kind, url, dest, group] = args;
        if let Err(e) = hosted(vm, "unwelcome", &[kind, url, dest, group, Value::Bool(enforced)]) {
            report(vm, e);
        }
        vm.release(mark);
    }
}
fn request_arg(vm: &mut Vm, args: &[Value]) -> Res<(Url, Request)> {
    let url = url_arg(vm, args, 0)?;
    let method = text(vm, args, 1)?;
    let list = vm.array_like(arg(args, 2))?;
    let mut headers = Vec::new();
    for pair in list.chunks(2) {
        let [k, v] = pair else { break };
        headers.push((vm.to_text(*k)?, vm.to_text(*v)?));
    }
    let body = match arg(args, 3) {
        v if v.is_nullish() => Vec::new(),
        v => match vm.view_bytes(v) {
            Some(b) => b,
            None => vm.to_text(v)?.into_bytes(),
        },
    };
    let flags = vm.to_uint32(arg(args, 4))?;
    let (from, policy) = (arg(args, 6), arg(args, 7));
    let policy = if policy.is_nullish() { None } else { rustium_net::ReferrerPolicy::parse(&vm.to_text(policy)?) };
    let core_ = core(vm);
    let mut referrer = Some(core_.source_url());
    let mut policy = policy.unwrap_or(core_.referral());
    if let Value::Str(_) = from {
        match vm.text(from).to_string() {
            s if s.is_empty() => policy = rustium_net::ReferrerPolicy::NoReferrer,
            s => referrer = Url::parse(&s).ok().or(referrer),
        }
    }
    let mut crossed = rustium_net::Crossed::default();
    if arg(args, 9).as_obj().is_some() {
        for u in vm.array_like(arg(args, 9))? {
            let u = vm.to_text(u)?;
            if let (Some(from), Ok(u)) = (core(vm).initiator().or(referrer.clone()), Url::parse(&u)) {
                crossed = crossed.max(rustium_net::Crossed::between(&from, &u));
            }
        }
    }
    let first = if let Value::Str(_) = arg(args, 8) { url_arg(vm, args, 8).ok() } else { None };
    let request = Request {
        method,
        headers,
        body,
        referrer,
        initiator: core(vm).initiator(),
        place: core(vm).place(),
        set: false,
        first,
        policy,
        guard: None,
        crossed,
        credentials: "",
        integrity: String::new(),
        anonymous: flags & 1 != 0,
        keep_redirects: flags & 2 != 0,
        sink: None,
        cache: match flags >> 4 & 7 {
            1 => CacheMode::NoStore,
            2 => CacheMode::Reload,
            3 => CacheMode::NoCache,
            4 => CacheMode::ForceCache,
            5 => CacheMode::OnlyIfCached,
            _ => CacheMode::Default,
        },
        navigation: false,
    };
    Ok((url, request))
}

/// A request made by a script is finished.
pub(crate) fn fetched(vm: &mut Vm, id: u32, result: Result<crate::fetcher::Payload, String>) {
    use crate::fetcher::Payload;
    use rustium_net::parts::Part;
    let partial = matches!(result, Ok(Payload::Part(_)));
    let mut begun = false;
    if !partial {
        core(vm).background = core(vm).background.saturating_sub(1);
        begun = js(vm).stops.remove(&id).is_some_and(|s| s.1);
    }
    let f = if partial { js(vm).fetches.get(&id).copied() } else { js(vm).fetches.remove(&id) };
    let Some(f) = f else { return };
    let mark = vm.mark();
    vm.keep(f);
    enter(vm);
    let args = match result {
        Ok(Payload::Part(Part::Head(r))) => {
            if let Some(s) = js(vm).stops.get_mut(&id) {
                s.1 = true;
            }
            let mut l = answer(vm, Ok(Payload::Response(r)));
            l[4] = Value::Null;
            l.push(Value::Bool(true));
            l
        }
        Ok(Payload::Part(Part::Bytes(b))) => vec![Value::Null, Value::Obj(vm.new_buffer(b))],
        Ok(Payload::Response(r)) if begun => {
            note_timing(vm, &r);
            vec![Value::Null, Value::Null]
        }
        Ok(_) if begun => vec![Value::Null, Value::Null],
        r => answer(vm, r),
    };
    callback(vm, f, Value::Undefined, &args);
    vm.release(mark);
}
/// An error, or null, the status, address, headers and body. They are kept.
fn answer(vm: &mut Vm, result: Result<crate::fetcher::Payload, String>) -> Vec<Value> {
    let l = match result {
        Ok(crate::fetcher::Payload::Response(r)) => {
            note_timing(vm, &r);
            let url = vm.new_str(r.url.to_string());
            vm.keep(url);
            let from = r.referrer.map(|f| (":referrer".to_string(), f));
            let headers = r.headers.0.into_iter().chain(from).flat_map(|(k, v)| [k, v]).collect();
            let headers = strings(vm, headers);
            vm.keep(headers);
            let body = Value::Obj(vm.new_buffer(r.body));
            vec![Value::Null, Value::Num(r.status as f64), url, headers, body]
        }
        Ok(_) => vec![vm.new_str("unexpected response")],
        Err(e) => vec![vm.new_str(e)],
    };
    l.iter().for_each(|&a| vm.keep(a));
    l
}

/// Keeps how a response came about for the script that asked for it.
fn note_timing(vm: &mut Vm, r: &rustium_net::Response) {
    js(vm).timing = r.timing.clone().map(|t| (t, r.status, r.content_type().to_string()));
}
/// The numbers of a request, then its type, protocol, and the addresses with
/// what they allow.
fn times(vm: &mut Vm, (t, status, ty): (Box<rustium_net::Timing>, u16, String)) -> Value {
    let zero = js(vm).timers.start;
    let at = |i: std::time::Instant| i.saturating_duration_since(zero).as_secs_f64() * 1000.0;
    let m = t.marks;
    let fetch = at(t.fetch);
    let (c0, c1) = m.connect.map_or((fetch, fetch), |c| (at(c.0), at(c.1)));
    let request = m.request.map_or(fetch, at);
    let end = at(t.end);
    let response = m.response.map_or(if m.cached { fetch } else { end }, at);
    let secure = m.secure.map_or(0.0, at);
    let list = [at(t.start), fetch, c0, c1, secure, request, response, end, m.encoded as f64, m.decoded as f64, m.cached as u8 as f64, status as f64];
    let mut out: Vec<Value> = list.into_iter().map(Value::Num).collect();
    let mark = vm.mark();
    let mut words = vec![ty, m.protocol.to_string(), t.coding.clone(), t.server.clone()];
    for (u, allowed) in t.hops {
        words.extend([u.origin(), allowed.unwrap_or_default()]);
    }
    for w in words {
        let w = vm.new_str(w);
        vm.keep(w);
        out.push(w);
    }
    let l = Value::Obj(vm.new_array(out));
    vm.release(mark);
    l
}
/// Puts a request among the resources of the page.
pub(crate) fn timed(vm: &mut Vm, t: crate::fetcher::Timed) {
    if !core(vm).scripting {
        return;
    }
    if let Some(l) = &mut js(vm).asleep {
        return l.push(t);
    }
    let mark = vm.mark();
    let zero = js(vm).timers.start;
    let at = |i: std::time::Instant| Value::Num(i.saturating_duration_since(zero).as_secs_f64() * 1000.0);
    let (start, end) = (at(t.start), at(t.end));
    let name = vm.new_str(t.url.to_string());
    vm.keep(name);
    let initiator = vm.new_str(t.initiator);
    vm.keep(initiator);
    let list = match t.rest {
        Some(r) => times(vm, r),
        None => Value::Null,
    };
    vm.keep(list);
    if let Err(e) = hosted(vm, "loaded", &[name, initiator, Value::Bool(t.cors), start, end, list, Value::Bool(t.blocking)]) {
        report(vm, e);
    }
    vm.release(mark);
}
fn open_socket(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let mut url = url_arg(vm, args, 0)?;
    let list = vm.array_like(arg(args, 1))?;
    let protocols = list.into_iter().map(|p| vm.to_text(p)).collect::<Res<Vec<_>>>()?;
    let place = core(vm).place();
    if place.upgrade && url.scheme == "ws" {
        url.scheme = "wss".into();
    }
    let safe = url.scheme != "ws" || !place.strict || rustium_net::is_trustworthy(&url);
    let ok = core(vm).may_use(Use::Connect, &url, &url, &Asker::default()) && safe;
    let one_by_one = vm.truthy(arg(args, 3));
    let core_ = core(vm);
    core_.js.next_id += 1;
    let id = core_.js.next_id;
    core_.js.fetches.insert(id, arg(args, 2));
    core_.background += 1;
    // Nobody listens at this address.
    let url = if ok { url } else { Url::parse("ws://127.0.0.1:1").unwrap_or(url) };
    let from = (core_.origin_text().to_string(), core_.around.clone());
    let s = core_.env.fetcher.connect(core_.load, id, url, protocols, from, one_by_one);
    core_.js.sockets.insert(id, (s, false));
    Ok(Value::Num(id as f64))
}
/// Hands an event of a connection to the script: its name, then what goes
/// with it.
pub(crate) fn socket_event(vm: &mut Vm, id: u32, result: Result<crate::fetcher::Payload, String>) {
    use rustium_net::SocketEvent::*;
    let Ok(crate::fetcher::Payload::Socket(e)) = result else { return };
    let Some(f) = js(vm).fetches.get(&id).copied() else { return };
    let mark = vm.mark();
    vm.keep(f);
    enter(vm);
    // Until then the page is still loading something.
    let first = match js(vm).sockets.get_mut(&id) {
        Some(s) => !std::mem::replace(&mut s.1, true),
        None => false,
    };
    if first {
        core(vm).background = core(vm).background.saturating_sub(1);
    }
    let args = match e {
        Open { protocol } => vec![vm.new_str("open"), vm.new_str(protocol)],
        Sent(n) => vec![vm.new_str("sent"), Value::Num(n as f64)],
        Text(s) => vec![vm.new_str("text"), vm.new_str(s)],
        Binary(b) => vec![vm.new_str("binary"), Value::Obj(vm.new_buffer(b))],
        Closed { code, reason, clean } => {
            js(vm).fetches.remove(&id);
            js(vm).sockets.remove(&id);
            vec![vm.new_str("close"), Value::Num(code as f64), vm.new_str(reason), Value::Bool(clean)]
        }
    };
    args.iter().for_each(|&a| vm.keep(a));
    callback(vm, f, Value::Undefined, &args);
    vm.release(mark);
}
fn socket_send(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let id = vm.to_uint32(arg(args, 0))?;
    let bytes = vm.view_bytes(arg(args, 1));
    let words = if bytes.is_none() { text(vm, args, 1)? } else { String::new() };
    if let Some((s, _)) = js(vm).sockets.get(&id) {
        match bytes {
            Some(b) => s.send_binary(b),
            None => s.send_text(&words),
        }
    }
    Ok(Value::Undefined)
}
fn socket_close(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let id = vm.to_uint32(arg(args, 0))?;
    let code = if arg(args, 1).is_undefined() { None } else { Some(vm.to_uint32(arg(args, 1))? as u16) };
    let reason = text(vm, args, 2)?;
    if let Some((s, open)) = js(vm).sockets.get(&id) {
        if *open { s.close(code, &reason) } else { s.abort() }
    }
    Ok(Value::Undefined)
}

struct Decoder(RefCell<encoding_rs::Decoder>);
impl HostData for Decoder {}

fn decode(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let d: Rc<Decoder> = host_data(vm, arg(args, 0))?;
    let bytes = if arg(args, 1).is_undefined() { Vec::new() } else { vm.view_bytes(arg(args, 1)).unwrap_or_default() };
    let (fatal, last) = (vm.truthy(arg(args, 2)), vm.truthy(arg(args, 3)));
    let mut d = d.0.borrow_mut();
    let mut out = String::with_capacity(d.max_utf8_buffer_length(bytes.len()).unwrap_or(bytes.len() * 3 + 16));
    let (_, _, errors) = d.decode_to_string(&bytes, &mut out, last);
    if errors && fatal {
        return Ok(Value::Null);
    }
    string(vm, out)
}

/// What a value is, for `structuredClone`.
fn kind(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let Value::Obj(o) = arg(args, 0) else { return string(vm, "primitive") };
    let k = match &vm.heap[o].kind {
        Kind::Array { .. } => "array",
        Kind::Closure(_) | Kind::Native(_) | Kind::Bound { .. } => "function",
        Kind::Error(_) => "error",
        Kind::Boolean(_) | Kind::Number(_) | Kind::String(_) | Kind::BigInt(_) => "box",
        Kind::Date(_) => "date",
        Kind::RegExp { .. } => "regexp",
        Kind::Map(_) => "map",
        Kind::Set(_) => "set",
        Kind::Buffer(_) => "buffer",
        Kind::TypedArray(_) | Kind::DataView(_) => "view",
        Kind::Platform(h) | Kind::Host(h) if c::is_node(h.class) => "node",
        Kind::Platform(_) | Kind::Host(_) => "platform",
        Kind::Ordinary | Kind::Arguments { .. } => "object",
        Kind::Proxy { .. } => "proxy",
        Kind::Wasm(_) => "platform",
        _ => "other",
    };
    string(vm, k)
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            let digit = DIGITS[(n >> (18 - 6 * i) & 63) as usize] as char;
            out.push(if i <= c.len() { digit } else { '=' });
        }
    }
    out
}
/// Forgiving base64 decoding (Infra §9).
fn unbase64(s: &str) -> Option<Vec<u8>> {
    let mut s: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace() || *b == 0x0b).collect();
    if s.len().is_multiple_of(4) {
        for _ in 0..2 {
            if s.last() == Some(&b'=') {
                s.pop();
            }
        }
    }
    if s.len() % 4 == 1 {
        return None;
    }
    let (mut out, mut acc, mut bits) = (Vec::with_capacity(s.len() * 3 / 4), 0u32, 0);
    for b in s {
        let d = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = acc << 6 | d as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}
/// The bytes of a string with one byte per character.
fn latin1(s: &str) -> Option<Vec<u8>> {
    s.chars().map(|c| u8::try_from(c as u32).ok()).collect()
}

fn observe(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let id = vm.to_uint32(arg(args, 0))?;
    let n = node_arg(vm, args, 1)?;
    let bits = vm.to_uint32(arg(args, 2))?;
    let filter = if arg(args, 3).is_nullish() {
        None
    } else {
        let mut l = Vec::new();
        for v in vm.array_like(arg(args, 3))? {
            l.push(vm.to_text(v)?);
        }
        Some(l)
    };
    let on = |i: u32| bits & 1 << i != 0;
    let interest = Interest {
        children: on(0),
        attributes: on(1),
        text: on(2),
        subtree: on(3),
        old_attribute: on(4),
        old_text: on(5),
        filter,
    };
    let o: &mut Observer = core(vm).observers.entry(id).or_default();
    // What it still watched because of this node, it no longer does.
    o.targets.retain(|t| t.2 != Some(n));
    match o.targets.iter_mut().find(|t| t.0 == n && t.2.is_none()) {
        Some(t) => t.1 = interest,
        None => o.targets.push((n, interest, None)),
    }
    Ok(Value::Undefined)
}
/// The records of an observer: type, target, added, removed, previous, next,
/// attribute name, namespace, old value.
fn take_records(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let id = vm.to_uint32(arg(args, 0))?;
    let records = core(vm).observers.get_mut(&id).map_or(Vec::new(), |o| std::mem::take(&mut o.records));
    let mut out = Vec::new();
    for r in records {
        let kind = match r.change {
            Change::Children => "childList",
            Change::Attribute => "attributes",
            Change::Text => "characterData",
        };
        let (name, ns) = r.attribute.map_or((None, None), |(n, ns)| (Some(n), ns));
        let row = vec![
            vm.new_str(kind),
            wrap(vm, r.target),
            collection::node_list(vm, r.added),
            collection::node_list(vm, r.removed),
            wrap_opt(vm, r.prev),
            wrap_opt(vm, r.next),
            nullable_string(vm, name)?,
            nullable_string(vm, ns)?,
            nullable_string(vm, r.old)?,
        ];
        row.iter().for_each(|&v| vm.keep(v));
        let row = Value::Obj(vm.new_array(row));
        vm.keep(row);
        out.push(row);
    }
    Ok(Value::Obj(vm.new_array(out)))
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        M::Fn("register", 2, |vm, _, args| {
            let name: &'static str = Box::leak(text(vm, args, 0)?.into_boxed_str());
            js(vm).hosted.insert(name, arg(args, 1));
            Ok(Value::Undefined)
        }),
        M::Fn("log", 2, |vm, _, args| {
            let (level, s) = (text(vm, args, 0)?, text(vm, args, 1)?);
            let level = ["error", "warning", "info", "debug"].into_iter().find(|l| *l == level).unwrap_or("log");
            core(vm).log(level, &s);
            Ok(Value::Undefined)
        }),
        // `ask(kind, text, value)` for `alert`, `confirm` and `prompt`:
        // nothing if there is nobody to ask, and `null` if they refuse.
        M::Fn("ask", 3, |vm, _, args| {
            let kind = match text(vm, args, 0)?.as_str() {
                "alert" => "alert",
                "confirm" => "confirm",
                _ => "prompt",
            };
            let (s, value) = (text(vm, args, 1)?, text(vm, args, 2)?);
            match super::ask(vm, kind, s, value) {
                None => Ok(Value::Undefined),
                Some(None) => Ok(Value::Null),
                Some(Some(s)) => string(vm, s),
            }
        }),
        M::Fn("describe", 1, |vm, _, args| {
            let s = vm.describe(arg(args, 0));
            string(vm, s)
        }),
        M::Fn("errorText", 1, |vm, _, args| {
            let s = vm.error_text(arg(args, 0));
            string(vm, s)
        }),
        M::Fn("trace", 0, |vm, _, _| {
            let proto = js(vm).protos[0];
            let t = vm.error_object(proto, Some("".into()));
            let s = vm.error_text(Value::Obj(t));
            string(vm, s.split_once('\n').map_or("", |s| s.1).to_string())
        }),
        M::Fn("errorInfo", 1, super::event::error_info),
        M::Fn("cancel", 1, super::event::cancel),
        M::Fn("report", 1, |vm, _, args| {
            report(vm, arg(args, 0));
            Ok(Value::Undefined)
        }),
        // The same, where a function comes from.
        M::Fn("reportFor", 2, |vm, _, args| {
            let e = arg(args, 1);
            let realm = if let Value::Obj(f) = arg(args, 0) { vm.realm_of_function(f) } else { return Ok(Value::Undefined) };
            super::frames::within(vm, realm, |vm| report(vm, e));
            Ok(Value::Undefined)
        }),
        M::Fn("document", 0, |vm, _, _| {
            let d = page(vm);
            Ok(wrap(vm, d))
        }),
        M::Fn("isActive", 0, |vm, _, _| Ok(Value::Bool(super::frames::is_active(vm)))),
        M::Fn("now", 0, |vm, _, _| Ok(Value::Num(now(vm)))),
        M::Fn("userAgent", 0, |vm, _, _| string(vm, rustium_net::USER_AGENT)),
        M::Fn("copy", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            core(vm).actions.push(Action::Copy(s));
            Ok(Value::Undefined)
        }),
        // Shows a popover (1) or modal dialog (2) above the page, or not.
        M::Fn("setLayer", 2, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let layer = vm.to_uint32(arg(args, 1))? as u8;
            // What has opened it is what it is placed by.
            let by = as_node(vm, arg(args, 2));
            let core = core(vm);
            core.doc.set_layer(n, layer);
            match by {
                Some(by) => core.bars.implicit.insert(n, by),
                None => core.bars.implicit.remove(&n),
            };
            core.mark(crate::core::Dirty::Style);
            Ok(Value::Undefined)
        }),
        M::Fn("setInterest", 3, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let (bit, on) = (vm.to_uint32(arg(args, 1))? as u8, vm.truthy(arg(args, 2)));
            let core = core(vm);
            if let Some(e) = core.doc.element_mut(n) {
                e.state.interest = if on { e.state.interest | bit } else { e.state.interest & !bit };
            }
            core.mark(crate::core::Dirty::Style);
            Ok(Value::Undefined)
        }),
        M::Fn("attending", 1, |vm, _, args| {
            js(vm).attending = vm.truthy(arg(args, 0));
            Ok(Value::Undefined)
        }),
        // How often the user has done something with the page.
        M::Fn("activations", 0, |vm, _, _| Ok(Value::Num(core(vm).activations as f64))),
        M::Fn("beforeFrame", 1, |vm, _, args| {
            js(vm).timers.frames.push((EARLY, arg(args, 0)));
            Ok(Value::Undefined)
        }),
        M::Fn("fullscreen", 1, |vm, _, args| {
            let on = vm.truthy(arg(args, 0));
            core(vm).actions.push(Action::Fullscreen(on));
            Ok(Value::Undefined)
        }),
        M::Fn("layer", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            Ok(Value::Num(core(vm).doc.element(n).map_or(0, |e| e.state.layer) as f64))
        }),
        // The parent in what is displayed, even in closed shadow trees.
        M::Fn("flatParent", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let doc = &core(vm).doc;
            let p = doc.flat_parent(n).or_else(|| doc.composed_parent(n));
            Ok(wrap_opt(vm, p))
        }),
        M::Fn("shadowOf", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let s = core(vm).doc.element(n).and_then(|e| e.shadow);
            Ok(wrap_opt(vm, s))
        }),
        M::Fn("url", 1, parse_url),
        // Whether the page may have a response of another site that it has
        // stored, which came with this policy.
        M::Fn("welcome", 2, |vm, _, args| {
            let (url, policy) = (url_arg(vm, args, 0)?, text(vm, args, 1)?);
            let core_ = core(vm);
            let headers = vec![("sec-fetch-mode".to_string(), "no-cors".to_string())];
            let request = Request { headers, referrer: Some(core_.source_url()), initiator: core_.initiator(), place: core_.place(), ..Default::default() };
            let headers = rustium_net::Headers(vec![("cross-origin-resource-policy".into(), policy)]);
            let mut r = rustium_net::Response { url: url.clone(), status: 200, headers, body: Vec::new(), referrer: None, timing: None };
            let r = rustium_net::demand(&url, &request, &mut r).map(|_| r).map_err(|e| e.to_string());
            if let Some(u) = crate::fetcher::Unwelcome::of(&url, &request, &r) {
                unwelcome(vm, "corp", &u.url, &u.dest, u.told);
            }
            Ok(Value::Bool(r.is_ok()))
        }),
        // Where to ask instead, if the page wants only safe answers.
        M::Fn("secured", 1, |vm, this, args| {
            let mut url = url_arg(vm, args, 0)?;
            if url.scheme != "http" || !crate::policy::upgrades(&core(vm).rules) {
                return Ok(Value::Null);
            }
            url.scheme = "https".into();
            let s = vm.new_str(url.to_string());
            parse_url(vm, this, &[s])
        }),
        M::Fn("setUrlPart", 3, set_url_part),
        M::Fn("pageUrl", 0, |vm, _, _| {
            let u = core(vm).url.to_string();
            string(vm, u)
        }),
        M::Fn("baseUrl", 0, |vm, _, _| {
            let u = core(vm).base.to_string();
            string(vm, u)
        }),
        // The parts of an address in the page, or if there is a second
        // argument, in the page whose script called.
        M::Fn("resolve", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            let from = if vm.truthy(arg(args, 1)) && !core(vm).frames.is_empty() { vm.entry_realm() } else { vm.realm };
            let u = super::frames::within(vm, from, |vm| core(vm).resolve(&s));
            Ok(u.map_or(Value::Null, |u| url_parts(vm, &u)))
        }),
        M::Fn("navigate", 1, navigate),
        M::Fn("go", 1, |vm, _, args| {
            let n = vm.to_int32(arg(args, 0))?;
            if n == 0 {
                frames::reload(vm);
            } else if frames::may_travel(vm, n) {
                core(vm).actions.push(Action::Go(n));
            }
            Ok(Value::Undefined)
        }),
        // Changes the address without loading anything.
        M::Fn("setPageUrl", 4, |vm, _, args| {
            let url = url_arg(vm, args, 0)?;
            let replace = vm.truthy(arg(args, 1));
            let state = vm.to_uint32(arg(args, 2))?;
            let data = super::worker::to_items(vm, arg(args, 3))?;
            frames::keep_scroll(vm);
            let core = core(vm);
            let old = std::mem::replace(&mut core.url, url);
            core.rebase();
            frames::moved(vm, old, replace, state, Some(data));
            Ok(Value::Undefined)
        }),
        // What a property of the window that can't be changed always gives.
        M::Fn("constant", 2, |vm, _, args| {
            let name = text(vm, args, 0)?;
            vm.add_constant(&name, arg(args, 1));
            Ok(Value::Undefined)
        }),
        M::Fn("isSecure", 0, |vm, _, _| Ok(Value::Bool(core(vm).is_secure()))),
        M::Fn("cookie", 0, |vm, _, _| {
            if core(vm).origin.starts_with("null") && core(vm).rules.sandbox.is_some() {
                let m = "Failed to read the 'cookie' property from 'Document': The document is sandboxed and lacks the 'allow-same-origin' flag.";
                return Err(dom_error(vm, "SecurityError", m));
            }
            let core = core(vm);
            let s = core.env.fetcher.client.script_cookies(core.cookie_url(), &core.around);
            string(vm, s)
        }),
        M::Fn("setCookie", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            if core(vm).origin.starts_with("null") && core(vm).rules.sandbox.is_some() {
                let m = "Failed to set the 'cookie' property on 'Document': The document is sandboxed and lacks the 'allow-same-origin' flag.";
                return Err(dom_error(vm, "SecurityError", m));
            }
            let core = core(vm);
            core.env.fetcher.client.set_script_cookie(core.cookie_url(), &core.around, &s);
            Ok(Value::Undefined)
        }),
        // The stages of the page, the kind of navigation, when the page before
        // was told to go, and what `timing` tells about its response.
        M::Fn("navTiming", 0, |vm, _, _| {
            if core(vm).worker.is_some() {
                return Ok(Value::Null);
            }
            let stages = js(vm).timers.stages;
            let stages = Value::Obj(vm.new_array(stages.into_iter().map(Value::Num).collect()));
            vm.keep(stages);
            let kind = frames::kind(vm);
            let kind = vm.new_str(kind);
            vm.keep(kind);
            let zero = js(vm).timers.start;
            let unload = core(vm).unloaded.map(|u| [u.0, u.1].map(|i| Value::Num(i.saturating_duration_since(zero).as_secs_f64() * 1000.0)));
            let unload = unload.map_or(Value::Null, |u| Value::Obj(vm.new_array(u.to_vec())));
            vm.keep(unload);
            let t = core(vm).rules.timing.clone();
            let t = t.map_or(Value::Null, |t| times(vm, t));
            Ok(Value::Obj(vm.new_array(vec![stages, kind, unload, t])))
        }),
        // How the last response came about.
        M::Fn("timing", 0, |vm, _, _| Ok(match js(vm).timing.take() {
            Some(t) => times(vm, t),
            None => Value::Null,
        })),
        // The `Reporting-Endpoints` header and what its addresses are
        // relative to.
        M::Fn("endpoints", 0, |vm, _, _| {
            let core = core(vm);
            let l = vec![core.rules.endpoints.clone(), core.source_url().to_string(), core.rules.groups.clone()];
            Ok(strings(vm, l))
        }),
        M::Fn("trustedState", 0, |vm, _, _| Ok(Value::Num(crate::policy::trusted_state(&core(vm).rules.csp) as f64))),
        M::Fn("untrusted", 2, |vm, _, args| {
            let (sink, t) = (text(vm, args, 0)?, text(vm, args, 1)?);
            let at = vm.position();
            let core = core(vm);
            let no = crate::policy::untrusted(&core.rules.csp, &core.violations, &sink, &t);
            core.tell_violations(at);
            Ok(Value::Bool(no))
        }),
        M::Fn("mayCreatePolicy", 2, |vm, _, args| {
            let (name, exists) = (text(vm, args, 0)?, vm.truthy(arg(args, 1)));
            let at = vm.position();
            let core = core(vm);
            let ok = crate::policy::allows_policy(&core.rules.csp, &core.violations, &name, exists);
            core.tell_violations(at);
            Ok(Value::Bool(ok))
        }),
        M::Fn("trustedAttribute", 4, |vm, _, args| {
            let [tag, name, of, ns] = [0, 1, 2, 3].map(|i| text(vm, args, i));
            let (of, ns) = (of?, ns?);
            let ns = core(vm).doc.namespace(&ns);
            let k = super::trusted_attribute(core(vm).doc.namespace(&of), &tag?, ns, &name?);
            Ok(k.map_or(Value::Null, |k| vm.new_str(k.0)))
        }),
        // The origins of the documents around this one.
        M::Fn("ancestors", 0, |vm, _, _| {
            let l = if frames::is_shown(vm) { core(vm).ancestors.clone() } else { Vec::new() };
            Ok(strings(vm, l))
        }),
        M::Fn("permits", 1, |vm, _, args| {
            let w = text(vm, args, 0)?;
            Ok(Value::Bool(core(vm).rules.permits(&w)))
        }),
        // The object can neither get another prototype nor be closed to new
        // properties.
        M::Fn("lock", 1, |vm, _, args| {
            if let Value::Obj(o) = arg(args, 0) {
                vm.heap[o].closed |= rustium_js::heap::LOCKED;
            }
            Ok(Value::Undefined)
        }),
        // The object keeps the prototype that it has.
        M::Fn("keepProto", 1, |vm, _, args| {
            if let Value::Obj(o) = arg(args, 0) {
                vm.heap[o].closed |= rustium_js::heap::KEPT;
            }
            Ok(Value::Undefined)
        }),
        M::Fn("referrer", 0, |vm, _, _| {
            let r = core(vm).referrer.clone();
            string(vm, r)
        }),
        M::Fn("readyState", 0, |vm, _, _| {
            let s = core(vm).js.scripts.readiness();
            string(vm, s)
        }),
        M::Fn("currentScript", 0, |vm, _, _| {
            let c = core(vm);
            let n = c.js.scripts.current.filter(|&n| c.doc.shadow(c.doc.root(n)).is_none());
            Ok(wrap_opt(vm, n))
        }),
        M::Fn("write", 1, |vm, _, args| {
            let (d, s) = (node_arg(vm, args, 0)?, text(vm, args, 1)?);
            script::check_dynamic(vm, d)?;
            script::write(vm, d, &s);
            Ok(Value::Undefined)
        }),
        M::Fn("openDocument", 0, |vm, _, args| {
            let d = node_arg(vm, args, 0)?;
            script::check_dynamic(vm, d)?;
            let from = if core(vm).frames.is_empty() { vm.realm } else { vm.caller };
            script::open(vm, d, Some(from));
            Ok(Value::Undefined)
        }),
        M::Fn("closeDocument", 0, |vm, _, args| {
            let d = node_arg(vm, args, 0)?;
            script::check_dynamic(vm, d)?;
            script::close(vm, d);
            Ok(Value::Undefined)
        }),
        M::Fn("activeElement", 0, |vm, _, _| {
            let core_ = core(vm);
            let n = core_.focused.filter(|&n| !html::is_blocked(core_, n));
            let n = n.map(|n| event::retarget(core_, n, Some(core_.doc.page)));
            let n = n.or_else(|| core_.doc.find_html("body")).or(core_.doc.document_element());
            Ok(wrap_opt(vm, n))
        }),
        M::Fn("activeIn", 1, |vm, _, args| {
            let root = node_arg(vm, args, 0)?;
            let core_ = core(vm);
            let n = core_.focused.map(|n| event::retarget(core_, n, Some(root)));
            let n = n.filter(|&n| core_.doc.root(n) == root);
            Ok(wrap_opt(vm, n))
        }),
        M::Fn("fetch", 6, fetch),
        M::Fn("socket", 3, open_socket),
        M::Fn("socketSend", 2, socket_send),
        M::Fn("socketClose", 3, socket_close),
        // Wants another message of a connection that gives them one by one.
        M::Fn("socketTake", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            if let Some((s, _)) = js(vm).sockets.get(&id) {
                s.take();
            }
            Ok(Value::Undefined)
        }),
        M::Fn("socketBuffered", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            Ok(Value::Num(js(vm).sockets.get(&id).map_or(0, |s| s.0.buffered()) as f64))
        }),
        M::Fn("fetchNow", 5, fetch_now),
        M::Fn("errand", 12, errand),
        // The origin that a request other than a `GET` to an address tells.
        M::Fn("originTo", 2, |vm, _, args| {
            let (to, policy) = (url_arg(vm, args, 0)?, arg(args, 1));
            let policy = if policy.is_nullish() { None } else { rustium_net::ReferrerPolicy::parse(&vm.to_text(policy)?) };
            let core = core(vm);
            let from = core.initiator().unwrap_or_else(|| core.url.clone());
            let hidden = policy.unwrap_or(core.referral()).hides_origin(&from, &to);
            let origin = if hidden || core.origin.starts_with("null") { "null".into() } else { core.origin.clone() };
            string(vm, origin)
        }),
        M::Fn("abort", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            js(vm).fetches.remove(&id);
            if let Some((stop, _)) = js(vm).stops.remove(&id) {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            Ok(Value::Undefined)
        }),
        M::Fn("encode", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            Ok(Value::Obj(vm.new_buffer(s.into_bytes())))
        }),
        M::Fn("encodingName", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            let e = encoding_rs::Encoding::for_label_no_replacement(s.as_bytes());
            nullable_string(vm, e.map(|e| e.name().to_ascii_lowercase()))
        }),
        M::Fn("newDecoder", 2, |vm, _, args| {
            let s = text(vm, args, 0)?;
            let e = encoding_rs::Encoding::for_label(s.as_bytes()).unwrap_or(encoding_rs::UTF_8);
            let d = if vm.truthy(arg(args, 1)) { e.new_decoder_without_bom_handling() } else { e.new_decoder_with_bom_removal() };
            Ok(Value::Obj(new_object(vm, 0, 0, Some(Rc::new(Decoder(RefCell::new(d)))))))
        }),
        M::Fn("decode", 4, decode),
        // The text of a page or script with the encoding that its type names.
        M::Fn("decodeText", 2, |vm, _, args| {
            let bytes = vm.view_bytes(arg(args, 0)).unwrap_or_default();
            let kind = text(vm, args, 1)?;
            string(vm, rustium_net::decode_css(&bytes, &kind, None))
        }),
        M::Fn("latin1", 1, |vm, _, args| {
            let bytes = vm.view_bytes(arg(args, 0)).unwrap_or_default();
            string(vm, bytes.iter().map(|&b| b as char).collect::<String>())
        }),
        M::Fn("btoa", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            nullable_string(vm, latin1(&s).map(|b| base64(&b)))
        }),
        M::Fn("atob", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            nullable_string(vm, unbase64(&s).map(|b| b.iter().map(|&b| b as char).collect()))
        }),
        M::Fn("base64", 1, |vm, _, args| {
            let bytes = vm.view_bytes(arg(args, 0)).unwrap_or_default();
            string(vm, base64(&bytes))
        }),
        M::Fn("random", 1, |vm, _, args| {
            if let Some((o, r)) = vm.view_range(arg(args, 0)) {
                if let Some(b) = vm.bytes_mut(o).and_then(|b| b.get_mut(r)) {
                    if aws_lc_rs::rand::fill(b).is_err() {
                        return Err(vm.type_error("no random numbers available"));
                    }
                }
            }
            Ok(Value::Undefined)
        }),
        M::Fn("kind", 1, kind),
        M::Fn("copyPlain", 1, |vm, _, args| Ok(vm.copy_plain(arg(args, 0)).unwrap_or(Value::Undefined))),
        // Gives an object a property of its own, whatever its prototype has.
        M::Fn("give", 3, |vm, _, args| {
            let Value::Obj(o) = arg(args, 0) else { return Ok(Value::Undefined) };
            let k = vm.to_key(arg(args, 1))?;
            vm.create(o, k, arg(args, 2))?;
            Ok(Value::Undefined)
        }),
        // Compiles a WebAssembly module: bytes, options, and who asks.
        // Another object for the same shared memory.
        M::Fn("sameMemory", 1, |vm, _, args| {
            let Some((block, len, max, pinned)) = vm.shared_block(arg(args, 0)) else { return Ok(Value::Null) };
            Ok(Value::Obj(vm.new_shared_buffer(block, len, max, pinned)))
        }),
        // The buffer and the limit of a shared memory of WebAssembly.
        M::Fn("wasmShared", 1, |vm, _, args| {
            let Some((b, max)) = rustium_js::wasm::shared_memory(vm, arg(args, 0)) else { return Ok(Value::Null) };
            Ok(Value::Obj(vm.new_array(vec![b, Value::Num(max as f64)])))
        }),
        M::Fn("wasmMemory", 2, |vm, _, args| {
            let max = vm.to_number(arg(args, 1))? as u64;
            Ok(rustium_js::wasm::memory_over(vm, arg(args, 0), max).map_or(Value::Null, Value::Obj))
        }),
        // Classes cannot add private members to it.
        M::Fn("seal", 1, |vm, _, args| {
            if let Some(o) = arg(args, 0).as_obj() {
                vm.heap[o].closed |= rustium_js::heap::SEALED;
            }
            Ok(Value::Undefined)
        }),
        // The attributes of a processing instruction, as names and values.
        M::Fn("piAttributes", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let l = match &core(vm).doc.node(n).data {
                rustium_dom::NodeData::ProcessingInstruction { data, .. } => rustium_dom::pseudo_attributes(data).unwrap_or_default(),
                _ => return Err(vm.type_error("Illegal invocation")),
            };
            let l = l.into_iter().flat_map(|(a, b)| [a, b]).map(|s| vm.new_str(s)).collect();
            Ok(Value::Obj(vm.new_array(l)))
        }),
        M::Fn("isAlone", 0, |vm, _, _| Ok(Value::Bool(core(vm).is_alone()))),
        M::Fn("isIsolated", 0, |vm, _, _| Ok(Value::Bool(core(vm).is_isolated()))),
        M::Fn("wasmCompile", 3, |vm, _, args| {
            let bytes = vm.view_bytes(arg(args, 0)).unwrap_or_default();
            let what = text(vm, args, 2)?;
            rustium_js::wasm::compile_module(vm, bytes, arg(args, 1), &what)
        }),
        // The bytes of a module.
        M::Fn("wasmBytes", 1, |vm, _, args| {
            Ok(match rustium_js::wasm::module_bytes(vm, arg(args, 0)) {
                Some(b) => Value::Obj(vm.new_buffer(b.to_vec())),
                None => Value::Null,
            })
        }),
        // The primitive inside an object.
        M::Fn("unbox", 1, |vm, _, args| {
            let Some(o) = arg(args, 0).as_obj() else { return Ok(arg(args, 0)) };
            Ok(match &vm.heap[o].kind {
                Kind::Boolean(b) => Value::Bool(*b),
                Kind::Number(n) | Kind::Date(n) => Value::Num(*n),
                Kind::String(s) => Value::Str(*s),
                Kind::BigInt(b) => Value::Big(*b),
                _ => Value::Undefined,
            })
        }),
        // Whether a view has lost its buffer or part of it.
        M::Fn("outOfBounds", 1, |vm, _, args| Ok(Value::Bool(arg(args, 0).as_obj().is_some_and(|o| vm.is_out_of_bounds(o))))),
        // Whether a view is as long as its resizable buffer.
        M::Fn("tracksLength", 1, |vm, _, args| {
            let free = match arg(args, 0).as_obj().map(|o| &vm.heap[o].kind) {
                Some(Kind::TypedArray(t) | Kind::DataView(t)) => t.len.is_none(),
                _ => false,
            };
            Ok(Value::Bool(free))
        }),
        M::Fn("observe", 4, observe),
        M::Fn("takeRecords", 1, take_records),
        M::Fn("disconnect", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            core(vm).observers.remove(&id);
            Ok(Value::Undefined)
        }),
        M::Fn("watchLayout", 0, |vm, _, _| {
            let t = &mut js(vm).timers;
            (t.watching, t.seen) = (true, u64::MAX);
            Ok(Value::Undefined)
        }),
        M::Fn("parseHTML", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            let roots = vm.truthy(arg(args, 1));
            let key = arg(args, 2);
            let sieve = if key.is_nullish() { None } else { Some(vm.to_text(key)?) };
            let sieve = sieve.map(|k| super::markup::sieve(core(vm), &k));
            let d = node::parse_document(core(vm), &s, roots, sieve);
            Ok(wrap(vm, d))
        }),
        // A document, or the text of an error.
        M::Fn("parseXML", 2, |vm, _, args| {
            let (s, mime) = (text(vm, args, 0)?, text(vm, args, 1)?);
            match rustium_html::xml::parse(&s) {
                Ok(parsed) => {
                    let core = core(vm);
                    let d = node::new_document(core, &mime);
                    for &n in parsed.children(Document::ROOT) {
                        let n = core.doc.import(&parsed, n);
                        core.doc.append(d, n);
                    }
                    node::keep_from_running(core, d);
                    Ok(wrap(vm, d))
                }
                Err(e) => string(vm, e),
            }
        }),
        // The address of a document that is not shown, or a new one for it.
        // A list of the nodes that are given.
        M::Fn("nodeList", 0, |vm, _, args| {
            let nodes = (0..args.len()).map(|i| node_arg(vm, args, i)).collect::<Res<Vec<_>>>()?;
            Ok(super::collection::node_list(vm, nodes))
        }),
        M::Fn("documentUrl", 1, |vm, _, args| {
            let d = node_arg(vm, args, 0)?;
            if arg(args, 1).is_undefined() {
                let u = core(vm).documents.get(&d).and_then(|i| i.url.clone());
                return nullable_string(vm, u);
            }
            let u = text(vm, args, 1)?;
            core(vm).documents.entry(d).or_default().url = Some(u);
            Ok(Value::Undefined)
        }),
        M::Fn("serializeXML", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let s = core(vm).doc.outer_xml(n);
            string(vm, s)
        }),
        M::Fn("storage", 1, |vm, _, args| {
            let local = vm.truthy(arg(args, 0));
            if core(vm).origin.starts_with("null") && core(vm).url.scheme != "file" {
                let name = if local { "localStorage" } else { "sessionStorage" };
                return Err(dom_error(vm, "SecurityError", format!("Failed to read the '{name}' property from 'Window': Access is denied for this document.")));
            }
            Ok(same(vm, page(vm), 40 + local as u8, |vm| {
                new_exotic(vm, c::STORAGE, 0, Some(Rc::new(collection::Area { local })))
            }))
        }),
        // Sends an event that counts as the browser's own.
        M::Fn("fire", 2, |vm, _, args| {
            let t = event::target_of(vm, arg(args, 0))?;
            let e = arg(args, 1);
            if let Some(o) = e.as_obj() {
                event::trust(vm, e);
                return Ok(Value::Bool(fire(vm, t, o)));
            }
            let kind = vm.to_text(e)?;
            let (bubbles, cancelable) = (vm.truthy(arg(args, 2)), vm.truthy(arg(args, 3)));
            Ok(Value::Bool(fire_simple(vm, t, &kind, bubbles, cancelable)))
        }),
        // Gives an object the attributes for event handlers.
        M::Fn("isPage", 0, |vm, _, _| Ok(Value::Bool(core(vm).worker.is_none()))),
        // Text with its character references replaced.
        M::Fn("references", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            if !s.contains('&') {
                return Ok(arg(args, 0));
            }
            super::string(vm, &*rustium_html::decode_references(&s))
        }),
        // Whether anyone listens to a target.
        M::Fn("isHeard", 1, |vm, _, args| {
            let Some(o) = arg(args, 0).as_obj() else { return Ok(Value::Bool(false)) };
            Ok(Value::Bool(event::is_heard(vm, o)))
        }),
        M::Fn("isIntact", 2, |vm, _, args| {
            let expected = text(vm, args, 0)?;
            let data = vm.view_bytes(arg(args, 1)).unwrap_or_default();
            Ok(Value::Bool(crate::policy::is_intact(&expected, &data)))
        }),
        M::Fn("handlers", 2, |vm, _, args| {
            let Some(o) = arg(args, 0).as_obj() else { return Ok(Value::Undefined) };
            for v in vm.array_like(arg(args, 1))? {
                let kind = vm.to_text(v)?;
                event::add_handler(vm, &kind, &[o]);
            }
            Ok(Value::Undefined)
        }),
        // Whether the element is one that a user could be editing.
        M::Fn("isDisabled", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            Ok(Value::Bool(rustium_css::selector::is_disabled(&core(vm).doc, n)))
        }),
        // 0 as long as the user has done nothing, then 1, and 2 for a while.
        M::Fn("activation", 0, |vm, _, _| {
            let a = core(vm).activation.as_ref();
            Ok(Value::Num(a.map_or(0.0, |a| if a.until.is_some_and(|t| t > std::time::Instant::now()) { 2.0 } else { 1.0 })))
        }),
        M::Fn("useActivation", 0, |vm, _, _| {
            super::frames::use_activation(vm);
            Ok(Value::Undefined)
        }),
        M::Fn("isShown", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let core = core(vm);
            core.update();
            Ok(Value::Bool(core.in_page(n) && core.element_rect(n).is_some()))
        }),
        M::Fn("openSelect", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            crate::picker::open(vm, n);
            Ok(Value::Undefined)
        }),
        M::Fn("chooseSoftly", 2, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let on = vm.truthy(arg(args, 1));
            if let Some(e) = core(vm).doc.element_mut(n) {
                e.state.checked = Some(on);
                e.state.soft |= rustium_dom::SOFT_CHECK;
            }
            Ok(Value::Undefined)
        }),
        M::Fn("formOwner", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let f = super::html::shown_form(core(vm), n, n);
            Ok(wrap_opt(vm, f))
        }),
        M::Fn("setFocus", 1, |vm, _, args| {
            let n = optional_node(vm, args, 0)?;
            crate::interact::set_focus(vm, n);
            Ok(Value::Undefined)
        }),
        // Focuses an element even if it does not usually take part, or nothing
        // if it cannot be.
        M::Fn("focusOn", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let core = core(vm);
            core.update();
            let able = core.in_page(n) && core.styles.get(n).is_some_and(|s| s.text.visible && !s.is_inert());
            core.no_autofocus = true;
            crate::interact::set_focus(vm, Some(n).filter(|_| able));
            Ok(Value::Undefined)
        }),
        // How often the focus has moved. With an argument, Tab starts from
        // the beginning again.
        M::Fn("focusMoves", 0, |vm, _, args| {
            let reset = vm.truthy(arg(args, 0));
            let core = core(vm);
            if reset {
                core.start_at = None;
            }
            Ok(Value::Num(core.focus_moves as f64))
        }),
        M::Fn("wantsFocus", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let core = core(vm);
            core.update();
            let shown = core.styles.get(n).is_some_and(|s| s.text.visible && s.display != rustium_css::style::Display::None);
            Ok(Value::Bool(shown && html::is_focusable(core, n)))
        }),
        // Width, height and whether an image failed.
        M::Fn("clone", 2, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let n = node::clone(vm, n, vm.truthy(arg(args, 1)), page(vm));
            Ok(wrap(vm, n))
        }),
    ];
    define(vm, o, "", NATIVES, None);
    define(vm, o, "", frames::NATIVES, None);
}

pub(super) fn install(vm: &mut Vm) {
    let global = vm.global;
    let proto = js(vm).protos[c::WINDOW as usize];
    vm.heap[global].kind = Kind::Platform(HostObject { class: c::WINDOW, id: vm.realm as u64, data: None });
    vm.force_proto(global, Some(proto));
    vm.hooks.tick = Some(patience);
    vm.sampling = std::env::var_os("RUSTIUM_SAMPLE").is_some();
    const GLOBALS: &[M] = &[
        M::Fn("setTimeout", 1, |vm, _, args| add_timer(vm, args, false)),
        M::Fn("setInterval", 1, |vm, _, args| add_timer(vm, args, true)),
        M::Fn("clearTimeout", 0, clear_timer),
        M::Fn("clearInterval", 0, clear_timer),
        M::Fn("requestAnimationFrame", 1, |vm, _, args| {
            let f = function_arg(vm, args)?;
            let t = &mut js(vm).timers;
            t.next += 1;
            let id = t.next;
            t.frames.push((id, f));
            Ok(Value::Num(id as f64))
        }),
        M::Fn("cancelAnimationFrame", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            js(vm).timers.frames.iter_mut().filter(|f| f.0 == id).for_each(|f| f.0 = 0);
            Ok(Value::Undefined)
        }),
        M::Fn("requestIdleCallback", 1, |vm, _, args| {
            let f = function_arg(vm, args)?;
            let t = &mut js(vm).timers;
            t.next += 1;
            let id = t.next;
            t.idle.push((id, f));
            Ok(Value::Num(id as f64))
        }),
        M::Fn("cancelIdleCallback", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            js(vm).timers.idle.retain(|f| f.0 != id);
            Ok(Value::Undefined)
        }),
        M::Fn("queueMicrotask", 1, |vm, _, args| {
            let f = function_arg(vm, args)?;
            vm.jobs.push_back(Job::Call(f, Vec::new()));
            Ok(Value::Undefined)
        }),
        M::Fn("getComputedStyle", 1, css::get_computed_style),
        M::Fn("getSelection", 0, range::get_selection),
        M::Fn("reportError", 1, |vm, _, args| {
            report(vm, arg(args, 0));
            Ok(Value::Undefined)
        }),
        M::GetSet(
            "event",
            |vm, _, _| Ok(match js(vm).event {
                Value::Obj(o) => Value::Obj(o),
                _ => Value::Undefined,
            }),
            |vm, _, args| {
                let key = vm.heap.key("event");
                let global = vm.global;
                vm.put(global, key, arg(args, 0), WEC);
                Ok(Value::Undefined)
            },
        ),
    ];
    define(vm, global, "Window", GLOBALS, None);
    vm.heap[global].closed |= rustium_js::heap::LOCKED;
}

pub(super) const DEFS: &[Def] = &[Def {
    class: c::WINDOW,
    ctor: None,
    members: &[M::Const("TEMPORARY", 0), M::Const("PERSISTENT", 1)],
}];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_both_ways() {
        assert_eq!(base64(b"hello"), "aGVsbG8=");
        assert_eq!(unbase64(" aGVs bG8= ").as_deref(), Some(&b"hello"[..]));
        assert_eq!(unbase64("aGVsbG8").as_deref(), Some(&b"hello"[..]));
        assert_eq!(unbase64("aGVsb"), None);
        assert_eq!(unbase64("a==="), None);
    }
}
