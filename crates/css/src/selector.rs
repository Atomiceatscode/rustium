//! Selector parsing, specificity and matching (Selectors Level 4 subset).

use crate::parser::trim;
use crate::tokenizer::Token;
use rustium_dom::{Document, Element, Namespace, NodeData, NodeId, QuirksMode};
use rustium_dom::quick::HashSet;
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

#[derive(Clone, Debug, PartialEq)]
pub enum AttrSpace {
    None,
    Any,
    Named(Rc<str>),
}

/// Whether the case of an attribute's value matters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    Kept,
    Ignored,
    /// Ignored on elements of HTML.
    Html,
}

/// A name with its hash.
#[derive(Clone, PartialEq)]
pub struct Word {
    pub text: Rc<str>,
    pub hash: u32,
}
impl std::fmt::Debug for Word {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.text.fmt(f)
    }
}
impl std::ops::Deref for Word {
    type Target = Rc<str>;
    fn deref(&self) -> &Rc<str> {
        &self.text
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Simple {
    /// One of [`carousel`], and whether it should be so.
    Carousel(u8, bool),
    Universal,
    Type(Rc<str>),
    Id(Rc<str>),
    Class(Word),
    /// The namespace that the element is in, if any.
    Space(Option<Rc<str>>),
    Attr { space: AttrSpace, name: Rc<str>, op: AttrOp, value: Rc<str>, case: Case },
    Root,
    Empty,
    Link,
    AnyLink,
    Visited,
    Checked,
    Enabled,
    Disabled,
    Hover,
    /// `:nth-child(an+b)` and friends.
    Nth { a: i32, b: i32, from_end: bool, of_type: bool, of: Option<Rc<[Selector]>> },
    OnlyOfType,
    Lang(Rc<[Rc<str>]>),
    /// `:dir()`, true for right to left.
    Dir(bool),
    /// A heading of one of the levels, or of any.
    Heading(Option<Rc<[i32]>>),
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
    /// `:required`, or `:optional` if false.
    Required(bool),
    Default,
    ReadWrite,
    Open,
    /// A popover (1) or modal dialog (2) that is shown.
    Layer(u8),
    Interest(u8),
    /// One of [`state`].
    State(u32),
    /// `:state()` of a custom element.
    Custom(Rc<str>),
    /// What `:has()` is asked about, at the left end of its selectors.
    Anchor,
    /// The element that `querySelector` or `matches` was called on.
    Scope,
    /// The host of the shadow tree that the rule belongs to.
    Host(Option<Rc<[Selector]>>),
    HostContext(Rc<[Selector]>),
    /// The argument of `::slotted()`.
    Slotted(Rc<[Selector]>),
    Part(Rc<[Rc<str>]>),
    /// A part of a view transition: which of [`TRANSITIONS`], its name and classes.
    Transition(usize, Option<Rc<str>>, Rc<[Rc<str>]>),
    /// The document element during a view transition, maybe only one of some types.
    Moving(Option<Rc<[Rc<str>]>>),
    /// A cue of a video, or something inside of one ([`CUE`]).
    Cue(Option<Rc<[Selector]>>),
    /// What a `<select>` looks like: bits of [`rustium_dom::Element::look`].
    Look(u8),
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
    Checkmark,
    PickerIcon,
    /// The picture on a button that asks for a permission.
    PermissionIcon,
    /// The text that the address points at.
    TargetText,
    /// What the page is searched for, and mistakes in it. Nothing is ever
    /// highlighted in these ways, but styles tell of them.
    SearchText,
    SpellingError,
    GrammarError,
    /// `::highlight()` with the number of its name, or zero for `*`.
    Highlight(u32),
    /// `::scroll-button()` for a side: that of the box from the top one
    /// clockwise, then where blocks start and end and where lines do, and
    /// at last `*`.
    ScrollButton(u8),
    ScrollMarkerGroup,
    ScrollMarker,
    /// `::column`, and `::column::scroll-marker` for one of the columns.
    Column,
    ColumnMarker(u16),
}

impl PseudoElement {
    /// Those with a style in a [`crate::StyleTree`].
    pub const STYLED: [PseudoElement; 18] = [
        PseudoElement::Before,
        PseudoElement::After,
        PseudoElement::Marker,
        PseudoElement::Placeholder,
        PseudoElement::FirstLetter,
        PseudoElement::FirstLine,
        PseudoElement::Selection,
        PseudoElement::Backdrop,
        PseudoElement::FileButton,
        PseudoElement::Checkmark,
        PseudoElement::PickerIcon,
        PseudoElement::PermissionIcon,
        PseudoElement::ScrollButton(0),
        PseudoElement::ScrollButton(1),
        PseudoElement::ScrollButton(2),
        PseudoElement::ScrollButton(3),
        PseudoElement::ScrollMarkerGroup,
        PseudoElement::ScrollMarker,
    ];
    /// The buttons in the order that they are shown in.
    pub const BUTTONS: [PseudoElement; 4] =
        [PseudoElement::ScrollButton(0), PseudoElement::ScrollButton(3), PseudoElement::ScrollButton(1), PseudoElement::ScrollButton(2)];

    /// Whether it is some text that looks different.
    pub fn is_highlight(self) -> bool {
        use PseudoElement::*;
        matches!(self, Selection | TargetText | SearchText | SpellingError | GrammarError | Highlight(_))
    }
    /// The buttons and markers for scrolling by their names, with the colons.
    pub fn carousel(name: &str) -> Option<PseudoElement> {
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "::scroll-marker" => Some(PseudoElement::ScrollMarker),
            "::scroll-marker-group" => Some(PseudoElement::ScrollMarkerGroup),
            "::column" => Some(PseudoElement::Column),
            _ => {
                let side = name.strip_prefix("::scroll-button(")?.strip_suffix(')')?.trim();
                SCROLL_SIDES.iter().position(|s| *s == side).map(|i| PseudoElement::ScrollButton(i as u8))
            }
        }
    }
    /// The same with the side that is meant where text runs in some way.
    pub fn on_side(self, course: crate::flow::Course) -> PseudoElement {
        match self {
            PseudoElement::ScrollButton(s @ 4..=7) => {
                let sides = if s < 6 { course.block_sides() } else { course.inline_sides() };
                PseudoElement::ScrollButton(sides[s as usize % 2] as u8)
            }
            p => p,
        }
    }
}

/// What there can be buttons for.
const SCROLL_SIDES: [&str; 8] = ["up", "right", "down", "left", "block-start", "block-end", "inline-start", "inline-end"];
/// Rules for all of them.
pub const ANY_SIDE: PseudoElement = PseudoElement::ScrollButton(8);

/// States of the pseudo-elements for scrolling, and of links that do the
/// same ([`Simple::Carousel`]).
pub mod carousel {
    pub const CURRENT: u8 = 1;
    pub const BEFORE: u8 = 1 << 1;
    pub const AFTER: u8 = 1 << 2;
    pub const HOVER: u8 = 1 << 3;
    pub const ACTIVE: u8 = 1 << 4;
    pub const FOCUS: u8 = 1 << 5;
    pub const FOCUS_VISIBLE: u8 = 1 << 6;
    pub const ENABLED: u8 = 1 << 7;
}

/// What is known about the buttons, markers and links for scrolling. What
/// is about a link has no pseudo-element.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Carousels {
    /// How many columns there are in elements whose columns have markers.
    pub columns: rustium_dom::quick::HashMap<NodeId, u16>,
    pub states: rustium_dom::quick::HashMap<(NodeId, Option<PseudoElement>), u8>,
}

/// Compound selectors are stored right to left. Each entry carries the
/// combinator that links it to the entry on its left (the next one).
#[derive(Clone, Debug, PartialEq)]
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
    /// The element that a `:has()` is being tried for.
    pub anchor: std::cell::Cell<Option<NodeId>>,
    /// Custom elements that have been upgraded.
    pub upgraded: Rc<HashSet<NodeId>>,
    /// Notes what matching depends on.
    pub log: Option<Rc<crate::restyle::Log>>,
    pub carousels: Rc<Carousels>,
    /// The pseudo-element that rules are being found for.
    pub part: std::cell::Cell<Option<PseudoElement>>,
    /// Whether the user has been where a link goes, if they have been anywhere.
    pub visited: Option<Visited>,
    /// Rules are being found for what is in a visited link, which must stay
    /// unknown to the page.
    pub within_visited: std::cell::Cell<bool>,
}

type Visited = Rc<dyn Fn(&Document, NodeId) -> bool>;

fn pack(a: u32, b: u32, c: u32) -> u32 {
    (a.min(1023) << 20) | (b.min(1023) << 10) | c.min(1023)
}

/// The names that `@namespace` rules have given to namespaces.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Namespaces {
    pub default: Option<Rc<str>>,
    pub prefixes: Vec<(Rc<str>, Rc<str>)>,
}

impl Namespaces {
    /// Adds what an `@namespace` rule says; nothing if that is invalid.
    pub fn add(&mut self, prelude: &[Token]) -> Option<()> {
        let (prefix, uri) = namespace_rule(prelude)?;
        match prefix {
            Some(p) => {
                self.prefixes.retain(|(n, _)| *n != p);
                self.prefixes.push((p, uri));
            }
            None => self.default = Some(uri),
        }
        Some(())
    }
    fn get(&self, prefix: &str) -> Option<&Rc<str>> {
        self.prefixes.iter().find(|(p, _)| &**p == prefix).map(|(_, u)| u)
    }
}

/// The prefix and the namespace of an `@namespace` rule.
pub fn namespace_rule(prelude: &[Token]) -> Option<(Option<Rc<str>>, Rc<str>)> {
    let t: Vec<&Token> = prelude.iter().filter(|t| **t != Token::Whitespace).collect();
    let (prefix, rest) = match &t[..] {
        [Token::Ident(p), rest @ ..] => (Some(p.clone()), rest),
        rest => (None, rest),
    };
    match rest {
        [Token::String(u) | Token::Url(u)] => Some((prefix, u.clone())),
        [Token::Function(f), Token::String(u), Token::CloseParen] if &**f == "url" => Some((prefix, u.clone())),
        _ => None,
    }
}

/// What the meaning of a selector depends on.
#[derive(Clone, Copy)]
pub struct Around<'a> {
    /// The selector list of the enclosing rule, for nesting.
    pub parent: Option<&'a Rc<[Selector]>>,
    pub namespaces: &'a Namespaces,
}

/// What a compound selector is about at the cursor.
#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Element,
    Part,
    Slotted,
    Scrollbar,
    /// `::view-transition`, and those inside of it.
    Transition,
    TransitionPart,
    /// Highlights, and `::search-text`.
    Highlight,
    Found,
    /// `::scroll-button()`, and `::scroll-marker` or the group of those.
    ScrollButton,
    ScrollMarker,
    /// Any other pseudo-element.
    Pseudo,
}

#[derive(Clone, Copy)]
struct Env<'a> {
    around: Around<'a>,
    /// Whether the text of the selector is wanted.
    show: bool,
    in_has: bool,
    /// Inside of a functional pseudo-class.
    inside: bool,
    /// Only one compound selector may be there.
    flat: bool,
    stage: Stage,
}

struct Parser<'a> {
    t: &'a [Token],
    p: usize,
    env: Env<'a>,
    /// The selector as CSSOM shows it.
    out: String,
    /// A forgiving list had something invalid in it.
    dropped: bool,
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
    parse_in(t, Around { parent, namespaces: &Namespaces::default() })
}

pub fn parse_in(t: &[Token], around: Around) -> Option<Vec<Selector>> {
    parse_all(t, around, false).map(|(l, ..)| l)
}

/// The canonical text of a selector list, and whether all in it is valid,
/// also what may be dropped.
pub fn text(t: &[Token], around: Around) -> Option<(String, bool)> {
    parse_all(t, around, true).map(|(_, t, dropped)| (t, !dropped))
}

fn parse_all(t: &[Token], around: Around, show: bool) -> Option<(Vec<Selector>, String, bool)> {
    if t.iter().any(|t| matches!(t, Token::BadString | Token::BadUrl)) {
        return None;
    }
    let env = Env { around, show, in_has: false, inside: false, flat: false, stage: Stage::Element };
    let (mut all, mut text, mut dropped) = (Vec::new(), String::new(), false);
    let in_scope = around.parent.is_some_and(|p| is_scope_itself(p));
    for part in split_commas(t) {
        let mut p = Parser::new(part, env);
        p.skip_ws();
        let leading = p.combinator();
        let mut sel = p.selector()?;
        if p.p != part.len() {
            return None;
        }
        let named = |w: &[Token]| matches!(w, [Token::Colon, Token::Ident(n)] if n.eq_ignore_ascii_case("scope"));
        let explicit = part.contains(&Token::Delim('&'));
        let nests = explicit || in_scope && part.windows(2).any(named);
        if show {
            if !text.is_empty() {
                text += ", ";
            }
            if leading.is_some_and(|c| c != Combinator::Descendant) || around.parent.is_some() && !in_scope && !explicit {
                text += "&";
                text += combinator_text(leading.unwrap_or(Combinator::Descendant));
            }
            text += &p.out;
        }
        dropped |= p.dropped;
        match around.parent {
            // Nested selectors without `&` are relative to the parent rule.
            Some(par) if leading.is_some() || !nests => {
                sel.compounds.last_mut()?.1 = leading.unwrap_or(Combinator::Descendant);
                sel.compounds.push((vec![Simple::Is(par.clone())], Combinator::Descendant));
                sel.specificity += max_specificity(par);
            }
            None if leading.is_some() => return None,
            _ => {}
        }
        all.push(sel);
    }
    Some((all, text, dropped))
}

/// The pseudo-element that a text names, for `getComputedStyle()`: nothing if
/// it is invalid, and nothing inside for one that no page can see.
pub fn pseudo_element(t: &[Token]) -> Option<Option<PseudoElement>> {
    let spaces = Namespaces::default();
    let mut l = parse_in(t, Around { parent: None, namespaces: &spaces })?;
    let s = l.pop().filter(|_| l.is_empty() && !t.iter().take_while(|t| !matches!(t, Token::Function(_))).any(|t| *t == Token::Whitespace) && t.last() != Some(&Token::Whitespace))?;
    let alone = |l: &[Simple]| matches!(l, [] | [Simple::Never]);
    let part = s.subject().is_empty() || matches!(t, [Token::Colon, Token::Colon, ..]);
    (part && matches!(&s.compounds[..], [(l, _)] if alone(l))).then_some(s.pseudo)
}

fn combinator_text(c: Combinator) -> &'static str {
    match c {
        Combinator::Child => " > ",
        Combinator::NextSibling => " + ",
        Combinator::LaterSibling => " ~ ",
        _ => " ",
    }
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
pub(crate) fn parse_related(t: &[Token], around: Around) -> Option<Rc<[Selector]>> {
    let env = Env { around, show: false, in_has: false, inside: false, flat: false, stage: Stage::Element };
    split_commas(t).into_iter().map(|t| Parser::new(t, env).whole()).collect()
}

/// A selector for what is in a cue, where `:root` is all of the cue.
fn in_cue(s: &Selector) -> Selector {
    let list = |l: &Rc<[Selector]>| l.iter().map(in_cue).collect();
    let simple = |s: &Simple| match s {
        Simple::Root => Simple::Cue(None),
        Simple::Is(l) => Simple::Is(list(l)),
        Simple::Where(l) => Simple::Where(list(l)),
        Simple::Not(l) => Simple::Not(list(l)),
        s => s.clone(),
    };
    Selector { compounds: s.compounds.iter().map(|(l, c)| (l.iter().map(simple).collect(), *c)).collect(), ..s.clone() }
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

fn max_specificity(l: &[Selector]) -> u32 {
    l.iter().map(|s| s.specificity).max().unwrap_or(0)
}

/// The `part` of everything that is made for the cues of a video, and the
/// name of the element around one.
pub const CUE: &str = "-rustium-cue";
pub const CUE_ROOT: &str = "x-rustium-cue";

/// The `part` of what `::picker(select)` stands for.
pub const PICKER: &str = "-rustium-picker";

/// The `part` of what is made for a view transition, whose `kind` says which
/// of [`TRANSITIONS`] it is.
pub const TRANSITION: &str = "-rustium-transition";
pub const TRANSITIONS: [&str; 6] = [
    "view-transition", "view-transition-group", "view-transition-image-pair", "view-transition-old", "view-transition-new",
    "view-transition-group-children",
];

/// What is between the classes that an element of a transition has.
pub const TRANSITION_GAP: char = '\u{1}';

/// What a selector for a part of a view transition asks for: the kind, the
/// name if it is not `*`, and classes.
pub fn transition_part(t: &[Token]) -> Option<(usize, Option<Rc<str>>)> {
    let l = parse_list(t, None)?;
    let [s] = &l[..] else { return None };
    match s.subject() {
        [Simple::Transition(k, name, classes)] if s.compounds.len() == 2 && s.compounds[1].0.is_empty() && classes.is_empty() && (*k == 0 || name.is_some()) => Some((*k, name.clone())),
        _ => None,
    }
}

/// Pseudo-elements that exist but that no page can see here.
const UNSEEN: &[&str] = &[
    "details-content",
];

/// States that the engine keeps up to date for elements ([`Simple::State`]).
pub mod state {
    pub const VALID: u32 = 1;
    pub const INVALID: u32 = 1 << 1;
    pub const USER_VALID: u32 = 1 << 2;
    pub const USER_INVALID: u32 = 1 << 3;
    pub const IN_RANGE: u32 = 1 << 4;
    pub const OUT_OF_RANGE: u32 = 1 << 5;
    /// Those that follow from the values of controls.
    pub const VALIDITY: u32 = (1 << 6) - 1;
    pub const PLAYING: u32 = 1 << 6;
    pub const PAUSED: u32 = 1 << 7;
    pub const MUTED: u32 = 1 << 8;
    pub const SEEKING: u32 = 1 << 9;
    pub const STALLED: u32 = 1 << 10;
    pub const BUFFERING: u32 = 1 << 11;
    pub const FULLSCREEN: u32 = 1 << 12;
    /// What a cue says before and after the present time.
    pub const PAST: u32 = 1 << 13;
    pub const FUTURE: u32 = 1 << 14;
    /// The video that is a picture in a picture.
    pub const FLOATING: u32 = 1 << 15;
}

impl<'a> Parser<'a> {
    fn new(t: &'a [Token], env: Env<'a>) -> Self {
        Parser { t, p: 0, env, out: String::new(), dropped: false }
    }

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

    fn put(&mut self, text: &str) {
        if self.env.show {
            self.out += text;
        }
    }
    /// Adds an identifier to the text.
    fn put_name(&mut self, before: &str, name: &str) {
        if self.env.show {
            self.out += before;
            self.out += &crate::cssom::escape(name);
        }
    }
    fn put_string(&mut self, s: &str) {
        if self.env.show {
            self.out += &crate::cssom::quoted(s);
        }
    }
    fn put_tokens(&mut self, t: &[Token]) {
        if self.env.show {
            self.out += &crate::cssom::serialize("", trim(t));
        }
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

    /// The one selector that all tokens make.
    fn whole(&mut self) -> Option<Selector> {
        self.skip_ws();
        let s = self.selector()?;
        (self.p == self.t.len()).then_some(s)
    }

    fn selector(&mut self) -> Option<Selector> {
        let mut compounds: Vec<(Vec<Simple>, Combinator)> = Vec::new();
        let mut pseudo = None;
        let mut spec = 0;
        let mut comb = Combinator::Descendant;
        let outer = self.env.stage;
        loop {
            let mut simples = self.compound(&mut pseudo, &mut spec)?;
            // What a pseudo-element selects is related to the rest like
            // another element.
            let special = simples.iter().position(|s| matches!(s, Simple::Slotted(_) | Simple::Part(_) | Simple::Transition(..) | Simple::Cue(_)));
            if let Some(i) = special {
                let after = simples.split_off(i);
                compounds.push((simples, comb));
                let link = if matches!(after[0], Simple::Part(_) | Simple::Transition(..) | Simple::Cue(_)) { Combinator::Part } else { Combinator::Slot };
                compounds.push((after, link));
            } else {
                compounds.push((simples, comb));
            }
            match self.combinator() {
                Some(c) if self.env.stage == Stage::Element && !self.env.flat => {
                    comb = c;
                    self.put(combinator_text(c));
                }
                Some(_) => return None,
                None => break,
            }
        }
        if self.env.inside && self.env.stage != outer {
            return None;
        }
        // Stored left to right with the combinator on the left; flip so each
        // entry's combinator still describes the link to its left neighbour.
        compounds.reverse();
        Some(Selector { compounds, pseudo, specificity: spec })
    }

    /// Parses what a name can start with: `ns|`, `*|` or `|`. Returns nothing
    /// for a mere name and an error for an unknown prefix.
    fn prefix(&mut self) -> Result<Option<Space>, ()> {
        let bar = |i: usize| self.t.get(i) == Some(&Token::Delim('|'));
        let named = |i: usize| matches!(self.t.get(i), Some(Token::Ident(_) | Token::Delim('*')));
        match self.peek() {
            Some(Token::Delim('|')) if named(self.p + 1) => {
                self.p += 1;
                Ok(Some(Space::None))
            }
            Some(Token::Delim('*')) if bar(self.p + 1) && named(self.p + 2) => {
                self.p += 2;
                Ok(Some(Space::Any))
            }
            Some(Token::Ident(n)) if bar(self.p + 1) && named(self.p + 2) => {
                self.p += 2;
                let uri = self.env.around.namespaces.get(n).ok_or(())?;
                Ok(Some(Space::Named(n.clone(), uri.clone())))
            }
            _ => Ok(None),
        }
    }

    /// A type selector with its namespace, which is the default one for
    /// whatever has none.
    fn kind(&mut self, out: &mut Vec<Simple>, spec: &mut u32) -> Option<()> {
        let default = self.env.around.namespaces.default.clone();
        let space = self.prefix().ok()?;
        let name = match self.peek() {
            Some(Token::Ident(n)) => Some(n),
            Some(Token::Delim('*')) => None,
            _ if space.is_some() => return None,
            _ => {
                if let Some(d) = default.filter(|_| !self.env.inside) {
                    out.push(Simple::Space(Some(d)));
                }
                return Some(());
            }
        };
        self.p += 1;
        let mut shown = false;
        match space {
            None => out.extend(default.map(|d| Simple::Space(Some(d)))),
            Some(Space::Any) => {
                shown = default.is_some();
                self.put(if shown { "*|" } else { "" });
            }
            Some(Space::None) => {
                shown = true;
                self.put("|");
                out.push(Simple::Space(None));
            }
            Some(Space::Named(p, uri)) => {
                shown = default.as_ref() != Some(&uri);
                if shown {
                    self.put_name("", &p);
                    self.put("|");
                }
                out.push(Simple::Space(Some(uri)));
            }
        }
        match name {
            Some(n) => {
                *spec += 1;
                out.push(Simple::Type(n.clone()));
                self.put_name("", n);
            }
            None => {
                out.push(Simple::Universal);
                // Not needed before anything else.
                let more = matches!(self.peek(), Some(Token::Hash(..) | Token::Delim('.' | '&') | Token::OpenSquare | Token::Colon));
                if !more || shown {
                    self.put("*");
                }
            }
        }
        Some(())
    }

    fn compound(&mut self, pseudo: &mut Option<PseudoElement>, spec: &mut u32) -> Option<Vec<Simple>> {
        let mut out = Vec::new();
        let start = self.p;
        if self.env.stage == Stage::Element {
            self.kind(&mut out, spec)?;
        }
        while let Some(t) = self.peek() {
            if self.env.stage != Stage::Element && !matches!(t, Token::Colon) {
                break;
            }
            match t {
                Token::Delim('&') => {
                    self.p += 1;
                    self.put("&");
                    match self.env.around.parent {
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
                    self.put_name("#", n);
                    out.push(Simple::Id(n.clone()));
                }
                Token::Delim('.') => {
                    let Some(Token::Ident(n)) = self.t.get(self.p + 1) else { return None };
                    self.p += 2;
                    *spec += pack(0, 1, 0);
                    self.put_name(".", n);
                    out.push(Simple::Class(Word { hash: rustium_dom::name_hash(rustium_dom::CLASS, n), text: n.clone() }));
                }
                Token::OpenSquare => {
                    let end = self.block_end();
                    let inner = self.t.get(self.p + 1..end)?;
                    self.p = (end + 1).min(self.t.len());
                    *spec += pack(0, 1, 0);
                    out.push(self.attribute(inner)?);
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

    fn attribute(&mut self, t: &'a [Token]) -> Option<Simple> {
        let mut p = Parser::new(t, self.env);
        p.skip_ws();
        let space = p.prefix().ok()?;
        let Some(Token::Ident(name)) = p.peek() else { return None };
        p.p += 1;
        self.put("[");
        let space = match space {
            None | Some(Space::None) => AttrSpace::None,
            Some(Space::Any) => {
                self.put("*|");
                AttrSpace::Any
            }
            Some(Space::Named(n, uri)) => {
                self.put_name("", &n);
                self.put("|");
                AttrSpace::Named(uri)
            }
        };
        self.put_name("", name);
        p.skip_ws();
        let rest = &p.t[p.p..];
        let name = name.clone();
        if rest.is_empty() {
            self.put("]");
            return Some(Simple::Attr { space, name, op: AttrOp::Exists, value: "".into(), case: Case::Kept });
        }
        let (op, sign, used) = match rest {
            [Token::Delim('='), ..] => (AttrOp::Equals, "=", 1),
            [Token::Delim(c), Token::Delim('='), ..] => {
                let (op, sign) = match c {
                    '~' => (AttrOp::Includes, "~="),
                    '|' => (AttrOp::DashMatch, "|="),
                    '^' => (AttrOp::Prefix, "^="),
                    '$' => (AttrOp::Suffix, "$="),
                    '*' => (AttrOp::Substring, "*="),
                    _ => return None,
                };
                (op, sign, 2)
            }
            _ => return None,
        };
        let rest: Vec<&Token> = rest[used..].iter().filter(|t| **t != Token::Whitespace).collect();
        let Some(Token::Ident(value) | Token::String(value)) = rest.first() else { return None };
        self.put(sign);
        self.put_string(value);
        let case = match rest[1..] {
            [] if space == AttrSpace::None && is_caseless(&name) => Case::Html,
            [] => Case::Kept,
            [t] if t.is_ident("i") => {
                self.put(" i");
                Case::Ignored
            }
            [t] if t.is_ident("s") => {
                self.put(" s");
                Case::Kept
            }
            _ => return None,
        };
        self.put("]");
        Some(Simple::Attr { space, name, op, value: value.clone(), case })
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

    /// A list of selectors in a function. A forgiving one drops what is
    /// invalid.
    fn list(&mut self, t: &'a [Token], forgiving: bool) -> Option<Rc<[Selector]>> {
        let mut out = Vec::new();
        let empty = t.iter().all(|t| *t == Token::Whitespace);
        for (i, part) in split_commas(t).into_iter().enumerate() {
            if i > 0 {
                self.put(", ");
            }
            let mut p = Parser::new(part, Env { inside: true, ..self.env });
            match p.whole() {
                Some(s) => {
                    self.put(&p.out);
                    self.dropped |= p.dropped;
                    out.push(s);
                }
                None if forgiving => {
                    self.dropped |= !empty;
                    self.put_tokens(part);
                }
                None => return None,
            }
        }
        Some(out.into())
    }

    /// One compound selector in a function.
    fn one(&mut self, t: &'a [Token]) -> Option<Rc<[Selector]>> {
        let was = std::mem::replace(&mut self.env.flat, true);
        let l = self.list(t, false)?;
        self.env.flat = was;
        (l.len() == 1).then_some(l)
    }

    fn pseudo_element(&mut self, name: &str, out: &mut Vec<Simple>, pseudo: &mut Option<PseudoElement>, spec: &mut u32) -> Option<()> {
        let was = self.env.stage;
        if name == "cue" {
            if !matches!(was, Stage::Element | Stage::Part) {
                return None;
            }
            self.env.stage = Stage::Pseudo;
            *spec += 1;
            // No part is a video.
            out.push(if was == Stage::Part { Simple::Never } else { Simple::Cue(None) });
            self.put_name("::", name);
            return Some(());
        }
        let element = match name {
            "before" => Some(PseudoElement::Before),
            "after" => Some(PseudoElement::After),
            "marker" => Some(PseudoElement::Marker),
            "placeholder" | "-webkit-input-placeholder" => Some(PseudoElement::Placeholder),
            "first-letter" => Some(PseudoElement::FirstLetter),
            "first-line" => Some(PseudoElement::FirstLine),
            "selection" => Some(PseudoElement::Selection),
            "target-text" => Some(PseudoElement::TargetText),
            "search-text" => Some(PseudoElement::SearchText),
            "spelling-error" => Some(PseudoElement::SpellingError),
            "grammar-error" => Some(PseudoElement::GrammarError),
            "backdrop" => Some(PseudoElement::Backdrop),
            "file-selector-button" | "-webkit-file-upload-button" => Some(PseudoElement::FileButton),
            "checkmark" => Some(PseudoElement::Checkmark),
            "picker-icon" => Some(PseudoElement::PickerIcon),
            "permission-icon" => Some(PseudoElement::PermissionIcon),
            "scroll-marker" => Some(PseudoElement::ScrollMarker),
            "scroll-marker-group" => Some(PseudoElement::ScrollMarkerGroup),
            "column" => Some(PseudoElement::Column),
            "-webkit-scrollbar" => Some(PseudoElement::Scrollbar),
            "-webkit-scrollbar-thumb" => Some(PseudoElement::ScrollbarThumb),
            "-webkit-scrollbar-track" => Some(PseudoElement::ScrollbarTrack),
            n if n.starts_with("-webkit-") || UNSEEN.contains(&n) => None,
            "view-transition" if matches!(was, Stage::Element | Stage::Part) => {
                self.env.stage = Stage::Transition;
                *spec += 1;
                out.push(if was == Stage::Part { Simple::Never } else { Simple::Transition(0, None, Rc::from([])) });
                self.put_name("::", name);
                return Some(());
            }
            _ => return None,
        };
        self.env.stage = if name.starts_with("-webkit-scrollbar") { Stage::Scrollbar } else if name.starts_with("scroll-marker") {
            Stage::ScrollMarker
        } else if name == "search-text" {
            Stage::Found
        } else if element.is_some_and(PseudoElement::is_highlight) {
            Stage::Highlight
        } else {
            Stage::Pseudo
        };
        *spec += 1;
        match (was, element) {
            (Stage::Element | Stage::Part | Stage::Slotted, Some(e)) => *pseudo = Some(e),
            (Stage::Element | Stage::Part | Stage::Slotted, None) => out.push(Simple::Never),
            (Stage::Pseudo, Some(PseudoElement::ScrollMarker)) if *pseudo == Some(PseudoElement::Column) => *pseudo = Some(PseudoElement::ColumnMarker(0)),
            (Stage::Pseudo, Some(PseudoElement::Marker)) if matches!(pseudo, Some(PseudoElement::Before | PseudoElement::After)) => {
                out.push(Simple::Never)
            }
            _ => return None,
        }
        self.put_name("::", name);
        Some(())
    }

    fn pseudo(&mut self, out: &mut Vec<Simple>, pseudo: &mut Option<PseudoElement>, spec: &mut u32) -> Option<()> {
        let double = self.peek() == Some(&Token::Colon);
        if double {
            self.p += 1;
        }
        match self.peek()? {
            Token::Ident(n) => {
                self.p += 1;
                let name = n.to_ascii_lowercase();
                if double || matches!(name.as_str(), "before" | "after" | "first-letter" | "first-line") {
                    return self.pseudo_element(&name, out, pseudo, spec);
                }
                self.pseudo_class(&name, out, spec)
            }
            Token::Function(n) => {
                let name = n.to_ascii_lowercase();
                let end = self.block_end();
                let args = self.t.get(self.p + 1..end)?;
                self.p = (end + 1).min(self.t.len());
                if double {
                    self.element_function(&name, args, out, pseudo, spec)?;
                } else {
                    self.class_function(&name, args, out, spec)?;
                }
                self.put(")");
                Some(())
            }
            _ => None,
        }
    }

    fn pseudo_class(&mut self, name: &str, out: &mut Vec<Simple>, spec: &mut u32) -> Option<()> {
        use self::state::*;
        let acts = matches!(name, "hover" | "active" | "focus" | "focus-visible" | "focus-within");
        let order = matches!(
            name,
            "root" | "host" | "scope" | "empty" | "first-child" | "last-child" | "only-child" | "first-of-type"
                | "last-of-type" | "only-of-type"
        );
        *spec += pack(0, 1, 0);
        self.put_name(":", name);
        match self.env.stage {
            Stage::Element => {}
            Stage::Part if !order => {}
            Stage::Scrollbar | Stage::Pseudo if acts => {}
            Stage::ScrollButton | Stage::ScrollMarker => {
                use self::carousel::*;
                let marker = self.env.stage == Stage::ScrollMarker;
                out.push(match name {
                    "hover" => Simple::Carousel(HOVER, true),
                    "active" => Simple::Carousel(ACTIVE, true),
                    "focus" | "focus-within" => Simple::Carousel(FOCUS, true),
                    "focus-visible" => Simple::Carousel(FOCUS_VISIBLE, true),
                    "enabled" if !marker => Simple::Carousel(ENABLED, true),
                    "disabled" if !marker => Simple::Carousel(ENABLED, false),
                    "target-current" if marker => Simple::Carousel(CURRENT, true),
                    "target-before" if marker => Simple::Carousel(BEFORE, true),
                    "target-after" if marker => Simple::Carousel(AFTER, true),
                    _ => return None,
                });
                return Some(());
            }
            Stage::TransitionPart if name == "only-child" => {}
            Stage::Found if name == "current" => {
                out.push(Simple::Never);
                return Some(());
            }
            Stage::Scrollbar => {
                match name {
                    "enabled" | "vertical" => {}
                    "disabled" | "horizontal" | "decrement" | "increment" | "start" | "end" | "double-button"
                    | "single-button" | "no-button" | "corner-present" | "window-inactive" => out.push(Simple::Never),
                    _ => return None,
                }
                return Some(());
            }
            _ => return None,
        }
        let not = |s| Simple::Not(Rc::from([Selector { compounds: vec![(vec![s], Combinator::Descendant)], pseudo: None, specificity: 0 }]));
        let nth = |from_end, of_type| Simple::Nth { a: 0, b: 1, from_end, of_type, of: None };
        let simple = match name {
            "root" => Simple::Root,
            "host" => Simple::Host(None),
            "scope" => Simple::Scope,
            "empty" => Simple::Empty,
            "link" => Simple::Link,
            "any-link" | "-webkit-any-link" => Simple::AnyLink,
            "checked" => Simple::Checked,
            "enabled" => Simple::Enabled,
            "disabled" => Simple::Disabled,
            "hover" => Simple::Hover,
            "first-child" => nth(false, false),
            "last-child" => nth(true, false),
            "only-child" => {
                out.push(nth(false, false));
                nth(true, false)
            }
            "first-of-type" => nth(false, true),
            "last-of-type" => nth(true, true),
            "only-of-type" => Simple::OnlyOfType,
            "defined" => Simple::Defined,
            "active" => Simple::Active,
            "focus" => Simple::Focus,
            "focus-visible" => Simple::FocusVisible,
            "focus-within" => Simple::FocusWithin,
            "target" => Simple::Target,
            "indeterminate" => Simple::Indeterminate,
            "placeholder-shown" => Simple::PlaceholderShown,
            "required" => Simple::Required(true),
            "optional" => Simple::Required(false),
            "read-write" => Simple::ReadWrite,
            "read-only" => not(Simple::ReadWrite),
            "open" => Simple::Open,
            "-rustium-base" => Simple::Look(rustium_dom::BASE_SELECT),
            "-rustium-base-picker" => Simple::Look(rustium_dom::BASE_PICKER),
            "popover-open" => Simple::Layer(1),
            "modal" => Simple::Layer(2),
            "interest-source" => Simple::Interest(1),
            "interest-target" => Simple::Interest(2),
            "default" => Simple::Default,
            "heading" => Simple::Heading(None),
            "valid" => Simple::State(VALID),
            "invalid" => Simple::State(INVALID),
            "user-valid" => Simple::State(USER_VALID),
            "user-invalid" => Simple::State(USER_INVALID),
            "in-range" => Simple::State(IN_RANGE),
            "out-of-range" => Simple::State(OUT_OF_RANGE),
            "playing" => Simple::State(PLAYING),
            "paused" => Simple::State(PAUSED),
            "muted" => Simple::State(MUTED),
            "seeking" => Simple::State(SEEKING),
            "stalled" => Simple::State(STALLED),
            "buffering" => Simple::State(BUFFERING),
            "past" => Simple::State(PAST),
            "future" => Simple::State(FUTURE),
            "fullscreen" | "-webkit-full-screen" => Simple::Layer(3),
            "active-view-transition" => Simple::Moving(None),
            "picture-in-picture" => Simple::State(FLOATING),
            "visited" => Simple::Visited,
            "autofill" | "-webkit-autofill" | "volume-locked" => Simple::Never,
            "target-current" => Simple::Carousel(carousel::CURRENT, true),
            "target-before" => Simple::Carousel(carousel::BEFORE, true),
            "target-after" => Simple::Carousel(carousel::AFTER, true),
            _ => return None,
        };
        out.push(simple);
        Some(())
    }

    /// `::name(…)`, without what closes it.
    fn element_function(&mut self, name: &str, args: &'a [Token], out: &mut Vec<Simple>, pseudo: &mut Option<PseudoElement>, spec: &mut u32) -> Option<()> {
        let was = self.env.stage;
        let parted = was == Stage::Part && name.starts_with("view-transition-");
        if was != Stage::Element && !parted && !(name == "highlight" && matches!(self.env.stage, Stage::Part | Stage::Slotted)) && !(name == "scroll-button" && self.env.stage == Stage::Slotted) {
            return None;
        }
        *spec += 1;
        self.put_name("::", name);
        self.put("(");
        let words: Vec<&Rc<str>> = args.iter().filter_map(|t| if let Token::Ident(i) = t { Some(i) } else { None }).collect();
        let plain = !words.is_empty() && args.iter().all(|t| matches!(t, Token::Ident(_) | Token::Whitespace));
        match name {
            "slotted" => {
                let l = self.one(args)?;
                *spec += max_specificity(&l);
                self.env.stage = Stage::Slotted;
                out.push(Simple::Slotted(l));
            }
            "part" if plain => {
                self.env.stage = Stage::Part;
                words.iter().enumerate().for_each(|(i, w)| self.put_name(if i > 0 { " " } else { "" }, w));
                out.push(Simple::Part(words.into_iter().cloned().collect()));
            }
            "highlight" => {
                let kind = match trim(args) {
                    [Token::Ident(w)] => {
                        self.put_name("", w);
                        crate::highlight::highlight_number(w)
                    }
                    [Token::Delim('*')] => {
                        *spec -= 1;
                        self.put("*");
                        0
                    }
                    _ => return None,
                };
                self.env.stage = Stage::Highlight;
                *pseudo = Some(PseudoElement::Highlight(kind));
            }
            "picker" if !(plain && words.len() == 1) => return None,
            "picker" if words[0].eq_ignore_ascii_case("select") => {
                self.env.stage = Stage::Part;
                self.put("select");
                out.push(Simple::Part([PICKER.into()].into()));
            }
            "view-transition-group" | "view-transition-image-pair" | "view-transition-old" | "view-transition-new"
            | "view-transition-group-children" => {
                // A name or `*`, and then classes, without spaces.
                let args = trim(args);
                let named = !matches!(args.first(), Some(Token::Delim('.')));
                let mut wanted = None;
                match args.first()? {
                    Token::Ident(k) if !crate::cssom::is_wide(&args[..1]) && !k.eq_ignore_ascii_case("default") => {
                        wanted = Some(k.clone());
                        self.put_name("", k);
                    }
                    Token::Delim('*') => self.put("*"),
                    Token::Delim('.') => {}
                    _ => return None,
                }
                let mut classes = Vec::new();
                for c in args[named as usize..].chunks(2) {
                    let [Token::Delim('.'), Token::Ident(k)] = c else { return None };
                    self.put_name(".", k);
                    classes.push(k.clone());
                }
                self.env.stage = Stage::TransitionPart;
                if wanted.is_none() && classes.is_empty() {
                    *spec -= 1;
                }
                let kind = TRANSITIONS.iter().position(|t| *t == name)?;
                out.push(if parted { Simple::Never } else { Simple::Transition(kind, wanted, classes.into()) });
            }
            "cue" => {
                let l = self.one(args)?;
                *spec += max_specificity(&l);
                self.env.stage = Stage::Pseudo;
                out.push(Simple::Cue(Some(l.iter().map(in_cue).collect())));
            }
            "scroll-button" => {
                let side = match trim(args) {
                    [Token::Ident(w)] => {
                        let i = SCROLL_SIDES.iter().position(|s| w.eq_ignore_ascii_case(s))?;
                        self.put(SCROLL_SIDES[i]);
                        i as u8
                    }
                    [Token::Delim('*')] => {
                        *spec -= 1;
                        self.put("*");
                        8
                    }
                    _ => return None,
                };
                self.env.stage = Stage::ScrollButton;
                *pseudo = Some(PseudoElement::ScrollButton(side));
            }
            "picker"
                if !args.is_empty() =>
            {
                self.env.stage = Stage::Pseudo;
                out.push(Simple::Never);
                self.put_tokens(args);
            }
            _ => return None,
        }
        Some(())
    }

    /// `:name(…)`, without what closes it.
    fn class_function(&mut self, name: &str, args: &'a [Token], out: &mut Vec<Simple>, spec: &mut u32) -> Option<()> {
        let logical = matches!(name, "is" | "where" | "not" | "-webkit-any");
        let order = name.starts_with("nth-") || matches!(name, "has" | "host" | "host-context");
        match self.env.stage {
            Stage::Element => {}
            Stage::Part if !order => {}
            Stage::Pseudo | Stage::Scrollbar | Stage::ScrollButton | Stage::ScrollMarker if logical => {}
            _ => return None,
        }
        self.put_name(":", name);
        self.put("(");
        match name {
            "host" | "host-context" => {
                let l = self.one(args)?;
                *spec += pack(0, 1, 0) + max_specificity(&l);
                out.push(if name == "host" { Simple::Host(Some(l)) } else { Simple::HostContext(l) });
            }
            "not" => {
                let l = self.list(args, false)?;
                *spec += max_specificity(&l);
                out.push(Simple::Not(l));
            }
            "is" | "-webkit-any" => {
                let l = self.list(args, true)?;
                *spec += max_specificity(&l);
                out.push(Simple::Is(l));
            }
            "where" => {
                let l = self.list(args, true)?;
                out.push(Simple::Where(l));
            }
            "has" => {
                if self.env.in_has {
                    return None;
                }
                let mut l = Vec::new();
                for (i, part) in split_commas(args).into_iter().enumerate() {
                    let mut p = Parser::new(part, Env { inside: true, in_has: true, flat: false, ..self.env });
                    p.skip_ws();
                    let c = p.combinator().unwrap_or(Combinator::Descendant);
                    let mut s = p.whole()?;
                    self.dropped |= p.dropped;
                    self.put(if i > 0 { ", " } else { "" });
                    self.put(combinator_text(c).trim_start());
                    self.put(&p.out);
                    s.compounds.last_mut()?.1 = c;
                    s.compounds.push((vec![Simple::Anchor], Combinator::Descendant));
                    l.push((c, s));
                }
                *spec += l.iter().map(|(_, s)| s.specificity).max().unwrap_or(0);
                out.push(Simple::Has(l.into()));
            }
            "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                let of_type = name.ends_with("type");
                let at = args.iter().position(|t| t.is_ident("of")).filter(|_| !of_type);
                let (a, b) = parse_nth(&args[..at.unwrap_or(args.len())])?;
                self.put(&nth_text(a, b));
                *spec += pack(0, 1, 0);
                let mut of = None;
                if let Some(at) = at {
                    self.put(" of ");
                    let l = self.list(&args[at + 1..], false)?;
                    *spec += max_specificity(&l);
                    of = Some(l);
                }
                out.push(Simple::Nth { a, b, from_end: name.contains("last"), of_type, of });
            }
            "lang" => {
                *spec += pack(0, 1, 0);
                let mut all: Vec<Rc<str>> = Vec::new();
                for part in split_commas(args) {
                    self.put(if all.is_empty() { "" } else { ", " });
                    match trim(part) {
                        [Token::Ident(l)] => {
                            self.put_name("", l);
                            all.push(l.clone());
                        }
                        [Token::String(l)] => {
                            self.put_string(l);
                            all.push(l.clone());
                        }
                        _ => return None,
                    }
                }
                out.push(Simple::Lang(all.into()));
            }
            "heading" => {
                *spec += pack(0, 1, 0);
                let mut all: Vec<i32> = Vec::new();
                for part in split_commas(args) {
                    let [Token::Number(n)] = trim(part) else { return None };
                    if n.fract() != 0.0 {
                        return None;
                    }
                    self.put(if all.is_empty() { "" } else { ", " });
                    self.put(&n.to_string());
                    all.push(*n as i32);
                }
                out.push(Simple::Heading(Some(all.into())));
            }
            "active-view-transition-type" => {
                *spec += pack(0, 1, 0);
                let mut all: Vec<Rc<str>> = Vec::new();
                for part in split_commas(args) {
                    let [Token::Ident(w)] = trim(part) else { return None };
                    self.put(if all.is_empty() { "" } else { ", " });
                    self.put_name("", w);
                    // No transition can have one of these.
                    if !w.eq_ignore_ascii_case("none") && !w.get(..4).is_some_and(|w| w.eq_ignore_ascii_case("-ua-")) {
                        all.push(w.clone());
                    }
                }
                out.push(Simple::Moving(Some(all.into())));
            }
            "dir" | "state" => {
                *spec += pack(0, 1, 0);
                let [Token::Ident(w)] = trim(args) else { return None };
                let lower = w.to_ascii_lowercase();
                self.put_name("", if name == "dir" { &lower } else { w });
                out.push(match (name, lower.as_str()) {
                    ("state", _) => Simple::Custom(w.clone()),
                    ("dir", "rtl") => Simple::Dir(true),
                    ("dir", "ltr") => Simple::Dir(false),
                    _ => Simple::Never,
                });
            }
            _ => return None,
        }
        Some(())
    }
}

/// The namespace that a name is written with.
enum Space {
    None,
    Any,
    Named(Rc<str>, Rc<str>),
}

/// Attributes of HTML whose values have no case.
fn is_caseless(name: &str) -> bool {
    const ALL: &[&str] = &[
        "accept", "accept-charset", "align", "alink", "axis", "bgcolor", "charset", "checked", "clear", "codetype",
        "color", "compact", "declare", "defer", "dir", "direction", "disabled", "enctype", "face", "frame", "hreflang",
        "http-equiv", "lang", "language", "link", "media", "method", "multiple", "nohref", "noresize", "noshade",
        "nowrap", "readonly", "rel", "rev", "rules", "scope", "scrolling", "selected", "shape", "target", "text",
        "type", "valign", "valuetype", "vlink",
    ];
    ALL.iter().any(|n| n.eq_ignore_ascii_case(name))
}

fn nth_text(a: i32, b: i32) -> String {
    let n = match a {
        0 => return b.to_string(),
        1 => "n".into(),
        -1 => "-n".into(),
        a => format!("{a}n"),
    };
    if b == 0 {
        n
    } else {
        format!("{n}{b:+}")
    }
}

/// Parses the `An+B` microsyntax.
fn parse_nth(t: &[Token]) -> Option<(i32, i32)> {
    let int = |n: f32| (n.fract() == 0.0).then_some(n as i32);
    // What follows the `n` as a part of its token: nothing, `-` or `-3`.
    let unit = |u: &str| -> Option<Option<Option<i32>>> {
        let u = u.to_ascii_lowercase();
        match u.strip_prefix('n')? {
            "" => Some(None),
            "-" => Some(Some(None)),
            r => {
                let d = r.strip_prefix('-')?;
                d.bytes().all(|b| b.is_ascii_digit()).then(|| Some(Some(r.parse::<i32>().unwrap_or(i32::MIN))))
            }
        }
    };
    let (a, u, rest) = match trim(t) {
        [Token::Number(n)] => return Some((0, int(*n)?)),
        [Token::Ident(i)] if i.eq_ignore_ascii_case("odd") => return Some((2, 1)),
        [Token::Ident(i)] if i.eq_ignore_ascii_case("even") => return Some((2, 0)),
        [Token::Dimension(n, u), rest @ ..] => (int(*n)?, unit(u)?, rest),
        [Token::Ident(i), rest @ ..] if i.starts_with('-') => (-1, unit(&i[1..])?, rest),
        [Token::Ident(i), rest @ ..] | [Token::Delim('+'), Token::Ident(i), rest @ ..] => (1, unit(i)?, rest),
        _ => return None,
    };
    let b = match (u, trim(rest)) {
        (None, []) => 0,
        (Some(Some(b)), []) => b,
        (Some(None), [Token::Number(n)]) if n.is_sign_positive() => int(-*n)?,
        (None, [Token::Number(n)]) => int(*n)?,
        (None, [Token::Delim(c @ ('+' | '-')), rest @ ..]) => match trim(rest) {
            [Token::Number(n)] if n.is_sign_positive() => int(if *c == '-' { -*n } else { *n })?,
            _ => return None,
        },
        _ => return None,
    };
    Some((a, b))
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
        Simple::Not(l) => {
            // It is about the host only if what is in it is.
            is_host |= l.iter().any(|s| s.any(&|s| matches!(s, Simple::Host(_) | Simple::HostContext(_))));
            !l.iter().any(|s| s.pseudo.is_none() && s.matches_host(doc, n, ctx))
        }
        // Without a name of its own it is of any kind.
        Simple::Space(_) => true,
        Simple::Scope if ctx.scope.get() == Some(n) => {
            is_host = true;
            true
        }
        Simple::Anchor if ctx.anchor.get() == Some(n) => {
            is_host = true;
            true
        }
        Simple::Has(l) => {
            let on = matches_any_has(l, doc, n, ctx, true);
            if let Some(log) = &ctx.log {
                log.has(n, l, on, true);
            }
            on
        }
        Simple::Hover | Simple::Active | Simple::Focus | Simple::FocusVisible | Simple::FocusWithin | Simple::State(_) | Simple::Custom(_) => {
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
            let up = |n: NodeId| doc.shadow(doc.root(n)).map(|s| s.host);
            // Cues are deeper inside of a video.
            let video = |&n: &NodeId| doc.is_html(n, "video") || doc.is_html(n, "audio");
            let cue = simples.iter().any(|s| matches!(s, Simple::Cue(_)));
            let host = if cue { std::iter::successors(up(n), |&n| up(n)).find(video) } else { up(n) };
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
                e.name == **t || e.name.eq_ignore_ascii_case(t) && !doc.is_in_xml(n)
            } else {
                e.name == **t
            }
        }
        Simple::Id(id) => e.attr("id").is_some_and(|v| v == &**id || (quirks && v.eq_ignore_ascii_case(id))),
        Simple::Class(c) => e.has_class(c, c.hash, quirks),
        Simple::Space(want) => doc.namespace_uri(e.ns).unwrap_or("") == want.as_deref().unwrap_or(""),
        Simple::Attr { space, name, op, value, case } => {
            let html = e.ns == Namespace::Html;
            e.attrs.iter().any(|a| {
                (if html { a.name.eq_ignore_ascii_case(name) } else { a.name == **name })
                    && match space {
                        AttrSpace::None => a.ns == Namespace::Null,
                        AttrSpace::Any => true,
                        AttrSpace::Named(u) => doc.namespace_uri(a.ns).unwrap_or("") == &**u,
                    }
                    && attr_matches(*op, &a.value, value, *case == Case::Ignored || *case == Case::Html && html && !doc.is_in_xml(n))
            })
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
        Simple::AnyLink => is_link(e),
        Simple::Link => is_link(e) && !(ctx.within_visited.get() && has_visited(doc, n, ctx)),
        Simple::Visited => ctx.within_visited.get() && is_link(e) && has_visited(doc, n, ctx),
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
        // Hosts have the focus of what is in their shadow trees.
        Simple::Focus => {
            ctx.focused == Some(n)
                || ctx.focused.is_some()
                    && doc.element(n).and_then(|e| e.shadow).is_some_and(|s| std::iter::successors(ctx.focused, |&p| doc.composed_parent(p)).any(|p| p == s))
        }
        Simple::FocusVisible => ctx.focus_visible && ctx.focused == Some(n),
        Simple::FocusWithin => {
            // What is in the top layer is no part of what is below.
            let below = |&p: &NodeId| doc.element(p).is_none_or(|e| e.state.layer == 0);
            let up = |p: &NodeId| Some(*p).filter(below).and_then(|p| doc.composed_parent(p));
            std::iter::successors(ctx.focused, up).any(|p| p == n)
        }
        Simple::Target => ctx.target == Some(n),
        Simple::Indeterminate => e.state.indeterminate || (e.is_html("progress") && e.attr("value").is_none()),
        Simple::PlaceholderShown => {
            (e.is_html("input") || e.is_html("textarea")) && e.attr("placeholder").is_some() && doc.control_value(n).is_empty()
        }
        Simple::Required(want) => {
            let field = e.ns == Namespace::Html && matches!(e.name.as_str(), "input" | "select" | "textarea");
            let takes = e.name != "input" || !is_push_control(e) || matches!(input_type(e).as_str(), "checkbox" | "radio" | "file");
            field && (takes && e.attr("required").is_some()) == *want
        }
        Simple::Default => match e.name.as_str() {
            _ if e.ns != Namespace::Html => false,
            "option" => e.attr("selected").is_some(),
            "input" if matches!(input_type(e).as_str(), "checkbox" | "radio") => e.attr("checked").is_some(),
            "button" | "input" if submits(e) => {
                let form = doc.form_of(n);
                let of_select = |m: NodeId| doc.is_html(m, "button") && doc.parent(m).is_some_and(|s| doc.is_html(s, "select"));
                let one = |&m: &NodeId| doc.element(m).is_some_and(submits) && !of_select(m) && doc.form_of(m) == form;
                form.is_some() && doc.descendants(doc.root(n)).find(one) == Some(n)
            }
            _ => false,
        },
        // Whatever has not begun is paused.
        Simple::State(state::PAUSED) => (e.is_html("video") || e.is_html("audio")) && e.state.flags & state::PLAYING == 0,
        Simple::State(bit) => e.state.flags & bit != 0,
        Simple::Custom(name) => e.state.custom.as_ref().is_some_and(|l| l.iter().any(|x| **x == **name)),
        Simple::Anchor => ctx.anchor.get() == Some(n),
        Simple::Dir(rtl) => doc.is_rtl(n) == *rtl,
        Simple::Heading(want) => doc.heading_level(n).is_some_and(|l| want.as_ref().is_none_or(|w| w.contains(&l))),
        Simple::ReadWrite => {
            if e.is_html("textarea") || e.is_html("input") {
                let field = e.is_html("textarea") || !is_push_control(e);
                return field && e.attr("readonly").is_none() && !is_disabled(doc, n);
            }
            // The nearest word on it counts.
            let word = |n: NodeId| doc.element(n)?.attr("contenteditable").filter(|v| !v.eq_ignore_ascii_case("inherit"));
            std::iter::successors(Some(n), |&n| doc.parent(n)).find_map(word).is_some_and(|v| !v.eq_ignore_ascii_case("false"))
        }
        Simple::Interest(i) => e.state.interest & i != 0,
        Simple::Layer(l) => e.state.layer == *l || *l == 2 && e.state.layer == 3,
        Simple::Look(bits) => e.look.get() & bits != 0,
        Simple::Open if e.is_html("select") => e.look.get() & rustium_dom::PICKING != 0,
        Simple::Open => matches!(e.name.as_str(), "details" | "dialog") && e.attr("open").is_some(),
        Simple::Enabled => is_form_control(e) && !is_disabled(doc, n),
        Simple::Disabled => is_form_control(e) && is_disabled(doc, n),
        Simple::Hover => ctx.hovered.contains(&n),
        Simple::Carousel(bit, on) => {
            let part = ctx.part.get().filter(|p| matches!(p, PseudoElement::ScrollButton(_) | PseudoElement::ScrollMarker | PseudoElement::ColumnMarker(_) | PseudoElement::ScrollMarkerGroup));
            ctx.carousels.states.get(&(n, part)).is_some_and(|s| s & bit != 0) == *on
        }
        Simple::Nth {
            a,
            b,
            from_end,
            of_type,
            of,
        } => {
            if let Some(l) = &ctx.log {
                l.order(doc.parent(n));
            }
            let i = match of {
                Some(l) => {
                    let one = |&m: &NodeId| doc.element(m).is_some() && l.iter().any(|s| s.matches(doc, m, ctx));
                    if !one(&n) {
                        return false;
                    }
                    let kids = doc.parent(n).map_or(&[][..], |p| doc.children(p));
                    let at = kids.iter().position(|&m| m == n).unwrap_or(0);
                    let others = if *from_end { &kids[(at + 1).min(kids.len())..] } else { &kids[..at] };
                    others.iter().filter(|m| one(m)).count() as i32 + 1
                }
                None => sibling_index(doc, n, e, *from_end, *of_type),
            };
            let (i, a) = (i as i64 - *b as i64, *a as i64);
            if a == 0 {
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
            let own = |m: NodeId| doc.element(m)?.attrs.iter().find(|a| a.name == "lang" && matches!(a.ns, Namespace::Null | Namespace::Xml));
            let lang = std::iter::successors(Some(n), |&m| doc.composed_parent(m)).find_map(own).map(|a| a.value.as_str());
            want.iter().any(|w| if w.is_empty() { lang == Some("") } else { lang.is_some_and(|l| is_language(l, w)) })
        }
        Simple::Not(l) => !l
            .iter()
            .any(|s| s.pseudo.is_none() && s.matches(doc, n, ctx)),
        Simple::Is(l) | Simple::Where(l) => l
            .iter()
            .any(|s| s.pseudo.is_none() && s.matches(doc, n, ctx)),
        Simple::Has(l) => {
            let on = matches_any_has(l, doc, n, ctx, false);
            if let Some(log) = &ctx.log {
                log.has(n, l, on, false);
            }
            on
        }
        Simple::Scope => match ctx.scope.get() {
            Some(s) if s != doc.page => s == n,
            _ => doc.document_element() == Some(n),
        },
        Simple::Slotted(l) => l.iter().any(|s| s.matches(doc, n, ctx)),
        Simple::Cue(None) => &*e.name == CUE_ROOT,
        Simple::Cue(Some(l)) => l.iter().any(|s| s.matches(doc, n, ctx)),
        Simple::Part(names) => {
            let own = e.attr("part").unwrap_or("");
            names.iter().all(|p| own.split_ascii_whitespace().any(|o| o == &**p))
        }
        Simple::Transition(kind, name, classes) => {
            e.attr("part") == Some(TRANSITION)
                && e.attr("kind") == Some(TRANSITIONS[*kind])
                && name.as_ref().is_none_or(|w| e.attr("name") == Some(w))
                && classes.iter().all(|c| e.attr("classes").is_some_and(|l| l.split(TRANSITION_GAP).any(|o| o == &**c)))
        }
        Simple::Moving(kinds) => {
            let types = if doc.document_element() == Some(n) { doc.moving.as_ref() } else { doc.scope(n).map(|s| &s.types) };
            types.is_some_and(|m| kinds.as_ref().is_none_or(|k| k.iter().any(|k| m.contains(k))))
        }
        Simple::Defined => {
            e.ns != Namespace::Html || !(e.name.contains('-') && !is_reserved(&e.name) || e.is.is_some()) || ctx.upgraded.contains(&n)
        }
        Simple::Host(_) | Simple::HostContext(_) | Simple::Never => false,
    }
}

/// Whether a language is in a range (extended filtering of RFC 4647).
fn is_language(lang: &str, range: &str) -> bool {
    let mut have = lang.split('-');
    let mut want = range.split('-');
    let (Some(first), Some(w)) = (have.next(), want.next()) else { return false };
    if first.is_empty() || w != "*" && !first.eq_ignore_ascii_case(w) {
        return false;
    }
    'want: for w in want {
        if w == "*" {
            continue;
        }
        for h in have.by_ref() {
            if h.eq_ignore_ascii_case(w) {
                continue 'want;
            }
            if h.len() == 1 || h.len() > 8 {
                return false;
            }
        }
        return false;
    }
    true
}

/// Whether an element has what a `:has()` asks for. A host is asked about
/// its shadow tree if the selector is from there (`as_host`).
pub(crate) fn matches_any_has(l: &[(Combinator, Selector)], doc: &Document, n: NodeId, ctx: &MatchContext, as_host: bool) -> bool {
    let was = ctx.anchor.replace(Some(n));
    let on = l.iter().any(|(c, s)| matches_has(*c, s, doc, n, ctx, as_host));
    ctx.anchor.set(was);
    on
}

fn matches_has(c: Combinator, s: &Selector, doc: &Document, n: NodeId, ctx: &MatchContext, as_host: bool) -> bool {
    let is = |d: NodeId| doc.element(d).is_some() && s.matches(doc, d, ctx);
    let links = &s.compounds[..s.compounds.len() - 1];
    // Whatever is found there is related already.
    let is = |d: NodeId| {
        if c == Combinator::Descendant && links.len() == 1 && !as_host {
            doc.element(d).is_some() && matches_from(links, doc, d, ctx, false)
        } else {
            is(d)
        }
    };
    if as_host {
        let tree = doc.element(n).and_then(|e| e.shadow);
        return matches!(c, Combinator::Descendant | Combinator::Child) && tree.is_some_and(|t| doc.descendants(t).skip(1).any(is));
    }
    match c {
        Combinator::Slot | Combinator::Part => false,
        Combinator::Child if links.len() == 1 => doc.children(n).iter().any(|&d| is(d)),
        Combinator::Descendant | Combinator::Child => {
            let class = s.compounds.first().and_then(|(l, _)| l.iter().find_map(|x| if let Simple::Class(c) = x { Some(c) } else { None }));
            let few = class.filter(|_| doc.quirks != rustium_dom::QuirksMode::Quirks).and_then(|c| doc.some_with_class(&c.text));
            match few {
                Some(mut l) => l.any(|d| d != n && doc.contains(n, d) && is(d)),
                None => doc.descendants(n).skip(1).any(is),
            }
        }
        Combinator::NextSibling | Combinator::LaterSibling => {
            let sib = doc.parent(n).map(|p| doc.children(p)).unwrap_or(&[]);
            let i = sib.iter().position(|&x| x == n).map_or(sib.len(), |i| i + 1);
            let deep = links.iter().any(|(_, c)| matches!(c, Combinator::Descendant | Combinator::Child));
            sib[i..].iter().any(|&d| is(d) || deep && doc.descendants(d).skip(1).any(is))
        }
    }
}

fn attr_matches(op: AttrOp, v: &str, want: &str, ignore_case: bool) -> bool {
    let same = |a: &[u8], b: &[u8]| if ignore_case { a.eq_ignore_ascii_case(b) } else { a == b };
    let (a, b) = (v.as_bytes(), want.as_bytes());
    match op {
        AttrOp::Exists => true,
        AttrOp::Equals => same(a, b),
        AttrOp::Includes => !b.is_empty() && v.split_ascii_whitespace().any(|x| same(x.as_bytes(), b)),
        AttrOp::DashMatch => a.len() >= b.len() && same(&a[..b.len()], b) && matches!(a.get(b.len()), None | Some(b'-')),
        AttrOp::Prefix => !b.is_empty() && a.len() >= b.len() && same(&a[..b.len()], b),
        AttrOp::Suffix => !b.is_empty() && a.len() >= b.len() && same(&a[a.len() - b.len()..], b),
        AttrOp::Substring => !b.is_empty() && a.windows(b.len()).any(|w| same(w, b)),
    }
}

fn has_visited(doc: &Document, n: NodeId, ctx: &MatchContext) -> bool {
    ctx.visited.as_ref().is_some_and(|v| v(doc, n))
}
pub fn is_link(e: &Element) -> bool {
    link_address(e).is_some()
}
/// Where a link goes.
pub fn link_address(e: &Element) -> Option<&str> {
    match e.ns {
        Namespace::Html if matches!(e.name.as_str(), "a" | "area") => e.attr("href"),
        Namespace::Svg if e.name == "a" => {
            let old = || e.attrs.iter().find(|a| a.name == "href" && a.ns == Namespace::XLink).map(|a| a.value.as_str());
            e.attr("href").or_else(old)
        }
        _ => None,
    }
}

fn is_form_control(e: &Element) -> bool {
    e.ns == Namespace::Html
        && (e.state.flags & rustium_dom::ASSOCIATED != 0
            || matches!(e.name.as_str(), "button" | "input" | "select" | "textarea" | "optgroup" | "option" | "fieldset"))
}
/// Whether a name with a hyphen is not one for custom elements.
fn is_reserved(name: &str) -> bool {
    matches!(
        name,
        "annotation-xml" | "color-profile" | "font-face" | "font-face-src" | "font-face-uri" | "font-face-format" | "font-face-name" | "missing-glyph"
    )
}

fn input_type(e: &Element) -> String {
    e.attr("type").unwrap_or("text").to_ascii_lowercase()
}

/// Whether this is a submit button.
fn submits(e: &Element) -> bool {
    if e.is_html("button") {
        !matches!(e.attr("type").unwrap_or("").to_ascii_lowercase().as_str(), "button" | "reset")
    } else {
        e.is_html("input") && matches!(input_type(e).as_str(), "submit" | "image")
    }
}

/// Inputs that do not take text.
fn is_push_control(e: &Element) -> bool {
    let ty = input_type(e);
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
    if doc.is_html(n, "option") || doc.is_html(n, "optgroup") {
        let above = doc.parent(n).and_then(|p| doc.select_around(p)).is_some_and(|s| is_disabled(doc, s));
        // A group in a group is none.
        let grouped = || std::iter::successors(doc.parent(n), |&p| doc.parent(p)).take_while(|&p| !doc.is_html(p, "select")).any(|p| doc.is_html(p, "optgroup"));
        return if doc.is_html(n, "option") { above || doc.option_disabled(n) } else { above && !grouped() };
    }
    let mut child = n;
    while let Some(p) = doc.parent(child) {
        if doc.is_html(p, "fieldset") && doc.attr(p, "disabled").is_some() {
            let legend = doc.children(p).iter().copied().find(|&c| doc.is_html(c, "legend"));
            if legend != Some(child) {
                return true;
            }
        }
        child = p;
    }
    false
}

/// The place of an element among its siblings, and how many they are.
pub(crate) fn place_among(doc: &Document, n: NodeId) -> (u32, u32) {
    let Some(p) = doc.parent(n) else { return (1, 1) };
    let kids = || doc.children(p).iter().filter(|&&k| doc.element(k).is_some());
    (kids().position(|&k| k == n).map_or(1, |i| i as u32 + 1), kids().count() as u32)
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
        assert_eq!(n("n- 1 2"), None);
        assert_eq!(n("+n + 7"), Some((1, 7)));
        assert_eq!(n("N- 123"), Some((1, -123)));
    }

    #[test]
    fn selectors_are_shown_canonically() {
        let mut spaces = Namespaces::default();
        spaces.add(&tokenize("ns url(ns)")).unwrap();
        let text = |s: &str| text(&tokenize(s), Around { parent: None, namespaces: &spaces }).map(|t| t.0);
        for (from, to) in [
            ("*.a>  b:BEFORE", ".a > b::before"),
            ("*|e , *", "e, *"),
            ("ns|*[ *|a = b I]", "ns|*[*|a=\"b\" i]"),
            (":nth-child( odd of a , b )", ":nth-child(2n+1 of a, b)"),
            (":is(div , 1x)", ":is(div, 1x)"),
            ("a:has( > b ~ c)", "a:has(> b ~ c)"),
            ("::part(a  b):hover", "::part(a b):hover"),
        ] {
            assert_eq!(text(from).as_deref(), Some(to));
        }
        assert_eq!(text("no|e"), None);
    }

    #[test]
    fn invalid_selectors_are_rejected() {
        for s in ["", "::foo", ":not(::before)", "::slotted(a):hover", "a:has(b:has(c))", "a >", "> a", "a,,b", ".1a", "a:bogus", "a[", "::before b"] {
            assert!(parse_list(&tokenize(s), None).is_none(), "{s:?} should be invalid");
        }
    }
}
