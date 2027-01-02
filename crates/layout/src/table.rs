//! Table layout (CSS 2 §17, CSS Tables 3).
//!
//! Collapsed borders are resolved when boxes are built: cells get invisible
//! borders of half the winning widths, and the table draws the winners.

use crate::boxes::*;
use crate::*;

struct Cell {
    id: BoxId,
    row: usize,
    col: usize,
    rows: usize,
    cols: usize,
}

/// A `<col>` or `<colgroup>` box and the columns it covers.
struct ColumnBox {
    id: BoxId,
    cols: std::ops::Range<usize>,
}

struct TableGrid {
    captions: Vec<BoxId>,
    /// Column groups come before the columns inside them.
    columns: Vec<ColumnBox>,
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
    /// Padding and borders that a percentage comes on top of in fixed layout.
    extra: f32,
}

/// Space between columns and rows.
struct Spacing {
    x: f32,
    y: f32,
}

/// The border that won the contest for one edge of the grid.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Edge {
    width: f32,
    style: BorderStyle,
    color: Color,
}

/// Winning borders on every grid line of a table (CSS 2 §17.6.2).
#[derive(Debug)]
pub(crate) struct Collapsed {
    cols: usize,
    rows: usize,
    /// `rows + 1` lines of `cols` edges.
    horizontal: Vec<Option<Edge>>,
    /// `cols + 1` lines of `rows` edges.
    vertical: Vec<Option<Edge>>,
}

impl Collapsed {
    fn h(&self, line: usize, col: usize) -> Option<Edge> {
        self.horizontal[line * self.cols + col]
    }
    fn v(&self, line: usize, row: usize) -> Option<Edge> {
        self.vertical[line * self.rows + row]
    }
}

/// Collects candidates for the edges of the grid.
struct Contest {
    cols: usize,
    rows: usize,
    horizontal: Vec<Option<Edge>>,
    vertical: Vec<Option<Edge>>,
}

impl Contest {
    /// Offers the borders of a box. Boxes are offered from the most to the
    /// least important, so ties go to the one already there.
    fn offer(&mut self, s: &ComputedStyle, rows: std::ops::Range<usize>, cols: std::ops::Range<usize>) {
        if rows.is_empty() || cols.is_empty() {
            return;
        }
        let edge = |side: usize| Edge {
            width: s.border(side),
            style: s.border_style[side],
            color: s.border_color(side),
        };
        for c in cols.clone() {
            contend(&mut self.horizontal[rows.start * self.cols + c], edge(TOP));
            contend(&mut self.horizontal[rows.end * self.cols + c], edge(BOTTOM));
        }
        for r in rows {
            contend(&mut self.vertical[cols.start * self.rows + r], edge(LEFT));
            contend(&mut self.vertical[cols.end * self.rows + r], edge(RIGHT));
        }
    }
}

fn contend(slot: &mut Option<Edge>, new: Edge) {
    let rank = |s: BorderStyle| match s {
        BorderStyle::Hidden => 9,
        BorderStyle::Double => 8,
        BorderStyle::Solid => 7,
        BorderStyle::Dashed => 6,
        BorderStyle::Dotted => 5,
        BorderStyle::Ridge => 4,
        BorderStyle::Outset => 3,
        BorderStyle::Groove => 2,
        BorderStyle::Inset => 1,
        BorderStyle::None => 0,
    };
    let wins = match slot {
        _ if new.style == BorderStyle::None => false,
        None => true,
        Some(old) if old.style == BorderStyle::Hidden => false,
        Some(_) if new.style == BorderStyle::Hidden => true,
        Some(old) => (new.width, rank(new.style)) > (old.width, rank(old.style)),
    };
    if wins {
        *slot = Some(new);
    }
}

impl BoxTree {
    fn table_grid(&self, id: BoxId) -> TableGrid {
        let mut g = TableGrid {
            captions: Vec::new(),
            columns: Vec::new(),
            groups: Vec::new(),
            rows: Vec::new(),
            cells: Vec::new(),
            cols: 0,
        };
        // Rows each column stays occupied for, from cells above.
        let mut busy: Vec<usize> = Vec::new();
        let mut column = 0;
        for &k in &self.get(id).children {
            let b = self.get(k);
            match b.style.display {
                Display::TableCaption => {
                    g.captions.push(k);
                    continue;
                }
                Display::TableColumn => {
                    let cols = column..column + b.colspan as usize;
                    column = cols.end;
                    g.columns.push(ColumnBox { id: k, cols });
                    continue;
                }
                Display::TableColumnGroup => {
                    let start = column;
                    let at = g.columns.len();
                    for &c in &b.children {
                        let cols = column..column + self.get(c).colspan as usize;
                        column = cols.end;
                        g.columns.push(ColumnBox { id: c, cols });
                    }
                    if b.children.is_empty() {
                        column += b.colspan as usize;
                    }
                    g.columns.insert(at, ColumnBox { id: k, cols: start..column });
                    continue;
                }
                _ => {}
            }
            let start = g.rows.len();
            let rows = &b.children;
            for (n, &r) in rows.iter().enumerate() {
                let mut col = 0;
                for &c in &self.get(r).children {
                    if self.get(c).style.is_out_of_flow() {
                        continue;
                    }
                    let b = self.get(c);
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
        g.cols = g.cells.iter().map(|c| c.col + c.cols).max().unwrap_or(0).max(column);
        let s = &self.get(id).style;
        if !is_fixed(s) {
            // Columns where no cell starts are as one with that before them.
            let mut kept = vec![false; g.cols];
            kept.iter_mut().take(1).for_each(|k| *k = true);
            g.cells.iter().for_each(|c| kept[c.col] = true);
            for c in g.columns.iter().filter(|c| self.get(c.id).style.width != Size::Auto) {
                kept[c.cols.clone()].fill(true);
            }
            if kept.contains(&false) {
                let before = |k: usize| kept[..k].iter().filter(|k| **k).count();
                for c in &mut g.cells {
                    (c.col, c.cols) = (before(c.col), before(c.col + c.cols) - before(c.col));
                }
                for c in &mut g.columns {
                    c.cols = before(c.cols.start)..before(c.cols.end);
                }
                g.cols = before(g.cols);
            }
        }
        if self.get(id).style.text.rtl {
            // The first column is on the right.
            for c in &mut g.cells {
                c.col = g.cols - c.col - c.cols;
            }
            for c in &mut g.columns {
                c.cols = g.cols - c.cols.end..g.cols - c.cols.start;
            }
        }
        g
    }

    /// Resolves the borders of a collapsed table. Every box on the grid then
    /// gets borders half as wide as the winners, and nothing to paint; the
    /// table paints the winners themselves.
    pub(crate) fn collapse_borders(&mut self, id: BoxId) {
        let g = self.table_grid(id);
        let (cols, rows) = (g.cols, g.rows.len());
        if cols == 0 || rows == 0 || (cols + 1) * (rows + 1) > 4_000_000 {
            return;
        }
        let mut t = Contest {
            cols,
            rows,
            horizontal: vec![None; (rows + 1) * cols],
            vertical: vec![None; (cols + 1) * rows],
        };
        for c in &g.cells {
            t.offer(&self.get(c.id).style, c.row..c.row + c.rows, c.col..c.col + c.cols);
        }
        for (i, &r) in g.rows.iter().enumerate() {
            t.offer(&self.get(r).style, i..i + 1, 0..cols);
        }
        for (k, r) in &g.groups {
            t.offer(&self.get(*k).style, r.clone(), 0..cols);
        }
        for c in g.columns.iter().rev() {
            t.offer(&self.get(c.id).style, 0..rows, c.cols.clone());
        }
        t.offer(&self.get(id).style, 0..rows, 0..cols);
        // Nothing is drawn through the middle of a spanning cell.
        for c in g.cells.iter().filter(|c| c.rows > 1 || c.cols > 1) {
            for r in c.row + 1..c.row + c.rows {
                t.horizontal[r * cols + c.col..][..c.cols].fill(None);
            }
            for x in c.col + 1..c.col + c.cols {
                t.vertical[x * rows + c.row..][..c.rows].fill(None);
            }
        }
        let visible = |e: &mut Option<Edge>| *e = e.filter(|e| e.width > 0.0 && e.style != BorderStyle::Hidden);
        t.horizontal.iter_mut().for_each(visible);
        t.vertical.iter_mut().for_each(visible);
        let t = Collapsed { cols, rows, horizontal: t.horizontal, vertical: t.vertical };

        let half = |edges: &mut dyn Iterator<Item = Option<Edge>>| {
            edges.flatten().map(|e| e.width).fold(0.0, f32::max) / 2.0
        };
        for c in &g.cells {
            let (r, k) = (c.row..c.row + c.rows, c.col..c.col + c.cols);
            let widths = [
                half(&mut k.clone().map(|x| t.h(r.start, x))),
                half(&mut r.clone().map(|y| t.v(k.end, y))),
                half(&mut k.clone().map(|x| t.h(r.end, x))),
                half(&mut r.clone().map(|y| t.v(k.start, y))),
            ];
            self.set_borders(c.id, widths);
        }
        let boxes = g.rows.iter().copied().chain(g.groups.iter().map(|g| g.0)).chain(g.columns.iter().map(|c| c.id));
        for b in boxes {
            self.set_borders(b, [0.0; 4]);
        }
        let widths = [
            half(&mut (0..cols).map(|x| t.h(0, x))),
            half(&mut (0..rows).map(|y| t.v(cols, y))),
            half(&mut (0..cols).map(|x| t.h(rows, x))),
            half(&mut (0..rows).map(|y| t.v(0, y))),
        ];
        self.set_borders(id, widths);
        let s = Rc::make_mut(&mut self.get_mut(id).style);
        s.padding = [const { Lp::ZERO }; 4];
        self.get_mut(id).collapsed = Some(Rc::new(t));
    }

    /// Gives a box invisible borders of the given widths.
    fn set_borders(&mut self, id: BoxId, widths: [f32; 4]) {
        let b = self.get_mut(id);
        if (0..4).all(|i| b.style.border(i) == 0.0 && widths[i] == 0.0) {
            return;
        }
        let s = Rc::make_mut(&mut b.style);
        s.border_width = widths;
        s.border_style = [BorderStyle::Solid; 4];
        s.border_color = [Some(Color::TRANSPARENT); 4];
    }
}

/// Whether the widths of columns do not depend on what is in them.
fn is_fixed(s: &ComputedStyle) -> bool {
    s.table_layout_fixed && !matches!(s.width, Size::Auto | Size::MaxContent)
}

impl Layouter<'_> {
    /// Text in a cell has the lines of its row and row group, too.
    fn lines_across(&mut self, g: &TableGrid, row: usize) -> usize {
        let depth = self.decorations.len();
        let group = g.groups.iter().find(|(_, r)| r.contains(&row)).map(|g| g.0);
        for b in group.into_iter().chain(g.rows.get(row).copied()) {
            let s = self.tree.get(b).style.clone();
            self.push_decoration(&s);
        }
        depth
    }

    /// Whether something in a cell is sized by the height of the cell.
    fn fills_cell(&self, id: BoxId) -> bool {
        self.tree.get(id).children.iter().any(|&k| {
            let b = self.tree.get(k);
            let has = |s: &Size| matches!(s, Size::Lp(l) if l.has_pct()) || matches!(s, Size::Stretch | Size::Calc(_));
            match b.kind {
                BoxKind::Text(_) => false,
                BoxKind::Inline => self.fills_cell(k),
                BoxKind::InlineContainer if b.node.is_none() => self.fills_cell(k),
                _ => !b.style.is_out_of_flow() && (has(&b.style.height) || has(&b.style.min_height) || has(&b.style.max_height)),
            }
        })
    }

    fn spacing(&self, id: BoxId) -> Spacing {
        let s = &self.style(id).text;
        let (x, y) = if s.border_collapse { (0.0, 0.0) } else { s.border_spacing };
        Spacing { x, y }
    }

    fn columns(&mut self, id: BoxId, g: &TableGrid, sp: &Spacing) -> Vec<Column> {
        let fixed_layout = is_fixed(self.style(id));
        let mut cols = vec![Column::default(); g.cols];
        let mut wide = Vec::new();
        for c in &g.cells {
            if fixed_layout && c.row > 0 {
                continue;
            }
            let s = self.style(c.id);
            let e = self.edges(c.id, 0.0);
            let (lo, hi) = if fixed_layout { (0.0, 0.0) } else { self.content_intrinsic(c.id) };
            let border_box = |v: f32| Self::to_border_box(s, v, e.box_h());
            let lo = definite(&s.min_width, None).filter(|_| !fixed_layout).map_or(lo, |m| lo.max(border_box(m)));
            let extra = if s.border_box { 0.0 } else { e.bp_h() };
            let least = match (&s.width, definite(&s.max_width, None).map(border_box)) {
                (Size::Lp(l), Some(m)) if !l.has_pct() => lo.min(m),
                _ => lo,
            };
            let mut col = Column { min: least, max: hi.max(lo), fixed: None, pct: None, extra };
            match &s.width {
                Size::Lp(l) if l.has_pct() => col.pct = Some(l.resolve(1.0).max(0.0)),
                Size::Lp(l) => {
                    let most = definite(&s.max_width, None).map_or(f32::INFINITY, border_box);
                    let w = border_box(l.resolve(0.0)).min(most).max(least);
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
                t.extra = t.extra.max(col.extra);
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
        for c in &g.columns {
            // A group's width applies to its columns unless they have one.
            let inner = g.columns.iter().any(|o| o.id != c.id && c.cols.contains(&o.cols.start) && o.cols.end <= c.cols.end);
            let is_group = self.style(c.id).display == Display::TableColumnGroup;
            if is_group && inner {
                continue;
            }
            let s = self.style(c.id);
            let most = definite(&s.max_width, None).unwrap_or(f32::INFINITY);
            for t in &mut cols[c.cols.clone()] {
                match &s.width {
                    Size::Lp(l) if l.has_pct() && fixed_layout => (t.pct, t.extra) = (Some(l.resolve(1.0)), 0.0),
                    Size::Lp(l) if l.has_pct() => t.pct = Some(t.pct.unwrap_or(0.0).max(l.resolve(1.0))),
                    // The first row does not matter where columns are sized.
                    Size::Lp(l) if fixed_layout => t.fixed = Some(l.resolve(0.0).min(most)),
                    Size::Lp(l) => {
                        let w = l.resolve(0.0).min(most);
                        t.fixed = Some(t.fixed.unwrap_or(0.0).max(w).max(t.min));
                        t.max = t.max.max(w);
                    }
                    _ => {}
                }
                if let Some(m) = definite(&s.min_width, None).filter(|_| !fixed_layout) {
                    (t.min, t.max) = (t.min.max(m), t.max.max(m));
                }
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
            let n = r.len() as f32;
            let inner = sp.x * (n - 1.0);
            let part = &mut cols[r];
            if fixed_layout {
                let each = |v: f32| ((v - inner) / n).max(0.0);
                for c in part.iter_mut().filter(|c| c.fixed.is_none() && c.pct.is_none()) {
                    c.fixed = need.fixed.map(each);
                    c.pct = need.pct.map(|p| p / n);
                }
                continue;
            }
            if let Some(p) = need.pct {
                // Columns without a percentage share what is left of it.
                let left = p - part.iter().filter_map(|c| c.pct).sum::<f32>();
                let open: Vec<usize> = (0..part.len()).filter(|&i| part[i].pct.is_none()).collect();
                let total: f32 = open.iter().map(|&i| part[i].max).sum();
                if left > 0.0 {
                    for &i in &open {
                        let share = if total > 0.0 { part[i].max / total } else { 1.0 / open.len() as f32 };
                        part[i].pct = Some(left * share);
                    }
                }
            }
            for (i, w) in distribute_columns(part, need.min - inner, false).into_iter().enumerate() {
                part[i].min = part[i].min.max(w);
                part[i].max = part[i].max.max(part[i].min);
            }
            for (i, w) in distribute_columns(part, need.max - inner, false).into_iter().enumerate() {
                part[i].max = part[i].max.max(w);
            }
        }
        // Percentages never add up to more than the whole table.
        let mut left = 1.0f32;
        for p in cols.iter_mut().filter_map(|c| c.pct.as_mut()) {
            *p = p.min(left);
            left -= *p;
        }
        cols
    }

    pub(crate) fn table_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let g = self.tree.table_grid(id);
        let sp = self.spacing(id);
        let cols = self.columns(id, &g, &sp);
        let gaps = if g.cols == 0 { 0.0 } else { sp.x * (g.cols + 1) as f32 };
        let fixed = is_fixed(self.style(id));
        let mut min: f32 = cols.iter().map(|c| if fixed && c.pct.is_none() { c.fixed.unwrap_or(0.0) } else { c.min }).sum();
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
        let around = self.edges(id, 0.0).bp_h();
        for &c in &g.captions {
            min = min.max(self.outer_intrinsic(c).0 - gaps - around);
        }
        (min + gaps, max.max(min) + gaps)
    }

    fn caption_heights(&mut self, captions: &[BoxId], w: f32) -> f32 {
        captions.iter().map(|&k| {
            let e = self.edges(k, w);
            self.measure(k, Constraint::new(w, None, Width::Exact((w - e.margin_h()).max(0.0)))).h + e.margin_v()
        }).sum()
    }

    pub(crate) fn captions_of(&mut self, id: BoxId, w: f32) -> f32 {
        let g = self.tree.table_grid(id);
        self.caption_heights(&g.captions, w)
    }

    /// Lays out a table and its captions. `w` and `h` are border-box sizes.
    pub(crate) fn layout_table(&mut self, id: BoxId, w: f32, h: Option<f32>, c: &Constraint, e: &Edges) -> Fragment {
        let g = self.tree.table_grid(id);
        // A height decided from outside is for the captions too.
        let h = h.map(|h| if c.height.is_some() { h - self.caption_heights(&g.captions, w) } else { h });
        let sp = self.spacing(id);
        let cols = self.columns(id, &g, &sp);
        let cw = (w - e.bp_h()).max(0.0);
        let gaps = if g.cols == 0 { 0.0 } else { sp.x * (g.cols + 1) as f32 };
        let fixed = is_fixed(self.style(id));
        let mut widths = distribute_columns(&cols, cw - gaps, fixed);
        let full = widths.clone();
        let full_width = |c: &Cell| full[c.col..c.col + c.cols].iter().sum::<f32>() + sp.x * (c.cols - 1) as f32;
        // Columns that are taken out leave no gap, and the cells in them are
        // as wide as before.
        let gone = |l: &Self, id: BoxId| {
            let s = &l.style(id).text;
            s.collapsed && !s.visible
        };
        let mut gone_cols = vec![false; g.cols];
        for c in g.columns.iter().filter(|c| gone(self, c.id)) {
            gone_cols[c.cols.clone()].fill(true);
        }
        let mut gone_rows: Vec<bool> = g.rows.iter().map(|&r| gone(self, r)).collect();
        for (k, r) in &g.groups {
            if gone(self, *k) {
                gone_rows[r.clone()].fill(true);
            }
        }
        let mut narrower = 0.0;
        for (w, _) in widths.iter_mut().zip(&gone_cols).filter(|(_, g)| **g) {
            narrower += sp.x + std::mem::take(w);
        }
        let (w, cw) = (w - narrower, cw - narrower);
        let mut xs = Vec::with_capacity(g.cols);
        let mut x = 0.0;
        for (w, gone) in widths.iter().zip(&gone_cols) {
            xs.push(x + sp.x);
            x += if *gone { 0.0 } else { sp.x + w };
        }
        // The size over all lines that are left.
        let over = |sizes: &[f32], gone: &[bool], gap: f32| {
            let left = gone.iter().filter(|g| !**g).count();
            sizes.iter().sum::<f32>() + gap * left.saturating_sub(1) as f32
        };
        let span_width = |c: &Cell| over(&widths[c.col..c.col + c.cols], &gone_cols[c.col..c.col + c.cols], sp.x);

        // Row heights: `height` acts as a minimum on both rows and cells.
        let height_of = |s: &ComputedStyle| definite(&s.height, None).unwrap_or(0.0);
        let mut heights: Vec<f32> = g.rows.iter().map(|&r| height_of(self.style(r))).collect();
        let mut ascents = vec![0.0f32; g.rows.len()];
        let height = h;
        let mut frags = Vec::with_capacity(g.cells.len());
        for c in &g.cells {
            let cw = full_width(c);
            let natural = Constraint { auto_height: true, ..Constraint::new(cw, None, Width::Exact(cw)) };
            let depth = self.lines_across(&g, c.row);
            let f = self.layout(c.id, natural);
            self.decorations.truncate(depth);
            let s = self.style(c.id);
            if s.vertical_align == VerticalAlign::Baseline {
                ascents[c.row] = ascents[c.row].max(f.first_baseline.unwrap_or(0.0));
            }
            frags.push(f);
        }
        let needed = |l: &Self, c: &Cell, f: &Fragment, ascents: &[f32]| {
            let s = l.style(c.id);
            let e = l.edges(c.id, 0.0);
            let specified = definite(&s.height, None).map_or(0.0, |h| Self::to_border_box(s, h, e.box_v()));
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
                heights[range.clone()].iter().sum::<f32>() + sp.y * (c.rows - 1) as f32;
            let extra = needed(self, c, f, &ascents) - have;
            if extra > 0.0 {
                let total: f32 = heights[range.clone()].iter().sum();
                for h in &mut heights[range] {
                    *h += if total > 0.0 { extra * *h / total } else { extra / c.rows as f32 };
                }
            }
        }
        // So do row groups with a height of their own.
        for (k, r) in g.groups.iter().filter(|g| !g.1.is_empty()) {
            let have = heights[r.clone()].iter().sum::<f32>();
            let extra = height_of(self.style(*k)) - have - sp.y * (r.len() - 1) as f32;
            for h in heights[r.clone()].iter_mut().filter(|_| extra > 0.0) {
                *h += if have > 0.0 { extra * *h / have } else { extra / r.len() as f32 };
            }
        }
        // A taller table spreads the difference over its rows.
        let v_gaps = if g.rows.is_empty() { 0.0 } else { sp.y * (g.rows.len() + 1) as f32 };
        let mut natural: f32 = heights.iter().sum::<f32>() + v_gaps;
        // Parts of the height of the table, as far as there is room for them.
        let part = |s: &ComputedStyle| match &s.height {
            Size::Lp(l) if l.has_pct() => Some(l.resolve(1.0)),
            _ => None,
        };
        let mut parts: Vec<Option<f32>> = g.rows.iter().map(|&r| part(self.style(r))).collect();
        for c in g.cells.iter().filter(|c| c.rows == 1) {
            if let Some(p) = part(self.style(c.id)) {
                parts[c.row] = Some(parts[c.row].map_or(p, |q| q.max(p)));
            }
        }
        if let Some(target) = h.map(|h| h - e.bp_v()) {
            for (r, p) in parts.iter().enumerate() {
                let Some(p) = p else { continue };
                let more = (unit(p * (target - 2.0 * sp.y)) - heights[r]).min(target - natural).max(0.0);
                heights[r] += more;
                natural += more;
            }
        }
        if let Some(target) = h.map(|h| h - e.bp_v()).filter(|&t| t > natural) {
            // Rows without a height of their own take it first.
            let has_height = |s: &ComputedStyle| definite(&s.height, None).is_some();
            let mut grows: Vec<bool> = g.rows.iter().zip(&parts).map(|(&r, p)| p.is_none() && !has_height(self.style(r))).collect();
            for c in g.cells.iter().filter(|c| c.rows == 1 && has_height(self.style(c.id))) {
                grows[c.row] = false;
            }
            if !grows.contains(&true) {
                grows.fill(true);
            }
            let growing = heights.iter().zip(&grows).filter(|(_, g)| **g);
            let (n, rows) = growing.fold((0.0, 0.0), |(n, sum), (h, _)| (n + 1.0, sum + h));
            for (h, _) in heights.iter_mut().zip(&grows).filter(|(_, g)| **g) {
                *h += if rows > 0.0 { (target - natural) * *h / rows } else { (target - natural) / n };
            }
        }
        let mut shorter = 0.0;
        for (h, _) in heights.iter_mut().zip(&gone_rows).filter(|(_, g)| **g) {
            shorter += sp.y + std::mem::take(h);
        }
        let h = h.map(|h| h - shorter);
        let mut ys = Vec::with_capacity(g.rows.len());
        let mut y = 0.0;
        for (h, gone) in heights.iter().zip(&gone_rows) {
            ys.push(y + sp.y);
            y += if *gone { 0.0 } else { sp.y + h };
        }
        let mut out = Contents { height: if g.rows.is_empty() { 0.0 } else { y + sp.y }, ..Default::default() };

        // Backgrounds of groups and rows go beneath every cell.
        let (left, right) = match (xs.first(), xs.last(), widths.last()) {
            (Some(a), Some(b), Some(w)) => (*a, b + w),
            _ => (0.0, cw),
        };
        let mut columns = Vec::new();
        // Backgrounds of rows and columns are only behind cells.
        let areas: Vec<[f32; 4]> = g.cells.iter().map(|c| {
            let h = over(&heights[c.row..c.row + c.rows], &gone_rows[c.row..c.row + c.rows], sp.y);
            [xs[c.col], ys[c.row], xs[c.col] + span_width(c), ys[c.row] + h]
        }).collect();
        let gappy = sp.x > 0.0 || sp.y > 0.0 || g.cells.iter().map(|c| c.rows * c.cols).sum::<usize>() < g.cols * g.rows.len();
        let show = |f: &mut Fragment, among: &dyn Fn(&Cell) -> bool| {
            if gappy && f.style.has_background() {
                let cells = g.cells.iter().zip(&areas).filter(|(c, _)| among(c));
                f.parts = Some(cells.map(|(_, a)| [a[0] - f.x, a[1] - f.y, a[2] - f.x, a[3] - f.y]).collect());
            }
        };
        let strip = |l: &Self, id: BoxId, rows: std::ops::Range<usize>| {
            let b = l.tree.get(id);
            if rows.is_empty() {
                let mut f = Fragment::of(b, 0.0, 0.0);
                (f.x, f.y) = (left, ys.get(rows.start).copied().or(ys.last().zip(heights.last()).map(|(a, b)| a + b))?);
                return Some(f);
            }
            let end = ys[rows.end - 1] + heights[rows.end - 1];
            let mut f = Fragment::of(b, right - left, end - ys[rows.start]);
            (f.x, f.y) = (left, ys[rows.start]);
            show(&mut f, &|k| rows.contains(&k.row));
            Some(f)
        };
        if let (Some(top), Some(bottom), Some(last), true) = (ys.first(), ys.last(), heights.last(), !xs.is_empty()) {
            for c in &g.columns {
                let b = self.tree.get(c.id);
                // Those that became a part of another one are at its end.
                let end = c.cols.end.checked_sub(1).map_or(xs[0], |k| xs[k] + widths[k]);
                let start = if c.cols.is_empty() { end } else { xs[c.cols.start] };
                let mut f = Fragment::of(b, end - start, bottom + last - top);
                if f.style.outline_width != 0.0 {
                    // They have a background and nothing else.
                    Rc::make_mut(&mut f.style).outline_width = 0.0;
                }
                (f.x, f.y) = (start, *top);
                show(&mut f, &|k| c.cols.contains(&k.col));
                columns.push(f);
            }
        }
        let mut groups: Vec<Option<Fragment>> = g.groups.iter().map(|(id, rows)| strip(self, *id, rows.clone())).collect();
        let mut rows: Vec<Fragment> = g.rows.iter().enumerate().filter_map(|(i, &r)| strip(self, r, i..i + 1)).collect();
        // Boxes that can move, or have others positioned in them, hold their
        // cells. The others only have a background.
        let holds = |f: &Fragment| f.style.position != Position::Static || f.style.holds_fixed() || f.style.opacity != 1.0 || !f.style.raw.is_empty();
        let group_of = |row: usize| g.groups.iter().position(|(_, r)| r.contains(&row));
        let mut loose = Vec::new();

        for (c, mut f) in g.cells.iter().zip(frags) {
            let (across, down) = (c.col..c.col + c.cols, c.row..c.row + c.rows);
            let h = over(&heights[down.clone()], &gone_rows[down.clone()], sp.y);
            let cut = gone_cols[across.clone()].contains(&true) || gone_rows[down.clone()].contains(&true);
            let turned = self.change(c.id).filter(|t| t.1.swap);
            if let Some((inner, t)) = turned {
                // Now that its lines have a length, they are laid out for that,
                // and what is left is beside them.
                let across = span_width(c);
                let depth = self.lines_across(&g, c.row);
                f = self.layout(c.id, Constraint { height: Some(h), cbh: Some(h), ..Constraint::new(across, None, Width::Exact(across)) });
                self.decorations.truncate(depth);
                let alone = Constraint { auto_height: true, ..Constraint::new(h, None, Width::Exact(h)) };
                let free = (across - self.measure(inner, alone).h).max(0.0);
                let shift = match self.style(c.id).vertical_align {
                    VerticalAlign::Middle => free / 2.0,
                    VerticalAlign::Bottom => free,
                    _ => 0.0,
                };
                let shift = if t.flip_x { -shift } else { shift };
                f.children.iter_mut().for_each(|k| k.x += shift);
                f.pending.iter_mut().for_each(|p| p.x += shift);
            }
            let mut content = f.h;
            let sized = height.is_some() || [c.id, g.rows[c.row]].iter().any(|&b| definite(&self.style(b).height, None).is_some());
            if turned.is_none() && !cut && sized && self.fills_cell(c.id) {
                // Percentages are of the height that the cell got.
                let cw = full_width(c);
                let depth = self.lines_across(&g, c.row);
                f = self.layout(c.id, Constraint { height: Some(h), cbh: Some(h), ..Constraint::new(cw, None, Width::Exact(cw)) });
                self.decorations.truncate(depth);
                let e = self.edges(c.id, 0.0);
                content = f.children.iter().filter(|k| !k.style.is_out_of_flow()).map(|k| k.y + k.h + k.margin[BOTTOM]).fold(e.bp(TOP), f32::max) + e.bp(BOTTOM);
            }
            let free = (h - content).max(0.0);
            let aligned = align::content_shift(self.style(c.id).align_content, h - content);
            let shift = match &self.style(c.id).vertical_align {
                _ if turned.is_some() => 0.0,
                _ if aligned.is_some() => aligned.unwrap_or(0.0),
                VerticalAlign::Middle => free / 2.0,
                VerticalAlign::Bottom => free,
                VerticalAlign::Baseline => ascents[c.row] - f.first_baseline.unwrap_or(ascents[c.row]),
                _ => 0.0,
            };
            if shift != 0.0 {
                f.children.iter_mut().for_each(|k| k.y += shift);
                f.pending.iter_mut().for_each(|p| p.y += shift);
            }
            match &mut f.made {
                Some(m) if !cut && turned.is_none() => m.cell = Some(shift),
                m => *m = None,
            }
            f.first_baseline = f.first_baseline.map(|b| b + shift);
            f.last_baseline = f.last_baseline.map(|b| b + shift);
            f.h = h;
            (f.x, f.y) = (xs[c.col], ys[c.row]);
            if f.children.is_empty() && self.tree.get(id).collapsed.is_none() && self.style(c.id).raw("empty-cells").is_some_and(|v| v.iter().any(|t| t.is_ident("hide"))) {
                Rc::make_mut(&mut f.style).text_mut().visible = false;
            }
            if cut {
                // What is left of it shows the part of the cell that is there.
                let before = across.clone().take_while(|&i| gone_cols[i]).map(|i| full[i] + sp.x).sum::<f32>();
                f.children.iter_mut().for_each(|k| k.x -= before);
                f.pending.iter_mut().for_each(|p| p.x -= before);
                f.w = span_width(c);
                let s = Rc::make_mut(&mut f.style);
                (s.overflow_x, s.overflow_y) = (Overflow::Hidden, Overflow::Hidden);
                if across.clone().all(|i| gone_cols[i]) || down.clone().all(|i| gone_rows[i]) {
                    f.children.clear();
                    f.pending.clear();
                    (s.border_width, s.background) = ([0.0; 4], Default::default());
                }
            }
            if rows.get(c.row).is_some_and(&holds) {
                rows[c.row].hold(f, cw);
            } else {
                loose.push((group_of(c.row), f));
            }
        }
        let is_held = |groups: &[Option<Fragment>], i: Option<usize>| i.filter(|&i| groups[i].as_ref().is_some_and(holds));
        let mut free_rows = Vec::new();
        for (i, mut r) in rows.into_iter().enumerate() {
            self.settle_part(&mut r);
            match is_held(&groups, group_of(i)) {
                Some(k) => groups[k].as_mut().expect("it was just looked at").hold(r, cw),
                None => free_rows.push(r),
            }
        }
        let mut free_cells = Vec::new();
        for (i, f) in loose {
            match is_held(&groups, i) {
                Some(k) => groups[k].as_mut().expect("it was just looked at").hold(f, cw),
                None => free_cells.push(f),
            }
        }
        for f in groups.iter_mut().flatten() {
            self.settle_part(f);
        }
        out.children.extend(columns);
        for f in groups.into_iter().flatten().chain(free_rows).chain(free_cells) {
            out.push(f, cw, None);
        }
        if let Some(t) = &self.tree.get(id).collapsed {
            let at = |starts: &[f32], sizes: &[f32]| {
                let end = starts.last().zip(sizes.last()).map(|(a, b)| a + b);
                starts.iter().copied().chain(end).collect::<Vec<f32>>()
            };
            collapsed_fragments(t, self.tree.get(id).frame, &at(&xs, &widths), &at(&ys, &heights), &mut out.children);
        }

        let h = h.map(|h| h.max(out.height + e.bp_v()));
        let captions = g.captions;
        let mut f = self.finish(id, w, h, out, c, e);
        // Captions sit outside the table's own box.
        let mut top = 0.0;
        let mut bottom = 0.0;
        let mut placed = Vec::new();
        for cap in captions {
            let ce = self.edges(cap, w);
            let cc = Constraint::new(w, None, Width::Exact((w - ce.margin_h()).max(0.0)));
            let mut k = self.layout(cap, cc);
            let below = self.style(cap).text.caption_bottom;
            let at = if below { &mut bottom } else { &mut top };
            (k.x, k.y) = (ce.margin[LEFT], *at + ce.margin[TOP]);
            *at += k.h + ce.margin_v();
            if k.style.position == Position::Relative {
                let (dx, dy) = relative_offset(&k.style, w, None);
                k.x += dx;
                k.y += dy;
            }
            placed.push((below, k));
        }
        if !placed.is_empty() {
            f.children.iter_mut().for_each(|k| k.y += top);
            f.pending.iter_mut().for_each(|p| p.y += top);
            f.first_baseline = f.first_baseline.map(|b| b + top);
            f.last_baseline = f.last_baseline.map(|b| b + top);
            f.h += top;
            f.outside[TOP] = top;
            let end = f.h;
            for (below, mut k) in placed {
                if below {
                    k.y += end;
                }
                let p = f.adopt(k);
                f.pending.extend(p);
            }
            f.h += bottom;
            f.outside[BOTTOM] = bottom;
        }
        f
    }
}

/// Boxes that draw the winning borders of a collapsed table, centred on the
/// grid lines at `xs` and `ys`. Equal neighbours are joined.
fn collapsed_fragments(t: &Collapsed, turn: Turn, xs: &[f32], ys: &[f32], out: &mut Vec<Fragment>) {
    let mut line = |e: Edge, x: f32, y: f32, w: f32, h: f32, side: usize| {
        let mut s = ComputedStyle { display: Display::Block, turn, ..Default::default() };
        s.border_style[side] = match e.style {
            BorderStyle::Inset => BorderStyle::Ridge,
            BorderStyle::Outset => BorderStyle::Groove,
            other => other,
        };
        s.border_width[side] = e.width;
        s.border_color[side] = Some(e.color);
        let mut f = Fragment::new(Rc::new(s), None, w, h);
        (f.x, f.y) = (x, y);
        out.push(f);
    };
    // Where lines meet, the one that would win against the others goes on.
    // Gives whether that is a horizontal one, its edge, and half of the size.
    let joint = |x: usize, y: usize| {
        let v = [y.checked_sub(1), Some(y).filter(|&y| y < t.rows)].map(|r| t.v(x, r?));
        let h = [x.checked_sub(1), Some(x).filter(|&x| x < t.cols)].map(|c| t.h(y, c?));
        let mut best = None;
        for e in [v[0], h[0], h[1], v[1]] {
            if let Some(e) = e {
                contend(&mut best, e);
            }
        }
        let across = h.contains(&best) && (!v.contains(&best) || h[0] == best && h[0] == h[1]);
        let half = |e: [Option<Edge>; 2]| e.iter().flatten().map(|e| e.width).fold(0.0, f32::max) / 2.0;
        (across, best, [half(v), half(h)])
    };
    for y in 0..=t.rows {
        let mut c = 0;
        while c < t.cols {
            let start = c;
            let e = t.h(y, c);
            c += 1;
            while c < t.cols && t.h(y, c) == e && joint(c, y).1 == e {
                c += 1;
            }
            if let Some(e) = e {
                let reach = |x: usize| {
                    let (across, best, [half, _]) = joint(x, y);
                    if across && best == Some(e) { half } else { -half }
                };
                let (a, b) = (xs[start] - reach(start), xs[c] + reach(c));
                line(e, a, ys[y] - e.width / 2.0, b - a, e.width, TOP);
            }
        }
    }
    for x in 0..=t.cols {
        let mut r = 0;
        while r < t.rows {
            let start = r;
            let e = t.v(x, r);
            r += 1;
            while r < t.rows && t.v(x, r) == e && joint(x, r).1 == e && !joint(x, r).0 {
                r += 1;
            }
            if let Some(e) = e {
                let reach = |y: usize| {
                    let (across, best, [_, half]) = joint(x, y);
                    if !across && best == Some(e) { half } else { -half }
                };
                let (a, b) = (ys[start] - reach(start), ys[r] + reach(r));
                line(e, xs[x] - e.width / 2.0, a, e.width, b - a, LEFT);
            }
        }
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
        let known: Vec<Option<f32>> = cols.iter().map(|c| pct(c).map(|p| p + c.extra).or(c.fixed)).collect();
        let used: f32 = known.iter().flatten().sum();
        let unknown = known.iter().filter(|k| k.is_none()).count();
        let free = (space - used).max(0.0);
        // Columns with a length take what is left before those with a percentage.
        let lengths: f32 = cols.iter().filter(|c| c.pct.is_none()).filter_map(|c| c.fixed).sum();
        return known
            .iter()
            .zip(cols)
            .map(|(k, c)| match k {
                Some(k) if unknown == 0 && lengths > 0.0 => k + if c.pct.is_none() { free * k / lengths } else { 0.0 },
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
    // CSS Tables 3 §3.9.3.1: each rule applies if the ones above match nothing.
    // Like Chrome, empty automatic columns come before fixed ones.
    let auto = |c: &Column| c.pct.is_none() && c.fixed.is_none();
    let mut to = pick(&|c| auto(c) && c.max > 0.0);
    let mut weight: fn(&Column) -> f32 = |c| c.max;
    if to.is_empty() {
        to = pick(&auto);
        weight = |_| 1.0;
    }
    if to.is_empty() {
        to = pick(&|c| c.pct.is_none() && c.fixed.is_some() && c.max > 0.0);
        weight = |c| c.max;
    }
    if to.is_empty() {
        to = pick(&|c| c.pct.is_some_and(|p| p > 0.0));
        weight = |c| c.pct.unwrap_or(0.0);
    }
    if to.is_empty() {
        to = pick(&|_| true);
        weight = |_| 1.0;
    }
    let total: f32 = to.iter().map(|&i| weight(&cols[i])).sum();
    for i in to {
        out[i] += free * weight(&cols[i]) / total.max(1e-9);
    }
    out
}
