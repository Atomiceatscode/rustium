//! Scroll anchoring: what somebody reads stays where it is on the screen when
//! something above it grows or shrinks.

use std::rc::Rc;

use rustium_css::style::{ComputedStyle, Display, Position};
use rustium_css::values::Cursor;
use rustium_dom::NodeId;
use rustium_layout::{Fragment, FragmentKind};
use rustium_paint::Rect;

use crate::core::Core;

/// What was held on to in a box that is scrolled.
pub(crate) struct Anchor {
    /// The page has no node.
    scroller: Option<NodeId>,
    node: NodeId,
    /// Which one of the boxes for that node.
    nth: usize,
    /// Where it started, on the axis that blocks are laid out along, from
    /// where the content starts.
    at: f32,
    /// The styles from it up to the scroller.
    styles: Vec<(NodeId, Rc<ComputedStyle>)>,
}

/// The way to a box in the tree.
struct Search<'a> {
    core: &'a Core,
    region: Rect,
    way: Vec<&'a Fragment>,
    first: Option<NodeId>,
}

fn is_on(s: &ComputedStyle) -> bool {
    !s.raw("overflow-anchor").is_some_and(|t| t.iter().any(|t| t.is_ident("none")))
}

/// Whether a box can move for other reasons than what is above it.
fn is_other(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    let sizes = |s: &ComputedStyle| [&s.width, &s.height, &s.min_width, &s.min_height, &s.max_width, &s.max_height].map(Clone::clone);
    a.margin != b.margin
        || a.padding != b.padding
        || a.position != b.position
        || a.position != Position::Static && a.inset != b.inset
        || sizes(a) != sizes(b)
        || a.transform != b.transform
        || is_on(a) != is_on(b)
}

/// The start of a box on the axis that blocks are laid out along: whether
/// that goes sideways, and whether it is the far side.
fn axis(s: &ComputedStyle) -> (bool, bool) {
    let side = s.text.course().block_sides()[0];
    (side % 2 == 1, matches!(side, 1 | 2))
}

fn start(f: &Fragment, x: f32, y: f32, (flat, back): (bool, bool)) -> f32 {
    match (flat, back) {
        (false, _) => y,
        (true, false) => x,
        (true, true) => x + f.w,
    }
}

/// The box with everything that hangs out of it.
fn bounds(f: &Fragment, x: f32, y: f32) -> Rect {
    let mut r = Rect::new(x, y, f.w, f.h);
    if !f.style.is_scroll_container() && !f.style.skipped {
        for c in f.children.iter().filter(|c| !c.fixed) {
            let b = bounds(c, x + c.x, y + c.y);
            if b.w() > 0.0 && b.h() > 0.0 {
                r = if r.w() > 0.0 && r.h() > 0.0 { Rect { x0: r.x0.min(b.x0), y0: r.y0.min(b.y0), x1: r.x1.max(b.x1), y1: r.y1.max(b.y1) } } else { b };
            }
        }
    }
    r
}

impl<'a> Search<'a> {
    fn pick(&mut self, f: &'a Fragment, x: f32, y: f32) -> bool {
        let s = &f.style;
        if f.fixed || s.position == Position::Sticky || !is_on(s) && f.node.is_some() {
            return false;
        }
        let r = &self.region;
        let touches = |b: &Rect| b.x0 < r.x1 && b.x1 > r.x0 && b.y0 < r.y1 && b.y1 > r.y0 && b.w() > 0.0 && b.h() > 0.0;
        let own = Rect::new(x, y, f.w, f.h);
        let b = if touches(&own) && r.y0 <= own.y0 && r.x0 <= own.x0 && r.x1 >= own.x1 && r.y1 >= own.y1 { own } else { bounds(f, x, y) };
        if !touches(&b) {
            return false;
        }
        let whole = b.x0 >= r.x0 && b.x1 <= r.x1 && b.y0 >= r.y0 && b.y1 <= r.y1;
        let can = f.node.is_some() && !matches!(f.kind, FragmentKind::Inline { .. });
        self.way.push(f);
        if whole && can {
            return true;
        }
        if !s.skipped {
            let (dx, dy) = f.node.filter(|_| s.is_scroll_container()).and_then(|n| self.core.scroll.elements.get(&n).copied()).unwrap_or_default();
            for c in &f.children {
                if self.pick(c, x + c.x - dx, y + c.y - dy) {
                    return true;
                }
            }
        }
        if can {
            return true;
        }
        self.way.pop();
        false
    }
    /// The way to a certain box.
    fn find(&mut self, f: &'a Fragment, node: NodeId, nth: &mut usize) -> bool {
        self.way.push(f);
        if f.node == Some(node) {
            if *nth == 0 {
                return true;
            }
            *nth -= 1;
        }
        for c in &f.children {
            if self.find(c, node, nth) {
                return true;
            }
        }
        self.way.pop();
        false
    }
    /// Where the box at the end of the way is.
    fn place(&self) -> (f32, f32) {
        let mut at = (0.0, 0.0);
        for (i, f) in self.way.iter().enumerate().skip(1) {
            let up = self.way[i - 1];
            let by = up.node.filter(|_| i > 1 && up.style.is_scroll_container()).and_then(|n| self.core.scroll.elements.get(&n).copied()).unwrap_or_default();
            at = (at.0 + f.x - by.0, at.1 + f.y - by.1);
        }
        at
    }
    fn reset(&mut self) {
        self.way.clear();
    }
}

/// How often a node has had a box before the one at the end of the way.
fn before(top: &Fragment, node: NodeId, last: &Fragment, n: &mut usize) -> bool {
    if std::ptr::eq(top, last) {
        return true;
    }
    *n += (top.node == Some(node)) as usize;
    top.children.iter().any(|c| before(c, node, last, n))
}

fn find_scroller(f: &Fragment, n: NodeId) -> Option<&Fragment> {
    if f.node == Some(n) && matches!(f.kind, FragmentKind::Box) {
        return Some(f);
    }
    f.children.iter().find_map(|c| find_scroller(c, n))
}

impl Core {
    /// Chooses what to hold on to, before the page is laid out again.
    pub(crate) fn drop_anchors(&self) -> Vec<Anchor> {
        let Some(l) = &self.layout else { return Vec::new() };
        if self.seek_fragment {
            return Vec::new();
        }
        let mut of: Vec<(Option<NodeId>, (f32, f32))> = self.scroll.elements.iter().filter(|e| *e.1 != (0.0, 0.0)).map(|(n, at)| (Some(*n), *at)).collect();
        // Inner ones first.
        of.sort_by_key(|e| std::cmp::Reverse(e.0.map_or(0, |n| std::iter::successors(Some(n), |&n| self.doc.flat_parent(n)).count())));
        if self.scroll.page != (0.0, 0.0) {
            of.push((None, self.scroll.page));
        }
        if of.is_empty() {
            return Vec::new();
        }
        // Boxes that leave the flow or come back to it move what is around
        // them in ways that nothing should make up for.
        let mut turned = Vec::new();
        self.turned(l, &mut turned);
        let around = |n: &Option<NodeId>| turned.iter().any(|&t| n.is_none_or(|n| std::iter::successors(self.doc.flat_parent(t), |&p| self.doc.flat_parent(p)).any(|p| p == n)));
        of.into_iter().filter(|(n, _)| !around(n)).filter_map(|(n, at)| self.anchor(l, n, at)).collect()
    }

    fn turned(&self, f: &Fragment, out: &mut Vec<NodeId>) {
        let is_out = |s: &ComputedStyle| matches!(s.position, Position::Absolute | Position::Fixed);
        if let Some(n) = f.node {
            let new = self.styles.get(n).filter(|s| s.display != Display::None);
            if new.is_some_and(|s| is_out(s) != is_out(&f.style)) {
                out.push(n);
            }
        }
        f.children.iter().for_each(|c| self.turned(c, out));
    }

    fn anchor(&self, l: &Fragment, scroller: Option<NodeId>, at: (f32, f32)) -> Option<Anchor> {
        let top = match scroller {
            Some(n) => find_scroller(l, n)?,
            None => l,
        };
        let s = &top.style;
        let way = axis(s);
        if (if way.0 { at.0 } else { at.1 }) == 0.0 || !is_on(s) || scroller.is_some() && !s.is_scroll_container() || self.is_gliding(scroller) {
            return None;
        }
        let mut r = match scroller {
            Some(_) => {
                let side = |i: usize| s.border(i) + top.bars[i];
                Rect { x0: side(3), y0: side(0), x1: top.w - side(1), y1: top.h - side(2) }
            }
            None => Rect::new(0.0, 0.0, self.port().0, self.port().1),
        };
        let pad = |side: &str, whole: f32| s.raw(&format!("scroll-padding-{side}")).and_then(|t| Cursor::new(t, Default::default()).lp()).map_or(0.0, |l| l.resolve(whole));
        let (w, h) = (r.w(), r.h());
        r = Rect { x0: r.x0 + pad("left", w), y0: r.y0 + pad("top", h), x1: r.x1 - pad("right", w), y1: r.y1 - pad("bottom", h) };
        let region = Rect { x0: r.x0 + at.0, y0: r.y0 + at.1, x1: r.x1 + at.0, y1: r.y1 + at.1 };
        let mut search = Search { core: self, region, way: Vec::new(), first: self.focused };
        let mut found = false;
        // What somebody types into comes first.
        if let Some(n) = search.first.take().filter(|&n| scroller != Some(n) && crate::interact::is_editable(self, n)) {
            found = search.find(top, n, &mut 0) && search.way.iter().skip(1).all(|f| is_on(&f.style) && !f.fixed && f.style.position != Position::Sticky) && {
                let (x, y) = search.place();
                let (f, r) = (search.way[search.way.len() - 1], &search.region);
                x < r.x1 && x + f.w > r.x0 && y < r.y1 && y + f.h > r.y0
            };
        }
        if !found {
            search.reset();
            search.way.push(top);
            found = top.children.iter().any(|c| search.pick(c, c.x, c.y));
        }
        if !found {
            return None;
        }
        let f = *search.way.last()?;
        let (x, y) = search.place();
        let node = f.node?;
        let mut nth = 0;
        before(top, node, f, &mut nth);
        let styles = search.way.iter().filter_map(|f| Some((f.node?, f.style.clone()))).collect();
        Some(Anchor { scroller, node, nth, at: start(f, x, y, way) - if way.1 { top.w } else { 0.0 }, styles })
    }

    /// Scrolls so that what was held on to is where it was.
    pub(crate) fn weigh_anchors(&mut self, anchors: Vec<Anchor>) {
        for a in anchors {
            let Some(l) = &self.layout else { return };
            let top = match a.scroller {
                Some(n) => find_scroller(l, n),
                None => Some(l),
            };
            let Some(top) = top.filter(|t| is_on(&t.style)) else { continue };
            let mut search = Search { core: self, region: Rect::new(0.0, 0.0, 0.0, 0.0), way: Vec::new(), first: None };
            if !search.find(top, a.node, &mut { a.nth }) {
                continue;
            }
            let own = |n: NodeId| search.way.iter().find(|f| f.node == Some(n)).map(|f| &f.style);
            if a.styles.iter().any(|(n, s)| own(*n).is_none_or(|o| !Rc::ptr_eq(o, s) && is_other(s, o))) {
                continue;
            }
            let way = axis(&top.style);
            let (x, y) = search.place();
            let now = start(search.way[search.way.len() - 1], x, y, way) - if way.1 { top.w } else { 0.0 };
            let by = now - a.at;
            if by.abs() < 0.01 {
                continue;
            }
            let (dx, dy) = if way.0 { (by, 0.0) } else { (0.0, by) };
            match a.scroller {
                Some(n) => {
                    let r = rustium_paint::scroll_range(top);
                    let old = self.scroll.elements.get(&n).copied().unwrap_or_default();
                    let new = ((old.0 + dx).clamp(r.x0, r.x1), (old.1 + dy).clamp(r.y0, r.y1));
                    if new != old {
                        self.scroll.elements.insert(n, new);
                        self.scrolled(Some(n));
                    }
                }
                None => {
                    let r = self.scroll_range();
                    let old = self.scroll.page;
                    let new = ((old.0 + dx).clamp(r.x0, r.x1), (old.1 + dy).clamp(r.y0, r.y1));
                    if new != old {
                        self.scroll.page = new;
                        self.scrolled(None);
                    }
                }
            }
        }
    }
}
