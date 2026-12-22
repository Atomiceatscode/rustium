//! Stylesheet parsing (CSS Syntax §5, CSS Nesting, Cascade Layers, Conditional Rules).

use crate::media;
use crate::selector::{self, Selector};
use crate::tokenizer::{tokenize, Token};
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    /// Lowercased, except for custom properties.
    pub name: Rc<str>,
    pub value: Rc<[Token]>,
    pub important: bool,
}

#[derive(Clone, Debug)]
pub struct StyleRule {
    pub selectors: Rc<[Selector]>,
    pub declarations: Rc<[Declaration]>,
    /// Every media query list that must match, outermost first.
    pub media: Vec<Rc<[Token]>>,
    /// Full dotted name of the cascade layer, if any.
    pub layer: Option<Rc<str>>,
}

#[derive(Clone, Debug)]
pub struct Import {
    pub url: Rc<str>,
    pub media: Rc<[Token]>,
}

#[derive(Clone, Debug, Default)]
pub struct Stylesheet {
    pub rules: Vec<StyleRule>,
    pub imports: Vec<Import>,
    /// Layer names in order of first appearance.
    pub layers: Vec<Rc<str>>,
}

#[derive(Clone, Default)]
struct Context {
    media: Vec<Rc<[Token]>>,
    layer: Option<Rc<str>>,
    parent: Option<Rc<[Selector]>>,
}

impl Stylesheet {
    pub fn parse(css: &str) -> Stylesheet {
        let tokens = tokenize(css);
        let mut sheet = Stylesheet::default();
        sheet.rule_list(&tokens, &Context::default());
        sheet
    }

    fn rule_list(&mut self, t: &[Token], ctx: &Context) {
        let mut i = 0;
        while i < t.len() {
            match &t[i] {
                Token::Whitespace | Token::Cdo | Token::Cdc | Token::Semicolon => i += 1,
                Token::AtKeyword(name) => i = self.at_rule(name, t, i + 1, ctx),
                _ => {
                    let open = find_top_level(t, i, |t| *t == Token::OpenCurly);
                    let end = block_end(t, open);
                    if open < t.len() {
                        self.style_rule(&t[i..open], &t[open + 1..end], ctx);
                    }
                    i = end + 1;
                }
            }
        }
    }

    /// Handles the at-rule whose prelude starts at `i`; returns the index after it.
    fn at_rule(&mut self, name: &str, t: &[Token], i: usize, ctx: &Context) -> usize {
        let stop = find_top_level(t, i, |t| matches!(t, Token::OpenCurly | Token::Semicolon));
        let prelude = trim(&t[i..stop]);
        let has_block = t.get(stop) == Some(&Token::OpenCurly);
        let end = if has_block { block_end(t, stop) } else { stop };
        let body = if has_block { &t[stop + 1..end] } else { &[][..] };
        match name {
            "media" if has_block => {
                let mut c = ctx.clone();
                c.media.push(prelude.into());
                self.nested_body(body, &c);
            }
            "supports" if has_block && media::supports(prelude) => self.nested_body(body, ctx),
            "layer" if has_block => {
                let mut c = ctx.clone();
                let name = match layer_names(prelude).into_iter().next() {
                    Some(n) => n,
                    None => format!("(anonymous {})", self.layers.len()),
                };
                c.layer = Some(self.declare_layer(ctx.layer.as_deref(), &name));
                self.nested_body(body, &c);
            }
            "layer" => {
                for n in layer_names(prelude) {
                    self.declare_layer(ctx.layer.as_deref(), &n);
                }
            }
            "import" if !has_block => {
                let url = match prelude {
                    [Token::Url(u) | Token::String(u), ..] => Some((u, 1)),
                    [Token::Function(f), Token::String(u), ..] if &**f == "url" => Some((u, 3)),
                    _ => None,
                };
                if let Some((url, n)) = url {
                    let media = trim(prelude.get(n..).unwrap_or(&[])).into();
                    self.imports.push(Import { url: url.clone(), media });
                }
            }
            // @scope is approximated by its unscoped contents; the rest
            // (@font-face, @keyframes, @container, ...) is not supported yet.
            _ => {}
        }
        end + 1
    }

    fn nested_body(&mut self, body: &[Token], ctx: &Context) {
        match &ctx.parent {
            Some(p) => self.style_block(body, p.clone(), ctx),
            None => self.rule_list(body, ctx),
        }
    }

    fn declare_layer(&mut self, parent: Option<&str>, name: &str) -> Rc<str> {
        let full: Rc<str> = match parent {
            Some(p) => format!("{p}.{name}").into(),
            None => name.into(),
        };
        if !self.layers.contains(&full) {
            self.layers.push(full.clone());
        }
        full
    }

    fn style_rule(&mut self, prelude: &[Token], body: &[Token], ctx: &Context) {
        let Some(sel) = selector::parse_list(trim(prelude), ctx.parent.as_ref()) else { return };
        self.style_block(body, sel.into(), ctx);
    }

    /// Parses a style block's contents: declarations mixed with nested rules.
    fn style_block(&mut self, t: &[Token], selectors: Rc<[Selector]>, ctx: &Context) {
        let mut inner = ctx.clone();
        inner.parent = Some(selectors.clone());
        let mut decls = Vec::new();
        let mut i = 0;
        while i < t.len() {
            if matches!(t[i], Token::Whitespace | Token::Semicolon) {
                i += 1;
                continue;
            }
            if let Token::AtKeyword(name) = &t[i] {
                self.flush(&mut decls, &selectors, ctx);
                i = self.at_rule(name, t, i + 1, &inner);
                continue;
            }
            let stop = find_top_level(t, i, |t| matches!(t, Token::OpenCurly | Token::Semicolon));
            let custom = matches!(&t[i], Token::Ident(n) if n.starts_with("--"));
            if t.get(stop) == Some(&Token::OpenCurly) && !custom {
                let end = block_end(t, stop);
                self.flush(&mut decls, &selectors, ctx);
                self.style_rule(&t[i..stop], &t[stop + 1..end], &inner);
                i = end + 1;
            } else {
                let stop = find_top_level(t, i, |t| *t == Token::Semicolon);
                decls.extend(declaration(&t[i..stop]));
                i = stop + 1;
            }
        }
        self.flush(&mut decls, &selectors, ctx);
    }

    fn flush(&mut self, decls: &mut Vec<Declaration>, selectors: &Rc<[Selector]>, ctx: &Context) {
        if !decls.is_empty() {
            self.rules.push(StyleRule {
                selectors: selectors.clone(),
                declarations: std::mem::take(decls).into(),
                media: ctx.media.clone(),
                layer: ctx.layer.clone(),
            });
        }
    }
}

/// Parses the contents of a `style` attribute.
pub fn parse_declarations(css: &str) -> Vec<Declaration> {
    let t = tokenize(css);
    let mut out = Vec::new();
    let mut i = 0;
    while i < t.len() {
        let stop = find_top_level(&t, i, |t| *t == Token::Semicolon);
        out.extend(declaration(&t[i..stop]));
        i = stop + 1;
    }
    out
}

fn declaration(t: &[Token]) -> Option<Declaration> {
    let t = trim(t);
    let Token::Ident(name) = t.first()? else { return None };
    let rest = trim(&t[1..]);
    if rest.first() != Some(&Token::Colon) {
        return None;
    }
    let mut value = trim(&rest[1..]);
    let mut important = false;
    if let Some((last, before)) = value.split_last() {
        if last.is_ident("important") {
            let before = trim(before);
            if before.last() == Some(&Token::Delim('!')) {
                important = true;
                value = trim(&before[..before.len() - 1]);
            }
        }
    }
    let custom = name.starts_with("--");
    if (value.is_empty() && !custom) || value.iter().any(|t| matches!(t, Token::BadString | Token::BadUrl)) {
        return None;
    }
    let name = if custom { name.clone() } else { name.to_ascii_lowercase().into() };
    Some(Declaration { name, value: value.into(), important })
}

fn layer_names(prelude: &[Token]) -> Vec<String> {
    selector::split_commas(prelude)
        .into_iter()
        .map(|p| {
            p.iter()
                .filter_map(|t| match t {
                    Token::Ident(i) => Some(i.to_string()),
                    Token::Delim('.') => Some(".".into()),
                    _ => None,
                })
                .collect::<String>()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn trim(mut t: &[Token]) -> &[Token] {
    while let [Token::Whitespace, rest @ ..] = t {
        t = rest;
    }
    while let [rest @ .., Token::Whitespace] = t {
        t = rest;
    }
    t
}

/// First index at or after `i` where `pred` holds outside any nested block.
fn find_top_level(t: &[Token], i: usize, pred: impl Fn(&Token) -> bool) -> usize {
    let mut j = i;
    while j < t.len() {
        if pred(&t[j]) {
            return j;
        }
        j = if t[j].closer().is_some() { block_end(t, j) + 1 } else { j + 1 };
    }
    t.len()
}

/// Index of the token that closes the block opened at `open` (or the end).
pub fn block_end(t: &[Token], open: usize) -> usize {
    let mut stack = Vec::new();
    for (i, tok) in t.iter().enumerate().skip(open) {
        if let Some(c) = tok.closer() {
            stack.push(c);
        } else if stack.last() == Some(tok) {
            stack.pop();
            if stack.is_empty() {
                return i;
            }
        }
    }
    t.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nesting_layers_and_media() {
        let s = Stylesheet::parse(
            "@layer base, theme; a{color:red; &:hover{color:blue} .b &{top:0} left:1px}
             @layer theme { @media (width > 1px) { p { x: y !important } } }
             @supports (display: flex) { q { a: b } } @supports (display: nonsense) { q { a: c } }",
        );
        assert_eq!(s.layers.iter().map(|l| &**l).collect::<Vec<_>>(), ["base", "theme"]);
        assert_eq!(s.rules.len(), 6);
        assert_eq!(s.rules[4].layer.as_deref(), Some("theme"));
        assert_eq!(s.rules[4].media.len(), 1);
        assert!(s.rules[4].declarations[0].important);
    }

    #[test]
    fn recovers_from_errors() {
        let s = Stylesheet::parse("a { color red; width: 1px } b:bogus {x:y} } c { d: e }");
        assert_eq!(s.rules[0].declarations.len(), 1);
        assert_eq!(&*s.rules[0].declarations[0].name, "width");
        assert_eq!(parse_declarations("a:b; ;c:url(x;y);--E: {f}").len(), 3);
    }
}
