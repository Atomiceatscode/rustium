//! `content-visibility`: which elements leave out their contents, and when
//! (CSS Containment 2 §4).

use crate::core::{Core, Dirty};
use crate::js::{self, client_rect};
use rustium_css::style::{Display, Overflow, Skipping};
use rustium_css::tokenizer::Token;
use rustium_dom::{Namespace, NodeId};
use rustium_js::vm::Vm;
use rustium_layout::{marks, Fragment, FragmentKind};
use rustium_dom::quick::{HashMap, HashSet};

/// How far outside of the viewport contents are kept ready, as a share of it.
const MARGIN: f32 = 1.5;

/// What was found in the last layout.
#[derive(Default)]
pub(crate) struct Found {
    /// Elements with `content-visibility: auto`.
    autos: Vec<NodeId>,
    /// The sizes of contents that will be used while they are left out.
    sizes: HashMap<NodeId, [Option<f32>; 2]>,
    /// Which elements left out their contents when scripts were last told.
    told: HashMap<NodeId, bool>,
    /// Those that were looked at for the first time already.
    judged: HashSet<NodeId>,
}

impl Core {
    /// Whether the contents of an element are left out.
    pub(crate) fn skips(&self, n: NodeId) -> bool {
        let Some(s) = self.styles.get(n).filter(|s| !s.raw.is_empty()) else { return false };
        let kind = s.content_visibility();
        if kind == Skipping::Never || s.display == Display::Inline {
            return false;
        }
        let Some(e) = self.doc.element(n) else { return false };
        // Parts of drawings are not boxes.
        if e.ns == Namespace::Svg && self.doc.parent(n).and_then(|p| self.doc.element(p)).is_some_and(|p| p.ns == Namespace::Svg) {
            return false;
        }
        kind == Skipping::Always || !self.bars.shown.contains(&n)
    }

    /// Whether it takes a layout to tell which elements inside of one leave out
    /// their contents. Those that were looked at stay as they are until the
    /// page is shown again.
    pub(crate) fn has_unjudged(&self, n: NodeId) -> bool {
        let mut todo = vec![n];
        while let Some(n) = todo.pop() {
            let style = self.styles.get(n);
            if style.is_some_and(|s| s.display == Display::None) {
                continue;
            }
            if self.skips(n) {
                if style.is_some_and(|s| s.content_visibility() == Skipping::Auto) && !self.found.judged.contains(&n) {
                    return true;
                }
                continue;
            }
            todo.extend(self.doc.children(n));
        }
        false
    }

    /// The elements around one that leave it out.
    pub(crate) fn skipped_by(&self, n: NodeId) -> Vec<NodeId> {
        std::iter::successors(self.doc.flat_parent(n), |&p| self.doc.flat_parent(p)).filter(|&p| self.skips(p)).collect()
    }

    /// Whether something around an element leaves it out for good.
    pub(crate) fn is_locked_away(&self, n: NodeId) -> bool {
        let always = |&p: &NodeId| self.styles.get(p).is_some_and(|s| s.content_visibility() == Skipping::Always);
        self.skipped_by(n).iter().any(always)
    }

    /// Brings the layout up to date so that an element has a place in it, even
    /// if it is not shown.
    pub(crate) fn update_for(&mut self, n: NodeId) {
        self.update();
        let by = self.skipped_by(n);
        self.open(by);
    }

    /// Like [`Self::update_for`], also for what is in the element.
    pub(crate) fn update_within(&mut self, n: NodeId) {
        self.update();
        let mut by = self.skipped_by(n);
        by.extend(Some(n).filter(|&n| self.skips(n)));
        self.open(by);
    }

    /// Has the elements around one show it, as far as they do so on their own.
    pub(crate) fn show_for(&mut self, n: NodeId) {
        self.update();
        let by: Vec<NodeId> = self.skipped_by(n).into_iter().filter(|&p| self.styles.get(p).is_some_and(|s| s.content_visibility() == Skipping::Auto)).collect();
        if !by.is_empty() {
            self.bars.shown.extend(by);
            self.mark(Dirty::Layout);
            self.update();
        }
        self.update_for(n);
    }

    fn open(&mut self, by: Vec<NodeId>) {
        if by.iter().any(|p| !self.bars.opened.contains(p)) {
            self.bars.opened.extend(by);
            self.mark(Dirty::Layout);
            self.update();
        }
    }

    /// Notes what the layout has that is about leaving out contents.
    pub(crate) fn note_skipping(&mut self) {
        fn visit(f: &Fragment, out: &mut Found) {
            let s = &f.style;
            if let Some(n) = f.node.filter(|_| !s.raw.is_empty() && matches!(f.kind, FragmentKind::Box | FragmentKind::Replaced(_))) {
                if s.content_visibility() == Skipping::Auto {
                    out.autos.push(n);
                }
                let [across, down] = keeps(s);
                if !s.skipped && (across || down) {
                    let e = |a: usize, b: usize| s.border(a) + s.border(b) + f.padding[a] + f.padding[b] + f.bars[a] + f.bars[b];
                    let (w, h) = ((f.w - e(1, 3)).max(0.0), (f.h - e(0, 2)).max(0.0));
                    // Along the lines first, and across them all pieces together.
                    let new = if s.is_vertical() { [h, w] } else { [w, h] };
                    let kept = if s.is_vertical() { [down, across] } else { [across, down] };
                    let old = out.sizes.get(&n).copied().unwrap_or_default();
                    let along = old[0].map_or(new[0], |o: f32| o.max(new[0]));
                    let over = old[1].map_or(new[1], |o| o + new[1]);
                    out.sizes.insert(n, [kept[0].then_some(along), kept[1].then_some(over)]);
                }
            }
            if !s.skipped && f.children.has(marks::SKIPS) {
                f.children.iter().for_each(|c| visit(c, out));
            }
        }
        self.found.autos.clear();
        self.found.sizes.clear();
        if let Some(l) = &self.layout {
            visit(l, &mut self.found);
        }
    }

    pub(crate) fn has_skipping(&self) -> bool {
        !self.found.autos.is_empty() || !self.found.told.is_empty() || !self.found.sizes.is_empty()
    }

    /// Forgets sizes of elements that are gone or do not want them any more.
    fn forget_sizes(&mut self) {
        let mut all = std::mem::take(&mut self.bars.remembered);
        all.retain(|&n, sizes| {
            if !self.in_page(n) {
                return false;
            }
            let Some(s) = self.styles.get(n) else { return true };
            let mut kept = keeps(s);
            if s.is_vertical() {
                kept.swap(0, 1);
            }
            for (size, kept) in sizes.iter_mut().zip(kept) {
                *size = size.filter(|_| kept);
            }
            *sizes != [None; 2]
        });
        self.bars.remembered = all;
    }

    /// Whether an element is close to what can be seen.
    fn is_in_reach(&mut self, n: NodeId) -> bool {
        let Some(mut r) = client_rect(self, n) else { return false };
        // What sticks out may be drawn as well.
        let out = self.styles.get(n).map_or(0.0, |s| s.clip_margin().1.max(0.0));
        r = r.inset(-out, -out, -out, -out);
        let (w, h) = (self.viewport.width, self.viewport.height);
        let mut up = self.doc.flat_parent(n);
        while let Some(p) = up {
            let scrolls = self.styles.get(p).is_some_and(|s| s.overflow_x != Overflow::Visible || s.overflow_y != Overflow::Visible);
            if let Some(b) = Some(p).filter(|_| scrolls).and_then(|p| client_rect(self, p)) {
                let b = b.inset(-h * MARGIN, -w * MARGIN, -h * MARGIN, -w * MARGIN);
                r = r.intersect(&b);
            }
            up = self.doc.flat_parent(p);
        }
        r.x0 <= r.x1 && r.y0 <= r.y1 && r.x1 >= -w * MARGIN && r.x0 <= w * (1.0 + MARGIN) && r.y1 >= -h * MARGIN && r.y0 <= h * (1.0 + MARGIN)
    }

    /// Shows the contents of new elements that can be seen from the start.
    pub(crate) fn show_new(&mut self) {
        if self.found.autos.iter().all(|n| self.found.judged.contains(n)) {
            return;
        }
        let new: Vec<NodeId> = self.found.autos.iter().copied().filter(|&n| self.found.judged.insert(n)).collect();
        let near: Vec<NodeId> = new.into_iter().filter(|&n| self.is_in_reach(n)).collect();
        if !near.is_empty() {
            self.bars.shown.extend(near);
            self.mark(Dirty::Layout);
            self.update();
        }
    }

    /// Finds out which elements have to show their contents now.
    fn find_shown(&mut self) -> bool {
        let mut used: Vec<NodeId> = self.focused.into_iter().chain(self.doc.top_layer.iter().copied()).collect();
        used.extend(self.selected_nodes());
        let mut inside = HashSet::default();
        for n in used {
            for p in std::iter::successors(Some(n), |&p| self.doc.flat_parent(p)) {
                if !inside.insert(p) {
                    break;
                }
            }
        }
        let mut changed = false;
        for n in self.found.autos.clone() {
            let on = inside.contains(&n) || self.is_in_reach(n);
            changed |= if on { self.bars.shown.insert(n) } else { self.bars.shown.remove(&n) };
        }
        let gone: Vec<NodeId> = self.bars.shown.iter().copied().filter(|&n| self.styles.get(n).is_none_or(|s| s.content_visibility() != Skipping::Auto) || !self.in_page(n)).collect();
        for n in gone {
            self.bars.shown.remove(&n);
            self.found.judged.remove(&n);
        }
        changed
    }
}

/// Whether the width and height of an element are remembered for the time without contents.
fn keeps(s: &rustium_css::ComputedStyle) -> [bool; 2] {
    let auto = s.content_visibility() == Skipping::Auto;
    ["contain-intrinsic-width", "contain-intrinsic-height"].map(|name| auto || s.raw(name).is_some_and(|v| v.iter().any(|t: &Token| t.is_ident("auto"))))
}

/// Shows and leaves out contents, as part of a frame, and tells scripts.
pub(crate) fn step(vm: &mut Vm) {
    js::core(vm).bars.opened.clear();
    for _ in 0..6 {
        let core = js::core(vm);
        let sizes = std::mem::take(&mut core.found.sizes);
        for (n, new) in sizes {
            let old = core.bars.remembered.entry(n).or_default();
            *old = [new[0].or(old[0]), new[1].or(old[1])];
        }
        core.forget_sizes();
        if !core.find_shown() {
            break;
        }
        core.mark(Dirty::Layout);
        core.update();
    }
    let core = js::core(vm);
    let now: HashMap<NodeId, bool> = core.found.autos.iter().map(|&n| (n, !core.bars.shown.contains(&n))).collect();
    let news: Vec<(NodeId, bool)> = core.found.autos.iter().map(|&n| (n, now[&n])).filter(|(n, s)| core.found.told.get(n) != Some(s)).collect();
    core.found.told = now;
    for (n, skipped) in news {
        js::later(vm, n, skipped);
    }
}
