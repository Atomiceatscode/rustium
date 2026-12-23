//! Media query and `@supports` evaluation.

use crate::parser::{block_end, trim};
use crate::selector;
use crate::tokenizer::Token;

/// The environment media queries are evaluated against.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    pub dark: bool,
    /// The sizes that `cqw` and `cqh` refer to instead.
    pub container: (Option<f32>, Option<f32>),
}

impl Default for Viewport {
    fn default() -> Self {
        Self { width: 1280.0, height: 720.0, scale: 1.0, dark: false, container: (None, None) }
    }
}

/// Evaluates a media query list. An empty list matches everything.
pub fn matches(query: &[Token], vp: &Viewport) -> bool {
    let q = trim(query);
    q.is_empty() || selector::split_commas(q).into_iter().any(|q| media_query(trim(q), vp).unwrap_or(false))
}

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
        return condition(q, &|b| media_feature(b, vp));
    }
    let Token::Ident(kind) = words.get(i)? else { return None };
    let kind_ok = kind.eq_ignore_ascii_case("all") || kind.eq_ignore_ascii_case("screen");
    // Everything after `<type> and` is an ordinary condition.
    let rest = match q.iter().position(|t| t.is_ident("and")) {
        Some(p) => condition(&q[p + 1..], &|b| media_feature(b, vp))?,
        None => true,
    };
    Some((kind_ok && rest) != negate)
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
        ("font-tech", [Token::Ident(f)]) => ["features-opentype", "variations", "color-colrv0", "color-colrv1"].iter().any(|k| f.eq_ignore_ascii_case(k)),
        _ => false,
    }
}

/// Whether a property that is only stored has an effect too.
fn is_done(name: &str, value: &[Token]) -> bool {
    const MISSING: [&str; 16] = [
        "anchor-", "position-", "view-", "scroll-timeline", "animation-timeline", "animation-range", "timeline-", "offset",
        "initial-letter", "corner-", "interpolate-size", "column", "reading-", "field-sizing", "text-box", "ruby-",
    ];
    let name = name.to_ascii_lowercase();
    let vertical = name == "writing-mode" && !value.iter().any(|t| t.is_ident("horizontal-tb"));
    let scroll = value.iter().any(|t| t.is_ident("scroll-state"));
    !vertical && !scroll && !MISSING.iter().any(|m| name.starts_with(m))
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
            crate::properties::supports(name, value) || is_done(name, value) && crate::cssom::accepts(&name.to_ascii_lowercase(), value)
        })
    })
    .unwrap_or(false)
}

fn feature_value(name: &str, vp: &Viewport) -> Option<f32> {
    Some(match name {
        "width" | "device-width" => vp.width,
        "height" | "device-height" => vp.height,
        "aspect-ratio" | "device-aspect-ratio" => vp.width / vp.height,
        "resolution" | "device-pixel-ratio" | "-webkit-device-pixel-ratio" => vp.scale,
        "color" => 8.0,
        "monochrome" | "grid" | "color-index" => 0.0,
        _ => return None,
    })
}

fn numeric(t: &[Token], vp: &Viewport) -> Option<f32> {
    match trim(t) {
        [Token::Number(n)] => Some(*n),
        [Token::Dimension(n, u)] => Some(match &**u {
            "px" | "dppx" | "x" => *n,
            // Relative units use the initial font size, not the page's.
            "em" | "rem" => n * 16.0,
            "ex" | "ch" => n * 8.0,
            "vw" | "vi" | "svw" | "lvw" | "dvw" | "cqw" | "cqi" => n * vp.width / 100.0,
            "vh" | "vb" | "svh" | "lvh" | "dvh" | "cqh" | "cqb" => n * vp.height / 100.0,
            "vmin" | "cqmin" => n * vp.width.min(vp.height) / 100.0,
            "vmax" | "cqmax" => n * vp.width.max(vp.height) / 100.0,
            "dpi" => n / 96.0,
            "dpcm" => n * 2.54 / 96.0,
            "pt" => n * 4.0 / 3.0,
            "in" => n * 96.0,
            "cm" => n * 96.0 / 2.54,
            "mm" => n * 96.0 / 25.4,
            _ => return None,
        }),
        // A ratio such as `16 / 9`.
        t => {
            let i = t.iter().position(|t| *t == Token::Delim('/'))?;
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
        return Some(matches!(name.as_str(), "hover" | "any-hover" | "pointer" | "any-pointer" | "scripting"));
    }
    range_feature(t, vp)
}

fn keyword_feature(name: &str, v: &str, vp: &Viewport) -> Option<bool> {
    Some(match name {
        "orientation" => v == if vp.width > vp.height { "landscape" } else { "portrait" },
        "prefers-color-scheme" => v == if vp.dark { "dark" } else { "light" },
        "prefers-reduced-motion" | "prefers-reduced-transparency" | "prefers-contrast" | "prefers-reduced-data" => {
            v == "no-preference"
        }
        "hover" | "any-hover" => v == "hover",
        "pointer" | "any-pointer" => v == "fine",
        "display-mode" => v == "browser",
        "update" => v == "fast",
        "scripting" | "forced-colors" | "inverted-colors" => v == "none",
        "color-gamut" => v == "srgb",
        "overflow-block" | "overflow-inline" => v == "scroll",
        _ => return None,
    })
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
