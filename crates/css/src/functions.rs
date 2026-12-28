//! Functions that a page makes itself: `@function` rules (CSS Functions and
//! Mixins 1). What calling them gives is worked out in `substitute.rs`.

use crate::cssom::token_text;
use crate::parser::{block_end, find_top_level, trim, Context};
use crate::substitute::{braced, is_pending, is_sound, pieces};
use crate::tokenizer::Token;
use rustium_dom::{Document, NodeId};
use rustium_dom::quick::HashMap;
use std::rc::Rc;

/// The type of values that take anything.
pub const ANYTHING: &str = "*";

#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    pub name: Rc<str>,
    /// Its type as a syntax string.
    pub kind: Rc<str>,
    pub default: Option<Rc<[Token]>>,
}

/// Declarations in a function, and the rules around them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Part {
    pub values: Vec<(Rc<str>, Rc<[Token]>)>,
    pub media: Vec<Rc<[Token]>>,
    pub containers: Vec<crate::container::Queries>,
}

/// An `@function` rule.
#[derive(Clone, Debug, PartialEq)]
pub struct FunctionRule {
    pub name: Rc<str>,
    pub parameters: Vec<Parameter>,
    pub returns: Rc<str>,
    pub media: Vec<Rc<[Token]>>,
    pub layer: Option<Rc<str>>,
    pub(crate) body: Vec<Part>,
}

/// Functions by name, for each tree of nodes: the document or a shadow tree.
pub(crate) type Functions = HashMap<Option<NodeId>, HashMap<Rc<str>, Rc<FunctionRule>>>;

/// Finds the function that a name means in a tree, or in one around it, and
/// the tree that it is from.
pub(crate) fn find(all: &Functions, name: &str, doc: Option<&Document>, tree: Option<NodeId>) -> Option<(Rc<FunctionRule>, Option<NodeId>)> {
    let mut at = tree;
    loop {
        if let Some(f) = all.get(&at).and_then(|l| l.get(name)) {
            return Some((f.clone(), at));
        }
        at = doc.and_then(|d| tree_around(d, d.shadow(at?)?.host)).filter(|_| at.is_some());
        if at.is_none() {
            return all.get(&None)?.get(name).map(|f| (f.clone(), None));
        }
    }
}
/// The shadow tree that a node is in.
pub(crate) fn tree_around(doc: &Document, n: NodeId) -> Option<NodeId> {
    Some(doc.root(n)).filter(|&r| doc.shadow(r).is_some())
}

fn custom_name(t: Option<&Token>) -> Option<Rc<str>> {
    match t {
        Some(Token::Ident(n)) if n.starts_with("--") && n.len() > 2 => Some(n.clone()),
        _ => None,
    }
}

/// Reads a type: `type(…)` or a single component.
fn kind(t: &[Token]) -> Option<Rc<str>> {
    let text = match t {
        [Token::Function(f), ..] if f.eq_ignore_ascii_case("type") => {
            let end = block_end(t, 0);
            (end + 1 == t.len()).then_some(())?;
            token_text(trim(&t[1..end]))
        }
        [Token::Ident(_)] | [Token::Ident(_), Token::Delim('+' | '#')]
        | [Token::Delim('<'), Token::Ident(_), Token::Delim('>')]
        | [Token::Delim('<'), Token::Ident(_), Token::Delim('>'), Token::Delim('+' | '#')] => token_text(t),
        _ => return None,
    };
    crate::register::is_syntax(&text).then(|| text.into())
}

pub(crate) fn is_value(t: &[Token]) -> bool {
    is_sound(t) && pieces(t, &Token::Semicolon).is_empty() && pieces(t, &Token::Delim('!')).is_empty()
        && !t.iter().any(|t| matches!(t, Token::BadString | Token::BadUrl))
        && pieces(t, &Token::CloseParen).is_empty() && pieces(t, &Token::CloseSquare).is_empty() && pieces(t, &Token::CloseCurly).is_empty()
}

fn parameter(t: &[Token]) -> Option<Parameter> {
    let t = trim(t);
    let name = custom_name(t.first())?;
    let rest = &t[1..];
    let colon = find_top_level(rest, 0, |t| *t == Token::Colon);
    let of = trim(&rest[..colon]);
    let kind = if of.is_empty() { ANYTHING.into() } else { kind(of)? };
    let default = match rest.get(colon) {
        None => None,
        Some(_) => {
            let v = braced(trim(&rest[colon + 1..]));
            let fits = !v.is_empty() && is_value(v) && (is_pending(v) || crate::register::fits(&kind, v, Default::default()));
            Some(fits.then(|| v.into())?)
        }
    };
    Some(Parameter { name, kind, default })
}

/// The name, parameters and type of the result in what follows `@function`.
pub fn prelude(t: &[Token]) -> Option<(Rc<str>, Vec<Parameter>, Rc<str>)> {
    let t = trim(t);
    let Token::Function(name) = t.first()? else { return None };
    let end = block_end(t, 0);
    (name.starts_with("--") && name.len() > 2 && end < t.len()).then_some(())?;
    let args = &t[1..end];
    let mut parameters: Vec<Parameter> = Vec::new();
    if !trim(args).is_empty() {
        for p in crate::selector::split_commas(args) {
            let p = parameter(p)?;
            parameters.iter().all(|q| q.name != p.name).then_some(())?;
            parameters.push(p);
        }
    }
    let returns = match trim(&t[end + 1..]) {
        [] => ANYTHING.into(),
        [k, rest @ ..] if k.is_ident("returns") => kind(trim(rest))?,
        _ => return None,
    };
    Some((name.clone(), parameters, returns))
}

impl FunctionRule {
    pub(crate) fn new(t: &[Token], body: &[Token], ctx: &Context) -> Option<FunctionRule> {
        let (name, parameters, returns) = prelude(t)?;
        let mut parts = Vec::new();
        read(body, &Part { values: Vec::new(), media: Vec::new(), containers: Vec::new() }, &mut parts);
        Some(FunctionRule { name, parameters, returns, media: ctx.media.clone(), layer: ctx.layer.clone(), body: parts })
    }
}

fn read(t: &[Token], within: &Part, out: &mut Vec<Part>) {
    let mut now = within.clone();
    let mut i = 0;
    while i < t.len() {
        match &t[i] {
            Token::Whitespace | Token::Semicolon => i += 1,
            Token::AtKeyword(name) => {
                let stop = find_top_level(t, i + 1, |t| matches!(t, Token::OpenCurly | Token::Semicolon));
                if t.get(stop) != Some(&Token::OpenCurly) {
                    i = stop + 1;
                    continue;
                }
                let (end, prelude) = (block_end(t, stop), trim(&t[i + 1..stop]));
                out.push(std::mem::replace(&mut now, within.clone()));
                let mut inner = within.clone();
                let holds = match &*name.to_ascii_lowercase() {
                    "media" => {
                        inner.media.push(prelude.into());
                        true
                    }
                    "container" => crate::container::parse(prelude).map(|q| inner.containers.push(q)).is_some(),
                    "supports" => crate::media::supports(prelude),
                    _ => false,
                };
                if holds {
                    read(&t[stop + 1..end.min(t.len())], &inner, out);
                }
                i = end + 1;
            }
            Token::Ident(name) => {
                let mut stop = find_top_level(t, i, |t| *t == Token::Semicolon);
                let rest = trim(&t[i + 1..stop]);
                let known = name.starts_with("--") || name.eq_ignore_ascii_case("result");
                if rest.first() == Some(&Token::Colon) && known {
                    let value = trim(&rest[1..]);
                    if is_value(value) {
                        let name = if name.starts_with("--") { name.clone() } else { "result".into() };
                        now.values.push((name, value.into()));
                    }
                } else {
                    let open = find_top_level(t, i, |t| matches!(t, Token::OpenCurly | Token::Semicolon));
                    if t.get(open) == Some(&Token::OpenCurly) {
                        stop = block_end(t, open);
                    }
                }
                i = stop + 1;
            }
            _ => {
                let open = find_top_level(t, i, |t| matches!(t, Token::OpenCurly | Token::Semicolon));
                i = if t.get(open) == Some(&Token::OpenCurly) { block_end(t, open) + 1 } else { open + 1 };
            }
        }
    }
    out.push(now);
}
