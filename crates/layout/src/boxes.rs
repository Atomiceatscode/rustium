//! Box tree construction: turns styled elements into boxes, adding the
//! anonymous boxes CSS requires (CSS 2 §9.2, §17.2.1; Flexbox §4).

use rustium_css::style::*;
use rustium_css::{ComputedStyle, PseudoElement, StyleTree};
use rustium_dom::{Document, Element, Namespace, NodeData, NodeId};
use crate::table::Collapsed;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
    Flex,
    Grid,
    Table,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Replaced {
    Image { url: Rc<str>, alt: Rc<str> },
    /// An `<svg>` element and the size of its `viewBox`. The children of the
    /// box are what its `foreignObject` elements contain.
    Svg { view: Option<(f32, f32)> },
    /// The name of the pixels, and their size.
    Canvas { key: Rc<str>, size: (f32, f32) },
    /// The name of the picture, once there is one, and what to show before.
    Video { key: Rc<str>, poster: Rc<str> },
    /// Content this engine cannot render: plug-ins.
    Placeholder,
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
    pub style: Rc<ComputedStyle>,
}

/// Form controls whose automatic size does not come from their content.
#[derive(Clone, Debug, PartialEq)]
pub enum ControlSize {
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
    pub children: Vec<BoxId>,
    /// List marker, drawn outside the box unless `inside`.
    pub marker: Option<Rc<Marker>>,
    pub control: Option<Rc<ControlSize>>,
    /// An automatic width fits the content even where blocks would stretch.
    pub fits_content: bool,
    /// The `<legend>` that interrupts a fieldset's border.
    pub legend: Option<BoxId>,
    /// Table cell spans, from the DOM.
    pub colspan: u32,
    pub rowspan: u32,
    /// Vertically centres content (buttons and single-line inputs).
    pub center_content: bool,
    /// The borders of a table with `border-collapse: collapse`.
    pub(crate) collapsed: Option<Rc<Collapsed>>,
    pub(crate) intrinsic: Cell<Option<(f32, f32)>>,
}

#[derive(Default)]
pub struct BoxTree {
    nodes: Vec<BoxNode>,
}

/// Elements nested deeper than this are not rendered, which bounds recursion.
const MAX_DEPTH: usize = 512;

impl BoxTree {
    pub fn get(&self, id: BoxId) -> &BoxNode {
        &self.nodes[id.0 as usize]
    }
    pub(crate) fn get_mut(&mut self, id: BoxId) -> &mut BoxNode {
        &mut self.nodes[id.0 as usize]
    }
    fn push(&mut self, n: BoxNode) -> BoxId {
        self.nodes.push(n);
        BoxId(self.nodes.len() as u32 - 1)
    }

    pub fn build(doc: &Document, styles: &StyleTree) -> Option<(BoxTree, BoxId)> {
        let root = doc.document_element()?;
        let mut b =
            Builder { doc, styles, tree: BoxTree::default(), counters: HashMap::new(), quote_depth: 0 };
        let mut out = Vec::new();
        b.element(root, &mut out, 0);
        let root = *out.first()?;
        Some((b.tree, root))
    }
}

struct Builder<'a> {
    doc: &'a Document,
    styles: &'a StyleTree,
    tree: BoxTree,
    counters: HashMap<Rc<str>, Vec<Counter>>,
    quote_depth: usize,
}

/// One nested instance of a counter (CSS Lists 3 §4).
struct Counter {
    /// Depth of the element that created it.
    depth: usize,
    value: i32,
}

fn node(kind: BoxKind, style: Rc<ComputedStyle>, node: Option<NodeId>, children: Vec<BoxId>) -> BoxNode {
    BoxNode {
        kind,
        style,
        node,
        children,
        marker: None,
        control: None,
        fits_content: false,
        legend: None,
        colspan: 1,
        collapsed: None,
        rowspan: 1,
        center_content: false,
        intrinsic: Cell::new(None),
    }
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

    fn anonymous(&mut self, kind: BoxKind, parent: &Rc<ComputedStyle>, display: Display, kids: Vec<BoxId>) -> BoxId {
        let mut s = ComputedStyle::inherit_from(parent);
        s.display = display;
        self.tree.push(node(kind, Rc::new(s), None, kids))
    }

    fn text(&mut self, text: &str, style: &Rc<ComputedStyle>, n: Option<NodeId>, out: &mut Vec<BoxId>) {
        if text.is_empty() {
            return;
        }
        // Text boxes take inherited properties from their parent element.
        let s = ComputedStyle::inherit_from(style);
        out.push(self.tree.push(node(BoxKind::Text(text.into()), Rc::new(s), n, Vec::new())));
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

    fn element(&mut self, n: NodeId, out: &mut Vec<BoxId>, depth: usize) {
        let Some(e) = self.doc.element(n) else { return };
        let Some(style) = self.styles.get(n).cloned() else { return };
        if style.display == Display::None || depth > MAX_DEPTH {
            return;
        }
        self.count(&style, depth);
        if e.is_html("br") {
            out.push(self.tree.push(node(BoxKind::LineBreak, style, Some(n), Vec::new())));
            return;
        }
        if e.is_html("wbr") {
            self.text("\u{200b}", &style, Some(n), out);
            return;
        }
        if let Some(r) = replaced(n, e) {
            if matches!(r, Replaced::Svg { .. }) {
                let mut kids = Vec::new();
                self.foreign_objects(n, &mut kids, depth + 1);
                out.push(self.tree.push(node(BoxKind::Replaced(r), style, Some(n), kids)));
                self.leave(depth);
                return;
            }
            out.push(self.tree.push(node(BoxKind::Replaced(r), style, Some(n), Vec::new())));
            return;
        }
        let mut kids = Vec::new();
        let mut legend = None;
        let control = self.form_control(n, e, &style, &mut kids);
        let fits_content = e.ns == Namespace::Html
            && matches!(&*e.name, "button" | "input" | "select" | "textarea" | "meter" | "progress");
        let mut style = style;
        if fits_content && style.display == Display::Inline {
            Rc::make_mut(&mut style).display = Display::InlineBlock;
        }
        if control.is_none() {
            self.pseudo(n, PseudoElement::Before, &mut kids, depth + 1);
            // A closed <details> shows only its first summary.
            let closed = e.is_html("details") && e.attr("open").is_none();
            let summary = self.doc.children(n).iter().copied().find(|&c| self.doc.is_html(c, "summary"));
            for &c in self.doc.flat_children(n).iter() {
                if closed && Some(c) != summary {
                    continue;
                }
                match &self.doc.node(c).data {
                    NodeData::Text(t) => self.text(t, &style, Some(c), &mut kids),
                    NodeData::Element(_) => self.element(c, &mut kids, depth + 1),
                    _ => {}
                }
            }
            self.pseudo(n, PseudoElement::After, &mut kids, depth + 1);
        }
        if e.is_html("fieldset") {
            let is_legend = |&k: &BoxId| {
                let b = self.tree.get(k);
                b.node.is_some_and(|m| self.doc.is_html(m, "legend"))
                    && !matches!(b.kind, BoxKind::Text(_))
                    && !b.style.is_floating()
                    && !b.style.is_out_of_flow()
            };
            legend = kids.iter().position(is_legend).map(|i| kids.remove(i));
        }
        let marker = (style.display == Display::ListItem).then(|| self.marker(n, &style)).flatten();
        self.leave(depth);
        let is_box = !matches!(style.display, Display::Inline | Display::Contents);
        self.finish(style, Some(n), kids, marker, out);
        if is_box {
            let b = &mut self.tree.nodes[out.last().expect("every box was just added").0 as usize];
            b.control = control.flatten().map(Rc::new);
            b.fits_content = fits_content;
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
        match style.display {
            Display::None => return,
            Display::TableColumn | Display::TableColumnGroup => {
                kids.retain(|&k| self.is_column(k));
                let mut b = node(BoxKind::BlockContainer, style, n, kids);
                let span = n.and_then(|n| self.doc.attr(n, "span")).and_then(|v| v.trim().parse::<u32>().ok());
                b.colspan = span.unwrap_or(1).clamp(1, 1000);
                return out.push(self.tree.push(b));
            }
            Display::Contents => return out.extend(kids),
            Display::Inline => {
                kids.retain(|&k| !self.is_column(k));
                // Block-level children split the inline: each piece becomes its
                // own inline box around the blocks (CSS 2 §9.2.1.1).
                if kids.iter().all(|&k| self.is_inline_level(k) || self.is_neutral(k)) {
                    out.push(self.tree.push(node(BoxKind::Inline, style, n, kids)));
                    return;
                }
                let mut run = Vec::new();
                for k in kids {
                    if self.is_inline_level(k) || self.is_neutral(k) {
                        run.push(k);
                        continue;
                    }
                    if !run.iter().all(|&r| self.is_blank(r)) {
                        let r = std::mem::take(&mut run);
                        out.push(self.tree.push(node(BoxKind::Inline, style.clone(), n, r)));
                    }
                    run.clear();
                    out.push(k);
                }
                if !run.iter().all(|&r| self.is_blank(r)) {
                    out.push(self.tree.push(node(BoxKind::Inline, style, n, run)));
                }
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
            b.colspan = span("colspan").unwrap_or(1).clamp(1, 1000);
            b.rowspan = span("rowspan").unwrap_or(1).clamp(1, 65534);
            b.center_content = self.doc.is_html(n, "button")
                || self.doc.is_html(n, "input")
                || (self.doc.is_html(n, "select") && !self.doc.is_list_box(n));
        }
        b.marker = marker;
        let collapse = b.kind == BoxKind::Table && b.style.text.border_collapse;
        let id = self.tree.push(b);
        if collapse {
            self.tree.collapse_borders(id);
        }
        out.push(id);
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

    fn flush_run(&mut self, style: &Rc<ComputedStyle>, run: &mut Vec<BoxId>, out: &mut Vec<BoxId>) {
        let run = std::mem::take(run);
        if run.iter().all(|&k| self.is_blank(k) || self.is_neutral(k)) {
            out.extend(run.into_iter().filter(|&k| self.is_neutral(k)));
        } else {
            out.push(self.anonymous(BoxKind::InlineContainer, style, Display::Block, run));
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
        if run.iter().all(|&k| self.is_blank(k)) {
            return;
        }
        let id = if wrapper == Display::TableRow {
            let cells = self.wrap_runs(style, run, Display::TableCell, |d| d == Display::TableCell);
            self.anonymous(BoxKind::BlockContainer, style, wrapper, cells)
        } else {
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
        out.sort_by_key(|&k| match self.tree.get(k).style.display {
            Display::TableCaption | Display::TableColumn | Display::TableColumnGroup => 0,
            Display::TableHeaderGroup => 1,
            Display::TableFooterGroup => 3,
            _ => 2,
        });
        out
    }

    fn flush_rows(&mut self, style: &Rc<ComputedStyle>, rows: &mut Vec<BoxId>, out: &mut Vec<BoxId>) {
        let rows = std::mem::take(rows);
        if rows.iter().all(|&k| self.is_blank(k)) {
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
        let mut out = Vec::new();
        let mut run = Vec::new();
        for k in kids {
            if is_part(self.tree.get(k)) || (!run.is_empty() && self.is_blank(k)) {
                run.push(k);
                continue;
            }
            if !run.is_empty() {
                let r = std::mem::take(&mut run);
                let r = self.table_children(style, r);
                out.push(self.anonymous(BoxKind::Table, style, Display::Table, r));
            }
            out.push(k);
        }
        if !run.is_empty() {
            let r = self.table_children(style, run);
            out.push(self.anonymous(BoxKind::Table, style, Display::Table, r));
        }
        out
    }

    /// Applies an element's counter properties. Counters live until the
    /// parent of the element that created them ends.
    fn count(&mut self, s: &ComputedStyle, depth: usize) {
        if s.counter_reset.is_empty() && s.counter_increment.is_empty() && s.counter_set.is_empty() {
            return;
        }
        for (name, v) in s.counter_reset.iter() {
            let c = self.counters.entry(name.clone()).or_default();
            // Replaces a counter created by an earlier sibling.
            while c.last().is_some_and(|c| c.depth >= depth) {
                c.pop();
            }
            c.push(Counter { depth, value: *v });
        }
        for (list, add) in [(&s.counter_increment, true), (&s.counter_set, false)] {
            for (name, v) in list.iter() {
                let c = self.counters.entry(name.clone()).or_default();
                if c.is_empty() {
                    c.push(Counter { depth, value: 0 });
                }
                if let Some(c) = c.last_mut() {
                    c.value = if add { c.value.saturating_add(*v) } else { *v };
                }
            }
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
        let mut text = String::new();
        for item in style.content.clone().iter().flat_map(|c| c.iter()) {
            if let ContentItem::Url(u) = item {
                self.text(&std::mem::take(&mut text), &style, None, &mut kids);
                let image = Replaced::Image { url: u.clone(), alt: "".into() };
                let s = Rc::new(ComputedStyle::inherit_from(&style));
                kids.push(self.tree.push(node(BoxKind::Replaced(image), s, None, Vec::new())));
            } else {
                self.content_text(item, Some(n), &style, &mut text);
            }
        }
        self.text(&text, &style, None, &mut kids);
        self.finish(style, None, kids, None, out);
    }

    /// Appends the text of one item of a `content` property.
    fn content_text(&mut self, item: &ContentItem, n: Option<NodeId>, s: &ComputedStyle, out: &mut String) {
        match item {
            ContentItem::Text(t) => out.push_str(t),
            ContentItem::Attr(a) => out.push_str(n.and_then(|n| self.doc.attr(n, a)).unwrap_or("")),
            ContentItem::Counter { name, join, style } => {
                let values: Vec<i32> = self.counters.get(name).map_or(vec![0], |c| c.iter().map(|c| c.value).collect());
                let text = |v: &i32| match style {
                    ListStyle::None => String::new(),
                    ListStyle::Disc => "\u{2022}".into(),
                    ListStyle::Circle => "\u{25e6}".into(),
                    ListStyle::Square => "\u{25aa}".into(),
                    ty => counter_text(*v, *ty),
                };
                match join {
                    Some(j) => out.push_str(&values.iter().map(text).collect::<Vec<_>>().join(j)),
                    None => out.push_str(&values.last().map(text).unwrap_or_else(|| text(&0))),
                }
            }
            ContentItem::OpenQuote => {
                out.push_str(&quote(s, self.quote_depth, false));
                self.quote_depth += 1;
            }
            ContentItem::CloseQuote => {
                self.quote_depth = self.quote_depth.saturating_sub(1);
                out.push_str(&quote(s, self.quote_depth, true));
            }
            ContentItem::NoOpenQuote => self.quote_depth += 1,
            ContentItem::NoCloseQuote => self.quote_depth = self.quote_depth.saturating_sub(1),
            ContentItem::Url(_) => {}
        }
    }

    fn marker(&mut self, n: NodeId, style: &Rc<ComputedStyle>) -> Option<Rc<Marker>> {
        let style = self.styles.pseudo(n, PseudoElement::Marker).unwrap_or(style).clone();
        let own_text = style.content.clone().map(|c| {
            let mut t = String::new();
            c.iter().for_each(|i| self.content_text(i, Some(n), &style, &mut t));
            t
        });
        let shape = |s| MarkerContent::Shape(s);
        let content = match (own_text, style.text.list_style_type) {
            (Some(t), _) => MarkerContent::Text(t.into()),
            (_, ListStyle::None) => return None,
            (_, ListStyle::Disc) => shape(Shape::Disc),
            (_, ListStyle::Circle) => shape(Shape::Circle),
            (_, ListStyle::Square) => shape(Shape::Square),
            (_, ListStyle::DisclosureOpen) => shape(Shape::Open),
            (_, ListStyle::DisclosureClosed) => shape(Shape::Closed),
            (_, ty) => MarkerContent::Text(format!("{}. ", counter_text(self.ordinal(n), ty)).into()),
        };
        Some(Rc::new(Marker { content, style }))
    }

    /// The ordinal value of a list item (HTML Standard §4.4.8).
    fn ordinal(&self, n: NodeId) -> i32 {
        let Some(parent) = self.doc.parent(n) else { return 1 };
        let items: Vec<NodeId> =
            self.doc.children(parent).iter().copied().filter(|&c| self.doc.is_html(c, "li")).collect();
        let reversed = self.doc.attr(parent, "reversed").is_some();
        let int = |n, a| self.doc.attr(n, a).and_then(|v: &str| v.trim().parse::<i32>().ok());
        let step = if reversed { -1 } else { 1 };
        let mut v = int(parent, "start").unwrap_or(if reversed { items.len() as i32 } else { 1 });
        for &i in &items {
            v = int(i, "value").unwrap_or(v);
            if i == n {
                return v;
            }
            v = v.saturating_add(step);
        }
        1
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
                        self.file_input(style, out);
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
                Some(Some(ControlSize::Field { cols: number("size", 20.0) }))
            }
            "textarea" => {
                let t = self.doc.control_value(n);
                if t.is_empty() {
                    self.placeholder(n, e, out);
                } else {
                    self.text(&t, style, None, out);
                }
                Some(Some(ControlSize::Area { cols: number("cols", 20.0), rows: number("rows", 2.0) }))
            }
            "select" if self.doc.is_list_box(n) => {
                for &c in self.doc.children(n) {
                    self.element(c, out, 0);
                }
                Some(Some(ControlSize::List { rows: number("size", 4.0) }))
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
                self.text(shown.as_deref().unwrap_or(""), style, None, out);
                Some(Some(ControlSize::Menu { labels }))
            }
            "progress" | "meter" => Some(None),
            _ => None,
        }
    }

    fn placeholder(&mut self, n: NodeId, e: &Element, out: &mut Vec<BoxId>) {
        if let (Some(t), Some(s)) = (e.attr("placeholder"), self.styles.pseudo(n, PseudoElement::Placeholder).cloned()) {
            self.text(t, &s, None, out);
        }
    }

    /// A file input: a button followed by the name of the chosen file.
    fn file_input(&mut self, style: &Rc<ComputedStyle>, out: &mut Vec<BoxId>) {
        let mut b = ComputedStyle::inherit_from(style);
        b.display = Display::InlineBlock;
        b.padding = [1.0, 6.0, 1.0, 6.0].map(rustium_css::Lp::px);
        b.border_width = [2.0; 4];
        b.border_style = [BorderStyle::Outset; 4];
        b.margin[RIGHT] = rustium_css::Size::Lp(rustium_css::Lp::px(4.0));
        b.appearance = Appearance::Button;
        let b = Rc::new(b);
        let mut label = Vec::new();
        self.text("Choose File", &b, None, &mut label);
        self.finish(b, None, label, None, out);
        self.text("No file chosen", style, None, out);
    }
}

fn replaced(n: NodeId, e: &Element) -> Option<Replaced> {
    if e.ns == Namespace::Svg && e.name == "svg" {
        let numbers = |v: &str| -> Vec<f32> {
            v.split([' ', ',', '\t', '\n']).filter(|p| !p.is_empty()).filter_map(|p| p.parse().ok()).collect()
        };
        let view = e.attr("viewBox").map(numbers).filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0);
        return Some(Replaced::Svg { view: view.map(|v| (v[2], v[3])) });
    }
    if e.ns != Namespace::Html {
        return None;
    }
    match e.name.as_str() {
        "img" => Some(Replaced::Image {
            url: e.current_src.as_deref().or(e.attr("src")).unwrap_or("").into(),
            alt: e.attr("alt").unwrap_or("").into(),
        }),
        "object" | "embed" if e.current_src.is_some() => {
            Some(Replaced::Image { url: e.current_src.as_deref().unwrap_or("").into(), alt: "".into() })
        }
        "input" if e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image")) => Some(Replaced::Image {
            url: e.attr("src").unwrap_or("").into(),
            alt: e.attr("alt").unwrap_or("").into(),
        }),
        "canvas" => {
            let side = |name: &str, d: f32| {
                let v = e.attr(name).map(str::trim).unwrap_or("");
                let digits = v.find(|c: char| !c.is_ascii_digit()).map_or(v, |i| &v[..i]);
                digits.parse::<u32>().map_or(d, |v| v as f32)
            };
            Some(Replaced::Canvas { key: format!("canvas:{}", n.0).into(), size: (side("width", 300.0), side("height", 150.0)) })
        }
        "iframe" => Some(Replaced::Canvas { key: format!("canvas:{}", n.0).into(), size: (300.0, 150.0) }),
        "video" => Some(Replaced::Video { key: format!("video:{}", n.0).into(), poster: e.attr("poster").unwrap_or("").into() }),
        "audio" if e.attr("controls").is_some() => Some(Replaced::Video { key: format!("video:{}", n.0).into(), poster: "".into() }),
        "embed" => Some(Replaced::Placeholder),
        _ => None,
    }
}

/// A quotation mark for the given nesting depth.
fn quote(s: &ComputedStyle, depth: usize, close: bool) -> Rc<str> {
    match &s.text.quotes {
        Some(q) => match q.get(depth.min(q.len().saturating_sub(1))) {
            Some((a, b)) => if close { b.clone() } else { a.clone() },
            None => "".into(),
        },
        None => [["\u{201c}", "\u{201d}"], ["\u{2018}", "\u{2019}"]][depth.min(1)][close as usize].into(),
    }
}

/// Formats a list counter (CSS Counter Styles Level 3, predefined styles).
pub fn counter_text(v: i32, ty: ListStyle) -> String {
    let alpha = |v: i32, first: u8| {
        let mut v = v;
        let mut s = Vec::new();
        while v > 0 {
            v -= 1;
            s.push((first + (v % 26) as u8) as char);
            v /= 26;
        }
        s.iter().rev().collect::<String>()
    };
    let roman = |mut v: i32| {
        const T: [(i32, &str); 13] = [
            (1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"),
            (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i"),
        ];
        let mut s = String::new();
        for (n, r) in T {
            while v >= n {
                s.push_str(r);
                v -= n;
            }
        }
        s
    };
    match ty {
        ListStyle::LowerAlpha if v > 0 => alpha(v, b'a'),
        ListStyle::UpperAlpha if v > 0 => alpha(v, b'A'),
        ListStyle::LowerRoman if (1..4000).contains(&v) => roman(v),
        ListStyle::UpperRoman if (1..4000).contains(&v) => roman(v).to_ascii_uppercase(),
        ListStyle::DecimalLeadingZero => format!("{v:02}"),
        _ => v.to_string(),
    }
}

pub fn is_collapsible(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

pub fn preserves_space(s: &ComputedStyle) -> bool {
    matches!(s.text.white_space, WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters() {
        assert_eq!(counter_text(28, ListStyle::LowerAlpha), "ab");
        assert_eq!(counter_text(26, ListStyle::UpperAlpha), "Z");
        assert_eq!(counter_text(1994, ListStyle::UpperRoman), "MCMXCIV");
        assert_eq!(counter_text(0, ListStyle::LowerRoman), "0");
        assert_eq!(counter_text(3, ListStyle::DecimalLeadingZero), "03");
    }
}
