//! What animations of SVG show (SVG Animations, "Animation elements").
//!
//! An animated attribute keeps its value, and another one is shown. Animated
//! properties become layers of the style, below animations of style sheets.

use crate::core::Core;
use crate::motion::declaration;
use crate::smil::target;
use rustium_css::animate::{Composite, Easing, Frames, Keyframe, Layer};
use rustium_css::hints;
use rustium_css::parser::Declaration;
use rustium_css::path;
use rustium_dom::{Element, NodeId};
use std::collections::BTreeMap;
use rustium_dom::quick::HashMap;
use std::rc::Rc;

/// What the last frame has shown.
#[derive(Default)]
pub(crate) struct Shown {
    attributes: BTreeMap<NodeId, Vec<(Rc<str>, String)>>,
    /// Texts that say the same as the layers.
    styles: HashMap<NodeId, String>,
}

/// The attribute that the motion along a path is kept in.
pub(crate) const MOTION: &str = " motion";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Length,
    Lengths,
    Number,
    /// One or two numbers.
    Pair,
    Numbers,
    Integer,
    IntegerPair,
    Angle,
    Box,
    Points,
    Path,
    Text,
}

/// How an attribute can be animated. `None` for those that are properties.
fn kind(e: &Element, name: &str) -> Option<Kind> {
    use Kind::*;
    let tag = e.name.as_str();
    let is_text = matches!(tag, "text" | "tspan" | "tref" | "altGlyph");
    let is_light = matches!(tag, "fePointLight" | "feSpotLight");
    Some(match name {
        "x" | "y" | "z" if is_light => Number,
        "x" | "y" | "dx" | "dy" if is_text => Lengths,
        "rotate" if is_text => Numbers,
        "x" | "y" | "width" | "height" | "cx" | "cy" | "r" | "rx" | "ry" | "x1" | "y1" | "x2" | "y2" | "fx" | "fy" | "fr" | "refX" | "refY" | "markerWidth" | "markerHeight"
        | "startOffset" | "textLength" => Length,
        "offset" | "pathLength" | "k1" | "k2" | "k3" | "k4" | "divisor" | "bias" | "surfaceScale" | "diffuseConstant" | "specularConstant" | "specularExponent" | "scale" | "dx"
        | "dy" | "azimuth" | "elevation" | "pointsAtX" | "pointsAtY" | "pointsAtZ" | "limitingConeAngle" | "slope" | "intercept" | "amplitude" | "exponent" | "seed" => Number,
        "stdDeviation" | "baseFrequency" | "kernelUnitLength" | "radius" => Pair,
        "order" => IntegerPair,
        "targetX" | "targetY" | "numOctaves" => Integer,
        "kernelMatrix" | "tableValues" => Numbers,
        "values" if tag == "feColorMatrix" => Numbers,
        "orient" => Angle,
        "viewBox" => Box,
        "points" => Points,
        "d" => Path,
        _ if is_property(name) => return None,
        _ => Text,
    })
}
fn is_property(name: &str) -> bool {
    hints::SVG_PROPERTIES.contains(&name) || rustium_css::cssom::accepts(name, &[rustium_css::tokenizer::Token::Ident("inherit".into())])
}
/// Properties that have nothing between two values.
const STEPPED: &[&str] = &[
    "display", "visibility", "overflow", "fill-rule", "clip-rule", "stroke-linecap", "stroke-linejoin", "text-anchor", "pointer-events", "cursor", "direction", "font-style",
    "font-family", "text-decoration", "mask-type", "shape-rendering", "text-rendering", "image-rendering", "color-interpolation", "color-interpolation-filters",
    "dominant-baseline", "alignment-baseline", "unicode-bidi", "writing-mode", "vector-effect", "paint-order", "marker-start", "marker-mid", "marker-end", "mask", "clip-path",
];

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Numbers(Vec<(f64, String)>),
    Path(String),
    Text(String),
}

fn number(s: &str) -> Option<(f64, &str)> {
    let b = s.as_bytes();
    let digits = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let mut i = digits(matches!(b.first(), Some(b'+' | b'-')) as usize);
    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i = digits(i + 1);
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let from = i + 1 + matches!(b.get(i + 1), Some(b'+' | b'-')) as usize;
        let end = digits(from);
        if end > from {
            i = end;
        }
    }
    Some((s[..i].parse().ok()?, &s[i..]))
}
/// Numbers with units, or nothing if there is anything else.
fn numbers(s: &str) -> Option<Vec<(f64, String)>> {
    let mut out = Vec::new();
    let mut rest = s.trim();
    while !rest.is_empty() {
        let (n, after) = number(rest)?;
        let end = after.find(|c: char| !c.is_ascii_alphabetic() && c != '%').unwrap_or(after.len());
        out.push((n, after[..end].to_ascii_lowercase()));
        let next = after[end..].trim_start();
        rest = next.strip_prefix(',').map_or(next, str::trim_start);
        if rest.is_empty() && next.starts_with(',') {
            return None;
        }
    }
    Some(out)
}

const LENGTH_UNITS: &[&str] = &["", "%", "em", "ex", "ch", "rem", "px", "cm", "mm", "in", "pt", "pc", "q", "vw", "vh", "vmin", "vmax"];

fn read(kind: Kind, s: &str) -> Option<Value> {
    let units: &[&str] = match kind {
        Kind::Text => return Some(Value::Text(s.to_string())),
        Kind::Path => {
            let p = s.trim();
            return Some(Value::Path(if path::parse(p).is_empty() { "" } else { p }.to_string()));
        }
        Kind::Angle if s.trim().starts_with("auto") => return Some(Value::Text(s.trim().to_string())),
        Kind::Angle => &["", "deg", "rad", "grad", "turn"],
        Kind::Length | Kind::Lengths => LENGTH_UNITS,
        Kind::Number => &["", "%"],
        _ => &[""],
    };
    let mut l = numbers(s)?;
    if l.iter().any(|(_, u)| !units.contains(&u.as_str())) {
        return None;
    }
    let good = match kind {
        Kind::Length | Kind::Number | Kind::Integer | Kind::Angle => l.len() == 1,
        Kind::Pair | Kind::IntegerPair => matches!(l.len(), 1 | 2),
        Kind::Box => l.len() == 4,
        Kind::Points => l.len() % 2 == 0,
        _ => true,
    };
    if kind == Kind::Number && l.iter().any(|v| v.1 == "%") {
        l.iter_mut().for_each(|v| *v = (v.0 / 100.0, String::new()));
    }
    if matches!(kind, Kind::Pair | Kind::IntegerPair) && l.len() == 1 {
        l.push(l[0].clone());
    }
    good.then_some(Value::Numbers(l))
}
fn show_number(v: f64) -> String {
    if v.abs() < 1e7 { format!("{}", v as f32) } else { format!("{}", v as f32 as f64) }
}
impl Value {
    fn show(&self, kind: Kind) -> String {
        match self {
            Value::Numbers(l) => {
                let whole = matches!(kind, Kind::Integer | Kind::IntegerPair);
                l.iter().map(|(n, u)| if whole { show_number(n.round()) } else { show_number(*n) } + u).collect::<Vec<_>>().join(" ")
            }
            Value::Path(t) | Value::Text(t) => t.clone(),
        }
    }
}

/// The attributes of an animation that say what it goes through.
struct Course<'a> {
    e: &'a Element,
    mode: Mode,
}
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Discrete,
    Linear,
    Paced,
    Spline,
}

fn floats(s: &str) -> Option<Vec<f64>> {
    let s = s.trim();
    let s = s.strip_suffix(';').unwrap_or(s);
    s.split(';').map(|t| t.trim().parse().ok()).collect()
}

impl Course<'_> {
    fn new(e: &Element) -> Course<'_> {
        let mode = match e.attr("calcMode").map(str::trim) {
            _ if e.name == "set" => Mode::Discrete,
            Some("discrete") => Mode::Discrete,
            Some("linear") => Mode::Linear,
            Some("paced") => Mode::Paced,
            Some("spline") => Mode::Spline,
            _ if e.name == "animateMotion" => Mode::Paced,
            _ => Mode::Linear,
        };
        Course { e, mode }
    }

    /// Between which of the values it is, and how far. `None` if the attributes
    /// contradict each other. `steps` has the distances between values, if
    /// there is such a thing.
    fn place(&self, mode: Mode, count: usize, p: f64, steps: Option<Vec<f64>>) -> Option<(usize, f64)> {
        let times = match self.e.attr("keyTimes").filter(|t| mode != Mode::Paced && !t.trim().is_empty()) {
            Some(t) => Some(floats(t)?),
            None => None,
        };
        if let Some(t) = &times {
            let rising = t.windows(2).all(|w| w[0] <= w[1]) && t.iter().all(|v| (0.0..=1.0).contains(v));
            let whole = mode == Mode::Discrete || count == 1 || t.last() == Some(&1.0);
            if t.len() != count || t.first() != Some(&0.0) || !rising || !whole {
                return None;
            }
        }
        let splines = match self.e.attr("keySplines").filter(|_| mode == Mode::Spline) {
            Some(s) => {
                let s = s.trim();
                let l = s.strip_suffix(';').unwrap_or(s).split(';').map(|s| {
                    let n = numbers(s)?;
                    let good = n.len() == 4 && n.iter().all(|(v, u)| u.is_empty() && (0.0..=1.0).contains(v));
                    good.then(|| [n[0].0, n[1].0, n[2].0, n[3].0])
                });
                Some(l.collect::<Option<Vec<_>>>()?).filter(|l| l.len() + 1 == count)
            }
            None => None,
        };
        if mode == Mode::Spline && splines.is_none() {
            return None;
        }
        if count <= 1 {
            return Some((0, 0.0));
        }
        if mode == Mode::Discrete {
            return Some(match times {
                Some(t) => (t.iter().rposition(|&t| t <= p + 1e-9).unwrap_or(0), 0.0),
                None => (((p * count as f64 + 1e-9) as usize).min(count - 1), 0.0),
            });
        }
        let last = count - 1;
        if let Some(steps) = steps.filter(|_| mode == Mode::Paced) {
            let whole: f64 = steps.iter().sum();
            if whole <= 0.0 {
                return Some((0, 0.0));
            }
            let mut left = p * whole;
            for (i, s) in steps.iter().enumerate() {
                if left <= *s && *s > 0.0 {
                    return Some((i, left / s));
                }
                left -= s;
            }
            return Some((last - 1, 1.0));
        }
        let (i, f) = match times {
            Some(t) => {
                let i = t.iter().rposition(|&t| t <= p).unwrap_or(0).min(last - 1);
                (i, if t[i + 1] > t[i] { ((p - t[i]) / (t[i + 1] - t[i])).clamp(0.0, 1.0) } else { 1.0 })
            }
            None => {
                let i = ((p * last as f64) as usize).min(last - 1);
                (i, p * last as f64 - i as f64)
            }
        };
        let f = splines.map_or(f, |s| Easing::Bezier(s[i]).at(f, false));
        Some((i, f))
    }

    /// The values that it goes through.
    fn values(&self) -> Option<Values> {
        let get = |n: &str| self.e.attr(n).map(str::to_string);
        if self.e.name == "set" {
            return Some(Values::List(vec![get("to")?]));
        }
        if let Some(v) = self.e.attr("values") {
            let mut l: Vec<String> = v.split(';').map(|v| v.trim().to_string()).collect();
            if l.len() > 1 && l.last().is_some_and(String::is_empty) {
                l.pop();
            }
            return Some(Values::List(l));
        }
        Some(match (get("from"), get("to"), get("by")) {
            (Some(a), Some(b), _) => Values::List(vec![a, b]),
            (None, Some(b), _) => Values::To(b),
            (Some(a), None, Some(b)) => Values::FromBy(a, b),
            (None, None, Some(b)) => Values::By(b),
            _ => return None,
        })
    }
    fn is_added(&self) -> bool {
        self.e.attr("additive").map(str::trim) == Some("sum")
    }
    fn is_gathered(&self) -> bool {
        self.e.attr("accumulate").map(str::trim) == Some("sum")
    }
}
enum Values {
    List(Vec<String>),
    To(String),
    By(String),
    FromBy(String, String),
}

/// What an animation gives at the moment.
struct Active {
    node: NodeId,
    progress: f64,
    times: u64,
}

impl Core {
    /// How many pixels a unit is, for an attribute of an element.
    pub(crate) fn unit(&self, n: NodeId, name: &str, unit: &str) -> f64 {
        let font = |n: NodeId| self.styles.get(n).map_or(16.0, |s| s.text.font_size as f64);
        let size = || {
            let doc = &self.doc;
            let is_svg = |n: &NodeId| doc.element(*n).is_some_and(|e| e.name == "svg");
            let Some(v) = std::iter::successors(doc.parent(n), |&n| doc.parent(n)).find(is_svg) else { return (300.0, 150.0) };
            if let Some(b) = doc.attr(v, "viewBox").and_then(numbers).filter(|b| b.len() == 4) {
                return (b[2].0, b[3].0);
            }
            self.element_rect(v).map_or((300.0, 150.0), |r| (r.w() as f64, r.h() as f64))
        };
        match unit {
            "%" => {
                let (w, h) = size();
                (match name {
                    "x" | "width" | "cx" | "rx" | "x1" | "x2" | "fx" | "dx" | "refX" | "markerWidth" | "startOffset" | "textLength" => w,
                    "y" | "height" | "cy" | "ry" | "y1" | "y2" | "fy" | "dy" | "refY" | "markerHeight" => h,
                    _ => ((w * w + h * h) / 2.0).sqrt(),
                }) / 100.0
            }
            "em" => font(n),
            "ex" | "ch" => font(n) / 2.0,
            "rem" => self.doc.document_element().map_or(16.0, font),
            "cm" => 96.0 / 2.54,
            "mm" => 96.0 / 25.4,
            "q" => 96.0 / 101.6,
            "in" => 96.0,
            "pt" => 96.0 / 72.0,
            "pc" => 16.0,
            "vw" => self.viewport().width as f64 / 100.0,
            "vh" => self.viewport().height as f64 / 100.0,
            "rad" => 180.0 / std::f64::consts::PI,
            "grad" => 0.9,
            "turn" => 360.0,
            _ => 1.0,
        }
    }

    /// `a * x + b * y`, if the values are alike. `late` takes the units of `b`.
    fn mix(&self, n: NodeId, name: &str, (a, x): (&Value, f64), (b, y): (&Value, f64), late: bool) -> Option<Value> {
        match (a, b) {
            (Value::Numbers(p), Value::Numbers(q)) if p.len() == q.len() => {
                let one = |((v, u), (w, t)): (&(f64, String), &(f64, String))| {
                    if u == t {
                        return (v * x + w * y, u.clone());
                    }
                    let (from, to) = (self.unit(n, name, u), self.unit(n, name, t));
                    let (k, unit) = if late { (to, t) } else { (from, u) };
                    ((v * from * x + w * to * y) / if k == 0.0 { 1.0 } else { k }, unit.clone())
                };
                Some(Value::Numbers(p.iter().zip(q).map(one).collect()))
            }
            (Value::Path(p), Value::Path(q)) if !p.is_empty() && !q.is_empty() => path::blend(p, q, x as f32, y as f32).map(Value::Path),
            _ => None,
        }
    }
    fn distance(&self, n: NodeId, name: &str, a: &Value, b: &Value) -> Option<f64> {
        let (Value::Numbers(p), Value::Numbers(q)) = (a, b) else { return None };
        if p.len() != q.len() {
            return None;
        }
        let d = p.iter().zip(q).map(|(v, w)| v.0 * self.unit(n, name, &v.1) - w.0 * self.unit(n, name, &w.1));
        Some(d.map(|d| d * d).sum::<f64>().sqrt())
    }

    /// The value of an attribute, given the one below.
    fn animated_attribute(&self, n: NodeId, name: &str, kind: Kind, a: &Active, below: &str) -> Option<String> {
        let c = Course::new(self.doc.element(a.node)?);
        // Sums of lengths, in pixels.
        let sum = |s: &str| {
            let mut whole = 0.0;
            let mut sign = 1.0;
            for t in s.trim().strip_prefix("calc(")?.strip_suffix(')')?.split_ascii_whitespace() {
                match (t, numbers(t)) {
                    ("+", _) => sign = 1.0,
                    ("-", _) => sign = -1.0,
                    (_, Some(l)) if l.len() == 1 => whole += sign * l[0].0 * self.unit(n, name, &l[0].1),
                    _ => return None,
                }
            }
            Some(Value::Numbers(vec![(whole, "px".into())]))
        };
        let read = |kind: Kind, s: &str| if kind == Kind::Length && s.contains("calc(") { sum(s) } else { read(kind, s) };
        let base = read(kind, below);
        let gradual = kind != Kind::Text;
        let zero = |v: &Value| self.mix(n, name, (v, 0.0), (v, 0.0), false);
        let (l, mut adds, to) = match c.values()? {
            Values::List(l) => (l.iter().map(|v| read(kind, v)).collect::<Option<Vec<_>>>()?, false, false),
            Values::To(b) => {
                let b = read(kind, &b)?;
                let first = base.clone().filter(|_| !below.is_empty() || !gradual || kind == Kind::Path).or_else(|| zero(&b));
                (first.into_iter().chain([b]).collect(), false, true)
            }
            _ if !gradual => return None,
            Values::By(b) => {
                let b = read(kind, &b)?;
                (vec![zero(&b)?, b], true, false)
            }
            Values::FromBy(f, b) => {
                let (f, b) = (read(kind, &f)?, read(kind, &b)?);
                let end = self.mix(n, name, (&f, 1.0), (&b, 1.0), false)?;
                (vec![f, end], false, false)
            }
        };
        adds |= c.is_added() && !to;
        let mixes = gradual && l.windows(2).all(|w| self.mix(n, name, (&w[0], 1.0), (&w[1], 1.0), false).is_some());
        let mode = if mixes { c.mode } else { Mode::Discrete };
        let steps = l.windows(2).map(|w| self.distance(n, name, &w[0], &w[1])).collect::<Option<Vec<_>>>();
        // What cannot be between two values changes after half of the way.
        let late = if gradual || c.mode == Mode::Discrete { 0.0 } else { 3e-9 };
        let (i, f) = c.place(mode, l.len(), (a.progress - late).max(0.0), steps)?;
        let mut v = match l.get(i + 1).filter(|_| f > 0.0) {
            Some(b) => self.mix(n, name, (&l[i], 1.0 - f), (b, f), f >= 0.5)?,
            None => l.get(i)?.clone(),
        };
        if c.is_gathered() && !to && a.times > 0 {
            v = self.mix(n, name, (&v, 1.0), (l.last()?, a.times as f64), false).unwrap_or(v);
        }
        if let Some(b) = base.filter(|_| adds) {
            v = self.mix(n, name, (&b, 1.0), (&v, 1.0), true).unwrap_or(v);
        }
        Some(v.show(kind))
    }

    /// The value of a list of transforms, given the one below.
    fn animated_transform(&self, a: &Active, below: &str) -> Option<String> {
        let e = self.doc.element(a.node)?;
        let c = Course::new(e);
        let kind = match e.attr("type") {
            None => "translate",
            Some(t) => ["translate", "scale", "rotate", "skewX", "skewY"].into_iter().find(|k| *k == t.trim())?,
        };
        let read = |s: &str| {
            let n: Vec<f64> = numbers(s)?.into_iter().map(|(v, u)| u.is_empty().then_some(v)).collect::<Option<_>>()?;
            Some(match (kind, &n[..]) {
                ("translate", [x]) => vec![*x, 0.0],
                ("scale", [x]) => vec![*x, *x],
                ("translate" | "scale", [_, _]) | ("skewX" | "skewY", [_]) | ("rotate", [_, _, _]) => n,
                ("rotate", [a]) => vec![*a, 0.0, 0.0],
                _ => return None,
            })
        };
        let mut adds = c.is_added();
        let unit = |l: &[f64]| vec![if kind == "scale" { 1.0 } else { 0.0 }; l.len()];
        let plus = |a: &[f64], b: &[f64], k: f64| a.iter().zip(b).map(|(a, b)| a + b * k).collect::<Vec<f64>>();
        let l = match c.values()? {
            Values::List(l) => l.iter().map(|v| read(v)).collect::<Option<Vec<_>>>()?,
            Values::To(b) => {
                let b = read(&b)?;
                adds = false;
                vec![unit(&b), b]
            }
            Values::By(b) => {
                let b = read(&b)?;
                adds = true;
                vec![vec![0.0; b.len()], b]
            }
            Values::FromBy(f, b) => {
                let (f, b) = (read(&f)?, read(&b)?);
                let end = plus(&f, &b, 1.0);
                vec![f, end]
            }
        };
        let distance = |w: &[Vec<f64>]| {
            // A turn is as long as its angle.
            let count = if kind == "rotate" { 1 } else { 2 };
            w[0].iter().zip(&w[1]).take(count).map(|(a, b)| (a - b) * (a - b)).sum::<f64>().sqrt()
        };
        let (i, f) = c.place(c.mode, l.len(), a.progress, Some(l.windows(2).map(distance).collect()))?;
        let mut v = match l.get(i + 1).filter(|_| f > 0.0) {
            Some(b) => l[i].iter().zip(b).map(|(a, b)| a + (b - a) * f).collect(),
            None => l.get(i)?.clone(),
        };
        if c.is_gathered() && !matches!(c.values(), Some(Values::To(_))) {
            v = plus(&v, l.last()?, a.times as f64);
        }
        if kind == "rotate" && v[1] == 0.0 && v[2] == 0.0 {
            v.truncate(1);
        }
        let own = format!("{kind}({})", v.into_iter().map(show_number).collect::<Vec<_>>().join(" "));
        Some(if adds && !below.trim().is_empty() { format!("{below} {own}") } else { own })
    }

    /// The transform for a motion along a path, given the one below.
    fn animated_motion(&self, a: &Active, below: &str) -> Option<String> {
        let e = self.doc.element(a.node)?;
        let c = Course::new(e);
        let doc = &self.doc;
        let mpath = doc.children(a.node).iter().find(|&&m| doc.element(m).is_some_and(|e| e.name == "mpath"));
        let along = match mpath {
            Some(&m) => {
                let id = rustium_css::href(doc.element(m)?)?.strip_prefix('#')?;
                let t = doc.descendants(doc.root(a.node)).find(|&n| doc.attr(n, "id") == Some(id))?;
                Some(outline(doc.element(t)?)?)
            }
            None => e.attr("path").map(str::to_string),
        };
        let mut adds = c.is_added();
        let (mut at, mut angle, last);
        if let Some(d) = along {
            let route = Route::new(&d)?;
            let points = match e.attr("keyPoints") {
                Some(p) => Some(floats(p).filter(|l| l.iter().all(|v| (0.0..=1.0).contains(v)))?),
                None => None,
            };
            let place = match (points, c.mode) {
                (Some(p), mode) => {
                    let mode = if mode == Mode::Paced { Mode::Linear } else { mode };
                    let (i, f) = c.place(mode, p.len(), a.progress, None)?;
                    p[i] + p.get(i + 1).map_or(0.0, |b| (b - p[i]) * f)
                }
                (None, Mode::Discrete) => {
                    let (i, _) = c.place(Mode::Discrete, route.corners.len(), a.progress, None)?;
                    -1.0 - i as f64
                }
                (None, Mode::Spline) => {
                    let count = e.attr("keyTimes").and_then(floats).map_or(2, |t| t.len()).max(2);
                    let (i, f) = c.place(Mode::Spline, count, a.progress, None)?;
                    (i as f64 + f) / (count - 1) as f64
                }
                _ => a.progress,
            };
            if place < 0.0 {
                let i = (-1.0 - place) as usize;
                (at, angle) = (route.corners[i], 0.0);
            } else {
                (at, angle) = route.at(place);
            }
            last = route.at(1.0).0;
        } else {
            let read = |s: &str| match &numbers(s)?[..] {
                [(x, a), (y, b)] if a.is_empty() && b.is_empty() => Some((*x, *y)),
                _ => None,
            };
            let l = match c.values()? {
                Values::List(l) => l.iter().map(|v| read(v)).collect::<Option<Vec<_>>>()?,
                Values::To(b) => {
                    adds = false;
                    vec![(0.0, 0.0), read(&b)?]
                }
                Values::By(b) => {
                    adds = true;
                    vec![(0.0, 0.0), read(&b)?]
                }
                Values::FromBy(f, b) => {
                    let (f, b) = (read(&f)?, read(&b)?);
                    vec![f, (f.0 + b.0, f.1 + b.1)]
                }
            };
            let steps = l.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).collect();
            let (i, f) = c.place(c.mode, l.len(), a.progress, Some(steps))?;
            at = *l.get(i)?;
            angle = 0.0;
            if let Some(b) = l.get(i + 1) {
                angle = (b.1 - at.1).atan2(b.0 - at.0).to_degrees();
                at = (at.0 + (b.0 - at.0) * f, at.1 + (b.1 - at.1) * f);
            } else if i > 0 {
                angle = (at.1 - l[i - 1].1).atan2(at.0 - l[i - 1].0).to_degrees();
            }
            last = *l.last()?;
        }
        if c.is_gathered() && !matches!(c.values(), Some(Values::To(_))) {
            at = (at.0 + last.0 * a.times as f64, at.1 + last.1 * a.times as f64);
        }
        angle = match e.attr("rotate").map(str::trim) {
            Some("auto") => angle,
            Some("auto-reverse") => angle + 180.0,
            r => r.and_then(|r| r.parse().ok()).unwrap_or(0.0),
        };
        let mut own = format!("translate({} {})", show_number(at.0), show_number(at.1));
        if angle != 0.0 {
            own += &format!(" rotate({})", show_number(angle));
        }
        Some(if adds && !below.is_empty() { format!("{below} {own}") } else { own })
    }

    /// The layers of an animated property.
    fn animated_property(&self, name: &str, a: &Active, out: &mut Vec<Layer>, says: &mut String) -> Option<()> {
        use std::fmt::Write;
        let c = Course::new(self.doc.element(a.node)?);
        let read = |s: &str| {
            let s = s.trim();
            let unit = if hints::SVG_LENGTHS.contains(&name) && s.parse::<f32>().is_ok() { "px" } else { "" };
            declaration(name, &format!("{s}{unit}"))
        };
        let own = if c.is_added() { Composite::Add } else { Composite::Replace };
        let mode = if STEPPED.contains(&name) { Mode::Discrete } else { c.mode };
        // Keyframes, and how far it is between them.
        let mut l: Vec<(Vec<(f64, Declaration, Composite)>, f64)> = Vec::new();
        let fixed = |d: &Declaration, c: Composite| (vec![(0.0, d.clone(), c), (1.0, d.clone(), c)], 0.0);
        let times = if c.is_gathered() { a.times.min(100) } else { 0 };
        match c.values()? {
            Values::List(v) => {
                let v = v.iter().map(|v| read(v)).collect::<Option<Vec<_>>>()?;
                let (i, f) = c.place(mode, v.len(), a.progress, None)?;
                l.push(match v.get(i + 1).filter(|_| f > 0.0) {
                    Some(b) => (vec![(0.0, v[i].clone(), own), (1.0, b.clone(), own)], f),
                    None => fixed(v.get(i)?, own),
                });
                l.extend((0..times).filter_map(|_| Some(fixed(v.last()?, Composite::Add))));
            }
            Values::To(b) => {
                let b = read(&b)?;
                let (i, f) = c.place(mode, 2, a.progress, None)?;
                if i == 1 {
                    l.push(fixed(&b, Composite::Replace));
                } else if f > 0.0 {
                    l.push((vec![(1.0, b, Composite::Replace)], f));
                }
            }
            v => {
                let (from, by) = match &v {
                    Values::FromBy(f, b) => (Some(read(f)?), read(b)?),
                    Values::By(b) => (None, read(b)?),
                    _ => return None,
                };
                l.extend(from.iter().map(|f| fixed(f, own)));
                let (i, f) = c.place(mode, 2, a.progress, None)?;
                if i == 1 {
                    l.push(fixed(&by, Composite::Add));
                } else if f > 0.0 {
                    l.push((vec![(1.0, by.clone(), Composite::Add)], f));
                }
                for _ in 0..times {
                    l.extend(from.iter().chain([&by]).map(|d| fixed(d, Composite::Add)));
                }
            }
        }
        for (frames, progress) in l {
            let _ = write!(says, "{progress} {frames:?};");
            let key = |(at, d, c): (f64, Declaration, Composite)| Keyframe {
                offset: Some(at),
                edge: None,
                at,
                easing: Easing::linear(),
                composite: Some(c),
                declarations: [d].into(),
            };
            out.push(Layer { frames: Frames::Keys(frames.into_iter().map(key).collect()), composite: Composite::Replace, progress, before: false });
        }
        Some(())
    }

    /// Works out what all animations show.
    pub(crate) fn show_animations(&mut self) {
        let doc = &self.doc;
        let mut all: BTreeMap<(NodeId, Rc<str>), Vec<(f64, usize, Active)>> = BTreeMap::new();
        for (&n, a) in &self.smil.anims {
            let Some((begin, active)) = a.effect(self.time_of(a)) else { continue };
            let Some(t) = target(doc, n) else { continue };
            let Some(e) = doc.element(n) else { continue };
            let name = if e.name == "animateMotion" { MOTION } else { e.attr("attributeName").unwrap_or("").trim() };
            let name = name.strip_prefix("xlink:").unwrap_or(name);
            let is_transform = matches!(name, "transform" | "gradientTransform" | "patternTransform");
            if name.is_empty() || is_transform != (e.name == "animateTransform") && e.name != "set" {
                continue;
            }
            let (times, progress) = a.progress(active);
            all.entry((t, name.into())).or_default().push((begin, a.order, Active { node: n, progress, times }));
        }
        let mut attributes: BTreeMap<NodeId, Vec<(Rc<str>, String)>> = BTreeMap::new();
        let mut styles: HashMap<NodeId, (String, Vec<Layer>)> = HashMap::default();
        for ((n, name), mut l) in all {
            // What began last has the last word.
            l.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let Some(e) = doc.element(n) else { continue };
            let is_transform = matches!(&*name, "transform" | "gradientTransform" | "patternTransform");
            let kind = if *name == *MOTION || is_transform { Some(Kind::Text) } else { kind(e, &name) };
            let Some(kind) = kind else {
                let (says, layers) = styles.entry(n).or_default();
                *says += &name;
                for (_, _, a) in &l {
                    self.animated_property(&name, a, layers, says);
                }
                if layers.is_empty() {
                    styles.remove(&n);
                }
                continue;
            };
            let first = if *name == *MOTION { "" } else { e.attr(&name).unwrap_or("") };
            let mut value: Option<String> = None;
            for (_, _, a) in &l {
                let below = value.as_deref().unwrap_or(first);
                let is_set = doc.element(a.node).is_some_and(|e| e.name == "set");
                let new = match &*name {
                    MOTION => self.animated_motion(a, below),
                    _ if is_transform && !is_set => self.animated_transform(a, below),
                    _ => self.animated_attribute(n, &name, kind, a, below),
                };
                value = new.or(value);
            }
            if let Some(v) = value {
                attributes.entry(n).or_default().push((name, v));
            }
        }
        self.apply_animations(attributes, styles);
    }

    fn apply_animations(&mut self, attributes: BTreeMap<NodeId, Vec<(Rc<str>, String)>>, styles: HashMap<NodeId, (String, Vec<Layer>)>) {
        let old = std::mem::take(&mut self.smil.shown.attributes);
        let mut nodes: Vec<NodeId> = old.keys().chain(attributes.keys()).copied().collect();
        nodes.sort();
        nodes.dedup();
        for n in nodes {
            let (a, b) = (old.get(&n), attributes.get(&n));
            if a == b {
                continue;
            }
            let Some(e) = self.doc.element_mut(n) else { continue };
            e.shown = b.map(|b| b.clone().into());
            let none = Vec::new();
            let (a, b) = (a.unwrap_or(&none), b.unwrap_or(&none));
            let find = |l: &[(Rc<str>, String)], n: &str| l.iter().find(|x| *x.0 == *n).map(|x| x.1.clone());
            let mut names: Vec<Rc<str>> = a.iter().chain(b).map(|x| x.0.clone()).collect();
            names.sort();
            names.dedup();
            for name in names {
                let base = self.doc.attr(n, &name).map(str::to_string);
                let (was, is) = (find(a, &name).or_else(|| base.clone()), find(b, &name).or(base));
                if was == is {
                    continue;
                }
                if matches!(&*name, "transform" | "points" | "d" | MOTION) && !self.is_root_svg(n) {
                    // Only the picture changes.
                    self.generation += 1;
                    self.canvas_changed = true;
                    self.rects.replace(None);
                } else {
                    self.touch(|s, t, doc| {
                        s.touch_attribute(t, doc, n, &name, was.as_deref(), is.as_deref());
                        t.mark(n, true);
                    });
                }
            }
        }
        self.smil.shown.attributes = attributes;

        let mut says = HashMap::default();
        for (n, (text, layers)) in styles {
            if self.smil.shown.styles.get(&n) != Some(&text) {
                self.motion.moved.insert(n);
                self.motion.smil.insert(n, layers);
            }
            says.insert(n, text);
        }
        for n in std::mem::take(&mut self.smil.shown.styles).into_keys().filter(|n| !says.contains_key(n)) {
            self.motion.smil.remove(&n);
            self.motion.moved.insert(n);
        }
        self.smil.shown.styles = says;
    }
    fn is_root_svg(&self, n: NodeId) -> bool {
        let is_svg = |n: NodeId| self.doc.element(n).is_some_and(|e| e.ns == rustium_dom::Namespace::Svg);
        !self.doc.parent(n).is_some_and(is_svg)
    }
}

/// The outline of a shape as path data.
fn outline(e: &Element) -> Option<String> {
    let v = |n: &str| e.seen(n).and_then(numbers).and_then(|l| l.first().map(|v| v.0)).unwrap_or(0.0);
    let points = || {
        let l = numbers(e.seen("points").unwrap_or(""))?;
        let l: Vec<String> = l.chunks_exact(2).map(|p| format!("{} {}", p[0].0, p[1].0)).collect();
        (!l.is_empty()).then(|| format!("M{}", l.join("L")))
    };
    let ellipse = |rx: f64, ry: f64| {
        let (x, y) = (v("cx"), v("cy"));
        (rx > 0.0 && ry > 0.0).then(|| format!("M{} {y}A{rx} {ry} 0 0 1 {} {y}A{rx} {ry} 0 0 1 {} {y}Z", x + rx, x - rx, x + rx))
    };
    match e.name.as_str() {
        "path" => Some(e.seen("d").unwrap_or("").to_string()),
        "line" => Some(format!("M{} {}L{} {}", v("x1"), v("y1"), v("x2"), v("y2"))),
        "polyline" => points(),
        "polygon" => points().map(|p| p + "Z"),
        "circle" => ellipse(v("r"), v("r")),
        "ellipse" => ellipse(v("rx"), v("ry")),
        "rect" => {
            let (x, y, w, h) = (v("x"), v("y"), v("width"), v("height"));
            (w > 0.0 && h > 0.0).then(|| format!("M{x} {y}H{}V{}H{x}Z", x + w, y + h))
        }
        _ => None,
    }
}

/// The lines of a path, to go along.
struct Route {
    lines: Vec<Vec<(f64, f64)>>,
    length: f64,
    /// Where its commands end.
    corners: Vec<(f64, f64)>,
}
impl Route {
    fn new(d: &str) -> Option<Route> {
        let mut start = (0.0, 0.0);
        let mut corners = Vec::new();
        for (kind, a) in path::absolute(&path::parse(d)) {
            let last: (f64, f64) = corners.last().copied().unwrap_or_default();
            let at = match (kind, &a[..]) {
                ('Z', _) => start,
                ('H', [x]) => (*x as f64, last.1),
                ('V', [y]) => (last.0, *y as f64),
                (_, [.., x, y]) => (*x as f64, *y as f64),
                _ => last,
            };
            if kind == 'M' {
                start = at;
            }
            corners.push(at);
        }
        corners.first()?;
        let lines: Vec<Vec<(f64, f64)>> =
            rustium_paint::path_lines(d).into_iter().map(|l| l.into_iter().map(|(x, y)| (x as f64, y as f64)).collect()).collect();
        let length = lines.iter().flat_map(|l| l.windows(2)).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum();
        Some(Route { lines, length, corners })
    }
    /// The place and direction at a part of the length.
    fn at(&self, part: f64) -> ((f64, f64), f64) {
        let mut left = part * self.length;
        let mut last = (self.corners[0], 0.0);
        if self.length <= 0.0 {
            return last;
        }
        for w in self.lines.iter().flat_map(|l| l.windows(2)) {
            let (a, b) = (w[0], w[1]);
            let l = (b.0 - a.0).hypot(b.1 - a.1);
            if l <= 0.0 {
                continue;
            }
            let angle = (b.1 - a.1).atan2(b.0 - a.0).to_degrees();
            if left <= l {
                let t = left / l;
                return ((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t), angle);
            }
            left -= l;
            last = (b, angle);
        }
        last
    }
}
