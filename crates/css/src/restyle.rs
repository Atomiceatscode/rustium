//! Styling only what a change can have affected. Selectors tell which
//! elements depend on a feature of another one: a class, an attribute or a
//! state. What depends on the order of siblings is noted while matching.

use crate::cascade::{Animator, StyleTree, Stylist};
use crate::selector::{Combinator, MatchContext, PseudoElement, Selector, Simple};
use crate::style::{ComputedStyle, Display};
use crate::values::FontUnits;
use rustium_dom::{Document, NodeId};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Something that selectors ask about an element and that can change.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Feature {
    /// In lower case, as some documents ignore the case.
    Class(String),
    Id(String),
    Attribute(String),
    Hover,
    Active,
    Focus,
    Target,
    Defined,
    /// Which place it has among its siblings, and which one is before it.
    Order,
    /// Which way the text goes.
    Direction,
    /// Other states, most of which follow from attributes.
    State,
}

/// Which elements a feature matters to: the element, those below it, and the
/// siblings after it, together with `BELOW` including what is in them.
const OWN: u8 = 1;
const BELOW: u8 = 2;
const AFTER: u8 = 4;
/// The feature is asked for inside `:has()`.
const HAS: u8 = 8;
/// All siblings, for `:nth-child(… of S)`.
const SIBLINGS: u8 = 32;
/// What is about other elements.
const FAR: u8 = BELOW | AFTER | SIBLINGS;

type HasList = Rc<[(Combinator, Selector)]>;

/// What has been noted while matching.
#[derive(Default)]
pub struct Log {
    /// By node: whether it matters which children it has, and in which order.
    flags: RefCell<Vec<u8>>,
    /// The results of `:has()` for elements.
    has: RefCell<HashMap<(NodeId, usize, bool), (HasList, bool)>>,
}
const ORDER: u8 = 1;
const EMPTY: u8 = 2;

impl std::fmt::Debug for Log {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Log")
    }
}

impl Log {
    fn flag(&self, n: NodeId, bit: u8) {
        let mut f = self.flags.borrow_mut();
        let i = n.0 as usize;
        if f.len() <= i {
            f.resize(i + 256, 0);
        }
        f[i] |= bit;
    }
    pub(crate) fn order(&self, parent: Option<NodeId>) {
        parent.into_iter().for_each(|p| self.flag(p, ORDER));
    }
    pub(crate) fn empty(&self, n: NodeId) {
        self.flag(n, EMPTY);
    }
    pub(crate) fn has(&self, n: NodeId, l: &HasList, on: bool, as_host: bool) {
        self.has
            .borrow_mut()
            .insert((n, address(l), as_host), (l.clone(), on));
    }
    fn flags(&self, n: NodeId) -> u8 {
        self.flags.borrow().get(n.0 as usize).copied().unwrap_or(0)
    }
}

fn address(l: &HasList) -> usize {
    Rc::as_ptr(l) as *const u8 as usize
}

/// What an element must have for a selector to end at it. Any of these will do.
#[derive(Clone, Default, Debug)]
struct Ends {
    ids: HashSet<String>,
    classes: HashSet<String>,
    attributes: HashSet<String>,
    types: HashSet<String>,
}
impl Ends {
    /// Finds them for the last part of a selector, if it is about something
    /// that is easy to see.
    fn of(simples: &[Simple]) -> Option<Ends> {
        let lower = |s: &str| HashSet::from([s.to_ascii_lowercase()]);
        let mut best = (0, Ends::default());
        let mut found = |rank: u8, e: Ends| {
            if rank > best.0 {
                best = (rank, e);
            }
        };
        for s in simples {
            match s {
                Simple::Id(i) => found(5, Ends { ids: lower(i), ..Default::default() }),
                Simple::Class(c) => found(4, Ends { classes: lower(c), ..Default::default() }),
                Simple::Attr { name, .. } => found(3, Ends { attributes: lower(name), ..Default::default() }),
                Simple::Type(t) => found(1, Ends { types: lower(t), ..Default::default() }),
                Simple::Is(l) | Simple::Where(l) => {
                    let mut all = Ends::default();
                    let known = l.iter().all(|s| s.compounds.first().and_then(|c| Ends::of(&c.0)).map(|e| all.extend(&e)).is_some());
                    if known && !l.is_empty() {
                        found(2, all);
                    }
                }
                // These are about another element than the one that is styled.
                Simple::Slotted(_) | Simple::Part(_) | Simple::Host(_) | Simple::HostContext(_) | Simple::Cue(_) | Simple::Transition(..) => return None,
                _ => {}
            }
        }
        (best.0 > 0).then_some(best.1)
    }
    fn extend(&mut self, o: &Ends) {
        self.ids.extend(o.ids.iter().cloned());
        self.classes.extend(o.classes.iter().cloned());
        self.attributes.extend(o.attributes.iter().cloned());
        self.types.extend(o.types.iter().cloned());
    }
    fn fits(&self, doc: &Document, n: NodeId) -> bool {
        let Some(e) = doc.element(n) else { return false };
        let has = |set: &HashSet<String>, s: &str| {
            !set.is_empty() && if s.bytes().any(|b| b.is_ascii_uppercase()) { set.contains(&s.to_ascii_lowercase()) } else { set.contains(s) }
        };
        has(&self.types, &e.name)
            || e.attrs.iter().any(|a| {
                has(&self.attributes, &a.name)
                    || a.name.eq_ignore_ascii_case("class") && !self.classes.is_empty() && a.value.split_ascii_whitespace().any(|c| has(&self.classes, c))
                    || a.name.eq_ignore_ascii_case("id") && has(&self.ids, &a.value)
            })
    }
}

/// What depends on a feature.
#[derive(Default)]
struct Reach {
    /// Everything there.
    bits: u8,
    /// Only what a selector can end at.
    some: Vec<(u8, Rc<Ends>)>,
}

/// What the selectors of all rules ask for.
#[derive(Default)]
pub(crate) struct Features {
    scopes: HashMap<Feature, Reach>,
    /// What the order of children matters to beyond themselves, and to which
    /// of them or to all.
    whole: (u8, Ends, bool),
    /// Which elements depend on the result of a `:has()`.
    has: HashMap<usize, u8>,
    /// Element names inside `:has()`.
    has_types: HashSet<String>,
    /// Any element can make a difference to a `:has()`.
    has_any: bool,
    /// The [`states`](crate::selector::state) that are asked for.
    pub states: u32,
}

impl Features {
    pub fn add(&mut self, s: &Selector) {
        let ends = s.compounds.first().and_then(|c| Ends::of(&c.0));
        self.selector(s, OWN, ends.as_ref(), None);
    }

    /// The selectors that a rule's scopes consist of.
    pub fn add_scope(&mut self, s: &crate::parser::Scope) {
        s.roots.iter().flat_map(|r| r.iter()).chain(s.limits.iter()).for_each(|s| self.selector(s, OWN | BELOW, None, None));
    }

    /// `ends` says what the whole selector that this is part of is about, and
    /// `around` what else is asked of the same element.
    fn selector(&mut self, s: &Selector, base: u8, ends: Option<&Ends>, around: Option<&Ends>) {
        let mut path = 0;
        for (i, (simples, comb)) in s.compounds.iter().enumerate() {
            let bits = if i == 0 { base } else { base & !OWN | path };
            let own = Ends::of(simples);
            let own = own.as_ref().or(around.filter(|_| i == 0));
            for s in simples {
                self.simple(s, bits, ends, own);
            }
            // Which compound this one is next to depends on the order.
            if matches!(comb, Combinator::NextSibling | Combinator::LaterSibling) && base & HAS == 0 {
                self.ordered(bits, ends, own);
            }
            // Anything can come between two neighbours.
            self.has_any |= base & HAS != 0 && *comb == Combinator::NextSibling;
            path |= match comb {
                Combinator::NextSibling | Combinator::LaterSibling => AFTER,
                _ => BELOW,
            };
        }
    }

    fn simple(&mut self, s: &Simple, bits: u8, ends: Option<&Ends>, own: Option<&Ends>) {
        let lower = |s: &str| s.to_ascii_lowercase();
        let f = match s {
            Simple::Class(c) => Feature::Class(lower(c)),
            Simple::Id(i) => Feature::Id(lower(i)),
            Simple::Attr { name, .. } => Feature::Attribute(lower(name)),
            Simple::Part(_) | Simple::Transition(..) | Simple::Cue(None) => Feature::Attribute("part".into()),
            Simple::Hover => Feature::Hover,
            Simple::Active => Feature::Active,
            Simple::Focus | Simple::FocusVisible | Simple::FocusWithin => Feature::Focus,
            Simple::Target | Simple::Carousel(..) => Feature::Target,
            Simple::Dir(_) => Feature::Direction,
            Simple::State(b) => {
                self.states |= b;
                Feature::State
            }
            Simple::Defined => Feature::Defined,
            Simple::Type(t) => {
                if bits & HAS != 0 {
                    self.has_types.insert(lower(t));
                }
                return;
            }
            Simple::Not(l) | Simple::Is(l) | Simple::Where(l) | Simple::Slotted(l) | Simple::Cue(Some(l)) => {
                // What is asked about something in `:has()` can lead out of it.
                let beside = |s: &Selector| s.compounds.iter().any(|c| matches!(c.1, Combinator::NextSibling | Combinator::LaterSibling));
                if bits & HAS != 0 && l.iter().any(beside) {
                    self.whole.0 |= BELOW;
                    self.whole.2 = true;
                }
                // `:not()` is true for what lacks a feature.
                self.has_any |= bits & HAS != 0 && matches!(s, Simple::Not(_));
                return l.iter().for_each(|s| self.selector(s, bits, ends, own));
            }
            Simple::Host(l) => {
                return l
                    .iter()
                    .flat_map(|l| l.iter())
                    .for_each(|s| self.selector(s, bits | BELOW, ends, None))
            }
            Simple::HostContext(l) => return l.iter().for_each(|s| self.selector(s, bits | BELOW, ends, None)),
            Simple::Has(l) => {
                *self.has.entry(address(l)).or_default() |= bits & !HAS;
                self.has_any |= l.iter().any(|(c, _)| *c == Combinator::NextSibling);
                return l.iter().for_each(|(_, s)| self.selector(s, HAS, None, None));
            }
            Simple::Nth { of: Some(l), .. } => {
                self.has_any |= bits & HAS != 0;
                self.ordered(bits, ends, own);
                // What it is about can change the place of any sibling.
                let bits = if bits & HAS != 0 { bits } else { bits | SIBLINGS };
                return l.iter().for_each(|s| self.selector(s, bits, ends, own));
            }
            Simple::Universal
            | Simple::Space(_)
            | Simple::Heading(_)
            | Simple::Anchor
            | Simple::Nth { .. }
            | Simple::OnlyOfType
            | Simple::Empty
            | Simple::Root
            | Simple::Scope => {
                self.has_any |= bits & HAS != 0;
                if matches!(s, Simple::Nth { .. } | Simple::OnlyOfType) {
                    self.ordered(bits, ends, own);
                }
                return;
            }
            Simple::Never | Simple::Moving(_) => return,
            _ => Feature::State,
        };
        self.reach(f, bits, ends);
    }

    /// Notes what depends on the place of an element for which `own` holds.
    fn ordered(&mut self, bits: u8, ends: Option<&Ends>, own: Option<&Ends>) {
        if bits & HAS != 0 {
            return;
        }
        if ends.is_some() || bits & FAR == 0 {
            return self.reach(Feature::Order, bits, ends);
        }
        self.whole.0 |= bits;
        match own {
            Some(e) => self.whole.1.extend(e),
            None => self.whole.2 = true,
        }
    }

    /// Notes what depends on a feature.
    fn reach(&mut self, f: Feature, bits: u8, ends: Option<&Ends>) {
        let reach = self.scopes.entry(f).or_default();
        let far = bits & FAR;
        let Some(ends) = ends.filter(|_| far != 0 && bits & HAS == 0) else {
            reach.bits |= bits;
            return;
        };
        reach.bits |= bits & OWN;
        match reach.some.iter_mut().find(|s| s.0 == far) {
            Some((_, e)) => Rc::make_mut(e).extend(ends),
            None => reach.some.push((far, Rc::new(ends.clone()))),
        }
    }

    /// Everything that a feature could matter to.
    fn scope(&self, f: &Feature) -> u8 {
        self.scopes.get(f).map_or(0, |r| r.some.iter().fold(r.bits, |b, s| b | s.0))
    }
    /// Notes that a feature of an element has changed.
    fn touch(&self, t: &mut Touched, n: NodeId, f: &Feature) {
        let Some(r) = self.scopes.get(f) else { return };
        t.add(n, r.bits);
        for (bits, ends) in &r.some {
            if !t.some.iter().any(|s| s.0 == n && s.1 == *bits && Rc::ptr_eq(&s.2, ends)) {
                t.some.push((n, *bits, ends.clone()));
            }
        }
    }

    /// The children of a node have another order.
    fn touch_order(&self, t: &mut Touched, doc: &Document, parent: NodeId) {
        let (far, some, all) = &self.whole;
        for &c in doc.children(parent).iter().filter(|&&c| doc.element(c).is_some()) {
            t.add(c, if *far != 0 && (*all || some.fits(doc, c)) { far | OWN } else { OWN });
        }
        let Some(r) = self.scopes.get(&Feature::Order) else { return };
        // Whatever is further away is in the parent, too.
        for (_, ends) in &r.some {
            if !t.some.iter().any(|s| s.0 == parent && s.1 == BELOW && Rc::ptr_eq(&s.2, ends)) {
                t.some.push((parent, BELOW, ends.clone()));
            }
        }
    }

    /// Whether adding or removing a node can change the result of a `:has()`.
    fn has_cares(&self, doc: &Document, n: NodeId) -> bool {
        if self.has.is_empty() {
            return false;
        }
        let cares = |f: Feature| self.scope(&f) & HAS != 0;
        self.has_any
            || cares(Feature::State)
            || doc.descendants(n).any(|n| {
                doc.element(n).is_some_and(|e| {
                    self.has_types.contains(&e.name.to_ascii_lowercase())
                        || e.attrs.iter().any(|a| {
                            let name = a.name.to_ascii_lowercase();
                            let words = || {
                                a.value
                                    .split_ascii_whitespace()
                                    .map(str::to_ascii_lowercase)
                            };
                            let word = match name.as_str() {
                                "class" => words().any(|c| cares(Feature::Class(c))),
                                "id" => cares(Feature::Id(a.value.to_ascii_lowercase())),
                                _ => false,
                            };
                            word || cares(Feature::Attribute(name))
                        })
                })
            })
    }
}

/// What has changed since the last styling.
#[derive(Default)]
pub struct Touched {
    marks: HashMap<NodeId, u8>,
    /// Only some of what is there.
    some: Vec<(NodeId, u8, Rc<Ends>)>,
    /// Where something changed that `:has()` can ask for.
    has: Vec<NodeId>,
    removed: Vec<NodeId>,
}

impl Touched {
    pub fn clear(&mut self) {
        *self = Touched::default();
    }
    /// Has an element styled again, with all in it if `below`.
    pub fn mark(&mut self, n: NodeId, below: bool) {
        self.add(n, if below { OWN | BELOW } else { OWN });
    }
    fn add(&mut self, n: NodeId, bits: u8) {
        if bits & !HAS != 0 {
            *self.marks.entry(n).or_default() |= bits & !HAS;
        }
        if bits & HAS != 0 {
            self.has.push(n);
        }
    }
}

/// Attributes that only selectors, `attr()` and scripts look at.
fn is_plain(name: &str) -> bool {
    name.starts_with("data-")
        || name.starts_with("aria-")
        || name.starts_with("on")
        || matches!(
            name,
            "role"
                | "title"
                | "tabindex"
                | "alt"
                | "class"
                | "id"
                | "style"
                | "name"
                | "for"
                | "rel"
                | "target"
                | "nonce"
                | "loading"
                | "decoding"
        )
}

impl Stylist {
    /// Whether some rule asks for one of these states.
    pub fn asks_for(&self, states: u32) -> bool {
        self.features().states & states != 0
    }

    pub fn touch(&self, t: &mut Touched, n: NodeId, f: Feature) {
        self.features().touch(t, n, &f);
    }

    /// An attribute has another value.
    pub fn touch_attribute(
        &self,
        t: &mut Touched,
        doc: &Document,
        n: NodeId,
        name: &str,
        old: Option<&str>,
        new: Option<&str>,
    ) {
        let all = self.features();
        let name = name.to_ascii_lowercase();
        let mut bits = 0;
        let (a, b) = (old.unwrap_or(""), new.unwrap_or(""));
        match name.as_str() {
            "class" => {
                let words = |s: &str| {
                    s.split_ascii_whitespace()
                        .map(str::to_ascii_lowercase)
                        .collect::<HashSet<_>>()
                };
                for w in words(a).symmetric_difference(&words(b)) {
                    all.touch(t, n, &Feature::Class(w.clone()));
                }
            }
            "id" => {
                for i in [a, b] {
                    all.touch(t, n, &Feature::Id(i.to_ascii_lowercase()));
                }
            }
            "headingoffset" | "headingreset" => {
                // This changes the level of the headings in it.
                bits |= OWN | BELOW;
                let heading = |&n: &NodeId| matches!(doc.element(n).map(|e| e.name.as_bytes()), Some([b'h', b'1'..=b'6']));
                if !all.has.is_empty() {
                    t.has.extend(doc.descendants(n).filter(heading));
                }
            }
            n if is_plain(n) => {}
            // The slot decides where an element is shown.
            _ => {
                bits |= OWN | BELOW;
                all.touch(t, n, &Feature::State);
                all.touch(t, n, &Feature::Direction);
            }
        }
        // For `attr()`.
        bits |= OWN * (self.asks_attributes.get() || name != "class" && name != "id") as u8;
        all.touch(t, n, &Feature::Attribute(name.clone()));
        t.add(n, bits);
        if doc.has_shadow && matches!(name.as_str(), "slot" | "name") {
            for p in [doc.parent(n), doc.shadow(doc.root(n)).map(|s| s.host)]
                .into_iter()
                .flatten()
            {
                t.mark(p, true);
            }
        }
    }

    /// Nodes were added to `parent` or removed from it. Called when they are
    /// there, and `gone` says that this is not for long.
    pub fn touch_children(
        &self,
        t: &mut Touched,
        doc: &Document,
        parent: NodeId,
        nodes: &[NodeId],
        gone: bool,
    ) {
        for &n in nodes {
            if gone {
                t.removed.push(n);
                t.marks.remove(&n);
            } else if doc.element(n).is_some() {
                t.mark(n, true);
            }
        }
        let flags = self.log.flags(parent);
        if flags & ORDER != 0 && nodes.iter().any(|&n| doc.element(n).is_some()) {
            self.features().touch_order(t, doc, parent);
        }
        self.touch_text(t, doc, parent);
        // What changed before in something that goes counts here.
        if gone && !t.has.is_empty() || nodes.iter().any(|&n| self.features().has_cares(doc, n)) {
            t.has.push(parent);
        }
        // Slots take the children of a host.
        let host = doc.shadow(doc.root(parent)).map(|s| s.host);
        let shadow = doc.element(parent).is_some_and(|e| e.shadow.is_some());
        for h in host.into_iter().chain(shadow.then_some(parent)) {
            t.mark(h, true);
        }
    }

    /// The text in an element has changed.
    pub fn touch_text(&self, t: &mut Touched, doc: &Document, parent: NodeId) {
        if self.log.flags(parent) & EMPTY != 0 {
            t.add(parent, OWN | BELOW | AFTER);
        }
        // Text decides the direction of what is around it.
        let bits = self.features().scope(&Feature::Direction);
        if bits != 0 {
            let auto = |&n: &NodeId| doc.is_html(n, "bdi") || doc.attr(n, "dir").is_some_and(|d| d.eq_ignore_ascii_case("auto"));
            let around = std::iter::successors(Some(parent), |&n| doc.composed_parent(n));
            around.filter(auto).for_each(|n| {
                self.features().touch(t, n, &Feature::Direction);
                t.add(n, OWN | BELOW);
            });
        }
    }

    /// Styles what may have changed. Returns the elements that it looked at,
    /// or nothing if everything must be styled again.
    #[allow(clippy::too_many_arguments)]
    pub fn restyle_touched(
        &self,
        tree: &mut StyleTree,
        doc: &Document,
        touched: &Touched,
        moved: &[NodeId],
        ctx: &MatchContext,
        fonts: &dyn FontUnits,
        anim: &dyn Animator,
    ) -> Option<HashSet<NodeId>> {
        let root = doc.document_element()?;
        if self.containers.styled
            || tree.get(root).is_none()
            || touched.marks.contains_key(&root) && touched.marks[&root] & BELOW != 0
        {
            return None;
        }
        self.begin();
        self.forget_moving();
        tree.take_back();
        tree.grow(doc.len());
        for &r in &touched.removed {
            if doc.composed_root(r) != doc.page {
                tree.forget(doc, r);
            }
        }

        // The elements to style, and whether with all in them.
        let mut marks: HashMap<NodeId, bool> = HashMap::new();
        let mut mark = |n: NodeId, below: bool| *marks.entry(n).or_default() |= below;
        let mut spread = |n: NodeId, bits: u8| {
            if bits & OWN != 0 || bits & BELOW != 0 {
                mark(n, bits & BELOW != 0);
            }
            if bits & SIBLINGS != 0 {
                let all = doc.parent(n).map_or(&[][..], |p| doc.children(p));
                all.iter().for_each(|&c| mark(c, bits & BELOW != 0));
            }
            if bits & AFTER != 0 {
                let all = doc.parent(n).map_or(&[][..], |p| doc.children(p));
                let at = all
                    .iter()
                    .position(|&x| x == n)
                    .map_or(all.len(), |i| i + 1);
                all[at..].iter().for_each(|&c| mark(c, bits & BELOW != 0));
            }
        };
        touched.marks.iter().for_each(|(&n, &bits)| spread(n, bits));
        moved.iter().for_each(|&n| spread(n, OWN));
        for (n, bits, ends) in &touched.some {
            let all = doc.parent(*n).map_or(&[][..], |p| doc.children(p));
            let near = if bits & SIBLINGS != 0 {
                all
            } else if bits & AFTER != 0 {
                &all[all.iter().position(|x| x == n).map_or(all.len(), |i| i + 1)..]
            } else {
                &[]
            };
            let inside = |n: NodeId, spread: &mut dyn FnMut(NodeId, u8)| {
                if bits & BELOW != 0 && !touched.marks.get(&n).is_some_and(|b| b & BELOW != 0) {
                    doc.flat_descendants(n).into_iter().filter(|&d| d != n && ends.fits(doc, d)).for_each(|d| spread(d, OWN));
                }
            };
            for &s in near {
                if ends.fits(doc, s) {
                    spread(s, OWN);
                }
                inside(s, &mut spread);
            }
            inside(*n, &mut spread);
        }
        if !touched.has.is_empty() {
            let mut around = HashSet::new();
            for &n in &touched.has {
                let mut at = Some(n);
                while let Some(n) = at.filter(|&n| around.insert(n)) {
                    at = doc.composed_parent(n);
                }
            }
            let near = |n: NodeId| {
                around.contains(&n) || doc.parent(n).is_some_and(|p| around.contains(&p))
            };
            let known: Vec<_> = self
                .log
                .has
                .borrow()
                .iter()
                .filter(|(k, _)| near(k.0))
                .map(|(k, v)| (*k, v.clone()))
                .collect();
            for ((n, at, as_host), (list, was)) in known {
                let is = crate::selector::matches_any_has(&list, doc, n, ctx, as_host);
                if is != was {
                    self.log.has.borrow_mut().insert((n, at, as_host), (list, is));
                    spread(
                        n,
                        self.features()
                            .has
                            .get(&at)
                            .copied()
                            .unwrap_or(OWN | BELOW | AFTER),
                    );
                }
            }
        }
        if marks.get(&root) == Some(&true) {
            return None;
        }
        // Whose markers go where depends on which body scrolls.
        if !tree.carousels.is_empty() && tree.body != StyleTree::body_of(doc) {
            return None;
        }

        // What leads to them.
        let mut path = HashSet::new();
        for &n in marks.keys() {
            let mut at = doc.flat_parent(n);
            while let Some(p) = at.filter(|&p| path.insert(p)) {
                at = doc.flat_parent(p);
            }
        }

        let bars = self.has_scrollbar_rules();
        let root_size = tree.get(root).map_or(16.0, |s| s.text.font_size);
        self.note_root(tree.get(root).map(|s| &**s), fonts);
        let look = self.root_look();
        let mut seen = HashSet::new();
        let around = Rc::new(ComputedStyle::default());
        // With the style of the parent, and whether to style it in any case.
        let mut stack: Vec<(NodeId, Option<Rc<ComputedStyle>>, bool, bool)> =
            vec![(root, None, false, false)];
        let outside = doc
            .externals
            .values()
            .filter(|&&n| doc.element(n).is_some());
        stack.extend(outside.map(|&n| (n, Some(around.clone()), false, false)));
        while let Some((n, parent, whole, must)) = stack.pop() {
            let old = tree.styles[n.0 as usize].clone();
            let own = marks.get(&n).copied();
            let mut whole = whole || own == Some(true);
            let is_root = n == root;
            let mut changed = false;
            let style = match old {
                Some(s) if !whole && !must && own.is_none() => s,
                old => {
                    seen.insert(n);
                    let group = tree.pseudo.get(&(n, PseudoElement::ScrollMarkerGroup)).cloned();
                    for p in PseudoElement::STYLED {
                        tree.pseudo.remove(&(n, p));
                    }
                    let shown = self.visit(
                        doc,
                        n,
                        parent,
                        root_size,
                        bars,
                        ctx,
                        fonts,
                        Some(anim),
                        tree,
                    );
                    let Some(new) = shown else {
                        if old.is_some_and(|o| o.display != Display::None) {
                            doc.flat_children(n)
                                .iter()
                                .for_each(|&c| tree.forget(doc, c));
                            tree.uses.remove(&n);
                        }
                        continue;
                    };
                    if is_root && (new.text.font_size != root_size || self.root_look() != look) {
                        return None;
                    }
                    // Markers inherit from their group, which is elsewhere.
                    whole |= group.as_ref() != tree.pseudo.get(&(n, PseudoElement::ScrollMarkerGroup));
                    match old {
                        // The boxes keep the style that they have.
                        Some(o) if *o == *new => {
                            tree.styles[n.0 as usize] = Some(o.clone());
                            o
                        }
                        o => {
                            changed = true;
                            // Queries can ask for anything about a container.
                            let named = |s: &ComputedStyle| s.raw("container-type").is_some() || s.raw("container-name").is_some();
                            whole |= named(&new) || o.is_some_and(|o| named(&o));
                            new
                        }
                    }
                }
            };
            if style.display == Display::None || !(whole || changed || path.contains(&n)) {
                continue;
            }
            for &c in doc.flat_children(n).iter() {
                let wanted = || {
                    whole
                        || changed
                        || path.contains(&c)
                        || marks.contains_key(&c)
                        || tree.styles[c.0 as usize].is_none()
                };
                if doc.element(c).is_some() && wanted() {
                    stack.push((c, Some(style.clone()), whole, changed));
                }
            }
        }
        // What has not been reached is in something hidden.
        marks.keys().filter(|&&n| doc.element(n).is_some() && !seen.contains(&n)).for_each(|&n| tree.forget(doc, n));
        self.begin();
        self.instantiate(tree, doc, root_size, ctx, fonts, Some(anim));
        tree.propagate_to_viewport(doc, root);
        Some(seen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::Viewport;
    use crate::parser::Stylesheet;
    use crate::values::NoFonts;
    use rustium_dom::Namespace;

    struct Still;
    impl Animator for Still {
        fn style(&self, _: (NodeId, Option<PseudoElement>), s: ComputedStyle, _: &dyn Fn(&str) -> bool, _: crate::animate::Apply, _: crate::animate::Again) -> ComputedStyle {
            s
        }
        fn is_idle(&self, _: (NodeId, Option<PseudoElement>), _: &ComputedStyle) -> bool {
            true
        }
        fn hidden(&self, _: NodeId) {}
    }

    const RULES: &str = "
        .a { color: red; --v: 1px } .b .c { width: var(--v, 3px) } .a > .b { height: 2px }
        .a + .b { margin-top: 1px } .c ~ p { margin-top: 2px } .c ~ p .b { margin-left: 5px }
        p:first-child { padding-top: 1px } :nth-last-child(2n + 1) { padding-left: 1px }
        p:only-of-type { padding-right: 3px } div:empty { min-width: 4px }
        div:has(.c) { max-width: 90px } p:has(> .a + .b) b { max-width: 80px }
        :not(.a):has(+ [t]) { max-height: 7px } [t='1'] .a { left: 1px } [t] { --v: 2px }
        .b::before { content: 'x'; width: var(--v) } #i .c::after { content: attr(t) }
        .a .b:is(.c, b, #i) { top: 4px } :is(.a, #j) p { bottom: 6px } #j { display: none }
        .c { display: list-item; font-size: 2em } b { width: 3em } :nth-child(2 of .a) { right: 2px }
        .a:not(.b .c) p { top: 7px } :is(.b, #i) ~ :is(.c, b) { bottom: 8px } [t] :where(#j, p.a) > * { left: 9px }
        :nth-child(1 of .c) .b { right: 5px } .b ~ p > :is(b.a, .c *) { max-width: 3px } .a .b, .c .b .a { --v: 4px }";

    /// Changes documents at random. Partial styling has to give the same as
    /// styling everything.
    #[test]
    fn is_like_styling_everything() {
        for seed in 1..200u64 {
            let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let mut any = |n: usize| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 20) as usize % n
            };
            let html = "<body><div class=a><p class=b><b class=c>x</b><p t=1><b class=a></b></div><div><p id=i><b></b><b></b></div>";
            let mut doc = rustium_html::parse(html, false);
            let s = Stylist::new(&[Rc::new(Stylesheet::parse(RULES))], Viewport::default(), false, false, false);
            let cx = || MatchContext { log: Some(s.log.clone()), ..MatchContext::default() };
            let mut tree = s.style_document(&doc, &cx(), &NoFonts, Some(&Still));
            let body = doc.descendants(Document::ROOT).find(|&n| doc.element(n).is_some_and(|e| e.name == "body")).unwrap();
            for step in 0..40 {
                let mut touched = Touched::default();
                // States are noted for the document as well.
                touched.mark(Document::ROOT, false);
                for _ in 0..1 + any(3) {
                    let all: Vec<_> = doc.descendants(body).filter(|&n| doc.element(n).is_some()).collect();
                    let n = all[any(all.len())];
                    match any(6) {
                        0 if n != body => {
                            let p = doc.parent(n).unwrap();
                            s.touch_children(&mut touched, &doc, p, &[n], true);
                            doc.detach(n);
                            s.touch_children(&mut touched, &doc, p, &[], true);
                            if any(2) == 0 {
                                let rest: Vec<_> = doc.descendants(body).filter(|&n| doc.element(n).is_some()).collect();
                                let to = rest[any(rest.len())];
                                doc.append(to, n);
                                s.touch_children(&mut touched, &doc, to, &[n], false);
                            }
                        }
                        1 => {
                            let c = doc.create_element(Namespace::Html, ["p", "b", "div"][any(3)], vec![]);
                            doc.set_attr(c, "class", ["a", "b", "c"][any(3)]);
                            let before = doc.children(n).get(any(3)).copied();
                            doc.insert(n, c, before);
                            s.touch_children(&mut touched, &doc, n, &[c], false);
                        }
                        k => {
                            let (name, values) = match k {
                                2 => ("t", ["", "1", "2", "1"]),
                                3 => ("id", ["i", "j", "", "k"]),
                                _ => ("class", ["a b", "c", "b c", ""]),
                            };
                            let new = values[any(4)];
                            let old = doc.attr(n, name).map(str::to_owned);
                            doc.set_attr(n, name, new);
                            s.touch_attribute(&mut touched, &doc, n, name, old.as_deref(), Some(new));
                        }
                    }
                }
                if s.restyle_touched(&mut tree, &doc, &touched, &[], &cx(), &NoFonts, &Still).is_none() {
                    tree = s.style_document(&doc, &cx(), &NoFonts, Some(&Still));
                    continue;
                }
                let full = Stylist::new(&[Rc::new(Stylesheet::parse(RULES))], Viewport::default(), false, false, false)
                    .style_document(&doc, &MatchContext::default(), &NoFonts, None);
                for n in doc.descendants(body) {
                    assert_eq!(tree.get(n), full.get(n), "seed {seed} step {step} {:?}", doc.element(n));
                    for p in [PseudoElement::Before, PseudoElement::After, PseudoElement::Marker] {
                        assert_eq!(tree.pseudo(n, p), full.pseudo(n, p), "seed {seed} step {step} {p:?}");
                    }
                }
            }
        }
    }
}
