//! Block formatting contexts: vertical flow, margin collapsing and floats
//! (CSS 2 §8.3.1, §9.4.1, §9.5).

use crate::boxes::*;
use crate::*;

/// A set of adjoining margins.
#[derive(Clone, Copy, Debug, Default)]
pub struct Margin {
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

#[derive(Clone)]
struct FloatBox {
    left: bool,
    /// Margin box, in the coordinates of the block formatting context.
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    /// It is an initial letter.
    initial: bool,
    /// What lines go around instead of the box.
    shape: Option<Rc<crate::shape::Outline>>,
}

#[derive(Clone, Default)]
pub(crate) struct Floats {
    boxes: Vec<FloatBox>,
    last_top: f32,
    /// How wide the floats on both sides are whose place depends on the
    /// margins that are being collapsed, if there are any.
    adjoining: [Option<f32>; 2],
}

/// Floats that come before a box while margins still collapse.
#[derive(Clone)]
struct Adjoining {
    placed: [Option<f32>; 2],
    ahead: Vec<BoxId>,
}

impl Floats {
    /// Narrows `[l, r]` to the space between floats over `[y, y + h)`.
    pub fn band(&self, y: f32, h: f32, l: f32, r: f32) -> (f32, f32) {
        let (mut l, mut r) = (l, r);
        // Floats that take no room are in nobody's way.
        for b in self.boxes.iter().filter(|b| b.x1 > b.x0) {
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

    /// The same for a line of text, which follows the shapes of floats.
    pub fn line_band(&self, y: f32, h: f32, l: f32, r: f32) -> (f32, f32) {
        if self.boxes.iter().all(|b| b.shape.is_none()) {
            return self.band(y, h, l, r);
        }
        let (mut l, mut r) = (l, r);
        let to = y + h.max(0.01);
        for b in self.boxes.iter().filter(|b| b.x1 > b.x0 && b.y0 < to && b.y1 > y) {
            let sign = if b.left { 1.0 } else { -1.0 };
            let edge = match &b.shape {
                None => Some(if b.left { b.x1 } else { b.x0 }),
                Some(s) => s.reach(sign, y.max(b.y0), to.min(b.y1)).map(|x| x.clamp(b.x0, b.x1)),
            };
            match edge {
                Some(x) if b.left => l = l.max(x),
                Some(x) => r = r.min(x),
                None => {}
            }
        }
        (l, r)
    }

    /// Where to try a line next that does not fit at `y`.
    pub fn next_line(&self, y: f32) -> Option<f32> {
        let shaped = self.boxes.iter().any(|b| b.shape.is_some() && b.y0 <= y + 1.0 && b.y1 > y);
        self.next_edge(y).map(|n| if shaped { n.min(y + 1.0) } else { n })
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
                *self.adjoining[usize::from(!left)].get_or_insert(0.0) += w;
                self.boxes.push(FloatBox { left, x0: x, x1: x + w, y0: y, y1: y + h, initial: false, shape: None });
                return (x, y);
            }
            match self.next_edge(y) {
                Some(n) => y = n,
                None => return (l, y),
            }
        }
    }

    /// Where the last initial letter ends.
    pub fn below_initials(&self) -> f32 {
        self.boxes.iter().filter(|b| b.initial).map(|b| b.y1).fold(f32::NEG_INFINITY, f32::max)
    }

    pub fn add_initial(&mut self, left: bool, [x0, x1]: [f32; 2], [y0, y1]: [f32; 2]) {
        self.last_top = self.last_top.max(y0);
        *self.adjoining[usize::from(!left)].get_or_insert(0.0) += x1 - x0;
        self.boxes.push(FloatBox { left, x0, x1, y0, y1, initial: true, shape: None });
    }

    /// Moves the initial letter that was added last down.
    pub fn sink_initial(&mut self, by: f32) {
        if let Some(b) = self.boxes.iter_mut().rev().find(|b| b.initial) {
            b.y1 += by;
        }
    }

    pub fn clear_y(&self, c: Clear) -> f32 {
        self.boxes
            .iter()
            .filter(|b| match c {
                Clear::None => false,
                _ if b.initial => false,
                Clear::Left => b.left,
                Clear::Right => !b.left,
                _ => true,
            })
            .map(|b| b.y1)
            .fold(f32::NEG_INFINITY, f32::max)
    }

    /// Whether there are none, nor any on their way.
    pub fn is_unused(&self) -> bool {
        self.boxes.is_empty() && self.adjoining == [None; 2]
    }

    pub fn bottom(&self) -> f32 {
        self.boxes.iter().map(|b| b.y1).fold(f32::NEG_INFINITY, f32::max)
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

/// Whether floats that would move with a box have to be cleared by it.
fn must_clear(c: Clear, adjoining: &[Option<f32>; 2]) -> bool {
    let [left, right] = adjoining.map(|w| w.is_some());
    match c {
        Clear::None => false,
        Clear::Left => left,
        Clear::Right => right,
        _ => left || right,
    }
}

impl Layouter<'_> {
    pub(crate) fn establishes_bfc(&self, id: BoxId) -> bool {
        let b = self.tree.get(id);
        let s = &b.style;
        !matches!(b.kind, BoxKind::BlockContainer | BoxKind::InlineContainer)
            || b.legend.is_some()
            || b.is_fieldset
            || b.fits_content
            || s.is_scroll_container()
            || { let c = s.containment(); c.width || c.height || c.layout || c.root }
            || s.is_floating()
            || s.is_out_of_flow()
            || crate::columns::wanted(b).is_some()
            || b.node.is_some() && align::sided(s.align_content).is_some()
            || matches!(s.display, Display::FlowRoot | Display::InlineBlock | Display::TableCell | Display::TableCaption)
    }

    /// Contents of a box that starts a new block formatting context.
    pub(crate) fn block_root_contents(&mut self, id: BoxId, cw: f32, ch: Option<f32>) -> Contents {
        let mut floats = Floats::default();
        let mut flow = Flow { floats: &mut floats, x: 0.0, y: 0.0 };
        (self.ahead, self.room) = ((0.0, 0.0), [0.0; 2]);
        let (mut c, bottom) = self.flow_contents(id, cw, ch, &mut flow, false);
        self.behind = 0.0;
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
        let own = b.style.text_box_trim();
        let given = self.trim.filter(|t| t.0 == id).map_or([false; 2], |t| t.1);
        let trim = [own[0] || given[0], own[1] || given[1]];
        if b.kind == BoxKind::InlineContainer {
            self.trim = Some((id, trim));
            let ahead = std::mem::take(&mut self.ahead);
            if self.rubies {
                let e = self.edges(id, cw);
                let more = if e.border[TOP] == 0.0 { ahead.0 + ahead.1 } else { 0.0 };
                self.room = [(e.padding[TOP] + more).max(0.0), e.padding[BOTTOM]];
            }
            return (self.inline_contents(id, cw, ch, flow), Margin::default());
        }
        // The boxes that have the first line and the last one.
        let mut lined = [None; 2];
        if trim != [false; 2] {
            let solid = |c: &&BoxId| {
                let s = self.style(**c);
                !s.is_out_of_flow() && !s.is_floating() && !self.is_split_around(**c)
            };
            lined = [b.children.iter().find(solid), b.children.iter().rev().find(solid)].map(|c| c.copied());
        }
        // Margins at the start may be around this box.
        let around = std::mem::take(&mut self.ahead);
        let mut left = f32::NEG_INFINITY;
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
            self.trim = None;
            if trim != [false; 2] && matches!(self.tree.get(c).kind, BoxKind::BlockContainer | BoxKind::InlineContainer) {
                let e = self.edges(c, cw);
                self.trim = Some((c, [trim[0] && lined[0] == Some(c) && e.bp(TOP) == 0.0, trim[1] && lined[1] == Some(c) && e.bp(BOTTOM) == 0.0]));
            }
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
                } else {
                    self.align_static(&mut p, &b.style, cw);
                }
                out.pending.push(p);
                continue;
            }
            if s.is_floating() {
                let f = self.layout_float(c, cw, ch, flow, y + pending.value());
                if !at_top {
                    flow.floats.adjoining = [None; 2];
                }
                out.push(f, cw, ch);
                continue;
            }
            if self.spans && crate::columns::is_spanner(s) {
                y = (y + std::mem::take(&mut pending).value()).max(flow.floats.bottom() - flow.y);
                let mut f = Fragment::new(b.style.clone(), None, cw, 0.0);
                (f.y, f.spanner) = (y, Some(c));
                out.push(f, cw, ch);
                (at_top, cleared) = (false, false);
                flow.floats.adjoining = [None; 2];
                continue;
            }
            let fills = |z: &Size| matches!(z, Size::Stretch | Size::Calc(_));
            if fills(&s.height) || fills(&s.min_height) || fills(&s.max_height) {
                let e = self.edges(id, cw);
                let open = |side: usize| !self.establishes_bfc(id) && e.bp(side) == 0.0;
                self.joined = Some((c, [open(TOP), open(BOTTOM)]));
            }
            let base = flow.y + y;
            let before = if at_top { Margin::default() } else { pending };
            let mut floats = Adjoining { placed: flow.floats.adjoining, ahead: Vec::new() };
            let top = self.collapsed_top(c, cw, flow.floats, base, before, &mut floats);
            let mut cy = if at_top { y } else { y + pending.join(top).value() };
            let floor = flow.floats.clear_y(s.clear) - flow.y;
            // Floats that would move along are left where they are.
            let clearance = floor > cy || must_clear(s.clear, &flow.floats.adjoining);
            if clearance {
                cy = floor;
                at_top = false;
                flow.floats.adjoining = [None; 2];
            }
            if self.establishes_bfc(c) {
                let floats = Adjoining { placed: flow.floats.adjoining, ahead: Vec::new() };
                if !clearance && !self.fits_beside(c, cw, &floats) {
                    cy = y + before.value();
                }
                flow.floats.adjoining = [None; 2];
                let f = self.layout_beside_floats(c, cw, ch, flow, cy, b);
                y = f.y + f.h;
                cleared = false;
                pending = Margin::of(self.edges(c, cw).margin[BOTTOM]);
                at_top = false;
                left = f32::NEG_INFINITY;
                out.push(f, cw, ch);
                continue;
            }
            if self.rubies {
                self.ahead = match clearance {
                    true => (0.0, 0.0),
                    false => (left.max(0.0), cy - y + if at_top { around.1 } else { 0.0 }),
                };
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
                flow.floats.adjoining = [None; 2];
                y = r.fragment.y + r.fragment.h;
                pending = r.bottom;
                at_top = false;
            }
            left = if r.through { f32::NEG_INFINITY } else { self.behind };
            if !at_top {
                flow.floats.adjoining = [None; 2];
            }
            out.push(r.fragment, cw, ch);
        }
        self.behind = left;
        if cleared {
            out.height = (y + pending.value()).max(0.0);
            return (out, Margin::default());
        }
        out.height = y;
        (out, pending)
    }

    /// Finds the margins that `margin-trim` takes away.
    pub(crate) fn trim_margins(&mut self) {
        let tree = self.tree;
        for (i, b) in tree.all().enumerate() {
            if b.style.raw.is_empty() || b.kind != BoxKind::BlockContainer {
                continue;
            }
            let Some(v) = b.style.raw("margin-trim") else { continue };
            let is = |k: &str| v.iter().any(|t| t.is_ident("block") || t.is_ident(k));
            if is("block-start") {
                self.trim_children(BoxId(i as _), 0);
            }
            if is("block-end") {
                self.trim_children(BoxId(i as _), 1);
            }
        }
    }

    /// Takes away the margins next to the start or the end of a box, and says
    /// whether nothing in it stops them.
    fn trim_children(&mut self, id: BoxId, end: usize) {
        let mut l: Vec<BoxId> = self.tree.get(id).children.clone();
        if end == 1 {
            l.reverse();
        }
        for c in l {
            let s = self.style(c);
            if s.is_floating() || s.is_out_of_flow() {
                continue;
            }
            let empty = self.is_empty_block(c);
            let e = self.edges(c, 0.0);
            let open = match end {
                0 => e.bp(TOP) == 0.0,
                _ => e.bp(BOTTOM) == 0.0 && s.height == Size::Auto && matches!(s.min_height, Size::Auto) && s.max_height == Size::Auto,
            };
            if self.tree.get(c).kind == BoxKind::BlockContainer && (open || empty) && !self.establishes_bfc(c) {
                self.trim_children(c, end);
            }
            let own = self.trimmed.entry(c).or_default();
            own[end] = true;
            if !empty {
                return;
            }
            own[1 - end] = true;
        }
    }

    /// Aligns a block that is taken out of the flow where it would have been.
    pub(crate) fn align_static(&self, p: &mut Pending, parent: &ComputedStyle, cw: f32) {
        let s = self.style(p.id);
        // Only containers of items say how these align downwards.
        let ways = [align::own(s.justify_self, parent.justify_items), s.align_self];
        let [x, y] = ways.map(align::sided);
        if let Some(to) = x {
            p.x = 0.0;
            let course = align::Course { reversed: false, across: Some(parent.text.rtl) };
            p.spot = Some([align::Spot::new(cw, course, to), align::Spot::default()]);
        }
        if let Some(to) = y {
            // There is no space to align in along the blocks.
            p.spot.get_or_insert_default()[1] = align::Spot::new(0.0, align::Course::default(), to);
        }
    }

    /// What `justify-self` says about a block, if it has to do with sides.
    fn beside(&self, id: BoxId, parent: &BoxNode) -> Option<Alignment> {
        let b = self.tree.get(id);
        if b.node.is_none() && b.of.is_none() {
            return None;
        }
        align::sided(align::own(b.style.justify_self, parent.style.justify_items))
    }

    /// Horizontal position of an in-flow block, handling `auto` margins and
    /// the alignment `<center>` applies to blocks.
    pub(crate) fn block_x(&self, id: BoxId, cw: f32, w: f32, e: &Edges, parent: &BoxNode) -> f32 {
        let s = self.style(id);
        let free = cw - w - e.margin_h();
        let auto = (s.margin[LEFT] == Size::Auto, s.margin[RIGHT] == Size::Auto);
        if let Some(a) = self.beside(id, parent).filter(|_| auto == (false, false)) {
            let course = align::Course { reversed: false, across: Some(parent.style.text.rtl) };
            let off = course.offset(a, s.text.rtl, free);
            return if parent.style.text.rtl { cw - w - e.margin[RIGHT] - off } else { e.margin[LEFT] + off };
        }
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
        let e = self.edges(id, cw);
        let c = Constraint::new(cw, ch, if self.beside(id, parent).is_some() { Width::Shrink(cw) } else { Width::Fill });
        let how = self.how_in_flow(id, &c, flow);
        if let Some(mut f) = how.as_ref().and_then(|h| self.again(h)) {
            if let Some((bottom, through, behind)) = f.made.as_ref().and_then(|m| m.flow) {
                self.behind = behind;
                (f.x, f.y) = (self.block_x(id, cw, f.w, &e, parent), y);
                return BlockResult { fragment: f, bottom, through };
            }
        }
        let space = (std::mem::take(&mut self.ahead), std::mem::take(&mut self.room));
        let depth = self.push_decoration(&b.style);
        let w = self.used_width(id, &c, &e);
        let h = self.definite_height(id, &c, &e, w);
        let x = self.block_x(id, cw, w, &e, parent);
        (self.ahead, self.room) = space;
        let spans = self.spans;
        self.spans &= !b.style.holds_fixed();
        if e.bp(TOP) != 0.0 {
            flow.floats.adjoining = [None; 2];
        }
        let mut inner =
            Flow { floats: flow.floats, x: flow.x + x + e.bp(LEFT), y: flow.y + y + e.bp(TOP) };
        let (mut contents, last) = self.flow_contents(
            id,
            (w - e.bp_h()).max(0.0),
            self.height_for_children(id, h.map(|h| (h - e.bp_v()).max(0.0)), ch, &e),
            &mut inner,
            e.bp(TOP) == 0.0,
        );
        self.spans = spans;
        let content = contents.height;
        let mut bottom = Margin::of(e.margin[BOTTOM]);
        let collapses_bottom = h.is_none() && e.bp(BOTTOM) == 0.0;
        let empty = contents.height == 0.0 && (b.kind != BoxKind::InlineContainer || self.inline_is_empty(id));
        if collapses_bottom {
            bottom = bottom.join(last);
        } else if e.bp(BOTTOM) != 0.0 || !self.has_ratio_height(id, &c, &e) {
            contents.height += last.value();
        }
        let natural = contents.height + e.bp_v();
        let mut f = self.finish(id, w, h, contents, &c, &e);
        (f.x, f.y, f.margin) = (x, y, e.margin);
        self.decorations.truncate(depth);
        // A height limit comes between the margins.
        if collapses_bottom && (f.h - natural).abs() > 0.01 {
            bottom = Margin::of(e.margin[BOTTOM]);
        }
        self.behind = if e.border[BOTTOM] == 0.0 { self.behind + f.h - content - e.border[TOP] - e.padding[TOP] } else { 0.0 };
        let through = empty && f.h == 0.0 && e.bp_v() == 0.0;
        if let Some(h) = how.filter(|_| flow.floats.is_unused()) {
            self.keep(h, &mut f, Some((bottom, through, self.behind)));
        }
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
        let across = self.is_orthogonal(id) && align::own(self.style(id).justify_self, parent.style.justify_items).to == Align::Stretch;
        let width = match self.style(id) {
            _ if self.beside(id, parent).is_some() => Width::Shrink(cw),
            // Lines that run across those around them fill it only if asked to.
            s if across && s.width == Size::Auto => Width::Exact((cw - e.margin_h()).max(0.0)),
            _ => Width::Fill,
        };
        let c = Constraint::new(cw, ch, width);
        let replaced = matches!(self.tree.get(id).kind, BoxKind::Replaced(_));
        let table = matches!(self.tree.get(id).kind, BoxKind::Table);
        let s = self.style(id);
        let auto = [s.margin[LEFT] == Size::Auto, s.margin[RIGHT] == Size::Auto];
        // Its margins can be under floats, only it cannot.
        let (mut left, mut right) = (e.margin[LEFT], cw - e.margin[RIGHT]);
        if replaced || s.width != Size::Auto {
            // The margin at the end gives way.
            if parent.style.text.rtl {
                left = left.min(0.0);
            } else {
                right = right.max(cw);
            }
        }
        let fluid = !replaced && s.width == Size::Auto;
        let mut y = y;
        loop {
            let mut tall = 0.0f32;
            loop {
                let (l, r) = flow.floats.band(flow.y + y, tall, flow.x + left, flow.x + right);
                let (l, r) = (l - flow.x, r - flow.x);
                let unobstructed = l <= left && r >= right;
                // Negative margins do not widen what is left beside floats, but
                // have to fit in it.
                let (l, r) = if fluid && !unobstructed { (l.max(0.0), r.min(cw)) } else { (l, r) };
                if fluid && !unobstructed && -e.margin_h() > r - l + 0.01 {
                    break;
                }
                let mut f = if unobstructed || !fluid {
                    self.layout(id, c)
                } else {
                    // `auto` width shrinks to the space the floats leave.
                    let least = if table { self.intrinsic(id).0.min(cw) } else { e.bp_h() };
                    let avail = (r - l).max(least);
                    let w = self.used_width(id, &c, &e).min(avail);
                    self.layout(id, Constraint { width: Width::Exact(w), ..c })
                };
                if !unobstructed && f.w > r - l + 0.01 {
                    break;
                }
                f.x = if unobstructed {
                    self.block_x(id, cw, f.w, &e, parent)
                } else {
                    let free = r - l - f.w;
                    l + match (auto, parent.style.text.text_align) {
                        ([true, true], _) | ([false, false], TextAlign::BlockCenter) => free / 2.0,
                        ([true, false], _) | ([false, false], TextAlign::BlockRight) => free,
                        ([false, false], _) if parent.style.text.rtl => free,
                        _ => 0.0,
                    }
                };
                f.y = y;
                // There can be more floats further down.
                let (x0, x1) = (flow.x + f.x, flow.x + f.x + f.w);
                if f.h <= tall || flow.floats.band(flow.y + y, f.h, x0, x1) == (x0, x1) {
                    return f;
                }
                tall = f.h;
            }
            match flow.floats.next_edge(flow.y + y) {
                Some(n) => y = n - flow.y,
                None => {
                    let mut f = self.layout(id, c);
                    (f.x, f.y) = (self.block_x(id, cw, f.w, &e, parent), y);
                    return f;
                }
            }
        }
    }

    /// Whether there is room for a box next to the floats whose place depends
    /// on its margin too.
    fn fits_beside(&mut self, id: BoxId, cw: f32, floats: &Adjoining) -> bool {
        if floats.ahead.is_empty() && floats.placed == [None; 2] {
            return true;
        }
        let mut taken = floats.placed.map(|w| w.unwrap_or(0.0));
        for &f in &floats.ahead {
            let e = self.edges(f, cw);
            let w = self.used_width(f, &Constraint::new(cw, None, Width::Shrink(cw)), &e) + e.margin_h();
            taken[usize::from(self.style(f).float != Float::Left)] += w;
        }
        let e = self.edges(id, cw);
        let has_width = self.style(id).width != Size::Auto || matches!(self.tree.get(id).kind, BoxKind::Replaced(_));
        let w = if has_width { self.used_width(id, &Constraint::new(cw, None, Width::Fill), &e) } else if self.tree.get(id).kind == BoxKind::Table { self.intrinsic(id).0 } else { e.bp_h() };
        let [mut left, mut right] = [e.margin[LEFT], e.margin[RIGHT]];
        if has_width {
            if self.style(id).text.rtl {
                left = left.min(0.0);
            } else {
                right = right.min(0.0);
            }
        }
        w <= cw - taken[0].max(left) - taken[1].max(right) + 0.01
    }

    /// Lays out and places a float whose earliest position is `y`.
    pub(crate) fn layout_float(&mut self, id: BoxId, cw: f32, ch: Option<f32>, flow: &mut Flow, y: f32) -> Fragment {
        let e = self.edges(id, cw);
        let c = Constraint::new(cw, ch, Width::Shrink(cw));
        let mut f = self.layout(id, c);
        let s = self.style(id);
        let mut y = (flow.y + y).max(flow.floats.clear_y(s.clear));
        if let Some(under) = flow.floats.boxes.iter().filter(|b| b.initial && b.left == (s.float == Float::Left)).map(|b| b.y1).max_by(f32::total_cmp) {
            y = y.max(under);
        }
        let (x, y) = flow.floats.place(
            s.float == Float::Left,
            f.w + e.margin_h(),
            f.h + e.margin_v(),
            y,
            flow.x,
            flow.x + cw,
        );
        if let Some(shape) = self.float_outline(id, &f, cw, (x + e.margin[LEFT], y + e.margin[TOP])) {
            if let Some(b) = flow.floats.boxes.last_mut() {
                b.shape = Some(shape);
            }
        }
        f.x = x - flow.x + e.margin[LEFT];
        f.y = y - flow.y + e.margin[TOP];
        f
    }

    /// The top margin of a box joined with those of its first descendants.
    /// `base` is where the box would be without any of the margins, `before`
    /// has those that come before it.
    fn collapsed_top(&mut self, id: BoxId, cbw: f32, floats: &Floats, base: f32, before: Margin, adjoining: &mut Adjoining) -> Margin {
        let e = self.edges(id, cbw);
        let m = Margin::of(e.margin[TOP]);
        if self.establishes_bfc(id) || e.bp(TOP) != 0.0 {
            return m;
        }
        let b = self.tree.get(id);
        if b.kind != BoxKind::BlockContainer {
            self.floats_in_line(id, &mut adjoining.ahead);
            return m;
        }
        let inner = self.used_width(id, &Constraint::new(cbw, None, Width::Fill), &e) - e.bp(LEFT) - e.bp(RIGHT);
        self.margins_ahead(&b.children, inner, floats, base, before.join(m), adjoining)
    }

    fn floats_in_line(&self, id: BoxId, out: &mut Vec<BoxId>) {
        for &c in &self.tree.get(id).children {
            if self.style(c).is_floating() {
                out.push(c);
            } else if self.tree.get(c).kind == BoxKind::Inline {
                self.floats_in_line(c, out);
            }
        }
    }

    /// Joins margins with those of the boxes that come next, as far as nothing
    /// is between them.
    fn margins_ahead(&mut self, boxes: &[BoxId], cbw: f32, floats: &Floats, base: f32, margins: Margin, adjoining: &mut Adjoining) -> Margin {
        let mut m = margins;
        for &c in boxes {
            let s = self.style(c);
            if s.is_floating() {
                adjoining.ahead.push(c);
                continue;
            }
            if s.is_out_of_flow() {
                continue;
            }
            if self.spans && crate::columns::is_spanner(s) {
                return m;
            }
            // Margins do not collapse across clearance.
            let sides = [Float::Left, Float::Right].map(|side| adjoining.ahead.iter().any(|&f| self.style(f).float == side).then_some(0.0));
            if must_clear(s.clear, &adjoining.placed) || must_clear(s.clear, &sides) {
                return m;
            }
            if self.establishes_bfc(c) && !self.fits_beside(c, cbw, adjoining) {
                return m;
            }
            let top = m.join(self.collapsed_top(c, cbw, floats, base, m, adjoining));
            if floats.clear_y(s.clear) > base + top.value() {
                return m;
            }
            m = top;
            if !self.is_empty_block(c) {
                return m;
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
        if self.establishes_bfc(id) || e.bp_v() != 0.0 || s.aspect_ratio.is_some() || !zero(&s.height) || !zero(&s.min_height) {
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
        if b.style.is_floating() || b.style.is_out_of_flow() {
            return true;
        }
        match &b.kind {
            BoxKind::Text(t) => !preserves_space(&b.style) && t.chars().all(is_collapsible),
            BoxKind::Inline => {
                let e = self.edges(id, 0.0);
                e.bp_h() == 0.0 && e.margin[LEFT] == 0.0 && e.margin[RIGHT] == 0.0 && b.children.iter().all(|&c| self.inline_is_empty(c))
            }
            BoxKind::InlineContainer => b.children.iter().all(|&c| self.inline_is_empty(c)),
            _ => false,
        }
    }

    /// Whether an empty line is only there because an inline element starts or
    /// ends around a block.
    fn is_split_around(&self, id: BoxId) -> bool {
        let b = self.tree.get(id);
        b.kind == BoxKind::InlineContainer && self.inline_is_empty(id) && b.children.iter().any(|&c| self.tree.get(c).split.is_some())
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
    pub(crate) fn add_marker(&mut self, id: BoxId, c: &mut Contents, cw: f32, e: &Edges) {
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
        let small = crate::bullet(self.fonts.metrics(&ms.text).ascent);
        let image = image.and_then(|r| {
            let size = self.natural_size(id, &r).0?;
            Some(if self.is_loose(&r) { (r, (small, small)) } else { (r, size) })
        });
        let painted = marker.gradient.as_ref().map(|_| (Replaced::Image { url: crate::boxes::PAINTED.into(), alt: "".into() }, (small, small)));
        let image = image.or(painted);
        let mut f = match &marker.content {
            _ if image.is_some() => {
                let (r, (w, h)) = image.expect("just looked");
                let mut style = ComputedStyle::inherit_from(ms);
                style.display = Display::Inline;
                if let Some(i) = &marker.gradient {
                    crate::boxes::paint_with(&mut style, i);
                }
                let mut f = Fragment::new(Rc::new(style), None, w, h);
                f.of = b.node.map(|n| (n, rustium_css::selector::PseudoElement::Marker));
                (f.x, f.y) = (-w - if ms.has_content() { 0.0 } else { 7.0 }, baseline - h);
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
                f.of = b.node.map(|n| (n, rustium_css::selector::PseudoElement::Marker));
                (f.x, f.y) = (-shaped.width, baseline - m.ascent);
                f.kind = FragmentKind::Text(TextRun {
                    ink: shaped.width,
                    glyphs: (&shaped.glyphs[..]).into(),
                    rtl: ms.text.rtl,
                    font_size: ms.text.font_size,
                    baseline: self.fonts.metrics(&ms.text).ascent,
                    decorations: Vec::new(),
                    marks: None,
                });
                f
            }
        };
        // It is outside of the borders.
        f.x = if b.style.text.rtl { cw - f.x - f.w + e.bp(RIGHT) } else { f.x - e.bp(LEFT) };
        if c.first_baseline.is_none() {
            c.height = c.height.max(self.line_height(&b.style));
            c.first_baseline = Some(baseline);
        }
        // What is in the item goes over it.
        c.children.insert(0, f);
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
