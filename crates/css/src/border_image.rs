//! `border-image` (CSS Backgrounds 3 §6).

use crate::cssom;
use crate::style::{ComputedStyle, Image};
use crate::tokenizer::Token;
use crate::values::{Calc, Cursor, Lp, Units};

/// How the middle parts fill their space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fill {
    Stretch,
    Repeat,
    Round,
    Space,
}

/// A length or percentage, or a multiple of something else.
#[derive(Clone, Debug, PartialEq)]
pub enum Extent {
    Auto,
    Times(f32),
    Length(Lp),
}

/// Sides are in the order top, right, bottom, left.
#[derive(Clone, Debug)]
pub struct BorderImage {
    pub source: Image,
    /// Pixels of the image, or parts of its size.
    pub slice: [Extent; 4],
    /// Whether the middle of the image is painted too.
    pub fill: bool,
    pub width: [Extent; 4],
    pub outset: [Extent; 4],
    pub repeat: (Fill, Fill),
}

fn extents(t: &[Token], usual: Extent) -> [Extent; 4] {
    let mut c = Cursor::new(t, Units::default());
    let mut found = Vec::new();
    while !c.done() && found.len() < 4 {
        if c.eat_ident("auto") {
            found.push(Extent::Auto);
        } else {
            match c.calc_value() {
                Some(Calc::Num(n)) => found.push(Extent::Times(n.max(0.0))),
                Some(Calc::Len(l)) => found.push(Extent::Length(l)),
                _ => break,
            }
        }
    }
    let get = |i: usize| found.get(i).cloned();
    let top = get(0).unwrap_or(usual);
    let right = get(1).unwrap_or(top.clone());
    [top.clone(), right.clone(), get(2).unwrap_or(top), get(3).unwrap_or(right)]
}

/// The numbers of `border-image-slice`, `-width` or `-outset`, none of them
/// negative, and whether the middle is filled.
fn sides(value: &[Token], units: Units) -> Option<([Extent; 4], bool)> {
    let words: Vec<Token> = value.iter().filter(|t| !t.is_ident("fill")).cloned().collect();
    let fill = words.len() < value.len();
    let mut c = Cursor::new(&words, units);
    let mut found = Vec::new();
    while !c.done() {
        found.push(if c.eat_ident("auto") {
            Extent::Auto
        } else {
            match c.calc_value()? {
                Calc::Num(n) => Extent::Times(n.max(0.0)),
                Calc::Len(l) => Extent::Length(crate::effects::least(l)),
                _ => return None,
            }
        });
    }
    let (n, of) = (found.len(), |i: usize| found.get(i).cloned());
    if n == 0 || n > 4 {
        return None;
    }
    let (top, right) = (of(0)?, of(1).or(of(0))?);
    Some(([top.clone(), right.clone(), of(2).unwrap_or(top), of(3).unwrap_or(right)], fill))
}
fn sides_text(l: &[Extent; 4], fill: bool) -> String {
    let text = l.each_ref().map(|e| match e {
        Extent::Auto => "auto".into(),
        Extent::Times(n) => crate::cssom::num(*n),
        Extent::Length(l) => crate::cssom::lp(l),
    });
    let n = if text[3] != text[1] { 4 } else if text[2] != text[0] { 3 } else if text[1] != text[0] { 2 } else { 1 };
    text[..n].join(" ") + if fill { " fill" } else { "" }
}

/// The computed value of one of them.
pub(crate) fn settled(value: &[Token], units: Units) -> Option<String> {
    sides(value, units).map(|(l, fill)| sides_text(&l, fill))
}

/// What is between two of them.
pub(crate) fn between(a: &[Token], b: &[Token], x: f32, y: f32) -> Option<String> {
    let ((a, fill), (b, other)) = (sides(a, Units::default())?, sides(b, Units::default())?);
    if fill != other {
        return None;
    }
    let mut out = [Extent::Auto, Extent::Auto, Extent::Auto, Extent::Auto];
    for (o, (a, b)) in out.iter_mut().zip(a.iter().zip(&b)) {
        *o = match (a, b) {
            (Extent::Auto, Extent::Auto) => Extent::Auto,
            (Extent::Times(a), Extent::Times(b)) => Extent::Times((a * x + b * y).max(0.0)),
            (Extent::Length(a), Extent::Length(b)) => Extent::Length(crate::effects::least(crate::animate::Blend::blend(a, b, x, y)?)),
            _ => return None,
        };
    }
    Some(sides_text(&out, fill))
}

impl ComputedStyle {
    /// The image whose shape lines go around, if it is a float.
    pub fn shape_image(&self) -> Option<Image> {
        if self.raw.is_empty() {
            return None;
        }
        crate::properties::image(&mut Cursor::new(self.raw("shape-outside")?, Units::default())).filter(|i| *i != Image::None)
    }

    /// The address of the picture used as the marker of a list item.
    /// The gradient that is the marker of a list item.
    pub fn list_gradient(&self) -> Option<Image> {
        let i = crate::properties::image(&mut Cursor::new(self.raw("list-style-image")?, Units::default()))?;
        (!matches!(i, Image::None | Image::Url(_) | Image::Fade(_))).then_some(i)
    }
    pub fn list_image(&self) -> Option<std::rc::Rc<str>> {
        match crate::properties::image(&mut Cursor::new(self.raw("list-style-image")?, Units::default()))? {
            Image::Url(u) => Some(u),
            // The one that is more there.
            Image::Fade(f) => match if f.part < 0.5 { &f.from } else { &f.to } {
                Image::Url(u) => Some(u.clone()),
                _ => None,
            },
            _ => None,
        }
    }
}

impl BorderImage {
    pub fn of(s: &ComputedStyle) -> Option<BorderImage> {
        if s.raw.is_empty() {
            return None;
        }
        let source = crate::properties::image(&mut Cursor::new(s.raw("border-image-source")?, Units::default()))?;
        if source == Image::None {
            return None;
        }
        let part = |name: &str| s.raw(name).map(|v| v.to_vec()).unwrap_or_default();
        let (sides, fill): (Vec<Token>, Vec<Token>) = part("border-image-slice").into_iter().partition(|t| !t.is_ident("fill"));
        let words: Vec<Fill> = part("border-image-repeat")
            .iter()
            .filter_map(|t| match t {
                Token::Ident(w) => Some(match &*w.to_ascii_lowercase() {
                    "repeat" => Fill::Repeat,
                    "round" => Fill::Round,
                    "space" => Fill::Space,
                    _ => Fill::Stretch,
                }),
                _ => None,
            })
            .collect();
        let across = words.first().copied().unwrap_or(Fill::Stretch);
        Some(BorderImage {
            source,
            slice: extents(&sides, Extent::Length(Lp::pct(1.0))),
            fill: !fill.is_empty(),
            width: extents(&part("border-image-width"), Extent::Times(1.0)),
            outset: extents(&part("border-image-outset"), Extent::Times(0.0)),
            repeat: (across, words.get(1).copied().unwrap_or(across)),
        })
    }
}

/// Source, slice, width, outset and repeat of a `border-image` value.
pub(crate) fn take_apart(words: &[&[Token]]) -> Option<[String; 5]> {
    let mut out = [(); 5].map(|_| String::new());
    let mut part = 1;
    for w in words {
        let text = cssom::token_text(w);
        match w {
            [Token::Delim('/')] if part < 3 => {
                part += 1;
                continue;
            }
            [t] if ["stretch", "repeat", "round", "space"].iter().any(|k| t.is_ident(k)) => add(&mut out[4], &text),
            [t] if t.is_ident("fill") => add(&mut out[1], &text),
            [Token::Number(_) | Token::Percentage(_) | Token::Dimension(..)] => add(&mut out[part], &text),
            [t] if t.is_ident("auto") => add(&mut out[2], &text),
            [Token::Function(f), ..] if crate::math::is_math(f) => {
                add(&mut out[part], &text)
            }
            _ if out[0].is_empty() => out[0] = text,
            _ => return None,
        }
    }
    let usual = ["none", "100%", "1", "0", "stretch"];
    out.iter_mut().zip(usual).filter(|(o, _)| o.is_empty()).for_each(|(o, u)| *o = u.into());
    Some(out)
}

fn add(to: &mut String, text: &str) {
    if !to.is_empty() {
        to.push(' ');
    }
    to.push_str(text);
}
