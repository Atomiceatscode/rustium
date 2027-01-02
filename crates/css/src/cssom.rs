//! Declaration blocks and computed values as text (CSSOM §6.6 and §6.7).

use crate::flow::Course;
use crate::parser::{block_end, parse_declarations, trim};
use crate::properties::is_known;
use crate::style::*;
use crate::tokenizer::{tokenize, tokenize_at, Token};
use crate::math::gives;
use crate::values::{Basis, Color, Cursor as Cur, Lp, Size, Units};
use rustium_dom::quick::HashMap;
use std::borrow::Cow;
use std::cell::RefCell;
use std::sync::OnceLock;

/// What is known about a property.
pub struct Info {
    pub name: &'static str,
    /// The properties that it sets, for shorthands and other names.
    pub longhands: Vec<&'static str>,
    pub initial: &'static str,
}

struct Table {
    infos: HashMap<&'static str, Info>,
    names: Vec<&'static str>,
    computed: Vec<&'static str>,
    /// Shorthands of each longhand, the largest first.
    parents: HashMap<&'static str, Vec<&'static str>>,
}

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = Table { infos: HashMap::default(), names: Vec::new(), computed: Vec::new(), parents: HashMap::default() };
        for line in include_str!("properties.txt").lines().filter(|l| !l.starts_with('#')) {
            let Some(at) = line.find(['=', '>', '~']) else { continue };
            let (name, rest) = (&line[..at], &line[at + 1..]);
            let (mut longhands, mut initial) = (Vec::new(), "");
            match line.as_bytes()[at] {
                b'>' => longhands = rest.split(',').collect(),
                b'=' => {
                    t.computed.push(name);
                    initial = rest;
                }
                _ => initial = rest,
            }
            if longhands.len() > 1 && !name.starts_with('-') && !KEPT.contains(&name) && name != "grid-gap" {
                for l in &longhands {
                    t.parents.entry(l).or_default().push(name);
                }
            }
            if !t.infos.contains_key(name) {
                t.names.push(name);
            }
            t.infos.insert(name, Info { name, longhands, initial });
        }
        // Its two parts are only one there.
        if let Some(at) = t.computed.iter().position(|n| *n == "background-position-x") {
            t.computed.retain(|n| !n.starts_with("background-position-"));
            let _ = at;
            let after = t.computed.iter().position(|n| *n == "background-origin").map_or(at, |i| i + 1);
            t.computed.insert(after, "background-position");
        }
        // The names there are the older ones, and a few shorthands are there as well.
        t.computed.retain(|n| *n != "font-synthesis-position");
        for n in t.computed.iter_mut().filter(|n| **n == "font-width") {
            *n = "font-stretch";
        }
        for (name, before) in [("contain-intrinsic-size", "contain-intrinsic-width"), ("font-variant", "font-variant-alternates")] {
            if let Some(at) = t.computed.iter().position(|n| *n == before) {
                t.computed.insert(at, name);
            }
        }
        for p in t.parents.values_mut() {
            p.sort_by_key(|n| std::cmp::Reverse(t.infos[n].longhands.len()));
        }
        t
    })
}

pub fn info(name: &str) -> Option<&'static Info> {
    table().infos.get(name)
}
/// All property names.
pub fn names() -> &'static [&'static str] {
    &table().names
}
/// The properties that computed styles list.
pub fn computed_names() -> &'static [&'static str] {
    &table().computed
}

/// Shorthands that stay as they are in a declaration block.
const KEPT: &[&str] = &[
    "border-spacing", "mask-position",
];

/// The property that another name stands for.
/// What `always` means for the old names of `break-before` and the like.
fn old_break(name: &str) -> Option<&'static str> {
    if name.starts_with("page-break-") {
        Some("page")
    } else if name.starts_with("-webkit-column-break-") {
        Some("column")
    } else {
        None
    }
}
/// The value for the old name, which does not know all that there are.
fn old_break_value(always: &str, v: &str) -> String {
    match v {
        v if v == always => "always".into(),
        "left" | "right" if always == "page" => v.into(),
        "auto" | "avoid" => v.into(),
        v if crate::substitute::is_pending(&tokenize(v)) || is_wide(&tokenize(v)) => v.into(),
        _ => String::new(),
    }
}
pub(crate) fn canonical(name: &str) -> &str {
    match info(name) {
        Some(i) if i.longhands.len() == 1 => i.longhands[0],
        Some(i) if name.starts_with("-webkit-") && !i.longhands.is_empty() => {
            // Prefixed shorthands have the longhands of the plain ones.
            let plain = &name[8..];
            if info(plain).is_some_and(|p| p.longhands == i.longhands) { plain } else { name }
        }
        _ => name,
    }
}

/// A value the way it is kept, or `None` if the property doesn't take it.
fn checked<'a>(name: &str, value: &'a [Token]) -> Option<Cow<'a, [Token]>> {
    thread_local! {
        /// What came out for properties with a single word.
        static WORDS: RefCell<HashMap<Box<str>, HashMap<Box<str>, Option<Vec<Token>>>>> = Default::default();
    }
    let check = || crate::grammar::arrange(name, value).filter(|v| accepts(name, v));
    match trim(value) {
        // Nothing needs to be looked up for the most common lengths.
        [Token::Dimension(v, u)]
            if v.is_finite()
                && &**u == "px"
                && (matches!(name, "top" | "left" | "right" | "bottom" | "margin-top" | "margin-left" | "margin-right" | "margin-bottom")
                    || *v >= 0.0 && matches!(name, "width" | "height" | "min-width" | "min-height" | "max-width" | "max-height")) =>
        {
            Some(trim(value).into())
        }
        [Token::Ident(w)] if w.len() < 32 => WORDS.with(|m| {
            if let Some(v) = m.borrow().get(name).and_then(|l| l.get(&**w)) {
                return v.clone().map(Cow::Owned);
            }
            let v = check().map(Cow::into_owned);
            let mut m = m.borrow_mut();
            let l = m.entry(name.into()).or_default();
            if l.len() < 256 {
                l.insert((&**w).into(), v.clone());
            }
            v.map(Cow::Owned)
        }),
        _ => check(),
    }
}

/// Whether a declaration would be kept.
pub fn accepts(name: &str, value: &[Token]) -> bool {
    let value = trim(value);
    let sound = crate::substitute::is_sound(value);
    if name.starts_with("--") {
        return sound;
    }
    if crate::substitute::is_pending(value) {
        return sound && info(name).is_some() && !value.iter().any(|t| matches!(t, Token::BadString))
            && crate::substitute::pieces(value, &Token::Semicolon).is_empty()
            && crate::substitute::pieces(value, &Token::Delim('!')).is_empty();
    }
    if value.is_empty() || value.iter().any(|t| matches!(t, Token::Semicolon | Token::Delim('!') | Token::BadString)) {
        return false;
    }
    if name == "background-position" && !is_wide(value) && !commas(value).into_iter().all(|t| {
        let w = words(t);
        position(w.iter().map(|t| serialize(name, t)).collect()).is_some()
    }) {
        return false;
    }
    if canonical(name) == "animation" && !is_wide(value) && commas(value).iter().any(|t| animation_row(&words(trim(t))).is_none()) {
        return false;
    }
    if canonical(name) == "transition" && !is_wide(value) {
        let rows: Vec<_> = commas(value).iter().map(|t| transition_row(&words(trim(t)))).collect();
        if rows.iter().any(Option::is_none) || rows.len() > 1 && rows.iter().flatten().any(|r| r[0].as_deref() == Some("none")) {
            return false;
        }
    }
    let Some(value) = &crate::grammar::arrange(name, value) else { return false };
    crate::properties::supports_arranged(name, value) || (info(name).is_some() && !is_known(canonical(name)) && fits(name, value))
}

/// Whether a value is one for a property that has no field in the computed style.
pub(crate) fn fits(name: &str, value: &[Token]) -> bool {
    is_wide(value) || crate::grammar::check(name, value).unwrap_or_else(|| plausible(name, value))
}

/// A rough check for properties that have no effect here.
pub(crate) fn plausible(name: &str, value: &[Token]) -> bool {
    if is_wide(value) {
        return true;
    }
    let first = Cur::new(value, Units::default());
    // One of some keywords, for each entry of the list.
    let words = |l: &[&str]| commas(value).into_iter().all(|t| l.contains(&ident(trim(t)).as_str()));
    match name {
        "interpolate-size" => words(&["numeric-only", "allow-keywords"]) && commas(value).len() == 1,
        "interest-delay-start" | "interest-delay-end" => {
            ident(trim(value)) == "normal" || is_time(trim(value)) && !matches!(trim(value), [Token::Dimension(v, _)] if *v < 0.0) || gives(trim(value), "s")
        }
        "transition-duration" | "transition-delay" | "animation-duration" | "animation-delay" => commas(value).into_iter().all(|t| {
            let t = trim(t);
            let negative = matches!(t, [Token::Dimension(v, _)] if *v < 0.0);
            gives(t, "s")
                || (is_time(t) && !(negative && name.ends_with("duration")))
                || (name == "animation-duration" && ident(t) == "auto")
        }),
        "transition-timing-function" | "animation-timing-function" => {
            commas(value).into_iter().all(|t| crate::animate::Easing::parse(trim(t)).is_some())
        }
        "transition-property" => {
            let l = commas(value);
            l.iter().all(|t| match trim(t) {
                [Token::Ident(k)] => !(is_wide(trim(t)) || k.eq_ignore_ascii_case("default") || (l.len() > 1 && k.eq_ignore_ascii_case("none"))),
                _ => false,
            })
        }
        "animation-name" => commas(value).into_iter().all(|t| match trim(t) {
            [Token::Ident(k)] => !(is_wide(trim(t)) || k.eq_ignore_ascii_case("default")),
            [Token::String(s)] => !s.is_empty(),
            _ => false,
        }),
        "animation-iteration-count" => commas(value).into_iter().all(|t| {
            let t = trim(t);
            matches!(t, [Token::Number(n)] if *n >= 0.0) || gives(t, "") || ident(t) == "infinite"
        }),
        "animation-direction" => words(&["normal", "reverse", "alternate", "alternate-reverse"]),
        "animation-fill-mode" => words(&["none", "forwards", "backwards", "both"]),
        "animation-play-state" => words(&["running", "paused"]),
        "animation-composition" => words(&["replace", "add", "accumulate"]),
        "transition-behavior" => words(&["normal", "allow-discrete"]),
        "animation-range-start" | "animation-range-end" => commas(value).into_iter().all(|t| {
            const NAMES: [&str; 8] = ["cover", "contain", "entry", "exit", "entry-crossing", "exit-crossing", "scroll", "normal"];
            let w = words_of(trim(t));
            let place = |t: &[Token]| gives(t, "%") || matches!(t, [Token::Percentage(_)]) || Cur::new(t, Units::default()).length().is_some();
            match &w[..] {
                [a] => place(a) || NAMES.contains(&ident(a).as_str()),
                [a, b] => ident(a) != "normal" && NAMES.contains(&ident(a).as_str()) && place(b),
                _ => false,
            }
        }),
        "transition" | "animation" => {
            let parts = expand(name, value);
            let times = commas(value).iter().any(|t| words_of(t).iter().filter(|w| is_time(w)).count() > 2);
            parts.len() > 1 && !times && !commas(value).iter().any(|t| trim(t).is_empty()) && parts.iter().all(|(n, v)| {
                let t = crate::tokenizer::tokenize(v);
                n.contains("range") || n.contains("timeline") || n.contains("trigger") || *n == name || plausible(n, &t)
            })
        }
        "column-count" | "column-width" | "column-height" => match value {
            [Token::Function(_), ..] => gives(value, if name == "column-count" { "" } else { "px" }),
            [Token::Number(n)] if name == "column-count" => *n >= 1.0 && n.fract() == 0.0,
            [_] if ident(value) == "auto" => true,
            [_] => name != "column-count" && Cur::new(value, Units::default()).length().is_some_and(|l| l >= 0.0),
            _ => false,
        },
        "columns" => {
            let w = words_of(value);
            let slash = w.iter().position(|t| matches!(t, [Token::Delim('/')]));
            let front = &w[..slash.unwrap_or(w.len())];
            let is = |n: &str| front.iter().filter(|t| ident(t) != "auto" && plausible(n, t)).count();
            let (counts, widths, autos) = (is("column-count"), is("column-width"), front.iter().filter(|t| ident(t) == "auto").count());
            let numbers = front.iter().filter(|t| matches!(t, [Token::Number(_)])).count();
            // A lone zero is a width.
            let sound = if front.iter().any(|t| matches!(t, [Token::Function(_), ..])) { true } else { numbers <= 2 && counts <= 1 && widths <= 1 && counts + widths + autos == front.len() };
            let back = slash.is_none_or(|k| w.len() == k + 2 && plausible("column-height", w[k + 1]));
            (1..=2).contains(&front.len()) && sound && back
        }
        "column-span" => matches!(ident(value).as_str(), "none" | "all") && value.len() == 1,
        "column-fill" => matches!(ident(value).as_str(), "auto" | "balance") && value.len() == 1,
        "column-wrap" => matches!(ident(value).as_str(), "auto" | "wrap" | "nowrap") && value.len() == 1,
        "break-before" | "break-after" => {
            value.len() == 1
                && matches!(
                    ident(value).as_str(),
                    "auto" | "avoid" | "always" | "all" | "avoid-page" | "page" | "left" | "right" | "recto" | "verso"
                        | "avoid-column" | "column" | "avoid-region" | "region"
                )
        }
        "break-inside" => {
            value.len() == 1 && matches!(ident(value).as_str(), "auto" | "avoid" | "avoid-page" | "avoid-column" | "avoid-region")
        }
        "container-type" => {
            let mut l: Vec<String> = words_of(value).into_iter().map(ident).collect();
            l.sort();
            let l: Vec<&str> = l.iter().map(String::as_str).collect();
            if l.contains(&"anchored") {
                return matches!(l[..], ["anchored"] | ["anchored", "size" | "inline-size" | "scroll-state"] | ["anchored", "scroll-state", "size"] | ["anchored", "inline-size", "scroll-state"]);
            }
            matches!(l[..], ["normal" | "size" | "inline-size" | "scroll-state"] | ["scroll-state", "size"] | ["inline-size", "scroll-state"])
        }
        "container-name" => {
            let l = words_of(value);
            let named = |t: &&[Token]| matches!(t, [Token::Ident(n)] if crate::container::is_name(n));
            ident(value) == "none" || !l.is_empty() && l.iter().all(named)
        }
        "container" => {
            let w = words_of(value);
            let at = w.iter().position(|t| matches!(t, [Token::Delim('/')]));
            let kind = at.is_none_or(|k| w.len() > k + 1);
            let parts = expand(name, value);
            kind && parts.len() == 2 && parts.iter().all(|(n, v)| plausible(n, &crate::tokenizer::tokenize(v)))
        }
        "contain" => {
            let mut l: Vec<String> = words_of(value).into_iter().map(ident).collect();
            let single = l.len() == 1 && matches!(l[0].as_str(), "none" | "strict" | "content");
            let count = l.len();
            l.sort();
            l.dedup();
            let both = l.iter().filter(|k| matches!(k.as_str(), "size" | "inline-size")).count() > 1;
            let known = |k: &String| matches!(k.as_str(), "size" | "inline-size" | "layout" | "style" | "paint");
            single || count > 0 && count == l.len() && !both && l.iter().all(known)
        }
        "contain-intrinsic-size" => {
            let parts = expand(name, value);
            parts.len() == 2 && parts.iter().all(|(n, v)| plausible(n, &crate::tokenizer::tokenize(v)))
        }
        "contain-intrinsic-width" | "contain-intrinsic-height" | "contain-intrinsic-inline-size" | "contain-intrinsic-block-size" => {
            let mut c = first.clone();
            c.eat_ident("auto");
            let fine = c.eat_ident("none") || c.lp().is_some_and(|l| !l.has_pct() && (value.iter().any(|t| matches!(t, Token::Function(_))) || l.resolve(0.0) >= 0.0));
            fine && c.done()
        }
        "fill-rule" | "clip-rule" => matches!(ident(value).as_str(), "nonzero" | "evenodd"),
        "x" | "y" | "cx" | "cy" => first.clone().lp().is_some(),
        "r" | "rx" | "ry" => {
            let auto = name != "r" && ident(value) == "auto";
            auto || first.clone().lp().is_some_and(|l| l.has_pct() || l.resolve(0.0) >= 0.0)
        }
        n if n.ends_with("-color") => first.clone().color().is_some(),
        n => crate::effects::settle(n, value, Units::default(), None).is_none_or(|v| v.is_some()),
    }
}

/// Whether a custom name cannot be written as an identifier.
pub fn is_reserved(s: &str) -> bool {
    ["none", "default"].iter().any(|w| s.eq_ignore_ascii_case(w)) || is_wide(&[Token::Ident(s.into())])
}

pub(crate) fn is_wide(value: &[Token]) -> bool {
    matches!(value, [Token::Ident(k)] if ["initial", "inherit", "unset", "revert", "revert-layer", "revert-rule"].iter().any(|w| k.eq_ignore_ascii_case(w)))
}

/// Whether `all` leaves a property alone.
fn beyond_all(name: &str) -> bool {
    name.starts_with("--") || matches!(name, "direction" | "unicode-bidi")
}

/// The canonical text of a keyframe's selector.
pub fn keyframe_selector(t: &[Token]) -> Option<String> {
    const RANGES: [&str; 6] = ["cover", "contain", "entry", "exit", "entry-crossing", "exit-crossing"];
    let one = |t: &[Token]| match trim(t) {
        t if gives(t, "%") => Some(serialize("width", t)),
        [Token::Ident(k), Token::Whitespace, at @ ..] if RANGES.iter().any(|r| k.eq_ignore_ascii_case(r)) => {
            let at = trim(at);
            (gives(at, "%") || matches!(at, [Token::Percentage(_)])).then(|| format!("{} {}", k.to_ascii_lowercase(), serialize("width", at)))
        }
        [Token::Percentage(p)] if (0.0..=100.0).contains(p) => Some(format!("{}%", num(*p))),
        [t] if t.is_ident("from") => Some("0%".into()),
        [t] if t.is_ident("to") => Some("100%".into()),
        _ => None,
    };
    let l: Option<Vec<String>> = commas(t).into_iter().map(one).collect();
    l.map(|l| l.join(", "))
}

/// The canonical text of what follows `@page`.
pub fn page_selector(t: &[Token]) -> Option<String> {
    let t = trim(t);
    if t.is_empty() {
        return Some(String::new());
    }
    let one = |t: &[Token]| {
        let mut t = trim(t);
        let mut out = String::new();
        if let [Token::Ident(n), rest @ ..] = t {
            if n.eq_ignore_ascii_case("auto") {
                return None;
            }
            (out, t) = (escape(n), rest);
        }
        while let [Token::Colon, Token::Ident(n), rest @ ..] = t {
            let n = n.to_ascii_lowercase();
            if !matches!(n.as_str(), "left" | "right" | "first" | "blank") {
                return None;
            }
            out += &format!(":{n}");
            t = rest;
        }
        (t.is_empty() && !out.is_empty()).then_some(out)
    };
    let l: Option<Vec<String>> = commas(t).into_iter().map(one).collect();
    l.map(|l| l.join(", "))
}

/// A descriptor that only `@page` has, as text.
fn page_descriptor(name: &str, t: &[Token]) -> Option<String> {
    let w = words(t);
    let sizes = ["a5", "a4", "a3", "b5", "b4", "jis-b5", "jis-b4", "letter", "legal", "ledger"];
    let is_way = |t: &[Token]| matches!(ident(t).as_str(), "portrait" | "landscape");
    let is_length = |t: &&[Token]| matches!(t, [Token::Dimension(n, _)] if *n >= 0.0);
    let ok = match name {
        "page-orientation" => matches!(ident(t).as_str(), "upright" | "rotate-left" | "rotate-right"),
        "size" => match w[..] {
            [a] if ident(a) == "auto" || is_way(a) => true,
            [a] if sizes.contains(&ident(a).as_str()) => true,
            [a, b] if ident(a) == "portrait" && sizes.contains(&ident(b).as_str()) => return Some(ident(b)),
            [a, b] if ident(b) == "portrait" && sizes.contains(&ident(a).as_str()) => return Some(ident(a)),
            [a, b] if is_way(a) && sizes.contains(&ident(b).as_str()) => return Some(format!("{} {}", ident(b), ident(a))),
            [a, b] if is_way(b) && sizes.contains(&ident(a).as_str()) => true,
            _ => (1..=2).contains(&w.len()) && w.iter().all(is_length),
        },
        _ => return None,
    };
    ok.then(|| {
        let l: Vec<String> = w.iter().map(|t| serialize("width", t).to_ascii_lowercase()).collect();
        if l.len() == 2 && l[0] == l[1] { l[0].clone() } else { l.join(" ") }
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decl {
    pub name: String,
    pub value: String,
    pub important: bool,
}

/// What kind of rule a block belongs to, as some have their own properties.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum BlockOf {
    #[default]
    Style,
    Page,
    PositionTry,
    /// What is in an `@function` rule.
    Function,
    FontFace,
    /// `@font-palette-values`.
    Palette,
    /// What is at one time of `@keyframes`.
    Keyframe,
}

/// Whether keyframes cannot say this, as it is about the animation.
fn is_timing(name: &str) -> bool {
    name == "animation" || name.starts_with("animation-") && !matches!(name, "animation-timing-function" | "animation-composition" | "animation-timeline")
}

/// A CSS declaration block.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    pub decls: Vec<Decl>,
    pub of: BlockOf,
}

impl Block {
    pub fn parse(text: &str) -> Block {
        Block::parse_for(text, BlockOf::Style)
    }
    pub fn parse_for(text: &str, of: BlockOf) -> Block {
        let mut b = Block { of, ..Default::default() };
        if matches!(of, BlockOf::Style | BlockOf::PositionTry | BlockOf::Keyframe) {
            return Block::style(text, of);
        }
        let descriptors = matches!(of, BlockOf::FontFace | BlockOf::Palette);
        let all = if descriptors { crate::parser::descriptor_list(&tokenize(text)) } else { parse_declarations(text) };
        for d in all {
            b.put(&d.name, &d.value, d.important, true);
        }
        b
    }
    /// Declarations of style, some of which keep the text that they have.
    fn style(text: &str, of: BlockOf) -> Block {
        let mut b = Block { of, ..Default::default() };
        let (t, places, source) = tokenize_at(text);
        for r in crate::parser::declaration_ranges(&t) {
            let from = r.start;
            let Some(d) = crate::parser::declaration(&t[r]) else { continue };
            if of == BlockOf::Keyframe && is_timing(&d.name) {
                continue;
            }
            if d.name.starts_with("--") || crate::substitute::is_pending(&d.value) {
                let colon = (from..t.len()).find(|&i| t[i] == Token::Colon).unwrap_or(from);
                let first = (colon + 1..t.len()).find(|&i| t[i] != Token::Whitespace).unwrap_or(t.len());
                b.put_text(&d.name, &d.value, source_of(&d.value, &places, first, &source), d.important, true);
                continue;
            }
            for d in crate::raw::take_apart(d) {
                b.put(&d.name, &d.value, d.important, true);
            }
        }
        b
    }
    /// Sets something whose text stays as it is.
    fn put_text(&mut self, name: &str, value: &[Token], text: String, important: bool, last_wins: bool) -> bool {
        if self.of == BlockOf::Keyframe && (important || is_timing(name)) {
            return false;
        }
        if self.of == BlockOf::PositionTry && (important || !crate::tries::allows(name)) {
            return false;
        }
        if name.starts_with("--") {
            return accepts(name, value) && self.store(name, text, important, last_wins);
        }
        let name = canonical(name);
        let first = expand(name, value).into_iter().next();
        accepts(name, value) && first.is_some_and(|f| self.store(f.0, text, important, last_wins))
    }

    /// Sets a property from text. Returns false if that changes nothing.
    pub fn set(&mut self, name: &str, value: &str, important: bool) -> bool {
        if matches!(self.of, BlockOf::FontFace | BlockOf::Palette) {
            return !important && self.put(name, &crate::fonts::descriptor_tokens(name, value), false, false);
        }
        let (all, places, source) = tokenize_at(value);
        let tokens = trim(&all);
        if self.of == BlockOf::PositionTry && !crate::tries::allows(name) {
            return false;
        }
        if self.of != BlockOf::Function && (name.starts_with("--") || crate::substitute::is_pending(tokens)) {
            let first = all.iter().take_while(|t| **t == Token::Whitespace).count();
            return self.put_text(name, tokens, source_of(tokens, &places, first, &source), important, false);
        }
        // What is still open at the end is closed there.
        self.put(name, trim(&tokenize(value)), important, false)
    }

    fn put(&mut self, name: &str, value: &[Token], important: bool, last_wins: bool) -> bool {
        if matches!(self.of, BlockOf::FontFace | BlockOf::Palette) {
            let of = if self.of == BlockOf::FontFace { crate::fonts::face_descriptor } else { crate::fonts::palette_descriptor };
            return !important && of(name, value).is_some_and(|(n, v)| self.store(n, v, false, last_wins));
        }
        if self.of == BlockOf::PositionTry && (important || !crate::tries::allows(name)) {
            return false;
        }
        if self.of == BlockOf::Keyframe && (important || is_timing(name)) {
            return false;
        }
        if self.of == BlockOf::Function {
            return !important && (name.starts_with("--") || name == "result") && self.store(name, custom_value(value), false, last_wins);
        }
        if name.starts_with("--") {
            return self.store(name, custom_value(value), important, last_wins);
        }
        if self.of == BlockOf::Page && matches!(name, "size" | "page-orientation") {
            return match page_descriptor(name, trim(value)) {
                Some(v) => self.store(name, v, important, last_wins),
                None => false,
            };
        }
        let old = old_break(name).and_then(|_| crate::grammar::arrange(name, value));
        if old.is_none() && old_break(name).is_some() {
            return false;
        }
        let value = old.as_deref().unwrap_or(value);
        let name = canonical(name);
        let Some(value) = &checked(name, value) else { return false };
        let mut changed = false;
        let all = expand(name, value);
        // What was not known of a shorthand does not matter any more.
        if all.len() > 1 {
            self.decls.retain(|d| d.name != name || last_wins && d.important && !important);
        }
        for (n, v) in all {
            changed |= self.store(n, v, important, last_wins);
        }
        changed
    }

    /// What `all` gives a property that has no declaration of its own.
    fn from_all(&self, name: &str) -> Option<&Decl> {
        self.decls.iter().find(|d| d.name == "all" && name != "all" && !beyond_all(name))
    }
    fn find_or_all(&self, name: &str) -> Option<&Decl> {
        self.find(name).or_else(|| self.from_all(name))
    }

    fn store(&mut self, name: &str, value: String, important: bool, last_wins: bool) -> bool {
        if name == "all" {
            if last_wins && !important && self.find("all").is_some_and(|d| d.important) {
                return false;
            }
            self.decls.retain(|d| beyond_all(&d.name) || last_wins && d.important && !important);
        } else if let Some(all) = self.from_all(name) {
            if last_wins && all.important && !important {
                return false;
            }
            // It says so already.
            if all.important == important && all.value == value {
                let had = self.decls.len();
                self.decls.retain(|d| d.name != name);
                return self.decls.len() != had;
            }
        }
        let hidden = |d: &Decl| d.important && info(&d.name).is_some_and(|i| i.longhands.len() > 1 && i.longhands.contains(&name)) && crate::substitute::is_pending(&tokenize(&d.value));
        if last_wins && !important && name != "all" && self.decls.iter().any(hidden) {
            return false;
        }
        // What a longhand set before does not matter after its shorthand.
        if let Some(i) = info(name).filter(|i| i.longhands.len() > 1 || KEPT.contains(&name)) {
            self.decls.retain(|d| !i.longhands.contains(&d.name.as_str()) || last_wins && d.important && !important);
        }
        let new = Decl { name: name.to_string(), value, important };
        match self.decls.iter().position(|d| d.name == name) {
            Some(i) if last_wins => {
                if self.decls[i].important && !important {
                    return false;
                }
                self.decls.remove(i);
                self.decls.push(new);
                true
            }
            // It has to come after others that say something about the same.
            Some(i) if self.decls[i + 1..].iter().any(|d| overlap(&d.name, name)) => {
                self.decls.remove(i);
                self.decls.push(new);
                true
            }
            Some(i) => {
                let changed = self.decls[i] != new;
                self.decls[i] = new;
                changed
            }
            None => {
                self.decls.push(new);
                true
            }
        }
    }

    fn find(&self, name: &str) -> Option<&Decl> {
        self.decls.iter().find(|d| d.name == name)
    }

    pub fn get(&self, name: &str) -> String {
        if let Some(old) = old_break(name) {
            return old_break_value(old, &self.get(canonical(name)));
        }
        let name = canonical(name);
        if name == "all" && self.decls.iter().any(|d| !beyond_all(&d.name) && d.name != "all") {
            return String::new();
        }
        if let Some(i) = self.decls.iter().position(|d| d.name == name) {
            // It is not known what a shorthand sets before all is replaced.
            let hides = |d: &Decl| {
                let (Some(x), Some(y)) = (info(&d.name), info(name)) else { return false };
                y.longhands.len() > 1 && y.longhands.contains(&x.name) && crate::substitute::is_pending(&tokenize(&self.decls[i].value))
                    || x.longhands.len() > 1 && x.longhands.contains(&y.name) && crate::substitute::is_pending(&tokenize(&d.value))
            };
            if self.decls[i + 1..].iter().any(hides) {
                return String::new();
            }
            return self.decls[i].value.clone();
        }
        let Some(i) = info(name).filter(|i| i.longhands.len() > 1) else {
            return self.from_all(name).map_or(String::new(), |d| d.value.clone());
        };
        // The fonts of the system come with the usual looks.
        let usual = self.find("font").filter(|d| name == "font-variant" && !crate::substitute::is_pending(&tokenize(&d.value)));
        let normal = usual.map(|d| Decl { name: String::new(), value: "normal".into(), important: d.important });
        self.whole(name, i, &|l| self.find_or_all(l).or(normal.as_ref()))
    }

    /// A shorthand put together from its longhands.
    fn whole<'a>(&'a self, name: &str, i: &Info, find: &dyn Fn(&str) -> Option<&'a Decl>) -> String {
        let parts: Option<Vec<&Decl>> = i.longhands.iter().map(|l| find(l)).collect();
        match parts {
            Some(p) if p.iter().all(|d| d.important == p[0].important) => {
                let values: Vec<&str> = p.iter().map(|d| d.value.as_str()).collect();
                put_together(name, &i.longhands, &values, true)
            }
            _ => String::new(),
        }
    }

    pub fn important(&self, name: &str) -> bool {
        let name = canonical(name);
        if let Some(d) = self.find_or_all(name) {
            return d.important;
        }
        let longhands = info(name).map_or(&[][..], |i| &i.longhands[..]);
        !longhands.is_empty() && longhands.iter().all(|l| self.find(l).is_some_and(|d| d.important))
    }

    /// Returns false if there was nothing to remove.
    pub fn remove(&mut self, name: &str) -> bool {
        let name = canonical(name);
        let longhands = info(name).map_or(&[][..], |i| &i.longhands[..]);
        let before = self.decls.len();
        if name == "all" {
            self.decls.retain(|d| beyond_all(&d.name));
        }
        self.decls.retain(|d| d.name != name && !longhands.contains(&d.name.as_str()));
        self.decls.len() != before
    }
}

impl std::fmt::Display for Block {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut done: Vec<&str> = Vec::new();
        let mut first = true;
        for d in &self.decls {
            if done.contains(&d.name.as_str()) {
                continue;
            }
            let mut out = (d.name.as_str(), d.value.clone());
            for p in table().parents.get(d.name.as_str()).into_iter().flatten() {
                let longhands = &table().infos[p].longhands;
                if longhands.iter().any(|l| done.contains(l)) || self.find(p).is_some() {
                    continue;
                }
                let v = self.whole(p, &table().infos[p], &|l| self.find(l));
                if !v.is_empty() {
                    done.extend(longhands);
                    out = (p, v);
                    break;
                }
            }
            if !first {
                f.write_str(" ")?;
            }
            first = false;
            let name = if out.0.starts_with("--") { std::borrow::Cow::Owned(escape(out.0)) } else { out.0.into() };
            write!(f, "{name}: {}{};", out.1, if d.important { " !important" } else { "" })?;
        }
        Ok(())
    }
}

// ---- shorthands -------------------------------------------------------

fn words_of(t: &[Token]) -> Vec<&[Token]> {
    words(t)
}
/// Splits at whitespace outside of any block.
pub(crate) fn words(t: &[Token]) -> Vec<&[Token]> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < t.len() {
        if t[i] == Token::Whitespace {
            i += 1;
            continue;
        }
        let start = i;
        i = if t[i].closer().is_some() { block_end(t, i) + 1 } else { i + 1 };
        // A slash or comma is a word of its own.
        out.push(&t[start..i.min(t.len())]);
    }
    out
}
pub(crate) fn commas(t: &[Token]) -> Vec<&[Token]> {
    crate::selector::split_commas(t)
}

/// The text that tokens from `first` on come from.
fn source_of(t: &[Token], places: &[(u32, u32)], first: usize, source: &[char]) -> String {
    let Some(last) = t.len().checked_sub(1) else { return String::new() };
    let (Some(a), Some(b)) = (places.get(first), places.get(first + last)) else { return token_text(t) };
    let text: String = source[a.0 as usize..b.1 as usize].iter().collect();
    // Something that the end of all text has cut off.
    let cut = b.1 as usize == source.len() && match &t[last] {
        Token::Url(_) => !text.ends_with(')') || text.ends_with("\\)"),
        Token::String(_) => true,
        _ => text.ends_with('\\'),
    };
    if cut { custom_value(t) + &unclosed(t) } else { text + &unclosed(t) }
}
/// What is missing at the end of a value that was cut off.
fn unclosed(t: &[Token]) -> String {
    let mut open: Vec<Token> = Vec::new();
    for t in t {
        match t.closer() {
            Some(c) => open.push(c),
            None if open.last() == Some(t) => drop(open.pop()),
            None => {}
        }
    }
    open.reverse();
    token_text(&open)
}
/// Whether two properties set some of the same longhands.
fn overlap(a: &str, b: &str) -> bool {
    let (Some(x), Some(y)) = (info(a), info(b)) else { return false };
    x.longhands.iter().any(|l| y.longhands.contains(l) || *l == y.name) || y.longhands.contains(&x.name)
}
fn ident(t: &[Token]) -> String {
    match t {
        [Token::Ident(i)] => i.to_ascii_lowercase(),
        _ => String::new(),
    }
}
pub(crate) fn is_color(t: &[Token]) -> bool {
    let mut c = Cur::new(t, Units::default());
    c.color().is_some() && c.done()
}
fn is_time(t: &[Token]) -> bool {
    matches!(t, [Token::Dimension(_, u)] if u.eq_ignore_ascii_case("s") || u.eq_ignore_ascii_case("ms"))
}
const STYLES: &[&str] =
    &["none", "hidden", "solid", "dashed", "dotted", "double", "groove", "ridge", "inset", "outset", "wavy", "auto"];

/// The longhands that a declaration sets.
pub fn expand(name: &str, value: &[Token]) -> Vec<(&'static str, String)> {
    let Some(i) = info(name) else { return Vec::new() };
    let whole = || vec![(i.name, serialize(name, value))];
    let has_var = crate::substitute::is_pending(value);
    if i.longhands.len() < 2 || has_var {
        return whole();
    }
    let all = |v: &str| i.longhands.iter().map(|l| (*l, v.to_string())).collect::<Vec<_>>();
    if is_wide(value) {
        return all(&ident(value));
    }
    if KEPT.contains(&name) {
        return whole();
    }
    let w = words(value);
    let part = |k: usize| serialize(i.longhands[0], w[k]);
    match name {
        "margin" | "padding" | "inset" | "border-width" | "border-style" | "border-color" | "scroll-margin"
        | "scroll-padding" | "corner-shape"
            if (1..=4).contains(&w.len()) =>
        {
            let n = w.len();
            let pick = [0, if n > 1 { 1 } else { 0 }, if n > 2 { 2 } else { 0 }, if n > 3 { 3 } else if n > 1 { 1 } else { 0 }];
            i.longhands.iter().zip(pick).map(|(l, k)| (*l, part(k))).collect()
        }
        "border-radius" => {
            let halves: Vec<&[&[Token]]> = w.split(|t| matches!(t, [Token::Delim('/')])).collect();
            let corner = |h: &[&[Token]], k: usize| {
                let n = h.len();
                let k = [0, if n > 1 { 1 } else { 0 }, if n > 2 { 2 } else { 0 }, if n > 3 { 3 } else if n > 1 { 1 } else { 0 }][k];
                h.get(k).map(|t| serialize("border-top-left-radius", t)).unwrap_or_default()
            };
            (0..4)
                .map(|k| {
                    let (a, b) = (corner(halves[0], k), halves.get(1).map(|h| corner(h, k)));
                    let v = match b {
                        Some(b) if b != a => format!("{a} {b}"),
                        _ => a,
                    };
                    (i.longhands[k], v)
                })
                .collect()
        }
        "container" => {
            let (name, kind) = match w.iter().position(|t| matches!(t, [Token::Delim('/')])) {
                Some(k) => (&w[..k], serialize("container-type", w[k + 1..].concat().as_slice())),
                None => (&w[..], "normal".into()),
            };
            let name = name.iter().map(|t| serialize("container-name", t)).collect::<Vec<_>>().join(" ");
            vec![(i.longhands[0], name), (i.longhands[1], kind)]
        }
        "contain-intrinsic-size" => {
            let first = 1 + (w.len() > 1 && ident(w[0]) == "auto") as usize;
            let join = |w: &[&[Token]]| w.iter().map(|t| serialize("contain-intrinsic-width", t)).collect::<Vec<_>>().join(" ");
            let (a, b) = (join(&w[..first.min(w.len())]), join(&w[first.min(w.len())..]));
            let b = if b.is_empty() { a.clone() } else { b };
            vec![(i.longhands[0], a), (i.longhands[1], b)]
        }
        "flex" => {
            let is_number = |t: &[Token]| matches!(t, [Token::Number(_)]) || gives(t, "");
            let (mut grow, mut shrink, mut basis) = (None, None, None);
            match ident(value).as_str() {
                "none" => return flex(i, "0", "0", "auto"),
                "auto" => return flex(i, "1", "1", "auto"),
                _ => {}
            }
            for t in &w {
                match t {
                    t if grow.is_none() && is_number(t) => grow = Some(serialize("flex-grow", t)),
                    t if shrink.is_none() && basis.is_none() && is_number(t) => shrink = Some(serialize("flex-shrink", t)),
                    t => basis = Some(serialize("flex-basis", t)),
                }
            }
            let or = |v: Option<String>, d: &str| v.unwrap_or(d.to_string());
            let auto = grow.is_none();
            flex(i, &or(grow, "1"), &or(shrink, "1"), &or(basis, if auto { "auto" } else { "0%" }))
        }
        "background-position" | "mask-position" => {
            let lists: Option<Vec<(String, String)>> = commas(value).into_iter().map(|t| {
                position(words(t).into_iter().map(|t| serialize("background-position", t)).collect())
            }).collect();
            let Some(l) = lists else { return whole() };
            let (a, b): (Vec<String>, Vec<String>) = l.into_iter().unzip();
            vec![(i.longhands[0], a.join(", ")), (i.longhands[1], b.join(", "))]
        }
        "background" => expand_background(value),
        "font" => expand_font(i, value, &w),
        "font-variant" => {
            let mut out = all("normal");
            if ident(value) == "none" {
                out[0].1 = "none".into();
            }
            for t in w.iter().filter(|t| !matches!(ident(t).as_str(), "normal" | "none")) {
                let id = match t {
                    [Token::Function(f), ..] => f.to_ascii_lowercase(),
                    t => ident(t),
                };
                let of = match id.as_str() {
                    k if k.ends_with("-ligatures") || k.ends_with("contextual") => "ligatures",
                    k if k.ends_with("caps") || k == "unicase" => "caps",
                    k if k.ends_with("-nums") || k.ends_with("-fractions") || matches!(k, "ordinal" | "slashed-zero") => "numeric",
                    k if k.starts_with("jis") || matches!(k, "simplified" | "traditional" | "full-width" | "proportional-width" | "ruby") => "east-asian",
                    "sub" | "super" => "position",
                    "text" | "emoji" | "unicode" => "emoji",
                    _ => "alternates",
                };
                if let Some(o) = out.iter_mut().find(|o| o.0.ends_with(of)) {
                    let v = serialize(o.0, t);
                    o.1 = if o.1 == "normal" { v } else { format!("{} {v}", o.1) };
                }
            }
            out
        }
        "transition" => layers(i, value, |w| transition_row(w).unwrap_or_default()),
        // The name comes first, then the axis and insets in any order.
        "scroll-timeline" | "view-timeline" => layers(i, value, |w| {
            let is_axis = |t: &&&[Token]| crate::timeline::Axis::parse(&ident(t)).is_some();
            let rest = w.get(1..).unwrap_or_default();
            let inset: Vec<String> = rest.iter().filter(|t| !is_axis(t)).map(|t| serialize("view-timeline-inset", t)).collect();
            let inset = if inset.len() == 2 && inset[0] == inset[1] { inset[0].clone() } else { inset.join(" ") };
            let axis = rest.iter().find(is_axis).map(|t| ident(t));
            let or = |v: Option<String>, usual: &str| Some(v.filter(|v| !v.is_empty()).unwrap_or(usual.into()));
            vec![w.first().map(|t| serialize("view-timeline-name", t)), or(axis, "block"), or(Some(inset), "auto")]
        }),
        "animation" => layers(i, value, |w| animation_row(w).unwrap_or_default()),
        "marker" => all(&serialize("marker-start", value)),
        "list-style" => {
            let mut out = all("initial");
            for t in &w {
                let at = match ident(t).as_str() {
                    "inside" | "outside" => if out[0].1 == "initial" { 0 } else { 2 },
                    "none" => {
                        out[1].1 = "none".into();
                        if out[2].1 == "initial" { 2 } else { continue }
                    }
                    _ if matches!(t, [Token::Url(_)]) || matches!(t, [Token::Function(f), ..] if !f.eq_ignore_ascii_case("symbols")) => 1,
                    _ => 2,
                };
                out[at].1 = serialize(i.longhands[at], t);
            }
            out
        }
        "text-decoration" => {
            let mut out = all("initial");
            let mut lines: Vec<String> = Vec::new();
            for t in &w {
                match ident(t).as_str() {
                    k @ ("none" | "underline" | "overline" | "line-through" | "blink") => lines.push(k.to_string()),
                    k @ ("solid" | "double" | "dotted" | "dashed" | "wavy") => out[2].1 = k.to_string(),
                    _ if is_color(t) => out[3].1 = serialize("color", t),
                    _ => out[1].1 = serialize("text-decoration-thickness", t),
                }
            }
            if !lines.is_empty() {
                out[0].1 = lines.join(" ");
            }
            out
        }
        "border-image" => {
            let parts = crate::border_image::take_apart(&w).unwrap_or_default();
            i.longhands.iter().copied().zip(parts).collect()
        }
        "columns" => {
            let mut out = all("auto");
            let slash = w.iter().position(|t| matches!(t, [Token::Delim('/')]));
            for t in &w[..slash.unwrap_or(w.len())] {
                match t {
                    [Token::Number(n)] if *n != 0.0 => out[1].1 = serialize("column-count", t),
                    _ if ident(t) == "auto" => {}
                    _ => out[0].1 = serialize("column-width", t),
                }
            }
            if let Some(t) = slash.and_then(|k| w.get(k + 1)) {
                out[2].1 = serialize("column-height", t);
            }
            out
        }
        "offset" => {
            // Position, path, distance, rotation, anchor.
            let mut out = ["normal", "none", "0px", "auto", "auto"].map(str::to_string);
            let end = w.iter().position(|t| matches!(t, [Token::Delim('/')])).unwrap_or(w.len());
            let join = |l: &[&[Token]]| l.join(&Token::Whitespace);
            if end < w.len() {
                out[4] = serialize("offset-anchor", &join(&w[end + 1..]));
            }
            let is_box = |t: &[Token]| ident(t).ends_with("-box");
            let is_path = |t: &[Token]| match t {
                [Token::Function(f), ..] => !crate::math::is_math(f),
                [Token::Url(_)] => true,
                _ => is_box(t) || ident(t) == "none",
            };
            let start = w[..end].iter().position(|t| is_path(t)).unwrap_or(end);
            if start > 0 {
                out[0] = serialize("offset-position", &join(&w[..start]));
            }
            let mut rest = &w[start..end];
            if !rest.is_empty() {
                let n = if rest.len() > 1 && is_path(rest[1]) { 2 } else { 1 };
                out[1] = serialize("offset-path", &join(&rest[..n]));
                rest = &rest[n..];
            }
            let turns = |t: &[Token]| match t {
                [Token::Ident(_)] => true,
                [Token::Dimension(_, u)] => ["deg", "grad", "rad", "turn"].iter().any(|a| u.eq_ignore_ascii_case(a)),
                _ => crate::math::gives(t, "deg"),
            };
            let (turn, far): (Vec<&[Token]>, Vec<&[Token]>) = rest.iter().partition(|t| turns(t));
            if !far.is_empty() {
                out[2] = serialize("offset-distance", &join(&far));
            }
            if !turn.is_empty() {
                out[3] = serialize("offset-rotate", &join(&turn));
            }
            i.longhands.iter().copied().zip(out).collect()
        }
        "column-rule" | "row-rule" | "rule" => {
            // Each longhand has a list of the same shape.
            let mut out = [Vec::new(), Vec::new(), Vec::new()];
            let sort = |t: &[Token]| {
                let mut v = ["medium", "none", "currentcolor"].map(str::to_string);
                for t in words(t) {
                    if BorderStyle::from_keyword(&ident(t)).is_some() {
                        v[1] = ident(t);
                    } else if is_color(t) {
                        v[2] = serialize("color", t);
                    } else {
                        v[0] = serialize("column-rule-width", t);
                    }
                }
                v
            };
            for t in commas(value) {
                match trim(t) {
                    [Token::Function(f), inner @ .., Token::CloseParen] if f.eq_ignore_ascii_case("repeat") => {
                        let l = commas(inner);
                        let times = token_text(trim(l[0]));
                        let rows: Vec<_> = l[1..].iter().map(|t| sort(t)).collect();
                        for (k, o) in out.iter_mut().enumerate() {
                            let l: Vec<&str> = rows.iter().map(|r| r[k].as_str()).collect();
                            o.push(format!("repeat({times}, {})", l.join(", ")));
                        }
                    }
                    t => out.iter_mut().zip(sort(t)).for_each(|(o, v)| o.push(v)),
                }
            }
            i.longhands.iter().zip(out.iter().cycle()).map(|(l, v)| (*l, v.join(", "))).collect()
        }
        _ if name.starts_with("rule-") && !name.contains("inset") => all(&serialize(i.longhands[0], value)),
        _ if name.contains("rule-inset") => {
            let mut halves = w.split(|t| matches!(t, [Token::Delim('/')]));
            let first = halves.next().unwrap_or_default();
            let second = halves.next().unwrap_or(first);
            let pick = |l: &str| {
                let half = if l.contains("-junction-") { second } else { first };
                let at = if l.ends_with("-end") { half.len().saturating_sub(1) } else { 0 };
                half.get(at).map(|t| serialize(l, t)).unwrap_or_default()
            };
            i.longhands.iter().map(|l| (*l, pick(l))).collect()
        }
        "animation-range" | "timeline-trigger-activation-range" => layers(i, value, |w| {
            let [start, end] = range_row(w, "normal");
            vec![Some(start), Some(end)]
        }),
        "timeline-trigger-active-range" => layers(i, value, |w| {
            let [start, end] = range_row(w, "auto");
            vec![Some(start), Some(end)]
        }),
        // The name, the timeline, and the ranges with a slash between them.
        "timeline-trigger" => layers(i, value, |w| {
            let slash = w.iter().position(|t| matches!(t, [Token::Delim('/')]));
            let (mut front, back) = (&w[..slash.unwrap_or(w.len())], slash.map(|at| &w[at + 1..]).unwrap_or_default());
            let mut name = None;
            if let [t @ [Token::Ident(k)], rest @ ..] = front {
                if k.starts_with("--") || ident(t) == "none" {
                    (name, front) = (Some(serialize("timeline-trigger-name", t)), rest);
                }
            }
            let mut source = None;
            if let [t, rest @ ..] = front {
                let is = matches!(t, [Token::Ident(k)] if k.starts_with("--")) || matches!(ident(t).as_str(), "none" | "auto")
                    || matches!(t, [Token::Function(f), ..] if f.eq_ignore_ascii_case("view") || f.eq_ignore_ascii_case("scroll"));
                if is {
                    (source, front) = (Some(serialize("timeline-trigger-source", t)), rest);
                }
            }
            let mut out = vec![name, source];
            for (w, usual) in [(front, "normal"), (back, "auto")] {
                out.extend(if w.is_empty() { [None, None] } else { range_row(w, usual).map(Some) });
            }
            out
        }),
        "mask" => {
            let layers: Option<Vec<_>> = commas(value).into_iter().map(mask_layer).collect();
            let Some(l) = layers else { return whole() };
            i.longhands.iter().enumerate().map(|(k, n)| (*n, l.iter().map(|l| l[k].as_str()).collect::<Vec<_>>().join(", "))).collect()
        }
        "text-emphasis" => {
            let (color, rest): (Vec<&[Token]>, Vec<&[Token]>) = w.iter().copied().partition(|t| is_color(t));
            let style = rest.iter().map(|t| serialize("text-emphasis-style", t)).collect::<Vec<_>>().join(" ");
            let color = color.first().map_or("currentcolor".into(), |t| serialize("color", t));
            vec![(i.longhands[0], if style.is_empty() { "none".into() } else { style }), (i.longhands[1], color)]
        }
        "position-try" => {
            let ordered = w.len() > 1 && matches!(ident(w[0]).as_str(), "normal" | "most-width" | "most-height" | "most-inline-size" | "most-block-size");
            let order = if ordered { ident(w[0]) } else { "normal".into() };
            let at = if ordered { w[0].len() } else { 0 };
            vec![(i.longhands[0], order), (i.longhands[1], serialize(i.longhands[1], trim(&value[at..])))]
        }
        "font-synthesis" => {
            let has = |k: &str| w.iter().any(|t| ident(t) == k);
            let of = |k: &str| if has(k) { "auto" } else { "none" }.to_string();
            let style = if has("oblique-only") { "oblique-only".into() } else { of("style") };
            vec![(i.longhands[0], of("weight")), (i.longhands[1], style), (i.longhands[2], of("small-caps")), (i.longhands[3], of("position"))]
        }
        "white-space" => match crate::properties::white_space(&token_text(value)) {
            Some((a, b)) => vec![(i.longhands[0], a.into()), (i.longhands[1], if b { "nowrap" } else { "wrap" }.into())],
            None => whole(),
        },
        "text-box" => {
            let (trims, edges): (Vec<String>, Vec<String>) = w.iter().map(|t| ident(t)).filter(|k| k != "normal").partition(|k| k == "none" || k.starts_with("trim-"));
            let trim = trims.into_iter().next().unwrap_or(if edges.is_empty() { "none" } else { "trim-both" }.into());
            vec![(i.longhands[0], trim), (i.longhands[1], if edges.is_empty() { "auto".into() } else { edges.join(" ") })]
        }
        "text-wrap" => {
            let mut out = vec![(i.longhands[0], "wrap".to_string()), (i.longhands[1], "auto".to_string())];
            for t in &w {
                let k = ident(t);
                let at = !matches!(k.as_str(), "wrap" | "nowrap") as usize;
                out[at].1 = k;
            }
            out
        }
        "flex-flow" => {
            let mut out = all("row");
            out[1].1 = "nowrap".into();
            for t in &w {
                let k = ident(t);
                if !k.contains("wrap") && k != "balance" {
                    out[0].1 = k;
                } else if out[1].1 == "nowrap" || out[1].1 == "wrap" {
                    out[1].1 = k;
                } else if k != "wrap" {
                    out[1].1 = "wrap-reverse balance".into();
                }
            }
            out
        }
        "grid" | "grid-template" => match crate::grid::longhands(name, value) {
            Some(parts) => i.longhands.iter().zip(parts).map(|(l, t)| (*l, serialize(l, &t))).collect(),
            None => whole(),
        },
        "place-items" | "place-content" | "place-self" => match crate::properties::placed(name, value) {
            Some((a, b)) => vec![(i.longhands[0], a), (i.longhands[1], b)],
            None => whole(),
        },
        "grid-area" | "grid-row" | "grid-column" => {
            let parts: Vec<String> = value.split(|t| *t == Token::Delim('/')).map(|t| serialize("grid-row-start", trim(t))).collect();
            let of = |k: usize| {
                // What is left out repeats a name, and is `auto` otherwise.
                let from = |k: usize| parts.get(k).filter(|s| is_line_name(s)).cloned().unwrap_or("auto".into());
                parts.get(k).cloned().unwrap_or_else(|| match k {
                    1 => from(0),
                    2 => from(0),
                    _ => from(if parts.len() < 2 { 0 } else { 1 }),
                })
            };
            i.longhands.iter().enumerate().map(|(k, l)| (*l, of(k))).collect()
        }
        _ if i.longhands.iter().any(|l| l.ends_with("-width")) && i.longhands.iter().any(|l| l.ends_with("-style")) => {
            // Some say what the parts are that they leave out.
            let usual = if is_plain_border(name) { USUAL_BORDER } else { ["initial"; 3] };
            let [mut width, mut style, mut color] = usual.map(str::to_string);
            for t in &w {
                if STYLES.contains(&ident(t).as_str()) {
                    style = ident(t);
                } else if is_color(t) {
                    color = serialize("color", t);
                } else {
                    width = serialize("border-top-width", t);
                }
            }
            let of = |l: &str| match l.rsplit('-').next() {
                _ if l.contains("image") => info(l).map_or("initial", |i| i.initial).into(),
                Some("width") => width.clone(),
                Some("style") => style.clone(),
                Some("color") => color.clone(),
                _ => info(l).map_or("initial", |i| i.initial).into(),
            };
            i.longhands.iter().map(|l| (*l, of(l))).collect()
        }
        _ if i.longhands.len() == 2 && (1..=2).contains(&w.len()) => {
            let b = serialize(i.longhands[1], w[w.len() - 1]);
            vec![(i.longhands[0], part(0)), (i.longhands[1], b)]
        }
        _ => whole(),
    }
}

fn flex(i: &'static Info, grow: &str, shrink: &str, basis: &str) -> Vec<(&'static str, String)> {
    i.longhands.iter().copied().zip([grow, shrink, basis].map(str::to_string)).collect()
}

/// The longhands of one animation in the shorthand, if it is a valid one.
/// The two ends of a range of a timeline. Without a second one it is the end
/// of the part that the first one names.
fn range_row(w: &[&[Token]], usual: &str) -> [String; 2] {
    // Each end is a word, a length, or the name of a range with a length.
    let mut ends: Vec<(String, bool)> = Vec::new();
    for t in w {
        let v = serialize("animation-range-start", t);
        let word = matches!(v.as_str(), "normal" | "auto");
        let named = !word && ident(t) != "";
        match ends.last_mut() {
            Some((last, open)) if *open && !named && !word => {
                *last += &format!(" {v}");
                *open = false;
            }
            _ => ends.push((v, named)),
        }
    }
    let mut ends = ends.into_iter().map(|e| e.0);
    let start = ends.next().unwrap_or(usual.into());
    let end = ends.next().unwrap_or(range_name(&start).unwrap_or(usual).to_string());
    let short = |v: &str, usual: &str| v.strip_suffix(usual).filter(|k| !k.is_empty()).unwrap_or(v).to_string();
    [short(&start, " 0%"), short(&end, " 100%")]
}
/// The part of a timeline that an edge names.
fn range_name(s: &str) -> Option<&str> {
    let k = s.split(' ').next()?;
    (k.starts_with(|c: char| c.is_ascii_alphabetic()) && !k.contains('(') && !matches!(k, "normal" | "auto")).then_some(k)
}
/// The text for both ends of a range.
fn range_text(a: &str, b: &str, usual: &str) -> String {
    let of = |s: &str| if s == "initial" { usual.to_string() } else { s.to_string() };
    let (a, b) = (of(a), of(b));
    if b == range_name(&a).unwrap_or(usual) || usual == "normal" && range_name(&a).is_none() && b == "100%" { a } else { format!("{a} {b}") }
}

/// Whether this is a time before zero, which cannot be how long something takes.
fn is_before(t: &[Token]) -> bool {
    is_time(t) && matches!(t, [Token::Dimension(v, _)] if *v < 0.0)
}
/// The property, duration, easing, delay and behaviour of one transition.
fn transition_row(w: &[&[Token]]) -> Option<Vec<Option<String>>> {
    let mut out: Vec<Option<String>> = vec![None; 5];
    for t in w {
        let id = ident(t);
        let time = is_time(t) || matches!(t, [Token::Function(_), ..]) && gives(t, "s");
        let function = !time && matches!(t, [Token::Function(_), ..]);
        let at = if time {
            if out[1].is_none() && !is_before(t) { 1 } else { 3 }
        } else if matches!(id.as_str(), "allow-discrete" | "normal") && out[4].is_none() {
            4
        } else if function || out[2].is_none() && EASINGS.contains(&id.as_str()) {
            2
        } else {
            0
        };
        if out[at].is_some() || at == 0 && (is_wide(t) || !matches!(t, [Token::Ident(_)])) {
            return None;
        }
        let name = ["transition-property", "transition-duration", "transition-timing-function", "transition-delay", "transition-behavior"][at];
        out[at] = Some(serialize(name, t));
    }
    Some(out)
}

fn animation_row(w: &[&[Token]]) -> Option<Vec<Option<String>>> {
    let mut out: Vec<Option<String>> = vec![None; 8];
    for t in w {
        let id = ident(t);
        let at = if is_time(t) {
            if out[0].is_none() && !is_before(t) { 0 } else { 2 }
        } else if matches!(t, [Token::Function(f), ..] if !f.eq_ignore_ascii_case("ident")) || EASINGS.contains(&id.as_str()) {
            1
        } else if id == "infinite" || matches!(t, [Token::Number(_)]) {
            3
        } else if matches!(id.as_str(), "normal" | "reverse" | "alternate" | "alternate-reverse") {
            4
        } else if matches!(id.as_str(), "forwards" | "backwards" | "both" | "none") {
            5
        } else if matches!(id.as_str(), "running" | "paused") {
            6
        } else if id == "auto" && out[0].is_none() {
            0
        } else {
            7
        };
        // A word that has its place already is the name.
        let at = if out[at].is_some() && matches!(t, [Token::Ident(_)]) { 7 } else { at };
        if out[at].is_some() || at == 7 && is_wide(t) {
            return None;
        }
        out[at] = Some(serialize(if at == 1 { "animation-timing-function" } else { "animation-name" }, t));
    }
    Some(out)
}

const EASINGS: &[&str] = &["ease", "linear", "ease-in", "ease-out", "ease-in-out", "step-start", "step-end"];

/// Shorthands with a list of layers. `f` finds the value of each longhand.
fn layers(
    i: &'static Info,
    value: &[Token],
    f: impl Fn(&[&[Token]]) -> Vec<Option<String>>,
) -> Vec<(&'static str, String)> {
    let rows: Vec<Vec<Option<String>>> = commas(value).into_iter().map(|l| f(&words(l))).collect();
    let initial = |l: &str| info(l).map_or("", |i| split_top(i.initial).first().copied().unwrap_or("")).to_string();
    i.longhands
        .iter()
        .enumerate()
        .map(|(k, l)| {
            let column: Vec<Option<&String>> = rows.iter().map(|r| r.get(k).and_then(|v| v.as_ref())).collect();
            let explicit = matches!(i.name, "animation" | "transition") || i.name == "timeline-trigger";
            if column.iter().all(|v| v.is_none()) && !explicit {
                return (*l, "initial".to_string());
            }
            let initial = if *l == "animation-duration" { "auto".to_string() } else { initial(l) };
            // The shorthand only resets these.
            if i.name == "animation" && matches!(*l, "animation-timeline" | "animation-range-start" | "animation-range-end") {
                return (*l, initial);
            }
            (*l, column.into_iter().map(|v| v.cloned().unwrap_or(initial.clone())).collect::<Vec<_>>().join(", "))
        })
        .collect()
}

/// The two parts of a position, or nothing if it is invalid.
fn position(mut w: Vec<String>) -> Option<(String, String)> {
    let across = |s: &String| matches!(s.as_str(), "left" | "right");
    let down = |s: &String| matches!(s.as_str(), "top" | "bottom");
    let word = |s: &String| across(s) || down(s) || s == "center";
    match w.len() {
        1 if down(&w[0]) => w.insert(0, "center".into()),
        1 => w.push("center".into()),
        2 => {
            if down(&w[0]) || across(&w[1]) {
                w.swap(0, 1);
                if !word(&w[0]) || !word(&w[1]) {
                    return None;
                }
            }
            if down(&w[0]) || across(&w[1]) {
                return None;
            }
        }
        3 | 4 => {
            // Each side can have a distance from it.
            let mut parts: Vec<(String, bool)> = Vec::new();
            for t in w {
                match parts.last_mut() {
                    _ if word(&t) => parts.push((t, false)),
                    Some((side, far)) if !*far && side != "center" => {
                        *side += &format!(" {t}");
                        *far = true;
                    }
                    _ => return None,
                }
            }
            let [(a, _), (b, _)] = &parts[..] else { return None };
            let (a, b) = if down(&a.split(' ').next()?.into()) || across(&b.split(' ').next()?.into()) { (b, a) } else { (a, b) };
            if down(&a.split(' ').next()?.into()) || across(&b.split(' ').next()?.into()) {
                return None;
            }
            return Some((a.clone(), b.clone()));
        }
        _ => return None,
    }
    let b = w.pop()?;
    Some((w.pop()?, b))
}

/// What the parts of a layer of `background` are when they are left out.
const BACKGROUND: [&str; 9] = ["none", "0%", "0%", "auto", "repeat", "scroll", "padding-box", "border-box", "transparent"];

fn expand_background(value: &[Token]) -> Vec<(&'static str, String)> {
    let i = info("background").expect("a known property");
    let color;
    let mut out = layers(i, value, |w| {
        // image, position x, position y, size, repeat, attachment, origin, clip, color
        let mut out: Vec<Option<String>> = vec![None; 9];
        let (mut places, mut size, mut after_slash) = (Vec::new(), Vec::new(), false);
        let (mut boxes, mut border, mut text) = (Vec::new(), false, false);
        for t in w {
            let id = ident(t);
            match id.as_str() {
                "repeat" | "no-repeat" | "repeat-x" | "repeat-y" | "round" | "space" => {
                    out[4] = Some(out[4].take().map_or(id.clone(), |o| format!("{o} {id}")))
                }
                "scroll" | "fixed" | "local" => out[5] = Some(id),
                "border-box" | "padding-box" | "content-box" => boxes.push(id),
                "border-area" => border = true,
                "text" => text = true,
                "none" => out[0] = Some(id),
                _ if matches!(t, [Token::Delim('/')]) => after_slash = true,
                _ if is_color(t) => out[8] = Some(serialize("color", t)),
                _ if matches!(t, [Token::Url(_)]) || matches!(t, [Token::Function(f), ..] if !crate::math::is_math(f)) => {
                    out[0] = Some(serialize("background-image", t))
                }
                _ if after_slash => size.push(serialize("background-size", t)),
                _ => places.push(serialize("background-position", t)),
            }
        }
        out[4] = out[4].take().map(|r| match r.as_str() {
            "repeat no-repeat" => "repeat-x".into(),
            "no-repeat repeat" => "repeat-y".into(),
            r => r.split_once(' ').filter(|(a, b)| a == b).map_or(r, |p| p.0).to_string(),
        });
        out[6] = boxes.first().cloned().or(border.then(|| "border-box".into()));
        out[7] = match (border, text) {
            (true, true) => Some("border-area text".into()),
            (true, false) => Some("border-area".into()),
            (false, true) => Some("text".into()),
            _ => boxes.last().cloned(),
        };
        if let Some((x, y)) = position(places) {
            out[1] = Some(x);
            out[2] = Some(y);
        }
        if !size.is_empty() {
            if size.len() == 1 && !matches!(size[0].as_str(), "cover" | "contain" | "auto") {
                size.push("auto".into());
            }
            size.dedup_by(|a, b| a == "auto" && b == "auto");
            out[3] = Some(size.join(" "));
        }
        out.iter_mut().zip(BACKGROUND).take(8).for_each(|(o, d)| *o = Some(o.take().unwrap_or(d.into())));
        out
    });
    // Only the last layer has a colour.
    if let Some(c) = out.last_mut() {
        color = match split_top(&c.1).last() {
            Some(l) if *l != "initial" => l.to_string(),
            _ => BACKGROUND[8].into(),
        };
        c.1 = color;
    }
    out
}

/// What the parts of a layer of `mask` are when they are left out: the image, position, size, repetition, origin,
/// clip, operator and mode.
const MASK: [&str; 8] = ["none", "0% 0%", "auto", "repeat", "border-box", "border-box", "add", "match-source"];

/// Takes a layer of `mask` apart.
fn mask_layer(t: &[Token]) -> Option<[String; 8]> {
    let mut out = MASK.map(str::to_string);
    let mut seen = [false; 8];
    let mut set = |k: usize, v: String| {
        out[k] = v;
        !std::mem::replace(&mut seen[k], true)
    };
    let w = words(t);
    let (mut boxes, mut k) = (Vec::new(), 0);
    if w.is_empty() {
        return None;
    }
    let arranged = |name: &str, w: &[&[Token]]| {
        let t: Vec<Token> = w.join(&Token::Whitespace);
        crate::grammar::arrange(name, &t).map(|v| serialize(name, &v))
    };
    while k < w.len() {
        let id = ident(w[k]);
        let fresh = match id.as_str() {
            "repeat" | "no-repeat" | "repeat-x" | "repeat-y" | "round" | "space" => {
                let two = w.get(k + 1).is_some_and(|t| matches!(ident(t).as_str(), "repeat" | "no-repeat" | "round" | "space")) && !id.ends_with(['x', 'y']);
                k += two as usize;
                set(3, arranged("mask-repeat", &w[k - two as usize..=k])?)
            }
            "border-box" | "padding-box" | "content-box" | "fill-box" | "stroke-box" | "view-box" | "no-clip" => {
                boxes.push(id);
                true
            }
            "add" | "subtract" | "intersect" | "exclude" => set(6, id),
            "alpha" | "luminance" | "match-source" => set(7, id),
            "none" => set(0, id),
            _ if crate::grammar::check("mask-image", w[k]) == Some(true) => set(0, serialize("mask-image", w[k])),
            _ => {
                let place = (1..=4.min(w.len() - k)).rev().find_map(|n| arranged("mask-position", &w[k..k + n]).map(|v| (n, v)));
                let (n, v) = place?;
                k += n;
                if matches!(w.get(k), Some([Token::Delim('/')])) {
                    let size = (1..=2.min(w.len() - k - 1)).rev().find_map(|n| arranged("mask-size", &w[k + 1..k + 1 + n]).map(|v| (n, v)));
                    let (n, v) = size?;
                    k += n + 1;
                    set(2, v);
                }
                k -= 1;
                set(1, v)
            }
        };
        if !fresh {
            return None;
        }
        k += 1;
    }
    match &boxes[..] {
        [] => {}
        [a] if a == "no-clip" => out[5] = a.clone(),
        [a] => (out[4], out[5]) = (a.clone(), a.clone()),
        [a, b] if a == "no-clip" && b != "no-clip" => (out[4], out[5]) = (b.clone(), a.clone()),
        [a, b] if a != "no-clip" => (out[4], out[5]) = (a.clone(), b.clone()),
        _ => return None,
    }
    // A size with the usual height only has a width.
    Some(out)
}

/// Writes a layer of `mask`, without what is usual.
fn mask_text(l: &[String; 8]) -> String {
    let own = |k: usize| l[k] != MASK[k];
    let mut out: Vec<&str> = Vec::new();
    out.extend(own(0).then_some(l[0].as_str()));
    if own(1) || own(2) {
        out.push(&l[1]);
    }
    if own(2) {
        out.extend(["/", &l[2]]);
    }
    out.extend(own(3).then_some(l[3].as_str()));
    if l[4] == l[5] {
        out.extend(own(4).then_some(l[4].as_str()));
    } else {
        out.extend((own(4) || l[5] != "no-clip").then_some(l[4].as_str()));
        out.push(&l[5]);
    }
    out.extend(own(6).then_some(l[6].as_str()));
    out.extend(own(7).then_some(l[7].as_str()));
    if out.is_empty() { "none".into() } else { out.join(" ") }
}

/// A `mask` in its usual form, if it is valid.
pub(crate) fn mask(value: &[Token]) -> Option<String> {
    commas(value).into_iter().map(|t| Some(mask_text(&mask_layer(t)?))).collect::<Option<Vec<_>>>().map(|l| l.join(", "))
}

/// The value that `font` gives a longhand it does not mention.
fn plain_font(longhand: &str) -> &'static str {
    match longhand {
        "font-weight" | "font-width" | "line-height" => "normal",
        l => info(l).map_or("initial", |i| &i.initial),
    }
}
/// The keyword for a width, or nothing if it has none.
fn width_word(v: &str) -> Option<&'static str> {
    let t = tokenize(v);
    let mut c = Cur::new(&t, Units::default());
    let n = c.lp().map(|l| l.resolve(100.0));
    crate::fonts::WIDTHS.iter().find(|w| w.0 == v || Some(w.1) == n).map(|w| w.0)
}
/// Puts `font` together, unless something is not as it would make it.
fn whole_font(value: &dyn Fn(&str) -> String, longhands: &[&str]) -> Option<String> {
    let said = ["font-style", "font-variant-caps", "font-weight", "font-width", "font-size", "line-height", "font-family"];
    if longhands.iter().any(|l| if said.contains(l) { value(l) == "initial" } else { value(l) != plain_font(l) }) {
        return None;
    }
    let caps = value("font-variant-caps");
    let width = value("font-width");
    if !matches!(&*caps, "normal" | "small-caps") {
        return None;
    }
    let mut out = [value("font-style"), caps, value("font-weight"), width_word(&width)?.to_string()].to_vec();
    out.retain(|v| v != "normal");
    let line = value("line-height");
    out.push(value("font-size") + &if line == "normal" { String::new() } else { format!(" / {line}") });
    out.push(value("font-family"));
    Some(out.join(" "))
}

fn expand_font(i: &'static Info, value: &[Token], w: &[&[Token]]) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = i.longhands.iter().map(|l| (*l, plain_font(l).to_string())).collect();
    let mut set = |name: &str, v: String| {
        if let Some(o) = out.iter_mut().find(|o| o.0 == name) {
            o.1 = v;
        }
    };
    let mut k = 0;
    while k < w.len() {
        let id = ident(w[k]);
        match id.as_str() {
            "normal" => {}
            "oblique" if matches!(w.get(k + 1), Some([Token::Dimension(_, u), ..]) if ["deg", "grad", "rad", "turn"].iter().any(|a| u.eq_ignore_ascii_case(a))) => {
                k += 1;
                let whole = [&[Token::Ident("oblique".into()), Token::Whitespace], w[k]].concat();
                set("font-style", serialize("", &crate::grammar::arrange("font-style", &whole).unwrap_or(whole[..].into())));
            }
            "italic" | "oblique" => set("font-style", id),
            "small-caps" => set("font-variant-caps", id),
            "bold" | "bolder" | "lighter" => set("font-weight", id),
            _ if id.contains("condensed") || id.contains("expanded") => set("font-width", id),
            _ if matches!(w[k], [Token::Number(_)]) || crate::math::gives(w[k], "") => set("font-weight", serialize("font-weight", w[k])),
            _ => break,
        }
        k += 1;
    }
    let Some(size) = w.get(k) else {
        return vec![(i.name, serialize("font", value))];
    };
    set("font-size", serialize("font-size", size));
    k += 1;
    if matches!(w.get(k), Some([Token::Delim('/')])) {
        if let Some(l) = w.get(k + 1) {
            set("line-height", serialize("line-height", l));
        }
        k += 2;
    }
    match w.get(k).and_then(|f| f.first()) {
        Some(first) => {
            let start = value.iter().position(|t| std::ptr::eq(t, first)).unwrap_or(0);
            set("font-family", serialize("font-family", trim(&value[start..])));
        }
        // A system font.
        None => return vec![(i.name, serialize("font", value))],
    }
    out
}

/// The value of a shorthand from those of its longhands, or nothing if it
/// cannot express them.
pub fn compose(name: &str, longhands: &[&str], v: &[&str]) -> String {
    put_together(name, longhands, v, false)
}
fn put_together(name: &str, longhands: &[&str], v: &[&str], declared: bool) -> String {
    // Where `initial` does not stand for what has been left out, it is like the other words for everything.
    let strict = matches!(name, "margin" | "padding" | "inset" | "border-width" | "border-style" | "border-color" | "scroll-margin" | "scroll-padding" | "border-radius" | "flex" | "font-variant" | "overflow");
    let wide = |s: &str| matches!(s, "inherit" | "unset" | "revert" | "revert-layer" | "revert-rule") || strict && s == "initial";
    if v.iter().any(|x| wide(x) || x.is_empty()) {
        return if v.iter().all(|x| *x == v[0]) { v[0].to_string() } else { String::new() };
    }
    if v.iter().all(|x| *x == "initial") {
        return "initial".into();
    }
    let value = |l: &str| longhands.iter().position(|x| *x == l).map_or("", |i| v[i]);
    match name {
        "margin" | "padding" | "inset" | "border-width" | "border-style" | "border-color" | "scroll-margin"
        | "scroll-padding" | "corner-shape" => four(v),
        "border-radius" => {
            let split: Vec<(&str, &str)> = v.iter().map(|x| split_space(x)).collect();
            let (a, b): (Vec<&str>, Vec<&str>) = split.into_iter().unzip();
            if a == b { four(&a) } else { format!("{} / {}", four(&a), four(&b)) }
        }
        "border" | "border-block" | "border-inline" => {
            if longhands.iter().zip(v).any(|(l, x)| l.contains("image") && *x != "initial" && info(l).is_some_and(|i| i.initial != *x)) {
                return String::new();
            }
            let of = |end: &str| -> Option<&str> {
                let mut all = longhands.iter().zip(v).filter(|(l, _)| l.ends_with(end) && !l.contains("image"));
                let first = all.next()?.1;
                all.all(|(_, x)| x == first).then_some(*first)
            };
            match (of("-width"), of("-style"), of("-color")) {
                (Some(w), Some(s), Some(c)) => {
                    let r = [w, s, c].into_iter().zip(USUAL_BORDER).filter(|(x, usual)| x != usual).map(|x| x.0);
                    r.collect::<Vec<_>>().join(" ")
                }
                _ => String::new(),
            }
        }
        "background" => {
            if v.contains(&"initial") {
                return String::new();
            }
            let columns: Vec<Vec<&str>> = v.iter().map(|x| split_top(x)).collect();
            let count = columns[0].len();
            let mut out = Vec::new();
            for k in 0..count {
                let at = |c: usize| {
                    let x = columns[c].get(if c == 8 { 0 } else { k }).copied().unwrap_or("initial");
                    if x == "initial" || x == BACKGROUND[c] || c == 8 && x == "rgba(0, 0, 0, 0)" { "" } else { x }
                };
                let mut s: Vec<String> = vec![at(0).into()];
                let has_size = !at(3).is_empty();
                if has_size || !at(1).is_empty() || !at(2).is_empty() {
                    // An offset from an edge needs one on both sides.
                    let or = |c: usize| if at(c).is_empty() { "0%" } else { at(c) };
                    let (x, y) = (or(1), or(2));
                    let edges = |s: &str| s.contains(' ') && !s.starts_with("calc(");
                    let is_edge = |s: &str| matches!(s, "left" | "right" | "top" | "bottom" | "center");
                    let (x, y) = match (edges(x), edges(y)) {
                        (true, false) if !is_edge(y) => (x.to_string(), format!("top {y}")),
                        (false, true) if !is_edge(x) => (format!("left {x}"), y.to_string()),
                        _ => (x.to_string(), y.to_string()),
                    };
                    s.push(format!("{x} {y}"));
                }
                if has_size {
                    s.push(format!("/ {}", at(3)));
                }
                s.extend([4, 5].map(|c| at(c).to_string()));
                let area = |c: usize| if at(c).is_empty() { BACKGROUND[c] } else { at(c) };
                if area(6) == area(7) || area(6) == "border-box" && area(7).starts_with("border-area") {
                    s.push(area(7).into());
                } else if !at(6).is_empty() || !at(7).is_empty() {
                    s.extend([area(6).to_string(), area(7).to_string()]);
                }
                if k + 1 == count && !at(8).is_empty() {
                    s.push(v[8].into());
                }
                let s = s.into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
                out.push(if s.is_empty() { "none".into() } else { s });
            }
            out.join(", ")
        }
        "font" => {
            whole_font(&|l| value(l).to_string(), longhands).unwrap_or_default()
        }
        "transition" | "animation" => {
            let mut columns: Vec<Vec<&str>> = v.iter().map(|x| split_top(x)).collect();
            if name == "animation" {
                // Timelines and ranges have no place in it.
                let usual = |k: usize, c: &[&str]| c == ["initial"] || c == [info(longhands[k]).map_or("", |i| i.initial)];
                if (8..columns.len()).any(|k| !usual(k, &columns[k])) {
                    return String::new();
                }
                columns.truncate(8);
            }
            let count = columns.iter().map(Vec::len).max().unwrap_or(1);
            // What a rule says has all parts, and what comes out of the
            // cascade only those that matter.
            let whole = name == "animation" && declared;
            let rows = (0..count).map(|k| {
                // A delay needs the duration before it.
                let part = |n: &str| longhands.iter().position(|l| l.ends_with(n)).map_or("0s", |i| columns[i][k % columns[i].len()]);
                let late = !declared && !matches!(part("-delay"), "0s" | "initial");
                let row = columns.iter().zip(longhands).filter_map(|(c, l)| {
                    let x = c[k % c.len()];
                    if late && l.ends_with("-duration") {
                        return Some(if matches!(x, "auto" | "initial") { "0s" } else { x });
                    }
                    // A word that would be taken for something else has that before it.
                    let name = if name == "animation" { part("-name") } else { "" };
                    let clear = match l.strip_prefix("animation-").unwrap_or("") {
                        "timing-function" => EASINGS.contains(&name),
                        "direction" => matches!(name, "normal" | "reverse" | "alternate" | "alternate-reverse"),
                        "fill-mode" => matches!(name, "forwards" | "backwards" | "both"),
                        "play-state" => matches!(name, "running" | "paused"),
                        "iteration-count" => name == "infinite",
                        _ => false,
                    };
                    if clear {
                        return Some(if x == "initial" { info(l).map_or(x, |i| i.initial) } else { x });
                    }
                    let skip = !whole && (x == "initial" || info(l).is_some_and(|i| i.initial == x));
                    (!skip).then_some(x)
                });
                let row = row.collect::<Vec<_>>().join(" ");
                if row.is_empty() { if name == "transition" { "all".into() } else { "none".into() } } else { row }
            });
            rows.collect::<Vec<_>>().join(", ")
        }
        "grid" | "grid-template" => crate::grid::compose(name, v),
        "grid-area" | "grid-row" | "grid-column" => {
            let v: Vec<&str> = v.iter().map(|x| if *x == "initial" { "auto" } else { x }).collect();
            let mut n = v.len();
            let implied = |a: &str, b: &str| if is_line_name(a) { a == b } else { b == "auto" };
            while n > 1 && implied(v[if n > 2 { n - 3 } else { 0 }], v[n - 1]) {
                n -= 1;
            }
            v[..n].join(" / ")
        }
        "background-position" => {
            let (a, b) = (split_top(v[0]), split_top(v[1]));
            if a.len() != b.len() {
                return String::new();
            }
            let of = |s: &str| if s == "initial" { "0%".to_string() } else { s.to_string() };
            a.iter().zip(&b).map(|(a, b)| format!("{} {}", of(a), of(b))).collect::<Vec<_>>().join(", ")
        }
        "flex" => v.join(" "),
        "text-emphasis" => match (v[0], v[1]) {
            (s, "currentcolor" | "initial") => if s == "initial" { "none" } else { s }.into(),
            ("none" | "initial", c) => c.into(),
            _ => v.join(" "),
        },
        "position-try" => {
            let tries = if v[1] == "initial" { "none" } else { v[1] };
            if matches!(v[0], "normal" | "initial") { tries.into() } else { format!("{} {tries}", v[0]) }
        }
        "font-synthesis" => {
            let on = |k: usize| matches!(v[k], "auto" | "initial");
            let mut l: Vec<&str> = on(0).then_some("weight").into_iter().collect();
            l.extend(if v[1] == "oblique-only" { Some("oblique-only") } else { on(1).then_some("style") });
            l.extend(on(2).then_some("small-caps"));
            l.extend(on(3).then_some("position"));
            if l.is_empty() { "none".into() } else { l.join(" ") }
        }
        "mask" => {
            let columns: Vec<Vec<&str>> = v.iter().map(|x| split_top(x)).collect();
            let count = columns[0].len();
            let layer = |k: usize| std::array::from_fn(|c| match columns[c][k % columns[c].len()] {
                "initial" => MASK[c].to_string(),
                "0px 0px" if c == 1 => MASK[c].to_string(),
                x => x.to_string(),
            });
            if columns.iter().any(|c| c.len() > count) {
                return String::new();
            }
            (0..count).map(|k| mask_text(&layer(k))).collect::<Vec<_>>().join(", ")
        }
        "scroll-timeline" | "view-timeline" => {
            let columns: Vec<Vec<&str>> = v.iter().map(|x| split_top(x)).collect();
            // All lists must be as long as the first.
            let count = columns[0].len();
            if columns.iter().any(|c| c.len() != count && *c != ["initial"]) {
                return String::new();
            }
            let row = |k: usize| {
                let of = |i: usize| columns.get(i).map(|c| c[k % c.len()]).filter(|x| *x != "initial");
                let inset = of(2).filter(|x| *x != "auto" && *x != "auto auto");
                [Some(of(0).unwrap_or("none")), of(1).filter(|x| *x != "block"), inset].into_iter().flatten().collect::<Vec<_>>().join(" ")
            };
            (0..count).map(row).collect::<Vec<_>>().join(", ")
        }
        "animation-range" | "timeline-trigger-activation-range" | "timeline-trigger-active-range" => {
            let (a, b) = (split_top(v[0]), split_top(v[1]));
            let count = a.len().max(b.len());
            let usual = if name == "timeline-trigger-active-range" { "auto" } else { "normal" };
            (0..count).map(|k| range_text(a[k % a.len()], b[k % b.len()], usual)).collect::<Vec<_>>().join(", ")
        }
        "timeline-trigger" => {
            let columns: Vec<Vec<&str>> = v.iter().map(|x| split_top(x)).collect();
            let count = columns[0].len();
            if columns.iter().any(|c| c.len() != count && *c != ["initial"]) {
                return String::new();
            }
            let row = |k: usize| {
                let of = |i: usize| columns[i][k % columns[i].len()];
                let word = |i: usize, usual: &str| Some(of(i).to_string()).filter(|x| x != "initial" && x != usual);
                let (name, mut source) = (word(0, "none"), word(1, "auto"));
                let range = Some(range_text(of(2), of(3), "normal")).filter(|x| x != "normal");
                let active = Some(range_text(of(4), of(5), "auto")).filter(|x| x != "auto").map(|x| format!("/ {x}"));
                if source.is_none() && (range.is_some() || active.is_some()) {
                    source = Some("auto".into());
                }
                let s = [name, source, range, active].into_iter().flatten().collect::<Vec<_>>().join(" ");
                if s.is_empty() { "none".into() } else { s }
            };
            (0..count).map(row).collect::<Vec<_>>().join(", ")
        }
        "white-space" => {
            let nowrap = v[1] == "nowrap";
            if matches!(v[0], "collapse" | "initial" | "preserve" | "preserve-breaks" | "break-spaces") {
                return WhiteSpace::of(v[0], nowrap).keyword().into();
            }
            if nowrap { format!("{} nowrap", v[0]) } else { v[0].into() }
        }
        "text-box" => match (v[0], v[1]) {
            ("none" | "initial", "auto" | "initial") => "normal".into(),
            (t, "auto" | "initial") => t.into(),
            ("trim-both", e) => e.into(),
            (t, e) => format!("{} {e}", if t == "initial" { "none" } else { t }),
        },
        "text-wrap" => match (v[0], v[1]) {
            (a, "auto" | "initial") => if a == "initial" { "wrap" } else { a }.into(),
            ("wrap" | "initial", b) => b.into(),
            (a, b) => format!("{a} {b}"),
        },
        "font-variant" => {
            let own: Vec<&str> = v.iter().copied().filter(|x| !matches!(*x, "normal" | "initial")).collect();
            match own[..] {
                [] => "normal".into(),
                [_, _, ..] if v[0] == "none" => String::new(),
                _ => own.join(" "),
            }
        }
        "border-image" => {
            let usual = ["none", "100%", "1", "0", "stretch"];
            let own = |k: usize| v[k] != usual[k] && v[k] != "initial";
            let mut out = Vec::new();
            if own(0) {
                out.push(v[0].to_string());
            }
            if own(1) || own(2) || own(3) {
                out.push(match (own(2), own(3)) {
                    (_, true) => format!("{} / {} / {}", v[1], if own(2) { v[2] } else { "" }, v[3]).replace("/  /", "/ /"),
                    (true, _) => format!("{} / {}", v[1], v[2]),
                    _ => v[1].to_string(),
                });
            }
            if own(4) {
                out.push(v[4].to_string());
            }
            if out.is_empty() { "none".into() } else { out.join(" ") }
        }
        "columns" => {
            let set = |x: &&&str| !matches!(**x, "auto" | "initial");
            let r: Vec<&str> = v[..2].iter().filter(set).copied().collect();
            let front = if r.is_empty() { "auto".to_string() } else { r.join(" ") };
            match v.get(2).filter(set) {
                Some(h) => format!("{front} / {h}"),
                None => front,
            }
        }
        "container" => if matches!(v[1], "normal" | "initial") { v[0].to_string() } else { format!("{} / {}", if v[0] == "initial" { "none" } else { v[0] }, v[1]) },
        "marker" => if v[0] == v[1] && v[1] == v[2] { v[0].to_string() } else { String::new() },
        "offset" => {
            let usual = |k: usize| v[k] == ["normal", "none", "0px", "auto", "auto"][k] || v[k] == "initial" || k == 3 && v[k] == "auto 0deg";
            let mut out: Vec<&str> = Vec::new();
            if !usual(0) {
                out.push(v[0]);
            }
            if !usual(1) || !usual(2) || !usual(3) || usual(0) && !usual(4) {
                out.push(if v[1] == "initial" { "none" } else { v[1] });
            }
            out.extend((2..4).filter(|k| !usual(*k)).map(|k| v[k]));
            let all = if out.is_empty() { "normal".to_string() } else { out.join(" ") };
            if usual(4) { all } else { format!("{all} / {}", v[4]) }
        }
        "column-rule" | "row-rule" | "rule" => {
            if v.len() == 6 && v[..3] != v[3..] {
                return String::new();
            }
            let usual = ["medium", "none", "currentcolor"];
            let join = |row: [&str; 3]| {
                let own: Vec<&str> = row.into_iter().zip(usual).filter(|(x, d)| x != d && *x != "initial").map(|x| x.0).collect();
                if own.is_empty() { "medium".to_string() } else { own.join(" ") }
            };
            let columns = [split_top(v[0]), split_top(v[1]), split_top(v[2])];
            if columns.iter().any(|c| c.len() != columns[0].len()) {
                return String::new();
            }
            let mut out = Vec::new();
            for k in 0..columns[0].len() {
                let row = [columns[0][k], columns[1][k], columns[2][k]];
                let inner = row.map(|x| x.strip_prefix("repeat(").and_then(|x| x.strip_suffix(')')).map(split_top));
                out.push(match inner {
                    [None, None, None] => join(row),
                    [Some(a), Some(b), Some(c)] if a.len() == b.len() && a.len() == c.len() && a[0] == b[0] && a[0] == c[0] => {
                        let l: Vec<String> = (1..a.len()).map(|i| join([a[i], b[i], c[i]])).collect();
                        format!("repeat({}, {})", a[0], l.join(", "))
                    }
                    _ => return String::new(),
                });
            }
            out.join(", ")
        }
        n if n.contains("rule-inset") => {
            // The edges and the crossings, for columns and for rows.
            let all = |end: &str| -> Option<&str> {
                let mut l = longhands.iter().zip(v).filter(|(l, _)| l.ends_with(end)).map(|x| *x.1);
                let first = l.next()?;
                l.all(|x| x == first).then_some(first)
            };
            let same = v.iter().all(|x| *x == v[0]);
            if same {
                return v[0].into();
            }
            let pair = |part: &str| Some(format!("{} {}", all(&format!("-{part}-start"))?, all(&format!("-{part}-end"))?));
            let text = if n.ends_with("-start") || n.ends_with("-end") {
                None
            } else if n.ends_with("-cap") {
                pair("cap")
            } else if n.ends_with("-junction") {
                pair("junction")
            } else {
                pair("cap").zip(pair("junction")).map(|(a, b)| format!("{a} / {b}"))
            };
            text.unwrap_or_default()
        }
        n if n.starts_with("rule-") => if v[0] == v[1] { v[0].into() } else { String::new() },
        "list-style" | "text-decoration" | "outline" | "flex-flow" => {
            let skip = |l: &str, x: &str| x == "initial" || (name != "outline" && info(l).is_some_and(|i| i.initial == x));
            let r: Vec<&str> = longhands.iter().zip(v).filter(|(l, x)| !skip(l, x)).map(|x| *x.1).collect();
            // `none` could be meant for the other one too.
            if name == "list-style" && v[2] == "none" && v[1] != "initial" && v[1] != "none" {
                return r.into_iter().filter(|x| *x != "none").chain(["none"]).collect::<Vec<_>>().join(" ");
            }
            if r.is_empty() { v[0].to_string() } else { r.join(" ") }
        }
        n if n.starts_with("border-") && v.len() == 3 => {
            let plain = is_plain_border(n);
            let r: Vec<&str> = v.iter().copied().zip(USUAL_BORDER).filter(|(x, usual)| if plain { x != usual } else { *x != "initial" }).map(|x| x.0).collect();
            r.join(" ")
        }
        _ if v.len() == 2 => {
            if v[0] == v[1] { v[0].to_string() } else { v.join(" ") }
        }
        _ => {
            let r: Vec<&str> = v.iter().copied().filter(|x| *x != "initial").collect();
            r.join(" ")
        }
    }
}

/// Whether the text of a grid line is just a name.
fn is_line_name(s: &str) -> bool {
    s != "auto" && !s.starts_with("span ") && !s.starts_with(|c: char| c.is_ascii_digit()) && !s.contains('(') && {
        let t = crate::tokenizer::tokenize(s);
        matches!(t[..], [Token::Ident(_)])
    }
}

/// What a border has that nothing is said about: its width, style and colour.
const USUAL_BORDER: [&str; 3] = ["medium", "none", "currentcolor"];
fn is_plain_border(name: &str) -> bool {
    matches!(name, "border" | "border-top" | "border-right" | "border-bottom" | "border-left" | "border-block" | "border-inline")
}

fn four(v: &[&str]) -> String {
    let [a, b, c, d] = v else { return v.join(" ") };
    if b == d {
        if a == c {
            return if a == b { a.to_string() } else { format!("{a} {b}") };
        }
        return format!("{a} {b} {c}");
    }
    format!("{a} {b} {c} {d}")
}

/// Two values, or the same one twice, where functions can have spaces.
fn split_space(s: &str) -> (&str, &str) {
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ' ' if depth == 0 => return (&s[..i], &s[i + 1..]),
            _ => {}
        }
    }
    (s, s)
}
/// Splits text at commas outside of parentheses.
fn split_top(s: &str) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0, 0, Vec::new());
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out
}

// ---- values as text ---------------------------------------------------

thread_local! {
    /// Whether numbers are written with all of their digits.
    static EXACT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The longhands of a shorthand with numbers as they are, for values that are used.
pub fn expand_exactly(name: &str, value: &[Token]) -> Vec<(&'static str, String)> {
    EXACT.set(true);
    let l = expand(name, value);
    EXACT.set(false);
    l
}

/// A number with at most six significant digits.
pub fn num(v: f32) -> String {
    if v.is_finite() && EXACT.get() {
        return format!("{v}");
    }
    if v == 0.0 || !v.is_finite() {
        return if v.is_infinite() { if v > 0.0 { "infinity" } else { "-infinity" }.into() } else { "0".into() };
    }
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let digits = (5 - (v.abs() as f64).log10().floor() as i32).clamp(0, 12) as usize;
    let s = format!("{:.digits$}", v);
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
}
fn px(v: f32) -> String {
    num(v) + "px"
}

pub fn color(c: Color) -> String {
    crate::color::text(c)
}

pub fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => out += &format!("\\{:x} ", c as u32),
            c => out.push(c),
        }
    }
    out + "\""
}

/// An identifier with whatever needs it escaped (`CSS.escape`).
pub fn escape(s: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        match c {
            '\0' => out.push('\u{fffd}'),
            '\x01'..='\x1f' | '\x7f' => out += &format!("\\{:x} ", c as u32),
            '0'..='9' if i == 0 || (i == 1 && chars[0] == '-') => out += &format!("\\{:x} ", c as u32),
            '-' if chars.len() == 1 => out += "\\-",
            c if c >= '\u{80}' || c == '-' || c == '_' || c.is_ascii_alphanumeric() => out.push(c),
            c => {
                out.push('\\');
                out.push(c);
            }
        }
    }
    out
}

/// Whether a plain zero in this property is a length.
fn takes_length(name: &str) -> bool {
    // A plain number there is one of lines.
    if matches!(name, "line-height" | "tab-size") {
        return false;
    }
    let ends = [
        "width", "height", "top", "right", "bottom", "left", "gap", "radius", "spacing", "indent", "size", "basis",
        "offset", "shadow", "position", "origin", "translate", "transform", "margin", "padding", "inset", "start",
        "end", "distance", "perspective", "-x", "-y", "thickness",
    ];
    if matches!(name, "stroke-width" | "stroke-dashoffset" | "border-image-width" | "border-image-outset") {
        return false;
    }
    matches!(name, "x" | "y" | "cx" | "cy" | "r" | "rx" | "ry") || ends.iter().any(|e| name.ends_with(e)) && !name.starts_with("grid-") && !name.starts_with("font-size-adjust")
}
/// Whether identifiers in this property are names that authors choose.
fn has_names(name: &str) -> bool {
    matches!(
        name,
        "font-family" | "font" | "page" | "animation-name" | "animation" | "grid-area" | "grid-row" | "grid-column"
            | "grid-template-areas" | "grid-template-columns" | "grid-template-rows" | "grid-template" | "grid"
            | "list-style-type" | "counter-reset" | "counter-increment" | "counter-set" | "view-transition-name" | "container-name"
            | "container" | "will-change" | "content" | "quotes" | "anchor-name" | "position-anchor"
    ) || name.starts_with("grid-")
}

pub fn custom_value(value: &[Token]) -> String {
    KEEP_URLS.with(|k| k.set(true));
    let v = text(value, false, false, true);
    KEEP_URLS.with(|k| k.set(false));
    v
}
thread_local! {
    /// Whether addresses without quotes stay without them.
    static KEEP_URLS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// The text of a value in its canonical form.
pub fn serialize(name: &str, value: &[Token]) -> String {
    // What a container is asked about has an order.
    if name == "container-type" && value.len() > 1 {
        let place = |s: &&str| ["size", "inline-size", "scroll-state", "anchored"].iter().position(|k| k == s);
        let all = value.iter().filter_map(|t| if let Token::Ident(k) = t { Some(k.to_ascii_lowercase()) } else { None }).collect::<Vec<_>>();
        let mut all: Vec<&str> = all.iter().map(|s| s.as_str()).collect();
        all.sort_by_key(place);
        return all.join(" ");
    }
    let is_paint = |t: &Token| matches!(t, Token::Function(f) if f.eq_ignore_ascii_case("paint"));
    if value.iter().any(is_paint) && (name.contains("image") || name == "shape-outside" || name == "content" || name == "cursor") {
        let mut tidy: Vec<Token> = Vec::with_capacity(value.len() + 1);
        let mut open: Vec<&Token> = Vec::new();
        for t in trim(value) {
            if *t == Token::Whitespace && tidy.last().is_some_and(is_paint) {
                continue;
            }
            if open.last().is_some_and(|o| o.closer().as_ref() == Some(t)) {
                if open.pop().is_some_and(is_paint) {
                    while tidy.last() == Some(&Token::Whitespace) {
                        tidy.pop();
                    }
                }
            } else if t.closer().is_some() {
                open.push(t);
            }
            tidy.push(t.clone());
        }
        // One that the end of the text closes.
        while let Some(t) = open.pop() {
            tidy.extend(t.closer());
        }
        return text(&tidy, false, !has_names(name), false);
    }
    if name.starts_with("grid-") && !is_wide(value) && !crate::substitute::is_pending(value) {
        if let Some(v) = crate::grid::specified(name, trim(value)) {
            return v;
        }
    }
    if name == "d" {
        if let [Token::Function(f), rest @ ..] = trim(value) {
            let data = rest.iter().find_map(|t| if let Token::String(s) = t { Some(s) } else { None });
            if let Some(d) = data.filter(|_| f.eq_ignore_ascii_case("path")) {
                return format!("path(\"{}\")", crate::path::text(&crate::path::parse(d)));
            }
        }
    }
    if name == "font-family" && !is_wide(value) {
        if let Some(l) = crate::fonts::families(value) {
            return crate::fonts::families_text(&l);
        }
    }
    if name == "opacity" || name.ends_with("-opacity") || name == "shape-image-threshold" {
        if let Some(v) = crate::color::alpha_text(trim(value)) {
            return v;
        }
    }
    if name == "animation-name" && !is_wide(value) {
        let one = |t: &[Token]| match trim(t) {
            [Token::Ident(k)] if k.eq_ignore_ascii_case("none") => "none".into(),
            [Token::String(s)] if !s.is_empty() && !is_reserved(s) => escape(s),
            t => text(t, false, false, false),
        };
        return commas(value).into_iter().map(one).collect::<Vec<_>>().join(", ");
    }
    if name == "transition-property" {
        // Only the names of properties that there are do not depend on case.
        let known = |k: &str| k.starts_with("--").then_some(false).unwrap_or_else(|| {
            let k = k.to_ascii_lowercase();
            matches!(&*k, "all" | "none") || is_reserved(&k) || info(&k).is_some()
        });
        let one = |t: &[Token]| match trim(t) {
            [Token::Ident(k)] if known(k) => k.to_ascii_lowercase(),
            t => text(t, false, false, false),
        };
        return commas(value).into_iter().map(one).collect::<Vec<_>>().join(", ");
    }
    if name.ends_with("-timing-function") && !is_wide(value) {
        let one = |t: &[Token]| crate::animate::Easing::specified(t).unwrap_or_else(|| text(trim(t), false, true, false));
        return commas(value).into_iter().map(one).collect::<Vec<_>>().join(", ");
    }
    text(trim(value), takes_length(name), !has_names(name), false)
}
/// Whether two tokens would become others if nothing was between them.
fn would_merge(a: &Token, b: &Token) -> bool {
    use Token::*;
    let word = matches!(b, Ident(_) | Function(_) | Url(_) | BadUrl | Number(_) | Percentage(_) | Dimension(..));
    match a {
        Ident(_) => word || matches!(b, Delim('-') | Cdc | OpenParen),
        AtKeyword(_) | Hash(..) | Dimension(..) => word || matches!(b, Delim('-') | Cdc),
        Delim('#' | '-') => word || *b == Delim('-'),
        Number(_) => word || *b == Delim('%'),
        Delim('@') => matches!(b, Ident(_) | Function(_) | Url(_) | BadUrl | Delim('-')),
        Delim('.' | '+') => matches!(b, Number(_) | Percentage(_) | Dimension(..)),
        Delim('/') => *b == Delim('*'),
        _ => false,
    }
}
/// Whether a property stands for others.
pub fn is_shorthand(name: &str) -> bool {
    name == "all" || crate::properties::longhands_of(&name.to_ascii_lowercase()).is_some()
}
/// A list of transforms as the functions that make it.
pub fn transform_text(l: &[Transform]) -> String {
    let join = |v: &[f32]| v.iter().map(|v| num(*v)).collect::<Vec<_>>().join(", ");
    let one = |t: &Transform| match &t.plain() {
        Transform::Translate(x, y) => format!("translate({}, {})", lp(x), lp(y)),
        Transform::Scale(x, y) => format!("scale({})", join(&[*x, *y])),
        Transform::Rotate(a) => format!("rotate({}deg)", num(*a)),
        Transform::Matrix(m) => format!("matrix({})", join(m)),
        Transform::Translate3(x, y, z) => format!("translate3d({}, {}, {})", lp(x), lp(y), px(*z)),
        Transform::Scale3(v) => format!("scale3d({})", join(v)),
        Transform::Rotate3([x, y, z, a]) => format!("rotate3d({}, {}deg)", join(&[*x, *y, *z]), num(*a)),
        Transform::Matrix3(m) => format!("matrix3d({})", join(m)),
        Transform::Perspective(d) => format!("perspective({})", d.map_or("none".into(), px)),
        Transform::SkewX(a) => format!("skewX({}deg)", num(*a as f32)),
        Transform::SkewY(a) => format!("skewY({}deg)", num(*a as f32)),
        Transform::Skew(a, b) => format!("skew({}deg, {}deg)", num(*a as f32), num(*b as f32)),
        _ => String::new(),
    };
    list(l, "none", one).replace("), ", ") ")
}
/// The same in the shortest functions, as `commitStyles()` writes it. `None`
/// if only a matrix can say it.
pub fn transform_short(l: &[Transform]) -> Option<String> {
    let nothing = |v: &Lp| matches!(&*lp(v), "0px");
    let axis = |k: &u8| ["X", "Y", "Z"][*k as usize];
    let one = |t: &Transform| {
        Some(match t {
            Transform::Mix(..) | Transform::Sum(..) => return None,
            Transform::Translate(x, y) if nothing(y) => format!("translate({})", lp(x)),
            Transform::TranslateOn(k, v) => format!("translate{}({})", axis(k), lp(v)),
            Transform::ScaleOn(k, v) => format!("scale{}({})", axis(k), num(*v)),
            Transform::RotateOn(k, v) => format!("rotate{}({}deg)", axis(k), num(*v)),
            Transform::Scale(x, y) if x == y => format!("scale({})", num(*x)),
            t => transform_text(std::slice::from_ref(t)),
        })
    };
    if l.is_empty() {
        return Some("none".into());
    }
    Some(l.iter().map(one).collect::<Option<Vec<_>>>()?.join(" "))
}
/// Any tokens as text.
pub fn token_text(value: &[Token]) -> String {
    text(trim(value), false, false, true)
}

fn text(t: &[Token], lengths: bool, lower: bool, raw: bool) -> String {
    let mut out = String::new();
    let mut depth: Vec<String> = Vec::new();
    let mut i = 0;
    let case = |s: &str| if lower && !s.starts_with("--") { s.to_ascii_lowercase() } else { s.to_string() };
    while i < t.len() {
        let in_math = depth.last().is_some_and(|f| matches!(f.as_str(), "calc" | "min" | "max" | "clamp" | "" ));
        if raw && i > 0 && would_merge(&t[i - 1], &t[i]) {
            out += "/**/";
        }
        match &t[i] {
            Token::Ident(s) => out += &case(&if lower { s.to_string() } else { escape(s) }),
            Token::Function(f) => {
                if !raw && crate::color::is_function(f) {
                    let end = block_end(t, i).min(t.len() - 1);
                    if let Some(c) = crate::color::specified(&t[i..=end]) {
                        out += &c;
                        i = end + 1;
                        continue;
                    }
                }
                if !raw && (crate::math::is_math(f) || f.eq_ignore_ascii_case("calc-size")) {
                    let end = block_end(t, i).min(t.len() - 1);
                    if let Some(v) = crate::math::specified(&t[i..=end]) {
                        out += &v;
                        i = end + 1;
                        continue;
                    }
                }
                const SPELLED: [&str; 11] =
                    ["translateX", "translateY", "translateZ", "rotateX", "rotateY", "rotateZ", "scaleX", "scaleY", "scaleZ", "skewX", "skewY"];
                out += SPELLED.iter().find(|s| !raw && f.eq_ignore_ascii_case(s)).copied().unwrap_or(f);
                out.push('(');
                depth.push(f.to_ascii_lowercase());
            }
            Token::AtKeyword(s) => out += &format!("@{s}"),
            Token::Hash(h, _) => match crate::values::hex_color(h).filter(|_| !raw) {
                Some(c) => out += &color(c),
                None => out += &format!("#{h}"),
            },
            Token::String(s) => out += &quoted(s),
            Token::Url(u) if raw && !u.contains('\u{1}') && KEEP_URLS.with(|k| k.get()) => {
                out += "url(";
                for c in u.chars() {
                    match c {
                        '\n' => out += "\\a ",
                        '\\' | '"' | '\'' | '(' | ')' | ' ' | '\t' => out.extend(['\\', c]),
                        c => out.push(c),
                    }
                }
                out.push(')');
            }
            Token::Url(u) => out += &crate::tokenizer::url_text(u),
            Token::Delim('/') if !raw => {
                while out.ends_with(' ') {
                    out.pop();
                }
                out += " / ";
                while t.get(i + 1) == Some(&Token::Whitespace) {
                    i += 1;
                }
            }
            Token::Delim(c) => out.push(*c),
            Token::Number(n) if *n == 0.0 && lengths && !in_math => {
                let plain = depth.last().is_some_and(|f| !f.starts_with("translate") && f != "inset");
                out += if plain { "0" } else { "0px" };
            }
            Token::Number(n) => out += &num(*n),
            Token::Percentage(n) => out += &(num(*n) + "%"),
            Token::Dimension(n, u) => out += &(num(*n) + &u.to_ascii_lowercase()),
            Token::Whitespace => {
                if !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            Token::Cdo => out += "<!--",
            Token::Cdc => out += "-->",
            Token::Colon => out.push(':'),
            Token::Semicolon => out.push(';'),
            Token::Comma if raw => out.push(','),
            Token::Comma => {
                while out.ends_with(' ') {
                    out.pop();
                }
                out += ", ";
                while t.get(i + 1) == Some(&Token::Whitespace) {
                    i += 1;
                }
            }
            Token::OpenSquare => out.push('['),
            Token::CloseSquare => out.push(']'),
            Token::OpenParen => {
                out.push('(');
                depth.push(String::new());
            }
            Token::CloseParen => {
                if !raw {
                    while out.ends_with(' ') {
                        out.pop();
                    }
                }
                out.push(')');
                depth.pop();
            }
            Token::OpenCurly => out.push('{'),
            Token::CloseCurly => out.push('}'),
            Token::BadString | Token::BadUrl => {}
        }
        i += 1;
    }
    out.trim_end().to_string()
}

// ---- computed values --------------------------------------------------

/// Sizes from layout, for the properties whose resolved values are used
/// values. Sides are in the usual order.
#[derive(Clone, Copy, Debug, Default)]
pub struct Used {
    /// The size that `width` and `height` set, unless the box is inline.
    pub size: Option<(f32, f32)>,
    pub margin: [f32; 4],
    pub padding: [f32; 4],
    /// `None` where it stays `auto`.
    pub inset: Option<[Option<f32>; 4]>,
}

pub fn lp(v: &Lp) -> String {
    crate::math::Node::from(v).simplify(None).text(true)
}
pub(crate) fn size(s: &Size, auto: &str) -> String {
    match s {
        Size::Auto => auto.into(),
        Size::Lp(l) => lp(l),
        Size::MinContent => "min-content".into(),
        Size::MaxContent => "max-content".into(),
        Size::FitContent => "fit-content".into(),
        Size::Stretch => "stretch".into(),
        Size::Calc(c) => {
            let basis = match &c.basis {
                Basis::Any => "any".into(),
                Basis::Percent => "100%".into(),
                Basis::Content => "content".into(),
                Basis::Of(s) => size(s, "auto"),
            };
            format!("calc-size({basis}, {})", c.made.inner())
        }
    }
}
fn display(d: Display) -> &'static str {
    match d {
        Display::None => "none",
        Display::Contents => "contents",
        Display::Inline => "inline",
        Display::Ruby => "ruby",
        Display::BlockRuby => "block ruby",
        Display::RubyText => "ruby-text",
        Display::Block => "block",
        Display::InlineBlock => "inline-block",
        Display::ListItem => "list-item",
        Display::FlowRoot => "flow-root",
        Display::Flex => "flex",
        Display::InlineFlex => "inline-flex",
        Display::Math => "block math",
        Display::InlineMath => "math",
        Display::Grid => "grid",
        Display::InlineGrid => "inline-grid",
        Display::Table => "table",
        Display::InlineTable => "inline-table",
        Display::TableRow => "table-row",
        Display::TableHeaderGroup => "table-header-group",
        Display::TableRowGroup => "table-row-group",
        Display::TableFooterGroup => "table-footer-group",
        Display::TableCell => "table-cell",
        Display::TableCaption => "table-caption",
        Display::TableColumn => "table-column",
        Display::TableColumnGroup => "table-column-group",
    }
}
fn list_style(l: &ListStyle) -> String {
    match l {
        ListStyle::Text(t) => quoted(t),
        ListStyle::Symbols(s) => s.text(),
        l => escape(l.name()),
    }
}
fn shadows(l: &[Shadow], current: Color, boxes: bool) -> String {
    if l.is_empty() {
        return "none".into();
    }
    let one = |s: &Shadow| {
        let mut o = format!("{} {} {} {}", color(s.color.unwrap_or(current)), px(s.x), px(s.y), px(s.blur));
        if boxes {
            o += &format!(" {}", px(s.spread));
            if s.inset {
                o += " inset";
            }
        }
        o
    };
    l.iter().map(one).collect::<Vec<_>>().join(", ")
}
pub(crate) fn image(i: &Image, current: Color) -> String {
    match i {
        Image::None => "none".into(),
        Image::Url(u) => crate::tokenizer::url_text(u),
        Image::Gradient(g) => g.text(current),
        Image::Paint(p) => {
            let l = p.arguments.iter().map(|a| format!(", {}", token_text(a))).collect::<String>();
            format!("paint({}{l})", escape(&p.name))
        }
        Image::Told(t) => t.text.clone(),
        Image::Fade(_) => String::new(),
    }
}
/// The value of a property for a script that draws: its text, and for one
/// with a type the kind of the values in it and these.
pub fn for_painter(s: &ComputedStyle, name: &str) -> (String, Option<(&'static str, Vec<String>)>) {
    if !name.starts_with("--") {
        return (computed(s, name, None, &|| "none".into()), None);
    }
    match s.text.vars.get(name) {
        Some(v) => (custom_value(v), s.text.registry.items(name, v)),
        None => (String::new(), None),
    }
}
/// An argument of `paint()` read by the syntax that the script wants.
pub fn painter_argument(syntax: &str, value: &str) -> Option<(&'static str, Vec<String>)> {
    let t = crate::register::typed(syntax, &tokenize(value), Default::default())?;
    Some(crate::register::kind_of(syntax, &t).unwrap_or(("any", vec![token_text(&t)])))
}
/// Whether something is a syntax for the values of a property.
pub fn is_syntax(s: &str) -> bool {
    crate::register::is_syntax(s)
}
fn counters(l: &[(std::rc::Rc<str>, i32)]) -> String {
    if l.is_empty() {
        return "none".into();
    }
    l.iter().map(|(n, v)| format!("{n} {v}")).collect::<Vec<_>>().join(" ")
}
/// The settings of a font by tag.
fn settings<T>(l: &[([u8; 4], T)], value: impl Fn(&T) -> String) -> String {
    list(l, "normal", |(tag, v)| quoted(&String::from_utf8_lossy(tag)) + &value(v))
}
fn svg_paint(p: &SvgPaint, current: Color) -> String {
    match p {
        SvgPaint::None => "none".into(),
        SvgPaint::Color(c) => color(c.unwrap_or(current)),
        SvgPaint::Url(u, None) => format!("url({})", quoted(u)),
        SvgPaint::Url(u, Some(p)) => format!("url({}) {}", quoted(u), svg_paint(p, current)),
        SvgPaint::Context(stroke) => if *stroke { "context-stroke" } else { "context-fill" }.into(),
    }
}
fn area(b: BoxArea) -> &'static str {
    match b {
        BoxArea::Border => "border-box",
        BoxArea::Padding => "padding-box",
        BoxArea::Content => "content-box",
        BoxArea::Text => "text",
        BoxArea::Edge => "border-area",
        BoxArea::EdgeText => "border-area text",
        BoxArea::Fill => "fill-box",
        BoxArea::Stroke => "stroke-box",
        BoxArea::View => "view-box",
        BoxArea::None => "no-clip",
    }
}
fn list<T>(l: &[T], empty: &str, f: impl Fn(&T) -> String) -> String {
    if l.is_empty() { empty.into() } else { l.iter().map(f).collect::<Vec<_>>().join(", ") }
}

/// The physical property behind a logical one.
pub(crate) fn physical(name: &str, course: Course) -> String {
    course.physical(name).unwrap_or_else(|| name.into())
}

/// The resolved value of a property. `matrix` gives that of `transform`.
pub fn computed(s: &ComputedStyle, name: &str, used: Option<&Used>, matrix: &dyn Fn() -> String) -> String {
    let v = computed_text(s, name, used, matrix);
    if v.starts_with('-') && never_negative(name) {
        // Arithmetic can end below the least value there is.
        let digits = v[1..].find(|c: char| !c.is_ascii_digit() && c != '.').map_or(v.len(), |i| i + 1);
        let unit = &v[digits..];
        if digits > 1 && !unit.contains([' ', ',', '(', '-']) {
            return format!("0{unit}");
        }
    }
    v
}

/// Whether a property has no values below zero.
fn never_negative(name: &str) -> bool {
    ["padding-", "scroll-padding-", "grid-auto-"].iter().any(|p| name.starts_with(p))
        || matches!(name, "column-gap" | "row-gap" | "font-size-adjust" | "animation-duration" | "animation-iteration-count" | "transition-duration" | "stroke-miterlimit" | "stroke-width" | "r" | "rx" | "ry" | "grid-template-columns" | "grid-template-rows" | "stroke-dasharray")
}

/// The computed values that objects of the typed object model tell and `getComputedStyle` does not.
pub fn typed(s: &ComputedStyle, name: &str) -> Option<String> {
    let name = physical(canonical(name), s.text.course()).to_string();
    let side = ["top", "right", "bottom", "left"].iter().position(|x| name.contains(x));
    Some(match &*name {
        "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width" => px(s.border_width[side?]),
        "line-height" => match s.text.line_height {
            LineHeight::Number(n) => num(n),
            _ => return None,
        },
        "min-width" if s.min_width == Size::Auto => "auto".into(),
        "min-height" if s.min_height == Size::Auto => "auto".into(),
        "animation-duration" if s.raw("animation-duration").is_none_or(|v| matches!(&v[..], [t] if t.is_ident("auto"))) => "auto".into(),
        _ => return None,
    })
}

fn computed_text(s: &ComputedStyle, name: &str, used: Option<&Used>, matrix: &dyn Fn() -> String) -> String {
    if name.starts_with("--") {
        return s.text.vars.get(name).map(|v| custom_value(v)).unwrap_or_default();
    }
    if let Some(old) = old_break(name) {
        return old_break_value(old, &computed(s, canonical(name), used, matrix));
    }
    let name = canonical(name);
    if let Some(v) = crate::grid::computed(s, name) {
        return v;
    }
    let Some(i) = info(name) else { return String::new() };
    let t = &s.text;
    let current = t.color;
    let side = |n: &str| ["top", "right", "bottom", "left"].iter().position(|x| n.contains(x)).unwrap_or(0);
    let physical = physical(name, t.course());
    let fill = if name.contains("mask") { &s.mask } else { &s.background };
    let corner = |i: usize| {
        let (x, y) = &s.border_radius[i];
        if x == y { lp(x) } else { format!("{} {}", lp(x), lp(y)) }
    };
    let v: String = match physical.as_str() {
        "color" => color(current),
        "timeline-trigger" if s.raw("timeline-trigger-name").is_none_or(|v| matches!(&v[..], [t] if t.is_ident("none"))) => return String::new(),
        // Only animations by time have to say how long they take.
        "animation-duration" if s.raw("animation-timeline").is_none_or(|v| matches!(&v[..], [t] if t.is_ident("auto"))) && s.raw(name).is_some_and(|v| v.iter().any(|t| t.is_ident("auto"))) => {
            let all: Vec<Token> = s.raw(name).into_iter().flat_map(|v| v.iter()).map(|t| if t.is_ident("auto") { Token::Dimension(0.0, "s".into()) } else { t.clone() }).collect();
            serialize(name, &all)
        }
        "scroll-marker-group" if s.raw(name).is_some_and(|v| v.len() == 1 && (v[0].is_ident("before") || v[0].is_ident("after"))) => {
            format!("{} links", if s.raw(name).is_some_and(|v| v[0].is_ident("before")) { "before" } else { "after" })
        }
        "display" => match s.display {
            Display::Flex if s.legacy_box => "-webkit-box".into(),
            Display::InlineFlex if s.legacy_box => "-webkit-inline-box".into(),
            Display::Inline if s.also_item => "inline list-item".into(),
            Display::InlineBlock if s.also_item => "inline flow-root list-item".into(),
            Display::FlowRoot if s.also_item => "flow-root list-item".into(),
            d => display(d).into(),
        },
        "position" => s.position.keyword().into(),
        "float" => s.float.keyword().into(),
        "clear" => s.clear.keyword().into(),
        "overflow-x" | "overflow-y" => {
            let (a, b) = if physical.ends_with('x') { (s.overflow_x, s.overflow_y) } else { (s.overflow_y, s.overflow_x) };
            let scrolls = |o| !matches!(o, Overflow::Visible | Overflow::Clip);
            match a {
                Overflow::Visible if scrolls(b) => "auto".into(),
                a => a.keyword().into(),
            }
        }
        "top" | "right" | "bottom" | "left" => {
            let k = side(&physical);
            match used.and_then(|u| u.inset) {
                Some(v) => v[k].map_or("auto".into(), px),
                None => size(&s.inset[k], "auto"),
            }
        }
        "z-index" => s.z_index.map_or("auto".into(), |z| z.to_string()),
        "width" => used.and_then(|u| u.size).map_or_else(|| size(&s.width, "auto"), |v| px(v.0)),
        "height" => used.and_then(|u| u.size).map_or_else(|| size(&s.height, "auto"), |v| px(v.1)),
        "min-width" => size(&s.min_width, if used.is_some() { "auto" } else { "0px" }),
        "min-height" => size(&s.min_height, if used.is_some() { "auto" } else { "0px" }),
        "max-width" => size(&s.max_width, "none"),
        "max-height" => size(&s.max_height, "none"),
        "aspect-ratio" => match s.aspect_ratio {
            _ if s.aspect_parts.0 >= 0.0 => {
                format!("{}{} / {}", if s.aspect_auto { "auto " } else { "" }, num(s.aspect_parts.0), num(s.aspect_parts.1))
            }
            Some(r) => format!("{}{} / 1", if s.aspect_auto { "auto " } else { "" }, num(r)),
            None => "auto".into(),
        },
        "box-sizing" => if s.border_box { "border-box" } else { "content-box" }.into(),
        n if n.starts_with("margin-") && info(n).is_some_and(|i| i.longhands.is_empty()) && !n.ends_with("trim") => {
            let k = side(n);
            used.map_or_else(|| size(&s.margin[k], "auto"), |u| px(u.margin[k]))
        }
        n if n.starts_with("padding-") && i.longhands.is_empty() => {
            let k = side(n);
            used.map_or_else(|| lp(&s.padding[k]), |u| px(u.padding[k]))
        }
        "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width" => px(s.border(side(&physical))),
        "border-top-style" | "border-right-style" | "border-bottom-style" | "border-left-style" => {
            s.border_style[side(&physical)].keyword().into()
        }
        "border-top-color" | "border-right-color" | "border-bottom-color" | "border-left-color" => {
            color(s.border_color(side(&physical)))
        }
        "border-top-left-radius" => corner(0),
        "border-top-right-radius" => corner(1),
        "border-bottom-right-radius" => corner(2),
        "border-bottom-left-radius" => corner(3),
        "outline-width" => px(s.outline_width),
        "outline-style" => s.outline_style.map_or("auto", |k| k.keyword()).into(),
        "outline-color" => color(s.outline_color.unwrap_or(current)),
        "outline-offset" => px(s.outline_offset),
        "opacity" => num(s.opacity),
        "visibility" => if t.visible { "visible" } else if t.collapsed { "collapse" } else { "hidden" }.into(),
        "box-shadow" => shadows(&s.box_shadow, current, true),
        "text-shadow" => shadows(&t.shadow, current, false),
        "transform" => if s.transform.is_empty() { "none".into() } else { matrix() },
        "transform-origin" | "perspective-origin" => {
            let turned = name == "transform-origin";
            let origin = if turned { s.transform_origin.clone() } else { s.perspective_origin() };
            let depth = if turned && s.transform_depth != 0.0 { format!(" {}", px(s.transform_depth)) } else { String::new() };
            let (w, h) = used.and_then(|u| u.size).unwrap_or((0.0, 0.0));
            if used.is_some() {
                let u = used.copied().unwrap_or_default();
                let edge = |a: usize, b: usize| u.padding[a] + u.padding[b] + s.border(a) + s.border(b);
                let (w, h) = if s.border_box { (w, h) } else { (w + edge(1, 3), h + edge(0, 2)) };
                format!("{} {}{depth}", px(origin.0.resolve(w)), px(origin.1.resolve(h)))
            } else {
                format!("{} {}{depth}", lp(&origin.0), lp(&origin.1))
            }
        }
        "translate" => s.translate.as_ref().map_or("none".into(), |(x, y, z)| {
            if *z != 0.0 {
                format!("{} {} {}", lp(x), lp(y), px(*z))
            } else if *y == Lp::ZERO {
                lp(x)
            } else {
                format!("{} {}", lp(x), lp(y))
            }
        }),
        "rotate" => s.rotate.map_or("none".into(), |[x, y, z, r]| {
            let axis = match (x, y, z) {
                (x, 0.0, 0.0) if x > 0.0 => "x ".into(),
                (0.0, y, 0.0) if y > 0.0 => "y ".into(),
                (0.0, 0.0, z) if z > 0.0 => String::new(),
                _ => format!("{} {} {} ", num(x), num(y), num(z)),
            };
            format!("{axis}{}deg", num(r))
        }),
        "scale" => s.scale.map_or("none".into(), |[x, y, z]| {
            if z != 1.0 {
                format!("{} {} {}", num(x), num(y), num(z))
            } else if x == y {
                num(x)
            } else {
                format!("{} {}", num(x), num(y))
            }
        }),
        "background-color" => color(s.background_fill()),
        "background-image" | "mask-image" => list(&fill.image, "none", |i| image(i, current)),
        "mask-position" => list(&fill.position, "0% 0%", |p| format!("{} {}", lp(&p.0), lp(&p.1))),
        "background-position-x" | "-webkit-mask-position-x" => list(&fill.position, "0%", |p| lp(&p.0)),
        "background-position-y" | "-webkit-mask-position-y" => list(&fill.position, "0%", |p| lp(&p.1)),
        "background-size" | "mask-size" => list(&fill.size, "auto", |b| match b {
            BgSize::Cover => "cover".into(),
            BgSize::Contain => "contain".into(),
            BgSize::Explicit(w, h) if *h == Size::Auto && *w == Size::Auto => size(w, "auto"),
            BgSize::Explicit(w, h) => format!("{} {}", size(w, "auto"), size(h, "auto")),
        }),
        "background-repeat" | "mask-repeat" => list(&fill.repeat, "repeat", |r| {
            match r {
                (Repeat::Repeat, Repeat::No) => "repeat-x".into(),
                (Repeat::No, Repeat::Repeat) => "repeat-y".into(),
                (a, b) if a == b => a.keyword().into(),
                (a, b) => format!("{} {}", a.keyword(), b.keyword()),
            }
        }),
        "background-origin" | "mask-origin" => list(&fill.origin, if name.contains("mask") { "border-box" } else { "padding-box" }, |b| area(*b).into()),
        "background-clip" | "mask-clip" => list(&fill.clip, "border-box", |b| area(*b).into()),
        "background-attachment" => list(&fill.fixed, "scroll", |f| f.keyword().into()),
        "vertical-align" => match &s.vertical_align {
            VerticalAlign::Baseline => "baseline".into(),
            VerticalAlign::Top => "top".into(),
            VerticalAlign::Middle => "middle".into(),
            VerticalAlign::Bottom => "bottom".into(),
            VerticalAlign::TextTop => "text-top".into(),
            VerticalAlign::TextBottom => "text-bottom".into(),
            VerticalAlign::BaselineMiddle => "-webkit-baseline-middle".into(),
            VerticalAlign::Sub => "sub".into(),
            VerticalAlign::Super => "super".into(),
            VerticalAlign::Length(l) if *l == crate::Lp::ZERO => "baseline".into(),
            VerticalAlign::Length(l) => lp(l),
        },
        "unicode-bidi" => s.unicode_bidi.keyword().into(),
        "text-decoration-line" if s.raw("text-decoration-line").is_some() => s.raw("text-decoration-line").map(|v| token_text(v)).unwrap_or_default(),
        "text-decoration-line" => {
            let d = s.text_decoration;
            let l: Vec<&str> = [(d.underline, "underline"), (d.overline, "overline"), (d.line_through, "line-through")]
                .into_iter()
                .filter_map(|(on, n)| on.then_some(n))
                .collect();
            if l.is_empty() { "none".into() } else { l.join(" ") }
        }
        "text-decoration-color" => color(s.text_decoration_color.unwrap_or(current)),
        "text-overflow" => match &s.text_overflow {
            TextOverflow::Clip => "clip".into(),
            TextOverflow::Ellipsis => "ellipsis".into(),
            TextOverflow::Text(t) => quoted(t),
        },
        "-webkit-line-clamp" => s.line_clamp.map_or("none".into(), |n| n.to_string()),
        "content" => match &s.content {
            None => "normal".into(),
            Some(c) if c.is_empty() => "none".into(),
            Some(c) => c
                .iter()
                .map(|i| match i {
                    ContentItem::Text(t) => quoted(t),
                    ContentItem::Counter { name, join, style } => {
                        let mut s = match join {
                            Some(j) => format!("counters({}, {}", escape(name), quoted(j)),
                            None => format!("counter({}", escape(name)),
                        };
                        if style.name() != "decimal" {
                            s += &format!(", {}", list_style(style));
                        }
                        s + ")"
                    }
                    ContentItem::OpenQuote => "open-quote".into(),
                    ContentItem::CloseQuote => "close-quote".into(),
                    ContentItem::NoOpenQuote => "no-open-quote".into(),
                    ContentItem::NoCloseQuote => "no-close-quote".into(),
                    ContentItem::Url(u) => crate::tokenizer::url_text(u),
                    ContentItem::Image(i) => image(i, s.text.color),
                })
                .collect::<Vec<_>>()
                .join(" ")
                // What it says to those who do not see it.
                + &s.raw("content").and_then(|v| v.iter().position(|t| *t == Token::Delim('/')).map(|k| format!(" / {}", serialize("content", trim(&v[k + 1..]))))).unwrap_or_default(),
        },
        "counter-reset" => counters(&s.counter_reset),
        "counter-increment" => counters(&s.counter_increment),
        "counter-set" => counters(&s.counter_set),
        "object-fit" => s.object_fit.keyword().into(),
        "appearance" => match s.appearance {
            _ if s.raw("appearance").is_some() => return s.raw("appearance").map(|v| token_text(v)).unwrap_or_default(),
            Appearance::None => "none",
            Appearance::Base => "base-select",
            _ => "auto",
        }
        .into(),
        "table-layout" => if s.table_layout_fixed { "fixed" } else { "auto" }.into(),
        "flex-direction" => s.flex_direction.keyword().into(),
        "flex-wrap" => s.flex_wrap.keyword().into(),
        "flex-grow" => num(s.flex_grow),
        "flex-shrink" => num(s.flex_shrink),
        "flex-basis" => size(&s.flex_basis, "auto"),
        "order" => s.order.to_string(),
        "justify-content" => s.justify_content.computed(),
        "align-items" => s.align_items.computed(),
        "align-content" => s.align_content.computed(),
        "align-self" => s.align_self.computed(),
        "justify-items" => s.justify_items.computed(),
        "justify-self" => s.justify_self.computed(),
        "row-gap" => if s.row_gap.is_normal_gap() { "normal".into() } else { lp(&s.row_gap) },
        "column-gap" => if s.column_gap.is_normal_gap() { "normal".into() } else { lp(&s.column_gap) },
        "font-family" => {
            crate::fonts::families_text(&t.font_family)
        }
        "font-size" => px(t.font_size),
        "font-weight" => num(t.font_weight),
        "font-style" if s.raw("font-style").is_some() => s.raw("font-style").map(|v| token_text(v)).unwrap_or_default(),
        "font-style" => if t.italic { "italic" } else { "normal" }.into(),
        "font-width" => num(t.font_options.stretch) + "%",
        "font-variant-caps" => t.font_options.small_caps.keyword().into(),
        "font-feature-settings" => settings(&t.font_options.features, |v| if *v == 1 { String::new() } else { format!(" {v}") }),
        "font-variation-settings" => settings(&t.font_options.variations, |v| format!(" {}", num(*v))),
        "font-kerning" => t.font_options.kerning.keyword().into(),
        "line-height" => match t.line_height {
            LineHeight::Normal => "normal".into(),
            LineHeight::Number(n) => px(n * t.font_size),
            LineHeight::Px(p) => px(p),
        },
        "text-align" => t.text_align.keyword().into(),
        "text-indent" => lp(&t.text_indent.by) + if t.text_indent.hanging { " hanging" } else { "" } + if t.text_indent.each_line { " each-line" } else { "" },
        "text-transform" => t.text_transform.keyword(),
        "white-space" => t.white_space.keyword().into(),
        "white-space-collapse" => t.white_space.parts().0.into(),
        "text-wrap-mode" => if t.white_space.parts().1 { "nowrap" } else { "wrap" }.into(),
        "text-wrap-style" => t.wrap_style.keyword().into(),
        "overflow-wrap" => t.overflow_wrap.keyword().into(),
        "line-break" => t.line_break.keyword().into(),
        "word-break" => t.word_break.keyword().into(),
        "hyphens" => t.hyphens.keyword().into(),
        "tab-size" => if t.tab_size.1 { px(t.tab_size.0) } else { num(t.tab_size.0) },
        "direction" => if t.rtl { "rtl" } else { "ltr" }.into(),
        "letter-spacing" => if t.letter_spacing == Lp::ZERO { "normal".into() } else { lp(&t.letter_spacing) },
        "word-spacing" => lp(&t.word_spacing),
        n if n.starts_with("contain-intrinsic-") && i.longhands.is_empty() => {
            let least = |t: &Token| if let Token::Dimension(x, u) = t { Token::Dimension(x.max(0.0), u.clone()) } else { t.clone() };
            let v: Vec<Token> = s.raw(&physical).map_or(vec![Token::Ident("none".into())], |v| v.iter().map(least).collect());
            // Contents that are left out at times leave their size behind.
            let more = s.content_visibility() == crate::style::Skipping::Auto && !v.iter().any(|t| t.is_ident("auto"));
            format!("{}{}", if more { "auto " } else { "" }, token_text(&v))
        }
        "color-scheme" => s.raw("color-scheme").map_or("normal".into(), |v| token_text(v)),
        "list-style-type" => list_style(&t.list_style_type),
        "quotes" => match &t.quotes {
            None => "auto".into(),
            Some(l) if l.is_empty() => "none".into(),
            Some(l) => l.iter().map(|p| format!("{} {}", quoted(&p.0), quoted(&p.1))).collect::<Vec<_>>().join(" "),
        },
        "list-style-position" => if t.list_style_inside { "inside" } else { "outside" }.into(),
        "cursor" => s.raw("cursor").map_or_else(|| t.cursor.keyword().into(), |v| serialize("cursor", v)),
        "pointer-events" => t.pointer_events.keyword().into(),
        "border-collapse" => if t.border_collapse { "collapse" } else { "separate" }.into(),
        "-webkit-border-horizontal-spacing" => px(t.border_spacing.0),
        "-webkit-border-vertical-spacing" => px(t.border_spacing.1),
        "border-spacing" if t.border_spacing.0 == t.border_spacing.1 => px(t.border_spacing.0),
        "border-spacing" => format!("{} {}", px(t.border_spacing.0), px(t.border_spacing.1)),
        "caption-side" => if t.caption_bottom { "bottom" } else { "top" }.into(),
        "fill" => svg_paint(&t.fill, current),
        "stroke" => svg_paint(&t.stroke, current),
        "stroke-width" => lp(&Lp::Linear { px: if t.stroke_part == 0.0 { t.stroke_width.max(0.0) } else { t.stroke_width }, pct: t.stroke_part }),
        "fill-rule" => if t.fill_even_odd { "evenodd" } else { "nonzero" }.into(),
        "stroke-linejoin" => match t.stroke_join {
            LineJoin::Miter => "miter",
            LineJoin::Round => "round",
            LineJoin::Bevel => "bevel",
        }.into(),
        "stroke-linecap" => match (t.stroke_round_cap, t.stroke_square_cap) {
            (true, _) => "round",
            (_, true) => "square",
            _ => "butt",
        }.into(),
        "fill-opacity" => num(t.fill_opacity),
        "stroke-opacity" => num(t.stroke_opacity),
        "user-select" => if t.no_select { "none".into() } else { s.raw("user-select").map_or("auto".into(), |v| serialize("user-select", v)) },
        "scrollbar-width" => s.scrollbar_width.keyword().into(),
        "scrollbar-color" => t.scrollbar_color.map_or("auto".into(), |(a, b)| format!("{} {}", color(a), color(b))),
        "accent-color" => t.accent_color.map_or("auto".into(), color),
        _ if i.longhands.len() > 1 => {
            let values: Vec<String> = i.longhands.iter().map(|l| computed(s, l, used, matrix)).collect();
            let refs: Vec<&str> = values.iter().map(String::as_str).collect();
            return match name {
                "background" => {
                    let v = &refs;
                    let columns: Vec<Vec<&str>> = v.iter().map(|x| split_top(x)).collect();
                    let count = columns[0].len();
                    let rows = (0..count).map(|k| {
                        let at = |c: usize| columns[c][k % columns[c].len()];
                        let color = if k + 1 == count { format!("{} ", v[8]) } else { String::new() };
                        format!("{color}{} {} {} {} {} / {} {} {}", at(0), at(4), at(5), at(1), at(2), at(3), at(6), at(7))
                    });
                    rows.collect::<Vec<_>>().join(", ")
                }
                "text-decoration" if refs[3] == color(current) => compose(name, &i.longhands, &[refs[0], refs[1], refs[2], "initial"]),
                "outline" => compose(name, &i.longhands, &refs),
                _ if is_plain_border(name) => {
                    let part = |end: &str| {
                        let mut all = i.longhands.iter().zip(&refs).filter(|(l, _)| l.ends_with(end) && !l.contains("image")).map(|x| *x.1);
                        let first = all.next()?;
                        all.all(|v| v == first).then_some(first)
                    };
                    match (part("-width"), part("-style"), part("-color")) {
                        (Some(w), Some(s), Some(c)) => format!("{w} {s} {c}"),
                        _ => String::new(),
                    }
                }
                // Computed values are written out in full.
                "flex-flow" | "text-emphasis" => refs.join(" "),
                "grid" => refs.join(" / "),
                "list-style" => {
                    let get = |l: &str| i.longhands.iter().position(|x| x.ends_with(l)).map_or("", |k| refs[k]);
                    format!("{} {} {}", get("position"), get("image"), get("type"))
                }
                "border-image" if refs[0] == "none" => "none".into(),
                "border-image" => format!("{} {} / {} / {} {}", refs[0], refs[1], refs[2], refs[3], refs[4]),
                "offset" => {
                    let first = if refs[0] == "normal" { String::new() } else { format!("{} ", refs[0]) };
                    let last = if refs[4] == "auto" { String::new() } else { format!(" / {}", refs[4]) };
                    format!("{first}{} {} {}{last}", refs[1], refs[2], refs[3])
                }
                "font-synthesis" => compose(name, &i.longhands, &refs).trim_end_matches("position").trim_end().to_string(),
                "font" => {
                    let get = |l: &str| i.longhands.iter().position(|x| *x == l).map_or("", |k| refs[k]);
                    let get = |l: &str| if l == "font-weight" && get(l) == "400" { "normal".into() } else { get(l).to_string() };
                    whole_font(&get, &i.longhands).unwrap_or_default()
                }
                _ => compose(name, &i.longhands, &refs),
            };
        }
        "writing-mode" | "-webkit-writing-mode" => t.writing_mode.keyword().into(),
        "text-orientation" => t.text_orientation.keyword().into(),
        _ if s.raw(i.name).is_some_and(|v| drawn(i.name, v).is_some()) => s.raw(i.name).and_then(|v| drawn(i.name, v)).unwrap_or_default(),
        _ => match s.raw(&physical) {
            Some(v) if matches!(&v[..], [Token::Ident(k)] if k.eq_ignore_ascii_case("currentcolor")) => color(current),
            // All of them are nothing, whatever the units are.
            Some(v) if i.name.starts_with("border-image-") && v.iter().all(|t| matches!(t, Token::Whitespace | Token::Number(0.0) | Token::Percentage(0.0)) || matches!(t, Token::Dimension(x, _) if *x == 0.0)) => serialize(i.name, &v[..1]),
            Some(v) if i.name.ends_with("-timing-function") => serialize(i.name, v).replace("step-start", "steps(1, start)").replace("step-end", "steps(1)"),
            Some(v) => serialize(i.name, v),
            None if i.name.ends_with("-color") && i.initial == "rgb(0, 0, 0)" && !matches!(i.name, "flood-color" | "stop-color") => color(current),
            None if i.name == "caret-color" => color(current),
            None => i.initial.into(),
        },
    };
    v
}

/// Computed values of properties that only drawings have. Plain numbers are
/// pixels there, and what cannot be negative stops at zero.
fn drawn(name: &str, v: &[Token]) -> Option<String> {
    let mut c = Cur::new(v, Units::default());
    match name {
        "d" => match trim(v) {
            [Token::Function(f), Token::String(d), ..] | [Token::Function(f), Token::Whitespace, Token::String(d), ..] if f.eq_ignore_ascii_case("path") => {
                let path = crate::path::absolute(&crate::path::parse(d));
                Some(format!("path(\"{}\")", crate::path::text(&path)))
            }
            _ => None,
        },
        "stop-opacity" | "flood-opacity" => match v {
            [Token::Number(n)] => Some(num(n.clamp(0.0, 1.0))),
            [Token::Percentage(n)] => Some(num((n / 100.0).clamp(0.0, 1.0))),
            _ => None,
        },
        "stroke-dasharray" | "stroke-dashoffset" | "r" | "rx" | "ry" => {
            let mut out = Vec::new();
            while !c.done() {
                let l = c.attempt(|c| c.lp()).or_else(|| c.number().map(Lp::px))?;
                out.push(lp(&if name == "stroke-dashoffset" || l.has_pct() { l } else { Lp::px(l.resolve(0.0).max(0.0)) }));
                c.eat(&Token::Comma);
            }
            (!out.is_empty()).then(|| out.join(", "))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(css: &str) -> String {
        Block::parse(css).to_string()
    }

    #[test]
    fn blocks() {
        assert_eq!(text("COLOR: RED; width:10PX;"), "color: red; width: 10px;");
        assert_eq!(text("margin: 0 auto"), "margin: 0px auto;");
        assert_eq!(text("margin-top:1px"), "margin-top: 1px;");
        assert_eq!(text("border:1px solid #f00"), "border: 1px solid rgb(255, 0, 0);");
        assert_eq!(text("background: url(a.png) no-repeat"), "background: url(\"a.png\") no-repeat;");
        assert_eq!(text("flex: 1"), "flex: 1 1 0%;");
        assert_eq!(text("--a: 1 ; color: rgba(1,2,3,.5) !important"), "--a: 1; color: rgba(1, 2, 3, 0.5) !important;");
        assert_eq!(text("width: nonsense; height: 5"), "");
        assert_eq!(text("transition: opacity .3s ease-in, color 1s"), "transition: opacity 0.3s ease-in, color 1s;");
        assert_eq!(text("font: italic bold 12px/1.5 Arial, sans-serif"), "font: italic bold 12px / 1.5 Arial, sans-serif;");
        assert_eq!(text("overflow: hidden auto"), "overflow: hidden auto;");
        assert_eq!(text("transform: translate(0, 10px) scale(0)"), "transform: translate(0px, 10px) scale(0);");
        assert_eq!(text("grid-area: a"), "grid-area: a;");
    }

    #[test]
    fn single_properties() {
        let mut b = Block::parse("margin: 1px 2px");
        assert_eq!(b.get("margin-left"), "2px");
        assert!(b.set("margin-left", "3px", false));
        assert_eq!(b.get("margin"), "1px 2px 1px 3px");
        assert!(b.remove("margin-left"));
        assert_eq!(b.get("margin"), "");
        assert!(!b.set("color", "nope", false));
        assert!(b.set("-webkit-transform", "none", false));
        assert_eq!(b.get("transform"), "none");
        b.set("background", "red", false);
        assert_eq!((b.get("background-color"), b.get("background")), ("red".into(), "red".into()));
        assert_eq!(b.get("background-image"), "none");
    }

    #[test]
    fn computed_values() {
        let s = ComputedStyle::default();
        let get = |n: &str| computed(&s, n, None, &String::new);
        assert_eq!(get("margin"), "0px");
        assert_eq!(get("border"), "0px none rgb(0, 0, 0)");
        assert_eq!(get("background"), "rgba(0, 0, 0, 0) none repeat scroll 0% 0% / auto padding-box border-box");
        assert_eq!(get("flex"), "0 1 auto");
        assert_eq!(get("transition-duration"), "0s");
        assert_eq!(get("inset-inline-start"), "auto");
    }
}
