//! What stays of a layout for the next one. Most changes of a page affect few
//! boxes, but the tree of boxes is made anew each time. Comparing it with the
//! last one tells which boxes have the same contents as before, and those
//! that also get the same room are copied from the last layout.

use crate::boxes::*;
use crate::patch::Links;
use crate::*;
use std::cell::RefCell;

/// The styles of boxes without an element, by the address of the style that
/// they are made from, which is kept here so that nothing else gets it.
#[derive(Default)]
pub(crate) struct Derived {
    old: HashMap<*const ComputedStyle, (Rc<ComputedStyle>, Vec<Way>)>,
    new: HashMap<*const ComputedStyle, (Rc<ComputedStyle>, Vec<Way>)>,
    followed: usize,
}
/// What a style was made for, and what came out.
type Way = (Option<(Display, bool)>, Rc<ComputedStyle>);

impl Derived {
    pub fn get(&mut self, from: &Rc<ComputedStyle>, why: Option<(Display, bool)>, make: impl FnOnce() -> ComputedStyle) -> Rc<ComputedStyle> {
        let at = Rc::as_ptr(from);
        let entry = self.new.entry(at).or_insert_with(|| self.old.remove(&at).unwrap_or_else(|| (from.clone(), Vec::new())));
        if let Some(w) = entry.1.iter().find(|w| w.0 == why) {
            return w.1.clone();
        }
        let s = Rc::new(make());
        entry.1.push((why, s.clone()));
        s
    }
    /// Has the styles that were made from some that are replaced follow those
    /// if the text looks different now. Returns false if that cannot be done.
    fn follow(&mut self, swaps: &mut HashMap<*const ComputedStyle, Rc<ComputedStyle>>) -> bool {
        let mut todo: Vec<*const ComputedStyle> = swaps.keys().copied().collect();
        while let Some(at) = todo.pop() {
            for all in [&mut self.old, &mut self.new] {
                let Some((from, _)) = all.get(&at) else { continue };
                let new = swaps[&at].clone();
                if from.text == new.text {
                    continue;
                }
                let Some((from, mut ways)) = all.remove(&at) else { continue };
                for (_, s) in &mut ways {
                    if !Rc::ptr_eq(&s.text, &from.text) {
                        return false;
                    }
                    let to = Rc::new(ComputedStyle { text: new.text.clone(), ..(**s).clone() });
                    todo.push(Rc::as_ptr(s));
                    swaps.insert(Rc::as_ptr(s), to.clone());
                    *s = to;
                }
                all.insert(Rc::as_ptr(&new), (new, ways));
            }
        }
        true
    }
    /// The same for one style, which others may still use. Gives the styles
    /// that were made from it with those that take their places.
    fn follow_one(&mut self, old: &Rc<ComputedStyle>, new: &Rc<ComputedStyle>) -> Option<Vec<(Rc<ComputedStyle>, Rc<ComputedStyle>)>> {
        let mut out = vec![(old.clone(), new.clone())];
        if old.text == new.text {
            return Some(out);
        }
        self.followed += 1;
        if self.followed > 500 {
            // Most of these are in nobody's use any more.
            self.followed = 0;
            for all in [&mut self.old, &mut self.new] {
                all.retain(|_, (from, _)| Rc::strong_count(from) > 1);
            }
        }
        let mut at = 0;
        while let Some((from, to)) = out.get(at).cloned() {
            at += 1;
            let key = Rc::as_ptr(&from);
            let Some((_, ways)) = self.new.get(&key).or_else(|| self.old.get(&key)) else { continue };
            for (why, s) in ways.clone() {
                if !Rc::ptr_eq(&s.text, &from.text) {
                    return None;
                }
                let made = self.get(&to, why, || ComputedStyle { text: to.text.clone(), ..(*s).clone() });
                out.push((s, made));
            }
        }
        Some(out)
    }
    /// Forgets what was not asked for since the last time.
    pub fn turn(&mut self) {
        self.old = std::mem::take(&mut self.new);
    }
}

/// What layout knows about the last time.
#[derive(Default)]
pub struct Kept {
    pub(crate) derived: Derived,
    last: Option<Last>,
    /// The styles that boxes are still to get, in this order.
    swapped: Vec<Swapped>,
}

struct Last {
    tree: BoxTree,
    measured: HashMap<BoxId, Vec<([u32; 6], u64, Measured)>>,
    /// What it takes to keep the boxes, if that is possible.
    whole: Option<Whole>,
    /// Whether some of the boxes were made later than others, so that their
    /// order has gaps.
    patched: bool,
    outlines: HashMap<String, Option<Outline>>,
    elements: HashMap<NodeId, [bool; 2]>,
    size: f32,
    quirks: bool,
    fonts: u64,
}

/// What boxes were made of.
struct Whole {
    root: BoxId,
    links: Links,
    styles: rustium_css::Noted,
    counters: Rc<rustium_css::CounterStyles>,
    /// How many changes the document had seen.
    changes: u64,
    page: NodeId,
    top: Vec<NodeId>,
    /// About contents that are left out, and the text that is edited.
    shown: (HashSet<NodeId>, HashSet<NodeId>, HashMap<NodeId, [Option<f32>; 2]>, Option<NodeId>),
    window: (f32, f32),
}
impl Whole {
    fn new(tree: &BoxTree, root: BoxId, doc: &Document, styles: &StyleTree, bars: &Scrollbars, window: (f32, f32)) -> Option<Whole> {
        if !crate::patch::is_usual(doc, styles) {
            if WHY.with(|w| *w) {
                eprintln!("rustium: all boxes: math {} carousels {} overlay {} scopes {}", doc.has_math, styles.carousels.len(), doc.overlay.is_some(), doc.scopes.len());
            }
            return None;
        }
        Some(Whole {
            root,
            links: Links::new(tree, doc)?,
            styles: styles.note(),
            counters: styles.counters.clone(),
            changes: doc.changes(),
            page: doc.page,
            top: doc.top_layer.clone(),
            shown: shown(bars),
            window,
        })
    }
}
fn shown(b: &Scrollbars) -> (HashSet<NodeId>, HashSet<NodeId>, HashMap<NodeId, [Option<f32>; 2]>, Option<NodeId>) {
    (b.shown.clone(), b.opened.clone(), b.remembered.clone(), b.editing)
}

thread_local! {
    /// Whether to tell why boxes were made anew.
    pub(crate) static WHY: bool = std::env::var("RUSTIUM_LAYOUT").is_ok_and(|v| v == "why");
}

impl Kept {
    /// Brings the boxes of the last layout up to date.
    pub(crate) fn patch(&mut self, doc: &Document, styles: &StyleTree, bars: &Scrollbars, images: &Watched, fonts: u64, window: (f32, f32)) -> Option<(BoxTree, BoxId)> {
        let quirks = doc.quirks == QuirksMode::Quirks;
        if WHY.with(|w| *w) && self.last.as_ref().is_none_or(|l| l.whole.is_none()) {
            eprintln!("rustium: all boxes: nothing kept");
        }
        let last = self.last.as_mut()?;
        let why = |s: &str| if WHY.with(|w| *w) { eprintln!("rustium: all boxes: {s}") };
        let whole = last.whole.as_mut()?;
        let same = last.quirks == quirks && last.fonts == fonts && last.size == bars.size && whole.page == doc.page;
        if !same || quirks && whole.window != window || !bars.anchored.is_empty() || !bars.implicit.is_empty() {
            why("other settings");
            return None;
        }
        // The element that is edited has no dots, which few have anyway.
        if whole.shown.3 != bars.editing && !last.tree.dots_gone && bars.editing.is_none_or(|n| last.tree.dotted(n).is_empty()) {
            whole.shown.3 = bars.editing;
        }
        if !crate::patch::is_usual(doc, styles) || !Rc::ptr_eq(&whole.counters, &styles.counters) || whole.top != doc.top_layer || whole.shown != shown(bars) {
            why("something unusual");
            return None;
        }
        let Some(mut nodes) = doc.changed_since(whole.changes) else {
            why("too many changes");
            return None;
        };
        let mut found = styles.changes(&mut whole.styles);
        let count = nodes.len();
        nodes.append(&mut found);
        let changed: HashSet<&str> = last.outlines.iter().filter(|(k, o)| images.get(k) != **o).map(|(k, _)| &**k).collect();
        let mut tree = std::mem::take(&mut last.tree);
        tree.settle();
        match crate::patch::patch(&mut tree, &mut whole.links, doc, styles, bars, &mut self.derived, &nodes, &changed) {
            Ok(mut stale) => {
                why(&format!("only {} stale", stale.len()));
                if whole.links.compare_bars(&tree, &last.elements, &bars.elements, &mut stale).is_none() {
                    why("scroll bars");
                    self.last = None;
                    return None;
                }
                if let Some(n) = bars.editing {
                    tree.show_all(n);
                }
                last.patched = true;
                for id in stale {
                    last.measured.remove(&id);
                }
                (whole.changes, whole.window) = (doc.changes(), window);
                Some((tree, whole.root))
            }
            Err(true) => {
                why(&format!("{count} nodes and {} styles changed, {:?}", nodes.len() - count, nodes.iter().take(6).map(|&n| doc.element(n).map(|e| &e.name)).collect::<Vec<_>>()));
                last.whole = None;
                last.tree = tree;
                None
            }
            Err(false) => {
                why("no room");
                self.last = None;
                None
            }
        }
    }
}

/// A box that was laid out on its own, and how.
pub(crate) type Trial = (BoxId, [u32; 6], u64);

/// How a fragment was made, and how it was then.
#[derive(Clone, Debug)]
pub(crate) struct Made {
    pub how: Trial,
    size: (f32, f32),
    margin: [f32; 4],
    baselines: [Option<f32>; 4],
    kids: usize,
    pending: Vec<Pending>,
    /// The margin at its end, and whether margins collapse through it, for
    /// blocks that share the formatting context around them.
    /// The last is the free space at its end.
    pub flow: Option<(crate::block::Margin, bool, f32)>,
    /// How far the table around has moved what is in it down, for a cell,
    /// which has got another height as well.
    pub cell: Option<f32>,
}

/// Styles that take the places of others.
enum Swapped {
    /// In all boxes. The old ones stay as long as boxes have them.
    All(HashMap<*const ComputedStyle, Rc<ComputedStyle>>),
    /// In those of an element or a pseudo-element.
    One(NodeId, Option<PseudoElement>, Pairs),
}
type Pairs = Rc<[(Rc<ComputedStyle>, Rc<ComputedStyle>)]>;

impl Kept {
    /// The styles to replace for an element that gets another one: its own and
    /// those of the boxes without an element in it. `None` if they cannot be
    /// told.
    pub fn pairs(&mut self, old: &Rc<ComputedStyle>, new: &Rc<ComputedStyle>) -> Option<Pairs> {
        self.derived.follow_one(old, new).map(Rc::from)
    }
    /// Has the boxes of an element follow what was done to its fragments.
    pub fn swap_one(&mut self, n: NodeId, of: Option<PseudoElement>, pairs: Pairs) {
        self.swapped.push(Swapped::One(n, of, pairs));
        if self.swapped.len() > 500 {
            self.catch_up();
        }
    }
    /// Adds the styles of boxes without an element to those of elements that
    /// are to be replaced. If it says that this does not work, the next layout
    /// has to be a real one.
    pub fn follow(&mut self, swaps: &mut HashMap<*const ComputedStyle, Rc<ComputedStyle>>) -> bool {
        self.derived.follow(swaps)
    }
    /// Styles have changed in the fragments, in ways that make no difference
    /// for layout.
    pub fn swap(&mut self, new: &HashMap<*const ComputedStyle, Rc<ComputedStyle>>) {
        if !matches!(self.swapped.last(), Some(Swapped::All(l)) if l.len() < 100) {
            self.swapped.push(Swapped::All(HashMap::default()));
        }
        let Some(Swapped::All(all)) = self.swapped.last_mut() else { return };
        for s in all.values_mut() {
            if let Some(n) = new.get(&Rc::as_ptr(s)) {
                *s = n.clone();
            }
        }
        // Boxes that have a style that is known here already are to get another.
        for (&k, s) in new {
            all.entry(k).or_insert_with(|| s.clone());
        }
        if self.swapped.len() > 500 {
            self.catch_up();
        }
    }
    /// Gives the boxes the styles that have come since the last layout.
    pub(crate) fn catch_up(&mut self) {
        let all = std::mem::take(&mut self.swapped);
        let Some(last) = &mut self.last else { return };
        for one in all {
            let (n, of, pairs) = match one {
                Swapped::All(new) => {
                    for b in last.tree.all_mut() {
                        if let Some(s) = new.get(&Rc::as_ptr(&b.style)) {
                            b.style = s.clone();
                        }
                    }
                    continue;
                }
                Swapped::One(n, of, pairs) => (n, of, pairs),
            };
            let known = last.whole.as_ref().filter(|_| of.is_none()).and_then(|w| w.links.of(n).ok()).flatten();
            let mut todo = match known {
                Some(id) => vec![id],
                None => {
                    let is = |b: &BoxNode| match b.of {
                        Some(o) => (o.0, Some(o.1)) == (n, of),
                        None => of.is_none() && b.node == Some(n),
                    };
                    last.tree.all().enumerate().filter(|(_, b)| is(b)).map(|(i, _)| BoxId(i as u32)).collect()
                }
            };
            while let Some(id) = todo.pop() {
                let b = last.tree.get(id);
                let nobodys = |&&k: &&BoxId| {
                    let k = last.tree.get(k);
                    k.of.is_none() && (k.node.is_none() || matches!(k.kind, BoxKind::Text(_)))
                };
                todo.extend(b.children.iter().filter(nobodys));
                if let Some((_, new)) = pairs.iter().find(|p| Rc::ptr_eq(&p.0, &b.style)) {
                    last.tree.get_mut(id).style = new.clone();
                }
            }
        }
    }
}

/// Notes what is said about images.
pub(crate) struct Watched<'a> {
    pub from: ImageSizes<'a>,
    pub seen: RefCell<HashMap<String, Option<Outline>>>,
}
impl Watched<'_> {
    pub fn get(&self, key: &str) -> Option<Outline> {
        if let Some(o) = self.seen.borrow().get(key) {
            return *o;
        }
        let o = (self.from)(key);
        self.seen.borrow_mut().insert(key.into(), o);
        o
    }
}

const NONE: u32 = u32::MAX;

/// The last layout, as far as the new tree of boxes is the same.
pub(crate) struct Again<'a> {
    last: &'a Last,
    /// The boxes are the ones from before, except for these.
    links: Option<&'a Links>,
    /// The boxes that were there before, by new box, and the other way round.
    was: Vec<u32>,
    now: Vec<u32>,
    /// The fragment of each box in the last page.
    fragments: RefCell<Vec<*const Fragment>>,
    /// Whether only those are known that are in boxes that change.
    few: std::cell::Cell<bool>,
    page: &'a Fragment,
    /// Equal styles that have taken the place of others.
    styles: HashMap<*const ComputedStyle, Rc<ComputedStyle>>,
    /// The new numbers in the order, if they are not all moved alike.
    orders: HashMap<u32, u32>,
}

/// Whether what is remembered about boxes says all there is to know.
fn is_simple(tree: &BoxTree, bars: &Scrollbars) -> bool {
    tree.initials.is_empty()
        && tree.combined.is_empty()
        && tree.parents.is_empty()
        && bars.anchored.is_empty()
        && bars.implicit.is_empty()
        && !tree.all().any(|b| b.settled || b.style.is_out_of_flow() && anchor::is_anchored(&b.style) || b.style.raw("margin-trim").is_some())
}

impl<'a> Again<'a> {
    pub fn new(kept: &'a Kept, page: &'a Fragment, tree: &BoxTree, root: BoxId, bars: &Scrollbars, images: &Watched, quirks: bool, fonts: u64, same: bool) -> Option<Again<'a>> {
        let last = kept.last.as_ref()?;
        if let Some(w) = last.whole.as_ref().filter(|_| same) {
            let out = Again { last, links: Some(&w.links), was: Vec::new(), now: Vec::new(), fragments: vec![std::ptr::null(); tree.all().count()].into(), few: true.into(), page, styles: HashMap::default(), orders: HashMap::default() };
            out.note(page, true);
            return Some(out);
        }
        if last.quirks != quirks || last.fonts != fonts || last.size != bars.size {
            return None;
        }
        let changed: HashSet<&str> = last.outlines.iter().filter(|(k, o)| images.get(k) != **o).map(|(k, _)| &**k).collect();
        // Boxes of elements and texts by what they are for. What is there more
        // than once is told apart by nothing.
        let count = last.tree.all().count();
        let mut parents = vec![NONE; count];
        let mut places: HashMap<(NodeId, u32, Option<PseudoElement>), u32> = HashMap::with_capacity_and_hasher(count, Default::default());
        for (i, b) in last.tree.all().enumerate() {
            for k in &b.children {
                if let Some(p) = parents.get_mut(k.0 as usize) {
                    *p = i as u32;
                }
            }
            if let Some(k) = name(b) {
                places.entry(k).and_modify(|p| *p = NONE).or_insert(i as u32);
            }
        }
        let mut order = vec![root];
        let mut at = 0;
        while at < order.len() {
            let b = tree.get(order[at]);
            order.extend(b.children.iter().chain(&b.legend).copied());
            at += 1;
        }
        let same_bars = last.elements == bars.elements;
        let mut out = Again { last, links: None, was: vec![NONE; tree.all().count()], now: vec![NONE; count], fragments: vec![std::ptr::null(); count].into(), few: false.into(), page, styles: HashMap::default(), orders: HashMap::default() };
        // The likely partner of each box, and whether it is the same.
        let mut likely = vec![NONE; out.was.len()];
        for id in order.into_iter().rev() {
            let b = tree.get(id);
            let old = match name(b) {
                Some(k) => places.get(&k).copied().unwrap_or(NONE),
                None => {
                    // Boxes without a name go by what they hold.
                    let kid = b.children.first().map_or(NONE, |k| likely[k.0 as usize]);
                    if kid == NONE { NONE } else { parents[kid as usize] }
                }
            };
            if old == NONE {
                continue;
            }
            likely[id.0 as usize] = old;
            let o = last.tree.get(BoxId(old));
            let is = |k: &BoxId, p: &BoxId| out.was[k.0 as usize] == p.0;
            let kids = b.children.len() == o.children.len() && b.children.iter().zip(&o.children).all(|(k, p)| is(k, p));
            let legend = match (&b.legend, &o.legend) {
                (None, None) => true,
                (Some(k), Some(p)) => is(k, p),
                _ => false,
            };
            let bars = same_bars || b.node.is_none_or(|n| last.elements.get(&n) == bars.elements.get(&n));
            if kids && legend && bars && out.now[old as usize] == NONE && is_same(b, o, &changed) {
                out.was[id.0 as usize] = old;
                out.now[old as usize] = id.0;
                b.intrinsic.set(o.intrinsic.get());
                b.inner.set(o.inner.get());
                if last.patched {
                    out.orders.insert(o.order, b.order);
                }
                if !Rc::ptr_eq(&b.style, &o.style) {
                    out.styles.insert(Rc::as_ptr(&o.style), b.style.clone());
                }
            }
        }
        out.note(page, false);
        Some(out)
    }

    /// Notes what boxes the fragments are of. `few` leaves out what is in those
    /// that will probably be used as they are.
    fn note(&self, f: &Fragment, few: bool) {
        if let Some(m) = &f.made {
            if let Some(p) = self.fragments.borrow_mut().get_mut(m.how.0.0 as usize) {
                *p = f;
            }
            if few && self.links.is_some_and(|l| !l.is_stale(m.how.0)) {
                return;
            }
        }
        f.children.iter().chain(&f.foreign).for_each(|c| self.note(c, few));
    }
    fn noted(&self, id: BoxId) -> Option<&'a Fragment> {
        if self.fragments.borrow()[id.0 as usize].is_null() && self.few.replace(false) {
            self.note(self.page, false);
        }
        // SAFETY: these are all in the page, which is borrowed for as long.
        unsafe { self.fragments.borrow()[id.0 as usize].as_ref() }
    }

    fn old(&self, id: BoxId) -> Option<BoxId> {
        if let Some(l) = self.links {
            return Some(id).filter(|&i| !l.is_stale(i));
        }
        self.was.get(id.0 as usize).filter(|&&o| o != NONE).map(|&o| BoxId(o))
    }

    pub fn measured(&self, how: &Trial) -> Option<Measured> {
        let all = self.last.measured.get(&self.old(how.0)?)?;
        all.iter().find(|m| (m.0, m.1) == (how.1, how.2)).map(|m| m.2)
    }

    /// A copy of the fragment that a box had, if it was made in the same way.
    pub fn fragment(&self, tree: &BoxTree, how: &Trial) -> Option<Fragment> {
        let old = self.old(how.0)?;
        let f = self.noted(old)?;
        let m = f.made.as_ref()?;
        if (m.how.1, m.how.2) != (how.1, how.2) || m.size.0 != f.w || m.size.1 != f.h && m.cell.is_none() || m.kids != f.children.len() {
            return None;
        }
        let (mut out, pending) = if self.links.is_some() {
            (f.clone(), m.pending.clone())
        } else {
            let pending: Option<Vec<Pending>> = m.pending.iter().map(|p| self.renamed(p)).collect();
            let by = tree.get(how.0).order.wrapping_sub(self.last.tree.get(old).order);
            (self.copy(f, by), pending?)
        };
        (out.x, out.y, out.fixed, out.hidden, out.margin) = (0.0, 0.0, false, false, m.margin);
        [out.first_baseline, out.last_baseline, out.side_baselines[0], out.side_baselines[1]] = m.baselines;
        out.pending = pending;
        if let Some(shift) = m.cell {
            out.h = m.size.1;
            if shift != 0.0 {
                out.children.iter_mut().for_each(|k| k.y -= shift);
            }
        }
        Some(out)
    }

    fn new_id(&self, id: BoxId) -> Option<BoxId> {
        self.now.get(id.0 as usize).filter(|&&n| n != NONE).map(|&n| BoxId(n))
    }
    fn renamed(&self, p: &Pending) -> Option<Pending> {
        let within = match p.within {
            Some(w) => Some(self.new_id(w)?),
            None => None,
        };
        Some(Pending { id: self.new_id(p.id)?, within, ..*p })
    }

    fn copy(&self, f: &Fragment, by: u32) -> Fragment {
        let made = f.made.as_ref().and_then(|m| {
            let pending: Option<Vec<Pending>> = m.pending.iter().map(|p| self.renamed(p)).collect();
            Some(Box::new(Made { how: (self.new_id(m.how.0)?, m.how.1, m.how.2), pending: pending?, ..(**m).clone() }))
        });
        let all = |l: &[Fragment]| l.iter().map(|c| self.copy(c, by)).collect();
        Fragment {
            x: f.x - f.stuck.0,
            y: f.y - f.stuck.1,
            stuck: (0.0, 0.0),
            style: self.styles.get(&Rc::as_ptr(&f.style)).unwrap_or(&f.style).clone(),
            kind: f.kind.clone(),
            children: all(&f.children),
            foreign: all(&f.foreign),
            order: if f.order == 0 { 0 } else { self.orders.get(&f.order).copied().unwrap_or(f.order.wrapping_add(by)) },
            parts: f.parts.clone(),
            tracks: f.tracks.clone(),
            columns: f.columns.clone(),
            pending: Vec::new(),
            lines: f.lines.clone(),
            nested: f.nested.clone(),
            beyond: f.beyond.clone(),
            made,
            lean: f.lean.clone(),
            area: f.area.clone(),
            ..*f
        }
    }
}

/// What tells a box from others, for those that have an element or a text.
pub(crate) fn name(b: &BoxNode) -> Option<(NodeId, u32, Option<PseudoElement>)> {
    match b.of {
        Some((n, p)) => Some((n, b.start, Some(p))),
        None => b.node.map(|n| (n, b.start, None)),
    }
}

/// Whether an image is one of those that have changed.
pub(crate) fn shows(r: &Replaced, changed: &HashSet<&str>) -> bool {
    match r {
        Replaced::Image { url, .. } => changed.contains(&**url),
        Replaced::Frame { key } => changed.contains(&*key.replace("canvas:", "frame:")),
        Replaced::Video { key, poster } => changed.contains(&**key) || changed.contains(&**poster),
        _ => false,
    }
}

pub(crate) fn is_same(a: &BoxNode, b: &BoxNode, changed: &HashSet<&str>) -> bool {
    let style = |a: &Rc<ComputedStyle>, b: &Rc<ComputedStyle>| Rc::ptr_eq(a, b) || a == b;
    let marker = match (&a.marker, &b.marker) {
        (None, None) => true,
        (Some(a), Some(b)) => a.content == b.content && a.image.is_none() && b.image.is_none() && style(&a.style, &b.style),
        _ => false,
    };
    let odd = |b: &BoxNode| b.first_line.is_some() || b.collapsed.is_some() || !b.style.raw.is_empty() && (b.style.raw("offset-path").is_some() || b.style.raw("shape-outside").is_some());
    a.kind == b.kind
        && marker
        && (changed.is_empty() || !matches!(&a.kind, BoxKind::Replaced(r) if shows(r, changed)))
        && a.node == b.node
        && a.of == b.of
        && a.control == b.control
        && (a.said, a.fits_content, a.colspan, a.rowspan, a.center_content, a.start, a.is_marker, a.split, a.is_fieldset) == (b.said, b.fits_content, b.colspan, b.rowspan, b.center_content, b.start, b.is_marker, b.split, b.is_fieldset)
        && style(&a.style, &b.style)
        && !odd(a)
        && !odd(b)
}

impl Layouter<'_> {
    /// Whether what comes out for a box follows from it and its room alone.
    fn is_alone(&self, id: BoxId) -> bool {
        self.keeps
            && !self.in_columns
            && (id.0 as usize) < self.boxes
            && self.trim.is_none_or(|t| t.0 != id || t.1 == [false; 2])
            && self.joined.is_none_or(|j| j.0 != id)
            && self.reach.is_none_or(|j| j.0 != id)
            && match self.style(id).display {
                // Borders that are shared depend on what is around.
                Display::TableCell => !self.style(id).text.border_collapse,
                d => !d.is_table_part(),
            }
    }
    /// How a box with a formatting context of its own is laid out, if that
    /// can be remembered.
    pub(crate) fn how(&self, id: BoxId, c: &Constraint) -> Option<Trial> {
        let s = self.style(id);
        let isolated = s.display.is_inline_level() || s.is_floating() || s.is_out_of_flow();
        ((isolated || self.decorations.is_empty()) && self.is_alone(id)).then(|| (id, c.key(), self.subgrid_key(id)))
    }
    /// The same for a block that shares one, without floats around.
    pub(crate) fn how_in_flow(&self, id: BoxId, c: &Constraint, flow: &crate::block::Flow) -> Option<Trial> {
        let open = self.decorations.is_empty() && self.clamp.is_none() && !self.clamp_trim && !self.spans && flow.floats.is_unused();
        (open && self.is_alone(id)).then(|| {
            let mut key = c.key();
            key[5] |= 1 << 16;
            let mut more = self.subgrid_key(id);
            if self.rubies && self.ahead != (0.0, 0.0) {
                let bits = (self.ahead.0.to_bits() as u64) << 32 | self.ahead.1.to_bits() as u64;
                more ^= bits.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            }
            (id, key, more)
        })
    }
    pub(crate) fn again(&self, how: &Trial) -> Option<Fragment> {
        let mut f = self.last?.fragment(self.tree, how)?;
        if let Some(m) = &mut f.made {
            m.how.0 = how.0;
            m.cell = None;
        }
        Some(f)
    }
    pub(crate) fn keep(&self, how: Trial, f: &mut Fragment, flow: Option<(crate::block::Margin, bool, f32)>) {
        f.made = Some(Box::new(Made {
            how,
            size: (f.w, f.h),
            margin: f.margin,
            baselines: [f.first_baseline, f.last_baseline, f.side_baselines[0], f.side_baselines[1]],
            kids: f.children.len(),
            pending: f.pending.clone(),
            flow,
            cell: None,
        }));
    }
}

/// Whether anything of a layout can be used again.
pub(crate) fn can_keep(tree: &BoxTree, bars: &Scrollbars, turn: Turn) -> bool {
    turn == Turn::default() && is_simple(tree, bars)
}

impl Kept {
    /// `whole` has what the boxes were made of if they are not those from before.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn store(&mut self, keeps: bool, tree: BoxTree, root: BoxId, new: HashMap<Trial, Measured>, outlines: HashMap<String, Option<Outline>>, doc: &Document, styles: &StyleTree, bars: &Scrollbars, window: (f32, f32), fonts: u64, same: bool) {
        let old = self.last.take();
        let (mut all, mut measured, mut whole, patched) = old.map(|l| (l.outlines, l.measured, l.whole, l.patched)).unwrap_or_default();
        all.extend(outlines);
        if !keeps || all.len() >= 4096 {
            if WHY.with(|w| *w) {
                eprintln!("rustium: all boxes: keeps {keeps} {}", all.len());
            }
            return;
        }
        if !same {
            measured.clear();
            whole = Whole::new(&tree, root, doc, styles, bars, window);
        }
        for ((id, a, b), m) in new {
            let list = measured.entry(id).or_default();
            match list.iter_mut().find(|l| (l.0, l.1) == (a, b)) {
                Some(l) => l.2 = m,
                None => {
                    if list.len() >= 16 {
                        list.clear();
                    }
                    list.push((a, b, m));
                }
            }
        }
        self.last = Some(Last { tree, measured, whole, patched: patched && same, outlines: all, elements: bars.elements.clone(), size: bars.size, quirks: doc.quirks == QuirksMode::Quirks, fonts });
    }
}

/// The first difference between two layouts, for looking for mistakes.
pub fn difference(a: &Fragment, b: &Fragment) -> Option<String> {
    // Only which box comes first matters.
    fn ranks(f: &Fragment, out: &mut std::collections::BTreeSet<u32>) {
        out.insert(f.order);
        f.children.iter().chain(&f.foreign).for_each(|c| ranks(c, out));
    }
    let of = |f: &Fragment| {
        let mut all = Default::default();
        ranks(f, &mut all);
        all.into_iter().enumerate().map(|(i, o)| (o, i)).collect::<HashMap<u32, usize>>()
    };
    let found = differs(a, b, &of(a), &of(b));
    if found.as_ref().is_some_and(|f| f.starts_with("kind")) {
        fn list(f: &Fragment, out: &mut Vec<(u32, u32)>) {
            out.push((f.order, f.node.map_or(0, |n| n.0)));
            f.children.iter().chain(&f.foreign).for_each(|c| list(c, out));
        }
        for f in [a, b] {
            let mut all = Vec::new();
            list(f, &mut all);
            eprintln!("orders: {:?}", all.iter().take(60).collect::<Vec<_>>());
        }
    }
    found
}
fn differs(a: &Fragment, b: &Fragment, p_ranks: &HashMap<u32, usize>, q_ranks: &HashMap<u32, usize>) -> Option<String> {
    let near = |a: f32, b: f32| (a - b).abs() < 0.001;
    let place = |f: &Fragment| [f.x - f.stuck.0, f.y - f.stuck.1, f.w, f.h];
    let (p, q) = (place(a), place(b));
    let say = |what: &str| Some(format!("{what}: {:?} {:?} {p:?} {q:?}", a.node, a.of));
    if !(0..4).all(|i| near(p[i], q[i])) {
        return say("place");
    }
    if a.node != b.node || a.of != b.of || a.kind != b.kind || p_ranks[&a.order] != q_ranks[&b.order] || a.split != b.split {
        let of = |f: &Fragment, order| format!("{:?} {:?} {} {order} {:?}", f.node, f.of, f.kind == a.kind, f.split);
        return say(&format!("kind or order ({}) ({})", of(a, p_ranks[&a.order]), of(b, q_ranks[&b.order])));
    }
    if (a.fixed, a.hidden, a.padding, a.margin, a.bars, a.flow, a.outside, &a.columns, &a.parts) != (b.fixed, b.hidden, b.padding, b.margin, b.bars, b.flow, b.outside, &b.columns, &b.parts) {
        return say("edges");
    }
    if a.style != b.style {
        let (x, y) = (format!("{:#?}", a.style), format!("{:#?}", b.style));
        let other = x.lines().zip(y.lines()).find(|(x, y)| x != y);
        return say(&format!("style {other:?}"));
    }
    if a.children.len() != b.children.len() || a.foreign.len() != b.foreign.len() {
        return say("number of children");
    }
    a.children.iter().zip(&b.children).chain(a.foreign.iter().zip(&b.foreign)).find_map(|(a, b)| differs(a, b, p_ranks, q_ranks))
}
