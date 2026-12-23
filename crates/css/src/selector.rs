//! Selector parsing, specificity and matching (Selectors Level 4 subset).

use crate::tokenizer::Token;
use rustium_dom::{Document, Element, Namespace, NodeData, NodeId, QuirksMode};
use std::collections::HashSet;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    NextSibling,
    LaterSibling,
    /// From something in a shadow tree's slot to the slot.
    Slot,
    /// From a named part of a shadow tree to its host.
    Part,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttrOp {
    Exists,
    Equals,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

#[derive(Clone, Debug)]
pub enum Simple {
    Universal,
    Type(Rc<str>),
    Id(Rc<str>),
    Class(Rc<str>),
    Attr { name: Rc<str>, op: AttrOp, value: Rc<str>, ignore_case: bool },
    Root,
    Empty,
    Link,
    Checked,
    Enabled,
    Disabled,
    Hover,
    /// `:nth-child(an+b)` and friends.
    Nth { a: i32, b: i32, from_end: bool, of_type: bool },
    OnlyOfType,
    Lang(Rc<str>),
    Not(Rc<[Selector]>),
    /// `:is()` and `&`.
    Is(Rc<[Selector]>),
    Where(Rc<[Selector]>),
    Has(Rc<[(Combinator, Selector)]>),
    Active,
    Focus,
    FocusVisible,
    FocusWithin,
    Target,
    Indeterminate,
    PlaceholderShown,
    Required,
    ReadWrite,
    Open,
    /// A popover (1) or modal dialog (2) that is shown.
    Layer(u8),
    /// The element that `querySelector` or `matches` was called on.
    Scope,
    /// The host of the shadow tree that the rule belongs to.
    Host(Option<Rc<[Selector]>>),
    HostContext(Rc<[Selector]>),
    /// The argument of `::slotted()`.
    Slotted(Rc<[Selector]>),
    Part(Rc<[Rc<str>]>),
    /// Not a custom element without a definition.
    Defined,
    /// A valid pseudo-class whose state this engine never enters.
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PseudoElement {
    Before,
    After,
    Marker,
    Placeholder,
    FirstLetter,
    FirstLine,
    Selection,
    Backdrop,
    FileButton,
    Scrollbar,
    ScrollbarThumb,
    ScrollbarTrack,
}

impl PseudoElement {
    /// Those with a style in a [`crate::StyleTree`].
    pub const STYLED: [PseudoElement; 9] = [
        PseudoElement::Before,
        PseudoElement::After,
        PseudoElement::Marker,
        PseudoElement::Placeholder,
        PseudoElement::FirstLetter,
        PseudoElement::FirstLine,
        PseudoElement::Selection,
        PseudoElement::Backdrop,
        PseudoElement::FileButton,
    ];
}

/// Compound selectors are stored right to left. Each entry carries the
/// combinator that links it to the entry on its left (the next one).
#[derive(Clone, Debug)]
pub struct Selector {
    pub compounds: Vec<(Vec<Simple>, Combinator)>,
    pub pseudo: Option<PseudoElement>,
    pub specificity: u32,
}

#[derive(Default)]
pub struct MatchContext {
    /// Hovered elements, from the innermost to the root.
    pub hovered: Vec<NodeId>,
    /// Elements being pressed, from the innermost to the root.
    pub active: Vec<NodeId>,
    pub focused: Option<NodeId>,
    /// Focus should be shown, because it came from the keyboard or the
    /// element takes text.
    pub focus_visible: bool,
    /// The element the URL's fragment points at.
    pub target: Option<NodeId>,
    /// What `:scope` stands for, instead of the root.
    pub scope: std::cell::Cell<Option<NodeId>>,
    /// Custom elements that have been upgraded.
    pub upgraded: Rc<HashSet<NodeId>>,
    /// Notes what matching depends on.
    pub log: Option<Rc<crate::restyle::Log>>,
}

fn pack(a: u32, b: u32, c: u32) -> u32 {
    (a.min(1023) << 20) | (b.min(1023) << 10) | c.min(1023)
}

struct Parser<'a> {
    t: &'a [Token],
    p: usize,
    parent: Option<&'a Rc<[Selector]>>,
}

/// Splits on top-level commas.
pub fn split_commas(t: &[Token]) -> Vec<&[Token]> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0i32, 0);
    for (i, tok) in t.iter().enumerate() {
        match tok {
            t if t.closer().is_some() => depth += 1,
            Token::CloseCurly | Token::CloseParen | Token::CloseSquare => depth -= 1,
            Token::Comma if depth == 0 => {
                out.push(&t[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&t[start..]);
    out
}

/// Parses a selector list. The whole list is invalid if any selector is.
/// `parent` is the selector list of the enclosing rule, for nesting.
pub fn parse_list(t: &[Token], parent: Option<&Rc<[Selector]>>) -> Option<Vec<Selector>> {
    split_commas(t)
        .into_iter()
        .map(|part| {
            let mut p = Parser { t: part, p: 0, parent };
            p.skip_ws();
            let leading = p.combinator();
            let mut sel = p.selector()?;
            if p.p != part.len() {
                return None;
            }
            let in_scope = parent.is_some_and(|p| is_scope_itself(p));
            let named = |w: &[Token]| matches!(w, [Token::Colon, Token::Ident(n)] if n.eq_ignore_ascii_case("scope"));
            let nests = part.contains(&Token::Delim('&')) || in_scope && part.windows(2).any(named);
            match parent {
                // Nested selectors without `&` are relative to the parent rule.
                Some(par) if leading.is_some() || !nests => {
                    sel.compounds.last_mut()?.1 = leading.unwrap_or(Combinator::Descendant);
                    sel.compounds.push((vec![Simple::Is(par.clone())], Combinator::Descendant));
                    sel.specificity += max_specificity(par);
                }
                None if leading.is_some() => return None,
                _ => {}
            }
            Some(sel)
        })
        .collect()
}

pub(crate) fn is_scope_itself(p: &[Selector]) -> bool {
    matches!(p, [s] if s.specificity == 0 && matches!(&s.compounds[..], [(l, _)] if matches!(l[..], [Simple::Scope])))
}

/// What rules directly inside of `@scope` are relative to.
pub fn scope_itself() -> Rc<[Selector]> {
    Rc::new([Selector { compounds: vec![(vec![Simple::Scope], Combinator::Descendant)], pseudo: None, specificity: 0 }])
}

/// The selectors that `@scope` starts at. They need not be inside of the
/// parent rule but may refer to it.
pub(crate) fn parse_related(t: &[Token], parent: Option<&Rc<[Selector]>>) -> Option<Rc<[Selector]>> {
    split_commas(t).into_iter().map(|p| parse_plain(p, parent)).collect()
}

/// Whether nothing but `:scope` is asked for.
fn is_scope(l: &[Simple]) -> bool {
    !l.is_empty()
        && l.iter().all(|s| match s {
            Simple::Scope => true,
            Simple::Is(l) | Simple::Where(l) => l.iter().any(|s| matches!(&s.compounds[..], [(l, _)] if is_scope(l))),
            _ => false,
        })
}

/// `:is()` and `:where()` drop invalid entries instead of failing.
fn parse_forgiving(t: &[Token], parent: Option<&Rc<[Selector]>>) -> Rc<[Selector]> {
    split_commas(t).into_iter().filter_map(|p| parse_plain(p, parent)).collect()
}

fn parse_plain(t: &[Token], parent: Option<&Rc<[Selector]>>) -> Option<Selector> {
    let mut p = Parser { t, p: 0, parent };
    p.skip_ws();
    let s = p.selector()?;
    (p.p == t.len()).then_some(s)
}

fn max_specificity(l: &[Selector]) -> u32 {
    l.iter().map(|s| s.specificity).max().unwrap_or(0)
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.t.get(self.p)
    }
    fn skip_ws(&mut self) -> bool {
        let start = self.p;
        while self.peek() == Some(&Token::Whitespace) {
            self.p += 1;
        }
        self.p != start
    }

    fn combinator(&mut self) -> Option<Combinator> {
        let ws = self.skip_ws();
        let c = match self.peek() {
            Some(Token::Delim('>')) => Combinator::Child,
            Some(Token::Delim('+')) => Combinator::NextSibling,
            Some(Token::Delim('~')) => Combinator::LaterSibling,
            Some(_) if ws => return Some(Combinator::Descendant),
            _ => return None,
        };
        self.p += 1;
        self.skip_ws();
        Some(c)
    }

    fn selector(&mut self) -> Option<Selector> {
        let mut compounds: Vec<(Vec<Simple>, Combinator)> = Vec::new();
        let mut pseudo = None;
        let mut spec = 0;
        let mut comb = Combinator::Descendant;
        loop {
            let mut simples = self.compound(&mut pseudo, &mut spec)?;
            // What a pseudo-element selects is related to the rest like
            // another element.
            let special = simples.iter().position(|s| matches!(s, Simple::Slotted(_) | Simple::Part(_)));
            if let Some(i) = special {
                let after = simples.split_off(i);
                compounds.push((simples, comb));
                let link = if matches!(after[0], Simple::Part(_)) { Combinator::Part } else { Combinator::Slot };
                compounds.push((after, link));
            } else {
                compounds.push((simples, comb));
            }
            match self.combinator() {
                Some(c) if pseudo.is_none() => comb = c,
                Some(_) => return None,
                None => break,
            }
        }
        // Stored left to right with the combinator on the left; flip so each
        // entry's combinator still describes the link to its left neighbour.
        compounds.reverse();
        Some(Selector { compounds, pseudo, specificity: spec })
    }

    fn compound(&mut self, pseudo: &mut Option<PseudoElement>, spec: &mut u32) -> Option<Vec<Simple>> {
        let mut out = Vec::new();
        let start = self.p;
        while let Some(t) = self.peek() {
            match t {
                Token::Ident(n) if self.p == start => {
                    self.p += 1;
                    // `ns|type`: namespaces are not tracked, only the local name matters.
                    if self.peek() == Some(&Token::Delim('|')) {
                        self.p += 1;
                        continue;
                    }
                    *spec += 1;
                    out.push(Simple::Type(n.clone()));
                }
                Token::Delim('*') if self.p == start => {
                    self.p += 1;
                    out.push(Simple::Universal);
                }
                Token::Delim('&') => {
                    self.p += 1;
                    match self.parent {
                        Some(p) => {
                            *spec += max_specificity(p);
                            out.push(Simple::Is(p.clone()));
                        }
                        None => out.push(Simple::Scope),
                    }
                }
                Token::Hash(n, true) => {
                    self.p += 1;
                    *spec += pack(1, 0, 0);
                    out.push(Simple::Id(n.clone()));
                }
                Token::Delim('.') => {
                    let Some(Token::Ident(n)) = self.t.get(self.p + 1) else { return None };
                    self.p += 2;
                    *spec += pack(0, 1, 0);
                    out.push(Simple::Class(n.clone()));
                }
                Token::OpenSquare => {
                    let end = self.block_end();
                    let inner = &self.t[self.p + 1..end];
                    self.p = end + 1;
                    *spec += pack(0, 1, 0);
                    out.push(parse_attr(inner)?);
                }
                Token::Colon => {
                    self.p += 1;
                    self.pseudo(&mut out, pseudo, spec)?;
                }
                _ => break,
            }
        }
        (self.p != start).then_some(out)
    }

    /// Index of the token closing the block opened at the cursor.
    fn block_end(&self) -> usize {
        let mut depth = 0;
        for (i, t) in self.t.iter().enumerate().skip(self.p) {
            if t.closer().is_some() {
                depth += 1;
            } else if matches!(t, Token::CloseParen | Token::CloseSquare | Token::CloseCurly) {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
        }
        self.t.len()
    }

    fn pseudo(
        &mut self,
        out: &mut Vec<Simple>,
        pseudo: &mut Option<PseudoElement>,
        spec: &mut u32,
    ) -> Option<()> {
        let double = self.peek() == Some(&Token::Colon);
        if double {
            self.p += 1;
        }
        match self.peek()? {
            Token::Ident(name) => {
                self.p += 1;
                let name = name.to_ascii_lowercase();
                let element = match name.as_str() {
                    "before" => Some(PseudoElement::Before),
                    "after" => Some(PseudoElement::After),
                    "marker" if double => Some(PseudoElement::Marker),
                    "placeholder" | "-webkit-input-placeholder" | "-moz-placeholder" if double => {
                        Some(PseudoElement::Placeholder)
                    }
                    "first-letter" => Some(PseudoElement::FirstLetter),
                    "first-line" => Some(PseudoElement::FirstLine),
                    "selection" if double => Some(PseudoElement::Selection),
                    "backdrop" if double => Some(PseudoElement::Backdrop),
                    "file-selector-button" | "-webkit-file-upload-button" if double => Some(PseudoElement::FileButton),
                    "-webkit-scrollbar" if double => Some(PseudoElement::Scrollbar),
                    "-webkit-scrollbar-thumb" if double => Some(PseudoElement::ScrollbarThumb),
                    "-webkit-scrollbar-track" if double => Some(PseudoElement::ScrollbarTrack),
                    _ => None,
                };
                if let Some(e) = element {
                    *spec += 1;
                    *pseudo = Some(e);
                    return Some(());
                }
                if double {
                    // Known-but-unsupported pseudo-elements never match.
                    *spec += 1;
                    out.push(Simple::Never);
                    return Some(());
                }
                *spec += pack(0, 1, 0);
                let not = |s| Simple::Not(Rc::from([Selector { compounds: vec![(vec![s], Combinator::Descendant)], pseudo: None, specificity: 0 }]));
                let nth = |a, b, from_end, of_type| Simple::Nth { a, b, from_end, of_type };
                match name.as_str() {
                    "root" => out.push(Simple::Root),
                    "host" => out.push(Simple::Host(None)),
                    "scope" => out.push(Simple::Scope),
                    "empty" => out.push(Simple::Empty),
                    "link" | "any-link" => out.push(Simple::Link),
                    "checked" => out.push(Simple::Checked),
                    "enabled" => out.push(Simple::Enabled),
                    "disabled" => out.push(Simple::Disabled),
                    "hover" => out.push(Simple::Hover),
                    "first-child" => out.push(nth(0, 1, false, false)),
                    "last-child" => out.push(nth(0, 1, true, false)),
                    "only-child" => out.extend([nth(0, 1, false, false), nth(0, 1, true, false)]),
                    "first-of-type" => out.push(nth(0, 1, false, true)),
                    "last-of-type" => out.push(nth(0, 1, true, true)),
                    "only-of-type" => out.push(Simple::OnlyOfType),
                    "defined" => out.push(Simple::Defined),
                    "active" => out.push(Simple::Active),
                    "focus" => out.push(Simple::Focus),
                    "focus-visible" => out.push(Simple::FocusVisible),
                    "focus-within" => out.push(Simple::FocusWithin),
                    "target" => out.push(Simple::Target),
                    "indeterminate" => out.push(Simple::Indeterminate),
                    "placeholder-shown" => out.push(Simple::PlaceholderShown),
                    "required" => out.push(Simple::Required),
                    "optional" => out.extend([Simple::Enabled, not(Simple::Required)]),
                    "read-write" => out.push(Simple::ReadWrite),
                    "read-only" => out.push(not(Simple::ReadWrite)),
                    "open" => out.push(Simple::Open),
                    "popover-open" => out.push(Simple::Layer(1)),
                    "modal" => out.push(Simple::Layer(2)),
                    "visited" | "default" | "valid" | "invalid" | "user-valid" | "user-invalid" | "autofill"
                    | "fullscreen" | "in-range" | "out-of-range" | "playing" | "paused" => {
                        out.push(Simple::Never)
                    }
                    _ => return None,
                }
            }
            Token::Function(name) => {
                let end = self.block_end();
                let args = &self.t[self.p + 1..end];
                self.p = (end + 1).min(self.t.len());
                if double {
                    *spec += 1;
                    out.push(match &**name {
                        "slotted" => {
                            let l: Rc<[Selector]> = Rc::from([parse_plain(args, self.parent)?]);
                            *spec += max_specificity(&l);
                            Simple::Slotted(l)
                        }
                        "part" => Simple::Part(
                            args.iter()
                                .filter_map(|t| match t {
                                    Token::Ident(i) => Some(i.clone()),
                                    _ => None,
                                })
                                .collect(),
                        ),
                        _ => Simple::Never,
                    });
                    return Some(());
                }
                match &**name {
                    "host" | "host-context" => {
                        let l: Rc<[Selector]> = Rc::from([parse_plain(args, self.parent)?]);
                        *spec += pack(0, 1, 0) + max_specificity(&l);
                        out.push(if &**name == "host" { Simple::Host(Some(l)) } else { Simple::HostContext(l) });
                    }
                    "not" => {
                        let l: Rc<[Selector]> =
                            split_commas(args).into_iter().map(|p| parse_plain(p, self.parent)).collect::<Option<_>>()?;
                        *spec += max_specificity(&l);
                        out.push(Simple::Not(l));
                    }
                    "is" | "matches" | "-webkit-any" => {
                        let l = parse_forgiving(args, self.parent);
                        *spec += max_specificity(&l);
                        out.push(Simple::Is(l));
                    }
                    "where" => out.push(Simple::Where(parse_forgiving(args, self.parent))),
                    "has" => {
                        let mut l = Vec::new();
                        for part in split_commas(args) {
                            let mut p = Parser { t: part, p: 0, parent: self.parent };
                            p.skip_ws();
                            let c = p.combinator().unwrap_or(Combinator::Descendant);
                            let s = p.selector()?;
                            *spec += if l.is_empty() { s.specificity } else { 0 };
                            l.push((c, s));
                        }
                        out.push(Simple::Has(l.into()));
                    }
                    "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                        let (a, b) = parse_nth(args)?;
                        *spec += pack(0, 1, 0);
                        out.push(Simple::Nth {
                            a,
                            b,
                            from_end: name.contains("last"),
                            of_type: name.ends_with("type"),
                        });
                    }
                    "lang" => {
                        *spec += pack(0, 1, 0);
                        let lang = args.iter().find_map(|t| match t {
                            Token::Ident(i) | Token::String(i) => Some(i.clone()),
                            _ => None,
                        })?;
                        out.push(Simple::Lang(lang));
                    }
                    "dir" | "state" => {
                        *spec += pack(0, 1, 0);
                        out.push(Simple::Never);
                    }
                    _ => return None,
                }
            }
            _ => return None,
        }
        Some(())
    }
}

fn parse_attr(t: &[Token]) -> Option<Simple> {
    let t: Vec<&Token> = t.iter().filter(|t| **t != Token::Whitespace).collect();
    let (Token::Ident(name), rest) = t.split_first().map(|(a, b)| (*a, b))? else { return None };
    let name: Rc<str> = name.to_ascii_lowercase().into();
    let value = |t: Option<&&Token>| match t {
        Some(Token::Ident(v) | Token::String(v)) => Some(v.clone()),
        _ => None,
    };
    let (op, used) = match rest {
        [] => return Some(Simple::Attr { name, op: AttrOp::Exists, value: "".into(), ignore_case: false }),
        [Token::Delim('='), ..] => (AttrOp::Equals, 1),
        [Token::Delim(c), Token::Delim('='), ..] => (
            match c {
                '~' => AttrOp::Includes,
                '|' => AttrOp::DashMatch,
                '^' => AttrOp::Prefix,
                '$' => AttrOp::Suffix,
                '*' => AttrOp::Substring,
                _ => return None,
            },
            2,
        ),
        _ => return None,
    };
    let v = value(rest.get(used))?;
    let ignore_case = match rest.get(used + 1) {
        None => &*name == "type",
        Some(t) if t.is_ident("i") => true,
        Some(t) if t.is_ident("s") => false,
        _ => return None,
    };
    Some(Simple::Attr { name, op, value: v, ignore_case })
}

/// Parses the `An+B` microsyntax.
fn parse_nth(t: &[Token]) -> Option<(i32, i32)> {
    let mut s = String::new();
    for t in t {
        match t {
            Token::Whitespace => {}
            Token::Ident(i) if i.eq_ignore_ascii_case("of") => return None,
            Token::Ident(i) => s.push_str(i),
            Token::Number(n) => {
                if *n >= 0.0 && s.ends_with(['n', 'N']) {
                    s.push('+');
                }
                s.push_str(&(*n as i32).to_string());
            }
            Token::Dimension(n, u) => {
                s.push_str(&(*n as i32).to_string());
                s.push_str(u);
            }
            Token::Delim(c) => s.push(*c),
            _ => return None,
        }
    }
    let s = s.to_ascii_lowercase();
    match s.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    match s.split_once('n') {
        None => Some((0, s.parse().ok()?)),
        Some((a, b)) => {
            let a = match a {
                "" | "+" => 1,
                "-" => -1,
                a => a.parse().ok()?,
            };
            let b = b.replace("++", "+").replace("+-", "-").replace("-+", "-");
            Some((a, if b.is_empty() { 0 } else { b.parse().ok()? }))
        }
    }
}

// ---- matching ---------------------------------------------------------

fn prev_element(doc: &Document, n: NodeId) -> Option<NodeId> {
    let sib = doc.children(doc.parent(n)?);
    let i = sib.iter().position(|&s| s == n)?;
    sib[..i].iter().rev().copied().find(|&s| doc.element(s).is_some())
}

fn parent_element(doc: &Document, n: NodeId) -> Option<NodeId> {
    doc.parent(n).filter(|&p| doc.element(p).is_some())
}

impl Selector {
    /// Whether any simple selector, however deeply nested, satisfies `f`.
    pub fn any(&self, f: &dyn Fn(&Simple) -> bool) -> bool {
        self.compounds.iter().flat_map(|c| &c.0).any(|s| {
            f(s) || match s {
                Simple::Is(l) | Simple::Not(l) | Simple::Where(l) => l.iter().any(|s| s.any(f)),
                Simple::Has(l) => l.iter().any(|(_, s)| s.any(f)),
                _ => false,
            }
        })
    }

    pub fn matches(&self, doc: &Document, n: NodeId, ctx: &MatchContext) -> bool {
        matches_from(&self.compounds, doc, n, ctx, false)
    }
    /// Whether a selector from the shadow tree of `host` matches the host.
    pub fn matches_host(&self, doc: &Document, host: NodeId, ctx: &MatchContext) -> bool {
        matches_from(&self.compounds, doc, host, ctx, true)
    }
    /// The simple selectors for the element that is styled.
    pub fn subject(&self) -> &[Simple] {
        self.compounds.first().map_or(&[], |c| &c.0)
    }
}

/// Whether a host may match a compound selector of its shadow tree. It has
/// no features there but being the host.
fn matches_as_host(simples: &[Simple], doc: &Document, n: NodeId, ctx: &MatchContext) -> bool {
    let mut is_host = false;
    simples.iter().all(|s| match s {
        Simple::Host(l) => {
            is_host = true;
            l.as_ref().is_none_or(|l| l.iter().any(|s| s.matches(doc, n, ctx)))
        }
        Simple::HostContext(l) => {
            is_host = true;
            std::iter::successors(Some(n), |&n| doc.composed_parent(n)).any(|n| l.iter().any(|s| s.matches(doc, n, ctx)))
        }
        Simple::Is(l) | Simple::Where(l) => {
            let hit = l.iter().any(|s| s.pseudo.is_none() && s.matches_host(doc, n, ctx));
            is_host |= hit;
            hit
        }
        Simple::Not(l) => !l.iter().any(|s| s.pseudo.is_none() && s.matches_host(doc, n, ctx)),
        Simple::Scope if ctx.scope.get() == Some(n) => {
            is_host = true;
            true
        }
        Simple::Hover | Simple::Active | Simple::Focus | Simple::FocusVisible | Simple::FocusWithin | Simple::Has(_) => {
            doc.element(n).is_some_and(|e| matches_simple(s, doc, n, e, ctx))
        }
        _ => false,
    }) && is_host
}

fn matches_from(c: &[(Vec<Simple>, Combinator)], doc: &Document, n: NodeId, ctx: &MatchContext, as_host: bool) -> bool {
    let Some(((simples, comb), rest)) = c.split_first() else { return true };
    let Some(e) = doc.element(n) else { return false };
    let hit = if as_host {
        matches_as_host(simples, doc, n, ctx)
    } else {
        simples.iter().all(|s| matches_simple(s, doc, n, e, ctx))
    };
    if !hit {
        return false;
    }
    if rest.is_empty() {
        return true;
    }
    if as_host {
        return false;
    }
    let step: fn(&Document, NodeId) -> Option<NodeId> = match comb {
        Combinator::Slot => return doc.assigned_slot(n).is_some_and(|s| matches_from(rest, doc, s, ctx, false)),
        Combinator::Part => {
            let host = doc.shadow(doc.root(n)).map(|s| s.host);
            return host.is_some_and(|h| matches_from(rest, doc, h, ctx, false));
        }
        Combinator::Descendant | Combinator::Child => parent_element,
        Combinator::NextSibling | Combinator::LaterSibling => prev_element,
    };
    if let Some(l) = ctx
        .log
        .as_ref()
        .filter(|_| matches!(comb, Combinator::NextSibling | Combinator::LaterSibling))
    {
        l.order(doc.parent(n));
    }
    let once = matches!(comb, Combinator::Child | Combinator::NextSibling);
    let mut cur = step(doc, n);
    let mut top = n;
    while let Some(m) = cur {
        if matches_from(rest, doc, m, ctx, false) {
            return true;
        }
        if once {
            return false;
        }
        top = m;
        cur = step(doc, m);
    }
    // The host stands above the elements of its shadow tree.
    if doc.has_shadow && matches!(comb, Combinator::Descendant | Combinator::Child) {
        if let Some(s) = doc.parent(top).and_then(|p| doc.shadow(p)) {
            return matches_from(rest, doc, s.host, ctx, true);
        }
    }
    // A scope can also be the whole document.
    if matches!(comb, Combinator::Descendant | Combinator::Child) && rest.len() == 1 && is_scope(&rest[0].0) {
        return ctx.scope.get().is_some_and(|s| doc.element(s).is_none() && doc.parent(top) == Some(s));
    }
    false
}

fn matches_simple(s: &Simple, doc: &Document, n: NodeId, e: &Element, ctx: &MatchContext) -> bool {
    let quirks = doc.quirks == QuirksMode::Quirks;
    match s {
        Simple::Universal => true,
        Simple::Type(t) => {
            if e.ns == Namespace::Html {
                e.name.eq_ignore_ascii_case(t)
            } else {
                e.name == **t
            }
        }
        Simple::Id(id) => e.attr("id").is_some_and(|v| v == &**id || (quirks && v.eq_ignore_ascii_case(id))),
        Simple::Class(c) => e.attr("class").is_some_and(|v| {
            v.split_ascii_whitespace().any(|x| x == &**c || (quirks && x.eq_ignore_ascii_case(c)))
        }),
        Simple::Attr { name, op, value, ignore_case } => {
            let Some(v) = e.attrs.iter().find(|a| a.name.eq_ignore_ascii_case(name)).map(|a| &a.value) else {
                return false;
            };
            if *ignore_case {
                attr_matches(*op, &v.to_ascii_lowercase(), &value.to_ascii_lowercase())
            } else {
                attr_matches(*op, v, value)
            }
        }
        Simple::Root => doc.document_element() == Some(n),
        Simple::Empty => {
            if let Some(l) = &ctx.log {
                l.empty(n);
            }
            doc.children(n).iter().all(|&c| match &doc.node(c).data {
                NodeData::Element(_) => false,
                NodeData::Text(t) => t.is_empty(),
                _ => true,
            })
        }
        Simple::Link => is_link(e),
        Simple::Checked => match e.name.as_str() {
            "input" => {
                let ty = e.attr("type").unwrap_or("");
                e.is_checked() && (ty.eq_ignore_ascii_case("checkbox") || ty.eq_ignore_ascii_case("radio"))
            }
            "option" => {
                e.is_checked() || {
                    let select = std::iter::successors(doc.parent(n), |&p| doc.parent(p)).find(|&p| doc.is_html(p, "select"));
                    select.is_some_and(|s| !doc.is_list_box(s) && doc.selected_option(s) == Some(n))
                }
            }
            _ => false,
        },
        Simple::Active => ctx.active.contains(&n),
        Simple::Focus => ctx.focused == Some(n),
        Simple::FocusVisible => ctx.focus_visible && ctx.focused == Some(n),
        Simple::FocusWithin => ctx.focused.is_some_and(|f| std::iter::successors(Some(f), |&p| doc.parent(p)).any(|p| p == n)),
        Simple::Target => ctx.target == Some(n),
        Simple::Indeterminate => e.state.indeterminate || (e.is_html("progress") && e.attr("value").is_none()),
        Simple::PlaceholderShown => {
            (e.is_html("input") || e.is_html("textarea")) && e.attr("placeholder").is_some() && doc.control_value(n).is_empty()
        }
        Simple::Required => is_form_control(e) && e.attr("required").is_some(),
        Simple::ReadWrite => {
            let editable = e.attr("contenteditable").is_some_and(|v| !v.eq_ignore_ascii_case("false"));
            let field = e.is_html("textarea") || (e.is_html("input") && !is_push_control(e));
            editable || (field && e.attr("readonly").is_none() && e.attr("disabled").is_none())
        }
        Simple::Layer(l) => e.state.layer == *l,
        Simple::Open => matches!(e.name.as_str(), "details" | "dialog") && e.attr("open").is_some(),
        Simple::Enabled => is_form_control(e) && !is_disabled(doc, n),
        Simple::Disabled => is_form_control(e) && is_disabled(doc, n),
        Simple::Hover => ctx.hovered.contains(&n),
        Simple::Nth {
            a,
            b,
            from_end,
            of_type,
        } => {
            if let Some(l) = &ctx.log {
                l.order(doc.parent(n));
            }
            let i = sibling_index(doc, n, e, *from_end, *of_type) - b;
            if *a == 0 {
                i == 0
            } else {
                i % a == 0 && i / a >= 0
            }
        }
        Simple::OnlyOfType => {
            if let Some(l) = &ctx.log {
                l.order(doc.parent(n));
            }
            sibling_index(doc, n, e, false, true) == 1 && sibling_index(doc, n, e, true, true) == 1
        }
        Simple::Lang(want) => {
            let mut cur = Some(n);
            while let Some(m) = cur {
                if let Some(l) = doc.attr(m, "lang") {
                    let hit = l.get(..want.len()).is_some_and(|p| p.eq_ignore_ascii_case(want));
                    return hit && matches!(l.as_bytes().get(want.len()), None | Some(b'-'));
                }
                cur = parent_element(doc, m);
            }
            false
        }
        Simple::Not(l) => !l
            .iter()
            .any(|s| s.pseudo.is_none() && s.matches(doc, n, ctx)),
        Simple::Is(l) | Simple::Where(l) => l
            .iter()
            .any(|s| s.pseudo.is_none() && s.matches(doc, n, ctx)),
        Simple::Has(l) => {
            let on = matches_any_has(l, doc, n, ctx);
            if let Some(log) = &ctx.log {
                log.has(n, l, on);
            }
            on
        }
        Simple::Scope => ctx
            .scope
            .get()
            .map_or_else(|| doc.document_element() == Some(n), |s| s == n),
        Simple::Slotted(l) => l.iter().any(|s| s.matches(doc, n, ctx)),
        Simple::Part(names) => {
            let own = e.attr("part").unwrap_or("");
            names.iter().all(|p| own.split_ascii_whitespace().any(|o| o == &**p))
        }
        Simple::Defined => {
            e.ns != Namespace::Html || !(e.name.contains('-') || e.attr("is").is_some()) || ctx.upgraded.contains(&n)
        }
        Simple::Host(_) | Simple::HostContext(_) | Simple::Never => false,
    }
}

pub(crate) fn matches_any_has(
    l: &[(Combinator, Selector)],
    doc: &Document,
    n: NodeId,
    ctx: &MatchContext,
) -> bool {
    l.iter().any(|(c, s)| matches_has(*c, s, doc, n, ctx))
}

fn matches_has(c: Combinator, s: &Selector, doc: &Document, n: NodeId, ctx: &MatchContext) -> bool {
    let following = || {
        let sib = doc.parent(n).map(|p| doc.children(p)).unwrap_or(&[]);
        let i = sib.iter().position(|&x| x == n).map_or(sib.len(), |i| i + 1);
        sib[i..].iter().copied().filter(|&x| doc.element(x).is_some())
    };
    match c {
        Combinator::Slot | Combinator::Part => false,
        Combinator::Descendant => doc.descendants(n).skip(1).any(|d| s.matches(doc, d, ctx)),
        // Multi-compound arguments may match on deeper descendants of the child.
        Combinator::Child if s.compounds.len() == 1 => doc.children(n).iter().any(|&d| s.matches(doc, d, ctx)),
        Combinator::Child => doc.descendants(n).skip(1).any(|d| s.matches(doc, d, ctx)),
        Combinator::NextSibling => following().next().is_some_and(|d| s.matches(doc, d, ctx)),
        Combinator::LaterSibling => following().any(|d| s.matches(doc, d, ctx)),
    }
}

fn attr_matches(op: AttrOp, v: &str, want: &str) -> bool {
    match op {
        AttrOp::Exists => true,
        AttrOp::Equals => v == want,
        AttrOp::Includes => !want.is_empty() && v.split_ascii_whitespace().any(|x| x == want),
        AttrOp::DashMatch => v.strip_prefix(want).is_some_and(|r| r.is_empty() || r.starts_with('-')),
        AttrOp::Prefix => !want.is_empty() && v.starts_with(want),
        AttrOp::Suffix => !want.is_empty() && v.ends_with(want),
        AttrOp::Substring => !want.is_empty() && v.contains(want),
    }
}

pub fn is_link(e: &Element) -> bool {
    e.ns == Namespace::Html && matches!(e.name.as_str(), "a" | "area") && e.attr("href").is_some()
}

fn is_form_control(e: &Element) -> bool {
    e.ns == Namespace::Html
        && matches!(
            e.name.as_str(),
            "button" | "input" | "select" | "textarea" | "optgroup" | "option" | "fieldset"
        )
}

/// Inputs that do not take text.
fn is_push_control(e: &Element) -> bool {
    let ty = e.attr("type").unwrap_or("text").to_ascii_lowercase();
    matches!(
        ty.as_str(),
        "checkbox" | "radio" | "submit" | "reset" | "button" | "image" | "hidden" | "file" | "range" | "color"
    )
}

/// Disabled directly, or by a surrounding fieldset (except in its legend).
pub fn is_disabled(doc: &Document, n: NodeId) -> bool {
    if doc.attr(n, "disabled").is_some() {
        return true;
    }
    let mut child = n;
    while let Some(p) = doc.parent(child) {
        if doc.is_html(p, "fieldset") && doc.attr(p, "disabled").is_some() {
            let legend = doc.children(p).iter().copied().find(|&c| doc.is_html(c, "legend"));
            if legend != Some(child) {
                return true;
            }
        }
        if doc.is_html(p, "optgroup") && doc.is_html(n, "option") && doc.attr(p, "disabled").is_some() {
            return true;
        }
        child = p;
    }
    false
}

/// 1-based position among element siblings.
fn sibling_index(doc: &Document, n: NodeId, e: &Element, from_end: bool, of_type: bool) -> i32 {
    let Some(p) = doc.parent(n) else { return 1 };
    let counts = |&&s: &&NodeId| {
        doc.element(s).is_some_and(|o| !of_type || (o.name == e.name && o.ns == e.ns))
    };
    let kids = doc.children(p);
    let before = if from_end {
        kids.iter().rev().take_while(|&&s| s != n).filter(counts).count()
    } else {
        kids.iter().take_while(|&&s| s != n).filter(counts).count()
    };
    before as i32 + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::tokenize;

    #[test]
    fn specificity() {
        let sp = |s: &str| parse_list(&tokenize(s), None).unwrap()[0].specificity;
        assert_eq!(sp("#a .b.c > p::before"), pack(1, 2, 2));
        assert_eq!(sp(":is(#x, .y) a:where(#z)"), pack(1, 0, 1));
        assert_eq!(sp("li:nth-child(2n+1):not(.k)"), pack(0, 2, 1));
    }

    #[test]
    fn nth_syntax() {
        let n = |s: &str| parse_nth(&tokenize(s));
        assert_eq!(n("2n+1"), Some((2, 1)));
        assert_eq!(n("2n + 1"), Some((2, 1)));
        assert_eq!(n("-n+3"), Some((-1, 3)));
        assert_eq!(n("n"), Some((1, 0)));
        assert_eq!(n("3n-2"), Some((3, -2)));
        assert_eq!(n("odd"), Some((2, 1)));
        assert_eq!(n("5"), Some((0, 5)));
        assert_eq!(n("x"), None);
    }

    #[test]
    fn invalid_selectors_are_rejected() {
        for s in ["", "a >", "> a", "a,,b", ".1a", "a:bogus", "a[", "::before b"] {
            assert!(parse_list(&tokenize(s), None).is_none(), "{s:?} should be invalid");
        }
    }
}
