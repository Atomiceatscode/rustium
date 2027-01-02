//! Functions that stand for other values until an element is styled:
//! `var()`, `env()`, `attr()`, `if()`, `inherit()` and `ident()` (CSS Values
//! and Units 5 §8, CSS Custom Properties, CSS Environment Variables).

use crate::cssom::token_text;
use crate::fast::Vars;
use crate::media::{self, Viewport};
use crate::parser::{block_end, trim};
use crate::register::{self, Registry};
use crate::tokenizer::{tokenize, Token};
use crate::values::{Cursor, Units};
use rustium_dom::{Document, NodeId};
use std::cell::RefCell;
use rustium_dom::quick::HashMap;
use std::rc::Rc;

/// What functions of the page are called in here.
const OWN: &str = "--";

const NAMES: [&str; 6] = ["var", "env", "attr", "if", "inherit", "ident"];

/// These words around tokens say that they came from an attribute. They are
/// only there while values are put together.
const OPEN: &str = "\u{1}(";
const CLOSE: &str = "\u{1})";

fn name_of(t: &Token) -> Option<&'static str> {
    match t {
        Token::Function(f) if f.starts_with("--") && f.len() > 2 => Some(OWN),
        Token::Function(f) if f.len() < 8 => NAMES.into_iter().find(|n| f.eq_ignore_ascii_case(n)),
        _ => None,
    }
}

/// Whether a value has functions that are to be replaced.
pub fn is_pending(value: &[Token]) -> bool {
    value.iter().any(|t| name_of(t).is_some())
}
/// Whether a value looks at attributes.
pub(crate) fn asks_attributes(value: &[Token]) -> bool {
    value.iter().any(|t| name_of(t) == Some("attr"))
}

/// Whether what is put into a value depends on more than custom properties.
pub(crate) fn asks_element(value: &[Token]) -> bool {
    value.iter().any(|t| !matches!(name_of(t), None | Some("var" | "env" | "inherit")))
}

/// The arguments before the first comma, and what comes after it.
fn split(args: &[Token]) -> (&[Token], Option<&[Token]>) {
    let mut i = 0;
    while i < args.len() {
        if args[i] == Token::Comma {
            return (trim(&args[..i]), Some(trim(&args[i + 1..])));
        }
        i = if args[i].closer().is_some() { block_end(args, i) + 1 } else { i + 1 };
    }
    (trim(args), None)
}
/// Pieces between semicolons outside of blocks.
pub(crate) fn pieces(t: &[Token], by: &Token) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < t.len() {
        if t[i] == *by {
            out.push(i);
        }
        i = if t[i].closer().is_some() { block_end(t, i) + 1 } else { i + 1 };
    }
    out
}

/// A fallback can be in braces if it has commas in it. They mean nothing
/// anywhere else.
fn fallback(t: &[Token]) -> Option<&[Token]> {
    if t.first() == Some(&Token::OpenCurly) {
        let end = block_end(t, 0);
        return (trim(&t[(end + 1).min(t.len())..]).is_empty()).then(|| trim(&t[1..end]));
    }
    pieces(t, &Token::OpenCurly).is_empty().then_some(t)
}

/// Whether braces are either around all of a value that is worked out later,
/// or not there.
pub(crate) fn braces_fit(value: &[Token]) -> bool {
    !is_pending(value) || pieces(value, &Token::OpenCurly).is_empty() || value.first() == Some(&Token::OpenCurly) && trim(&value[block_end(value, 0).min(value.len() - 1) + 1..]).is_empty()
}

/// The first argument can be in braces too.
pub(crate) fn braced(t: &[Token]) -> &[Token] {
    fallback(t).unwrap_or(t)
}

/// Whether all functions of these kinds have arguments that make sense.
pub(crate) fn has_loose(value: &[Token]) -> bool {
    value.iter().any(|t| matches!(t, Token::Semicolon | Token::Delim('!')))
        && [Token::Semicolon, Token::Delim('!')].iter().any(|b| !pieces(value, b).is_empty())
}

pub(crate) fn is_sound(value: &[Token]) -> bool {
    let custom = |t: &[Token]| match t {
        [Token::Ident(n)] => n.starts_with("--") && n.len() > 2,
        t => is_pending(t),
    };
    (0..value.len()).all(|i| {
        let Some(name) = name_of(&value[i]) else { return true };
        let args = &value[i + 1..block_end(value, i).max(i + 1).min(value.len())];
        let (first, rest) = split(args);
        // In custom properties too, braces go around all of a fallback.
        let loose = |r: &[Token]| [Token::Semicolon, Token::Delim('!')].iter().any(|b| !pieces(r, b).is_empty());
        let fine = rest.is_none_or(|r| !loose(r) && fallback(r).is_some() && !(r.first() == Some(&Token::OpenCurly) && r.len() < 2));
        match name {
            OWN => {
                let forbidden = |t: &[Token]| {
                    [Token::Semicolon, Token::Delim('!'), Token::CloseCurly, Token::CloseSquare].iter().any(|b| !pieces(t, b).is_empty())
                };
                trim(args).is_empty() || crate::selector::split_commas(args).into_iter().all(|a| {
                    let a = trim(a);
                    fallback(a).is_some_and(|a| !a.is_empty() && !forbidden(a) && !a.iter().any(|t| matches!(t, Token::BadUrl | Token::BadString)))
                })
            }
            "var" => fallback(first).is_some_and(|f| !f.is_empty()) && fine,
            "inherit" => custom(braced(first)) && fine,
            "env" => fine && (matches!(first.first(), Some(Token::Ident(_))) || is_pending(first)),
            "attr" => fine && !first.is_empty(),
            "ident" => !first.is_empty() && rest.is_none() && pieces(first, &Token::OpenCurly).is_empty(),
            _ => {
                let mut from = 0;
                let ends = pieces(args, &Token::Semicolon);
                let all = ends.iter().copied().chain([args.len()]).map(|e| {
                    let p = trim(&args[from.min(e)..e]);
                    from = e + 1;
                    p
                });
                let all: Vec<&[Token]> = all.collect();
                let last = all.len() - 1;
                all.iter().enumerate().all(|(i, p)| {
                    if p.is_empty() { i == last && i > 0 } else { pieces(p, &Token::Colon).first().is_some_and(|c| *c > 0) }
                })
            }
        }
    })
}

/// Whether a tainted token is used as an address or in one.
fn is_blocked(t: &[Token]) -> bool {
    let mut depth = 0;
    let mut inside: Vec<usize> = Vec::new();
    for (i, x) in t.iter().enumerate() {
        inside.retain(|&end| end > i);
        match x {
            Token::Ident(w) if &**w == OPEN => {
                depth += 1;
                if !inside.is_empty() {
                    return true;
                }
            }
            Token::Ident(w) if &**w == CLOSE => depth -= 1,
            Token::Url(_) if depth > 0 => return true,
            Token::Function(f) if matches!(&*f.to_ascii_lowercase(), "url" | "src" | "image" | "image-set" | "-webkit-image-set" | "cross-fade") => {
                if depth > 0 {
                    return true;
                }
                inside.push(block_end(t, i));
            }
            _ => {}
        }
    }
    false
}
fn is_mark(t: &Token) -> bool {
    matches!(t, Token::Ident(w) if &**w == OPEN || &**w == CLOSE)
}
fn strip(mut t: Vec<Token>) -> (Vec<Token>, bool) {
    let before = t.len();
    t.retain(|t| !is_mark(t));
    let marked = t.len() != before;
    let (from, len) = (t.iter().take_while(|t| **t == Token::Whitespace).count(), trim(&t).len());
    (if len == t.len() { t } else { t[from..from + len].to_vec() }, marked)
}
pub(crate) fn marked(v: Vec<Token>) -> Vec<Token> {
    let mut out = Vec::with_capacity(v.len() + 2);
    out.push(Token::Ident(OPEN.into()));
    out.extend(v);
    out.push(Token::Ident(CLOSE.into()));
    out
}

/// What the taint of a custom property is stored as.
pub(crate) fn taint_of(name: &str) -> String {
    format!("\u{1}{name}")
}

/// What is being worked out, to notice when something depends on itself.
#[derive(PartialEq)]
enum Active {
    Property(String),
    Attribute(String),
    Function(Rc<str>),
}

/// A value, and whether it has something from an attribute.
type Value = Option<(Vec<Token>, bool)>;

/// Where the values for one element come from.
pub(crate) struct Substitution<'a> {
    /// Declared custom properties that are not worked out yet.
    pub own: &'a HashMap<&'a str, &'a [Token]>,
    /// The values of the others.
    pub around: &'a Vars,
    pub parent: &'a Vars,
    pub registry: &'a Registry,
    pub units: &'a dyn Fn(&[Token]) -> Units,
    pub viewport: Viewport,
    pub element: Option<(&'a Document, NodeId)>,
    /// Whether conditions about containers are true.
    pub queries: Option<&'a dyn Fn(&crate::container::Queries) -> bool>,
    /// Where a function was called, for what is in it. `own` has its local
    /// variables, or the values its parameters have by themselves.
    outer: Option<&'a Substitution<'a>>,
    /// The types of parameters. Only the frame that has those has any.
    kinds: HashMap<&'a str, &'a str>,
    is_call: bool,
    /// The tree that the rule being worked out is from.
    tree: Option<Option<NodeId>>,
    active: RefCell<Vec<(Active, bool)>>,
    known: RefCell<HashMap<String, Value>>,
    /// How much was looked up. Circles could go on for long.
    steps: std::cell::Cell<u32>,
}

/// The custom properties in a circle with the property that has `value`.
/// Values of some type are computed, for which they need what `depends` says
/// of their units.
pub(crate) fn circle<'a>(
    value: &'a [Token],
    own: &HashMap<&'a str, &'a [Token]>,
    around: &Vars,
    registry: &Registry,
    depends: &dyn Fn(&str) -> bool,
) -> Vec<&'a str> {
    if registry.is_empty() {
        return Vec::new();
    }
    struct Walk<'a, 'b> {
        own: &'b HashMap<&'a str, &'a [Token]>,
        around: &'b Vars,
        registry: &'b Registry,
        depends: &'b dyn Fn(&str) -> bool,
        path: Vec<&'a str>,
        /// Whether the value has such a unit, and whether it is in the circle.
        seen: HashMap<&'a str, (bool, bool)>,
    }
    impl<'a> Walk<'a, '_> {
        fn tokens(&mut self, t: &'a [Token]) -> (bool, bool) {
            let mut r = (false, false);
            for t in t {
                match t {
                    Token::Dimension(_, u) => r.0 |= (self.depends)(&u.to_ascii_lowercase()),
                    Token::Ident(n) if n.starts_with("--") => {
                        let (unit, circular) = self.property(n);
                        r = (r.0 | unit, r.1 | circular);
                    }
                    _ => {}
                }
            }
            r
        }
        fn property(&mut self, name: &'a str) -> (bool, bool) {
            if let Some(r) = self.seen.get(name) {
                return *r;
            }
            let Some(t) = self.own.get(name).copied() else {
                let unit = |t: &Token| matches!(t, Token::Dimension(_, u) if (self.depends)(&u.to_ascii_lowercase()));
                return (self.around.get(name).is_some_and(|v| v.iter().any(unit)), false);
            };
            if self.path.contains(&name) || self.path.len() > 100 {
                return (false, false);
            }
            self.path.push(name);
            let (unit, below) = self.tokens(t);
            self.path.pop();
            let typed = self.registry.is_typed(name);
            // What is computed has no such units any more.
            let r = (unit && !typed, below || unit && typed);
            self.seen.insert(name, r);
            r
        }
    }
    let mut w = Walk { own, around, registry, depends, path: Vec::new(), seen: HashMap::default() };
    w.tokens(value);
    w.seen.into_iter().filter(|s| s.1 .1).map(|s| s.0).collect()
}

impl<'a> Substitution<'a> {
    pub fn new(
        own: &'a HashMap<&'a str, &'a [Token]>,
        (around, parent): (&'a Vars, &'a Vars),
        registry: &'a Registry,
        units: &'a dyn Fn(&[Token]) -> Units,
        viewport: Viewport,
        element: Option<(&'a Document, NodeId)>,
    ) -> Self {
        Self { own, around, parent, registry, units, viewport, element, queries: None, outer: None, kinds: HashMap::default(), is_call: false, tree: None, active: Default::default(), known: Default::default(), steps: Default::default() }
    }

    /// Works something out unless that is going on already.
    /// Also says whether it needs itself.
    fn guard(&self, what: Active, f: impl FnOnce() -> Option<Vec<Token>>) -> (Option<Vec<Token>>, bool) {
        if matches!(what, Active::Function(_)) {
            let chain = || std::iter::successors(Some(self), |s| s.outer);
            if let Some(k) = chain().position(|s| s.active.borrow().iter().any(|a| a.0 == what)) {
                for (i, s) in chain().take(k + 1).enumerate() {
                    let mut l = s.active.borrow_mut();
                    let from = if i == k { l.iter().position(|a| a.0 == what).unwrap_or(0) } else { 0 };
                    l[from..].iter_mut().for_each(|a| a.1 = true);
                }
                return (None, true);
            }
            if chain().count() > 100 {
                return (None, false);
            }
        }
        {
            let mut l = self.active.borrow_mut();
            if let Some(i) = l.iter().position(|a| a.0 == what) {
                // All between are part of the same circle.
                l[i..].iter_mut().for_each(|a| a.1 = true);
                return (None, true);
            }
            let mut root = self;
            while let Some(o) = root.outer {
                root = o;
            }
            root.steps.set(root.steps.get() + 1);
            if l.len() > 100 || root.steps.get() > 20_000 {
                return (None, false);
            }
            l.push((what, false));
        }
        let r = f();
        let circular = self.active.borrow_mut().pop().is_some_and(|a| a.1);
        (r.filter(|_| !circular), circular)
    }

    fn passed(vars: &Vars, name: &str) -> Value {
        vars.get(name).map(|v| (v.to_vec(), vars.get(&taint_of(name)).is_some()))
    }

    /// Computes a custom property. `None` means the guaranteed-invalid value
    /// (missing reference or a cycle).
    fn property(&self, name: &str) -> Value {
        if let Some(v) = self.known.borrow().get(name) {
            return v.clone();
        }
        let Some(value) = self.own.get(name) else {
            return match self.outer {
                Some(o) => o.property(name),
                None => Self::passed(self.around, name),
            };
        };
        let (r, circular) = self.guard(Active::Property(name.to_string()), || self.replace(value));
        if self.outer.is_some() {
            let r = r.map(strip).and_then(|(v, marked)| match self.wide(name, &v) {
                Some(w) => w,
                None => match self.kinds.get(name) {
                    Some(k) => Some((register::typed(k, &v, (self.units)(&v))?.to_vec(), marked)),
                    None => Some((v, marked)),
                },
            });
            if !circular && !self.active.borrow().iter().any(|a| a.1) {
                self.known.borrow_mut().insert(name.to_string(), r.clone());
            }
            return r;
        }
        // An address is one even before something uses it.
        let r = r.filter(|v| !self.registry.has(name) || !is_blocked(v));
        let r = match r.map(strip) {
            Some((v, _)) if matches!(&v[..], [Token::Ident(_)]) && self.wide(name, &v).is_some() => self.wide(name, &v).flatten(),
            // What does not fit the type counts as if nothing was declared.
            Some((v, marked)) if self.registry.has(name) => match self.registry.compute(name, &v, (self.units)(&v)) {
                Some(v) => Some((v.to_vec(), marked)),
                None => self.unset(name),
            },
            None if self.registry.is_typed(name) => self.unset(name),
            r => r,
        };
        // The others in a circle have to find it too.
        if !circular && !self.active.borrow().iter().any(|a| a.1) {
            self.known.borrow_mut().insert(name.to_string(), r.clone());
        }
        r
    }
    fn initial(&self, name: &str) -> Value {
        self.registry.initial(name).map(|v| (v.to_vec(), false))
    }
    fn unset(&self, name: &str) -> Value {
        if self.registry.inherits(name) { Self::passed(self.parent, name) } else { self.initial(name) }
    }
    /// What the keywords for all properties mean.
    fn wide(&self, name: &str, value: &[Token]) -> Option<Value> {
        let [Token::Ident(k)] = value else { return None };
        if self.outer.is_some() {
            return Some(match &*k.to_ascii_lowercase() {
                // Parameters go back to what was passed.
                "initial" => self.outer.filter(|o| self.is_call && o.kinds.contains_key(name)).and_then(|o| o.property(name)),
                "inherit" => self.caller(name),
                "unset" | "revert" | "revert-layer" | "revert-rule" => None,
                _ => return None,
            });
        }
        Some(match &*k.to_ascii_lowercase() {
            "initial" => self.initial(name),
            "inherit" => Self::passed(self.parent, name),
            "unset" | "revert" | "revert-layer" | "revert-rule" => self.unset(name),
            _ => return None,
        })
    }

    /// The value of a custom property where the function that this is in was
    /// called, or that of the parent.
    fn caller(&self, name: &str) -> Value {
        match self.outer {
            Some(o) if self.is_call => o.caller(name),
            Some(o) => o.property(name),
            None => Self::passed(self.parent, name),
        }
    }

    /// What a function of the page gives.
    fn call(&self, name: &str, args: &[Token]) -> Option<Vec<Token>> {
        let doc = self.element.map(|e| e.0);
        let tree = std::iter::successors(Some(self), |s| s.outer).find_map(|s| s.tree);
        let tree = tree.unwrap_or_else(|| self.element.and_then(|(d, n)| crate::functions::tree_around(d, n)));
        let (f, tree) = crate::functions::find(&self.registry.1, name, doc, tree)?;
        let args: Vec<&[Token]> = if trim(args).is_empty() { Vec::new() } else { crate::selector::split_commas(args) };
        if args.len() > f.parameters.len() {
            return None;
        }
        let (mut defaults, mut given) = (HashMap::default(), HashMap::default());
        for (i, p) in f.parameters.iter().enumerate() {
            let value = args.get(i).and_then(|a| {
                let (v, m) = self.replace(braced(trim(a))).map(strip)?;
                Some((register::typed(&p.kind, &v, (self.units)(&v))?.to_vec(), m))
            });
            match (value, &p.default) {
                (None, Some(d)) => {
                    defaults.insert(&*p.name, &**d);
                }
                (None, None) if i >= args.len() => return None,
                (v, _) => {
                    given.insert(p.name.to_string(), v);
                }
            }
        }
        let mut locals: HashMap<&str, &[Token]> = HashMap::default();
        for p in &f.body {
            let holds = p.media.iter().all(|m| media::matches(m, &self.viewport)) && p.containers.iter().all(|q| self.queries.is_some_and(|f| f(q)));
            if holds {
                locals.extend(p.values.iter().map(|(n, v)| (&**n, &**v)));
            }
        }
        let result = locals.remove("result")?;
        let (r, _) = self.guard(Active::Function(f.name.clone()), || {
            let new = |own, outer| Substitution {
                own,
                around: self.around,
                parent: self.parent,
                registry: self.registry,
                units: self.units,
                viewport: self.viewport,
                element: self.element,
                queries: self.queries,
                outer: Some(outer),
                kinds: HashMap::default(),
                is_call: false,
                tree: Some(tree),
                active: Default::default(),
                known: Default::default(),
                steps: Default::default(),
            };
            let mut around = new(&defaults, self);
            around.kinds = f.parameters.iter().map(|p| (&*p.name, &*p.kind)).collect();
            around.known = RefCell::new(given);
            let mut inner = new(&locals, &around);
            inner.is_call = true;
            let (v, m) = inner.replace(result).map(strip)?;
            let v = register::typed(&f.returns, &v, (self.units)(&v))?.to_vec();
            // Circles count even where nobody uses them.
            for n in locals.keys() {
                inner.property(n);
            }
            for n in defaults.keys() {
                around.property(n);
            }
            Some(if m { marked(v) } else { v })
        });
        r
    }

    /// The values of all declared custom properties.
    pub fn all(&self) -> Vec<(Rc<str>, Option<Rc<[Token]>>)> {
        let mut out = Vec::with_capacity(self.own.len());
        for name in self.own.keys() {
            let v = self.property(name);
            let marked = v.as_ref().is_some_and(|v| v.1);
            out.push((Rc::from(*name), v.map(|v| v.0.into())));
            let taint = taint_of(name);
            if marked || self.around.get(&taint).is_some() {
                out.push((taint.into(), marked.then(|| [].into())));
            }
        }
        out
    }

    /// The value of an ordinary property. `None` if something is missing or
    /// not allowed.
    pub fn value(&self, value: &[Token]) -> Option<Vec<Token>> {
        let v = self.replace(value)?;
        (!is_blocked(&v)).then(|| strip(v).0)
    }

    pub fn replace(&self, value: &[Token]) -> Option<Vec<Token>> {
        let mut out = Vec::with_capacity(value.len());
        let mut i = 0;
        let mut fine = true;
        while i < value.len() {
            let Some(name) = name_of(&value[i]) else {
                out.push(value[i].clone());
                i += 1;
                continue;
            };
            let end = block_end(value, i);
            let args = value.get(i + 1..end).unwrap_or(&[]);
            // Circles matter even if something else is missing.
            let found = match &value[i] {
                Token::Function(f) if name == OWN => self.call(f, args),
                _ => self.function(name, args),
            };
            match found {
                Some(v) => out.extend(v),
                None => fine = false,
            }
            // A guard against exponential expansion ("billion laughs").
            if out.len() > 1 << 16 {
                return None;
            }
            i = end + 1;
        }
        fine.then_some(out)
    }

    fn function(&self, name: &str, args: &[Token]) -> Option<Vec<Token>> {
        if name == "if" {
            return self.condition(args);
        }
        let (first, rest) = split(args);
        // A name that comes from somewhere else.
        let mut taint = false;
        let given;
        let first = braced(first);
        let first = if is_pending(first) {
            // Without it there is only the fallback.
            (given, taint) = self.replace(first).map(strip).filter(|g| pieces(&g.0, &Token::Comma).is_empty()).unwrap_or_default();
            &given[..]
        } else {
            first
        };
        let found = match name {
            "ident" => {
                if first.is_empty() {
                    return None;
                }
                let mut c = Cursor::new(first, (self.units)(first));
                let mut text = String::new();
                while let Some(t) = c.peek() {
                    match t {
                        Token::Ident(s) | Token::String(s) => {
                            text += s;
                            c.bump();
                        }
                        _ => text += &c.integer()?.to_string(),
                    }
                }
                if text.is_empty() || rest.is_some() {
                    return None;
                }
                Some(vec![Token::Ident(text.as_str().into())])
            }
            "attr" => self.attribute(first, rest.is_some()),
            "env" => match first {
                [Token::Ident(n), ..] if n.starts_with("safe-area-inset-") || n.starts_with("keyboard-inset-") || n.starts_with("safe-area-max-inset-") => {
                    // Nothing covers a desktop window.
                    Some(vec![Token::Dimension(0.0, "px".into())])
                }
                _ => None,
            },
            _ => {
                let v = match first {
                    [Token::Ident(n)] if name == "var" => self.property(n),
                    [Token::Ident(n)] => self.caller(n),
                    _ => None,
                };
                v.map(|(v, m)| if m { marked(v) } else { v })
            }
        };
        match found {
            Some(v) => Some(if taint { marked(v) } else { v }),
            None => self.replace(fallback(rest?)?).map(|v| if taint { marked(v) } else { v }),
        }
    }

    fn attribute(&self, t: &[Token], has_fallback: bool) -> Option<Vec<Token>> {
        // The name, which can have a namespace in front.
        let (name, rest) = match t {
            [Token::Delim('|'), Token::Ident(n), rest @ ..] | [Token::Ident(n), rest @ ..] => (n, rest),
            _ => return None,
        };
        if rest.first() == Some(&Token::Delim('|')) {
            return None;
        }
        let rest = trim(rest);
        let (doc, n) = self.element?;
        let e = doc.element(n)?;
        let name = if e.ns == rustium_dom::Namespace::Html { name.to_ascii_lowercase() } else { name.to_string() };
        let given = e.attr(&name);
        let within = Active::Attribute(name.to_string());
        if self.active.borrow().iter().any(|a| a.0 == within) {
            return self.guard(within, || None).0;
        }
        let string = |s: &str| Some(marked(vec![Token::String(s.into())]));
        match rest {
            [] => match given {
                None if has_fallback => None,
                v => string(v.unwrap_or("")),
            },
            [w] if w.is_ident("raw-string") => string(given?),
            [Token::Delim('%')] | [Token::Ident(_)] => {
                let unit: Rc<str> = match &rest[0] {
                    Token::Ident(u) => u.to_ascii_lowercase().as_str().into(),
                    _ => "%".into(),
                };
                if &*unit == "number" {
                    let value = tokenize(given?);
                    return matches!(trim(&value), [Token::Number(_)]).then(|| marked(trim(&value).to_vec()));
                }
                let value = tokenize(given?);
                let [Token::Number(v)] = trim(&value) else { return None };
                if &*unit == "%" {
                    return Some(marked(vec![Token::Percentage(*v)]));
                }
                let known = Units::default().to_px(1.0, &unit).is_some()
                    || matches!(&*unit, "deg" | "grad" | "rad" | "turn" | "s" | "ms" | "hz" | "khz" | "dppx" | "x" | "dpi" | "dpcm" | "fr");
                known.then(|| marked(vec![Token::Dimension(*v, unit)]))
            }
            [Token::Function(f), ..] if f.eq_ignore_ascii_case("type") => {
                let end = block_end(rest, 0);
                if end + 1 < rest.len() {
                    return None;
                }
                let kind = token_text(trim(&rest[1..end]));
                if kind.contains("<url>") {
                    return None;
                }
                let given = tokenize(given?);
                let v = self.guard(within, || {
                    if !is_sound(&given) {
                        return None;
                    }
                    self.replace(trim(&given))
                }).0?;
                let (v, _) = strip(v);
                register::fits(&kind, &v, (self.units)(&v)).then(|| marked(v))
            }
            _ => None,
        }
    }

    // ---- conditions ---------------------------------------------------

    fn condition(&self, args: &[Token]) -> Option<Vec<Token>> {
        let mut from = 0;
        let mut taint = false;
        for end in pieces(args, &Token::Semicolon).into_iter().chain([args.len()]) {
            let p = &args[from.min(end)..end];
            from = end + 1;
            if trim(p).is_empty() {
                continue;
            }
            let colon = *pieces(p, &Token::Colon).first()?;
            // Space behind the value stays.
            let (test, value) = (trim(&p[..colon]), &p[colon + 1..]);
            let value = &value[value.iter().take_while(|t| **t == Token::Whitespace).count()..];
            if !pieces(p, &Token::Delim('!')).is_empty() {
                return None;
            }
            let given = match test {
                [Token::Function(f), ..] if f.eq_ignore_ascii_case("var") => self.replace(test).map(|v| strip(v).0),
                _ => None,
            };
            let holds = matches!(given.as_deref().map(trim).unwrap_or(test), [w] if w.is_ident("else")) || self.group(test, false, &mut taint).flatten() == Some(true);
            if holds {
                let v = self.replace(value)?;
                return Some(if taint { marked(v) } else { v });
            }
        }
        None
    }

    /// The outer option is empty if the form is wrong, the inner one if parts
    /// are not known.
    fn group(&self, t: &[Token], style: bool, taint: &mut bool) -> Option<Option<bool>> {
        let given;
        let mut t = trim(t);
        if t.first().is_some_and(|t| name_of(t).is_some()) {
            let m;
            (given, m) = self.replace(t).map(strip)?;
            *taint |= m;
            t = &given;
        }
        if t.first()?.is_ident("not") {
            let (v, rest) = self.part(trim(&t[1..]), style, taint)?;
            return trim(rest).is_empty().then_some(v.map(|v| !v));
        }
        let (mut acc, mut rest) = self.part(t, style, taint)?;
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
            (v, rest) = self.part(trim(&t[1..]), style, taint)?;
            let stop = op == "or";
            acc = match (acc, v) {
                (Some(a), _) if a == stop => Some(stop),
                (_, Some(b)) if b == stop => Some(stop),
                (Some(_), Some(_)) => Some(!stop),
                _ => None,
            };
        }
    }

    fn part<'t>(&self, t: &'t [Token], style: bool, taint: &mut bool) -> Option<(Option<bool>, &'t [Token])> {
        let end = block_end(t, 0);
        let inner = trim(t.get(1..end)?);
        let rest = t.get(end + 1..).unwrap_or(&[]);
        let nested = matches!(inner.first(), Some(Token::OpenParen)) || inner.first().is_some_and(|t| t.is_ident("not"));
        let v = match t.first()? {
            Token::OpenParen if style && !nested => self.style(inner, taint),
            Token::OpenParen => self.group(inner, style, taint)?,
            Token::Function(f) if !style => match &*f.to_ascii_lowercase() {
                "style" if nested => self.group(inner, true, taint)?,
                "style" => self.style(inner, taint),
                name @ ("media" | "supports") => {
                    let (inner, m) = self.replace(inner).map(strip)?;
                    *taint |= m;
                    let alone = !pieces(&inner, &Token::Colon).is_empty()
                        || name == "media" && inner.iter().any(|t| matches!(t, Token::Delim('<' | '>' | '=')))
                        || name == "media" && matches!(&inner[..], [Token::Ident(w)] if !["all", "screen", "print"].iter().any(|k| w.eq_ignore_ascii_case(k)));
                    let whole = !matches!(inner.first(), Some(Token::OpenParen)) && alone;
                    let inner = if whole { [&[Token::OpenParen], &inner[..], &[Token::CloseParen]].concat() } else { inner };
                    Some(if name == "media" { !inner.is_empty() && media::matches(&inner, &self.viewport) } else { media::supports(&inner) })
                }
                _ => None,
            },
            _ => return None,
        };
        Some((v, rest))
    }

    /// Asks for the value of a custom property. Nothing if this is not
    /// understood.
    pub fn style(&self, t: &[Token], taint: &mut bool) -> Option<bool> {
        if t.contains(&Token::Semicolon) {
            return None;
        }
        let of = |t: &[Token]| match trim(t) {
            [Token::Ident(n)] if n.starts_with("--") => Some(n.clone()),
            _ => None,
        };
        let mut have = |n: &str| {
            let v = self.property(n);
            *taint |= v.as_ref().is_some_and(|v| v.1);
            v.map(|v| v.0)
        };
        if let Some(&i) = pieces(t, &Token::Colon).first() {
            let name = of(&t[..i])?;
            let mut value = trim(&t[i + 1..]);
            if let [rest @ .., Token::Delim('!'), w] = value {
                w.is_ident("important").then_some(())?;
                value = trim(rest);
            }
            let have = have(&name);
            if let [Token::Ident(k)] = value {
                let k = k.to_ascii_lowercase();
                if k.starts_with("revert") {
                    return Some(false);
                }
                if let Some(v) = self.wide(&name, value) {
                    return Some(have.as_deref().map(token_text) == v.map(|v| token_text(&v.0)));
                }
            }
            let Some((value, m)) = self.replace(value).map(strip) else { return Some(false) };
            *taint |= m;
            let value = match self.registry.compute(&name, &value, (self.units)(&value)) {
                Some(v) => v,
                None => return Some(false),
            };
            return Some(have.is_some_and(|h| token_text(trim(&h)) == token_text(trim(&value))));
        }
        if let Some(name) = of(t) {
            return Some(have(&name).is_some());
        }
        if t.contains(&Token::Delim('!')) || t.first().is_some_and(|t| matches!(t, Token::Delim(_))) {
            return None;
        }
        // Whether the form is right does not depend on the values.
        media::range(t, &|_| Some(0.0))?;
        // Only values of the same type can be compared.
        let kinds = RefCell::new(Vec::new());
        let have = RefCell::new(have);
        let marks = std::cell::Cell::new(false);
        let value = |p: &[Token]| {
            let v = match of(p) {
                Some(n) => (have.borrow_mut())(&n)?,
                None => {
                    let (v, m) = self.replace(p).map(strip)?;
                    marks.set(marks.get() || m);
                    v
                }
            };
            let (kind, v) = self.typed(trim(&v))?;
            // Nothing needs no unit.
            kinds.borrow_mut().push(if trim(p) == [Token::Number(0.0)] { "0" } else { kind });
            Some(v)
        };
        let holds = media::range(t, &value).unwrap_or(false);
        drop(have);
        *taint |= marks.get();
        let mut kinds = kinds.into_inner();
        let zero = if kinds.contains(&"px") { "px" } else { "" };
        kinds.iter_mut().filter(|k| **k == "0").for_each(|k| *k = zero);
        Some(holds && kinds.iter().all(|k| *k == kinds[0]))
    }

    /// A value with the unit of its type.
    pub fn typed(&self, value: &[Token]) -> Option<(&'static str, f32)> {
        use crate::values::Calc;
        let mut c = Cursor::new(value, (self.units)(value));
        let percent = matches!(value, [Token::Percentage(_)]) || crate::math::gives(value, "%");
        let v = c.calc_value()?;
        if c.eat(&Token::Delim('/')) {
            // A ratio such as `16 / 9`.
            let Calc::Num(a) = v else { return None };
            return c.number().filter(|_| c.done()).map(|b| ("", a / b));
        }
        c.done().then_some(())?;
        Some(match v {
            Calc::Num(v) => ("", v),
            Calc::Len(l) if percent => ("%", l.resolve(100.0)),
            Calc::Len(l) if !l.has_pct() => ("px", l.resolve(0.0)),
            Calc::Angle(v) => ("deg", v),
            Calc::Time(v) => ("s", v),
            Calc::Resolution(v) => ("dppx", v),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MatchContext, NoFonts, Stylesheet, Stylist};

    fn value(css: &str) -> Option<String> {
        let doc = rustium_html::parse("<p id=x data-n=5 data-self='attr(data-self type(*))'>", false);
        let sheet = Rc::new(Stylesheet::parse(&format!("html {{ --up: 1 }} p {{ {css} }}")));
        let stylist = Stylist::new(&[sheet], Viewport::default(), false, false, false);
        let tree = stylist.style_document(&doc, &MatchContext::default(), &NoFonts, None);
        let n = doc.descendants(Document::ROOT).find(|&n| doc.attr(n, "id") == Some("x")).unwrap();
        tree.get(n).unwrap().text.vars.get("--x").map(|v| token_text(v))
    }

    #[test]
    fn functions_of_the_page() {
        let is = |rules: &str, css: &str, want: Option<&str>| {
            let v = value(&format!("{css} }} {rules} q {{"));
            assert_eq!(v.as_deref(), want, "{rules} {css}");
        };
        is("@function --f(--a, --b: 2) { result: var(--c); --c: var(--a) var(--b) }", "--x: --f(1)", Some("1 2"));
        is("@function --f(--a <length>) returns <length> { result: calc(var(--a) * 2) }", "--x: --f(3px)", Some("6px"));
        is("@function --f() { @media (width < 1px) { result: a } @supports (color: red) { result: b } }", "--x: --f()", Some("b"));
        is("@function --f() { result: --f() }", "--x: --f()", None);
        is("@function --f(--a) { result: 1 }", "--x: --f(1, 2)", None);
    }

    #[test]
    fn functions() {
        let is = |css: &str, want: Option<&str>| assert_eq!(value(css).as_deref(), want, "{css}");
        is("--x: attr(data-n px)", Some("5px"));
        is("--x: attr(data-n)", Some("\"5\""));
        is("--x: attr(data-n type(<color>), red)", Some("red"));
        is("--x: attr(data-self type(*), 1)", Some("1"));
        is("--up: 2; --x: inherit(--up)", Some("1"));
        is("--x: ident(a 1 \"b\")", Some("a1b"));
        is("--x: env(nothing, 3)", Some("3"));
        is("--y: 3; --x: if(style(--y: 4): a; style(--y > 2): b; else: c)", Some("b"));
        is("--x: if(media(width < 1px): a; supports(color: red): b)", Some("b"));
        is("--x: var(--y, 1); --y: var(--x)", None);
    }
}
