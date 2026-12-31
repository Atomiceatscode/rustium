//! Moves what does not fit at the end of a column to the next one, for content
//! with parts beside each other: flex containers, grids and tables.
//!
//! In a strip that is cut at certain places everything is cut at the same ones.
//! That works for blocks and lines, where one comes after the other. What is in
//! the cells of a row, though, has to be cut apart on its own (CSS
//! Fragmentation 3 §2.1, "parallel fragmentation flows"). So here the columns
//! are places in the strip, one for every column height, and boxes and lines
//! move down to the next one if they would lie across it.

use crate::columns::{avoids, divisible, in_flow, least_lines, wish, word};
use crate::*;
use std::cell::Cell;

const EPS: f32 = 0.004;

/// Whether this has cells, by itself or in rows.
fn is_row(f: &Fragment) -> bool {
    f.style.display.is_table() || f.style.display.is_table_part() && f.style.display != Display::TableCell
}

/// Whether something in a table only has a background or a border, and is there
/// because of the cells. They are beside it rather than inside.
fn is_strip(c: &Fragment) -> bool {
    let line = c.node.is_none() && c.of.is_none() && c.style.display == Display::Block;
    c.children.is_empty() && (line || c.style.display.is_table_part() && c.style.display != Display::TableCell)
}

/// The boxes of a flex container, a grid or a table that can be divided.
fn items(f: &Fragment) -> Vec<usize> {
    let table = is_row(f);
    (0..f.children.len()).filter(|&i| in_flow(&f.children[i]) && !(table && is_strip(&f.children[i]))).collect()
}

pub(crate) fn is_parallel(f: &Fragment) -> bool {
    matches!(f.style.display, Display::Flex | Display::Grid) || is_row(f)
}

/// Where the columns start in the strip.
pub(crate) struct Pager {
    /// That of the tallest column.
    height: f32,
    /// Those of the first columns; the last one is that of all others.
    heights: Vec<f32>,
    /// The columns that something has moved to, and those after one that is
    /// taller than the others.
    starts: Vec<f32>,
    /// Something sticks out of its column, or is cut where it should not be.
    pub over: Cell<bool>,
    /// Nothing below this can be seen, so it needs no columns.
    clip: f32,
    /// Where the lowest box ends.
    pub low: f32,
    /// Where the lowest positioned box does.
    pub deep: f32,
    /// Whether a box that is as tall as its content cuts off the rest.
    clipped: bool,
    /// Where the container was before.
    base: f32,
    /// How far what started at a place and after it has moved, and the order
    /// of the box that did.
    pub moves: Vec<(f32, f32, u32)>,
    /// That of the box that is divided now.
    order: u32,
    /// What the boxes around repeat at the start and end of every column.
    around: (f32, f32),
    /// The box is an item of a flex container or a grid, which may be taller
    /// than its content.
    item: bool,
    /// Forced breaks are left out.
    pub flat: bool,
}

/// What a break before a box needs to know about it.
struct Kid {
    /// The border box in its container, as if it was not positioned.
    y: f32,
    h: f32,
    /// How much has to fit into the rest of a column to start there.
    lead: f32,
    /// How much has to stay with the end of it.
    tail: f32,
    /// There is nothing in it, so nowhere that breaks are better.
    hollow: bool,
    /// Whether breaks before and after it are forced or to be avoided.
    before: (bool, bool),
    after: (bool, bool),
}

impl Kid {
    /// How much has to be together with what comes before.
    fn start(&self) -> f32 {
        if self.hollow && self.tail > 0.0 { self.h + self.tail } else { self.lead.max(self.h.min(1.0)) }
    }
    /// How much of it there has to be room for, of which there is some.
    fn need(&self, room: f32) -> f32 {
        if self.hollow && self.tail > 0.0 && self.h <= room + EPS { self.h + self.tail } else { self.lead }
    }
}

/// The space that a box has below its content.
fn edge(f: &Fragment) -> f32 {
    f.style.border(BOTTOM) + f.padding[BOTTOM]
}

/// Where the content in a box ends, and where it does with its floats.
fn ends(f: &Fragment) -> (f32, f32) {
    let low = |c: &Fragment| c.y - shift_of(c) + c.h;
    let end = f.children.iter().filter(|c| in_flow(c)).map(low).fold(f32::NEG_INFINITY, f32::max);
    let deep = f.children.iter().filter(|c| divisible(c) && in_flow(c)).map(|c| c.y - shift_of(c) + ends(c).1);
    let floats = f.children.iter().filter(|c| c.style.is_floating()).map(|c| low(c) + c.margin[BOTTOM]);
    (end, floats.chain(deep).fold(end, f32::max))
}

/// Where a box ends with its margin.
fn below(c: &Fragment) -> f32 {
    c.y - shift_of(c) + c.h + if c.style.display == Display::TableCell { 0.0 } else { c.margin[BOTTOM] }
}

/// The boxes in rows: a row has all that begin before it ends. Gives where the
/// rows start.
pub(crate) fn rows(f: &Fragment) -> Vec<(f32, Vec<usize>)> {
    let kids = &f.children;
    let mut order = items(f);
    order.sort_by(|&a, &b| kids[a].y.total_cmp(&kids[b].y));
    let mut out: Vec<(f32, Vec<usize>)> = Vec::new();
    let mut low = f32::NEG_INFINITY;
    for i in order {
        let y = kids[i].y - shift_of(&kids[i]);
        match out.last_mut() {
            Some(r) if y < low - EPS || y <= r.0 + EPS => r.1.push(i),
            _ => out.push((y, vec![i])),
        }
        low = low.max(below(&kids[i]));
    }
    out
}

fn clears(f: &Fragment) -> bool {
    f.style.clear != Clear::None
}

impl Pager {
    pub fn new(heights: &[f32]) -> Pager {
        let heights: Vec<f32> = heights.iter().map(|h| h.max(1.0)).collect();
        Pager { height: heights.iter().copied().fold(1.0, f32::max), heights, deep: 0.0, starts: vec![0.0], over: Cell::new(false), clip: f32::INFINITY, low: 0.0, clipped: false, base: 0.0, moves: Vec::new(), order: 0, item: false, around: (0.0, 0.0), flat: false }
    }

    /// Divides the content of a strip. Gives how tall it has become.
    pub fn run(&mut self, kids: &mut Vec<Fragment>, lines: &mut Option<Box<[f32]>>, s: &Rc<ComputedStyle>, bottom: f32) -> f32 {
        if lines.is_some() {
            let mut f = Fragment::new(s.clone(), None, 0.0, bottom);
            f.children.extend(std::mem::take(kids));
            f.lines = lines.take();
            self.lead_of(&f, 0.0);
            let grown = self.lines(&mut f, 0.0, 0.0);
            self.others(&mut f.children, 0.0, grown, true, false);
            (*kids, *lines) = (f.children.take(), f.lines);
            return self.low.max(bottom + grown);
        }
        let all: Vec<usize> = (0..kids.len()).collect();
        let grown = self.stack(kids, &all, 0.0, 0.0, 0.0, false);
        self.others(kids, 0.0, grown, false, false);
        self.low.max(bottom + grown)
    }

    /// How far something has moved that was at a place in the strip. Boxes
    /// that come after it do not count.
    pub fn moved(&self, y: f32, order: u32) -> f32 {
        let mut best = (f32::NEG_INFINITY, 0.0, 0);
        for &m in self.moves.iter().filter(|m| m.0 <= y + 0.02 && m.2 < order) {
            if m.0 >= best.0 {
                best = m;
            }
        }
        best.1
    }

    /// Start of the columns up to some place.
    pub fn columns(&self, bottom: f32) -> Vec<f32> {
        let mut out = self.starts.clone();
        loop {
            let next = out[out.len() - 1] + self.tall(out.len() - 1);
            if next > bottom - EPS || out.len() >= 5000 {
                return out;
            }
            out.push(next);
        }
    }

    fn tall(&self, k: usize) -> f32 {
        self.heights.get(k).or(self.heights.last()).copied().unwrap_or(1.0)
    }

    /// Where the column ends that some place is in.
    pub fn limit(&self, y: f32) -> f32 {
        self.start_after(y + self.around.1) - self.around.1
    }
    /// Where the next column starts after some place.
    pub fn next(&self, y: f32) -> f32 {
        self.start_after(y + self.around.1) + self.around.0
    }
    /// Whether something ends where a column does.
    fn at_end(&self, y: f32) -> bool {
        let y = y + self.around.1;
        y > EPS && self.start_after(y - 2.0 * EPS) <= y + EPS
    }
    /// Where the next column starts after something that is not empty and ends
    /// at a place.
    fn resume(&self, end: f32) -> f32 {
        self.next(if self.at_end(end) { end - 2.0 * EPS } else { end })
    }

    /// The start of the first column after some place.
    fn start_after(&self, y: f32) -> f32 {
        if let Some(&s) = self.starts.iter().find(|&&s| s > y + EPS) {
            return s;
        }
        let mut k = self.starts.len() - 1;
        let mut last = self.starts[k];
        while k + 1 < self.heights.len() {
            last += self.tall(k);
            k += 1;
            if last > y + EPS {
                return last;
            }
        }
        let tall = self.tall(k);
        last + ((y + EPS - last) / tall).floor().max(0.0) * tall + tall
    }

    fn at_start(&self, y: f32) -> bool {
        let y = y - self.around.0;
        y <= EPS || self.start_after(y - 2.0 * EPS) <= y + EPS
    }

    pub fn uses(&mut self, y: f32) {
        let y = y - self.around.0;
        while self.starts[self.starts.len() - 1] < y - EPS && self.starts.len() < 5000 {
            self.starts.push(self.starts[self.starts.len() - 1] + self.tall(self.starts.len() - 1));
        }
    }

    fn seen(&self, y: f32) -> bool {
        y < self.clip - EPS && self.starts.len() < 5000
    }

    /// Something from `y` on cannot be divided. If it is taller than a column,
    /// what follows comes in the next one.
    fn solid(&mut self, y: f32, h: f32) {
        if !self.seen(y) {
            return;
        }
        self.low = self.low.max((y + h).min(self.clip));
        let next = self.start_after(y);
        if y + h > self.limit(y) + EPS {
            self.over.set(true);
            self.uses(y);
            if self.starts.iter().all(|&s| s <= y + EPS) {
                self.starts.push((y + h).max(next));
            }
        }
    }

    fn is_whole(&self, f: &Fragment) -> bool {
        if !divisible(f) {
            return true;
        }
        let avoid = avoids(word(&f.style, "break-inside"));
        if avoid && f.h > self.height + EPS {
            self.over.set(true);
        }
        avoid && f.h <= self.height + EPS
    }

    /// How much of a box has to be in the column that it starts in.
    fn lead(&self, f: &Fragment) -> f32 {
        if self.is_whole(f) || avoids(word(&f.style, "break-inside")) {
            return f.h;
        }
        let top = f.style.border(TOP) + f.padding[TOP];
        if let Some(n) = f.nested.as_ref().filter(|n| !n.done && !n.kids.is_empty()) {
            let top = n.corner.1;
            let mut like = Fragment::new(f.style.clone(), None, f.w, f.h);
            like.lines = n.lines.as_ref().map(|l| l.iter().map(|y| y + top).collect());
            if n.lines.is_none() {
                like.children.extend(n.kids.iter().find(|c| in_flow(c)).cloned());
                like.children.iter_mut().for_each(|c| c.y += top);
            }
            return self.lead_of(&like, top).min(self.height);
        }
        self.lead_of(f, top)
    }

    /// The same for the content, which starts at `top`.
    fn lead_of(&self, f: &Fragment, top: f32) -> f32 {
        if let Some(lines) = f.lines.as_deref() {
            let n = lines.len() - 1;
            let (orphans, widows) = least_lines(&f.style);
            // Columns grow for lines that cannot be divided well, but if they
            // don't, too few may come after.
            if n <= widows && lines[n] > self.height + EPS {
                self.over.set(true);
            }
            let least = orphans.min(n);
            // More lines than fit are not kept together.
            let k = (1..=least).rev().find(|&k| lines[k] <= self.height + EPS).unwrap_or(1.min(n));
            if k < least {
                self.over.set(true);
            }
            return if n == 0 { top } else { lines[k] };
        }
        let lead = |c: &Fragment| c.y - shift_of(c) + self.lead(c);
        if is_parallel(f) {
            let rows = rows(f);
            let Some((start, first)) = rows.first() else { return top };
            return first.iter().map(|&i| &f.children[i]).filter(|c| c.y - shift_of(c) <= start + EPS).map(lead).fold(top, f32::max);
        }
        // The space before its first box may be cut.
        let first = f.children.iter().find(|c| in_flow(c)).filter(|c| c.y - shift_of(c) - c.margin[TOP].max(0.0) <= top + EPS);
        first.map_or(top, lead).max(top)
    }

    fn kid(&self, f: &Fragment) -> Kid {
        Kid { y: f.y - shift_of(f), h: f.h, lead: self.lead(f), tail: 0.0, hollow: divisible(f) && f.lines.is_none() && f.nested.is_none() && !f.children.iter().any(in_flow), before: wish(f, "break-before"), after: wish(f, "break-after") }
    }

    /// Divides those boxes that follow each other. `y` is where their container is,
    /// `top` where its content starts there, and `tail` how much has to stay
    /// with the end of the last one. Gives how much taller they are.
    fn stack(&mut self, kids: &mut [Fragment], which: &[usize], y: f32, top: f32, tail: f32, flex: bool) -> f32 {
        let mut infos: Vec<Kid> = which.iter().map(|&i| &kids[i]).filter(|f| in_flow(f)).map(|f| self.kid(f)).collect();
        for i in (0..infos.len()).rev() {
            let k = &infos[i];
            let after = match infos.get(i + 1) {
                Some(n) if (k.after.1 || n.before.1) && !k.after.0 && !n.before.0 => n.y - k.y - k.h + n.start(),
                Some(_) => 0.0,
                None => tail,
            };
            // Too much is not kept together.
            if after > 0.0 && k.hollow && k.h + after <= self.height + EPS {
                infos[i].tail = after;
            } else if after > 0.0 && k.lead + after > self.height + EPS {
                self.over.set(true);
            } else if after > 0.0 {
                let k = &mut infos[i];
                k.tail = after;
                if k.lead >= k.h - EPS {
                    k.lead = k.h + after;
                }
            }
        }
        let mut shift: f32 = 0.0;
        // How far floats have moved, and with them what comes below.
        let mut floated: f32 = 0.0;
        let mut last: Option<(f32, f32)> = None;
        // The margin of the last one, and where it was.
        let mut left = (0.0f32, y + top);
        let mut k = 0;
        for &i in which {
            let f = &mut kids[i];
            if !in_flow(f) {
                if f.style.is_floating() && f.spanner.is_none() {
                    let old = y + f.y - shift_of(f);
                    let mut at = old + shift.max(floated);
                    let (next, need) = (self.next(at), self.lead(f));
                    let need = if need >= f.h - EPS { need + f.margin[BOTTOM].max(0.0) } else { need };
                    if self.seen(at) && at + need > self.limit(at) + EPS && !self.at_start(at) {
                        self.uses(next);
                        at = next;
                    }
                    floated = floated.max(at - old);
                    f.y += at - old;
                    let was = f.h;
                    self.one(f, at, self.base + old - y, 0.0);
                    floated = floated.max(at - old + f.h - was);
                }
                continue;
            }
            let info = &infos[k];
            let old = y + info.y;
            if clears(f) {
                shift = floated.max(shift);
            }
            let mut at = old + shift;
            let forced = k > 0 && !self.flat && (infos[k - 1].after.0 || info.before.0);
            let avoid = k > 0 && (infos[k - 1].after.1 || info.before.1);
            // There may be space before the first one.
            let gap = info.y - f.margin[TOP].max(0.0) > top + EPS;
            let last_ = last.or(gap.then_some((y + top, y + top)));
            // Margins of items stay, but not the gaps.
            let kept = flex && left.0 + f.margin[TOP] >= old - left.1 - EPS && old > left.1 + EPS;
            left = (f.margin[BOTTOM], old + info.h);
            if let (Some((begin, end)), true) = (last_, self.seen(at)) {
                let next = if begin < end - EPS { self.resume(end) } else { self.next(end) };
                if forced {
                    self.uses(next);
                    // The margin after a forced break stays.
                    at = next + f.margin[TOP].max(0.0);
                } else if !self.at_start(at) && self.limit(if last.is_some() { end - 2.0 * EPS } else { end }) <= at + EPS && !avoid && !clears(f) && !kept {
                    // The margin between two columns is gone.
                    let next = self.resume(end);
                    self.uses(next);
                    at = next;
                } else {
                    let next = self.next(at);
                    if at + info.need(self.limit(at) - at) > self.limit(at) + EPS && !self.at_start(at) {
                        self.uses(next);
                        at = next;
                    }
                }
            }
            shift = at - old;
            f.y += shift;
            let was = f.h;
            self.item = flex;
            self.one(f, at, self.base + info.y, info.tail);
            shift += f.h - was;
            last = Some((at, at + f.h));
            k += 1;
        }
        shift
    }

    /// Moves markers along with what they are beside, and divides the boxes that
    /// are placed in a box, which has grown.
    fn others(&mut self, kids: &mut [Fragment], y: f32, grown: f32, inline: bool, parallel: bool) {
        // What is in lines has moved with them.
        let left = |f: &Fragment| f.style.is_out_of_flow() || !inline;
        for f in kids.iter_mut().filter(|f| !in_flow(f) && !f.style.is_floating() && f.spanner.is_none() && left(f)) {
            let old = self.base + f.y;
            let order = if f.order == 0 || parallel { u32::MAX } else { f.order };
            let auto = |i: usize| f.style.inset[i] == Size::Auto;
            if !f.style.is_out_of_flow() || auto(TOP) && auto(BOTTOM) {
                f.y += self.moved(old, order) - (y - self.base);
            } else if auto(TOP) {
                f.y += grown;
            }
            if f.style.is_out_of_flow() {
                let (was, at) = (self.low, y + f.y);
                self.low = 0.0;
                self.one(f, at, old, 0.0);
                if !f.fixed {
                    self.deep = self.deep.max(self.low);
                }
                self.low = was;
            }
        }
    }

    /// Divides one box, whose border box starts at `y` now, and did at `old`.
    fn one(&mut self, f: &mut Fragment, y: f32, old: f32, tail: f32) {
        self.moves.push((old, y - old, f.order));
        let was = f.h;
        let item = std::mem::take(&mut self.item);
        if !self.seen(y) {
            return;
        }
        if self.is_whole(f) && (!divisible(f) || y + f.h <= self.limit(y) + EPS) {
            return self.solid(y, f.h);
        }
        let (base, order) = (self.base, self.order);
        (self.base, self.order) = (old, f.order);
        self.item = item;
        self.divide(f, y, tail);
        (self.base, self.order) = (base, order);
        if f.h != was {
            self.moves.push((old + was, y + f.h - old - was, f.order));
        }
    }

    /// Divides a box that spans all columns of a box in these. Gives where it is
    /// then.
    pub fn settle(&mut self, f: &mut Fragment, mut y: f32) -> f32 {
        if y + self.lead(f) > self.limit(y) + EPS && !self.at_start(y) {
            y = self.next(y);
            self.uses(y);
        }
        let known = self.moves.len();
        self.one(f, y, y, 0.0);
        self.moves.truncate(known);
        y
    }

    /// Divides a box that has columns itself.
    fn columns_in(&mut self, f: &mut Fragment, y: f32, strip: &crate::columns::Strip) {
        let (dx, dy) = strip.corner;
        let made = strip.clone().arrange(&mut Vec::new(), &[], Some((self, y + dy)));
        f.children.retain(|c| c.style.is_out_of_flow());
        for (i, mut c) in made.children.into_iter().enumerate() {
            c.x += dx;
            c.y += dy;
            f.children.insert(i, c);
        }
        f.columns = Some(made.columns.into_iter().map(|[x, y, w, h]| [x + dx, y + dy, w, h]).collect());
        let h = dy + made.height + edge(f);
        let s = &f.style;
        f.h = if s.height != Size::Auto { f.h } else if s.min_height == Size::Auto { h } else { h.max(f.h) };
        f.nested = Some(Box::new(strip.finished()));
    }

    fn divide(&mut self, f: &mut Fragment, y: f32, tail: f32) {
        let (s, was, item) = (f.style.clone(), f.h, std::mem::take(&mut self.item));
        let nested = f.nested.take_if(|n| !n.done && !self.flat);
        let part = s.display.is_table_part() || s.display.is_table();
        let (old, deep) = ends(f);
        let auto = matches!(s.height, Size::Auto) || part;
        // What sticks out of a box does not make it taller.
        let fits = |end: f32| end <= f.h - edge(f) + 0.1;
        let grows = nested.is_none() && auto && f.lines.as_ref().map_or_else(|| fits(old), |l| !item || fits(l[l.len() - 1]));
        let holds = grows && deep > old && fits(deep);
        let (clip, clipped) = (self.clip, self.clipped);
        self.clipped |= s.overflow_y != Overflow::Visible;
        if (!grows || s.height != Size::Auto && s.display == Display::Table) && self.clipped {
            self.clip = clip.min(y + f.h);
        }
        let inner = if grows { tail + edge(f) } else { 0.0 };
        let inner = if inner < self.height { inner } else { 0.0 };
        let around = self.around;
        if s.repeats_edges() {
            self.around = (around.0 + s.border(TOP) + f.padding[TOP], around.1 + edge(f));
        }
        if let Some(strip) = nested {
            self.columns_in(f, y, &strip);
        } else if f.lines.is_some() {
            let end = f.lines.as_ref().map_or(0.0, |l| l[l.len() - 1]);
            let by = self.lines(f, y, inner);
            if grows && item {
                f.h = f.h.max(end + by + edge(f));
            } else if grows {
                f.h += by;
            }
        } else if s.display == Display::Flex && matches!(s.flex_direction, FlexDirection::Column | FlexDirection::ColumnReverse) {
            // Every one of its lines goes on by itself.
            let mut lines: Vec<(f32, f32, Vec<usize>)> = Vec::new();
            for (i, c) in f.children.iter().enumerate().filter(|c| in_flow(c.1)) {
                match lines.iter_mut().find(|l| l.0 < c.x + c.w - EPS && l.1 > c.x + EPS) {
                    Some(l) => (l.0, l.1) = (l.0.min(c.x), l.1.max(c.x + c.w)),
                    None => lines.push((c.x, c.x + c.w, Vec::new())),
                }
                let l = lines.iter().position(|l| l.0 <= c.x + EPS && l.1 >= c.x + c.w - EPS).unwrap_or(0);
                lines[l].2.push(i);
            }
            let top = s.border(TOP) + f.padding[TOP];
            for (_, _, mut l) in lines {
                l.sort_by(|&a, &b| f.children[a].y.total_cmp(&f.children[b].y));
                self.stack(&mut f.children, &l, y, top, inner, true);
            }
        } else if is_parallel(f) {
            self.beside(f, y, inner);
        } else {
            let top = s.border(TOP) + f.padding[TOP];
            let all: Vec<usize> = (0..f.children.len()).collect();
            self.stack(&mut f.children, &all, y, top, inner, false);
        }
        if self.around != (0.0, 0.0) && (!grows || f.children.is_empty()) {
            // Part of every column is for the edges of those around, and its own.
            let (mut at, mut left) = (y, f.h);
            let own = if s.repeats_edges() { edge(f) } else { 0.0 };
            while left > self.limit(at) - at + own + EPS && self.seen(at) {
                left -= (self.limit(at) - at).max(0.0);
                if s.border_box && own > 0.0 {
                    // The edges of every piece are part of the height.
                    left -= own + s.border(TOP) + f.padding[TOP];
                }
                let next = self.next(at);
                self.uses(next);
                at = next;
            }
            f.h = at + left - y;
        }
        self.around = around;
        if grows && f.lines.is_none() && old.is_finite() {
            let now = ends(f);
            let (old, new) = if holds { (deep, now.1) } else { (old, now.0) };
            // Space that it had left over is used first.
            let keeps = item || s.min_height != Size::Auto || s.display == Display::TableCell;
            let left = if keeps { (f.h - edge(f) - old).max(0.0) } else { 0.0 };
            f.h += if new > old { (new - old - left).max(0.0) } else if keeps { 0.0 } else { new - old };
            // It grows no further than it may.
            if let Some(max) = crate::definite(&s.max_height, None) {
                let max = if s.border_box { max } else { max + s.border(TOP) + f.padding[TOP] + edge(f) };
                f.h = f.h.min(max.max(was));
            }
        }
        // A margin at the end of the content is cut off by the end of a column.
        if grows && f.lines.is_none() && old.is_finite() {
            let (end, low) = (y + ends(f).0, y + f.h - edge(f));
            let margin = f.children.iter().filter(|c| in_flow(c)).map(below).fold(end - y, f32::max);
            let limit = if self.at_end(end) { end } else { self.limit(end) };
            if limit < low - EPS && low <= y + margin + EPS && s.min_height == Size::Auto {
                f.h = limit - y + edge(f);
            }
        }
        // The border at the end is not cut, nor cut off from the content.
        let whole = edge(f) > EPS && y + f.h - edge(f) <= y + ends(f).0.max(s.border(TOP) + f.padding[TOP]) + EPS;
        if whole && self.at_end(y + f.h - edge(f)) {
            self.over.set(true);
        }
        let (low, next) = (y + f.h - edge(f), self.next(y + f.h - edge(f)));
        if edge(f) <= self.height && y + f.h > self.limit(low) + EPS && !self.at_start(low) {
            f.h += next - low;
            if whole {
                self.over.set(true);
            }
        }
        let grown = f.h - was;
        let parallel = is_parallel(f);
        self.others(&mut f.children, y, grown, f.lines.is_some(), parallel);
        (self.clip, self.clipped) = (clip, clipped);
        self.low = self.low.max((y + f.h).min(self.clip));
    }

    /// What the row or group of rows that a cell is in says about breaks.
    fn in_table(f: &Fragment, c: &Fragment, k: &mut Kid) {
        let (top, low) = (c.y, c.y + c.h);
        for s in f.children.iter().filter(|s| is_strip(s) && s.style.display.is_table_part()) {
            if matches!(s.style.display, Display::TableColumn | Display::TableColumnGroup) || s.y > top + EPS || s.y + s.h < low - EPS {
                continue;
            }
            let (before, after) = (wish(s, "break-before"), wish(s, "break-after"));
            if (s.y - top).abs() < EPS {
                k.before = (k.before.0 || before.0, k.before.1 || before.1);
                if avoids(word(&s.style, "break-inside")) {
                    k.lead = k.lead.max(s.h);
                }
            }
            if (s.y + s.h - low).abs() < EPS {
                k.after = (k.after.0 || after.0, k.after.1 || after.1);
            }
        }
    }

    /// Divides boxes beside each other: the items of a flex container or a
    /// grid, or the cells of a row.
    fn beside(&mut self, f: &mut Fragment, y: f32, tail: f32) {
        let cells = is_row(f);
        struct Row {
            items: Vec<usize>,
            infos: Vec<Kid>,
            start: f32,
            low: f32,
        }
        let mut all = Vec::new();
        for (start, items) in rows(f) {
            let mut infos: Vec<Kid> = items.iter().map(|&i| self.kid(&f.children[i])).collect();
            if cells {
                for (k, &i) in infos.iter_mut().zip(&items) {
                    Self::in_table(f, &f.children[i], k);
                }
            }
            let low = items.iter().map(|&i| below(&f.children[i])).fold(start, f32::max);
            all.push(Row { items, infos, start, low });
        }
        // Rows are kept together like blocks.
        let mut needs = vec![(0.0f32, 0.0f32); all.len()];
        for i in (0..all.len()).rev() {
            let r = &all[i];
            let lead = r.infos.iter().filter(|k| k.y <= r.start + EPS).map(|k| k.lead).fold(0.0, f32::max);
            let after = match all.get(i + 1) {
                Some(n) if (r.infos.iter().any(|k| k.after.1) || n.infos.iter().any(|k| k.before.1)) && !r.infos.iter().any(|k| k.after.0) => {
                    n.start - r.low + needs[i + 1].0.max((n.low - n.start).min(1.0))
                }
                Some(_) => 0.0,
                None => tail,
            };
            let fits = lead + after <= self.height + EPS;
            if !fits && after > 0.0 {
                self.over.set(true);
            }
            let hollow = r.infos.iter().all(|k| k.hollow);
            let after = if fits { after } else { 0.0 };
            needs[i] = if after > 0.0 && (lead >= r.low - r.start - EPS || hollow && r.low - r.start + after <= self.height + EPS) { (r.low - r.start + after, after) } else { (lead, after) };
        }
        let mut ends: Vec<[f32; 4]> = Vec::new();
        let mut shift = 0.0;
        let (mut end, mut forced, mut avoid) = (f32::NEG_INFINITY, false, false);
        for (r, &(lead, after)) in all.iter().zip(&needs) {
            let (start, low) = (r.start, r.low);
            let mut at = y + start + shift;
            if end != f32::NEG_INFINITY && self.seen(at) {
                let next = self.resume(end);
                let avoid = avoid || r.infos.iter().any(|k| k.before.1);
                if !self.flat && (forced || r.infos.iter().any(|k| k.before.0)) || self.limit(end - 2.0 * EPS) <= at + EPS && !avoid {
                    at = next;
                    self.uses(at);
                } else if at + lead > self.limit(at) + EPS && !self.at_start(at) {
                    at = self.next(at);
                    self.uses(at);
                }
            }
            shift = at - y - start;
            // Those below each other in a row move one after the other.
            let mut lanes: Vec<(f32, f32, f32, bool)> = Vec::new();
            let base = self.base;
            let mut grown = low + shift;
            for (&i, info) in r.items.iter().zip(&r.infos) {
                let c = &mut f.children[i];
                let lane = lanes.iter().position(|l| l.0 < c.x + c.w - EPS && l.1 > c.x + EPS);
                let mut by = shift;
                if let Some(l) = lane {
                    by = lanes[l].2;
                    let top = y + info.y + by;
                    let next = self.next(top);
                    if !self.flat && (info.before.0 || lanes[l].3) || top + info.lead > self.limit(top) + EPS && !self.at_start(top) {
                        self.uses(next);
                        by += next - top;
                    }
                }
                c.y += by;
                let was = c.h;
                let top = y + info.y + by;
                self.item = !cells;
                self.one(c, top, base + info.y, if c.y - by + was >= low - EPS { after } else { 0.0 });
                let now = by + c.h - was;
                if !cells || by + info.y + was <= low + by + EPS {
                    grown = grown.max(below(c));
                }
                match lane {
                    Some(l) => (lanes[l].2, lanes[l].3) = (now, info.after.0),
                    None => lanes.push((c.x, c.x + c.w, now, info.after.0)),
                }
            }
            for (&i, info) in r.items.iter().zip(&r.infos) {
                let c = &mut f.children[i];
                // What filled its row does so still.
                let full = info.y + info.h + c.margin[BOTTOM] >= low - 0.1;
                if full && below(c) < grown && (cells || c.style.height == Size::Auto && divisible(c)) {
                    c.h = grown - c.y + shift_of(c) - if cells { 0.0 } else { c.margin[BOTTOM] };
                }
                ends.push([info.y, info.y + info.h, c.y, c.y + c.h]);
            }
            shift = grown - low;
            end = y + grown;
            forced = r.infos.iter().any(|k| k.after.0);
            avoid = r.infos.iter().any(|k| k.after.1);
        }
        if cells {
            for c in f.children.iter_mut().filter(|c| is_strip(c)) {
                // Lines are centred on the edges.
                let half = if c.style.display == Display::Block { c.h.min(c.w) / 2.0 } else { 0.0 };
                let (top, low) = (c.y + half, c.y + c.h - half);
                let first = ends.iter().filter(|e| e[0] >= top - EPS).map(|e| e[2]).fold(f32::INFINITY, f32::min);
                let last = ends.iter().filter(|e| e[1] <= low + EPS).map(|e| e[3]).fold(f32::NEG_INFINITY, f32::max);
                if low - top < 0.1 {
                    // Those between rows go with the ones above.
                    let by = if last.is_finite() { last - low } else if first.is_finite() { first - top } else { 0.0 };
                    c.y += by;
                } else if first.is_finite() && last > first {
                    if let Some(parts) = &c.parts {
                        // The backgrounds behind cells go where those are.
                        let moved = parts.iter().map(|&[x0, y0, x1, y1]| {
                            let near = |e: &&[f32; 4]| (e[0] - y0 - c.y).abs() < 0.1 && (e[1] - y1 - c.y).abs() < 0.1;
                            let (a, b) = ends.iter().find(near).map_or((y0 + c.y, y1 + c.y), |e| (e[2], e[3]));
                            [x0, a - first, x1, b - first]
                        });
                        c.parts = Some(moved.collect());
                    }
                    (c.y, c.h) = (first - half, last - first + 2.0 * half);
                }
            }
        }
    }

    /// Divides lines. Gives how far the last one has moved.
    fn lines(&mut self, f: &mut Fragment, y: f32, tail: f32) -> f32 {
        let Some(old) = f.lines.take() else { return 0.0 };
        let n = old.len() - 1;
        let (orphans, widows) = least_lines(&f.style);
        let mut moved = vec![0.0; n + 1];
        let mut shift: f32 = 0.0;
        let (mut i, mut from) = (0, 0);
        let mut floats: Vec<usize> = (0..f.children.len()).filter(|&k| f.children[k].style.is_floating() && f.children[k].spanner.is_none()).collect();
        floats.sort_by(|&a, &b| f.children[b].y.total_cmp(&f.children[a].y));
        // Where floats ended, and how far that has moved.
        let mut ended: Vec<(f32, f32)> = Vec::new();
        while i < n || !floats.is_empty() {
            while let Some(&k) = floats.last().filter(|&&k| i >= n || f.children[k].y < old[i + 1] - EPS) {
                floats.pop();
                let c = &mut f.children[k];
                let was = (c.y, c.y + c.h + c.margin[BOTTOM]);
                let above = ended.iter().filter(|e| e.0 <= was.0 + EPS).map(|e| e.1).fold(shift, f32::max);
                let mut at = y + c.y - shift_of(c) + above;
                let need = self.lead(c);
                let need = if need >= c.h - EPS { need + c.margin[BOTTOM].max(0.0) } else { need };
                if self.seen(at) && at + need > self.limit(at) + EPS && !self.at_start(at) {
                    let next = self.next(at);
                    self.uses(next);
                    at = next;
                }
                c.y = at - y + shift_of(c);
                self.one(c, at, self.base + was.0 - shift_of(c), 0.0);
                ended.push((was.1, c.y + c.h + c.margin[BOTTOM] - was.1));
            }
            if i >= n {
                break;
            }
            // Lines below floats go with them.
            shift = ended.iter().filter(|e| (e.0 - old[i]).abs() < 0.02).map(|e| e.1).fold(shift, f32::max);
            let top = y + old[i] + shift;
            // The end of the box stays with the last line.
            let low = y + old[i + 1] + shift + if i + 1 == n { tail } else { 0.0 };
            let natural = i > from && self.at_end(top);
            let next = if natural { self.resume(top) } else { self.next(top) };
            if natural || low > self.limit(top) + EPS && !self.at_start(top) && self.seen(top) {
                let mut k = i;
                if n - k < widows {
                    // Those before the break matter more.
                    let early = n.saturating_sub(widows);
                    k = k.min(early.max(from + orphans));
                }
                if i > 0 {
                    self.uses(next);
                    shift += next - (y + old[k] + shift);
                    moved[k..=i].fill(shift);
                    (i, from) = (k, k);
                }
            }
            moved[i] = shift;
            self.moves.push((self.base + old[i], y + old[i] + shift - self.base - old[i], self.order));
            let top = y + old[i] + shift;
            self.solid(top, old[i + 1] - old[i]);
            i += 1;
        }
        moved[n] = shift;
        self.moves.push((self.base + old[n], y + shift - self.base, self.order));
        if shift != 0.0 {
            let line = |mid: f32| old[1..n].partition_point(|&l| l <= mid);
            for c in f.children.iter_mut().filter(|c| !c.style.is_floating() && !c.style.is_out_of_flow()) {
                c.y += moved[line(c.y + c.h / 2.0)];
            }
        }
        f.lines = Some(old.iter().zip(&moved).map(|(l, m)| l + m).collect());
        shift
    }
}

/// How far a relative position has moved a box, if that can be said without
/// its container.
pub(crate) fn shift_of(f: &Fragment) -> f32 {
    if f.style.position == Position::Relative { relative_offset(&f.style, 0.0, None).1 } else { 0.0 }
}
