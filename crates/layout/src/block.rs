//! Block formatting contexts: vertical flow, margin collapsing and floats
//! (CSS 2 §8.3.1, §9.4.1, §9.5).

use crate::boxes::*;
use crate::*;

/// A set of adjoining margins.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Margin {
    pos: f32,
    neg: f32,
}

impl Margin {
    fn of(v: f32) -> Self {
        Margin { pos: v.max(0.0), neg: v.min(0.0) }
    }
    fn join(self, o: Margin) -> Self {
        Margin { pos: self.pos.max(o.pos), neg: self.neg.min(o.neg) }
    }
    pub fn value(self) -> f32 {
        self.pos + self.neg
    }
}

struct FloatBox {
    left: bool,
    /// Margin box, in the coordinates of the block formatting context.
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
}

#[derive(Default)]
pub(crate) struct Floats {
    boxes: Vec<FloatBox>,
    last_top: f32,
}

impl Floats {
    /// Narrows `[l, r]` to the space between floats over `[y, y + h)`.
    pub fn band(&self, y: f32, h: f32, l: f32, r: f32) -> (f32, f32) {
        let (mut l, mut r) = (l, r);
        for b in &self.boxes {
            if b.y0 < y + h.max(0.01) && b.y1 > y {
                if b.left {
                    l = l.max(b.x1);
                } else {
                    r = r.min(b.x0);
                }
            }
        }
        (l, r)
    }

    /// The next position below `y` where a float ends.
    pub fn next_edge(&self, y: f32) -> Option<f32> {
        self.boxes.iter().map(|b| b.y1).filter(|&b| b > y).min_by(f32::total_cmp)
    }

    pub fn place(&mut self, left: bool, w: f32, h: f32, y: f32, l: f32, r: f32) -> (f32, f32) {
        let mut y = y.max(self.last_top);
        loop {
            let (bl, br) = self.band(y, h, l, r);
            if w <= br - bl + 0.01 || (bl <= l && br >= r) {
                let x = if left { bl } else { br - w };
                self.last_top = y;
                self.boxes.push(FloatBox { left, x0: x, x1: x + w, y0: y, y1: y + h });
                return (x, y);
            }
            match self.next_edge(y) {
                Some(n) => y = n,
                None => return (l, y),
            }
        }
    }

    pub fn clear_y(&self, c: Clear) -> f32 {
        self.boxes
            .iter()
            .filter(|b| match c {
                Clear::None => false,
                Clear::Left => b.left,
                Clear::Right => !b.left,
                _ => true,
            })
            .map(|b| b.y1)
            .fold(f32::NEG_INFINITY, f32::max)
    }

    pub fn bottom(&self) -> f32 {
        self.clear_y(Clear::Both)
    }
}

/// Where a box's content box sits inside its block formatting context.
pub(crate) struct Flow<'f> {
    pub floats: &'f mut Floats,
    pub x: f32,
    pub y: f32,
}

struct BlockResult {
    fragment: Fragment,
    bottom: Margin,
    /// The box has no height and its top and bottom margins adjoin.
    through: bool,
}

impl Layouter<'_> {
    pub(crate) fn establishes_bfc(&self, id: BoxId) -> bool {
        let b = self.tree.get(id);
        let s = &b.style;
        !matches!(b.kind, BoxKind::BlockContainer | BoxKind::InlineContainer)
            || b.legend.is_some()
            || s.is_scroll_container()
            || s.containment() != Default::default()
            || s.is_floating()
            || s.is_out_of_flow()
            || crate::columns::wanted(b).is_some()
            || matches!(s.display, Display::FlowRoot | Display::InlineBlock | Display::TableCell | Display::TableCaption)
    }

    /// Contents of a box that starts a new block formatting context.
    pub(crate) fn block_root_contents(&mut self, id: BoxId, cw: f32, ch: Option<f32>) -> Contents {
        let mut floats = Floats::default();
        let mut flow = Flow { floats: &mut floats, x: 0.0, y: 0.0 };
        let (mut c, bottom) = self.flow_contents(id, cw, ch, &mut flow, false);
        c.height = (c.height + bottom.value()).max(floats.bottom()).max(0.0);
        c
    }

    /// Lays out children in normal flow. `collapse_top` is set when the first
    /// child's top margin has been absorbed by the parent.
    pub(crate) fn flow_contents(
        &mut self,
        id: BoxId,
        cw: f32,
        ch: Option<f32>,
        flow: &mut Flow,
        collapse_top: bool,
    ) -> (Contents, Margin) {
        let b = self.tree.get(id);
        if b.kind == BoxKind::InlineContainer {
            return (self.inline_contents(id, cw, ch, flow), Margin::default());
        }
        let mut out = Contents::default();
        let mut y = 0.0;
        let mut pending = Margin::default();
        let mut at_top = collapse_top;
        // The last box collapsed through itself after being moved below a
        // float, which keeps its margins apart from the parent's.
        let mut cleared = false;
        for &c in &b.children {
            if self.clamp == Some(0) {
                break;
            }
            let s = self.style(c);
            if s.is_out_of_flow() {
                let mut p = Pending::at_start(c, cw, y + pending.value(), b.style.text.rtl);
                if s.static_inline {
                    // It would have been on a line of its own.
                    let (from, to) = flow.floats.band(flow.y + p.y, 0.0, flow.x, flow.x + cw);
                    let rtl = b.style.text.rtl;
                    p.x = match b.style.text.text_align {
                        TextAlign::Center | TextAlign::BlockCenter => (from + to) / 2.0,
                        TextAlign::Right | TextAlign::BlockRight => to,
                        TextAlign::Start | TextAlign::Justify if rtl => to,
                        TextAlign::End if !rtl => to,
                        _ => from,
                    } - flow.x;
                }
                out.pending.push(p);
                continue;
            }
            if s.is_floating() {
                let f = self.layout_float(c, cw, ch, flow, y + pending.value());
                out.push(f, cw, ch);
                continue;
            }
            if self.spans && crate::columns::is_spanner(s) {
                y = (y + std::mem::take(&mut pending).value()).max(flow.floats.bottom() - flow.y);
                let mut f = Fragment::new(b.style.clone(), None, cw, 0.0);
                (f.y, f.spanner) = (y, Some(c));
                out.push(f, cw, ch);
                (at_top, cleared) = (false, false);
                continue;
            }
            let fills = |z: &Size| matches!(z, Size::Stretch | Size::Calc(_));
            if fills(&s.height) || fills(&s.min_height) || fills(&s.max_height) {
                let e = self.edges(id, cw);
                let open = |side: usize| !self.establishes_bfc(id) && e.bp(side) == 0.0;
                self.joined = Some((c, [open(TOP), open(BOTTOM)]));
            }
            let base = flow.y + y + if at_top { 0.0 } else { pending.value() };
            let top = self.collapsed_top(c, cw, flow.floats, base);
            let mut cy = if at_top { y } else { y + pending.join(top).value() };
            let floor = flow.floats.clear_y(s.clear) - flow.y;
            let clearance = floor > cy;
            if clearance {
                cy = if at_top { floor.max(y + top.value()) } else { floor };
                at_top = false;
            }
            if self.establishes_bfc(c) {
                let f = self.layout_beside_floats(c, cw, ch, flow, cy, b);
                y = f.y + f.h;
                cleared = false;
                pending = Margin::of(self.edges(c, cw).margin[BOTTOM]);
                at_top = false;
                out.push(f, cw, ch);
                continue;
            }
            let r = self.layout_in_flow(c, cw, ch, flow, cy, b);
            if r.through && clearance {
                y = cy - top.value();
                pending = top.join(r.bottom);
                cleared = true;
            } else if r.through {
                if !at_top {
                    pending = pending.join(top).join(r.bottom);
                }
            } else {
                cleared = false;
                y = r.fragment.y + r.fragment.h;
                pending = r.bottom;
                at_top = false;
            }
            out.push(r.fragment, cw, ch);
        }
        if cleared {
            out.height = (y + pending.value()).max(0.0);
            return (out, Margin::default());
        }
        out.height = y;
        (out, pending)
    }

    /// Horizontal position of an in-flow block, handling `auto` margins and
    /// the alignment `<center>` applies to blocks.
    pub(crate) fn block_x(&self, id: BoxId, cw: f32, w: f32, e: &Edges, parent: &BoxNode) -> f32 {
        let s = self.style(id);
        let free = cw - w - e.margin_h();
        let auto = (s.margin[LEFT] == Size::Auto, s.margin[RIGHT] == Size::Auto);
        let shift = match (auto, parent.style.text.text_align) {
            ((true, true), _) if free >= 0.0 => free / 2.0,
            ((true, false), _) if free >= 0.0 => free,
            ((false, true), _) if free >= 0.0 => 0.0,
            ((false, false), TextAlign::BlockCenter) => free / 2.0,
            ((false, false), TextAlign::BlockRight) => free,
            // The margin at the end gives way.
            _ if parent.style.text.rtl => return cw - w - e.margin[RIGHT],
            _ => 0.0,
        };
        e.margin[LEFT] + shift.max(0.0)
    }

    /// A block that shares its parent's formatting context.
    fn layout_in_flow(
        &mut self,
        id: BoxId,
        cw: f32,
        ch: Option<f32>,
        flow: &mut Flow,
        y: f32,
        parent: &BoxNode,
    ) -> BlockResult {
        let b = self.tree.get(id);
        let depth = self.push_decoration(&b.style);
        let e = self.edges(id, cw);
        let c = Constraint::new(cw, ch, Width::Fill);
        let w = self.used_width(id, &c, &e);
        let h = self.definite_height(id, &c, &e, w);
        let x = self.block_x(id, cw, w, &e, parent);
        let spans = self.spans;
        self.spans &= !b.style.holds_fixed();
        let mut inner =
            Flow { floats: flow.floats, x: flow.x + x + e.bp(LEFT), y: flow.y + y + e.bp(TOP) };
        let (mut contents, last) = self.flow_contents(
            id,
            (w - e.bp_h()).max(0.0),
            h.map(|h| (h - e.bp_v()).max(0.0)),
            &mut inner,
            e.bp(TOP) == 0.0,
        );
        self.spans = spans;
        let mut bottom = Margin::of(e.margin[BOTTOM]);
        let collapses_bottom = h.is_none() && e.bp(BOTTOM) == 0.0;
        let empty = contents.height == 0.0;
        if collapses_bottom {
            bottom = bottom.join(last);
        } else {
            contents.height += last.value();
        }
        let mut f = self.finish(id, w, h, contents, &c, &e);
        (f.x, f.y, f.margin) = (x, y, e.margin);
        self.decorations.truncate(depth);
        let through = empty && f.h == 0.0 && e.bp_v() == 0.0;
        BlockResult { fragment: f, bottom, through }
    }

    /// A block with its own formatting context must not overlap floats.
    fn layout_beside_floats(
        &mut self,
        id: BoxId,
        cw: f32,
        ch: Option<f32>,
        flow: &mut Flow,
        y: f32,
        parent: &BoxNode,
    ) -> Fragment {
        let e = self.edges(id, cw);
        let c = Constraint::new(cw, ch, Width::Fill);
        let replaced = matches!(self.tree.get(id).kind, BoxKind::Replaced(_));
        let mut y = y;
        loop {
            let (l, r) = flow.floats.band(flow.y + y, 1.0, flow.x, flow.x + cw);
            let (l, r) = (l - flow.x, r - flow.x);
            let unobstructed = l <= 0.0 && r >= cw;
            let mut f = if unobstructed || replaced || self.style(id).width != Size::Auto {
                self.layout(id, c)
            } else {
                // `auto` width shrinks to the space the floats leave.
                let min = self.intrinsic(id).0;
                let avail = (r - l - e.margin_h()).max(min.min(cw));
                let w = self.used_width(id, &c, &e).min(avail);
                self.layout(id, Constraint { width: Width::Exact(w), ..c })
            };
            if !unobstructed && f.w > r - l + 0.01 {
                if let Some(n) = flow.floats.next_edge(flow.y + y) {
                    y = n - flow.y;
                    continue;
                }
            }
            f.x = if unobstructed {
                self.block_x(id, cw, f.w, &e, parent)
            } else {
                l + self.block_x(id, r - l, f.w, &e, parent)
            };
            f.y = y;
            return f;
        }
    }

    /// Lays out and places a float whose earliest position is `y`.
    pub(crate) fn layout_float(&mut self, id: BoxId, cw: f32, ch: Option<f32>, flow: &mut Flow, y: f32) -> Fragment {
        let e = self.edges(id, cw);
        let c = Constraint::new(cw, ch, Width::Shrink(cw));
        let mut f = self.layout(id, c);
        let s = self.style(id);
        let y = (flow.y + y).max(flow.floats.clear_y(s.clear));
        let (x, y) = flow.floats.place(
            s.float == Float::Left,
            f.w + e.margin_h(),
            f.h + e.margin_v(),
            y,
            flow.x,
            flow.x + cw,
        );
        f.x = x - flow.x + e.margin[LEFT];
        f.y = y - flow.y + e.margin[TOP];
        f
    }

    /// The top margin of a box joined with those of its first descendants.
    /// `base` is where the box would be without the margin.
    fn collapsed_top(&self, id: BoxId, cbw: f32, floats: &Floats, base: f32) -> Margin {
        let e = self.edges(id, cbw);
        let mut m = Margin::of(e.margin[TOP]);
        let b = self.tree.get(id);
        if self.establishes_bfc(id) || e.bp(TOP) != 0.0 || b.kind != BoxKind::BlockContainer {
            return m;
        }
        let (mut left, mut right) = (false, false);
        for &c in &b.children {
            let s = self.style(c);
            if s.is_floating() {
                left |= s.float == Float::Left;
                right |= s.float == Float::Right;
            }
            if s.is_floating() || s.is_out_of_flow() {
                continue;
            }
            if self.spans && crate::columns::is_spanner(s) {
                break;
            }
            // Margins do not collapse across clearance.
            let inside = match s.clear {
                Clear::None => false,
                Clear::Left => left,
                Clear::Right => right,
                _ => left || right,
            };
            if inside || floats.clear_y(s.clear) > base + m.value() {
                break;
            }
            m = m.join(self.collapsed_top(c, cbw, floats, base));
            if !self.is_empty_block(c) {
                break;
            }
            m = m.join(Margin::of(self.edges(c, cbw).margin[BOTTOM]));
        }
        m
    }

    /// Whether a block will have zero height with margins collapsing through.
    fn is_empty_block(&self, id: BoxId) -> bool {
        let b = self.tree.get(id);
        let s = &b.style;
        let e = self.edges(id, 0.0);
        let zero = |z: &Size| matches!(z, Size::Auto) || *z == Size::Lp(Lp::ZERO);
        if self.establishes_bfc(id) || e.bp_v() != 0.0 || !zero(&s.height) || !zero(&s.min_height) {
            return false;
        }
        match b.kind {
            BoxKind::BlockContainer => b.children.iter().all(|&c| {
                let s = self.style(c);
                s.is_floating() || s.is_out_of_flow() || self.is_empty_block(c)
            }),
            _ => self.inline_is_empty(id),
        }
    }

    fn inline_is_empty(&self, id: BoxId) -> bool {
        let b = self.tree.get(id);
        match &b.kind {
            BoxKind::Text(t) => !preserves_space(&b.style) && t.chars().all(is_collapsible),
            BoxKind::Inline => {
                let e = self.edges(id, 0.0);
                e.bp_h() == 0.0 && e.margin_h() == 0.0 && b.children.iter().all(|&c| self.inline_is_empty(c))
            }
            BoxKind::InlineContainer => b.children.iter().all(|&c| self.inline_is_empty(c)),
            _ => b.style.is_floating() || b.style.is_out_of_flow(),
        }
    }

    pub(crate) fn block_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let (mut min, mut max, mut floats) = (0.0f32, 0.0f32, 0.0f32);
        let columns = crate::columns::wanted(self.tree.get(id)).is_some();
        for &c in &self.tree.get(id).children {
            let s = self.style(c);
            if s.is_out_of_flow() || columns && crate::columns::is_spanner(s) {
                continue;
            }
            let (lo, hi) = self.outer_intrinsic(c);
            min = min.max(lo);
            if s.is_floating() {
                floats += hi;
                max = max.max(floats);
            } else {
                floats = 0.0;
                max = max.max(hi);
            }
        }
        (min, max)
    }

    /// Size and distance from the baseline of a marker shape, and the space
    /// it takes when it is part of the text. The proportions reproduce what
    /// Chrome draws.
    pub(crate) fn shape_metrics(&mut self, shape: Shape, s: &ComputedStyle) -> ShapeMetrics {
        let size = s.text.font_size;
        match shape {
            Shape::Disc | Shape::Circle | Shape::Square => {
                let ascent = self.fonts.metrics(&s.text).ascent;
                let w = self.fonts.exact_ascent(&s.text) / 3.0;
                let rounded = (((ascent * 2.0 / 3.0).floor() + 1.0) / 2.0).floor();
                ShapeMetrics { w, h: w, rise: w * 1.5, before: 2.0 * w + 1.75, advance: rounded + size.floor() + 1.0 }
            }
            Shape::Open => ShapeMetrics {
                w: size * 0.655,
                h: size * 0.568,
                rise: size * 0.62,
                before: size * 0.66 + 1.85,
                advance: size * 1.0595,
            },
            Shape::Closed => ShapeMetrics {
                w: size * 0.568,
                h: size * 0.655,
                rise: size * 0.655,
                before: size * 0.66 + 1.85,
                advance: size * 1.0595,
            },
        }
    }

    /// Adds the marker of a list item.
    pub(crate) fn add_marker(&mut self, id: BoxId, c: &mut Contents, cw: f32) {
        let b = self.tree.get(id);
        let Some(marker) = &b.marker else { return };
        if b.style.text.list_style_inside {
            // Inline layout has already placed it.
            return;
        }
        let ms = &marker.style;
        let m = self.line_metrics(&ms.text);
        let baseline = c.first_baseline.unwrap_or_else(|| {
            let m = self.line_metrics(&b.style.text);
            let lh = self.line_height(&b.style);
            (lh - m.ascent - m.descent) / 2.0 + m.ascent
        });
        let image = marker.image.as_ref().map(|u| Replaced::Image { url: u.clone(), alt: "".into() });
        let image = image.and_then(|r| self.natural_size(id, &r).0.map(|size| (r, size)));
        let mut f = match &marker.content {
            _ if image.is_some() => {
                let (r, (w, h)) = image.expect("just looked");
                let mut style = ComputedStyle::inherit_from(ms);
                style.display = Display::Inline;
                let mut f = Fragment::new(Rc::new(style), b.node, w, h);
                (f.x, f.y) = (-w - 7.0, baseline - h);
                f.kind = FragmentKind::Replaced(r);
                f
            }
            MarkerContent::Shape(shape) => {
                let g = self.shape_metrics(*shape, ms);
                let mut f = Fragment::new(ms.clone(), b.node, g.w, g.h);
                (f.x, f.y) = (-g.before, baseline - g.rise);
                f.kind = FragmentKind::Shape(*shape);
                f
            }
            MarkerContent::Text(text) => {
                let shaped = self.fonts.shape_line(text, &ms.text);
                let mut style = ComputedStyle::inherit_from(ms);
                style.display = Display::Inline;
                let mut f = Fragment::new(Rc::new(style), b.node, shaped.width, m.ascent + m.descent);
                (f.x, f.y) = (-shaped.width, baseline - m.ascent);
                f.kind = FragmentKind::Text(TextRun {
                    glyphs: shaped.glyphs,
                    rtl: ms.text.rtl,
                    font_size: ms.text.font_size,
                    baseline: self.fonts.metrics(&ms.text).ascent,
                    decorations: Vec::new(),
                    marks: None,
                });
                f
            }
        };
        if b.style.text.rtl {
            f.x = cw - f.x - f.w;
        }
        if c.first_baseline.is_none() {
            c.height = c.height.max(self.line_height(&b.style));
            c.first_baseline = Some(baseline);
        }
        c.children.push(f);
    }
}

pub(crate) struct ShapeMetrics {
    pub w: f32,
    pub h: f32,
    /// Distance from the baseline up to the top.
    pub rise: f32,
    /// Distance from the text back to the left edge, outside the text.
    pub before: f32,
    pub advance: f32,
}
