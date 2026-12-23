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
    /// Width of the hyphen shown if a line ends here.
    hyphen: f32,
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

#[derive(Clone)]
enum Flat {
    Marker(Rc<Marker>, Shape),
    Open(BoxId),
    Close(BoxId),
    Text(BoxId, usize, usize),
    Atomic(BoxId),
    Float(BoxId),
    Abs(BoxId),
    Break,
}

/// Collects the text of a whole inline formatting context, so that white
/// space collapses and line break opportunities are found across elements.
struct Flattener {
    text: String,
    /// Where each byte comes from in its node, in UTF-16 units.
    origin: Vec<u32>,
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
                BoxKind::Text(t) => self.add_text(c, t, &b.style, b.start),
                BoxKind::LineBreak => self.add_break(),
                _ if b.style.is_out_of_flow() => self.items.push(Flat::Abs(c)),
                _ if b.style.is_floating() => self.items.push(Flat::Float(c)),
                BoxKind::Inline => {
                    self.items.push(Flat::Open(c));
                    let isolate = match b.style.unicode_bidi {
                        UnicodeBidi::Normal | UnicodeBidi::Embed | UnicodeBidi::Override => "",
                        UnicodeBidi::Plaintext => "\u{2068}",
                        _ if b.style.text.rtl => "\u{2067}",
                        _ => "\u{2066}",
                    };
                    self.text.push_str(isolate);
                    self.add_children(tree, c);
                    if !isolate.is_empty() {
                        self.text.push('\u{2069}');
                    }
                    self.items.push(Flat::Close(c));
                }
                _ => {
                    self.items.push(Flat::Atomic(c));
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

    fn add_text(&mut self, id: BoxId, text: &str, s: &ComputedStyle, first: u32) {
        let preserve = preserves_space(s);
        let keep_newlines = preserve || s.text.white_space == WhiteSpace::PreLine;
        let mut start = self.text.len();
        let mut word_start = true;
        let mut source = first;
        for c in text.chars() {
            let here = source;
            source += c.len_utf16() as u32;
            self.origin.resize(self.text.len(), here);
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
                        let stop = (s.text.tab_size as usize).min(100);
                        let n = match (c, stop) {
                            ('\t', 0) => 0,
                            ('\t', _) => stop - self.column % stop,
                            _ => 1,
                        };
                        self.text.extend(std::iter::repeat_n(' ', n));
                        self.column += n;
                        self.after_space = false;
                    } else if !self.after_space {
                        self.text.push(' ');
                        self.column += 1;
                        self.after_space = true;
                    }
                    self.origin.resize(self.text.len(), here);
                    word_start = true;
                    continue;
                }
                '\u{ad}' if !s.text.hyphens => continue,
                // Directional controls have no visible effect.
                '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}' => {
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
            self.origin.resize(self.text.len(), here);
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
    /// Extent of the box for the line height, around the baseline.
    above: f32,
    below: f32,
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
    fn empty(align: VerticalAlign) -> Group {
        Group { top: f32::INFINITY, bottom: f32::NEG_INFINITY, align }
    }
    fn include(&mut self, top: f32, bottom: f32) {
        self.top = self.top.min(top);
        self.bottom = self.bottom.max(bottom);
    }
}

impl Layouter<'_> {
    pub(crate) fn line_height(&mut self, s: &ComputedStyle) -> f32 {
        match s.text.line_height {
            LineHeight::Normal => self.fonts.metrics(&s.text).normal_line_height(),
            // The font size is rounded to layout units before multiplying.
            LineHeight::Number(n) => unit(n * nearest_unit(s.text.font_size)),
            LineHeight::Px(p) => nearest_unit(p),
        }
    }

    /// Splits an inline formatting context into shaped segments.
    fn segments(&mut self, id: BoxId) -> Rc<Vec<Segment>> {
        if let Some(s) = self.segments.get(&id) {
            return s.clone();
        }
        let tree = self.tree;
        let b = tree.get(id);
        let mut f = Flattener { text: String::new(), origin: Vec::new(), items: Vec::new(), after_space: true, column: 0 };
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
        break_opportunities(&f.text, &mut allowed);
        for item in &f.items {
            if let Flat::Text(c, start, end) = *item {
                word_break(&f.text, start, end, tree.get(c).style.text.word_break, &mut allowed);
            }
        }
        allowed[f.text.len()] = false;
        let mut out: Vec<Segment> = Vec::new();
        // The last piece of text and its final character, while the next one
        // can still be kerned against it.
        let mut previous: Option<(usize, BoxId, char)> = None;
        let plain = |kind| Segment { kind, width: 0.0, space: 0.0, spaces: 0, breakable: false, hyphen: 0.0 };
        // The inline boxes around the current item.
        let mut around = vec![id];
        for (index, item) in f.items.iter().enumerate() {
            match item {
                Flat::Open(c) => around.push(*c),
                Flat::Close(_) => drop(around.pop()),
                _ => {}
            }
            let joins = match item {
                Flat::Open(c) | Flat::Close(c) => {
                    let e = self.edges(*c, 0.0);
                    let side = if matches!(item, Flat::Open(_)) { LEFT } else { RIGHT };
                    e.margin[side] + e.bp(side) == 0.0
                }
                Flat::Text(..) | Flat::Abs(_) => true,
                _ => false,
            };
            if !joins {
                previous = None;
            }
            match item.clone() {
                Flat::Open(c) => out.push(plain(Kind::Open(c))),
                Flat::Close(c) => out.push(plain(Kind::Close(c))),
                Flat::Float(c) => out.push(plain(Kind::Float(c))),
                Flat::Abs(c) => out.push(plain(Kind::Abs(c))),
                Flat::Break => out.push(plain(Kind::Break)),
                Flat::Marker(m, s) => {
                    let width = self.shape_metrics(s, &m.style).advance;
                    out.push(Segment { width, ..plain(Kind::Marker(m, s)) });
                }
                Flat::Atomic(c) => {
                    let breakable = match next_content(&f.items, index, &around) {
                        Some((shared, next)) => {
                            // Not before a space, which goes on this line.
                            let space = matches!(next, Flat::Text(_, at, _) if f.text.as_bytes()[*at] == b' ');
                            wraps(self.style(shared)) && !space
                        }
                        None => false,
                    };
                    out.push(Segment { breakable, ..plain(Kind::Atomic(c)) })
                }
                Flat::Text(c, start, end) => {
                    let s = &tree.get(c).style;
                    let wrap = wraps(s);
                    // The boundary to the next item belongs to the box around both.
                    let end_wraps = match next_content(&f.items, index, &around) {
                        Some((shared, next)) => {
                            let spaced = !wrap && f.text[start..end].ends_with(' ');
                            // Isolation marks may sit in between.
                            let open = match next {
                                Flat::Text(_, at, _) => allowed[end..=*at].contains(&true),
                                _ => true,
                            };
                            wraps(self.style(shared)) && open && !spaced
                        }
                        None => false,
                    };
                    let mut from = start;
                    for at in start + 1..=end {
                        if at != end && !allowed[at] {
                            continue;
                        }
                        let piece = &f.text[from..at];
                        let origin = &f.origin[from.min(f.origin.len())..];
                        from = at;
                        let word = piece.trim_end_matches(' ');
                        // `<wbr>` works even where wrapping is off.
                        let breakable = if at != end { wrap && allowed[at] } else { end_wraps || piece == "\u{200b}" };
                        let hyphen = if breakable && piece.ends_with('\u{ad}') {
                            self.fonts.shape("\u{2010}", &s.text).width
                        } else {
                            0.0
                        };
                        let spaces = (piece.len() - word.len()) as u32;
                        let (mut shaped, space) = self.shape_piece(piece, word.len(), &s.text);
                        for g in &mut shaped.glyphs {
                            g.at = origin.get(g.at as usize).copied().unwrap_or(0);
                        }
                        if let (Some((i, b, last)), Some(first)) = (previous, piece.chars().next()) {
                            if same_font(&tree.get(b).style.text, &s.text) {
                                out[i].space += self.fonts.kerning(last, first, &s.text);
                            }
                        }
                        previous = piece.chars().last().map(|l| (out.len(), c, l));
                        out.push(Segment {
                            width: shaped.width,
                            space,
                            spaces,
                            breakable,
                            hyphen,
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

    fn include_strut(&self, l: Level, groups: &mut [Group]) {
        groups[l.group].include(l.baseline - l.above, l.baseline + l.below);
    }

    /// Where `line-height` is `normal`, fallback fonts can make a line taller.
    fn include_fallbacks(&mut self, id: BoxId, t: &ShapedText, at: Level, groups: &mut [Group]) {
        let s = &self.tree.get(id).style.text;
        if s.line_height != LineHeight::Normal {
            return;
        }
        let mut seen = self.fonts.primary_face(s);
        for g in &t.glyphs {
            if seen == Some(g.face) {
                continue;
            }
            seen = Some(g.face);
            let m = self.fonts.face_metrics(g.face, s.font_size);
            let lh = m.normal_line_height();
            let above = m.ascent + ((lh - m.ascent - m.descent) / 2.0).floor();
            groups[at.group].include(at.baseline - above, at.baseline - above + lh);
        }
    }

    /// Shows the hyphen of a line that ends at a soft one.
    fn add_hyphen(&mut self, segs: &mut Rc<Vec<Segment>>, start: usize, end: usize) {
        let is_text = |s: &Segment| matches!(s.kind, Kind::Text(..) | Kind::Atomic(_));
        let Some(i) = (start..end).rev().find(|&i| is_text(&segs[i])).filter(|&i| segs[i].hyphen > 0.0) else { return };
        let s = &mut Rc::make_mut(segs)[i];
        if let Kind::Text(b, t) = &mut s.kind {
            let hyphen = self.fonts.shape("\u{2010}", &self.tree.get(*b).style.text);
            let t = Rc::make_mut(t);
            t.glyphs.extend(hyphen.glyphs.iter().map(|g| Glyph { x: g.x + t.width, ..*g }));
            t.width += hyphen.width;
            s.width = t.width;
            s.hyphen = 0.0;
        }
    }

    /// Shapes a word with the spaces after it. Returns the word and the
    /// width of the spaces.
    fn shape_piece(&mut self, piece: &str, word: usize, s: &TextStyle) -> (ShapedText, f32) {
        let mut t = self.fonts.shape(piece, s);
        if word == piece.len() {
            return (t, 0.0);
        }
        let n = t.glyphs.iter().take_while(|g| (g.at as usize) < word).count();
        if t.glyphs[n..].iter().any(|g| (g.at as usize) < word) || n == t.glyphs.len() {
            // Right-to-left text, where the spaces come first.
            let alone = self.fonts.shape(&piece[..word], s);
            let space = t.width - alone.width;
            return (alone, space);
        }
        let width = t.glyphs[n].x;
        t.glyphs.truncate(n);
        let space = t.width - width;
        t.width = width;
        (t, space)
    }

    pub(crate) fn inline_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let first = self.tree.get(id).first_line.clone();
        let (lo, hi) = self.lines_intrinsic(id);
        let (a, b) = first.map_or((0.0, 0.0), |f| self.lines_intrinsic(f.container));
        (lo.max(a), hi.max(b))
    }
    fn lines_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let segs = self.segments(id);
        let indent = match &self.style(id).text.text_indent {
            l if l.has_pct() => 0.0,
            l => l.resolve(0.0),
        };
        let (mut min, mut max) = (0.0f32, 0.0f32);
        let (mut run, mut line, mut floats) = (indent, indent, 0.0f32);
        // Spaces count only once something follows them on the line.
        let mut hanging = 0.0;
        let mut run_hangs = false;
        for s in segs.iter() {
            if !matches!(s.kind, Kind::Text(..)) {
                (run, line) = (unit_up(run), unit_up(line));
            }
            let anywhere = match &s.kind {
                Kind::Text(b, t) => {
                    let s = self.style(*b);
                    (s.text.overflow_wrap == OverflowWrap::Anywhere && wraps(s)).then(|| widest_cluster(t))
                }
                _ => None,
            };
            if let Some(w) = anywhere {
                min = min.max(run).max(w);
                line += std::mem::take(&mut hanging) + s.width;
                max = max.max(line + floats);
                hanging = s.space;
                (run, run_hangs) = (0.0, false);
                continue;
            }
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
                line += hanging;
                run += if run_hangs { hanging } else { 0.0 };
                hanging = 0.0;
            }
            run += lo;
            line += hi;
            min = min.max(run + s.hyphen);
            max = max.max(line + floats);
            hanging += s.space;
            if s.breakable {
                run = 0.0;
            }
            run_hangs = !s.breakable;
        }
        (min, max)
    }

    pub(crate) fn inline_contents(&mut self, id: BoxId, cw: f32, ch: Option<f32>, flow: &mut Flow) -> Contents {
        let mut segs = self.segments(id);
        // The first line has its own boxes, all in one that the others lack.
        let mut first = self.tree.get(id).first_line.clone().map(|f| (std::mem::replace(&mut segs, self.segments(f.container)), f));
        let style = &self.tree.get(first.as_ref().map_or(id, |f| f.1.container)).style;
        let mut out = Contents::default();
        // Atomic boxes, laid out when first reached.
        let mut atoms: HashMap<usize, Fragment> = HashMap::new();
        // Inline boxes that continue from the previous line.
        let mut open: Vec<BoxId> = Vec::new();
        let mut placed_floats = 0;
        let mut strut = self.line_height(style);
        let mut indent = unit(style.text.text_indent.resolve(cw));
        let mut y = 0.0;
        let mut pos = 0;
        let mut lines = Vec::new();
        let measure = if style.text.balance { self.balanced_width(&segs, cw - indent, flow) } else { f32::INFINITY };
        while pos < segs.len() && self.clamp != Some(0) {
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
                        // Elements that end here do not continue below.
                        let closes = segs[i + 1..].iter().take_while(|s| matches!(s.kind, Kind::Close(_))).count();
                        break i + 1 + closes;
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
                        let avail = (band.1 - band.0).min(measure);
                        if x + w > avail + 0.01 {
                            if let Some(b) = last_break {
                                break b;
                            }
                            if band.1 - band.0 < cw {
                                // Move down past the floats that narrow the line.
                                if let Some(n) = flow.floats.next_edge(flow.y + y) {
                                    y = n - flow.y;
                                    band = flow.floats.band(flow.y + y, strut, flow.x, flow.x + cw);
                                    (x, i, content) = (indent, pos, false);
                                    continue;
                                }
                            }
                            if let Kind::Text(b, t) = &s.kind {
                                let s = self.style(*b);
                                if s.text.overflow_wrap != OverflowWrap::Normal && wraps(s) {
                                    // A glyph fits if the next one starts inside.
                                    let mut n = t.glyphs.iter().skip(1).take_while(|g| x + g.x <= avail).count();
                                    if n == 0 && !content {
                                        n = 1;
                                    }
                                    // Combined characters stay in one piece.
                                    let joined = |n: usize| t.glyphs.get(n).is_some_and(|g| g.at == t.glyphs[n - 1].at);
                                    while n > 0 && joined(n) {
                                        n += 1;
                                    }
                                    if n == 0 {
                                        break i;
                                    }
                                    if n < t.glyphs.len() {
                                        split(&mut segs, i, n);
                                        if let Some((rest, _)) = &mut first {
                                            split(rest, i - 1, n);
                                        }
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
                        if s.breakable && (s.hyphen == 0.0 || x + s.hyphen <= band.1 - band.0 || last_break.is_none()) {
                            last_break = Some(i + 1);
                        }
                    }
                }
                i += 1;
            };
            // Always make progress, even if nothing fits.
            let mut end = end.max(pos + 1);
            if first.is_some() && end + 1 == segs.len() {
                end += 1;
            }
            let last = end == segs.len();
            let clamped = self.clamp == Some(1) && !last;
            if !last && !forced {
                self.add_hyphen(&mut segs, pos, end);
            }
            let h = self.build_line(
                first.as_ref().map_or(id, |f| f.1.container),
                &segs[pos..end],
                pos,
                LineSpace { x: band.0 - flow.x, y, width: band.1 - band.0, indent, cw, ch, justify: !(forced || last), clamped },
                &mut open,
                &mut atoms,
                &mut out,
            );
            if h > 0.0 {
                if self.in_columns {
                    lines.push(y);
                }
                y += h;
                indent = 0.0;
                self.clamp = self.clamp.map(|n| n - 1);
            }
            for b in deferred {
                let f = self.layout_float(b, cw, ch, flow, y);
                out.push(f, cw, ch);
            }
            pos = end;
            if h > 0.0 {
                if let Some((rest, f)) = first.take() {
                    pos = if last { rest.len() } else { pos - 1 };
                    segs = rest;
                    open = open.iter().filter_map(|b| f.of.get(b).copied()).collect();
                    atoms = atoms.drain().map(|(k, f)| (k.saturating_sub(1), f)).collect();
                    placed_floats = placed_floats.saturating_sub(1);
                    strut = self.line_height(&self.tree.get(id).style);
                }
            }
        }
        out.height = y;
        if std::mem::take(&mut self.sliced) {
            let mut widths = HashMap::new();
            join_pieces(&mut out.children, &mut widths, true);
            join_pieces(&mut out.children, &mut widths, false);
        }
        if !lines.is_empty() {
            lines.push(y);
            out.lines = Some(lines.into());
        }
        out
    }

    /// The narrowest measure that needs no more lines than `width` does, for
    /// `text-wrap: balance`. Infinite where balancing does not apply.
    fn balanced_width(&mut self, segs: &[Segment], width: f32, flow: &Flow) -> f32 {
        const MAX_LINES: usize = 6;
        let plain = |s: &Segment| !matches!(s.kind, Kind::Float(_) | Kind::Atomic(_) | Kind::Break);
        if flow.floats.bottom() > flow.y || !segs.iter().all(plain) {
            return f32::INFINITY;
        }
        let lines = |measure: f32| {
            let (mut n, mut x, mut since) = (1, 0.0, 0.0);
            for s in segs {
                if x + since + s.width > measure + 0.01 && x > 0.0 {
                    n += 1;
                    x = 0.0;
                }
                since += s.width + s.space;
                if s.breakable {
                    x += since;
                    since = 0.0;
                }
                if since > measure + 0.01 && x == 0.0 && since - s.space > measure + 0.01 {
                    return usize::MAX;
                }
            }
            n
        };
        let wanted = lines(width);
        if !(2..=MAX_LINES).contains(&wanted) {
            return f32::INFINITY;
        }
        let (mut lo, mut hi) = (width / wanted as f32 * 0.5, width);
        while hi - lo > 1.0 {
            let mid = (lo + hi) / 2.0;
            if lines(mid) <= wanted {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        hi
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
            above,
            below: lh - above,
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
            VerticalAlign::Sub => baseline += parent.font_size / 5.0 + 1.0,
            VerticalAlign::Super => baseline -= parent.font_size / 3.0 + 1.0,
            VerticalAlign::Length(l) => baseline -= l.resolve(self.line_height(s)),
            VerticalAlign::TextTop => baseline += m.ascent - parent.ascent,
            VerticalAlign::TextBottom => baseline += parent.descent - m.descent,
            VerticalAlign::Middle => {
                let (l, ..) = self.level(s, group, 0.0);
                baseline += middle_shift(l.above, l.below, &parent);
            }
            a @ (VerticalAlign::Top | VerticalAlign::Bottom) => {
                group = groups.len();
                baseline = 0.0;
                groups.push(Group::empty(a.clone()));
            }
        }
        let (l, top, bottom) = self.level(s, group, baseline);
        // In quirks mode, boxes only count where they contain text.
        let e = self.edges(id, 0.0);
        if !self.quirks || (0..4).any(|i| e.margin[i] + e.border[i] + e.padding[i] != 0.0) {
            groups[group].include(top, bottom);
        }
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
            VerticalAlign::Sub => p.baseline - ascent + p.font_size / 5.0 + 1.0,
            VerticalAlign::Super => p.baseline - ascent - p.font_size / 3.0 - 1.0,
            VerticalAlign::Length(l) => p.baseline - ascent - l.resolve(self.line_height(s)),
            VerticalAlign::TextTop => p.baseline - p.ascent,
            VerticalAlign::TextBottom => p.baseline + p.descent - h,
            VerticalAlign::Middle => p.baseline + middle_shift(ascent, h - ascent, &p) - ascent,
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
        let mut groups = vec![if self.quirks { Group::empty(VerticalAlign::Baseline) } else {
            Group { top, bottom, align: VerticalAlign::Baseline }
        }];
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
            if !matches!(s.kind, Kind::Text(..)) {
                used = unit_up(used);
            }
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
                    if self.quirks && (s.width > 0.0 || Some(i) != last) {
                        self.include_strut(cur, &mut groups);
                    }
                    if let Kind::Text(b, t) = &s.kind {
                        self.include_fallbacks(*b, t, cur, &mut groups);
                    }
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
                Kind::Break => {
                    // In quirks mode a break is only as tall as text on lines
                    // that have nothing else.
                    if !self.quirks || empty || last.is_none() {
                        self.include_strut(cur, &mut groups);
                    }
                    empty = false;
                }
                Kind::Float(_) | Kind::Abs(_) => {}
            }
            at.push(here);
        }
        groups.iter_mut().filter(|g| g.top > g.bottom).for_each(|g| (g.top, g.bottom) = (0.0, 0.0));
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
        let free = space.width - unit_up(used);
        let mut x = space.x + space.indent;
        let mut gap_extra = 0.0;
        match style.text.text_align {
            TextAlign::Center | TextAlign::BlockCenter => x += unit(free.max(0.0) / 2.0),
            TextAlign::Right | TextAlign::BlockRight => x += free.max(0.0),
            TextAlign::Justify if space.justify && gaps > 0 => gap_extra = free.max(0.0) / gaps as f32,
            TextAlign::Start | TextAlign::Justify if style.text.rtl => x += free.max(0.0),
            _ => {}
        }
        let overflows = style.text_overflow_ellipsis && style.clips() && free < -0.05;
        let ellipsis = (space.clamped || overflows).then(|| {
            let dots = self.fonts.shape("\u{2026}", &style.text);
            (space.x + space.width - dots.width, dots)
        });
        let mut truncated = false;

        // Pass 2: fragments, nested like the inline boxes they come from.
        let mut stack: Vec<OpenBox> = Vec::new();
        for (&b, l) in open.iter().zip(&continuing[1..]) {
            let mut f = self.start_inline(b, *l, offsets[l.group], x, cw, false);
            if empty {
                f.fragment.h = 0.0;
            }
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
                        above: 0.0,
                        below: 0.0,
                        ascent: m.ascent,
                        descent: m.descent,
                        x_height: m.x_height,
                        font_size: 0.0,
                    };
                    x += e.margin[LEFT];
                    let mut f = self.start_inline(*b, l, offsets[group], x, cw, true);
                    if empty {
                        // Nothing on the line has any size.
                        f.fragment.h = 0.0;
                    }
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
                    // Preserved spaces at the end of a line hang.
                    let hangs = Some(i) == last && !preserves_space(self.style(*b));
                    let trailing = if hangs { 0.0 } else { s.space + gap_extra * s.spaces as f32 };
                    let mut w = s.width + trailing;
                    if !matches!(line.get(i + 1), Some(Segment { kind: Kind::Text(next, _), .. }) if next == b) {
                        w = unit_up(x + w) - x;
                    }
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
                            } else if space.clamped && Some(i) == last {
                                let t = Rc::make_mut(&mut shaped);
                                t.glyphs.extend(dots.glyphs.iter().map(|g| Glyph { x: g.x + s.width, ..*g }));
                                width = s.width + dots.width;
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
                        Pending { id: *b, x, y, area: None, spot: None }
                    } else {
                        Pending { id: *b, x: 0.0, y: y + height, area: None, spot: None }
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
        f.kind = FragmentKind::Inline { left, right: false, beside: [0.0; 2] };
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
            self.sliced |= !right_edge && fragment.style.background.image.iter().any(|i| !matches!(i, Image::None));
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
    /// The last line `-webkit-line-clamp` leaves of a longer text.
    clamped: bool,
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

/// How far `vertical-align: middle` moves a box, given the parts of it above
/// and below its baseline.
fn middle_shift(above: f32, below: f32, parent: &Level) -> f32 {
    unit((above - below) / 2.0) - nearest_unit(parent.x_height / 2.0)
}

/// The width of the widest cluster of glyphs.
fn widest_cluster(t: &ShapedText) -> f32 {
    let starts = t.glyphs.iter().enumerate().filter(|(i, g)| *i == 0 || t.glyphs[i - 1].at != g.at).map(|(_, g)| g.x);
    let mut widest = 0.0f32;
    let mut last = 0.0;
    for x in starts.chain([t.width]) {
        widest = widest.max(x - last);
        last = x;
    }
    widest
}

/// The next text or atomic box after an item, and the innermost inline box
/// that contains both.
fn next_content<'a>(items: &'a [Flat], index: usize, around: &[BoxId]) -> Option<(BoxId, &'a Flat)> {
    let mut depth = 0usize;
    let mut shared = around.len() - 1;
    for item in &items[index + 1..] {
        match item {
            Flat::Open(_) => depth += 1,
            Flat::Close(_) if depth > 0 => depth -= 1,
            Flat::Close(_) => shared = shared.saturating_sub(1),
            Flat::Float(_) | Flat::Abs(_) => {}
            Flat::Break => return None,
            Flat::Text(..) | Flat::Atomic(_) | Flat::Marker(..) => return Some((around[shared], item)),
        }
    }
    None
}

/// Applies `word-break` to the text of one element.
fn word_break(text: &str, start: usize, end: usize, rule: WordBreak, allowed: &mut [bool]) {
    if rule == WordBreak::Normal {
        return;
    }
    let wide = |c: char| matches!(c as u32, 0x1100..=0x11ff | 0x2e80..=0x9fff | 0xac00..=0xd7ff | 0xf900..=0xfaff | 0x20000..=0x3ffff);
    let mut previous: Option<char> = None;
    for (i, c) in text[start..end].char_indices() {
        if let Some(p) = previous {
            if rule == WordBreak::BreakAll && p.is_alphanumeric() && c.is_alphanumeric() {
                allowed[start + i] = true;
            }
            if rule == WordBreak::KeepAll && (wide(p) || p.is_alphanumeric()) && (wide(c) || c.is_alphanumeric()) {
                allowed[start + i] = false;
            }
        }
        previous = Some(c);
    }
}

/// Marks the byte offsets where a line may end. The rules are those of
/// UAX #14, except between ASCII characters, where Chrome is known to use
/// simpler ones; the sets below were measured from its behaviour.
fn break_opportunities(text: &str, allowed: &mut [bool]) {
    if !text.is_ascii() {
        for (at, _) in linebreaks(text) {
            allowed[at] = true;
        }
    }
    let b = text.as_bytes();
    for at in 1..b.len() {
        let (p, c) = (b[at - 1], b[at]);
        if p.is_ascii() && c.is_ascii() {
            allowed[at] = c != b' ' && c != b'\n' && match p {
                b' ' | b'\n' => true,
                // A hyphen before a digit may be a minus sign.
                b'-' if c.is_ascii_digit() => at >= 2 && b[at - 2].is_ascii_alphanumeric(),
                b'-' => !b"!$),./:;?]}".contains(&c),
                b'?' => !b"!\"'),./:;?]}".contains(&c),
                b'$' | b'\'' | b'(' | b'/' | b'<' | b'@' | b'[' | b'^' | b'_' | b'`' | b'{' => false,
                _ => !p.is_ascii_alphanumeric() && b"(<[{".contains(&c),
            };
        }
    }
    allowed[text.len()] = false;
}

/// Whether text in both styles is shaped together.
fn same_font(a: &TextStyle, b: &TextStyle) -> bool {
    std::ptr::eq(a, b)
        || (a.font_size == b.font_size
            && a.font_weight == b.font_weight
            && a.italic == b.italic
            && a.letter_spacing == b.letter_spacing
            && a.font_options == b.font_options
            && a.word_spacing == b.word_spacing
            && a.font_family == b.font_family)
}

/// Splits a text segment after `n` glyphs.
fn split(segs: &mut Rc<Vec<Segment>>, i: usize, n: usize) {
    let segs = Rc::make_mut(segs);
    let s = segs[i].clone();
    let Kind::Text(id, t) = &s.kind else { return };
    let n = n.min(t.glyphs.len());
    let at = t.glyphs.get(n).map_or(t.width, |g| g.x);
    let head = ShapedText { glyphs: t.glyphs[..n].to_vec(), width: at };
    let tail = ShapedText {
        glyphs: t.glyphs[n..].iter().map(|g| Glyph { x: g.x - at, ..*g }).collect(),
        width: t.width - at,
    };
    segs[i] = Segment { width: at, space: 0.0, spaces: 0, breakable: true, hyphen: 0.0, kind: Kind::Text(*id, Rc::new(head)) };
    segs.insert(i + 1, Segment { width: tail.width, kind: Kind::Text(*id, Rc::new(tail)), ..s });
}

#[cfg(test)]
mod tests {
    use super::break_opportunities;

    fn pieces(text: &str) -> Vec<&str> {
        let mut allowed = vec![false; text.len() + 1];
        break_opportunities(text, &mut allowed);
        let mut out = Vec::new();
        let mut from = 0;
        for at in (1..=text.len()).filter(|&i| i == text.len() || allowed[i]) {
            out.push(&text[from..at]);
            from = at;
        }
        out
    }

    #[test]
    fn breaking_like_chrome() {
        assert_eq!(pieces("C and C++ x"), ["C ", "and ", "C++ ", "x"]);
        assert_eq!(pieces("on 2018-12-25"), ["on ", "2018-", "12-", "25"]);
        assert_eq!(pieces("is -5 or a-b"), ["is ", "-5 ", "or ", "a-", "b"]);
        assert_eq!(pieces("http://a.b/c/d?e=f&g"), ["http://a.b/c/d?", "e=f&g"]);
        assert_eq!(pieces("f(x) or f)(x"), ["f(x) ", "or ", "f)", "(x"]);
        // Other scripts follow the Unicode rules.
        assert_eq!(pieces("\u{6f22}\u{5b57}\u{3002}a"), ["\u{6f22}", "\u{5b57}\u{3002}", "a"]);
    }
}

/// Tells the pieces of inline elements how wide the others are: a background
/// is placed as though all lines were next to each other. The first pass adds
/// the widths up, by element; the second one hands them out.
fn join_pieces(kids: &mut [Fragment], widths: &mut HashMap<(Option<NodeId>, *const ComputedStyle), [f32; 2]>, adding: bool) {
    for f in kids {
        let w = f.w;
        let FragmentKind::Inline { beside, .. } = &mut f.kind else { continue };
        let seen = widths.entry((f.node, Rc::as_ptr(&f.style))).or_default();
        if adding {
            seen[1] += w;
        } else {
            *beside = [seen[0], seen[1] - seen[0] - w];
            seen[0] += w;
        }
        join_pieces(&mut f.children, widths, adding);
    }
}
