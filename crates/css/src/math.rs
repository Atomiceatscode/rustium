//! Math functions (CSS Values and Units 4, §10): `calc()` and the like as
//! trees that can be checked, simplified, worked out and written down again.

use crate::cssom::num;
use crate::parser::block_end;
use crate::tokenizer::{tokenize, Token};
use crate::values::{Calc, Cursor, Lp, LpExpr, Units};
use std::cmp::Ordering;
use std::rc::Rc;

/// The type of a calculation: the powers of the base types that it has.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Kind([i8; 7]);

const LENGTH: usize = 0;
const ANGLE: usize = 1;
const TIME: usize = 2;
const FREQUENCY: usize = 3;
const RESOLUTION: usize = 4;
const FLEX: usize = 5;
const PERCENT: usize = 6;

impl Kind {
    /// The type if percentages are taken of lengths.
    fn of_lengths(mut self) -> Kind {
        self.0[LENGTH] += std::mem::take(&mut self.0[PERCENT]);
        self
    }
    pub const NUMBER: Kind = Kind([0; 7]);
    fn of(base: usize) -> Kind {
        let mut k = Kind::NUMBER;
        k.0[base] = 1;
        k
    }
    pub(crate) fn is_angle(self) -> bool {
        self == Kind::of(ANGLE)
    }
    pub(crate) fn is_percent(self) -> bool {
        self == Kind::of(PERCENT)
    }
    fn times(self, o: Kind, sign: i8) -> Option<Kind> {
        let mut k = self;
        for (a, b) in k.0.iter_mut().zip(o.0) {
            *a = a.checked_add(b * sign)?;
        }
        Some(k)
    }
    /// The type of a sum. A percentage is as good as whatever it is added to.
    fn plus(self, o: Kind) -> Option<Kind> {
        if self == o {
            return Some(self);
        }
        if self.0[PERCENT] == 0 && o.0[PERCENT] == 0 {
            return None;
        }
        let base = (0..PERCENT).find(|&i| self.0[i] != 0 || o.0[i] != 0)?;
        let hinted = |mut k: Kind| {
            k.0[base] += std::mem::take(&mut k.0[PERCENT]);
            k
        };
        (hinted(self) == hinted(o)).then(|| hinted(self))
    }
}

/// What a number counts. Units are in lower case.
#[derive(Clone, Debug, PartialEq)]
pub enum Unit {
    None,
    Percent,
    Dimension(Rc<str>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Value(f64, Unit),
    Sum(Vec<Node>),
    Product(Vec<Node>),
    Negate(Box<Node>),
    Invert(Box<Node>),
    Call(&'static str, Vec<Node>),
    /// A keyword among the arguments of a function.
    Word(&'static str),
    /// `anchor()` or `anchor-size()`, which only layout knows.
    Anchor(Rc<Anchored>),
}

/// A place at an anchor, or a size of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Anchored {
    pub is_size: bool,
    pub name: Option<Rc<str>>,
    pub part: Part,
    pub fallback: Option<Node>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    /// The size that the property is about.
    Same,
    Word(&'static str),
    /// Between the start and the end. The flag says whether it was calculated.
    Percent(Node, bool),
}

const ANCHOR_SIDES: [&str; 11] =
    ["inside", "outside", "left", "right", "top", "bottom", "start", "end", "self-start", "self-end", "center"];
const ANCHOR_SIZES: [&str; 6] = ["width", "height", "block", "inline", "self-block", "self-inline"];

fn is_anchor(name: &str) -> bool {
    name.eq_ignore_ascii_case("anchor") || name.eq_ignore_ascii_case("anchor-size")
}
/// Whether a value has functions about anchors that the property does not take.
pub(crate) fn has_stray_anchor(property: &str, value: &[Token]) -> bool {
    let mut place = false;
    let mut size = false;
    for t in value {
        if let Token::Function(f) = t {
            place |= f.eq_ignore_ascii_case("anchor");
            size |= f.eq_ignore_ascii_case("anchor-size");
        }
    }
    if !place && !size {
        return false;
    }
    let inset = matches!(property, "left" | "right" | "top" | "bottom") || property.starts_with("inset");
    let size = property.trim_start_matches("min-").trim_start_matches("max-");
    let sized = inset || matches!(size, "width" | "height" | "block-size" | "inline-size") || property.starts_with("margin") && property != "margin-trim";
    place && !inset || !sized
}

fn anchor(name: &str, c: &mut Cursor) -> Option<(Node, Kind)> {
    let is_size = name == "anchor-size";
    let (mut of, mut part) = (None, Part::Same);
    loop {
        match c.peek() {
            Some(Token::Ident(i)) if i.starts_with("--") && of.is_none() => {
                of = Some(i.clone());
                c.bump();
            }
            Some(Token::Ident(i)) if part == Part::Same => {
                let words: &[&'static str] = if is_size { &ANCHOR_SIZES } else { &ANCHOR_SIDES };
                part = Part::Word(words.iter().find(|w| i.eq_ignore_ascii_case(w))?);
                c.bump();
            }
            Some(t @ (Token::Percentage(_) | Token::Function(_))) if part == Part::Same && !is_size => {
                let (n, k) = value(c)?;
                (k == Kind::of(PERCENT)).then_some(())?;
                part = Part::Percent(n, matches!(t, Token::Function(_)));
            }
            _ => break,
        }
    }
    if part == Part::Same && !is_size {
        return None;
    }
    // A size can have nothing but a fallback.
    let bare = of.is_none() && part == Part::Same;
    let fallback = if c.eat(&Token::Comma) && !bare || bare && !c.done() {
        if matches!(c.peek(), Some(Token::Number(0.0))) {
            c.bump();
            Some(Node::px(0.0))
        } else {
            let (n, k) = value(c)?;
            (k.of_lengths() == Kind::of(LENGTH)).then_some(())?;
            Some(n)
        }
    } else {
        None
    };
    Some((Node::Anchor(Rc::new(Anchored { is_size, name: of, part, fallback })), Kind::of(LENGTH)))
}

impl Anchored {
    fn map(&self, f: impl Fn(Node) -> Node) -> Rc<Anchored> {
        let part = match &self.part {
            Part::Percent(n, calc) => Part::Percent(f(n.clone()), *calc),
            p => p.clone(),
        };
        Rc::new(Anchored { part, fallback: self.fallback.clone().map(f), ..self.clone() })
    }
    fn text(&self) -> String {
        let mut words = Vec::new();
        words.extend(self.name.as_deref().map(crate::cssom::escape));
        match &self.part {
            Part::Same => {}
            Part::Word(w) => words.push(w.to_string()),
            Part::Percent(n, true) if matches!(n, Node::Value(..)) => words.push(format!("calc({})", tree_text(n))),
            Part::Percent(n, _) => words.push(inside(n)),
        }
        let mut out = words.join(" ");
        if let Some(n) = &self.fallback {
            out += if out.is_empty() { "" } else { ", " };
            out += &inside(n);
        }
        format!("{}({out})", if self.is_size { "anchor-size" } else { "anchor" })
    }
}
/// The text of an argument that is a value of its own.
fn inside(n: &Node) -> String {
    match n {
        Node::Sum(_) | Node::Product(_) | Node::Negate(_) | Node::Invert(_) => format!("calc({})", bare(n)),
        _ => tree_text(n),
    }
}

/// The words that may stand for the components of a colour.
const NAMED: [&str; 14] = ["size", "r", "g", "b", "h", "s", "l", "w", "a", "c", "x", "y", "z", "alpha"];

const FUNCTIONS: &[&str] = &[
    "calc", "min", "max", "clamp", "round", "mod", "rem", "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "pow",
    "sqrt", "hypot", "log", "exp", "abs", "sign", "progress", "sibling-index", "sibling-count", "anchor", "anchor-size",
];

/// Whether a function is one of those that calculate.
pub fn is_math(name: &str) -> bool {
    name.eq_ignore_ascii_case("-webkit-calc") || FUNCTIONS.iter().any(|f| name.eq_ignore_ascii_case(f))
}
fn starts_math(t: Option<&Token>) -> bool {
    matches!(t, Some(Token::Function(f)) if is_math(f))
}

fn base_of(unit: &str) -> Option<usize> {
    Some(match unit {
        "deg" | "grad" | "rad" | "turn" => ANGLE,
        "s" | "ms" => TIME,
        "hz" | "khz" => FREQUENCY,
        "dppx" | "x" | "dpi" | "dpcm" => RESOLUTION,
        "fr" => FLEX,
        _ => {
            Units::default().to_px(1.0, unit)?;
            LENGTH
        }
    })
}

/// A dimension in the unit that others of its type are changed to, if that
/// takes no more than arithmetic.
fn canonical(v: f64, unit: &Rc<str>) -> Node {
    let (v, unit) = match &**unit {
        "cm" => (v * 96.0 / 2.54, "px"),
        "mm" => (v * 96.0 / 25.4, "px"),
        "q" => (v * 96.0 / 101.6, "px"),
        "in" => (v * 96.0, "px"),
        "pt" => (v * 4.0 / 3.0, "px"),
        "pc" => (v * 16.0, "px"),
        "grad" => (v * 0.9, "deg"),
        "rad" => (v.to_degrees(), "deg"),
        "turn" => (v * 360.0, "deg"),
        "ms" => (v / 1000.0, "s"),
        "khz" => (v * 1000.0, "hz"),
        "x" => (v, "dppx"),
        "dpi" => (v / 96.0, "dppx"),
        "dpcm" => (v * 2.54 / 96.0, "dppx"),
        _ => return Node::Value(v, Unit::Dimension(unit.clone())),
    };
    Node::Value(v, Unit::Dimension(unit.into()))
}
fn is_canonical(u: &Unit) -> bool {
    match u {
        Unit::Dimension(d) => matches!(&**d, "px" | "deg" | "s" | "hz" | "dppx" | "fr"),
        _ => true,
    }
}

// ---- parsing -----------------------------------------------------------

/// The decimal number that a token stood for, rather than what is left of it.
pub(crate) fn exact(v: f32) -> f64 {
    if v.fract() == 0.0 || !v.is_finite() { v as f64 } else { v.to_string().parse().unwrap_or(v as f64) }
}

thread_local! {
    /// Words that stand for numbers, for now.
    static NAMES: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
}
/// Runs `f` with words that stand for numbers in calculations.
pub(crate) fn with_names<T>(names: &[&'static str], f: impl FnOnce() -> T) -> T {
    let old = NAMES.replace(names.to_vec());
    let r = f();
    NAMES.set(old);
    r
}

/// Reads the math function at the cursor.
pub fn parse(c: &mut Cursor) -> Option<(Node, Kind)> {
    if !starts_math(c.peek()) {
        return None;
    }
    c.attempt(value)
}

fn value(c: &mut Cursor) -> Option<(Node, Kind)> {
    match c.peek()? {
        Token::Number(n) => {
            c.bump();
            Some((Node::Value(exact(*n), Unit::None), Kind::NUMBER))
        }
        Token::Percentage(n) => {
            c.bump();
            Some((Node::Value(exact(*n), Unit::Percent), Kind::of(PERCENT)))
        }
        Token::Dimension(n, u) => {
            c.bump();
            let u = u.to_ascii_lowercase();
            Some((Node::Value(exact(*n), Unit::Dimension(u.as_str().into())), Kind::of(base_of(&u)?)))
        }
        Token::Ident(i) => {
            let v = match &*i.to_ascii_lowercase() {
                "pi" => std::f64::consts::PI,
                "e" => std::f64::consts::E,
                "infinity" => f64::INFINITY,
                "-infinity" => f64::NEG_INFINITY,
                "nan" => f64::NAN,
                i => {
                    let name = NAMES.with_borrow(|l| l.iter().find(|n| **n == i).copied())?;
                    c.bump();
                    return Some((Node::Word(name), if name == "size" { Kind::of(LENGTH) } else { Kind::NUMBER }));
                }
            };
            c.bump();
            Some((Node::Value(v, Unit::None), Kind::NUMBER))
        }
        Token::OpenParen => {
            let mut inner = c.enter()?;
            let r = sum(&mut inner)?;
            inner.done().then_some(r)
        }
        Token::Function(f) => {
            let f = f.to_ascii_lowercase();
            let mut inner = c.enter()?;
            let r = function(&f, &mut inner)?;
            inner.done().then_some(r)
        }
        _ => None,
    }
}

fn function(name: &str, c: &mut Cursor) -> Option<(Node, Kind)> {
    if name == "env" {
        // Safe-area insets are all zero in a desktop window.
        c.ident()?;
        return if c.eat(&Token::Comma) { sum(c) } else { Some((Node::px(0.0), Kind::of(LENGTH))) };
    }
    if matches!(name, "calc" | "-webkit-calc") {
        return sum(c);
    }
    if is_anchor(name) {
        return anchor(name, c);
    }
    let name = *FUNCTIONS.iter().find(|f| **f == name)?;
    if name.starts_with("sibling") {
        return Some((Node::Call(name, Vec::new()), Kind::NUMBER));
    }
    let mut args = Vec::new();
    let mut kinds = Vec::new();
    match name {
        "round" => {
            const WAYS: [&str; 4] = ["nearest", "up", "down", "to-zero"];
            let way = c.attempt(|c| {
                let i = c.ident()?;
                WAYS.into_iter().find(|w| *w == i)
            });
            if let Some(w) = way {
                args.push(Node::Word(w));
                c.eat(&Token::Comma).then_some(())?;
            }
        }
        "progress" if c.eat_ident("no-clamp") => args.push(Node::Word("no-clamp")),
        _ => {}
    }
    let words = args.len();
    loop {
        if name == "clamp" && args.len() != 1 && c.eat_ident("none") {
            args.push(Node::Word("none"));
        } else {
            let (n, k) = sum(c)?;
            args.push(n);
            kinds.push(k);
        }
        if !c.eat(&Token::Comma) {
            break;
        }
    }
    let count = args.len() - words;
    let fits = match name {
        "min" | "max" | "hypot" => count >= 1,
        "clamp" | "progress" => count == 3,
        "round" => count == 2 || count == 1 && kinds[0].of_lengths() == Kind::NUMBER,
        "mod" | "rem" | "atan2" | "pow" => count == 2,
        "log" => count == 1 || count == 2,
        _ => count == 1,
    };
    if !fits {
        return None;
    }
    let same = kinds.iter().skip(1).try_fold(kinds[0], |a, &b| a.plus(b))?;
    let number = same.of_lengths() == Kind::NUMBER;
    let kind = match name {
        "sin" | "cos" | "tan" => (number || same == Kind::of(ANGLE)).then_some(Kind::NUMBER)?,
        "asin" | "acos" | "atan" => number.then_some(Kind::of(ANGLE))?,
        "atan2" => Kind::of(ANGLE),
        "pow" | "sqrt" | "log" | "exp" => number.then_some(Kind::NUMBER)?,
        "sign" | "progress" => Kind::NUMBER,
        _ => same,
    };
    Some((Node::Call(name, args), kind))
}

fn sum(c: &mut Cursor) -> Option<(Node, Kind)> {
    let (first, mut kind) = product(c)?;
    let mut all = vec![first];
    while let Some(Token::Delim(d @ ('+' | '-'))) = c.peek() {
        // These need white space around them.
        if c.i == 0 || c.t[c.i - 1] != Token::Whitespace || c.t.get(c.i + 1) != Some(&Token::Whitespace) {
            return None;
        }
        c.bump();
        let (n, k) = product(c)?;
        kind = kind.plus(k)?;
        all.push(if *d == '-' { Node::Negate(Box::new(n)) } else { n });
    }
    Some(if all.len() == 1 { (all.pop()?, kind) } else { (Node::Sum(all), kind) })
}

fn product(c: &mut Cursor) -> Option<(Node, Kind)> {
    let (first, mut kind) = value(c)?;
    let mut all = vec![first];
    while let Some(Token::Delim(d @ ('*' | '/'))) = c.peek() {
        c.bump();
        let (n, k) = value(c)?;
        kind = kind.times(k, if *d == '/' { -1 } else { 1 })?;
        all.push(if *d == '/' { Node::Invert(Box::new(n)) } else { n });
    }
    Some(if all.len() == 1 { (all.pop()?, kind) } else { (Node::Product(all), kind) })
}

// ---- arithmetic --------------------------------------------------------

fn min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a.total_cmp(&b) == Ordering::Greater {
        b
    } else {
        a
    }
}
fn max(a: f64, b: f64) -> f64 {
    -min(-a, -b)
}

fn round(way: &str, a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() || b == 0.0 || a.is_infinite() && b.is_infinite() {
        return f64::NAN;
    }
    if a.is_infinite() {
        return a;
    }
    let negative = a.is_sign_negative();
    let zero = if negative { -0.0 } else { 0.0 };
    if b.is_infinite() {
        return match way {
            "up" if a > 0.0 => f64::INFINITY,
            "down" if a < 0.0 => f64::NEG_INFINITY,
            _ => zero,
        };
    }
    let b = b.abs();
    let steps = a / b;
    // What is left over from decimal fractions does not count.
    let near = steps.round();
    let steps = if (steps - near).abs() < 1e-9 * near.abs().max(1.0) && steps != 0.0 && near != 0.0 { near } else { steps };
    if steps.fract() == 0.0 {
        return if steps == 0.0 { zero } else { steps * b };
    }
    let (low, high) = (steps.floor() * b, steps.ceil() * b);
    let high = if high == 0.0 { -0.0 } else { high };
    match way {
        "up" => high,
        "down" => low,
        "to-zero" if negative => high,
        "to-zero" => low,
        _ if steps - steps.floor() < 0.5 => low,
        _ => high,
    }
}

fn modulo(a: f64, b: f64, sign_of_b: bool) -> f64 {
    if a.is_nan() || b.is_nan() || b == 0.0 || a.is_infinite() {
        return f64::NAN;
    }
    if b.is_infinite() {
        return if sign_of_b && a.is_sign_negative() != b.is_sign_negative() { f64::NAN } else { a };
    }
    let r = if sign_of_b { a - b * (a / b).floor() } else { a % b };
    let small = 1e-9 * b.abs();
    let r = if (r.abs() - b.abs()).abs() < small || r.abs() < small { 0.0 } else { r };
    if r == 0.0 { 0f64.copysign(if sign_of_b { b } else { a }) } else { r }
}

/// The sine and cosine of an angle in degrees, exact where that is possible.
fn turn(deg: f64) -> (f64, f64) {
    let quarter = deg / 90.0;
    if quarter.fract() == 0.0 {
        let (s, c) = match quarter.rem_euclid(4.0) as u8 {
            0 => (0.0, 1.0),
            1 => (1.0, 0.0),
            2 => (0.0, -1.0),
            _ => (-1.0, 0.0),
        };
        return (if s == 0.0 { 0f64.copysign(deg) } else { s }, c);
    }
    deg.to_radians().sin_cos()
}

fn compute(name: &str, word: &str, a: &[f64], degrees: bool) -> f64 {
    let x = a.first().copied().unwrap_or(f64::NAN);
    let y = a.get(1).copied();
    let trig = |x: f64| if degrees { turn(x) } else { x.sin_cos() };
    match name {
        "min" => a.iter().copied().reduce(min).unwrap_or(f64::NAN),
        "max" => a.iter().copied().reduce(max).unwrap_or(f64::NAN),
        "clamp" => max(x, min(a[1], a[2])),
        "round" => round(word, x, y.unwrap_or(1.0)),
        "mod" => modulo(x, y.unwrap_or(1.0), true),
        "rem" => modulo(x, y.unwrap_or(1.0), false),
        "sin" => trig(x).0,
        "cos" => trig(x).1,
        "tan" => {
            let (s, c) = trig(x);
            if degrees && c == 0.0 { f64::INFINITY.copysign(s) } else { s / c }
        }
        "asin" => x.asin().to_degrees(),
        "acos" => x.acos().to_degrees(),
        "atan" => x.atan().to_degrees(),
        "atan2" => x.atan2(y.unwrap_or(1.0)).to_degrees(),
        "pow" if x.is_nan() || y.is_some_and(f64::is_nan) => f64::NAN,
        "pow" if x.abs() == 1.0 && y.is_some_and(f64::is_infinite) => f64::NAN,
        "pow" => x.powf(y.unwrap_or(1.0)),
        "sqrt" => x.sqrt(),
        "hypot" if a.len() == 1 => x.abs(),
        "hypot" if a.iter().any(|v| v.is_nan()) => f64::NAN,
        "hypot" => a.iter().fold(0.0, |s: f64, v| s.hypot(*v)),
        "log" if y == Some(1.0) => f64::NAN,
        "log" => y.map_or_else(|| x.ln(), |b| x.ln() / b.ln() + 0.0),
        "exp" => x.exp(),
        "abs" => x.abs(),
        "sign" if x == 0.0 || x.is_nan() => x,
        "sign" => x.signum(),
        "progress" => {
            let (from, to) = (a[1], a[2]);
            let p = if from != to {
                (x - from) / (to - from)
            } else if x == from {
                0.0
            } else {
                f64::INFINITY.copysign(x - from)
            };
            if word == "no-clamp" { p } else { max(0.0, min(p, 1.0)) }
        }
        _ => f64::NAN,
    }
}

/// The unit of what a function gives, for arguments with one unit.
fn result_unit(name: &str, unit: &Unit) -> Unit {
    match name {
        "sin" | "cos" | "tan" | "pow" | "sqrt" | "log" | "exp" | "sign" | "progress" => Unit::None,
        "asin" | "acos" | "atan" | "atan2" => Unit::Dimension("deg".into()),
        _ => unit.clone(),
    }
}

/// `clamp()` with `none` is one of its simpler relatives.
fn plain_clamp(name: &'static str, mut args: Vec<Node>) -> (&'static str, Vec<Node>) {
    let none = |n: &Node| matches!(n, Node::Word("none"));
    if name != "clamp" || !args.iter().any(none) {
        return (name, args);
    }
    let name = match (none(&args[0]), none(&args[2])) {
        (true, true) => "calc",
        (true, false) => "min",
        _ => "max",
    };
    args.retain(|a| !none(a));
    (name, args)
}

// ---- simplification ----------------------------------------------------

impl Node {
    pub(crate) fn percent(v: f64) -> Node {
        Node::Value(v, Unit::Percent)
    }
    pub(crate) fn px(v: f64) -> Node {
        Node::Value(v, Unit::Dimension("px".into()))
    }

    /// Works out as much as can be known. With units, that is everything
    /// but what depends on percentages.
    pub fn simplify(self, cx: Option<&Units>) -> Node {
        match self {
            Node::Value(v, Unit::Dimension(u)) => {
                let n = canonical(v, &u);
                match (&n, cx) {
                    (Node::Value(_, unit), Some(cx)) if !is_canonical(unit) => match cx.to_px(1.0, &u) {
                        Some(per) => Node::px(v * exact(per)),
                        None => n,
                    },
                    _ => n,
                }
            }
            Node::Value(..) | Node::Word(_) => self,
            Node::Anchor(a) => Node::Anchor(a.map(|n| n.simplify(cx))),
            Node::Negate(n) => match n.simplify(cx) {
                Node::Value(v, u) => Node::Value(-v, u),
                Node::Negate(n) => *n,
                Node::Sum(mut l) if l.iter().all(|n| matches!(n, Node::Value(..))) => {
                    l.iter_mut().for_each(|n| if let Node::Value(v, _) = n { *v = -*v });
                    Node::Sum(l)
                }
                n => Node::Negate(Box::new(n)),
            },
            Node::Invert(n) => match n.simplify(cx) {
                Node::Value(v, Unit::None) => Node::Value(1.0 / v, Unit::None),
                Node::Invert(n) => *n,
                n => Node::Invert(Box::new(n)),
            },
            Node::Sum(l) => simple_sum(l.into_iter().map(|n| n.simplify(cx)).collect()),
            Node::Product(l) => simple_product(l.into_iter().map(|n| n.simplify(cx)).collect()),
            Node::Call(name, args) => {
                if let Some(cx) = cx.filter(|_| name.starts_with("sibling")) {
                    let n = if name == "sibling-index" { cx.sibling.0 } else { cx.sibling.1 };
                    return Node::Value(n as f64, Unit::None);
                }
                let args: Vec<Node> = args.into_iter().map(|n| n.simplify(cx)).collect();
                simple_call(name, args)
            }
        }
    }

    /// The value for a percentage basis, once lengths are in pixels.
    pub fn resolve(&self, basis: f64) -> f64 {
        match self {
            Node::Value(v, Unit::Percent) => v / 100.0 * basis,
            Node::Value(v, _) => *v,
            Node::Word(_) => 0.0,
            Node::Anchor(a) => a.fallback.as_ref().map_or(0.0, |n| n.resolve(basis)),
            Node::Negate(n) => -n.resolve(basis),
            Node::Invert(n) => 1.0 / n.resolve(basis),
            Node::Sum(l) => l.iter().map(|n| n.resolve(basis)).sum(),
            Node::Product(l) => l.iter().map(|n| n.resolve(basis)).product(),
            Node::Call(name, args) => {
                let word = args.iter().find_map(|a| if let Node::Word(w) = a { Some(*w) } else { None }).unwrap_or("");
                let values: Vec<f64> = args.iter().filter(|a| !matches!(a, Node::Word(_))).map(|a| a.resolve(basis)).collect();
                compute(name, word, &values, args.iter().any(Node::is_angle))
            }
        }
    }
    fn is_angle(&self) -> bool {
        match self {
            Node::Value(_, Unit::Dimension(u)) => &**u == "deg",
            Node::Call("asin" | "acos" | "atan" | "atan2", _) => true,
            Node::Call(name, l) => result_unit(name, &Unit::Percent) != Unit::None && l.iter().any(Node::is_angle),
            Node::Sum(l) => l.iter().any(Node::is_angle),
            Node::Product(l) => l.iter().filter(|n| n.is_angle()).count() % 2 == 1,
            Node::Negate(n) | Node::Invert(n) => n.is_angle(),
            Node::Word(_) | Node::Value(..) | Node::Anchor(_) => false,
        }
    }
    fn any(&self, f: &dyn Fn(f64, &Unit) -> bool) -> bool {
        match self {
            Node::Value(v, u) => f(*v, u),
            Node::Word(_) => false,
            Node::Anchor(a) => a.fallback.as_ref().is_some_and(|n| n.any(f)),
            Node::Negate(n) | Node::Invert(n) => n.any(f),
            Node::Sum(l) | Node::Product(l) | Node::Call(_, l) => l.iter().any(|n| n.any(f)),
        }
    }
    /// Whether nothing about the element is needed to work it out.
    pub(crate) fn is_known(&self) -> bool {
        match self {
            Node::Value(_, u) => match u {
                Unit::Dimension(d) => matches!(canonical(1.0, d), Node::Value(_, u) if is_canonical(&u)),
                _ => true,
            },
            Node::Word(w) => !NAMED.contains(w),
            Node::Anchor(_) => false,
            Node::Negate(n) | Node::Invert(n) => n.is_known(),
            Node::Call(name, _) if name.starts_with("sibling") => false,
            Node::Sum(l) | Node::Product(l) | Node::Call(_, l) => l.iter().all(Node::is_known),
        }
    }
    /// Puts numbers in the places of the words for them.
    pub(crate) fn with_values(self, values: &[(&'static str, f64)]) -> Node {
        let all = |l: Vec<Node>| l.into_iter().map(|n| n.with_values(values)).collect();
        match self {
            Node::Word(w) => match values.iter().find(|v| v.0 == w) {
                Some(v) => Node::Value(if v.1.is_nan() { 0.0 } else { v.1 }, Unit::None),
                None => self,
            },
            Node::Negate(n) => Node::Negate(n.with_values(values).into()),
            Node::Invert(n) => Node::Invert(n.with_values(values).into()),
            Node::Sum(l) => Node::Sum(all(l)),
            Node::Product(l) => Node::Product(all(l)),
            Node::Call(name, l) => Node::Call(name, all(l)),
            n => n,
        }
    }
    pub fn has_anchor(&self) -> bool {
        match self {
            Node::Anchor(_) => true,
            Node::Value(..) | Node::Word(_) => false,
            Node::Negate(n) | Node::Invert(n) => n.has_anchor(),
            Node::Sum(l) | Node::Product(l) | Node::Call(_, l) => l.iter().any(Node::has_anchor),
        }
    }
    /// The same with other anchors.
    pub fn with_anchors(&self, f: &mut dyn FnMut(&Anchored) -> Anchored) -> Node {
        let mut all = |l: &[Node]| l.iter().map(|n| n.with_anchors(f)).collect::<Vec<_>>();
        match self {
            Node::Sum(l) => Node::Sum(all(l)),
            Node::Product(l) => Node::Product(all(l)),
            Node::Call(name, l) => Node::Call(name, all(l)),
            Node::Negate(n) => Node::Negate(n.with_anchors(f).into()),
            Node::Invert(n) => Node::Invert(n.with_anchors(f).into()),
            Node::Anchor(a) => Node::Anchor(f(a).into()),
            n => n.clone(),
        }
    }
    /// The same with what `find` knows about anchors. Nothing if something is not known.
    pub fn settled(&self, find: &mut dyn FnMut(&Anchored) -> Option<f32>) -> Option<Node> {
        let mut all = |l: &[Node]| l.iter().map(|n| n.settled(find)).collect::<Option<Vec<_>>>();
        Some(match self {
            Node::Sum(l) => Node::Sum(all(l)?),
            Node::Product(l) => Node::Product(all(l)?),
            Node::Call(name, l) => Node::Call(name, all(l)?),
            Node::Negate(n) => Node::Negate(n.settled(find)?.into()),
            Node::Invert(n) => Node::Invert(n.settled(find)?.into()),
            Node::Anchor(a) => match find(a) {
                Some(v) => Node::px(v as f64),
                None => a.fallback.as_ref()?.settled(find)?,
            },
            n => n.clone(),
        })
    }
    pub fn has_percent(&self) -> bool {
        self.any(&|_, u| *u == Unit::Percent)
    }
}

fn simple_sum(l: Vec<Node>) -> Node {
    let mut out: Vec<Node> = Vec::new();
    let mut stack: Vec<Node> = l.into_iter().rev().collect();
    while let Some(n) = stack.pop() {
        match n {
            Node::Sum(l) => stack.extend(l.into_iter().rev()),
            Node::Value(v, u) => {
                let same = out.iter_mut().find_map(|o| match o {
                    Node::Value(w, x) if *x == u => Some(w),
                    _ => None,
                });
                match same {
                    Some(w) => *w += v,
                    None => out.push(Node::Value(v, u)),
                }
            }
            n => out.push(n),
        }
    }
    if out.len() == 1 { out.remove(0) } else { Node::Sum(out) }
}

fn simple_product(l: Vec<Node>) -> Node {
    let mut factor = 1.0;
    let mut numbers = 0;
    let mut out: Vec<Node> = Vec::new();
    let mut stack: Vec<Node> = l.into_iter().rev().collect();
    while let Some(n) = stack.pop() {
        match n {
            Node::Product(l) => stack.extend(l.into_iter().rev()),
            Node::Negate(n) => {
                factor = -factor;
                numbers += 1;
                stack.push(*n);
            }
            Node::Value(v, Unit::None) => {
                factor *= v;
                numbers += 1;
            }
            n => out.push(n),
        }
    }
    // Units that cancel each other out.
    let part = |n: &Node| match n {
        Node::Value(v, u) if is_canonical(u) => Some((*v, u.clone(), 1)),
        Node::Invert(n) => match &**n {
            Node::Value(v, u) if is_canonical(u) => Some((*v, u.clone(), -1)),
            _ => None,
        },
        _ => None,
    };
    if let Some(l) = out.iter().map(part).collect::<Option<Vec<_>>>().filter(|l| l.len() > 1) {
        let mut powers: Vec<(Unit, i32)> = Vec::new();
        for (_, u, p) in &l {
            match powers.iter_mut().find(|x| x.0 == *u) {
                Some(x) => x.1 += p,
                None => powers.push((u.clone(), *p)),
            }
        }
        powers.retain(|p| p.1 != 0);
        let v = l.iter().filter(|x| x.2 > 0).fold(factor, |v, x| v * x.0);
        let v = l.iter().filter(|x| x.2 < 0).fold(v, |v, x| v / x.0);
        match &powers[..] {
            [] => return Node::Value(v, Unit::None),
            [(u, 1)] => return Node::Value(v, u.clone()),
            _ => {}
        }
    }
    if out.is_empty() {
        return Node::Value(factor, Unit::None);
    }
    if numbers > 0 && out.len() == 1 {
        match &mut out[0] {
            Node::Value(v, _) => {
                *v *= factor;
                return out.remove(0);
            }
            Node::Sum(l) if l.iter().all(|n| matches!(n, Node::Value(..))) => {
                for n in l.iter_mut() {
                    if let Node::Value(v, _) = n {
                        *v *= factor;
                    }
                }
                return out.remove(0);
            }
            _ => {}
        }
    }
    // The only thing with a unit takes the numbers in.
    let mut whole = out.iter_mut().filter(|n| matches!(n, Node::Value(..) | Node::Invert(_)));
    if let (true, Some(Node::Value(v, _)), None) = (numbers > 0, whole.next(), whole.next()) {
        *v *= factor;
        numbers = 0;
    }
    if numbers > 0 {
        out.insert(0, Node::Value(factor, Unit::None));
    }
    if out.len() == 1 { out.remove(0) } else { Node::Product(out) }
}

fn simple_call(name: &'static str, args: Vec<Node>) -> Node {
    if args.is_empty() {
        return Node::Call(name, args);
    }
    let (name, mut args) = plain_clamp(name, args);
    if name == "calc" {
        return args.remove(0);
    }
    if matches!(name, "min" | "max") {
        // Those with the same unit can be compared already.
        let mut out: Vec<Node> = Vec::new();
        for a in args {
            if let Node::Value(v, u) = &a {
                let same = out.iter_mut().find_map(|o| match o {
                    Node::Value(w, x) if x == u && *u != Unit::Percent => Some(w),
                    _ => None,
                });
                if let Some(w) = same {
                    *w = if name == "min" { min(*w, *v) } else { max(*w, *v) };
                    continue;
                }
            }
            out.push(a);
        }
        return if out.len() == 1 { out.remove(0) } else { Node::Call(name, out) };
    }
    if matches!(args.first(), Some(Node::Word("nearest"))) {
        args.remove(0);
    }
    if args.iter().any(|a| matches!(a, Node::Word(w) if NAMED.contains(w))) {
        return Node::Call(name, args);
    }
    let word = if let Some(Node::Word(w)) = args.first() { *w } else { "" };
    let mut unit: Option<Unit> = None;
    let mut values = Vec::new();
    for a in args.iter().filter(|a| !matches!(a, Node::Word(_))) {
        match a {
            Node::Value(v, u) if unit.as_ref().is_none_or(|x| x == u) => {
                unit = Some(u.clone());
                values.push(*v);
            }
            _ => return Node::Call(name, args),
        }
    }
    let unit = unit.unwrap_or(Unit::None);
    // The signs of percentages depend on what they are of.
    let known = match unit {
        Unit::Percent => name == "progress",
        _ => is_canonical(&unit) || name == "clamp",
    };
    if !known {
        return Node::Call(name, args);
    }
    let degrees = matches!(&unit, Unit::Dimension(u) if &**u == "deg");
    Node::Value(compute(name, word, &values, degrees), result_unit(name, &unit))
}

// ---- text --------------------------------------------------------------

fn value_text(v: f64, u: &Unit) -> String {
    let n = if v.is_nan() { "NaN".to_string() } else { num(v as f32) };
    let unit = match u {
        Unit::None => "",
        Unit::Percent => "%",
        Unit::Dimension(u) => u,
    };
    if v.is_finite() || unit.is_empty() { n + unit } else { format!("{n} * 1{unit}") }
}
/// Numbers come first, then percentages, then units by name.
fn sorted(l: &[Node]) -> Vec<&Node> {
    let rank = |n: &Node| match n {
        Node::Value(_, Unit::None) => 0,
        Node::Value(_, Unit::Percent) => 1,
        Node::Value(..) => 2,
        _ => 3,
    };
    let mut l: Vec<&Node> = l.iter().collect();
    l.sort_by(|a, b| match (a, b) {
        (Node::Value(_, Unit::Dimension(a)), Node::Value(_, Unit::Dimension(b))) => a.cmp(b),
        (a, b) => rank(a).cmp(&rank(b)),
    });
    l
}
/// Without the parentheses around it.
fn bare(n: &Node) -> String {
    let s = tree_text(n);
    match n {
        Node::Sum(_) | Node::Product(_) | Node::Negate(_) | Node::Invert(_) => s[1..s.len() - 1].to_string(),
        _ => s,
    }
}
fn tree_text(n: &Node) -> String {
    match n {
        Node::Value(v, u) => value_text(*v, u),
        Node::Word(w) => w.to_string(),
        Node::Anchor(a) => a.text(),
        Node::Call(name, args) => {
            let mut out = format!("{name}(");
            for (i, a) in args.iter().enumerate() {
                if matches!(a, Node::Value(v, _) if *v == 0.0 && v.is_sign_negative()) {
                    out.push('-');
                }
                out += &bare(a);
                if i + 1 < args.len() {
                    out += if matches!(a, Node::Word("no-clamp")) { " " } else { ", " };
                }
            }
            out + ")"
        }
        Node::Negate(n) => format!("(-1 * {})", tree_text(n)),
        Node::Invert(n) => format!("(1 / {})", tree_text(n)),
        Node::Sum(l) => {
            let mut out = String::from("(");
            for (i, n) in sorted(l).into_iter().enumerate() {
                out += &match n {
                    _ if i == 0 => tree_text(n),
                    Node::Negate(n) => format!(" - {}", tree_text(n)),
                    Node::Value(v, u) if *v < 0.0 => format!(" - {}", value_text(-v, u)),
                    n => format!(" + {}", tree_text(n)),
                };
            }
            out + ")"
        }
        Node::Product(l) => {
            let mut out = String::from("(");
            for (i, n) in sorted(l).into_iter().enumerate() {
                out += &match n {
                    _ if i == 0 => tree_text(n),
                    Node::Invert(n) => format!(" / {}", tree_text(n)),
                    n => format!(" * {}", tree_text(n)),
                };
            }
            out + ")"
        }
    }
}

impl Node {
    /// The text of a simplified calculation. Computed values need no
    /// function around a single number.
    pub fn text(&self, computed: bool) -> String {
        match self {
            Node::Value(v, u) if computed && v.is_finite() => value_text(*v, u),
            Node::Call(..) | Node::Word(_) | Node::Anchor(_) => tree_text(self),
            _ => format!("calc({})", bare(self)),
        }
    }
}

/// What `calc-size()` starts from.
pub(crate) enum Start {
    Word(String),
    Length(Node),
    Nested(Box<(Start, Node)>),
}

/// Reads a `calc-size()` function: what it starts from and what it makes of
/// that. Words are not checked.
pub(crate) fn calc_size(c: &mut Cursor) -> Option<(Start, Node)> {
    let Some(Token::Function(f)) = c.peek() else { return None };
    f.eq_ignore_ascii_case("calc-size").then_some(())?;
    let mut inner = c.enter()?;
    let c = &mut inner;
    let length = |(n, k): (Node, Kind)| (k.of_lengths() == Kind::of(LENGTH)).then_some(n);
    let start = match c.peek()? {
        Token::Ident(_) => Start::Word(c.ident()?),
        Token::Function(f) if f.eq_ignore_ascii_case("calc-size") => Start::Nested(calc_size(c)?.into()),
        _ => Start::Length(length(value(c)?)?),
    };
    c.eat(&Token::Comma).then_some(())?;
    let any = matches!(&start, Start::Word(w) if w == "any");
    let made = length(with_names(if any { &[] } else { &["size"] }, || sum(c))?)?;
    c.done().then_some((start, made))
}
impl Node {
    /// Puts something in the place of `size`.
    pub(crate) fn of_size(&self, size: &Node) -> Node {
        let all = |l: &[Node]| l.iter().map(|n| n.of_size(size)).collect();
        match self {
            Node::Word("size") => size.clone(),
            Node::Negate(n) => Node::Negate(n.of_size(size).into()),
            Node::Invert(n) => Node::Invert(n.of_size(size).into()),
            Node::Sum(l) => Node::Sum(all(l)),
            Node::Product(l) => Node::Product(all(l)),
            Node::Call(name, l) => Node::Call(name, all(l)),
            n => n.clone(),
        }
    }
    /// How many parts there are.
    pub(crate) fn count(&self) -> usize {
        match self {
            Node::Value(..) | Node::Word(_) | Node::Anchor(_) => 1,
            Node::Negate(n) | Node::Invert(n) => 1 + n.count(),
            Node::Sum(l) | Node::Product(l) | Node::Call(_, l) => 1 + l.iter().map(Node::count).sum::<usize>(),
        }
    }
    /// The same for a known size, worked out.
    pub fn sized(&self, size: f32, basis: f32) -> f32 {
        length(&self.of_size(&Node::px(size as f64)), basis)
    }
    /// The text inside of a function.
    pub(crate) fn inner(&self) -> String {
        bare(self)
    }
    pub(crate) fn times(self, f: f32) -> Node {
        Node::Product(vec![Node::Value(exact(f), Unit::None), self])
    }
    /// `self * a + other * b`.
    pub(crate) fn weigh(self, a: f32, other: Node, b: f32) -> Node {
        let part = |n: Node, f: f64| match n {
            Node::Value(v, u) => Node::Value(v * f, u),
            Node::Product(mut l) if matches!(l[0], Node::Value(_, Unit::None)) => {
                let Node::Value(v, _) = l.remove(0) else { unreachable!() };
                match (v * f == 1.0, l.len()) {
                    (true, 1) => l.remove(0),
                    (true, _) => Node::Product(l),
                    _ => {
                        l.insert(0, Node::Value(v * f, Unit::None));
                        Node::Product(l)
                    }
                }
            }
            n => Node::Product(vec![Node::Value(f, Unit::None), n]),
        };
        let (x, y) = if a == 1.0 && b == 1.0 { (self, other) } else { (part(self, exact(a)), part(other, exact(b))) };
        match (x, y) {
            (Node::Value(v, u), Node::Value(w, x)) if u == x => Node::Value(v + w, u),
            (x, y @ Node::Value(..)) => Node::Sum(vec![y, x]),
            (x, y) => Node::Sum(vec![x, y]),
        }
    }
}
fn calc_size_text((start, made): (Start, Node)) -> String {
    let start = match start {
        Start::Word(w) => w,
        Start::Length(n) => n.simplify(None).text(true),
        Start::Nested(n) => calc_size_text(*n),
    };
    format!("calc-size({start}, {})", made.simplify(None).inner())
}

/// The canonical text of a value that is a math function.
pub fn specified(t: &[Token]) -> Option<String> {
    let mut c = Cursor::new(t, Units::default());
    if matches!(&t[0], Token::Function(f) if f.eq_ignore_ascii_case("calc-size")) {
        return calc_size(&mut c).filter(|_| c.done()).map(calc_size_text);
    }
    let (n, _) = parse(&mut c)?;
    if !c.done() {
        return None;
    }
    let n = n.simplify(None);
    let text = n.text(false);
    // Only functions that compare lengths need no `calc()` that is given.
    let calc = matches!(&t[0], Token::Function(f) if f.to_ascii_lowercase().ends_with("calc"));
    Some(match n {
        Node::Call(name, _) if calc && !matches!(name, "min" | "max" | "clamp" | "round" | "hypot" | "abs" | "mod" | "rem" | "sibling-index" | "sibling-count") => format!("calc({text})"),
        _ => text,
    })
}

/// A value with its math functions worked out.
pub(crate) fn settle(value: &[Token], units: &Units) -> Vec<Token> {
    let mut out = Vec::with_capacity(value.len());
    let mut i = 0;
    while i < value.len() {
        if starts_math(value.get(i)) {
            let end = block_end(value, i);
            let mut c = Cursor::new(&value[i..(end + 1).min(value.len())], *units);
            if let Some((n, _)) = parse(&mut c) {
                match n.simplify(Some(units)) {
                    Node::Value(v, u) => {
                        let most = if matches!(&u, Unit::Dimension(u) if &**u == "s") { 1e9 } else { LARGEST };
                        out.extend(tokenize(&Node::Value(tame(v, most) as f64, u).text(true)));
                    }
                    n => out.extend(tokenize(&n.text(true))),
                }
                i = end + 1;
                continue;
            }
        }
        out.push(value[i].clone());
        i += 1;
    }
    out
}

// ---- results -----------------------------------------------------------

/// What lengths may be at most. Larger ones are taken for this.
pub(crate) const LARGEST: f64 = 33_554_428.0;

fn tame(v: f64, most: f64) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(-most, most) as f32 }
}

/// Resolves a calculated length.
pub fn length(n: &Node, basis: f32) -> f32 {
    tame(n.resolve(basis as f64), LARGEST)
}

impl From<&Lp> for Node {
    fn from(l: &Lp) -> Node {
        let percent = |pct: f32| Node::Value(exact(pct * 100.0), Unit::Percent);
        match l {
            Lp::Linear { px, .. } if !l.has_pct() => Node::px(exact(*px)),
            Lp::Linear { px, pct } if *px == 0.0 => percent(*pct),
            Lp::Linear { px, pct } => Node::Sum(vec![percent(*pct), Node::px(exact(*px))]),
            Lp::Expr(e) => match &**e {
                LpExpr::Min(l) => Node::Call("min", l.iter().map(Node::from).collect()),
                LpExpr::Max(l) => Node::Call("max", l.iter().map(Node::from).collect()),
                LpExpr::Add(a, b) => Node::Sum(vec![a.into(), b.into()]),
                LpExpr::Scale(a, f) => Node::Product(vec![Node::Value(exact(*f), Unit::None), a.into()]),
                LpExpr::Math(n) => n.clone(),
            },
        }
    }
}

pub(crate) fn to_lp(n: Node) -> Lp {
    if n.any(&|v, _| v.is_nan()) {
        return Lp::ZERO;
    }
    let term = |n: &Node| match n {
        Node::Value(v, Unit::Percent) => Some((0.0, tame(*v, LARGEST) / 100.0)),
        Node::Value(v, _) => Some((tame(*v, LARGEST), 0.0)),
        _ => None,
    };
    let linear = match &n {
        Node::Sum(l) if l.len() == 2 => {
            if let [Node::Value(a, _), Node::Value(b, _)] = l[..] {
                if a.is_infinite() && b == -a {
                    return Lp::ZERO;
                }
            }
            term(&l[0]).zip(term(&l[1])).map(|(a, b)| (a.0 + b.0, a.1 + b.1))
        }
        n => term(n),
    };
    match linear {
        Some((px, pct)) if pct == 0.0 && n.has_percent() => Lp::Linear { px, pct: -0.0 },
        Some((px, pct)) => Lp::Linear { px, pct },
        None => Lp::Expr(Rc::new(LpExpr::Math(n))),
    }
}

/// The value of the math function at the cursor.
pub(crate) fn calculate(c: &mut Cursor) -> Option<Calc> {
    let units = c.units;
    let (n, kind) = parse(c)?;
    let n = n.simplify(Some(&units));
    if kind == Kind::of(LENGTH) || kind == Kind::of(PERCENT) {
        return Some(Calc::Len(to_lp(n)));
    }
    // A percentage of a length may be meant.
    if kind.0[PERCENT] != 0 && kind.of_lengths() == Kind::of(LENGTH) {
        return Some(Calc::Len(to_lp(n)));
    }
    // Nothing else is known to take percentages of anything.
    let Node::Value(v, _) = n else { return None };
    let whole = |v| tame(v, f32::MAX as f64);
    let base = (0..PERCENT).find(|&b| kind == Kind::of(b));
    Some(match base {
        None if kind == Kind::NUMBER => Calc::Num(whole(v)),
        Some(ANGLE) => Calc::Angle(if v.is_finite() { v as f32 } else { 0.0 }),
        Some(TIME) => Calc::Time(tame(v, 1e9)),
        Some(FREQUENCY) => Calc::Frequency(whole(v)),
        Some(RESOLUTION) => Calc::Resolution(whole(v)),
        Some(FLEX) => Calc::Flex(whole(v)),
        _ => return None,
    })
}

/// Whether a calculation without words gives a percentage.
pub(crate) fn gives_percent(n: &Node) -> bool {
    gives(&tokenize(&n.text(false)), "%")
}

/// Whether a value is a single math function that gives a number (`""`), a
/// percentage (`"%"`) or something with a unit like the given one.
pub fn gives(t: &[Token], unit: &str) -> bool {
    // Nothing has a percentage of a time or of an angle.
    if matches!(unit, "s" | "deg") && t.iter().any(|t| matches!(t, Token::Percentage(_))) {
        return false;
    }
    let mut c = Cursor::new(t, Units::default());
    let wanted = match unit {
        "" => Kind::NUMBER,
        "%" => Kind::of(PERCENT),
        u => base_of(u).map_or(Kind::NUMBER, Kind::of),
    };
    parse(&mut c).is_some_and(|(_, k)| c.done() && k == wanted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specified_text() {
        let is = |css: &str, out: &str| assert_eq!(specified(&tokenize(css)).unwrap_or_default(), out, "{css}");
        is("calc(1vh + 2px + 3%)", "calc(3% + 2px + 1vh)");
        is("calc(2 * (.2 * min(1em, 1px)) + 1px)", "calc(1px + (0.4 * min(1em, 1px)))");
        is("calc(1px - max(0px, (max(1em, 1px) - 1px) / 2))", "calc(1px - max(0px, 0.5 * (-1px + max(1em, 1px))))");
        is("calc(100px / (2 - 2))", "calc(infinity * 1px)");
        is("clamp(none, 33px, 30px)", "calc(30px)");
        is("round(up, 23px, 10px)", "calc(30px)");
        is("calc(100px * 3deg / 1deg)", "calc(300px)");
        is("min(1px, 2)", "");
        is("calc(1px+ 2px)", "");
        is("sin(30deg)", "calc(0.5)");
    }
}
