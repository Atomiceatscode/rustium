//! Which timelines styles have and ask for (Scroll-driven Animations 1).

use crate::selector::split_commas;
use crate::parser::trim;
use crate::style::ComputedStyle;
use crate::tokenizer::Token;
use crate::values::{Cursor, Lp};
use std::rc::Rc;

/// The direction in which scrolling counts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Axis {
    Block,
    Inline,
    X,
    Y,
}

impl Axis {
    const NAMES: [(&'static str, Axis); 4] = [("block", Axis::Block), ("inline", Axis::Inline), ("x", Axis::X), ("y", Axis::Y)];
    pub fn parse(s: &str) -> Option<Axis> {
        Self::NAMES.iter().find(|n| s.eq_ignore_ascii_case(n.0)).map(|n| n.1)
    }
    pub fn name(self) -> &'static str {
        Self::NAMES.iter().find(|n| n.1 == self).map_or("", |n| n.0)
    }
}

/// A part of the way of a box through what scrolls it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RangeName {
    Cover,
    Contain,
    Entry,
    Exit,
    EntryCrossing,
    ExitCrossing,
    Scroll,
}

impl RangeName {
    const NAMES: [(&'static str, RangeName); 7] = [
        ("cover", RangeName::Cover),
        ("contain", RangeName::Contain),
        ("entry", RangeName::Entry),
        ("exit", RangeName::Exit),
        ("entry-crossing", RangeName::EntryCrossing),
        ("exit-crossing", RangeName::ExitCrossing),
        ("scroll", RangeName::Scroll),
    ];
    pub fn parse(s: &str) -> Option<RangeName> {
        Self::NAMES.iter().find(|n| s.eq_ignore_ascii_case(n.0)).map(|n| n.1)
    }
    pub fn name(self) -> &'static str {
        Self::NAMES.iter().find(|n| n.1 == self).map_or("", |n| n.0)
    }
}

/// Where an animation or a keyframe is on a timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    pub name: Option<RangeName>,
    /// Without one it is the start or the end of the part.
    pub offset: Option<Lp>,
}

impl Edge {
    /// Reads an edge, or `None` for `normal`.
    pub fn parse(t: &[Token]) -> Option<Option<Edge>> {
        let t = trim(t);
        let (name, rest) = match t {
            [t] if t.is_ident("normal") => return Some(None),
            [Token::Ident(n), rest @ ..] => (Some(RangeName::parse(n)?), trim(rest)),
            t => (None, t),
        };
        let offset = if rest.is_empty() { None } else { Some(length(rest)?) };
        (name.is_some() || offset.is_some()).then_some(Some(Edge { name, offset }))
    }
}

fn length(t: &[Token]) -> Option<Lp> {
    let mut c = Cursor::new(t, Default::default());
    let l = c.lp()?;
    c.done().then_some(l)
}

/// How much is left out at the start and at the end of what scrolls. `None`
/// is for `auto`.
pub type Inset = [Option<Lp>; 2];

/// Reads the value of `view-timeline-inset` for one timeline.
pub fn inset(t: &[Token]) -> Option<Inset> {
    let mut parts: Vec<Option<Lp>> = Vec::new();
    let mut c = Cursor::new(trim(t), Default::default());
    while !c.done() {
        parts.push(if c.eat_ident("auto") { None } else { Some(c.lp()?) });
    }
    match &parts[..] {
        [a] => Some([a.clone(), a.clone()]),
        [a, b] => Some([a.clone(), b.clone()]),
        _ => None,
    }
}

/// What `animation-timeline` asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum TimelineRef {
    Auto,
    None,
    Named(Rc<str>),
    /// What scrolls the element, the page or the element itself.
    Scroll(Scroller, Axis),
    View(Axis, Inset),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scroller {
    Nearest,
    Root,
    Own,
}

impl TimelineRef {
    pub fn parse(t: &[Token]) -> Option<TimelineRef> {
        match trim(t) {
            [Token::Ident(n)] if n.starts_with("--") => Some(TimelineRef::Named(n.clone())),
            [t] if t.is_ident("auto") => Some(TimelineRef::Auto),
            [t] if t.is_ident("none") => Some(TimelineRef::None),
            [Token::Function(f), args @ .., Token::CloseParen] => {
                let words = args.split(|t| *t == Token::Whitespace).filter(|w| !w.is_empty());
                let mut axis = Axis::Block;
                if f.eq_ignore_ascii_case("scroll") {
                    let mut of = Scroller::Nearest;
                    for w in words {
                        match w {
                            [Token::Ident(k)] if k.eq_ignore_ascii_case("nearest") => of = Scroller::Nearest,
                            [Token::Ident(k)] if k.eq_ignore_ascii_case("root") => of = Scroller::Root,
                            [Token::Ident(k)] if k.eq_ignore_ascii_case("self") => of = Scroller::Own,
                            [Token::Ident(k)] => axis = Axis::parse(k)?,
                            _ => return None,
                        }
                    }
                    return Some(TimelineRef::Scroll(of, axis));
                }
                if !f.eq_ignore_ascii_case("view") {
                    return None;
                }
                // The axis comes before or after the insets.
                let is_axis = |t: &Token| matches!(t, Token::Ident(k) if Axis::parse(k).is_some());
                if let Some(Token::Ident(k)) = args.iter().find(|t| is_axis(t)) {
                    axis = Axis::parse(k)?;
                }
                let rest: Vec<Token> = args.iter().filter(|t| !is_axis(t)).cloned().collect();
                let rest = trim(&rest);
                Some(TimelineRef::View(axis, if rest.is_empty() { [None, None] } else { inset(rest)? }))
            }
            _ => None,
        }
    }
}

/// A timeline that an element gives a name.
#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub name: Rc<str>,
    pub axis: Axis,
    /// For the way of the element itself through what scrolls it.
    pub view: Option<Inset>,
}

fn nth<T>(s: &ComputedStyle, name: &str, i: usize, f: impl Fn(&[Token]) -> Option<T>) -> Option<T> {
    let l = split_commas(s.raw(name)?);
    f(trim(l[i % l.len()]))
}

/// The timelines that an element gives names, those that count most first.
pub fn named(s: &ComputedStyle) -> Vec<Named> {
    let mut out = Vec::new();
    if s.raw.is_empty() {
        return out;
    }
    for (kind, is_view) in [("scroll-timeline", false), ("view-timeline", true)] {
        let Some(names) = s.raw(&format!("{kind}-name")) else { continue };
        let all: Vec<Named> = split_commas(names)
            .into_iter()
            .enumerate()
            .filter_map(|(i, n)| {
                let [Token::Ident(name)] = trim(n) else { return None };
                let axis = nth(s, &format!("{kind}-axis"), i, |t| match t {
                    [Token::Ident(k)] => Axis::parse(k),
                    _ => None,
                });
                let view = is_view.then(|| nth(s, "view-timeline-inset", i, inset).unwrap_or([None, None]));
                name.starts_with("--").then(|| Named { name: name.clone(), axis: axis.unwrap_or(Axis::Block), view })
            })
            .collect();
        out.extend(all.into_iter().rev());
    }
    out
}

/// Whether names of timelines below an element are known from it on.
pub fn is_scope(s: &ComputedStyle, name: &str) -> bool {
    let Some(v) = s.raw("timeline-scope") else { return false };
    v.iter().any(|t| t.is_ident("all") || matches!(t, Token::Ident(n) if **n == *name))
}
