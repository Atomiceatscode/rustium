//! When animations of SVG run (SVG Animations and SMIL 3.0, "Timing").
//!
//! What they show is worked out in `smil_values.rs`.

use crate::core::{Core, Task};
use crate::motion::FRAME;
use crate::smil_values::Shown;
use rustium_dom::{Document, Element, Namespace, NodeId};
use std::collections::BTreeMap;
use rustium_dom::quick::{HashMap, HashSet};

/// The largest time, so that sums of times can still be told to scripts.
const LONGEST: f64 = f32::MAX as f64;

/// What makes an animation begin or end.
#[derive(Clone, Debug, PartialEq)]
enum Cause {
    Offset(f64),
    /// An event at an element, by default the one that is animated.
    Event { base: Option<String>, kind: String, offset: f64 },
    /// Another animation begins or ends.
    Sync { base: String, end: bool, offset: f64 },
    /// Another animation repeats for a number of times.
    Repeat { base: Option<String>, count: u64, offset: f64 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Attribute,
    /// Events and scripts.
    Loose,
    /// An interval of another animation, for the cause with this number.
    Interval { of: NodeId, serial: u32, cause: usize },
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Instance {
    at: f64,
    from: Source,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Restart {
    Always,
    WhenNotActive,
    Never,
}

pub(crate) struct Anim {
    /// The outermost `<svg>`, whose clock it goes by.
    root: NodeId,
    begin: Vec<Cause>,
    end: Vec<Cause>,
    begins: Vec<Instance>,
    ends: Vec<Instance>,
    has_end: bool,
    /// Without it, the simple duration is indefinite.
    pub duration: Option<f64>,
    shortest: f64,
    longest: f64,
    count: Option<f64>,
    total: Option<f64>,
    restart: Restart,
    pub freeze: bool,
    /// The interval that is running or that comes next.
    current: Option<(f64, f64)>,
    serial: u32,
    active: bool,
    /// The interval that ended last.
    last: Option<(f64, f64)>,
    iteration: u64,
    /// The place in the document.
    pub order: usize,
}

struct Clock {
    /// When it was zero, in milliseconds of the page.
    zero: f64,
    paused: Option<f64>,
    /// A time asked for before it runs.
    wanted: Option<f64>,
}

#[derive(Default)]
pub(crate) struct Smil {
    pub anims: BTreeMap<NodeId, Anim>,
    clocks: HashMap<NodeId, Clock>,
    /// The page has loaded, so that time goes by.
    started: bool,
    /// Animations have come or gone, or changed what they wait for.
    changed: bool,
    /// Something is to be worked out though no time has passed.
    pub stale: bool,
    /// The types of events that animations wait for.
    hears: HashSet<String>,
    /// Who waits for the animation with an id.
    waiting: HashMap<String, Vec<NodeId>>,
    /// Events are not told while the clock is set.
    quiet: bool,
    /// The clocks are set to where they begin.
    starts: bool,
    pub shown: Shown,
}

pub(crate) fn is_animation(e: &Element) -> bool {
    e.ns == Namespace::Svg && matches!(e.name.as_str(), "animate" | "set" | "animateTransform" | "animateMotion")
}

/// A clock value, in seconds.
fn clock(s: &str) -> Option<f64> {
    let fraction = |s: &str, max: f64| {
        let (whole, part) = s.split_once('.').unwrap_or((s, "0"));
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        (whole.len() == 2 && digits(whole) && digits(part)).then(|| s.parse::<f64>().ok()).flatten().filter(|&v| v < max)
    };
    let parts: Vec<&str> = s.split(':').collect();
    match parts[..] {
        [h, m, s] => {
            let hours = Some(h).filter(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_digit()))?.parse::<f64>().ok()?;
            let minutes = fraction(m, 60.0).filter(|_| !m.contains('.'))?;
            Some(hours * 3600.0 + minutes * 60.0 + fraction(s, 60.0)?)
        }
        [m, s] => Some(fraction(m, 60.0).filter(|_| !m.contains('.'))? * 60.0 + fraction(s, 60.0)?),
        _ => {
            let at = s.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(s.len());
            let k = match &s[at..] {
                "" | "s" => 1.0,
                "ms" => 0.001,
                "min" => 60.0,
                "h" => 3600.0,
                _ => return None,
            };
            let n = &s[..at];
            let good = n.starts_with(|c: char| c.is_ascii_digit()) && !n.ends_with('.');
            Some((n.parse::<f64>().ok().filter(|_| good)? * k).min(LONGEST))
        }
    }
}
/// A clock value with an optional sign.
fn signed(s: &str) -> Option<f64> {
    let s = s.trim();
    match s.strip_prefix(['+', '-']) {
        Some(rest) => Some(clock(rest.trim_start())? * if s.starts_with('-') { -1.0 } else { 1.0 }),
        None => clock(s),
    }
}
fn duration(e: &Element, name: &str) -> Option<f64> {
    clock(e.attr(name)?.trim()).filter(|&v| v > 0.0)
}

fn cause(s: &str) -> Option<Cause> {
    let s = s.trim();
    if s.is_empty() || s == "indefinite" || s.starts_with("wallclock(") {
        return None;
    }
    if let Some(t) = signed(s) {
        return Some(Cause::Offset(t));
    }
    if s.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-')) {
        return None;
    }
    let mut offset = 0.0;
    let mut name = s;
    let is_escaped = |at: usize| s[..at].bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1;
    for (at, _) in s.rmatch_indices(['+', '-']) {
        if let Some(t) = signed(&s[at..]).filter(|_| !is_escaped(at)) {
            offset = t;
            name = s[..at].trim_end();
            break;
        }
    }
    let dot = name.match_indices('.').map(|m| m.0).find(|&at| !is_escaped(at));
    let plain = |s: &str| {
        let mut out = String::new();
        let mut it = s.chars();
        while let Some(c) = it.next() {
            out.extend(if c == '\\' { it.next() } else { Some(c) });
        }
        out
    };
    let base = dot.map(|at| plain(&name[..at]));
    let kind = plain(&name[dot.map_or(0, |at| at + 1)..]);
    if base.is_none() && kind.to_ascii_lowercase().starts_with("accesskey(") {
        return None;
    }
    let count = kind.strip_prefix("repeat(").and_then(|r| r.strip_suffix(')')).map(|n| n.trim().parse::<u64>());
    Some(match (base, kind.as_str(), count) {
        (base, _, Some(n)) => Cause::Repeat { base, count: n.ok()?, offset },
        (Some(base), "begin" | "end", _) => Cause::Sync { base, end: kind == "end", offset },
        (_, "", _) => return None,
        (base, ..) => Cause::Event { base, kind, offset },
    })
}
fn causes(s: Option<&str>) -> Vec<Cause> {
    s.map(|s| s.split(';').filter_map(cause).collect()).unwrap_or_default()
}
/// The times that need nothing to happen first.
fn fixed(l: &[Cause]) -> impl Iterator<Item = Instance> + '_ {
    l.iter().filter_map(|c| match c {
        Cause::Offset(t) => Some(Instance { at: *t, from: Source::Attribute }),
        _ => None,
    })
}

impl Anim {
    fn new(root: NodeId, e: &Element) -> Anim {
        let mut a = Anim {
            root,
            begin: Vec::new(),
            end: Vec::new(),
            begins: Vec::new(),
            ends: Vec::new(),
            has_end: false,
            duration: None,
            shortest: 0.0,
            longest: f64::INFINITY,
            count: None,
            total: None,
            restart: Restart::Always,
            freeze: false,
            current: None,
            serial: 0,
            active: false,
            last: None,
            iteration: 0,
            order: 0,
        };
        a.read(e);
        a
    }

    /// Takes the attributes in.
    fn read(&mut self, e: &Element) {
        self.begin = causes(Some(e.attr("begin").unwrap_or("0")));
        self.end = causes(e.attr("end"));
        self.has_end = e.attr("end").is_some_and(|v| !v.trim().is_empty());
        for (list, by) in [(&mut self.begins, &self.begin), (&mut self.ends, &self.end)] {
            list.retain(|i| i.from == Source::Loose);
            list.extend(fixed(by));
        }
        self.duration = duration(e, "dur");
        self.shortest = duration(e, "min").unwrap_or(0.0);
        self.longest = duration(e, "max").unwrap_or(f64::INFINITY);
        if self.shortest > self.longest {
            (self.shortest, self.longest) = (0.0, f64::INFINITY);
        }
        self.count = match e.attr("repeatCount").map(str::trim) {
            Some("indefinite") => Some(f64::INFINITY),
            v => v.and_then(|v| v.parse::<f64>().ok()).filter(|v| *v > 0.0 && v.is_finite()),
        };
        self.total = match e.attr("repeatDur").map(str::trim) {
            Some("indefinite") => Some(f64::INFINITY),
            _ => duration(e, "repeatDur"),
        };
        self.restart = match e.attr("restart").map(str::trim) {
            Some("never") => Restart::Never,
            Some("whenNotActive") => Restart::WhenNotActive,
            _ => Restart::Always,
        };
        self.freeze = e.attr("fill").map(str::trim) == Some("freeze");
    }

    /// The end of an interval that begins at a time, if it can have one.
    fn end_of(&self, b: f64) -> Option<f64> {
        let mut active = match (self.duration, self.count, self.total) {
            (Some(d), None, None) => d,
            (d, count, total) => {
                let d = d.unwrap_or(f64::INFINITY);
                let whole = count.map_or(f64::INFINITY, |c| d * c);
                whole.min(total.unwrap_or(f64::INFINITY))
            }
        };
        if self.has_end {
            // An interval without length can only come once.
            let used = self.last == Some((b, b));
            let next = self.ends.iter().map(|i| i.at).filter(|&t| t > b || t == b && !used).reduce(f64::min);
            let waits = self.end.iter().any(|c| matches!(c, Cause::Event { .. } | Cause::Repeat { .. }));
            match next {
                Some(t) => active = active.min(t - b),
                None if waits || self.ends.is_empty() => {}
                None => return None,
            }
        }
        let active = active.max(self.shortest).min(self.longest);
        Some(if active.is_infinite() { active } else { (b + active).min(LONGEST) })
    }

    /// The interval after the last one, or the first.
    fn next(&self) -> Option<(f64, f64)> {
        if self.last.is_some() && self.restart == Restart::Never {
            return None;
        }
        let mut from = self.last.map_or(f64::NEG_INFINITY, |l| l.1);
        let mut beyond = self.last.is_some_and(|l| l.0 == l.1);
        loop {
            let begins = self.begins.iter().map(|i| i.at);
            let b = begins.filter(|&t| if beyond { t > from } else { t >= from }).reduce(f64::min)?;
            let e = self.end_of(b)?;
            // What was over before the document began does not count.
            if self.last.is_none() && !(e > 0.0 || b == 0.0 && e == 0.0) {
                beyond = e <= b;
                from = e.max(b);
                continue;
            }
            return Some((b, e));
        }
    }

    /// When it begins or ends next.
    fn due(&self) -> Option<f64> {
        let (b, e) = self.current?;
        if !self.active {
            return Some(b);
        }
        let again = self.begins.iter().map(|i| i.at).filter(|&t| t > b && t < e && self.restart == Restart::Always);
        Some(again.fold(e, f64::min))
    }

    /// The interval that has an effect at a time, and how far it has got in it.
    pub fn effect(&self, now: f64) -> Option<(f64, f64)> {
        match self.current.filter(|_| self.active) {
            Some((b, _)) => Some((b, (now - b).max(0.0))),
            None => self.last.filter(|_| self.freeze).map(|(b, e)| (b, e - b)),
        }
    }
    /// How often the simple duration has gone by, and how much of the next.
    pub fn progress(&self, active: f64) -> (u64, f64) {
        let Some(d) = self.duration else { return (0, 0.0) };
        let times = active / d;
        let whole = times.round();
        // At the end, it stays at the end of the last repetition.
        if !self.active && whole >= 1.0 && (times - whole).abs() < 1e-9 * whole.max(1.0) {
            return (whole as u64 - 1, 1.0);
        }
        (times as u64, times.fract())
    }
    /// Whether something changes while it runs.
    fn is_moving(&self) -> bool {
        self.active && self.duration.is_some()
    }
}

impl Clock {
    fn new(now: f64) -> Clock {
        Clock { zero: now, paused: None, wanted: None }
    }
    fn time(&self, started: bool, now: f64) -> f64 {
        match self.paused {
            Some(t) => t,
            None if started => ((now - self.zero) / 1000.0).max(0.0),
            None => self.wanted.unwrap_or(0.0),
        }
    }
}

/// The outermost `<svg>` around an element.
fn outermost(doc: &Document, n: NodeId) -> Option<NodeId> {
    let around = std::iter::successors(Some(n), |&n| doc.composed_parent(n));
    around.filter(|&n| doc.element(n).is_some_and(|e| e.ns == Namespace::Svg && e.name == "svg")).last()
}

/// The element that an animation changes.
pub(crate) fn target(doc: &Document, n: NodeId) -> Option<NodeId> {
    let t = match rustium_css::href(doc.element(n)?) {
        Some(h) => {
            let id = h.strip_prefix('#')?;
            let root = doc.root(n);
            doc.descendants(root).find(|&n| doc.attr(n, "id") == Some(id))?
        }
        None => doc.parent(n)?,
    };
    doc.element(t).filter(|e| e.ns == Namespace::Svg).map(|_| t)
}

impl Core {
    fn smil_now(&self) -> f64 {
        // Scripts see the time of the frame, if that was not long ago.
        self.motion.now.max(self.js.timers.now() - 2.0 * FRAME)
    }
    fn smil_time(&self, root: NodeId) -> f64 {
        self.smil.clocks.get(&root).map_or(0.0, |c| c.time(self.smil.started, self.smil_now()))
    }
    /// The time of the clock that an animation goes by.
    pub(crate) fn time_of(&self, a: &Anim) -> f64 {
        self.smil_time(a.root)
    }

    /// An animation has become part of the page.
    pub(crate) fn animation_arrived(&mut self, n: NodeId) {
        let Some(root) = outermost(&self.doc, n) else { return };
        let Some(e) = self.doc.element(n) else { return };
        let speaks = |n: NodeId| self.doc.element(n).is_none_or(rustium_paint::svg_suits);
        if !std::iter::successors(Some(n), |&n| self.doc.parent(n)).all(speaks) {
            return;
        }
        let a = Anim::new(root, e);
        let now = self.smil_now();
        self.smil.clocks.entry(root).or_insert_with(|| Clock::new(now));
        self.smil.anims.insert(n, a);
        self.smil.changed = true;
        self.smil.stale = true;
    }
    pub(crate) fn animation_departed(&mut self, n: NodeId) {
        if self.smil.anims.contains_key(&n) {
            self.withdraw(n, false);
            self.smil.anims.remove(&n);
            self.smil.changed = true;
            self.smil.stale = true;
        }
    }
    /// An attribute of an animation has changed.
    pub(crate) fn animation_changed(&mut self, n: NodeId, name: &str) {
        self.smil.stale = true;
        match name {
            "begin" | "end" | "dur" | "min" | "max" | "repeatCount" | "repeatDur" | "restart" | "fill" => {
                let Some(e) = self.doc.element(n) else { return };
                let Some(a) = self.smil.anims.get_mut(&n) else { return };
                a.read(e);
                self.smil.changed = true;
                self.look_around(n);
                self.reschedule(n);
            }
            "id" | "href" | "systemLanguage" | "requiredExtensions" => {
                self.animation_departed(n);
                self.animation_arrived(n);
            }
            _ => {}
        }
    }

    /// Notes who waits for what, after changes.
    fn index_animations(&mut self) {
        if !std::mem::take(&mut self.smil.changed) {
            return;
        }
        let all: Vec<NodeId> = self.everything_in(self.doc.page);
        for (i, n) in all.into_iter().enumerate() {
            if let Some(a) = self.smil.anims.get_mut(&n) {
                a.order = i;
            }
        }
        let s = &mut self.smil;
        (s.hears, s.waiting) = Default::default();
        for (&n, a) in &s.anims {
            for c in a.begin.iter().chain(&a.end) {
                match c {
                    Cause::Event { kind, .. } => {
                        s.hears.insert(kind.clone());
                    }
                    Cause::Sync { base, .. } => s.waiting.entry(base.clone()).or_default().push(n),
                    Cause::Repeat { base: Some(b), .. } => s.waiting.entry(b.clone()).or_default().push(n),
                    _ => {}
                }
            }
        }
        // Those that are new have to know of each other.
        let new: Vec<NodeId> = self.smil.anims.iter().filter(|(_, a)| a.serial == 0).map(|(&n, _)| n).collect();
        for &n in &new {
            self.look_around(n);
            if let Some(a) = self.smil.anims.get_mut(&n) {
                a.serial = 1;
                a.current = a.next();
            }
        }
        for n in new {
            self.publish(n, 0);
        }
    }

    /// Takes the times from animations that already have an interval.
    fn look_around(&mut self, n: NodeId) {
        let Some(a) = self.smil.anims.get(&n) else { return };
        let mut found = [Vec::new(), Vec::new()];
        for (out, list) in found.iter_mut().zip([&a.begin, &a.end]) {
            for (i, c) in list.iter().enumerate() {
                let Cause::Sync { base, end, offset } = c else { continue };
                let Some((&x, b)) = self.smil.anims.iter().find(|(&x, _)| self.doc.attr(x, "id") == Some(base)) else { continue };
                let intervals = [b.last.map(|l| (l, b.serial.saturating_sub(1))), b.current.map(|c| (c, b.serial))];
                for ((from, to), serial) in intervals.into_iter().flatten() {
                    let at = if *end { to } else { from };
                    if at.is_finite() {
                        out.push(Instance { at: (at + offset).min(LONGEST), from: Source::Interval { of: x, serial, cause: i } });
                    }
                }
            }
        }
        let a = self.smil.anims.get_mut(&n).expect("it was there");
        for (list, new) in [&mut a.begins, &mut a.ends].into_iter().zip(found) {
            list.retain(|i| !matches!(i.from, Source::Interval { .. }));
            list.extend(new);
        }
    }

    /// Tells animations that wait for this one when it begins and ends.
    fn publish(&mut self, n: NodeId, depth: u32) {
        let Some(a) = self.smil.anims.get(&n) else { return };
        let Some(interval) = a.current else { return self.withdraw(n, true) };
        self.publish_as(n, interval, a.serial, depth);
    }
    fn publish_as(&mut self, n: NodeId, (b, e): (f64, f64), serial: u32, depth: u32) {
        if depth > 50 {
            return;
        }
        let Some(id) = self.doc.attr(n, "id") else { return };
        let Some(l) = self.smil.waiting.get(id).cloned() else { return };
        let id = id.to_string();
        for d in l {
            let Some(a) = self.smil.anims.get_mut(&d) else { continue };
            let mut changed = false;
            for (list, times) in [(&a.begin, &mut a.begins), (&a.end, &mut a.ends)] {
                for (cause, c) in list.iter().enumerate() {
                    let Cause::Sync { base, end, offset } = c else { continue };
                    if *base != id {
                        continue;
                    }
                    let from = Source::Interval { of: n, serial, cause };
                    let at = Some(if *end { e } else { b }).filter(|t| t.is_finite()).map(|t| (t + offset).min(LONGEST));
                    let old = times.iter().position(|i| i.from == from);
                    if old.map(|i| times[i].at) == at {
                        continue;
                    }
                    changed = true;
                    old.map(|i| times.remove(i));
                    times.extend(at.map(|at| Instance { at, from }));
                }
            }
            if changed {
                self.reschedule_at(d, depth + 1);
            }
        }
    }
    /// An interval will not come, or none that this animation has had.
    fn withdraw(&mut self, n: NodeId, latest: bool) {
        let Some(serial) = self.smil.anims.get(&n).map(|a| a.serial) else { return };
        let mut changed = Vec::new();
        for (&d, a) in self.smil.anims.iter_mut().filter(|d| *d.0 != n) {
            let before = a.begins.len() + a.ends.len();
            let gone = |i: &Instance| matches!(i.from, Source::Interval { of, serial: s, .. } if of == n && (s == serial || !latest));
            a.begins.retain(|i| !gone(i));
            a.ends.retain(|i| !gone(i));
            if a.begins.len() + a.ends.len() != before {
                changed.push(d);
            }
        }
        changed.into_iter().for_each(|d| self.reschedule(d));
    }

    /// Works the interval out again after the times have changed.
    fn reschedule(&mut self, n: NodeId) {
        self.reschedule_at(n, 0);
    }
    fn reschedule_at(&mut self, n: NodeId, depth: u32) {
        let Some(a) = self.smil.anims.get_mut(&n) else { return };
        let new = match a.current.filter(|_| a.active) {
            Some((b, _)) => Some((b, a.end_of(b).unwrap_or(b))),
            None => a.next(),
        };
        if new != a.current {
            a.current = new;
            self.publish(n, depth);
        }
    }

    fn animation_event(&mut self, n: NodeId, kind: &'static str) {
        if !self.smil.quiet && self.scripting {
            self.tasks.push_back(Task::Event { target: Some(n), kind, bubbles: false });
        }
    }

    /// Begins and ends what is due at the time of each clock.
    fn run_animations(&mut self, only: Option<NodeId>) {
        self.index_animations();
        for _ in 0..5000 {
            let next = self.smil.anims.iter().filter(|(_, a)| only.is_none_or(|r| r == a.root)).filter_map(|(&n, a)| Some((a.due()?, a, n)));
            let next = next.filter(|(t, a, _)| *t <= self.time_of(a)).min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.order.cmp(&b.1.order)));
            let Some((t, _, n)) = next.map(|(t, a, n)| (t, a.root, n)) else {
                if self.repeat_animations(only) {
                    continue;
                }
                return;
            };
            let a = self.smil.anims.get_mut(&n).expect("it was found");
            let Some((b, _)) = a.current else { continue };
            self.smil.stale = true;
            if !a.active {
                a.active = true;
                a.iteration = 0;
                self.animation_event(n, "beginEvent");
                continue;
            }
            // Repetitions before the end count.
            self.count_repetitions(n, t);
            let a = self.smil.anims.get_mut(&n).expect("it was found");
            a.active = false;
            a.last = Some((b, t));
            let serial = a.serial;
            a.serial += 1;
            a.current = a.next();
            self.animation_event(n, "endEvent");
            self.publish_as(n, (b, t), serial, 0);
            self.publish(n, 0);
        }
    }
    fn repeat_animations(&mut self, only: Option<NodeId>) -> bool {
        let l: Vec<(NodeId, f64)> = self.smil.anims.iter().filter(|(_, a)| a.is_moving() && only.is_none_or(|r| r == a.root)).map(|(&n, a)| (n, self.time_of(a))).collect();
        l.into_iter().fold(false, |any, (n, t)| self.count_repetitions(n, t) || any)
    }
    /// Notes how often an animation has repeated. Returns whether someone may
    /// have waited for that.
    fn count_repetitions(&mut self, n: NodeId, now: f64) -> bool {
        let Some(a) = self.smil.anims.get_mut(&n) else { return false };
        let (Some((b, e)), Some(d)) = (a.current, a.duration) else { return false };
        let mut i = ((now - b) / d + 1e-9) as u64;
        if e.is_finite() && b + i as f64 * d >= e - 1e-9 * d {
            i = (((e - b) / d - 1e-9).ceil() as u64).saturating_sub(1);
        }
        let old = std::mem::replace(&mut a.iteration, i);
        if i <= old {
            return false;
        }
        let serial = a.serial;
        self.animation_event(n, "repeatEvent");
        let id = self.doc.attr(n, "id").unwrap_or("").to_string();
        let mut told = false;
        for d_ in self.smil.waiting.get(&id).cloned().unwrap_or_default() {
            let Some(x) = self.smil.anims.get_mut(&d_) else { continue };
            for (list, times) in [(&x.begin, &mut x.begins), (&x.end, &mut x.ends)] {
                for (cause, c) in list.iter().enumerate() {
                    let Cause::Repeat { base: Some(base), count, offset } = c else { continue };
                    if *base == id && *count > old && *count <= i {
                        times.push(Instance { at: b + *count as f64 * d + offset, from: Source::Interval { of: n, serial, cause: cause + 1000 } });
                        told = true;
                    }
                }
            }
            self.reschedule(d_);
        }
        told
    }

    /// Moves animations of SVG on for a new frame.
    pub(crate) fn step_animations(&mut self, now: f64) {
        if self.smil.anims.is_empty() && !self.smil.stale {
            return;
        }
        if !self.smil.started {
            if self.scripting && !self.js.scripts.load_over {
                return;
            }
            self.start_animations(now);
        }
        self.run_animations(None);
        if std::mem::take(&mut self.smil.stale) || self.smil.anims.values().any(Anim::is_moving) {
            self.show_animations();
        }
    }

    /// Time begins to go by.
    fn start_animations(&mut self, now: f64) {
        self.smil.started = true;
        let mut wanted = Vec::new();
        for (&n, c) in &mut self.smil.clocks {
            c.zero = now;
            wanted.extend(c.wanted.take().map(|t| (n, t)));
        }
        for (n, t) in wanted {
            self.smil.starts = true;
            self.set_clock_of(n, t);
            self.smil.starts = false;
        }
    }

    /// When animations of SVG need another frame.
    pub(crate) fn animations_wake(&self) -> Option<f64> {
        let s = &self.smil;
        if !s.started && !(self.js.scripts.load_over || !self.scripting) {
            return None;
        }
        let soon = self.motion.now + FRAME;
        if s.stale || !s.started && !s.anims.is_empty() {
            return Some(soon);
        }
        let clock = |a: &Anim| s.clocks.get(&a.root).filter(|c| c.paused.is_none());
        s.anims.values().filter_map(|a| {
            let c = clock(a)?;
            if a.is_moving() {
                return Some(soon);
            }
            a.due().filter(|t| t.is_finite()).map(|t| (c.zero + t * 1000.0).max(soon))
        }).reduce(f64::min)
    }

    // ---- what scripts can do ------------------------------------------

    fn set_clock_of(&mut self, root: NodeId, t: f64) {
        self.index_animations();
        let now = self.smil_now();
        let before = self.smil_time(root);
        let was: Vec<(NodeId, bool, Option<f64>)> = self.smil.anims.iter().filter(|(_, a)| a.root == root)
            .map(|(&n, a)| (n, a.active, a.current.map(|c| c.0))).collect();
        let Some(c) = self.smil.clocks.get_mut(&root) else { return };
        let runs = self.smil.starts && c.paused.is_none();
        match &mut c.paused {
            Some(p) => *p = t,
            None => c.zero = now - t * 1000.0,
        }
        self.smil.quiet = true;
        if t < before {
            let mut again = Vec::new();
            for (n, ..) in &was {
                let a = &self.smil.anims[n];
                if a.active && a.current.is_some_and(|c| c.0 <= t) || !a.active && a.last.is_none() {
                    continue;
                }
                let first = a.current.filter(|_| a.active).or(a.last);
                again.push((*n, first.is_none_or(|f| f.0 > t)));
            }
            for &(n, _) in &again {
                self.withdraw(n, false);
            }
            for &(n, clears) in &again {
                let a = self.smil.anims.get_mut(&n).expect("it was found");
                if clears {
                    a.begins.retain(|i| i.from != Source::Loose);
                    a.ends.retain(|i| i.from != Source::Loose);
                }
                (a.active, a.last, a.iteration) = (false, None, 0);
                a.serial += 1;
                a.current = a.next();
            }
            for (n, _) in again {
                self.publish(n, 0);
            }
        }
        self.run_animations(Some(root));
        self.smil.quiet = false;
        for (n, active, began) in was {
            let Some(a) = self.smil.anims.get(&n) else { continue };
            let other = a.current.map(|c| c.0) != began;
            let (is_active, repeats) = (a.active, a.iteration > 0);
            if active && (!is_active || other) {
                self.animation_event(n, "endEvent");
            }
            if is_active && (!active || other) {
                self.animation_event(n, "beginEvent");
                // Repetitions count if time goes on from there.
                if repeats && runs {
                    self.animation_event(n, "repeatEvent");
                }
            }
        }
        self.show_animations();
    }

    /// The clock of an `<svg>`: `time`, `pause`, `resume`, `paused` or `seek`.
    pub(crate) fn animation_clock(&mut self, n: NodeId, what: &str, t: f64) -> f64 {
        let root = outermost(&self.doc, n).unwrap_or(n);
        let now = self.smil_now();
        if !self.smil.started && self.js.scripts.load_over {
            self.start_animations(now);
        }
        let started = self.smil.started;
        let c = self.smil.clocks.entry(root).or_insert_with(|| Clock::new(now));
        match what {
            "pause" if c.paused.is_none() => c.paused = Some(c.time(started, now)),
            "resume" => {
                if let Some(t) = c.paused.take() {
                    c.zero = now - t * 1000.0;
                    c.wanted = Some(t).filter(|_| !started);
                }
            }
            "paused" => return c.paused.is_some() as u8 as f64,
            "seek" => {
                let t = t.max(0.0);
                if started {
                    self.set_clock_of(root, t);
                } else {
                    c.wanted = Some(t);
                    if c.paused.is_some() {
                        c.paused = Some(0.0);
                    }
                }
            }
            _ => {}
        }
        let c = &self.smil.clocks[&root];
        c.wanted.filter(|_| !started).unwrap_or_else(|| c.time(started, now))
    }

    /// Begins or ends an animation at a time from now.
    pub(crate) fn order_animation(&mut self, n: NodeId, end: bool, offset: f64) {
        if !self.smil.anims.contains_key(&n) {
            return;
        }
        self.index_animations();
        let now = self.time_of(&self.smil.anims[&n]);
        let a = self.smil.anims.get_mut(&n).expect("it is there");
        let i = Instance { at: now + offset, from: Source::Loose };
        if end {
            if !a.active {
                return;
            }
            a.has_end = true;
            a.ends.push(i);
        } else {
            if a.active && (a.restart != Restart::Always) {
                return;
            }
            a.begins.push(i);
        }
        self.reschedule(n);
        self.smil.stale = true;
    }
    /// When the interval begins that is running or comes next.
    pub(crate) fn animation_start(&mut self, n: NodeId) -> Option<f64> {
        self.index_animations();
        self.smil.anims.get(&n)?.current.map(|c| c.0)
    }

    /// Whether animations wait for events of a type.
    pub(crate) fn animations_hear(&mut self, kind: &str) -> bool {
        if self.smil.anims.is_empty() {
            return false;
        }
        self.index_animations();
        self.smil.hears.contains(kind)
    }
    /// An event has been dispatched, and has come to these nodes.
    pub(crate) fn animations_heard(&mut self, kind: &str, at: &[NodeId]) {
        let mut found = Vec::new();
        for (&n, a) in &self.smil.anims {
            for (list, end) in [(&a.end, true), (&a.begin, false)] {
                if end != a.active && (end || a.restart != Restart::Always) {
                    continue;
                }
                for c in list {
                    let Cause::Event { base, kind: k, offset } = c else { continue };
                    if k != kind {
                        continue;
                    }
                    let hit = match base {
                        Some(b) => at.iter().any(|&x| self.doc.attr(x, "id") == Some(b)),
                        None => target(&self.doc, n).is_some_and(|t| at.contains(&t)),
                    };
                    if hit {
                        found.push((n, end, self.time_of(a) + offset));
                    }
                }
            }
        }
        for (n, end, t) in found {
            let a = self.smil.anims.get_mut(&n).expect("it was found");
            if end { &mut a.ends } else { &mut a.begins }.push(Instance { at: t, from: Source::Loose });
            self.reschedule(n);
            self.smil.stale = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_times() {
        assert_eq!(clock("00:30:01"), Some(1801.0));
        assert_eq!(clock("00:01.50"), Some(1.5));
        assert_eq!(clock("5:30"), None);
        assert_eq!(clock("1.5h"), Some(5400.0));
        assert_eq!(clock("20ms"), Some(0.02));
        assert_eq!(cause("a-b.end - 2s"), Some(Cause::Sync { base: "a-b".into(), end: true, offset: -2.0 }));
        assert_eq!(cause("my\\.anim.begin"), Some(Cause::Sync { base: "my.anim".into(), end: false, offset: 0.0 }));
        assert_eq!(cause("click"), Some(Cause::Event { base: None, kind: "click".into(), offset: 0.0 }));
        assert_eq!(cause("x.repeat(2)+1s"), Some(Cause::Repeat { base: Some("x".into()), count: 2, offset: 1.0 }));
        assert_eq!(cause("accessKey(a)"), None);
    }
}
