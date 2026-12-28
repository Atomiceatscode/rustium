//! Timelines that go by how far something is scrolled (Scroll-driven
//! Animations 1). Their times are percentages.

use crate::core::{Core, Dirty};
use crate::motion::{Clock, Kind, Target};
use rustium_css::style::{ComputedStyle, Position};
use rustium_css::timeline::{is_scope, named, Axis, Edge, Inset, Named, RangeName, Scroller, TimelineRef};
use rustium_css::values::{Cursor, Lp};
use rustium_dom::NodeId;
use rustium_layout::{Fragment, FragmentKind};
use std::collections::BTreeSet;
use rustium_dom::quick::HashMap;
use std::rc::Rc;

/// What a timeline goes by.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Source {
    /// `flat` says whether it scrolls to the side if that is not up to the axis.
    Scroll { of: Option<NodeId>, axis: Axis, flat: Option<bool> },
    /// The way of a box through the next thing around it that scrolls.
    View { subject: Target, axis: Axis, inset: Inset },
    /// Nothing below an element that knows the name has it.
    Nothing,
}

#[derive(Default)]
pub(crate) struct Timeline {
    pub source: Option<Source>,
    /// How far it is, unless there is nothing to scroll.
    pub now: Option<f64>,
    place: Option<Place>,
    /// It has been looked at.
    pub seen: bool,
    /// The element whose style asked for it without giving it a name.
    owner: Option<Target>,
    /// A script knows it.
    pub wrapped: bool,
}

/// How something is scrolled along one axis, in pixels from where it starts.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    at: f64,
    max: f64,
    /// The first and last places where the start of the box crosses the end of
    /// the port, its end that too, and then both the start of the port.
    view: Option<[(f64, f64); 4]>,
    zoom: f64,
}

impl Place {
    /// The scroll positions between which a box is in some part of its way.
    fn range(&self, name: Option<RangeName>) -> (f64, f64) {
        let Some([(enter, _), entered, leave, (_, left)]) = self.view else { return (0.0, self.max) };
        let (inner, outer) = (entered.0.min(leave.0), entered.1.max(leave.1));
        match name.unwrap_or(RangeName::Cover) {
            RangeName::Cover => (enter, left),
            RangeName::Contain => (inner, outer),
            RangeName::Entry => (enter, inner),
            RangeName::Exit => (outer, left),
            RangeName::EntryCrossing => (enter, entered.0),
            RangeName::ExitCrossing => (leave.1, left),
            RangeName::Scroll => (0.0, self.max),
        }
    }
    fn part(&self, at: f64) -> f64 {
        let (a, b) = self.range(None);
        if b == a { 0.0 } else { (at - a) / (b - a) * 100.0 }
    }
}

impl Timeline {
    /// Where an edge is, in percent. One without an offset is at the start or
    /// the end of its part.
    pub fn place(&self, e: &Edge, end: usize) -> f64 {
        let whole = Lp::Linear { px: 0.0, pct: end as f32 };
        let l = e.offset.as_ref().unwrap_or(&whole);
        let Some(p) = &self.place else { return l.resolve(100.0) as f64 };
        let (a, b) = p.range(e.name);
        let fixed = l.resolve(0.0) as f64;
        // Of a hundred, so that there is enough precision.
        let part = l.resolve(100.0) as f64 - fixed;
        let at = p.part(a + (b - a) * part / 100.0 + fixed * p.zoom);
        // Without the errors of the numbers in between.
        (at * 1e9).round() / 1e9
    }
    /// The scroll positions where it starts and ends.
    pub fn offsets(&self) -> Option<(f64, f64)> {
        let p = self.place.as_ref()?;
        let (a, b) = p.range(None);
        Some((a / p.zoom, b / p.zoom))
    }
}

/// Finds the box of a node, where it would be without scrolling and sticking.
fn find<'a>(f: &'a Fragment, is: &dyn Fn(&Fragment) -> bool, x: f32, y: f32, page: bool) -> Option<(&'a Fragment, f32, f32)> {
    let (x, y) = (x + f.x - f.stuck.0, y + f.y - f.stuck.1);
    let (x, y) = if page { (0.0, 0.0) } else { (x, y) };
    if is(f) && !matches!(f.kind, FragmentKind::Text(_)) {
        return Some((f, x, y));
    }
    f.children.iter().find_map(|c| find(c, is, x, y, false))
}

/// Whether an axis is that from left to right.
fn is_flat(s: &ComputedStyle, axis: Axis) -> bool {
    let course = s.text.course();
    match axis {
        Axis::Block => course.block_sides()[0] % 2 == 1,
        Axis::Inline => course.inline_sides()[0] % 2 == 1,
        Axis::X => true,
        Axis::Y => false,
    }
}

/// The first and last scroll positions at which a box is where it would be at
/// `at` if it did not stick to anything. `moved` says how far it has by then.
fn crossing(at: f64, reach: f64, moved: &dyn Fn(f64) -> f64) -> (f64, f64) {
    if reach == 0.0 {
        return (at, at);
    }
    let search = |hit: &dyn Fn(f64) -> bool| {
        let (mut a, mut b) = (at - reach, at + reach);
        for _ in 0..48 {
            let mid = (a + b) / 2.0;
            if hit(mid) { b = mid } else { a = mid }
        }
        // Half pixels and such are exact.
        let near = (b * 64.0).round() / 64.0;
        if (near - b).abs() < 1e-3 { near } else { b }
    };
    let left = |s: f64| at + moved(s) - s;
    (search(&|s| left(s) <= 1e-4), search(&|s| left(s) < -1e-4))
}

impl Core {
    fn is_page(&self, n: NodeId) -> bool {
        if self.quirks() {
            return self.doc.is_html(n, "body") && self.in_page(n);
        }
        self.doc.document_element() == Some(n)
    }
    fn page_scroller(&self) -> Option<NodeId> {
        if self.quirks() { self.doc.descendants(self.doc.page).find(|&n| self.doc.is_html(n, "body")) } else { self.doc.document_element() }
    }

    /// What scrolls an element, for timelines.
    pub(crate) fn scroller_of(&self, t: Target, axis: Axis) -> Option<(NodeId, bool)> {
        let page = self.page_scroller();
        let mut flat = None;
        let of_page = |flat: Option<bool>| page.map(|n| (n, flat.unwrap_or_else(|| self.layout.as_ref().is_some_and(|l| is_flat(&l.style, axis)))));
        let mut position = match t.1 {
            Some(p) => self.styles.pseudo(t.0, p)?.position,
            None => self.styles.get(t.0)?.position,
        };
        if t.1.is_none() && (Some(t.0) == page || self.doc.document_element() == Some(t.0)) {
            return of_page(None);
        }
        let mut up = if t.1.is_some() { Some(t.0) } else { self.doc.flat_parent(t.0) };
        while let Some(p) = up {
            up = self.doc.flat_parent(p);
            let Some(s) = self.styles.get(p) else { continue };
            let holds = match position {
                Position::Fixed => s.holds_fixed(),
                Position::Absolute => s.is_positioned() || s.holds_fixed(),
                _ => true,
            };
            if !holds {
                continue;
            }
            if self.is_page(p) {
                break;
            }
            if s.is_scroll_container() && self.doc.element(p).is_some_and(|e| e.ns != rustium_dom::Namespace::Svg) {
                // The first one says which direction is meant.
                let flat = *flat.get_or_insert(is_flat(s, axis));
                if s.scrolls(flat) {
                    return Some((p, flat));
                }
            }
            position = s.position;
        }
        of_page(flat)
    }

    fn measure(&self, source: &Source) -> Option<Place> {
        let l = self.layout.as_ref()?;
        let (scroller, axis, flat) = match source {
            Source::Nothing => return None,
            Source::Scroll { of, axis, flat } => ((*of)?, *axis, *flat),
            Source::View { subject, axis, .. } => {
                let (n, flat) = self.scroller_of(*subject, *axis)?;
                (n, *axis, Some(flat))
            }
        };
        let page = self.is_page(scroller);
        // The box, the size of its port, how far it goes and where it is.
        let (f, (x, y), base, (w, h), range, at, style): (&Fragment, _, _, _, _, _, &ComputedStyle) = if page {
            (l, (0.0, 0.0), (0.0, 0.0), self.port(), self.scroll_range(), self.scroll.page, &l.style)
        } else {
            let (f, x, y) = find(l, &|f| f.node == Some(scroller) || f.split == Some(scroller), 0.0, 0.0, true)?;
            let s = &f.style;
            if !s.scrolls(flat.unwrap_or_else(|| is_flat(s, axis))) || !matches!(f.kind, FragmentKind::Box) {
                return None;
            }
            let side = |i: usize| s.border(i) + f.bars[i];
            let size = ((f.w - side(1) - side(3)).max(0.0), (f.h - side(0) - side(2)).max(0.0));
            let at = self.scroll.elements.get(&scroller).copied().unwrap_or_default();
            (f, (x + side(3), y + side(0)), (f.stuck.0 - f.x - side(3), f.stuck.1 - f.y - side(0)), size, rustium_paint::scroll_range(f), at, s)
        };
        let course = style.text.course();
        let [block, inline] = [course.block_sides()[0], course.inline_sides()[0]];
        let flat = flat.unwrap_or_else(|| is_flat(style, axis));
        // Whether it starts at the right or at the bottom.
        let back = [block, inline].iter().any(|&s| (s % 2 == 1) == flat && matches!(s, 1 | 2));
        let (port, at, low, high) = if flat { (w, at.0, range.x0, range.x1) } else { (h, at.1, range.y0, range.y1) };
        let max = if back { -low } else { high } as f64;
        let at = if back { -at } else { at } as f64;
        let zoom = self.zoom_of(scroller) as f64;
        let Source::View { subject, inset, .. } = source else {
            // Boxes scroll by whole pixels, so a part of one is nothing.
            return (max.round() > 0.0).then_some(Place { at, max, view: None, zoom });
        };
        // A box that is laid out elsewhere is not scrolled along.
        // Boxes for parts of elements are known by their styles.
        let part = subject.1.and_then(|p| self.zoomed.as_ref().unwrap_or(&self.styles).pseudo(subject.0, p));
        let is = |f: &Fragment| match subject.1 {
            Some(_) => f.node.is_none() && part.is_some_and(|s| Rc::ptr_eq(s, &f.style)),
            None => f.node == Some(subject.0) || f.split == Some(subject.0),
        };
        let within = find(f, &is, base.0, base.1, page);
        let (start, len) = match within {
            Some((b, bx, by)) => if flat { (bx, b.w) } else { (by, b.h) },
            None if subject.1.is_some() => return None,
            None => {
                // Shapes, and lines of text.
                let known = self.rects().get(&subject.0).copied();
                let r = known.or_else(|| self.shapes.as_ref()?.1.values().find_map(|m| m.get(&subject.0).copied()))?;
                let (sx, sy) = if page { (0.0, 0.0) } else { self.scroll.elements.get(&scroller).copied().unwrap_or_default() };
                if flat { (r.x0 - x + sx, r.w()) } else { (r.y0 - y + sy, r.h()) }
            }
        };
        let start = if back { port - start - len } else { start };
        // Which insets are at the start.
        let sides = if flat { ["left", "right"] } else { ["top", "bottom"] };
        let own = |i: usize| {
            let l = inset[i].clone().or_else(|| {
                let side = sides[if back { 1 - i } else { i }];
                Cursor::new(style.raw(&format!("scroll-padding-{side}"))?, Default::default()).lp()
            });
            let k = if inset[i].is_some() { self.zoom_of(subject.0) } else { 1.0 };
            l.map_or(0.0, |l| {
                let fixed = l.resolve(0.0);
                fixed * k + l.resolve(port) - fixed
            })
        };
        let (from, to) = (own(0) as f64, (port - own(1)) as f64);
        let steps = rustium_layout::steps(l, &is, self.port());
        let moved = |s: f64| {
            let s = if back { -s } else { s } as f32;
            let sum = steps.iter().fold(0.0, |sum, p| sum + p.shift(!flat as usize, s, sum)) as f64;
            if back { -sum } else { sum }
        };
        // No further than from one end of what scrolls to the other.
        let reach = if steps.is_empty() { 0.0 } else { max + port as f64 };
        let (start, end) = (start as f64, (start + len) as f64);
        let view = [start - to, end - to, start - from, end - from].map(|at| crossing(at, reach, &moved));
        Some(Place { at, max, view: Some(view), zoom })
    }

    /// Looks at how far things are scrolled. `all` is false when only new
    /// timelines are of interest.
    pub(crate) fn sample_timelines(&mut self, all: bool) {
        let ids: Vec<u32> = self.motion.timelines.iter().filter(|(_, t)| all || !t.seen).map(|(id, _)| *id).collect();
        let mut moved = BTreeSet::new();
        for id in ids {
            let source = self.motion.timelines[&id].source.clone();
            if let Some(Source::View { subject, .. }) = &source {
                // Shapes are looked at only when somebody asks.
                self.shape_rect(subject.0);
            }
            let place = source.and_then(|s| self.measure(&s));
            let now = place.filter(|p| p.max > 0.0).map(|p| p.part(p.at)).map(|v| (v * 1e9).round() / 1e9);
            let Some(t) = self.motion.timelines.get_mut(&id) else { continue };
            if !t.seen || t.now != now || t.place != place {
                (t.now, t.place, t.seen) = (now, place, true);
                moved.insert(id);
            }
        }
        if !moved.is_empty() {
            self.motion.timelines_moved(&moved);
        }
        if all {
            self.sampled = Some((self.scroll.page, self.scroll.elements.clone(), self.generation));
        }
    }
    /// Looks at the timelines again for a new frame.
    pub(crate) fn sample(&mut self) {
        if self.dirty != Dirty::Clean && (!self.motion.timelines.is_empty() || self.motion.unguided) {
            self.update();
        }
        if self.has_scrolled() {
            self.sample_timelines(true);
        }
        if !self.motion.triggers.all.is_empty() {
            self.motion.pull();
        }
    }
    /// Whether timelines may have moved since they were looked at.
    pub(crate) fn has_scrolled(&self) -> bool {
        self.motion.timelines.values().any(|t| !t.seen)
            || !self.motion.timelines.is_empty() && self.sampled.as_ref().is_none_or(|s| s.0 != self.scroll.page || s.2 != self.generation || s.1 != self.scroll.elements)
    }

    pub(crate) fn timeline(&mut self, source: Option<Source>, owner: Option<Target>) -> u32 {
        let id = self.motion.next();
        self.motion.timelines.insert(id, Timeline { source, owner, ..Timeline::default() });
        id
    }

    /// Finds the timelines that style sheets ask for. Returns whether that
    /// changes any styles.
    pub(crate) fn guide(&mut self) -> bool {
        self.motion.unguided = false;
        // Names that are known from some element on.
        let mut names: HashMap<NodeId, Vec<Named>> = HashMap::default();
        let guided: Vec<u32> = self.motion.guided.iter().copied().collect();
        for id in guided {
            let Some(a) = self.motion.anims.get(&id).filter(|a| !a.chosen[0]) else { continue };
            let (Some(owner), Kind::Animation { spec, .. }) = (a.owner, &a.kind) else { continue };
            let wanted = spec.timeline.clone();
            let clock = match self.source_of(owner, &wanted, &mut names) {
                None => Clock::None,
                Some(s) => self.clock_for(s, &wanted, owner),
            };
            if clock != self.motion.anims[&id].clock {
                self.motion.set_timeline(id, clock);
            }
        }
        self.arm(&mut names);
        // What nobody uses any more.
        let clocks = self.motion.anims.values().map(|a| a.clock).chain(self.motion.triggers.all.values().map(|t| t.clock));
        let used: BTreeSet<u32> = clocks.filter_map(|c| if let Clock::Scroll(t) = c { Some(t) } else { None }).collect();
        self.motion.timelines.retain(|id, t| t.wrapped || used.contains(id));
        !self.motion.moved.is_empty()
    }

    /// What a timeline goes by that a style asks for.
    pub(crate) fn source_of(&self, owner: Target, wanted: &TimelineRef, names: &mut HashMap<NodeId, Vec<Named>>) -> Option<Source> {
        match wanted.clone() {
            TimelineRef::Auto | TimelineRef::None => None,
            TimelineRef::Scroll(of, axis) => {
                let (of, flat) = match of {
                    Scroller::Nearest => self.scroller_of(owner, axis).map_or((None, None), |(n, flat)| (Some(n), Some(flat))),
                    Scroller::Root => (self.page_scroller(), None),
                    Scroller::Own => (owner.1.is_none().then_some(owner.0), None),
                };
                Some(Source::Scroll { of, axis, flat })
            }
            TimelineRef::View(axis, inset) => Some(Source::View { subject: owner, axis, inset }),
            TimelineRef::Named(n) => self.named_timeline(owner, &n, names),
        }
    }
    /// The timeline with such a source, which may be there already.
    pub(crate) fn clock_for(&mut self, s: Source, wanted: &TimelineRef, owner: Target) -> Clock {
        let one = matches!(wanted, TimelineRef::Scroll(..) | TimelineRef::View(..)).then_some(owner);
        let known = self.motion.timelines.iter().find(|(_, t)| t.owner == one && t.source.as_ref() == Some(&s)).map(|(id, _)| *id);
        Clock::Scroll(known.unwrap_or_else(|| self.timeline(Some(s), one)))
    }

    /// Looks at new timelines before the page is shown.
    /// Whether bringing styles, layout and timelines up to date would do
    /// nothing.
    pub(crate) fn is_current(&self) -> bool {
        let m = &self.motion;
        let guided = !m.unguided && (!m.is_guided() || self.guided_by == self.generation);
        let carousels = !self.is_carousel_stale();
        self.dirty == Dirty::Clean && m.moved.is_empty() && guided && carousels && m.timelines.values().all(|t| t.seen)
    }
    pub(crate) fn settle_timelines(&mut self) {
        if self.motion.timelines.values().any(|t| !t.seen) {
            self.sample_timelines(false);
            if !self.motion.moved.is_empty() {
                self.update();
            }
        }
    }

    /// The timeline with a name that an element knows.
    fn named_timeline(&self, (n, pseudo): Target, name: &str, seen: &mut HashMap<NodeId, Vec<Named>>) -> Option<Source> {
        let mut of = |n: NodeId| -> Option<Source> {
            let l = seen.entry(n).or_insert_with(|| self.styles.get(n).map(|s| named(s)).unwrap_or_default());
            let t = l.iter().find(|t| *t.name == *name)?;
            Some(match &t.view {
                None => Source::Scroll { of: Some(n), axis: t.axis, flat: None },
                Some(inset) => Source::View { subject: (n, None), axis: t.axis, inset: inset.clone() },
            })
        };
        if let Some(p) = pseudo {
            let own = self.styles.pseudo(n, p).and_then(|s| named(s).into_iter().find(|t| *t.name == *name));
            if let Some(Named { axis, view: Some(inset), .. }) = own {
                return Some(Source::View { subject: (n, pseudo), axis, inset });
            }
        }
        let mut up = Some(n);
        while let Some(p) = up {
            up = self.doc.flat_parent(p);
            if let Some(s) = of(p) {
                return Some(s);
            }
            if self.styles.get(p).is_some_and(|s| is_scope(s, name)) {
                // Only one element below can have it.
                let mut found = None;
                let mut todo: Vec<NodeId> = self.doc.flat_children(p).to_vec();
                while let Some(c) = todo.pop() {
                    if !self.styles.get(c).is_some_and(|s| is_scope(s, name)) {
                        if let Some(s) = of(c) {
                            if found.replace(s).is_some() {
                                return Some(Source::Nothing);
                            }
                        }
                        todo.extend(self.doc.flat_children(c).iter());
                    }
                }
                return found.or(Some(Source::Nothing));
            }
        }
        None
    }
}
