//! Names of font families, and the rules that describe fonts: `@font-face`,
//! `@font-palette-values` and `@font-feature-values`.

use crate::cssom::{commas, escape, quoted, serialize};
use crate::parser::{block_end, descriptor_list, find_top_level, trim, Context, Declaration};
use crate::tokenizer::Token;
use crate::values::{Color, Cursor as Cur, Units};
use std::rc::Rc;

/// Whether a lowercase name stands for no font in particular.
pub fn is_generic(s: &str) -> bool {
    matches!(
        s,
        "serif" | "sans-serif" | "cursive" | "fantasy" | "monospace" | "system-ui" | "math" | "ui-serif" | "ui-sans-serif"
            | "ui-monospace" | "ui-rounded"
    )
}

/// One name of `font-family`. A font whose name is that of a generic family
/// keeps its quotes, which tell them apart.
fn family(t: &[Token]) -> Option<Rc<str>> {
    if let [Token::String(s)] = trim(t) {
        return Some(if is_generic(&s.to_ascii_lowercase()) { format!("\"{s}\"").into() } else { s.clone() });
    }
    let mut words: Vec<&str> = Vec::new();
    for t in t {
        match t {
            Token::Ident(i) => words.push(i),
            Token::Whitespace => {}
            _ => return None,
        }
    }
    if words.iter().all(|w| is_generic(&w.to_ascii_lowercase())) {
        // Also when there is nothing.
        return if let [one] = words[..] { Some(one.to_ascii_lowercase().into()) } else { None };
    }
    if matches!(words[..], [one] if crate::cssom::is_reserved(one)) {
        return None;
    }
    Some(words.join(" ").into())
}

/// The names in a value of `font-family`.
pub fn families(value: &[Token]) -> Option<Rc<[Rc<str>]>> {
    commas(value).into_iter().map(family).collect()
}

/// Whether something can be written as identifiers with a space between each.
fn is_words(f: &str) -> bool {
    let word = |w: &str| {
        let mut c = w.strip_prefix('-').unwrap_or(w).chars();
        c.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '-' && w.len() > 2 || c >= '\u{80}')
            && c.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c >= '\u{80}')
    };
    f.split(' ').all(word) && !crate::cssom::is_reserved(f)
}

/// The name of a family as it is written in CSS.
pub fn family_text(f: &str) -> String {
    if f.starts_with('"') && f.ends_with('"') && f.len() > 2 || is_words(f) { f.to_string() } else { quoted(f) }
}
pub fn families_text(l: &[Rc<str>]) -> String {
    l.iter().map(|f| family_text(f)).collect::<Vec<_>>().join(", ")
}
/// The name of a family without what tells it from a generic one.
pub fn bare(f: &str) -> &str {
    f.strip_prefix('"').and_then(|f| f.strip_suffix('"')).unwrap_or(f)
}
/// The lowercase names of real fonts in a list.
fn real_families(value: &[Token]) -> Option<Vec<Rc<str>>> {
    let l = families(value)?;
    l.iter().all(|f| !is_generic(f)).then(|| l.iter().map(|f| bare(f).to_ascii_lowercase().into()).collect())
}

/// The text style that a value of `font` gives.
pub fn styled(font: &str) -> Rc<crate::style::TextStyle> {
    let initial = crate::style::ComputedStyle::default();
    let mut s = initial.clone();
    let cx = crate::properties::ApplyContext {
        parent: &initial,
        root_font_size: 16.0,
        viewport: Default::default(),
        fonts: &crate::values::NoFonts,
        sibling: (1, 1),
        element: None,
    };
    crate::properties::apply(&mut s, "font", &crate::tokenizer::tokenize(font), &cx);
    s.text
}

// ---- `@font-face` ------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum FontSource {
    Url(Rc<str>),
    /// An address and what the file must have as its hash.
    Checked(Rc<str>, Rc<str>),
    /// The name of an installed font.
    Local(Rc<str>),
}

/// The slant of a face, or how a style wants it to be.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Slant {
    Italic,
    /// Degrees from the first to the last; none at all is 0.
    Oblique(f32, f32),
}

/// What the descriptors of a face say apart from which text it is for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FaceLook {
    pub features: Vec<([u8; 4], u32)>,
    pub variations: Vec<([u8; 4], f32)>,
    /// Ascent, descent and line gap as parts of the font size.
    pub metrics: [Option<f32>; 3],
    /// `size-adjust`, if that is not 1.
    pub scale: Option<f32>,
}

/// An `@font-face` rule.
#[derive(Clone, Debug, PartialEq)]
pub struct FontFace {
    /// Lowercased, for matching.
    pub family: Rc<str>,
    pub sources: Vec<FontSource>,
    /// What it is not told, the font itself says.
    pub weight: Option<(f32, f32)>,
    pub stretch: Option<(f32, f32)>,
    pub slant: Option<Slant>,
    /// Code points covered; empty means all of them.
    pub ranges: Vec<(u32, u32)>,
    pub look: Rc<FaceLook>,
    pub layer: Option<Rc<str>>,
    /// Names and values as scripts see them, a line each.
    pub text: Rc<str>,
    pub media: Vec<Rc<[Token]>>,
}

pub const WIDTHS: [(&str, f32); 9] = [
    ("ultra-condensed", 50.0),
    ("extra-condensed", 62.5),
    ("condensed", 75.0),
    ("semi-condensed", 87.5),
    ("normal", 100.0),
    ("semi-expanded", 112.5),
    ("expanded", 125.0),
    ("extra-expanded", 150.0),
    ("ultra-expanded", 200.0),
];

/// The tokens of the value of a descriptor.
pub fn descriptor_tokens(name: &str, value: &str) -> Vec<Token> {
    if !name.eq_ignore_ascii_case("unicode-range") {
        return crate::tokenizer::tokenize(value);
    }
    // These are not read as other values are.
    crate::tokenizer::tokenize(&format!("unicode-range:{value}")).split_off(2)
}

/// What a value of `src` offers that can be used here.
pub fn sources(value: &[Token]) -> Vec<FontSource> {
    commas(value).into_iter().filter_map(|t| source(t)?.1).collect()
}

/// The usual text of a descriptor, with its usual name. Nothing if it is not valid.
pub fn face_descriptor(name: &str, value: &[Token]) -> Option<(&'static str, String)> {
    const NAMES: [&str; 11] = [
        "font-style", "font-weight", "font-width", "font-display", "font-feature-settings", "font-variation-settings",
        "font-language-override", "ascent-override", "descent-override", "line-gap-override", "size-adjust",
    ];
    let value = trim(value);
    match name {
        "font-family" => {
            let f = family(value).filter(|f| !is_generic(f))?;
            return Some(("font-family", family_text(&f)));
        }
        "src" => {
            let l: Vec<String> = commas(value).into_iter().filter_map(|t| source(t)).map(|s| s.0).collect();
            return (!l.is_empty()).then(|| ("src", l.join(", ")));
        }
        "unicode-range" => {
            let l = unicode_ranges(value)?;
            let one = |&(a, b): &(u32, u32)| if a == b { format!("U+{a:X}") } else { format!("U+{a:X}-{b:X}") };
            return Some(("unicode-range", l.iter().map(one).collect::<Vec<_>>().join(", ")));
        }
        _ => {}
    }
    let name = if name == "font-stretch" { "font-width" } else { name };
    let name = NAMES.into_iter().find(|n| *n == name)?;
    let v = crate::grammar::arrange_as(name, &format!("@{name}"), value)?;
    Some((name, serialize("", &v)))
}

fn font_face_numbers(v: &[Token], words: &[(&str, f32)], (lo, hi): (f32, f32)) -> Option<(f32, f32)> {
    let mut c = Cur::new(v, Units::default());
    let mut one = || {
        let at = c.i;
        if let Some(w) = c.ident() {
            return words.iter().find(|k| k.0 == w).map(|k| k.1);
        }
        c.i = at;
        let n = c.number().or_else(|| c.lp().map(|l| l.resolve(100.0))).or_else(|| c.angle())?;
        Some(n.clamp(lo, hi))
    };
    let a = one()?;
    let b = one().unwrap_or(a);
    Some((a.min(b), a.max(b)))
}

pub(crate) fn font_face(body: &[Token], ctx: &Context) -> Option<FontFace> {
    let mut f = FontFace {
        family: "".into(),
        sources: Vec::new(),
        weight: None,
        stretch: None,
        slant: None,
        ranges: Vec::new(),
        look: Rc::default(),
        layer: ctx.layer.clone(),
        text: "".into(),
        media: ctx.media.clone(),
    };
    let mut look = FaceLook::default();
    let mut said: Vec<(&str, String)> = Vec::new();
    let mut id = None;
    for d in descriptor_list(body) {
        if &*d.name == "-rustium-face" {
            id = Some(serialize("", &d.value));
            continue;
        }
        let Some((name, text)) = face_descriptor(&d.name, &d.value).filter(|_| !d.important) else { continue };
        said.retain(|s| s.0 != name);
        said.push((name, text.replace('\n', " ")));
        let v = trim(&d.value);
        let auto = v.first().is_some_and(|t| t.is_ident("auto"));
        let percent = || Cur::new(v, Units::default()).lp().map(|l| l.resolve(1.0).max(0.0));
        match name {
            "font-family" => f.family = bare(&family(v)?).to_ascii_lowercase().into(),
            "font-weight" => f.weight = font_face_numbers(v, &[("normal", 400.0), ("bold", 700.0)], (1.0, 1000.0)),
            "font-width" => f.stretch = font_face_numbers(v, &WIDTHS, (0.0, f32::MAX)),
            "font-style" => {
                f.slant = match v {
                    _ if auto => None,
                    [t, rest @ ..] if t.is_ident("oblique") => {
                        let (a, b) = font_face_numbers(trim(rest), &[], (-90.0, 90.0)).unwrap_or((14.0, 14.0));
                        Some(Slant::Oblique(a, b))
                    }
                    [t, ..] if t.is_ident("italic") => Some(Slant::Italic),
                    _ => Some(Slant::Oblique(0.0, 0.0)),
                }
            }
            "unicode-range" => f.ranges = unicode_ranges(v)?,
            "src" => f.sources = sources(v),
            "font-feature-settings" => look.features = crate::properties::feature_settings(&mut Cur::new(v, Units::default())).unwrap_or_default(),
            "font-variation-settings" => look.variations = crate::properties::variation_settings(&mut Cur::new(v, Units::default())).unwrap_or_default(),
            "ascent-override" => look.metrics[0] = percent(),
            "descent-override" => look.metrics[1] = percent(),
            "line-gap-override" => look.metrics[2] = percent(),
            "size-adjust" => look.scale = percent().filter(|s| *s != 1.0),
            _ => {}
        }
    }
    let mut text: String = said.iter().map(|(n, v)| format!("{n}:{v}\n")).collect();
    if let Some(id) = id {
        text += &format!("-rustium-face:{id}\n");
    }
    f.text = text.into();
    f.look = Rc::new(look);
    (said.iter().any(|s| s.0 == "font-family") && !f.sources.is_empty()).then_some(f)
}

/// One entry of `src`: its text, and what it is unless that is of no use here.
fn source(t: &[Token]) -> Option<(String, Option<FontSource>)> {
    let t = trim(t);
    let end = if t.first()?.closer().is_some() { block_end(t, 0) } else { 0 };
    let inside = trim(t.get(1..end).unwrap_or(&[]));
    let mut rest = trim(t.get(end + 1..).unwrap_or(&[]));
    let source = match &t[0] {
        Token::Url(u) => FontSource::Url(u.clone()),
        Token::Function(f) if f.eq_ignore_ascii_case("url") => match inside {
            [Token::String(u)] => FontSource::Url(u.clone()),
            // Other wishes for the request make no difference yet.
            [Token::String(u), rest @ ..] if matches!(trim(rest), [Token::Function(_), ..]) => {
                let check = rest.windows(2).find_map(|t| match t {
                    [Token::Function(f), Token::String(s)] if &**f == "integrity" => Some(s.clone()),
                    _ => None,
                });
                let source = check.map_or(FontSource::Url(u.clone()), |c| FontSource::Checked(u.clone(), c));
                return Some((serialize("", t), Some(source)));
            }
            _ => return None,
        },
        Token::Function(f) if f.eq_ignore_ascii_case("local") && rest.is_empty() => {
            let name = match inside {
                [Token::String(s)] => s.clone(),
                [] => return None,
                _ => {
                    let words: Option<Vec<&str>> = inside
                        .iter()
                        .filter(|t| **t != Token::Whitespace)
                        .map(|t| if let Token::Ident(i) = t { Some(&**i) } else { None })
                        .collect();
                    words.filter(|w| !matches!(w[..], [one] if crate::cssom::is_reserved(one)))?.join(" ").into()
                }
            };
            let text = if matches!(inside, [Token::String(_)]) || !is_words(&name) { quoted(&name) } else { name.to_string() };
            return Some((format!("local({text})"), Some(FontSource::Local(name))));
        }
        _ => return None,
    };
    let FontSource::Url(url) = &source else { return None };
    let mut text = format!("url({})", quoted(url));
    let path = url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    let (mut usable, mut has_format) = (true, false);
    for step in ["format", "tech"] {
        if !matches!(rest.first(), Some(Token::Function(f)) if f.eq_ignore_ascii_case(step)) {
            continue;
        }
        let end = block_end(rest, 0);
        let inside = trim(rest.get(1..end)?);
        rest = trim(rest.get(end + 1..).unwrap_or(&[]));
        if step == "format" {
            has_format = true;
            let (name, plain) = match inside {
                [Token::String(s)] => (s, false),
                [Token::Ident(s)] => (s, true),
                _ => return None,
            };
            let name = name.to_ascii_lowercase();
            let known = ["collection", "embedded-opentype", "opentype", "svg", "truetype", "woff", "woff2"].contains(&&*name);
            if plain && !known {
                return None;
            }
            let kind = if plain { &*name } else { name.strip_suffix("-variations").unwrap_or(&name) };
            usable &= ["collection", "opentype", "truetype", "woff", "woff2"].contains(&kind);
            text += &format!(" format({})", quoted(&name));
        } else {
            let mut words = Vec::new();
            for t in commas(inside) {
                let [Token::Ident(w)] = trim(t) else { return None };
                let w = w.to_ascii_lowercase();
                usable &= match &*w {
                    "features-opentype" | "features-aat" | "color-colrv0" | "color-colrv1" | "color-sbix" | "color-cbdt"
                    | "variations" | "variations-avarv2" | "palettes" => true,
                    "features-graphite" | "color-svg" | "incremental" => false,
                    _ => return None,
                };
                words.push(w);
            }
            text += &format!(" tech({})", words.join(", "));
        }
    }
    if !rest.is_empty() {
        return None;
    }
    // Old formats that nobody named.
    usable &= has_format || !path.ends_with(".eot") && !path.ends_with(".svg");
    Some((text, Some(source).filter(|_| usable)))
}

/// Parses `unicode-range`, which the tokenizer leaves as raw identifiers.
fn unicode_ranges(t: &[Token]) -> Option<Vec<(u32, u32)>> {
    let hex = |s: &str| u32::from_str_radix(s.trim(), 16).ok().filter(|_| s.trim().len() <= 6);
    let one = |t: &[Token]| {
        let [Token::Ident(r)] = trim(t) else { return None };
        let r = r.strip_prefix(['u', 'U'])?.strip_prefix('+')?;
        // Whatever comes after a question mark is one too.
        if r.contains(char::is_whitespace) && !r.contains("/*") || r.trim_start_matches(|c| c != '?').contains(|c| c != '?') {
            return None;
        }
        let (a, b) = match r.split_once('-') {
            _ if r.contains('?') => (hex(&r.replace('?', "0"))?, hex(&r.replace('?', "f"))?),
            Some((a, b)) => (hex(a)?, hex(b)?),
            None => (hex(r)?, hex(r)?),
        };
        (a <= b && b <= 0x10ffff).then_some((a, b))
    };
    commas(t).into_iter().map(one).collect()
}

// ---- `@font-palette-values` --------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BasePalette {
    Number(u32),
    Light,
    Dark,
}

/// A palette that a page names.
#[derive(Clone, Debug, PartialEq)]
pub struct PaletteRule {
    pub name: Rc<str>,
    /// Lowercased.
    pub families: Vec<Rc<str>>,
    pub base: BasePalette,
    pub colors: Vec<(u32, Color)>,
    pub media: Vec<Rc<[Token]>>,
    pub layer: Option<Rc<str>>,
}

/// The name in front of the block of a palette.
pub fn palette_name(prelude: &[Token]) -> Option<&Rc<str>> {
    match prelude {
        [Token::Ident(n)] if n.starts_with("--") => Some(n),
        _ => None,
    }
}

/// A colour that does not depend on the element.
fn fixed_color(t: &[Token]) -> Option<Color> {
    let varies = |t: &Token| match t {
        Token::Ident(k) => {
            let k = k.to_ascii_lowercase();
            k == "currentcolor" || crate::values::system_color(&k, false).is_some()
        }
        Token::Function(f) => f.eq_ignore_ascii_case("light-dark"),
        _ => false,
    };
    if t.iter().any(varies) {
        return None;
    }
    let mut c = Cur::new(t, Units::default());
    c.color().filter(|_| c.done())?
}
fn override_colors(value: &[Token]) -> Option<Vec<(u32, Color, String)>> {
    let one = |t: &[Token]| {
        let t = trim(t);
        let end = if t.first()?.closer().is_some() { block_end(t, 0) + 1 } else { 1 };
        let n = Cur::new(&t[..end.min(t.len())], Units::default()).integer().filter(|n| *n >= 0)?;
        let color = trim(t.get(end..)?);
        Some((n as u32, fixed_color(color)?, serialize("color", color)))
    };
    commas(value).into_iter().map(one).collect()
}

/// The usual text of a descriptor of a palette.
pub fn palette_descriptor(name: &str, value: &[Token]) -> Option<(&'static str, String)> {
    let value = trim(value);
    Some(match name {
        "font-family" => {
            real_families(value)?;
            ("font-family", families_text(&families(value)?))
        }
        "base-palette" => {
            base_palette(value)?;
            ("base-palette", serialize("", value))
        }
        "override-colors" => {
            let l: Vec<String> = override_colors(value)?.into_iter().map(|(n, _, c)| format!("{n} {c}")).collect();
            ("override-colors", l.join(", "))
        }
        _ => return None,
    })
}
fn base_palette(value: &[Token]) -> Option<BasePalette> {
    match value {
        [t] if t.is_ident("light") => Some(BasePalette::Light),
        [t] if t.is_ident("dark") => Some(BasePalette::Dark),
        _ if value.iter().any(|t| matches!(t, Token::Function(f) if f.starts_with("sibling-"))) => None,
        _ => {
            let mut c = Cur::new(value, Units::default());
            let n = c.integer().filter(|n| c.done() && *n >= 0)?;
            Some(BasePalette::Number(n as u32))
        }
    }
}

pub(crate) fn palette_rule(prelude: &[Token], body: &[Token], ctx: &Context) -> Option<PaletteRule> {
    let mut r = PaletteRule {
        name: palette_name(prelude)?.clone(),
        families: Vec::new(),
        base: BasePalette::Number(0),
        colors: Vec::new(),
        media: ctx.media.clone(),
        layer: ctx.layer.clone(),
    };
    for Declaration { name, value, .. } in descriptor_list(body) {
        match &*name {
            "font-family" => r.families = real_families(&value).unwrap_or(r.families),
            "base-palette" => r.base = base_palette(trim(&value)).unwrap_or(r.base),
            "override-colors" => {
                if let Some(l) = override_colors(&value) {
                    r.colors = l.into_iter().map(|c| (c.0, c.1)).collect();
                }
            }
            _ => {}
        }
    }
    Some(r)
}

// ---- `@font-feature-values` --------------------------------------------

/// The kinds of features whose values have names, in their usual order, and
/// how many numbers they take.
pub const FEATURE_KINDS: [(&str, usize); 7] = [
    ("swash", 1),
    ("stylistic", 1),
    ("ornaments", 1),
    ("annotation", 1),
    ("character-variant", 2),
    ("styleset", usize::MAX),
    ("historical-forms", 1),
];

/// Names for the values of features of some fonts.
#[derive(Clone, Debug, PartialEq)]
pub struct FeatureRule {
    /// Lowercased.
    pub families: Vec<Rc<str>>,
    /// The place of the kind in [`FEATURE_KINDS`], the name and the numbers.
    pub values: Vec<(usize, Rc<str>, Vec<u32>)>,
    /// `font-display`, or nothing.
    pub display: String,
    pub media: Vec<Rc<[Token]>>,
    pub layer: Option<Rc<str>>,
}

/// The families in front of the block, as text.
pub fn feature_families(prelude: &[Token]) -> Option<String> {
    let l = real_families(prelude)?;
    (!l.iter().any(|f| f.starts_with("--"))).then(|| families(prelude).map(|l| families_text(&l)))?
}

/// The contents of the block.
pub fn feature_values(body: &[Token]) -> (String, Vec<(usize, Rc<str>, Vec<u32>)>) {
    let (mut display, mut out) = (String::new(), Vec::<(usize, Rc<str>, Vec<u32>)>::new());
    let mut i = 0;
    while i < body.len() {
        let stop = find_top_level(body, i, |t| matches!(t, Token::OpenCurly | Token::Semicolon));
        let head = trim(&body[i..stop]);
        if body.get(stop) != Some(&Token::OpenCurly) {
            i = stop + 1;
            for d in descriptor_list(head) {
                if &*d.name == "font-display" {
                    display = face_descriptor("font-display", &d.value).map_or(display, |d| d.1);
                }
            }
            continue;
        }
        let end = block_end(body, stop);
        i = end + 1;
        let [Token::AtKeyword(kind)] = head else { continue };
        let Some(kind) = FEATURE_KINDS.iter().position(|k| kind.eq_ignore_ascii_case(k.0)) else { continue };
        for d in split(&body[stop + 1..end.min(body.len())]) {
            let Some((name, values)) = feature_value(d) else { continue };
            if values.len() > FEATURE_KINDS[kind].1 {
                continue;
            }
            match out.iter_mut().find(|o| o.0 == kind && o.1 == name) {
                Some(o) => o.2 = values,
                None => out.push((kind, name, values)),
            }
        }
    }
    (display, out)
}
fn split(t: &[Token]) -> Vec<&[Token]> {
    let (mut out, mut i) = (Vec::new(), 0);
    while i < t.len() {
        let stop = find_top_level(t, i, |t| *t == Token::Semicolon);
        out.push(&t[i..stop]);
        i = stop + 1;
    }
    out
}
fn feature_value(t: &[Token]) -> Option<(Rc<str>, Vec<u32>)> {
    let [Token::Ident(name), rest @ ..] = trim(t) else { return None };
    let [Token::Colon, value @ ..] = trim(rest) else { return None };
    let mut out = Vec::new();
    for t in value.iter().filter(|t| **t != Token::Whitespace) {
        match t {
            Token::Number(n) if *n >= 0.0 && n.fract() == 0.0 => out.push(*n as u32),
            _ => return None,
        }
    }
    (!out.is_empty()).then(|| (name.clone(), out))
}

pub(crate) fn feature_rule(prelude: &[Token], body: &[Token], ctx: &Context) -> Option<FeatureRule> {
    feature_families(prelude)?;
    let (display, values) = feature_values(body);
    Some(FeatureRule { families: real_families(prelude)?, values, display, media: ctx.media.clone(), layer: ctx.layer.clone() })
}

/// The text of a name in a block of feature values.
pub fn feature_name(s: &str) -> String {
    escape(s)
}
