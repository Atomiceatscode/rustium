//! Table layout (CSS 2 §17, CSS Tables 3).
//!
//! Collapsed borders are approximated by overlapping the borders of
//! neighbouring cells instead of resolving conflicts between them.

use crate::boxes::*;
use crate::*;

struct Cell {
    id: BoxId,
    row: usize,
    col: usize,
    rows: usize,
    cols: usize,
}

struct TableGrid {
    captions: Vec<BoxId>,
    /// Row groups with the range of rows each contains.
    groups: Vec<(BoxId, std::ops::Range<usize>)>,
    rows: Vec<BoxId>,
    cells: Vec<Cell>,
    cols: usize,
}

#[derive(Clone, Copy, Default)]
struct Column {
    min: f32,
    max: f32,
    fixed: Option<f32>,
    pct: Option<f32>,
}

/// Space between columns and rows; negative where borders overlap.
struct Spacing {
    /// Before each column, and after the last.
    x: Vec<f32>,
    y: Vec<f32>,
}

impl Layouter<'_> {
    fn table_grid(&self, id: BoxId) -> TableGrid {
        let mut g = TableGrid { captions: Vec::new(), groups: Vec::new(), rows: Vec::new(), cells: Vec::new(), cols: 0 };
        // Rows each column stays occupied for, from cells above.
        let mut busy: Vec<usize> = Vec::new();
        for &k in &self.tree.get(id).children {
            if self.style(k).display == Display::TableCaption {
                g.captions.push(k);
                continue;
            }
            let start = g.rows.len();
            let rows = &self.tree.get(k).children;
            for (n, &r) in rows.iter().enumerate() {
                let mut col = 0;
                for &c in &self.tree.get(r).children {
                    if self.style(c).is_out_of_flow() {
                        continue;
                    }
                    let b = self.tree.get(c);
                    while busy.get(col).is_some_and(|&b| b > 0) {
                        col += 1;
                    }
                    let cols = b.colspan as usize;
                    // Spans end with their row group.
                    let span = (b.rowspan as usize).min(rows.len() - n);
                    if busy.len() < col + cols {
                        busy.resize(col + cols, 0);
                    }
                    busy[col..col + cols].iter_mut().for_each(|b| *b = span);
                    g.cells.push(Cell { id: c, row: g.rows.len(), col, rows: span, cols });
                    col += cols;
                }
                busy.iter_mut().for_each(|b| *b = b.saturating_sub(1));
                g.rows.push(r);
            }
            g.groups.push((k, start..g.rows.len()));
        }
        // Columns that only wide spans reach would take no space.
        g.cols = g.cells.iter().map(|c| c.col + c.cols).max().unwrap_or(0);
        g
    }

    fn spacing(&self, id: BoxId, g: &TableGrid) -> Spacing {
        let s = self.style(id);
        let (nx, ny) = (g.cols + 1, g.rows.len() + 1);
        if !s.text.border_collapse {
            let (h, v) = s.text.border_spacing;
            return Spacing { x: vec![h; nx], y: vec![v; ny] };
        }
        // A shared edge is as thin as the thinner of the borders that meet.
        const NONE: f32 = f32::INFINITY;
        let mut before = (vec![NONE; nx], vec![NONE; ny]);
        let mut after = (vec![NONE; nx], vec![NONE; ny]);
        before.0[0] = s.border(LEFT);
        before.1[0] = s.border(TOP);
        after.0[g.cols] = s.border(RIGHT);
        after.1[g.rows.len()] = s.border(BOTTOM);
        for c in &g.cells {
            let b = self.style(c.id);
            let set = |v: &mut f32, w: f32| *v = v.min(w);
            set(&mut after.0[c.col], b.border(LEFT));
            set(&mut before.0[c.col + c.cols], b.border(RIGHT));
            set(&mut after.1[c.row], b.border(TOP));
            set(&mut before.1[c.row + c.rows], b.border(BOTTOM));
        }
        let overlap = |a: Vec<f32>, b: Vec<f32>| {
            a.into_iter().zip(b).map(|(a, b)| if a.min(b).is_finite() { -a.min(b) } else { 0.0 }).collect()
        };
        Spacing { x: overlap(before.0, after.0), y: overlap(before.1, after.1) }
    }

    fn columns(&mut self, id: BoxId, g: &TableGrid, sp: &Spacing) -> Vec<Column> {
        let fixed_layout = self.style(id).table_layout_fixed && self.style(id).width != Size::Auto;
        let mut cols = vec![Column::default(); g.cols];
        let mut wide = Vec::new();
        for c in &g.cells {
            if fixed_layout && c.row > 0 {
                continue;
            }
            let s = self.style(c.id);
            let e = self.edges(c.id, 0.0);
            let (lo, hi) = if fixed_layout { (0.0, 0.0) } else { self.content_intrinsic(c.id) };
            let border_box = |v: f32| Self::to_border_box(s, v, e.bp_h());
            let lo = definite(&s.min_width, None).filter(|_| !fixed_layout).map_or(lo, |m| lo.max(border_box(m)));
            let mut col = Column { min: lo, max: hi.max(lo), fixed: None, pct: None };
            match &s.width {
                Size::Lp(l) if l.has_pct() => col.pct = Some(l.resolve(1.0).max(0.0)),
                Size::Lp(l) => {
                    let w = border_box(l.resolve(0.0)).max(lo);
                    col.fixed = Some(w);
                    col.max = w;
                }
                _ => {}
            }
            if let Some(m) = definite(&s.max_width, None) {
                col.max = col.max.min(border_box(m)).max(col.min);
            }
            if c.cols == 1 {
                let t = &mut cols[c.col];
                t.min = t.min.max(col.min);
                t.max = t.max.max(col.max);
                t.fixed = match (t.fixed, col.fixed) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
                t.pct = match (t.pct, col.pct) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
            } else {
                wide.push((c.col..c.col + c.cols, col));
            }
        }
        for t in &mut cols {
            if let Some(f) = t.fixed {
                t.max = f.max(t.min);
            }
        }
        // Spanning cells push out the columns they cover, narrowest first.
        wide.sort_by_key(|(r, _)| r.len());
        for (r, need) in wide {
            let inner: f32 = sp.x[r.start + 1..r.end].iter().sum();
            let n = r.len() as f32;
            let min_sum: f32 = cols[r.clone()].iter().map(|c| c.min).sum::<f32>() + inner;
            let max_sum: f32 = cols[r.clone()].iter().map(|c| c.max).sum::<f32>() + inner;
            let auto_max: f32 = cols[r.clone()].iter().filter(|c| c.fixed.is_none()).map(|c| c.max).sum();
            let weight = |c: &Column| match (c.fixed, auto_max > 0.0) {
                (Some(_), true) => 0.0,
                (None, true) => c.max / auto_max,
                _ => 1.0 / n,
            };
            for c in &mut cols[r.clone()] {
                let w = weight(c);
                c.min += (need.min - min_sum).max(0.0) * w;
                c.max += (need.max - max_sum).max(0.0) * w;
                c.max = c.max.max(c.min);
            }
            if fixed_layout {
                if let Some(f) = need.fixed {
                    let each = ((f - inner) / n).max(0.0);
                    cols[r].iter_mut().for_each(|c| c.fixed = c.fixed.or(Some(each)));
                }
            }
        }
        cols
    }

    pub(crate) fn table_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let g = self.table_grid(id);
        let sp = self.spacing(id, &g);
        let cols = self.columns(id, &g, &sp);
        let gaps: f32 = if g.cols == 0 { 0.0 } else { sp.x.iter().sum() };
        let mut min: f32 = cols.iter().map(|c| c.min).sum();
        let mut max: f32 = cols.iter().map(|c| c.max).sum();
        // Percentage columns imply a width that makes the rest fit.
        let pct: f32 = cols.iter().filter_map(|c| c.pct).sum();
        let rest: f32 = cols.iter().filter(|c| c.pct.is_none()).map(|c| c.max).sum();
        for c in &cols {
            if let Some(p) = c.pct.filter(|&p| p > 0.0) {
                max = max.max((c.max / p).min(1e5));
            }
        }
        if pct > 0.0 && pct < 1.0 {
            max = max.max((rest / (1.0 - pct)).min(1e5));
        }
        for &c in &g.captions {
            min = min.max(self.outer_intrinsic(c).0 - gaps);
        }
        (min + gaps, max.max(min) + gaps)
    }

    /// Lays out a table and its captions. `w` and `h` are border-box sizes.
    pub(crate) fn layout_table(&mut self, id: BoxId, w: f32, h: Option<f32>, c: &Constraint, e: &Edges) -> Fragment {
        let g = self.table_grid(id);
        let sp = self.spacing(id, &g);
        let cols = self.columns(id, &g, &sp);
        let cw = (w - e.bp_h()).max(0.0);
        let gaps: f32 = if g.cols == 0 { 0.0 } else { sp.x.iter().sum() };
        let fixed = self.style(id).table_layout_fixed && self.style(id).width != Size::Auto;
        let widths = distribute_columns(&cols, cw - gaps, fixed);
        let mut xs = Vec::with_capacity(g.cols);
        let mut x = 0.0;
        for (i, w) in widths.iter().enumerate() {
            x += sp.x[i];
            xs.push(x);
            x += w;
        }
        let span_width = |c: &Cell| {
            let last = c.col + c.cols - 1;
            xs[last] + widths[last] - xs[c.col]
        };

        // Row heights: `height` acts as a minimum on both rows and cells.
        let height_of = |s: &ComputedStyle| definite(&s.height, None).unwrap_or(0.0);
        let mut heights: Vec<f32> = g.rows.iter().map(|&r| height_of(self.style(r))).collect();
        let mut ascents = vec![0.0f32; g.rows.len()];
        let mut frags = Vec::with_capacity(g.cells.len());
        for c in &g.cells {
            let cw = span_width(c);
            let natural = Constraint { auto_height: true, ..Constraint::new(cw, None, Width::Exact(cw)) };
            let f = self.layout(c.id, natural);
            let s = self.style(c.id);
            if s.vertical_align == VerticalAlign::Baseline {
                ascents[c.row] = ascents[c.row].max(f.first_baseline.unwrap_or(0.0));
            }
            frags.push(f);
        }
        let needed = |l: &Self, c: &Cell, f: &Fragment, ascents: &[f32]| {
            let s = l.style(c.id);
            let e = l.edges(c.id, 0.0);
            let specified = definite(&s.height, None).map_or(0.0, |h| Self::to_border_box(s, h, e.bp_v()));
            let shift = match (&s.vertical_align, f.first_baseline) {
                (VerticalAlign::Baseline, Some(b)) => ascents[c.row] - b,
                _ => 0.0,
            };
            (f.h + shift).max(specified)
        };
        for (c, f) in g.cells.iter().zip(&frags).filter(|(c, _)| c.rows == 1) {
            heights[c.row] = heights[c.row].max(needed(self, c, f, &ascents));
        }
        let mut spanning: Vec<_> = g.cells.iter().zip(&frags).filter(|(c, _)| c.rows > 1).collect();
        spanning.sort_by_key(|(c, _)| c.rows);
        for (c, f) in spanning {
            let range = c.row..c.row + c.rows;
            let have: f32 =
                heights[range.clone()].iter().sum::<f32>() + sp.y[range.start + 1..range.end].iter().sum::<f32>();
            let extra = needed(self, c, f, &ascents) - have;
            if extra > 0.0 {
                let total: f32 = heights[range.clone()].iter().sum();
                for h in &mut heights[range] {
                    *h += if total > 0.0 { extra * *h / total } else { extra / c.rows as f32 };
                }
            }
        }
        // A taller table spreads the difference over its rows.
        let v_gaps: f32 = if g.rows.is_empty() { 0.0 } else { sp.y.iter().sum() };
        let natural: f32 = heights.iter().sum::<f32>() + v_gaps;
        if let Some(target) = h.map(|h| h - e.bp_v()).filter(|&t| t > natural) {
            let rows: f32 = heights.iter().sum();
            let n = heights.len().max(1) as f32;
            for h in &mut heights {
                *h += if rows > 0.0 { (target - natural) * *h / rows } else { (target - natural) / n };
            }
        }
        let mut ys = Vec::with_capacity(g.rows.len());
        let mut y = 0.0;
        for (i, h) in heights.iter().enumerate() {
            y += sp.y[i];
            ys.push(y);
            y += h;
        }
        let mut out = Contents { height: if g.rows.is_empty() { 0.0 } else { y + sp.y[g.rows.len()] }, ..Default::default() };

        // Backgrounds of groups and rows go beneath every cell.
        let (left, right) = match (xs.first(), xs.last(), widths.last()) {
            (Some(a), Some(b), Some(w)) => (*a, b + w),
            _ => (0.0, cw),
        };
        let mut strip = |l: &Self, id: BoxId, rows: std::ops::Range<usize>| {
            if rows.is_empty() || !l.style(id).has_background() {
                return;
            }
            let b = l.tree.get(id);
            let end = ys[rows.end - 1] + heights[rows.end - 1];
            let mut f = Fragment::new(b.style.clone(), b.node, right - left, end - ys[rows.start]);
            (f.x, f.y) = (left, ys[rows.start]);
            out.children.push(f);
        };
        for (id, rows) in &g.groups {
            strip(self, *id, rows.clone());
        }
        for (i, &r) in g.rows.iter().enumerate() {
            strip(self, r, i..i + 1);
        }

        for (c, mut f) in g.cells.iter().zip(frags) {
            let last = c.row + c.rows - 1;
            let h = ys[last] + heights[last] - ys[c.row];
            let free = (h - f.h).max(0.0);
            let shift = match &self.style(c.id).vertical_align {
                VerticalAlign::Middle => free / 2.0,
                VerticalAlign::Bottom => free,
                VerticalAlign::Baseline => ascents[c.row] - f.first_baseline.unwrap_or(ascents[c.row]),
                _ => 0.0,
            }
            .floor();
            for k in &mut f.children {
                k.y += shift;
            }
            for p in &mut f.pending {
                p.y += shift;
            }
            f.first_baseline = f.first_baseline.map(|b| b + shift);
            f.last_baseline = f.last_baseline.map(|b| b + shift);
            f.h = h;
            (f.x, f.y) = (xs[c.col], ys[c.row]);
            out.push(f, cw, None);
        }

        let h = h.map(|h| h.max(out.height + e.bp_v()));
        let captions = g.captions;
        let mut f = self.finish(id, w, h, out, c, e);
        // Captions sit above the table's own box.
        let mut top = 0.0;
        let mut above = Vec::new();
        for cap in captions {
            let ce = self.edges(cap, w);
            let cc = Constraint::new(w, None, Width::Exact((w - ce.margin_h()).max(0.0)));
            let mut k = self.layout(cap, cc);
            (k.x, k.y) = (ce.margin[LEFT], top + ce.margin[TOP]);
            top += k.h + ce.margin_v();
            above.push(k);
        }
        if !above.is_empty() {
            f.children.iter_mut().for_each(|k| k.y += top);
            f.pending.iter_mut().for_each(|p| p.y += top);
            f.first_baseline = f.first_baseline.map(|b| b + top);
            f.last_baseline = f.last_baseline.map(|b| b + top);
            f.h += top;
            f.box_top = top;
            for k in above {
                let p = f.adopt(k);
                f.pending.extend(p);
            }
        }
        f
    }
}

/// Assigns column widths that add up to `space` where possible. Works through
/// increasingly generous guesses, interpolating between the two that bracket
/// the available width.
fn distribute_columns(cols: &[Column], space: f32, fixed_layout: bool) -> Vec<f32> {
    let n = cols.len();
    if n == 0 {
        return Vec::new();
    }
    let pct = |c: &Column| c.pct.map(|p| (p * space).max(c.min));
    if fixed_layout {
        let known: Vec<Option<f32>> = cols.iter().map(|c| pct(c).or(c.fixed)).collect();
        let used: f32 = known.iter().flatten().sum();
        let unknown = known.iter().filter(|k| k.is_none()).count();
        let free = (space - used).max(0.0);
        return known
            .iter()
            .map(|k| match k {
                Some(k) if unknown == 0 && used > 0.0 => k + free * k / used,
                Some(k) => *k,
                None => free / unknown as f32,
            })
            .collect();
    }
    let guesses: [Vec<f32>; 4] = [
        cols.iter().map(|c| c.min).collect(),
        cols.iter().map(|c| pct(c).unwrap_or(c.min)).collect(),
        cols.iter().map(|c| pct(c).or(c.fixed).unwrap_or(c.min).max(c.min)).collect(),
        cols.iter().map(|c| pct(c).or(c.fixed).unwrap_or(c.max).max(c.min)).collect(),
    ];
    let sums: Vec<f32> = guesses.iter().map(|g| g.iter().sum()).collect();
    for i in 1..4 {
        if space < sums[i] {
            let range = sums[i] - sums[i - 1];
            let t = if range > 0.0 { ((space - sums[i - 1]) / range).clamp(0.0, 1.0) } else { 0.0 };
            return guesses[i - 1].iter().zip(&guesses[i]).map(|(a, b)| a + (b - a) * t).collect();
        }
    }
    // Room to spare: automatic columns take it first, then fixed ones.
    let mut out = guesses[3].clone();
    let free = space - sums[3];
    let pick = |f: &dyn Fn(&Column) -> bool| (0..n).filter(|&i| f(&cols[i])).collect::<Vec<_>>();
    let mut to = pick(&|c| c.pct.is_none() && c.fixed.is_none());
    if to.is_empty() {
        to = pick(&|c| c.pct.is_none());
    }
    if to.is_empty() {
        to = pick(&|_| true);
    }
    let total: f32 = to.iter().map(|&i| out[i]).sum();
    let count = to.len() as f32;
    for i in to {
        out[i] += if total > 0.0 { free * out[i] / total } else { free / count };
    }
    out
}
