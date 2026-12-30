//! Properties without a field in the computed style. Their values are kept
//! as tokens, so that scripts and animations can still work with them.

use crate::cssom::{self, info};
use crate::parser::Declaration;
use crate::properties::{apply, units_for, ApplyContext};
use crate::style::{ComputedStyle, Image, TextStyle};
use crate::tokenizer::{tokenize, Token};
use crate::fonts::Slant;
use crate::values::{Color, Cursor, Cursor as Cur};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

/// Values by property. Few elements have more than a handful.
pub type Raw = Rc<Vec<(&'static str, Rc<[Token]>)>>;

const INHERITED: &[&str] = &[
    "font-style", "font-variant-alternates", "font-variant-east-asian",
    "font-variant-ligatures", "font-variant-numeric", "font-variant-position",
    "color-scheme", "caret-animation", "caret-color", "caret-shape", "user-select", "clip-rule", "color-interpolation", "color-interpolation-filters",
    "color-rendering", "cursor", "dominant-baseline", "dynamic-range-limit", "empty-cells", "font-language-override",
    "font-optical-sizing", "font-palette", "font-size-adjust", "font-synthesis-position", "font-synthesis-small-caps", "font-synthesis-style",
    "font-synthesis-weight", "font-variant-emoji", "forced-color-adjust", "hyphenate-character",
    "hyphenate-limit-chars", "image-orientation", "image-rendering", "interactivity", "interpolate-size", "line-break",
    "list-style-image", "marker-end", "marker-mid", "marker-start", "math-depth", "math-shift", "math-style",
    "orphans", "paint-order", "print-color-adjust", "ruby-align", "ruby-overhang", "ruby-position", "shape-rendering",
    "speak", "stroke-dasharray", "stroke-dashoffset", "stroke-linecap", "stroke-miterlimit", "text-align-last",
    "text-anchor", "text-autospace", "text-box-edge", "text-combine-upright", "text-decoration-skip-ink", "text-emphasis-color",
    "text-emphasis-position", "text-emphasis-style", "text-justify", "text-rendering",
    "text-size-adjust", "text-spacing-trim", "text-underline-offset", "text-underline-position", "widows",
    "-webkit-border-horizontal-spacing", "-webkit-border-vertical-spacing", "-webkit-font-smoothing",
    "-webkit-line-break", "-webkit-locale", "-webkit-rtl-ordering", "-webkit-tap-highlight-color",
    "-webkit-text-fill-color", "-webkit-text-security", "-webkit-text-stroke-color", "-webkit-text-stroke-width",
    "-webkit-user-modify",
];

fn find<'a>(raw: &'a Raw, name: &str) -> Option<&'a Rc<[Token]>> {
    // Most names differ in their length or how they end.
    let is = |r: &str| r.len() == name.len() && r.as_bytes().last() == name.as_bytes().last() && r == name;
    raw.iter().find(|r| is(r.0)).map(|r| &r.1)
}
fn place(raw: &mut Raw, name: &'static str, value: Option<Rc<[Token]>>) {
    let at = raw.iter().position(|r| r.0 == name);
    match (at, value) {
        (None, None) => {}
        (Some(i), None) => drop(Rc::make_mut(raw).remove(i)),
        (Some(i), Some(v)) if raw[i].1 == v => {}
        (Some(i), Some(v)) => Rc::make_mut(raw)[i].1 = v,
        (None, Some(v)) => Rc::make_mut(raw).push((name, v)),
    }
}

impl TextStyle {
    /// The value of an inherited property that has no field, if it is not the
    /// initial one.
    pub fn raw_value(&self, name: &str) -> Option<&Rc<[Token]>> {
        find(&self.raw, name)
    }
    pub(crate) fn set_raw_value(&mut self, name: &'static str, value: Option<Rc<[Token]>>) {
        place(&mut self.raw, name, value);
    }
}

impl TextStyle {
    /// A number for what is said about fonts without a field for it, 0 for nothing.
    pub fn font_extras(&self) -> u64 {
        const NAMES: [&str; 8] = [
            "font-style", "font-size-adjust", "font-palette", "font-variant-alternates", "font-variant-emoji", "font-optical-sizing",
            "font-synthesis-style", "font-synthesis-weight",
        ];
        let mut all = 0;
        for (n, v) in self.raw.iter().filter(|r| NAMES.contains(&r.0)) {
            let mut h = DefaultHasher::new();
            (n, cssom::token_text(v)).hash(&mut h);
            // The order in which they were set does not matter.
            all ^= h.finish();
        }
        all
    }
    /// How the font should slant.
    pub fn slant(&self) -> Slant {
        if !self.italic {
            return Slant::Oblique(0.0, 0.0);
        }
        let Some(v) = self.raw_value("font-style") else { return Slant::Italic };
        let angle = v.iter().find_map(|t| if let Token::Dimension(d, _) = t { Some(*d) } else { None }).unwrap_or(14.0);
        Slant::Oblique(angle, angle)
    }
    /// Whether a property without a field is a certain keyword.
    pub fn raw_is(&self, name: &str, word: &str) -> bool {
        self.raw_value(name).is_some_and(|v| matches!(&v[..], [t] if t.is_ident(word)))
    }
}

impl ComputedStyle {
    /// The value of a property that has no field, if it is not the initial one.
    pub fn raw(&self, name: &str) -> Option<&Rc<[Token]>> {
        find(&self.raw, name).or_else(|| find(&self.text.raw, name))
    }
    /// The sides on which the box is cut down to its text, start and end.
    pub fn text_box_trim(&self) -> [bool; 2] {
        if self.raw.is_empty() {
            return [false; 2];
        }
        match find(&self.raw, "text-box-trim").and_then(|v| v.first()) {
            Some(t) if t.is_ident("trim-both") => [true; 2],
            Some(t) => [t.is_ident("trim-start"), t.is_ident("trim-end")],
            None => [false; 2],
        }
    }
    /// Whether every piece of a box that is broken has all edges.
    pub fn repeats_edges(&self) -> bool {
        !self.raw.is_empty()
            && ["box-decoration-break", "-webkit-box-decoration-break"].iter().any(|n| find(&self.raw, n).is_some_and(|v| v.iter().any(|t| t.is_ident("clone"))))
    }
    /// The colour that text is filled with.
    pub fn text_fill(&self) -> Color {
        self.raw_color("-webkit-text-fill-color")
    }
    /// How wide the outlines of text are, and their colour.
    pub fn text_stroke(&self) -> Option<(f32, Color)> {
        let v = self.raw("-webkit-text-stroke-width")?;
        let width = Cursor::new(v, Default::default()).lp()?.resolve(0.0);
        (width > 0.0).then(|| (width, self.raw_color("-webkit-text-stroke-color")))
    }
    fn raw_color(&self, name: &str) -> Color {
        let own = self.raw(name).and_then(|v| Cursor::new(v, Default::default()).color());
        own.flatten().unwrap_or(self.text.color)
    }
    /// Whether nobody can interact with it.
    pub fn is_inert(&self) -> bool {
        !self.text.raw.is_empty() && find(&self.text.raw, "interactivity").is_some_and(|v| matches!(&**v, [Token::Ident(k)] if k.eq_ignore_ascii_case("inert")))
    }
    pub(crate) fn set_inert(&mut self, on: bool) {
        self.set_raw("interactivity", on.then(|| [Token::Ident("inert".into())].into()));
    }
    pub fn set_raw(&mut self, name: &'static str, value: Option<Rc<[Token]>>) {
        if !INHERITED.contains(&name) {
            place(&mut self.raw, name, value);
        } else if find(&self.text.raw, name) != value.as_ref() {
            place(&mut self.text_mut().raw, name, value);
        }
    }
}

/// Copies a property without a field. Returns whether it is one.
pub fn copy(dst: &mut ComputedStyle, src: &ComputedStyle, name: &str) -> bool {
    let Some(i) = info(cssom::canonical(name)).filter(|i| i.longhands.len() < 2) else { return false };
    dst.set_raw(i.name, src.raw(i.name).cloned());
    true
}

/// `inherit`, `initial` and the like.
pub fn apply_wide(s: &mut ComputedStyle, name: &str, kw: &str, ctx: &ApplyContext) -> Option<()> {
    let i = info(cssom::canonical(name))?;
    if i.longhands.len() > 1 {
        i.longhands.iter().for_each(|l| {
            crate::properties::wide(s, l, kw, ctx);
        });
        return Some(());
    }
    let from_parent = kw == "inherit" || (kw != "initial" && INHERITED.contains(&i.name));
    let v = if from_parent { ctx.parent.raw(i.name).cloned() } else { None };
    s.set_raw(i.name, v);
    Some(())
}

/// Keeps the value of a property without a field.
pub fn store(s: &mut ComputedStyle, name: &str, value: &[Token], ctx: &ApplyContext) -> Option<()> {
    let i = info(cssom::canonical(name))?;
    if i.longhands.len() > 1 {
        let parts = cssom::expand_exactly(i.name, value);
        if let [(only, _)] = &parts[..] {
            if *only == i.name {
                return None;
            }
        }
        for (l, v) in parts {
            apply(s, l, &tokenize(&v), ctx);
        }
        return Some(());
    }
    if !cssom::fits(i.name, value) {
        return None;
    }
    if let Some(v) = crate::effects::settle(i.name, value, units_for(s, name, value, ctx), Some(s.text.color)) {
        let v = v?;
        let usual = match i.name {
            "clip-path" | "border-shape" => v == "none",
            "perspective-origin" => v == "50% 50%",
            _ => v == i.initial,
        };
        s.set_raw(i.name, if usual { None } else { Some(tokenize(&v).into()) });
        return Some(());
    }
    let mut value = settle(s, i.name, value, ctx);
    if i.name == "math-depth" {
        let old = crate::properties::depth(ctx.parent);
        let new = match &*value {
            [Token::Ident(_)] => {
                let small = ctx.parent.raw("math-style").is_some_and(|v| matches!(v[..], [Token::Ident(ref k)] if k.eq_ignore_ascii_case("compact")));
                Some(old.saturating_add(small as i32))
            }
            [Token::Function(_), rest @ ..] => {
                let mut c = Cur::new(rest, units_for(s, name, rest, ctx));
                c.integer().map(|n| old.saturating_add(n))
            }
            _ => None,
        };
        if let Some(n) = new {
            value = Rc::new([Token::Number(n as f32)]);
        }
    }
    if i.name == "font-size-adjust" && matches!(value.first(), Some(Token::Ident(k)) if k.eq_ignore_ascii_case("ex-height")) {
        value = crate::parser::trim(&value[1..]).into();
    }
    if i.name == "font-palette" && value.len() > 1 {
        let share = |t: &[Token]| {
            let is_math = matches!(t, [Token::Function(f), ..] if crate::math::is_math(f));
            is_math.then(|| Cur::new(t, Default::default()).lp()).flatten().map(|p| vec![Token::Percentage(p.resolve(100.0).clamp(0.0, 100.0))])
        };
        let all = shares(&value, &share);
        value = crate::grammar::arrange("font-palette", &all)?.into_owned().into();
    }
    let place = matches!(i.name, "object-position").then(|| {
        let mut c = Cur::new(&value, units_for(s, name, &value, ctx));
        crate::properties::position(&mut c).filter(|_| c.done())
    });
    let value = match place.flatten() {
        Some((x, y)) => tokenize(&format!("{} {}", cssom::lp(&x), cssom::lp(&y))).into(),
        None => value,
    };
    let initial = cssom::token_text(&value) == i.initial;
    s.set_raw(i.name, Some(value).filter(|_| !initial));
    Some(())
}

/// Replaces parts anywhere in a value.
fn shares(value: &[Token], with: &dyn Fn(&[Token]) -> Option<Vec<Token>>) -> Vec<Token> {
    let (mut out, mut i) = (Vec::new(), 0);
    while i < value.len() {
        let end = if value[i].closer().is_some() { crate::parser::block_end(value, i) + 1 } else { i + 1 }.min(value.len());
        match with(&value[i..end]) {
            Some(t) => {
                out.extend(t);
                i = end;
            }
            None => {
                out.push(value[i].clone());
                i += 1;
            }
        }
    }
    out
}

/// Replaces the parts of a list, which can have `repeat()`.
fn each(value: &[Token], with: &dyn Fn(&[Token]) -> Option<Vec<Token>>) -> Rc<[Token]> {
    let (mut out, mut i) = (Vec::new(), 0);
    while i < value.len() {
        let end = if value[i].closer().is_some() { crate::parser::block_end(value, i) + 1 } else { i + 1 }.min(value.len());
        match (&value[i], with(&value[i..end])) {
            (_, Some(t)) => out.extend(t),
            (Token::Function(f), _) if f.eq_ignore_ascii_case("repeat") => {
                out.push(value[i].clone());
                out.extend_from_slice(&each(&value[i + 1..end - 1], with));
                out.push(Token::CloseParen);
            }
            _ => out.extend_from_slice(&value[i..end]),
        }
        i = end;
    }
    out.into()
}

/// Makes lengths absolute, and colours plain.
fn settle(s: &ComputedStyle, name: &str, value: &[Token], ctx: &ApplyContext) -> Rc<[Token]> {
    let has_math = value.iter().any(|t| matches!(t, Token::Function(f) if crate::math::is_math(f)));
    if name == "position-area" {
        // Animations have it as it was written.
        let value = &*crate::grammar::arrange(name, value).unwrap_or(value.into());
        return crate::tries::computed_area(value).map_or_else(|| value.into(), |v| v.into());
    }
    if name.starts_with("corner-") {
        if let Some(k) = crate::effects::corner_shape(value) {
            return crate::effects::corner_tokens(k);
        }
    }
    let settled;
    let mut value = value;
    if has_math {
        let mut done = crate::math::settle(value, &units_for(s, name, value, ctx));
        if let ([Token::Dimension(v, _)], true) = (&mut done[..], name.starts_with("scroll-padding")) {
            *v = v.max(0.0);
        }
        settled = done;
        value = &settled;
        // Whole numbers are rounded.
        if let ([Token::Number(n)], "orphans" | "widows" | "column-count" | "math-depth" | "reading-order") = (value, name) {
            return [Token::Number((n + 0.5).floor().max(if matches!(name, "math-depth" | "reading-order") { f32::MIN } else { 1.0 }))].into();
        }
    }
    if name.starts_with("animation") && !name.starts_with("animation-range") && name != "animation-timeline" || name.starts_with("transition") {
        let times = value.iter().map(|t| match t {
            Token::Dimension(v, u) if u.eq_ignore_ascii_case("ms") => Token::Dimension((*v as f64 / 1000.0) as f32, "s".into()),
            t => t.clone(),
        });
        return times.collect();
    }
    if matches!(name, "list-style-image" | "shape-outside") {
        let mut c = Cur::new(value, units_for(s, name, value, ctx));
        if let Some(i @ Image::Gradient(_)) = crate::properties::image(&mut c).filter(|_| c.done()) {
            return tokenize(&cssom::image(&i, s.text.color)).into();
        }
    }
    if matches!(name, "column-rule-width" | "row-rule-width") {
        let units = units_for(s, name, value, ctx);
        return each(value, &|t| {
            Some(match t {
                [Token::Ident(k)] if k.eq_ignore_ascii_case("thin") => 1.0,
                [Token::Ident(k)] if k.eq_ignore_ascii_case("medium") => 3.0,
                [Token::Ident(k)] if k.eq_ignore_ascii_case("thick") => 5.0,
                // Lines take whole pixels.
                _ => match Cur::new(t, units).length()? {
                    v if v > 0.0 => (v + 1e-3).floor().max(1.0),
                    _ => 0.0,
                },
            })
            .map(|px| vec![Token::Dimension(px, "px".into())])
        });
    }
    let relative = |t: &Token| matches!(t, Token::Dimension(..) | Token::Function(_));
    let color = name.ends_with("-color");
    if !color && !value.iter().any(relative) {
        return value.into();
    }
    let units = units_for(s, name, value, ctx);
    if color {
        let mut c = Cur::new(value, units);
        if let Some(Some(v)) = c.color().filter(|_| c.done()) {
            return tokenize(&cssom::color(v)).into();
        }
        return each(value, &|t| {
            let mut c = Cur::new(t, units);
            let color = c.color().filter(|_| c.done())??;
            Some(tokenize(&cssom::color(color)))
        });
    }
    if matches!(value.first(), Some(Token::Function(f)) if crate::math::is_math(f)) {
        let mut c = Cur::new(value, units);
        if let Some(v) = c.lp().filter(|_| c.done()) {
            let v = if matches!(name, "column-width" | "column-height") && !v.has_pct() { crate::Lp::px(v.resolve(0.0).max(0.0)) } else { v };
            return tokenize(&cssom::lp(&v)).into();
        }
    }
    value
        .iter()
        .map(|t| match t {
            Token::Dimension(v, u) if u.eq_ignore_ascii_case("ms") => Token::Dimension(v / 1000.0, "s".into()),
            Token::Dimension(..) => match Cur::new(std::slice::from_ref(t), units).length() {
                Some(px) => Token::Dimension(px, "px".into()),
                None => t.clone(),
            },
            t => t.clone(),
        })
        .collect()
}

/// Drops declarations that are not valid and gives the longhands of shorthands that are common enough to take apart once,
/// when a style sheet is read.
pub fn take_apart(d: Declaration) -> Vec<Declaration> {
    let mut d = d;
    match crate::grammar::arrange(&d.name, &d.value) {
        Some(std::borrow::Cow::Owned(v)) if v[..] != d.value[..] => d.value = v.into(),
        Some(_) => {}
        None => return Vec::new(),
    }
    if d.name.starts_with("page-break-") || d.name.starts_with("-webkit-column-break-") {
        d.name = cssom::canonical(&d.name).into();
    }
    let motion = matches!(&*d.name, "transition" | "animation" | "-webkit-transition" | "-webkit-animation");
    if !motion || crate::substitute::is_pending(&d.value) {
        return vec![d];
    }
    let name = cssom::canonical(&d.name);
    if !cssom::accepts(name, &d.value) {
        return Vec::new();
    }
    cssom::expand_exactly(name, &d.value)
        .into_iter()
        .map(|(l, v)| Declaration { name: l.into(), value: tokenize(&v).into(), important: d.important })
        .collect()
}
