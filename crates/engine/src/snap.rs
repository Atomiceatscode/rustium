//! Places in scrolling boxes that they come to rest at.

use rustium_dom::quick::{HashMap, HashSet};
use std::rc::Rc;

use rustium_css::style::{ComputedStyle, Position};
use rustium_dom::NodeId;
use rustium_layout::{marks, Fragment, FragmentKind};

use crate::core::{Core, Task};
use crate::glide::Pace;
use crate::js::sides_of;

/// What scrolls. The page has no node.
type At = Option<NodeId>;

/// The side of a box that goes to the same side of what it is seen through.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Side {
    Low,
    Middle,
    High,
}

/// A box that something can rest at. Everything is given for both axes, in
/// the coordinates of what scrolls.
#[derive(Clone, Debug)]
struct Area {
    node: NodeId,
    lo: [f32; 2],
    hi: [f32; 2],
    side: [Option<Side>; 2],
    /// Whether nothing goes past it.
    stops: bool,
    depth: usize,
}

/// What there is to know about something that scrolls.
#[derive(Debug, Default)]
pub(crate) struct Snap {
    areas: Vec<Area>,
    size: [f32; 2],
    /// The room to keep at both ends.
    pad: [[f32; 2]; 2],
    min: [f32; 2],
    max: [f32; 2],
    on: [bool; 2],
    /// Only places close by count.
    near: bool,
    /// Whether one box decides for both axes.
    pair: bool,
    /// The box to begin at.
    first: Option<Area>,
    /// Whether the block axis is the vertical one.
    upright: bool,
}

/// What something rests at.
#[derive(Clone, Default)]
struct Rest {
    held: [Option<NodeId>; 2],
    /// All that are at the right place.
    level: [Vec<NodeId>; 2],
    /// The styles that decided it.
    looks: Vec<(NodeId, [Option<Side>; 2])>,
    /// What was last told to be where this will end.
    told: [Option<NodeId>; 2],
}

/// Everything about resting on a page.
#[derive(Default)]
pub(crate) struct Snaps {
    now: HashMap<At, Rc<Snap>>,
    rests: HashMap<At, Rest>,
    /// Where a hand has begun to scroll, and when it counts as gone.
    pub loose: HashMap<At, ((f32, f32), Option<f64>)>,
    /// What has been scrolled since it is there.
    pub moved: HashSet<At>,
}

fn both(p: (f32, f32)) -> [f32; 2] {
    [p.0, p.1]
}

impl Snaps {
    /// Whether something rests at a box, or will once it stops, across and down.
    pub(crate) fn holds(&self, n: NodeId) -> [bool; 2] {
        let mut on = [false; 2];
        for r in self.rests.values() {
            for (on, t) in on.iter_mut().zip(r.told) {
                *on |= t == Some(n);
            }
        }
        on
    }
}
impl Snap {
    /// The part of the size that boxes are lined up in.
    fn room(&self, i: usize) -> f32 {
        (self.size[i] - self.pad[i][0] - self.pad[i][1]).max(0.0)
    }
    fn keep(&self, i: usize, v: f32) -> f32 {
        v.max(self.min[i]).min(self.max[i])
    }
    /// Where to scroll to for a box.
    fn place(&self, a: &Area, i: usize) -> Option<f32> {
        let low = a.lo[i] - self.pad[i][0];
        let high = a.hi[i] - (self.size[i] - self.pad[i][1]);
        Some(self.keep(i, match a.side[i]? {
            Side::Low => low,
            Side::High => high,
            Side::Middle => (low + high) / 2.0,
        }))
    }
    fn is_seen(&self, a: &Area, i: usize, at: f32) -> bool {
        let (lo, hi) = (a.lo[i] - at, a.hi[i] - at);
        hi >= 0.0 && lo <= self.size[i]
    }
    /// Whether some of a box is really in sight.
    fn shows(&self, a: &Area, i: usize, at: f32) -> bool {
        a.hi[i] > at + 0.01 && a.lo[i] < at + self.size[i] - 0.01
    }
    /// The places where a box fills all that can be seen.
    fn cover(&self, a: &Area, i: usize) -> Option<(f32, f32)> {
        if a.side[i].is_none() || a.hi[i] - a.lo[i] < self.room(i) - 0.01 {
            return None;
        }
        Some((self.keep(i, a.lo[i] - self.pad[i][0]), self.keep(i, a.hi[i] - (self.size[i] - self.pad[i][1]))))
    }

    /// The best place on one axis for something that would end at `to`, with
    /// `cross` as the place on the other. `from` is given if only what is
    /// further that way counts.
    fn find(&self, i: usize, to: f32, from: Option<f32>, cross: f32) -> Option<(f32, NodeId)> {
        if !self.on[i] {
            return None;
        }
        let o = 1 - i;
        let seen: Vec<(&Area, f32)> = self.areas.iter().filter(|a| self.is_seen(a, o, cross)).filter_map(|a| Some((a, self.place(a, i)?))).collect();
        let mut all: Vec<(f32, NodeId, bool)> = seen.iter().map(|(a, p)| (*p, a.node, a.stops)).collect();
        for (a, _) in &seen {
            let Some((lo, hi)) = self.cover(a, i) else { continue };
            let at = to.clamp(lo, hi.max(lo));
            let mut free = true;
            for (b, p) in seen.iter().filter(|(b, p)| self.cover(b, i).is_none() && self.shows(b, i, at) && (*p - at).abs() > 0.5) {
                free = false;
                let after = b.hi[i] - self.pad[i][0];
                let before = b.lo[i] - (self.size[i] - self.pad[i][1]);
                let next = seen.iter().map(|s| s.1).filter(|q| *q > p + 0.5).fold(f32::INFINITY, f32::min);
                let last = seen.iter().map(|s| s.1).filter(|q| *q < p - 0.5).fold(f32::NEG_INFINITY, f32::max);
                if next - p > self.room(i) && (lo..=hi).contains(&after) {
                    all.push((after, a.node, false));
                }
                let end = seen.iter().filter(|s| s.1 < p - 0.5 && self.cover(s.0, i).is_none()).map(|s| s.0.hi[i] - self.pad[i][0]).fold(f32::NEG_INFINITY, f32::max);
                if p - last > self.room(i) && before >= end && (lo..=hi).contains(&before) {
                    all.push((before, a.node, false));
                }
            }
            if free {
                all.push((at, a.node, false));
            }
        }
        if let Some(from) = from.filter(|f| (to - f).abs() > 0.01) {
            let way = (to - from).signum();
            let ahead: Vec<_> = all.iter().filter(|c| (c.0 - from) * way > 0.5).copied().collect();
            if !ahead.is_empty() {
                all = ahead;
            }
            let stop = all.iter().filter(|c| c.2 && (c.0 - from) * way > 0.5 && (to - c.0) * way >= 0.0);
            if let Some(c) = stop.min_by(|a, b| (a.0 - from).abs().total_cmp(&(b.0 - from).abs())) {
                return Some((c.0, c.1));
            }
        }
        let far = if self.near { self.room(i) / 3.0 } else { f32::INFINITY };
        let key = |c: &(f32, NodeId, bool)| (c.0 - to).abs();
        let best = all.iter().filter(|c| key(c) <= far).min_by(|a, b| {
            let (x, y) = (key(a), key(b));
            if (x - y).abs() < 0.01 { a.0.abs().total_cmp(&b.0.abs()) } else { x.total_cmp(&y) }
        })?;
        Some((best.0, best.1))
    }

    /// Where something comes to rest that would end at `to`.
    fn settle(&self, to: [f32; 2], from: Option<[f32; 2]>) -> [f32; 2] {
        if self.pair {
            return self.settle_pair(to, from);
        }
        let start = |i: usize| from.map(|f| f[i]);
        let one = |i: usize, cross: f32| self.find(i, to[i], start(i), cross);
        let (x, y) = (one(0, to[1]), one(1, to[0]));
        match (x, y) {
            (Some((x, a)), Some((y, b))) => {
                // Both have to be seen in the end.
                let fits = |n: NodeId, i: usize, cross: f32| self.areas.iter().any(|a| a.node == n && self.is_seen(a, i, cross));
                if fits(a, 1, y) && fits(b, 0, x) {
                    return [x, y];
                }
                let (dx, dy) = ((x - to[0]).abs(), (y - to[1]).abs());
                if dx <= dy { [x, one(1, x).map_or(to[1], |f| f.0)] } else { [one(0, y).map_or(to[0], |f| f.0), y] }
            }
            (x, y) => {
                // What was not seen before may be so now.
                let x = x.or_else(|| one(0, y?.0));
                let y = y.or_else(|| one(1, x?.0));
                [x.map_or(to[0], |f| f.0), y.map_or(to[1], |f| f.0)]
            }
        }
    }

    /// The same if one box decides for both axes.
    fn settle_pair(&self, to: [f32; 2], from: Option<[f32; 2]>) -> [f32; 2] {
        let all: Vec<[f32; 2]> = self.areas.iter().filter_map(|a| {
            let one = |i: usize| {
                let p = self.place(a, i)?;
                Some(self.cover(a, i).filter(|c| (c.0..=c.1).contains(&to[i])).map_or(p, |_| to[i]))
            };
            Some([one(0)?, one(1)?])
        }).collect();
        let far = |p: &[f32; 2]| (p[0] - to[0]).hypot(p[1] - to[1]);
        let close = |p: &&[f32; 2]| !self.near || (0..2).all(|i| (p[i] - to[i]).abs() <= self.room(i) / 3.0);
        if let Some(f) = from {
            let way = [to[0] - f[0], to[1] - f[1]];
            let turn = |p: &[f32; 2]| {
                let d = [p[0] - f[0], p[1] - f[1]];
                (d[0] * way[0] + d[1] * way[1]) / (d[0].hypot(d[1]) * way[0].hypot(way[1])).max(1e-6)
            };
            let ahead = all.iter().filter(close).filter(|p| turn(p) > 0.01);
            if let Some(p) = ahead.max_by(|a, b| {
                let (x, y) = (turn(a), turn(b));
                if (x - y).abs() < 1e-3 { far(b).total_cmp(&far(a)) } else { x.total_cmp(&y) }
            }) {
                return *p;
            }
        }
        all.iter().filter(close).min_by(|a, b| far(a).total_cmp(&far(b))).copied().unwrap_or(to)
    }

    /// What is at the right place now.
    fn level(&self, at: [f32; 2]) -> [Vec<NodeId>; 2] {
        [0, 1].map(|i| {
            let mut out: Vec<(bool, NodeId)> = Vec::new();
            for a in self.areas.iter().filter(|a| self.on[i] && self.is_seen(a, 1 - i, at[1 - i])) {
                let exact = self.place(a, i).is_some_and(|p| (p - at[i]).abs() < 1.0);
                if exact || self.cover(a, i).is_some_and(|c| (c.0..=c.1).contains(&at[i])) {
                    out.push((!exact, a.node));
                }
            }
            out.sort_by_key(|o| o.0);
            out.into_iter().map(|o| o.1).collect()
        })
    }
}

impl Core {
    /// Which of the boxes at the right place is followed.
    fn chosen(&self, s: &Snap, level: &[Vec<NodeId>; 2]) -> [Option<NodeId>; 2] {
        let depth = |n: NodeId, i: usize| {
            if !level[i].iter().any(|&m| m != n && std::iter::successors(self.doc.flat_parent(n), |&p| self.doc.flat_parent(p)).any(|p| p == m)) {
                return 0;
            }
            s.areas.iter().find(|a| a.node == n).map_or(0, |a| a.depth)
        };
        [0, 1].map(|i| {
            let best = level[i].iter().enumerate().max_by_key(|(k, &n)| {
                (self.asked_for(n), depth(n, i), level[1 - i].contains(&n), std::cmp::Reverse(*k))
            });
            best.map(|b| *b.1)
        })
    }
    /// How much a box is asked for: more if it has the focus than if it is
    /// the target of the address.
    fn asked_for(&self, n: NodeId) -> u8 {
        let holds = |m: Option<NodeId>| m.is_some_and(|m| std::iter::successors(Some(m), |&p| self.doc.flat_parent(p)).any(|p| p == n));
        if holds(self.focused) { 2 } else if holds(self.target) { 1 } else { 0 }
    }

    /// Finds all that can rest, after a new layout.
    fn find_snaps(&self) -> HashMap<At, Rc<Snap>> {
        fn visit<'a>(f: &'a Fragment, out: &mut Vec<(NodeId, &'a Fragment)>, first: &mut Vec<NodeId>) {
            if !f.style.raw.is_empty() && f.style.raw("scroll-initial-target").is_some() {
                first.extend(f.node);
            }
            if let Some(n) = f.node.filter(|_| matches!(f.kind, FragmentKind::Box) && f.style.is_scroll_container()) {
                if !out.iter().any(|o| o.0 == n) {
                    out.push((n, f));
                }
            }
            if f.children.has(marks::SCROLLS | marks::INITIAL) {
                f.children.iter().for_each(|c| visit(c, out, first));
            }
        }
        let mut out: HashMap<At, Snap> = HashMap::default();
        let Some(l) = &self.layout else { return HashMap::default() };
        let (mut found, mut first) = (Vec::new(), Vec::new());
        visit(l, &mut found, &mut first);
        let mut begins: HashMap<At, NodeId> = HashMap::default();
        for n in first {
            if let Some((at, _)) = self.caught_by(n).filter(|c| !self.snaps.moved.contains(&c.0)) {
                begins.entry(at).or_insert(n);
            }
        }
        found.retain(|f| f.1.style.raw("scroll-snap-type").is_some() || begins.contains_key(&Some(f.0)));
        let root = self.doc.document_element();
        found.retain(|f| Some(f.0) != root);
        let kind = |s: &ComputedStyle| {
            let upright = !s.text.course().mode.is_vertical();
            let mut on = [false; 2];
            let (mut near, mut pair) = (true, false);
            for t in s.raw("scroll-snap-type").into_iter().flat_map(|v| v.iter()) {
                let is = |k: &str| t.is_ident(k);
                on[0] |= is("x") || is("both") || is(if upright { "inline" } else { "block" });
                on[1] |= is("y") || is("both") || is(if upright { "block" } else { "inline" });
                near &= !is("mandatory");
                pair |= is("pair");
            }
            (if pair { [true; 2] } else { on }, near, upright, pair)
        };
        if found.is_empty() && out.is_empty() && begins.is_empty() && root.and_then(|r| self.styles.get(r)).is_none_or(|s| kind(s).0 == [false; 2]) {
            return HashMap::default();
        }
        let rects = self.rects();
        let styles = self.zoomed.as_ref().unwrap_or(&self.styles);
        if let Some(s) = root.and_then(|r| self.styles.get(r)).filter(|s| kind(s).0 != [false; 2] || begins.contains_key(&None)) {
            let (on, near, upright, pair) = kind(s);
            let (w, h) = self.port();
            let (r, pad) = (self.scroll_range(), sides_of(s, "scroll-padding", (w, h)));
            out.insert(None, Snap { size: [w, h], pad: [[pad[3], pad[1]], [pad[0], pad[2]]], min: [r.x0, r.y0], max: [r.x1, r.y1], on, near, upright, pair, ..Default::default() });
        }
        let mut origins = HashMap::default();
        for (n, f) in found {
            let ((on, near, upright, pair), Some(r)) = (kind(&f.style), rects.get(&n)) else { continue };
            if on == [false; 2] && !begins.contains_key(&Some(n)) {
                continue;
            }
            let side = |i: usize| f.style.border(i) + f.bars[i];
            let (w, h) = ((f.w - side(1) - side(3)).max(0.0), (f.h - side(0) - side(2)).max(0.0));
            let pad = sides_of(&f.style, "scroll-padding", (w, h));
            let range = rustium_paint::scroll_range(f);
            let scale = (if f.w > 0.0 { r.w() / f.w } else { 1.0 }, if f.h > 0.0 { r.h() / f.h } else { 1.0 });
            origins.insert(n, ((r.x0 + side(3) * scale.0, r.y0 + side(0) * scale.1), scale));
            out.insert(Some(n), Snap { size: [w, h], pad: [[pad[3], pad[1]], [pad[0], pad[2]]], min: [range.x0, range.y0], max: [range.x1, range.y1], on, near, upright, pair, ..Default::default() });
        }
        if out.is_empty() {
            return HashMap::default();
        }
        let some = styles.elements().filter(|(n, s)| s.raw("scroll-snap-align").is_some() || begins.values().any(|b| b == n)).map(|e| e.0);
        for n in self.doc.sorted(self.doc.page, some) {
            let Some(s) = styles.get(n) else { continue };
            let align = s.raw("scroll-snap-align");
            let begins = begins.iter().find(|b| *b.1 == n).is_some();
            if align.is_none() && !begins {
                continue;
            }
            let Some(r) = rects.get(&n).filter(|_| Some(n) != root) else { continue };
            let Some((at, depth)) = self.caught_by(n) else { continue };
            let Some(snap) = out.get_mut(&at) else { continue };
            let words: Vec<_> = align.into_iter().flat_map(|a| a.iter()).filter(|t| !matches!(t, rustium_css::tokenizer::Token::Whitespace)).collect();
            let none = rustium_css::tokenizer::Token::Ident("none".into());
            let block = words.first().copied().unwrap_or(&none);
            let inline = words.get(1).copied().unwrap_or(block);
            // What is not shown whole goes by its own way of writing.
            let holder = at.or(root).and_then(|h| self.styles.get(h));
            let ((ox, oy), (kx, ky)) = at.and_then(|a| origins.get(&a).copied()).unwrap_or(((0.0, 0.0), (1.0, 1.0)));
            let (sx, sy) = at.map_or((0.0, 0.0), |a| self.scroll.elements.get(&a).copied().unwrap_or_default());
            let m = sides_of(s, "scroll-margin", (0.0, 0.0));
            let lo = [(r.x0 - ox) / kx + sx - m[3], (r.y0 - oy) / ky + sy - m[0]];
            let hi = [(r.x1 - ox) / kx + sx + m[1], (r.y1 - oy) / ky + sy + m[2]];
            let mut side = [None; 2];
            for i in 0..2 {
                let large = hi[i] - lo[i] > snap.room(i);
                let course = if large { s.text.course() } else { holder.map_or(s.text.course(), |h| h.text.course()) };
                let is_block = (i == 1) != course.mode.is_vertical();
                let start = if is_block { course.block_sides()[0] } else { course.inline_sides()[0] };
                let word = if (i == 1) == snap.upright { block } else { inline };
                let back = matches!(start, 1 | 2);
                side[i] = if word.is_ident("start") {
                    Some(if back { Side::High } else { Side::Low })
                } else if word.is_ident("end") {
                    Some(if back { Side::Low } else { Side::High })
                } else if word.is_ident("center") {
                    Some(Side::Middle)
                } else {
                    None
                };
            }
            if begins {
                let side = side.map(|s| Some(s.unwrap_or(Side::Low)));
                snap.first = Some(Area { node: n, lo, hi, side, stops: false, depth });
            }
            if side == [None; 2] || snap.pair && side.contains(&None) {
                continue;
            }
            let stops = s.raw("scroll-snap-stop").is_some_and(|v| v.iter().any(|t| t.is_ident("always")));
            snap.areas.push(Area { node: n, lo, hi, side, stops, depth });
        }
        out.into_iter().map(|(k, v)| (k, Rc::new(v))).collect()
    }

    /// The nearest thing around an element that scrolls it, and how deep in
    /// it the element is. There is none for what always stays.
    pub(crate) fn caught_by(&self, n: NodeId) -> Option<(At, usize)> {
        let mut position = self.styles.get(n)?.position;
        let mut up = self.doc.flat_parent(n);
        let mut depth = 0;
        while let Some(p) = up {
            up = self.doc.flat_parent(p);
            depth += 1;
            let Some(s) = self.styles.get(p) else { continue };
            let holds = match position {
                Position::Fixed => s.holds_fixed(),
                Position::Absolute => s.is_positioned() || s.holds_fixed(),
                _ => true,
            };
            if !holds {
                continue;
            }
            if s.is_scroll_container() && up.is_some_and(|u| self.doc.element(u).is_some()) {
                return Some((Some(p), depth));
            }
            position = s.position;
        }
        (position != Position::Fixed).then_some((None, depth))
    }

    /// Where scrolling that would end somewhere comes to rest. `by` says that
    /// the direction counts, too.
    pub(crate) fn rest_at(&self, at: At, to: (f32, f32), by: bool) -> (f32, f32) {
        let Some(s) = self.snaps.now.get(&at) else { return to };
        let [x, y] = s.settle(both(to), by.then(|| both(self.scrolled_to(at))));
        (x, y)
    }

    /// Takes note of what is rested at, now that scrolling has ended.
    pub(crate) fn rested(&mut self, at: At, place: (f32, f32)) {
        let Some(s) = self.snaps.now.get(&at).cloned() else { return };
        let level = s.level(both(place));
        let held = self.chosen(&s, &level);
        self.rest_with(at, &s, held, level);
    }
    fn rest_with(&mut self, at: At, s: &Snap, held: [Option<NodeId>; 2], level: [Vec<NodeId>; 2]) {
        let looks = s.areas.iter().map(|a| (a.node, a.side)).collect();
        let old = self.snaps.rests.insert(at, Rest { held, level, looks, told: held });
        if old.as_ref().map_or([None; 2], |o| o.held) != held {
            if old.is_some_and(|o| o.told != held) {
                self.tell_snap(at, "scrollsnapchanging", s, held);
            }
            self.tell_snap(at, "scrollsnapchange", s, held);
        }
    }
    /// Tells what something will rest at once it stops.
    pub(crate) fn foretell(&mut self, at: At, to: (f32, f32)) {
        let Some(s) = self.snaps.now.get(&at).cloned() else { return };
        let level = s.level(both(to));
        let held = self.chosen(&s, &level);
        if let Some(r) = self.snaps.rests.get_mut(&at).filter(|r| r.told != held) {
            r.told = held;
            self.tell_snap(at, "scrollsnapchanging", &s, held);
        }
    }
    fn tell_snap(&mut self, at: At, kind: &'static str, s: &Snap, held: [Option<NodeId>; 2]) {
        if !self.scripting {
            return;
        }
        let (block, inline) = if s.upright { (held[1], held[0]) } else { (held[0], held[1]) };
        self.tasks.retain(|t| !matches!(t, Task::Snap { at: a, kind: k, .. } if *a == at && *k == kind));
        self.tasks.push_back(Task::Snap { at, kind, block, inline });
    }

    /// Goes back to what was rested at, wherever a new layout has put it.
    pub(crate) fn snap_again(&mut self) {
        let now = self.find_snaps();
        if now.is_empty() && self.snaps.now.is_empty() {
            return;
        }
        self.snaps.rests.retain(|k, _| now.contains_key(k) || k.is_none());
        if self.snaps.rests.contains_key(&None) && !now.contains_key(&None) {
            self.snaps.rests.insert(None, Rest::default());
        }
        self.snaps.now = now;
        let mut all: Vec<_> = self.snaps.now.iter().map(|(k, v)| (*k, v.clone())).collect();
        all.sort_by_key(|a| a.0);
        for (at, s) in all {
            if self.is_gliding(at) || self.snaps.loose.contains_key(&at) {
                continue;
            }
            if let Some(a) = s.first.as_ref().filter(|_| !self.snaps.moved.contains(&at)) {
                let to = (s.place(a, 0).unwrap_or(0.0), s.place(a, 1).unwrap_or(0.0));
                if to != self.scrolled_to(at) {
                    self.put(at, to, Pace::Instant);
                }
            }
            let cur = both(self.scrolled_to(at));
            let old = self.snaps.rests.get(&at).cloned();
            let mut held = [None; 2];
            let mut to = cur;
            if let Some(o) = &old {
                for i in 0..2 {
                    let can = |n: &NodeId| s.on[i] && s.areas.iter().any(|a| a.node == *n && a.side[i].is_some());
                    let asked = o.level[i].iter().copied().filter(|n| self.asked_for(*n) > 0 && can(n)).max_by_key(|n| self.asked_for(*n));
                    held[i] = asked.or(o.held[i].filter(can));
                    let Some(a) = held[i].and_then(|n| s.areas.iter().find(|a| a.node == n)) else { continue };
                    let inside = s.cover(a, i).filter(|c| (c.0..=c.1).contains(&cur[i]));
                    if inside.is_none() {
                        to[i] = s.place(a, i).unwrap_or(cur[i]);
                    }
                }
                if let ([Some(a), Some(b)], true) = (held, held[0] != held[1]) {
                    let hidden = |n: NodeId, i: usize| s.areas.iter().any(|a| a.node == n && !s.is_seen(a, i, to[i]));
                    if hidden(a, 1) || hidden(b, 0) {
                        // One of them has to go, and rather not that of the block axis.
                        let block = s.upright as usize;
                        let (x, y) = (self.asked_for(a), self.asked_for(b));
                        let keep = if x == y { block } else { (y > x) as usize };
                        held[1 - keep] = None;
                        to[1 - keep] = cur[1 - keep];
                        // It may do for both.
                        if let Some(a) = s.areas.iter().find(|a| Some(a.node) == held[keep]) {
                            if let Some(p) = s.place(a, 1 - keep) {
                                (held[1 - keep], to[1 - keep]) = (held[keep], p);
                            }
                        }
                    }
                }
            }
            match held {
                [None, None] => to = s.settle(cur, None),
                [Some(_), Some(_)] => {}
                _ => {
                    let i = held[0].is_some() as usize;
                    to[i] = s.find(i, cur[i], None, to[1 - i]).map_or(cur[i], |f| f.0);
                }
            }
            let looks: Vec<_> = s.areas.iter().map(|a| (a.node, a.side)).collect();
            let level = s.level(to);
            let new = self.chosen(&s, &level);
            let held = [0, 1].map(|i| held[i].filter(|n| level[i].contains(n)).or(new[i]));
            let changed = old.as_ref().map_or(self.js.scripts.is_complete(), |o| o.looks != looks);
            self.rest_with(at, &s, held, level);
            if (to[0] - cur[0]).abs() > 0.01 || (to[1] - cur[1]).abs() > 0.01 {
                self.put(at, (to[0], to[1]), if changed { Pace::Auto } else { Pace::Instant });
            }
        }
    }

    /// Someone scrolls by hand from here on.
    pub(crate) fn let_loose(&mut self, at: At, from: (f32, f32)) {
        self.note_way(at, from, self.scrolled_to(at));
        self.snaps.moved.insert(at);
        self.free_markers(at);
        if self.snaps.now.contains_key(&at) {
            self.snaps.loose.entry(at).or_insert((from, None)).1 = None;
            let to = self.rest_at(at, self.scrolled_to(at), false);
            self.foretell(at, to);
        }
    }
    /// Lets what nobody scrolls any more come to rest.
    pub(crate) fn catch_loose(&mut self, now: f64) {
        if self.grabbed.is_some() {
            return;
        }
        let mut over = Vec::new();
        for (at, (from, due)) in &mut self.snaps.loose {
            if now >= *due.get_or_insert(now + 120.0) {
                over.push((*at, *from));
            }
        }
        for (at, from) in over {
            self.snaps.loose.remove(&at);
            let Some(s) = self.snaps.now.get(&at).cloned() else { continue };
            let cur = both(self.scrolled_to(at));
            let to = s.settle(cur, Some(both(from)));
            if (to[0] - cur[0]).abs() > 0.5 || (to[1] - cur[1]).abs() > 0.5 {
                self.put(at, (to[0], to[1]), Pace::Smooth);
                self.foretell(at, (to[0], to[1]));
            } else {
                self.rested(at, (cur[0], cur[1]));
            }
        }
    }
}
