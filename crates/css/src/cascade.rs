//! The cascade (CSS Cascading and Inheritance Level 5): collects matching
//! declarations, sorts them, resolves custom properties and computes styles.

mod changed;

use crate::values::{Lp, Size};
use crate::substitute::{asks_attributes, is_pending, Substitution};
use crate::container::{Around, Containers, Queries};
use crate::fast::{above, chain, needs, Candidate, subject_keys, Ancestors, Names, QuickMap, Vars};
use crate::hints;
use crate::media::{self, Viewport};
use crate::counter_style::{CounterRule, CounterStyles};
use crate::parser::{parse_declarations, trim, Declaration, Scope, Stylesheet};
use crate::properties::{apply, units_for, ApplyContext, KEYWORD_SIZES};
use crate::register::{is_relative, Registry};
use crate::restyle::{Features, Log};
use crate::selector::{Combinator, MatchContext, PseudoElement, Selector, Simple};
use crate::style::*;
use crate::tokenizer::Token;
use crate::values::FontUnits;
use crate::Color;
use rustium_dom::by_node::ByNode;
use rustium_dom::{Document, Namespace, NodeId, BASE_PICKER, BASE_SELECT};
use std::cell::{OnceCell, RefCell};
use rustium_dom::quick::HashMap;
use std::rc::Rc;

pub const UA_CSS: &str = include_str!("ua.css");

/// Extra rules for documents in quirks mode (HTML Standard §15.3).
/// Only for documents that are not XML.
const HTML_CSS: &str = ":is(table, thead, tbody, tfoot, tr) > form { display: none !important; }";
const QUIRKS_CSS: &str = "
form { margin-block-end: 1em; }
table {
  font-weight: initial; font-style: initial; font-size: initial; line-height: initial; white-space: initial;
  text-align: initial;
}
input:not([type=image i]), textarea { box-sizing: border-box; }
img[align=left i] { margin-right: 3px; }
li { list-style-position: inside; }
li :is(dir, menu, ol, ul) { list-style-position: outside; }
:is(dir, menu, ol, ul) :is(dir, menu, ol, ul, li) { list-style-position: unset; }
img[align=right i] { margin-left: 3px; }
";

/// Precedence of a declaration block: origin and importance, cascade layer,
/// specificity, then order of appearance.
/// Origin, layer, specificity with nearness of the scope, and order.
type Key = (u8, u32, u64, u32);

/// Added to the origin of rules inside of `@starting-style`.
const STARTING: u8 = 100;

const ORIGIN_UA: u8 = 0;
const ORIGIN_HINT: u8 = 1;
/// Rules of a shadow tree for its host or for slotted nodes, which the rules
/// from outside of it override.
const ORIGIN_SHADOW: u8 = 2;
const ORIGIN_AUTHOR: u8 = 3;
const ORIGIN_INLINE: u8 = 4;
/// Only for telling levels apart.
const ANIMATED: u8 = 99;
const IMPORTANT_AUTHOR: u8 = 5;
const IMPORTANT_INLINE: u8 = 6;
const IMPORTANT_SHADOW: u8 = 7;
const IMPORTANT_UA: u8 = 8;

struct Entry {
    selector: Selector,
    declarations: Rc<[Declaration]>,
    origin: u8,
    layer: u32,
    order: u32,
    containers: Vec<Queries>,
    scopes: Vec<Rc<Scope>>,
    /// Where scopes without a start begin.
    owner: Option<NodeId>,
    /// What has to be found around the element.
    above: Box<[u32]>,
    chain: Box<[(u32, Combinator)]>,
    /// The names that the element itself needs, if there are several.
    needs: Box<[u32]>,
}

/// All active style rules of a tree, indexed by the rightmost compound
/// selector.
#[derive(Default)]
struct Rules {
    entries: Vec<Entry>,
    /// By pseudo-element, those that can only match elements with a name.
    named: HashMap<Option<PseudoElement>, QuickMap<u32, Vec<Candidate>>>,
    other: HashMap<Option<PseudoElement>, Vec<Candidate>>,
    /// Rules with `:host`, `::slotted()` and `::part()`.
    host: Vec<u32>,
    slotted: Vec<u32>,
    parts: Vec<u32>,
    asks: Asks,
}

impl Features {
    fn add_rules(&mut self, entries: &[Entry]) {
        for e in entries {
            self.add(&e.selector);
            e.scopes.iter().for_each(|s| self.add_scope(s));
        }
    }
}

/// Changes styles as time passes.
pub trait Animator {
    /// The style of an element, given the one that it has without animations.
    /// `important` tells which properties animations must leave alone.
    fn style(
        &self,
        element: (NodeId, Option<PseudoElement>),
        style: ComputedStyle,
        important: &dyn Fn(&str) -> bool,
        apply: crate::animate::Apply,
        again: crate::animate::Again,
    ) -> ComputedStyle;
    /// Whether `style` would change nothing.
    fn is_idle(&self, element: (NodeId, Option<PseudoElement>), style: &ComputedStyle) -> bool;
    /// The style of a copy of an element, and whether there is nothing to do
    /// for one. Nothing begins or ends because of copies.
    fn copy_style(&self, _element: NodeId, style: ComputedStyle, _important: &dyn Fn(&str) -> bool, _apply: crate::animate::Apply, _again: crate::animate::Again) -> ComputedStyle {
        style
    }
    fn is_copy_idle(&self, _element: NodeId) -> bool {
        true
    }
    /// Whether something is animated to a size relative to containers.
    fn asks_containers(&self) -> bool {
        false
    }
    /// Whether the element was not shown before.
    fn is_new(&self, _element: (NodeId, Option<PseudoElement>)) -> bool {
        false
    }
    /// The style that the transitions of the next element begin with.
    fn starts_as(&self, _style: ComputedStyle) {}
    /// What an element will look like once its transitions are over, and those
    /// around it, if its text looks different until then.
    fn aim_of(&self, _element: NodeId, _shown: &ComputedStyle) -> Option<Rc<ComputedStyle>> {
        None
    }
    /// The same for what is styled next, if the elements around it have such a style.
    fn aims_for(&self, _element: (NodeId, Option<PseudoElement>), _aim: Option<Rc<ComputedStyle>>) {}
    /// The element is not shown.
    fn hidden(&self, element: NodeId);
}

/// The frames of a `@keyframes` rule.
pub type KeyframeList = Rc<[(FrameAt, Rc<[Declaration]>)]>;

/// Where a keyframe is in the animation, or on its timeline.
#[derive(Clone, Debug, PartialEq)]
pub enum FrameAt {
    Part(f32),
    Edge(crate::timeline::Edge),
}

/// How much the restyling of some elements has changed.
pub enum Change {
    /// Styles that make no difference to the layout, by address.
    Paint(HashMap<*const ComputedStyle, Rc<ComputedStyle>>),
    Layout,
    /// These were not shown before, so what is in them must be styled, too.
    Below(Vec<NodeId>),
    /// Everything must be styled again.
    All,
}

/// The rules of the browser, a document and its shadow trees.
pub struct Stylist {
    ua: Rules,
    /// The sheets of the page itself, and their rules.
    sheets: Vec<Rc<Stylesheet>>,
    author: Rc<Rules>,
    /// By shadow root. Trees with the same sheets share their rules.
    shadows: HashMap<NodeId, Rc<Rules>>,
    /// Each of those once.
    kinds: Vec<Rc<Rules>>,
    viewport: Viewport,
    /// What the root element looks like, for units.
    root: std::cell::Cell<crate::media::RootLook>,
    pub keyframes: HashMap<Rc<str>, KeyframeList>,
    counters: Rc<CounterStyles>,
    counter_rules: Vec<CounterRule>,
    /// What `@position-try` rules say, by name.
    tries: HashMap<Rc<str>, Rc<[Declaration]>>,
    pub containers: Containers,
    /// What the selectors ask for, once somebody wants to know.
    features: OnceCell<Features>,
    /// What they have asked for.
    pub log: Rc<Log>,
    ancestors: RefCell<Ancestors>,
    shared: RefCell<Shared>,
    /// Whether any rule has `sibling-index()` or `sibling-count()`.
    counts_siblings: std::cell::Cell<bool>,
    /// The rules for what moves, until anything else is styled again, and
    /// whether they are in use.
    moving: RefCell<HashMap<(NodeId, Option<PseudoElement>), Vec<Matched>>>,
    is_moving: std::cell::Cell<bool>,
    /// Whether any rule is for buttons or markers that scroll.
    carousels: OnceCell<bool>,
    /// Pseudo-elements without content need no style now.
    boxes_only: std::cell::Cell<bool>,
    /// Whether some declaration has the value of an attribute.
    pub(crate) asks_attributes: std::cell::Cell<bool>,
    /// What the root inherits: the initial values of registered properties.
    initial: ComputedStyle,
    /// For custom properties of a parent, what children get of them.
    passed: RefCell<QuickMap<usize, (Rc<Vars>, Rc<Vars>)>>,
    /// The custom properties that declarations give with those around them.
    customs: RefCell<QuickMap<Vec<usize>, Custom>>,
}

/// Styles for elements with the same rules in the same surroundings: by the
/// parent's style, the pseudo-element, the size of the container and the
/// declarations. The parent is kept so that its address stays its own.
type Shared = QuickMap<ShareKey, (Rc<ComputedStyle>, Rc<ComputedStyle>)>;
type ShareKey = (usize, Option<PseudoElement>, [Option<u32>; 2], Vec<usize>);

/// Custom properties, and what they come from: the declarations and the
/// properties of the element and its parent before them. Those are kept so that
/// their addresses stay theirs.
struct Custom {
    vars: Rc<Vars>,
    _from: (Vec<Rc<[Token]>>, Rc<Vars>, Rc<Vars>),
}

/// Styles of pseudo-elements. Most elements have none, which is quick to see.
#[derive(Clone, Default)]
pub(crate) struct Pseudos {
    all: QuickMap<(NodeId, PseudoElement), Rc<ComputedStyle>>,
    /// One bit for each node that has had some.
    nodes: Vec<u64>,
}
impl Pseudos {
    fn may_have(&self, n: NodeId) -> bool {
        self.nodes.get(n.0 as usize / 64).is_some_and(|w| w >> (n.0 % 64) & 1 != 0)
    }
    pub fn get(&self, k: &(NodeId, PseudoElement)) -> Option<&Rc<ComputedStyle>> {
        if self.may_have(k.0) { self.all.get(k) } else { None }
    }
    pub fn contains_key(&self, k: &(NodeId, PseudoElement)) -> bool {
        self.get(k).is_some()
    }
    pub fn insert(&mut self, k: (NodeId, PseudoElement), s: Rc<ComputedStyle>) {
        let i = k.0.0 as usize / 64;
        if self.nodes.len() <= i {
            self.nodes.resize(i + 1, 0);
        }
        self.nodes[i] |= 1 << (k.0.0 % 64);
        self.all.insert(k, s);
    }
    pub fn remove(&mut self, k: &(NodeId, PseudoElement)) -> Option<Rc<ComputedStyle>> {
        if self.may_have(k.0) { self.all.remove(k) } else { None }
    }
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }
    pub fn keys(&self) -> impl Iterator<Item = &(NodeId, PseudoElement)> {
        self.all.keys()
    }
    pub fn get_mut(&mut self, k: &(NodeId, PseudoElement)) -> Option<&mut Rc<ComputedStyle>> {
        self.all.get_mut(k)
    }
    pub fn values(&self) -> impl Iterator<Item = &Rc<ComputedStyle>> {
        self.all.values()
    }
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&(NodeId, PseudoElement), &mut Rc<ComputedStyle>)> {
        self.all.iter_mut()
    }
}

/// The styles at some moment, for finding out which have changed since.
#[derive(Default)]
pub struct Noted {
    own: ByNode<Option<Rc<ComputedStyle>>>,
    pseudo: QuickMap<(NodeId, PseudoElement), Rc<ComputedStyle>>,
}

#[derive(Default)]
pub struct StyleTree {
    pub(crate) styles: ByNode<Option<Rc<ComputedStyle>>>,
    pub(crate) pseudo: Pseudos,
    /// The `overflow` of the viewport.
    pub overflow: (Overflow, Overflow),
    /// Styles of the root and body before the viewport took parts of them.
    own: Vec<(NodeId, Rc<ComputedStyle>)>,
    pub counters: Rc<CounterStyles>,
    /// What each SVG `use` element shows.
    pub(crate) uses: HashMap<NodeId, crate::Instance>,
    /// Selects that have become customizable, with their pickers or without,
    /// or that no longer are.
    pub switched: Vec<NodeId>,
    /// Elements with buttons or markers that scroll, or with links that do
    /// (CSS Overflow 5 §3 and §4).
    pub carousels: std::collections::BTreeSet<NodeId>,
    /// Those of them whose columns have markers.
    pub columned: std::collections::BTreeSet<NodeId>,
    pub(crate) body: Option<NodeId>,
    /// The styles of the root and body as they were, and without what the
    /// viewport took of them.
    given: Vec<(NodeId, Rc<ComputedStyle>, Rc<ComputedStyle>)>,
}

impl StyleTree {
    /// All styles, with the elements that they or their pseudo-elements are of.
    pub fn all(&self) -> impl Iterator<Item = (NodeId, &Rc<ComputedStyle>)> {
        self.elements().chain(self.pseudo.all.iter().map(|(k, s)| (k.0, s)))
    }
    /// The styles of elements.
    pub fn elements(&self) -> impl Iterator<Item = (NodeId, &Rc<ComputedStyle>)> {
        self.styles.iter().filter_map(|(n, s)| Some((n, s.as_ref()?)))
    }
    pub fn note(&self) -> Noted {
        Noted { own: self.styles.clone(), pseudo: self.pseudo.all.clone() }
    }
    /// The elements whose styles, or those of whose pseudo-elements, are not
    /// what was noted. Notes those instead.
    pub fn changes(&self, old: &mut Noted) -> Vec<NodeId> {
        let mut out = Vec::new();
        let at = |o: &Option<Rc<ComputedStyle>>| o.as_ref().map_or(std::ptr::null(), Rc::as_ptr);
        old.own.follow(&self.styles, |a, b| at(a) == at(b), |n| out.push(n));
        let mut found = 0;
        for (k, s) in &self.pseudo.all {
            match old.pseudo.get_mut(k) {
                Some(o) if Rc::ptr_eq(o, s) => found += 1,
                o => {
                    found += o.is_some() as usize;
                    out.push(k.0);
                }
            }
        }
        if found < old.pseudo.len() {
            out.extend(old.pseudo.keys().filter(|k| !self.pseudo.contains_key(k)).map(|k| k.0));
        }
        if !out.is_empty() || found < old.pseudo.len() {
            old.pseudo.clone_from(&self.pseudo.all);
        }
        out
    }
    /// A copy to compare with, without what `use` elements show.
    pub fn snapshot(&self) -> StyleTree {
        StyleTree {
            styles: self.styles.clone(),
            pseudo: self.pseudo.clone(),
            overflow: self.overflow,
            own: self.own.clone(),
            counters: self.counters.clone(),
            uses: HashMap::default(),
            switched: Vec::new(),
            carousels: self.carousels.clone(),
            columned: self.columned.clone(),
            body: self.body,
            given: Vec::new(),
        }
    }
    /// Gives the root and body back what the viewport took.
    pub(crate) fn take_back(&mut self) {
        self.given.clear();
        for (n, s) in std::mem::take(&mut self.own) {
            let given = self.styles[n.0 as usize].replace(s.clone());
            self.given.extend(given.map(|g| (n, s, g)));
        }
    }
    /// Lets go of room that nothing needs any more.
    pub fn tidy(&mut self) {
        self.styles.tidy();
    }
    /// Drops the styles of a node and all in it.
    pub(crate) fn forget(&mut self, doc: &Document, n: NodeId) {
        let mut stack = vec![n];
        while let Some(n) = stack.pop() {
            if self.styles.get(n.0 as usize).is_some() {
                self.styles[n.0 as usize] = None;
                self.uses.remove(&n);
                if !self.pseudo.is_empty() {
                    for p in PseudoElement::STYLED {
                        self.pseudo.remove(&(n, p));
                    }
                }
            }
            stack.extend(doc.children(n));
            stack.extend(doc.element(n).and_then(|e| e.shadow));
        }
    }

    /// Moves the overflow and background of the root or `<body>` to the
    /// viewport and canvas (CSS Overflow 3 §3.3, CSS Backgrounds 3 §2.11.2).
    /// The canvas takes its background from the root element's style.
    pub(crate) fn propagate_to_viewport(&mut self, doc: &Document, root: NodeId) {
        let body = doc
            .children(root)
            .iter()
            .copied()
            .find(|&c| doc.is_html(c, "body"));
        let Some(mut root_style) = self.styles[root.0 as usize].take() else {
            return;
        };
        let mut body_style = body.and_then(|b| self.styles[b.0 as usize].take());
        self.own.push((root, root_style.clone()));
        self.own.extend(body.zip(body_style.clone()));
        let given = std::mem::take(&mut self.given);
        if self.body == body && given.len() == self.own.len() && given.iter().zip(&self.own).all(|(g, o)| g.0 == o.0 && Rc::ptr_eq(&g.1, &o.1)) {
            // It comes out as it did before.
            for (n, _, s) in given {
                self.styles[n.0 as usize] = Some(s);
            }
            return;
        }
        self.body = body;
        let b_bar = body_style.as_ref().and_then(|b| b.scrollbar);
        let r = Rc::make_mut(&mut root_style);
        let b = body_style.as_mut().map(Rc::make_mut);
        // Nothing leaves contained elements, or ones without a box.
        let kept = |s: &ComputedStyle| s.is_contained();
        let kept_in = b.as_ref().is_some_and(|b| kept(b) || matches!(b.display, Display::None | Display::Contents));
        if let Some(b) = b.filter(|_| !kept_in && !kept(r) && r.display != Display::None) {
            if !r.clips() {
                std::mem::swap(&mut r.overflow_x, &mut b.overflow_x);
                std::mem::swap(&mut r.overflow_y, &mut b.overflow_y);
            }
            if !r.has_background() && b.has_background() {
                let color = b.background_fill();
                r.background_color = Some(color);
                r.background = std::mem::take(&mut b.background);
                b.background_color = Some(Color::TRANSPARENT);
            }
        }
        self.overflow = (r.overflow_x, r.overflow_y);
        if let Some(b) = body.filter(|_| r.scrollbar.is_none()).and_then(|_| b_bar) {
            r.scrollbar = Some(b);
        }
        (r.overflow_x, r.overflow_y) = (Overflow::Visible, Overflow::Visible);
        self.styles[root.0 as usize] = Some(root_style);
        if let Some(b) = body {
            self.styles[b.0 as usize] = body_style;
        }
    }

    /// The element whose group the scroll marker of another goes to: one that
    /// scrolls the box.
    pub fn group_around(&self, doc: &Document, n: NodeId, mut position: Position) -> Option<NodeId> {
        let mut up = doc.flat_parent(n);
        while let Some(p) = up {
            up = doc.flat_parent(p);
            let Some(s) = self.get(p) else { continue };
            let is_root = doc.document_element() == Some(p);
            let holds = is_root || match position {
                Position::Fixed => s.holds_fixed(),
                Position::Absolute => s.is_positioned() || s.holds_fixed(),
                _ => true,
            };
            if !holds {
                continue;
            }
            if self.pseudo.contains_key(&(p, PseudoElement::ScrollMarkerGroup)) {
                return Some(p);
            }
            position = s.position;
        }
        None
    }
    /// The element whose `overflow` the viewport may take.
    pub(crate) fn body_of(doc: &Document) -> Option<NodeId> {
        doc.children(doc.document_element()?).iter().copied().find(|&c| doc.is_html(c, "body"))
    }

    pub fn get(&self, n: NodeId) -> Option<&Rc<ComputedStyle>> {
        self.styles.get(n.0 as usize).as_ref()
    }
    /// The style of an element as scripts see it.
    pub fn computed(&self, n: NodeId) -> Option<&Rc<ComputedStyle>> {
        self.own.iter().find(|o| o.0 == n).map(|o| &o.1).or_else(|| self.get(n))
    }
    /// Whether any element has a pseudo-element of a kind.
    pub fn has_pseudo(&self, p: PseudoElement) -> bool {
        self.pseudo.keys().any(|k| k.1 == p)
    }
    pub fn pseudo(&self, n: NodeId, p: PseudoElement) -> Option<&Rc<ComputedStyle>> {
        self.pseudo.get(&(n, p))
    }
}

/// Elements of HTML that `display: contents` leaves nothing of (CSS Display 3, appendix B).
fn has_no_contents(name: &str) -> bool {
    matches!(name, "br" | "wbr" | "meter" | "progress" | "canvas" | "embed" | "object" | "audio" | "iframe" | "img" | "video" | "frame"
        | "frameset" | "input" | "textarea" | "select")
}

impl Stylist {
    /// Drops the rules of shadow trees that are gone.
    pub fn forget_nodes(&mut self, gone: &dyn Fn(NodeId) -> bool) {
        self.shadows.retain(|n, _| !gone(*n));
    }

    /// `author` sheets are in document order, with imports already expanded.
    pub fn new(author: &[Rc<Stylesheet>], viewport: Viewport, quirks: bool, math: bool, xml: bool) -> Self {
        thread_local! {
            static UA: Rc<Stylesheet> = Rc::new(Stylesheet::parse(UA_CSS));
            static MATH: Rc<Stylesheet> = Rc::new(Stylesheet::parse(include_str!("mathml.css")));
            static HTML: Rc<Stylesheet> = Rc::new(Stylesheet::parse(HTML_CSS));
            static QUIRKS: Rc<Stylesheet> = Rc::new(Stylesheet::parse(QUIRKS_CSS));
        }
        Rules::drop_unused();
        let mut ua = Rules::default();
        ua.add(&UA.with(Rc::clone), ORIGIN_UA, &HashMap::default(), &viewport);
        if !xml {
            ua.add(&HTML.with(Rc::clone), ORIGIN_UA, &HashMap::default(), &viewport);
        }
        if quirks {
            ua.add(&QUIRKS.with(Rc::clone), ORIGIN_UA, &HashMap::default(), &viewport);
        }
        if math {
            ua.add(&MATH.with(Rc::clone), ORIGIN_UA, &HashMap::default(), &viewport);
        }
        let mut s = Stylist {
            root: Default::default(),
            ua,
            sheets: author.to_vec(),
            author: Rules::author(author, &viewport),
            shadows: HashMap::default(),
            kinds: Vec::new(),
            viewport,
            keyframes: HashMap::default(),
            counters: Rc::default(),
            counter_rules: Vec::new(),
            tries: HashMap::default(),
            containers: Containers::default(),
            features: OnceCell::new(),
            log: Rc::default(),
            ancestors: RefCell::default(),
            shared: RefCell::default(),
            counts_siblings: Default::default(),
            moving: Default::default(),
            is_moving: Default::default(),
            carousels: OnceCell::new(),
            boxes_only: Default::default(),
            asks_attributes: Default::default(),
            initial: ComputedStyle::default(),
            passed: RefCell::default(),
            customs: RefCell::default(),
        };
        s.add_keyframes(&[UA.with(Rc::clone)]);
        s.add_keyframes(author);
        s.add_counters(author);
        let registry = Registry::new(by_layer(author, &s.viewport, |s| &s.properties, |p| &p.layer).into_iter(), &s.viewport);
        if !registry.is_empty() {
            let t = s.initial.text_mut();
            t.vars = Vars::with(&Rc::default(), registry.initials(true));
            t.registry = Rc::new(registry);
        }
        s.add_functions(&[None], author);
        s.look_for_containers();
        s
    }

    fn add_keyframes(&mut self, sheets: &[Rc<Stylesheet>]) {
        for k in by_layer(sheets, &self.viewport, |s| &s.keyframes, |k| &k.layer) {
            if k.media.iter().all(|m| media::matches(m, &self.viewport)) {
                self.keyframes.insert(k.name.clone(), k.frames.clone());
            }
        }
        for t in by_layer(sheets, &self.viewport, |s| &s.tries, |t| &t.layer) {
            if t.media.iter().all(|m| media::matches(m, &self.viewport)) {
                self.tries.insert(t.name.clone(), t.declarations.clone());
            }
        }
    }

    /// Makes the functions of a set of sheets known in the trees they are for.
    fn add_functions(&mut self, trees: &[Option<NodeId>], sheets: &[Rc<Stylesheet>]) {
        let all = by_layer(sheets, &self.viewport, |s| &s.functions, |f| &f.layer);
        let active = all.into_iter().filter(|f| f.media.iter().all(|m| media::matches(m, &self.viewport)));
        let own: HashMap<_, _> = active.map(|f| (f.name.clone(), f.clone())).collect();
        if !own.is_empty() {
            let registry = Rc::make_mut(&mut self.initial.text_mut().registry);
            Rc::make_mut(&mut registry.1).extend(trees.iter().map(|t| (*t, own.clone())));
        }
    }

    fn add_counters(&mut self, sheets: &[Rc<Stylesheet>]) {
        let rules = by_layer(sheets, &self.viewport, |s| &s.counter_styles, |c| &c.layer);
        let active = rules.into_iter().filter(|c| c.media.iter().all(|m| media::matches(m, &self.viewport)));
        // Those of the page itself go before those of its components.
        let mut all: Vec<CounterRule> = active.cloned().collect();
        if !all.is_empty() {
            all.append(&mut self.counter_rules);
            self.counter_rules = all;
            self.counters = Rc::new(CounterStyles::new(self.counter_rules.iter()));
        }
    }

    /// Gives a set of shadow trees with the same sheets their rules.
    pub fn set_shadow_sheets(&mut self, roots: &[NodeId], sheets: &[Rc<Stylesheet>]) {
        let rules = Rules::author(sheets, &self.viewport);
        self.carousels = OnceCell::new();
        let new = !self.kinds.iter().any(|k| Rc::ptr_eq(k, &rules));
        if new {
            self.add_keyframes(sheets);
            self.add_counters(sheets);
        }
        let more = Registry::new(by_layer(sheets, &self.viewport, |s| &s.properties, |p| &p.layer).into_iter(), &self.viewport);
        if !more.is_empty() {
            let t = self.initial.text_mut();
            Rc::make_mut(&mut t.registry).extend(more);
            t.vars = Vars::with(&Rc::default(), t.registry.initials(true));
            self.passed = RefCell::default();
        }
        self.add_functions(&roots.iter().map(|r| Some(*r)).collect::<Vec<_>>(), sheets);
        self.shadows
            .extend(roots.iter().map(|&r| (r, rules.clone())));
        if new {
            // That rules which these replace stay in there only costs time.
            if let Some(f) = self.features.get_mut() {
                f.add_rules(&rules.entries);
            }
            self.kinds.push(rules);
            self.look_for_containers();
        }
    }

    /// Finds out whether rules depend on containers.
    fn look_for_containers(&mut self) {
        let all = [&*self.author].into_iter().chain(self.kinds.iter().map(|r| &**r));
        let (mut sized, mut styled, mut counts, mut asks) = (false, false, false, false);
        for r in all {
            sized |= r.asks.sized;
            styled |= r.asks.styled;
            counts |= r.asks.counts;
            asks |= r.asks.attributes;
        }
        let mut frames = self.keyframes.values().flat_map(|k| k.iter()).flat_map(|f| f.1.iter()).chain(self.tries.values().flat_map(|t| t.iter()));
        for d in frames.by_ref() {
            sized |= d.value.iter().any(unit);
            counts |= d.value.iter().any(count);
            asks |= asks_attributes(&d.value);
        }
        for p in self.initial.text.registry.1.values().flat_map(|l| l.values()).flat_map(|f| &f.body) {
            sized |= !p.containers.is_empty() || p.values.iter().any(|v| v.1.iter().any(unit));
            styled |= !p.containers.is_empty();
            asks |= p.values.iter().any(|v| asks_attributes(&v.1));
            counts |= p.values.iter().any(|v| v.1.iter().any(count));
        }
        self.containers.sized.set(sized);
        self.counts_siblings.set(counts);
        self.asks_attributes.set(asks);
        self.containers.styled = styled;
    }

    /// Forgets what is only right for one version of the document.
    pub(crate) fn forget_moving(&self) {
        self.moving.borrow_mut().clear();
    }
    pub(crate) fn begin(&self) {
        self.ancestors.borrow_mut().clear();
        self.shared.borrow_mut().clear();
        self.passed.borrow_mut().clear();
        // These do not depend on the document. Styles that are made again
        // then share them with the old ones, and are quick to compare.
        let mut customs = self.customs.borrow_mut();
        if customs.len() > 500 {
            customs.clear();
        }
    }

    pub(crate) fn features(&self) -> &Features {
        self.features.get_or_init(|| {
            let mut f = Features::default();
            let all = [&self.ua, &*self.author]
                .into_iter()
                .chain(self.kinds.iter().map(|r| &**r));
            all.for_each(|r| f.add_rules(&r.entries));
            f
        })
    }

    pub(crate) fn has_scrollbar_rules(&self) -> bool {
        let all = [&*self.author]
            .into_iter()
            .chain(self.kinds.iter().map(|r| &**r));
        all.flat_map(|r| &r.entries)
            .any(|e| e.selector.pseudo == Some(PseudoElement::Scrollbar))
    }

    /// Whether any selector contains a simple selector satisfying `f`.
    pub fn uses(&self, f: impl Fn(&Simple) -> bool) -> bool {
        let all = [&self.ua, &*self.author].into_iter().chain(self.kinds.iter().map(|r| &**r));
        all.flat_map(|r| &r.entries).any(|e| e.selector.any(&f))
    }
}

fn unit(t: &Token) -> bool {
    matches!(t, Token::Dimension(_, u) if u.starts_with("cq"))
}
pub(crate) fn count(t: &Token) -> bool {
    matches!(t, Token::Function(f) if f.len() > 8 && f.as_bytes()[..8].eq_ignore_ascii_case(b"sibling-"))
}

/// What a set of rules depends on besides the element itself.
#[derive(Default)]
struct Asks {
    /// The size of containers.
    sized: bool,
    /// The style of containers.
    styled: bool,
    /// How many siblings there are.
    counts: bool,
    attributes: bool,
}

impl Asks {
    fn of(entries: &[Entry]) -> Asks {
        let mut a = Asks::default();
        for e in entries {
            a.sized |= !e.containers.is_empty();
            a.styled |= e.containers.iter().flat_map(|q| q.iter()).any(|q| {
                q.condition.is_empty() || q.condition.iter().any(|t| matches!(t, Token::Function(f) if f.eq_ignore_ascii_case("style") || f.eq_ignore_ascii_case("anchored")))
            });
            a.counts |= e.containers.iter().flat_map(|q| q.iter()).any(|q| q.condition.iter().any(count));
            for d in e.declarations.iter() {
                a.sized |= d.value.iter().any(unit);
                a.counts |= d.value.iter().any(count);
                a.attributes |= asks_attributes(&d.value);
            }
        }
        a
    }
}

/// The rules of some sheets, which are kept so that their addresses stay theirs.
struct Cached {
    viewport: Viewport,
    _sheets: Vec<Rc<Stylesheet>>,
    rules: Rc<Rules>,
}

thread_local! {
    /// Rules by the addresses of the sheets they are from. Pages get new sheets
    /// all the time, but most of those that they have stay the same.
    static CACHE: RefCell<HashMap<Vec<usize>, Cached>> = RefCell::default();
}

impl Rules {
    fn author(sheets: &[Rc<Stylesheet>], viewport: &Viewport) -> Rc<Rules> {
        let key: Vec<usize> = sheets.iter().map(|s| Rc::as_ptr(s) as usize).collect();
        let known = CACHE.with(|c| c.borrow().get(&key).filter(|c| c.viewport == *viewport).map(|c| c.rules.clone()));
        known.unwrap_or_else(|| {
            let rules = Rc::new(Rules::made_of(sheets, viewport));
            let c = Cached { viewport: *viewport, _sheets: sheets.to_vec(), rules: rules.clone() };
            // Scripts that change rules one by one make many.
            if CACHE.with(|c| c.borrow().len()) > 16 {
                Rules::drop_unused();
            }
            CACHE.with(|all| all.borrow_mut().insert(key, c));
            rules
        })
    }
    /// Forgets rules that no page has any more.
    fn drop_unused() {
        CACHE.with(|c| c.borrow_mut().retain(|_, c| Rc::strong_count(&c.rules) > 1));
    }
    /// Adds the rules of more sheets behind all others, if nobody else has
    /// these rules. None of them may be in a layer.
    fn extend(own: &mut Rc<Rules>, sheets: &[Rc<Stylesheet>], viewport: &Viewport) -> bool {
        CACHE.with(|c| c.borrow_mut().retain(|_, c| !Rc::ptr_eq(&c.rules, own) || Rc::strong_count(&c.rules) > 2));
        let Some(r) = Rc::get_mut(own) else { return false };
        let from = r.entries.len();
        for s in sheets {
            r.add(s, ORIGIN_AUTHOR, &HashMap::default(), viewport);
        }
        let new = Asks::of(&r.entries[from..]);
        r.asks.sized |= new.sized;
        r.asks.styled |= new.styled;
        r.asks.counts |= new.counts;
        r.asks.attributes |= new.attributes;
        true
    }
    fn made_of(sheets: &[Rc<Stylesheet>], viewport: &Viewport) -> Rules {
        let mut r = Rules::default();
        let ranks = layer_ranks(sheets, viewport);
        for s in sheets {
            r.add(s, ORIGIN_AUTHOR, &ranks, viewport);
        }
        r.asks = Asks::of(&r.entries);
        r
    }

    /// Makes a rule known by what its selector ends in.
    fn index(&mut self, i: u32, sel: &Selector, scopes: &[Rc<Scope>]) {
        let subject = sel.subject();
        let host = Selector { compounds: vec![(subject.to_vec(), sel.compounds[0].1)], pseudo: None, specificity: 0 };
        if host.any(&|s| matches!(s, Simple::Host(_) | Simple::HostContext(_)) || !scopes.is_empty() && matches!(s, Simple::Scope)) {
            self.host.push(i);
        }
        match subject.first() {
            Some(Simple::Slotted(_)) => self.slotted.push(i),
            Some(Simple::Part(_) | Simple::Transition(..) | Simple::Cue(_)) => self.parts.push(i),
            _ => match subject_keys(subject) {
                Some(keys) => {
                    let map = self.named.entry(sel.pseudo).or_default();
                    keys.into_iter()
                        .for_each(|k| map.entry(k).or_default().push(Candidate::new(i, sel, k)));
                }
                None => self.other.entry(sel.pseudo).or_default().push(Candidate::new(i, sel, 0)),
            },
        }
    }

    fn add(&mut self, sheet: &Stylesheet, origin: u8, ranks: &HashMap<Rc<str>, u32>, viewport: &Viewport) {
        for rule in &sheet.rules {
            if !rule.media.iter().all(|m| media::matches(m, viewport)) {
                continue;
            }
            let layer = rule.layer.as_ref().map_or(u32::MAX, |l| ranks.get(l).copied().unwrap_or(u32::MAX));
            for sel in rule.selectors.iter() {
                let i = self.entries.len() as u32;
                self.index(i, sel, &rule.scopes);
                self.entries.push(Entry {
                    selector: sel.clone(),
                    declarations: rule.declarations.clone(),
                    origin: origin + if rule.starting { STARTING } else { 0 },
                    layer,
                    order: i,
                    containers: rule.containers.clone(),
                    scopes: rule.scopes.clone(),
                    owner: sheet.owner,
                    above: above(sel),
                    chain: chain(sel),
                    needs: needs(sel.subject()),
                });
            }
        }
    }

    /// Adds the rules that match an element of the tree they belong to.
    #[allow(clippy::too_many_arguments)]
    fn collect(
        &self,
        doc: &Document,
        n: NodeId,
        names: &Names,
        pseudo: Option<PseudoElement>,
        ctx: &MatchContext,
        around: &Around,
        up: Option<&Ancestors>,
        out: &mut Vec<Matched>,
    ) {
        let mut visit = |l: &[Candidate]| {
            for c in l {
                if !c.may_fit(names, up) {
                    continue;
                }
                let r = &self.entries[c.rule as usize];
                if !r.needs.iter().all(|&h| names.has(h)) || !up.is_none_or(|u| u.may_have(&r.above) && u.may_fit(&r.chain)) {
                    continue;
                }
                let Some(near) = r.near(doc, (n, false), ctx, &|| r.selector.matches(doc, n, ctx)) else { continue };
                if r.is_inside(around, n, pseudo) {
                    out.push(((r.origin, r.layer, r.strength(near), r.order), r.declarations.clone()));
                }
            }
        };
        if let Some(l) = self.other.get(&pseudo) {
            visit(l);
        }
        if let Some(m) = self.named.get(&pseudo) {
            names
                .all()
                .filter_map(|h| m.get(h))
                .for_each(|l| visit(l));
        }
    }
}

/// The origin and layer of a rule, and which of the matched ones it is.
type Level = (u8, u32, usize);
type Matched = (Key, Rc<[Declaration]>);

/// Whether a property applies to cues (WebVTT §8.2.1).
fn fits_cue(name: &str) -> bool {
    const GROUPS: [&str; 7] = ["background", "font", "outline", "text-decoration", "animation", "transition", "--"];
    matches!(name, "color" | "opacity" | "visibility" | "text-shadow" | "line-height" | "white-space" | "white-space-collapse" | "text-wrap-mode" | "text-combine-upright" | "ruby-position")
        || GROUPS.iter().any(|g| name.starts_with(g))
}

/// How many steps up the nearest scope begins in which `test` is true of an
/// element (CSS Cascade 6 §2.5).
fn scoped(scopes: &[Rc<Scope>], tree: &Tree, n: Place, test: &dyn Fn() -> bool) -> Option<u32> {
    let Some((own, outer)) = scopes.split_last() else { return test().then_some(u32::MAX) };
    let Tree { doc, ctx, .. } = *tree;
    let any = |l: &[Selector], (n, host): Place| {
        l.iter().any(|s| s.pseudo.is_none() && if host { s.matches_host(doc, n, ctx) } else { s.matches(doc, n, ctx) })
    };
    // The scope around does not matter to most.
    let alone = own.roots.as_ref().is_none_or(|l| !l.iter().any(|s| s.any(&|s| matches!(s, Simple::Scope))));
    let mut steps = 0;
    let mut at = Some(n);
    while let Some(root) = at {
        at = tree.up(root);
        let starts = || match &own.roots {
            Some(l) => any(l, root),
            None => tree.owner.map_or(at.is_none(), |o| o == root.0),
        };
        if (!alone || starts()) && scoped(outer, tree, root, &|| alone || starts()).is_some() {
            let before = ctx.scope.replace(Some(root.0));
            let mut cut = false;
            let mut inside = Some(n).filter(|_| !own.limits.is_empty());
            while let Some(i) = inside.filter(|_| !cut) {
                cut = any(&own.limits, i);
                inside = if i == root { None } else { tree.up(i) };
            }
            let hit = !cut && test();
            ctx.scope.set(before);
            if hit {
                return Some(steps);
            }
        }
        steps += 1;
    }
    None
}

/// A node, and whether it is there as the host of the tree in question.
type Place = (NodeId, bool);

struct Tree<'a> {
    doc: &'a Document,
    ctx: &'a MatchContext,
    /// Where the sheet of a rule stands.
    owner: Option<NodeId>,
}

impl Tree<'_> {
    /// What a node is in: an element, the host or at last the document.
    fn up(&self, (n, host): Place) -> Option<Place> {
        let p = self.doc.parent(n).filter(|_| !host)?;
        Some(self.doc.shadow(p).map_or((p, false), |s| (s.host, true)))
    }
}

impl Entry {
    /// How near the scope of the rule is, if it applies.
    fn near(&self, doc: &Document, at: Place, ctx: &MatchContext, test: &dyn Fn() -> bool) -> Option<u32> {
        scoped(&self.scopes, &Tree { doc, ctx, owner: self.owner }, at, test)
    }
    fn strength(&self, near: u32) -> u64 {
        (self.selector.specificity as u64) << 32 | (u32::MAX - near) as u64
    }
    /// Whether the containers around an element are as the rule wants them.
    fn is_inside(&self, around: &Around, n: NodeId, pseudo: Option<PseudoElement>) -> bool {
        self.containers.iter().all(|q| around.matches(q, n, pseudo.is_some(), beside(around.doc.document_element(), n, pseudo)))
    }
}

/// Whether a pseudo-element is beside its element, which has no say in how
/// large it is then.
fn beside(root: Option<NodeId>, n: NodeId, p: Option<PseudoElement>) -> bool {
    root != Some(n) && matches!(p, Some(PseudoElement::ScrollButton(_) | PseudoElement::ScrollMarker | PseudoElement::ScrollMarkerGroup | PseudoElement::ColumnMarker(_)))
}

/// Whether a property applies to `::first-line` or `::first-letter` (CSS
/// Pseudo-Elements 4 §2).
fn is_for_text(name: &str, letter: bool) -> bool {
    const ALL: [&str; 20] = [
        "--", "all", "animation", "background", "baseline-", "color", "direction", "dominant-baseline", "font", "letter-spacing", "line-height",
        "alignment-baseline", "opacity", "ruby-", "text-", "vertical-align", "-webkit-text-", "word-spacing", "unicode-bidi", "writing-mode",
    ];
    const LETTER: [&str; 8] = ["border", "box-decoration-break", "box-shadow", "float", "initial-letter", "margin", "padding", "-webkit-box-shadow"];
    ALL.iter().any(|p| name.starts_with(p)) || letter && LETTER.iter().any(|p| name.starts_with(p))
}

/// Whether a property applies to `::marker` (CSS Lists 3 §3.1.1).
fn is_for_markers(name: &str) -> bool {
    const ALL: [&str; 24] = [
        "--", "all", "animation", "color", "content", "cursor", "direction", "display", "font", "hyphens", "letter-spacing", "line-break", "line-height",
        "overflow-wrap", "quotes", "tab-size", "text-", "transition", "unicode-bidi", "white-space", "word-", "-webkit-text-", "-webkit-line-break", "hyphenate-",
    ];
    ALL.iter().any(|p| name.starts_with(p))
}
/// Whether pages can set a property of a button that asks for a permission.
fn is_for_askers(name: &str) -> bool {
    const NOT: [&str; 26] = [
        "all", "background", "border-image", "clip", "mask", "-webkit-mask", "filter", "backdrop-filter", "transform", "translate", "rotate", "scale", "perspective",
        "cursor", "contain", "content", "corner", "text-", "-webkit-text-", "overflow", "white-space", "will-change", "zoom", "mix-blend-mode", "offset", "align-items",
    ];
    name == "background-color" || !NOT.iter().any(|p| name.starts_with(p)) && !matches!(name, "justify-content" | "-webkit-box-reflect")
}
/// Whether pages can set a property of the picture on such a button.
fn is_for_icons(name: &str) -> bool {
    name.starts_with("fill") || name.starts_with("stroke") || name.starts_with("margin") || matches!(name, "height" | "min-height" | "max-height" | "display" | "color")
}
/// Keeps the text of such a button where it can be seen, and as large as the
/// button that it seems to be.
fn keep_honest(s: &mut ComputedStyle) {
    let em = s.text.font_size;
    let t = s.text_mut();
    t.font_weight = t.font_weight.max(200.0);
    let within = |v: &Lp, lo: f32, hi: f32| Lp::px(v.resolve(em).clamp(lo * em, hi * em));
    t.word_spacing = within(&t.word_spacing, 0.0, 0.5);
    t.letter_spacing = within(&t.letter_spacing, -0.05, 0.2);
    if s.raw("font-style").is_some() {
        s.set_raw("font-style", None);
        s.text_mut().italic = false;
    }
    if s.box_shadow.len() > 1 || s.box_shadow.iter().any(|b| b.inset) {
        s.box_shadow = Rc::from([]);
    }
    let height = |v: &Size, none: f32| match v {
        Size::Lp(l) => l.resolve(0.0).clamp(em, 3.0 * em),
        _ => none,
    };
    s.min_height = Size::Lp(Lp::px(height(&s.min_height, em)));
    s.max_height = Size::Lp(Lp::px(height(&s.max_height, 3.0 * em)));
    // The two sides are alike, and only what does not have a size of its own
    // has room around its text.
    let room = |given: bool, v: &Lp, most: f32| Lp::px(if given { 0.0 } else { v.resolve(0.0).clamp(0.0, most * em) });
    s.padding[LEFT] = room(s.width != Size::Auto, &s.padding[LEFT], 5.0);
    s.padding[RIGHT] = s.padding[LEFT].clone();
    s.padding[TOP] = room(s.height != Size::Auto, &s.padding[TOP], 1.0);
    s.padding[BOTTOM] = s.padding[TOP].clone();
}
/// The picture has the colour of the text or what `fill` says, and no size
/// that would hide it.
fn settle_icon(s: &mut ComputedStyle, em: f32) {
    s.background_color = match s.text.fill {
        crate::style::SvgPaint::Color(c) => c,
        _ => Some(Color::rgba(0, 0, 0, 0)),
    };
    let px = |v: &Size, none: f32| match v {
        Size::Lp(l) => l.resolve(0.0),
        _ => none,
    };
    let h = px(&s.height, 1.3 * em).min(px(&s.max_height, f32::MAX)).max(px(&s.min_height, 0.0)).clamp(em, 1.5 * em);
    let gap = |v: &Size| Size::Lp(Lp::px(px(v, 0.0).clamp(0.0, 3.0 * em)));
    let end = if s.text.rtl { LEFT } else { RIGHT };
    s.margin = std::array::from_fn(|i| if i == end { gap(&s.margin[i]) } else { Size::Lp(Lp::ZERO) });
    (s.width, s.height) = (Size::Lp(Lp::px(h)), Size::Lp(Lp::px(h)));
}
/// Whether a property applies to highlights like `::selection` (CSS
/// Pseudo-Elements 4 §3.2).
fn is_for_highlights(name: &str) -> bool {
    const ALL: [&str; 11] = ["--", "all", "color", "background", "text-decoration", "text-shadow", "text-underline", "-webkit-text-", "stroke", "fill", "forced-color-adjust"];
    ALL.iter().any(|p| name.starts_with(p))
}

/// Whether a declaration keeps the usual colours of the selection away.
fn colors(d: &Declaration) -> bool {
    let plain = !matches!(&*d.value, [Token::Ident(v)] if v.starts_with("revert"));
    plain && matches!(&*d.name, "color" | "background" | "background-color" | "text-shadow" | "text-decoration-thickness" | "text-decoration" | "text-decoration-line")
}

thread_local!(static NONE: Rc<ComputedStyle> = Rc::default());

impl Stylist {
    /// All rules for an element, wherever they come from.
    fn collect(&self, doc: &Document, n: NodeId, pseudo: Option<PseudoElement>, ctx: &MatchContext, around: &Around) -> Vec<Matched> {
        if !matches!(pseudo, Some(PseudoElement::ScrollButton(4..))) {
            ctx.part.set(pseudo);
        }
        let mut out = match pseudo {
            Some(PseudoElement::Highlight(1..)) => self.collect(doc, n, Some(crate::highlight::ANY), ctx, around),
            Some(p @ PseudoElement::ScrollButton(0..=3)) => {
                let course = around.cx.parent.text.course();
                let same = (4..8).map(PseudoElement::ScrollButton).filter(|l| l.on_side(course) == p);
                same.chain([crate::selector::ANY_SIDE]).flat_map(|l| self.collect(doc, n, Some(l), ctx, around)).collect()
            }
            _ => Vec::new(),
        };
        let Some(e) = doc.element(n) else { return out };
        // All columns have the same rules.
        let pseudo = match pseudo {
            Some(PseudoElement::ColumnMarker(_)) => Some(PseudoElement::ColumnMarker(0)),
            p => p,
        };
        // Pseudo-elements often have no rules at all.
        let any = |r: &Rules| r.named.contains_key(&pseudo) || r.other.contains_key(&pseudo);
        if !doc.has_shadow && !any(&self.ua) && !any(&self.author) {
            return out;
        }
        let names = Names::of(doc, n, e);
        let up = self.ancestors.borrow();
        let up = ctx.log.is_some().then_some(&*up);
        self.ua
            .collect(doc, n, &names, pseudo, ctx, around, up, &mut out);
        if !doc.has_shadow {
            self.author
                .collect(doc, n, &names, pseudo, ctx, around, up, &mut out);
            return out;
        }
        let root = doc.root(n);
        let of = |tree: NodeId| if doc.shadow(tree).is_some() { self.shadows.get(&tree).map(|r| &**r) } else { Some(&*self.author) };
        if let Some(r) = of(root) {
            let from = out.len();
            r.collect(doc, n, &names, pseudo, ctx, around, up, &mut out);
            if doc.is_overlay(root) {
                // The page may change all of a view transition.
                out[from..].iter_mut().for_each(|m| m.0 .0 = ORIGIN_HINT);
            }
        }
        // Rules from inside for the host.
        if let Some(r) = doc.element(n).and_then(|e| e.shadow).and_then(of) {
            for r in r.host.iter().map(|&i| &r.entries[i as usize]) {
                if r.selector.pseudo != pseudo {
                    continue;
                }
                let Some(near) = r.near(doc, (n, true), ctx, &|| r.selector.matches_host(doc, n, ctx)) else { continue };
                if r.is_inside(around, n, pseudo) {
                    out.push(((ORIGIN_SHADOW + r.origin - ORIGIN_AUTHOR, r.layer, r.strength(near), r.order), r.declarations.clone()));
                }
            }
        }
        // Rules for what is shown in a slot, which may be a slot again.
        let mut slot = doc.assigned_slot(n);
        while let Some(s) = slot {
            if let Some(r) = of(doc.root(s)) {
                for r in r.slotted.iter().map(|&i| &r.entries[i as usize]) {
                    let hit = r.selector.pseudo == pseudo && matches!(r.selector.subject().first(), Some(Simple::Slotted(l)) if l.iter().any(|x| x.matches(doc, n, ctx)));
                    let rest = Selector { compounds: r.selector.compounds[1..].to_vec(), pseudo: None, specificity: 0 };
                    let Some(near) = r.near(doc, (s, false), ctx, &|| hit && rest.matches(doc, s, ctx)) else { continue };
                    if r.is_inside(around, n, pseudo) {
                        out.push(((ORIGIN_SHADOW + r.origin - ORIGIN_AUTHOR, r.layer, r.strength(near), r.order), r.declarations.clone()));
                    }
                }
            }
            slot = doc.assigned_slot(s);
        }
        // Rules from the tree around the host for its parts.
        if let Some(host) = doc.shadow(root).map(|s| s.host).filter(|_| doc.attr(n, "part").is_some()) {
            if let Some(r) = of(doc.root(host)) {
                for r in r.parts.iter().map(|&i| &r.entries[i as usize]) {
                    let hit = || r.selector.pseudo == pseudo && r.selector.matches(doc, n, ctx);
                    let near = r.near(doc, (host, false), ctx, &hit).filter(|_| r.is_inside(around, n, pseudo));
                    let own = doc.picker(host) == Some(n) || doc.is_overlay(root);
                    if let Some(near) = near {
                        let place = if own { (r.layer, r.strength(near)) } else { (u32::MAX, u64::MAX) };
                        out.push(((r.origin, place.0, place.1, r.order), r.declarations.clone()));
                    }
                }
            }
        }
        // Rules for cues, from their own file and from the page of the video.
        if pseudo.is_none() && doc.attr(n, "part") == Some(crate::selector::CUE) {
            let up = |n: NodeId| doc.shadow(doc.root(n)).map(|s| s.host);
            let video = std::iter::successors(up(n), |&n| up(n)).last();
            // Those of their file count as if they came later.
            for (tree, later) in [(Some(root), 1 << 31), (video.map(|v| doc.root(v)), 0)] {
                let (Some(r), Some(video)) = (tree.and_then(of), video) else { continue };
                for r in r.parts.iter().map(|&i| &r.entries[i as usize]) {
                    let hit = || matches!(r.selector.subject().first(), Some(Simple::Cue(_))) && r.selector.matches(doc, n, ctx);
                    let near = r.near(doc, (video, false), ctx, &hit).filter(|_| r.is_inside(around, n, pseudo));
                    let Some(near) = near else { continue };
                    let good = |d: &&Declaration| fits_cue(&d.name);
                    let l = if r.declarations.iter().all(|d| good(&d)) { r.declarations.clone() } else { r.declarations.iter().filter(good).cloned().collect() };
                    out.push(((r.origin, r.layer, r.strength(near), r.order | later), l));
                }
            }
        }
        out
    }

    /// What the units that depend on the root element count from.
    pub fn root_look(&self) -> crate::media::RootLook {
        let look = self.root.get();
        if crate::values::ROOT_FONT_ASKED.get() { look } else { crate::media::RootLook { bars: look.bars, ..Default::default() } }
    }
    /// Keeps what units take from the root element.
    pub fn note_root(&self, s: Option<&ComputedStyle>, fonts: &dyn FontUnits) {
        self.root.set(s.map_or_else(Default::default, |s| {
            let font = fonts.sizes(&s.text);
            let line = match s.text.line_height {
                crate::style::LineHeight::Normal => font.line,
                crate::style::LineHeight::Number(n) => n * s.text.font_size,
                crate::style::LineHeight::Px(p) => p,
            };
            let (stable, both) = s.gutters();
            let bar = s.bar_width(15.0);
            let steady = |o| o == Overflow::Scroll;
            let side = steady(s.overflow_y) || stable && s.scrolls(false);
            let wide = if !side { 0.0 } else if stable && both { 2.0 * bar } else { bar };
            crate::media::RootLook { font: Some(font), line, bars: (wide, if steady(s.overflow_x) { bar } else { 0.0 }) }
        }));
    }

    /// The names and values that rules give to a pseudo-element.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn declared(
        &self,
        doc: &Document,
        n: NodeId,
        pseudo: PseudoElement,
        parent: &ComputedStyle,
        root_size: f32,
        ctx: &MatchContext,
        fonts: &dyn FontUnits,
    ) -> Vec<(Rc<str>, Rc<[Token]>)> {
        let cx = ApplyContext { parent, root_font_size: root_size, viewport: self.viewport, fonts, sibling: (1, 1), is_root: false, element: Some((doc, n)) };
        let around = Around { doc, all: &self.containers, cx };
        let matched = self.collect(doc, n, Some(pseudo), ctx, &around);
        matched.iter().flat_map(|m| m.1.iter()).map(|d| (d.name.clone(), d.value.clone())).collect()
    }

    /// The style of one element or pseudo-element below a styled parent.
    pub fn style_element(
        &self,
        doc: &Document,
        n: NodeId,
        pseudo: Option<PseudoElement>,
        parent: &ComputedStyle,
        root_size: f32,
        ctx: &MatchContext,
        fonts: &dyn FontUnits,
        anim: Option<&dyn Animator>,
    ) -> ComputedStyle {
        let s = self.compute(
            doc, n, pseudo, parent, None, root_size, false, ctx, fonts, anim,
        );
        if NONE.with(|none| Rc::ptr_eq(&s, none)) {
            let mut s = self.inherit(parent);
            adjust(&mut s, parent, false);
            return s;
        }
        Rc::try_unwrap(s).unwrap_or_else(|s| (*s).clone())
    }

    pub fn style_document(
        &self,
        doc: &Document,
        ctx: &MatchContext,
        fonts: &dyn FontUnits,
        anim: Option<&dyn Animator>,
    ) -> StyleTree {
        self.containers.styles.borrow_mut().clear();
        self.begin();
        self.moving.borrow_mut().clear();
        let mut tree = StyleTree {
            counters: self.counters.clone(),
            ..Default::default()
        };
        let Some(root) = doc.document_element() else {
            return tree;
        };
        let initial = ComputedStyle::default();
        let mut root_size = initial.text.font_size;
        let bars = self.has_scrollbar_rules();
        // Depth-first without recursion, so deep documents cannot overflow the stack.
        let mut stack = vec![(root, None::<Rc<ComputedStyle>>)];
        // Trees of other documents only matter to those that refer to them.
        let outside = doc.externals.values().filter(|&&n| doc.element(n).is_some());
        let around = Rc::new(ComputedStyle::default());
        let mut outside: Vec<_> = outside.map(|&n| (n, Some(around.clone()))).collect();
        while let Some((n, parent)) = stack.pop().or_else(|| outside.pop()) {
            let is_root = parent.is_none();
            let Some(style) = self.visit(doc, n, parent, root_size, bars, ctx, fonts, anim, &mut tree) else { continue };
            if is_root {
                root_size = style.text.font_size;
            }
            for &c in doc.flat_children(n).iter().rev() {
                if doc.element(c).is_some() {
                    stack.push((c, Some(style.clone())));
                }
            }
        }
        self.begin();
        self.instantiate(&mut tree, doc, root_size, ctx, fonts, anim);
        tree.propagate_to_viewport(doc, root);
        tree
    }

    /// Styles an element and its pseudo-elements. Returns nothing if it is
    /// not displayed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn visit(
        &self,
        doc: &Document,
        n: NodeId,
        parent: Option<Rc<ComputedStyle>>,
        mut root_size: f32,
        bars: bool,
        ctx: &MatchContext,
        fonts: &dyn FontUnits,
        anim: Option<&dyn Animator>,
        tree: &mut StyleTree,
    ) -> Option<Rc<ComputedStyle>> {
        {
            let parent_style = parent.as_deref().unwrap_or(&self.initial);
            if parent.is_none() {
                self.note_root(None, fonts);
            }
            self.ancestors.borrow_mut().enter(doc, n);
            let mut style = self.compute(
                doc,
                n,
                None,
                parent_style,
                parent.as_ref(),
                root_size,
                parent.is_none(),
                ctx,
                fonts,
                anim,
            );
            if self.has_new_look(doc, n, &style, tree) {
                style = self.compute(doc, n, None, parent_style, parent.as_ref(), root_size, false, ctx, fonts, anim);
            }
            if doc.has_shadow && doc.is_html(n, "button") && doc.parent(n).is_some_and(|p| doc.looks(p, BASE_SELECT) && doc.picker_button(p) == Some(n)) {
                Rc::make_mut(&mut style).set_inert(true);
            }
            if style.is_inert() && doc.attr(n, "inert").is_some() && !doc.element(n).is_some_and(|e| e.ns == rustium_dom::Namespace::Html) {
                Rc::make_mut(&mut style).set_inert(parent.as_ref().is_some_and(|p| p.is_inert()));
            }
            // Only the browser says what is above the page.
            if style.raw("overlay").is_some() {
                Rc::make_mut(&mut style).set_raw("overlay", None);
            }
            if !doc.top_layer.is_empty() {
                // A modal dialog keeps everything else from being used.
                let layer = doc.element(n).map_or(0, |e| e.state.layer);
                let modal = if parent.is_none() || layer >= 2 { doc.blocker(n) } else { None };
                if modal.is_some() {
                    Rc::make_mut(&mut style).set_inert(modal != Some(n) || doc.attr(n, "inert").is_some());
                }
                if layer != 0 {
                    Rc::make_mut(&mut style).set_raw("overlay", Some([Token::Ident("auto".into())].into()));
                }
            }
            if doc.element(n).is_some_and(|e| e.state.layer != 0) && (!style.is_out_of_flow() || style.display == Display::Contents) {
                let s = Rc::make_mut(&mut style);
                if !s.is_out_of_flow() {
                    s.position = Position::Absolute;
                }
                s.display = if s.display == Display::Contents { Display::Block } else { s.display.blockified() };
            }
            // Ruby only becomes a block where it is laid out.
            let ruby = matches!(style.display, Display::Ruby | Display::RubyText);
            if style.display != style.display.blockified() && !ruby && doc.is_html(n, "legend") {
                let s = Rc::make_mut(&mut style);
                s.display = s.display.blockified();
            }
            if bars && (style.is_scroll_container() || parent.is_none() || doc.is_html(n, "body")) {
                let part = |p| {
                    self.compute(
                        doc,
                        n,
                        Some(p),
                        &style,
                        None,
                        root_size,
                        false,
                        ctx,
                        fonts,
                        None,
                    )
                };
                let bar = part(PseudoElement::Scrollbar);
                // Rules that say nothing about the size leave the usual bar.
                let given = [&bar.width, &bar.height].into_iter().find_map(|s| match s {
                    crate::values::Size::Lp(l) => Some(l.resolve(0.0)),
                    _ => None,
                });
                if bar.display == Display::None || given.is_some() {
                    let fill = |s: &ComputedStyle| Some(s.background_fill()).filter(|c| c.a != 0);
                    let thumb = part(PseudoElement::ScrollbarThumb);
                    // A border that the background leaves out sets it apart.
                    let gap = match thumb.background.clip.last() {
                        Some(BoxArea::Padding | BoxArea::Content) => thumb.border(LEFT),
                        _ => 0.0,
                    };
                    let round = thumb.border_radius[0].0.resolve(given.unwrap_or(0.0));
                    let width = if bar.display == Display::None {
                        0.0
                    } else {
                        given.unwrap_or(0.0)
                    };
                    Rc::make_mut(&mut style).scrollbar = Some((
                        width,
                        fill(&thumb),
                        fill(&part(PseudoElement::ScrollbarTrack)),
                        [round, gap],
                    ));
                }
            }
            self.containers.record(n, &style);
            if parent.is_none() {
                root_size = style.text.font_size;
                self.note_root(Some(&style), fonts);
            }
            if style.display == Display::None {
                tree.styles[n.0 as usize] = Some(style);
                if let Some(a) = anim {
                    a.hidden(n);
                }
                return None;
            }
            for p in [PseudoElement::Checkmark, PseudoElement::Before, PseudoElement::After, PseudoElement::PickerIcon, PseudoElement::PermissionIcon] {
                let shown = match p {
                    PseudoElement::Checkmark => doc.is_html(n, "option"),
                    PseudoElement::PickerIcon => doc.looks(n, BASE_SELECT) && doc.is_html(n, "select") && !doc.is_list_box(n),
                    PseudoElement::PermissionIcon => doc.element(n).is_some_and(rustium_dom::is_asker),
                    _ => true,
                };
                if !shown {
                    continue;
                }
                let ps = self.compute(
                    doc,
                    n,
                    Some(p),
                    &style,
                    Some(&style),
                    root_size,
                    false,
                    ctx,
                    fonts,
                    anim,
                );
                if ps.has_content() && ps.display != Display::None {
                    tree.pseudo.insert((n, p), ps);
                }
            }
            if style.is_list_item() {
                let ps = self.compute(
                    doc,
                    n,
                    Some(PseudoElement::Marker),
                    &style,
                    Some(&style),
                    root_size,
                    false,
                    ctx,
                    fonts,
                    anim,
                );
                tree.pseudo.insert((n, PseudoElement::Marker), ps);
            }
            let part = |p, anim| self.compute(doc, n, Some(p), &style, Some(&style), root_size, false, ctx, fonts, anim);
            let given = |s: &Rc<ComputedStyle>| !NONE.with(|n| Rc::ptr_eq(s, n));
            let block = !matches!(style.display, Display::Inline | Display::Ruby | Display::Contents | Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid);
            let mut letter = if block { part(PseudoElement::FirstLetter, anim) } else { NONE.with(Rc::clone) };
            if given(&letter) {
                let l = Rc::make_mut(&mut letter);
                l.position = Position::Static;
                l.display = if l.is_floating() { Display::Block } else { Display::Inline };
                tree.pseudo.insert((n, PseudoElement::FirstLetter), letter);
            }
            let line = if block { part(PseudoElement::FirstLine, None) } else { NONE.with(Rc::clone) };
            if given(&line) {
                // Not much else applies to it.
                let line = ComputedStyle {
                    display: Display::Inline,
                    background: line.background.clone(),
                    background_color: line.background_color,
                    text_decoration: line.text_decoration,
                    text_decoration_color: line.text_decoration_color,
                    by_font: line.by_font,
                    ..ComputedStyle::inherit_from(&line)
                };
                tree.pseudo.insert((n, PseudoElement::FirstLine), Rc::new(line));
            }
            // Highlights are inherited apart from everything else.
            let selection = Some(part(PseudoElement::Selection, None)).filter(given);
            let outer = || tree.pseudo(doc.flat_parent(n)?, PseudoElement::Selection).cloned();
            let selection = match (selection, parent.as_ref().and_then(|_| outer())) {
                (Some(mut s), Some(o)) if s.background_fill().a == 0 => {
                    let own = Rc::make_mut(&mut s);
                    own.background = o.background.clone();
                    own.background_color = o.background_color;
                    Some(s)
                }
                (None, Some(mut o)) => {
                    // A colour that was not given is that of the text.
                    if o.text.color == parent_style.text.color && o.text.color != style.text.color {
                        Rc::make_mut(&mut Rc::make_mut(&mut o).text).color = style.text.color;
                    }
                    Some(o)
                }
                (s, _) => s,
            };
            if let Some(s) = selection {
                tree.pseudo.insert((n, PseudoElement::Selection), s);
            }
            self.visit_carousel(doc, n, parent.as_ref(), &style, root_size, ctx, fonts, anim, tree);
            if doc.element(n).is_some_and(|e| e.state.layer != 0) {
                tree.pseudo.insert((n, PseudoElement::Backdrop), part(PseudoElement::Backdrop, anim));
            }
            if doc.is_html(n, "input") && doc.attr(n, "type").is_some_and(|t| t.eq_ignore_ascii_case("file")) {
                tree.pseudo.insert((n, PseudoElement::FileButton), part(PseudoElement::FileButton, None));
            }
            if doc.is_html(n, "input") || doc.is_html(n, "textarea") {
                let ps = self.compute(
                    doc,
                    n,
                    Some(PseudoElement::Placeholder),
                    &style,
                    Some(&style),
                    root_size,
                    false,
                    ctx,
                    fonts,
                    None,
                );
                tree.pseudo.insert((n, PseudoElement::Placeholder), ps);
            }
            self.ancestors.borrow_mut().descend(doc, n);
            tree.styles[n.0 as usize] = Some(style.clone());
            if crate::instances::is_use(doc, n) {
                tree.uses.insert(n, crate::Instance::default());
            }
            Some(style)
        }
    }

    /// Styles the buttons and markers that scroll. They are beside what they
    /// belong to, and so what is around that is what places them.
    #[allow(clippy::too_many_arguments)]
    fn visit_carousel(&self, doc: &Document, n: NodeId, parent: Option<&Rc<ComputedStyle>>, style: &Rc<ComputedStyle>, root_size: f32, ctx: &MatchContext, fonts: &dyn FontUnits, anim: Option<&dyn Animator>, tree: &mut StyleTree) {
        let any = *self.carousels.get_or_init(|| {
            let is = |p: &Option<PseudoElement>| matches!(p, Some(PseudoElement::ScrollButton(_) | PseudoElement::ScrollMarker | PseudoElement::Column | PseudoElement::ColumnMarker(_)));
            let has = |r: &Rules| r.named.keys().chain(r.other.keys()).any(is);
            has(&self.author) || self.kinds.iter().any(|r| has(r))
        });
        let group = !style.raw.is_empty() && style.raw("scroll-marker-group").is_some_and(|v| !v.iter().any(|t| t.is_ident("none")));
        let links = !style.raw.is_empty() && style.raw("scroll-target-group").is_some_and(|v| v.iter().any(|t| t.is_ident("auto")));
        tree.carousels.remove(&n);
        tree.columned.remove(&n);
        if !any && !group && !links {
            return;
        }
        let mut found = links;
        // Only what is around matters to them, not how the inside is laid out.
        let holder = |p: Display| {
            let mut s = (**style).clone();
            s.display = p;
            Rc::new(s)
        };
        let around = match parent.map_or(Display::Block, |p| p.display) {
            p if p == style.display => style.clone(),
            p => holder(p),
        };
        self.boxes_only.set(true);
        let given = |s: &Rc<ComputedStyle>| !NONE.with(|n| Rc::ptr_eq(s, n));
        let make = |p, anim| self.compute(doc, n, Some(p), &around, None, root_size, false, ctx, fonts, anim);
        if any {
            for p in PseudoElement::BUTTONS {
                let mut s = make(p, anim);
                if s.has_content() && s.display != Display::None {
                    // Its look depends on that.
                    if ctx.carousels.states.get(&(n, Some(p))).is_none_or(|b| b & crate::selector::carousel::ENABLED == 0) {
                        Rc::make_mut(&mut s).set_raw("-rustium-disabled", Some([Token::Ident("on".into())].into()));
                    }
                    tree.pseudo.insert((n, p), s);
                    found = true;
                }
            }
        }
        // The viewport may take the overflow of the body.
        let root = doc.document_element();
        let taken = doc.is_html(n, "body") && !style.is_contained() && doc.parent(n) == root
            && root.and_then(|r| tree.get(r)).is_some_and(|r| !r.clips() && !r.is_contained())
            && root.is_some_and(|r| doc.children(r).iter().find(|&&c| doc.is_html(c, "body")) == Some(&n));
        if group && (parent.is_none() || style.is_scroll_container() && !taken) {
            let mut s = make(PseudoElement::ScrollMarkerGroup, anim);
            if s.display != Display::None {
                // Nobody can change that.
                let own = Rc::make_mut(&mut s);
                own.display = own.display.blockified();
                let c = own.containment();
                let mut words = vec!["layout"];
                if !own.is_out_of_flow() || c.width && c.height {
                    words.insert(0, "size");
                }
                if own.contains_style() {
                    words.push("style");
                }
                if own.contains_paint() {
                    words.push("paint");
                }
                let mut value: Vec<Token> = Vec::new();
                for w in words {
                    if !value.is_empty() {
                        value.push(Token::Whitespace);
                    }
                    value.push(Token::Ident(w.into()));
                }
                own.set_raw("contain", Some(value.into()));
                tree.pseudo.insert((n, PseudoElement::ScrollMarkerGroup), s);
                found = true;
            }
        }
        if any {
            let s = make(PseudoElement::ScrollMarker, None);
            if given(&s) && s.has_content() {
                let group = tree.group_around(doc, n, style.position).and_then(|p| tree.pseudo.get(&(p, PseudoElement::ScrollMarkerGroup))).cloned();
                if let Some(g) = group {
                    let s = self.compute(doc, n, Some(PseudoElement::ScrollMarker), &g, None, root_size, false, ctx, fonts, anim);
                    if s.display != Display::None {
                        tree.pseudo.insert((n, PseudoElement::ScrollMarker), s);
                        found = true;
                    }
                }
            }
        }
        if any {
            for i in 0u16.. {
                if tree.pseudo.remove(&(n, PseudoElement::ColumnMarker(i))).is_none() {
                    break;
                }
            }
            let s = make(PseudoElement::Column, None);
            if given(&s) {
                tree.pseudo.insert((n, PseudoElement::Column), s);
                found = true;
            }
            let s = make(PseudoElement::ColumnMarker(0), None);
            if given(&s) && s.has_content() {
                found = true;
                // Here its own group will do.
                let own = || Some(n).filter(|&n| tree.pseudo.contains_key(&(n, PseudoElement::ScrollMarkerGroup)));
                let group = own().or_else(|| tree.group_around(doc, n, style.position)).and_then(|p| tree.pseudo.get(&(p, PseudoElement::ScrollMarkerGroup))).cloned();
                for i in 0..group.as_ref().map_or(0, |_| ctx.carousels.columns.get(&n).copied().unwrap_or(0)) {
                    let p = PseudoElement::ColumnMarker(i);
                    let s = self.compute(doc, n, Some(p), group.as_ref().expect("there are some"), None, root_size, false, ctx, fonts, anim);
                    if s.display == Display::None {
                        break;
                    }
                    tree.pseudo.insert((n, p), s);
                }
                tree.columned.insert(n);
            }
        }
        self.boxes_only.set(false);
        if found {
            tree.carousels.insert(n);
        }
    }

    /// Notes whether a select or its picker has `appearance: base-select`,
    /// and returns whether that has changed.
    fn has_new_look(&self, doc: &Document, n: NodeId, style: &ComputedStyle, tree: &mut StyleTree) -> bool {
        let base = style.appearance == Appearance::Base;
        let (select, bit) = if doc.is_html(n, "select") {
            (n, BASE_SELECT)
        } else {
            match doc.picker_of(n) {
                Some(s) => (s, BASE_PICKER),
                None => return false,
            }
        };
        if doc.looks(select, bit) == base {
            return false;
        }
        doc.set_look(select, bit, base);
        if bit == BASE_SELECT && doc.is_list_box(n) {
            doc.set_look(n, BASE_PICKER, base);
        }
        tree.switched.push(select);
        true
    }

    /// Styles some elements again whose animations have moved on, and
    /// whatever inherits from them. All of them are added to `done`.
    pub fn restyle(
        &self,
        tree: &mut StyleTree,
        doc: &Document,
        elements: &[NodeId],
        ctx: &MatchContext,
        fonts: &dyn FontUnits,
        anim: &dyn Animator,
        done: &mut rustium_dom::quick::HashSet<NodeId>,
    ) -> Change {
        const PARTS: [PseudoElement; 18] = PseudoElement::STYLED;
        let Some(root) = doc.document_element() else { return Change::All };
        // Scripts have made elements that are not in the page yet.
        if elements.iter().any(|&n| tree.own.iter().any(|o| o.0 == n)) {
            return Change::All;
        }
        let root_size = tree.get(root).map_or(16.0, |r| r.text.font_size);
        self.note_root(tree.get(root).map(|s| &**s), fonts);
        let bars = self.has_scrollbar_rules();
        let mut swaps = HashMap::default();
        // First lines have styles that are made from others.
        let mut layout = tree.pseudo.keys().any(|k| k.1 == PseudoElement::FirstLine);
        let mut stack: Vec<NodeId> = elements.to_vec();
        self.begin();
        // Boxes with a style that other elements have too cannot be told apart.
        let mut all = Vec::new();
        let mut flipped = Vec::new();
        while let Some(n) = stack.pop() {
            let Some(old) = tree.styles.get(n.0 as usize).clone() else {
                // Copies of what is not shown can be.
                layout |= !tree.uses.is_empty();
                continue;
            };
            let Some(parent) = doc.flat_parent(n).and_then(|p| tree.computed(p)).cloned() else { continue };
            if !done.insert(n) && !elements.contains(&n) {
                continue;
            }
            let parts = PARTS.map(|p| tree.pseudo.remove(&(n, p)));
            self.is_moving.set(true);
            let shown = self.visit(doc, n, Some(parent), root_size, bars, ctx, fonts, Some(anim), tree);
            self.is_moving.set(false);
            let new = tree.styles[n.0 as usize].clone().expect("the element was just styled");
            if shown.is_none() || old.display == Display::None {
                if shown.is_none() && old.display == Display::None {
                    continue;
                }
                layout = true;
                if shown.is_some() {
                    flipped.push(n);
                } else {
                    doc.flat_children(n).iter().for_each(|&c| tree.forget(doc, c));
                    tree.uses.remove(&n);
                }
                continue;
            }
            layout |= tree.columned.contains(&n);
            let mut pairs = vec![(old.clone(), new.clone())];
            for (p, old) in PARTS.into_iter().zip(parts) {
                match (old, tree.pseudo.get(&(n, p))) {
                    (Some(o), Some(new)) => pairs.push((o, new.clone())),
                    (None, None) => {}
                    // What is in a group inherits from it.
                    _ if p == PseudoElement::ScrollMarkerGroup => return Change::All,
                    _ => layout = true,
                }
            }
            if old.text != new.text {
                layout |= !old.recolors(&new);
                stack.extend(doc.flat_children(n).iter().copied().filter(|&c| doc.element(c).is_some()));
            }
            all.extend(pairs);
        }
        if !layout {
            let mut users: QuickMap<usize, u32> = all.iter().map(|(o, _)| (Rc::as_ptr(o) as usize, 0)).collect();
            for s in tree.styles.iter().filter_map(|s| s.1.as_ref()).chain(tree.pseudo.values()) {
                if let Some(n) = users.get_mut(&(Rc::as_ptr(s) as usize)) {
                    *n += 1;
                }
            }
            for (o, new) in all {
                let others = users.get(&(Rc::as_ptr(&o) as usize)).is_some_and(|&n| n > 0);
                if *o == *new {
                    // The boxes keep the style that they have.
                    if !others {
                        swaps.entry(Rc::as_ptr(&o)).or_insert(new);
                    }
                } else if others || !o.paints_only(&new) || swaps.insert(Rc::as_ptr(&o), new.clone()).is_some_and(|s: Rc<ComputedStyle>| *s != *new) {
                    layout = true;
                }
            }
        }
        self.begin();
        if layout || !swaps.is_empty() {
            self.instantiate(tree, doc, root_size, ctx, fonts, Some(anim));
        }
        if !flipped.is_empty() {
            return Change::Below(flipped);
        }
        if layout { Change::Layout } else { Change::Paint(swaps) }
    }

    #[allow(clippy::too_many_arguments)]
    fn compute(
        &self,
        doc: &Document,
        n: NodeId,
        pseudo: Option<PseudoElement>,
        parent: &ComputedStyle,
        share: Option<&Rc<ComputedStyle>>,
        root_size: f32,
        is_root: bool,
        ctx: &MatchContext,
        fonts: &dyn FontUnits,
        anim: Option<&dyn Animator>,
    ) -> Rc<ComputedStyle> {
        let Some(visited) = &ctx.visited else {
            return self.compute_one(doc, n, pseudo, parent, share, root_size, is_root, ctx, fonts, anim);
        };
        let link = pseudo.is_none() && doc.element(n).is_some_and(crate::selector::is_link);
        let inside = if link { visited(doc, n) } else { parent.plain.is_some() };
        let up = parent.plain.as_ref();
        let plain = self.compute_one(doc, n, pseudo, up.map_or(parent, |p| p), up.or(share), root_size, is_root, ctx, fonts, anim);
        if !inside || NONE.with(|none| Rc::ptr_eq(&plain, none)) {
            return plain;
        }
        ctx.within_visited.set(true);
        let seen = self.compute_one(doc, n, pseudo, parent, share, root_size, is_root, ctx, fonts, None);
        ctx.within_visited.set(false);
        Rc::new(ComputedStyle::as_visited(plain, &seen))
    }

    /// The style of an element, or of its insides if it is a visited link and
    /// that shall be known.
    #[allow(clippy::too_many_arguments)]
    fn compute_one(
        &self,
        doc: &Document,
        n: NodeId,
        pseudo: Option<PseudoElement>,
        parent: &ComputedStyle,
        share: Option<&Rc<ComputedStyle>>,
        root_size: f32,
        is_root: bool,
        ctx: &MatchContext,
        fonts: &dyn FontUnits,
        anim: Option<&dyn Animator>,
    ) -> Rc<ComputedStyle> {
        let mut up_aim: Option<Rc<ComputedStyle>> = None;
        if let Some(a) = anim {
            // Transitions go to what there will be when those of the elements around are over.
            let up = if pseudo.is_some() { Some(n) } else { doc.flat_parent(n) };
            up_aim = up.and_then(|p| a.aim_of(p, parent));
            let aim = up_aim.clone().map(|p| self.compute(doc, n, pseudo, &p, Some(&p), root_size, is_root, ctx, fonts, None));
            a.aims_for((n, pseudo), aim.filter(|a| !NONE.with(|none| Rc::ptr_eq(a, none))));
        }
        let e = doc.element(n).expect("only elements are styled");
        let mut viewport = self.viewport;
        viewport.root = self.root.get();
        let inline = e.inline_style().filter(|_| pseudo.is_none());
        if inline.is_some_and(|s| s.contains("cq")) {
            self.containers.sized.set(true);
        }
        if !self.containers.sized.get() && anim.is_some_and(|a| a.asks_containers()) {
            self.containers.sized.set(true);
        }
        if self.containers.sized.get() {
            viewport.container = self.containers.unit_sizes(doc, n, pseudo.is_some() && !beside(doc.document_element(), n, pseudo));
        }
        let counts = self.counts_siblings.get() || inline.is_some_and(|s| s.contains("sibling-"));
        let sibling = if counts {
            if let Some(log) = &ctx.log {
                log.order(doc.parent(n));
            }
            crate::selector::place_among(doc, n)
        } else {
            (1, 1)
        };
        let around = Around {
            doc,
            all: &self.containers,
            cx: ApplyContext { parent, root_font_size: root_size, viewport, fonts, sibling, is_root: is_root && pseudo.is_none(), element: Some((doc, n)) },
        };
        let mut matched = if self.is_moving.get() && !self.containers.styled && !ctx.within_visited.get() {
            let known = self.moving.borrow().get(&(n, pseudo)).cloned();
            known.unwrap_or_else(|| {
                let l = self.collect(doc, n, pseudo, ctx, &around);
                self.moving.borrow_mut().insert((n, pseudo), l.clone());
                l
            })
        } else {
            self.collect(doc, n, pseudo, ctx, &around)
        };
        let mut starting: Vec<Matched> = Vec::new();
        if matched.iter().any(|m| m.0 .0 >= STARTING) {
            (starting, matched) = matched.into_iter().partition(|m| m.0 .0 >= STARTING);
            starting.iter_mut().for_each(|m| m.0 .0 -= STARTING);
        }
        use PseudoElement::{After, Before, ColumnMarker, FirstLetter, FirstLine, ScrollButton, ScrollMarker, Selection};
        let mut share = share.filter(|_| !counts && starting.is_empty() && e.attr("lang").or_else(|| e.attr("xml:lang")).is_none());
        if pseudo.is_none() {
            let h = match e.ns {
                Namespace::Html => hints::presentational_hints(doc, n, e),
                Namespace::Svg => hints::svg_presentation_attributes(e, doc.parent(n).and_then(|p| doc.element(p)).is_none_or(|p| p.ns != Namespace::Svg)),
                Namespace::MathMl => hints::math_attributes(e),
                _ => Rc::default(),
            };
            if !h.is_empty() {
                share = None;
                matched.push(((ORIGIN_HINT, 0, 0, 0), h));
            }
            if let Some(css) = e.inline_style() {
                share = None;
                if css.contains("attr(") {
                    self.asks_attributes.set(true);
                }
                let own = hints::parsed(css.into());
                // Rules for parts, from around the tree, go before what the
                // tree says itself.
                let parted = doc.has_shadow && matched.iter().any(|m| (m.0 .1, m.0 .2) == (u32::MAX, u64::MAX));
                let (own, usual): (Rc<[Declaration]>, Vec<_>) = if parted {
                    let (own, usual): (Vec<_>, Vec<_>) = own.iter().cloned().partition(|d| d.important);
                    (own.into(), usual)
                } else {
                    (own, Vec::new())
                };
                if !usual.is_empty() {
                    matched.push(((ORIGIN_AUTHOR, u32::MAX, u64::MAX - 1, 0), usual.into()));
                }
                matched.push(((ORIGIN_INLINE, 0, 0, 0), own));
            }
        } else if matched.is_empty() || pseudo == Some(PseudoElement::Selection) && !matched.iter().any(|m| m.1.iter().any(colors)) {
            // Without content there is nothing to see.
            if matches!(pseudo, Some(Before | After | FirstLetter | FirstLine | Selection)) {
                return NONE.with(Rc::clone);
            }
            if self.boxes_only.get() && matches!(pseudo, Some(ScrollButton(_) | ScrollMarker | PseudoElement::Column | ColumnMarker(_))) {
                return NONE.with(Rc::clone);
            }
            return Rc::new(self.inherit(parent));
        } else if let (true, Some(Before | After | ScrollButton(_) | ScrollMarker | ColumnMarker(_))) = (anim.is_some() || self.boxes_only.get(), pseudo) {
            // Sheets like to reset all of them, although most have no box.
            let fills = |m: &Matched| m.1.iter().any(|d| matches!(&*d.name, "content" | "all"));
            if !matched.iter().chain(&starting).any(fills) {
                return NONE.with(Rc::clone);
            }
        }
        if share.is_some() && self.asks_attributes.get() && matched.iter().any(|m| m.1.iter().any(|d| asks_attributes(&d.value))) {
            share = None;
        }
        let asks = rustium_dom::is_asker(e);
        // Only some properties are for parts of the text.
        let fits = |name: &str| match pseudo {
            Some(PseudoElement::Marker) => is_for_markers(name),
            Some(p) if p.is_highlight() => is_for_highlights(name),
            Some(FirstLetter | FirstLine) => is_for_text(name, pseudo == Some(FirstLetter)),
            Some(PseudoElement::PermissionIcon) => is_for_icons(name),
            None if asks => is_for_askers(name),
            _ => true,
        };
        if asks && pseudo.is_none() || pseudo.is_some_and(|p| matches!(p, FirstLetter | FirstLine | PseudoElement::Marker | PseudoElement::PermissionIcon) || p.is_highlight()) {
            for m in matched.iter_mut().filter(|m| m.0 .0 != ORIGIN_UA) {
                if m.1.iter().any(|d| !fits(&d.name)) {
                    m.1 = m.1.iter().filter(|d| fits(&d.name)).cloned().collect();
                    share = None;
                }
            }
        }
        // The same rule can match through several selectors; the stable sort
        // leaves its most specific occurrence last.
        matched.sort_by_key(|m| m.0);
        let target = (n, pseudo);
        let animated = |s: &ComputedStyle| {
            anim.is_some_and(|a| {
                (!matches!(pseudo, Some(PseudoElement::Before | PseudoElement::After)) || s.has_content())
                    && !a.is_idle(target, s)
            })
        };
        let key = share.map(|p| {
            let size = [viewport.container.0, viewport.container.1].map(|x| x.map(f32::to_bits));
            (
                Rc::as_ptr(p) as usize,
                pseudo,
                size,
                matched
                    .iter()
                    .map(|m| Rc::as_ptr(&m.1) as *const u8 as usize)
                    .collect::<Vec<_>>(),
            )
        });
        let known = key
            .as_ref()
            .and_then(|k| self.shared.borrow().get(k).map(|s| s.1.clone()));
        if let Some(s) = known.as_ref().filter(|s| !animated(s)) {
            return s.clone();
        }

        // Flatten to individual declarations, important ones after normal ones.
        let mut decls: Vec<&Declaration> =
            matched.iter().flat_map(|m| m.1.iter()).filter(|d| !d.important).collect();
        let mut important: Vec<(Key, &Declaration, Level)> = matched
            .iter()
            .enumerate()
            .flat_map(|(i, (k, l))| l.iter().filter(|d| d.important).map(move |d| (important_key(*k), d, (k.0, k.1, i))))
            .collect();
        important.sort_by_key(|i| i.0);
        decls.extend(important.iter().map(|i| i.1));
        let mut levels: Vec<Level> = Vec::new();
        if decls.iter().any(|d| reverts(d).is_some() || may_revert(d)) {
            let normal = matched.iter().enumerate().flat_map(|(i, (k, l))| l.iter().filter(|d| !d.important).map(move |_| (k.0, k.1, i)));
            levels = normal.chain(important.iter().map(|i| i.2)).collect();
        }

        let cx = ApplyContext {
            parent,
            root_font_size: root_size,
            viewport,
            fonts,
            sibling,
            is_root: is_root && pseudo.is_none(),
            element: Some((doc, n)),
        };
        let mut s = self.inherit(parent);
        if let Some(lang) = e.attr("lang").or_else(|| e.attr("xml:lang")).filter(|_| pseudo.is_none()) {
            let (locale, casing, language) = crate::style::tongue(lang);
            let quotation = crate::style::quotation(lang);
            if locale != s.text.locale || quotation != s.text.quotation || casing != s.text.casing || language != s.text.language {
                s.text_mut().language = language;
                s.text_mut().quotation = quotation;
                s.text_mut().locale = locale;
                s.text_mut().casing = casing;
            }
        }
        let asked = fonts.asked();
        self.apply_all(&mut s, &decls, &levels, &cx);
        s.by_font = fonts.asked() != asked;
        let finish = |s: &mut ComputedStyle| {
            let whole = |e: &rustium_dom::Element| e.ns == Namespace::MathMl || e.ns == Namespace::Html && has_no_contents(&e.name);
            // Only elements of MathML are laid out like formulas.
            s.display = match s.display {
                Display::Math if pseudo.is_some() => Display::Block,
                Display::InlineMath if pseudo.is_some() => Display::Inline,
                d => d,
            };
            if s.display == Display::ListItem && e.is_html("button") && pseudo.is_none() {
                (s.display, s.also_item) = (Display::Block, false);
            }
            if s.display == Display::Contents && pseudo.is_none() && doc.element(n).is_some_and(whole) {
                s.display = Display::None;
            }
            adjust(s, parent, is_root);
            match pseudo {
                None if asks => keep_honest(s),
                Some(PseudoElement::PermissionIcon) => settle_icon(s, parent.text.font_size),
                _ => {}
            }
            if !matches!(s.appearance, Appearance::None | Appearance::Auto) {
                s.restyled = matched.iter().any(|(k, l)| {
                    k.0 != ORIGIN_UA
                        && l.iter().any(|d| {
                            d.name.starts_with("border") || d.name.starts_with("background")
                        })
                });
            }
        };
        if s.is_out_of_flow() && !s.raw.is_empty() {
            let usual = matched.iter().flat_map(|m| m.1.iter()).filter(|d| !d.important).count();
            let levels = || {
                let normal = matched.iter().enumerate().flat_map(|(i, (k, l))| l.iter().filter(|d| !d.important).map(move |_| (k.0, k.1, i)));
                normal.chain(important.iter().map(|i| i.2)).collect()
            };
            s.tries = self.tries_of(&s, parent, &decls, usual, &levels, &cx, &finish);
        }
        if !animated(&s) {
            finish(&mut s);
            let s = Rc::new(s);
            if let Some((k, p)) = key.zip(share) {
                self.shared.borrow_mut().insert(k, (p.clone(), s.clone()));
            }
            return s;
        }
        if let Some(a) = anim {
            let rtl = ComputedStyle::default();
            // Nor does an animation change what is not for such a part.
            let important = |name: &str| {
                !fits(name) || decls.iter().filter(|d| d.important).any(|d| crate::animate::targets(&d.name, &rtl).iter().any(|t| **t == *name))
            };
            if !starting.is_empty() && s.display != Display::None && a.is_new(target) {
                // What the box would look like just before it appears.
                let mut all: Vec<(Key, &Declaration, bool, Level)> = Vec::new();
                for (list, first) in [(&matched, false), (&starting, true)] {
                    all.extend(list.iter().enumerate().flat_map(|(i, (k, l))| {
                        l.iter().map(move |d| (if d.important { important_key(*k) } else { *k }, d, first, (k.0, k.1, i * 2 + first as usize)))
                    }));
                }
                all.sort_by_key(|d| (d.0, d.2));
                let list: Vec<&Declaration> = all.iter().map(|d| d.1).collect();
                let parent = up_aim.as_deref().unwrap_or(parent);
                let cx = ApplyContext { parent, ..cx };
                let mut from = self.inherit(parent);
                let levels: Vec<Level> = all.iter().map(|d| d.3).collect();
                self.apply_all(&mut from, &list, &levels, &cx);
                a.starts_as(from);
            }
            s = a.style(target, s, &important, &|s, d| {
                if !d.iter().any(|d| reverts(d).is_some()) {
                    return self.apply_all(s, d, &[], &cx);
                }
                // Animations go back to what there is without them, or
                // what is not from the author.
                let mut levels: Vec<Level> = matched.iter().flat_map(|(k, l)| l.iter().filter(|d| !d.important).map(|_| (k.0, k.1, 0))).collect();
                levels.resize(decls.len(), (ORIGIN_INLINE, 0, 0));
                let mut all: Vec<&Declaration> = decls.clone();
                all.extend(d);
                levels.resize(all.len(), (ANIMATED, 0, 1));
                self.apply_all(s, &all, &levels, &cx);
            }, &|new| {
                // Custom properties that are animated change what uses them.
                let mut all: Vec<&Declaration> = decls.clone();
                all.extend(new);
                let mut levels = levels.clone();
                if !levels.is_empty() {
                    levels.resize(all.len(), (ANIMATED, 0, usize::MAX));
                }
                let mut t = self.inherit(parent);
                self.apply_all(&mut t, &all, &levels, &cx);
                t
            });
        }
        finish(&mut s);
        Rc::new(s)
    }

    /// The styles that `position-try-fallbacks` gives a box. `usual` says
    /// where important declarations begin.
    #[allow(clippy::too_many_arguments)]
    fn tries_of(
        &self,
        s: &ComputedStyle,
        parent: &ComputedStyle,
        decls: &[&Declaration],
        usual: usize,
        levels: &dyn Fn() -> Vec<Level>,
        cx: &ApplyContext,
        finish: &dyn Fn(&mut ComputedStyle),
    ) -> Option<crate::style::Tries> {
        let value = s.raw("position-try-fallbacks")?;
        let make = |(i, f): (usize, crate::tries::Fallback)| {
            let mut more: Vec<&Declaration> = match f.name {
                Some(n) => self.tries.get(n)?.iter().collect(),
                None => Vec::new(),
            };
            let area = Declaration { name: "position-area".into(), value: f.area.into(), important: false };
            if !area.value.is_empty() {
                more.push(&area);
            }
            let mut levels = if decls.iter().chain(&more).any(|d| reverts(d).is_some() || may_revert(d)) { levels() } else { Vec::new() };
            if !levels.is_empty() || decls.is_empty() {
                levels.splice(usual..usual, more.iter().map(|_| (ORIGIN_INLINE, 1, usize::MAX)));
            }
            let mut all = decls.to_vec();
            all.splice(usual..usual, more);
            let mut t = self.inherit(parent);
            self.apply_all(&mut t, &all, &levels, cx);
            crate::tries::flip(&mut t, &f.flips);
            finish(&mut t);
            Some((i, Rc::new(t)))
        };
        let l: Vec<_> = crate::tries::fallbacks(value).into_iter().filter_map(make).collect();
        (!l.is_empty()).then(|| l.into())
    }

    /// A style with what is inherited. Not all custom properties are.
    fn inherit(&self, parent: &ComputedStyle) -> ComputedStyle {
        let mut s = ComputedStyle::inherit_from(parent);
        let registry = &self.initial.text.registry;
        if registry.is_empty() || Rc::ptr_eq(&parent.text.vars, &self.initial.text.vars) {
            return s;
        }
        let from = &parent.text.vars;
        let mut passed = self.passed.borrow_mut();
        let (_, vars) = passed
            .entry(Rc::as_ptr(from) as usize)
            .or_insert_with(|| (from.clone(), Vars::with(from, registry.initials(false))));
        if !Rc::ptr_eq(vars, from) {
            s.text_mut().vars = vars.clone();
        }
        s
    }

    /// Applies declarations in their order. `levels` tells where they are
    /// from if some of them go back to what others say.
    fn apply_all(&self, s: &mut ComputedStyle, decls: &[&Declaration], levels: &[Level], ctx: &ApplyContext) {
        let below_as = |i: usize, how: Revert| {
            let at = *levels.get(i)?;
            let origin = |l: Level| if l.0 == ORIGIN_UA { 0 } else { 1 };
            let kept = move |l: Level| match how {
                Revert::Origin => origin(l) < origin(at),
                Revert::Layer => (l.0, l.1) != (at.0, at.1),
                Revert::Rule => l.2 != at.2,
            };
            Some((0..i).filter(move |&j| kept(levels[j])))
        };
        let below = |i: usize| below_as(i, reverts(decls[i])?);
        let start = (!levels.is_empty()).then(|| s.clone());
        let (unset, initial) = ([Token::Ident("unset".into())], [Token::Ident("initial".into())]);
        let around = s.text.vars.clone();
        // Many elements get the same ones.
        let own = || decls.iter().filter(|d| d.name.starts_with("--"));
        let key: Option<Vec<usize>> = levels.is_empty().then(|| {
            let ends = [&around, &ctx.parent.text.vars].map(|v| Rc::as_ptr(v) as usize);
            own().map(|d| d.value.as_ptr() as usize).chain(ends).collect()
        });
        let key = key.filter(|k| k.len() > 2);
        let known = key.as_ref().and_then(|k| self.customs.borrow().get(k).map(|c| c.vars.clone()));
        let mut custom: HashMap<&str, &[Token]> = HashMap::default();
        for (i, d) in decls.iter().enumerate().filter(|(_, d)| known.is_none() && d.name.starts_with("--")) {
            let mut at = i;
            // Each step goes further down.
            while let Some(j) = below(at).and_then(|mut l| l.rfind(|&j| decls[j].name == d.name)) {
                at = j;
            }
            custom.insert(&d.name, &decls[at].value);
        }
        // The styles without the levels that something goes back from.
        let mut past: Vec<ComputedStyle> = Vec::new();
        let mut which: Vec<(usize, usize)> = Vec::new();
        if !levels.is_empty() {
            let mut made: Vec<Vec<usize>> = Vec::new();
            for (i, d) in decls.iter().enumerate().filter(|(_, d)| !d.name.starts_with("--")) {
                let Some(kept) = below(i).map(|l| l.collect::<Vec<_>>()) else { continue };
                let k = made.iter().position(|m| *m == kept).unwrap_or_else(|| {
                    // Animations begin with what the element already is.
                    let animated = levels[i].0 == ANIMATED;
                    let mut t = if animated { self.inherit(ctx.parent) } else { s.clone() };
                    let (l, v): (Vec<_>, Vec<_>) = kept.iter().map(|&j| (decls[j], levels[j])).unzip();
                    self.apply_all(&mut t, &l, &v, ctx);
                    past.push(t);
                    made.push(kept);
                    past.len() - 1
                });
                which.push((*d as *const Declaration as usize, k));
            }
        }
        let queries = |q: &crate::container::Queries| {
            let Some((doc, n)) = ctx.element else { return false };
            Around { doc, all: &self.containers, cx: ApplyContext { parent: ctx.parent, ..*ctx } }.matches(q, n, false, false)
        };
        // A variable can turn out to go back.
        let mut back: Vec<(&str, usize)> = Vec::new();
        for (i, d) in decls.iter().enumerate().filter(|(_, d)| !levels.is_empty() && d.name.starts_with("--") && may_revert(d)) {
            if custom.get(&*d.name).is_none_or(|v| v.as_ptr() != d.value.as_ptr()) {
                continue;
            }
            let units = |t: &[Token]| units_for(s, "width", t, ctx);
            let mut c = Substitution::new(&custom, (&around, &ctx.parent.text.vars), &s.text.registry, &units, ctx.viewport, ctx.element);
            c.queries = Some(&queries);
            let Some(v) = c.value(&d.value) else { continue };
            let Some(how) = reverts(&Declaration { value: trim(&v).into(), ..(*d).clone() }) else { continue };
            let mut at = below_as(i, how).and_then(|mut l| l.rfind(|&j| decls[j].name == d.name));
            while let Some(j) = at.and_then(|j| below(j)?.rfind(|&k| decls[k].name == d.name)) {
                at = Some(j);
            }
            back.push((&d.name, at.unwrap_or(usize::MAX)));
        }
        for (n, at) in back {
            custom.insert(n, decls.get(at).map_or(&unset[..], |d| &d.value));
        }
        // What the size of the font or of lines depends on cannot depend on
        // that size.
        let mut circular: Vec<*const Declaration> = Vec::new();
        for (name, units) in [("font-size", FONT_UNITS), ("line-height", LINE_UNITS)] {
            let Some(d) = decls.iter().rev().find(|d| &*d.name == name || &*d.name == "font").filter(|d| is_pending(&d.value)) else { continue };
            let is_root = ctx.element.is_some_and(|(doc, n)| doc.parent(n).is_some_and(|p| p == doc.root(n)));
            let depends = |u: &str| units.contains(&u) || is_root && u.starts_with('r') && units.contains(&&u[1..]);
            let l = crate::substitute::circle(&d.value, &custom, &around, &s.text.registry, &depends);
            if !l.is_empty() {
                circular.push(*d as *const Declaration);
            }
            for n in l {
                custom.insert(n, if s.text.registry.has(n) { &unset } else { &initial });
            }
        }
        let set_custom = |s: &mut ComputedStyle| {
            let units = |t: &[Token]| units_for(s, "width", t, ctx);
            let mut c = Substitution::new(&custom, (&around, &ctx.parent.text.vars), &s.text.registry, &units, ctx.viewport, ctx.element);
            c.queries = Some(&queries);
            let vars = Vars::with(&around, c.all());
            s.text_mut().vars = vars;
        };
        if let Some(vars) = known {
            s.text_mut().vars = vars;
        } else if !custom.is_empty() {
            set_custom(s);
            let plain = || own().all(|d| !s.text.registry.has(&d.name) && !crate::substitute::asks_element(&d.value));
            if let Some(key) = key.filter(|_| circular.is_empty() && plain()) {
                let from = (own().map(|d| d.value.clone()).collect(), around.clone(), ctx.parent.text.vars.clone());
                self.customs.borrow_mut().insert(key, Custom { vars: s.text.vars.clone(), _from: from });
            }
        }

        // Those that turned out to go back to what others say.
        let late: std::cell::RefCell<Vec<(usize, Declaration)>> = Default::default();
        let run = |s: &mut ComputedStyle, d: &Declaration| {
            if let Some(&(_, k)) = which.iter().find(|w| w.0 == d as *const Declaration as usize) {
                let ctx = ApplyContext { parent: &past[k], ..*ctx };
                apply(s, &d.name, &[Token::Ident("inherit".into())], &ctx);
                return;
            }
            if !is_pending(&d.value) {
                apply(s, &d.name, &d.value, ctx);
                return;
            }
            if circular.contains(&(d as *const Declaration)) {
                apply(s, &d.name, &[Token::Ident("unset".into())], ctx);
                return;
            }
            let (vars, none) = (s.text.vars.clone(), HashMap::default());
            let units = |t: &[Token]| units_for(s, "width", t, ctx);
            let mut c = Substitution::new(&none, (&vars, &ctx.parent.text.vars), &s.text.registry, &units, ctx.viewport, ctx.element);
            c.queries = Some(&queries);
            let value = c.value(&d.value);
            drop(c);
            if let Some(v) = value.as_ref().filter(|_| !levels.is_empty()) {
                let new = Declaration { value: trim(v).into(), ..d.clone() };
                if reverts(&new).is_some() {
                    late.borrow_mut().push((d as *const Declaration as usize, new));
                    return;
                }
            }
            if value.and_then(|v| apply(s, &d.name, &crate::grammar::arrange(&d.name, trim(&v))?, ctx)).is_none() {
                // Invalid at computed-value time behaves as `unset`.
                apply(s, &d.name, &[Token::Ident("unset".into())], ctx);
            }
        };
        if ctx.is_root && ctx.viewport.is_dark_page() {
            s.text_mut().dark = true;
        }
        // The colour scheme decides what colours mean.
        // How deep it is in a formula decides the size of the font.
        for d in decls.iter().filter(|d| matches!(&*d.name, "color-scheme" | "math-depth")) {
            run(s, d);
        }
        if s.text.dark != ctx.parent.text.dark {
            // `canvastext` is the initial colour.
            let (from, to) = if s.text.dark { (Color::BLACK, Color::WHITE) } else { (Color::WHITE, Color::BLACK) };
            if s.text.color == from {
                s.text_mut().color = to;
            }
        }
        // Font size and colour first: other properties are computed from them.
        // Before them the colour that they can refer to, which in turn does not see them.
        for d in decls.iter().filter(|d| &*d.name == "accent-color") {
            run(s, d);
        }
        let is_early = |d: &Declaration| d.name.starts_with("font-") || matches!(&*d.name, "font" | "color" | "all" | "direction" | "writing-mode" | "-webkit-writing-mode");
        for d in decls.iter().filter(|d| is_early(d)) {
            run(s, d);
        }
        let mono = s.text.is_monospace();
        match s.text.size_origin {
            SizeOrigin::Keyword(k) => {
                let (_, normal, fixed) = KEYWORD_SIZES[k as usize];
                s.text_mut().font_size = if mono { fixed } else { normal };
            }
            SizeOrigin::Relative if mono && !ctx.parent.text.is_monospace() => s.text_mut().font_size *= 13.0 / 16.0,
            SizeOrigin::Relative if !mono && ctx.parent.text.is_monospace() => s.text_mut().font_size *= 16.0 / 13.0,
            _ => {}
        }
        // Lengths of custom properties can be relative to the font.
        let relative = |t: &Token| matches!(t, Token::Dimension(_, u) if is_relative(u));
        let is_relative = custom.iter().any(|(n, v)| s.text.registry.has(n) && v.iter().any(relative));
        if is_relative {
            if custom.values().any(|v| v.iter().any(|t| matches!(t, Token::Dimension(_, u) if u.eq_ignore_ascii_case("lh")))) {
                let line = s.text.line_height.clone();
                decls.iter().filter(|d| &*d.name == "line-height").for_each(|d| run(s, d));
                set_custom(s);
                s.text_mut().line_height = line;
            } else {
                set_custom(s);
            }
        }
        // `font` and `all` run again here so that they reset the longhands
        // declared before them, but not the values settled above.
        let (size, origin, color) = (s.text.font_size, s.text.size_origin, s.text.color);
        let has_all = decls.iter().any(|d| &*d.name == "all");
        for d in decls.iter().filter(|d| !matches!(&*d.name, "font-size" | "color") && !d.name.starts_with("--")) {
            if !has_all && d.name.starts_with("font-") {
                continue;
            }
            if !has_all && &*d.name == "font" {
                // Of what it sets only this has not been settled.
                let text = s.text.clone();
                run(s, d);
                let line = std::mem::replace(&mut s.text, text).line_height.clone();
                s.text_mut().line_height = line;
                // It is relative to the size that the element ends up with.
                if let Some(i) = d.value.iter().position(|t| *t == Token::Delim('/')) {
                    let rest = crate::parser::trim(&d.value[i + 1..]);
                    if let Some(Token::Dimension(..)) = rest.first() {
                        run(s, &Declaration { name: "line-height".into(), value: rest[..1].to_vec().into(), ..(*d).clone() });
                    }
                }
                continue;
            }
            run(s, d);
            if s.text.font_size != size || s.text.color != color {
                let t = s.text_mut();
                (t.font_size, t.size_origin, t.color) = (size, origin, color);
            }
        }
        let late = late.into_inner();
        if let Some(start) = start.filter(|_| !late.is_empty()) {
            let new = |d: &&Declaration| late.iter().find(|l| std::ptr::eq(l.0 as *const Declaration, *d)).map(|l| &l.1);
            let decls: Vec<&Declaration> = decls.iter().map(|d| new(d).unwrap_or(d)).collect();
            *s = start;
            self.apply_all(s, &decls, levels, ctx);
        }
    }
}

const FONT_UNITS: &[&str] = &["em", "ex", "cap", "ch", "ic", "lh"];
const LINE_UNITS: &[&str] = &["lh"];

/// Whether the value could turn into one that `reverts`.
fn may_revert(d: &Declaration) -> bool {
    is_pending(&d.value) && d.value.iter().any(|t| matches!(t, Token::Ident(k) if k.len() >= 6 && k.as_bytes()[..6].eq_ignore_ascii_case(b"revert")))
}

/// What a declaration goes back from.
#[derive(Clone, Copy)]
enum Revert {
    Origin,
    Layer,
    Rule,
}

fn reverts(d: &Declaration) -> Option<Revert> {
    let [Token::Ident(k)] = &d.value[..] else { return None };
    if !k.starts_with(['r', 'R']) {
        return None;
    }
    match &*k.to_ascii_lowercase() {
        "revert" => Some(Revert::Origin),
        "revert-layer" => Some(Revert::Layer),
        "revert-rule" => Some(Revert::Rule),
        _ => None,
    }
}

fn important_key((origin, layer, spec, order): Key) -> Key {
    match origin {
        ORIGIN_UA => (IMPORTANT_UA, 0, spec, order),
        ORIGIN_AUTHOR => (IMPORTANT_AUTHOR, u32::MAX - layer, spec, order),
        ORIGIN_SHADOW => (IMPORTANT_SHADOW, u32::MAX - layer, spec, order),
        _ => (IMPORTANT_INLINE, 0, spec, order),
    }
}

/// Rules other than style rules in an order in which later ones win.
pub fn by_layer<'a, T: 'a>(
    sheets: &'a [Rc<Stylesheet>],
    viewport: &Viewport,
    of: impl Fn(&'a Stylesheet) -> &'a Vec<T>,
    layer: impl Fn(&T) -> &Option<Rc<str>>,
) -> Vec<&'a T> {
    let mut all: Vec<&T> = sheets.iter().flat_map(|s| of(s)).collect();
    if all.iter().any(|t| layer(t).is_some()) {
        let ranks = layer_ranks(sheets, viewport);
        all.sort_by_key(|t| layer(t).as_ref().map_or(u32::MAX, |l| ranks.get(l).copied().unwrap_or(0)));
    }
    all
}

/// Orders layers so that nested layers sort before their parent's own rules.
fn layer_ranks(sheets: &[Rc<Stylesheet>], viewport: &Viewport) -> HashMap<Rc<str>, u32> {
    let mut names: Vec<Rc<str>> = Vec::new();
    let mut add = |n: &str| {
        if !names.iter().any(|x| &**x == n) {
            names.push(n.into());
        }
    };
    let active = |m: &[Rc<[Token]>]| m.iter().all(|m| media::matches(m, viewport));
    for l in sheets.iter().flat_map(|s| &s.layers).filter(|l| active(&l.media)).map(|l| &l.name) {
        for (i, _) in l.match_indices('.') {
            add(&l[..i]);
        }
        add(l);
    }
    let position = |n: &str| names.iter().position(|x| &**x == n).unwrap() as u32;
    let mut keyed: Vec<(Vec<u32>, Rc<str>)> = names
        .iter()
        .map(|n| {
            let mut path: Vec<u32> = n.match_indices('.').map(|(i, _)| position(&n[..i])).collect();
            path.extend([position(n), u32::MAX]);
            (path, n.clone())
        })
        .collect();
    keyed.sort();
    // Rank 0 is not used.
    keyed.into_iter().enumerate().map(|(i, (_, n))| (n, i as u32 + 1)).collect()
}

/// Fix-ups that depend on several properties at once.
fn adjust(s: &mut ComputedStyle, parent: &ComputedStyle, is_root: bool) {
    let in_flex_or_grid = matches!(
        parent.display,
        Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid
    ) || parent.display == Display::Contents && parent.item;
    if s.is_out_of_flow() || matches!(parent.display, Display::Math | Display::InlineMath) {
        s.float = Float::None;
    }
    if is_root && s.display == Display::Contents {
        s.display = Display::Block;
    }
    if is_root || s.is_floating() || s.is_out_of_flow() || in_flex_or_grid {
        s.static_inline = s.is_out_of_flow() && s.display.is_inline_level();
        s.display = match s.display {
            Display::Inline if s.also_item => Display::ListItem,
            Display::InlineBlock if s.also_item => Display::FlowRoot,
            d => d.blockified(),
        };
        s.also_item &= s.display == Display::FlowRoot;
        s.item = in_flex_or_grid && !is_root && !s.is_out_of_flow();
    } else if matches!(parent.display, Display::Ruby | Display::BlockRuby | Display::RubyText) {
        s.display = s.display.inlinified();
    }
    if s.text.writing_mode != parent.text.writing_mode && s.display.is_inline_box() && !is_root {
        s.display = Display::InlineBlock;
    }
    if s.legacy_box && matches!(s.display, Display::Flex | Display::InlineFlex) {
        s.flex_wrap = FlexWrap::Nowrap;
        if s.line_clamp.is_some() && s.legacy_box_vertical {
            s.display = if s.display == Display::Flex { Display::FlowRoot } else { Display::InlineBlock };
        } else if s.legacy_box_vertical {
            s.flex_direction = FlexDirection::Column;
        }
        old_box(s);
    }
    if !(s.legacy_box && s.legacy_box_vertical) {
        s.line_clamp = None;
    }
    // `visible` cannot be combined with scrolling on the other axis.
    if s.is_scroll_container() {
        for o in [&mut s.overflow_x, &mut s.overflow_y] {
            match o {
                Overflow::Visible => *o = Overflow::Auto,
                _ => {}
            }
        }
    }
}

/// What the first draft of flexbox calls its alignment.
fn old_box(s: &mut ComputedStyle) {
    let word = |s: &ComputedStyle, name: &str| match s.raw(name).map(|v| &**v) {
        Some([Token::Ident(k)]) => k.to_ascii_lowercase(),
        _ => String::new(),
    };
    let to = |w: &str| match w {
        "start" => Some(Align::FlexStart),
        "end" => Some(Align::FlexEnd),
        "center" => Some(Align::Center),
        "justify" => Some(Align::SpaceBetween),
        "baseline" => Some(Align::Baseline),
        "stretch" => Some(Align::Stretch),
        _ => None,
    };
    if let Some(a) = to(&word(s, "-webkit-box-align")) {
        s.align_items = Alignment::new(a);
    }
    if let Some(a) = to(&word(s, "-webkit-box-pack")) {
        s.justify_content = Alignment::new(a);
    }
    if word(s, "-webkit-box-direction") == "reverse" {
        s.flex_direction = if s.legacy_box_vertical { FlexDirection::ColumnReverse } else { FlexDirection::RowReverse };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::values::{Color, Lp, NoFonts, Size};

    fn style(html: &str, css: &str, id: &str) -> ComputedStyle {
        let doc = rustium_html::parse(html, false);
        let stylist = Stylist::new(&[Rc::new(Stylesheet::parse(css))], Viewport::default(), false, false, false);
        let tree = stylist.style_document(&doc, &MatchContext::default(), &NoFonts, None);
        let n = doc.descendants(Document::ROOT).find(|&n| doc.attr(n, "id") == Some(id)).unwrap();
        (**tree.get(n).unwrap()).clone()
    }
    const RED: Color = Color::rgb(255, 0, 0);
    const BLUE: Color = Color::rgb(0, 0, 255);
    const GREEN: Color = Color::rgb(0, 128, 0);

    #[test]
    fn specificity_order_and_importance() {
        let h = "<div class=a><p id=x class=b style='width:1px'>";
        assert_eq!(style(h, "#x{color:red} p{color:blue}", "x").text.color, RED);
        assert_eq!(style(h, "p{color:blue!important} #x{color:red}", "x").text.color, BLUE);
        assert_eq!(style(h, ".a > .b{color:red} .b{color:blue}", "x").text.color, RED);
        assert_eq!(style(h, "p{color:red} p{color:green}", "x").text.color, GREEN);
        assert_eq!(style(h, "#x{width:9px}", "x").width, Size::Lp(Lp::px(1.0)));
        assert_eq!(style(h, "#x{width:9px!important}", "x").width, Size::Lp(Lp::px(9.0)));
    }

    #[test]
    fn layers() {
        let h = "<p id=x>";
        assert_eq!(style(h, "@layer a{#x{color:red}} p{color:blue}", "x").text.color, BLUE);
        assert_eq!(style(h, "@layer a,b; @layer b{p{color:blue}} @layer a{#x{color:red}}", "x").text.color, BLUE);
        assert_eq!(style(h, "@layer a{p{color:red!important}} p{color:blue!important}", "x").text.color, RED);
        assert_eq!(style(h, "@layer a{p{color:red} @layer b{#x{color:blue}}}", "x").text.color, RED);
    }

    #[test]
    fn registered_properties() {
        let s = style(
            "<p id=a><b id=b>x</b></p>",
            "@property --w { syntax: '<length>'; inherits: false; initial-value: 7px }
             @property --h { syntax: '<length>'; inherits: true; initial-value: 3px }
             p { font-size: 20px; --w: 2em; --h: 1em; width: var(--w) }
             b { display: block; width: var(--w); height: var(--h); --h: nonsense }",
            "b",
        );
        assert_eq!(s.width, Size::Lp(crate::Lp::px(7.0)));
        assert_eq!(s.height, Size::Lp(crate::Lp::px(20.0)));
    }

    #[test]
    fn custom_properties() {
        let h = "<div><p id=x>";
        let css = "div{--c:red;--w:calc(var(--n) * 2px)} p{--n:3;color:var(--c);width:var(--w, 7px);height:var(--w2,var(--n2,5px))}";
        let s = style(h, css, "x");
        assert_eq!(s.text.color, RED);
        // `--w` is invalid on the div, where `--n` is not defined.
        assert_eq!((s.width, s.height), (Size::Lp(Lp::px(7.0)), Size::Lp(Lp::px(5.0))));
        let s = style(h, "p{--a:var(--b);--b:var(--a);color:var(--a,blue);width:4px;width:var(--zz)}", "x");
        assert_eq!((s.text.color, s.width), (BLUE, Size::Auto));
    }

    #[test]
    fn inheritance_and_em() {
        let h = "<div><p id=x>";
        let s = style(h, "div{font-size:20px;color:red;width:5px} p{margin-left:2em;font-size:150%}", "x");
        assert_eq!((s.text.font_size, s.text.color), (30.0, RED));
        assert_eq!((s.margin[LEFT].clone(), s.width), (Size::Lp(Lp::px(60.0)), Size::Auto));
    }

    #[test]
    fn presentational_hints_lose_to_author_rules() {
        let h = "<table width=50% bgcolor=#ff0000 id=x>";
        let s = style(h, "", "x");
        assert_eq!((s.width.clone(), s.background_fill()), (Size::Lp(Lp::pct(0.5)), RED));
        assert_eq!(style(h, "*{background:blue}", "x").background_fill(), BLUE);
    }
}
