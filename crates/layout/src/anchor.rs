//! Boxes that are placed by others (CSS Anchor Positioning 1).

use crate::boxes::*;
use crate::*;
use rustium_css::flow::Turn;
use rustium_css::math::{Anchored, Part};
use rustium_css::tokenizer::Token;

/// An element that others can be placed by.
#[derive(Clone, Debug)]
struct Anchor {
    node: Option<NodeId>,
    names: Vec<Rc<str>>,
    /// The edges, relative to what the search began at.
    edges: [f32; 4],
}

/// The boxes laid out so far in what positioned boxes are in.
#[derive(Default)]
pub(crate) struct Anchors(Vec<Anchor>);

/// What a style asks of layout: names after `anchor-name`, for one.
fn words(s: &ComputedStyle, name: &str) -> Vec<Rc<str>> {
    let idents = |v: &Rc<[Token]>| v.iter().filter_map(|t| if let Token::Ident(i) = t { Some(i.clone()) } else { None }).collect();
    s.raw(name).map(idents).unwrap_or_default()
}

/// Whether the place of a box can depend on another one.
pub(crate) fn is_anchored(s: &ComputedStyle) -> bool {
    s.tries.is_some()
        || s.inset.iter().chain(&s.margin).chain([&s.width, &s.height, &s.min_width, &s.min_height, &s.max_width, &s.max_height]).any(Size::has_anchor)
        || s.align_self.to == Align::AnchorCenter
        || s.justify_self.to == Align::AnchorCenter
        || !s.raw.is_empty() && s.raw("position-area").is_some()
}

impl Anchors {
    /// Adds what is in a fragment. `at` is where the container of the fragment is.
    pub fn collect(&mut self, f: &Fragment, at: (f32, f32), wanted: &dyn Fn(&Fragment) -> bool, scrolls: &HashMap<NodeId, (f32, f32)>) {
        let (x, y) = (at.0 + f.x, at.1 + f.y);
        if !matches!(f.kind, FragmentKind::Text(_)) && (!f.style.raw.is_empty() || f.node.is_some()) {
            let names = if f.style.raw.is_empty() { Vec::new() } else { words(&f.style, "anchor-name") };
            let names: Vec<_> = names.into_iter().filter(|n| n.starts_with("--")).collect();
            if !names.is_empty() || wanted(f) {
                let edges = [x, y, x + f.w, y + f.h];
                // The pieces of an element on different lines are one.
                match self.0.iter_mut().find(|a| a.node.is_some() && a.node == f.node && !a.names.is_empty() == !names.is_empty()) {
                    Some(a) => {
                        let e = a.edges;
                        a.edges = [e[0].min(edges[0]), e[1].min(edges[1]), e[2].max(edges[2]), e[3].max(edges[3])];
                    }
                    None => self.0.push(Anchor { node: f.node, names, edges }),
                }
            }
        }
        let moved = f.node.filter(|_| f.style.is_scroll_container()).and_then(|n| scrolls.get(&n)).copied().unwrap_or_default();
        for c in &f.children {
            self.collect(c, (x - moved.0, y - moved.1), wanted, scrolls);
        }
    }
}

/// Which part of the axis a word of `position-area` is about.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Span {
    Start,
    Center,
    End,
    ToStart,
    ToEnd,
    All,
}

/// The two parts of `position-area`, across and down.
fn area_of(s: &ComputedStyle, sides: &Sides) -> Option<[Span; 2]> {
    let v = words(s, "position-area");
    if v.is_empty() || v[0].eq_ignore_ascii_case("none") {
        return None;
    }
    /// The side that a word names, or the axis and whether it is the end.
    enum Place {
        Side(usize),
        Any(&'static str, bool),
        Middle(Span),
    }
    let read = |w: &str| -> Option<(Place, bool)> {
        let w = w.to_ascii_lowercase();
        match w.as_str() {
            "center" => return Some((Place::Middle(Span::Center), false)),
            "span-all" => return Some((Place::Middle(Span::All), false)),
            _ => {}
        }
        let (spans, w) = w.strip_prefix("span-").map_or((false, w.as_str()), |r| (true, r));
        let (own, w) = w.strip_prefix("self-").map_or((false, w), |r| (true, r));
        let end = w.ends_with("end");
        let place = match w {
            "left" => Place::Side(sides.physical(LEFT)),
            "right" => Place::Side(sides.physical(RIGHT)),
            "top" => Place::Side(sides.physical(TOP)),
            "bottom" => Place::Side(sides.physical(BOTTOM)),
            "start" | "end" => Place::Any(if own { "self" } else { "" }, end),
            _ => {
                let (axis, _) = w.split_once('-')?;
                let starts = if own { sides.own } else { sides.starts };
                // Lines run along the first one, blocks along the second.
                let across = |side: usize| matches!(side, LEFT | RIGHT);
                let start = match axis {
                    "inline" => starts[0],
                    "block" => starts[1],
                    "x" | "y" => {
                        let is_x = across(sides.physical(if axis == "x" { LEFT } else { TOP }));
                        *starts.iter().find(|s| across(**s) == is_x)?
                    }
                    _ => return None,
                };
                Place::Side(if end { opposite(start) } else { start })
            }
        };
        Some((place, spans))
    };
    let list: Vec<(Place, bool)> = v.iter().filter_map(|w| read(w)).collect();
    let mut out: [Option<Span>; 2] = [None; 2];
    let span = |side: usize, spans: bool| match (matches!(side, LEFT | TOP), spans) {
        (true, false) => Span::Start,
        (false, false) => Span::End,
        (true, true) => Span::ToStart,
        (false, true) => Span::ToEnd,
    };
    let axis = |side: usize| matches!(side, TOP | BOTTOM) as usize;
    for (p, spans) in &list {
        if let Place::Side(side) = p {
            out[axis(*side)] = Some(span(*side, *spans));
        }
    }
    let known = out.iter().flatten().count();
    let vague: Vec<&(Place, bool)> = list.iter().filter(|p| !matches!(p.0, Place::Side(_))).collect();
    for (i, (p, spans)) in vague.iter().enumerate() {
        // The first one is about blocks, unless the other is.
        let own = matches!(p, Place::Any("self", _));
        let starts = if own { sides.own } else { sides.starts };
        let to = if known == 1 { out[1].is_some() as usize ^ 1 } else { axis(starts[if i == 0 { 1 } else { 0 }]) };
        let set = |out: &mut [Option<Span>; 2], to: usize| {
            out[to] = Some(match p {
                Place::Middle(m) => *m,
                Place::Any(_, end) => {
                    let start = *starts.iter().find(|s| axis(**s) == to).unwrap_or(&starts[0]);
                    span(if *end { opposite(start) } else { start }, *spans)
                }
                Place::Side(_) => Span::All,
            });
        };
        set(&mut out, to);
        if list.len() == 1 {
            set(&mut out, 1 - to);
        }
    }
    Some(out.map(|s| s.unwrap_or(Span::All)))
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

/// Everything that is known when a box is about to be placed.
pub(crate) struct Scene<'a> {
    pub anchors: &'a Anchors,
    /// What it is positioned against.
    pub around: [f32; 4],
    /// What scrolls there.
    pub rtl: bool,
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

    fn find_anchor(&self, id: BoxId, name: &str, scene: &Scene) -> Option<[f32; 4]> {
        let from = self.tree.get(id).node;
        scene.anchors.0.iter().rev().find(|a| a.names.iter().any(|n| &**n == name) && (a.node != from || from.is_none()) && self.sees_anchor(from, a, name)).map(|a| a.edges)
    }

    /// The anchor that is meant where none is named.
    fn default_anchor(&self, id: BoxId, s: &ComputedStyle, scene: &Scene) -> Option<[f32; 4]> {
        let v = words(s, "position-anchor");
        let name = v.first().map_or("normal", |n| &**n);
        if name.starts_with("--") {
            return self.find_anchor(id, name, scene);
        }
        let has_area = s.raw("position-area").is_some();
        if name.eq_ignore_ascii_case("none") || name.eq_ignore_ascii_case("normal") && !has_area && !self.bars.implicit.contains_key(&self.tree.get(id).node?) {
            return None;
        }
        let of = self.bars.implicit.get(&self.tree.get(id).node?)?;
        scene.anchors.0.iter().rev().find(|a| a.node == Some(*of)).map(|a| a.edges)
    }

    /// Lays out a box that is placed by others. Returns it and which of the
    /// styles it can have was used.
    pub(crate) fn layout_anchored(&mut self, p: Pending, scene: &Scene) -> Fragment {
        let base = self.tree.get(p.id).style.clone();
        let frame = self.tree.get(p.id).frame;
        let tries = base.tries.clone();
        let mut options = vec![base.clone()];
        for t in tries.iter().flat_map(|t| t.iter()) {
            options.push(if frame.is_none() { t.clone() } else { Rc::new(t.turned(frame)) });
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
        let mut first = None;
        for &i in &order {
            let (style, cb) = self.settle(p.id, &options[i], scene);
            let (f, fits) = self.try_style(p, style, cb, scene, options.len() > 1);
            if fits || options.len() == 1 {
                self.chosen.push((self.tree.get(p.id).node, i));
                return f;
            }
            if first.is_none() || i == 0 {
                first = Some(f);
            }
        }
        self.chosen.push((self.tree.get(p.id).node, 0));
        first.expect("there is always the style itself")
    }

    /// Lays out a box with a settled style, and says whether it fits.
    fn try_style(&mut self, p: Pending, style: Settled, cb: [f32; 4], scene: &Scene, _several: bool) -> (Fragment, bool) {
        let Settled { style, centered, shift, .. } = style;
        let id = self.with_style(p.id, style);
        let (cbw, cbh) = ((cb[2] - cb[0]).max(0.0), (cb[3] - cb[1]).max(0.0));
        let s = self.style(id);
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
                    Span::All => (lo, hi),
                };
                (cb[axis], cb[axis + 2]) = (from, to);
            }
        }
        // Where the edges that insets are measured from are by now.
        let edge = |side: usize| [cb[1], cb[2], cb[3], cb[0]][side];
        let place = |a: [f32; 4], side: usize| [a[1], a[2], a[3], a[0]][side];
        let of = |q: &Anchored| match &q.name {
            Some(n) => self.find_anchor(id, n, scene),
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
