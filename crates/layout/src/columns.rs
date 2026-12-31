//! Multi-column layout (CSS Multi-column Layout 1, CSS Fragmentation 3).
//!
//! The content is first laid out as one tall strip, as wide as a column. Then
//! the places where it may be cut are collected, the cuts are chosen, and the
//! fragments are divided among the columns.

use crate::block::{Floats, Flow};
use crate::pages::{is_parallel, rows, shift_of, Pager};
use crate::*;
use rustium_css::tokenizer::Token;
use rustium_css::values::Cursor;

/// More columns than this are not worth making.
const MOST: usize = 5000;
const EPS: f32 = 0.01;

/// `column-count` and `column-width`, of which at least one is set.
#[derive(Clone, Copy)]
pub(crate) struct Wanted {
    count: Option<usize>,
    width: Option<f32>,
}

pub(crate) fn word<'a>(s: &'a ComputedStyle, name: &str) -> &'a str {
    match s.raw(name).map(|v| &v[..]) {
        Some([Token::Ident(w)]) => w,
        _ => "",
    }
}

/// Whether a box spans all columns, if it is in any.
pub(crate) fn is_spanner(s: &ComputedStyle) -> bool {
    !s.raw.is_empty() && word(s, "column-span") == "all" && !s.is_floating() && !s.is_out_of_flow()
}

fn number(s: &ComputedStyle, name: &str) -> Option<f32> {
    Cursor::new(s.raw(name)?, Default::default()).number()
}

fn length(s: &ComputedStyle, name: &str) -> Option<f32> {
    Cursor::new(s.raw(name)?, Default::default()).length()
}

/// Whether a box has columns.
pub(crate) fn wanted(b: &BoxNode) -> Option<Wanted> {
    if b.style.raw.is_empty() || !matches!(b.kind, BoxKind::BlockContainer | BoxKind::InlineContainer) || b.control.is_some() {
        return None;
    }
    style_wants(&b.style)
}

fn style_wants(s: &ComputedStyle) -> Option<Wanted> {
    let count = number(s, "column-count").map(|n| (n as usize).clamp(1, MOST));
    let width = length(s, "column-width").map(|w| w.max(0.0));
    let count = count.or((length(s, "column-height").is_some() && width.is_none()).then_some(1));
    (count.is_some() || width.is_some()).then_some(Wanted { count, width })
}

fn gap_of(s: &ComputedStyle, basis: Option<f32>) -> f32 {
    if s.column_gap.is_normal_gap() { s.text.font_size } else { resolve_gap(&s.column_gap, basis) }
}

impl Wanted {
    /// How many columns there are, and how wide.
    fn fit(&self, avail: f32, gap: f32) -> (usize, f32) {
        let n = match self.width {
            Some(w) => {
                let fit = ((avail + gap + EPS) / (w.max(1.0) + gap)).floor().clamp(1.0, MOST as f32) as usize;
                self.count.map_or(fit, |c| c.min(fit))
            }
            None => self.count.unwrap_or(1),
        };
        (n, unit(((avail - (n - 1) as f32 * gap) / n as f32).max(0.0)))
    }

    pub fn intrinsic(&self, s: &ComputedStyle, lo: f32, hi: f32) -> (f32, f32) {
        let n = self.count.unwrap_or(1) as f32;
        let gaps = (n - 1.0) * gap_of(s, None);
        match self.width {
            Some(w) => (w, w * n + gaps),
            None => (lo * n + gaps, hi * n + gaps),
        }
    }
}

/// A place to cut the strip.
#[derive(Clone, Copy, Debug)]
struct Cut {
    /// Where the content before ends, and the content after starts.
    end: f32,
    next: f32,
    /// Empty space can be cut anywhere from `end` to here.
    to: f32,
    /// Only to be used where nothing else fits.
    avoid: bool,
    forced: bool,
}

/// Whether the parts of a box may go to different columns.
pub(crate) fn divisible(f: &Fragment) -> bool {
    let s = &f.style;
    matches!(f.kind, FragmentKind::Box)
        && !s.display.is_inline_level()
        && (!s.is_scroll_container() || matches!(s.display, Display::TableRow | Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup))
        && !s.containment().height
        && !f.solid
        && (f.nested.is_some() || style_wants(s).is_none())
}

pub(crate) fn in_flow(f: &Fragment) -> bool {
    f.spanner.is_none() && !f.style.is_floating() && !f.style.is_out_of_flow() && !matches!(f.kind, FragmentKind::Shape(_) | FragmentKind::Text(_))
}

fn forces(w: &str) -> bool {
    matches!(w, "column" | "always" | "all")
}
pub(crate) fn avoids(w: &str) -> bool {
    matches!(w, "avoid" | "avoid-column")
}

/// The breaks wanted before or after a box, by itself or its first or last
/// child: whether one is forced, and whether one is to be avoided.
pub(crate) fn wish(f: &Fragment, name: &str) -> (bool, bool) {
    let w = word(&f.style, name);
    let mut found = (forces(w), avoids(w));
    if divisible(f) && is_parallel(f) {
        // Those of all in the first or last row count.
        let column = f.style.display == Display::Flex && matches!(f.style.flex_direction, FlexDirection::Column | FlexDirection::ColumnReverse);
        let rows = rows(f);
        if let Some((start, row)) = if name == "break-before" { rows.first() } else { rows.last() } {
            for c in row.iter().map(|&i| &f.children[i]).filter(|c| !column || name == "break-after" || c.y <= start + EPS) {
                let inner = wish(c, name);
                found = (found.0 || inner.0, found.1 || inner.1);
            }
        }
    } else if divisible(f) && f.lines.is_none() {
        let mut kids = f.children.iter().filter(|c| in_flow(c));
        if let Some(c) = if name == "break-before" { kids.next() } else { kids.next_back() } {
            let inner = wish(c, name);
            found = (found.0 || inner.0, found.1 || inner.1);
        }
    }
    found
}

/// `orphans` and `widows`.
pub(crate) fn least_lines(s: &ComputedStyle) -> (usize, usize) {
    let least = |name| number(s, name).map_or(2, |v| v as usize);
    (least("orphans"), least("widows"))
}

/// The least column height with which content that has parts beside each other
/// fits into `n` columns.
///
/// Other columns come before those, whose heights are given, and there is
/// only so much room.
fn balance_parallel(strip: &Strip, bottom: f32, n: usize, before: &[f32], room: f32) -> f32 {
    let mut heights = before.to_vec();
    heights.push(0.0);
    let mut measure = |h: f32| {
        *heights.last_mut().unwrap() = h;
        let mut p = Pager::new(&heights);
        let len = p.run(&mut strip.kids.clone(), &mut strip.lines.clone(), &strip.style, bottom).max(p.deep);
        (p.columns(len).len(), p.over.get())
    };
    // What sticks out counts, too.
    let mut flat = Pager::new(&[1e7]);
    flat.flat = true;
    let bottom = flat.run(&mut strip.kids.clone(), &mut strip.lines.clone(), &strip.style, bottom).max(flat.deep).min(1e6).max(bottom);
    let lo = if before.is_empty() { bottom / n as f32 } else { 0.0 };
    let (mut lo, mut hi) = (lo, bottom.max(1.0).min(room));
    let n = (before.len() + n).max(measure(hi).0);
    let mut good = |h: f32| {
        let (k, over) = measure(h);
        k <= n && !over
    };
    if good(lo) {
        return lo;
    }
    while hi - lo > 1.0 / 128.0 {
        let mid = (lo + hi) / 2.0;
        if good(mid) { hi = mid } else { lo = mid }
    }
    // Sizes are multiples of this.
    let near = (hi * 64.0).floor() / 64.0;
    if near > lo && good(near) { near } else { ((hi * 64.0).ceil() / 64.0).min(room) }
}

#[derive(Default)]
struct Cuts {
    list: Vec<Cut>,
    /// Top and bottom of the floats.
    floats: Vec<(f32, f32)>,
}

impl Cuts {
    fn at(&mut self, y: f32, avoid: bool) {
        self.list.push(Cut { end: y, next: y, to: y, avoid, forced: false });
    }
    fn space(&mut self, from: f32, to: f32, avoid: bool) {
        if to > from + EPS {
            self.list.push(Cut { end: from, next: from, to, avoid, forced: false });
        }
    }

    /// Finds the cuts inside of a box whose border box starts at `y`.
    fn inside(&mut self, f: &Fragment, y: f32, avoid: bool) {
        let avoid = avoid || avoids(word(&f.style, "break-inside"));
        let s = &f.style;
        let top = y + s.border(TOP) + f.padding[TOP];
        let bottom = y + f.h - s.border(BOTTOM) - f.padding[BOTTOM];
        let block = !matches!(
            s.display,
            Display::Flex | Display::Grid | Display::Table | Display::TableRow | Display::TableRowGroup
        );
        self.among(&f.children, f.lines.as_deref(), s, y, (top, bottom), avoid, block);
    }

    #[allow(clippy::too_many_arguments)]
    fn among(&mut self, kids: &[Fragment], lines: Option<&[f32]>, s: &ComputedStyle, y: f32, (top, bottom): (f32, f32), avoid: bool, block: bool) {
        for f in kids.iter().filter(|f| f.style.is_floating()) {
            self.floats.push((y + f.y, y + f.y + f.h));
        }
        if let Some(lines) = lines {
            let n = lines.len() - 1;
            let (orphans, widows) = least_lines(s);
            // Too few lines after a break are less bad than too few before it.
            let last = orphans.max(n.saturating_sub(widows));
            for i in 1..n {
                self.at(y + lines[i], avoid || i < orphans || i > last || n <= widows);
            }
            return self.space(y + lines[n], bottom, avoid);
        }
        if !block {
            // Rows, cells or items: cut only where none of them is.
            let mut spans: Vec<(f32, f32)> = kids.iter().filter(|f| in_flow(f)).map(|f| (y + f.y, y + f.y + f.h)).collect();
            spans.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut end = f32::NEG_INFINITY;
            for (a, b) in spans {
                if end.is_finite() && a >= end - EPS {
                    self.list.push(Cut { end, next: a.max(end), to: end, avoid, forced: false });
                }
                end = end.max(b);
            }
            return;
        }
        let mut last: Option<&Fragment> = None;
        let mut end = top;
        for f in kids.iter().filter(|f| in_flow(f)) {
            let at = y + f.y;
            if let Some(p) = last {
                let (a, b) = (wish(p, "break-after"), wish(f, "break-before"));
                let forced = a.0 || b.0;
                self.list.push(Cut { end, next: at.max(end), to: end, avoid: !forced && (avoid || a.1 || b.1), forced });
            }
            if divisible(f) && f.nested.is_none() {
                self.inside(f, at, avoid);
            }
            last = Some(f);
            end = end.max(at + f.h);
        }
        self.space(end, bottom, avoid);
    }

    /// Puts the cuts in order, and avoids those through floats.
    fn settle(mut self) -> Vec<Cut> {
        let floats = std::mem::take(&mut self.floats);
        if !floats.is_empty() {
            for &(a, _) in &floats {
                self.at(a, false);
            }
            let through = |c: &Cut| floats.iter().any(|&(a, b)| c.end < b - EPS && c.next.max(c.to) > a + EPS);
            let ends: Vec<bool> = self.list.iter().map(through).collect();
            for (c, t) in self.list.iter_mut().zip(ends) {
                c.avoid |= t && !c.forced;
            }
        }
        self.list.sort_by(|a, b| a.end.total_cmp(&b.end));
        self.list
    }
}

struct Division {
    /// Start and end of each column in the strip.
    columns: Vec<(f32, f32)>,
    /// Nothing sticks out, and no cut is one to be avoided.
    clean: bool,
}

/// Fills columns one after the other. The last height is that of all others.
fn divide(cuts: &[Cut], bottom: f32, heights: &[f32]) -> Division {
    let mut out = Division { columns: Vec::new(), clean: true };
    let (mut start, mut from) = (0.0f32, 0);
    while out.columns.len() < MOST {
        let limit = start + heights.get(out.columns.len()).or(heights.last()).map_or(1.0, |h| *h);
        let (mut good, mut poor, mut beyond) = (None, None, None);
        let mut forced = None;
        for (i, c) in cuts.iter().enumerate().skip(from) {
            if c.forced {
                if c.end <= limit + EPS {
                    forced = Some((i, c.end));
                } else {
                    beyond = beyond.or(Some((i, c.end)));
                }
                break;
            }
            if c.to <= start + EPS {
                continue;
            }
            let least = c.end.max(start + 1.0).min(c.to);
            if least > limit + EPS {
                beyond = Some((i, least));
                break;
            }
            let at = Some((i, if c.to > c.end { c.to.min(limit).max(least) } else { c.end }));
            if c.avoid {
                poor = at;
            } else {
                good = at;
            }
        }
        let fits = bottom <= limit + EPS;
        if forced.is_none() && fits {
            break;
        }
        let Some((i, at)) = forced.or(good).or(poor).or(beyond) else {
            out.clean = false;
            break;
        };
        out.clean &= forced.is_some() || good.is_some();
        out.columns.push((start, at));
        let c = &cuts[i];
        let rest = c.to > at + EPS;
        start = if c.to > c.end { at } else { c.next };
        from = if rest { i } else { i + 1 };
    }
    out.columns.push((start, bottom.max(start)));
    out
}

/// The least height with which the content fits into `n` columns after others.
fn balance(cuts: &[Cut], bottom: f32, n: usize, before: &[f32], room: f32) -> f32 {
    let mut heights = before.to_vec();
    heights.push(0.0);
    let forced = cuts.iter().filter(|c| c.forced).count() + 1;
    let mut n = (before.len() + n).max(forced);
    let mut run = |h: f32| {
        *heights.last_mut().unwrap() = h;
        divide(cuts, bottom, &heights)
    };
    let (mut lo, mut hi) = (if before.is_empty() { bottom / n as f32 } else { 0.0 }, bottom.min(room));
    if hi < bottom {
        n = n.max(run(hi).columns.len());
    }
    let mut good = |h: f32| {
        let d = run(h);
        d.clean && d.columns.len() <= n
    };
    if good(lo) {
        return lo;
    }
    while hi - lo > 1.0 / 64.0 {
        let mid = (lo + hi) / 2.0;
        if mid <= lo || mid >= hi {
            break;
        }
        if good(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    // As tall as the tallest column, rather than where the search ended.
    run(hi).columns.iter().skip(before.len()).map(|c| c.1 - c.0).fold(0.0, f32::max)
}

/// One column, or one box that spans all columns.
struct Column {
    /// Start and end in the strip.
    start: f32,
    end: f32,
    /// Where it is in the box.
    x: f32,
    y: f32,
    height: f32,
}

/// Puts fragments of the strip into columns.
struct Divider<'a> {
    columns: &'a [Column],
}

impl Divider<'_> {
    fn at(&self, y: f32) -> usize {
        self.columns.partition_point(|c| c.start <= y + EPS).max(1) - 1
    }

    /// Adds the pieces of a fragment whose border box starts at `y` in the
    /// strip. They are positioned from the top of their columns. `around` is what
    /// the boxes around repeat at the start and end of every column.
    fn place(&self, mut f: Fragment, y: f32, around: (f32, f32), out: &mut Vec<(usize, Fragment)>) {
        // It is divided where it would be without its relative position.
        let dy = shift_of(&f);
        let y = y - dy;
        let first = self.at(y);
        if !divisible(&f) || f.nested.as_ref().is_some_and(|n| !n.done) {
            // Glyphs may be taller than their line, and so than the column.
            let text = matches!(f.kind, FragmentKind::Text(_)) || f.style.display == Display::Inline;
            let k = if !text && f.h > self.columns[first].height { first } else { self.at(y + f.h / 2.0) };
            f.y = y + dy - self.columns[k].start;
            return out.push((k, f));
        }
        let bottom = y + f.h;
        let last = (self.columns.partition_point(|c| c.start < bottom - EPS).max(1) - 1).max(first);
        let repeats = f.style.repeats_edges();
        let edges = |side: usize| if repeats { f.style.border(side) + f.padding[side] } else { 0.0 };
        let inside = (around.0 + edges(TOP), around.1 + edges(BOTTOM));
        // Captions are outside of the borders.
        let (box_start, box_end) = (y + f.outside[TOP], bottom - f.outside[BOTTOM]);
        let (opens, closes) = (self.at(box_start).max(first), self.at(box_end - 2.0 * EPS).min(last));
        let mut inner = Vec::new();
        for c in std::mem::take(&mut f.children) {
            if c.spanner.is_none() {
                let at = y + c.y;
                self.place(c, at, inside, &mut inner);
            }
        }
        let low = inner.iter().map(|p| p.0).fold(first, usize::min);
        let high = inner.iter().map(|p| p.0).fold(last, usize::max);
        let at = out.len();
        for k in low..=high {
            let Column { start, end, height, .. } = self.columns[k];
            let top = if k < first { end - start } else if k > first { around.0 } else { y - start };
            let low_edge = if k < last { height.max(end - start) - around.1 } else if k > last { 0.0 } else { bottom - start };
            let mut p = f.clone();
            (p.lines, p.nested) = (None, None);
            p.y = top;
            p.h = if k < first { 0.0 } else { (low_edge - top).max(0.0) };
            if low < high && !repeats {
                let s = Rc::make_mut(&mut p.style);
                let mut open = |side: usize, corners: [usize; 2]| {
                    s.border_width[side] = 0.0;
                    p.padding[side] = 0.0;
                    corners.iter().for_each(|&c| s.border_radius[c] = (Lp::ZERO, Lp::ZERO));
                };
                if k != opens {
                    open(TOP, [0, 1]);
                }
                if k != closes {
                    open(BOTTOM, [2, 3]);
                }
            }
            if f.outside != [0.0; 4] {
                let (from, to) = (self.columns[k].start + p.y, self.columns[k].start + p.y + p.h);
                p.outside[TOP] = (box_start - from).clamp(0.0, p.h);
                p.outside[BOTTOM] = (to - box_end).clamp(0.0, p.h - p.outside[TOP]);
            }
            if k != first {
                p.first_baseline = None;
            }
            if let Some(parts) = f.parts.as_ref().filter(|_| low < high) {
                let up = y - start - p.y;
                let cut = parts.iter().map(|a| [a[0], (a[1] + up).clamp(0.0, p.h), a[2], (a[3] + up).clamp(0.0, p.h)]);
                p.parts = Some(cut.filter(|a| a[3] > a[1]).collect());
            }
            out.push((k, p));
        }
        if low < high && !repeats && matters(&f.style) {
            // Backgrounds and shadows are those of the whole box.
            let all: f32 = out[at..].iter().map(|p| p.1.h - p.1.outside[TOP] - p.1.outside[BOTTOM]).sum();
            let mut before = 0.0;
            for (k, p) in &mut out[at..] {
                let own = p.h - p.outside[TOP] - p.outside[BOTTOM];
                let mut b = Beyond::default();
                (b.sizes[TOP], b.sizes[BOTTOM]) = (before, all - before - own);
                b.border[TOP] = if *k == opens { 0.0 } else { f.style.border(TOP) };
                b.border[BOTTOM] = if *k == closes { 0.0 } else { f.style.border(BOTTOM) };
                p.beyond = Some(Box::new(b));
                before += own;
            }
        }
        for (k, mut c) in inner {
            let p = &mut out[at + k - low].1;
            c.y -= p.y;
            p.children.push(c);
        }
        for p in &mut out[at..=at + high - low] {
            p.1.y += dy;
        }
    }
}

/// Whether it can be seen how a box goes on elsewhere.
fn matters(s: &ComputedStyle) -> bool {
    s.background.has_image() || !s.box_shadow.is_empty() || s.raw("border-image-source").is_some()
}

/// Boxes that are positioned in an inline box are divided like those of the
/// block around it, so they become its own.
fn lift(kids: &mut Kids) {
    fn inside(f: &mut Fragment, (x, y): (f32, f32), out: &mut Vec<Fragment>) {
        for mut c in std::mem::take(&mut f.children) {
            if c.style.is_out_of_flow() {
                (c.x, c.y) = (c.x + x, c.y + y);
                out.push(c);
                continue;
            }
            if matches!(c.kind, FragmentKind::Inline { .. }) && plain(&c.style) {
                let at = (x + c.x, y + c.y);
                inside(&mut c, at, out);
            }
            f.children.push(c);
        }
    }
    // Nothing is drawn together with the box.
    fn plain(s: &ComputedStyle) -> bool {
        s.opacity == 1.0 && !s.holds_fixed()
    }
    fn holds(f: &Fragment) -> bool {
        matches!(f.kind, FragmentKind::Inline { .. }) && plain(&f.style) && f.children.iter().any(|c| c.style.is_out_of_flow() || holds(c))
    }
    if kids.iter().any(holds) {
        let mut out = Vec::new();
        for f in kids.iter_mut().filter(|f| holds(f)) {
            let at = (f.x, f.y);
            inside(f, at, &mut out);
        }
        kids.extend(out);
    }
    fn any(f: &Fragment) -> bool {
        holds(f) || divisible(f) && f.children.iter().any(any)
    }
    for f in kids.iter_mut().filter(|f| divisible(f) && any(f)) {
        lift(&mut f.children);
    }
}

/// Finds the boxes that span all columns, and where they were in the strip.
fn spanners(kids: &[Fragment], y: f32, out: &mut Vec<(f32, BoxId)>) {
    for f in kids {
        match f.spanner {
            Some(id) => out.push((y + f.y, id)),
            None if f.lines.is_none() && divisible(f) => spanners(&f.children, y + f.y, out),
            None => {}
        }
    }
}

impl Layouter<'_> {
    /// Contents of a box with columns. Boxes that span all of them divide it
    /// into parts. In a box with columns around it the content is kept as it was
    /// before, too, as it will be divided again there.
    pub(crate) fn column_contents(&mut self, id: BoxId, cw: f32, ch: Option<f32>, want: Wanted) -> Contents {
        let b = self.tree.get(id);
        let s = &b.style;
        let gap = gap_of(s, Some(cw));
        let (n, width) = want.fit(cw, gap);

        let was = (std::mem::replace(&mut self.in_columns, true), std::mem::replace(&mut self.spans, true));
        let mut floats = Floats::default();
        let mut flow = Flow { floats: &mut floats, x: 0.0, y: 0.0 };
        let (mut strip, after) = self.flow_contents(id, width, ch, &mut flow, false);
        self.spans = false;
        let bottom = strip.height.max(floats.bottom()).max(0.0);
        let after = (strip.height + after.value() - bottom).max(0.0);

        let mut cuts = Cuts::default();
        let end = strip.lines.as_ref().map_or(bottom, |l| l[l.len() - 1]);
        cuts.among(&strip.children, strip.lines.as_deref(), s, 0.0, (0.0, end), false, true);
        let cuts = cuts.settle();

        // A greatest height limits the columns as well.
        let limit = ch.or_else(|| {
            let max = definite(&s.max_height, None)?;
            let e = self.edges(id, cw);
            Some((Self::to_border_box(s, max, e.box_v()) - e.bp_v()).max(0.0))
        });
        // Columns of a given height continue below when a row is full.
        let tall = length(s, "column-height").map(|h| h.max(1.0));
        let wraps = match word(s, "column-wrap") {
            "wrap" => true,
            "nowrap" => false,
            _ => tall.is_some(),
        };
        let tall = tall.or(ch.filter(|_| wraps));
        let row_gap = if s.row_gap.is_normal_gap() { s.text.font_size } else { resolve_gap(&s.row_gap, ch) };

        let mut found = Vec::new();
        spanners(&strip.children, 0.0, &mut found);
        let spans = found
            .into_iter()
            .map(|(at, c)| {
                let e = self.edges(c, cw);
                let mut f = self.layout(c, Constraint::new(cw, ch, Width::Fill));
                f.x = self.block_x(c, cw, f.w, &e, b);
                Span { at, f, top: e.margin[TOP], low: e.margin[BOTTOM] }
            })
            .collect();
        (self.in_columns, self.spans) = was;
        let mut pending = std::mem::take(&mut strip.pending);
        lift(&mut strip.children);
        let whole = Strip {
            style: s.clone(),
            kids: strip.children.take(),
            lines: strip.lines,
            cuts,
            spans,
            bottom,
            after,
            baselines: (strip.first_baseline, strip.last_baseline),
            n,
            width,
            gap,
            row_gap,
            limit,
            auto: word(s, "column-fill") == "auto",
            tall,
            wraps,
            basis: (cw, ch),
            corner: (0.0, 0.0),
            done: false,
        };
        let kept = (self.in_columns && !wraps).then(|| Box::new(whole.clone()));
        // How boxes are aligned where they would have been is about the strip.
        for p in &mut pending {
            let s = self.style(p.id);
            if let Some([x, z]) = p.spot.filter(|z| z[1].offset(1.0, false) != 0.0 && s.inset[TOP] == Size::Auto && s.inset[BOTTOM] == Size::Auto) {
                let f = self.layout_absolute(Pending { y: 0.0, ..*p }, cw, ch.unwrap_or(0.0), b.style.text.rtl);
                p.y += f.y - f.margin[TOP].max(0.0);
                p.spot = Some([x, align::Spot::default()]);
                let _ = z;
            }
        }
        let orders: Vec<u32> = pending.iter().map(|p| self.tree.get(p.id).order).collect();
        let mut out = whole.arrange(&mut pending, &orders, None);
        out.pending.extend(pending);
        out.nested = kept;
        out
    }
}

/// A box that spans all columns.
#[derive(Clone, Debug)]
struct Span {
    /// Where it is in the strip.
    at: f32,
    f: Fragment,
    /// Its margins.
    top: f32,
    low: f32,
}

/// The content of a box with columns before it is divided.
#[derive(Clone, Debug)]
pub(crate) struct Strip {
    style: Rc<ComputedStyle>,
    pub kids: Vec<Fragment>,
    pub lines: Option<Box<[f32]>>,
    cuts: Vec<Cut>,
    spans: Vec<Span>,
    bottom: f32,
    /// How much margin there is at the end.
    after: f32,
    baselines: (Option<f32>, Option<f32>),
    n: usize,
    width: f32,
    gap: f32,
    row_gap: f32,
    limit: Option<f32>,
    auto: bool,
    tall: Option<f32>,
    wraps: bool,
    basis: (f32, Option<f32>),
    /// Where the content starts in the border box.
    pub corner: (f32, f32),
    /// It has been divided for good.
    pub done: bool,
}

/// Where the lowest positioned box ends.
fn deepest(kids: &[Fragment], y: f32) -> f32 {
    let mut low = f32::NEG_INFINITY;
    for f in kids.iter().filter(|f| !f.fixed) {
        if f.style.is_out_of_flow() {
            low = low.max(y + f.y + f.h);
        }
        if divisible(f) {
            low = low.max(deepest(&f.children, y + f.y));
        }
    }
    low
}

impl Strip {
    /// What is left of it once it has been divided.
    pub fn finished(&self) -> Strip {
        Strip { kids: Vec::new(), cuts: Vec::new(), spans: Vec::new(), done: true, ..self.clone() }
    }

    /// Divides the content among columns, and those among the columns around, if
    /// there are any: what is at a place in their strip.
    pub fn arrange(mut self, pending: &mut Vec<Pending>, orders: &[u32], mut outer: Option<(&mut Pager, f32)>) -> Contents {
        let s = self.style.clone();
        let (n, width, gap, row_gap, (cw, ch)) = (self.n, self.width, self.gap, self.row_gap, self.basis);
        let parallel = self.spans.is_empty();
        let mut bottom = self.bottom;
        let mut deep = if parallel { 0.0 } else { deepest(&self.kids, 0.0) };
        // Columns begin where lines do.
        let across = |i: usize| if s.text.rtl { cw - width - i as f32 * (width + gap) } else { i as f32 * (width + gap) };
        let mut out = Contents::default();
        let mut columns: Vec<Column> = Vec::new();
        let (mut y, mut margin, mut from) = (0.0f32, 0.0f32, 0.0f32);
        let mut spans = std::mem::take(&mut self.spans).into_iter();
        for i in 0.. {
            let next = spans.next();
            let last = next.is_none();
            let to = next.as_ref().map_or(bottom, |f| f.at);
            let after = if last { self.after } else { 0.0 };
            if to > from + EPS || i == 0 || after > 0.0 || last && deep > from + EPS {
                y += std::mem::take(&mut margin);
                let own: Vec<Cut> = self
                    .cuts
                    .iter()
                    .filter(|c| c.end > from - EPS && c.end < to - EPS && c.next < to - EPS)
                    .map(|c| Cut { end: c.end - from, next: c.next - from, to: c.to.min(to) - from, ..*c })
                    .collect();
                let mut len = to - from;
                let balanced = |len: f32, before: &[f32], room: f32| {
                    if parallel { balance_parallel(&self, len, n, before, room) } else { balance(&own, len, n, before, room) }
                };
                let room = self.limit.map(|l| (l - y).max(1.0));
                let most = self.tall.into_iter().chain(room).min_by(f32::total_cmp);
                let fill = self.auto && last && (self.limit.is_some() || outer.is_some());
                // Where the rows are that the columns around give, how tall,
                // and whether that is the last one.
                let mut rows: Vec<(f32, f32, bool)> = Vec::new();
                if let Some((p, base)) = &outer {
                    let mut at = *base + y;
                    if p.limit(at) - at < 1.0 {
                        at = p.next(at);
                    }
                    let mut left = len;
                    loop {
                        let whole = p.limit(at) - at;
                        let own = self.limit.map_or(f32::INFINITY, |l| (l - (at - *base)).max(1.0));
                        let end = own <= whole + EPS;
                        rows.push((at - *base, whole.min(own).max(1.0), end));
                        left -= whole.max(1.0) * n as f32;
                        if end || left < 0.0 && rows.len() > 2 || rows.len() > MOST {
                            break;
                        }
                        at = p.next(at);
                    }
                    y = rows[0].0;
                }
                let mut heights: Vec<f32> = Vec::new();
                let mut height;
                if outer.is_some() {
                    for r in &rows {
                        heights.extend(std::iter::repeat_n(r.1, if r.2 { 1 } else { n }));
                    }
                    let k = if parallel {
                        let mut p = Pager::new(&heights);
                        let end = p.run(&mut self.kids.clone(), &mut self.lines.clone(), &s, len);
                        let end = if fill { end } else { end.max(p.deep) };
                        p.columns(end).len()
                    } else {
                        divide(&own, len, &heights).columns.len()
                    };
                    let r = ((k - 1) / n).min(rows.len() - 1);
                    let after = heights.last().copied().unwrap_or(1.0);
                    heights.truncate(r * n);
                    height = if fill || len <= 0.0 && last { rows[r].1 } else { balanced(len, &heights, rows[r].1).min(rows[r].1) };
                    heights.extend(std::iter::repeat_n(height.max(1.0), if rows[r].2 { 1 } else { n }));
                    if !rows[r].2 {
                        heights.push(after);
                    }
                } else {
                    height = match most {
                        Some(l) if fill || self.tall.is_some() && self.wraps && last && len > l * n as f32 => l,
                        Some(l) => balanced(len, &[], f32::INFINITY).min(l),
                        None => balanced(len, &[], f32::INFINITY),
                    };
                    heights.push(height);
                }
                let list = if parallel {
                    let mut pager = Pager::new(&heights);
                    let now = pager.run(&mut self.kids, &mut self.lines, &s, len);
                    for (p, &order) in pending.iter_mut().zip(orders) {
                        p.y += pager.moved(p.y, order);
                    }
                    if let Some(b) = &mut self.baselines.1 {
                        *b += pager.moved(*b, u32::MAX);
                    }
                    // Positioned boxes count when columns are balanced.
                    let now = if fill { now } else { now.max(pager.deep) };
                    (len, bottom, deep) = (now, now, pager.deep);
                    let starts = pager.columns(len);
                    (0..starts.len()).map(|i| (starts[i], starts.get(i + 1).copied().unwrap_or(len.max(starts[i])))).collect()
                } else {
                    divide(&own, len, &heights).columns
                };
                let end = list[list.len() - 1];
                let row = if self.wraps { n } else { usize::MAX };
                let count = list.len();
                // Where a column is: which one it is in its row, how far down, and how tall.
                let place = |k: usize, height: f32| -> (usize, f32, f32) {
                    if rows.is_empty() {
                        return (k % row, y + (k / row) as f32 * (height + row_gap), height);
                    }
                    let r = (k / n).min(if rows[rows.len() - 1].2 { rows.len() - 1 } else { usize::MAX });
                    let tall = heights.get(k).or(heights.last()).copied().unwrap_or(height);
                    match rows.get(r) {
                        Some(&(y, ..)) => (k - r * n, y, tall),
                        None => {
                            let (p, base) = outer.as_ref().unwrap();
                            let mut at = rows[rows.len() - 1].0 + base;
                            for _ in rows.len()..=r {
                                at = p.next(at);
                            }
                            (k - r * n, at - base, tall)
                        }
                    }
                };
                if rows.is_empty() {
                    if self.tall.is_some() && len > 0.0 {
                        height = self.tall.unwrap_or(height);
                    } else if !fill {
                        // The margin after the last box takes room as far as
                        // there is any.
                        height = height.max((end.1 - end.0 + after).min(most.unwrap_or(f32::INFINITY)));
                    }
                }
                let (mut low, rules) = (y, out.children.len());
                let first = columns.len();
                for (k, c) in list.iter().enumerate() {
                    let (i, y, height) = place(k, height);
                    let x = across(i);
                    columns.push(Column { start: from + c.0, end: from + c.1, x, y, height });
                }
                if last {
                    // Positioned boxes may go on after the content.
                    let mut at = columns.len() - first;
                    while columns.len() < MOST {
                        let c = &columns[columns.len() - 1];
                        let start = c.start + c.height.max(c.end - c.start).max(1.0);
                        if start >= deep - EPS {
                            break;
                        }
                        let (i, y, height) = place(at, height);
                        columns.push(Column { start, end: start, x: across(i), y, height });
                        at += 1;
                    }
                    if let (Some((p, base)), Some(c)) = (&mut outer, columns.last().filter(|c| deep > c.start)) {
                        // Those around need as many.
                        p.deep = p.deep.max(*base + c.y + (deep - c.start).min(c.height));
                    }
                }
                if rows.is_empty() {
                    let all = columns.len() - first;
                    for r in 0..all.div_ceil(row) {
                        let in_row = (all - r * row).min(row);
                        if in_row > 1 {
                            column_rules(&s, in_row, (width, gap), y + r as f32 * (height + row_gap), height, &mut out);
                        }
                    }
                    let rows = count.div_ceil(row);
                    y += rows as f32 * height + (rows - 1) as f32 * row_gap;
                } else {
                    let mine = &columns[first..first + count];
                    let start = mine[count - 1].y;
                    // As tall as the content, unless it was balanced.
                    let used = mine.iter().filter(|c| c.y == start).map(|c| c.end - c.start).fold(0.0, f32::max);
                    let used = used.max(end.1 - end.0 + after).min(mine[count - 1].height);
                    let mut at = 0;
                    let mine = &columns[first..];
                    while at < mine.len() {
                        let same = mine[at..].iter().take_while(|c| c.y == mine[at].y).count();
                        if same > 1 {
                            let tall = if mine[at].y == start { used } else { mine[at].height };
                            column_rules(&s, same, (width, gap), mine[at].y, tall, &mut out);
                        }
                        at += same;
                    }
                    low = low.max(start + if len <= 0.0 { after.min(used) } else { used });
                    if let Some((p, base)) = &mut outer {
                        if start > rows[0].0 + EPS {
                            p.uses(*base + start);
                        }
                    }
                    y = low;
                }
                if s.text.rtl {
                    out.children[rules..].iter_mut().for_each(|f| f.x = cw - f.x - f.w);
                }
                from = if parallel { bottom } else { to };
            }
            let Some(Span { mut f, top, low, .. }) = next else { break };
            f.y = y + margin.max(top);
            if let Some((p, base)) = &mut outer {
                let at = *base + f.y;
                f.y = p.settle(&mut f, at) - *base;
            }
            y = f.y + f.h;
            margin = low;
            out.push(f, cw, ch);
        }
        out.height = (y + margin).max(0.0);

        out.columns = columns.iter().map(|c| [c.x, c.y, width, c.height]).collect();
        let d = Divider { columns: &columns };
        let base = self.baselines.0.map(|b| (d.at(b), b)).map(|(k, b)| b - columns[k].start + columns[k].y);
        out.first_baseline = match (out.first_baseline, base) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        if let Some(b) = self.baselines.1 {
            let c = &columns[d.at(b)];
            let b = b - c.start + c.y;
            out.last_baseline = Some(out.last_baseline.map_or(b, |a| a.max(b)));
        }
        let mut pieces = Vec::new();
        for f in self.kids {
            if f.spanner.is_none() {
                let at = f.y;
                d.place(f, at, (0.0, 0.0), &mut pieces);
            }
        }
        for (k, mut f) in pieces {
            f.x += columns[k].x;
            f.y += columns[k].y;
            out.children.push(f);
        }
        for p in pending {
            let c = &columns[d.at(p.y)];
            (p.x, p.y) = (p.x + c.x, p.y - c.start + c.y);
        }
        out
    }
}

/// Adds the lines between columns.
fn column_rules(s: &ComputedStyle, n: usize, (width, gap): (f32, f32), y: f32, h: f32, out: &mut Contents) {
    let style = match BorderStyle::from_keyword(word(s, "column-rule-style")) {
        Some(b) if !matches!(b, BorderStyle::None | BorderStyle::Hidden) => b,
        _ => return,
    };
    let w = length(s, "column-rule-width").unwrap_or(3.0);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let color = s.raw("column-rule-color").and_then(|v| Cursor::new(v, Default::default()).color()).flatten();
    let mut line = ComputedStyle::inherit_from(s);
    (line.display, line.turn) = (Display::Block, s.turn);
    line.border_style[LEFT] = style;
    line.border_width[LEFT] = w;
    line.border_color[LEFT] = Some(color.unwrap_or(s.text.color));
    let line = Rc::new(line);
    for k in 1..n {
        let mut f = Fragment::new(line.clone(), None, w, h);
        f.x = k as f32 * (width + gap) - (gap + w) / 2.0;
        f.y = y;
        out.children.push(f);
    }
}
