//! Values of the properties that change how a box is composited: filters,
//! blending, clipping to shapes, and the finer points of masks (Filter
//! Effects 1, Compositing 1, CSS Masking 1, CSS Shapes 1 and 2). The computed
//! style keeps them as tokens; most elements have none of them.

use crate::cssom::{lp, num};
use crate::parser::trim;
use crate::properties::{position, sides};
use crate::selector::split_commas;
use crate::style::ComputedStyle;
use crate::tokenizer::{tokenize, Token};
use crate::values::{Calc, Color, Cursor as Cur, Lp, Units};
use std::rc::Rc;

/// The name that the root element has for view transitions if the page says
/// nothing about it. Scripts see `root`.
pub const ROOT_NAME: &str = "-rustium-root";
/// A property of the box that shows the view transition of an element: it is
/// not a part of the contents.
pub const APART: &str = "-rustium-apart";
/// The same for one that animations make a stacking context.
pub const STACKED: &str = "-rustium-stacked";

#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
    Blur(f32),
    Brightness(f32),
    Contrast(f32),
    /// Offset, blur and colour; `None` is `currentcolor`.
    DropShadow(f32, f32, f32, Option<Color>),
    Grayscale(f32),
    /// In degrees.
    HueRotate(f32),
    Invert(f32),
    Opacity(f32),
    Saturate(f32),
    Sepia(f32),
    /// A reference to an SVG filter.
    Url(Rc<str>),
}

/// Whether the next token is a number below zero.
fn negative(c: &Cur) -> bool {
    matches!(c.peek(), Some(Token::Dimension(n, _) | Token::Percentage(n) | Token::Number(n)) if *n < 0.0)
}

/// A `<filter-value-list>`; `none` is an empty one.
pub fn filters(value: &[Token], units: Units) -> Option<Vec<Filter>> {
    filters_in(value, units, false)
}
/// The same, where sums can be `beyond` what the functions take.
fn filters_in(value: &[Token], units: Units, beyond: bool) -> Option<Vec<Filter>> {
    let mut c = Cur::new(value, units);
    if c.eat_ident("none") {
        return c.done().then(Vec::new);
    }
    let mut out = Vec::new();
    while !c.done() {
        if let Some(Token::Url(u)) = c.peek() {
            out.push(Filter::Url(u.clone()));
            c.bump();
            continue;
        }
        let Some(Token::Function(f)) = c.peek() else { return None };
        let f = f.to_ascii_lowercase();
        let mut a = c.enter()?;
        // A number or percentage, 1 if left out.
        let amount = |a: &mut Cur, max: f32| -> Option<f32> {
            if a.done() {
                return Some(1.0);
            }
            if beyond {
                return a.number();
            }
            if negative(a) {
                return None;
            }
            match a.calc_value()? {
                Calc::Num(n) => Some(n.clamp(0.0, max)),
                Calc::Len(Lp::Linear { px: 0.0, pct }) => Some(pct.clamp(0.0, max)),
                _ => None,
            }
        };
        const ANY: f32 = f32::INFINITY;
        out.push(match f.as_str() {
            "blur" if a.done() => Filter::Blur(0.0),
            "blur" if beyond => Filter::Blur(a.length()?),
            "blur" if negative(&a) => return None,
            "blur" => Filter::Blur(a.length()?.max(0.0)),
            "brightness" => Filter::Brightness(amount(&mut a, ANY)?),
            "contrast" => Filter::Contrast(amount(&mut a, ANY)?),
            "saturate" => Filter::Saturate(amount(&mut a, ANY)?),
            "grayscale" => Filter::Grayscale(amount(&mut a, 1.0)?),
            "invert" => Filter::Invert(amount(&mut a, 1.0)?),
            "opacity" => Filter::Opacity(amount(&mut a, 1.0)?),
            "sepia" => Filter::Sepia(amount(&mut a, 1.0)?),
            "hue-rotate" => {
                let plain = matches!(a.peek(), Some(Token::Number(n)) if *n != 0.0);
                Filter::HueRotate(if a.done() { 0.0 } else { a.angle().filter(|_| !plain)? })
            }
            "drop-shadow" => {
                let mut color = a.color();
                let (x, y) = (a.length()?, a.length()?);
                if negative(&a) && !beyond {
                    return None;
                }
                let blur = a.length().unwrap_or(0.0);
                if color.is_none() {
                    color = a.color();
                }
                Filter::DropShadow(x, y, if beyond { blur } else { blur.max(0.0) }, color.flatten())
            }
            "url" => match a.bump()? {
                Token::String(u) => Filter::Url(u.clone()),
                _ => return None,
            },
            _ => return None,
        });
        if !a.done() {
            return None;
        }
    }
    (!out.is_empty()).then_some(out)
}

fn filter_text(l: &[Filter], current: Option<Color>) -> String {
    let one = |f: &Filter| match f {
        Filter::Blur(v) => format!("blur({}px)", num(*v)),
        Filter::Brightness(v) => format!("brightness({})", num(*v)),
        Filter::Contrast(v) => format!("contrast({})", num(*v)),
        Filter::Grayscale(v) => format!("grayscale({})", num(*v)),
        Filter::HueRotate(v) => format!("hue-rotate({}deg)", num(*v)),
        Filter::Invert(v) => format!("invert({})", num(*v)),
        Filter::Opacity(v) => format!("opacity({})", num(*v)),
        Filter::Saturate(v) => format!("saturate({})", num(*v)),
        Filter::Sepia(v) => format!("sepia({})", num(*v)),
        Filter::DropShadow(x, y, b, c) => {
            let c = c.or(current).map_or("currentcolor".to_string(), crate::cssom::color);
            format!("drop-shadow({c} {}px {}px {}px)", num(*x), num(*y), num(*b))
        }
        Filter::Url(u) => format!("url(\"{u}\")"),
    };
    if l.is_empty() { "none".into() } else { l.iter().map(one).collect::<Vec<_>>().join(" ") }
}

/// The same function with no effect, for lists of different lengths.
fn idle(f: &Filter) -> Option<Filter> {
    Some(match f {
        Filter::Blur(_) => Filter::Blur(0.0),
        Filter::Brightness(_) => Filter::Brightness(1.0),
        Filter::Contrast(_) => Filter::Contrast(1.0),
        Filter::Opacity(_) => Filter::Opacity(1.0),
        Filter::Saturate(_) => Filter::Saturate(1.0),
        Filter::DropShadow(..) => Filter::DropShadow(0.0, 0.0, 0.0, Some(Color::TRANSPARENT)),
        Filter::Grayscale(_) => Filter::Grayscale(0.0),
        Filter::HueRotate(_) => Filter::HueRotate(0.0),
        Filter::Invert(_) => Filter::Invert(0.0),
        Filter::Sepia(_) => Filter::Sepia(0.0),
        Filter::Url(_) => return None,
    })
}

/// `a * x + b * y`, function by function.
fn blend_filters(a: &[Filter], b: &[Filter], x: f32, y: f32, mix: &dyn Fn(Color, Color) -> Color) -> Option<Vec<Filter>> {
    (0..a.len().max(b.len()))
        .map(|i| {
            let p = a.get(i).cloned().or_else(|| idle(&b[i]))?;
            let q = b.get(i).cloned().or_else(|| idle(&a[i]))?;
            // Sums count from the value that has no effect.
            let rest = 1.0 - x - y;
            let v = |p: f32, q: f32, zero: f32| p * x + q * y + zero * rest;
            // Only what is shown has limits, and not a sum on the way there.
            let sum = rest.abs() > 1e-3;
            let within = |v: f32, most: f32| if sum { v } else { v.clamp(0.0, most) };
            let part = |p: f32, q: f32| within(v(p, q, 0.0), 1.0);
            const ANY: f32 = f32::INFINITY;
            Some(match (p, q) {
                (Filter::Blur(p), Filter::Blur(q)) => Filter::Blur(within(v(p, q, 0.0), ANY)),
                (Filter::Brightness(p), Filter::Brightness(q)) => Filter::Brightness(within(v(p, q, 1.0), ANY)),
                (Filter::Contrast(p), Filter::Contrast(q)) => Filter::Contrast(within(v(p, q, 1.0), ANY)),
                (Filter::Saturate(p), Filter::Saturate(q)) => Filter::Saturate(within(v(p, q, 1.0), ANY)),
                (Filter::Opacity(p), Filter::Opacity(q)) => Filter::Opacity(within(v(p, q, 1.0), 1.0)),
                (Filter::HueRotate(p), Filter::HueRotate(q)) => Filter::HueRotate(v(p, q, 0.0)),
                (Filter::Grayscale(p), Filter::Grayscale(q)) => Filter::Grayscale(part(p, q)),
                (Filter::Invert(p), Filter::Invert(q)) => Filter::Invert(part(p, q)),
                (Filter::Sepia(p), Filter::Sepia(q)) => Filter::Sepia(part(p, q)),
                (Filter::DropShadow(a, b, c, d), Filter::DropShadow(e, f, g, h)) => {
                    let color = mix(d.unwrap_or(Color::BLACK), h.unwrap_or(Color::BLACK));
                    Filter::DropShadow(v(a, e, 0.0), v(b, f, 0.0), within(v(c, g, 0.0), ANY), Some(color))
                }
                (p, q) if p == q => p,
                _ => return None,
            })
        })
        .collect()
}

/// The box that a shape's lengths refer to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefBox {
    /// Through the middle of the border.
    Half,
    Margin,
    Border,
    Padding,
    Content,
    Fill,
    Stroke,
    View,
}

/// How far a circle or ellipse reaches.
#[derive(Clone, Debug, PartialEq)]
pub enum Reach {
    Closest,
    Farthest,
    ClosestCorner,
    FarthestCorner,
    Size(Lp),
}

#[derive(Clone, Debug, PartialEq)]
pub enum BasicShape {
    /// Distances from the edges and corner radii.
    Inset([Lp; 4], [(Lp, Lp); 4]),
    Circle(Reach, Option<(Lp, Lp)>),
    Ellipse(Reach, Reach, Option<(Lp, Lp)>),
    /// The number is the radius of its corners.
    Polygon { even_odd: bool, round: f32, points: Vec<(Lp, Lp)> },
    Path { even_odd: bool, data: Rc<str> },
    Shape { even_odd: bool, from: (Lp, Lp), steps: Vec<Step> },
}

/// A command of `shape()`.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    /// The letter of the command in path data.
    pub kind: char,
    /// Points are relative to where the command starts.
    pub by: bool,
    /// The end point comes first. Control points say what they relate to:
    /// the start `s`, the end `e` or the origin `o` of the box. An arc has its
    /// radii here, a second time if both were given.
    pub points: Vec<((Lp, Lp), char)>,
    /// Of an arc: clockwise, large, and its angle.
    pub arc: (bool, bool, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClipPath {
    /// `None` clips to the box alone.
    pub shape: Option<BasicShape>,
    pub area: RefBox,
}

const BOXES: [(&str, RefBox); 8] = [
    ("half-border-box", RefBox::Half),
    ("border-box", RefBox::Border),
    ("margin-box", RefBox::Margin),
    ("padding-box", RefBox::Padding),
    ("content-box", RefBox::Content),
    ("fill-box", RefBox::Fill),
    ("stroke-box", RefBox::Stroke),
    ("view-box", RefBox::View),
];

fn ref_box(c: &mut Cur) -> Option<RefBox> {
    c.attempt(|c| {
        let k = c.ident()?;
        BOXES.iter().find(|b| b.0 == k).map(|b| b.1)
    })
}

/// `border-radius` in its short form, with vertical radii after a slash.
/// The exponent of a corner's curve as a power of two, from its shape:
/// 1 is round, 0 straight, and without end square one way or the other.
pub fn corner_shape(t: &[Token]) -> Option<f32> {
    Some(match t {
        [Token::Ident(k)] => match &*k.to_ascii_lowercase() {
            "round" => 1.0,
            "scoop" => -1.0,
            "bevel" => 0.0,
            "notch" => f32::NEG_INFINITY,
            "square" => f32::INFINITY,
            "squircle" => 2.0,
            _ => return None,
        },
        [Token::Function(f), rest @ .., Token::CloseParen] if f.eq_ignore_ascii_case("superellipse") => match crate::parser::trim(rest) {
            [Token::Ident(k)] if k.eq_ignore_ascii_case("infinity") => f32::INFINITY,
            [Token::Ident(k)] if k.eq_ignore_ascii_case("-infinity") => f32::NEG_INFINITY,
            v => {
                let mut c = Cur::new(v, Units::default());
                c.number().filter(|_| c.done())?
            }
        },
        _ => return None,
    })
}
pub(crate) fn corner_tokens(k: f32) -> Rc<[Token]> {
    let v = if k.is_finite() { Token::Number(k) } else { Token::Ident(if k > 0.0 { "infinity".into() } else { "-infinity".into() }) };
    [Token::Function("superellipse".into()), v, Token::CloseParen].into()
}
/// Between two shapes, by how far the middle of the curve is from the corner.
pub(crate) fn blend_corners(a: f32, b: f32, x: f32, y: f32) -> f32 {
    let middle = |k: f32| {
        let v = 0.5f64.powf(0.5f64.powf(k.abs() as f64));
        if k < 0.0 { 1.0 - v } else { v }
    };
    let m = middle(a) * x as f64 + middle(b) * y as f64;
    let k = |m: f64| (0.5f64.ln() / m.ln()).log2() as f32;
    if m >= 1.0 {
        f32::INFINITY
    } else if m <= 0.0 {
        f32::NEG_INFINITY
    } else if m >= 0.5 {
        k(m)
    } else {
        -k(1.0 - m)
    }
}

pub fn round_corners(c: &mut Cur) -> Option<[(Lp, Lp); 4]> {
    let length = |c: &mut Cur| if negative(c) { None } else { c.lp().map(least) };
    let x = sides(c, length)?;
    let y = if c.eat(&Token::Delim('/')) { sides(c, length)? } else { x.clone() };
    Some(std::array::from_fn(|i| (x[i].clone(), y[i].clone())))
}

const SQUARE: [(Lp, Lp); 4] = [const { (Lp::ZERO, Lp::ZERO) }; 4];

/// A length that is not less than nothing.
pub(crate) fn least(l: Lp) -> Lp {
    match l {
        Lp::Linear { px, pct: 0.0 } if px < 0.0 => Lp::ZERO.add(l.scale(0.0)),
        Lp::Linear { px: 0.0, pct } if pct < 0.0 => Lp::pct(0.0),
        l => l,
    }
}

/// `100% - a - b`.
fn rest(a: &Lp, b: &Lp) -> Lp {
    Lp::pct(1.0).add(a.clone().scale(-1.0)).add(b.clone().scale(-1.0))
}

fn fill_rule(c: &mut Cur) -> bool {
    let odd = c.eat_ident("evenodd");
    if odd || c.eat_ident("nonzero") {
        c.eat(&Token::Comma);
    }
    odd
}

fn basic_shape(c: &mut Cur) -> Option<BasicShape> {
    let Some(Token::Function(f)) = c.peek() else { return None };
    let f = f.to_ascii_lowercase();
    let mut a = c.enter()?;
    let c = &mut a;
    let round = |c: &mut Cur| if c.eat_ident("round") { round_corners(c) } else { Some(SQUARE) };
    let reach = |c: &mut Cur| {
        if negative(c) {
            return None;
        }
        if let Some(l) = c.lp() {
            return Some(Reach::Size(least(l)));
        }
        c.attempt(|c| match c.ident()?.as_str() {
            "closest-side" => Some(Reach::Closest),
            "farthest-side" => Some(Reach::Farthest),
            "closest-corner" => Some(Reach::ClosestCorner),
            "farthest-corner" => Some(Reach::FarthestCorner),
            _ => None,
        })
    };
    let at = |c: &mut Cur| if c.eat_ident("at") { position(c).map(Some) } else { Some(None) };
    let shape = match f.as_str() {
        "inset" => {
            let mut v = vec![c.lp()?];
            while v.len() < 4 {
                let Some(l) = c.lp() else { break };
                v.push(l);
            }
            let get = |i: usize, alt: usize| v.get(i).or(v.get(alt)).unwrap_or(&v[0]).clone();
            BasicShape::Inset([v[0].clone(), get(1, 0), get(2, 0), get(3, 1)], round(c)?)
        }
        "xywh" => {
            let (x, y) = (c.lp()?, c.lp()?);
            let mut side = || if negative(c) { None } else { c.lp() };
            let (w, h) = (side()?, side()?);
            BasicShape::Inset([y.clone(), rest(&x, &w), rest(&y, &h), x], round(c)?)
        }
        "rect" => {
            let mut e: [Option<Lp>; 4] = Default::default();
            for v in &mut e {
                *v = if c.eat_ident("auto") { None } else { Some(c.lp()?) };
            }
            let [t, r, b, l] = e;
            let far = |v: Option<Lp>| v.map_or(Lp::pct(0.0), |v| rest(&v, &Lp::ZERO));
            BasicShape::Inset([t.unwrap_or(Lp::pct(0.0)), far(r), far(b), l.unwrap_or(Lp::pct(0.0))], round(c)?)
        }
        "circle" => BasicShape::Circle(reach(c).unwrap_or(Reach::Closest), at(c)?),
        "ellipse" => match reach(c) {
            Some(x) => {
                let y = reach(c).unwrap_or(if matches!(x, Reach::Size(_)) { Reach::Closest } else { x.clone() });
                BasicShape::Ellipse(x, y, at(c)?)
            }
            None => BasicShape::Ellipse(Reach::Closest, Reach::Closest, at(c)?),
        },
        "polygon" => {
            let even_odd = c.eat_ident("evenodd");
            let ruled = even_odd || c.eat_ident("nonzero");
            let rounded = c.eat_ident("round");
            let round = if rounded { c.length()?.max(0.0) } else { 0.0 };
            if ruled || rounded {
                c.eat(&Token::Comma);
            }
            let mut points = Vec::new();
            loop {
                points.push((c.lp()?, c.lp()?));
                if !c.eat(&Token::Comma) {
                    break;
                }
            }
            BasicShape::Polygon { even_odd, round, points }
        }
        "path" => {
            let even_odd = fill_rule(c);
            let Token::String(data) = c.bump()? else { return None };
            // Data that does not begin with a move is an error.
            if !data.trim_start().starts_with(['m', 'M']) {
                return None;
            }
            BasicShape::Path { even_odd, data: data.clone() }
        }
        "shape" => shape_steps(c)?,
        _ => return None,
    };
    c.done().then_some(shape)
}

fn shape_steps(c: &mut Cur) -> Option<BasicShape> {
    let even_odd = c.eat_ident("evenodd");
    if !even_odd {
        c.eat_ident("nonzero");
    }
    c.eat_ident("from").then_some(())?;
    // A pair of lengths, or a position.
    let point = |c: &mut Cur| c.attempt(|c| Some((c.lp()?, c.lp()?))).or_else(|| c.attempt(position));
    let from = point(c)?;
    let mut steps = Vec::new();
    while c.eat(&Token::Comma) {
        let name = c.ident()?;
        let mut step = Step { kind: 'z', by: false, points: Vec::new(), arc: (false, false, 0.0) };
        if name == "close" {
            steps.push(step);
            continue;
        }
        step.by = match c.ident()?.as_str() {
            "by" => true,
            "to" => false,
            _ => return None,
        };
        let by = step.by;
        let control = |c: &mut Cur| {
            let p = point(c)?;
            let mut base = if by { 's' } else { 'o' };
            if c.eat_ident("from") {
                base = match c.ident()?.as_str() {
                    "start" => 's',
                    "end" => 'e',
                    "origin" => 'o',
                    _ => return None,
                };
            }
            Some((p, base))
        };
        match name.as_str() {
            "hline" | "vline" => {
                step.kind = name.chars().next()?;
                let v = match c.lp() {
                    Some(v) => v,
                    None => Lp::pct(match c.ident()?.as_str() {
                        "left" | "top" | "x-start" | "y-start" => 0.0,
                        "center" => 0.5,
                        "right" | "bottom" | "x-end" | "y-end" => 1.0,
                        _ => return None,
                    }),
                };
                step.points.push(((v.clone(), v), 'o'));
            }
            "move" | "line" => {
                step.kind = if name == "move" { 'm' } else { 'l' };
                step.points.push((point(c)?, 'o'));
            }
            "curve" => {
                step.points.push((point(c)?, 'o'));
                c.eat_ident("with").then_some(())?;
                step.points.push(control(c)?);
                step.kind = 'q';
                if c.eat(&Token::Delim('/')) {
                    step.points.push(control(c)?);
                    step.kind = 'c';
                }
            }
            "smooth" => {
                step.points.push((point(c)?, 'o'));
                step.kind = 't';
                if c.eat_ident("with") {
                    step.points.push(control(c)?);
                    step.kind = 's';
                }
            }
            "arc" => {
                step.kind = 'a';
                step.points.push((point(c)?, 'o'));
                while let Some(k) = c.ident() {
                    match k.as_str() {
                        "of" => {
                            let x = c.lp()?;
                            let y = c.lp();
                            let both = y.is_some();
                            let r = (x.clone(), y.unwrap_or(x));
                            step.points.push((r.clone(), 'o'));
                            if both {
                                step.points.push((r, 'o'));
                            }
                        }
                        "cw" => step.arc.0 = true,
                        "ccw" => step.arc.0 = false,
                        "large" => step.arc.1 = true,
                        "small" => step.arc.1 = false,
                        "rotate" => step.arc.2 = c.angle()?,
                        _ => return None,
                    }
                }
                (step.points.len() > 1).then_some(())?;
            }
            _ => return None,
        }
        steps.push(step);
    }
    Some(BasicShape::Shape { even_odd, from, steps })
}

/// A `clip-path` other than `none` and references to elements.
pub fn clip_path(value: &[Token], units: Units) -> Option<ClipPath> {
    let mut c = Cur::new(value, units);
    let mut area = ref_box(&mut c);
    let shape = if c.done() { None } else { Some(basic_shape(&mut c)?) };
    if area.is_none() {
        area = ref_box(&mut c);
    }
    let some = shape.is_some() || area.is_some();
    (c.done() && some).then(|| ClipPath { shape, area: area.unwrap_or(RefBox::Border) })
}

/// The shapes in `border-shape`. A single one is in the middle of the border,
/// and two are its edges.
pub fn border_shape(value: &[Token], units: Units) -> Option<(ClipPath, Option<ClipPath>)> {
    let mut c = Cur::new(value, units);
    let mut all = Vec::new();
    while !c.done() && all.len() < 2 {
        let shape = basic_shape(&mut c)?;
        all.push((shape, ref_box(&mut c)));
    }
    if !c.done() {
        return None;
    }
    let mut all = all.into_iter();
    let one = |(shape, area): (BasicShape, Option<RefBox>), usual| ClipPath { shape: Some(shape), area: area.unwrap_or(usual) };
    Some(match (all.next()?, all.next()) {
        (a, None) => (one(a, RefBox::Half), None),
        (a, Some(b)) => (one(a, RefBox::Border), Some(one(b, RefBox::Padding))),
    })
}

fn border_shape_text((a, b): &(ClipPath, Option<ClipPath>)) -> String {
    // The usual box of `clip-path` is another one.
    let one = |c: &ClipPath, usual: RefBox| {
        let shape = clip_path_text(&ClipPath { area: RefBox::Border, ..c.clone() });
        let area = BOXES.iter().find(|b| b.1 == c.area && c.area != usual).map_or("", |b| b.0);
        format!("{shape} {area}").trim_end().to_string()
    };
    match b {
        None => one(a, RefBox::Half),
        Some(b) => format!("{} {}", one(a, RefBox::Border), one(b, RefBox::Padding)),
    }
}

/// A position by itself.
pub fn place(value: &[Token]) -> Option<(Lp, Lp)> {
    let mut c = Cur::new(value, Units::default());
    position(&mut c).filter(|_| c.done())
}

/// The shape in `shape-outside`, which refers to the margin box unless it
/// says otherwise. The flag is for the box half way through the border.
pub fn float_area(value: &[Token]) -> Option<(ClipPath, bool)> {
    let half = |t: &Token| t.is_ident("half-border-box");
    let rest: Vec<Token> = value.iter().filter(|t| !half(t)).cloned().collect();
    if rest.len() < value.len() {
        let rest = crate::parser::trim(&rest);
        let shape = if rest.is_empty() { None } else { clip_path(rest, Units::default())?.shape };
        return Some((ClipPath { shape, area: RefBox::Border }, true));
    }
    let named = value.iter().any(|t| matches!(t, Token::Ident(k) if BOXES.iter().any(|b| k.eq_ignore_ascii_case(b.0))));
    let mut p = clip_path(value, Units::default())?;
    if !named {
        p.area = RefBox::Margin;
    }
    Some((p, false))
}

fn pair_text(p: &(Lp, Lp)) -> String {
    format!("{} {}", lp(&p.0), lp(&p.1))
}

fn step_text(s: &Step) -> String {
    let name = match s.kind {
        'z' => return "close".into(),
        'm' => "move",
        'l' => "line",
        'h' => "hline",
        'v' => "vline",
        'a' => "arc",
        's' | 't' => "smooth",
        _ => "curve",
    };
    let end = &s.points[0].0;
    let end = if matches!(s.kind, 'h' | 'v') { lp(&end.0) } else { pair_text(end) };
    let mut out = format!("{name} {} {end}", if s.by { "by" } else { "to" });
    if s.kind == 'a' {
        let r = &s.points[1].0;
        out += &format!(" of {}", if s.points.len() == 2 { lp(&r.0) } else { pair_text(r) });
        out += if s.arc.0 { " cw" } else { "" };
        out += if s.arc.1 { " large" } else { "" };
        if s.arc.2 != 0.0 {
            out += &format!(" rotate {}deg", num(s.arc.2));
        }
        return out;
    }
    for (i, (p, base)) in s.points[1..].iter().enumerate() {
        out += if i == 0 { " with " } else { " / " };
        out += &pair_text(p);
        if *base != if s.by { 's' } else { 'o' } {
            out += match base {
                's' => " from start",
                'e' => " from end",
                _ => " from origin",
            };
        }
    }
    out
}

fn clip_path_text(p: &ClipPath) -> String {
    shape_text(p, RefBox::Border)
}

/// A shape with its box, unless that is the `usual` one.
fn shape_text(p: &ClipPath, usual: RefBox) -> String {
    let four = |v: [String; 4]| {
        let n = if v[3] != v[1] { 4 } else if v[2] != v[0] { 3 } else if v[1] != v[0] { 2 } else { 1 };
        v[..n].join(" ")
    };
    let reach = |r: &Reach| match r {
        Reach::Closest => "closest-side".to_string(),
        Reach::Farthest => "farthest-side".into(),
        Reach::ClosestCorner => "closest-corner".into(),
        Reach::FarthestCorner => "farthest-corner".into(),
        Reach::Size(l) => lp(l),
    };
    let words = |l: &[String]| l.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" ");
    let at = |p: &Option<(Lp, Lp)>| p.as_ref().map_or(String::new(), |p| format!("at {}", pair_text(p)));
    let rule = |odd: bool| if odd { "evenodd, " } else { "" };
    let shape = p.shape.as_ref().map_or(String::new(), |s| match s {
        BasicShape::Inset(e, r) => {
            let edges = four([0, 1, 2, 3].map(|i| lp(&e[i])));
            let (x, y) = ([0, 1, 2, 3].map(|i| lp(&r[i].0)), [0, 1, 2, 3].map(|i| lp(&r[i].1)));
            if *r == SQUARE {
                format!("inset({edges})")
            } else if x == y {
                format!("inset({edges} round {})", four(x))
            } else {
                format!("inset({edges} round {} / {})", four(x), four(y))
            }
        }
        BasicShape::Circle(r, p) => {
            let r = if *r == Reach::Closest { String::new() } else { reach(r) };
            format!("circle({})", words(&[r, at(p)]))
        }
        BasicShape::Ellipse(x, y, p) => {
            let plain = (x, y) == (&Reach::Closest, &Reach::Closest);
            let r = if plain { String::new() } else { format!("{} {}", reach(x), reach(y)) };
            format!("ellipse({})", words(&[r, at(p)]))
        }
        BasicShape::Polygon { even_odd, round, points } => {
            let mut how = if *even_odd { "evenodd".to_string() } else { String::new() };
            if *round > 0.0 {
                how += &format!("{}round {}px", if *even_odd { " " } else { "" }, num(*round));
            }
            how += if how.is_empty() { "" } else { ", " };
            format!("polygon({how}{})", points.iter().map(pair_text).collect::<Vec<_>>().join(", "))
        }
        BasicShape::Path { even_odd, data } => {
            // `shape-outside` has no relative commands.
            let list = crate::path::parse(data);
            let data = if usual == RefBox::Margin { crate::path::text(&crate::path::absolute(&list)) } else { data.to_string() };
            format!("path({}\"{data}\")", rule(*even_odd))
        }
        BasicShape::Shape { even_odd, from, steps } => {
            let steps: String = steps.iter().map(|s| format!(", {}", step_text(s))).collect();
            format!("shape({}from {}{steps})", if *even_odd { "evenodd " } else { "" }, pair_text(from))
        }
    });
    let area = BOXES.iter().find(|b| b.1 == p.area).map_or("", |b| b.0);
    let area = if p.shape.is_some() && p.area == usual { "" } else { area };
    words(&[shape, area.into()])
}

/// Path data as the commands of `shape()`.
fn as_steps(p: &BasicShape) -> Option<BasicShape> {
    let BasicShape::Path { even_odd, data } = p else { return None };
    let list = crate::path::parse(data);
    let ((_, first), rest) = list.split_first()?;
    let at = |v: &[f32]| (Lp::px(v[0]), Lp::px(v[1]));
    let steps = rest.iter().map(|(kind, v)| {
        let by = kind.is_ascii_lowercase();
        let kind = kind.to_ascii_lowercase();
        let base = if by { 's' } else { 'o' };
        let points = match kind {
            'z' => Vec::new(),
            'h' | 'v' => vec![((Lp::px(v[0]), Lp::px(v[0])), 'o')],
            'a' => vec![(at(&v[5..]), 'o'), (at(v), 'o'), (at(v), 'o')],
            _ => {
                let end = v.len() - 2;
                let controls = v[..end].chunks_exact(2).map(|p| (at(p), base));
                std::iter::once((at(&v[end..]), 'o')).chain(controls).collect()
            }
        };
        let arc = if kind == 'a' { (v[4] != 0.0, v[3] != 0.0, v[2]) } else { (false, false, 0.0) };
        Step { kind, by: by && kind != 'z', points, arc }
    });
    Some(BasicShape::Shape { even_odd: *even_odd, from: at(first), steps: steps.collect() })
}

/// What a box moves along with `offset-path: ray()`.
#[derive(Clone, Debug, PartialEq)]
struct Ray {
    angle: f32,
    size: String,
    contain: bool,
    at: Option<(Lp, Lp)>,
    area: RefBox,
}

fn ray(value: &[Token], units: Units) -> Option<Ray> {
    let mut c = Cur::new(value, units);
    let mut area = ref_box(&mut c);
    if !matches!(c.peek(), Some(Token::Function(f)) if f.eq_ignore_ascii_case("ray")) {
        return None;
    }
    let mut a = c.enter()?;
    let (mut angle, mut size, mut contain, mut at) = (None, "closest-side".to_string(), false, None);
    while !a.done() {
        if let Some(v) = a.attempt(|a| a.angle()) {
            angle = Some(v);
        } else if a.eat_ident("contain") {
            contain = true;
        } else if a.eat_ident("at") {
            at = Some(position(&mut a)?);
        } else {
            size = a.ident()?;
        }
    }
    area = area.or_else(|| ref_box(&mut c));
    let angle = angle.filter(|_| c.done())?;
    Some(Ray { angle, size, contain, at, area: area.unwrap_or(RefBox::Border) })
}

fn ray_text(r: &Ray) -> String {
    let mut out = format!("ray({}deg", num(r.angle));
    if r.size != "closest-side" {
        out += &format!(" {}", r.size);
    }
    out += if r.contain { " contain" } else { "" };
    if let Some(p) = &r.at {
        out += &format!(" at {}", pair_text(p));
    }
    let area = BOXES.iter().find(|b| b.1 == r.area && r.area != RefBox::Border).map_or(String::new(), |b| format!(" {}", b.0));
    out + ")" + &area
}

/// Whether `offset-rotate` follows the path, and the angle added to that.
fn turning(value: &[Token], units: Units) -> Option<(bool, f32)> {
    let mut c = Cur::new(value, units);
    let (mut auto, mut turn) = (false, 0.0);
    while !c.done() {
        if c.eat_ident("auto") {
            auto = true;
        } else if c.eat_ident("reverse") {
            auto = true;
            turn += 180.0;
        } else {
            turn += c.angle()?;
        }
    }
    Some((auto, turn))
}

fn turning_text((auto, turn): (bool, f32)) -> String {
    format!("{}{}deg", if auto { "auto " } else { "" }, num(turn))
}

/// The shape in `shape-outside` with its box.
fn outside(value: &[Token], units: Units) -> Option<ClipPath> {
    let named = value.iter().any(|t| matches!(t, Token::Ident(k) if BOXES.iter().any(|b| k.eq_ignore_ascii_case(b.0))));
    let mut p = clip_path(value, units)?;
    if !named {
        p.area = RefBox::Margin;
    }
    Some(p)
}

fn one_length(value: &[Token], units: Units) -> Option<Lp> {
    let mut c = Cur::new(value, units);
    c.lp().filter(|_| c.done())
}

fn blend_clip(a: &ClipPath, b: &ClipPath, x: f32, y: f32) -> Option<ClipPath> {
    let m = |p: &Lp, q: &Lp| p.clone().scale(x).add(q.clone().scale(y));
    let two = |p: &(Lp, Lp), q: &(Lp, Lp)| (m(&p.0, &q.0), m(&p.1, &q.1));
    let reach = |p: &Reach, q: &Reach| match (p, q) {
        (Reach::Size(p), Reach::Size(q)) => Some(Reach::Size(least(m(p, q)))),
        _ => None,
    };
    let half = || (Lp::pct(0.5), Lp::pct(0.5));
    let at = |p: &Option<(Lp, Lp)>, q: &Option<(Lp, Lp)>| {
        (p.is_some() || q.is_some()).then(|| two(p.as_ref().unwrap_or(&half()), q.as_ref().unwrap_or(&half())))
    };
    if a.area != b.area {
        return None;
    }
    // Path data and `shape()` are the same thing said differently.
    let (mut p, mut q) = (a.shape.clone()?, b.shape.clone()?);
    match (&p, &q) {
        (BasicShape::Path { .. }, BasicShape::Shape { .. }) => p = as_steps(&p)?,
        (BasicShape::Shape { .. }, BasicShape::Path { .. }) => q = as_steps(&q)?,
        _ => {}
    }
    let shape = match (&p, &q) {
        (BasicShape::Inset(e, r), BasicShape::Inset(f, s)) => {
            BasicShape::Inset(std::array::from_fn(|i| m(&e[i], &f[i])), std::array::from_fn(|i| {
                let (x, y) = two(&r[i], &s[i]);
                (least(x), least(y))
            }))
        }
        (BasicShape::Circle(r, p), BasicShape::Circle(s, q)) => BasicShape::Circle(reach(r, s)?, at(p, q)),
        (BasicShape::Ellipse(r, s, p), BasicShape::Ellipse(t, u, q)) => {
            BasicShape::Ellipse(reach(r, t)?, reach(s, u)?, at(p, q))
        }
        (BasicShape::Polygon { even_odd, round, points: p }, BasicShape::Polygon { even_odd: o, round: s, points: q }) => {
            (even_odd == o && p.len() == q.len()).then_some(())?;
            BasicShape::Polygon { even_odd: *o, round: (round * x + s * y).max(0.0), points: p.iter().zip(q).map(|(p, q)| two(p, q)).collect() }
        }
        (BasicShape::Path { even_odd, data: p }, BasicShape::Path { even_odd: o, data: q }) => {
            (even_odd == o).then_some(())?;
            BasicShape::Path { even_odd: *o, data: crate::path::blend(p, q, x, y)?.into() }
        }
        (BasicShape::Shape { even_odd, from, steps }, BasicShape::Shape { even_odd: o, from: g, steps: t }) => {
            (even_odd == o && steps.len() == t.len()).then_some(())?;
            let steps = steps.iter().zip(t).map(|(s, t)| {
                let fits = (s.kind, s.by, s.points.len()) == (t.kind, t.by, t.points.len())
                    && s.points.iter().zip(&t.points).all(|(p, q)| p.1 == q.1);
                let points = s.points.iter().zip(&t.points).map(|(p, q)| (two(&p.0, &q.0), p.1)).collect();
                // Between different arcs it is the large and the clockwise one.
                let flag = |a: bool, b: bool| a as u8 as f32 * x + b as u8 as f32 * y > 0.0;
                let arc = (flag(s.arc.0, t.arc.0), flag(s.arc.1, t.arc.1), s.arc.2 * x + t.arc.2 * y);
                fits.then_some(Step { kind: s.kind, by: s.by, points, arc })
            });
            BasicShape::Shape { even_odd: *o, from: two(from, g), steps: steps.collect::<Option<_>>()? }
        }
        _ => return None,
    };
    Some(ClipPath { shape: Some(shape), area: a.area })
}

const BLENDS: [&str; 17] = [
    "normal", "multiply", "screen", "overlay", "darken", "lighten", "color-dodge", "color-burn", "hard-light",
    "soft-light", "difference", "exclusion", "hue", "saturation", "color", "luminosity", "plus-lighter",
];

/// Checks a value of one of the properties here. The outer option is empty
/// for other properties, the inner one for values that are wrong. What comes
/// back is the computed value.
pub fn settle(name: &str, value: &[Token], units: Units, current: Option<Color>) -> Option<Option<String>> {
    let value = trim(value);
    let pick = |l: &[&'static str], t: &[Token]| match trim(t) {
        [Token::Ident(k)] => l.iter().find(|x| k.eq_ignore_ascii_case(x)).copied(),
        _ => None,
    };
    let word = |l: &[&'static str]| pick(l, value).map(String::from);
    let list = |l: &[&'static str]| {
        let all = split_commas(value).into_iter().map(|t| pick(l, t)).collect::<Option<Vec<_>>>();
        all.map(|l| l.join(", "))
    };
    Some(match name {
        "filter" | "backdrop-filter" => filters(value, units).map(|f| filter_text(&f, current)),
        "clip-path" => match value {
            [Token::Ident(k)] if k.eq_ignore_ascii_case("none") => Some("none".into()),
            [Token::Url(_), ..] => Some(crate::cssom::serialize(name, value)),
            [Token::Function(f), ..] if f.eq_ignore_ascii_case("url") => Some(crate::cssom::serialize(name, value)),
            _ => clip_path(value, units).map(|c| clip_path_text(&c)),
        },
        "border-shape" => match value {
            [Token::Ident(k)] if k.eq_ignore_ascii_case("none") => Some("none".into()),
            _ => border_shape(value, units).map(|c| border_shape_text(&c)),
        },
        "shape-outside" => match value {
            [Token::Ident(k)] if k.eq_ignore_ascii_case("none") => Some("none".into()),
            _ => match outside(value, units) {
                Some(p) => Some(shape_text(&p, RefBox::Margin)),
                // An image.
                None => return None,
            },
        },
        "shape-margin" => one_length(value, units).map(|l| crate::cssom::lp(&least(l))),
        "shape-image-threshold" => {
            let mut c = Cur::new(value, units);
            let v = match c.calc_value()? {
                Calc::Num(n) => n,
                Calc::Len(Lp::Linear { pct, .. }) => pct,
                _ => return Some(None),
            };
            c.done().then(|| num(v.clamp(0.0, 1.0)))
        }
        "offset-path" => match value {
            [Token::Ident(k)] if k.eq_ignore_ascii_case("none") => Some("none".into()),
            _ if ray(value, units).is_some() => ray(value, units).map(|r| ray_text(&r)),
            _ => match clip_path(value, units) {
                Some(p) => Some(clip_path_text(&p)),
                None => Some(crate::cssom::serialize(name, value)),
            },
        },
        "offset-rotate" => turning(value, units).map(turning_text),
        "offset-position" | "offset-anchor" => match value {
            [Token::Ident(k)] if k.eq_ignore_ascii_case("auto") || k.eq_ignore_ascii_case("normal") => Some(k.to_ascii_lowercase()),
            _ => {
                let mut c = Cur::new(value, units);
                position(&mut c).filter(|_| c.done()).map(|p| pair_text(&p))
            }
        },
        "border-image-slice" | "border-image-width" | "border-image-outset" => return crate::border_image::settled(value, units).map(Some),
        "border-image-source" if current.is_some() && !matches!(value, [Token::Function(f), ..] if f.contains("image")) => {
            let mut c = Cur::new(value, units);
            return crate::properties::image(&mut c).filter(|_| c.done()).zip(current).map(|(i, now)| Some(crate::cssom::image(&i, now)));
        }
        "mix-blend-mode" => word(&BLENDS),
        "clip" => match value {
            [Token::Ident(k)] if k.eq_ignore_ascii_case("auto") => Some("auto".into()),
            [Token::Function(f), ..] if f.eq_ignore_ascii_case("rect") => clip_edges(value, units).map(|e| {
                let one = |v: &Option<f32>| v.map_or("auto".into(), |v| num(v) + "px");
                format!("rect({})", e.iter().map(one).collect::<Vec<_>>().join(", "))
            }),
            _ => None,
        },
        "background-blend-mode" => list(&BLENDS[..16]),
        "isolation" => word(&["auto", "isolate"]),
        "mask-composite" => list(&["add", "subtract", "intersect", "exclude"]),
        "mask-mode" => list(&["match-source", "alpha", "luminance"]),
        "mask-type" => word(&["luminance", "alpha"]),
        "backface-visibility" => word(&["visible", "hidden"]),
        "transform-style" => word(&["flat", "preserve-3d"]),
        "transform-box" => word(&["content-box", "border-box", "fill-box", "stroke-box", "view-box"]),
        "perspective" => {
            let mut c = Cur::new(value, units);
            if c.eat_ident("none") {
                c.done().then(|| "none".into())
            } else if negative(&c) {
                None
            } else {
                c.length().filter(|_| c.done()).map(|v| num(v.max(0.0)) + "px")
            }
        }
        "perspective-origin" => {
            let mut c = Cur::new(value, units);
            position(&mut c).filter(|_| c.done()).map(|p| pair_text(&p))
        }
        _ => return None,
    })
}

/// The value between two others, for the properties here that have one.
pub fn blend(name: &str, a: &[Token], b: &[Token], x: f32, y: f32, mix: &dyn Fn(Color, Color) -> Color) -> Option<Rc<[Token]>> {
    let units = Units::default();
    let s = match name {
        "filter" | "backdrop-filter" => filter_text(&blend_filters(&filters_in(a, units, true)?, &filters_in(b, units, true)?, x, y, mix)?, None),
        "d" => {
            let data = |t: &[Token]| match t {
                [Token::Function(f), Token::String(d), ..] if f.eq_ignore_ascii_case("path") => Some(d.to_string()),
                _ => None,
            };
            format!("path(\"{}\")", crate::path::blend(&data(a)?, &data(b)?, x, y)?)
        }
        "clip-path" => clip_path_text(&blend_clip(&clip_path(a, units)?, &clip_path(b, units)?, x, y)?),
        "shape-outside" => shape_text(&blend_clip(&outside(a, units)?, &outside(b, units)?, x, y)?, RefBox::Margin),
        "border-image-slice" | "border-image-width" | "border-image-outset" => crate::border_image::between(a, b, x, y)?,
        "shape-margin" => crate::cssom::lp(&least(one_length(a, units)?.scale(x).add(one_length(b, units)?.scale(y)))),
        "offset-distance" => crate::cssom::lp(&one_length(a, units)?.scale(x).add(one_length(b, units)?.scale(y))),
        "shape-image-threshold" => match (a, b) {
            ([Token::Number(a)], [Token::Number(b)]) => num((a * x + b * y).clamp(0.0, 1.0)),
            _ => return None,
        },
        "offset-path" => match (ray(a, units), ray(b, units)) {
            (Some(p), Some(q)) => {
                if (&p.size, p.contain, p.area, p.at.is_some()) != (&q.size, q.contain, q.area, q.at.is_some()) {
                    return None;
                }
                let m = |p: Lp, q: Lp| p.scale(x).add(q.scale(y));
                let at = p.at.zip(q.at).map(|(p, q)| (m(p.0, q.0), m(p.1, q.1)));
                ray_text(&Ray { angle: p.angle * x + q.angle * y, at, ..q })
            }
            _ => clip_path_text(&blend_clip(&clip_path(a, units)?, &clip_path(b, units)?, x, y)?),
        },
        "offset-rotate" => {
            let (p, q) = (turning(a, units)?, turning(b, units)?);
            (p.0 == q.0).then_some(())?;
            turning_text((p.0, p.1 * x + q.1 * y))
        }
        "offset-position" | "offset-anchor" => {
            let (p, q) = (place(a)?, place(b)?);
            let m = |p: Lp, q: Lp| p.scale(x).add(q.scale(y));
            pair_text(&(m(p.0, q.0), m(p.1, q.1)))
        }
        "border-shape" => {
            let ((a, c), (b, d)) = (border_shape(a, units)?, border_shape(b, units)?);
            let inner = match (c, d) {
                (Some(c), Some(d)) => Some(blend_clip(&c, &d, x, y)?),
                (None, None) => None,
                // A single shape is both edges at once.
                (c, d) => Some(blend_clip(c.as_ref().unwrap_or(&a), d.as_ref().unwrap_or(&b), x, y)?),
            };
            border_shape_text(&(blend_clip(&a, &b, x, y)?, inner))
        }
        _ => return None,
    };
    Some(tokenize(&s).into())
}

/// The edges in `rect()`, with commas between all of them or none.
fn clip_edges(value: &[Token], units: Units) -> Option<[Option<f32>; 4]> {
    let mut c = Cur::new(value, units);
    let mut a = c.enter()?;
    let mut out = [None; 4];
    let mut commas = 0;
    for (i, v) in out.iter_mut().enumerate() {
        commas += (i > 0 && a.eat(&Token::Comma)) as i32;
        *v = if a.eat_ident("auto") { None } else { Some(a.length()?) };
    }
    (a.done() && c.done() && matches!(commas, 0 | 3)).then_some(out)
}

const CONTAINED: [&str; 4] = ["paint", "layout", "strict", "content"];

fn has(v: &[Token], words: &[&str]) -> bool {
    v.iter().any(|t| words.iter().any(|w| t.is_ident(w)))
}

impl ComputedStyle {
    fn filter_list(&self, name: &str) -> Vec<Filter> {
        self.raw(name).and_then(|v| filters(v, Units::default())).unwrap_or_default()
    }
    pub fn filters(&self) -> Vec<Filter> {
        if self.raw.is_empty() { Vec::new() } else { self.filter_list("filter") }
    }
    pub fn backdrop_filters(&self) -> Vec<Filter> {
        if self.raw.is_empty() { Vec::new() } else { self.filter_list("backdrop-filter") }
    }
    /// The shapes of the corners, from the top left one clockwise.
    pub fn corner_shapes(&self) -> [f32; 4] {
        const NAMES: [&str; 4] = ["corner-top-left-shape", "corner-top-right-shape", "corner-bottom-right-shape", "corner-bottom-left-shape"];
        NAMES.map(|n| self.raw(n).and_then(|t| corner_shape(t)).unwrap_or(1.0))
    }

    /// The edges given to `clip`, from the top left corner; it only applies to
    /// boxes that are positioned absolutely.
    pub fn clip_rect(&self) -> Option<[Option<f32>; 4]> {
        if self.raw.is_empty() || !self.is_out_of_flow() {
            return None;
        }
        clip_edges(self.raw("clip")?, Units::default())
    }
    pub fn border_shape(&self) -> Option<(ClipPath, Option<ClipPath>)> {
        if self.raw.is_empty() { None } else { border_shape(self.raw("border-shape")?, Units::default()) }
    }
    pub fn clip_path(&self) -> Option<ClipPath> {
        if self.raw.is_empty() { None } else { clip_path(self.raw("clip-path")?, Units::default()) }
    }
    /// One keyword of a property kept as a list, repeating as layers do.
    pub fn layer_word(&self, name: &str, i: usize) -> Option<Rc<str>> {
        let l = split_commas(self.raw(name)?);
        match trim(l[i % l.len()]) {
            [Token::Ident(k)] => Some(k.clone()),
            _ => None,
        }
    }
    /// The blend mode, if it is not `normal`.
    pub fn blend_mode(&self) -> Option<Rc<str>> {
        if self.raw.is_empty() { None } else { self.layer_word("mix-blend-mode", 0) }
    }
    /// Whether children keep their depth. Effects that need the content as
    /// one picture flatten it.
    pub fn preserves_3d(&self) -> bool {
        !self.raw.is_empty()
            && self.raw("transform-style").is_some_and(|v| has(v, &["preserve-3d"]))
            && !self.clips()
            && self.opacity >= 1.0
            && !["filter", "backdrop-filter", "clip-path", "mix-blend-mode", "isolation", "view-transition-name"].iter().any(|n| self.raw(n).is_some())
            && !self.mask.has_image()
    }
    pub fn perspective(&self) -> Option<f32> {
        if self.raw.is_empty() { None } else { Cur::new(self.raw("perspective")?, Units::default()).length() }
    }
    pub fn perspective_origin(&self) -> (Lp, Lp) {
        let at = self.raw("perspective-origin").and_then(|v| position(&mut Cur::new(v, Units::default())));
        at.unwrap_or_else(|| (Lp::pct(0.5), Lp::pct(0.5)))
    }
    pub fn hides_back(&self) -> bool {
        !self.raw.is_empty() && self.raw("backface-visibility").is_some()
    }
    /// The part of an image of some size that is shown (`object-view-box`).
    pub fn view_box(&self, (w, h): (f32, f32)) -> Option<[f32; 4]> {
        if self.raw.is_empty() {
            return None;
        }
        let mut c = Cur::new(self.raw("object-view-box")?, Units::default());
        let BasicShape::Inset([t, r, b, l], _) = basic_shape(&mut c)? else { return None };
        // Its lengths are zoomed, but not the image.
        let k = self.zoom;
        let lp = |l: &Lp, of: f32| l.resolve(of * k) / k;
        let (x, y) = (lp(&l, w), lp(&t, h));
        let (vw, vh) = (w - x - lp(&r, w), h - y - lp(&b, h));
        (vw > 0.0 && vh > 0.0).then_some([x, y, vw, vh])
    }
    /// Whether a property without a field makes the box a stacking context.
    pub fn is_effect(&self) -> bool {
        self.raw.iter().any(|(n, v)| match *n {
            "filter" | "backdrop-filter" | "clip-path" | "mix-blend-mode" | "isolation" | "perspective" | "transform-style" => true,
            STACKED => true,
            "view-transition-name" => !has(v, &["none", ROOT_NAME]),
            "contain" => self.can_contain() && !self.display.is_inline_box() && has(v, &CONTAINED),
            "content-visibility" => !self.display.is_inline_box() && self.content_visibility() != crate::style::Skipping::Never,
            "will-change" => has(v, &[
                "transform", "opacity", "filter", "backdrop-filter", "clip-path", "mask", "mask-image", "mix-blend-mode",
                "isolation", "perspective", "translate", "rotate", "scale", "offset-path", "z-index", "position", "transform-style", "contain",
            ]),
            _ => false,
        })
    }
    /// Whether filters for the backdrop only see what is inside.
    pub fn is_backdrop_root(&self) -> bool {
        const PROPERTIES: [&str; 5] = ["filter", "backdrop-filter", "clip-path", "mix-blend-mode", "mask"];
        self.opacity < 1.0
            || self.mask.has_image()
            || PROPERTIES.iter().any(|p| self.raw(p).is_some())
            || self.raw("view-transition-name").is_some_and(|v| !has(v, &["none", ROOT_NAME]))
            || self.raw("will-change").is_some_and(|v| has(v, &["opacity"]) || has(v, &PROPERTIES))
    }
    /// Whether fixed boxes inside are placed relative to this one.
    pub fn holds_fixed(&self) -> bool {
        self.is_transformed()
            || self.raw.iter().any(|(n, v)| match *n {
                "filter" | "backdrop-filter" | "perspective" | "transform-style" => true,
                "contain" => self.can_contain() && !self.display.is_inline_box() && has(v, &CONTAINED),
            "content-visibility" => !self.display.is_inline_box() && self.content_visibility() != crate::style::Skipping::Never,
                "will-change" => has(v, &["transform", "filter", "backdrop-filter", "perspective", "contain", "translate", "rotate", "scale", "offset-path"]),
                _ => false,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn computed(name: &str, v: &str) -> Option<String> {
        settle(name, &tokenize(v), Units::default(), Some(Color::BLACK)).unwrap()
    }

    #[test]
    fn values() {
        let is = |n, a, b: &str| assert_eq!(computed(n, a).as_deref(), Some(b), "{a}");
        is("filter", "blur() brightness(300%) grayscale(5)", "blur(0px) brightness(3) grayscale(1)");
        is("filter", "drop-shadow(1px 2px red)", "drop-shadow(rgb(255, 0, 0) 1px 2px 0px)");
        is("clip-path", "rect(0 1% 2px 0.5em)", "inset(0px 99% calc(100% - 2px) 8px)");
        is("clip-path", "circle(closest-side at 10px 5%)", "circle(at 10px 5%)");
        is("clip-path", "ellipse(1px closest-side) content-box", "ellipse(1px closest-side) content-box");
        is("clip-path", "polygon(nonzero, 1px 2px, 3em 4%)", "polygon(1px 2px, 48px 4%)");
        is("clip-path", "shape(from 0 0, line to 10px 50%, close)", "shape(from 0px 0px, line to 10px 50%, close)");
        for bad in ["blur(-1px)", "blur(1)", "brightness(-1)", "none blur(1px)", "drop-shadow(1px)", "hue-rotate(5)"] {
            assert_eq!(computed("filter", bad), None, "{bad}");
        }
        assert_eq!(computed("clip-path", "polygon(1px)"), None);
        assert_eq!(computed("mask-composite", "add, nope"), None);
    }

    #[test]
    fn between() {
        let mid = |n, a: &str, b: &str| {
            blend(n, &tokenize(a), &tokenize(b), 0.5, 0.5, &|a, b| a.mix(b, 0.5)).map(|t| crate::cssom::token_text(&t))
        };
        assert_eq!(mid("filter", "blur(4px)", "none").as_deref(), Some("blur(2px)"));
        assert_eq!(mid("filter", "opacity(0)", "none").as_deref(), Some("opacity(0.5)"));
        assert_eq!(mid("filter", "blur(4px)", "sepia(1)"), None);
        assert_eq!(mid("clip-path", "inset(0px)", "inset(10px)").as_deref(), Some("inset(5px)"));
        assert_eq!(mid("clip-path", "path(\"M0 0L4,8\")", "path(\"M 2 0 L 8 8\")").as_deref(), Some("path(\"M 1 0 L 6 8\")"));
    }
}
