//! Boxes that stay in sight while what they are in scrolls (CSS Positioned
//! Layout 3, "Sticky positioning").

use crate::anchor::in_frame;
use crate::*;
use rustium_css::flow::Turn;

/// How far everything is scrolled, in the frame that is looked at.
struct Scrolls<'a> {
    all: &'a HashMap<NodeId, (f32, f32)>,
    into: Turn,
}

impl Scrolls<'_> {
    fn of(&self, f: &Fragment) -> (f32, f32) {
        in_frame(self.into, f.node.and_then(|n| self.all.get(&n)).copied().unwrap_or_default())
    }
}

/// What a sticky box has around it, in coordinates of the page as if nothing
/// was scrolled.
#[derive(Clone, Copy)]
struct Around {
    /// What can be seen of the nearest scroll container.
    port: [f32; 4],
    /// The content of the containing block, which is not left.
    block: [f32; 4],
}

/// Whether some sticky box is not in its own place.
pub(crate) fn is_stuck(f: &Fragment) -> bool {
    f.has(marks::STUCK)
}
/// Moves all sticky boxes to their own places.
pub(crate) fn put_back(f: &mut Fragment) {
    (f.x, f.y) = (f.x - f.stuck.0, f.y - f.stuck.1);
    f.stuck = (0.0, 0.0);
    for l in [&mut f.children, &mut f.foreign] {
        if l.has(marks::STUCK) {
            l.iter_mut().for_each(put_back);
        }
    }
}

/// Moves all sticky boxes to where they are with this scrolling. Returns
/// whether there are any. `into` turns the page into the frame that this is
/// laid out in, and `view` is the size of the viewport there.
pub fn stick(page: &mut Fragment, into: Turn, scrolls: &HashMap<NodeId, (f32, f32)>, scroll: (f32, f32), view: (f32, f32)) -> bool {
    let scroll = in_frame(into, scroll);
    let scrolls = &Scrolls { all: scrolls, into };
    if !has_sticky(page) {
        return false;
    }
    let port = [scroll.0, scroll.1, scroll.0 + view.0, scroll.1 + view.1];
    let block = [0.0, 0.0, page.w, page.h];
    for f in &mut page.children {
        let port = if f.fixed { [0.0, 0.0, view.0, view.1] } else { port };
        walk(f, (0.0, 0.0), Around { port, block }, scrolls, page.style.text.rtl);
    }
    true
}

/// The same for what is in a box, as far as other boxes are laid out by it.
pub(crate) fn stick_inside(f: &mut Fragment, into: Turn, scrolls: &HashMap<NodeId, (f32, f32)>) {
    let scrolls = &Scrolls { all: scrolls, into };
    if !has_sticky(f) {
        return;
    }
    let open = [f32::NEG_INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::INFINITY];
    let around = inside(f, (0.0, 0.0), Around { port: open, block: open }, scrolls);
    let rtl = f.style.text.rtl;
    for c in &mut f.children {
        walk(c, (0.0, 0.0), around, scrolls, rtl);
    }
}

fn walk(f: &mut Fragment, at: (f32, f32), around: Around, scrolls: &Scrolls, rtl: bool) {
    if matches!(f.kind, FragmentKind::Text(_) | FragmentKind::Shape(_)) {
        return;
    }
    if f.style.position == Position::Sticky {
        f.x -= f.stuck.0;
        f.y -= f.stuck.1;
        f.stuck = (shift(f, 0, at.0 + f.x, &around, rtl), shift(f, 1, at.1 + f.y, &around, false));
        f.x += f.stuck.0;
        f.y += f.stuck.1;
    }
    if !f.children.has(marks::STICKY) {
        return;
    }
    let at = (at.0 + f.x, at.1 + f.y);
    let inner = inside(f, at, around, scrolls);
    let rtl = if f.style.display.is_inline_box() { rtl } else { f.style.text.rtl };
    for c in &mut f.children {
        walk(c, at, inner, scrolls, rtl);
    }
}

/// What the children of a box have around them.
fn inside(f: &Fragment, (x, y): (f32, f32), mut around: Around, scrolls: &Scrolls) -> Around {
    use Display::*;
    let is_part = matches!(f.style.display, Contents | TableRow | TableHeaderGroup | TableRowGroup | TableFooterGroup);
    // Anonymous blocks are not what positions are about.
    let is_anonymous = f.node.is_none() && f.style.display == Block;
    if is_part || is_anonymous || !matches!(f.kind, FragmentKind::Box) {
        return around;
    }
    let b = |i: usize| f.style.border(i);
    let p = [x + b(LEFT) + f.bars[LEFT], y + b(TOP) + f.bars[TOP], x + f.w - b(RIGHT) - f.bars[RIGHT], y + f.h - b(BOTTOM) - f.bars[BOTTOM]];
    let pad = [f.padding[LEFT], f.padding[TOP], f.padding[RIGHT], f.padding[BOTTOM]];
    around.block = [p[0] + pad[0], p[1] + pad[1], p[2] - pad[2], p[3] - pad[3]];
    if f.style.is_scroll_container() {
        let (dx, dy) = scrolls.of(f);
        around.port = [p[0] + dx, p[1] + dy, p[2] + dx, p[3] + dy];
        // The block is all there is to scroll to.
        let mut all = around.block;
        for c in f.children.iter().filter(|c| !c.style.is_out_of_flow()) {
            let m = c.margin;
            let (cx, cy) = (x + c.x - c.stuck.0, y + c.y - c.stuck.1);
            extend(&mut all, [cx - m[LEFT], cy - m[TOP], cx + c.w + m[RIGHT], cy + c.h + m[BOTTOM]]);
        }
        let mut deep = p;
        reach(f, (x, y), &mut deep);
        extend(&mut all, std::array::from_fn(|i| if i < 2 { deep[i] + pad[i] } else { deep[i] - pad[i] }));
        around.block = all;
    }
    around
}

/// A sticky box on the way to another one, where it is without scrolling.
pub struct Step<'a> {
    of: &'a Fragment,
    at: (f32, f32),
    around: Around,
    rtl: bool,
}

impl Step<'_> {
    /// How far it moves along an axis when that is scrolled by some amount
    /// and what it is in has moved already.
    pub fn shift(&self, axis: usize, scroll: f32, moved: f32) -> f32 {
        let Around { mut port, block } = self.around;
        port[axis] += scroll - moved;
        port[axis + 2] += scroll - moved;
        shift(self.of, axis, [self.at.0, self.at.1][axis], &Around { port, block }, self.rtl)
    }
}

/// The sticky boxes around some box and itself, as far as the same thing
/// scrolls them.
pub fn steps<'a>(page: &'a Fragment, is: &dyn Fn(&Fragment) -> bool, view: (f32, f32)) -> Vec<Step<'a>> {
    fn visit<'a>(f: &'a Fragment, is: &dyn Fn(&Fragment) -> bool, at: (f32, f32), around: Around, rtl: bool, out: &mut Vec<Step<'a>>) -> bool {
        if matches!(f.kind, FragmentKind::Text(_) | FragmentKind::Shape(_)) {
            return false;
        }
        let at = (at.0 + f.x - f.stuck.0, at.1 + f.y - f.stuck.1);
        let before = out.len();
        if f.style.position == Position::Sticky {
            out.push(Step { of: f, at, around, rtl });
        }
        if is(f) {
            return true;
        }
        let mut inner = inside(f, at, around, &Scrolls { all: &HashMap::default(), into: Turn::default() });
        if f.style.is_scroll_container() && matches!(f.kind, FragmentKind::Box) {
            // From here on something else scrolls.
            let start = out.len();
            let hit = f.children.iter().any(|c| visit(c, is, at, inner, f.style.text.rtl, out));
            if hit {
                out.drain(before..start);
            } else {
                out.truncate(before);
            }
            return hit;
        }
        if f.style.position == Position::Fixed {
            inner.port = [f32::NEG_INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::INFINITY];
        }
        let rtl = if f.style.display.is_inline_box() { rtl } else { f.style.text.rtl };
        let hit = f.children.iter().any(|c| visit(c, is, at, inner, rtl, out));
        if !hit {
            out.truncate(before);
        }
        hit
    }
    let mut out = Vec::new();
    if has_sticky(page) {
        let around = Around { port: [0.0, 0.0, view.0, view.1], block: [0.0, 0.0, page.w, page.h] };
        page.children.iter().any(|c| visit(c, is, (0.0, 0.0), around, page.style.text.rtl, &mut out));
    }
    out
}

fn extend(all: &mut [f32; 4], e: [f32; 4]) {
    for i in 0..4 {
        all[i] = if i < 2 { all[i].min(e[i]) } else { all[i].max(e[i]) };
    }
}

/// How far the contents of a box go.
fn reach(f: &Fragment, (x, y): (f32, f32), all: &mut [f32; 4]) {
    for c in f.children.iter().filter(|c| !c.fixed) {
        let (cx, cy) = (x + c.x - c.stuck.0, y + c.y - c.stuck.1);
        extend(all, [cx, cy, cx + c.w, cy + c.h]);
        if !c.style.clips() {
            reach(c, (cx, cy), all);
        }
    }
}

fn has_sticky(f: &Fragment) -> bool {
    f.has(marks::STICKY)
}

/// How far a box has to move along an axis, given where it is.
fn shift(f: &Fragment, axis: usize, at: f32, around: &Around, rtl: bool) -> f32 {
    let (lo, hi) = (around.port[axis], around.port[axis + 2]);
    if !lo.is_finite() || !hi.is_finite() {
        return 0.0;
    }
    let (first, last) = if axis == 0 { (LEFT, RIGHT) } else { (TOP, BOTTOM) };
    let len = if axis == 0 { f.w } else { f.h };
    let inset = |i: usize| definite(&f.style.inset[i], Some(hi - lo));
    let (mut start, mut end) = (inset(first).map(|v| lo + v), inset(last).map(|v| hi - v));
    // What does not fit between both edges gives up the one it ends at.
    if let (Some(a), Some(z)) = (&mut start, &mut end) {
        if *z - *a < len {
            if rtl { *a = *z - len } else { *z = *a + len }
        }
    }
    let (from, to) = (around.block[axis], around.block[axis + 2]);
    let before = (at - f.margin[first] - from).max(0.0);
    let after = (to - at - len - f.margin[last]).max(0.0);
    let back = end.map_or(0.0, |z| (at + len - z).clamp(0.0, before));
    let on = start.map_or(0.0, |a| (a - at).clamp(0.0, after));
    if on > 0.0 { on } else { -back }
}
