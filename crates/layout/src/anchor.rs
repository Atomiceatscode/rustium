//! Boxes that are placed by others (CSS Anchor Positioning 1).

use crate::boxes::*;
use crate::*;
use rustium_css::flow::Turn;
use rustium_css::math::{Anchored, Part};
use rustium_css::tries::Span;
use rustium_css::tokenizer::Token;

/// An element that others can be placed by.
#[derive(Clone, Debug)]
struct Anchor {
    node: Option<NodeId>,
    names: Vec<Rc<str>>,
    /// The edges, relative to what the search began at, as if nothing was scrolled.
    edges: [f32; 4],
    /// How far it is scrolled in there, and what with.
    moved: Moved,
    /// Whether any of it can be seen in there.
    seen: bool,
}

/// What boxes are seen through: the edges, and whether nothing is seen at all.
#[derive(Clone, Copy)]
struct Window {
    edges: [f32; 4],
    shut: bool,
}

const IDENTITY: Space = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

impl Window {
    const OPEN: Window = Window { edges: [f32::NEG_INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::INFINITY], shut: false };

    fn shows(&self, r: [f32; 4]) -> bool {
        // Boxes without a size are somewhere too.
        let along = |i: usize| {
            let (a, z) = (r[i].max(self.edges[i]), r[i + 2].min(self.edges[i + 2]));
            a < z || a == z && r[i] == r[i + 2]
        };
        !self.shut && along(0) && along(1)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Moved {
    by: (f32, f32),
    scroller: Option<NodeId>,
    /// It stays where it is when the page scrolls.
    fixed: bool,
}

impl Moved {
    /// Where something is with all the scrolling.
    fn seen_at(&self, r: [f32; 4]) -> [f32; 4] {
        [r[0] - self.by.0, r[1] - self.by.1, r[2] - self.by.0, r[3] - self.by.1]
    }
}

/// An anchor that has been found for a box.
#[derive(Clone, Copy)]
struct Found {
    edges: [f32; 4],
    moved: Moved,
    seen: bool,
}

/// The boxes laid out so far in what positioned boxes are in.
#[derive(Default)]
pub(crate) struct Anchors {
    all: Vec<Anchor>,
    /// From the page to the frame that this is laid out in.
    turn: Turn,
}

/// What a style asks of layout: names after `anchor-name`, for one.
fn words(s: &ComputedStyle, name: &str) -> Vec<Rc<str>> {
    let idents = |v: &Rc<[Token]>| v.iter().filter_map(|t| if let Token::Ident(i) = t { Some(i.clone()) } else { None }).collect();
    s.raw(name).map(idents).unwrap_or_default()
}

/// Whether the place of a box can depend on another one.
pub fn is_anchored(s: &ComputedStyle) -> bool {
    s.tries.is_some()
        || s.inset.iter().chain(&s.margin).chain([&s.width, &s.height, &s.min_width, &s.min_height, &s.max_width, &s.max_height]).any(Size::has_anchor)
        || s.align_self.to == Align::AnchorCenter
        || s.justify_self.to == Align::AnchorCenter
        || !s.raw.is_empty() && (s.raw("position-area").is_some() || s.raw("position-anchor").is_some() || s.raw("position-visibility").is_some())
}

impl Anchors {
    pub fn new(turn: Turn) -> Anchors {
        Anchors { all: Vec::new(), turn }
    }
    /// Adds what is in a fragment.
    pub fn add(&mut self, f: &Fragment, wanted: &dyn Fn(&Fragment) -> bool, bars: &Scrollbars) {
        self.collect(f, (0.0, 0.0), Moved { fixed: f.fixed, ..Default::default() }, Window::OPEN, None, wanted, bars);
    }
    /// `at` is where the container of the fragment is.
    #[allow(clippy::too_many_arguments)]
    fn collect(&mut self, f: &Fragment, at: (f32, f32), moved: Moved, through: Window, space: Option<Space>, wanted: &dyn Fn(&Fragment) -> bool, bars: &Scrollbars) {
        let (x, y) = (at.0 + f.x, at.1 + f.y);
        let is_box = !matches!(f.kind, FragmentKind::Text(_) | FragmentKind::Shape(_));
        // Transforms are only known about for what is laid out as on the page.
        let spaces = bars.spaces.as_ref().filter(|_| self.turn == Turn::default());
        let (space, below) = match spaces {
            Some(s) if is_box && (space.is_some() || f.style.is_transformed()) && !matches!(f.kind, FragmentKind::Inline { .. }) => {
                let (own, below) = (s.enter)(&f.style, [x, y, x + f.w, y + f.h], &space.unwrap_or(IDENTITY));
                (Some(own), Some(below))
            }
            _ => (space, space),
        };
        let seen_as = |e: [f32; 4]| match (spaces, &space) {
            (Some(s), Some(m)) => (s.bounds)(m, e),
            _ => e,
        };
        let through = Window { shut: through.shut || f.hidden, ..through };
        if !matches!(f.kind, FragmentKind::Text(_)) && (!f.style.raw.is_empty() || f.node.is_some()) {
            let names = if f.style.raw.is_empty() { Vec::new() } else { words(&f.style, "anchor-name") };
            let names: Vec<_> = names.into_iter().filter(|n| n.starts_with("--")).collect();
            if !names.is_empty() || wanted(f) {
                let edges = seen_as([x, y, x + f.w, y + f.h]);
                let seen = f.style.text.visible && through.shows(moved.seen_at(edges));
                // The pieces of an element on different lines are one.
                match self.all.iter_mut().find(|a| a.node.is_some() && a.node == f.node && !a.names.is_empty() == !names.is_empty()) {
                    Some(a) => {
                        let e = a.edges;
                        a.edges = [e[0].min(edges[0]), e[1].min(edges[1]), e[2].max(edges[2]), e[3].max(edges[3])];
                        a.seen |= seen;
                    }
                    None => self.all.push(Anchor { node: f.node, names, edges, moved, seen }),
                }
            }
        }
        let mut inside = moved;
        let mut window = through;
        if f.style.clips() && !matches!(f.kind, FragmentKind::Inline { .. } | FragmentKind::Text(_)) {
            let b = |i: usize| f.style.border(i);
            let own = moved.seen_at(seen_as([x + b(LEFT) + f.bars[LEFT], y + b(TOP) + f.bars[TOP], x + f.w - b(RIGHT) - f.bars[RIGHT], y + f.h - b(BOTTOM) - f.bars[BOTTOM]]));
            for i in 0..4 {
                window.edges[i] = if i < 2 { window.edges[i].max(own[i]) } else { window.edges[i].min(own[i]) };
            }
        }
        if let Some(n) = f.node.filter(|_| f.style.is_scroll_container() && matches!(f.kind, FragmentKind::Box)) {
            let (dx, dy) = in_frame(self.turn, bars.scrolls.get(&n).copied().unwrap_or_default());
            let (from, to) = (seen_as([0.0; 4]), seen_as([dx, dy, dx, dy]));
            let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
            inside.by = (moved.by.0 + dx, moved.by.1 + dy);
            inside.scroller = Some(n);
        }
        for c in &f.children {
            self.collect(c, (x, y), inside, window, below, wanted, bars);
        }
    }
}

/// The two parts of `position-area`, across and down.
fn area_of(s: &ComputedStyle, sides: &Sides) -> Option<[Span; 2]> {
    let v = words(s, "position-area");
    rustium_css::tries::area(&v, &|i| sides.physical(i), sides.starts, sides.own).map(|a| a.map(|s| s.unwrap_or(Span::All)))
}

fn opposite(side: usize) -> usize {
    (side + 2) % 4
}

/// The directions that matter for a box, as sides in the frame it is in.
struct Sides {
    /// From the page to the frame.
    into: Turn,
    /// Where lines and blocks start in what the box is positioned against.
    starts: [usize; 2],
    /// The same for the box itself.
    own: [usize; 2],
}

impl Sides {
    fn new(s: &ComputedStyle, rtl: bool) -> Sides {
        let into = s.turn.inverse();
        let c = s.text.course();
        Sides {
            into,
            starts: [if rtl { RIGHT } else { LEFT }, TOP],
            own: [into.side(c.inline_sides()[0]), into.side(c.block_sides()[0])],
        }
    }
    fn physical(&self, side: usize) -> usize {
        self.into.side(side)
    }
}

/// A distance on the page as it is in a frame.
pub(crate) fn in_frame(into: Turn, by: (f32, f32)) -> (f32, f32) {
    let (x, y) = into.size(by);
    (if into.flip_x { -x } else { x }, if into.flip_y { -y } else { y })
}

/// Everything that is known when a box is about to be placed.
pub(crate) struct Scene<'a> {
    pub anchors: &'a Anchors,
    /// What it is positioned against.
    pub around: [f32; 4],
    pub rtl: bool,
    /// For what is positioned against the whole page, whether it is fixed.
    pub page: Option<bool>,
}

impl Layouter<'_> {
    /// Whether an element can be used by another one, for `anchor-scope`.
    fn sees_anchor(&self, from: Option<NodeId>, a: &Anchor, name: &str) -> bool {
        let Some(mut n) = a.node else { return true };
        let is_inside = |e: NodeId| {
            let mut at = from;
            while let Some(f) = at {
                if f == e {
                    return true;
                }
                at = self.doc.composed_parent(f);
            }
            false
        };
        loop {
            if let Some(s) = self.styles.get(n).filter(|s| !s.raw.is_empty()) {
                let scope = words(s, "anchor-scope");
                if scope.iter().any(|w| &**w == "all" || &**w == name) && !is_inside(n) {
                    return false;
                }
            }
            match self.doc.composed_parent(n) {
                Some(p) => n = p,
                None => return true,
            }
        }
    }

    /// An anchor as a box sees it, which can scroll with the page itself.
    fn found(&self, a: &Anchor, scene: &Scene) -> Found {
        let mut moved = a.moved;
        if let Some(fixed) = scene.page.filter(|f| *f != moved.fixed) {
            let by = in_frame(scene.anchors.turn, self.bars.page_scroll);
            let sign = if fixed { 1.0 } else { -1.0 };
            moved.by = (moved.by.0 + by.0 * sign, moved.by.1 + by.1 * sign);
            moved.scroller = moved.scroller.or(Some(self.doc.page));
        }
        Found { edges: a.edges, moved, seen: a.seen }
    }

    pub(crate) fn has_anchor(&self, id: BoxId, scene: &Scene) -> bool {
        self.default_anchor(id, self.style(id), scene).is_some()
    }

    fn find_anchor(&self, id: BoxId, name: &str, scene: &Scene) -> Option<Found> {
        let from = self.tree.get(id).node;
        scene.anchors.all.iter().rev().find(|a| a.names.iter().any(|n| &**n == name) && (a.node != from || from.is_none()) && self.sees_anchor(from, a, name)).map(|a| self.found(a, scene))
    }

    /// The anchor that is meant where none is named.
    fn default_anchor(&self, id: BoxId, s: &ComputedStyle, scene: &Scene) -> Option<Found> {
        let v = words(s, "position-anchor");
        let name = v.first().map_or("normal", |n| &**n);
        if name.starts_with("--") {
            return self.find_anchor(id, name, scene);
        }
        if name.eq_ignore_ascii_case("none") {
            return None;
        }
        // Pseudo-elements belong to their element.
        let b = self.tree.get(id);
        let of = b.of.map(|o| o.0).filter(|_| b.node.is_none()).or_else(|| self.bars.implicit.get(&b.node?).copied())?;
        scene.anchors.all.iter().rev().find(|a| a.node == Some(of)).map(|a| self.found(a, scene))
    }

    /// Lays out a box that is placed by others. Returns it and which of the
    /// styles it can have was used.
    pub(crate) fn layout_anchored(&mut self, p: Pending, scene: &Scene) -> Fragment {
        let base = self.tree.get(p.id).style.clone();
        let of = {
            let b = self.tree.get(p.id);
            b.node.map(|n| (n, None)).or(b.of.map(|(n, p)| (n, Some(p))))
        };
        let fallbacks = base.raw("position-try-fallbacks").cloned().unwrap_or_else(|| Rc::new([]));
        let frame = self.tree.get(p.id).frame;
        let tries = base.tries.clone();
        let mut options = vec![base.clone()];
        // Which ones they are, zero being the style itself.
        let mut numbers = vec![0];
        for (i, t) in tries.iter().flat_map(|t| t.iter()) {
            options.push(if frame.is_none() { t.clone() } else { Rc::new(t.turned(frame)) });
            numbers.push(i + 1);
        }
        // The largest ones come first if that is asked for.
        let mut order: Vec<usize> = (0..options.len()).collect();
        let wanted = words(&base, "position-try-order");
        if let Some(w) = wanted.first().filter(|w| !w.eq_ignore_ascii_case("normal")) {
            let sides = Sides::new(&base, scene.rtl);
            let is_x = match &*w.to_ascii_lowercase() {
                "most-width" => !sides.into.swap,
                "most-height" => sides.into.swap,
                "most-inline-size" => true,
                _ => false,
            };
            let sizes: Vec<f32> = options
                .iter()
                .map(|o| {
                    let (s, cb) = self.settle(p.id, o, scene);
                    let room = inner_edges(&s, cb);
                    if is_x { room[2] - room[0] } else { room[3] - room[1] }
                })
                .collect();
            order.sort_by(|a, b| sizes[*b].total_cmp(&sizes[*a]));
        }
        // A box stays as it is while it fits, and if nothing does.
        let kept = of.and_then(|o| self.bars.tried.get(&o)).filter(|t| t.0 == fallbacks).and_then(|t| numbers.iter().position(|n| *n == t.1));
        if let Some(k) = kept {
            order.retain(|&i| i != k);
            order.insert(0, k);
        }
        let mut first = None;
        let mut done = None;
        for &i in &order {
            let (style, cb) = self.settle(p.id, &options[i], scene);
            let (f, fits) = self.try_style(p, style.clone(), cb, scene);
            if fits {
                done = Some((i, f, style, cb));
                break;
            }
            if first.is_none() || i == 0 && kept.is_none() {
                first = Some((i, f, style, cb));
            }
        }
        let fits = done.is_some();
        let (i, mut f, style, cb) = done.or(first).expect("there is always the style itself");
        let anchor = self.default_anchor(p.id, &options[i], scene);
        let asked = words(&options[i], "position-visibility");
        f.hidden = if asked.is_empty() {
            anchor.is_some_and(|a| !a.seen)
        } else {
            asked.iter().any(|w| match &*w.to_ascii_lowercase() {
                "no-overflow" => !fits,
                "anchor-valid" | "anchors-valid" => anchor.is_none(),
                "anchor-visible" | "anchors-visible" => anchor.is_some_and(|a| !a.seen),
                _ => false,
            })
        };
        if let Some(of) = of {
            let (s, e) = (&style.style, self.edges(p.id, cb[2] - cb[0]));
            let page = Rc::new(ComputedStyle { justify_self: options[i].justify_self, align_self: options[i].align_self, ..(**s).clone() }.turned(s.turn.inverse()));
            let inset = std::array::from_fn(|k| definite(&s.inset[k], Some(if k % 2 == 1 { cb[2] - cb[0] } else { cb[3] - cb[1] })));
            self.placed.retain(|p| p.of != of);
            self.placed.push(Placed {
                of,
                inset: s.turn.sides(&inset),
                size: s.turn.size((f.w, f.h)),
                margin: s.turn.sides(&e.margin),
                padding: s.turn.sides(&e.padding),
                style: page,
                used: tries.is_some().then(|| (fallbacks, numbers[i])),
                fits: fits || kept == Some(i),
            });
        }
        f
    }

    /// Lays out a box with a settled style, and says whether it fits.
    fn try_style(&mut self, p: Pending, style: Settled, cb: [f32; 4], scene: &Scene) -> (Fragment, bool) {
        let Settled { style, centered, shift, .. } = style;
        let id = self.with_style(p.id, style);
        let (cbw, cbh) = ((cb[2] - cb[0]).max(0.0), (cb[3] - cb[1]).max(0.0));
        let s = self.style(id);
        if let BoxKind::Turned(inner) = self.tree.get(id).kind {
            let [_, top, _, bottom] = inner_edges_of(s, cbw, cbh);
            self.set_room(inner, Some((bottom - top).max(0.0)));
        }
        let mut f = self.layout_absolute(Pending { id, x: p.x - cb[0], y: p.y - cb[1], ..p }, cbw, cbh, scene.rtl);
        let e = self.edges(id, cbw);
        let room = inner_edges_of(s, cbw, cbh);
        let m = [e.margin[LEFT], e.margin[TOP], e.margin[RIGHT], e.margin[BOTTOM]];
        let mut fits = true;
        for axis in 0..2 {
            let (lo, hi) = (room[axis], room[axis + 2]);
            let len = if axis == 0 { f.w } else { f.h };
            let at = if axis == 0 { &mut f.x } else { &mut f.y };
            let (before, after) = (m[axis], m[axis + 2]);
            if let Some(c) = centered[axis] {
                let c = c - cb[axis];
                let start = c - (len + before + after) / 2.0;
                let full = len + before + after;
                *at = before + if shift[axis] == Some(false) { start } else if full > hi - lo { if shift[axis] == Some(true) { lo } else { start.min(lo).max(hi - full) } } else { start.clamp(lo, hi - full) };
            } else if shift[axis].is_none() && lo.is_finite() && hi.is_finite() {
                // What does not fit is moved to stay in the container, if it can.
                let (min, max) = (lo.min(scene.around[axis] - cb[axis]), hi.max(scene.around[axis + 2] - cb[axis]));
                let (a, z) = (*at - before, *at + len + after);
                if (a < lo - 0.01 || z > hi + 0.01) && z - a <= max - min {
                    *at += if a < min { min - a } else if z > max { max - z } else { 0.0 };
                }
            }
            let (a, z) = (*at - before, *at + len + after);
            fits &= a >= lo - 0.02 && z <= hi + 0.02;
        }
        f.x += cb[0];
        f.y += cb[1];
        (f, fits)
    }

    /// A box like another one with a style of its own.
    fn with_style(&mut self, id: BoxId, style: Rc<ComputedStyle>) -> BoxId {
        let mut b = self.tree.get(id).clone();
        b.intrinsic.set(None);
        if let BoxKind::Turned(inner) = b.kind {
            let mut i = self.tree.get(inner).clone();
            i.intrinsic.set(None);
            i.style = Rc::new(style.turned(style.turn.inverse().then(i.frame)));
            b.kind = BoxKind::Turned(self.tree.add(i));
        }
        b.style = style;
        self.tree.add(b)
    }

    /// Works out everything about anchors in a style. Also returns what the
    /// box is positioned against then.
    fn settle(&self, id: BoxId, s: &Rc<ComputedStyle>, scene: &Scene) -> (Settled, [f32; 4]) {
        let sides = Sides::new(s, scene.rtl);
        let anchor = self.default_anchor(id, s, scene);
        let mut cb = scene.around;
        let is_centered = |axis: usize| (if axis == 0 { s.justify_self } else { s.align_self }).to == Align::AnchorCenter;
        let has_area = anchor.is_some() && area_of(s, &sides).is_some();
        let find = |q: &Anchored| match &q.name {
            Some(n) => self.find_anchor(id, n, scene),
            None => anchor,
        };
        // A box follows its anchor where that scrolls, if anything on the
        // axis is about something that scrolls in the same way.
        let shift_by: [f32; 2] = anchor.map_or((0.0, 0.0), |a| a.moved.by).into();
        let follows: [f32; 2] = std::array::from_fn(|axis| {
            let Some(own) = anchor.filter(|_| shift_by[axis] != 0.0) else { return 0.0 };
            let mut on = has_area || is_centered(axis);
            for i in if axis == 0 { [LEFT, RIGHT] } else { [TOP, BOTTOM] } {
                s.inset[i].settled(&mut |q| {
                    on |= !q.is_size && find(q).is_some_and(|a| a.moved.scroller == own.moved.scroller);
                    Some(0.0)
                });
            }
            if on { shift_by[axis] } else { 0.0 }
        });
        let edges_of = |a: Found| -> [f32; 4] { std::array::from_fn(|i| a.edges[i] - follows[i % 2]) };
        let anchor = anchor.map(edges_of);
        let area = anchor.and_then(|a| Some((a, area_of(s, &sides)?)));
        let mut n = (**s).clone();
        let mut centered = [None; 2];
        let mut shift = [None; 2];
        if let Some((a, spans)) = area {
            for axis in 0..2 {
                let (lo, hi) = (cb[axis].min(a[axis]), cb[axis + 2].max(a[axis + 2]));
                let (from, to) = match spans[axis] {
                    Span::Start => (lo, a[axis]),
                    Span::Center => (a[axis], a[axis + 2]),
                    Span::End => (a[axis + 2], hi),
                    Span::ToStart => (lo, a[axis + 2]),
                    Span::ToEnd => (a[axis], hi),
                    Span::All | Span::Any => (lo, hi),
                };
                (cb[axis], cb[axis + 2]) = (from, to);
            }
        }
        // Where the edges that insets are measured from are by now.
        let edge = |side: usize| [cb[1], cb[2], cb[3], cb[0]][side];
        let place = |a: [f32; 4], side: usize| [a[1], a[2], a[3], a[0]][side];
        let of = |q: &Anchored| match &q.name {
            Some(n) => self.find_anchor(id, n, scene).map(edges_of),
            None => anchor,
        };
        let inset = |i: usize, q: &Anchored| -> Option<f32> {
            let a = of(q)?;
            let across = |s: usize| matches!(s, LEFT | RIGHT);
            let start_of = |l: [usize; 2]| l.into_iter().find(|s| across(*s) == across(i));
            let at = match &q.part {
                Part::Word(w) => match *w {
                    "inside" => place(a, i),
                    "outside" => place(a, opposite(i)),
                    "center" => (place(a, i) + place(a, opposite(i))) / 2.0,
                    "start" => place(a, start_of(sides.starts)?),
                    "end" => place(a, opposite(start_of(sides.starts)?)),
                    "self-start" => place(a, start_of(sides.own)?),
                    "self-end" => place(a, opposite(start_of(sides.own)?)),
                    w => {
                        let side = sides.physical(["top", "right", "bottom", "left"].iter().position(|s| *s == w)?);
                        if across(side) != across(i) {
                            return None;
                        }
                        place(a, side)
                    }
                },
                Part::Percent(p, _) => {
                    let start = start_of(sides.starts)?;
                    let part = p.resolve(1.0) as f32;
                    place(a, start) + (place(a, opposite(start)) - place(a, start)) * part
                }
                Part::Same => return None,
            };
            Some(if matches!(i, LEFT | TOP) { at - edge(i) } else { edge(i) - at })
        };
        let size = |down: bool, q: &Anchored| -> Option<f32> {
            let a = of(q)?;
            let own_swapped = matches!(sides.own[0], TOP | BOTTOM);
            let is_height = match &q.part {
                Part::Word("width") => sides.into.swap,
                Part::Word("height") => !sides.into.swap,
                Part::Word("inline") => false,
                Part::Word("block") => true,
                Part::Word("self-inline") => own_swapped,
                Part::Word("self-block") => !own_swapped,
                _ => down,
            };
            Some(if is_height { a[3] - a[1] } else { a[2] - a[0] })
        };
        for i in 0..4 {
            if n.inset[i].has_anchor() {
                n.inset[i] = n.inset[i].settled(&mut |q| if q.is_size { size(matches!(i, TOP | BOTTOM), q) } else { inset(i, q) }).unwrap_or(Size::Auto);
            }
            if n.margin[i].has_anchor() {
                n.margin[i] = n.margin[i].settled(&mut |q| size(matches!(i, TOP | BOTTOM), q)).unwrap_or(Size::Lp(Lp::ZERO));
            }
        }
        for (z, down) in [(&mut n.width, false), (&mut n.min_width, false), (&mut n.max_width, false), (&mut n.height, true), (&mut n.min_height, true), (&mut n.max_height, true)] {
            if z.has_anchor() {
                *z = z.settled(&mut |q| size(down, q)).unwrap_or(Size::Auto);
                if let Size::Lp(Lp::Linear { px, .. }) = z {
                    *px = px.max(0.0);
                }
            }
        }
        for axis in 0..2 {
            let (a, z) = if axis == 0 { (LEFT, RIGHT) } else { (TOP, BOTTOM) };
            let auto = [n.inset[a] == Size::Auto, n.inset[z] == Size::Auto];
            let to = if axis == 0 { &mut n.justify_self } else { &mut n.align_self };
            let is_center = to.to == Align::AnchorCenter && anchor.is_some();
            if area.is_none() && !is_center {
                if to.safe.is_some() || !matches!(to.to, Align::Normal | Align::Auto) {
                    shift[axis] = to.safe;
                } else {
                    // The usual alignment never moves anything.
                    shift[axis] = Some(false);
                }
                continue;
            }
            let normal = matches!(to.to, Align::Normal | Align::Auto);
            // Margins that are `auto` win.
            let free = [n.margin[a] == Size::Auto, n.margin[z] == Size::Auto];
            for i in [a, z] {
                if n.inset[i] == Size::Auto {
                    n.inset[i] = Size::Lp(Lp::ZERO);
                }
            }
            if free != [false; 2] && (area.is_some() || is_center) {
                if is_center {
                    for i in [a, z] {
                        if n.margin[i] == Size::Auto {
                            n.margin[i] = Size::Lp(Lp::ZERO);
                        }
                    }
                } else {
                    shift[axis] = Some(false);
                    continue;
                }
            }
            shift[axis] = to.safe;
            let middle = anchor.map(|r| (r[axis] + r[axis + 2]) / 2.0);
            let set = if is_center {
                centered[axis] = middle;
                Align::Start
            } else if normal {
                let toward = |low: bool| if low { Align::Start } else { Align::End };
                match (auto, area.map(|x| x.1[axis])) {
                    ([true, false], _) => toward(false),
                    ([false, true], _) => toward(true),
                    (_, Some(Span::Start | Span::ToStart)) => toward(false),
                    (_, Some(Span::End | Span::ToEnd)) => toward(true),
                    (_, Some(Span::Center)) => Align::Center,
                    _ => {
                        centered[axis] = middle;
                        Align::Start
                    }
                }
            } else {
                continue;
            };
            // Sides here are those of the frame, whatever way the text goes.
            let flipped = axis == 0 && scene.rtl;
            to.to = match (set, flipped) {
                (Align::Start, true) => Align::End,
                (Align::End, true) => Align::Start,
                (a, _) => a,
            };
            to.safe = None;
        }
        (Settled { style: Rc::new(n), centered, shift }, cb)
    }
}

#[derive(Clone)]
struct Settled {
    style: Rc<ComputedStyle>,
    /// What the box is centered on, if it is, across and down.
    centered: [Option<f32>; 2],
    /// `safe` or `unsafe`.
    shift: [Option<bool>; 2],
}

fn inner_edges(s: &Settled, cb: [f32; 4]) -> [f32; 4] {
    let r = inner_edges_of(&s.style, cb[2] - cb[0], cb[3] - cb[1]);
    [r[0] + cb[0], r[1] + cb[1], r[2] + cb[0], r[3] + cb[1]]
}

/// What the insets leave of the containing block.
fn inner_edges_of(s: &ComputedStyle, w: f32, h: f32) -> [f32; 4] {
    let side = |i: usize, basis: f32| definite(&s.inset[i], Some(basis)).unwrap_or(0.0);
    [side(LEFT, w), side(TOP, h), w - side(RIGHT, w), h - side(BOTTOM, h)]
}
