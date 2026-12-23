//! Grid layout (CSS Grid 1). Subgrid, masonry and dense packing are not
//! implemented.

use crate::boxes::*;
use crate::flex::distribute;
use crate::*;

/// Implicit grids larger than this are clamped, as the specification permits.
const MAX_LINES: i32 = 10_000;

/// What the tracks are being sized for.
#[derive(Clone, Copy, PartialEq)]
enum Space {
    Definite(f32),
    MinContent,
    MaxContent,
}

/// An item's extent along one axis, with its content contributions.
struct Span {
    start: usize,
    end: usize,
    min: f32,
    max: f32,
}

#[derive(Clone)]
struct Sizing {
    min: Size,
    max: Track,
}

struct Tracks {
    list: Vec<Track>,
    /// Named lines of the explicit grid, as zero-based line indices.
    names: Vec<(Rc<str>, usize)>,
    /// Tracks produced by `repeat(auto-fit)`, dropped when empty.
    fit: std::ops::Range<usize>,
}

/// One axis of an item's placement before auto-placement.
#[derive(Clone, Copy)]
enum Place {
    At(i32, i32),
    Span(i32),
}

struct GridItem {
    id: BoxId,
    /// Zero-based lines: row start, row end, column start, column end.
    rows: (usize, usize),
    cols: (usize, usize),
}

struct Grid {
    items: Vec<GridItem>,
    cols: Vec<Track>,
    rows: Vec<Track>,
    /// Implicit tracks added before the explicit grid.
    lead: (usize, usize),
}

fn track_sizing(t: &Track) -> Sizing {
    match t {
        Track::Size(s) => Sizing { min: s.clone(), max: Track::Size(s.clone()) },
        Track::Fr(f) => Sizing { min: Size::Auto, max: Track::Fr(*f) },
        Track::MinMax(min, max) => Sizing { min: min.clone(), max: (**max).clone() },
    }
}

fn expand(list: &[TrackItem], space: Option<f32>, gap: f32) -> Tracks {
    let mut t = Tracks { list: Vec::new(), names: Vec::new(), fit: 0..0 };
    // A repeated track counts at its definite maximum, or else its minimum.
    let fixed = |t: &Track| match t {
        Track::Size(s) => definite(s, space),
        Track::MinMax(min, max) => match &**max {
            Track::Size(s) => definite(s, space).or_else(|| definite(min, space)),
            _ => definite(min, space),
        },
        Track::Fr(_) => None,
    };
    let taken: f32 = list
        .iter()
        .filter_map(|i| match i {
            TrackItem::Track(t) => Some(fixed(t).unwrap_or(0.0) + gap),
            _ => None,
        })
        .sum();
    for i in list {
        match i {
            TrackItem::Track(tr) => t.list.push(tr.clone()),
            TrackItem::LineName(n) => t.names.push((n.clone(), t.list.len())),
            TrackItem::AutoRepeat { tracks, fit } => {
                let each: f32 = tracks.iter().map(|t| fixed(t).unwrap_or(0.0).max(1.0) + gap).sum();
                let n = match space {
                    Some(s) => (((s + gap - taken + 0.01) / each).floor() as i32).clamp(1, 1000),
                    None => 1,
                };
                let start = t.list.len();
                for _ in 0..n {
                    t.list.extend(tracks.iter().cloned());
                }
                if *fit {
                    t.fit = start..t.list.len();
                }
            }
        }
    }
    t
}

/// Resolves a pair of grid lines. Explicit lines are zero-based.
fn placement(start: &GridLine, end: &GridLine, tracks: &Tracks, areas: &[(Rc<str>, usize, usize)]) -> Place {
    let count = tracks.list.len() as i32;
    let line = |l: &GridLine, is_end: bool| match l {
        GridLine::Line(n) if *n > 0 => Some(n - 1),
        GridLine::Line(n) => Some(count + 1 + n),
        GridLine::Name(n) => {
            if let Some(a) = areas.iter().find(|a| a.0 == *n) {
                return Some(if is_end { a.2 } else { a.1 } as i32);
            }
            let suffixed = if is_end { "-end" } else { "-start" };
            // An area also names its edges, and named lines imply areas.
            for a in areas {
                if n.strip_suffix("-start") == Some(&a.0) {
                    return Some(a.1 as i32);
                }
                if n.strip_suffix("-end") == Some(&a.0) {
                    return Some(a.2 as i32);
                }
            }
            tracks
                .names
                .iter()
                .find(|(m, _)| m.strip_suffix(suffixed) == Some(n))
                .or_else(|| tracks.names.iter().find(|(m, _)| m == n))
                .map(|(_, i)| *i as i32)
        }
        _ => None,
    };
    let span = |l: &GridLine| match l {
        GridLine::Span(n) => (*n as i32).clamp(1, MAX_LINES),
        _ => 1,
    };
    let clamp = |v: i32| v.clamp(-MAX_LINES, MAX_LINES);
    match (line(start, false).map(clamp), line(end, true).map(clamp)) {
        (Some(a), Some(b)) if a == b => Place::At(a, a + 1),
        (Some(a), Some(b)) => Place::At(a.min(b), a.max(b)),
        (Some(a), None) => Place::At(a, a + span(end)),
        (None, Some(b)) => Place::At(b - span(start), b),
        (None, None) => Place::Span(span(start).max(span(end))),
    }
}

/// Which cells are taken, addressed by (major, minor) position.
#[derive(Default)]
struct Occupied(std::collections::HashSet<(i32, i32)>);

impl Occupied {
    fn free(&self, a: (i32, i32), b: (i32, i32)) -> bool {
        (a.0..a.1).all(|i| (b.0..b.1).all(|j| !self.0.contains(&(i, j))))
    }
    fn fill(&mut self, a: (i32, i32), b: (i32, i32)) {
        for i in a.0..a.1 {
            for j in b.0..b.1 {
                self.0.insert((i, j));
            }
        }
    }
}

impl Layouter<'_> {
    fn build_grid(&mut self, id: BoxId, items: Vec<BoxId>, cw: Option<f32>, ch: Option<f32>) -> Grid {
        let s = self.style(id);
        let mut cols = expand(&s.grid_columns, cw, resolve_gap(&s.column_gap, cw));
        let mut rows = expand(&s.grid_rows, ch, resolve_gap(&s.row_gap, ch));

        // Named areas.
        let mut areas: Vec<(Rc<str>, usize, usize, usize, usize)> = Vec::new();
        for (r, line) in s.grid_areas.iter().enumerate() {
            for (c, name) in line.iter().enumerate() {
                if &**name == "." {
                    continue;
                }
                match areas.iter_mut().find(|a| a.0 == *name) {
                    Some(a) => (a.1, a.2, a.3, a.4) = (a.1.min(r), a.2.max(r + 1), a.3.min(c), a.4.max(c + 1)),
                    None => areas.push((name.clone(), r, r + 1, c, c + 1)),
                }
            }
        }
        while cols.list.len() < s.grid_areas.iter().map(Vec::len).max().unwrap_or(0) {
            cols.list.push(s.grid_auto_columns.clone());
        }
        while rows.list.len() < s.grid_areas.len() {
            rows.list.push(s.grid_auto_rows.clone());
        }
        let row_areas: Vec<_> = areas.iter().map(|a| (a.0.clone(), a.1, a.2)).collect();
        let col_areas: Vec<_> = areas.iter().map(|a| (a.0.clone(), a.3, a.4)).collect();

        // Placement (§8.5). `major` is the axis auto-placement grows along.
        let by_column = s.grid_auto_flow_column;
        let mut taken = Occupied::default();
        let mut placed: Vec<Option<((i32, i32), (i32, i32))>> = Vec::new();
        let mut wanted = Vec::new();
        for &i in &items {
            let p = &self.style(i).grid_placement;
            let r = placement(&p[0], &p[2], &rows, &row_areas);
            let c = placement(&p[1], &p[3], &cols, &col_areas);
            let (major, minor) = if by_column { (c, r) } else { (r, c) };
            wanted.push((major, minor));
            placed.push(match (major, minor) {
                (Place::At(a, b), Place::At(c, d)) => {
                    taken.fill((a, b), (c, d));
                    Some(((a, b), (c, d)))
                }
                _ => None,
            });
        }
        let explicit_minor = if by_column { rows.list.len() } else { cols.list.len() } as i32;
        let (mut lo, mut hi) = (0, explicit_minor.max(1));
        for w in &wanted {
            match w.1 {
                Place::At(a, b) => (lo, hi) = (lo.min(a), hi.max(b)),
                Place::Span(n) => hi = hi.max(lo + n),
            }
        }
        // Items locked to a major position come first.
        for (p, w) in placed.iter_mut().zip(&wanted) {
            if let (None, Place::At(a, b), Place::Span(n)) = (&*p, w.0, w.1) {
                let mut c = lo;
                while !taken.free((a, b), (c, c + n)) {
                    c += 1;
                }
                taken.fill((a, b), (c, c + n));
                hi = hi.max(c + n);
                *p = Some(((a, b), (c, c + n)));
            }
        }
        let first_major = placed.iter().flatten().map(|p| p.0 .0).fold(0, i32::min);
        let (mut r, mut c) = (first_major, lo);
        for (p, w) in placed.iter_mut().zip(&wanted) {
            let Place::Span(n) = w.0 else { continue };
            if p.is_some() {
                continue;
            }
            let at = match w.1 {
                Place::At(a, b) => {
                    if a < c {
                        r += 1;
                    }
                    c = a;
                    while !taken.free((r, r + n), (a, b)) {
                        r += 1;
                    }
                    ((r, r + n), (a, b))
                }
                Place::Span(m) => {
                    while c + m > hi || !taken.free((r, r + n), (c, c + m)) {
                        c += 1;
                        if c + m > hi {
                            c = lo;
                            r += 1;
                        }
                    }
                    ((r, r + n), (c, c + m))
                }
            };
            taken.fill(at.0, at.1);
            *p = Some(at);
        }

        // Shift so that every line index is non-negative.
        let all: Vec<_> = placed.into_iter().flatten().collect();
        let min_major = all.iter().map(|p| p.0 .0).fold(0, i32::min);
        let min_minor = all.iter().map(|p| p.1 .0).fold(0, i32::min);
        let shift = |(a, b): (i32, i32), by: i32| ((a - by) as usize, (b - by) as usize);
        let mut out = Vec::new();
        for (&id, p) in items.iter().zip(&all) {
            let (major, minor) = (shift(p.0, min_major), shift(p.1, min_minor));
            let (rows, cols) = if by_column { (minor, major) } else { (major, minor) };
            out.push(GridItem { id, rows, cols });
        }
        let (lead_r, lead_c) = if by_column { (min_minor, min_major) } else { (min_major, min_minor) };
        let lead = (-lead_r as usize, -lead_c as usize);
        let last_row = out.iter().map(|i| i.rows.1).max().unwrap_or(0);
        let last_col = out.iter().map(|i| i.cols.1).max().unwrap_or(0);
        // Empty `auto-fit` tracks at the end of the grid collapse.
        for (t, lead, last) in [(&mut cols, lead.1, last_col), (&mut rows, lead.0, last_row)] {
            while !t.fit.is_empty() && t.fit.end == t.list.len() && t.list.len() + lead > last.max(1) {
                t.list.pop();
                t.fit.end -= 1;
            }
        }
        let finish = |t: Tracks, lead: usize, last: usize, auto: &Track| {
            let mut v = vec![auto.clone(); lead];
            v.extend(t.list);
            while v.len() < last {
                v.push(auto.clone());
            }
            v
        };
        Grid {
            items: out,
            cols: finish(cols, lead.1, last_col, &s.grid_auto_columns),
            rows: finish(rows, lead.0, last_row, &s.grid_auto_rows),
            lead,
        }
    }

    fn column_spans(&mut self, g: &Grid, cw: f32) -> Vec<Span> {
        g.items
            .iter()
            .map(|i| {
                let e = self.edges(i.id, cw);
                let (lo, hi) = self.outer_intrinsic(i.id);
                let s = self.style(i.id);
                // Items that can scroll or hide content may be narrower.
                let lo = match s.min_width {
                    Size::Auto if s.clips() && s.width == Size::Auto => self.auto_min_width(i.id, cw, &e) + e.margin_h(),
                    _ => lo,
                };
                Span { start: i.cols.0, end: i.cols.1, min: lo, max: hi.max(lo) }
            })
            .collect()
    }

    pub(crate) fn grid_contents(
        &mut self,
        id: BoxId,
        cw: f32,
        ch: Option<f32>,
        c: &Constraint,
        e: &Edges,
    ) -> Contents {
        let s = self.style(id);
        let mut out = Contents::default();
        let ids = self.ordered_items(id, &mut out);
        let g = self.build_grid(id, ids, Some(cw), ch);
        let (col_gap, row_gap) = (resolve_gap(&s.column_gap, Some(cw)), resolve_gap(&s.row_gap, ch));

        let spans = self.column_spans(&g, cw);
        let stretch = |a| matches!(a, Align::Normal | Align::Stretch);
        let cols = size_tracks(&g.cols, &spans, Space::Definite(cw), col_gap, stretch(s.justify_content));
        let (col_pos, _) = positions(&cols, col_gap, cw, s.justify_content);

        let area = |pos: &[f32], size: &[f32], (a, b): (usize, usize)| (pos[a], pos[b - 1] + size[b - 1] - pos[a]);
        // Rows are sized from the height of items at their final width.
        let mut spans = Vec::new();
        for i in &g.items {
            let (_, w) = area(&col_pos, &cols, i.cols);
            let c = self.grid_item_constraint(id, i.id, w, None);
            let h = self.measure(i.id, c).h + self.edges(i.id, w).margin_v();
            spans.push(Span { start: i.rows.0, end: i.rows.1, min: h, max: h });
        }
        let space = ch.map_or(Space::MaxContent, Space::Definite);
        let mut rows = size_tracks(&g.rows, &spans, space, row_gap, stretch(s.align_content));
        let total = |rows: &[f32]| rows.iter().sum::<f32>() + row_gap * rows.len().saturating_sub(1) as f32;
        let height = ch.unwrap_or_else(|| self.clamped_content_height(id, total(&rows), c, e));
        if ch.is_none() && height > total(&rows) + 0.01 {
            // `min-height` leaves room that tracks can use.
            rows = size_tracks(&g.rows, &spans, Space::Definite(height), row_gap, stretch(s.align_content));
        }
        let (row_pos, _) = positions(&rows, row_gap, height, s.align_content);

        let mut baseline = None;
        for i in &g.items {
            let (x, w) = area(&col_pos, &cols, i.cols);
            let (y, h) = area(&row_pos, &rows, i.rows);
            let c = self.grid_item_constraint(id, i.id, w, Some(h));
            let mut f = self.layout(i.id, c);
            let e = self.edges(i.id, w);
            let st = self.style(i.id);
            let place = |sides: [usize; 2], free: f32, own: Align, container: Align| {
                let auto = sides.map(|k| st.margin[k] == Size::Auto);
                let align = if own == Align::Auto { container } else { own };
                e.margin[sides[0]]
                    + match (auto, align) {
                        ([true, true], _) => free.max(0.0) / 2.0,
                        ([true, false], _) => free.max(0.0),
                        ([false, true], _) => 0.0,
                        (_, Align::Center) => free / 2.0,
                        (_, Align::End) => free,
                        _ => 0.0,
                    }
            };
            f.x = x + place([LEFT, RIGHT], w - f.w - e.margin_h(), st.justify_self, s.justify_items);
            f.y = y + place([TOP, BOTTOM], h - f.h - e.margin_v(), st.align_self, s.align_items);
            if i.rows.0 == g.lead.0 && baseline.is_none() {
                baseline = Some(f.y + f.first_baseline.unwrap_or(f.h));
            }
            out.push(f, w, Some(h));
        }
        out.first_baseline = baseline;
        out.last_baseline = baseline;
        out.height = height;
        self.place_static(id, &mut out, cw, (s.justify_items, s.align_items), true);
        out
    }

    /// Constraint for an item in a grid area; the height is unknown while
    /// rows are being sized.
    fn grid_item_constraint(&mut self, grid: BoxId, id: BoxId, w: f32, h: Option<f32>) -> Constraint {
        let (g, s) = (self.style(grid), self.style(id));
        let e = self.edges(id, w);
        let replaced = matches!(self.tree.get(id).kind, BoxKind::Replaced(_));
        let stretches = |own: Align, container: Align, size: &Size, sides: [usize; 2]| {
            let align = if own == Align::Auto { container } else { own };
            let natural = replaced || s.aspect_ratio.is_some();
            *size == Size::Auto
                && sides.iter().all(|&k| s.margin[k] != Size::Auto)
                && (align == Align::Stretch || (matches!(align, Align::Normal | Align::Auto) && !natural))
        };
        let mut c = Constraint::new(w, h, Width::Shrink(w));
        if stretches(s.justify_self, g.justify_items, &s.width, [LEFT, RIGHT]) {
            let avail = w - e.margin_h();
            c.width = Width::Exact(self.clamp_width(id, avail, w, avail, &e));
        }
        if let Some(h) = h {
            if stretches(s.align_self, g.align_items, &s.height, [TOP, BOTTOM]) {
                c.height = Some(self.clamp_height(id, h - e.margin_v(), Some(h), &e));
            }
        }
        c
    }

    /// The size of a grid without its items.
    pub(crate) fn empty_grid(&mut self, id: BoxId) -> (f32, f32) {
        let g = self.build_grid(id, Vec::new(), None, None);
        let s = self.style(id);
        let size = |tracks: &[Track], gap: f32| {
            let t = size_tracks(tracks, &[], Space::MaxContent, gap, false);
            t.iter().sum::<f32>() + gap * t.len().saturating_sub(1) as f32
        };
        (size(&g.cols, resolve_gap(&s.column_gap, None)), size(&g.rows, resolve_gap(&s.row_gap, None)))
    }

    pub(crate) fn grid_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let items = self.ordered_items(id, &mut Contents::default());
        let g = self.build_grid(id, items, None, None);
        let spans = self.column_spans(&g, 0.0);
        let gap = resolve_gap(&self.style(id).column_gap, None);
        let size = |space| {
            let t = size_tracks(&g.cols, &spans, space, gap, false);
            t.iter().sum::<f32>() + gap * t.len().saturating_sub(1) as f32
        };
        (size(Space::MinContent), size(Space::MaxContent))
    }
}

/// Start of each track after content distribution, and the total extent.
fn positions(sizes: &[f32], gap: f32, space: f32, align: Align) -> (Vec<f32>, f32) {
    let total = sizes.iter().sum::<f32>() + gap * sizes.len().saturating_sub(1) as f32;
    let (mut pos, extra) = distribute(align, space - total, sizes.len());
    let mut out = Vec::with_capacity(sizes.len());
    for s in sizes {
        out.push(pos);
        pos += s + gap + extra;
    }
    (out, total)
}

/// The track sizing algorithm (§12).
fn size_tracks(tracks: &[Track], items: &[Span], space: Space, gap: f32, stretch: bool) -> Vec<f32> {
    let basis = match space {
        Space::Definite(s) => Some(s),
        _ => None,
    };
    let sizing: Vec<Sizing> = tracks.iter().map(track_sizing).collect();
    let n = tracks.len();
    let mut base = vec![0.0f32; n];
    let mut limit = vec![f32::INFINITY; n];
    let mut flex = vec![0.0f32; n];
    for (i, s) in sizing.iter().enumerate() {
        base[i] = definite(&s.min, basis).unwrap_or(0.0).max(0.0);
        match &s.max {
            Track::Fr(f) => flex[i] = *f,
            Track::Size(m) => {
                if let Some(m) = definite(m, basis) {
                    limit[i] = m.max(base[i]);
                }
            }
            Track::MinMax(..) => {}
        }
    }
    // Which tracks grow to fit content: their base, and their growth limit.
    let intrinsic = |s: &Size| definite(s, basis).is_none();
    let base_grows: Vec<bool> = sizing.iter().map(|s| intrinsic(&s.min)).collect();
    let limit_kind: Vec<Option<Size>> = sizing
        .iter()
        .map(|s| match &s.max {
            Track::Size(m) if intrinsic(m) => Some(m.clone()),
            _ => None,
        })
        .collect();

    // Intrinsic contributions, from the smallest span up (§12.5).
    let mut order: Vec<&Span> = items.iter().collect();
    order.sort_by_key(|i| i.end - i.start);
    for it in order {
        let range = it.start..it.end;
        let gaps = gap * (it.end - it.start - 1) as f32;
        let flexible: f32 = flex[range.clone()].iter().sum();
        if flexible > 0.0 && it.end - it.start > 1 {
            // Flexible tracks take what the item needs in proportion.
            let need = it.min - gaps - base[range.clone()].iter().sum::<f32>();
            let grow: Vec<usize> = range.filter(|&i| flex[i] > 0.0 && base_grows[i]).collect();
            for &i in &grow {
                base[i] += need.max(0.0) * flex[i] / flexible;
            }
            continue;
        }
        let grow: Vec<usize> = range.clone().filter(|&i| base_grows[i]).collect();
        if !grow.is_empty() {
            let wanted = if grow.iter().any(|&i| matches!(sizing[i].min, Size::MaxContent)) { it.max } else { it.min };
            // `minmax(auto, 200px)` stops growing at its maximum.
            let need = wanted - gaps - base[range.clone()].iter().sum::<f32>();
            share(&mut base, &grow, need, |i| if limit_kind[i].is_none() && flex[i] == 0.0 { limit[i] } else { f32::INFINITY });
        }
        let grow: Vec<usize> = range.clone().filter(|&i| limit_kind[i].is_some()).collect();
        if !grow.is_empty() {
            let wanted = if grow.iter().all(|&i| limit_kind[i] == Some(Size::MinContent)) { it.min } else { it.max };
            for &i in &grow {
                if limit[i].is_infinite() {
                    limit[i] = base[i];
                }
            }
            let sum: f32 = range.map(|i| if limit[i].is_finite() { limit[i] } else { base[i] }).sum();
            share(&mut limit, &grow, wanted - gaps - sum, |_| f32::INFINITY);
        }
    }
    for i in 0..n {
        if limit[i].is_infinite() || flex[i] > 0.0 {
            limit[i] = base[i];
        }
        limit[i] = limit[i].max(base[i]);
    }

    let gaps = gap * n.saturating_sub(1) as f32;
    match space {
        Space::MinContent => {}
        Space::MaxContent => {
            base.copy_from_slice(&limit);
            // Flexible tracks grow until every item reaches its maximum.
            let mut fr = 0.0f32;
            for i in 0..n {
                if flex[i] > 0.0 {
                    fr = fr.max(base[i] / flex[i].max(1.0));
                }
            }
            for it in items {
                let range = it.start..it.end;
                let f: f32 = flex[range.clone()].iter().sum();
                if f > 0.0 {
                    let fixed: f32 = range.clone().filter(|&i| flex[i] == 0.0).map(|i| base[i]).sum();
                    fr = fr.max((it.max - fixed - gap * (range.len() - 1) as f32) / f.max(1.0));
                }
            }
            for i in 0..n {
                base[i] = base[i].max(fr * flex[i]);
            }
        }
        Space::Definite(space) => {
            // Maximise (§12.6).
            let mut free = space - gaps - base.iter().sum::<f32>();
            let mut open: Vec<usize> = (0..n).filter(|&i| limit[i] > base[i]).collect();
            while free > 0.001 && !open.is_empty() {
                let each = free / open.len() as f32;
                for &i in &open {
                    let add = each.min(limit[i] - base[i]);
                    base[i] += add;
                    free -= add;
                }
                open.retain(|&i| limit[i] > base[i] + 0.001);
            }
            // Expand flexible tracks (§12.7).
            let mut inflexible: Vec<bool> = flex.iter().map(|&f| f == 0.0).collect();
            while inflexible.iter().any(|f| !f) {
                let used: f32 = (0..n).filter(|&i| inflexible[i]).map(|i| base[i]).sum();
                let total: f32 = (0..n).filter(|&i| !inflexible[i]).map(|i| flex[i]).sum();
                let fr = (space - gaps - used).max(0.0) / total.max(1.0);
                let too_big: Vec<usize> =
                    (0..n).filter(|&i| !inflexible[i] && fr * flex[i] < base[i] - 0.001).collect();
                if too_big.is_empty() {
                    for i in 0..n {
                        if !inflexible[i] {
                            base[i] = fr * flex[i];
                        }
                    }
                    break;
                }
                for i in too_big {
                    inflexible[i] = true;
                }
            }
            // Stretch `auto` tracks (§12.8).
            let free = space - gaps - base.iter().sum::<f32>();
            let autos: Vec<usize> = (0..n).filter(|&i| limit_kind[i] == Some(Size::Auto)).collect();
            if stretch && free > 0.0 {
                for &i in &autos {
                    base[i] += free / autos.len() as f32;
                }
            }
        }
    }
    base
}

/// Distributes extra space equally, up to a cap per track.
fn share(sizes: &mut [f32], to: &[usize], mut extra: f32, cap: impl Fn(usize) -> f32) {
    let mut open: Vec<usize> = to.to_vec();
    while extra > 0.001 && !open.is_empty() {
        let each = extra / open.len() as f32;
        for &i in &open {
            let add = each.min(cap(i) - sizes[i]).max(0.0);
            sizes[i] += add;
            extra -= add;
        }
        open.retain(|&i| cap(i) > sizes[i] + 0.001);
    }
}
