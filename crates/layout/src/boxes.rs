//! Box tree construction: turns styled elements into boxes, adding the
//! anonymous boxes CSS requires (CSS 2 §9.2, §17.2.1; Flexbox §4).

use rustium_css::style::*;
use rustium_css::{ComputedStyle, PseudoElement, StyleTree};
use rustium_dom::{Document, Element, Namespace, NodeData, NodeId};
use std::cell::Cell;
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
    /// An `<svg>` element and the aspect ratio from its `viewBox`.
    Svg { ratio: Option<f32> },
    /// Content this engine cannot render: video, canvas, frames, plug-ins.
    Placeholder,
}

#[derive(Clone, Debug)]
pub struct BoxNode {
    pub kind: BoxKind,
    pub style: Rc<ComputedStyle>,
    pub node: Option<NodeId>,
    pub children: Vec<BoxId>,
    /// List marker text, drawn outside the box unless `inside`.
    pub marker: Option<Rc<str>>,
    /// Table cell spans, from the DOM.
    pub colspan: u32,
    pub rowspan: u32,
    /// Vertically centres content (buttons and single-line inputs).
    pub center_content: bool,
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
    fn push(&mut self, n: BoxNode) -> BoxId {
        self.nodes.push(n);
        BoxId(self.nodes.len() as u32 - 1)
    }

    pub fn build(doc: &Document, styles: &StyleTree) -> Option<(BoxTree, BoxId)> {
        let root = doc.document_element()?;
        let mut b = Builder { doc, styles, tree: BoxTree::default() };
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
}

fn node(kind: BoxKind, style: Rc<ComputedStyle>, node: Option<NodeId>, children: Vec<BoxId>) -> BoxNode {
    BoxNode {
        kind,
        style,
        node,
        children,
        marker: None,
        colspan: 1,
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

    fn element(&mut self, n: NodeId, out: &mut Vec<BoxId>, depth: usize) {
        let Some(e) = self.doc.element(n) else { return };
        let Some(style) = self.styles.get(n).cloned() else { return };
        if style.display == Display::None || depth > MAX_DEPTH {
            return;
        }
        if e.is_html("br") {
            out.push(self.tree.push(node(BoxKind::LineBreak, style, Some(n), Vec::new())));
            return;
        }
        if e.is_html("wbr") {
            self.text("\u{200b}", &style, Some(n), out);
            return;
        }
        if let Some(r) = replaced(e) {
            out.push(self.tree.push(node(BoxKind::Replaced(r), style, Some(n), Vec::new())));
            return;
        }
        let mut kids = Vec::new();
        if !self.form_control(n, e, &style, &mut kids) {
            self.pseudo(n, e, PseudoElement::Before, &mut kids);
            for &c in self.doc.children(n) {
                match &self.doc.node(c).data {
                    NodeData::Text(t) => self.text(t, &style, Some(c), &mut kids),
                    NodeData::Element(_) => self.element(c, &mut kids, depth + 1),
                    _ => {}
                }
            }
            self.pseudo(n, e, PseudoElement::After, &mut kids);
        }
        let marker = (style.display == Display::ListItem).then(|| self.marker(n, &style)).flatten();
        self.finish(style, Some(n), kids, marker, out);
    }

    /// Creates the box for an element or pseudo-element from its children.
    fn finish(
        &mut self,
        style: Rc<ComputedStyle>,
        n: Option<NodeId>,
        mut kids: Vec<BoxId>,
        marker: Option<Rc<str>>,
        out: &mut Vec<BoxId>,
    ) {
        match style.display {
            Display::None | Display::TableColumn | Display::TableColumnGroup => return,
            Display::Contents => return out.extend(kids),
            Display::Inline => {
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
            b.center_content = self.doc.is_html(n, "button") || self.doc.is_html(n, "input");
        }
        b.marker = marker;
        out.push(self.tree.push(b));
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
            if !is_text && (is_group(d) || d == Display::TableCaption) {
                self.flush_rows(style, &mut rows, &mut out);
                out.push(k);
            } else {
                rows.push(k);
            }
        }
        self.flush_rows(style, &mut rows, &mut out);
        out.sort_by_key(|&k| match self.tree.get(k).style.display {
            Display::TableCaption => 0,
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

    fn pseudo(&mut self, n: NodeId, e: &Element, which: PseudoElement, out: &mut Vec<BoxId>) {
        let Some(style) = self.styles.pseudo(n, which).cloned() else { return };
        let text: String = style
            .content
            .iter()
            .flat_map(|c| c.iter())
            .map(|c| match c {
                ContentItem::Text(t) => t.to_string(),
                ContentItem::Attr(a) => e.attr(a).unwrap_or("").to_string(),
                ContentItem::Counter(_) => String::new(),
            })
            .collect();
        let mut kids = Vec::new();
        self.text(&text, &style, None, &mut kids);
        self.finish(style, None, kids, None, out);
    }

    fn marker(&self, n: NodeId, style: &ComputedStyle) -> Option<Rc<str>> {
        let ty = style.text.list_style_type;
        let fixed = match ty {
            ListStyle::None => return None,
            ListStyle::Disc if self.doc.is_html(n, "summary") => {
                let open = self.doc.parent(n).is_some_and(|p| self.doc.attr(p, "open").is_some());
                Some(if open { "\u{25be}" } else { "\u{25b8}" })
            }
            ListStyle::Disc => Some("\u{2022}"),
            ListStyle::Circle => Some("\u{25e6}"),
            ListStyle::Square => Some("\u{25aa}"),
            _ => None,
        };
        if let Some(f) = fixed {
            return Some(f.into());
        }
        let v = self.ordinal(n);
        Some(format!("{}.", counter_text(v, ty)).into())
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

    /// Generates the visible text of form controls. Returns false for
    /// elements whose DOM children should be rendered instead.
    fn form_control(&mut self, n: NodeId, e: &Element, style: &Rc<ComputedStyle>, out: &mut Vec<BoxId>) -> bool {
        if e.ns != Namespace::Html {
            return false;
        }
        let placeholder = |b: &mut Self, out: &mut Vec<BoxId>| {
            let mut s = ComputedStyle::clone(style);
            s.text_mut().color = rustium_css::Color::rgb(0x75, 0x75, 0x75);
            b.text(e.attr("placeholder").unwrap_or(""), &Rc::new(s), None, out);
        };
        match e.name.as_str() {
            "input" => {
                let ty = e.attr("type").unwrap_or("text").to_ascii_lowercase();
                let value = e.attr("value");
                let checked = e.attr("checked").is_some();
                match ty.as_str() {
                    "checkbox" if checked => self.text("\u{2713}", style, None, out),
                    "radio" if checked => self.text("\u{25cf}", style, None, out),
                    "checkbox" | "radio" | "range" | "color" | "image" => {}
                    "submit" => self.text(value.unwrap_or("Submit"), style, None, out),
                    "reset" => self.text(value.unwrap_or("Reset"), style, None, out),
                    "button" => self.text(value.unwrap_or(""), style, None, out),
                    "file" => self.text("Choose File  No file chosen", style, None, out),
                    "password" => {
                        let dots = "\u{2022}".repeat(value.unwrap_or("").chars().count());
                        self.text(&dots, style, None, out);
                    }
                    _ => match value {
                        Some(v) if !v.is_empty() => self.text(v, style, None, out),
                        _ => placeholder(self, out),
                    },
                }
                true
            }
            "textarea" => {
                let t = self.doc.text_content(n);
                if t.is_empty() {
                    placeholder(self, out);
                } else {
                    self.text(&t, style, None, out);
                }
                true
            }
            "select" => {
                let option = selected_option(self.doc, n);
                let label = option.map(|o| match self.doc.attr(o, "label") {
                    Some(l) => l.to_string(),
                    None => self.doc.text_content(o).split_ascii_whitespace().collect::<Vec<_>>().join(" "),
                });
                self.text(label.as_deref().unwrap_or(" "), style, None, out);
                true
            }
            _ => false,
        }
    }
}

fn selected_option(doc: &Document, select: NodeId) -> Option<NodeId> {
    let options = || doc.descendants(select).filter(|&n| doc.is_html(n, "option"));
    options().filter(|&o| doc.attr(o, "selected").is_some()).last().or_else(|| options().next())
}

fn replaced(e: &Element) -> Option<Replaced> {
    if e.ns == Namespace::Svg && e.name == "svg" {
        let numbers = |v: &str| -> Vec<f32> {
            v.split([' ', ',', '\t', '\n']).filter(|p| !p.is_empty()).filter_map(|p| p.parse().ok()).collect()
        };
        let ratio = e.attr("viewBox").map(numbers).filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0);
        return Some(Replaced::Svg { ratio: ratio.map(|v| v[2] / v[3]) });
    }
    if e.ns != Namespace::Html {
        return None;
    }
    match e.name.as_str() {
        "img" => Some(Replaced::Image {
            url: e.current_src.as_deref().or(e.attr("src")).unwrap_or("").into(),
            alt: e.attr("alt").unwrap_or("").into(),
        }),
        "input" if e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image")) => Some(Replaced::Image {
            url: e.attr("src").unwrap_or("").into(),
            alt: e.attr("alt").unwrap_or("").into(),
        }),
        "video" | "canvas" | "iframe" | "embed" => Some(Replaced::Placeholder),
        _ => None,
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
