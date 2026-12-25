//! The other styles that a positioned box can have when it does not fit
//! (CSS Anchor Positioning 1, §5): `@position-try` rules and what
//! `position-try-fallbacks` makes of them.

use crate::math::{Anchored, Node, Part};
use crate::parser::{trim, Declaration};
use crate::style::{Align, Alignment, ComputedStyle, BOTTOM, LEFT, RIGHT, TOP};
use crate::tokenizer::Token;
use crate::values::Size;
use std::rc::Rc;

/// An `@position-try` rule.
#[derive(Clone, Debug, PartialEq)]
pub struct TryRule {
    pub name: Rc<str>,
    pub declarations: Rc<[Declaration]>,
    pub media: Vec<Rc<[Token]>>,
    pub layer: Option<Rc<str>>,
}

/// Whether `@position-try` can have a property.
pub fn allows(name: &str) -> bool {
    let sized = |n: &str| matches!(n, "width" | "height" | "block-size" | "inline-size");
    sized(name)
        || name.strip_prefix("min-").or(name.strip_prefix("max-")).is_some_and(sized)
        || matches!(name, "top" | "right" | "bottom" | "left" | "inset" | "margin" | "align-self" | "justify-self" | "place-self" | "position-anchor" | "position-area")
        || name.starts_with("inset-") && !name.contains("area")
        || name.starts_with("margin-") && name != "margin-trim"
}

/// The name in the prelude of an `@position-try` rule.
pub fn rule_name(prelude: &[Token]) -> Option<Rc<str>> {
    match trim(prelude) {
        [Token::Ident(n)] if n.starts_with("--") => Some(n.clone()),
        _ => None,
    }
}

/// Whether a query is about the fallback that a box got. `cb` and `own` are
/// the directions of what the box is in and its own.
pub(crate) fn asks_for(query: &[Token], got: Option<&[Token]>, cb: crate::flow::Course, own: crate::flow::Course) -> bool {
    let is_none = matches!(query, [Token::Ident(k)] if k.eq_ignore_ascii_case("none"));
    let Some(got) = got else { return is_none };
    let words = |t: &[Token]| -> Vec<Rc<str>> { t.iter().filter_map(|t| if let Token::Ident(w) = t { Some(w.clone()) } else { None }).collect() };
    let (query, got) = (words(query), words(got));
    let is_area = |w: &[Rc<str>]| w.iter().all(|w| !w.starts_with("--") && !w.to_ascii_lowercase().starts_with("flip-"));
    if is_none || is_area(&query) != is_area(&got) {
        return false;
    }
    if !is_area(&query) {
        return query.len() == got.len() && query.iter().zip(&got).all(|(a, b)| a == b || !a.starts_with("--") && a.eq_ignore_ascii_case(b));
    }
    let sides = |w: &[Rc<str>]| area(w, &|s| s, [cb.inline_sides()[0], cb.block_sides()[0]], [own.inline_sides()[0], own.block_sides()[0]]);
    let (Some(query), Some(got)) = (sides(&query), sides(&got)) else { return false };
    query.iter().zip(got).all(|(q, g)| q.is_none_or(|q| q == Span::Any || q == g.unwrap_or(Span::All)))
}
/// Whether a query can ask for that.
pub(crate) fn is_query(value: &[Token]) -> bool {
    let is_any = |t: &Token| t.is_ident("any");
    if !value.iter().any(is_any) {
        return !value.is_empty() && crate::grammar::arrange("-rustium-fallback", value).is_some();
    }
    let value: Vec<Token> = value.iter().map(|t| if is_any(t) { Token::Ident("center".into()) } else { t.clone() }).collect();
    crate::grammar::arrange("position-area", &value).is_some_and(|v| !v.iter().any(|t| t.is_ident("none")))
}

/// One of the `position-try-fallbacks`.
#[derive(Debug, Default)]
pub(crate) struct Fallback<'a> {
    pub name: Option<&'a str>,
    /// Words of `position-area`.
    pub area: Vec<Token>,
    pub flips: Vec<Flip>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Flip {
    Block,
    Inline,
    Start,
    X,
    Y,
}

/// Together with their numbers.
pub(crate) fn fallbacks(value: &[Token]) -> Vec<(usize, Fallback<'_>)> {
    let read = |t| {
        let mut f = Fallback::default();
        for t in trim(t) {
            let Token::Ident(w) = t else { continue };
            match &*w.to_ascii_lowercase() {
                "flip-block" => f.flips.push(Flip::Block),
                "flip-inline" => f.flips.push(Flip::Inline),
                "flip-start" => f.flips.push(Flip::Start),
                "flip-x" => f.flips.push(Flip::X),
                "flip-y" => f.flips.push(Flip::Y),
                "none" => return None,
                _ if w.starts_with("--") => f.name = Some(w),
                _ => {
                    if !f.area.is_empty() {
                        f.area.push(Token::Whitespace);
                    }
                    f.area.push(t.clone());
                }
            }
        }
        Some(f)
    };
    crate::selector::split_commas(value).into_iter().enumerate().filter_map(|(i, t)| Some((i, read(t)?))).collect()
}

fn opposite(side: usize) -> usize {
    (side + 2) % 4
}
fn is_across(side: usize) -> bool {
    matches!(side, LEFT | RIGHT)
}

/// Moves everything about the sides of a box to other sides.
pub(crate) fn flip(s: &mut ComputedStyle, flips: &[Flip]) {
    if flips.is_empty() {
        return;
    }
    let c = s.text.course();
    let (line, block) = (c.inline_sides(), c.block_sides());
    // Where each side ends up.
    let mut to = [TOP, RIGHT, BOTTOM, LEFT];
    for f in flips {
        let turned = |side: usize| match f {
            Flip::X => is_across(side),
            Flip::Y => !is_across(side),
            Flip::Inline => line.contains(&side),
            Flip::Block => block.contains(&side),
            Flip::Start => false,
        };
        for t in &mut to {
            *t = if *f == Flip::Start {
                let swap = |a: [usize; 2], b: [usize; 2]| a.iter().position(|x| x == t).map(|k| b[k]);
                swap(line, block).or(swap(block, line)).unwrap_or(*t)
            } else if turned(*t) {
                opposite(*t)
            } else {
                *t
            };
        }
    }
    let swapped = !is_across(to[LEFT]);
    // Where a side came from. Flips of one kind undo themselves, but not all of them together.
    let from = |side: usize| to.iter().position(|t| *t == side).expect("every side has a place");
    let starts = [line[0], block[0]];
    let backwards = |side: usize| !starts.contains(&to[side]);
    let sides = |l: &[Size; 4]| {
        std::array::from_fn(|i| {
            let old = from(i);
            // The start of what the property is about can be the end by now.
            let start = *starts.iter().find(|s| is_across(**s) == is_across(old)).expect("one of them is");
            l[old].with_anchors(&mut |a| turned_anchor(a, &to, swapped, backwards(start)))
        })
    };
    s.inset = sides(&s.inset);
    s.margin = sides(&s.margin);
    let mut turn = |a: &Anchored| turned_anchor(a, &to, swapped, false);
    for z in [&mut s.width, &mut s.height, &mut s.min_width, &mut s.min_height, &mut s.max_width, &mut s.max_height] {
        *z = z.with_anchors(&mut turn);
    }
    if swapped {
        std::mem::swap(&mut s.width, &mut s.height);
        std::mem::swap(&mut s.min_width, &mut s.min_height);
        std::mem::swap(&mut s.max_width, &mut s.max_height);
    }
    // Alignment is about lines and blocks.
    let of = |a: Alignment, side: usize| {
        // Only lines have a left side.
        let to = match a.to {
            Align::Left | Align::Right if swapped => if (a.to == Align::Left) == (starts[0] == LEFT || starts[0] == TOP) { Align::Start } else { Align::End },
            to => to,
        };
        let a = Alignment { to, ..a };
        if backwards(side) { mirrored(a) } else { a }
    };
    let (justify, align) = (of(s.justify_self, line[0]), of(s.align_self, block[0]));
    (s.justify_self, s.align_self) = if swapped { (align, justify) } else { (justify, align) };
    if let Some(v) = s.raw("position-area").cloned() {
        s.set_raw("position-area", Some(turned_area(&v, &to, &starts)));
    }
}

fn mirrored(a: Alignment) -> Alignment {
    let to = match a.to {
        Align::Start => Align::End,
        Align::End => Align::Start,
        Align::SelfStart => Align::SelfEnd,
        Align::SelfEnd => Align::SelfStart,
        Align::FlexStart => Align::FlexEnd,
        Align::FlexEnd => Align::FlexStart,
        Align::FlowStart => Align::FlowEnd,
        Align::FlowEnd => Align::FlowStart,
        Align::Left => Align::Right,
        Align::Right => Align::Left,
        a => a,
    };
    Alignment { to, ..a }
}

/// Which part of the axis a word of `position-area` is about.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Span {
    Start,
    Center,
    End,
    ToStart,
    ToEnd,
    All,
    /// Whatever it is, in queries.
    Any,
}

/// The two parts of `position-area`, across and down, if they are given.
/// `physical` says where the sides of the page are, `starts` where lines and
/// blocks start in the container, and `own` where they do in the box itself.
pub fn area(v: &[Rc<str>], physical: &dyn Fn(usize) -> usize, starts: [usize; 2], own: [usize; 2]) -> Option<[Option<Span>; 2]> {
    if v.is_empty() || v[0].eq_ignore_ascii_case("none") {
        return None;
    }
    /// The side that a word names, or the axis and whether it is the end.
    enum Place {
        Side(usize),
        Any(&'static str, bool),
        Middle(Span),
    }
    let read = |w: &str| -> Option<(Place, bool)> {
        let w = w.to_ascii_lowercase();
        match w.as_str() {
            "center" => return Some((Place::Middle(Span::Center), false)),
            "span-all" => return Some((Place::Middle(Span::All), false)),
            "any" => return Some((Place::Middle(Span::Any), false)),
            _ => {}
        }
        let (spans, w) = w.strip_prefix("span-").map_or((false, w.as_str()), |r| (true, r));
        let (is_own, w) = w.strip_prefix("self-").map_or((false, w), |r| (true, r));
        let end = w.ends_with("end");
        let place = match w {
            "left" => Place::Side(physical(LEFT)),
            "right" => Place::Side(physical(RIGHT)),
            "top" => Place::Side(physical(TOP)),
            "bottom" => Place::Side(physical(BOTTOM)),
            "start" | "end" => Place::Any(if is_own { "self" } else { "" }, end),
            _ => {
                let (axis, _) = w.split_once('-')?;
                let starts = if is_own { own } else { starts };
                // Lines run along the first one, blocks along the second.
                let across = |side: usize| matches!(side, LEFT | RIGHT);
                let start = match axis {
                    "inline" => starts[0],
                    "block" => starts[1],
                    "x" | "y" => {
                        let is_x = across(physical(if axis == "x" { LEFT } else { TOP }));
                        *starts.iter().find(|s| across(**s) == is_x)?
                    }
                    _ => return None,
                };
                Place::Side(if end { opposite(start) } else { start })
            }
        };
        Some((place, spans))
    };
    let list: Vec<(Place, bool)> = v.iter().filter_map(|w| read(w)).collect();
    let mut out: [Option<Span>; 2] = [None; 2];
    let span = |side: usize, spans: bool| match (matches!(side, LEFT | TOP), spans) {
        (true, false) => Span::Start,
        (false, false) => Span::End,
        (true, true) => Span::ToStart,
        (false, true) => Span::ToEnd,
    };
    let axis = |side: usize| matches!(side, TOP | BOTTOM) as usize;
    for (p, spans) in &list {
        if let Place::Side(side) = p {
            out[axis(*side)] = Some(span(*side, *spans));
        }
    }
    let known = out.iter().flatten().count();
    let vague: Vec<&(Place, bool)> = list.iter().filter(|p| !matches!(p.0, Place::Side(_))).collect();
    for (i, (p, spans)) in vague.iter().enumerate() {
        // The first one is about blocks, unless the other is.
        let starts = if matches!(p, Place::Any("self", _)) { own } else { starts };
        let to = if known == 1 { out[1].is_some() as usize ^ 1 } else { axis(starts[if i == 0 { 1 } else { 0 }]) };
        let set = |out: &mut [Option<Span>; 2], to: usize| {
            out[to] = Some(match p {
                Place::Middle(m) => *m,
                Place::Any(_, end) => {
                    let start = *starts.iter().find(|s| axis(**s) == to).unwrap_or(&starts[0]);
                    span(if *end { opposite(start) } else { start }, *spans)
                }
                Place::Side(_) => Span::All,
            });
        };
        set(&mut out, to);
        if list.len() == 1 {
            set(&mut out, 1 - to);
        }
    }
    Some(out)
}

/// The computed value of `position-area`, which says no more than it has to.
pub(crate) fn computed_area(v: &[Token]) -> Option<Vec<Token>> {
    let [Token::Ident(a), Token::Whitespace, Token::Ident(b)] = v else { return None };
    let (a, b) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
    let word = |s: String| vec![Token::Ident(s.into())];
    let is_vague = |w: &str| has_ends(w) && !["block-", "inline-", "x-", "y-"].iter().any(|k| w.contains(k));
    let named = |w: &str, axis: &str| match w.rfind('-') {
        Some(k) => format!("{}-{axis}{}", &w[..k], &w[k..]),
        None => format!("{axis}-{w}"),
    };
    if b == "span-all" && is_vague(&a) {
        return Some(word(named(&a, "block")));
    }
    if a == "span-all" && is_vague(&b) {
        return Some(word(named(&b, "inline")));
    }
    if ![&a, &b].iter().any(|w| w.contains("block") || w.contains("inline")) {
        return None;
    }
    let short = |w: &str| w.replace("block-", "").replace("inline-", "");
    let (a, b) = (short(&a), short(&b));
    Some(if a == b { word(a) } else { [word(a), vec![Token::Whitespace], word(b)].concat() })
}
fn has_ends(w: &str) -> bool {
    w.ends_with("start") || w.ends_with("end")
}

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

fn turned_anchor(a: &Anchored, to: &[usize; 4], swapped: bool, backwards: bool) -> Anchored {
    let mut a = a.clone();
    let word = |w: &'static str| {
        if let Some(i) = SIDES.iter().position(|s| *s == w) {
            return SIDES[to[i]];
        }
        match w {
            "width" if swapped => "height",
            "height" if swapped => "width",
            "block" if swapped => "inline",
            "inline" if swapped => "block",
            "self-block" if swapped => "self-inline",
            "self-inline" if swapped => "self-block",
            "start" if backwards => "end",
            "end" if backwards => "start",
            "self-start" if backwards => "self-end",
            "self-end" if backwards => "self-start",
            w => w,
        }
    };
    a.part = match a.part {
        Part::Word(w) => Part::Word(word(w)),
        Part::Percent(p, calculated) if backwards => {
            Part::Percent(Node::Sum(vec![Node::percent(100.0), Node::Negate(p.into())]).simplify(None), calculated)
        }
        p => p,
    };
    a.fallback = a.fallback.map(|f| f.with_anchors(&mut |a| turned_anchor(a, to, swapped, backwards)));
    a
}

fn turned_area(v: &[Token], to: &[usize; 4], starts: &[usize; 2]) -> Rc<[Token]> {
    let words: Vec<Rc<str>> = v.iter().filter_map(|t| if let Token::Ident(w) = t { Some(w.to_ascii_lowercase().into()) } else { None }).collect();
    let bare = |w: &str| w.trim_start_matches("span-").trim_start_matches("self-").to_string();
    let is_vague = |w: &str| matches!(&*bare(w), "start" | "end");
    let is_middle = |w: &str| matches!(w, "center" | "span-all");
    if words.first().is_none_or(|w| &**w == "none") {
        return v.into();
    }
    // One word that could be about both is, others leave the other axis alone.
    let mut list = words.clone();
    if list.len() == 1 {
        list.push(if is_vague(&list[0]) || is_middle(&list[0]) { list[0].clone() } else { "span-all".into() });
    }
    let vague = list.iter().any(|w| is_vague(w)) || list.iter().all(|w| is_middle(w));
    let across = |w: &str| match &*bare(w) {
        "left" | "right" | "x-start" | "x-end" => Some(true),
        "top" | "bottom" | "y-start" | "y-end" => Some(false),
        w if w.starts_with("inline") => Some(is_across(starts[0])),
        w if w.starts_with("block") => Some(is_across(starts[1])),
        _ => None,
    };
    let axes: Vec<bool> = if vague {
        vec![is_across(starts[1]), is_across(starts[0])]
    } else {
        let first = across(&list[0]).unwrap_or_else(|| !across(&list[1]).unwrap_or(false));
        vec![first, !first]
    };
    let mut out: Vec<(bool, String)> = list
        .iter()
        .zip(axes)
        .map(|(w, is_x)| {
            let start = *starts.iter().find(|s| is_across(**s) == is_x).expect("one is across");
            let now = to[start];
            let backwards = !starts.contains(&now);
            let (word, b) = (w.to_string(), bare(w));
            let front = &word[..word.len() - b.len()];
            let end = b.ends_with("end") != backwards;
            let new = if is_middle(w) {
                word
            } else if let Some(i) = SIDES.iter().position(|s| *s == b) {
                format!("{front}{}", SIDES[to[i]])
            } else {
                let axis = match b.split_once('-') {
                    None => "",
                    Some(("x" | "y", _)) => if is_across(now) { "x-" } else { "y-" },
                    Some(_) => if is_across(now) == is_across(starts[0]) { "inline-" } else { "block-" },
                };
                format!("{front}{axis}{}", if end { "end" } else { "start" })
            };
            (is_across(now), new)
        })
        .collect();
    // Words that could be about both go by their order: blocks first.
    out.sort_by_key(|o| o.0 != is_across(starts[1]));
    crate::tokenizer::tokenize(&format!("{} {}", out[0].1, out[1].1)).into()
}
