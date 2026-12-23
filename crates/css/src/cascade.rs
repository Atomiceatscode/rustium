//! The cascade (CSS Cascading and Inheritance Level 5): collects matching
//! declarations, sorts them, resolves custom properties and computes styles.

use crate::container::{Around, Containers, Queries};
use crate::hints;
use crate::media::{self, Viewport};
use crate::parser::{block_end, parse_declarations, trim, Declaration, Stylesheet};
use crate::properties::{apply, ApplyContext, KEYWORD_SIZES};
use crate::selector::{MatchContext, PseudoElement, Selector, Simple};
use crate::style::*;
use crate::tokenizer::Token;
use crate::values::FontUnits;
use crate::Color;
use rustium_dom::{Document, Namespace, NodeId};
use std::collections::HashMap;
use std::rc::Rc;

pub const UA_CSS: &str = include_str!("ua.css");

/// Extra rules for documents in quirks mode (HTML Standard §15.3).
const QUIRKS_CSS: &str = "
form { margin-block-end: 1em; }
table {
  font-weight: initial; font-style: initial; font-size: initial; line-height: initial; white-space: initial;
  text-align: initial;
}
input:not([type=image i]), textarea { box-sizing: border-box; }
img[align=left i] { margin-right: 3px; }
img[align=right i] { margin-left: 3px; }
";

/// Precedence of a declaration block: origin and importance, cascade layer,
/// specificity, then order of appearance.
type Key = (u8, u32, u32, u32);

const ORIGIN_UA: u8 = 0;
const ORIGIN_HINT: u8 = 1;
/// Rules of a shadow tree for its host or for slotted nodes, which the rules
/// from outside of it override.
const ORIGIN_SHADOW: u8 = 2;
const ORIGIN_AUTHOR: u8 = 3;
const ORIGIN_INLINE: u8 = 4;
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
}

/// All active style rules of a tree, indexed by the rightmost compound
/// selector.
#[derive(Default)]
struct Rules {
    entries: Vec<Entry>,
    by_id: HashMap<String, Vec<u32>>,
    by_class: HashMap<String, Vec<u32>>,
    by_type: HashMap<String, Vec<u32>>,
    other: Vec<u32>,
    /// Rules with `:host`, `::slotted()` and `::part()`.
    host: Vec<u32>,
    slotted: Vec<u32>,
    parts: Vec<u32>,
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
    ) -> ComputedStyle;
    /// The element is not shown.
    fn hidden(&self, element: NodeId);
}

/// The frames of a `@keyframes` rule.
pub type KeyframeList = Rc<[(f32, Rc<[Declaration]>)]>;

/// How much the restyling of some elements has changed.
pub enum Change {
    /// Styles that make no difference to the layout, by address.
    Paint(HashMap<*const ComputedStyle, Rc<ComputedStyle>>),
    Layout,
    /// Everything must be styled again.
    All,
}

/// The rules of the browser, a document and its shadow trees.
pub struct Stylist {
    ua: Rules,
    author: Rules,
    /// By shadow root. Trees with the same sheets share their rules.
    shadows: HashMap<NodeId, Rc<Rules>>,
    viewport: Viewport,
    pub keyframes: HashMap<Rc<str>, KeyframeList>,
    pub containers: Containers,
}

#[derive(Default)]
pub struct StyleTree {
    styles: Vec<Option<Rc<ComputedStyle>>>,
    pseudo: HashMap<(NodeId, PseudoElement), Rc<ComputedStyle>>,
    /// The `overflow` of the viewport.
    pub overflow: (Overflow, Overflow),
    /// Styles of the root and body before the viewport took parts of them.
    own: Vec<(NodeId, Rc<ComputedStyle>)>,
    /// What each SVG `use` element shows.
    pub(crate) uses: HashMap<NodeId, crate::Instance>,
}

impl StyleTree {
    /// Moves the overflow and background of the root or `<body>` to the
    /// viewport and canvas (CSS Overflow 3 §3.3, CSS Backgrounds 3 §2.11.2).
    /// The canvas takes its background from the root element's style.
    fn propagate_to_viewport(&mut self, doc: &Document, root: NodeId) {
        let body = doc.children(root).iter().copied().find(|&c| doc.is_html(c, "body"));
        let Some(mut root_style) = self.styles[root.0 as usize].take() else { return };
        let mut body_style = body.and_then(|b| self.styles[b.0 as usize].take());
        self.own.push((root, root_style.clone()));
        self.own.extend(body.zip(body_style.clone()));
        let b_bar = body_style.as_ref().and_then(|b| b.scrollbar);
        let r = Rc::make_mut(&mut root_style);
        let b = body_style.as_mut().map(Rc::make_mut);
        if let Some(b) = b {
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

    pub fn get(&self, n: NodeId) -> Option<&Rc<ComputedStyle>> {
        self.styles.get(n.0 as usize)?.as_ref()
    }
    /// The style of an element as scripts see it.
    pub fn computed(&self, n: NodeId) -> Option<&Rc<ComputedStyle>> {
        self.own.iter().find(|o| o.0 == n).map(|o| &o.1).or_else(|| self.get(n))
    }
    pub fn pseudo(&self, n: NodeId, p: PseudoElement) -> Option<&Rc<ComputedStyle>> {
        self.pseudo.get(&(n, p))
    }
}

impl Stylist {
    /// `author` sheets are in document order, with imports already expanded.
    pub fn new(author: &[Rc<Stylesheet>], viewport: Viewport, quirks: bool) -> Self {
        thread_local! {
            static UA: Rc<Stylesheet> = Rc::new(Stylesheet::parse(UA_CSS));
            static QUIRKS: Rc<Stylesheet> = Rc::new(Stylesheet::parse(QUIRKS_CSS));
        }
        let mut ua = Rules::default();
        ua.add(&UA.with(Rc::clone), ORIGIN_UA, &HashMap::new(), &viewport);
        if quirks {
            ua.add(&QUIRKS.with(Rc::clone), ORIGIN_UA, &HashMap::new(), &viewport);
        }
        let mut s = Stylist { ua, author: Rules::author(author, &viewport), shadows: HashMap::new(), viewport, keyframes: HashMap::new(), containers: Containers::default() };
        s.add_keyframes(author);
        s.look_for_containers();
        s
    }

    fn add_keyframes(&mut self, sheets: &[Rc<Stylesheet>]) {
        for k in sheets.iter().flat_map(|s| &s.keyframes) {
            if k.media.iter().all(|m| media::matches(m, &self.viewport)) {
                self.keyframes.insert(k.name.clone(), k.frames.clone());
            }
        }
    }

    /// Gives a set of shadow trees with the same sheets their rules.
    pub fn set_shadow_sheets(&mut self, roots: &[NodeId], sheets: &[Rc<Stylesheet>]) {
        let rules = Rc::new(Rules::author(sheets, &self.viewport));
        self.add_keyframes(sheets);
        self.shadows.extend(roots.iter().map(|&r| (r, rules.clone())));
        self.look_for_containers();
    }

    /// Finds out whether rules depend on containers.
    fn look_for_containers(&mut self) {
        let all = [&self.author].into_iter().chain(self.shadows.values().map(|r| &**r));
        let unit = |t: &Token| matches!(t, Token::Dimension(_, u) if u.starts_with("cq"));
        let (mut sized, mut styled) = (false, false);
        for e in all.flat_map(|r| &r.entries) {
            sized |= !e.containers.is_empty() || e.declarations.iter().any(|d| d.value.iter().any(unit));
            styled |= e.containers.iter().flat_map(|q| q.iter()).any(|q| {
                q.condition.is_empty() || q.condition.iter().any(|t| matches!(t, Token::Function(f) if f.eq_ignore_ascii_case("style")))
            });
        }
        self.containers.sized.set(sized);
        self.containers.styled = styled;
    }

    fn has_scrollbar_rules(&self) -> bool {
        let all = [&self.author].into_iter().chain(self.shadows.values().map(|r| &**r));
        all.flat_map(|r| &r.entries).any(|e| e.selector.pseudo == Some(PseudoElement::Scrollbar))
    }

    /// Whether any selector contains a simple selector satisfying `f`.
    pub fn uses(&self, f: impl Fn(&Simple) -> bool) -> bool {
        let all = [&self.ua, &self.author].into_iter().chain(self.shadows.values().map(|r| &**r));
        all.flat_map(|r| &r.entries).any(|e| e.selector.any(&f))
    }
}

impl Rules {
    fn author(sheets: &[Rc<Stylesheet>], viewport: &Viewport) -> Rules {
        let mut r = Rules::default();
        let ranks = layer_ranks(sheets);
        for s in sheets {
            r.add(s, ORIGIN_AUTHOR, &ranks, viewport);
        }
        r
    }

    fn add(&mut self, sheet: &Stylesheet, origin: u8, ranks: &HashMap<Rc<str>, u32>, viewport: &Viewport) {
        for rule in &sheet.rules {
            if !rule.media.iter().all(|m| media::matches(m, viewport)) {
                continue;
            }
            let layer = rule.layer.as_ref().map_or(u32::MAX, |l| ranks.get(l).copied().unwrap_or(u32::MAX));
            for sel in rule.selectors.iter() {
                let i = self.entries.len() as u32;
                let subject = sel.subject();
                let host = Selector { compounds: vec![(subject.to_vec(), sel.compounds[0].1)], pseudo: None, specificity: 0 };
                if host.any(&|s| matches!(s, Simple::Host(_) | Simple::HostContext(_))) {
                    self.host.push(i);
                }
                // Index by the most selective simple selector: ID, class, then type.
                let mut key = (0, "");
                for simple in &sel.compounds[0].0 {
                    let candidate = match simple {
                        Simple::Id(k) => (3, &**k),
                        Simple::Class(k) => (2, &**k),
                        Simple::Type(k) => (1, &**k),
                        _ => continue,
                    };
                    if candidate.0 > key.0 {
                        key = candidate;
                    }
                }
                let map = match key.0 {
                    _ if matches!(subject.first(), Some(Simple::Slotted(_))) => {
                        self.slotted.push(i);
                        None
                    }
                    _ if matches!(subject.first(), Some(Simple::Part(_))) => {
                        self.parts.push(i);
                        None
                    }
                    3 => Some(&mut self.by_id),
                    2 => Some(&mut self.by_class),
                    1 => Some(&mut self.by_type),
                    _ => None,
                };
                match map {
                    Some(m) => m.entry(key.1.to_ascii_lowercase()).or_default().push(i),
                    None if matches!(subject.first(), Some(Simple::Slotted(_) | Simple::Part(_))) => {}
                    None => self.other.push(i),
                }
                self.entries.push(Entry {
                    selector: sel.clone(),
                    declarations: rule.declarations.clone(),
                    origin,
                    layer,
                    order: i,
                    containers: rule.containers.clone(),
                });
            }
        }
    }

    /// Adds the rules that match an element of the tree they belong to.
    fn collect(&self, doc: &Document, n: NodeId, pseudo: Option<PseudoElement>, ctx: &MatchContext, around: &Around, out: &mut Vec<Matched>) {
        let Some(e) = doc.element(n) else { return };
        let mut visit = |ids: &[u32]| {
            for &i in ids {
                let r = &self.entries[i as usize];
                if r.selector.pseudo == pseudo && r.selector.matches(doc, n, ctx) && r.is_inside(around, n, pseudo) {
                    out.push(((r.origin, r.layer, r.selector.specificity, r.order), r.declarations.clone()));
                }
            }
        };
        visit(&self.other);
        if let Some(l) = self.by_type.get(e.name.to_ascii_lowercase().as_str()) {
            visit(l);
        }
        if let Some(l) = e.attr("id").and_then(|id| self.by_id.get(&id.to_ascii_lowercase())) {
            visit(l);
        }
        for class in e.attr("class").unwrap_or("").split_ascii_whitespace() {
            if let Some(l) = self.by_class.get(&class.to_ascii_lowercase()) {
                visit(l);
            }
        }
    }
}

type Matched = (Key, Rc<[Declaration]>);

impl Entry {
    /// Whether the containers around an element are as the rule wants them.
    fn is_inside(&self, around: &Around, n: NodeId, pseudo: Option<PseudoElement>) -> bool {
        self.containers.iter().all(|q| around.matches(q, n, pseudo.is_some()))
    }
}

impl Stylist {
    /// All rules for an element, wherever they come from.
    fn collect(&self, doc: &Document, n: NodeId, pseudo: Option<PseudoElement>, ctx: &MatchContext, around: &Around) -> Vec<Matched> {
        let mut out = Vec::new();
        self.ua.collect(doc, n, pseudo, ctx, around, &mut out);
        if !doc.has_shadow {
            self.author.collect(doc, n, pseudo, ctx, around, &mut out);
            return out;
        }
        let root = doc.root(n);
        let of = |tree: NodeId| if doc.shadow(tree).is_some() { self.shadows.get(&tree).map(|r| &**r) } else { Some(&self.author) };
        if let Some(r) = of(root) {
            r.collect(doc, n, pseudo, ctx, around, &mut out);
        }
        // Rules from inside for the host.
        if let Some(r) = doc.element(n).and_then(|e| e.shadow).and_then(of) {
            for r in r.host.iter().map(|&i| &r.entries[i as usize]) {
                if r.selector.pseudo == pseudo && r.selector.matches_host(doc, n, ctx) && r.is_inside(around, n, pseudo) {
                    out.push(((ORIGIN_SHADOW, r.layer, r.selector.specificity, r.order), r.declarations.clone()));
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
                    if hit && rest.matches(doc, s, ctx) && r.is_inside(around, n, pseudo) {
                        out.push(((ORIGIN_SHADOW, r.layer, r.selector.specificity, r.order), r.declarations.clone()));
                    }
                }
            }
            slot = doc.assigned_slot(s);
        }
        // Rules from the tree around the host for its parts.
        if let Some(host) = doc.shadow(root).map(|s| s.host).filter(|_| doc.attr(n, "part").is_some()) {
            if let Some(r) = of(doc.root(host)) {
                for r in r.parts.iter().map(|&i| &r.entries[i as usize]) {
                    if r.selector.pseudo == pseudo && r.selector.matches(doc, n, ctx) && r.is_inside(around, n, pseudo) {
                        out.push(((ORIGIN_AUTHOR, u32::MAX, u32::MAX, r.order), r.declarations.clone()));
                    }
                }
            }
        }
        out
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
    ) -> ComputedStyle {
        self.compute(doc, n, pseudo, parent, root_size, false, ctx, fonts, None)
    }

    pub fn style_document(
        &self,
        doc: &Document,
        ctx: &MatchContext,
        fonts: &dyn FontUnits,
        anim: Option<&dyn Animator>,
    ) -> StyleTree {
        self.containers.styles.borrow_mut().clear();
        let mut tree = StyleTree { styles: vec![None; doc.len()], ..Default::default() };
        let Some(root) = doc.document_element() else { return tree };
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
        self.instantiate(&mut tree, doc, root_size, ctx, fonts);
        tree.propagate_to_viewport(doc, root);
        tree
    }

    /// Styles an element and its pseudo-elements. Returns nothing if it is
    /// not displayed.
    #[allow(clippy::too_many_arguments)]
    fn visit(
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
            let initial = ComputedStyle::default();
            let parent_style = parent.as_deref().unwrap_or(&initial);
            let mut style = self.compute(doc, n, None, parent_style, root_size, parent.is_none(), ctx, fonts, anim);
            if bars && (style.is_scroll_container() || parent.is_none() || doc.is_html(n, "body")) {
                let part = |p| self.compute(doc, n, Some(p), &style, root_size, false, ctx, fonts, None);
                let bar = part(PseudoElement::Scrollbar);
                // Rules that say nothing about the size leave the usual bar.
                let given = [&bar.width, &bar.height].into_iter().find_map(|s| match s {
                    crate::values::Size::Lp(l) => Some(l.resolve(0.0)),
                    _ => None,
                });
                if bar.display == Display::None || given.is_some() {
                    let fill = |p| Some(part(p).background_fill()).filter(|c| c.a != 0);
                    let width = if bar.display == Display::None { 0.0 } else { given.unwrap_or(0.0) };
                    style.scrollbar = Some((width, fill(PseudoElement::ScrollbarThumb), fill(PseudoElement::ScrollbarTrack)));
                }
            }
            let style = Rc::new(style);
            self.containers.record(n, &style);
            if parent.is_none() {
                root_size = style.text.font_size;
            }
            if style.display == Display::None {
                tree.styles[n.0 as usize] = Some(style);
                if let Some(a) = anim {
                    a.hidden(n);
                }
                return None;
            }
            for p in [PseudoElement::Before, PseudoElement::After] {
                let ps = self.compute(doc, n, Some(p), &style, root_size, false, ctx, fonts, anim);
                if ps.content.is_some() && ps.display != Display::None {
                    tree.pseudo.insert((n, p), Rc::new(ps));
                }
            }
            if style.display == Display::ListItem {
                let ps = self.compute(doc, n, Some(PseudoElement::Marker), &style, root_size, false, ctx, fonts, anim);
                tree.pseudo.insert((n, PseudoElement::Marker), Rc::new(ps));
            }
            if doc.is_html(n, "input") || doc.is_html(n, "textarea") {
                let ps = self.compute(doc, n, Some(PseudoElement::Placeholder), &style, root_size, false, ctx, fonts, None);
                tree.pseudo.insert((n, PseudoElement::Placeholder), Rc::new(ps));
            }
            tree.styles[n.0 as usize] = Some(style.clone());
            if crate::instances::is_use(doc, n) {
                tree.uses.insert(n, crate::Instance::default());
            }
            Some(style)
        }
    }

    /// Styles some elements again whose animations have moved on, and
    /// whatever inherits from them.
    pub fn restyle(
        &self,
        tree: &mut StyleTree,
        doc: &Document,
        elements: &[NodeId],
        ctx: &MatchContext,
        fonts: &dyn FontUnits,
        anim: &dyn Animator,
    ) -> Change {
        const PARTS: [PseudoElement; 3] = [PseudoElement::Before, PseudoElement::After, PseudoElement::Marker];
        let Some(root) = doc.document_element() else { return Change::All };
        if tree.styles.len() < doc.len() || elements.iter().any(|&n| tree.own.iter().any(|o| o.0 == n)) {
            return Change::All;
        }
        let root_size = tree.get(root).map_or(16.0, |r| r.text.font_size);
        let bars = self.has_scrollbar_rules();
        let mut swaps = HashMap::new();
        let mut layout = false;
        let mut done: std::collections::HashSet<NodeId> = Default::default();
        let mut stack: Vec<NodeId> = elements.to_vec();
        while let Some(n) = stack.pop() {
            let Some(old) = tree.styles.get(n.0 as usize).cloned().flatten() else { continue };
            let Some(parent) = doc.flat_parent(n).and_then(|p| tree.computed(p)).cloned() else { continue };
            if !done.insert(n) && !elements.contains(&n) {
                continue;
            }
            let parts = PARTS.map(|p| tree.pseudo.remove(&(n, p)));
            let shown = self.visit(doc, n, Some(parent), root_size, bars, ctx, fonts, Some(anim), tree);
            let new = tree.styles[n.0 as usize].clone().expect("the element was just styled");
            if shown.is_none() || old.display == Display::None {
                return Change::All;
            }
            let mut pairs = vec![(old.clone(), new.clone())];
            for (p, old) in PARTS.into_iter().zip(parts) {
                match (old, tree.pseudo.get(&(n, p))) {
                    (Some(o), Some(new)) => pairs.push((o, new.clone())),
                    (None, None) => {}
                    _ => layout = true,
                }
            }
            for (o, new) in pairs {
                if *o == *new {
                    // The boxes keep the style that they have.
                    swaps.insert(Rc::as_ptr(&o), new);
                } else if o.paints_only(&new) {
                    swaps.insert(Rc::as_ptr(&o), new);
                } else {
                    layout = true;
                }
            }
            if old.text != new.text {
                layout = true;
                stack.extend(doc.flat_children(n).iter().copied().filter(|&c| doc.element(c).is_some()));
            }
        }
        if layout || !swaps.is_empty() {
            self.instantiate(tree, doc, root_size, ctx, fonts);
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
        root_size: f32,
        is_root: bool,
        ctx: &MatchContext,
        fonts: &dyn FontUnits,
        anim: Option<&dyn Animator>,
    ) -> ComputedStyle {
        let e = doc.element(n).expect("only elements are styled");
        let mut viewport = self.viewport;
        let inline = e.attr("style").filter(|_| pseudo.is_none());
        if inline.is_some_and(|s| s.contains("cq")) {
            self.containers.sized.set(true);
        }
        if self.containers.sized.get() {
            viewport.container = self.containers.unit_sizes(doc, n, pseudo.is_some());
        }
        let around = Around {
            doc,
            all: &self.containers,
            cx: ApplyContext { parent, root_font_size: root_size, viewport, fonts },
        };
        let mut matched = self.collect(doc, n, pseudo, ctx, &around);
        if pseudo.is_none() {
            let h = match e.ns {
                Namespace::Html => hints::presentational_hints(doc, n, e),
                Namespace::Svg => hints::svg_presentation_attributes(e, doc.parent(n).and_then(|p| doc.element(p)).is_none_or(|p| p.ns != Namespace::Svg)),
                _ => Vec::new(),
            };
            if !h.is_empty() {
                matched.push(((ORIGIN_HINT, 0, 0, 0), h.into()));
            }
            if let Some(css) = e.attr("style") {
                matched.push(((ORIGIN_INLINE, 0, 0, 0), parse_declarations(css).into()));
            }
        } else if matched.is_empty() {
            return ComputedStyle::inherit_from(parent);
        }
        // The same rule can match through several selectors; the stable sort
        // leaves its most specific occurrence last.
        matched.sort_by_key(|m| m.0);

        // Flatten to individual declarations, important ones after normal ones.
        let mut decls: Vec<&Declaration> =
            matched.iter().flat_map(|m| m.1.iter()).filter(|d| !d.important).collect();
        let mut important: Vec<(Key, &Declaration)> = matched
            .iter()
            .flat_map(|(k, l)| l.iter().filter(|d| d.important).map(move |d| (important_key(*k), d)))
            .collect();
        important.sort_by_key(|i| i.0);
        decls.extend(important.into_iter().map(|i| i.1));

        let mut s = ComputedStyle::inherit_from(parent);
        if let Some(lang) = e.attr("lang").or_else(|| e.attr("xml:lang")).filter(|_| pseudo.is_none()) {
            let locale = Locale::from_tag(lang);
            if locale != s.text.locale {
                s.text_mut().locale = locale;
            }
        }
        let cx = ApplyContext { parent, root_font_size: root_size, viewport, fonts };
        self.apply_all(&mut s, &decls, &cx);
        if let Some(a) = anim.filter(|_| pseudo.is_none() || pseudo == Some(PseudoElement::Marker) || s.content.is_some()) {
            let rtl = ComputedStyle::default();
            let important = |name: &str| {
                decls.iter().filter(|d| d.important).any(|d| crate::animate::targets(&d.name, &rtl).iter().any(|t| **t == *name))
            };
            s = a.style((n, pseudo), s, &important, &|s, d| self.apply_all(s, d, &cx));
        }
        adjust(&mut s, parent, is_root);
        if s.appearance != Appearance::None {
            s.restyled = matched.iter().any(|(k, l)| {
                k.0 != ORIGIN_UA && l.iter().any(|d| d.name.starts_with("border") || d.name.starts_with("background"))
            });
        }
        s
    }

    fn apply_all(&self, s: &mut ComputedStyle, decls: &[&Declaration], ctx: &ApplyContext) {
        let custom: Vec<_> = decls.iter().filter(|d| d.name.starts_with("--")).collect();
        if !custom.is_empty() {
            let own: HashMap<&str, &[Token]> = custom.iter().map(|d| (&*d.name, &*d.value)).collect();
            let mut vars = (*ctx.parent.text.vars).clone();
            for name in own.keys() {
                let mut active = Vec::new();
                match resolve_custom(name, &own, &ctx.parent.text.vars, &mut active) {
                    Some(v) => vars.insert(Rc::from(*name), v.into()),
                    None => vars.remove(*name),
                };
            }
            s.text_mut().vars = Rc::new(vars);
        }

        let run = |s: &mut ComputedStyle, d: &Declaration| {
            let uses_var = d.value.iter().any(|t| matches!(t, Token::Function(f) if &**f == "var"));
            if !uses_var {
                apply(s, &d.name, &d.value, ctx);
                return;
            }
            let vars = s.text.vars.clone();
            let value = substitute(&d.value, &mut |n| vars.get(n).map(|v| v.to_vec()));
            if value.and_then(|v| apply(s, &d.name, trim(&v), ctx)).is_none() {
                // Invalid at computed-value time behaves as `unset`.
                apply(s, &d.name, &[Token::Ident("unset".into())], ctx);
            }
        };
        // The colour scheme decides what colours mean.
        for d in decls.iter().filter(|d| &*d.name == "color-scheme") {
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
        let is_early = |d: &Declaration| matches!(&*d.name, "font" | "font-size" | "font-family" | "color" | "all");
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
        // `font` and `all` run again here so that they reset the longhands
        // declared before them, but not the values settled above.
        let (size, origin, color) = (s.text.font_size, s.text.size_origin, s.text.color);
        for d in decls.iter().filter(|d| !matches!(&*d.name, "font-size" | "color") && !d.name.starts_with("--")) {
            run(s, d);
            if s.text.font_size != size || s.text.color != color {
                let t = s.text_mut();
                (t.font_size, t.size_origin, t.color) = (size, origin, color);
            }
        }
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

/// Orders layers so that nested layers sort before their parent's own rules.
fn layer_ranks(sheets: &[Rc<Stylesheet>]) -> HashMap<Rc<str>, u32> {
    let mut names: Vec<Rc<str>> = Vec::new();
    let mut add = |n: &str| {
        if !names.iter().any(|x| &**x == n) {
            names.push(n.into());
        }
    };
    for l in sheets.iter().flat_map(|s| &s.layers) {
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

/// Computes a custom property declared on this element. `None` means the
/// guaranteed-invalid value (missing reference or a cycle).
fn resolve_custom<'a>(
    name: &'a str,
    own: &HashMap<&'a str, &'a [Token]>,
    inherited: &HashMap<Rc<str>, Rc<[Token]>>,
    active: &mut Vec<String>,
) -> Option<Vec<Token>> {
    let value = match own.get(name) {
        None => return inherited.get(name).map(|v| v.to_vec()),
        Some(v) => *v,
    };
    if let [Token::Ident(k)] = value {
        match &**k {
            "initial" => return None,
            "inherit" | "unset" => return inherited.get(name).map(|v| v.to_vec()),
            _ => {}
        }
    }
    if active.iter().any(|a| a == name) || active.len() > 64 {
        return None;
    }
    active.push(name.to_string());
    let r = substitute(value, &mut |n| {
        // Re-borrow the key from the map so lifetimes line up.
        match own.get_key_value(n) {
            Some((k, _)) => resolve_custom(k, own, inherited, active),
            None => inherited.get(n).map(|v| v.to_vec()),
        }
    });
    active.pop();
    r
}

/// Replaces `var()` references. Returns `None` if one cannot be resolved.
pub(crate) fn substitute(value: &[Token], lookup: &mut dyn FnMut(&str) -> Option<Vec<Token>>) -> Option<Vec<Token>> {
    let mut out = Vec::with_capacity(value.len());
    let mut i = 0;
    while i < value.len() {
        if !matches!(&value[i], Token::Function(f) if &**f == "var") {
            out.push(value[i].clone());
            i += 1;
            continue;
        }
        let end = block_end(value, i);
        let args = trim(&value[i + 1..end]);
        let Some(Token::Ident(name)) = args.first() else { return None };
        match lookup(name) {
            Some(v) => out.extend(v),
            None => {
                let comma = args.iter().position(|t| *t == Token::Comma)?;
                out.extend(substitute(trim(&args[comma + 1..]), lookup)?);
            }
        }
        // A guard against exponential expansion ("billion laughs").
        if out.len() > 1 << 16 {
            return None;
        }
        i = end + 1;
    }
    Some(out)
}

/// Fix-ups that depend on several properties at once.
fn adjust(s: &mut ComputedStyle, parent: &ComputedStyle, is_root: bool) {
    let in_flex_or_grid = matches!(
        parent.display,
        Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid
    );
    if s.is_out_of_flow() {
        s.float = Float::None;
    }
    if in_flex_or_grid && !is_root {
        s.float = Float::None;
    }
    if is_root || s.is_floating() || s.is_out_of_flow() || in_flex_or_grid {
        s.static_inline = s.is_out_of_flow() && s.display.is_inline_level();
        s.display = s.display.blockified();
    }
    if s.legacy_box && matches!(s.display, Display::Flex | Display::InlineFlex) {
        if s.line_clamp.is_some() && s.legacy_box_vertical {
            s.display = if s.display == Display::Flex { Display::FlowRoot } else { Display::InlineBlock };
        } else if s.legacy_box_vertical {
            s.flex_direction = FlexDirection::Column;
        }
    }
    if !(s.legacy_box && s.legacy_box_vertical) {
        s.line_clamp = None;
    }
    // `visible` and `clip` cannot be combined with scrolling on the other axis.
    if s.is_scroll_container() {
        for o in [&mut s.overflow_x, &mut s.overflow_y] {
            match o {
                Overflow::Visible => *o = Overflow::Auto,
                Overflow::Clip => *o = Overflow::Hidden,
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::values::{Color, Lp, NoFonts, Size};

    fn style(html: &str, css: &str, id: &str) -> ComputedStyle {
        let doc = rustium_html::parse(html, false);
        let stylist = Stylist::new(&[Rc::new(Stylesheet::parse(css))], Viewport::default(), false);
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
