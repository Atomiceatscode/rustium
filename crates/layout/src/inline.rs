//! Inline formatting contexts: white space processing, line breaking and
//! vertical alignment (CSS Text 3, CSS Inline 3, CSS 2 §9.4.2 and §10.8).

use crate::block::Flow;
use crate::boxes::*;
use crate::*;
use unicode_linebreak::linebreaks;

/// A piece of inline content that lines never break inside of, except when
/// `overflow-wrap` allows it.
#[derive(Clone, Debug)]
pub(crate) struct Segment {
    kind: Kind,
    /// Width without trailing spaces.
    width: f32,
    /// Trailing spaces, which hang when they end a line.
    space: f32,
    spaces: u32,
    /// A line may end after this segment.
    breakable: bool,
}

#[derive(Clone, Debug)]
enum Kind {
    Open(BoxId),
    Close(BoxId),
    Text(BoxId, Rc<ShapedText>),
    Atomic(BoxId),
    Float(BoxId),
    Abs(BoxId),
    /// A list marker shape inside the text.
    Marker(Rc<Marker>, Shape),
    /// A forced break.
    Break,
}

enum Flat {
    Marker(Rc<Marker>, Shape),
    Open(BoxId),
    Close(BoxId),
    Text(BoxId, usize, usize),
    Atomic(BoxId, usize, bool),
    Float(BoxId),
    Abs(BoxId),
    Break,
}

/// Collects the text of a whole inline formatting context, so that white
/// space collapses and line break opportunities are found across elements.
struct Flattener {
    text: String,
    items: Vec<Flat>,
    after_space: bool,
    column: usize,
}

fn wraps(s: &ComputedStyle) -> bool {
    !matches!(s.text.white_space, WhiteSpace::Pre | WhiteSpace::Nowrap)
}

impl Flattener {
    fn add_children(&mut self, tree: &BoxTree, id: BoxId) {
        let parent = tree.get(id);
        for &c in &parent.children {
            let b = tree.get(c);
            match &b.kind {
                BoxKind::Text(t) => self.add_text(c, t, &b.style),
                BoxKind::LineBreak => self.add_break(),
                _ if b.style.is_out_of_flow() => self.items.push(Flat::Abs(c)),
                _ if b.style.is_floating() => self.items.push(Flat::Float(c)),
                BoxKind::Inline => {
                    self.items.push(Flat::Open(c));
                    self.add_children(tree, c);
                    self.items.push(Flat::Close(c));
                }
                _ => {
                    self.items.push(Flat::Atomic(c, self.text.len(), wraps(&parent.style)));
                    self.text.push('\u{fffc}');
                    self.after_space = false;
                    self.column += 1;
                }
            }
        }
    }

    fn add_break(&mut self) {
        self.text.push('\n');
        self.items.push(Flat::Break);
        self.after_space = true;
        self.column = 0;
    }

    fn add_text(&mut self, id: BoxId, text: &str, s: &ComputedStyle) {
        let preserve = preserves_space(s);
        let keep_newlines = preserve || s.text.white_space == WhiteSpace::PreLine;
        let mut start = self.text.len();
        let mut word_start = true;
        for c in text.chars() {
            match c {
                '\n' if keep_newlines => {
                    if self.text.len() > start {
                        self.items.push(Flat::Text(id, start, self.text.len()));
                    }
                    self.add_break();
                    start = self.text.len();
                    word_start = true;
                    continue;
                }
                c if is_collapsible(c) => {
                    if preserve {
                        // Tab stops are every eight columns.
                        let n = if c == '\t' { 8 - self.column % 8 } else { 1 };
                        self.text.extend(std::iter::repeat_n(' ', n));
                        self.column += n;
                        self.after_space = false;
                    } else if !self.after_space {
                        self.text.push(' ');
                        self.column += 1;
                        self.after_space = true;
                    }
                    word_start = true;
                    continue;
                }
                // Soft hyphens and directional controls have no visible effect.
                '\u{ad}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}' => {
                    continue
                }
                _ => {}
            }
            match s.text.text_transform {
                TextTransform::Uppercase => self.text.extend(c.to_uppercase()),
                TextTransform::Lowercase => self.text.extend(c.to_lowercase()),
                TextTransform::Capitalize if word_start => self.text.extend(c.to_uppercase()),
                _ => self.text.push(c),
            }
            word_start = !c.is_alphanumeric() && c != '\'' && c != '\u{2019}';
            self.after_space = false;
            self.column += 1;
        }
        if self.text.len() > start {
            self.items.push(Flat::Text(id, start, self.text.len()));
        }
    }
}

/// An inline box being laid out on the current line.
struct OpenBox {
    id: BoxId,
    fragment: Fragment,
    edges: Edges,
}

/// Vertical position of an inline box while a line is being measured.
#[derive(Clone, Copy)]
struct Level {
    /// Index of the alignment group.
    group: usize,
    /// Baseline within the group, growing downwards.
    baseline: f32,
    ascent: f32,
    descent: f32,
    x_height: f32,
    font_size: f32,
}

/// Boxes aligned to each other by their baselines. The first group is the
/// line itself; `vertical-align: top` and `bottom` start new ones.
struct Group {
    top: f32,
    bottom: f32,
    align: VerticalAlign,
}

impl Group {
    fn include(&mut self, top: f32, bottom: f32) {
        self.top = self.top.min(top);
        self.bottom = self.bottom.max(bottom);
    }
}

impl Layouter<'_> {
    pub(crate) fn line_height(&mut self, s: &ComputedStyle) -> f32 {
        match s.text.line_height {
            LineHeight::Normal => self.fonts.metrics(&s.text).normal_line_height(),
            LineHeight::Number(n) => n * s.text.font_size,
            LineHeight::Px(p) => p,
        }
    }

    /// Splits an inline formatting context into shaped segments.
    fn segments(&mut self, id: BoxId) -> Rc<Vec<Segment>> {
        if let Some(s) = self.segments.get(&id) {
            return s.clone();
        }
        let tree = self.tree;
        let b = tree.get(id);
        let mut f = Flattener { text: String::new(), items: Vec::new(), after_space: true, column: 0 };
        if let Some(m) = b.marker.as_ref().filter(|_| b.style.text.list_style_inside) {
            match &m.content {
                MarkerContent::Text(t) => {
                    f.text.push_str(t);
                    f.items.push(Flat::Text(id, 0, f.text.len()));
                }
                MarkerContent::Shape(s) => f.items.push(Flat::Marker(m.clone(), *s)),
            }
        }
        f.add_children(tree, id);

        let mut allowed = vec![false; f.text.len() + 1];
        for (at, _) in linebreaks(&f.text) {
            allowed[at] = at < f.text.len();
        }
        let mut out = Vec::new();
        let plain = |kind| Segment { kind, width: 0.0, space: 0.0, spaces: 0, breakable: false };
        for item in f.items {
            match item {
                Flat::Open(c) => out.push(plain(Kind::Open(c))),
                Flat::Close(c) => out.push(plain(Kind::Close(c))),
                Flat::Float(c) => out.push(plain(Kind::Float(c))),
                Flat::Abs(c) => out.push(plain(Kind::Abs(c))),
                Flat::Break => out.push(plain(Kind::Break)),
                Flat::Marker(m, s) => {
                    let width = self.shape_metrics(s, &m.style).advance;
                    out.push(Segment { width, ..plain(Kind::Marker(m, s)) });
                }
                Flat::Atomic(c, at, wrap) => {
                    out.push(Segment { breakable: wrap && allowed[at + '\u{fffc}'.len_utf8()], ..plain(Kind::Atomic(c)) })
                }
                Flat::Text(c, start, end) => {
                    let s = &tree.get(c).style;
                    let wrap = wraps(s);
                    let space = self.fonts.shape(" ", &s.text).width;
                    let mut from = start;
                    for at in start + 1..=end {
                        if at != end && !allowed[at] {
                            continue;
                        }
                        let piece = &f.text[from..at];
                        from = at;
                        let word = piece.trim_end_matches(' ');
                        let spaces = (piece.len() - word.len()) as u32;
                        let shaped = if word.contains('\u{200b}') {
                            self.fonts.shape(&word.replace('\u{200b}', ""), &s.text)
                        } else {
                            self.fonts.shape(word, &s.text)
                        };
                        out.push(Segment {
                            width: shaped.width,
                            space: space * spaces as f32,
                            spaces,
                            breakable: wrap && allowed[at],
                            kind: Kind::Text(c, Rc::new(shaped)),
                        });
                    }
                }
            }
        }
        let out = Rc::new(out);
        self.segments.insert(id, out.clone());
        out
    }

    pub(crate) fn inline_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let segs = self.segments(id);
        let indent = match &self.style(id).text.text_indent {
            l if l.has_pct() => 0.0,
            l => l.resolve(0.0),
        };
        let (mut min, mut max) = (0.0f32, 0.0f32);
        let (mut run, mut line, mut floats) = (indent, indent, 0.0f32);
        // Spaces count only once something follows them on the line.
        let mut hanging = 0.0;
        for s in segs.iter() {
            let (lo, hi) = match s.kind {
                Kind::Open(b) | Kind::Close(b) => {
                    let e = self.edges(b, 0.0);
                    let side = if matches!(s.kind, Kind::Open(_)) { LEFT } else { RIGHT };
                    let w = e.margin[side] + e.bp(side);
                    (w, w)
                }
                Kind::Text(..) | Kind::Marker(..) => (s.width, s.width),
                Kind::Atomic(b) => self.outer_intrinsic(b),
                Kind::Float(b) => {
                    let (lo, hi) = self.outer_intrinsic(b);
                    min = min.max(lo);
                    floats += hi;
                    max = max.max(line + floats);
                    continue;
                }
                Kind::Abs(_) => continue,
                Kind::Break => {
                    (run, line, floats, hanging) = (0.0, 0.0, 0.0, 0.0);
                    continue;
                }
            };
            if hi != 0.0 || s.space != 0.0 {
                line += std::mem::take(&mut hanging);
            }
            run += lo;
            line += hi;
            min = min.max(run);
            max = max.max(line + floats);
            hanging += s.space;
            run = if s.breakable { 0.0 } else { run + s.space };
        }
        (min, max)
    }

    pub(crate) fn inline_contents(&mut self, id: BoxId, cw: f32, ch: Option<f32>, flow: &mut Flow) -> Contents {
        let mut segs = self.segments(id);
        let style = &self.tree.get(id).style;
        let mut out = Contents::default();
        // Atomic boxes, laid out when first reached.
        let mut atoms: HashMap<usize, Fragment> = HashMap::new();
        // Inline boxes that continue from the previous line.
        let mut open: Vec<BoxId> = Vec::new();
        let mut placed_floats = 0;
        let strut = self.line_height(style);
        let mut indent = style.text.text_indent.resolve(cw);
        let mut y = 0.0;
        let mut pos = 0;
        while pos < segs.len() {
            let mut deferred = Vec::new();
            let mut content = false;
            let mut forced = false;
            let mut last_break: Option<usize> = None;
            let mut x = indent;
            let mut i = pos;
            let mut band = flow.floats.band(flow.y + y, strut, flow.x, flow.x + cw);
            let end = loop {
                let Some(s) = segs.get(i) else { break i };
                match s.kind {
                    Kind::Open(b) => {
                        let e = self.edges(b, cw);
                        x += e.margin[LEFT] + e.bp(LEFT);
                    }
                    Kind::Close(b) => {
                        let e = self.edges(b, cw);
                        x += e.margin[RIGHT] + e.bp(RIGHT);
                        if last_break == Some(i) {
                            last_break = Some(i + 1);
                        }
                    }
                    Kind::Break => {
                        forced = true;
                        break i + 1;
                    }
                    Kind::Abs(_) => {}
                    Kind::Float(b) => {
                        if i >= placed_floats {
                            placed_floats = i + 1;
                            let w = self.intrinsic_float_width(b, cw);
                            if content && x + w > band.1 - band.0 {
                                deferred.push(b);
                            } else {
                                let f = self.layout_float(b, cw, ch, flow, y);
                                out.push(f, cw, ch);
                                band = flow.floats.band(flow.y + y, strut, flow.x, flow.x + cw);
                            }
                        }
                    }
                    Kind::Text(..) | Kind::Atomic(_) | Kind::Marker(..) => {
                        let w = match s.kind {
                            Kind::Atomic(b) => {
                                let e = self.edges(b, cw);
                                if let std::collections::hash_map::Entry::Vacant(v) = atoms.entry(i) {
                                    v.insert(self.layout(b, Constraint::new(cw, ch, Width::Shrink(cw))));
                                }
                                atoms[&i].w + e.margin_h()
                            }
                            _ => s.width,
                        };
                        let avail = band.1 - band.0;
                        if x + w > avail + 0.01 {
                            if let Some(b) = last_break {
                                break b;
                            }
                            if avail < cw {
                                // Move down past the floats that narrow the line.
                                if let Some(n) = flow.floats.next_edge(flow.y + y) {
                                    y = n - flow.y;
                                    band = flow.floats.band(flow.y + y, strut, flow.x, flow.x + cw);
                                    (x, i, content) = (indent, pos, false);
                                    continue;
                                }
                            }
                            if let Kind::Text(b, t) = &s.kind {
                                if self.style(*b).text.break_words && wraps(self.style(*b)) {
                                    // A glyph fits if the next one starts inside.
                                    let mut n = t.glyphs.iter().skip(1).take_while(|g| x + g.x <= avail).count();
                                    if n == 0 && !content {
                                        n = 1;
                                    }
                                    if n == 0 {
                                        break i;
                                    }
                                    if n < t.glyphs.len() {
                                        split(&mut segs, i, n);
                                        // Everything after the split moves by one.
                                        atoms = atoms.drain().map(|(k, f)| (k + (k > i) as usize, f)).collect();
                                        placed_floats += (placed_floats > i) as usize;
                                        break i + 1;
                                    }
                                }
                            }
                        }
                        x += w + s.space;
                        content = true;
                        if s.breakable {
                            last_break = Some(i + 1);
                        }
                    }
                }
                i += 1;
            };
            // Always make progress, even if nothing fits.
            let end = end.max(pos + 1);
            let last = end == segs.len();
            let h = self.build_line(
                id,
                &segs[pos..end],
                pos,
                LineSpace { x: band.0 - flow.x, y, width: band.1 - band.0, indent, cw, ch, justify: !(forced || last) },
                &mut open,
                &mut atoms,
                &mut out,
            );
            if h > 0.0 {
                y += h;
                indent = 0.0;
            }
            for b in deferred {
                let f = self.layout_float(b, cw, ch, flow, y);
                out.push(f, cw, ch);
            }
            pos = end;
        }
        out.height = y;
        out
    }

    fn intrinsic_float_width(&mut self, id: BoxId, cw: f32) -> f32 {
        let e = self.edges(id, cw);
        self.used_width(id, &Constraint::new(cw, None, Width::Shrink(cw)), &e) + e.margin_h()
    }

    fn level(&mut self, s: &ComputedStyle, group: usize, baseline: f32) -> (Level, f32, f32) {
        let m = self.fonts.metrics(&s.text);
        let lh = self.line_height(s);
        // Whole-pixel leading keeps baselines crisp.
        let above = m.ascent + ((lh - m.ascent - m.descent) / 2.0).floor();
        let l = Level {
            group,
            baseline,
            ascent: m.ascent,
            descent: m.descent,
            x_height: m.x_height,
            font_size: s.text.font_size,
        };
        (l, baseline - above, baseline - above + lh)
    }

    /// Enters an inline box, returning its level.
    fn open_level(&mut self, id: BoxId, parent: Level, groups: &mut Vec<Group>) -> Level {
        let s = self.style(id);
        let (mut group, mut baseline) = (parent.group, parent.baseline);
        let m = self.fonts.metrics(&s.text);
        match &s.vertical_align {
            VerticalAlign::Baseline => {}
            VerticalAlign::Sub => baseline += parent.font_size * 0.2,
            VerticalAlign::Super => baseline -= parent.font_size * 0.34,
            VerticalAlign::Length(l) => baseline -= l.resolve(self.line_height(s)),
            VerticalAlign::TextTop => baseline += m.ascent - parent.ascent,
            VerticalAlign::TextBottom => baseline += parent.descent - m.descent,
            VerticalAlign::Middle => baseline += (m.ascent - m.descent - parent.x_height) / 2.0,
            a @ (VerticalAlign::Top | VerticalAlign::Bottom) => {
                group = groups.len();
                baseline = 0.0;
                groups.push(Group { top: 0.0, bottom: 0.0, align: a.clone() });
            }
        }
        let (l, top, bottom) = self.level(s, group, baseline);
        groups[group].include(top, bottom);
        l
    }

    /// Top of an atomic box's margin box within its alignment group.
    fn place_atomic(&mut self, id: BoxId, f: &Fragment, cw: f32, p: Level, groups: &mut Vec<Group>) -> (usize, f32) {
        let b = self.tree.get(id);
        let s = &b.style;
        let e = self.edges(id, cw);
        let h = f.h + e.margin_v();
        // Boxes without text, and those that clip, sit on the baseline.
        let ascent = match b.kind {
            BoxKind::Replaced(_) => None,
            BoxKind::Flex | BoxKind::Grid | BoxKind::Table => f.first_baseline,
            _ if matches!(s.appearance, Appearance::Checkbox | Appearance::Radio) => {
                // The bottom border edge, whatever the margin.
                return self.place_at(p, s, h, f.h + e.margin[TOP], groups);
            }
            _ if s.is_scroll_container() && !b.center_content => None,
            _ if b.center_content && f.last_baseline.is_none() && s.text.white_space == WhiteSpace::Pre => {
                // Empty text fields align as though they contained text.
                let m = self.fonts.metrics(&s.text);
                Some((f.h - m.ascent - m.descent) / 2.0 + m.ascent)
            }
            _ => f.last_baseline,
        }
        .map_or(h, |a| a + e.margin[TOP]);
        self.place_at(p, s, h, ascent, groups)
    }

    /// Aligns a box of height `h` whose baseline is `ascent` below its top.
    fn place_at(&mut self, p: Level, s: &ComputedStyle, h: f32, ascent: f32, groups: &mut Vec<Group>) -> (usize, f32) {
        let top = match &s.vertical_align {
            VerticalAlign::Baseline => p.baseline - ascent,
            VerticalAlign::Sub => p.baseline - ascent + p.font_size * 0.2,
            VerticalAlign::Super => p.baseline - ascent - p.font_size * 0.34,
            VerticalAlign::Length(l) => p.baseline - ascent - l.resolve(self.line_height(s)),
            VerticalAlign::TextTop => p.baseline - p.ascent,
            VerticalAlign::TextBottom => p.baseline + p.descent - h,
            VerticalAlign::Middle => p.baseline - p.x_height / 2.0 - h / 2.0,
            a @ (VerticalAlign::Top | VerticalAlign::Bottom) => {
                groups.push(Group { top: 0.0, bottom: h, align: a.clone() });
                return (groups.len() - 1, 0.0);
            }
        };
        groups[p.group].include(top, top + h);
        (p.group, top)
    }

    /// Positions the segments of one line and returns its height.
    #[allow(clippy::too_many_arguments)]
    fn build_line(
        &mut self,
        id: BoxId,
        line: &[Segment],
        first_index: usize,
        space: LineSpace,
        open: &mut Vec<BoxId>,
        atoms: &mut HashMap<usize, Fragment>,
        out: &mut Contents,
    ) -> f32 {
        let LineSpace { cw, ch, y, .. } = space;
        let style = &self.tree.get(id).style;

        // Pass 1: widths and vertical extents.
        let (root, top, bottom) = self.level(style, 0, 0.0);
        let mut groups = vec![Group { top, bottom, align: VerticalAlign::Baseline }];
        let mut levels = vec![root];
        for &b in open.iter() {
            let l = self.open_level(b, levels[levels.len() - 1], &mut groups);
            levels.push(l);
        }
        let continuing = levels.clone();
        // Group and offset of each segment: a baseline, or an atomic's top.
        let mut at: Vec<(usize, f32)> = Vec::with_capacity(line.len());
        let last = line.iter().rposition(|s| matches!(s.kind, Kind::Text(..) | Kind::Atomic(_)));
        let mut empty = true;
        let mut used = space.indent;
        let mut gaps = 0;
        for (i, s) in line.iter().enumerate() {
            let cur = levels[levels.len() - 1];
            let mut here = (cur.group, cur.baseline);
            match &s.kind {
                Kind::Open(b) => {
                    let e = self.edges(*b, cw);
                    let w = e.margin[LEFT] + e.bp(LEFT);
                    used += w;
                    empty &= w == 0.0;
                    let l = self.open_level(*b, cur, &mut groups);
                    levels.push(l);
                    here = (l.group, l.baseline);
                }
                Kind::Close(b) => {
                    let e = self.edges(*b, cw);
                    let w = e.margin[RIGHT] + e.bp(RIGHT);
                    used += w;
                    empty &= w == 0.0;
                    levels.pop();
                }
                Kind::Text(..) | Kind::Marker(..) => {
                    empty = false;
                    used += s.width;
                    if Some(i) != last {
                        used += s.space;
                        gaps += s.spaces;
                    }
                }
                Kind::Atomic(b) => {
                    empty = false;
                    let f = &atoms[&(first_index + i)];
                    used += f.w + self.edges(*b, cw).margin_h();
                    here = self.place_atomic(*b, f, cw, cur, &mut groups);
                }
                Kind::Break => empty = false,
                Kind::Float(_) | Kind::Abs(_) => {}
            }
            at.push(here);
        }
        let (mut line_top, mut line_bottom) = (groups[0].top, groups[0].bottom);
        for g in &groups[1..] {
            let h = g.bottom - g.top;
            if h > line_bottom - line_top {
                match g.align {
                    VerticalAlign::Bottom => line_top = line_bottom - h,
                    _ => line_bottom = line_top + h,
                }
            }
        }
        let height = if empty { 0.0 } else { line_bottom - line_top };
        let offsets: Vec<f32> = groups
            .iter()
            .map(|g| match g.align {
                VerticalAlign::Top => y - g.top,
                VerticalAlign::Bottom => y + height - g.bottom,
                _ => y - line_top,
            })
            .collect();

        // Horizontal alignment.
        let free = space.width - used;
        let mut x = space.x + space.indent;
        let mut gap_extra = 0.0;
        match style.text.text_align {
            TextAlign::Center | TextAlign::BlockCenter => x += free.max(0.0) / 2.0,
            TextAlign::Right | TextAlign::BlockRight => x += free.max(0.0),
            TextAlign::Justify if space.justify && gaps > 0 => gap_extra = free.max(0.0) / gaps as f32,
            _ => {}
        }
        let ellipsis = (style.text_overflow_ellipsis && style.clips() && free < -0.01).then(|| {
            let dots = self.fonts.shape("\u{2026}", &style.text);
            (space.x + space.width - dots.width, dots)
        });
        let mut truncated = false;

        // Pass 2: fragments, nested like the inline boxes they come from.
        let mut stack: Vec<OpenBox> = Vec::new();
        for (&b, l) in open.iter().zip(&continuing[1..]) {
            let f = self.start_inline(b, *l, offsets[l.group], x, cw, false);
            stack.push(f);
        }
        for (i, s) in line.iter().enumerate() {
            let (group, v) = at[i];
            let v = v + offsets[group];
            match &s.kind {
                Kind::Open(b) => {
                    let e = self.edges(*b, cw);
                    let m = self.fonts.metrics(&self.style(*b).text);
                    let l = Level {
                        group,
                        baseline: v - offsets[group],
                        ascent: m.ascent,
                        descent: m.descent,
                        x_height: m.x_height,
                        font_size: 0.0,
                    };
                    x += e.margin[LEFT];
                    let f = self.start_inline(*b, l, offsets[group], x, cw, true);
                    x += e.bp(LEFT);
                    stack.push(f);
                    open.push(*b);
                }
                Kind::Close(_) => {
                    open.pop();
                    if let Some(f) = stack.pop() {
                        x += f.edges.bp(RIGHT);
                        let after = x + f.edges.margin[RIGHT];
                        self.end_inline(f, x, true, &mut stack, out, cw, ch);
                        x = after;
                    }
                }
                Kind::Text(b, shaped) => {
                    let trailing = if Some(i) == last { 0.0 } else { s.space + gap_extra * s.spaces as f32 };
                    let w = s.width + trailing;
                    if !truncated {
                        let mut shaped = shaped.clone();
                        let mut width = w;
                        if let Some((limit, dots)) = &ellipsis {
                            if x + s.width > *limit {
                                truncated = true;
                                let t = Rc::make_mut(&mut shaped);
                                let ends: Vec<f32> =
                                    t.glyphs.iter().skip(1).map(|g| g.x).chain([t.width]).collect();
                                let keep = ends.iter().take_while(|&&e| x + e <= *limit).count();
                                width = if keep == 0 { 0.0 } else { ends[keep - 1] };
                                t.glyphs.truncate(keep);
                                t.glyphs.extend(dots.glyphs.iter().map(|g| Glyph { x: g.x + width, ..*g }));
                                width += dots.width;
                            }
                        }
                        self.push_text(*b, &shaped, x, v, width, &mut stack, out);
                    }
                    x += w;
                }
                Kind::Marker(m, shape) => {
                    let g = self.shape_metrics(*shape, &m.style);
                    let mut f = Fragment::new(m.style.clone(), self.tree.get(id).node, g.w, g.h);
                    (f.x, f.y) = (x, v - g.rise);
                    f.kind = FragmentKind::Shape(*shape);
                    attach(f, &mut stack, out, cw, ch);
                    x += s.width;
                }
                Kind::Atomic(b) => {
                    let e = self.edges(*b, cw);
                    if let Some(mut f) = atoms.remove(&(first_index + i)) {
                        f.x = x + e.margin[LEFT];
                        f.y = v + e.margin[TOP];
                        x += f.w + e.margin_h();
                        if !truncated {
                            attach(f, &mut stack, out, cw, ch);
                        }
                    }
                }
                Kind::Abs(b) => {
                    let inline = self.style(*b).static_inline;
                    // Block-level boxes would have started below this line.
                    let p = if inline || height == 0.0 {
                        Pending { id: *b, x, y }
                    } else {
                        Pending { id: *b, x: 0.0, y: y + height }
                    };
                    match stack.last_mut() {
                        Some(o) => o.fragment.pending.push(p),
                        None => out.pending.push(p),
                    }
                }
                Kind::Float(_) | Kind::Break => {}
            }
        }
        while let Some(f) = stack.pop() {
            self.end_inline(f, x, false, &mut stack, out, cw, ch);
        }
        if height > 0.0 {
            let baseline = y - line_top;
            out.first_baseline.get_or_insert(baseline);
            out.last_baseline = Some(baseline);
        }
        height
    }

    fn start_inline(&mut self, id: BoxId, l: Level, offset: f32, x: f32, cw: f32, left: bool) -> OpenBox {
        let b = self.tree.get(id);
        let e = self.edges(id, cw);
        let mut f = Fragment::new(b.style.clone(), b.node, 0.0, l.ascent + l.descent + e.bp_v());
        f.x = x;
        f.y = l.baseline + offset - l.ascent - e.bp(TOP);
        f.kind = FragmentKind::Inline { left, right: false };
        OpenBox { id, fragment: f, edges: e }
    }

    /// Completes an inline box fragment that ends at `x`.
    #[allow(clippy::too_many_arguments)]
    fn end_inline(
        &mut self,
        o: OpenBox,
        x: f32,
        right_edge: bool,
        stack: &mut [OpenBox],
        out: &mut Contents,
        cw: f32,
        ch: Option<f32>,
    ) {
        let OpenBox { mut fragment, edges, .. } = o;
        fragment.w = (x - fragment.x).max(0.0);
        if let FragmentKind::Inline { right, .. } = &mut fragment.kind {
            *right = right_edge;
        }
        // Children were placed in the container's coordinates.
        let (fx, fy) = (fragment.x, fragment.y);
        for c in &mut fragment.children {
            c.x -= fx;
            c.y -= fy;
        }
        for p in &mut fragment.pending {
            p.x -= fx;
            p.y -= fy;
        }
        if fragment.style.is_positioned() {
            self.resolve_pending(&mut fragment, &edges);
        }
        attach(fragment, stack, out, cw, ch);
    }

    #[allow(clippy::too_many_arguments)]
    fn push_text(
        &mut self,
        id: BoxId,
        shaped: &ShapedText,
        x: f32,
        baseline: f32,
        width: f32,
        stack: &mut [OpenBox],
        out: &mut Contents,
    ) {
        let b = self.tree.get(id);
        let mut decorations = self.decorations.clone();
        for o in stack.iter() {
            let s = self.style(o.id);
            if s.text_decoration.any() {
                let color = s.text_decoration_color.unwrap_or(s.text.color);
                decorations.push(Decoration { lines: s.text_decoration, color });
            }
        }
        let siblings = match stack.last_mut() {
            Some(o) => &mut o.fragment.children,
            None => &mut out.children,
        };
        let m = self.fonts.metrics(&b.style.text);
        // Join text from the same source so that a line has few fragments.
        if let Some(prev) = siblings.last_mut() {
            let adjoins = Rc::ptr_eq(&prev.style, &b.style)
                && (prev.x + prev.w - x).abs() < 0.01
                && (prev.y + m.ascent - baseline).abs() < 0.01;
            if let (true, FragmentKind::Text(run)) = (adjoins, &mut prev.kind) {
                let dx = x - prev.x;
                run.glyphs.extend(shaped.glyphs.iter().map(|g| Glyph { x: g.x + dx, ..*g }));
                prev.w = dx + width;
                return;
            }
        }
        let mut f = Fragment::new(b.style.clone(), b.node, width, m.ascent + m.descent);
        f.x = x;
        f.y = baseline - m.ascent;
        f.kind = FragmentKind::Text(TextRun {
            glyphs: shaped.glyphs.clone(),
            font_size: b.style.text.font_size,
            baseline: m.ascent,
            decorations,
        });
        siblings.push(f);
    }
}

/// The room available to a line, in content-box coordinates.
struct LineSpace {
    x: f32,
    y: f32,
    width: f32,
    indent: f32,
    cw: f32,
    ch: Option<f32>,
    justify: bool,
}

/// Adds a finished fragment to the innermost open inline box.
fn attach(mut f: Fragment, stack: &mut [OpenBox], out: &mut Contents, cw: f32, ch: Option<f32>) {
    if f.style.position == Position::Relative {
        let (dx, dy) = relative_offset(&f.style, cw, ch);
        f.x += dx;
        f.y += dy;
    }
    let pending = f.take_pending();
    let (children, list) = match stack.last_mut() {
        Some(o) => (&mut o.fragment.children, &mut o.fragment.pending),
        None => (&mut out.children, &mut out.pending),
    };
    list.extend(pending);
    children.push(f);
}

/// Splits a text segment after `n` glyphs.
fn split(segs: &mut Rc<Vec<Segment>>, i: usize, n: usize) {
    let segs = Rc::make_mut(segs);
    let s = segs[i].clone();
    let Kind::Text(id, t) = &s.kind else { return };
    let at = t.glyphs[n].x;
    let head = ShapedText { glyphs: t.glyphs[..n].to_vec(), width: at };
    let tail = ShapedText {
        glyphs: t.glyphs[n..].iter().map(|g| Glyph { x: g.x - at, ..*g }).collect(),
        width: t.width - at,
    };
    segs[i] = Segment { width: at, space: 0.0, spaces: 0, breakable: true, kind: Kind::Text(*id, Rc::new(head)) };
    segs.insert(i + 1, Segment { width: tail.width, kind: Kind::Text(*id, Rc::new(tail)), ..s });
}
