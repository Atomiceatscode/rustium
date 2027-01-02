//! Media query and `@supports` evaluation.

use crate::parser::{block_end, trim};
use crate::selector;
use crate::tokenizer::Token;
use crate::values::{Calc, Cursor, Units};

/// The environment media queries are evaluated against.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    pub dark: bool,
    /// The sizes that `cqw` and `cqh` refer to instead.
    pub container: (Option<f32>, Option<f32>),
    /// The size of the screen. Nothing means that of the viewport.
    pub screen: (f32, f32),
    /// It is a small window above the others (Document Picture-in-Picture).
    pub floats: bool,
    /// Scripts do not run.
    pub no_script: bool,
    /// What units take from the root element.
    pub root: RootLook,
    /// The colour schemes that the page says it is made for: light and dark.
    pub schemes: (bool, bool),
    /// Lines run from top to bottom, for `vi` and `vb`.
    pub vertical: bool,
}

/// What units take from the root element, once it has a style.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct RootLook {
    pub font: Option<crate::values::FontSizes>,
    pub line: f32,
    /// The width and height that its scroll bars always take.
    pub bars: (f32, f32),
}

impl Viewport {
    /// Whether the page is dark where styles don't say.
    pub fn is_dark_page(&self) -> bool {
        self.schemes.1 && (self.dark || !self.schemes.0)
    }
    pub fn device(&self) -> (f32, f32) {
        if self.screen.0 > 0.0 { self.screen } else { (self.width, self.height) }
    }
}

impl Default for Viewport {
    fn default() -> Self {
        Self { width: 1280.0, height: 720.0, scale: 1.0, dark: false, container: (None, None), screen: (0.0, 0.0), floats: false, no_script: false, schemes: (false, false), root: RootLook::default(), vertical: false }
    }
}

/// Evaluates a media query list. An empty list matches everything.
pub fn matches(query: &[Token], vp: &Viewport) -> bool {
    let q = trim(query);
    q.is_empty() || selector::split_commas(q).into_iter().any(|q| media_query(trim(q), vp).unwrap_or(false))
}

/// The canonical text of a media query list.
pub fn text(query: &[Token]) -> String {
    let q = trim(query);
    if q.is_empty() {
        return String::new();
    }
    let one = |q: &[Token]| {
        let q = trim(q);
        if media_query(q, &Viewport::default()).is_none() {
            return "not all".to_string();
        }
        query_text(q)
    };
    selector::split_commas(q).into_iter().map(one).collect::<Vec<_>>().join(", ")
}
fn query_text(q: &[Token]) -> String {
    // Stands for slashes that are no division.
    const SLASH: &str = "\u{2}";
    // `all` goes without saying.
    let q = match q {
        [t, Token::Whitespace, and, rest @ ..] if t.is_ident("all") && and.is_ident("and") => trim(rest),
        q => q,
    };
    let mut out: Vec<Token> = Vec::with_capacity(q.len() + 4);
    let mut open: Vec<Token> = Vec::new();
    let mut i = 0;
    while i < q.len() {
        let t = &q[i];
        i += 1;
        if let Some(c) = t.closer() {
            open.push(c);
            // Only plain parentheses have features in them.
        } else if open.last() == Some(t) {
            open.pop();
            while out.last() == Some(&Token::Whitespace) {
                out.pop();
            }
        }
        let compares = |t: &Token| matches!(t, Token::Delim('<' | '>' | '='));
        match t {
            Token::Whitespace if matches!(out.last(), None | Some(Token::OpenParen | Token::Function(_) | Token::Whitespace)) => {}
            Token::Colon => {
                while out.last() == Some(&Token::Whitespace) {
                    out.pop();
                }
                out.extend([Token::Colon, Token::Whitespace]);
            }
            Token::Delim('/') if out.iter().rev().find(|t| **t != Token::Whitespace).is_some_and(|t| matches!(t, Token::Ident(_))) => {
                out.push(Token::Ident(SLASH.into()));
            }
            t if compares(t) => {
                if out.last() != Some(&Token::Whitespace) {
                    out.push(Token::Whitespace);
                }
                out.push(t.clone());
                if q.get(i) == Some(&Token::Delim('=')) {
                    out.push(Token::Delim('='));
                    i += 1;
                }
                out.push(Token::Whitespace);
            }
            Token::Ident(n) => out.push(Token::Ident(crate::cssom::escape(n).into())),
            t => out.push(t.clone()),
        }
    }
    while out.last() == Some(&Token::Whitespace) {
        out.pop();
    }
    open.reverse();
    out.extend(open);
    crate::cssom::serialize("", &out).replace(SLASH, "/")
}

/// `None` where the query is not valid at all.
fn media_query(q: &[Token], vp: &Viewport) -> Option<bool> {
    let words: Vec<&Token> = q.iter().filter(|t| **t != Token::Whitespace).collect();
    let mut negate = false;
    let mut i = 0;
    let typed = match words.first()? {
        Token::Ident(w) if w.eq_ignore_ascii_case("not") && matches!(words.get(1), Some(Token::Ident(_))) => {
            negate = true;
            i = 1;
            true
        }
        Token::Ident(w) if w.eq_ignore_ascii_case("only") => {
            i = 1;
            true
        }
        Token::Ident(w) => !w.eq_ignore_ascii_case("not"),
        _ => false,
    };
    if !typed {
        return Some(media_condition(q, vp, true)? == Some(true));
    }
    let Token::Ident(kind) = words.get(i)? else { return None };
    if ["and", "or", "not", "only", "layer"].iter().any(|k| kind.eq_ignore_ascii_case(k)) {
        return None;
    }
    let kind_ok = kind.eq_ignore_ascii_case("all") || kind.eq_ignore_ascii_case("screen");
    // Everything after `<type> and` is an ordinary condition.
    let rest = match words.get(i + 1) {
        Some(t) if t.is_ident("and") => {
            let p = q.iter().position(|t| t.is_ident("and"))?;
            media_condition(&q[p + 1..], vp, false)?
        }
        Some(_) => return None,
        None => Some(true),
    };
    let all = if kind_ok { rest } else { Some(false) };
    Some(all.map(|b| b != negate) == Some(true))
}
/// Whether a condition without a media type holds.
pub fn holds(t: &[Token], vp: &Viewport) -> bool {
    media_condition(t, vp, true) == Some(Some(true))
}
/// The outer `None` stands for something that is no condition, the inner one
/// for a condition that nobody knows the truth of.
fn media_condition(t: &[Token], vp: &Viewport, or: bool) -> Option<Option<bool>> {
    let t = trim(t);
    if t.first()?.is_ident("not") {
        let (v, rest) = media_group(t.get(1..).filter(|t| t.first() == Some(&Token::Whitespace))?, vp)?;
        return rest.is_empty().then_some(v.map(|b| !b));
    }
    let (mut all, mut rest) = media_group(t, vp)?;
    let mut by = None;
    while let Some(w) = rest.first() {
        let and = w.is_ident("and");
        if !and && !(or && w.is_ident("or")) || by.is_some_and(|b| b != and) || rest.get(1) != Some(&Token::Whitespace) {
            return None;
        }
        by = Some(and);
        let (v, after) = media_group(&rest[1..], vp)?;
        all = match (all, v, and) {
            (Some(false), _, true) | (_, Some(false), true) => Some(false),
            (Some(true), _, false) | (_, Some(true), false) => Some(true),
            (Some(a), Some(_), _) => Some(a),
            _ => None,
        };
        rest = after;
    }
    Some(all)
}
/// Something in parentheses, and what comes after it.
#[allow(clippy::type_complexity)]
fn media_group<'a>(t: &'a [Token], vp: &Viewport) -> Option<(Option<bool>, &'a [Token])> {
    let t = trim(t);
    let end = block_end(t, 0);
    let after = trim(t.get(end + 1..).unwrap_or(&[]));
    let inner = trim(t.get(1..end).unwrap_or(&[]));
    // Brackets that nothing has opened are not allowed anywhere.
    let mut i = 0;
    while i < inner.len() {
        if matches!(inner[i], Token::CloseCurly | Token::CloseParen | Token::CloseSquare) {
            return None;
        }
        i = if inner[i].closer().is_some() { block_end(inner, i) + 1 } else { i + 1 };
    }
    match t.first()? {
        Token::OpenParen => {
            let v = match media_condition(inner, vp, true) {
                Some(v) if matches!(inner.first(), Some(Token::OpenParen | Token::Function(_))) || inner.first().is_some_and(|t| t.is_ident("not")) => v,
                _ => media_feature(inner, vp),
            };
            Some((v, after))
        }
        Token::Function(_) => Some((None, after)),
        _ => None,
    }
}

/// Evaluates `not X`, `X and Y`, `X or Y` with parenthesised groups. `leaf`
/// receives the contents of parentheses that are not themselves conditions.
fn condition(t: &[Token], leaf: &dyn Fn(&[Token]) -> Option<bool>) -> Option<bool> {
    let mut t = trim(t);
    if t.first()?.is_ident("not") {
        return condition(&t[1..], leaf).map(|b| !b);
    }
    let mut acc: Option<bool> = None;
    let mut op = "";
    loop {
        t = trim(t);
        let end = block_end(t, 0);
        let value = match t.first()? {
            Token::OpenParen => {
                let inner = trim(&t[1..end]);
                let nested = matches!(inner.first(), Some(Token::OpenParen))
                    || matches!(inner.first(), Some(Token::Function(f)) if matches!(&**f, "selector" | "font-tech" | "font-format" | "at-rule" | "named-feature"))
                    || inner.first().is_some_and(|t| t.is_ident("not"));
                if nested { condition(inner, leaf) } else { leaf(inner) }.unwrap_or(false)
            }
            Token::Function(f) if &**f == "selector" => {
                let around = selector::Around { parent: None, namespaces: &Default::default() };
                selector::text(trim(&t[1..end]), around).is_some_and(|(_, whole)| whole)
            },
            Token::Function(f) => feature_function(f, trim(&t[1..end])),
            _ => return None,
        };
        acc = Some(match (acc, op) {
            (None, _) => value,
            (Some(a), "and") => a && value,
            (Some(a), _) => a || value,
        });
        t = trim(t.get(end + 1..).unwrap_or(&[]));
        match t.first() {
            None => return acc,
            Some(w) if w.is_ident("and") => op = "and",
            Some(w) if w.is_ident("or") => op = "or",
            _ => return None,
        }
        t = &t[1..];
    }
}

/// The other functions in the conditions of `@supports`.
fn feature_function(name: &str, t: &[Token]) -> bool {
    match (&*name.to_ascii_lowercase(), t) {
        ("at-rule", [Token::AtKeyword(k)]) => matches!(
            &**k,
            "media" | "supports" | "layer" | "import" | "container" | "font-face" | "keyframes" | "namespace" | "page"
        ),
        ("font-format", [Token::Ident(f)]) => ["woff", "woff2", "truetype", "opentype"].iter().any(|k| f.eq_ignore_ascii_case(k)),
        ("named-feature", [Token::Ident(f)]) => ["anchor-position-follows-transforms", "single-axis-scroll-container"].iter().any(|k| f.eq_ignore_ascii_case(k)),
        ("font-tech", [Token::Ident(f)]) => ["features-opentype", "variations", "color-colrv0", "color-colrv1"].iter().any(|k| f.eq_ignore_ascii_case(k)),
        _ => false,
    }
}

pub fn supports(t: &[Token]) -> bool {
    condition(t, &|decl| {
        let Token::Ident(name) = decl.first()? else { return None };
        let rest = trim(&decl[1..]);
        (rest.first()? == &Token::Colon).then(|| {
            let mut value = trim(&rest[1..]);
            if let [v @ .., Token::Delim('!'), w] = value {
                if w.is_ident("important") {
                    value = trim(v);
                }
            }
            if &**name == "--" {
                return true;
            }
            !crate::substitute::has_loose(value) && crate::substitute::is_sound(value) && (crate::properties::supports(name, value) || crate::cssom::accepts(&name.to_ascii_lowercase(), value))
        })
    })
    .unwrap_or(false)
}

fn feature_value(name: &str, vp: &Viewport) -> Option<f32> {
    Some(match name {
        "width" => vp.width,
        "height" => vp.height,
        "aspect-ratio" => vp.width / vp.height,
        "device-width" => vp.device().0,
        "device-height" => vp.device().1,
        "device-aspect-ratio" => vp.device().0 / vp.device().1,
        "resolution" | "device-pixel-ratio" | "-webkit-device-pixel-ratio" => vp.scale,
        "color" => 8.0,
        "monochrome" | "grid" | "color-index" => 0.0,
        _ => return None,
    })
}

fn numeric(t: &[Token], vp: &Viewport) -> Option<f32> {
    let t = trim(t);
    // Relative units use the initial font size, not the page's.
    let mut c = Cursor::new(t, Units { viewport: *vp, ..Units::default() });
    let one = c.calc_value().filter(|_| c.done());
    match t {
        _ if one.is_some() => match one? {
            Calc::Num(n) | Calc::Resolution(n) => Some(n),
            Calc::Len(l) if !l.has_pct() => Some(l.resolve(0.0)),
            _ => None,
        },
        // A ratio such as `16 / 9`.
        t => {
            let i = t.iter().position(|t| *t == Token::Delim('/'))?;
            let below_zero = |t: &[Token]| matches!(trim(t), [Token::Number(n)] if *n < 0.0);
            if below_zero(&t[..i]) || below_zero(&t[i + 1..]) {
                return None;
            }
            Some(numeric(&t[..i], vp)? / numeric(&t[i + 1..], vp)?)
        }
    }
}

fn media_feature(t: &[Token], vp: &Viewport) -> Option<bool> {
    let t = trim(t);
    if let Some(i) = t.iter().position(|t| *t == Token::Colon) {
        let [Token::Ident(name)] = trim(&t[..i]) else { return None };
        let name = name.to_ascii_lowercase();
        let value = trim(&t[i + 1..]);
        let base = name.trim_start_matches("-webkit-").trim_start_matches("min-").trim_start_matches("max-");
        let odd = match base {
            "grid" => name != "grid" || !matches!(value, [Token::Number(n)] if *n == 0.0 || *n == 1.0),
            "color" | "monochrome" | "color-index" => value.contains(&Token::Delim('/')),
            "resolution" => matches!(value, [Token::Dimension(n, _)] if *n < 0.0),
            _ => false,
        };
        if odd {
            return None;
        }
        if let Some(f) = name.strip_prefix("min-").or_else(|| name.strip_prefix("-webkit-min-")) {
            return Some(feature_value(f, vp)? >= numeric(value, vp)?);
        }
        if let Some(f) = name.strip_prefix("max-").or_else(|| name.strip_prefix("-webkit-max-")) {
            return Some(feature_value(f, vp)? <= numeric(value, vp)?);
        }
        if let Some(have) = feature_value(&name, vp) {
            return Some(have == numeric(value, vp)?);
        }
        let [Token::Ident(v)] = value else { return None };
        return keyword_feature(&name, &v.to_ascii_lowercase(), vp);
    }
    if let [Token::Ident(name)] = t {
        let name = name.to_ascii_lowercase();
        if let Some(v) = feature_value(&name, vp) {
            return Some(v != 0.0);
        }
        let (have, _) = keywords_of(&name, vp)?;
        return Some(!matches!(have, "none" | "no-preference" | ""));
    }
    range_feature(t, vp)
}

/// What a feature with keywords is, and all that it could be.
fn keywords_of(name: &str, vp: &Viewport) -> Option<(&'static str, &'static [&'static str])> {
    Some(match name {
        "orientation" => (if vp.width > vp.height { "landscape" } else { "portrait" }, &["landscape", "portrait"]),
        "prefers-color-scheme" => (if vp.dark { "dark" } else { "light" }, &["light", "dark"]),
        "prefers-reduced-motion" | "prefers-reduced-transparency" | "prefers-reduced-data" => ("no-preference", &["no-preference", "reduce"]),
        "prefers-contrast" => ("no-preference", &["no-preference", "more", "less", "custom"]),
        "hover" | "any-hover" => ("hover", &["none", "hover"]),
        "pointer" | "any-pointer" => ("fine", &["none", "coarse", "fine"]),
        "display-mode" => (if vp.floats { "picture-in-picture" } else { "browser" }, &["browser", "fullscreen", "standalone", "minimal-ui", "picture-in-picture", "window-controls-overlay"]),
        // Something that only televisions have.
        "scan" => ("", &["interlace", "progressive"]),
        "update" => ("fast", &["none", "slow", "fast"]),
        "scripting" => (if vp.no_script { "none" } else { "enabled" }, &["none", "initial-only", "enabled"]),
        "forced-colors" => ("none", &["none", "active"]),
        "inverted-colors" => ("none", &["none", "inverted"]),
        "color-gamut" => ("srgb", &["srgb", "p3", "rec2020"]),
        "overflow-block" => ("scroll", &["none", "scroll", "paged"]),
        "overflow-inline" => ("scroll", &["none", "scroll"]),
        "dynamic-range" | "video-dynamic-range" => ("standard", &["standard", "high"]),
        _ => return None,
    })
}
fn keyword_feature(name: &str, v: &str, vp: &Viewport) -> Option<bool> {
    let (have, all) = keywords_of(name, vp)?;
    all.contains(&v).then_some(have == v)
}

/// Range syntax: `width >= 600px`, `400px <= width < 700px`.
fn range_feature(t: &[Token], vp: &Viewport) -> Option<bool> {
    range(t, &|p| match p {
        [Token::Ident(n)] => feature_value(&n.to_ascii_lowercase(), vp),
        p => numeric(p, vp),
    })
}

/// The same with any values.
pub(crate) fn range(t: &[Token], value: &dyn Fn(&[Token]) -> Option<f32>) -> Option<bool> {
    let mut parts: Vec<&[Token]> = Vec::new();
    let mut ops: Vec<(char, bool)> = Vec::new();
    let (mut start, mut i) = (0, 0);
    while i < t.len() {
        if let Token::Delim(c @ ('<' | '>' | '=')) = t[i] {
            parts.push(trim(&t[start..i]));
            let eq = c != '=' && t.get(i + 1) == Some(&Token::Delim('='));
            ops.push((c, eq));
            i += eq as usize;
            start = i + 1;
        }
        i += 1;
    }
    parts.push(trim(&t[start..]));
    let mixed = ops.len() == 2 && (ops[0].0 != ops[1].0 || ops[0].0 == '=');
    if ops.is_empty() || ops.len() > 2 || mixed {
        return None;
    }
    for (i, (c, eq)) in ops.iter().enumerate() {
        let (a, b) = (value(parts[i])?, value(parts[i + 1])?);
        let ok = match c {
            '<' => a < b || (*eq && a == b),
            '>' => a > b || (*eq && a == b),
            _ => a == b,
        };
        if !ok {
            return Some(false);
        }
    }
    Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::tokenize;

    #[test]
    fn queries() {
        let vp = Viewport { width: 800.0, height: 600.0, ..Default::default() };
        let m = |s: &str| matches(&tokenize(s), &vp);
        for q in [
            "", "all", "screen", "only screen and (min-width: 700px)", "(max-width: 50em)", "print, screen",
            "not print", "not all and (min-width: 900px)", "(400px <= width <= 800px)", "(width>=800px)",
            "(min-width: 1px) and (orientation: landscape)", "(min-width: 9999px) or (hover)",
            "not (prefers-color-scheme: dark)", "(aspect-ratio: 4/3)", "(min-aspect-ratio: 1 / 1)",
        ] {
            assert!(m(q), "{q:?} should match");
        }
        for q in ["print", "(min-width: 801px)", "not screen", "(prefers-color-scheme: dark)", "(bogus: 1)", "(width<800px)"] {
            assert!(!m(q), "{q:?} should not match");
        }
    }
}
