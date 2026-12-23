//! Flexible boxes (CSS Flexbox 1 §9).

use crate::boxes::*;
use crate::*;

struct Item {
    id: BoxId,
    e: Edges,
    /// `auto` margins, in physical order.
    auto: [bool; 4],
    align: Align,
    grow: f32,
    shrink: f32,
    /// Sizes are border-box sizes along the main and cross axes.
    base: f32,
    hypothetical: f32,
    min: f32,
    max: f32,
    main: f32,
    cross: f32,
    ascent: f32,
    main_pos: f32,
    cross_pos: f32,
    frozen: bool,
}

/// The sides of the main and cross axes.
#[derive(Clone, Copy)]
struct Axes {
    row: bool,
    main: [usize; 2],
    cross: [usize; 2],
}

impl Item {
    fn margin(&self, sides: [usize; 2]) -> f32 {
        self.e.margin[sides[0]] + self.e.margin[sides[1]]
    }
    fn border_padding(&self, sides: [usize; 2]) -> f32 {
        self.e.bp(sides[0]) + self.e.bp(sides[1])
    }
}

/// Offsets for distributing `free` space among `n` items: before the first
/// item and between neighbours.
pub(crate) fn distribute(align: Align, free: f32, n: usize) -> (f32, f32) {
    let n = n as f32;
    match align {
        Align::Center => (free / 2.0, 0.0),
        Align::End => (free, 0.0),
        Align::SpaceBetween if free > 0.0 && n > 1.0 => (0.0, free / (n - 1.0)),
        Align::SpaceAround if free > 0.0 => (free / n / 2.0, free / n),
        Align::SpaceEvenly if free > 0.0 => (free / (n + 1.0), free / (n + 1.0)),
        _ => (0.0, 0.0),
    }
}

impl Layouter<'_> {
    /// In-flow children in `order` order; absolute children become pending.
    pub(crate) fn ordered_items(&self, id: BoxId, out: &mut Contents) -> Vec<BoxId> {
        let mut items = Vec::new();
        for &c in &self.tree.get(id).children {
            if self.style(c).is_out_of_flow() {
                out.pending.push(Pending { id: c, x: 0.0, y: 0.0 });
            } else {
                items.push(c);
            }
        }
        items.sort_by_key(|&c| self.style(c).order);
        items
    }

    /// The automatic minimum width of a flex or grid item.
    pub(crate) fn auto_min_width(&mut self, id: BoxId, cw: f32, e: &Edges) -> f32 {
        let s = self.style(id);
        if s.clips() && !matches!(self.tree.get(id).kind, BoxKind::Replaced(_)) {
            return e.bp_h();
        }
        let content = self.content_intrinsic(id).0 - self.edges(id, 0.0).bp_h() + e.bp_h();
        let mut limit = |z: &Size| self.resolve_width(id, z, cw, cw, e).unwrap_or(f32::INFINITY);
        let specified = if s.width.is_content() { f32::INFINITY } else { limit(&s.width) };
        content.min(specified).min(limit(&s.max_width))
    }

    fn flex_item(&mut self, id: BoxId, ax: Axes, cw: f32, ch: Option<f32>, container: &ComputedStyle) -> Item {
        let s = self.style(id);
        let e = self.edges(id, cw);
        let align = match s.align_self {
            Align::Auto => container.align_items,
            a => a,
        };
        let auto = [0, 1, 2, 3].map(|i| s.margin[i] == Size::Auto);
        let mut item = Item {
            id,
            e,
            auto,
            align,
            grow: s.flex_grow,
            shrink: s.flex_shrink,
            base: 0.0,
            hypothetical: 0.0,
            min: 0.0,
            max: f32::INFINITY,
            main: 0.0,
            cross: 0.0,
            ascent: 0.0,
            main_pos: 0.0,
            cross_pos: 0.0,
            frozen: false,
        };
        if ax.row {
            let bp = e.bp_h();
            let avail = cw - e.margin_h();
            let basis = if s.flex_basis == Size::Auto { &s.width } else { &s.flex_basis };
            let mut auto = |this: &mut Self| {
                let mut own = |this: &mut Self| this.own_intrinsic(id, &e).1;
                if s.flex_basis == Size::Auto {
                    return own(this);
                }
                this.width_of(id, &s.width, cw, avail, &e, &mut own).unwrap_or_else(|| own(this))
            };
            item.base = match self.width_of(id, basis, cw, avail, &e, &mut auto) {
                Some(w) => w,
                None => {
                    let c = Constraint::new(cw, ch, Width::Shrink(f32::MAX));
                    match s.aspect_ratio.and_then(|_| self.definite_height(id, &c, &e, bp)) {
                        Some(h) if height_of(s, &s.height, ch, &e, None).is_some() => {
                            (h - e.bp_v()) * s.aspect_ratio.unwrap_or(1.0) + bp
                        }
                        _ => self.intrinsic(id).1,
                    }
                }
            };
            item.min = match self.width_of(id, &s.min_width, cw, avail, &e, &mut |this| this.auto_min_width(id, cw, &e)) {
                Some(w) => w,
                None => self.auto_min_width(id, cw, &e),
            };
            if let Some(w) = self.resolve_width(id, &s.max_width, cw, avail, &e) {
                item.max = w;
            }
        } else {
            let bp = e.bp_v();
            let w = self.cross_width(&item, cw, ch);
            let c = Constraint::new(cw, ch, Width::Exact(w));
            let basis = if s.flex_basis == Size::Auto { &s.height } else { &s.flex_basis };
            let specified = height_of(s, basis, ch, &e, None);
            item.base = match specified {
                Some(h) => h,
                None if matches!(s.flex_basis, Size::Calc(_)) => {
                    let of_height = matches!(&s.flex_basis, Size::Calc(c) if c.is_auto());
                    let content = self.measure(id, Constraint { auto_height: !of_height, ..c }).h;
                    height_of(s, basis, ch, &e, Some(content)).unwrap_or(content)
                }
                None => self.measure(id, Constraint { auto_height: s.flex_basis != Size::Auto, ..c }).h,
            };
            item.min = match height_of(s, &s.min_height, ch, &e, None) {
                Some(h) => h,
                None if matches!(&s.min_height, Size::Calc(c) if c.is_auto()) && s.clips() => {
                    height_of(s, &s.min_height, ch, &e, Some(bp)).unwrap_or(bp)
                }
                None if s.min_height.is_content() => {
                    let content = self.measure(id, Constraint { auto_height: true, ..c }).h;
                    height_of(s, &s.min_height, ch, &e, Some(content)).unwrap_or(bp)
                }
                None if s.min_height != Size::Auto || s.clips() => bp,
                None if specified.is_none() && s.flex_basis == Size::Auto => item.base,
                None => {
                    let content = self.measure(id, Constraint { auto_height: true, ..c }).h;
                    match height_of(s, &s.height, ch, &e, None) {
                        Some(h) => content.min(h),
                        None => content,
                    }
                }
            };
            let content = s.max_height.is_content().then(|| self.measure(id, Constraint { auto_height: true, ..c }).h);
            if let Some(h) = height_of(s, &s.max_height, ch, &e, content) {
                item.max = h;
            }
        }
        item.hypothetical = item.base.min(item.max).max(item.min);
        item.main = item.hypothetical;
        item
    }

    fn stretches(&self, item: &Item, ax: Axes) -> bool {
        let s = self.style(item.id);
        let size = if ax.row { &s.height } else { &s.width };
        matches!(item.align, Align::Normal | Align::Stretch | Align::Auto)
            && *size == Size::Auto
            && !item.auto[ax.cross[0]]
            && !item.auto[ax.cross[1]]
            && !(s.aspect_ratio.is_some() && item.align != Align::Stretch)
    }

    /// Width of an item in a column container.
    fn cross_width(&mut self, item: &Item, cw: f32, ch: Option<f32>) -> f32 {
        let ax = Axes { row: false, main: [TOP, BOTTOM], cross: [LEFT, RIGHT] };
        let avail = cw - item.e.margin_h();
        if self.stretches(item, ax) {
            return self.clamp_width(item.id, avail, cw, avail, &item.e);
        }
        if matches!(self.tree.get(item.id).kind, BoxKind::Replaced(_)) {
            return self.layout(item.id, Constraint::new(cw, ch, Width::Shrink(cw))).w;
        }
        self.used_width(item.id, &Constraint::new(cw, ch, Width::Shrink(cw)), &item.e)
    }

    pub(crate) fn flex_contents(
        &mut self,
        id: BoxId,
        cw: f32,
        ch: Option<f32>,
        c: &Constraint,
        e: &Edges,
    ) -> Contents {
        let s = self.style(id);
        let mut out = Contents::default();
        let (row, main_reverse) = match s.flex_direction {
            FlexDirection::Row => (true, false),
            FlexDirection::RowReverse => (true, true),
            FlexDirection::Column => (false, false),
            FlexDirection::ColumnReverse => (false, true),
        };
        let ax = if row {
            Axes { row, main: [LEFT, RIGHT], cross: [TOP, BOTTOM] }
        } else {
            Axes { row, main: [TOP, BOTTOM], cross: [LEFT, RIGHT] }
        };
        let (main_gap, cross_gap) = if row {
            (resolve_gap(&s.column_gap, Some(cw)), resolve_gap(&s.row_gap, ch))
        } else {
            (resolve_gap(&s.row_gap, ch), resolve_gap(&s.column_gap, Some(cw)))
        };
        let ids = self.ordered_items(id, &mut out);
        let mut items: Vec<Item> = ids.into_iter().map(|i| self.flex_item(i, ax, cw, ch, s)).collect();

        // Lines (§9.3).
        let wrap = s.flex_wrap != FlexWrap::Nowrap;
        let limit = if row { Some(cw) } else { ch };
        let mut lines: Vec<std::ops::Range<usize>> = Vec::new();
        let (mut start, mut sum) = (0, 0.0);
        for (i, it) in items.iter().enumerate() {
            let outer = it.hypothetical + it.margin(ax.main);
            let gap = if i > start { main_gap } else { 0.0 };
            if wrap && i > start && limit.is_some_and(|l| sum + gap + outer > l + 0.01) {
                lines.push(start..i);
                (start, sum) = (i, outer);
            } else {
                sum += gap + outer;
            }
        }
        if start < items.len() {
            lines.push(start..items.len());
        }

        let natural = |items: &[Item]| {
            items.iter().map(|i| i.hypothetical + i.margin(ax.main)).sum::<f32>()
                + main_gap * items.len().saturating_sub(1) as f32
        };
        let main_size = limit.unwrap_or_else(|| {
            let content = lines.iter().map(|l| natural(&items[l.clone()])).fold(0.0, f32::max);
            self.clamped_content_height(id, content, c, e)
        });
        for l in &lines {
            let gaps = main_gap * (l.len() - 1) as f32;
            resolve_flexible(&mut items[l.clone()], main_size - gaps, ax);
        }

        // Cross sizes (§9.4).
        let cross_limit = if row { ch } else { Some(cw) };
        let mut line_cross = Vec::new();
        for l in &lines {
            let mut size = 0.0f32;
            let (mut above, mut below) = (0.0f32, 0.0f32);
            let single = !wrap && cross_limit.is_some();
            for it in &mut items[l.clone()] {
                if row {
                    if !(single && self.stretches(it, ax)) || it.align == Align::Baseline {
                        let m = self.measure(it.id, Constraint::new(cw, ch, Width::Exact(it.main)));
                        it.cross = m.h;
                        it.ascent = m.first_baseline.unwrap_or(m.h) + it.e.margin[TOP];
                    }
                } else {
                    it.cross = self.cross_width(it, cw, ch);
                }
                let outer = it.cross + it.margin(ax.cross);
                if row && it.align == Align::Baseline && !it.auto[TOP] && !it.auto[BOTTOM] {
                    above = above.max(it.ascent);
                    below = below.max(outer - it.ascent);
                } else {
                    size = size.max(outer);
                }
            }
            size = size.max(above + below);
            if !wrap {
                size = match cross_limit {
                    Some(l) => l,
                    None => self.clamped_content_height(id, size, c, e),
                };
            }
            line_cross.push((size, above));
        }

        // Line positions (§9.6).
        let gaps = cross_gap * lines.len().saturating_sub(1) as f32;
        let total: f32 = line_cross.iter().map(|l| l.0).sum::<f32>() + gaps;
        let cross_size = cross_limit.unwrap_or_else(|| self.clamped_content_height(id, total, c, e));
        let free = cross_size - total;
        let (mut cross_pos, mut between) = (0.0, cross_gap);
        if wrap && !lines.is_empty() {
            if matches!(s.align_content, Align::Normal | Align::Stretch) {
                let extra = free.max(0.0) / lines.len() as f32;
                line_cross.iter_mut().for_each(|l| l.0 += extra);
            } else {
                let (first, gap) = distribute(s.align_content, free, lines.len());
                cross_pos = first;
                between += gap;
            }
        }

        // Alignment (§9.5, §9.6) and final layout.
        for (l, &(line_size, above)) in lines.iter().zip(&line_cross) {
            let line = &mut items[l.clone()];
            let used: f32 = line.iter().map(|i| i.main + i.margin(ax.main)).sum::<f32>()
                + main_gap * (line.len() - 1) as f32;
            let free = main_size - used;
            let autos: usize = line.iter().map(|i| ax.main.iter().filter(|&&s| i.auto[s]).count()).sum();
            let (mut pos, mut gap) = (0.0, main_gap);
            let share = if autos > 0 { free.max(0.0) / autos as f32 } else { 0.0 };
            if autos == 0 {
                let (first, extra) = distribute(s.justify_content, free, line.len());
                pos = first;
                gap += extra;
            }
            for it in line {
                let (before, after) = (ax.main[0], ax.main[1]);
                pos += it.e.margin[before] + if it.auto[before] { share } else { 0.0 };
                it.main_pos = pos;
                pos += it.main + it.e.margin[after] + if it.auto[after] { share } else { 0.0 } + gap;

                let (top, bottom) = (ax.cross[0], ax.cross[1]);
                if self.stretches(it, ax) {
                    let h = line_size - it.margin(ax.cross);
                    it.cross = if row { self.clamp_height(it.id, h, ch, &it.e) } else { it.cross };
                }
                let free = line_size - it.cross - it.margin(ax.cross);
                let offset = match (it.auto[top], it.auto[bottom]) {
                    (true, true) => free.max(0.0) / 2.0,
                    (true, false) => free.max(0.0),
                    (false, true) => 0.0,
                    _ => match it.align {
                        Align::Center => free / 2.0,
                        Align::End => free,
                        Align::Baseline if row => above - it.ascent,
                        _ => 0.0,
                    },
                };
                it.cross_pos = cross_pos + it.e.margin[top] + offset;
            }
            cross_pos += line_size + between;
        }

        let mut baseline = None;
        let first_line = lines.first().cloned().unwrap_or(0..0);
        for (i, it) in items.iter().enumerate() {
            let c = if row {
                let height = self.stretches(it, ax).then_some(it.cross);
                Constraint { height, ..Constraint::new(cw, ch, Width::Exact(it.main)) }
            } else {
                Constraint { height: Some(it.main), ..Constraint::new(cw, ch, Width::Exact(it.cross)) }
            };
            let mut f = self.layout(it.id, c);
            let main = if main_reverse { main_size - it.main_pos - it.main } else { it.main_pos };
            let cross = if s.flex_wrap == FlexWrap::WrapReverse {
                cross_size - it.cross_pos - it.cross
            } else {
                it.cross_pos
            };
            (f.x, f.y) = if row { (main, cross) } else { (cross, main) };
            if first_line.contains(&i) && (baseline.is_none() || (row && it.align == Align::Baseline)) {
                baseline = Some(f.y + f.first_baseline.unwrap_or(f.h));
            }
            out.push(f, cw, ch);
        }
        out.first_baseline = baseline;
        out.last_baseline = baseline;
        out.height = if row { cross_size } else { main_size };
        self.place_static(id, &mut out, cw, (s.justify_content, s.align_items), row);
        out
    }

    /// Static positions of absolute children, which align as if each were the
    /// only item in the container.
    pub(crate) fn place_static(
        &mut self,
        id: BoxId,
        out: &mut Contents,
        cw: f32,
        (main, cross): (Align, Align),
        row: bool,
    ) {
        let own: Vec<BoxId> = self.tree.get(id).children.clone();
        let height = out.height;
        for p in out.pending.iter_mut().filter(|p| own.contains(&p.id)) {
            let s = self.style(p.id);
            let cross = if s.align_self == Align::Auto { cross } else { s.align_self };
            let (h, v) = if row { (main, cross) } else { (cross, main) };
            let insets = |a: usize, b: usize| s.inset[a] != Size::Auto || s.inset[b] != Size::Auto;
            let shift = |a: Align, free: f32| match a {
                Align::Center | Align::SpaceAround | Align::SpaceEvenly => free / 2.0,
                Align::End => free,
                _ => 0.0,
            };
            let centred = |a| shift(a, 1.0) != 0.0;
            if (!centred(h) || insets(LEFT, RIGHT)) && (!centred(v) || insets(TOP, BOTTOM)) {
                continue;
            }
            let f = self.layout(p.id, Constraint::new(cw, Some(height), Width::Shrink(cw)));
            let e = self.edges(p.id, cw);
            p.x = shift(h, cw - f.w - e.margin_h());
            p.y = shift(v, height - f.h - e.margin_v());
        }
    }

    pub(crate) fn flex_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let s = self.style(id);
        let row = matches!(s.flex_direction, FlexDirection::Row | FlexDirection::RowReverse);
        let gap = resolve_gap(&s.column_gap, None);
        let (mut min, mut max, mut n) = (0.0f32, 0.0f32, 0);
        for &c in &self.tree.get(id).children {
            if self.style(c).is_out_of_flow() {
                continue;
            }
            let (lo, hi) = self.outer_intrinsic(c);
            if !row {
                (min, max) = (min.max(lo), max.max(hi));
                continue;
            }
            max += hi;
            min = if s.flex_wrap == FlexWrap::Nowrap { min + lo } else { min.max(lo) };
            n += 1;
        }
        let gaps = gap * (n as f32 - 1.0).max(0.0);
        max += gaps;
        if s.flex_wrap == FlexWrap::Nowrap {
            min += gaps;
        }
        (min, max)
    }
}

/// Resolves flexible lengths (§9.7). `space` excludes gaps.
fn resolve_flexible(items: &mut [Item], space: f32, ax: Axes) {
    let margins: f32 = items.iter().map(|i| i.margin(ax.main)).sum();
    let space = space - margins;
    let hypothetical: f32 = items.iter().map(|i| i.hypothetical).sum();
    let growing = hypothetical < space;
    for i in items.iter_mut() {
        let factor = if growing { i.grow } else { i.shrink };
        i.main = i.hypothetical;
        i.frozen = factor == 0.0
            || (growing && i.base > i.hypothetical)
            || (!growing && i.base < i.hypothetical);
    }
    let free_space =
        |items: &[Item]| space - items.iter().map(|i| if i.frozen { i.main } else { i.base }).sum::<f32>();
    let initial = free_space(items);
    // Every round freezes at least one item.
    for _ in 0..items.len() {
        if items.iter().all(|i| i.frozen) {
            break;
        }
        let mut free = free_space(items);
        let factors: f32 =
            items.iter().filter(|i| !i.frozen).map(|i| if growing { i.grow } else { i.shrink }).sum();
        if factors < 1.0 && (initial * factors).abs() < free.abs() {
            free = initial * factors;
        }
        let inner = |i: &Item| (i.base - i.border_padding(ax.main)).max(0.0);
        let scaled: f32 = items.iter().filter(|i| !i.frozen).map(|i| i.shrink * inner(i)).sum();
        let mut violation = 0.0;
        let mut targets = Vec::with_capacity(items.len());
        for i in items.iter() {
            let target = if i.frozen {
                i.main
            } else if growing {
                i.base + free.max(0.0) * i.grow / factors
            } else if scaled > 0.0 {
                i.base + free.min(0.0) * i.shrink * inner(i) / scaled
            } else {
                i.base
            };
            let clamped = target.min(i.max).max(i.min).max(i.border_padding(ax.main));
            if !i.frozen {
                violation += clamped - target;
            }
            targets.push((target, clamped));
        }
        for (i, (target, clamped)) in items.iter_mut().zip(targets) {
            if i.frozen {
                continue;
            }
            i.main = nearest_unit(clamped);
            i.frozen = violation.abs() < 0.001
                || (violation > 0.0 && clamped > target)
                || (violation < 0.0 && clamped < target);
        }
    }
}
