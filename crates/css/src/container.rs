//! Container queries (CSS Conditional Rules 5 §4 and §5).

use crate::cssom::token_text;
use crate::media;
use crate::parser::{block_end, trim};
use crate::cascade::substitute;
use crate::properties::{units_for, ApplyContext};
use crate::style::{ComputedStyle, Display};
use crate::tokenizer::Token;
use crate::values::Cursor;
use rustium_dom::{Document, NodeId};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// What an `@container` rule asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub name: Option<Rc<str>>,
    /// Empty if the container only has to exist.
    pub condition: Rc<[Token]>,
}

/// The queries of one rule, of which any may match.
pub type Queries = Rc<[Query]>;

const RESERVED: [&str; 5] = ["none", "and", "or", "not", "default"];

/// Whether an identifier can name a container.
pub(crate) fn is_name(s: &str) -> bool {
    let wide = ["initial", "inherit", "unset", "revert", "revert-layer", "revert-rule"];
    !RESERVED.iter().chain(&wide).any(|r| s.eq_ignore_ascii_case(r))
}

/// Parses what comes between `@container` and the block.
pub fn parse(t: &[Token]) -> Option<Queries> {
    let one = |t: &[Token]| {
        let t = trim(t);
        let (name, rest) = match t.first()? {
            Token::Ident(n) if is_name(n) => (Some(n.clone()), trim(&t[1..])),
            _ => (None, t),
        };
        // The form has to be right, whatever the features are.
        if !rest.is_empty() {
            check(rest, &|_, _| Some(None))?;
        }
        Some(Query { name, condition: rest.into() })
    };
    crate::selector::split_commas(t).into_iter().map(one).collect()
}

/// The axes that a container can be asked about.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Axes {
    pub width: bool,
    pub height: bool,
}

/// What happens to a box that is laid out as if it had no contents, or that
/// keeps to itself in other ways (CSS Containment 2 §3).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Containment {
    pub width: bool,
    pub height: bool,
    /// It has no baseline that others see.
    pub layout: bool,
    /// Its contents have their own formatting context.
    pub root: bool,
}

impl ComputedStyle {
    /// Whether the text runs from top to bottom.
    fn is_vertical(&self) -> bool {
        self.raw("writing-mode").is_some_and(|v| v.iter().any(|t| !t.is_ident("horizontal-tb")))
    }

    /// The axes along which this is a container for queries of sizes.
    pub fn container_axes(&self) -> Axes {
        let Some(v) = self.raw("container-type") else { return Axes::default() };
        if self.display.is_table() || self.display.is_table_part() || self.display == Display::Inline {
            return Axes::default();
        }
        if v.iter().any(|t| t.is_ident("size")) {
            return Axes { width: true, height: true };
        }
        let inline = v.iter().any(|t| t.is_ident("inline-size"));
        let vertical = self.is_vertical();
        Axes { width: inline && !vertical, height: inline && vertical }
    }

    pub fn containment(&self) -> Containment {
        if self.raw.is_empty() {
            return Containment::default();
        }
        let axes = self.container_axes();
        let sized = axes != Axes::default();
        let mut c = Containment { width: axes.width, height: axes.height, layout: false, root: sized };
        for t in self.raw("contain").into_iter().flat_map(|v| v.iter()) {
            let Token::Ident(k) = t else { continue };
            match &*k.to_ascii_lowercase() {
                "size" => (c.width, c.height) = (true, true),
                "inline-size" if self.is_vertical() => c.height = true,
                "inline-size" => c.width = true,
                "strict" => c = Containment { width: true, height: true, layout: true, root: true },
                "layout" | "content" => (c.layout, c.root) = (true, true),
                "paint" => c.root = true,
                _ => {}
            }
        }
        // Tables always have the size of their contents.
        if self.display.is_table() || self.display.is_table_part() {
            (c.width, c.height) = (false, false);
        }
        c
    }

    /// The size that stands in for that of the contents.
    pub fn contained_size(&self, width: bool) -> f32 {
        let names = if width {
            ["contain-intrinsic-width", "contain-intrinsic-inline-size"]
        } else {
            ["contain-intrinsic-height", "contain-intrinsic-block-size"]
        };
        let v = names.iter().find_map(|n| self.raw(n));
        let px = |t: &Token| if let Token::Dimension(v, _) = t { Some(*v) } else { None };
        v.and_then(|v| v.iter().find_map(px)).unwrap_or(0.0)
    }

    fn is_named(&self, name: &str) -> bool {
        self.raw("container-name").is_some_and(|v| v.iter().any(|t| matches!(t, Token::Ident(n) if **n == *name)))
    }
}

/// What styles need to know about the elements around them.
#[derive(Default)]
pub struct Containers {
    /// The content boxes of the containers, from the last layout.
    pub sizes: HashMap<NodeId, (f32, f32)>,
    /// Styles of elements that queries can be about.
    pub(crate) styles: RefCell<HashMap<NodeId, Rc<ComputedStyle>>>,
    /// Whether some style depends on the size of a container.
    pub(crate) sized: Cell<bool>,
    /// Whether some rule asks for the style of a container.
    pub(crate) styled: bool,
}

/// What a query needs to be evaluated.
pub(crate) struct Around<'a> {
    pub doc: &'a Document,
    pub all: &'a Containers,
    pub cx: ApplyContext<'a>,
}

impl Containers {
    /// Whether styles have to follow the layout.
    pub fn follow_layout(&self) -> bool {
        self.sized.get() && self.styles.borrow().values().any(|s| s.container_axes() != Axes::default())
    }
    pub fn is_container(&self, n: NodeId) -> bool {
        self.styles.borrow().get(&n).is_some_and(|s| s.container_axes() != Axes::default())
    }

    pub(crate) fn record(&self, n: NodeId, s: &Rc<ComputedStyle>) {
        if self.styled || !s.raw.is_empty() && (s.raw("container-type").is_some() || s.raw("container-name").is_some()) {
            self.styles.borrow_mut().insert(n, s.clone());
        } else if !self.styles.borrow().is_empty() {
            self.styles.borrow_mut().remove(&n);
        }
    }

    /// What `cqw` and `cqh` refer to for an element.
    pub(crate) fn unit_sizes(&self, doc: &Document, n: NodeId, own: bool) -> (Option<f32>, Option<f32>) {
        let mut out = (None, None);
        let styles = self.styles.borrow();
        if styles.is_empty() {
            return out;
        }
        let mut at = if own { Some(n) } else { doc.flat_parent(n) };
        while let Some(p) = at {
            if let (Some(s), Some(size)) = (styles.get(&p), self.sizes.get(&p)) {
                let axes = s.container_axes();
                if axes.width && out.0.is_none() {
                    out.0 = Some(size.0);
                }
                if axes.height && out.1.is_none() {
                    out.1 = Some(size.1);
                }
                if out.0.is_some() && out.1.is_some() {
                    break;
                }
            }
            at = doc.flat_parent(p);
        }
        out
    }
}

impl Around<'_> {
    /// Whether one of the queries matches for an element. `own` includes the
    /// element itself, for its pseudo-elements.
    pub fn matches(&self, queries: &Queries, n: NodeId, own: bool) -> bool {
        queries.iter().any(|q| self.query(q, n, own) == Some(true))
    }

    fn query(&self, q: &Query, n: NodeId, own: bool) -> Option<bool> {
        let needed = needs(&q.condition)?;
        let styles = self.all.styles.borrow();
        let mut at = if own { Some(n) } else { self.doc.flat_parent(n) };
        while let Some(p) = at {
            if let Some(s) = styles.get(&p) {
                let axes = s.container_axes();
                let fits = (axes.width || !needed.width) && (axes.height || !needed.height);
                if fits && q.name.as_ref().is_none_or(|name| s.is_named(name)) {
                    return self.condition(&q.condition, p, s);
                }
            }
            at = self.doc.flat_parent(p);
        }
        None
    }

    fn condition(&self, t: &[Token], p: NodeId, s: &ComputedStyle) -> Option<bool> {
        if t.is_empty() {
            return Some(true);
        }
        let size = self.all.sizes.get(&p).copied();
        // Relative units are about what is around the container.
        let viewport = media::Viewport { container: self.all.unit_sizes(self.doc, p, false), ..self.cx.viewport };
        let this = Around { doc: self.doc, all: self.all, cx: ApplyContext { viewport, ..self.cx } };
        check(t, &|kind, t| {
            Some(match kind {
                Kind::Size => this.size(t, s, size),
                Kind::Style => this.style(t, s),
                Kind::Other => None,
            })
        })?
    }

    fn length(&self, t: &[Token], s: &ComputedStyle) -> Option<f32> {
        let (value, vars) = (t, &s.text.vars);
        let value = substitute(value, &mut |n| vars.get(n).map(|v| v.to_vec()))?;
        let value = trim(&value);
        let mut c = Cursor::new(value, units_for(s, "width", value, &self.cx));
        if let Some(l) = c.lp().filter(|l| c.done() && !l.has_pct()) {
            return Some(l.resolve(0.0));
        }
        let mut c = Cursor::new(value, units_for(s, "width", value, &self.cx));
        if let Some(v) = c.number() {
            if c.done() {
                return Some(v);
            }
            // A ratio such as `16 / 9`.
            if c.eat(&Token::Delim('/')) {
                return c.number().filter(|_| c.done()).map(|d| v / d);
            }
        }
        None
    }

    /// A value with the unit of its type.
    fn typed(&self, t: &[Token], s: &ComputedStyle) -> Option<(&'static str, f32)> {
        let vars = &s.text.vars;
        let value = substitute(t, &mut |n| vars.get(n).map(|v| v.to_vec()))?;
        if let [Token::Dimension(v, u)] = trim(&value) {
            let unit = match &*u.to_ascii_lowercase() {
                "deg" => ("deg", 1.0),
                "grad" => ("deg", 0.9),
                "rad" => ("deg", 1f32.to_degrees()),
                "turn" => ("deg", 360.0),
                "s" => ("s", 1.0),
                "ms" => ("s", 0.001),
                "dppx" | "x" => ("dppx", 1.0),
                "dpi" => ("dppx", 1.0 / 96.0),
                "dpcm" => ("dppx", 2.54 / 96.0),
                _ => ("px", 0.0),
            };
            if unit.1 != 0.0 {
                return Some((unit.0, v * unit.1));
            }
        }
        let value = trim(&value);
        if let [Token::Percentage(v)] = value {
            return Some(("%", *v));
        }
        let mut c = Cursor::new(value, units_for(s, "width", value, &self.cx));
        if let Some(v) = c.number().filter(|_| c.done()) {
            return Some(("", v));
        }
        self.length(value, s).map(|v| ("px", v))
    }

    fn size(&self, t: &[Token], s: &ComputedStyle, size: Option<(f32, f32)>) -> Option<bool> {
        let (w, h) = size?;
        let vertical = s.is_vertical();
        let feature = |name: &str| {
            Some(match name {
                "width" => w,
                "height" => h,
                "inline-size" => if vertical { h } else { w },
                "block-size" => if vertical { w } else { h },
                "aspect-ratio" => w / h,
                _ => return None,
            })
        };
        if let Some(i) = t.iter().position(|t| *t == Token::Colon) {
            let [Token::Ident(name)] = trim(&t[..i]) else { return None };
            let name = name.to_ascii_lowercase();
            let value = trim(&t[i + 1..]);
            if name == "orientation" {
                let [Token::Ident(v)] = value else { return None };
                return match &*v.to_ascii_lowercase() {
                    "landscape" => Some(w > h),
                    "portrait" => Some(h >= w),
                    _ => None,
                };
            }
            if let Some(f) = name.strip_prefix("min-") {
                return Some(feature(f)? >= self.length(value, s)?);
            }
            if let Some(f) = name.strip_prefix("max-") {
                return Some(feature(f)? <= self.length(value, s)?);
            }
            return Some(feature(&name)? == self.length(value, s)?);
        }
        if let [Token::Ident(name)] = t {
            let name = name.to_ascii_lowercase();
            return if name == "orientation" { Some(true) } else { feature(&name).map(|v| v != 0.0) };
        }
        media::range(t, &|p| match p {
            [Token::Ident(n)] => feature(&n.to_ascii_lowercase()),
            p => self.length(p, s),
        })
    }

    fn style(&self, t: &[Token], s: &ComputedStyle) -> Option<bool> {
        if t.contains(&Token::Semicolon) {
            return None;
        }
        let vars = &s.text.vars;
        let of = |t: &[Token]| match trim(t) {
            [Token::Ident(n)] if n.starts_with("--") => Some(n.clone()),
            _ => None,
        };
        if let Some(i) = t.iter().position(|t| *t == Token::Colon) {
            let have = vars.get(&*of(&t[..i])?);
            let mut value = trim(&t[i + 1..]);
            if let [rest @ .., Token::Delim('!'), Token::Ident(_)] = value {
                value = trim(rest);
            }
            if let [Token::Ident(k)] = value {
                if k.eq_ignore_ascii_case("initial") {
                    return Some(have.is_none());
                }
            }
            let value = substitute(value, &mut |n| vars.get(n).map(|v| v.to_vec()));
            return Some(match (have, value) {
                (Some(a), Some(b)) => token_text(trim(a)) == token_text(trim(&b)),
                (None, None) => true,
                _ => false,
            });
        }
        if let Some(name) = of(t) {
            return Some(vars.get(&*name).is_some());
        }
        if t.contains(&Token::Delim('!')) || t.first().is_some_and(|t| matches!(t, Token::Delim(_))) {
            return None;
        }
        // Whether the form is right does not depend on the values.
        media::range(t, &|_| Some(0.0))?;
        // Only values of the same type can be compared.
        let kinds = RefCell::new(Vec::new());
        let value = |p: &[Token]| {
            let (kind, v) = match of(p) {
                Some(n) => self.typed(vars.get(&*n)?, s)?,
                None => self.typed(p, s)?,
            };
            kinds.borrow_mut().push(kind);
            Some(v)
        };
        let holds = media::range(t, &value).unwrap_or(false);
        let kinds = kinds.into_inner();
        Some(holds && kinds.iter().all(|k| *k == kinds[0]))
    }
}

/// What the axes are that a condition needs, or nothing if it has parts that
/// are not known and so never holds.
fn needs(t: &[Token]) -> Option<Axes> {
    let axes = Cell::new(Axes::default());
    let known = Cell::new(true);
    if !t.is_empty() {
        check(t, &|kind, t| {
            match kind {
                Kind::Size => {
                    let mut found = false;
                    for t in t {
                        let Token::Ident(k) = t else { continue };
                        let k = k.to_ascii_lowercase();
                        let mut a = axes.get();
                        match k.trim_start_matches("min-").trim_start_matches("max-") {
                            // In vertical text these are the other way round.
                            "width" | "inline-size" => a.width = true,
                            "height" | "block-size" => a.height = true,
                            "aspect-ratio" | "orientation" => (a.width, a.height) = (true, true),
                            _ => continue,
                        }
                        found = true;
                        axes.set(a);
                    }
                    if !found {
                        known.set(false);
                    }
                }
                Kind::Style => {
                    let named = matches!(t.first(), Some(Token::Ident(k)) if k.starts_with("--"));
                    if !named && !t.iter().any(|t| matches!(t, Token::Delim('<' | '>' | '='))) {
                        known.set(false);
                    }
                }
                Kind::Other => known.set(false),
            }
            Some(None)
        })?;
    }
    // Conditions with unknown parts can still hold through the others, but
    // no container is right for them.
    known.get().then_some(axes.get())
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Size,
    Style,
    Other,
}

/// Evaluates a condition where parts can be unknown. Returns nothing if the
/// form is wrong. `leaf` says the same about what is in parentheses.
fn check(t: &[Token], leaf: &dyn Fn(Kind, &[Token]) -> Option<Option<bool>>) -> Option<Option<bool>> {
    group(t, Kind::Size, leaf)
}

fn group(t: &[Token], kind: Kind, leaf: &dyn Fn(Kind, &[Token]) -> Option<Option<bool>>) -> Option<Option<bool>> {
    let mut t = trim(t);
    if t.first()?.is_ident("not") {
        let (v, rest) = part(trim(&t[1..]), kind, leaf)?;
        return rest.is_empty().then_some(v.map(|v| !v));
    }
    let (mut acc, mut rest) = part(t, kind, leaf)?;
    let mut op = "";
    loop {
        t = trim(rest);
        let Some(word) = t.first() else { return Some(acc) };
        let this = if word.is_ident("and") { "and" } else if word.is_ident("or") { "or" } else { return None };
        if !op.is_empty() && op != this || t.get(1) != Some(&Token::Whitespace) {
            return None;
        }
        op = this;
        let v;
        (v, rest) = part(trim(&t[1..]), kind, leaf)?;
        let stop = op == "or";
        acc = match (acc, v) {
            (Some(a), _) if a == stop => Some(stop),
            (_, Some(b)) if b == stop => Some(stop),
            (Some(_), Some(_)) => Some(!stop),
            _ => None,
        };
    }
}

/// One pair of parentheses, and what follows it.
fn part<'a>(
    t: &'a [Token],
    kind: Kind,
    leaf: &dyn Fn(Kind, &[Token]) -> Option<Option<bool>>,
) -> Option<(Option<bool>, &'a [Token])> {
    let kind = match t.first()? {
        Token::OpenParen => kind,
        Token::Function(f) if f.eq_ignore_ascii_case("style") && kind == Kind::Size => Kind::Style,
        Token::Function(_) => Kind::Other,
        _ => return None,
    };
    let end = block_end(t, 0);
    let inner = trim(t.get(1..end)?);
    let rest = t.get(end + 1..).unwrap_or(&[]);
    if inner.is_empty() {
        return None;
    }
    let nested = kind != Kind::Other
        && match inner.first() {
            Some(Token::OpenParen) => true,
            Some(Token::Function(f)) => kind == Kind::Size && f.eq_ignore_ascii_case("style"),
            Some(t) => t.is_ident("not"),
            None => false,
        };
    // What cannot be read stands for something newer.
    let v = if nested { group(inner, kind, leaf).unwrap_or(None) } else { leaf(kind, inner)? };
    Some((v, rest))
}


/// The names and conditions of an `@container` rule as text.
pub fn describe(prelude: &str) -> Option<Vec<(String, String)>> {
    let q = parse(&crate::tokenizer::tokenize(prelude))?;
    Some(q.iter().map(|q| (q.name.as_deref().map_or(String::new(), crate::cssom::escape), text(&q.condition))).collect())
}

fn text(t: &[Token]) -> String {
    let mut out = String::new();
    // Names keep their case where authors choose them.
    let mut value = None;
    let mut depth = 0;
    let mut i = 0;
    while i < t.len() {
        let gap = |out: &mut String| {
            if !out.ends_with([' ', '(']) {
                out.push(' ');
            }
        };
        match &t[i] {
            Token::Whitespace => gap(&mut out),
            Token::OpenParen | Token::Function(_) => {
                if let Token::Function(f) = &t[i] {
                    out += &f.to_ascii_lowercase();
                }
                out.push('(');
                depth += 1;
            }
            Token::CloseParen => {
                out.truncate(out.trim_end().len());
                out.push(')');
                depth -= 1;
                if value.is_some_and(|d| depth < d) {
                    value = None;
                }
            }
            Token::Colon => {
                out.truncate(out.trim_end().len());
                out += ": ";
                value = value.or(Some(depth));
            }
            Token::Delim(c @ ('<' | '>' | '=')) => {
                gap(&mut out);
                out.push(*c);
                if *c != '=' && t.get(i + 1) == Some(&Token::Delim('=')) {
                    out.push('=');
                    i += 1;
                }
                out.push(' ');
            }
            Token::Ident(k) if value.is_none() && !k.starts_with("--") => out += &k.to_ascii_lowercase(),
            other => out += &token_text(std::slice::from_ref(other)),
        }
        i += 1;
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::tokenize;

    fn known(s: &str, size: bool) -> Option<Option<bool>> {
        check(&tokenize(s), &|k, t| Some(if k == Kind::Size { Some(t.first() == Some(&Token::Ident("yes".into())) && size) } else { None }))
    }

    #[test]
    fn conditions() {
        assert_eq!(known("(yes)", true), Some(Some(true)));
        assert_eq!(known("not (yes)", true), Some(Some(false)));
        assert_eq!(known("(yes) and (no)", true), Some(Some(false)));
        assert_eq!(known("(no) or ((yes) and (not (no)))", true), Some(Some(true)));
        assert_eq!(known("(yes) or foo(x)", true), Some(Some(true)));
        assert_eq!(known("(yes) and foo(x)", true), Some(None));
        for bad in ["yes", "(yes) and (no) or (yes)", "not", "(yes) (no)", "()"] {
            assert_eq!(known(bad, true), None, "{bad}");
        }
    }

    #[test]
    fn preludes() {
        let q = parse(&tokenize("card (width > 40em)")).unwrap();
        assert_eq!(q[0].name.as_deref(), Some("card"));
        assert_eq!(needs(&q[0].condition), Some(Axes { width: true, height: false }));
        assert_eq!(parse(&tokenize("card")).unwrap()[0].condition.len(), 0);
        assert_eq!(parse(&tokenize("a, (height)")).unwrap().len(), 2);
        assert!(parse(&tokenize("none (width)")).is_none());
        assert!(parse(&tokenize("")).is_none());
        let text = |s| describe(s).unwrap().remove(0);
        assert_eq!(text("A  NOT (Width>=10px )"), ("A".into(), "not (width >= 10px)".into()));
        assert_eq!(text("STYLE(--Foo:Bar)"), ("".into(), "style(--Foo: Bar)".into()));
    }
}
