//! Box tree construction: turns styled elements into boxes, adding the
//! anonymous boxes CSS requires (CSS 2 §9.2, §17.2.1; Flexbox §4).

use crate::math::Formula;
use rustium_css::flow::Turn;
use rustium_css::tokenizer::Token;
use rustium_css::values::{Lp, Size};
use rustium_css::style::*;
use rustium_css::{ComputedStyle, PseudoElement, StyleTree};
use rustium_dom::{Document, Element, Namespace, NodeData, NodeId, BASE_SELECT};
use crate::initial::Initial;
use crate::table::Collapsed;
use std::cell::Cell;
use rustium_dom::quick::HashMap;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BoxId(pub u32);

#[derive(Clone, Debug, PartialEq)]
pub enum BoxKind {
    /// Contains only block-level children (plus floats and absolute boxes).
    BlockContainer,
    /// A block container whose children form an inline formatting context.
    InlineContainer,
    /// An inline element that can break across lines.
    Inline,
    Text(Rc<str>),
    LineBreak,
    Replaced(Replaced),
    /// An element of a formula with others in it.
    Math(Formula),
    Flex,
    Grid,
    Table,
    /// A box whose contents have another writing mode. The other box is the
    /// same in the frame of those.
    Turned(BoxId),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Replaced {
    Image { url: Rc<str>, alt: Rc<str> },
    /// An `<svg>` element and the size of its `viewBox`. The children of the
    /// box are what its `foreignObject` elements contain.
    Svg { view: Option<(f32, f32)>, size: (Option<f32>, Option<f32>) },
    /// The name of the pixels, and their size.
    Canvas { key: Rc<str>, size: (f32, f32) },
    /// Another document, whose size says nothing about its proportions.
    Frame { key: Rc<str> },
    /// The name of the picture, once there is one, and what to show before.
    Video { key: Rc<str>, poster: Rc<str> },
}

/// Simple shapes the engine draws itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Disc,
    Circle,
    Square,
    /// Triangles pointing down and right.
    Open,
    Closed,
}

/// A list item's marker.
#[derive(Clone, Debug, PartialEq)]
pub enum MarkerContent {
    Text(Rc<str>),
    Shape(Shape),
}

#[derive(Clone, Debug)]
pub struct Marker {
    pub content: MarkerContent,
    /// Shown instead once it is there.
    pub image: Option<Rc<str>>,
    pub gradient: Option<Image>,
    pub style: Rc<ComputedStyle>,
    /// The style is that of a `::marker` and not of the list item.
    pub own: bool,
}

/// Where the image is one of the backgrounds of the box.
pub(crate) const PAINTED: &str = "about:painted";

/// Makes a gradient the only thing shown by a box.
pub(crate) fn paint_with(s: &mut ComputedStyle, i: &Image) {
    s.background = FillLayers { image: [i.clone()].into(), origin: [BoxArea::Content].into(), clip: [BoxArea::Content].into(), ..ComputedStyle::default().background };
}

/// Form controls whose automatic size does not come from their content.
#[derive(Clone, Debug, PartialEq)]
pub enum ControlSize {
    /// As large as its text, with `extra` room beside it.
    Text { extra: f32 },
    /// A button made with `<input>`, as wide as its label.
    Button,
    /// A single-line field this many characters wide.
    Field { cols: f32 },
    /// A date or time field, with room for its picker button.
    Picker,
    Area { cols: f32, rows: f32 },
    /// A drop-down menu, as wide as its widest label.
    Menu { labels: Vec<Rc<str>> },
    List { rows: f32 },
}

#[derive(Clone, Debug)]
pub struct BoxNode {
    pub kind: BoxKind,
    pub style: Rc<ComputedStyle>,
    pub node: Option<NodeId>,
    /// The pseudo-element it is for.
    pub(crate) of: Option<(NodeId, PseudoElement)>,
    pub children: Vec<BoxId>,
    /// List marker, drawn outside the box unless `inside`.
    pub marker: Option<Rc<Marker>>,
    pub control: Option<Rc<ControlSize>>,
    /// An automatic width fits the content even where blocks would stretch.
    pub fits_content: bool,
    /// Fieldsets are always formatted by themselves.
    pub is_fieldset: bool,
    /// The `<legend>` that interrupts a fieldset's border.
    pub legend: Option<BoxId>,
    /// Table cell spans, from the DOM.
    pub colspan: u32,
    pub rowspan: u32,
    /// Vertically centres content (buttons and single-line inputs).
    pub center_content: bool,
    /// The borders of a table with `border-collapse: collapse`.
    /// What the first line of an inline container is made of instead.
    pub(crate) first_line: Option<Rc<FirstLine>>,
    /// How many UTF-16 units of its text node come before a text.
    pub(crate) start: u32,
    /// A marker inside its list item.
    pub(crate) is_marker: bool,
    pub(crate) collapsed: Option<Rc<Collapsed>>,
    pub(crate) intrinsic: Cell<Option<crate::Intrinsic>>,
    /// The same without a look at its own width properties.
    pub(crate) inner: Cell<Option<crate::Intrinsic>>,
    /// Its text has been put on lines before.
    pub(crate) lined: Cell<bool>,
    /// The text in it, ready to be put on lines.
    pub(crate) pieces: std::cell::RefCell<Option<Rc<Vec<crate::inline::Segment>>>>,
    /// The frame that the style is about, once that is settled.
    pub(crate) frame: Turn,
    pub(crate) settled: bool,
    /// The inline element with blocks inside that this is a part of: a piece
    /// of it, or what holds some of the blocks.
    pub(crate) split: Option<NodeId>,
    /// What its attributes say about how a formula is laid out.
    pub(crate) said: u64,
    /// Where it comes in the document, or 0 if it is no box any more.
    pub(crate) order: u32,
    /// Neither counters nor quotes connect what is in the element with
    /// anything around it.
    pub(crate) tight: bool,
    /// The number of a usual list item, if only that decides on its marker.
    pub(crate) nth: Option<i32>,
    /// The same but for its own place in a list.
    pub(crate) item: bool,
}

/// How far apart the numbers of boxes are, so that others can come between.
pub(crate) const STEP: u32 = 4096;

/// Copies of what an inline container has in it with the style of its first
/// line, all in one more inline box.
#[derive(Debug)]
pub(crate) struct FirstLine {
    pub container: BoxId,
    /// What the inline boxes are copies of.
    pub of: HashMap<BoxId, BoxId>,
}

/// A list that grows without moving what is in it.
#[derive(Default)]
struct Chunk {
    here: std::cell::OnceCell<Vec<std::cell::OnceCell<BoxNode>>>,
    next: std::cell::OnceCell<Box<Chunk>>,
}

impl Chunk {
    const SIZE: usize = 256;

    fn get(&self, i: usize) -> &BoxNode {
        let mut at = self;
        for _ in 0..i / Self::SIZE {
            at = at.next.get().expect("the box was added");
        }
        at.here.get().and_then(|h| h[i % Self::SIZE].get()).expect("the box was added")
    }
    fn add(&self, n: BoxNode) -> usize {
        let (mut at, mut before) = (self, 0);
        loop {
            let here = at.here.get_or_init(|| (0..Self::SIZE).map(|_| std::cell::OnceCell::new()).collect());
            if let Some(i) = here.iter().position(|c| c.get().is_none()) {
                let _ = here[i].set(n);
                return before + i;
            }
            before += Self::SIZE;
            at = at.next.get_or_init(Box::default);
        }
    }
}

#[derive(Default)]
pub struct BoxTree {
    nodes: Vec<BoxNode>,
    /// Boxes that layout adds.
    extra: Chunk,
    /// The tables with collapsed borders.
    pub(crate) collapsing: Vec<BoxId>,
    /// The squares of combined characters and the text in them.
    pub(crate) combined: Vec<(BoxId, BoxId)>,
    /// Initial letters, and the blocks whose lines they are measured by.
    pub(crate) initials: HashMap<BoxId, (BoxId, Initial)>,
    /// What boxes are in, if there is more than one writing mode.
    pub(crate) parents: HashMap<BoxId, BoxId>,
    /// The forms of the operators in formulas.
    pub(crate) forms: HashMap<BoxId, crate::operators::Form>,
    /// Whether some element has no dots because it is edited.
    pub(crate) dots_gone: bool,
}

/// Elements nested deeper than this are not rendered, which bounds recursion.
const MAX_DEPTH: usize = 512;

/// Whether an element is a check box, a radio button or a slider: a control
/// without content of its own.
pub(crate) fn is_tick(doc: &Document, n: NodeId) -> bool {
    let kinds = ["checkbox", "radio", "range"];
    doc.is_html(n, "input") && doc.attr(n, "type").is_some_and(|t| kinds.iter().any(|k| t.eq_ignore_ascii_case(k)))
}

impl BoxTree {
    /// Turns off the dots of an element, as nothing is hidden from who edits it.
    pub(crate) fn show_all(&mut self, n: NodeId) {
        for i in self.dotted(n) {
            self.dots_gone = true;
            Rc::make_mut(&mut self.nodes[i].style).text_overflow = TextOverflow::Clip;
        }
    }
    /// The boxes of an element that may have dots for what does not fit.
    pub(crate) fn dotted(&self, n: NodeId) -> Vec<usize> {
        let own: Vec<usize> = (0..self.nodes.len()).filter(|&i| self.nodes[i].node == Some(n) && self.nodes[i].of.is_none()).collect();
        let kids = own.iter().flat_map(|&i| self.nodes[i].children.iter().map(|k| k.0 as usize)).filter(|&i| self.nodes.get(i).is_some_and(|b| b.node.is_none()));
        kids.chain(own.iter().copied()).filter(|&i| self.nodes[i].style.text_overflow != TextOverflow::Clip).collect()
    }
    pub fn get(&self, id: BoxId) -> &BoxNode {
        let i = id.0 as usize;
        self.nodes.get(i).unwrap_or_else(|| self.extra.get(i - self.nodes.len()))
    }
    /// Adds a box while others are in use.
    pub(crate) fn add(&self, n: BoxNode) -> BoxId {
        BoxId((self.nodes.len() + self.extra.add(n)) as u32)
    }
    /// Numbers all boxes in the order of the document, as far as `order` does
    /// not change it.
    fn number(&mut self, root: BoxId) {
        let mut left = vec![root];
        let mut next = 1;
        let step = if self.nodes.len() < 500_000 { STEP } else { 64 };
        while let Some(id) = left.pop() {
            self.get_mut(id).order = next;
            next += step;
            let b = self.get(id);
            let [start, end] = b.style.text.course().inline_sides();
            if (start == RIGHT || start == BOTTOM) && !matches!(b.kind, BoxKind::Text(_)) {
                // The inset at the start wins over the other one, which is
                // about the text of the containing block.
                for k in b.children.clone() {
                    let k = self.get_mut(k);
                    let s = &k.style;
                    if s.position == Position::Relative && [start, end].iter().all(|&i| s.inset[i] != Size::Auto) && !matches!(k.kind, BoxKind::Text(_)) {
                        Rc::make_mut(&mut k.style).inset[end] = Size::Auto;
                    }
                }
            }
            self.in_order(id, &mut left);
        }
    }
    /// Adds what is in a box, the last one first.
    pub(crate) fn in_order(&self, id: BoxId, left: &mut Vec<BoxId>) {
        let b = self.get(id);
        let at = left.len();
        left.extend(b.children.iter().rev().chain(&b.legend));
        if matches!(b.kind, BoxKind::Flex | BoxKind::Grid) {
            // It is only for the items.
            let order = |k: BoxId| Some(&self.get(k).style).filter(|s| !s.is_out_of_flow()).map_or(0, |s| s.order);
            let key = |k: &BoxId| std::cmp::Reverse(order(*k));
            if b.children.iter().any(|k| order(*k) != 0) {
                left[at..].sort_by_key(key);
            }
        }
    }
    /// Makes the boxes of an element anew, at the end, if it has just one that
    /// holds the others.
    pub(crate) fn remake(&mut self, doc: &Document, styles: &StyleTree, bars: &crate::Scrollbars, derived: &mut crate::again::Derived, reuse: Option<&crate::patch::Reuse>, n: NodeId, depth: usize) -> Option<BoxId> {
        let tree = std::mem::take(self);
        let mut b = Builder { doc, styles, tree, counters: HashMap::default(), quote_depth: 0, on_top: false, bars, kept: 0, groups: Vec::new(), derived, low: usize::MAX, listed: usize::MAX, reuse };
        let mut out = Vec::new();
        b.element(n, &mut out, depth);
        *self = b.tree;
        if let [one] = out[..] { Some(one) } else { None }
    }
    /// Drops the boxes from one on.
    pub(crate) fn cut(&mut self, first: usize) {
        self.nodes.truncate(first);
        self.collapsing.retain(|t| (t.0 as usize) < first);
        self.combined.clear();
        self.initials.clear();
    }
    /// Takes out a box. Its number stays unused.
    pub(crate) fn bury(&mut self, id: BoxId) -> BoxNode {
        let style = self.nodes[0].style.clone();
        std::mem::replace(self.get_mut(id), node(BoxKind::LineBreak, style, None, Vec::new()))
    }
    /// Forgets the boxes that a layout has added.
    pub(crate) fn settle(&mut self) {
        self.extra = Chunk::default();
    }

    pub(crate) fn get_mut(&mut self, id: BoxId) -> &mut BoxNode {
        &mut self.nodes[id.0 as usize]
    }
    pub(crate) fn all(&self) -> impl Iterator<Item = &BoxNode> {
        self.nodes.iter()
    }
    pub(crate) fn all_mut(&mut self) -> impl Iterator<Item = &mut BoxNode> {
        self.nodes.iter_mut()
    }
    pub(crate) fn push(&mut self, n: BoxNode) -> BoxId {
        self.nodes.push(n);
        BoxId(self.nodes.len() as u32 - 1)
    }

    pub(crate) fn build(doc: &Document, styles: &StyleTree, bars: &crate::Scrollbars, derived: &mut crate::again::Derived) -> Option<(BoxTree, BoxId)> {
        derived.turn();
        let root = doc.document_element()?;
        let mut b =
            Builder { doc, styles, tree: BoxTree::default(), counters: HashMap::default(), quote_depth: 0, on_top: false, bars, kept: 0, groups: Vec::new(), derived, low: usize::MAX, listed: usize::MAX, reuse: None };
        let mut out = Vec::new();
        b.element(root, &mut out, 0);
        let root = *out.first()?;
        // The top layer comes last, whatever its boxes are in.
        let mut top = Vec::new();
        let locked = |n: NodeId| std::iter::successors(doc.flat_parent(n), |&p| doc.flat_parent(p)).any(|p| styles.get(p).is_some_and(|s| b.skips(p, s)));
        let shown: Vec<NodeId> = doc.top_layer.iter().copied().filter(|&n| styles.get(n).is_some_and(|s| s.display != Display::None) && !locked(n)).collect();
        for n in shown {
            if let Some(s) = styles.pseudo(n, PseudoElement::Backdrop).cloned() {
                b.finish(s, None, Vec::new(), None, &mut top);
                if let Some(&k) = top.last() {
                    b.tree.get_mut(k).of = Some((n, PseudoElement::Backdrop));
                }
            }
            b.on_top = true;
            b.element(n, &mut top, 1);
        }
        if !matches!(b.tree.get(root).kind, BoxKind::Replaced(_)) {
            b.tree.get_mut(root).children.extend(top);
        }
        b.tree.number(root);
        if doc.has_math {
            b.tree.forms = crate::math::forms(&b.tree, doc);
            crate::math::note(&mut b.tree, doc);
        }
        if let Some(n) = bars.editing {
            b.tree.show_all(n);
        }
        b.tree.nodes.shrink_to_fit();
        Some((b.tree, root))
    }
}

struct Builder<'a> {
    doc: &'a Document,
    styles: &'a StyleTree,
    tree: BoxTree,
    counters: HashMap<Rc<str>, Vec<Counter>>,
    quote_depth: usize,
    /// The next element is one of the top layer.
    on_top: bool,
    bars: &'a crate::Scrollbars,
    derived: &'a mut crate::again::Derived,
    /// How deep the last element is that keeps its counters to itself.
    kept: usize,
    /// The boxes in the groups of scroll markers that are open.
    groups: Vec<(NodeId, Vec<BoxId>)>,
    /// The least depth of the counters that were used since this was reset.
    low: usize,
    /// What it would be without what the last element is in a list.
    listed: usize,
    /// Tells which of the boxes that there were can stay.
    reuse: Option<&'a crate::patch::Reuse<'a>>,
}

/// One nested instance of a counter (CSS Lists 3 §4).
struct Counter {
    /// Depth of the element that created it.
    depth: usize,
    value: i32,
}

/// The image that stands for those that could not be loaded.
pub const BROKEN: &str = "rustium:broken";

pub(crate) fn node(kind: BoxKind, style: Rc<ComputedStyle>, node: Option<NodeId>, children: Vec<BoxId>) -> BoxNode {
    BoxNode {
        kind,
        style,
        node,
        children,
        marker: None,
        control: None,
        fits_content: false,
        is_fieldset: false,
        legend: None,
        colspan: 1,
        first_line: None,
        start: 0,
        is_marker: false,
        collapsed: None,
        rowspan: 1,
        center_content: false,
        of: None,
        intrinsic: Cell::new(None),
        inner: Cell::new(None),
        lined: Default::default(),
        pieces: Default::default(),
        frame: Turn::default(),
        order: 0,
        split: None,
        said: 0,
        settled: false,
        tight: false,
        nth: None,
        item: false,
    }
}

impl BoxNode {
    /// Its widths are not what they were.
    pub(crate) fn unmeasure(&self) {
        self.intrinsic.set(None);
        self.inner.set(None);
        self.pieces.take();
    }
}

fn is_nothing(s: &Size) -> bool {
    matches!(s, Size::Auto) || matches!(s, Size::Lp(l) if *l == Lp::ZERO)
}

impl Builder<'_> {
    fn is_inline_level(&self, id: BoxId) -> bool {
        let b = self.tree.get(id);
        matches!(b.kind, BoxKind::Text(_) | BoxKind::LineBreak | BoxKind::Inline)
            || (b.style.display.is_inline_level() && !b.style.is_floating() && !b.style.is_out_of_flow())
    }
    /// Floats and absolutely positioned boxes fit in either kind of container.
    fn is_neutral(&self, id: BoxId) -> bool {
        let b = self.tree.get(id);
        !matches!(b.kind, BoxKind::Text(_)) && (b.style.is_floating() || b.style.is_out_of_flow())
    }
    /// Text that would collapse to nothing next to block-level siblings.
    fn is_blank(&self, id: BoxId) -> bool {
        let b = self.tree.get(id);
        matches!(&b.kind, BoxKind::Text(t) if !preserves_space(&b.style) && t.chars().all(is_collapsible))
    }

    /// Text that means nothing between the parts of a table.
    fn is_space(&self, id: BoxId) -> bool {
        matches!(&self.tree.get(id).kind, BoxKind::Text(t) if t.chars().all(is_collapsible))
    }

    fn anonymous(&mut self, kind: BoxKind, parent: &Rc<ComputedStyle>, display: Display, kids: Vec<BoxId>) -> BoxId {
        let clips = parent.clips() && matches!(kind, BoxKind::BlockContainer | BoxKind::InlineContainer) && display == Display::Block;
        let s = self.derived.get(parent, Some((display, clips)), || {
        let mut s = ComputedStyle::inherit_from(parent);
        s.display = display;
        if matches!(parent.unicode_bidi, UnicodeBidi::Override | UnicodeBidi::IsolateOverride | UnicodeBidi::Plaintext) {
            // It is about all text right in the element.
            s.unicode_bidi = parent.unicode_bidi;
        }
        if clips {
            // This is about all lines right in the element, too.
            s.text_overflow = parent.text_overflow.clone();
        }
        s
        });
        let collapse = kind == BoxKind::Table && s.text.border_collapse;
        let id = self.tree.push(node(kind, s, None, kids));
        if collapse {
            self.tree.collapsing.push(id);
        }
        id
    }

    fn text(&mut self, text: &str, style: &Rc<ComputedStyle>, n: Option<NodeId>, out: &mut Vec<BoxId>) {
        if text.is_empty() {
            return;
        }
        // Text boxes take inherited properties from their parent element.
        if crate::combine::combines(style) && !text.chars().all(is_collapsible) {
            let square = Rc::new(crate::combine::square(style));
            let mut inner = ComputedStyle::inherit_from(&square);
            inner.unicode_bidi = style.unicode_bidi;
            let inner = Rc::new(inner);
            let t = self.tree.push(node(BoxKind::Text(text.into()), inner, n, Vec::new()));
            let from = out.len();
            self.finish(square, None, vec![t], None, out);
            self.tree.combined.extend(out[from..].iter().map(|&b| (b, t)));
            return;
        }
        let s = self.derived.get(style, None, || ComputedStyle::inherit_from(style));
        out.push(self.tree.push(node(BoxKind::Text(text.into()), s, n, Vec::new())));
    }

    /// Makes boxes for the `foreignObject` elements inside an SVG element. The
    /// place that they have there is up to who paints them.
    fn foreign_objects(&mut self, n: NodeId, out: &mut Vec<BoxId>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for &c in self.doc.children(n) {
            let Some(e) = self.doc.element(c).filter(|e| e.ns == Namespace::Svg) else { continue };
            match e.name.as_str() {
                "g" | "a" | "svg" | "switch" => self.foreign_objects(c, out, depth + 1),
                "foreignObject" => {
                    let Some(style) = self.styles.get(c).filter(|s| s.display != Display::None) else { continue };
                    let mut s = (**style).clone();
                    s.display = Display::Block;
                    s.position = Position::Relative;
                    s.opacity = 1.0;
                    s.margin = ComputedStyle::default().margin;
                    s.inset = ComputedStyle::default().inset;
                    s.transform = ComputedStyle::default().transform;
                    (s.translate, s.rotate, s.scale) = (None, None, None);
                    let s = Rc::new(s);
                    let mut kids = Vec::new();
                    self.count(&s, depth);
                    for &k in self.doc.flat_children(c).iter() {
                        match &self.doc.node(k).data {
                            NodeData::Text(t) => self.text(t, &s, Some(k), &mut kids),
                            NodeData::Element(_) => self.element(k, &mut kids, depth + 1),
                            _ => {}
                        }
                    }
                    self.leave(depth);
                    self.finish(s, Some(c), kids, None, out);
                }
                _ => {}
            }
        }
    }

    /// Whether the contents of an element are left out for now.
    fn skips(&self, n: NodeId, s: &ComputedStyle) -> bool {
        use rustium_css::style::Skipping;
        if s.raw.is_empty() {
            return false;
        }
        let Some(e) = self.doc.element(n) else { return false };
        let able = if s.display == Display::Inline { replaced(n, e).is_some() } else { true };
        able && match s.content_visibility() {
            Skipping::Never => false,
            Skipping::Auto => !self.bars.shown.contains(&n),
            Skipping::Always => true,
        }
    }

    /// Makes the boxes of an element, and those of the buttons and markers
    /// around it that scroll it (CSS Overflow 5 §3).
    fn element(&mut self, n: NodeId, out: &mut Vec<BoxId>, depth: usize) {
        // A view transition is only in the top layer.
        if self.doc.overlay.is_some() && !self.on_top && self.doc.parent(n) == self.doc.overlay {
            return;
        }
        if !self.styles.carousels.contains(&n) {
            return self.own_element(n, out, depth);
        }
        let start = out.len();
        let group = self.styles.pseudo(n, PseudoElement::ScrollMarkerGroup).cloned();
        if group.is_some() {
            self.groups.push((n, Vec::new()));
        }
        self.own_element(n, out, depth);
        let kids = group.as_ref().and_then(|_| self.groups.pop()).map_or(Vec::new(), |g| g.1);
        if out.len() == start && self.styles.get(n).is_none_or(|s| s.display != Display::Contents) {
            return;
        }
        let first = self.styles.get(n).and_then(|s| s.raw("scroll-marker-group")).is_some_and(|v| v.iter().any(|t| matches!(t, Token::Ident(w) if w.eq_ignore_ascii_case("before"))));
        let (mut before, mut after) = (Vec::new(), Vec::new());
        for p in PseudoElement::BUTTONS {
            self.pseudo(n, p, &mut after, depth);
        }
        if let Some(s) = group {
            let to = if first { &mut before } else { &mut after };
            let at = to.len();
            self.finish(s, None, kids, None, to);
            if to.len() > at {
                self.tree.get_mut(to[at]).of = Some((n, PseudoElement::ScrollMarkerGroup));
            }
        }
        if self.doc.document_element() != Some(n) {
            out.splice(start..start, before);
            out.extend(after);
            return;
        }
        // Nothing can be beside the root.
        let Some(&root) = out.get(start) else { return };
        let b = self.tree.get(root);
        if !matches!(b.kind, BoxKind::BlockContainer | BoxKind::InlineContainer | BoxKind::Flex | BoxKind::Grid | BoxKind::Math(_)) {
            return;
        }
        let (style, kids) = (b.style.clone(), b.children.clone());
        let all: Vec<BoxId> = before.into_iter().chain(kids).chain(after).collect();
        let (kind, all) = match b.kind.clone() {
            k @ (BoxKind::Flex | BoxKind::Grid | BoxKind::Math(_)) => (k, self.blockify_children(&style, all)),
            _ => self.block_container(&style, all),
        };
        let b = self.tree.get_mut(root);
        (b.kind, b.children) = (kind, all);
    }

    /// Puts the scroll marker of an element in its group.
    fn scroll_marker(&mut self, n: NodeId, depth: usize) {
        if self.styles.pseudo(n, PseudoElement::ScrollMarker).is_none() {
            return;
        }
        let Some(s) = self.styles.get(n) else { return };
        let around = self.styles.group_around(self.doc, n, s.position);
        let Some(i) = self.groups.iter().rposition(|g| Some(g.0) == around) else { return };
        let mut l = std::mem::take(&mut self.groups[i].1);
        self.pseudo(n, PseudoElement::ScrollMarker, &mut l, depth);
        self.groups[i].1 = l;
    }

    /// Elements with a view transition of their own keep it to themselves.
    fn scoped(&self, n: NodeId, style: &mut Rc<ComputedStyle>) {
        let word = |w: &str| Token::Ident(w.into());
        if self.doc.parent(n).is_some_and(|p| self.doc.shadow(p).is_some() && self.doc.scopes.iter().any(|s| s.overlay == Some(p))) {
            let s = Rc::make_mut(style);
            s.position = Position::Absolute;
            s.set_raw(rustium_css::effects::APART, Some([word("auto")].into()));
        }
        let Some(scope) = self.doc.scope(n) else { return };
        let s = Rc::make_mut(style);
        let mut all: Vec<Token> = s.raw("contain").into_iter().flat_map(|v| v.iter()).filter(|t| !t.is_ident("none")).cloned().collect();
        all.extend([Token::Whitespace, word("layout")]);
        if let Some((w, h)) = scope.size {
            all.extend([Token::Whitespace, word("size")]);
            for (name, v) in [("contain-intrinsic-width", w), ("contain-intrinsic-height", h)] {
                s.set_raw(name, Some([Token::Dimension(v, "px".into())].into()));
            }
        }
        s.set_raw("contain", Some(all.into()));
    }

    /// Whether the box of an element can stay where it now is in a list.
    fn stays(&mut self, n: NodeId, id: BoxId, depth: usize) -> bool {
        let b = self.tree.get(id);
        if b.tight {
            return true;
        }
        if let (Some(nth), Some(m)) = (b.nth, &b.marker) {
            let now = self.styles.pseudo(n, PseudoElement::Marker).unwrap_or(&b.style);
            let last = self.counters.get_mut("list-item").and_then(|c| c.last_mut());
            if let Some(c) = last.filter(|c| c.depth >= self.kept && c.value.checked_add(1) == Some(nth)) {
                if Rc::ptr_eq(now, &m.style) && usual_item(self.doc, n) {
                    c.value = nth;
                    self.low = self.low.min(c.depth);
                    return true;
                }
            }
        }
        let (style, old) = (b.style.clone(), b.marker.clone());
        if style.text.list_style_inside || list_owner(self.doc, n).is_none() || ["ol", "ul", "menu", "dir"].iter().any(|t| self.doc.is_html(n, t)) {
            return false;
        }
        let was = self.counters.get("list-item").and_then(|c| c.last()).map(|c| (c.depth, c.value));
        let Some(was) = was.filter(|w| w.0 >= self.kept) else { return false };
        let low = self.low;
        self.count_items(n, &style, depth);
        let new = if style.is_list_item() { self.marker(Some(n), &style) } else { None };
        let same = match (&new, &old) {
            (None, None) => true,
            (Some(a), Some(b)) => Rc::ptr_eq(&a.style, &b.style) && a.content == b.content && a.image == b.image,
            _ => false,
        };
        if !same {
            self.low = low;
            if let Some(c) = self.counters.get_mut("list-item").and_then(|c| c.last_mut()) {
                c.value = was.1;
            }
        }
        same
    }

    fn own_element(&mut self, n: NodeId, out: &mut Vec<BoxId>, depth: usize) {
        let before = std::mem::replace(&mut self.low, usize::MAX);
        let listed = std::mem::replace(&mut self.listed, usize::MAX);
        let start = out.len();
        self.element_boxes(n, out, depth);
        if let [one] = out[start..] {
            let b = self.tree.get_mut(one);
            b.item = self.low > depth && b.node == Some(n);
            b.tight = b.item && self.listed > depth;
            let s = &b.style;
            let plain = s.counter_reset.is_empty() && s.counter_increment.is_empty() && s.counter_set.is_empty();
            let shown = b.marker.as_ref().is_some_and(|m| m.style.content.is_none());
            if b.item && !b.tight && plain && shown && !s.text.list_style_inside && usual_item(self.doc, n) {
                b.nth = self.counters.get("list-item").and_then(|c| c.last()).map(|c| c.value);
            }
        }
        self.low = self.low.min(before).min(self.listed);
        self.listed = listed;
    }
    fn element_boxes(&mut self, n: NodeId, out: &mut Vec<BoxId>, depth: usize) {
        let Some(e) = self.doc.element(n) else { return };
        let Some(mut style) = self.styles.get(n).cloned() else { return };
        if style.display == Display::None || depth > MAX_DEPTH {
            return;
        }
        let skips = self.skips(n, &style);
        if skips {
            let s = Rc::make_mut(&mut style);
            s.skipped = true;
            s.remembered = self.bars.remembered.get(&n).copied().unwrap_or_default();
            if s.is_vertical() {
                s.remembered.swap(0, 1);
            }
        }
        let skips = skips && !self.bars.opened.contains(&n);
        if e.state.layer != 0 && !self.on_top {
            return;
        }
        self.on_top = false;
        if self.doc.overlay.is_some() && self.doc.parent(n) == self.doc.overlay {
            // It covers the window, wherever the page is scrolled to.
            Rc::make_mut(&mut style).position = Position::Fixed;
        }
        if !self.doc.scopes.is_empty() {
            self.scoped(n, &mut style);
        }
        if style.display != Display::Contents {
            self.count(&style, depth);
        }
        let low = self.low;
        self.count_items(n, &style, depth);
        if style.display != Display::Contents {
            self.set_counters(&style, depth);
        }
        self.listed = std::mem::replace(&mut self.low, low);
        if !self.groups.is_empty() {
            self.scroll_marker(n, depth);
        }
        if e.is_html("br") {
            out.push(self.tree.push(node(BoxKind::LineBreak, style, Some(n), Vec::new())));
            return;
        }
        if e.is_html("wbr") {
            self.text("\u{200b}", &style, Some(n), out);
            return;
        }
        // It represents nothing at all.
        if e.is_html("embed") && !e.state.framed && e.current_src.is_none() && ["src", "type"].iter().all(|a| self.doc.attr(n, a).is_none()) {
            self.leave(depth);
            return;
        }
        // An image that is none is a box around its text. It is as large as it
        // should be if there is no text, or in old pages.
        let given = |a: &str| e.attr(a).is_some_and(|v| !v.trim().is_empty());
        let button = e.is_html("input") && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image"));
        let none = (e.is_html("img") || button) && (e.state.broken || e.current_src.as_deref().is_none_or(str::is_empty) && !given("src") && !given("srcset")) && shown_instead(e, &style).is_none();
        let alt = e.attr("alt").or(if button { e.attr("value").or(e.attr("title")).or(Some("Submit")) } else { None });
        let words = alt.or(e.attr("title")).unwrap_or("");
        let sides = [&style.width, &style.height].into_iter().filter(|s| !matches!(s, Size::Auto)).count();
        let quirks = self.doc.quirks == rustium_dom::QuirksMode::Quirks;
        let sized = if quirks { sides > 0 } else { sides == 2 && alt.is_none_or(str::is_empty) };
        let icon = e.state.broken && (sized || alt != Some("")) || !words.is_empty();
        if none && (sized || icon) {
            let mut style = style;
            if !sized && style.display == Display::Inline {
                let s = Rc::make_mut(&mut style);
                (s.width, s.height) = (Size::Auto, Size::Auto);
            }
            if sized && sides == 1 {
                let s = Rc::make_mut(&mut style);
                (s.aspect_ratio, s.aspect_auto) = (s.aspect_ratio.or(Some(1.0)), false);
            }
            let display = match style.display {
                Display::Inline | Display::InlineTable => Some(Display::InlineBlock),
                d if d.is_table_part() || d.is_table() || d == Display::TableCaption => Some(Display::Block),
                _ => None,
            };
            if let Some(d) = display {
                Rc::make_mut(&mut style).display = d;
            }
            let plain = Rc::new(ComputedStyle::inherit_from(&style));
            let small = |s: &Size| matches!(s, Size::Lp(l) if !l.has_pct() && l.resolve(0.0) < 18.0);
            let framed = sized && !small(&style.width) && !small(&style.height);
            let mut kids = Vec::new();
            if icon && (framed || !sized) {
                let mut s = (*plain).clone();
                (s.display, s.float) = (Display::Block, Float::Left);
                (s.width, s.height) = (Size::Lp(Lp::px(16.0)), Size::Lp(Lp::px(16.0)));
                let image = BoxKind::Replaced(Replaced::Image { url: BROKEN.into(), alt: "".into() });
                kids.push(self.tree.push(node(image, Rc::new(s), None, Vec::new())));
            }
            if !words.trim().is_empty() {
                self.text(words, &plain, None, &mut kids);
            }
            if framed {
                let mut s = (*plain).clone();
                s.display = Display::Block;
                s.border_box = true;
                s.height = Size::Lp(Lp::pct(1.0));
                s.border_width = [1.0; 4];
                s.border_style = [BorderStyle::Solid; 4];
                s.border_color = [rustium_css::values::named_color("silver"); 4];
                s.padding = std::array::from_fn(|_| Lp::px(1.0));
                (s.overflow_x, s.overflow_y) = (Overflow::Hidden, Overflow::Hidden);
                let s = Rc::new(s);
                let (kind, inner) = self.block_container(&s, kids);
                kids = vec![self.tree.push(node(kind, s, None, inner))];
            }
            // Its baseline is that of the text.
            let cut = if style.display == Display::InlineBlock { Overflow::Clip } else { Overflow::Hidden };
            let s = Rc::make_mut(&mut style);
            (s.overflow_x, s.overflow_y) = (cut, cut);
            let (kind, kids) = self.block_container(&style, kids);
            out.push(self.tree.push(node(kind, style, Some(n), kids)));
            self.leave(depth);
            return;
        }
        if let Some(r) = shown_instead(e, &style).or_else(|| replaced(n, e)) {
            if let (Replaced::Image { url, .. }, Some([ContentItem::Image(i)])) = (&r, style.content.clone().as_deref()) {
                if &**url == PAINTED {
                    paint_with(Rc::make_mut(&mut style), i);
                }
            }
            if matches!(r, Replaced::Svg { .. }) {
                let mut kids = Vec::new();
                self.foreign_objects(n, &mut kids, depth + 1);
                out.push(self.tree.push(node(BoxKind::Replaced(r), style, Some(n), kids)));
                self.leave(depth);
                return;
            }
            let mut kids = Vec::new();
            // Nor is it a part of a table.
            let mut style = style;
            if style.display.is_table_part() || matches!(style.display, Display::TableCaption | Display::Table) {
                Rc::make_mut(&mut style).display = Display::Block;
            }
            // The cues of a video lie above it.
            if let (Replaced::Video { .. }, Some(s)) = (&r, e.shadow) {
                self.doc.children(s).iter().for_each(|&c| self.element(c, &mut kids, depth + 1));
            }
            out.push(self.tree.push(node(BoxKind::Replaced(r), style, Some(n), kids)));
            self.leave(depth);
            return;
        }
        // Counters and quotes stay inside.
        let kept = style.contains_style().then(|| {
            let old = self.counters.iter().map(|(k, v)| (k.clone(), v.iter().map(|c| c.value).collect())).collect::<Vec<(Rc<str>, Vec<i32>)>>();
            (old, self.quote_depth, std::mem::replace(&mut self.kept, depth + 1))
        });
        let mut kids = Vec::new();
        let mut marker = None;
        let mut legend = None;
        let control = self.form_control(n, e, &style, &mut kids);
        if skips {
            kids.clear();
        }
        let fits_content = e.ns == Namespace::Html
            && matches!(&*e.name, "button" | "input" | "select" | "textarea" | "meter" | "progress");
        let mut style = style;
        if fits_content {
            // Controls are never tables or parts of one (HTML §15.5.2).
            let display = match style.display {
                d if e.is_html("button") && (d.is_table_part() || d == Display::TableCaption) => Some(Display::Block),
                Display::Inline | Display::InlineTable | Display::TableCaption => Some(Display::InlineBlock),
                d if d.is_table_part() => Some(Display::InlineBlock),
                Display::Table => Some(Display::Block),
                // What is inside of the others is theirs to arrange.
                Display::Flex | Display::Grid if !e.is_html("button") => Some(Display::Block),
                Display::InlineFlex | Display::InlineGrid if !e.is_html("button") => Some(Display::InlineBlock),
                _ => None,
            };
            if let Some(d) = display {
                Rc::make_mut(&mut style).display = d;
            }
        }
        let is_column = matches!(style.display, Display::TableColumn | Display::TableColumnGroup);
        if is_column && e.is_html("legend") && self.doc.parent(n).is_some_and(|p| self.doc.is_html(p, "fieldset")) {
            Rc::make_mut(&mut style).display = Display::Block;
        }
        if e.is_html("fieldset") {
            let display = match style.display {
                Display::Inline | Display::InlineTable => Some(Display::InlineBlock),
                d if d.is_table() || d.is_table_part() || d == Display::TableCaption => Some(Display::Block),
                _ => None,
            };
            if let Some(d) = display {
                Rc::make_mut(&mut style).display = d;
            }
        }
        if control.is_none() && !skips {
            if style.is_list_item() && !e.is_html("button") {
                let low = self.low;
                marker = self.marker(Some(n), &style);
                self.listed = self.listed.min(std::mem::replace(&mut self.low, low));
                if style.text.list_style_inside || style.display == Display::Inline {
                    marker = marker.and_then(|m| self.inside_marker(m, &mut kids));
                }
            }
            let alone = marker.is_some() && style.text.list_style_inside;
            if e.is_html("option") {
                self.pseudo(n, PseudoElement::Checkmark, &mut kids, depth + 1);
            }
            let asks = rustium_dom::is_asker(e);
            if asks {
                self.pseudo(n, PseudoElement::PermissionIcon, &mut kids, depth + 1);
                let mut label = style.clone();
                Rc::make_mut(&mut label).text_mut().font_family = [Rc::from("Arial")].into();
                self.text(ask_text(e, &style), &label, None, &mut kids);
                let d = &mut Rc::make_mut(&mut style).display;
                *d = if d.is_inline_level() { Display::InlineFlex } else { Display::Flex };
            } else {
                self.pseudo(n, PseudoElement::Before, &mut kids, depth + 1);
            }
            self.picker_text(n, e, &style, &mut kids);
            let labelled = e.is_html("option") && e.attr("label").is_some_and(|l| !l.is_empty());
            // A closed <details> shows only its first summary.
            let closed = e.is_html("details") && e.attr("open").is_none();
            let summary = self.doc.children(n).iter().copied().find(|&c| self.doc.is_html(c, "summary"));
            for &c in self.doc.flat_children(n).iter() {
                if asks || closed && Some(c) != summary {
                    continue;
                }
                match &self.doc.node(c).data {
                    NodeData::Text(_) if labelled => {}
                    NodeData::Text(t) => self.text(t, &style, Some(c), &mut kids),
                    NodeData::Element(_) => match self.reuse.and_then(|r| r.known(&self.tree, self.doc, self.styles, n, c)) {
                        Some(k) if self.stays(c, k, depth + 1) => kids.push(k),
                        _ => self.element(c, &mut kids, depth + 1),
                    },
                    _ => {}
                }
            }
            if !asks {
                self.pseudo(n, PseudoElement::After, &mut kids, depth + 1);
            }
            // The marker has a line of its own if there is no text to be beside.
            let first = kids.iter().find(|&&k| !self.is_neutral(k));
            if alone && first.is_none_or(|&k| !self.is_inline_level(k)) {
                let mut line = Vec::new();
                self.text("\u{200b}", &style, None, &mut line);
                kids.splice(0..0, line);
            }
            if e.is_html("select") {
                self.pseudo(n, PseudoElement::PickerIcon, &mut kids, depth + 1);
            }
        } else if !skips && is_tick(self.doc, n) {
            // Pages draw their own check boxes with these.
            self.pseudo(n, PseudoElement::Before, &mut kids, depth + 1);
            self.pseudo(n, PseudoElement::After, &mut kids, depth + 1);
        }
        if e.is_html("fieldset") {
            let is_legend = |&k: &BoxId| {
                let b = self.tree.get(k);
                b.node.is_some_and(|m| self.doc.is_html(m, "legend"))
                    && !matches!(b.kind, BoxKind::Text(_))
                    && b.style.float == Float::None
                    && !b.style.is_out_of_flow()
            };
            legend = kids.iter().position(is_legend).map(|i| kids.remove(i));
        }
        if !self.groups.is_empty() && self.styles.columned.contains(&n) {
            let i = self.groups.len() - 1;
            let mut l = std::mem::take(&mut self.groups[i].1);
            let mut own = Vec::new();
            for k in 0.. {
                if self.styles.pseudo(n, PseudoElement::ColumnMarker(k)).is_none() {
                    break;
                }
                self.pseudo(n, PseudoElement::ColumnMarker(k), &mut own, depth + 1);
            }
            // They come before what is in the columns.
            let at = if self.groups[i].0 == n { 0 } else { l.len() };
            l.splice(at..at, own);
            self.groups[i].1 = l;
        }
        if style.display != Display::Contents {
            self.leave(depth);
        }
        if let Some((old, quotes, kept)) = kept {
            for (name, values) in old {
                let l = self.counters.entry(name).or_default();
                l.iter_mut().zip(values).for_each(|(c, v)| c.value = v);
            }
            (self.quote_depth, self.kept) = (quotes, kept);
        }
        let is_box = !matches!(style.display, Display::Inline | Display::Ruby | Display::Contents);
        self.finish(style, Some(n), kids, marker, out);
        if is_box {
            let b = &mut self.tree.nodes[out.last().expect("every box was just added").0 as usize];
            b.control = control.flatten().map(Rc::new);
            b.fits_content = fits_content;
            b.is_fieldset = e.is_html("fieldset");
            b.legend = legend;
        }
    }

    /// Creates the box for an element or pseudo-element from its children.
    fn finish(
        &mut self,
        style: Rc<ComputedStyle>,
        n: Option<NodeId>,
        mut kids: Vec<BoxId>,
        marker: Option<Rc<Marker>>,
        out: &mut Vec<BoxId>,
    ) {
        if !matches!(style.display, Display::Ruby | Display::BlockRuby | Display::Contents) {
            // Annotations are nothing special without anything to annotate.
            for &k in &kids {
                let b = self.tree.get(k);
                if b.style.display == Display::RubyText && (b.kind == BoxKind::InlineContainer || b.children.is_empty()) {
                    self.tree.get_mut(k).kind = BoxKind::Inline;
                }
            }
        }
        match style.display {
            Display::None => return,
            Display::BlockRuby => {
                let kind = if kids.is_empty() { BoxKind::BlockContainer } else { BoxKind::InlineContainer };
                let kids = if kids.is_empty() { kids } else { vec![self.anonymous(BoxKind::Inline, &style, Display::Ruby, kids)] };
                return out.push(self.tree.push(node(kind, style, n, kids)));
            }
            Display::TableColumn | Display::TableColumnGroup => {
                kids.retain(|&k| self.is_column(k));
                let mut b = node(BoxKind::BlockContainer, style, n, kids);
                let span = n.and_then(|n| self.doc.attr(n, "span")).and_then(|v| v.trim().parse::<u32>().ok());
                b.colspan = span.unwrap_or(1).clamp(1, 1000);
                return out.push(self.tree.push(b));
            }
            Display::Contents => return out.extend(kids),
            Display::Inline | Display::Ruby => {
                kids.retain(|&k| !self.is_column(k));
                kids = self.wrap_orphan_table_parts(&style, kids);
                if style.opacity < 1.0 || style.raw("filter").is_some() {
                    self.fade_floats(&kids, &style);
                }
                // Block-level children split the inline: each piece becomes its
                // own inline box around the blocks (CSS 2 §9.2.1.1).
                if kids.iter().all(|&k| self.is_inline_level(k) || self.is_neutral(k)) {
                    out.push(self.tree.push(node(BoxKind::Inline, style, n, kids)));
                    return;
                }
                self.split_inline(style, n, kids, out);
                return;
            }
            _ => {}
        }
        let is_table_part = matches!(
            style.display,
            Display::Table
                | Display::InlineTable
                | Display::TableRow
                | Display::TableRowGroup
                | Display::TableHeaderGroup
                | Display::TableFooterGroup
        );
        if !matches!(style.display, Display::Table | Display::InlineTable) {
            kids.retain(|&k| !self.is_column(k));
        }
        if !is_table_part {
            kids = self.wrap_orphan_table_parts(&style, kids);
        }
        let mut b = match style.display {
            Display::Flex | Display::InlineFlex => {
                let kids = self.blockify_children(&style, kids);
                node(BoxKind::Flex, style, n, kids)
            }
            Display::Grid | Display::InlineGrid => {
                let kids = self.blockify_children(&style, kids);
                node(BoxKind::Grid, style, n, kids)
            }
            Display::Math | Display::InlineMath => {
                let name = n.and_then(|n| self.doc.element(n)).map_or("mrow", |e| e.name.as_str());
                let (kind, kids) = match Formula::of(name) {
                    Some(f) => (BoxKind::Math(f), self.blockify_children(&style, kids)),
                    None => self.block_container(&style, kids),
                };
                node(kind, style, n, kids)
            }
            Display::TableCell if n.is_some_and(|n| self.is_math(n) && self.doc.element(n).is_some_and(|e| e.name == "mtd")) => {
                let kids = self.blockify_children(&style, kids);
                let row = self.anonymous(BoxKind::Math(Formula::Row), &style, Display::Math, kids);
                node(BoxKind::BlockContainer, style, n, vec![row])
            }
            Display::Table | Display::InlineTable => {
                let kids = self.table_children(&style, kids);
                node(BoxKind::Table, style, n, kids)
            }
            Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup => {
                let kids = self.wrap_runs(&style, kids, Display::TableRow, |d| d == Display::TableRow);
                node(BoxKind::BlockContainer, style, n, kids)
            }
            Display::TableRow => {
                let kids = self.wrap_runs(&style, kids, Display::TableCell, |d| d == Display::TableCell);
                node(BoxKind::BlockContainer, style, n, kids)
            }
            _ => {
                let (kind, kids) = self.block_container(&style, kids);
                node(kind, style, n, kids)
            }
        };
        if let Some(n) = n {
            let span = |a| self.doc.attr(n, a).and_then(|v| v.trim().parse::<u32>().ok());
            b.colspan = span(if self.is_math(n) { "columnspan" } else { "colspan" }).unwrap_or(1).clamp(1, 1000);
            b.rowspan = span("rowspan").unwrap_or(1).clamp(1, 65534);
            b.center_content = self.doc.is_html(n, "button")
                || (self.doc.is_html(n, "input") && !is_tick(self.doc, n))
                || (self.doc.is_html(n, "select") && !self.doc.is_list_box(n) && !self.doc.looks(n, BASE_SELECT));
        }
        b.marker = marker;
        if let Some(m) = b.marker.take_if(|_| b.style.text.list_style_inside && b.kind == BoxKind::BlockContainer) {
            // It goes with the first line.
            match b.children.iter().copied().find(|&k| self.tree.get(k).node.is_none() && self.tree.get(k).kind == BoxKind::InlineContainer) {
                Some(k) => self.tree.get_mut(k).marker = Some(m),
                None => b.marker = Some(m),
            }
        }
        let collapse = b.kind == BoxKind::Table && b.style.text.border_collapse;
        let id = self.tree.push(b);
        if let Some(s) = n.and_then(|n| self.styles.pseudo(n, PseudoElement::FirstLetter)).cloned() {
            if matches!(self.tree.get(id).kind, BoxKind::BlockContainer | BoxKind::InlineContainer) {
                self.first_letter(id, id, &s);
            }
        }
        if let Some(s) = n.and_then(|n| self.styles.pseudo(n, PseudoElement::FirstLine)).cloned() {
            let block = self.tree.get(id).style.clone();
            self.first_line(id, &block, &s);
        }
        if collapse {
            self.tree.collapsing.push(id);
        }
        out.push(id);
    }

    /// Floats are not inside of the inline boxes that they come from, but look
    /// as if they were.
    fn fade_floats(&mut self, kids: &[BoxId], around: &ComputedStyle) {
        for &k in kids {
            if self.tree.get(k).kind == BoxKind::Inline {
                let inner = self.tree.get(k).children.clone();
                self.fade_floats(&inner, around);
            } else if self.tree.get(k).style.is_floating() {
                let s = Rc::make_mut(&mut self.tree.get_mut(k).style);
                s.opacity *= around.opacity;
                if let Some(f) = around.raw("filter").filter(|_| s.raw("filter").is_none()) {
                    s.set_raw("filter", Some(f.clone()));
                }
            }
        }
    }

    /// Gives the first letter in a box a box of its own, with the punctuation
    /// around it (CSS Pseudo-Elements 4 §2.2). Returns whether the first line
    /// has been found.
    fn first_letter(&mut self, id: BoxId, block: BoxId, style: &Rc<ComputedStyle>) -> bool {
        for i in 0..self.tree.get(id).children.len() {
            let kid = self.tree.get(id).children[i];
            let b = self.tree.get(kid);
            let BoxKind::Text(t) = &b.kind else {
                let flow = !b.style.is_floating() && !b.style.is_out_of_flow();
                let found = match b.kind {
                    _ if b.is_marker || !flow => false,
                    BoxKind::Inline => self.first_letter(kid, block, style),
                    BoxKind::BlockContainer | BoxKind::InlineContainer
                        if matches!(b.style.display, Display::Block | Display::ListItem | Display::FlowRoot) =>
                    {
                        self.first_letter(kid, kid, style);
                        true
                    }
                    _ => true,
                };
                if found {
                    return true;
                }
                continue;
            };
            if b.is_marker {
                continue;
            }
            let (t, text_style, n, start) = (t.clone(), b.style.clone(), b.node, b.start);
            let up = |n: &NodeId| self.doc.flat_parent(*n);
            let lang = std::iter::successors(n, up).find_map(|n| self.doc.attr(n, "lang"));
            let dutch = lang.is_some_and(|l| l.split('-').next().is_some_and(|l| l.eq_ignore_ascii_case("nl")));
            let Some((r, _)) = letter_in(&t, dutch) else {
                if t.chars().all(is_collapsible) && !preserves_space(&text_style) {
                    continue;
                }
                return true;
            };
            let units = |s: &str| s.encode_utf16().count() as u32;
            let mut inner = Vec::new();
            let initial = Some(style).filter(|s| !s.is_floating()).and_then(|s| Initial::of(s));
            let mut own = style.clone();
            if initial.is_some() {
                let s = Rc::make_mut(&mut own);
                s.float = if self.tree.get(block).style.text.rtl { Float::Right } else { Float::Left };
                s.display = Display::Block;
            }
            // Generated text has a colour of its own.
            let around = self.tree.get(block).style.text.color;
            if n.is_none() && own.text.color == around && text_style.text.color != around {
                Rc::make_mut(&mut own).text_mut().color = text_style.text.color;
            }
            let style = &own;
            self.text(&t[r.clone()], style, n, &mut inner);
            self.tree.get_mut(inner[0]).start = start + units(&t[..r.start]);
            let mut new = Vec::new();
            self.finish(style.clone(), None, inner, None, &mut new);
            if let Some(i) = initial {
                self.tree.initials.insert(new[0], (block, i));
            }
            if r.end < t.len() {
                let mut rest = node(BoxKind::Text(t[r.end..].into()), text_style, n, Vec::new());
                rest.start = start + units(&t[..r.end]);
                new.push(self.tree.push(rest));
            }
            self.tree.get_mut(id).children.splice(i..=i, new);
            return true;
        }
        false
    }

    fn first_line(&mut self, id: BoxId, block: &Rc<ComputedStyle>, line: &Rc<ComputedStyle>) {
        let b = self.tree.get(id);
        match b.kind {
            BoxKind::BlockContainer if !matches!(b.style.display, Display::TableRow | Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup) => {
                let flows = |k: &&BoxId| {
                    let s = &self.tree.get(**k).style;
                    !s.is_floating() && !s.is_out_of_flow()
                };
                if let Some(&k) = b.children.iter().find(flows) {
                    if matches!(self.tree.get(k).style.display, Display::Block | Display::ListItem | Display::FlowRoot) {
                        self.first_line(k, block, line);
                    }
                }
            }
            BoxKind::InlineContainer if b.first_line.is_none() => {
                let mut b = b.clone();
                let inner = b.style.clone();
                let mut of = HashMap::default();
                let kids = b.children.iter().map(|&k| self.on_first_line(k, [&inner, block, line], &mut of)).collect();
                b.children = vec![self.tree.push(node(BoxKind::Inline, line.clone(), None, kids))];
                b.style = Rc::new(b.style.on_first_line(&inner, block, line));
                let container = self.tree.push(b);
                self.tree.get_mut(id).first_line = Some(Rc::new(FirstLine { container, of }));
            }
            _ => {}
        }
    }

    /// Copies a box and what is in it, except for what has lines of its own.
    fn on_first_line(&mut self, id: BoxId, styles: [&Rc<ComputedStyle>; 3], of: &mut HashMap<BoxId, BoxId>) -> BoxId {
        let b = self.tree.get(id);
        if !matches!(b.kind, BoxKind::Text(_) | BoxKind::Inline | BoxKind::LineBreak) || b.style.is_floating() || b.style.is_out_of_flow() {
            return id;
        }
        let mut b = b.clone();
        b.style = Rc::new(b.style.on_first_line(styles[0], styles[1], styles[2]));
        b.children = b.children.iter().map(|&k| self.on_first_line(k, styles, of)).collect();
        let copy = self.tree.push(b);
        of.insert(copy, id);
        copy
    }

    fn is_column(&self, id: BoxId) -> bool {
        let b = self.tree.get(id);
        matches!(b.style.display, Display::TableColumn | Display::TableColumnGroup)
            && !matches!(b.kind, BoxKind::Text(_))
    }

    /// Ensures children are all inline-level or all block-level.
    fn block_container(&mut self, style: &Rc<ComputedStyle>, kids: Vec<BoxId>) -> (BoxKind, Vec<BoxId>) {
        if kids.iter().all(|&k| self.is_inline_level(k) || self.is_neutral(k)) {
            let has_inline = kids.iter().any(|&k| !self.is_neutral(k));
            return (if has_inline { BoxKind::InlineContainer } else { BoxKind::BlockContainer }, kids);
        }
        let mut out = Vec::new();
        let mut run = Vec::new();
        for k in kids {
            if self.is_inline_level(k) || (self.is_neutral(k) && !run.is_empty()) {
                run.push(k);
            } else {
                self.flush_run(style, &mut run, &mut out);
                out.push(k);
            }
        }
        self.flush_run(style, &mut run, &mut out);
        (BoxKind::BlockContainer, out)
    }

    fn is_math(&self, n: NodeId) -> bool {
        self.doc.has_math && self.doc.element(n).is_some_and(|e| e.ns == rustium_dom::Namespace::MathMl)
    }

    fn flush_run(&mut self, style: &Rc<ComputedStyle>, run: &mut Vec<BoxId>, out: &mut Vec<BoxId>) {
        let run = std::mem::take(run);
        let items = matches!(style.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid | Display::Math | Display::InlineMath);
        if run.iter().all(|&k| self.is_blank(k) || self.is_neutral(k) || items && self.is_space(k)) {
            out.extend(run.into_iter().filter(|&k| self.is_neutral(k)));
        } else {
            let first = items || out.iter().all(|&k| self.is_neutral(k));
            let id = self.anonymous(BoxKind::InlineContainer, style, Display::Block, run);
            if !first && style.text.text_indent.by != Lp::ZERO {
                // These lines are not the first ones of the block.
                Rc::make_mut(&mut self.tree.get_mut(id).style).text_mut().text_indent.later = true;
            }
            out.push(id);
        }
    }

    /// Flex and grid items: runs of text are wrapped, blank runs are dropped.
    fn blockify_children(&mut self, style: &Rc<ComputedStyle>, kids: Vec<BoxId>) -> Vec<BoxId> {
        let mut out = Vec::new();
        let mut run = Vec::new();
        for k in kids {
            if matches!(self.tree.get(k).kind, BoxKind::Text(_) | BoxKind::LineBreak | BoxKind::Inline) {
                run.push(k);
            } else {
                self.flush_run(style, &mut run, &mut out);
                out.push(k);
            }
        }
        self.flush_run(style, &mut run, &mut out);
        out
    }

    /// Makes pieces of an inline box around the blocks in it, and boxes that
    /// move and fade the blocks along with those.
    fn split_inline(&mut self, style: Rc<ComputedStyle>, n: Option<NodeId>, kids: Vec<BoxId>, out: &mut Vec<BoxId>) {
        let mut around = ComputedStyle::inherit_from(&style);
        around.display = Display::Block;
        (around.position, around.inset, around.z_index) = (style.position, style.inset.clone(), style.z_index);
        around.opacity = style.opacity;
        let around = Rc::new(around);
        let mut parts: Vec<(bool, Vec<BoxId>)> = vec![(true, Vec::new())];
        for k in kids {
            let inline = self.is_inline_level(k) || self.is_neutral(k);
            match parts.last_mut().filter(|p| p.0 == inline) {
                Some(p) => p.1.push(k),
                None => parts.push((inline, vec![k])),
            }
        }
        if parts.last().is_some_and(|p| !p.0) {
            parts.push((true, Vec::new()));
        }
        let last = parts.len() - 1;
        let sides = style.text.course().inline_sides();
        // Only then does it matter where the element starts and ends.
        let moves = style.position != Position::Static || style.opacity != 1.0;
        for (i, (inline, kids)) in parts.into_iter().enumerate() {
            if !inline && !moves {
                out.extend(kids);
                continue;
            }
            let ends = [i == 0, i == last];
            if inline && kids.iter().all(|&k| self.is_blank(k)) {
                let has_edge = |k: usize| ends[k] && (style.border(sides[k]) != 0.0 || !is_nothing(&Size::Lp(style.padding[sides[k]].clone())) || !is_nothing(&style.margin[sides[k]]));
                if !(moves && ends != [false; 2] || has_edge(0) || has_edge(1)) {
                    continue;
                }
            }
            let mut b = if !inline {
                node(BoxKind::BlockContainer, around.clone(), None, kids)
            } else if ends == [true; 2] || style.repeats_edges() {
                node(BoxKind::Inline, style.clone(), n, kids)
            } else {
                // Its edges are only at its ends.
                let mut own = (*style).clone();
                for k in (0..2).filter(|&k| !ends[k]) {
                    let side = sides[k];
                    own.border_style[side] = BorderStyle::None;
                    (own.padding[side], own.margin[side]) = (Lp::ZERO, Size::Lp(Lp::ZERO));
                }
                node(BoxKind::Inline, Rc::new(own), n, kids)
            };
            b.split = n;
            out.push(self.tree.push(b));
        }
    }

    /// Wraps runs of children whose display fails `ok` in an anonymous box.
    fn wrap_runs(
        &mut self,
        style: &Rc<ComputedStyle>,
        kids: Vec<BoxId>,
        wrapper: Display,
        ok: impl Fn(Display) -> bool,
    ) -> Vec<BoxId> {
        let mut out = Vec::new();
        let mut run: Vec<BoxId> = Vec::new();
        for k in kids {
            if ok(self.tree.get(k).style.display) && !matches!(self.tree.get(k).kind, BoxKind::Text(_)) {
                self.flush_table_run(style, &mut run, wrapper, &mut out);
                out.push(k);
            } else {
                run.push(k);
            }
        }
        self.flush_table_run(style, &mut run, wrapper, &mut out);
        out
    }

    fn flush_table_run(&mut self, style: &Rc<ComputedStyle>, run: &mut Vec<BoxId>, wrapper: Display, out: &mut Vec<BoxId>) {
        let run = std::mem::take(run);
        if run.iter().all(|&k| self.is_space(k)) {
            return;
        }
        let id = if wrapper == Display::TableRow {
            let cells = self.wrap_runs(style, run, Display::TableCell, |d| d == Display::TableCell);
            self.anonymous(BoxKind::BlockContainer, style, wrapper, cells)
        } else {
            let run = self.wrap_orphan_table_parts(style, run);
            let (kind, kids) = self.block_container(style, run);
            self.anonymous(kind, style, wrapper, kids)
        };
        out.push(id);
    }

    /// Table children become captions and row groups, in header/body/footer order.
    fn table_children(&mut self, style: &Rc<ComputedStyle>, kids: Vec<BoxId>) -> Vec<BoxId> {
        let is_group =
            |d| matches!(d, Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup);
        let mut out = Vec::new();
        let mut rows: Vec<BoxId> = Vec::new();
        for k in kids {
            let d = self.tree.get(k).style.display;
            let is_text = matches!(self.tree.get(k).kind, BoxKind::Text(_));
            if !is_text && (is_group(d) || d == Display::TableCaption) || self.is_column(k) {
                self.flush_rows(style, &mut rows, &mut out);
                out.push(k);
            } else {
                rows.push(k);
            }
        }
        self.flush_rows(style, &mut rows, &mut out);
        // Only the first of each are the header and the footer.
        let first = |d: Display| out.iter().copied().find(|&k| self.tree.get(k).style.display == d);
        let (header, footer) = (first(Display::TableHeaderGroup), first(Display::TableFooterGroup));
        out.sort_by_key(|&k| match self.tree.get(k).style.display {
            Display::TableCaption | Display::TableColumn | Display::TableColumnGroup => 0,
            _ if Some(k) == header => 1,
            _ if Some(k) == footer => 3,
            _ => 2,
        });
        out
    }

    fn flush_rows(&mut self, style: &Rc<ComputedStyle>, rows: &mut Vec<BoxId>, out: &mut Vec<BoxId>) {
        let rows = std::mem::take(rows);
        if rows.iter().all(|&k| self.is_space(k)) {
            return;
        }
        let rows = self.wrap_runs(style, rows, Display::TableRow, |d| d == Display::TableRow);
        out.push(self.anonymous(BoxKind::BlockContainer, style, Display::TableRowGroup, rows));
    }

    /// Rows and cells outside a table get an anonymous table around them.
    fn wrap_orphan_table_parts(&mut self, style: &Rc<ComputedStyle>, kids: Vec<BoxId>) -> Vec<BoxId> {
        let is_part = |b: &BoxNode| {
            !matches!(b.kind, BoxKind::Text(_))
                && matches!(
                    b.style.display,
                    Display::TableCell
                        | Display::TableRow
                        | Display::TableRowGroup
                        | Display::TableHeaderGroup
                        | Display::TableFooterGroup
                        | Display::TableCaption
                )
        };
        if !kids.iter().any(|&k| is_part(self.tree.get(k))) {
            return kids;
        }
        // In a line the table is a part of that.
        let display = if style.display.is_inline_box() { Display::InlineTable } else { Display::Table };
        let mut out = Vec::new();
        let mut run = Vec::new();
        let wrap = |s: &mut Self, mut run: Vec<BoxId>, out: &mut Vec<BoxId>| {
            // Spaces after the last part are not in the table.
            let end = run.iter().rposition(|&k| !s.is_blank(k)).map_or(0, |i| i + 1);
            let after = run.split_off(end);
            if !run.is_empty() {
                let r = s.table_children(style, run);
                out.push(s.anonymous(BoxKind::Table, style, display, r));
            }
            out.extend(after);
        };
        for k in kids {
            if is_part(self.tree.get(k)) || (!run.is_empty() && self.is_blank(k)) {
                run.push(k);
                continue;
            }
            wrap(self, std::mem::take(&mut run), &mut out);
            out.push(k);
        }
        wrap(self, run, &mut out);
        out
    }

    /// Applies an element's counter properties. Counters live until the
    /// parent of the element that created them ends.
    fn count(&mut self, s: &ComputedStyle, depth: usize) {
        if s.counter_reset.is_empty() && s.counter_increment.is_empty() && s.counter_set.is_empty() {
            return;
        }
        for (name, v) in s.counter_reset.iter() {
            self.reset_counter(name.clone(), *v, depth);
        }
        for (name, v) in s.counter_increment.iter() {
            self.change_counter(name.clone(), *v, true, depth);
        }
    }
    /// What comes last, after items have counted themselves.
    fn set_counters(&mut self, s: &ComputedStyle, depth: usize) {
        for (name, v) in s.counter_set.iter() {
            self.change_counter(name.clone(), *v, false, depth);
        }
    }

    /// Drops the counters created by the children of an element.
    fn leave(&mut self, depth: usize) {
        for c in self.counters.values_mut() {
            while c.last().is_some_and(|c| c.depth > depth) {
                c.pop();
            }
        }
    }

    fn pseudo(&mut self, n: NodeId, which: PseudoElement, out: &mut Vec<BoxId>, depth: usize) {
        let Some(style) = self.styles.pseudo(n, which).cloned() else { return };
        self.count(&style, depth);
        let mut kids = Vec::new();
        let mut marker = None;
        if style.is_list_item() {
            if !style.counter_increment.iter().any(|c| &*c.0 == "list-item") {
                self.change_counter("list-item".into(), 1, true, depth);
            }
            self.set_counters(&style, depth);
            let mut own = ComputedStyle::inherit_from(&style);
            own.unicode_bidi = UnicodeBidi::Isolate;
            own.text_mut().text_transform = Default::default();
            own.text_mut().text_indent = Default::default();
            marker = self.marker(None, &Rc::new(own));
            if style.text.list_style_inside {
                marker = marker.and_then(|m| self.inside_marker(m, &mut kids));
            }
        } else {
            self.set_counters(&style, depth);
        }
        let mut text = String::new();
        for item in style.content.clone().iter().flat_map(|c| c.iter()) {
            if let ContentItem::Url(u) = item {
                self.text(&std::mem::take(&mut text), &style, None, &mut kids);
                let image = Replaced::Image { url: u.clone(), alt: "".into() };
                let s = Rc::new(ComputedStyle::inherit_from(&style));
                kids.push(self.tree.push(node(BoxKind::Replaced(image), s, None, Vec::new())));
            } else if let ContentItem::Image(i) = item {
                self.text(&std::mem::take(&mut text), &style, None, &mut kids);
                let mut s = ComputedStyle::inherit_from(&style);
                (s.width, s.height) = (Size::Lp(Lp::pct(1.0)), Size::Lp(Lp::pct(1.0)));
                paint_with(&mut s, i);
                let image = Replaced::Image { url: PAINTED.into(), alt: "".into() };
                kids.push(self.tree.push(node(BoxKind::Replaced(image), Rc::new(s), None, Vec::new())));
            } else {
                self.content_text(item, &style, &mut text);
            }
        }
        self.text(&text, &style, None, &mut kids);
        let before = out.len();
        self.finish(style, None, kids, marker, out);
        if out.len() > before {
            self.tree.get_mut(out[before]).of = Some((n, which));
        }
    }

    /// Appends the text of one item of a `content` property.
    fn content_text(&mut self, item: &ContentItem, s: &ComputedStyle, out: &mut String) {
        match item {
            ContentItem::Text(t) => out.push_str(t),
            ContentItem::Counter { name, join, style } => {
                let near = self.counters.get(name).and_then(|c| c.last()).filter(|_| join.is_none());
                self.low = self.low.min(near.map_or(0, |c| c.depth));
                let values: Vec<i32> = self.counters.get(name).map_or(vec![0], |c| c.iter().map(|c| c.value).collect());
                let text = |v: &i32| self.styles.counters.counter(style, *v);
                match join {
                    Some(j) => out.push_str(&values.iter().map(text).collect::<Vec<_>>().join(j)),
                    None => out.push_str(&values.last().map(text).unwrap_or_else(|| text(&0))),
                }
            }
            ContentItem::OpenQuote => {
                self.low = 0;
                out.push_str(&quote(s, self.quote_depth, false));
                self.quote_depth += 1;
            }
            ContentItem::CloseQuote => {
                self.low = 0;
                self.quote_depth = self.quote_depth.saturating_sub(1);
                out.push_str(&quote(s, self.quote_depth, true));
            }
            ContentItem::NoOpenQuote => (self.low, self.quote_depth) = (0, self.quote_depth + 1),
            ContentItem::NoCloseQuote => (self.low, self.quote_depth) = (0, self.quote_depth.saturating_sub(1)),
            ContentItem::Url(_) | ContentItem::Image(_) => {}
        }
    }

    /// Makes a marker the first thing in its list item. Shapes are left.
    fn inside_marker(&mut self, m: Rc<Marker>, kids: &mut Vec<BoxId>) -> Option<Rc<Marker>> {
        let first = kids.len();
        let rest = self.marker_boxes(m, kids);
        for &k in &kids[first..] {
            self.tree.get_mut(k).is_marker = true;
            for t in self.tree.get(k).children.clone() {
                self.tree.get_mut(t).is_marker = true;
            }
        }
        rest
    }
    fn marker_boxes(&mut self, m: Rc<Marker>, kids: &mut Vec<BoxId>) -> Option<Rc<Marker>> {
        let mut s = ComputedStyle::inherit_from(&m.style);
        s.display = Display::Inline;
        if let Some(i) = &m.gradient {
            paint_with(&mut s, i);
        }
        let painted = m.gradient.as_ref().map(|_| PAINTED.into());
        if let Some(u) = m.image.as_ref().or(painted.as_ref()) {
            if !m.style.has_content() {
                s.margin[1] = rustium_css::Size::Lp(rustium_css::Lp::px(7.0));
            }
            let image = Replaced::Image { url: u.clone(), alt: "".into() };
            kids.push(self.tree.push(node(BoxKind::Replaced(image), Rc::new(s), None, Vec::new())));
            return None;
        }
        let MarkerContent::Text(t) = &m.content else { return Some(m) };
        // Its spaces stay, but it wraps like the text after it.
        let wraps = !matches!(s.text.white_space, WhiteSpace::Pre | WhiteSpace::Nowrap);
        s.text_mut().white_space = if wraps { WhiteSpace::PreWrap } else { WhiteSpace::Pre };
        s.text_mut().text_transform = Default::default();
        s.unicode_bidi = if m.own { m.style.unicode_bidi } else { UnicodeBidi::Isolate };
        let s = Rc::new(s);
        let mut text = Vec::new();
        self.text(t, &s, None, &mut text);
        kids.push(self.tree.push(node(BoxKind::Inline, s, None, text)));
        None
    }

    fn marker(&mut self, n: Option<NodeId>, style: &Rc<ComputedStyle>) -> Option<Rc<Marker>> {
        let own = n.and_then(|n| self.styles.pseudo(n, PseudoElement::Marker));
        let changes = own.is_some();
        let style = own.unwrap_or(style).clone();
        if style.content.is_some() && !style.has_content() {
            return None;
        }
        let own_image = match style.content.as_deref() {
            Some([ContentItem::Url(u)]) => Some(u.clone()),
            _ => None,
        };
        let own_text = style.content.clone().map(|c| {
            let mut t = String::new();
            c.iter().for_each(|i| self.content_text(i, &style, &mut t));
            t
        });
        let gradient = match style.content.as_deref() {
            Some([ContentItem::Image(i)]) => Some(i.clone()),
            Some(_) => None,
            None => style.list_gradient(),
        };
        let image = own_image.or_else(|| style.list_image().filter(|_| own_text.is_none()));
        let shape = |s| MarkerContent::Shape(s);
        let content = match (own_text, &style.text.list_style_type) {
            (Some(t), _) => MarkerContent::Text(t.into()),
            (_, ListStyle::None) if image.is_none() && gradient.is_none() => return None,
            (_, ListStyle::Disc) => shape(Shape::Disc),
            (_, ListStyle::Circle) => shape(Shape::Circle),
            (_, ListStyle::Square) => shape(Shape::Square),
            (_, ListStyle::DisclosureOpen) => shape(Shape::Open),
            (_, ListStyle::DisclosureClosed) => shape(Shape::Closed),
            (_, ty) => {
                let last = self.counters.get("list-item").and_then(|c| c.last());
                self.low = self.low.min(last.map_or(0, |c| c.depth));
                let value = last.map_or(1, |c| c.value);
                MarkerContent::Text(self.styles.counters.marker(ty, value).into())
            }
        };
        let content = match content {
            MarkerContent::Text(t) if changes => MarkerContent::Text(crate::letters::transform(&t, "", &style.text).into()),
            c => c,
        };
        Some(Rc::new(Marker { content, image, gradient, style, own: changes }))
    }

    /// What a list and its items do to the `list-item` counter by
    /// themselves (HTML Standard §4.4.8).
    fn count_items(&mut self, n: NodeId, s: &ComputedStyle, depth: usize) {
        let html = |n: NodeId, names: &[&str]| names.iter().any(|t| self.doc.is_html(n, t));
        let int = |n, a| self.doc.attr(n, a).and_then(|v: &str| v.trim().parse::<i32>().ok());
        let backwards = |l: NodeId| self.doc.is_html(l, "ol") && self.doc.attr(l, "reversed").is_some();
        let has = |l: &[(Rc<str>, i32)]| l.iter().any(|c| &*c.0 == "list-item");
        if s.display == Display::Contents {
            return;
        }
        let lists = ["ol", "ul", "menu"];
        let boxed = |n: NodeId| self.styles.get(n).is_none_or(|s| s.display != Display::Contents);
        // Counting starts again inside of these.
        let apart = |n: NodeId| self.styles.get(n).is_some_and(|s| s.containment().style);
        let owner = |p: NodeId| std::iter::successors(Some(p), |&n| self.doc.flat_parent(n)).take_while(|&n| n == p || !apart(n)).find(|&n| html(n, &lists) && boxed(n)).filter(|_| !apart(p));
        let first = html(n, &lists).then(|| {
            let ordered = self.doc.is_html(n, "ol");
            let step = if backwards(n) { -1 } else { 1 };
            // So that the last item is one, or the first with a value fits.
            let items = || {
                let (mut before, mut next) = (0, Some(n));
                while let Some(c) = next {
                    let shown = self.styles.get(c).is_some_and(|s| s.display != Display::None);
                    let list = html(c, &lists) && c != n && boxed(c);
                    if shown && self.doc.is_html(c, "li") {
                        if let Some(v) = int(c, "value") {
                            return v.saturating_add(before);
                        }
                        before += 1;
                    }
                    // Items of lists inside belong to those.
                    next = self.doc.children(c).first().copied().filter(|_| shown && !list);
                    let mut at = c;
                    while next.is_none() && at != n {
                        next = self.doc.next_sibling(at);
                        at = self.doc.parent(at).unwrap_or(n);
                    }
                }
                before
            };
            let start = int(n, "start").filter(|_| ordered).unwrap_or_else(|| if step < 0 { items() } else { 1 });
            start.saturating_sub(step)
        });
        let item = s.is_list_item();
        let around = self.doc.flat_parent(n).filter(|_| item);
        let parent = around.and_then(owner);
        // Without a list the items of each element are counted by themselves.
        let lost = parent.is_none() && self.doc.is_html(n, "li") && around.is_some_and(|p| {
            self.doc.children(p).iter().take_while(|&&c| c != n).all(|&c| !self.doc.is_html(c, "li"))
        });
        let first = first.or(lost.then_some(0));
        let step = if parent.is_some_and(backwards) { -1 } else { 1 };
        let value = int(n, "value").filter(|_| self.doc.is_html(n, "li"));
        let name = || Rc::from("list-item");
        if let Some(v) = first.filter(|_| !has(&s.counter_reset)) {
            self.reset_counter(name(), v, depth);
        }
        if item && !has(&s.counter_increment) {
            self.change_counter(name(), step, true, depth);
        }
        if let Some(v) = value.filter(|_| !has(&s.counter_set)) {
            self.change_counter(name(), v, false, depth);
        }
    }

    fn reset_counter(&mut self, name: Rc<str>, v: i32, depth: usize) {
        self.low = self.low.min(depth);
        let c = self.counters.entry(name).or_default();
        // Replaces a counter created by an earlier sibling.
        while c.last().is_some_and(|c| c.depth >= depth) {
            c.pop();
        }
        c.push(Counter { depth, value: v });
    }
    fn change_counter(&mut self, name: Rc<str>, v: i32, add: bool, depth: usize) {
        let c = self.counters.entry(name).or_default();
        // The first change below an element that keeps them is a new one.
        if c.last().is_none_or(|c| c.depth < self.kept) {
            c.push(Counter { depth, value: 0 });
            self.low = 0;
        }
        if let Some(c) = c.last_mut() {
            self.low = self.low.min(c.depth);
            c.value = if add { c.value.saturating_add(v) } else { v };
        }
    }

    /// Generates the content of form controls and says how they are sized.
    /// `None` means that the element's DOM children should be rendered.
    fn form_control(
        &mut self,
        n: NodeId,
        e: &Element,
        style: &Rc<ComputedStyle>,
        out: &mut Vec<BoxId>,
    ) -> Option<Option<ControlSize>> {
        if e.ns != Namespace::Html {
            return None;
        }
        let by_content = style.raw("field-sizing").is_some_and(|v| v.iter().any(|t| t.is_ident("content")));
        let number = |a, default: f32| {
            e.attr(a).and_then(|v| v.trim().parse::<u32>().ok()).filter(|v| *v > 0).map_or(default, |v| v as f32)
        };
        match e.name.as_str() {
            "input" => {
                let ty = e.attr("type").unwrap_or("text").to_ascii_lowercase();
                let label = |default: &str| e.attr("value").unwrap_or(default).to_string();
                let button = match ty.as_str() {
                    "checkbox" | "radio" | "range" | "color" | "image" => return Some(None),
                    "submit" => Some(label("Submit")),
                    "reset" => Some(label("Reset")),
                    "button" => Some(label("")),
                    "file" => {
                        self.file_input(n, style, out);
                        return Some(None);
                    }
                    _ => None,
                };
                if let Some(label) = button {
                    self.text(&label, style, None, out);
                    return Some(Some(ControlSize::Button));
                }
                let mut value = self.doc.control_value(n);
                if ty == "password" {
                    value = "\u{2022}".repeat(value.chars().count());
                }
                let blank = match ty.as_str() {
                    "date" => "mm/dd/yyyy",
                    "time" => "--:-- --",
                    "month" => "--------- ----",
                    "week" => "Week --, ----",
                    "datetime-local" => "mm/dd/yyyy --:-- --",
                    _ => "",
                };
                if !blank.is_empty() {
                    self.text(if value.is_empty() { blank } else { &value }, style, None, out);
                    return Some(Some(ControlSize::Picker));
                }
                if value.is_empty() {
                    self.placeholder(n, e, out);
                } else {
                    self.text(&value, style, None, out);
                }
                if by_content {
                    // The arrows of a number, or the button that clears a search.
                    let extra = if ty == "search" { 18.0 } else if ty == "number" && style.appearance == rustium_css::style::Appearance::TextField && style.raw("appearance").is_none() { 15.0 } else { 0.0 };
                    // A hint has all the room.
                    let extra = if value.is_empty() && e.attr("placeholder").is_some_and(|p| !p.is_empty()) { 0.0 } else { extra };
                    return Some(Some(ControlSize::Text { extra }));
                }
                Some(Some(ControlSize::Field { cols: number("size", 20.0) }))
            }
            "textarea" => {
                let t = self.doc.control_value(n);
                if t.is_empty() {
                    self.placeholder(n, e, out);
                } else {
                    self.text(&t, style, None, out);
                }
                if by_content {
                    return Some(Some(ControlSize::Text { extra: 0.0 }));
                }
                Some(Some(ControlSize::Area { cols: number("cols", 20.0), rows: number("rows", 2.0) }))
            }
            // The style sheet says it all.
            "select" if e.look.get() & BASE_SELECT != 0 => None,
            "select" if self.doc.is_list_box(n) => {
                for &c in self.doc.children(n) {
                    self.element(c, out, 0);
                }
                Some(Some(ControlSize::List { rows: if by_content { 0.0 } else { number("size", 4.0) } }))
            }
            "select" => {
                let label = |o: NodeId| -> Rc<str> {
                    match self.doc.attr(o, "label") {
                        Some(l) => l.into(),
                        None => self.doc.text_content(o).split_ascii_whitespace().collect::<Vec<_>>().join(" ").into(),
                    }
                };
                let shown = self.doc.selected_option(n).map(label);
                let mut labels: Vec<Rc<str>> = self.doc.options(n).into_iter().map(label).collect();
                labels.sort();
                labels.dedup();
                if by_content {
                    labels = shown.iter().cloned().collect();
                }
                self.text(shown.as_deref().unwrap_or(""), style, None, out);
                Some(Some(ControlSize::Menu { labels }))
            }
            "progress" | "meter" => Some(None),
            _ => None,
        }
    }

    /// The text that a customizable select shows in its button, or for the
    /// `label` attributes of what is in its picker.
    fn picker_text(&mut self, n: NodeId, e: &Element, style: &Rc<ComputedStyle>, out: &mut Vec<BoxId>) {
        let label = match e.name.as_str() {
            "div" if self.doc.has_shadow && e.attr("part") == Some("-rustium-label") => {
                let host = self.doc.shadow(self.doc.root(n)).map(|s| s.host);
                let Some(o) = host.and_then(|s| self.doc.selected_option(s)) else { return };
                let own = self.doc.attr(o, "label").filter(|l| !l.is_empty()).map(str::to_string);
                own.unwrap_or_else(|| self.doc.option_text(o))
            }
            "option" | "optgroup" => {
                let legend = || self.doc.children(n).iter().any(|&c| self.doc.is_html(c, "legend"));
                match e.attr("label").filter(|l| !l.is_empty() && (e.name == "option" || !legend())) {
                    Some(l) => l.to_string(),
                    None => return,
                }
            }
            _ => return,
        };
        self.text(&label, style, None, out);
    }

    fn placeholder(&mut self, n: NodeId, e: &Element, out: &mut Vec<BoxId>) {
        if let (Some(t), Some(s)) = (e.attr("placeholder"), self.styles.pseudo(n, PseudoElement::Placeholder).cloned()) {
            self.text(t, &s, None, out);
        }
    }

    /// A file input: a button followed by the name of the chosen file.
    fn file_input(&mut self, n: NodeId, style: &Rc<ComputedStyle>, out: &mut Vec<BoxId>) {
        if let Some(b) = self.styles.pseudo(n, PseudoElement::FileButton).cloned() {
            let mut label = Vec::new();
            self.text("Choose File", &b, None, &mut label);
            self.finish(b, None, label, None, out);
        }
        let shown = self.doc.element(n).and_then(|e| e.state.value.as_deref()).and_then(|v| v.split_once('\n')).map_or("No file chosen", |v| v.1);
        self.text(shown, style, None, out);
    }
}

/// The image that `content` puts in the place of an element.
fn shown_instead(e: &Element, s: &ComputedStyle) -> Option<Replaced> {
    match s.content.as_deref()? {
        _ if s.display == Display::Contents => None,
        [ContentItem::Url(u)] if e.ns == Namespace::Html && e.name != "html" => Some(Replaced::Image { url: u.clone(), alt: "".into() }),
        [ContentItem::Image(_)] if e.ns == Namespace::Html && e.name != "html" => Some(Replaced::Image { url: PAINTED.into(), alt: "".into() }),
        _ => None,
    }
}

fn replaced(n: NodeId, e: &Element) -> Option<Replaced> {
    if e.ns == Namespace::Svg && e.name == "svg" {
        let numbers = |v: &str| -> Vec<f32> {
            v.split([' ', ',', '\t', '\n']).filter(|p| !p.is_empty()).filter_map(|p| p.parse().ok()).collect()
        };
        let view = e.attr("viewBox").map(numbers).filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0);
        // The attributes say how large it is by itself, whatever the styles make of it.
        let length = |name: &str| {
            let tokens = rustium_css::tokenizer::tokenize(e.attr(name)?.trim());
            let per = match &tokens[..] {
                [Token::Number(_)] => 1.0,
                [Token::Dimension(_, u)] => match &*u.to_ascii_lowercase() {
                    "px" => 1.0,
                    "in" => 96.0,
                    "cm" => 96.0 / 2.54,
                    "mm" => 96.0 / 25.4,
                    "q" => 96.0 / 101.6,
                    "pt" => 96.0 / 72.0,
                    "pc" => 16.0,
                    _ => return None,
                },
                _ => return None,
            };
            let (Token::Number(v) | Token::Dimension(v, _)) = &tokens[0] else { return None };
            Some(v * per).filter(|v| *v >= 0.0)
        };
        let size = (length("width"), length("height"));
        return Some(Replaced::Svg { view: view.map(|v| (v[2], v[3])), size });
    }
    if e.ns != Namespace::Html {
        return None;
    }
    match e.name.as_str() {
        "img" => Some(Replaced::Image {
            url: e.current_src.as_deref().unwrap_or("").into(),
            alt: e.attr("alt").unwrap_or("").into(),
        }),
        "object" | "embed" if e.current_src.is_some() => {
            Some(Replaced::Image { url: e.current_src.as_deref().unwrap_or("").into(), alt: "".into() })
        }
        "input" if e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image")) => Some(Replaced::Image {
            url: e.attr("src").unwrap_or("").into(),
            alt: e.attr("alt").unwrap_or("").into(),
        }),
        // Pictures for view transitions.
        "x-rustium-shot" => {
            let side = |name: &str| e.attr(name).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
            Some(Replaced::Canvas { key: e.attr("key").unwrap_or("").into(), size: (side("width"), side("height")) })
        }
        "canvas" => {
            let side = |name: &str, d: f32| {
                let v = e.attr(name).map(str::trim).unwrap_or("");
                let v = v.strip_prefix('+').unwrap_or(v);
                let digits = v.find(|c: char| !c.is_ascii_digit()).map_or(v, |i| &v[..i]);
                digits.parse::<u32>().map_or(d, |v| v as f32)
            };
            Some(Replaced::Canvas { key: format!("canvas:{}", n.0).into(), size: (side("width", 300.0), side("height", 150.0)) })
        }
        "iframe" | "frame" => Some(Replaced::Frame { key: format!("canvas:{}", n.0).into() }),
        "object" | "embed" if e.state.framed => Some(Replaced::Frame { key: format!("canvas:{}", n.0).into() }),
        "video" => Some(Replaced::Video { key: format!("video:{}", n.0).into(), poster: e.attr("poster").unwrap_or("").into() }),
        "audio" if e.attr("controls").is_some() => Some(Replaced::Video { key: format!("video:{}", n.0).into(), poster: "".into() }),
        _ => None,
    }
}

/// What a button that asks for a permission says, in the language of the page
/// if it is one of a few.
fn ask_text(e: &Element, s: &ComputedStyle) -> &'static str {
    let precise = e.attr("accuracymode").is_some_and(|m| m.eq_ignore_ascii_case("precise"));
    let which = match e.name.as_str() {
        "camera" => 0,
        "microphone" => 1,
        "usermedia" => 2,
        "geolocation" => 3 + precise as usize,
        _ => 5,
    };
    let all = match &s.text.language {
        b"de" => ["Kamera verwenden", "Mikrofon verwenden", "Mikrofon und Kamera verwenden", "Standort verwenden", "Genauen Standort verwenden", "Installieren"],
        b"es" => ["Usar c\u{e1}mara", "Usar micr\u{f3}fono", "Usar micr\u{f3}fono y c\u{e1}mara", "Usar ubicaci\u{f3}n", "Usar ubicaci\u{f3}n precisa", "Instalar"],
        b"fr" => ["Utiliser l'appareil photo", "Utiliser le micro", "Utiliser le micro et l'appareil photo", "Utiliser la position", "Utiliser la position exacte", "Installer"],
        b"hu" => ["Kamera haszn\u{e1}lata", "Mikrofon haszn\u{e1}lata", "Mikrofon \u{e9}s kamera haszn\u{e1}lata", "Hely haszn\u{e1}lata", "Pontos hely haszn\u{e1}lata", "Telep\u{ed}t\u{e9}s"],
        b"it" => ["Usa fotocamera", "Usa microfono", "Usa microfono e fotocamera", "Usa posizione", "Usa posizione esatta", "Installa"],
        b"nl" => ["Camera gebruiken", "Microfoon gebruiken", "Microfoon en camera gebruiken", "Locatie gebruiken", "Exacte locatie gebruiken", "Installeren"],
        b"pt" => ["Usar c\u{e2}mera", "Usar microfone", "Usar microfone e c\u{e2}mera", "Usar localiza\u{e7}\u{e3}o", "Usar localiza\u{e7}\u{e3}o exata", "Instalar"],
        _ => ["Use camera", "Use microphone", "Use microphone and camera", "Use location", "Use precise location", "Install"],
    };
    all[which]
}

/// Where the first letter of a text is, with the punctuation around it, and
/// whether there is a letter.
fn letter_in(t: &str, dutch: bool) -> Option<(std::ops::Range<usize>, bool)> {
    use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};
    let is_mark = |s: &str| s.chars().next().is_some_and(|c| c.general_category_group() == GeneralCategoryGroup::Punctuation);
    use unicode_properties::GeneralCategory::{DashPunctuation, OpenPunctuation};
    let opens = |s: &str| s.chars().next().is_some_and(|c| matches!(c.general_category(), DashPunctuation | OpenPunctuation));
    let blank = |s: &str| s.chars().all(|c| c.is_whitespace());
    let from = t.len() - t.trim_start_matches(is_collapsible).len();
    let mut letters = unicode_segmentation::UnicodeSegmentation::grapheme_indices(&t[from..], true).peekable();
    let mut end = 0;
    let mut seen = false;
    while let Some(&(i, g)) = letters.peek() {
        if blank(g) {
            // Only some kinds of space can come between the two.
            if g.chars().any(|c| is_collapsible(c) || c == '\u{3000}' || (seen && c == '\u{a0}')) {
                break;
            }
        } else if is_mark(g) && !(seen && opens(g)) {
            end = i + g.len();
        } else if seen {
            break;
        } else {
            seen = true;
            end = i + g.len();
            if dutch && matches!(t[from + i..].get(..2), Some("IJ" | "ij")) {
                letters.next();
                end += 1;
            }
        }
        letters.next();
    }

    (end > 0).then_some((from..from + end, seen || from + end < t.len()))
}

/// A quotation mark for the given nesting depth.
fn quote(s: &ComputedStyle, depth: usize, close: bool) -> Rc<str> {
    match &s.text.quotes {
        Some(q) => match q.get(depth.min(q.len().saturating_sub(1))) {
            Some((a, b)) => if close { b.clone() } else { a.clone() },
            None => "".into(),
        },
        None => rustium_css::style::QUOTATIONS[s.text.quotation as usize][depth.min(1) * 2 + close as usize].into(),
    }
}

pub fn is_collapsible(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

pub fn preserves_space(s: &ComputedStyle) -> bool {
    s.text.white_space.keeps_spaces()
}

/// Whether an element is an item that has the number after the one before.
fn usual_item(doc: &Document, n: NodeId) -> bool {
    doc.is_html(n, "li") && doc.attr(n, "value").is_none() && doc.parent(n).is_some_and(|p| doc.attr(list_owner(doc, p).unwrap_or(p), "reversed").is_none())
}

/// The list around an item, whose parent is `n`.
fn list_owner(doc: &Document, n: NodeId) -> Option<NodeId> {
    std::iter::successors(Some(n), |&n| doc.parent(n)).find(|&n| ["ol", "ul", "menu"].iter().any(|t| doc.is_html(n, t)))
}
