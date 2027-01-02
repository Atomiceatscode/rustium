//! Flexible boxes (CSS Flexbox 1 §9).

use crate::align::{fills, own, Course};
use crate::boxes::*;
use crate::*;
use rustium_css::tokenizer::Token;

struct Item {
    id: BoxId,
    e: Edges,
    /// `auto` margins, in physical order.
    auto: [bool; 4],
    align: Alignment,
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
    /// Whether its baseline is one that goes to the end.
    far: bool,
    main_pos: f32,
    cross_pos: f32,
    frozen: bool,
    /// Its margins, once those that are `auto` have a size.
    used: [f32; 4],
    /// The size of its line.
    line: f32,
}

/// The sides of the main and cross axes.
#[derive(Clone, Copy)]
struct Axes {
    row: bool,
    over: Course,
    /// The sides at the start and end of each axis.
    main: [usize; 2],
    cross: [usize; 2],
}

impl Item {
    /// Whether it takes part in the alignment of baselines, and of which.
    fn baseline(&self, ax: Axes) -> Option<bool> {
        let last = match self.align.to {
            Align::Baseline => false,
            Align::LastBaseline => true,
            _ => return None,
        };
        ax.cross.iter().all(|&k| !self.auto[k]).then_some(last)
    }
    fn margin(&self, sides: [usize; 2]) -> f32 {
        self.e.margin[sides[0]] + self.e.margin[sides[1]]
    }
    fn border_padding(&self, sides: [usize; 2]) -> f32 {
        self.e.bp(sides[0]) + self.e.bp(sides[1])
    }
}

impl Layouter<'_> {
    /// In-flow children in `order` order; absolute children become pending.
    pub(crate) fn ordered_items(&self, id: BoxId, out: &mut Contents) -> Vec<BoxId> {
        let mut items = Vec::new();
        for &c in &self.tree.get(id).children {
            if self.style(c).is_out_of_flow() {
                out.pending.push(Pending { id: c, x: 0.0, y: 0.0, area: None, spot: None, within: None });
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
        if s.is_scroll_container() && !matches!(&self.tree.get(id).kind, BoxKind::Replaced(r) if !matches!(r, Replaced::Svg { .. })) {
            return e.bp_h();
        }
        let without = self.edges(id, 0.0);
        let b = self.tree.get(id);
        // Check boxes and radio buttons have nothing inside, only their size.
        let content = if b.control.is_none() && b.node.is_some_and(|n| self.doc.is_html(n, "input") && (b.children.is_empty() || crate::boxes::is_tick(self.doc, n))) {
            if matches!(&s.width, Size::Lp(l) if l.has_pct()) { e.bp_h() } else { f32::INFINITY }
        } else {
            self.widths_by_ratio(id, &without).0 - without.bp_h() + e.bp_h()
        };
        let limit = |this: &mut Self, z: &Size| this.resolve_width(id, z, cw, cw - e.margin_h(), e).unwrap_or(f32::INFINITY);
        let can_shrink = self.is_compressible(id) && b.control.is_some();
        let specified = match &s.width {
            z if z.is_content() => f32::INFINITY,
            // Percentages are nothing for what can shrink to nothing.
            z @ Size::Lp(l) if l.has_pct() && can_shrink => self.resolve_width(id, z, 0.0, 0.0, e).unwrap_or(f32::INFINITY),
            z => limit(self, z),
        };
        content.min(specified).min(limit(self, &s.max_width))
    }

    fn flex_item(&mut self, id: BoxId, ax: Axes, cw: f32, ch: Option<f32>, container: &ComputedStyle) -> Item {
        let forced = ch.filter(|_| ax.row && container.flex_wrap == FlexWrap::Nowrap && self.fills_line(id, container));
        let e = self.edges(id, cw);
        let forced = forced.map(|h| self.clamp_height(id, h - e.margin_v(), ch, &e));
        self.given(ch, forced, |this| this.make_item(id, ax, cw, ch, container))
    }

    /// Whether an item of a row is as high as its line.
    fn fills_line(&self, id: BoxId, container: &ComputedStyle) -> bool {
        let s = self.style(id);
        let to = own(s.align_self, container.align_items);
        fills(to)
            && s.height == Size::Auto
            && s.margin[TOP] != Size::Auto
            && s.margin[BOTTOM] != Size::Auto
    }

    fn make_item(&mut self, id: BoxId, ax: Axes, cw: f32, ch: Option<f32>, container: &ComputedStyle) -> Item {
        let s = self.style(id);
        let e = self.edges(id, cw);
        let align = own(s.align_self, container.align_items);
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
            far: false,
            main_pos: 0.0,
            cross_pos: 0.0,
            frozen: false,
            used: e.margin,
            line: 0.0,
        };
        if ax.row {
            let avail = cw - e.margin_h();
            let basis = if s.flex_basis == Size::Auto { &s.width } else { &s.flex_basis };
            let mut auto = |this: &mut Self| {
                let mut own = |this: &mut Self| this.content_widths(id, &e, avail).1;
                if s.flex_basis == Size::Auto {
                    return own(this);
                }
                this.width_of(id, &s.width, cw, avail, &e, &mut own).unwrap_or_else(|| own(this))
            };
            item.base = match self.width_of(id, basis, cw, avail, &e, &mut auto) {
                Some(w) => w,
                None => self.content_widths(id, &e, avail).1,
            };
            // The first draft lets everything shrink to nothing.
            let small = container.legacy_box && s.min_width == Size::Auto;
            item.min = match self.width_of(id, &s.min_width, cw, avail, &e, &mut |this| this.auto_min_width(id, cw, &e)) {
                _ if small => e.bp_h(),
                Some(w) => w,
                None => self.auto_min_width(id, cw, &e),
            };
            if let Some(w) = self.resolve_width(id, &s.max_width, cw, avail, &e) {
                item.max = w;
            }
            if self.tree.get(id).kind == BoxKind::Table {
                item.min = item.min.max(self.content_intrinsic(id).0);
            }
        } else {
            let bp = e.bp_v();
            let w = self.cross_width(&item, cw, ch, None, container.flex_wrap != FlexWrap::Nowrap);
            let c = Constraint::new(cw, ch, Width::Exact(w));
            let basis = if s.flex_basis == Size::Auto { &s.height } else { &s.flex_basis };
            let specified = height_of(s, basis, ch, &e, None);
            let replaced = matches!(self.tree.get(id).kind, BoxKind::Replaced(_));
            let ratio = s.aspect_ratio.filter(|_| !matches!(self.tree.get(id).kind, BoxKind::Replaced(_) | BoxKind::Table));
            // The height of a table leaves out its captions.
            let captions = match self.tree.get(id).kind {
                BoxKind::Table => self.captions_of(id, w),
                _ => 0.0,
            };
            let specified = specified.map(|h| h + captions);
            item.base = match specified {
                Some(h) => h,
                None if matches!(s.flex_basis, Size::Calc(_)) => {
                    let of_height = matches!(&s.flex_basis, Size::Calc(c) if c.is_auto());
                    let content = self.measure(id, Constraint { auto_height: !of_height, unlimited: true, ..c }).h;
                    height_of(s, basis, ch, &e, Some(content)).unwrap_or(content)
                }
                None if ratio.is_some() => ratio.map_or(0.0, |r| height_by_ratio(s, w, r, &e)),
                None => self.measure(id, Constraint { auto_height: s.flex_basis != Size::Auto, unlimited: !replaced, ..c }).h,
            };
            item.min = match height_of(s, &s.min_height, ch, &e, None) {
                Some(h) => h,
                None if container.legacy_box && s.min_height == Size::Auto => bp,
                None if matches!(&s.min_height, Size::Calc(c) if c.is_auto()) && s.is_scroll_container() => {
                    height_of(s, &s.min_height, ch, &e, Some(bp)).unwrap_or(bp)
                }
                None if s.min_height.is_content() => {
                    let content = self.measure(id, Constraint { auto_height: true, ..c }).h;
                    height_of(s, &s.min_height, ch, &e, Some(content)).unwrap_or(bp)
                }
                None if s.min_height != Size::Auto || s.is_scroll_container() => bp,
                None if specified.is_none() && s.flex_basis == Size::Auto && ratio.is_none() => item.base,
                None => {
                    let mut content = self.measure(id, Constraint { auto_height: true, ..c }).h;
                    // The limits of the width are limits of the height too.
                    if let Some(r) = ratio {
                        let mut limit = |z: &Size| self.resolve_width(id, z, cw, cw, &e).map(|w| height_by_ratio(s, w, r, &e));
                        content = content.min(limit(&s.max_width).unwrap_or(f32::INFINITY)).max(limit(&s.min_width).unwrap_or(0.0));
                    }
                    let pct = matches!(&s.height, Size::Lp(l) if l.has_pct());
                    match height_of(s, &s.height, if pct && !replaced && self.is_compressible(id) { Some(0.0) } else { ch }, &e, None) {
                        Some(h) => content.min(h),
                        None => content,
                    }
                }
            };
            let content = s.max_height.is_content().then(|| self.measure(id, Constraint { auto_height: true, ..c }).h);
            if let Some(h) = height_of(s, &s.max_height, ch, &e, content) {
                item.max = h;
            }
            if self.tree.get(id).kind == BoxKind::Table {
                item.min = item.min.max(self.measure(id, Constraint { auto_height: true, unlimited: true, ..c }).h);
            }
        }
        item.hypothetical = item.base.min(item.max).max(item.min);
        item.main = item.hypothetical;
        item
    }

    fn stretches(&self, item: &Item, ax: Axes) -> bool {
        let s = self.style(item.id);
        let size = if ax.row { &s.height } else { &s.width };
        *size == Size::Stretch
            || fills(item.align)
            && *size == Size::Auto
            && !item.auto[ax.cross[0]]
            && !item.auto[ax.cross[1]]
    }

    /// Width of an item in a column container.
    fn cross_width(&mut self, item: &Item, cw: f32, ch: Option<f32>, main: Option<f32>, wraps: bool) -> f32 {
        let ax = Axes { row: false, over: Course::default(), main: [TOP, BOTTOM], cross: [LEFT, RIGHT] };
        let room = cw - item.e.margin_h();
        // Balanced lines share the width.
        let s = self.tree.get(item.id).node.and_then(|n| self.doc.flat_parent(n)).and_then(|n| self.styles.get(n)).filter(|s| wraps && s.flex_wrap.balances());
        let avail = s.map_or(cw, |s| {
            let n = least_lines(s) as f32;
            (cw - resolve_gap(&s.column_gap, Some(cw)) * (n - 1.0)) / n
        });
        // With more than one line, that comes once those have a size.
        if !wraps && self.stretches(item, ax) {
            let w = self.clamp_width(item.id, room, cw, room, &item.e);
            return if self.tree.get(item.id).kind == BoxKind::Table { w.max(self.content_intrinsic(item.id).0) } else { w };
        }
        // Once the height is known, the width follows from an aspect ratio.
        let height = main.filter(|_| self.style(item.id).aspect_ratio.is_some());
        let c = Constraint { height, ..Constraint::new(cw, ch, Width::Shrink(avail)) };
        if matches!(self.tree.get(item.id).kind, BoxKind::Replaced(_)) {
            return self.layout(item.id, Constraint { height: main, ..c }).w;
        }
        self.used_width(item.id, &c, &item.e)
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
        let wrap_reverse = s.flex_wrap.is_reverse();
        let frame = self.tree.get(id).frame;
        let rtl = Some(s.text.rtl);
        let along = Course { reversed: main_reverse, across: rtl.filter(|_| row) };
        let over = Course { reversed: wrap_reverse, across: rtl.filter(|_| !row) };
        let sides = |mut s: [usize; 2], c: Course| {
            if c.is_flipped() {
                s.reverse();
            }
            s
        };
        let ax = if row {
            Axes { row, over, main: sides([LEFT, RIGHT], along), cross: sides([TOP, BOTTOM], over) }
        } else {
            Axes { row, over, main: sides([TOP, BOTTOM], along), cross: sides([LEFT, RIGHT], over) }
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
        // Lines are also as long as they are allowed to become.
        let longest = limit.or_else(|| match c.height {
            Some(h) => Some(h - e.bp_v()),
            None => height_of(s, &s.max_height, c.cbh, e, None).map(|h| self.clamp_height(id, h, c.cbh, e) - e.bp_v()),
        });
        let long: Vec<f32> = items.iter().map(|it| it.hypothetical + it.margin(ax.main)).collect();
        let lines = if wrap { lines_of(&long, main_gap, longest, s) } else if items.is_empty() { Vec::new() } else { vec![0..items.len()] };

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
            // The items that share the first and the last baseline.
            let mut shared = [[0.0f32; 2]; 2];
            let single = !wrap && cross_limit.is_some();
            for it in &mut items[l.clone()] {
                if row {
                    if !(single && self.stretches(it, ax)) || it.baseline(ax).is_some() {
                        let m = self.measure(it.id, Constraint::new(cw, ch, Width::Exact(it.main)));
                        it.cross = m.h;
                        let line = if it.baseline(ax) == Some(true) { m.last_baseline } else { m.first_baseline }.unwrap_or(m.h);
                        // Counted from where the axis starts.
                        it.ascent = if wrap_reverse { m.h - line + it.e.margin[BOTTOM] } else { line + it.e.margin[TOP] };
                    }
                } else {
                    it.cross = self.cross_width(it, cw, ch, Some(it.main), wrap);
                    // The items of a column share the edge where their lines
                    // begin, or the baselines of lines that go down.
                    it.ascent = it.e.margin[ax.cross[0]];
                    if frame.swap {
                        // Lines that go down are aligned by their middle.
                        it.ascent += it.cross / 2.0;
                    }
                    let turn = self.change(it.id).map(|c| c.1).filter(|t| t.swap);
                    if let (Some(last), Some(_)) = (it.baseline(ax), turn) {
                        let height = Some(it.main);
                        let m = self.measure(it.id, Constraint { height, ..Constraint::new(cw, ch, Width::Exact(it.cross)) });
                        if let Some(line) = m.side_baselines[last as usize] {
                            it.ascent = it.e.margin[ax.cross[0]] + if ax.cross[0] == LEFT { line } else { m.w - line };
                        }
                    }
                }
                if let Some(last) = it.baseline(ax) {
                    // Blocks can go the other way in there.
                    let start = ax.cross[wrap_reverse as usize];
                    let from = match self.change(it.id).map(|c| c.1).filter(|t| t.swap != row) {
                        Some(t) => t.side(TOP),
                        None if row => TOP,
                        None if frame.swap => frame.inverse().side(TOP),
                        None => start,
                    };
                    it.far = (from != start) != last;
                }
                let outer = it.cross + it.margin(ax.cross);
                if let Some(last) = it.baseline(ax).map(|_| it.far) {
                    let [above, below] = &mut shared[last as usize];
                    *above = above.max(it.ascent);
                    *below = below.max(outer - it.ascent);
                } else {
                    size = size.max(outer);
                }
            }
            size = size.max(shared[0][0] + shared[0][1]).max(shared[1][0] + shared[1][1]);
            if !wrap {
                size = match cross_limit {
                    Some(l) => l,
                    None => self.clamped_content_height(id, size, c, e),
                };
            }
            line_cross.push((size, shared));
        }

        // Line positions (§9.6).
        let gaps = cross_gap * lines.len().saturating_sub(1) as f32;
        let total: f32 = line_cross.iter().map(|l| l.0).sum::<f32>() + gaps;
        let cross_size = cross_limit.unwrap_or_else(|| self.clamped_content_height(id, total, c, e));
        let free = cross_size - total;
        let (mut cross_pos, mut between) = (0.0, cross_gap);
        if wrap && !lines.is_empty() {
            if fills(s.align_content) {
                let extra = free.max(0.0) / lines.len() as f32;
                line_cross.iter_mut().for_each(|l| l.0 += extra);
            } else {
                let (first, gap) = over.distribute(s.align_content, free, lines.len());
                cross_pos = first;
                between += gap;
            }
        }

        // Alignment (§9.5, §9.6) and final layout.
        for (l, &(line_size, shared)) in lines.iter().zip(&line_cross) {
            let line = &mut items[l.clone()];
            let used: f32 = line.iter().map(|i| i.main + i.margin(ax.main)).sum::<f32>()
                + main_gap * (line.len() - 1) as f32;
            let free = main_size - used;
            let autos: usize = line.iter().map(|i| ax.main.iter().filter(|&&s| i.auto[s]).count()).sum();
            let (mut pos, mut gap) = (0.0, main_gap);
            let share = if autos > 0 { free.max(0.0) / autos as f32 } else { 0.0 };
            if autos == 0 {
                let (first, extra) = along.distribute(s.justify_content, free, line.len());
                pos = first;
                gap += extra;
            }
            for it in line {
                let (before, after) = (ax.main[0], ax.main[1]);
                pos += it.e.margin[before] + if it.auto[before] { share } else { 0.0 };
                it.main_pos = pos;
                for k in ax.main.into_iter().filter(|&k| it.auto[k]) {
                    it.used[k] = share;
                }
                pos += it.main + it.e.margin[after] + if it.auto[after] { share } else { 0.0 } + gap;

                let (top, bottom) = (ax.cross[0], ax.cross[1]);
                it.line = line_size;
                let style = self.style(it.id);
                let limits = if row { [&style.min_height, &style.max_height] } else { [&style.min_width, &style.max_width] };
                let limited = limits.contains(&&Size::Stretch);
                let mut around = it.e;
                let mut high = ch;
                if row && (limited || style.height == Size::Stretch) {
                    around.shared += line_size - ch.unwrap_or(line_size);
                    high = ch.or(Some(line_size));
                }
                if limited && (wrap || row && ch.is_none()) && !self.stretches(it, ax) {
                    if row {
                        let own = height_of(style, &style.height, ch, &it.e, None).unwrap_or(it.cross);
                        it.cross = self.clamp_height(it.id, own, high, &around);
                    } else if style.width != Size::Auto {
                        let avail = line_size - it.margin(ax.cross);
                        let own = self.resolve_width(it.id, &style.width, cw, avail, &it.e).unwrap_or(it.cross);
                        it.cross = self.clamp_width(it.id, own, cw, avail, &it.e);
                    }
                }
                if self.stretches(it, ax) {
                    let h = line_size - it.margin(ax.cross);
                    it.cross = if row {
                        self.clamp_height(it.id, h, high, &around)
                    } else if wrap && self.tree.get(it.id).kind != BoxKind::Table {
                        self.clamp_width(it.id, h, cw, h, &it.e)
                    } else {
                        it.cross
                    };
                }
                let free = line_size - it.cross - it.margin(ax.cross);
                let part = free.max(0.0) / if it.auto[top] && it.auto[bottom] { 2.0 } else { 1.0 };
                for k in ax.cross.into_iter().filter(|&k| it.auto[k]) {
                    it.used[k] = part;
                }
                let offset = match (it.auto[top], it.auto[bottom]) {
                    (true, true) => free.max(0.0) / 2.0,
                    (true, false) => free.max(0.0),
                    (false, true) => 0.0,
                    _ => match it.baseline(ax).map(|_| it.far) {
                        Some(false) => shared[0][0] - it.ascent,
                        Some(true) => line_size - shared[1][1] - it.ascent,
                        None if it.align.to == Align::LastBaseline => ax.over.offset(Alignment::new(Align::End), false, free),
                        None => ax.over.offset(it.align, self.style(it.id).text.rtl, free),
                    },
                };
                it.cross_pos = cross_pos + it.e.margin[top] + offset;
            }
            cross_pos += line_size + between;
        }

        // Items that share a baseline count before the first or last one.
        let (mut baseline, mut last) = (None, None);
        let mut ends = [lines.first(), lines.last()].map(|l| l.cloned().unwrap_or(0..0));
        if wrap_reverse {
            ends.reverse();
        }
        // Items in reverse are counted from where the axis starts on the page.
        let back = matches!(s.flex_direction, FlexDirection::RowReverse | FlexDirection::ColumnReverse);
        for (i, it) in items.iter().enumerate() {
            let c = if row {
                let k = self.style(it.id);
                let limited = ch.is_none() && [&k.min_height, &k.max_height].contains(&&Size::Stretch);
                let height = (limited || self.stretches(it, ax)).then_some(it.cross);
                Constraint { height, ..Constraint::new(cw, ch, Width::Exact(it.main)) }
            } else {
                // The size is only definite if that of the container is, or if
                // the item has one of its own.
                let s = self.style(it.id);
                let height = |z: &Size| height_of(s, z, ch, &it.e, None).is_some();
                let own = s.aspect_ratio.is_some()
                    || height(if s.flex_basis == Size::Auto { &s.height } else { &s.flex_basis });
                Constraint { height: Some(it.main), loose: ch.is_none() && !own, ..Constraint::new(cw, ch, Width::Exact(it.cross)) }
            };
            let fills = |z: &Size| *z == Size::Stretch;
            let style = self.style(it.id);
            if let Some(h) = ch.filter(|_| row && wrap && (fills(&style.min_height) || fills(&style.max_height))) {
                self.reach = Some((it.id, it.line - h));
            }
            let mut f = self.layout(it.id, c);
            f.margin = it.used;
            let main = if along.is_flipped() { main_size - it.main_pos - it.main } else { it.main_pos };
            let cross = if over.is_flipped() {
                cross_size - it.cross_pos - it.cross
            } else {
                it.cross_pos
            };
            // Sums of fractions of pixels leave traces.
            let clean = |v: f32| (v * 1024.0).round() / 1024.0;
            (f.x, f.y) = if row { (clean(main), clean(cross)) } else { (clean(cross), clean(main)) };
            let shares = |b: bool| if row { it.baseline(ax).map_or(0, |own| 1 + (own == b) as u8) } else { 0 };
            if ends[0].contains(&i) || !row && i == 0 {
                let rank = shares(false);
                if baseline.is_none_or(|b: (u8, f32)| rank > b.0 || back && rank == b.0) {
                    baseline = Some((rank, f.y + f.first_baseline.unwrap_or(f.h)));
                }
            }
            if ends[1].contains(&i) || !row && i + 1 == items.len() {
                let rank = shares(true);
                if last.is_none_or(|b: (u8, f32)| rank > b.0 || !back && rank == b.0) {
                    last = Some((rank, f.y + f.last_baseline.unwrap_or(f.h)));
                }
            }
            out.push(f, cw, ch);
        }
        out.first_baseline = baseline.map(|b| b.1);
        out.last_baseline = last.map(|b| b.1);
        out.height = if row { cross_size } else { main_size };
        let main = Alignment { to: match s.justify_content.to {
            Align::SpaceBetween | Align::Normal | Align::Stretch => Align::FlexStart,
            Align::SpaceAround | Align::SpaceEvenly => Align::Center,
            a => a,
        }, ..s.justify_content };
        let axes = if row { [along, over] } else { [over, along] };
        self.place_static(id, &mut out, (cw, e), axes, &|p| {
            let cross = own(p.align_self, s.align_items);
            if row { [main, cross] } else { [cross, main] }
        });
        out
    }

    /// The widths of a container with columns that are `h` high.
    fn wrapped_columns(&mut self, id: BoxId, h: Option<f32>) -> (f32, f32) {
        let s = self.style(id);
        let ax = Axes { row: false, over: Course::default(), main: [TOP, BOTTOM], cross: [LEFT, RIGHT] };
        let gaps = [resolve_gap(&s.row_gap, h), resolve_gap(&s.column_gap, None)];
        let (mut min, mut wide, mut long) = (0.0f32, Vec::new(), Vec::new());
        for k in self.ordered_items(id, &mut Contents::default()) {
            let (lo, hi) = self.outer_intrinsic(k);
            let item = self.flex_item(k, ax, hi, h, s);
            long.push(item.hypothetical + item.margin(ax.main));
            wide.push(hi);
            min = min.max(lo);
        }
        let lines = lines_of(&long, gaps[0], h, s);
        let max: f32 = lines.iter().map(|l| wide[l.clone()].iter().copied().fold(0.0, f32::max)).sum();
        (min, max + gaps[1] * lines.len().saturating_sub(1) as f32)
    }

    pub(crate) fn flex_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let s = self.style(id);
        let row = matches!(s.flex_direction, FlexDirection::Row | FlexDirection::RowReverse);
        let gap = resolve_gap(&s.column_gap, None);
        let (mut min, mut max, mut n) = (0.0f32, 0.0f32, 0);
        let most = match &s.max_height {
            Size::Lp(l) if !l.has_pct() => Some((unit(l.resolve(0.0)) - if s.border_box { self.edges(id, 0.0).bp_v() } else { 0.0 }).max(0.0)),
            _ => None,
        };
        let height = self.basis.or(most);
        if !row && s.flex_wrap != FlexWrap::Nowrap && (height.is_some() || least_lines(s) > 1) {
            return self.wrapped_columns(id, height);
        }
        let mut wide = Vec::new();
        for &c in &self.tree.get(id).children {
            if self.style(c).is_out_of_flow() {
                continue;
            }
            let forced = self.basis.filter(|_| row && s.flex_wrap == FlexWrap::Nowrap && self.fills_line(c, s));
            let e = self.edges(c, 0.0);
            let forced = forced.map(|h| self.clamp_height(c, h - e.margin_v(), self.basis, &e));
            let (mut lo, mut hi) = self.given(self.basis, forced, |this| this.outer_intrinsic(c));
            let k = self.style(c);
            let fixed = |z: &Size| match z {
                Size::Lp(l) if !l.has_pct() => Some(Self::to_border_box(k, unit(l.resolve(0.0)), e.box_h()) + e.margin_h()),
                _ => None,
            };
            // Items that cannot grow or shrink are not wider or narrower
            // than their basis.
            if let Some(base) = fixed(&k.flex_basis).filter(|_| row) {
                let least = match &k.min_width {
                    Size::Auto if !k.is_scroll_container() => match fixed(&k.width) {
                        Some(w) => w.min(self.given(self.basis, forced, |this| this.widths_by_ratio(c, &e)).0 + e.margin_h()),
                        None => lo,
                    },
                    z => fixed(z).unwrap_or(0.0),
                };
                let most = fixed(&k.max_width).unwrap_or(f32::INFINITY);
                let kept = |w: f32| {
                    let w = if k.flex_grow == 0.0 { w.min(base) } else { w };
                    let w = if k.flex_shrink == 0.0 { w.max(base) } else { w };
                    w.min(most).max(least)
                };
                (lo, hi) = (kept(lo), kept(hi));
            }
            if !row {
                (min, max) = (min.max(lo), max.max(hi));
                continue;
            }
            max += hi;
            wide.push(hi);
            min = if s.flex_wrap == FlexWrap::Nowrap { min + lo } else { min.max(lo) };
            n += 1;
        }
        let gaps = gap * (n as f32 - 1.0).max(0.0);
        if row && least_lines(s) > 1 {
            max = lines_of(&wide, gap, None, s).into_iter().map(|l| wide[l.clone()].iter().sum::<f32>() + gap * (l.len() - 1) as f32).fold(0.0, f32::max);
        } else {
            max += gaps;
        }
        if s.flex_wrap == FlexWrap::Nowrap {
            min += gaps;
        }
        (min, max)
    }
}

/// The number of lines that a balanced container has at least.
fn least_lines(s: &ComputedStyle) -> usize {
    let n = s.raw("flex-line-count").filter(|_| s.flex_wrap.balances()).and_then(|v| match v.first() {
        Some(Token::Number(n)) => Some(*n as usize),
        _ => None,
    });
    n.unwrap_or(1).max(1)
}

/// Breaks items with these lengths into lines.
fn lines_of(long: &[f32], gap: f32, limit: Option<f32>, s: &ComputedStyle) -> Vec<std::ops::Range<usize>> {
    let floor = |l: f32| if s.flex_wrap.balances() { l.max(0.0) } else { l };
    let too_long = |l: f32| limit.is_some_and(|m| l > m + 0.01);
    let mut lines = Vec::new();
    let (mut start, mut sum) = (0, 0.0);
    for (i, &l) in long.iter().enumerate() {
        let l = floor(l);
        if i > start && too_long(sum + gap + l) {
            lines.push(start..i);
            (start, sum) = (i, l);
        } else {
            sum += l + if i > start { gap } else { 0.0 };
        }
    }
    if start < long.len() {
        lines.push(start..long.len());
    }
    let (n, k) = (long.len(), lines.len().max(least_lines(s)).min(long.len()));
    if !s.flex_wrap.balances() || k < 2 || n > 2000 {
        return lines;
    }
    // As many lines as needed whose lengths squared add up to the least,
    // with as many items as possible on the first ones.
    let mut best = vec![vec![(f64::INFINITY, n); n + 1]; k + 1];
    best[0][n].0 = 0.0;
    for left in 1..=k {
        for i in (0..n).rev() {
            let mut sum = 0.0f32;
            for end in i + 1..=n {
                sum += floor(long[end - 1]) + if end > i + 1 { gap } else { 0.0 };
                if end > i + 1 && too_long(sum) {
                    break;
                }
                let cost = f64::from(sum).powi(2) + best[left - 1][end].0;
                if cost <= best[left][i].0 + 0.01 && cost.is_finite() {
                    best[left][i] = (cost, end);
                }
            }
        }
    }
    let mut at = 0;
    (1..=k).rev().map(|left| {
        let start = at;
        at = best[left][start].1;
        start..at
    }).collect()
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
