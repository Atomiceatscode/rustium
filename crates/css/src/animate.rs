//! Animations: easing functions (CSS Easing 2), the timing model (Web
//! Animations 1) and interpolation of computed values (CSS Values 4).

use crate::substitute::{marked, taint_of};
use crate::cssom::{self, num};
use crate::parser::Declaration;
use crate::properties::{assign, longhands_of, same, NAMES};
use crate::selector::split_commas;
use crate::style::*;
use crate::timeline::{Action, Edge, TimelineRef};
use crate::tokenizer::Token;
use crate::values::{Color, Cursor as Cur, Lp, Size, Units};
use std::rc::Rc;

// ---- easing -----------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Easing {
    /// Points of input and output progress.
    Linear(Rc<[(f64, f64)]>),
    Bezier([f64; 4]),
    Steps(i32, Jump),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Jump {
    Start,
    End,
    None,
    Both,
}

const EASE: [f64; 4] = [0.25, 0.1, 0.25, 1.0];
const NAMED: [(&str, [f64; 4]); 4] = [
    ("ease", EASE),
    ("ease-in", [0.42, 0.0, 1.0, 1.0]),
    ("ease-out", [0.0, 0.0, 0.58, 1.0]),
    ("ease-in-out", [0.42, 0.0, 0.58, 1.0]),
];

impl Easing {
    pub fn linear() -> Easing {
        Easing::Linear(Rc::new([(0.0, 0.0), (1.0, 1.0)]))
    }
    pub fn ease() -> Easing {
        Easing::Bezier(EASE)
    }

    pub fn parse(t: &[Token]) -> Option<Easing> {
        let mut c = Cur::new(t, Units::default());
        if let Some(Token::Ident(_)) = c.peek() {
            let k = c.ident()?;
            let e = match k.as_str() {
                "linear" => Easing::linear(),
                "step-start" => Easing::Steps(1, Jump::Start),
                "step-end" => Easing::Steps(1, Jump::End),
                k => Easing::Bezier(NAMED.iter().find(|n| n.0 == k)?.1),
            };
            return c.done().then_some(e);
        }
        let Some(Token::Function(f)) = c.peek() else { return None };
        let f = f.to_ascii_lowercase();
        let inner = c.enter()?;
        if !c.done() {
            return None;
        }
        let parts = split_commas(inner.t);
        let one = |t: &[Token]| {
            let mut c = Cur::new(t, Units::default());
            c.number().filter(|_| c.done()).map(|v| v as f64)
        };
        match f.as_str() {
            "cubic-bezier" => {
                let v: Vec<f64> = parts.iter().map(|p| one(p)).collect::<Option<_>>()?;
                let v: [f64; 4] = v.try_into().ok()?;
                ((0.0..=1.0).contains(&v[0]) && (0.0..=1.0).contains(&v[2])).then_some(Easing::Bezier(v))
            }
            "steps" => {
                let mut count = Cur::new(parts.first()?, Units::default());
                let n = count.integer().filter(|_| count.done())? as f64;
                let jump = match parts.get(1) {
                    None => Jump::End,
                    Some(p) => {
                        let mut c = Cur::new(p, Units::default());
                        let k = c.ident()?;
                        if !c.done() {
                            return None;
                        }
                        match k.as_str() {
                            "jump-start" | "start" => Jump::Start,
                            "jump-end" | "end" => Jump::End,
                            "jump-none" => Jump::None,
                            "jump-both" => Jump::Both,
                            _ => return None,
                        }
                    }
                };
                let least = if jump == Jump::None { 2.0 } else { 1.0 };
                (parts.len() < 3 && n >= least).then_some(Easing::Steps(n as i32, jump))
            }
            "linear" if parts.len() < 2 => None,
            "linear" => {
                let mut points: Vec<(Option<f64>, f64)> = Vec::new();
                for p in parts {
                    let mut c = Cur::new(p, Units::default());
                    let (mut out, mut at, mut after) = (None, Vec::new(), false);
                    while !c.done() {
                        // The places stand next to each other.
                        let room = at.is_empty() || out.is_none() || !after;
                        if let Some(Token::Percentage(v)) = c.peek() {
                            c.bump();
                            c.eat(&Token::Whitespace);
                            at.push(*v as f64 / 100.0);
                        } else if let Some(v) = c.clone().number().filter(|_| out.is_none()) {
                            c.number()?;
                            after = !at.is_empty();
                            out = Some(if v.is_nan() { 0.0 } else { v as f64 });
                            continue;
                        } else {
                            let v = c.lp().filter(|l| l.has_pct() && l.resolve(0.0) == 0.0)?;
                            at.push(v.resolve(1.0) as f64);
                        }
                        if !room {
                            return None;
                        }
                    }
                    let out = out?;
                    if at.len() > 2 {
                        return None;
                    }
                    points.push((at.first().copied(), out));
                    points.extend(at.get(1).map(|&a| (Some(a), out)));
                }
                if points.is_empty() {
                    return None;
                }
                let last = points.len() - 1;
                points[0].0.get_or_insert(0.0);
                if last > 0 {
                    points[last].0.get_or_insert(1.0);
                }
                let mut most = f64::NEG_INFINITY;
                for p in &mut points {
                    if let Some(a) = &mut p.0 {
                        most = most.max(*a);
                        *a = most;
                    }
                }
                // Points without a place are spread evenly between the others.
                let mut i = 0;
                while i < points.len() {
                    if points[i].0.is_some() {
                        i += 1;
                        continue;
                    }
                    let end = (i..points.len()).find(|&k| points[k].0.is_some())?;
                    let (a, b) = (points[i - 1].0?, points[end].0?);
                    for k in i..end {
                        points[k].0 = Some(a + (b - a) * (k + 1 - i) as f64 / (end + 1 - i) as f64);
                    }
                    i = end;
                }
                Some(Easing::Linear(points.into_iter().map(|(a, b)| (a.unwrap_or(0.0), b)).collect()))
            }
            _ => None,
        }
    }

    /// The output for a progress. `before` is the flag of step functions that
    /// decides on which side of a jump a value lies.
    pub fn at(&self, t: f64, before: bool) -> f64 {
        match self {
            Easing::Linear(p) => {
                if p.len() == 1 {
                    return p[0].1;
                }
                let mut i = p.iter().rposition(|q| q.0 <= t).unwrap_or(0);
                if i == p.len() - 1 {
                    // On or past the last point.
                    if p[i].0 == t {
                        return p[i].1;
                    }
                    i = p.len() - 2;
                }
                let (a, b) = (p[i], p[i + 1]);
                if a.0 == b.0 {
                    return if t < a.0 { a.1 } else { b.1 };
                }
                a.1 + (t - a.0) / (b.0 - a.0) * (b.1 - a.1)
            }
            &Easing::Bezier([x1, y1, x2, y2]) => {
                let slope = |a: (f64, f64), b: (f64, f64)| if b.0 == a.0 { 0.0 } else { (b.1 - a.1) / (b.0 - a.0) };
                if t <= 0.0 {
                    let k = if x1 > 0.0 {
                        y1 / x1
                    } else if y1 == 0.0 && x2 > 0.0 {
                        y2 / x2
                    } else if y1 == 0.0 && y2 == 0.0 {
                        1.0
                    } else {
                        0.0
                    };
                    return t * k;
                }
                if t >= 1.0 {
                    let k = if x2 < 1.0 {
                        slope((x2, y2), (1.0, 1.0))
                    } else if y2 == 1.0 && x1 < 1.0 {
                        slope((x1, y1), (1.0, 1.0))
                    } else if y2 == 1.0 && y1 == 1.0 {
                        1.0
                    } else {
                        0.0
                    };
                    return 1.0 + (t - 1.0) * k;
                }
                let curve = |a: f64, b: f64, s: f64| {
                    let r = 1.0 - s;
                    3.0 * r * r * s * a + 3.0 * r * s * s * b + s * s * s
                };
                let (mut lo, mut hi, mut s) = (0.0, 1.0, t);
                for _ in 0..60 {
                    let x = curve(x1, x2, s);
                    if (x - t).abs() < 1e-13 {
                        break;
                    }
                    if x < t {
                        lo = s;
                    } else {
                        hi = s;
                    }
                    let r = 1.0 - s;
                    let d = 3.0 * r * r * x1 + 6.0 * r * s * (x2 - x1) + 3.0 * s * s * (1.0 - x2);
                    let next = s - (x - t) / d;
                    s = if d.abs() > 1e-6 && next > lo && next < hi { next } else { (lo + hi) / 2.0 };
                }
                curve(y1, y2, s)
            }
            &Easing::Steps(n, jump) => {
                let v = t * n as f64;
                let mut step = v.floor();
                if matches!(jump, Jump::Start | Jump::Both) {
                    step += 1.0;
                }
                if before && v.fract() == 0.0 {
                    step -= 1.0;
                }
                if t >= 0.0 && step < 0.0 {
                    step = 0.0;
                }
                let jumps = match jump {
                    Jump::Start | Jump::End => n,
                    Jump::None => n - 1,
                    Jump::Both => n + 1,
                } as f64;
                if t <= 1.0 && step > jumps {
                    step = jumps;
                }
                step / jumps
            }
        }
    }
}

fn long(v: f64) -> String {
    num(v as f32)
}

impl Easing {
    /// The canonical text of what was written, if that is not the same.
    pub(crate) fn specified(t: &[Token]) -> Option<String> {
        let t = crate::parser::trim(t);
        match t.first()? {
            Token::Function(f) if &**f == "linear" => match Easing::parse(t)? {
                Easing::Linear(p) => Some(points_text(&p)),
                _ => None,
            },
            Token::Function(f) if f.eq_ignore_ascii_case("steps") => {
                let whole = t.iter().any(|t| t.is_ident("jump-start"));
                Easing::parse(t).map(|e| if whole { e.to_string().replace(", start)", ", jump-start)") } else { e.to_string() })
            }
            Token::Function(f) if f.eq_ignore_ascii_case("cubic-bezier") && !t[1..].iter().any(|t| matches!(t, Token::Function(_))) => match Easing::parse(t)? {
                Easing::Bezier(b) => Some(format!("cubic-bezier({})", b.map(long).join(", "))),
                _ => None,
            },
            _ => None,
        }
    }
}
fn points_text(p: &[(f64, f64)]) -> String {
    let l: Vec<String> = p.iter().map(|(a, b)| format!("{} {}%", long(*b), long(a * 100.0))).collect();
    format!("linear({})", l.join(", "))
}

impl std::fmt::Display for Easing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Easing::Linear(p) if p[..] == [(0.0, 0.0), (1.0, 1.0)] => f.write_str("linear"),
            Easing::Linear(p) => f.write_str(&points_text(p)),
            Easing::Bezier(b) => match NAMED.iter().find(|n| n.1 == *b) {
                Some(n) => f.write_str(n.0),
                None => write!(f, "cubic-bezier({})", b.map(long).join(", ")),
            },
            Easing::Steps(n, j) => match j {
                Jump::Start => write!(f, "steps({n}, start)"),
                Jump::End => write!(f, "steps({n})"),
                Jump::None => write!(f, "steps({n}, jump-none)"),
                Jump::Both => write!(f, "steps({n}, jump-both)"),
            },
        }
    }
}

// ---- timing -----------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Direction {
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fill {
    None,
    Forwards,
    Backwards,
    Both,
}
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub enum Phase {
    Idle,
    Before,
    Active,
    After,
}

/// When an effect happens, in milliseconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Timing {
    pub delay: f64,
    pub end_delay: f64,
    pub iteration_start: f64,
    pub iterations: f64,
    pub duration: f64,
    pub direction: Direction,
    pub fill: Fill,
    pub easing: Easing,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            delay: 0.0,
            end_delay: 0.0,
            iteration_start: 0.0,
            iterations: 1.0,
            duration: 0.0,
            direction: Direction::Normal,
            fill: Fill::None,
            easing: Easing::linear(),
        }
    }
}

/// Where an effect is at some time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    pub phase: Phase,
    /// After the easing of the effect.
    pub progress: Option<f64>,
    pub iteration: f64,
}

impl Timing {
    pub fn active(&self) -> f64 {
        if self.duration == 0.0 || self.iterations == 0.0 { 0.0 } else { self.duration * self.iterations }
    }
    pub fn end(&self) -> f64 {
        (self.delay + self.active() + self.end_delay).max(0.0)
    }

    /// `limit` says that the timeline cannot go any further, so that the
    /// effect does not end just there.
    pub fn at(&self, local: Option<f64>, rate: f64, limit: bool) -> Moment {
        const IDLE: Moment = Moment { phase: Phase::Idle, progress: None, iteration: 0.0 };
        let Some(local) = local else { return IDLE };
        let (active, end) = (self.active(), self.end());
        let before = self.delay.min(end).max(0.0);
        let after = (self.delay + active).min(end).max(0.0);
        let phase = if local < before || (rate < 0.0 && local == before && !limit) {
            Phase::Before
        } else if local > after || (rate >= 0.0 && local == after && !limit) {
            Phase::After
        } else {
            Phase::Active
        };
        let time = match phase {
            Phase::Before if matches!(self.fill, Fill::Backwards | Fill::Both) => (local - self.delay).max(0.0),
            Phase::Active => local - self.delay,
            Phase::After if matches!(self.fill, Fill::Forwards | Fill::Both) => (local - self.delay).min(active).max(0.0),
            _ => return Moment { phase, ..IDLE },
        };
        let overall = self.iteration_start
            + if self.duration == 0.0 {
                if phase == Phase::Before { 0.0 } else { self.iterations }
            } else if time == active {
                self.iterations
            } else {
                time / self.duration
            };
        let mut simple = if overall.is_infinite() { self.iteration_start } else { overall }.rem_euclid(1.0);
        if simple == 0.0 && phase >= Phase::Active && time == active && self.iterations != 0.0 {
            simple = 1.0;
        }
        let iteration = if phase == Phase::After && self.iterations.is_infinite() {
            f64::INFINITY
        } else if simple == 1.0 {
            overall.floor() - 1.0
        } else {
            overall.floor()
        };
        let odd = iteration.is_finite() && iteration.rem_euclid(2.0) == 1.0;
        let forwards = match self.direction {
            Direction::Normal => true,
            Direction::Reverse => false,
            Direction::Alternate => !odd,
            Direction::AlternateReverse => odd,
        };
        let directed = if forwards { simple } else { 1.0 - simple };
        let flag = if forwards { phase == Phase::Before } else { phase == Phase::After };
        Moment { phase, progress: Some(self.easing.at(directed, flag)), iteration }
    }
}

// ---- what styles ask for ----------------------------------------------

/// One entry of the `animation-*` lists.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimationSpec {
    pub name: Rc<str>,
    pub timing: Timing,
    /// Of the keyframes, unless they have their own.
    pub easing: Easing,
    pub paused: bool,
    pub composite: Composite,
    /// It lasts as long as its timeline.
    pub auto: bool,
    pub timeline: TimelineRef,
    /// The part of the timeline that it is for.
    pub range: [Option<Edge>; 2],
    /// The trigger that plays it, and what it does when it is activated and
    /// deactivated.
    pub trigger: Option<(Rc<str>, [Action; 2])>,
}

/// One entry of the `transition-*` lists.
#[derive(Clone, Debug, PartialEq)]
pub struct TransitionSpec {
    pub property: Rc<str>,
    pub delay: f64,
    pub duration: f64,
    pub easing: Easing,
    pub discrete: bool,
}

fn time(t: &[Token]) -> Option<f64> {
    match t {
        [Token::Dimension(v, u)] if u.eq_ignore_ascii_case("s") => Some((*v as f64 * 1e6).round() / 1e3),
        [Token::Dimension(v, u)] if u.eq_ignore_ascii_case("ms") => Some((*v as f64 * 1e3).round() / 1e3),
        _ => None,
    }
}
fn keyword(t: &[Token]) -> &str {
    match t {
        [Token::Ident(k)] => k,
        _ => "",
    }
}

/// Reads the value of a list at some index, over and over again.
fn nth<T>(s: &ComputedStyle, name: &str, i: usize, initial: T, f: impl Fn(&[Token]) -> Option<T>) -> T {
    let Some(v) = s.raw(name) else { return initial };
    let l = split_commas(v);
    f(crate::parser::trim(l[i % l.len()])).unwrap_or(initial)
}

/// The animations of an element. They have the time that `animation-duration`
/// says, or none for `auto`.
pub fn animations(s: &ComputedStyle) -> Vec<AnimationSpec> {
    let Some(names) = s.raw("animation-name") else { return Vec::new() };
    split_commas(names)
        .into_iter()
        .enumerate()
        .filter_map(|(i, n)| {
            let name = match crate::parser::trim(n) {
                [Token::Ident(n)] if !n.eq_ignore_ascii_case("none") => n.clone(),
                [Token::String(n)] => n.clone(),
                _ => return None,
            };
            let timing = Timing {
                delay: nth(s, "animation-delay", i, 0.0, time),
                duration: nth(s, "animation-duration", i, 0.0, time).max(0.0),
                iterations: nth(s, "animation-iteration-count", i, 1.0, |t| match t {
                    [Token::Number(n)] => Some(*n as f64),
                    t => (keyword(t).eq_ignore_ascii_case("infinite")).then_some(f64::INFINITY),
                })
                .max(0.0),
                direction: nth(s, "animation-direction", i, Direction::Normal, |t| {
                    Some(match keyword(t).to_ascii_lowercase().as_str() {
                        "reverse" => Direction::Reverse,
                        "alternate" => Direction::Alternate,
                        "alternate-reverse" => Direction::AlternateReverse,
                        _ => return None,
                    })
                }),
                fill: nth(s, "animation-fill-mode", i, Fill::None, |t| {
                    Some(match keyword(t).to_ascii_lowercase().as_str() {
                        "forwards" => Fill::Forwards,
                        "backwards" => Fill::Backwards,
                        "both" => Fill::Both,
                        _ => return None,
                    })
                }),
                ..Timing::default()
            };
            Some(AnimationSpec {
                name,
                timing,
                auto: nth(s, "animation-duration", i, true, |t| Some(keyword(t).eq_ignore_ascii_case("auto"))),
                timeline: nth(s, "animation-timeline", i, TimelineRef::Auto, TimelineRef::parse),
                range: ["animation-range-start", "animation-range-end"].map(|n| nth(s, n, i, None, Edge::parse)),
                trigger: nth(s, "animation-trigger", i, None, |t| Some(Action::pair(t))),
                easing: nth(s, "animation-timing-function", i, Easing::ease(), Easing::parse),
                paused: nth(s, "animation-play-state", i, false, |t| Some(keyword(t).eq_ignore_ascii_case("paused"))),
                composite: nth(s, "animation-composition", i, Composite::Replace, |t| Composite::parse(keyword(t))),
            })
        })
        .collect()
}

pub fn has_transitions(s: &ComputedStyle) -> bool {
    s.raw("transition-duration").is_some() || s.raw("transition-delay").is_some()
}

/// The transitions of an element that take any time.
pub fn transitions(s: &ComputedStyle) -> Vec<TransitionSpec> {
    if !has_transitions(s) {
        // Those that have begun go on.
        let names = s.raw("transition-property");
        let ends = names.is_some_and(|v| !v.iter().any(|t| t.is_ident("all")));
        return if ends { Vec::new() } else { vec![TransitionSpec { property: "all".into(), delay: 0.0, duration: 0.0, easing: Easing::ease(), discrete: true }] };
    }
    let one = |i: usize, property: Rc<str>| TransitionSpec {
        property,
        delay: nth(s, "transition-delay", i, 0.0, time),
        duration: nth(s, "transition-duration", i, 0.0, time).max(0.0),
        easing: nth(s, "transition-timing-function", i, Easing::ease(), Easing::parse),
        discrete: nth(s, "transition-behavior", i, false, |t| Some(keyword(t).eq_ignore_ascii_case("allow-discrete"))),
    };
    match s.raw("transition-property") {
        None => vec![one(0, "all".into())],
        Some(v) => split_commas(v)
            .into_iter()
            .enumerate()
            .filter_map(|(i, p)| match crate::parser::trim(p) {
                [Token::Ident(p)] if !p.eq_ignore_ascii_case("none") => {
                    let name = if p.starts_with("--") { p.clone() } else { p.to_ascii_lowercase().into() };
                    Some(one(i, name))
                }
                _ => None,
            })
            .collect(),
    }
}

/// The properties that a name in `transition-property` or a keyframe stands
/// for, as far as they are kept apart.
pub fn targets(name: &str, s: &ComputedStyle) -> Vec<Rc<str>> {
    fn add(name: &str, s: &ComputedStyle, out: &mut Vec<Rc<str>>) {
        if name.starts_with("--") {
            out.push(name.into());
            return;
        }
        let name = cssom::physical(cssom::canonical(name), s.text.course());
        if name == "all" {
            out.extend(NAMES.iter().filter(|n| **n != "background-position").map(|&n| Rc::from(n)));
            out.extend(["background-position-x", "background-position-y"].map(Rc::from));
            let options = ["font-width", "font-kerning", "font-variant-caps", "font-feature-settings", "font-variation-settings"];
            out.extend(options.map(Rc::from));
            out.push("font-palette".into());
            let raw = s.raw.iter().chain(s.text.raw.iter()).map(|r| r.0).filter(|r| *r != "font-palette");
            out.extend(raw.filter(|r| !is_unanimated(r)).map(Rc::from));
        } else if name == "background-position" {
            out.extend(["background-position-x", "background-position-y"].map(Rc::from));
        } else if let Some(l) = longhands_of(&name) {
            l.iter().for_each(|l| add(l, s, out));
        } else if NAMES.contains(&name.as_str()) || name.starts_with("font-") && !matches!(&*name, "font-synthesis" | "font-variant") {
            out.push(name.into());
        } else if let Some(i) = cssom::info(&name) {
            if i.longhands.len() > 1 {
                i.longhands.iter().for_each(|l| add(l, s, out));
            } else if !is_unanimated(&name) {
                out.push(name.into());
            }
        }
    }
    let mut out = Vec::new();
    add(name, s, &mut out);
    out
}

/// The properties without a field that a style has a value for.
pub fn kept(s: &ComputedStyle) -> impl Iterator<Item = Rc<str>> + '_ {
    s.raw.iter().chain(s.text.raw.iter()).map(|r| r.0).filter(|r| !is_unanimated(r)).map(Rc::from)
}
fn is_unanimated(name: &str) -> bool {
    name.starts_with("animation") || name.starts_with("transition")
}

// ---- keyframes --------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Composite {
    Replace,
    Add,
    Accumulate,
}
impl Composite {
    pub fn parse(k: &str) -> Option<Composite> {
        Some(match k.to_ascii_lowercase().as_str() {
            "replace" => Composite::Replace,
            "add" => Composite::Add,
            "accumulate" => Composite::Accumulate,
            _ => return None,
        })
    }
    pub fn keyword(self) -> &'static str {
        match self {
            Composite::Replace => "replace",
            Composite::Add => "add",
            Composite::Accumulate => "accumulate",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Keyframe {
    /// As given, and as worked out.
    pub offset: Option<f64>,
    /// A place on the timeline. `at` is infinite as long as it is not known.
    pub edge: Option<Edge>,
    pub at: f64,
    pub easing: Easing,
    pub composite: Option<Composite>,
    pub declarations: Rc<[Declaration]>,
}

impl Keyframe {
    /// The offset of a frame that a rule leaves out.
    pub const IMPLIED: f64 = -1.0;
    pub fn is_implied(&self) -> bool {
        self.offset == Some(Self::IMPLIED)
    }
}

/// The values that an effect goes through.
#[derive(Clone, Debug)]
pub enum Frames {
    Keys(Rc<[Keyframe]>),
    /// A transition of one property.
    Between { property: Rc<str>, from: Rc<ComputedStyle>, to: Rc<ComputedStyle> },
}

/// An effect at some progress.
#[derive(Clone)]
pub struct Layer {
    pub frames: Frames,
    pub composite: Composite,
    pub progress: f64,
    /// `Before` for the before flag of keyframes' easing functions.
    pub before: bool,
}

/// Applies declarations to a style.
pub type Apply<'a> = &'a dyn Fn(&mut ComputedStyle, &[&Declaration]);

/// Works out a style again with other values of custom properties.
pub type Again<'a> = &'a dyn Fn(&[Declaration]) -> ComputedStyle;

/// Puts effects on top of a style, the first at the bottom.
pub fn apply_layers(s: &mut ComputedStyle, layers: &[Layer], skip: &dyn Fn(&str) -> bool, apply: Apply, again: Again) {
    let custom = |n: &str| n.starts_with("--");
    let mut names: Vec<Rc<str>> = Vec::new();
    for l in layers {
        match &l.frames {
            Frames::Between { property, .. } => names.extend(custom(property).then(|| property.clone())),
            Frames::Keys(k) => names.extend(k.iter().flat_map(|k| k.declarations.iter()).filter(|d| custom(&d.name)).map(|d| d.name.clone())),
        }
    }
    let mut more: Vec<Declaration> = Vec::new();
    if !names.is_empty() {
        // The other properties can depend on them.
        let before = s.text.vars.clone();
        put_layers(s, layers, skip, apply, true);
        names.sort();
        names.dedup();
        let tainted = |n: &str| s.text.vars.get(&taint_of(n)).is_some();
        let changed = names.into_iter().filter(|n| before.get(n) != s.text.vars.get(n) || tainted(n));
        let new: Vec<Declaration> = changed
            .map(|name| {
                let value = match s.text.vars.get(&name) {
                    // What comes from an attribute is not for addresses.
                    Some(v) if tainted(&name) => marked(v.to_vec()).into(),
                    Some(v) => v.clone(),
                    None => [Token::Ident("initial".into())].into(),
                };
                Declaration { name, value, important: false }
            })
            .collect();
        if !new.is_empty() {
            let kept = s.raw(crate::effects::STACKED).map(|v| v.to_vec().into());
            *s = again(&new);
            s.set_raw(crate::effects::STACKED, kept);
        }
        more = new;
    }
    // So can they on the size of the font.
    let sizes = |l: &Layer| match &l.frames {
        Frames::Between { property, .. } => &**property == "font-size",
        Frames::Keys(k) => k.iter().flat_map(|k| k.declarations.iter()).any(|d| matches!(&*d.name, "font-size" | "font")),
    };
    if !skip("font-size") && layers.iter().any(sizes) {
        let mut t = s.clone();
        put_layers(&mut t, layers, skip, apply, false);
        if t.text.font_size != s.text.font_size {
            more.push(Declaration { name: "font-size".into(), value: [Token::Dimension(t.text.font_size, "px".into())].into(), important: false });
            let kept = s.raw(crate::effects::STACKED).map(|v| v.to_vec().into());
            *s = again(&more);
            s.set_raw(crate::effects::STACKED, kept);
            // The size is there by now.
            return put_layers(s, layers, &|n| n == "font-size" || skip(n), apply, false);
        }
    }
    put_layers(s, layers, skip, apply, false);
}

/// The value on the way between two that cannot be mixed. What is shown at one end is shown all the way.
fn nearer<'a>(a: &'a ComputedStyle, b: &'a ComputedStyle, name: &str, p: f64) -> &'a ComputedStyle {
    use crate::style::Display;
    if p > 0.0 && p < 1.0 {
        let hidden = |s: &ComputedStyle| match name {
            "display" => s.display == Display::None,
            "content-visibility" => s.raw("content-visibility").is_some_and(|t| t.iter().any(|t| t.is_ident("hidden"))),
            _ => false,
        };
        match (hidden(a), hidden(b)) {
            (true, false) => return b,
            (false, true) => return a,
            _ => {}
        }
    }
    if p < 0.5 { a } else { b }
}

fn put_layers(s: &mut ComputedStyle, layers: &[Layer], skip: &dyn Fn(&str) -> bool, apply: Apply, custom: bool) {
    for layer in layers {
        let p = layer.progress;
        let keys = match &layer.frames {
            Frames::Between { property, from, to } => {
                if property.starts_with("--") != custom {
                    continue;
                }
                if !interpolate(s, property, from, to, p as f32) {
                    let end = nearer(from, to, property, p);
                    assign(s, end, property);
                }
                continue;
            }
            Frames::Keys(k) => k,
        };
        let base = s.clone();
        let styles: Vec<ComputedStyle> = keys
            .iter()
            .map(|k| {
                let mut f = base.clone();
                let d: Vec<&Declaration> = k.declarations.iter().filter(|d| !is_fixed(&d.name)).filter(|d| {
                    // Lengths in custom properties can depend on the font.
                    d.name.starts_with("--") == custom || custom && matches!(&*d.name, "font" | "font-size" | "font-family" | "line-height")
                }).collect();
                apply(&mut f, &d);
                f
            })
            .collect();
        let sets: Vec<Vec<Rc<str>>> =
            keys.iter().map(|k| k.declarations.iter().flat_map(|d| targets(&d.name, &base)).collect()).collect();
        let mut names: Vec<&Rc<str>> = Vec::new();
        for n in sets.iter().flatten() {
            if !names.contains(&n) {
                names.push(n);
            }
        }
        for name in names {
            if skip(name) || is_fixed(name) || name.starts_with("--") != custom {
                continue;
            }
            // Position, frame and style; none for the implied first and last.
            let mut own: Vec<(f64, Option<usize>)> =
                (0..keys.len()).filter(|&i| sets[i].contains(name) && keys[i].at.is_finite()).map(|i| (keys[i].at, Some(i))).collect();
            // Places on the timeline can be before the start and after the end.
            own.sort_by(|a, b| a.0.total_cmp(&b.0));
            for end in [0.0, 1.0] {
                if !own.iter().any(|f| if end == 0.0 { f.0 <= end } else { f.0 >= end }) {
                    let at = own.partition_point(|f| f.0 < end);
                    own.insert(at, (end, None));
                }
            }
            let value = |k: &(f64, Option<usize>)| {
                let Some(i) = k.1 else { return base.clone() };
                match keys[i].composite.unwrap_or(layer.composite) {
                    Composite::Replace => styles[i].clone(),
                    c => {
                        let mut v = styles[i].clone();
                        add(&mut v, name, &base, &styles[i], c == Composite::Accumulate);
                        v
                    }
                }
            };
            let firsts = own.iter().filter(|k| k.0 == 0.0).count();
            let lasts = own.iter().filter(|k| k.0 == 1.0).count();
            if p < 0.0 && firsts > 1 && own[0].0 == 0.0 {
                assign(s, &value(&own[0]), name);
                continue;
            }
            let top = own[own.len() - 1].0;
            if p >= 1.0 && lasts > 1 && top == 1.0 {
                assign(s, &value(&own[own.len() - 1]), name);
                continue;
            }
            let i = own.iter().rposition(|k| k.0 <= p && k.0 < top).unwrap_or(if own[0].0 < 0.0 { 0 } else { firsts.max(1) - 1 }).min(own.len() - 2);
            let (a, b) = (&own[i], &own[i + 1]);
            let mut local = if b.0 == a.0 { 0.0 } else { (p - a.0) / (b.0 - a.0) };
            if let Some(i) = a.1 {
                local = keys[i].easing.at(local, layer.before);
            } else if let Some(k) = keys.first().filter(|k| k.at == a.0 && k.is_implied()) {
                local = k.easing.at(local, layer.before);
            }
            let (va, vb) = (value(a), value(b));
            let exact = matches!(&**name, "clip-path" | "shape-outside" | "offset-path" | "offset-distance" | "offset-position" | "offset-anchor" | "shape-margin"
                | "aspect-ratio" | "stroke-dasharray" | "background-position-x" | "background-position-y" | "background-size" | "box-shadow" | "filter" | "backdrop-filter" | "text-decoration-inset" | "vertical-align" | "text-shadow" | "border-image-width")
                || name.ends_with("color") || matches!(&**name, "fill" | "stroke" | "transform" | "rotate" | "scale" | "translate" | "perspective-origin");
            if local == 0.0 && !exact && !sizes_of_content(&va, &vb, name) || !interpolate(s, name, &va, &vb, local as f32) {
                assign(s, nearer(&va, &vb, name, local), name);
            }
        }
    }
}

/// Properties that animations leave alone.
pub fn is_fixed(name: &str) -> bool {
    matches!(name, "contain" | "direction" | "interpolate-size" | "text-combine-upright" | "text-orientation" | "unicode-bidi" | "will-change" | "writing-mode")
}

/// Whether one of two sizes depends on the content. That shows even where
/// the other one counts for nothing.
fn sizes_of_content(a: &ComputedStyle, b: &ComputedStyle, name: &str) -> bool {
    let of = |s: &ComputedStyle| match name {
        "width" => s.width.clone(),
        "height" => s.height.clone(),
        "min-width" => s.min_width.clone(),
        "min-height" => s.min_height.clone(),
        "max-width" => s.max_width.clone(),
        "max-height" => s.max_height.clone(),
        "flex-basis" => s.flex_basis.clone(),
        _ => Size::Lp(Lp::ZERO),
    };
    [a, b].into_iter().any(|s| !matches!(of(s), Size::Lp(_)))
}

// ---- interpolation ----------------------------------------------------

/// Values that can be combined as `self * a + other * b`.
pub(crate) trait Blend: Sized {
    fn blend(&self, o: &Self, a: f32, b: f32) -> Option<Self>;
}

impl Blend for f32 {
    fn blend(&self, o: &f32, a: f32, b: f32) -> Option<f32> {
        Some(self * a + o * b)
    }
}
impl Blend for i32 {
    fn blend(&self, o: &i32, a: f32, b: f32) -> Option<i32> {
        Some((*self as f64 * a as f64 + *o as f64 * b as f64 + 0.5001).floor() as i32)
    }
}
impl Blend for Lp {
    fn blend(&self, o: &Lp, a: f32, b: f32) -> Option<Lp> {
        Some(match self.clone().scale(a).add(o.clone().scale(b)) {
            // Lengths are whole again where only the arithmetic says otherwise.
            Lp::Linear { px, pct } if (px - px.round()).abs() < 1e-3 => {
                let whole = (pct * 1e6).round() / 1e6;
                // A percentage of nothing is still one.
                Lp::Linear { px: px.round(), pct: if whole == 0.0 && pct.to_bits() != 0 { -0.0 } else { whole } }
            }
            Lp::Linear { px, pct } if px.abs() < 1e4 => Lp::Linear { px: ((px as f64 * 1e4).round() / 1e4) as f32, pct },
            l => l,
        })
    }
}
impl Blend for Size {
    fn blend(&self, o: &Size, a: f32, b: f32) -> Option<Size> {
        match (self, o) {
            (Size::Lp(x), Size::Lp(y)) => x.blend(y, a, b).map(Size::Lp),
            (x, y) if x == y => Some(x.clone()),
            _ => None,
        }
    }
}
impl Blend for Color {
    fn blend(&self, o: &Color, a: f32, b: f32) -> Option<Color> {
        if (a + b - 1.0).abs() < 1e-4 {
            return Some(self.mix(*o, b));
        }
        // Colours are mixed premultiplied.
        let (p, q) = (self.a as f32 / 255.0 * a, o.a as f32 / 255.0 * b);
        let alpha = (p + q).clamp(0.0, 1.0);
        if alpha == 0.0 {
            return Some(Color::TRANSPARENT);
        }
        let parts = |c: &Color| c.beyond().map_or([c.r, c.g, c.b].map(|v| v as f32 / 255.0), |v| v.map(|v| v as f32));
        let (x, y) = (parts(self), parts(o));
        Some(Color::with_beyond(std::array::from_fn(|i| (x[i] * p + y[i] * q) / alpha), (alpha * 255.0).round() as u8))
    }
}
impl<A: Blend, B: Blend> Blend for (A, B) {
    fn blend(&self, o: &Self, a: f32, b: f32) -> Option<Self> {
        Some((self.0.blend(&o.0, a, b)?, self.1.blend(&o.1, a, b)?))
    }
}
impl Blend for BgSize {
    fn blend(&self, o: &Self, a: f32, b: f32) -> Option<Self> {
        match (self, o) {
            (BgSize::Explicit(x, y), BgSize::Explicit(z, w)) => {
                let least = |s: Size| if let Size::Lp(l) = s { Size::Lp(crate::effects::least(l)) } else { s };
                Some(BgSize::Explicit(least(x.blend(z, a, b)?), least(y.blend(w, a, b)?)))
            }
            (x, y) if x == y => Some(x.clone()),
            _ => None,
        }
    }
}
/// Lists of different lengths repeat until they fit.
impl<T: Blend> Blend for Rc<[T]> {
    fn blend(&self, o: &Self, a: f32, b: f32) -> Option<Self> {
        if self.is_empty() || o.is_empty() {
            return None;
        }
        let gcd = |mut a: usize, mut b: usize| {
            while b > 0 {
                (a, b) = (b, a % b);
            }
            a
        };
        let n = self.len() * o.len() / gcd(self.len(), o.len());
        (0..n.min(1000)).map(|i| self[i % self.len()].blend(&o[i % o.len()], a, b)).collect()
    }
}
impl Blend for Token {
    fn blend(&self, o: &Token, a: f32, b: f32) -> Option<Token> {
        Some(match (self, o) {
            (Token::Number(x), Token::Number(y)) => Token::Number(x * a + y * b),
            (Token::Percentage(x), Token::Percentage(y)) => Token::Percentage(x * a + y * b),
            (Token::Dimension(x, u), Token::Dimension(y, v)) if u == v => Token::Dimension(x * a + y * b, u.clone()),
            (Token::Dimension(x, u), Token::Number(0.0)) => Token::Dimension(x * a, u.clone()),
            (Token::Number(0.0), Token::Dimension(y, u)) => Token::Dimension(y * b, u.clone()),
            (x, y) if x == y => x.clone(),
            _ => return None,
        })
    }
}

fn shadows(x: &Rc<[Shadow]>, y: &Rc<[Shadow]>, now: (Color, Color), a: f32, b: f32) -> Option<Rc<[Shadow]>> {
    let nothing = |inset| Shadow { x: 0.0, y: 0.0, blur: 0.0, spread: 0.0, color: Some(Color::TRANSPARENT), inset };
    (0..x.len().max(y.len()))
        .map(|i| {
            let s = x.get(i).cloned().unwrap_or_else(|| nothing(y[i].inset));
            let t = y.get(i).cloned().unwrap_or_else(|| nothing(s.inset));
            if s.inset != t.inset {
                return None;
            }
            let color = match (s.color, t.color) {
                (None, None) => None,
                (p, q) => Some(p.unwrap_or(now.0).blend(&q.unwrap_or(now.1), a, b)?),
            };
            Some(Shadow {
                x: s.x * a + t.x * b,
                y: s.y * a + t.y * b,
                blur: (s.blur * a + t.blur * b).max(0.0),
                spread: s.spread * a + t.spread * b,
                color,
                inset: s.inset,
            })
        })
        .collect()
}

fn neutral(t: &Transform) -> Transform {
    match t {
        Transform::Translate(..) => Transform::Translate(Lp::ZERO, Lp::ZERO),
        Transform::Scale(..) => Transform::Scale(1.0, 1.0),
        Transform::Rotate(_) => Transform::Rotate(0.0),
        Transform::SkewX(_) => Transform::SkewX(0.0),
        Transform::SkewY(_) => Transform::SkewY(0.0),
        Transform::Skew(..) => Transform::Skew(0.0, 0.0),
        Transform::TranslateOn(k, _) => Transform::TranslateOn(*k, Lp::ZERO),
        Transform::ScaleOn(k, _) => Transform::ScaleOn(*k, 1.0),
        Transform::RotateOn(k, _) => Transform::RotateOn(*k, 0.0),
        Transform::Translate3(..) => Transform::Translate3(Lp::ZERO, Lp::ZERO, 0.0),
        Transform::Scale3(_) => Transform::Scale3([1.0; 3]),
        Transform::Rotate3([x, y, z, _]) => Transform::Rotate3([*x, *y, *z, 0.0]),
        Transform::Perspective(_) => Transform::Perspective(None),
        Transform::Matrix(_) | Transform::Matrix3(_) | Transform::Mix(..) | Transform::Sum(..) => Transform::Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
    }
}
/// The three-dimensional form of a function that moves or scales.
fn deepened(t: Transform) -> Transform {
    match t {
        Transform::Translate(x, y) => Transform::Translate3(x, y, 0.0),
        Transform::Scale(x, y) => Transform::Scale3([x, y, 1.0]),
        Transform::Rotate(a) => Transform::Rotate3([0.0, 0.0, 1.0, a]),
        t => t,
    }
}
/// Whether two functions that are about one axis are about the same one.
fn same_axes(a: &Transform, b: &Transform) -> bool {
    use Transform::{RotateOn, ScaleOn, TranslateOn};
    match (a, b) {
        (TranslateOn(a, _), TranslateOn(b, _)) | (ScaleOn(a, _), ScaleOn(b, _)) | (RotateOn(a, _), RotateOn(b, _)) => a == b,
        (TranslateOn(..) | ScaleOn(..) | RotateOn(..), _) | (_, TranslateOn(..) | ScaleOn(..) | RotateOn(..)) => false,
        _ => true,
    }
}
fn same_axis(a: &[f32; 4], b: &[f32; 4]) -> bool {
    let unit = |v: &[f32; 4]| {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
        [v[0] / l, v[1] / l, v[2] / l]
    };
    unit(a).iter().zip(unit(b)).all(|(x, y)| (x - y).abs() < 1e-4)
}
fn transforms(x: &Rc<[Transform]>, y: &Rc<[Transform]>, p: f32) -> Rc<[Transform]> {
    let n = x.len().max(y.len());
    let get = |l: &[Transform], o: &[Transform], i: usize| l.get(i).cloned().unwrap_or_else(|| neutral(&o[i]));
    let mut out = Vec::new();
    for i in 0..n {
        let (mut s, mut t) = (get(x, y, i), get(y, x, i));
        if !same_axes(&s, &t) {
            (s, t) = (s.plain(), t.plain());
        }
        if std::mem::discriminant(&s) != std::mem::discriminant(&t) {
            (s, t) = match (&s, &t) {
                (Transform::SkewX(a), Transform::Skew(..)) => (Transform::Skew(*a, 0.0), t),
                (Transform::Skew(..), Transform::SkewX(b)) => (s, Transform::Skew(*b, 0.0)),
                _ => (deepened(s), deepened(t)),
            };
        }
        let mix = |a: f32, b: f32| a + (b - a) * p;
        // Timing functions are given in single precision.
        let part = (p as f64 * 1e6).round() / 1e6;
        let fine = |a: f64, b: f64| a + (b - a) * part;
        let far = |a: &Lp, b: &Lp| if a.is_nothing() && b.is_nothing() { Lp::ZERO } else { a.blend(b, 1.0 - p, p).unwrap_or(Lp::ZERO) };
        out.push(match (&s, &t) {
            (Transform::TranslateOn(k, a), Transform::TranslateOn(_, b)) => Transform::TranslateOn(*k, a.blend(b, 1.0 - p, p).unwrap_or(Lp::ZERO)),
            (Transform::ScaleOn(k, a), Transform::ScaleOn(_, b)) => Transform::ScaleOn(*k, mix(*a, *b)),
            (Transform::RotateOn(k, a), Transform::RotateOn(_, b)) => Transform::RotateOn(*k, mix(*a, *b)),
            (Transform::Translate3(a, b, z), Transform::Translate3(c, d, w)) => {
                Transform::Translate3(far(a, c), far(b, d), mix(*z, *w))
            }
            (Transform::Scale3(a), Transform::Scale3(b)) => Transform::Scale3(std::array::from_fn(|i| mix(a[i], b[i]))),
            (Transform::Rotate3(a), Transform::Rotate3(b)) if same_axis(a, b) || a[3] == 0.0 || b[3] == 0.0 => {
                let [x, y, z, _] = if a[3] == 0.0 { *b } else { *a };
                let l = Some((x * x + y * y + z * z).sqrt()).filter(|l| *l > 0.0).unwrap_or(1.0);
                Transform::Rotate3([x / l, y / l, z / l, mix(a[3], b[3])])
            }
            (Transform::Perspective(a), Transform::Perspective(b)) => {
                // Halfway to infinity is twice as far.
                let v = mix(a.map_or(0.0, |v| 1.0 / v.max(1.0)), b.map_or(0.0, |v| 1.0 / v.max(1.0)));
                Transform::Perspective((v > 0.0).then(|| 1.0 / v))
            }
            (Transform::Translate(a, b), Transform::Translate(c, d)) => {
                Transform::Translate(far(a, c), far(b, d))
            }
            (Transform::Scale(a, b), Transform::Scale(c, d)) => {
                Transform::Scale(a + (c - a) * p, b + (d - b) * p)
            }
            (Transform::Rotate(a), Transform::Rotate(b)) => Transform::Rotate(a + (b - a) * p),
            (Transform::SkewX(a), Transform::SkewX(b)) => Transform::SkewX(fine(*a, *b)),
            (Transform::SkewY(a), Transform::SkewY(b)) => Transform::SkewY(fine(*a, *b)),
            (Transform::Skew(a, b), Transform::Skew(c, d)) => Transform::Skew(fine(*a, *c), fine(*b, *d)),
            _ => {
                let rest = |l: &[Transform], o: &[Transform]| (i..n).map(|i| get(l, o, i)).collect();
                out.push(Transform::Mix(rest(x, y), rest(y, x), p));
                break;
            }
        });
    }
    out.into()
}

/// Sets a property to the value between two others. Returns false if there
/// are none between them, and leaves the style alone.
pub fn interpolate(out: &mut ComputedStyle, name: &str, a: &ComputedStyle, b: &ComputedStyle, p: f32) -> bool {
    if name.starts_with("--") {
        let (Some(x), Some(y)) = (a.text.vars.get(name), b.text.vars.get(name)) else { return false };
        let Some(v) = b.text.registry.blend(name, x, y, p) else { return false };
        let taint = taint_of(name);
        let mark = a.text.vars.get(&taint).or(b.text.vars.get(&taint)).cloned();
        let vars = crate::fast::Vars::with(&out.text.vars, [(name.into(), Some(v)), (taint.into(), mark)]);
        out.text_mut().vars = vars;
        return true;
    }
    if let (Some(x), Some(y)) = (transform_of(a, name), transform_of(b, name)) {
        out.transform = transforms(x, y, p);
        return true;
    }
    let now = (a.text.color, b.text.color);
    match name {
        "box-shadow" => return shadows(&a.box_shadow, &b.box_shadow, now, 1.0 - p, p).map(|v| out.box_shadow = v).is_some(),
        "text-shadow" => {
            return shadows(&a.text.shadow, &b.text.shadow, now, 1.0 - p, p).map(|v| out.text_mut().shadow = v).is_some()
        }
        "overlay" if a.raw(name).is_some() != b.raw(name).is_some() => {
            let on = if p <= 0.0 { a.raw(name).is_some() } else if p >= 1.0 { b.raw(name).is_some() } else { true };
            out.set_raw("overlay", on.then(|| [Token::Ident("auto".into())].into()));
            return true;
        }
        "visibility" if a.text.visible != b.text.visible => {
            out.text_mut().visible = if p <= 0.0 { a.text.visible } else if p >= 1.0 { b.text.visible } else { true };
            return true;
        }
        "rotate" => {
            if a.rotate == b.rotate {
                out.rotate = a.rotate;
            } else if a.rotate.is_some() || b.rotate.is_some() {
                let idle = |o: Option<[f32; 4]>| o.map_or([0.0, 0.0, 1.0, 0.0], |[x, y, z, _]| [x, y, z, 0.0]);
                let (x, y) = (a.rotate.unwrap_or_else(|| idle(b.rotate)), b.rotate.unwrap_or_else(|| idle(a.rotate)));
                out.rotate = Some(turn_between(x, y, p));
            }
            return true;
        }
        "scale" => {
            let one = Some([1.0; 3]);
            out.scale = if a.scale == b.scale { a.scale } else { a.scale.or(one).zip(b.scale.or(one)).map(|(a, b)| std::array::from_fn(|i| a[i] + (b[i] - a[i]) * p)) };
            return true;
        }
        "translate" => {
            let zero = || (Lp::ZERO, Lp::ZERO, 0.0);
            out.translate = if a.translate == b.translate {
                a.translate.clone()
            } else {
                let (a, b) = (a.translate.clone().unwrap_or_else(zero), b.translate.clone().unwrap_or_else(zero));
                move_by(&a, &b, 1.0 - p, p)
            };
            return true;
        }
        _ => {}
    }
    blend(out, name, a, b, 1.0 - p, p)
}

fn move_by(a: &(Lp, Lp, f32), b: &(Lp, Lp, f32), x: f32, y: f32) -> Option<(Lp, Lp, f32)> {
    Some((a.0.blend(&b.0, x, y)?, a.1.blend(&b.1, x, y)?, a.2 * x + b.2 * y))
}
type Quaternion = [f32; 4];
fn quaternion([x, y, z, a]: [f32; 4]) -> Quaternion {
    let l = (x * x + y * y + z * z).sqrt();
    if l == 0.0 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let (s, c) = (a.to_radians() / 2.0).sin_cos();
    [x / l * s, y / l * s, z / l * s, c]
}
fn from_quaternion([x, y, z, w]: Quaternion) -> [f32; 4] {
    let l = (x * x + y * y + z * z).sqrt();
    if l < 1e-6 {
        return [0.0, 0.0, 1.0, 0.0];
    }
    [x / l, y / l, z / l, (2.0 * l.atan2(w)).to_degrees()]
}
/// A rotation between two others.
fn turn_between(a: [f32; 4], b: [f32; 4], p: f32) -> [f32; 4] {
    if same_axis(&a, &b) || a[3] == 0.0 || b[3] == 0.0 {
        let [x, y, z, _] = if a[3] == 0.0 && !same_axis(&a, &b) { b } else { a };
        let l = (x * x + y * y + z * z).sqrt();
        let [x, y, z] = [x, y, z].map(|v| if l > 0.0 { v / l } else { v });
        return [x, y, z, a[3] + (b[3] - a[3]) * p];
    }
    let (q, mut r) = (quaternion(a), quaternion(b));
    let mut dot: f32 = q.iter().zip(r).map(|(x, y)| x * y).sum();
    if dot < 0.0 {
        (r, dot) = (r.map(|v| -v), -dot);
    }
    if dot > 0.9999 {
        return if p < 0.5 { a } else { b };
    }
    let t = dot.acos();
    let (u, v) = (((1.0 - p) * t).sin() / t.sin(), (p * t).sin() / t.sin());
    let mut m: Quaternion = std::array::from_fn(|i| q[i] * u + r[i] * v);
    if m[3] < 0.0 && a[3].abs().max(b[3].abs()) >= 360.0 {
        m = m.map(|v| -v);
    }
    from_quaternion(m)
}

fn transform_of<'a>(s: &'a ComputedStyle, name: &str) -> Option<&'a Rc<[Transform]>> {
    (name == "transform").then_some(&s.transform)
}

/// Adds a value to the one below it.
fn add(out: &mut ComputedStyle, name: &str, under: &ComputedStyle, over: &ComputedStyle, accumulate: bool) {
    if name.starts_with("--") {
        let sum = under.text.vars.get(name).zip(over.text.vars.get(name)).and_then(|(a, b)| over.text.registry.add(name, a, b, accumulate));
        if let Some(v) = sum {
            out.text_mut().vars = crate::fast::Vars::with(&over.text.vars, [(name.into(), Some(v))]);
        }
        return;
    }
    let now = (under.text.color, over.text.color);
    match name {
        "transform" => {
            let same_kinds = || {
                // The shorter list goes on with functions that do nothing.
                let get = |l: &[Transform], o: &[Transform], i: usize| l.get(i).cloned().unwrap_or_else(|| neutral(&o[i]));
                (0..under.transform.len().max(over.transform.len())).map(|i| Some(match (&get(&under.transform, &over.transform, i).plain(), &get(&over.transform, &under.transform, i).plain()) {
                    (Transform::Translate(a, b), Transform::Translate(c, d)) => {
                        Transform::Translate(a.blend(c, 1.0, 1.0)?, b.blend(d, 1.0, 1.0)?)
                    }
                    (Transform::Scale(a, b), Transform::Scale(c, d)) => Transform::Scale(a + c - 1.0, b + d - 1.0),
                    (Transform::Rotate(a), Transform::Rotate(b)) => Transform::Rotate(a + b),
                    (Transform::SkewX(a), Transform::SkewX(b)) => Transform::SkewX(a + b),
                    (Transform::SkewY(a), Transform::SkewY(b)) => Transform::SkewY(a + b),
                    (Transform::Skew(a, b), Transform::Skew(c, d)) => Transform::Skew(a + c, b + d),
                    (Transform::Translate3(a, b, z), Transform::Translate3(c, d, w)) => {
                        Transform::Translate3(a.blend(c, 1.0, 1.0)?, b.blend(d, 1.0, 1.0)?, z + w)
                    }
                    (Transform::Scale3(a), Transform::Scale3(b)) => Transform::Scale3(std::array::from_fn(|i| a[i] + b[i] - 1.0)),
                    (Transform::Rotate3(a), Transform::Rotate3(b)) if same_axis(a, b) => Transform::Rotate3([a[0], a[1], a[2], a[3] + b[3]]),
                    _ => return None,
                })).collect::<Option<Rc<[Transform]>>>()
            };
            let sum = || {
                let some = accumulate && !under.transform.is_empty() && !over.transform.is_empty();
                some.then(|| Rc::from([Transform::Sum(under.transform.clone(), over.transform.clone())]))
            };
            out.transform = accumulate.then(same_kinds).flatten().or_else(sum).unwrap_or_else(|| {
                under.transform.iter().chain(over.transform.iter()).cloned().collect()
            });
        }
        "box-shadow" if !accumulate => out.box_shadow = under.box_shadow.iter().chain(over.box_shadow.iter()).cloned().collect(),
        "text-shadow" if !accumulate => {
            out.text_mut().shadow = under.text.shadow.iter().chain(over.text.shadow.iter()).cloned().collect()
        }
        "box-shadow" => drop(shadows(&under.box_shadow, &over.box_shadow, now, 1.0, 1.0).map(|v| out.box_shadow = v)),
        "text-shadow" => drop(shadows(&under.text.shadow, &over.text.shadow, now, 1.0, 1.0).map(|v| out.text_mut().shadow = v)),
        "rotate" => {
            if let Some(r) = over.rotate {
                let u = under.rotate.unwrap_or([r[0], r[1], r[2], 0.0]);
                out.rotate = Some(if same_axis(&u, &r) {
                    [r[0], r[1], r[2], r[3] + u[3]]
                } else {
                    let ([a, b, c, d], [x, y, z, w]) = (quaternion(u), quaternion(r));
                    from_quaternion([
                        d * x + a * w + b * z - c * y,
                        d * y - a * z + b * w + c * x,
                        d * z + a * y - b * x + c * w,
                        d * w - a * x - b * y - c * z,
                    ])
                });
            } else {
                out.rotate = under.rotate;
            }
        }
        "scale" => {
            out.scale = match (over.scale, under.scale) {
                (Some(o), Some(u)) => Some(std::array::from_fn(|i| if accumulate { o[i] + u[i] - 1.0 } else { o[i] * u[i] })),
                (o, u) => o.or(u),
            };
        }
        "translate" => {
            if let (Some(o), Some(u)) = (&over.translate, &under.translate) {
                out.translate = move_by(u, o, 1.0, 1.0);
            } else {
                out.translate = over.translate.clone().or_else(|| under.translate.clone());
            }
        }
        "visibility" if !accumulate => {}
        "stroke-dasharray" => {}
        // Lists are put together.
        "filter" | "backdrop-filter" if !accumulate => {
            let (Some(p), Some(q)) = (under.raw(name), over.raw(name)) else {
                if over.raw(name).is_none() {
                    assign(out, under, name);
                }
                return;
            };
            let none = |v: &[Token]| matches!(v, [t] if t.is_ident("none"));
            let v: Rc<[Token]> = match (none(p), none(q)) {
                (true, _) => q.clone(),
                (_, true) => p.clone(),
                _ => p.iter().cloned().chain([Token::Whitespace]).chain(q.iter().cloned()).collect(),
            };
            out.set_raw(if name == "filter" { "filter" } else { "backdrop-filter" }, Some(v));
        }
        _ => drop(blend(out, name, under, over, 1.0, 1.0)),
    }
}

fn blend(out: &mut ComputedStyle, name: &str, a: &ComputedStyle, b: &ComputedStyle, x: f32, y: f32) -> bool {
    let now = (a.text.color, b.text.color);
    macro_rules! set {
        ($($f:tt)+) => { a.$($f)+.blend(&b.$($f)+, x, y).map(|v| out.$($f)+ = v).is_some() };
    }
    // No positions at all are the initial one.
    macro_rules! places {
        ($($f:tt)+) => {{
            let whole = |v: &Rc<[(crate::Lp, crate::Lp)]>| if v.is_empty() { Rc::from([(crate::Lp::pct(0.0), crate::Lp::pct(0.0))]) } else { v.clone() };
            whole(&a.$($f)+).blend(&whole(&b.$($f)+), x, y).map(|v| out.$($f)+ = v).is_some()
        }};
    }
    macro_rules! least {
        ($min:expr, $($f:tt)+) => { a.$($f)+.blend(&b.$($f)+, x, y).map(|v| out.$($f)+ = v.max($min)).is_some() };
    }
    // Lines that are there are at least a pixel wide.
    macro_rules! line {
        ($($f:tt)+) => { a.$($f)+.blend(&b.$($f)+, x, y).map(|v| out.$($f)+ = if v > 1e-2 { v.max(1.0) } else { 0.0 }).is_some() };
    }
    macro_rules! text {
        ($f:ident) => { a.text.$f.blend(&b.text.$f, x, y).map(|v| out.text_mut().$f = v).is_some() };
    }
    macro_rules! maybe {
        ($($f:tt)+) => {
            match (a.$($f)+, b.$($f)+) {
                (None, None) => { out.$($f)+ = None; true }
                (p, q) => p.unwrap_or(now.0).blend(&q.unwrap_or(now.1), x, y).map(|v| out.$($f)+ = Some(v)).is_some(),
            }
        };
    }
    macro_rules! list {
        ($f:ident) => { crate::grid::combine(&a.$f, &b.$f, (x, y), &|p, q| p.blend(q, x, y)).map(|v| out.$f = v).is_some() };
    }
    /// Lengths that cannot be negative.
    fn positive(l: Lp) -> Lp {
        match l {
            Lp::Linear { px, pct } if pct.to_bits() == 0 => Lp::px(px.max(0.0)),
            Lp::Linear { px, pct } if px == 0.0 => Lp::pct(pct.max(0.0)),
            l => l,
        }
    }
    macro_rules! size {
        ($($f:tt)+) => {
            match a.$($f)+.blend(&b.$($f)+, x, y).or_else(|| {
                // `none` is no size.
                let none = name.starts_with("max") && (a.$($f)+ == Size::Auto || b.$($f)+ == Size::Auto);
                let words = out.raw("interpolate-size").is_some_and(|v| v.iter().any(|t| t.is_ident("allow-keywords")));
                a.$($f)+.weigh(x, &b.$($f)+, y, words).filter(|_| !none)
            }) {
                Some(Size::Lp(l)) => { out.$($f)+ = Size::Lp(positive(l)); true }
                Some(v) => { out.$($f)+ = v; true }
                None => false,
            }
        };
    }
    macro_rules! length {
        ($($f:tt)+) => { a.$($f)+.blend(&b.$($f)+, x, y).map(|v| out.$($f)+ = positive(v)).is_some() };
    }
    macro_rules! corner {
        ($i:expr) => { if y == 0.0 && x == 1.0 { out.border_radius[$i] = a.border_radius[$i].clone(); true } else { a.border_radius[$i].blend(&b.border_radius[$i], x, y).map(|v| out.border_radius[$i] = (positive(v.0), positive(v.1))).is_some() } };
    }
    match name {
        "color" => text!(color),
        "font-size" => {
            let Some(v) = a.text.font_size.blend(&b.text.font_size, x, y) else { return false };
            let t = out.text_mut();
            (t.font_size, t.size_origin) = (v.max(0.0), SizeOrigin::Absolute);
            true
        }
        "font-weight" => {
            out.text_mut().font_weight = (a.text.font_weight * x + b.text.font_weight * y).clamp(1.0, 1000.0);
            true
        }
        "font-style" => {
            let turn = |s: &ComputedStyle| match s.raw("font-style").map(|v| &v[..]) {
                None if s.text.italic => None,
                None => Some(0.0),
                Some(v) => Some(v.iter().find_map(|t| if let Token::Dimension(d, _) = t { Some(*d) } else { None }).unwrap_or(14.0)),
            };
            let Some((p, q)) = turn(a).zip(turn(b)) else { return false };
            let v = (p * x + q * y).clamp(-90.0, 90.0);
            out.text_mut().italic = v != 0.0;
            out.set_raw("font-style", (v != 0.0).then(|| crate::tokenizer::tokenize(&format!("oblique {}deg", cssom::num(v))).into()));
            true
        }
        "font-width" => {
            let v = a.text.font_options.stretch * x + b.text.font_options.stretch * y;
            let mut o = (*out.text.font_options).clone();
            o.stretch = v.max(0.0);
            out.text_mut().font_options = Rc::new(o);
            true
        }
        "line-height" => match (a.text.line_height, b.text.line_height) {
            (LineHeight::Number(p), LineHeight::Number(q)) => {
                out.text_mut().line_height = LineHeight::Number((p * x + q * y).max(0.0));
                true
            }
            (LineHeight::Px(p), LineHeight::Px(q)) => {
                out.text_mut().line_height = LineHeight::Px((p * x + q * y).max(0.0));
                true
            }
            _ => false,
        },
        "text-indent" if (a.text.text_indent.hanging, a.text.text_indent.each_line) != (b.text.text_indent.hanging, b.text.text_indent.each_line) => false,
        "text-indent" => a.text.text_indent.by.blend(&b.text.text_indent.by, x, y).map(|by| {
            out.text_mut().text_indent = crate::style::TextIndent { by, ..a.text.text_indent.clone() };
        }).is_some(),
        "letter-spacing" => text!(letter_spacing),
        "word-spacing" => text!(word_spacing),
        "tab-size" if a.text.tab_size.1 != b.text.tab_size.1 => false,
        "tab-size" => {
            out.text_mut().tab_size = ((a.text.tab_size.0 * x + b.text.tab_size.0 * y).max(0.0), a.text.tab_size.1);
            true
        }
        "border-spacing" => {
            let ((a, b), (c, d)) = (a.text.border_spacing, b.text.border_spacing);
            out.text_mut().border_spacing = ((a * x + c * y).max(0.0), (b * x + d * y).max(0.0));
            true
        }
        "stroke-width" => text!(stroke_width),
        "fill-opacity" | "stroke-opacity" => {
            let v = |p: f32, q: f32| (p * x + q * y).clamp(0.0, 1.0);
            if name == "fill-opacity" {
                out.text_mut().fill_opacity = v(a.text.fill_opacity, b.text.fill_opacity);
            } else {
                out.text_mut().stroke_opacity = v(a.text.stroke_opacity, b.text.stroke_opacity);
            }
            true
        }
        "fill" | "stroke" => {
            let of = |s: &ComputedStyle, c: Color| match if name == "fill" { &s.text.fill } else { &s.text.stroke } {
                SvgPaint::Color(v) => Some(v.unwrap_or(c)),
                _ => None,
            };
            let (Some(p), Some(q)) = (of(a, now.0), of(b, now.1)) else { return false };
            let v = SvgPaint::Color(p.blend(&q, x, y));
            if name == "fill" {
                out.text_mut().fill = v;
            } else {
                out.text_mut().stroke = v;
            }
            true
        }
        "accent-color" => match (a.text.accent_color, b.text.accent_color) {
            (Some(p), Some(q)) => {
                out.text_mut().accent_color = p.blend(&q, x, y);
                true
            }
            _ => false,
        },
        "top" => set!(inset[0]),
        "right" => set!(inset[1]),
        "bottom" => set!(inset[2]),
        "left" => set!(inset[3]),
        "margin-top" => set!(margin[0]),
        "margin-right" => set!(margin[1]),
        "margin-bottom" => set!(margin[2]),
        "margin-left" => set!(margin[3]),
        "padding-top" => length!(padding[0]),
        "padding-right" => length!(padding[1]),
        "padding-bottom" => length!(padding[2]),
        "padding-left" => length!(padding[3]),
        "border-top-width" => line!(border_width[0]),
        "border-right-width" => line!(border_width[1]),
        "border-bottom-width" => line!(border_width[2]),
        "border-left-width" => line!(border_width[3]),
        "border-top-color" => maybe!(border_color[0]),
        "border-right-color" => maybe!(border_color[1]),
        "border-bottom-color" => maybe!(border_color[2]),
        "border-left-color" => maybe!(border_color[3]),
        "border-top-left-radius" => corner!(0),
        "border-top-right-radius" => corner!(1),
        "border-bottom-right-radius" => corner!(2),
        "border-bottom-left-radius" => corner!(3),
        "outline-width" => least!(0.0, outline_width),
        "outline-color" => maybe!(outline_color),
        "outline-offset" => set!(outline_offset),
        "opacity" => {
            out.opacity = (a.opacity * x + b.opacity * y).clamp(0.0, 1.0);
            true
        }
        "width" => size!(width),
        "height" => size!(height),
        "min-width" => size!(min_width),
        "min-height" => size!(min_height),
        "max-width" => size!(max_width),
        "max-height" => size!(max_height),
        "flex-basis" => size!(flex_basis),
        "flex-grow" => least!(0.0, flex_grow),
        "flex-shrink" => least!(0.0, flex_shrink),
        "order" => set!(order),
        "grid-template-columns" => list!(grid_columns),
        "grid-template-rows" => list!(grid_rows),
        "row-gap" | "column-gap" if [&a.row_gap, &b.row_gap].iter().any(|g| g.is_normal_gap()) && name == "row-gap" || name == "column-gap" && [&a.column_gap, &b.column_gap].iter().any(|g| g.is_normal_gap()) => false,
        "row-gap" | "column-gap" => {
            let ok = if name == "row-gap" { length!(row_gap) } else { length!(column_gap) };
            let gap = if name == "row-gap" { &mut out.row_gap } else { &mut out.column_gap };
            // This zero is not `normal`.
            if gap.is_normal_gap() {
                *gap = Lp::px(-0.0);
            }
            ok
        }
        "z-index" => match (a.z_index, b.z_index) {
            (Some(p), Some(q)) => {
                out.z_index = p.blend(&q, x, y);
                true
            }
            _ => false,
        },
        "-webkit-line-clamp" => false,
        "aspect-ratio" => match (a.aspect_ratio, b.aspect_ratio) {
            // Ratios are mixed on a logarithmic scale.
            (Some(p), Some(q)) if p > 0.0 && q > 0.0 && a.aspect_auto == b.aspect_auto => {
                let r = (p.ln() * x + q.ln() * y).exp();
                let r = if (r - r.round()).abs() < 1e-5 * r { r.round() } else { r };
                out.aspect_ratio = Some(r);
                (out.aspect_auto, out.aspect_parts) = (a.aspect_auto, (r, 1.0));
                true
            }
            _ => false,
        },
        "transform-origin" => {
            out.transform_depth = a.transform_depth * x + b.transform_depth * y;
            set!(transform_origin)
        }
        "background-color" => maybe!(background_color),
        "background-position-x" | "background-position-y" => {
            let across = name.ends_with('x');
            let of = |s: &ComputedStyle| -> Rc<[Lp]> {
                let l = &s.background.position;
                if l.is_empty() { Rc::from([Lp::pct(0.0)]) } else { l.iter().map(|p| if across { p.0.clone() } else { p.1.clone() }).collect() }
            };
            let Some(l) = of(a).blend(&of(b), x, y) else { return false };
            out.background.position = crate::properties::one_axis(&out.background.position, &l, across);
            true
        }
        "background-size" => set!(background.size),
        "background-image" => {
            let (p, q) = (&a.background.image, &b.background.image);
            let plain = |l: &[Image]| !l.is_empty() && l.iter().all(|i| matches!(i, Image::Url(_)));
            if !plain(p) || !plain(q) {
                return false;
            }
            let n = if p.len() % q.len() == 0 || q.len() % p.len() == 0 { p.len().max(q.len()) } else { (p.len() * q.len()).min(64) };
            out.background.image = (0..n).map(|i| fade(&p[i % p.len()], &q[i % q.len()], y, now.0)).collect();
            true
        }
        "mask-position" => places!(mask.position),
        "mask-size" => set!(mask.size),
        "text-decoration-color" => maybe!(text_decoration_color),
        "vertical-align" => match (&a.vertical_align, &b.vertical_align) {
            (VerticalAlign::Length(_) | VerticalAlign::Baseline, VerticalAlign::Length(_) | VerticalAlign::Baseline) => {
                let of = |v: &VerticalAlign| if let VerticalAlign::Length(l) = v { l.clone() } else { crate::Lp::ZERO };
                out.vertical_align = of(&a.vertical_align).blend(&of(&b.vertical_align), x, y).map_or(VerticalAlign::Baseline, VerticalAlign::Length);
                true
            }
            _ => false,
        },
        "font-variation-settings" => {
            let (p, q) = (&a.text.font_options.variations, &b.text.font_options.variations);
            if p.is_empty() || p.len() != q.len() || p.iter().zip(q).any(|(p, q)| p.0 != q.0) {
                return false;
            }
            let variations = p.iter().zip(q).map(|(p, q)| (p.0, ((p.1 * x + q.1 * y) * 1e4).round() / 1e4)).collect();
            out.text_mut().font_options = Rc::new(crate::style::FontOptions { variations, ..(*out.text.font_options).clone() });
            true
        }
        "font-kerning" | "font-variant" | "font-variant-caps" | "font-feature-settings" => false,
        n if NAMES.contains(&n) || n.starts_with("--") => false,
        // Values that are only known as tokens.
        n => {
            let Some(i) = cssom::info(n) else { return false };
            let initial: Rc<[Token]>;
            let (p, q) = (a.raw(n), b.raw(n));
            if p.is_none() && q.is_none() {
                out.set_raw(i.name, None);
                return true;
            }
            let own_color = n.ends_with("-color") && i.initial == "rgb(0, 0, 0)" && !matches!(n, "flood-color" | "stop-color");
            initial = crate::tokenizer::tokenize(if n == "perspective-origin" { "50% 50%" } else if own_color { "currentcolor" } else { i.initial }).into();
            let (p, q) = (p.unwrap_or(&initial), q.unwrap_or(&initial));
            // Lists of dashes are repeated until they are equally long.
            let dashes = |t: &[Token], other: &[Token]| -> Option<Rc<[Token]>> {
                let of = |t: &[Token]| -> Vec<Token> { t.iter().filter(|t| !matches!(t, Token::Whitespace | Token::Comma)).cloned().collect() };
                let (a, m) = (of(t), of(other).len());
                let plain = |t: &[Token]| t.iter().all(|t| matches!(t, Token::Whitespace | Token::Comma | Token::Number(_) | Token::Dimension(..) | Token::Percentage(_)));
                if n != "stroke-dasharray" || a.is_empty() || m == 0 || !plain(t) || !plain(other) {
                    return None;
                }
                let count = (1..=m).map(|k| k * a.len()).find(|k| k % m == 0)?;
                let l: Vec<Vec<Token>> = a.into_iter().cycle().take(count).map(|t| vec![t]).collect();
                Some(l.join(&[Token::Comma, Token::Whitespace][..]).into())
            };
            let (long_p, long_q) = (dashes(p, q), dashes(q, p));
            let (p, q) = (long_p.as_ref().unwrap_or(p), long_q.as_ref().unwrap_or(q));
            if n.starts_with("corner-") {
                let of = crate::effects::corner_shape;
                let (Some(p), Some(q)) = (of(p), of(q)) else { return false };
                out.set_raw(i.name, Some(crate::effects::corner_tokens(crate::effects::blend_corners(p, q, x, y))));
                return true;
            }
            if n == "font-size-adjust" {
                let of = |t: &[Token]| match t {
                    [Token::Number(v)] => Some((None, *v)),
                    [Token::Ident(k), .., Token::Number(v)] => Some((Some(k.clone()).filter(|k| !k.eq_ignore_ascii_case("ex-height")), *v)),
                    _ => None,
                };
                let (Some(p), Some(q)) = (of(p), of(q)) else { return false };
                if p.0 != q.0 {
                    return false;
                }
                let v = Token::Number((p.1 * x + q.1 * y).max(0.0));
                let v = p.0.map_or(vec![v.clone()], |k| vec![Token::Ident(k), Token::Whitespace, v]);
                out.set_raw(i.name, Some(v.into()));
                return true;
            }
            if n == "font-palette" && (x + y - 1.0).abs() < 1e-3 && p != q && y > 0.0 && y < 1.0 {
                let text = format!("palette-mix({} {}%, {} {}%)", cssom::token_text(p), cssom::num(x * 100.0), cssom::token_text(q), cssom::num(y * 100.0));
                let v = crate::grammar::arrange(n, &crate::tokenizer::tokenize(&text)).map(|v| v.into_owned());
                out.set_raw(i.name, v.map(Into::into));
                return true;
            }
            if n.contains("-rule-") && (n.ends_with("-width") || n.ends_with("-color")) {
                let v = blend_rules(p, q, |p, q| {
                    if n.ends_with("-width") {
                        let of = |t: &[Token]| if let [Token::Dimension(v, _)] = t { Some(*v) } else { None };
                        let v = (of(p)? * x + of(q)? * y).max(0.0);
                        // Lines take whole pixels.
                        return Some(vec![Token::Dimension(if v > 0.0 { (v + 1e-3).floor().max(1.0) } else { 0.0 }, "px".into())]);
                    }
                    let of = |t: &[Token], c: Color| Cur::new(t, Units::default()).color().map(|v| v.unwrap_or(c));
                    of(p, now.0)?.blend(&of(q, now.1)?, x, y).map(|v| crate::tokenizer::tokenize(&cssom::color(v)))
                });
                return v.is_some_and(|v| {
                    out.set_raw(i.name, Some(v.into()));
                    true
                });
            }
            if n == "text-decoration-inset" && p != q {
                // The usual gap is a length when it is mixed with one.
                let of = |t: &[Token], s: &ComputedStyle| -> Option<[Lp; 2]> {
                    if matches!(t, [t] if t.is_ident("auto")) {
                        let gap = Lp::px((s.text.font_size / 20.0).clamp(1.0, 2.0));
                        return Some([gap.clone(), gap]);
                    }
                    let mut c = Cur::new(t, Units::default());
                    let first = c.lp()?;
                    let second = if c.done() { first.clone() } else { c.lp()? };
                    c.done().then_some([first, second])
                };
                let v = of(p, a).zip(of(q, b)).and_then(|(p, q)| Some([p[0].blend(&q[0], x, y)?, p[1].blend(&q[1], x, y)?]));
                return v.is_some_and(|[p, q]| {
                    let text = if p == q { cssom::lp(&p) } else { format!("{} {}", cssom::lp(&p), cssom::lp(&q)) };
                    out.set_raw(i.name, Some(crate::tokenizer::tokenize(&text).into()));
                    true
                });
            }
            if n.contains("rule-inset") && p.len() == 1 && q.len() == 1 && std::mem::discriminant(&p[0]) != std::mem::discriminant(&q[0]) || p.len() != q.len() && n.contains("rule-inset") {
                let of = |t: &[Token]| {
                    let mut c = Cur::new(t, Units::default());
                    c.lp().filter(|_| c.done())
                };
                let v = of(p).zip(of(q)).and_then(|(p, q)| p.blend(&q, x, y));
                return v.is_some_and(|v| {
                    out.set_raw(i.name, Some(crate::tokenizer::tokenize(&cssom::lp(&v)).into()));
                    true
                });
            }
            if n.ends_with("-color") {
                let of = |t: &Rc<[Token]>, c: Color| Cur::new(t, Units::default()).color().map(|v| v.unwrap_or(c));
                let v = of(p, now.0).zip(of(q, now.1)).and_then(|(p, q)| p.blend(&q, x, y));
                return v.is_some_and(|v| {
                    out.set_raw(i.name, Some(crate::tokenizer::tokenize(&cssom::color(v)).into()));
                    true
                });
            }
            if matches!(n, "filter" | "backdrop-filter" | "clip-path" | "border-shape" | "d" | "shape-outside" | "shape-margin" | "shape-image-threshold" | "border-image-slice" | "border-image-width" | "border-image-outset") || n.starts_with("offset-") {
                let mix = |c: Color, d: Color| c.blend(&d, x, y).unwrap_or(c);
                let v = crate::effects::blend(i.name, p, q, x, y, &mix);
                let some = v.is_some();
                if some {
                    // Settled again, as a list without effect is still a list.
                    out.set_raw(i.name, v);
                }
                return some;
            }
            // Whole numbers stay whole, and those of lines positive.
            if matches!(n, "orphans" | "widows" | "reading-order" | "column-count") {
                let ([Token::Number(p)], [Token::Number(q)]) = (&p[..], &q[..]) else { return false };
                let v = (p * x + q * y + 0.5001).floor();
                out.set_raw(i.name, Some([Token::Number(if n == "reading-order" { v } else { v.max(1.0) })].into()));
                return true;
            }
            if matches!(n, "border-image-source" | "list-style-image") {
                let of = |t: &[Token]| {
                    let mut c = Cur::new(t, Units::default());
                    crate::properties::told_image(&mut c).filter(|i| c.done() && matches!(i, Image::Url(_) | Image::Gradient(_)))
                };
                let (Some(from), Some(to)) = (of(p), of(q)) else { return false };
                if y > 0.0 && y < 1.0 && from != to {
                    out.set_raw(i.name, Some(crate::tokenizer::tokenize(&cssom::image(&fade(&from, &to, y, now.0), now.0)).into()));
                } else {
                    out.set_raw(i.name, Some(if y >= 1.0 { q } else { p }.clone()));
                }
                return true;
            }
            if matches!(n, "perspective" | "column-width" | "column-height") {
                let ([Token::Dimension(p, u)], [Token::Dimension(q, w)]) = (&p[..], &q[..]) else { return false };
                if u != w {
                    return false;
                }
                out.set_raw(i.name, Some([Token::Dimension((p * x + q * y).max(0.0), u.clone())].into()));
                return true;
            }
            if n == "perspective-origin" {
                let of = |t: &[Token]| {
                    let mut c = Cur::new(t, Units::default());
                    Some((c.lp()?, c.lp()?))
                };
                let v = of(p).zip(of(q)).and_then(|(p, q)| Some((p.0.blend(&q.0, x, y)?, p.1.blend(&q.1, x, y)?)));
                return v.is_some_and(|(v, w)| {
                    out.set_raw(i.name, Some(crate::tokenizer::tokenize(&format!("{} {}", cssom::lp(&v), cssom::lp(&w))).into()));
                    true
                });
            }
            if n == "overflow-clip-margin" {
                return false;
            }
            let ends = |t: &[Token]| t.iter().any(|t| matches!(t, Token::Number(_) | Token::Percentage(_) | Token::Dimension(..)));
            if p.len() != q.len() || !ends(p) || !ends(q) {
                return false;
            }
            match p.blend(q, x, y) {
                Some(v) => {
                    let least = |t: &Token| if let Token::Dimension(x, u) = t { Token::Dimension(x.max(0.0), u.clone()) } else { t.clone() };
                    let v = if n.starts_with("contain-intrinsic-") { v.iter().map(least).collect() } else { v };
                    out.set_raw(i.name, Some(v));
                    true
                }
                None => false,
            }
        }
    }
}

/// Mixes two lists of what the lines in gaps look like. Counted repetitions are written out; the parts before, inside
/// and after `repeat(auto, …)` belong together.
fn blend_rules(p: &[Token], q: &[Token], mix: impl Fn(&[Token], &[Token]) -> Option<Vec<Token>>) -> Option<Vec<Token>> {
    type Parts = (Vec<Vec<Token>>, Option<Vec<Vec<Token>>>, Vec<Vec<Token>>);
    fn parts(t: &[Token]) -> Parts {
        let mut out: Parts = Default::default();
        for t in cssom::commas(t) {
            let t = crate::parser::trim(t);
            let mut add = vec![t.to_vec()];
            if let [Token::Function(f), inner @ .., Token::CloseParen] = t {
                if f.eq_ignore_ascii_case("repeat") {
                    let l = cssom::commas(inner);
                    let own: Vec<Vec<Token>> = l[1..].iter().map(|t| crate::parser::trim(t).to_vec()).collect();
                    if let [Token::Number(n)] = crate::parser::trim(l[0]) {
                        add = own.iter().cycle().take(own.len() * (*n as usize).min(1000)).cloned().collect();
                    } else {
                        out.1 = Some(own);
                        continue;
                    }
                }
            }
            if out.1.is_some() { &mut out.2 } else { &mut out.0 }.extend(add);
        }
        out
    }
    let (a, b) = (parts(p), parts(q));
    let even = |a: &[Vec<Token>], b: &[Vec<Token>]| -> Option<Vec<Vec<Token>>> {
        let (n, m) = (a.len(), b.len());
        if n == 0 || m == 0 {
            return (n == m).then(Vec::new);
        }
        let count = (1..=m).map(|k| k * n).find(|k| k % m == 0)?;
        (0..count).map(|k| mix(&a[k % n], &b[k % m])).collect()
    };
    let comma = |l: Vec<Vec<Token>>| l.join(&[Token::Comma, Token::Whitespace][..]);
    let (auto_a, auto_b) = match (a.1, b.1) {
        (None, None) => return Some(comma(even(&a.0, &b.0)?)),
        (Some(a), Some(b)) => (a, b),
        _ => return None,
    };
    if a.0.len() != b.0.len() || a.2.len() != b.2.len() {
        return None;
    }
    let mut out = even(&a.0, &b.0)?;
    let mut auto = vec![Token::Function("repeat".into()), Token::Ident("auto".into()), Token::Comma, Token::Whitespace];
    auto.extend(comma(even(&auto_a, &auto_b)?));
    auto.push(Token::CloseParen);
    out.push(auto);
    out.extend(even(&a.2, &b.2)?);
    Some(comma(out))
}

/// Whether two styles differ in a property.
pub fn differs(a: &ComputedStyle, b: &ComputedStyle, name: &str) -> bool {
    if name.starts_with("--") {
        return a.text.vars.get(name) != b.text.vars.get(name);
    }
    !same(a, b, name)
}

/// What there is while an image becomes another.
fn fade(from: &Image, to: &Image, part: f32, current: Color) -> Image {
    if part <= 0.0 || from == to {
        from.clone()
    } else if part >= 1.0 {
        to.clone()
    } else {
        crate::properties::fade(from.clone(), to.clone(), part, true, current)
    }
}

/// Whether a change between two values can be gradual.
pub fn is_gradual(a: &ComputedStyle, b: &ComputedStyle, name: &str) -> bool {
    interpolate(&mut b.clone(), name, a, b, 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::tokenize;

    fn easing(s: &str) -> Option<Easing> {
        Easing::parse(&tokenize(s))
    }

    #[test]
    fn easings() {
        let e = easing("ease").unwrap();
        assert!((e.at(0.5, false) - 0.8024033877399112).abs() < 1e-6);
        assert_eq!((e.at(0.0, false), e.at(1.0, false)), (0.0, 1.0));
        assert_eq!(easing("steps(4, start)").unwrap().at(0.3, false), 0.5);
        assert_eq!(easing("steps(2)").unwrap().at(0.5, true), 0.0);
        assert_eq!(easing("linear(0, 1 50%, 0)").unwrap().at(0.25, false), 0.5);
        assert_eq!(easing("cubic-bezier(.1, 2, .3, 4)").unwrap().to_string(), "cubic-bezier(0.1, 2, 0.3, 4)");
        assert_eq!(easing("steps(3, end)").unwrap().to_string(), "steps(3)");
        assert!(easing("cubic-bezier(2, 0, 0, 0)").is_none());
        assert!(easing("steps(0)").is_none());
    }

    #[test]
    fn timing() {
        let t = Timing { duration: 100.0, iterations: 2.0, direction: Direction::Alternate, delay: 10.0, ..Timing::default() };
        assert_eq!(t.at(Some(5.0), 1.0, false), Moment { phase: Phase::Before, progress: None, iteration: 0.0 });
        assert_eq!(t.at(Some(35.0), 1.0, false).progress, Some(0.25));
        let m = t.at(Some(135.0), 1.0, false);
        assert_eq!((m.progress, m.iteration), (Some(0.75), 1.0));
        assert_eq!(t.at(Some(210.0), 1.0, false).phase, Phase::After);
        let t = Timing { fill: Fill::Both, ..t };
        assert_eq!(t.at(Some(500.0), 1.0, false).progress, Some(0.0));
        assert_eq!(t.at(None, 1.0, false).phase, Phase::Idle);
    }

    #[test]
    fn values() {
        let (a, mut b, mut o) = (ComputedStyle::default(), ComputedStyle::default(), ComputedStyle::default());
        b.opacity = 0.0;
        b.width = Size::Lp(Lp::px(5.0));
        b.transform = Rc::new([Transform::Rotate(90.0)]);
        assert!(interpolate(&mut o, "opacity", &a, &b, 0.25));
        assert_eq!(o.opacity, 0.75);
        assert!(!interpolate(&mut o, "width", &a, &b, 0.5));
        assert!(interpolate(&mut o, "transform", &a, &b, 0.5));
        assert_eq!(o.transform[..], [Transform::Rotate(45.0)]);
        assert!(differs(&a, &b, "opacity") && !differs(&a, &b, "height"));
    }
}
