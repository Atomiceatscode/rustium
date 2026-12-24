//! Buttons, markers and links that scroll a box and show how far along it is
//! (CSS Overflow 5 §3 and §4).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rustium_css::selector::{carousel::*, Carousels};
use rustium_css::{Feature, PseudoElement};
use rustium_dom::NodeId;
use rustium_js::vm::Vm;
use rustium_layout::Fragment;

use crate::core::Core;
use crate::glide::Pace;
use crate::js::sides_of;

/// What scrolls. The page has no node.
type At = Option<NodeId>;
pub(crate) type Part = (NodeId, PseudoElement);
/// What a marker or link goes to: an element, or one of its columns.
type Spot = (NodeId, Option<u16>);

/// Markers, or links with nothing after their element, and what they go to.
struct Group {
    of: NodeId,
    links: bool,
    all: Vec<((NodeId, Option<PseudoElement>), Spot)>,
}

#[derive(Default)]
pub(crate) struct Carousel {
    pub now: Rc<Carousels>,
    /// Markers and links that somebody has gone to, by their groups. They
    /// stay the current ones until something else scrolls.
    chosen: HashMap<NodeId, (At, Spot)>,
    pub hover: Option<Part>,
    pub active: Option<Part>,
    pub focus: Option<Part>,
    pub focus_visible: bool,
    /// Whether any of this has to be looked at again.
    pub stale: bool,
    seen: u64,
}

/// How something that scrolls lies, for both axes.
struct Port {
    origin: [f32; 2],
    scale: [f32; 2],
    size: [f32; 2],
    pad: [[f32; 2]; 2],
    min: [f32; 2],
    max: [f32; 2],
    at: [f32; 2],
    /// Whether an axis starts at its high end.
    back: [bool; 2],
    /// Whether the block axis is the vertical one.
    upright: bool,
}

fn is_marker(p: PseudoElement) -> bool {
    matches!(p, PseudoElement::ScrollMarker | PseudoElement::ColumnMarker(_))
}

/// Whether a pseudo-element is one of those that are pressed to scroll.
pub(crate) fn is_part(p: PseudoElement) -> bool {
    is_marker(p) || matches!(p, PseudoElement::ScrollButton(_) | PseudoElement::ScrollMarkerGroup)
}

impl Core {
    /// The button or marker at the top of what has been hit.
    pub(crate) fn part_of(&self, hit: &rustium_paint::Hit) -> Option<Part> {
        let (n, p) = *hit.boxes.last()?;
        Some((n, p.filter(|p| is_part(*p))?))
    }

    /// What the buttons of an element scroll, if it scrolls at all.
    fn turned_by(&self, n: NodeId) -> Option<At> {
        if self.doc.document_element() == Some(n) {
            return Some(None);
        }
        self.styles.get(n)?.is_scroll_container().then_some(Some(n))
    }

    /// The element whose group has a marker.
    fn group_of(&self, (n, p): Part) -> Option<NodeId> {
        let own = matches!(p, PseudoElement::ColumnMarker(_)) && self.styles.pseudo(n, PseudoElement::ScrollMarkerGroup).is_some();
        if own { Some(n) } else { self.styles.group_around(&self.doc, n, self.styles.get(n)?.position) }
    }

    fn port_of(&self, at: At) -> Option<Port> {
        let root = self.doc.document_element()?;
        let s = self.styles.get(at.unwrap_or(root))?;
        let course = s.text.course();
        let (block, inline) = (course.block_sides()[0], course.inline_sides()[0]);
        let upright = !course.mode.is_vertical();
        let far = |s: usize| matches!(s, 1 | 2);
        let back = if upright { [far(inline), far(block)] } else { [far(block), far(inline)] };
        let (x, y) = self.scrolled_to(at);
        let shape = |r: rustium_paint::Rect, w: f32, h: f32| {
            let pad = sides_of(s, "scroll-padding", (w, h));
            Port { origin: [0.0; 2], scale: [1.0; 2], size: [w, h], pad: [[pad[3], pad[1]], [pad[0], pad[2]]], min: [r.x0, r.y0], max: [r.x1, r.y1], at: [x, y], back, upright }
        };
        let Some(n) = at else {
            let (w, h) = self.port();
            return Some(shape(self.scroll_range(), w, h));
        };
        let (f, ..): (&Fragment, f32, f32) = crate::core::find_fragment(self.layout.as_ref()?, n, 0.0, 0.0)?;
        let r = self.rects().get(&n).copied()?;
        let side = |i: usize| f.style.border(i) + f.bars[i];
        let mut p = shape(rustium_paint::scroll_range(f), (f.w - side(1) - side(3)).max(0.0), (f.h - side(0) - side(2)).max(0.0));
        p.scale = [if f.w > 0.0 { r.w() / f.w } else { 1.0 }, if f.h > 0.0 { r.h() / f.h } else { 1.0 }];
        p.origin = [r.x0 + side(3) * p.scale[0], r.y0 + side(0) * p.scale[1]];
        Some(p)
    }

    /// Where a box would have to scroll to for an element to be in its place.
    /// Nothing says yet that this is possible.
    fn place_in(&self, at: At, p: &Port, (n, column): Spot) -> Option<[f32; 2]> {
        let mut r = self.rects().get(&n).copied()?;
        let mut s = self.zoomed.as_ref().unwrap_or(&self.styles).get(n)?;
        let mut m = sides_of(s, "scroll-margin", (0.0, 0.0));
        if let Some(i) = column {
            let (f, ..) = crate::core::find_fragment(self.layout.as_ref()?, n, 0.0, 0.0)?;
            let [x, y, w, h] = *f.columns.as_ref()?.get(i as usize)?;
            let (kx, ky) = (if f.w > 0.0 { r.w() / f.w } else { 1.0 }, if f.h > 0.0 { r.h() / f.h } else { 1.0 });
            let (sx, sy) = self.scrolled_to(Some(n));
            r = rustium_paint::Rect::new(r.x0 + (x - sx) * kx, r.y0 + (y - sy) * ky, w * kx, h * ky);
            m = [0.0; 4];
            if let Some(c) = self.styles.pseudo(n, PseudoElement::Column) {
                s = c;
            }
        }
        let from = if at.is_some() { p.at } else { [0.0; 2] };
        let lo = [(r.x0 - p.origin[0]) / p.scale[0] + from[0] - m[3], (r.y0 - p.origin[1]) / p.scale[1] + from[1] - m[0]];
        let hi = [(r.x1 - p.origin[0]) / p.scale[0] + from[0] + m[1], (r.y1 - p.origin[1]) / p.scale[1] + from[1] + m[2]];
        let align: Vec<_> = s.raw("scroll-snap-align").into_iter().flat_map(|v| v.iter()).filter(|t| !matches!(t, rustium_css::tokenizer::Token::Whitespace)).collect();
        let is = |i: usize, k: &str| {
            let word = if (i == 1) == p.upright { align.first() } else { align.get(1).or(align.first()) };
            word.is_some_and(|w| w.is_ident(k))
        };
        Some([0, 1].map(|i| {
            if is(i, "center") {
                (lo[i] + hi[i] - p.pad[i][0] - p.size[i] + p.pad[i][1]) / 2.0
            } else if is(i, "end") != p.back[i] {
                hi[i] - p.size[i] + p.pad[i][1]
            } else {
                lo[i] - p.pad[i][0]
            }
        }))
    }

    /// What scrolls an element, from the outside to the inside.
    fn scrollers_of(&self, n: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut at = n;
        while let Some((Some(p), _)) = self.caught_by(at) {
            out.push(p);
            at = p;
        }
        out.reverse();
        out
    }

    /// Which of some elements a box has scrolled to: the one whose place is
    /// the nearest along the block axis and then along the lines.
    fn reached(&self, at: At, all: &[Spot]) -> Option<usize> {
        let p = self.port_of(at)?;
        // Those in something else that scrolls count with that.
        let shown: Vec<Spot> = all.iter().map(|&(n, column)| {
            let mut l = self.scrollers_of(n);
            l.extend(Some(n).filter(|&n| column.is_some() && self.turned_by(n) == Some(Some(n))));
            let inner = match at {
                Some(a) => l.iter().position(|&s| s == a).and_then(|i| l.get(i + 1)),
                None => l.first(),
            };
            inner.map_or((n, column), |&i| (i, None))
        }).collect();
        let places: Vec<Option<[f32; 2]>> = shown.iter().map(|&n| self.place_in(at, &p, n)).collect();
        let mut left: Vec<usize> = (0..all.len()).filter(|&i| places[i].is_some()).collect();
        for i in if p.upright { [1, 0] } else { [0, 1] } {
            // Everything goes from the start on.
            let turn = |v: f32| if p.back[i] { -v } else { v };
            let (a, b) = (turn(p.min[i]), turn(p.max[i]));
            let (min, max, cur) = (a.min(b), a.max(b), turn(p.at[i]));
            let v = |k: usize| turn(places[k].map_or(0.0, |p| p[i]));
            let first = left.iter().map(|&k| v(k)).fold(f32::INFINITY, f32::min);
            let last = left.iter().map(|&k| v(k)).fold(f32::NEG_INFINITY, f32::max);
            // What cannot be reached shares the ends of the way.
            let end = (p.size[i] / 8.0).min((max - min) / 2.0);
            let (low, high) = (min + end, max - end);
            let v = |k: usize| {
                let v = v(k);
                let v = if first < min && v < low { min + (v - first) / (low - first) * end } else { v };
                let v = if last > max && v > high { high + (v - high) / (last - high) * end } else { v };
                v.clamp(min, max)
            };
            // What is further away than half of what is seen has to wait.
            let near = |v: &f32| *v <= cur + p.size[i] / 2.0;
            let any = left.iter().map(|&k| v(k)).any(|v| near(&v));
            let best = left.iter().map(|&k| v(k)).filter(|v| !any || near(v)).min_by(|a, b| (a - cur).abs().total_cmp(&(b - cur).abs()).then(a.total_cmp(b)))?;
            left.retain(|&k| (v(k) - best).abs() < 0.01);
        }
        let k = *left.last()?;
        if shown[k] == all[k] {
            return Some(k);
        }
        let same: Vec<usize> = (0..all.len()).filter(|&j| shown[j] == shown[k] && all[j] != shown[j]).collect();
        let l: Vec<Spot> = same.iter().map(|&j| all[j]).collect();
        self.reached(Some(shown[k].0), &l).map(|j| same[j])
    }

    /// Where a link in the page goes to.
    fn aims_at(&self, link: NodeId) -> Option<NodeId> {
        let url = self.resolve(self.doc.attr(link, "href")?.trim()).ok()?;
        let f = url.fragment.as_deref().filter(|f| !f.is_empty())?;
        if url.without_fragment() != self.url.without_fragment() {
            return None;
        }
        let root = self.doc.root(link);
        let find = |id: &str| self.doc.by_id(root, id);
        find(f).or_else(|| find(&String::from_utf8_lossy(&rustium_url::percent_decode(f.as_bytes()))))
    }

    /// The groups of markers and of links, with what they stand for.
    fn groups(&self) -> Vec<Group> {
        let mut out: Vec<Group> = Vec::new();
        let mut add = |of: NodeId, links: bool, one| match out.iter_mut().find(|o| o.of == of && o.links == links) {
            Some(o) => o.all.push(one),
            None => out.push(Group { of, links, all: vec![one] }),
        };
        let gathers = |n: &NodeId| self.styles.get(*n).and_then(|s| s.raw("scroll-target-group")).is_some_and(|v| v.iter().any(|t| t.is_ident("auto")));
        let any = self.styles.carousels.iter().any(gathers);
        for n in self.doc.flat_descendants(self.doc.page) {
            let mut mark = |p: PseudoElement, column| {
                if self.styles.pseudo(n, p).is_none() {
                    return false;
                }
                if let Some(g) = self.group_of((n, p)) {
                    add(g, false, ((n, Some(p)), (n, column)));
                }
                true
            };
            mark(PseudoElement::ScrollMarker, None);
            if self.styles.columned.contains(&n) {
                (0u16..).take_while(|&i| mark(PseudoElement::ColumnMarker(i), Some(i))).count();
            }
            if any && self.doc.is_html(n, "a") && self.styles.get(n).is_some() {
                let group = std::iter::successors(self.doc.flat_parent(n), |&p| self.doc.flat_parent(p)).find(gathers);
                if let Some((g, t)) = group.zip(self.aims_at(n)) {
                    add(g, true, ((n, None), (t, None)));
                }
            }
        }
        out
    }

    /// Brings the states of buttons and markers up to date. Returns whether
    /// styles depend on what has changed.
    pub(crate) fn turn_carousels(&mut self) -> bool {
        let stale = std::mem::take(&mut self.carousel.stale) || self.carousel.seen != self.generation;
        self.carousel.seen = self.generation;
        if !stale || self.styles.carousels.is_empty() && self.carousel.now.states.is_empty() {
            return false;
        }
        let mut new: HashMap<(NodeId, Option<PseudoElement>), u8> = HashMap::new();
        let c = &self.carousel;
        for (part, bit) in [(c.hover, HOVER), (c.active, ACTIVE), (c.focus, FOCUS), (c.focus.filter(|_| c.focus_visible), FOCUS_VISIBLE)] {
            let Some((n, p)) = part else { continue };
            *new.entry((n, Some(p))).or_default() |= bit;
            if let Some(g) = self.group_of((n, p)).filter(|_| is_marker(p)) {
                *new.entry((g, Some(PseudoElement::ScrollMarkerGroup))).or_default() |= bit;
            }
        }
        for &n in &self.styles.carousels {
            for p in PseudoElement::BUTTONS {
                if self.styles.pseudo(n, p).is_some() && self.goes_to(n, p).is_some() {
                    *new.entry((n, Some(p))).or_default() |= ENABLED;
                }
            }
        }
        let groups = self.groups();
        for g in &groups {
            let at = if g.links { Some(None) } else { self.turned_by(g.of) };
            let targets: Vec<Spot> = g.all.iter().map(|a| a.1).collect();
            let kept = self.carousel.chosen.get(&g.of).and_then(|c| targets.iter().position(|t| *t == c.1));
            let Some(now) = kept.or_else(|| self.reached(at?, &targets)) else { continue };
            for (i, (n, _)) in g.all.iter().enumerate() {
                *new.entry(*n).or_default() |= match i.cmp(&now) {
                    std::cmp::Ordering::Less => BEFORE,
                    std::cmp::Ordering::Equal => CURRENT,
                    std::cmp::Ordering::Greater => AFTER,
                };
            }
        }
        // Of tabs, the current one keeps the focus.
        if let Some((n, p)) = self.carousel.focus.filter(|f| is_marker(f.1)) {
            let l = groups.iter().find(|g| !g.links && g.all.iter().any(|m| m.0 == (n, Some(p)))).filter(|g| has_tabs(self, g.of));
            let now = l.and_then(|l| l.all.iter().find(|m| new.get(&m.0).is_some_and(|s| s & CURRENT != 0)));
            if let Some((m, Some(q))) = now.map(|m| m.0).filter(|m| *m != (n, Some(p))) {
                let bits = new.get_mut(&(n, Some(p))).map_or(0, |s| {
                    let had = *s & (FOCUS | FOCUS_VISIBLE);
                    *s &= !had;
                    had
                });
                *new.entry((m, Some(q))).or_default() |= bits;
                self.carousel.focus = Some((m, q));
            }
        }
        let count = |&n: &NodeId| {
            let f = crate::core::find_fragment(self.layout.as_ref()?, n, 0.0, 0.0)?.0;
            Some((n, f.columns.as_ref().map_or(0, |c| c.len().min(u16::MAX as usize) as u16)))
        };
        let columns = self.styles.columned.iter().filter_map(count).collect();
        let old = std::mem::replace(&mut self.carousel.now, Rc::new(Carousels { states: new, columns }));
        if *old == *self.carousel.now {
            return false;
        }
        let new = self.carousel.now.clone();
        let both: HashSet<_> = old.states.keys().chain(new.states.keys()).copied().collect();
        for k in both {
            if old.states.get(&k) != new.states.get(&k) && self.doc.element(k.0).is_some() {
                self.touch_feature(k.0, Feature::Target);
            }
        }
        for (n, c) in &new.columns {
            if old.columns.get(n) != Some(c) {
                self.touch(|_, t, _| t.mark(*n, false));
            }
        }
        true
    }

    /// What a button would scroll to, if it can do anything.
    fn goes_to(&self, n: NodeId, p: PseudoElement) -> Option<(At, (f32, f32))> {
        let PseudoElement::ScrollButton(side) = p else { return None };
        let at = self.turned_by(n)?;
        let port = self.port_of(at)?;
        let i = (side % 2 == 0) as usize;
        let to = if matches!(side, 1 | 2) { port.at[i] + port.size[i] * 0.875 } else { port.at[i] - port.size[i] * 0.875 };
        let mut end = port.at;
        end[i] = to.clamp(port.min[i], port.max[i].max(port.min[i]));
        let (x, y) = self.rest_at(at, (end[0], end[1]), true);
        let far = [x, y][i] - port.at[i];
        // Snapping must not lead the other way.
        let on = if matches!(side, 1 | 2) { far > 0.5 } else { far < -0.5 };
        on.then_some((at, (end[0], end[1])))
    }

    /// Something other than a marker has scrolled a box.
    pub(crate) fn free_markers(&mut self, at: At) {
        self.carousel.chosen.retain(|_, c| c.0 != at);
    }
    /// An element has been scrolled to: its marker is the current one.
    pub(crate) fn choose_marker(&mut self, n: NodeId) {
        if self.styles.carousels.is_empty() {
            return;
        }
        let up: Vec<NodeId> = std::iter::successors(Some(n), |&p| self.doc.flat_parent(p)).collect();
        for g in self.groups() {
            let Some(t) = up.iter().find(|u| g.all.iter().any(|a| a.1 == (**u, None))) else { continue };
            let at = if g.links { self.caught_by(*t).and_then(|c| c.0) } else { self.turned_by(g.of).flatten() };
            self.carousel.chosen.insert(g.of, (at, (*t, None)));
        }
        self.carousel.stale = true;
    }
}

/// Does what a button or marker is there for.
pub(crate) fn press(vm: &mut Vm, (n, p): Part) {
    let core = crate::js::core(vm);
    core.update();
    if is_marker(p) {
        let Some(g) = core.group_of((n, p)) else { return };
        let Some(at) = core.turned_by(g) else { return };
        let n = (n, if let PseudoElement::ColumnMarker(i) = p { Some(i) } else { None });
        let Some((port, [x, y])) = core.port_of(at).and_then(|p| core.place_in(at, &p, n).map(|to| (p, to))) else { return };
        let to = (x.clamp(port.min[0], port.max[0].max(port.min[0])), y.clamp(port.min[1], port.max[1].max(port.min[1])));
        core.move_to(at, to, Pace::Auto, false);
        core.carousel.chosen.insert(g, (at, n));
        core.carousel.stale = true;
    } else if let Some((at, to)) = core.goes_to(n, p) {
        core.move_to(at, to, Pace::Auto, true);
    }
}

/// Whether the markers of a group are tabs, of which one has the focus.
fn has_tabs(core: &Core, group: NodeId) -> bool {
    core.styles.get(group).and_then(|s| s.raw("scroll-marker-group")).is_some_and(|v| v.iter().any(|t| t.is_ident("tabs")))
}

/// Gives a button or marker the focus. Markers that are links only have it if
/// that comes from the keyboard.
pub(crate) fn focus(vm: &mut Vm, (n, p): Part, pointed: bool) {
    let core = crate::js::core(vm);
    let group = core.group_of((n, p)).filter(|_| is_marker(p));
    let able = match p {
        PseudoElement::ScrollButton(_) => core.goes_to(n, p).is_some(),
        p if is_marker(p) => !pointed || group.is_some_and(|g| has_tabs(core, g)),
        _ => false,
    };
    crate::interact::set_focus(vm, able.then_some(group.unwrap_or(n)));
    let core = crate::js::core(vm);
    core.start_at = Some(match p {
        PseudoElement::ColumnMarker(i) => core.before_column(n, i).unwrap_or(n),
        _ => n,
    });
    if able {
        core.carousel.focus = Some((n, p));
        core.carousel.focus_visible = !pointed;
        core.carousel.stale = true;
    }
}

/// What Tab goes to if buttons and markers count, too.
pub(crate) fn next_stop(core: &Core, order: &[NodeId], back: bool) -> Option<(NodeId, Option<PseudoElement>)> {
    let all = core.doc.flat_descendants(core.doc.page);
    let places: HashMap<NodeId, usize> = all.iter().enumerate().map(|(i, n)| (*n, i)).collect();
    let mut stops: Vec<((usize, u8), NodeId, Option<PseudoElement>)> = order.iter().filter_map(|n| Some(((*places.get(n)?, 1), *n, None))).collect();
    let last = |n: NodeId| core.doc.flat_descendants(n).iter().filter_map(|d| places.get(d)).max().copied();
    for &n in &core.styles.carousels {
        for p in PseudoElement::BUTTONS {
            if core.styles.pseudo(n, p).is_some() && core.goes_to(n, p).is_some() {
                stops.push(((last(n)?, 2), n, Some(p)));
            }
        }
    }
    for Group { of: g, links, all: l } in core.groups() {
        let first = core.styles.get(g).and_then(|s| s.raw("scroll-marker-group")).is_some_and(|v| v.iter().any(|t| t.is_ident("before")));
        let tabs = has_tabs(core, g);
        for ((n, part), _) in l.into_iter().filter(|_| !links) {
            if !tabs || core.carousel.now.states.get(&(n, part)).is_some_and(|s| s & CURRENT != 0) {
                stops.push((if first { (places[&g], 0) } else { (last(g)?, 3) }, n, part));
            }
        }
    }
    stops.sort_by_key(|s| s.0);
    let now = match core.carousel.focus {
        Some((n, p)) => stops.iter().position(|s| s.1 == n && s.2 == Some(p)),
        None => core.focused.and_then(|f| stops.iter().position(|s| s.1 == f && s.2.is_none())),
    };
    let i = match now {
        Some(i) if back => i.checked_sub(1)?,
        Some(i) => i + 1,
        None => {
            let from = core.focused.or(core.start_at).and_then(|f| places.get(&f)).copied();
            match (from, back) {
                (Some(f), false) => stops.iter().position(|s| s.0 .0 > f && s.0 .1 == 1 || s.0 .0 >= f && s.0 .1 > 1)?,
                (Some(f), true) => stops.iter().rposition(|s| s.0 .0 < f)?,
                (None, false) => 0,
                (None, true) => stops.len().checked_sub(1)?,
            }
        }
    };
    stops.get(i).map(|s| (s.1, s.2))
}

/// A key goes to the button or marker with the focus. Returns whether it does
/// something there.
pub(crate) fn key(vm: &mut Vm, key: &str) -> bool {
    let core = crate::js::core(vm);
    let Some((n, p)) = core.carousel.focus else { return false };
    if matches!(key, "Enter" | " ") {
        press(vm, (n, p));
        crate::js::settle(vm);
        return true;
    }
    let side = match key {
        "ArrowUp" => 0,
        "ArrowRight" => 1,
        "ArrowDown" => 2,
        "ArrowLeft" => 3,
        _ => return false,
    };
    if !is_marker(p) {
        return false;
    }
    core.update();
    let Some(g) = core.group_of((n, p)) else { return false };
    let Some(course) = core.styles.get(g).map(|s| s.text.course()) else { return false };
    let on = side == course.block_sides()[1] || side == course.inline_sides()[1];
    let l: Vec<Part> = core.groups().into_iter().filter(|o| o.of == g && !o.links).flat_map(|o| o.all).filter_map(|m| Some((m.0 .0, m.0 .1?))).collect();
    let Some(i) = l.iter().position(|m| *m == (n, p)) else { return false };
    let to = l[if on { (i + 1) % l.len() } else { (i + l.len() - 1) % l.len() }];
    let shown = core.carousel.focus_visible;
    core.carousel.focus = Some(to);
    core.carousel.focus_visible = shown;
    core.carousel.stale = true;
    press(vm, to);
    crate::js::settle(vm);
    true
}

impl Core {
    /// The last element before those that start in a column or after it.
    fn before_column(&self, n: NodeId, i: u16) -> Option<NodeId> {
        let (f, ..) = crate::core::find_fragment(self.layout.as_ref()?, n, 0.0, 0.0)?;
        let (rects, columns) = (self.rects(), f.columns.clone()?);
        let r = *rects.get(&n)?;
        let (sx, sy) = self.scrolled_to(Some(n));
        let all = self.doc.flat_descendants(n);
        let later = |e: &NodeId| {
            let Some(e) = rects.get(e) else { return false };
            let (x, y) = (e.x0 - r.x0 + sx, e.y0 - r.y0 + sy);
            let at = columns.iter().rposition(|c| x >= c[0] - 0.5 && y >= c[1] - 0.5);
            at.is_some_and(|k| k >= i as usize)
        };
        let k = all.iter().position(|e| *e != n && later(e))?;
        Some(if k == 0 { n } else { all[k - 1] })
    }
    pub(crate) fn is_carousel_stale(&self) -> bool {
        !self.styles.carousels.is_empty() && (self.carousel.stale || self.carousel.seen != self.generation)
    }
    /// The focus goes elsewhere.
    pub(crate) fn leave_part(&mut self) {
        self.carousel.stale |= self.carousel.focus.take().is_some();
    }
}

/// Whether pressing a button or marker is all that a click on it does. Those
/// of what does not scroll leave it to the links around.
pub(crate) fn is_handled(core: &Core, (n, p): Part) -> bool {
    is_marker(p) || core.turned_by(n).is_some()
}
/// Whether a marker is there at all. If not, it has no style, either.
pub(crate) fn is_shown(core: &Core, n: NodeId) -> bool {
    core.group_of((n, PseudoElement::ScrollMarker)).is_some()
}
