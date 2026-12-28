//! Text in SVG (SVG 2 §11): `text`, `tspan` and `textPath`. Runs of
//! characters are shaped as usual and then placed one by one.

use super::{href, keyword, length, numbers, Line, Outline, Renderer, MAX_DEPTH};
use super::refs::Mode;
use crate::canvas::{Canvas, Clip, Matrix, Rect};
use rustium_css::cascade::StyleTree;
use rustium_css::style::{ComputedStyle, SvgPaint, DecorationLines, Display, UnicodeBidi, WritingMode};
use rustium_dom::{Document, Element, NodeData, NodeId};
use rustium_layout::{FontContext, ShapedText};
use std::rc::Rc;

/// An element with text directly inside it.
struct Owner {
    node: NodeId,
    style: Rc<ComputedStyle>,
    lines: DecorationLines,
    /// Which of the paths the text follows.
    path: Option<usize>,
}

/// What the attributes say about the place of a character.
#[derive(Clone, Copy, Default)]
struct Place {
    x: Option<f32>,
    y: Option<f32>,
    dx: Option<f32>,
    dy: Option<f32>,
    rotate: Option<f32>,
}

struct TextPath {
    points: Vec<(f32, f32)>,
    offset: f32,
}

#[derive(Default)]
struct Characters {
    list: Vec<(char, usize)>,
    /// The text node of each character and its offset there, in UTF-16 units.
    spots: Vec<(NodeId, u32)>,
    places: Vec<Place>,
    owners: Vec<Owner>,
    paths: Vec<TextPath>,
}

/// Characters that are shaped together.
struct Run {
    owner: usize,
    shaped: ShapedText,
    /// Its characters.
    chars: std::ops::Range<usize>,
    /// Where it starts, or along the path in `x`.
    x: f32,
    y: f32,
    /// How far the letters are below that because of their baseline.
    down: f32,
    /// The direction of the line and what is added to it, in degrees.
    turn: f32,
    rotate: f32,
    /// How deep it is in text of other directions: odd if it goes to the left.
    level: u8,
    ascent: f32,
    descent: f32,
    size: f32,
}

/// The place of a character that scripts can ask about.
#[derive(Clone, Copy, Debug)]
pub struct TextCell {
    /// The element it is directly in, its text node and the offset there.
    pub owner: NodeId,
    pub spot: (NodeId, u32),
    /// Whether it is longer than one UTF-16 unit.
    pub wide: bool,
    pub start: (f32, f32),
    pub end: (f32, f32),
    /// Nothing beyond the end of a path.
    pub cell: Option<Rect>,
    /// In degrees.
    pub turn: f32,
    pub advance: f32,
    /// Whether it is the first character of its glyphs.
    pub is_first: bool,
}

/// Characters laid out, with the factor for their widths and the space that
/// was put between them.
struct Placed {
    all: Characters,
    runs: Vec<Run>,
    squeeze: f32,
    extra: f32,
}

impl Run {
    /// From along the line to the coordinates of the text element, for
    /// something of a width at a distance from the start.
    fn spot(&self, path: Option<&TextPath>, at: f32, width: f32) -> Option<Matrix> {
        match path {
            None => Some(Matrix::translate(self.x, self.y).then(turned(self.turn)).then(Matrix::translate(at, 0.0))),
            Some(p) => {
                let (x, y, angle) = p.at(self.x + at + width / 2.0)?;
                Some(Matrix::translate(x, y).then(Matrix::rotate(angle)).then(Matrix::translate(-width / 2.0, self.y)))
            }
        }
    }
    /// The same for the letters of a run that is not on a path.
    fn frame(&self) -> Matrix {
        Matrix::translate(self.x, self.y).then(turned(self.turn)).then(Matrix::translate(0.0, self.down)).then(turned(self.rotate))
    }
}

/// Turns by an angle in degrees, exactly if it is a right one.
fn turned(degrees: f32) -> Matrix {
    match degrees {
        0.0 => Matrix::IDENTITY,
        90.0 => Matrix([0.0, 1.0, -1.0, 0.0, 0.0, 0.0]),
        -90.0 => Matrix([0.0, -1.0, 1.0, 0.0, 0.0, 0.0]),
        d => Matrix::rotate(d.to_radians()),
    }
}

/// Whether a character belongs to a script that runs from right to left.
fn is_backwards(c: char) -> bool {
    matches!(c as u32, 0x590..=0x8ff | 0xfb1d..=0xfdff | 0xfe70..=0xfefc | 0x10800..=0x10fff | 0x1e800..=0x1efff)
}

impl Placed {
    /// The places of all characters.
    fn cells(&self) -> Vec<TextCell> {
        let mut out = Vec::new();
        for r in &self.runs {
            let owner = &self.all.owners[r.owner];
            let path = owner.path.map(|i| &self.all.paths[i]);
            // Glyphs that stand for the same characters go together.
            let mut parts: std::collections::BTreeMap<u32, (f32, f32, bool)> = Default::default();
            for g in &r.shaped.glyphs {
                let part = parts.entry(g.at).or_insert((g.x, 0.0, g.upright.is_some()));
                part.0 = part.0.min(g.x);
                part.1 += g.advance;
            }
            let mut offset = 0;
            for k in r.chars.clone() {
                let c = self.all.list[k].0;
                let (at, (x, width, upright)) = match parts.range(..=offset).next_back() {
                    Some((at, p)) => (*at, *p),
                    None => (offset, (0.0, 0.0, false)),
                };
                let first = self.all.list[r.chars.start..].iter().scan(0, |o, c| {
                    *o += c.0.len_utf8() as u32;
                    Some((*o, c.0))
                }).find(|o| o.0 > at).map_or(c, |o| o.1);
                let (x, width) = (x * self.squeeze, (width - self.extra) * self.squeeze);
                let mut cell = TextCell {
                    owner: owner.node,
                    spot: self.all.spots[k],
                    wide: c.len_utf16() > 1,
                    start: (0.0, 0.0),
                    end: (0.0, 0.0),
                    cell: None,
                    turn: 0.0,
                    advance: width,
                    is_first: at == offset,
                };
                if let Some(m) = r.spot(path, x, width) {
                    let back = is_backwards(first);
                    let turn = turned(r.rotate);
                    cell.start = m.apply(if back { width } else { 0.0 }, 0.0);
                    let by = turn.apply(if back { -width } else { width }, 0.0);
                    let (zero, by) = (m.apply(0.0, 0.0), m.apply(by.0, by.1));
                    cell.end = (cell.start.0 + by.0 - zero.0, cell.start.1 + by.1 - zero.1);
                    let line = path.map_or(r.turn, |_| m.0[1].atan2(m.0[0]).to_degrees());
                    cell.turn = line + r.rotate - if upright { 90.0 } else { 0.0 };
                    let m = m.then(Matrix::translate(0.0, r.down)).then(turn);
                    cell.cell = Some(Rect::new(0.0, -r.ascent, width, r.ascent + r.descent).map(&m));
                }
                out.push(cell);
                offset += c.len_utf8() as u32;
            }
        }
        out
    }
}

/// The places of the characters of a `text` element, in its own coordinates.
/// `viewport` is what percentages are of.
pub fn text_cells(doc: &Document, styles: &StyleTree, node: NodeId, viewport: (f32, f32), fonts: &mut FontContext) -> Vec<TextCell> {
    let mut canvas = Canvas::new(1, 1);
    let clip = Clip::new(canvas.bounds());
    let mut r = Renderer::new(doc, styles, node, clip, &mut canvas, viewport, Some(fonts), None);
    r.placed_text(node, 1.0).map_or_else(Vec::new, |p| p.cells())
}

impl Renderer<'_> {
    /// Lays out the characters of a text element.
    fn placed_text(&mut self, n: NodeId, zoom: f32) -> Option<Placed> {
        let e = self.doc.element(n)?;
        let mut all = Characters::default();
        self.collect(n, e, DecorationLines::default(), None, &mut all, 0);
        while all.list.last().is_some_and(|c| c.0 == ' ' && collapses(&all.owners[c.1].style)) {
            all.list.pop();
            all.places.pop();
        }
        if all.list.is_empty() {
            return None;
        }
        let wanted = self.coordinate(e, "textLength").filter(|l| *l > 0.0);
        let mut runs = self.runs(&all, zoom, 0.0);
        let (mut squeeze, mut extra) = (1.0, 0.0);
        if let Some(wanted) = wanted {
            let natural: f32 = runs.iter().map(|r| r.shaped.width).sum();
            if e.seen("lengthAdjust") == Some("spacingAndGlyphs") {
                squeeze = if natural > 0.0 { wanted / natural } else { 1.0 };
            } else if all.list.len() > 1 {
                extra = (wanted - natural) / (all.list.len() - 1) as f32;
                runs = self.runs(&all, zoom, extra);
                if let Some(last) = runs.last_mut() {
                    last.shaped.width -= extra;
                }
            }
        }
        place(&mut runs, &all, squeeze);
        Some(Placed { all, runs, squeeze, extra })
    }

    pub(super) fn text(&mut self, n: NodeId, m: &Matrix) {
        let zoom = m.mean_scale().max(1e-6);
        let Some(placed) = self.placed_text(n, zoom) else { return };
        let Placed { all, runs, squeeze, .. } = &placed;
        let squeeze = *squeeze;
        let mut bounds: Option<Rect> = None;
        let drawn: Vec<_> = runs.iter().map(|r| self.letters(r, all, squeeze, zoom)).collect();
        for (r, _) in runs.iter().zip(&drawn) {
            let b = Rect::new(0.0, -r.ascent, r.shaped.width * squeeze, r.ascent + r.descent).map(&r.frame());
            bounds = Some(bounds.map_or(b, |a| Rect {
                x0: a.x0.min(b.x0),
                y0: a.y0.min(b.y0),
                x1: a.x1.max(b.x1),
                y1: a.y1.max(b.y1),
            }));
        }
        let bounds = bounds.unwrap_or_default();
        if let Mode::Boxes(l) = &mut self.mode {
            // The parts of the text, and all that they are in.
            let first = l.len();
            for r in placed.cells() {
                let Some(cell) = r.cell.map(|c| c.map(m)) else { continue };
                let mut at = Some(r.owner);
                while let Some(k) = at.filter(|&k| k != n) {
                    match l[first..].iter_mut().find(|b| b.0 == k) {
                        Some(b) => b.1 = super::refs::unite(Some(b.1), cell),
                        None => l.push((k, cell)),
                    }
                    at = self.doc.parent(k);
                }
            }
            return;
        }
        for (r, shape) in runs.iter().zip(&drawn) {
            let owner = &all.owners[r.owner];
            let style = owner.style.clone();
            self.current = owner.node;
            let t = &style.text;
            let empty = t.fill == SvgPaint::None && t.stroke == SvgPaint::None;
            if empty && t.pointer_events.is_painted() && matches!(self.mode, Mode::Probe(..)) {
                continue;
            }
            if self.reachable(&style) && owner.path.is_none() {
                // The pointer finds the cells of characters, not their shapes.
                let Mode::Probe(x, y, _) = self.mode else { continue };
                let cell = Rect::new(0.0, -r.ascent, r.shaped.width * squeeze, r.ascent + r.descent);
                if m.then(r.frame()).invert().map(|i| i.apply(x, y)).is_some_and(|(x, y)| cell.contains(x, y)) {
                    self.found();
                }
            } else if !shape.lines.is_empty() {
                self.fill_and_stroke(shape, &bounds, &style, 1.0, m, true);
            }
        }
    }

    /// Gathers the characters below an element, with white space collapsed
    /// and the lists of positions handed out. Inner elements win.
    fn collect(&self, n: NodeId, e: &Element, lines: DecorationLines, path: Option<usize>, all: &mut Characters, depth: usize) {
        let Some(style) = self.style(n) else { return };
        if style.display == Display::None || depth > MAX_DEPTH {
            return;
        }
        let own = style.text_decoration;
        let lines = DecorationLines {
            underline: lines.underline || own.underline,
            overline: lines.overline || own.overline,
            line_through: lines.line_through || own.line_through,
        };
        let mut path = path;
        if e.name == "textPath" {
            let Some(p) = self.text_path(e) else { return };
            path = Some(all.paths.len());
            all.paths.push(p);
        }
        let (owner, from) = (all.owners.len(), all.list.len());
        let size = style.text.font_size;
        let collapse = collapses(&style);
        all.owners.push(Owner { node: n, style, lines, path });
        for &c in self.doc.children(n) {
            let n = c;
            match &self.doc.node(c).data {
                NodeData::Text(t) => {
                    let mut offset = 0;
                    for c in t.chars() {
                        let spot = (n, offset);
                        offset += c.len_utf16() as u32;
                        let c = if matches!(c, '\t' | '\n' | '\r' | '\x0c') { ' ' } else { c };
                        if c != ' ' || !collapse || all.list.last().is_some_and(|l| l.0 != ' ') {
                            all.list.push((c, owner));
                            all.spots.push((spot.0, spot.1));
                            all.places.push(Place::default());
                        }
                    }
                }
                NodeData::Element(i) if matches!(i.name.as_str(), "tspan" | "a" | "textPath") => {
                    self.collect(c, i, lines, path, all, depth + 1);
                }
                _ => {}
            }
        }
        let places = &mut all.places[from..];
        let (w, h) = self.viewport;
        type Field = fn(&mut Place) -> &mut Option<f32>;
        let lists: [(&str, f32, Field); 4] =
            [("x", w, |p| &mut p.x), ("y", h, |p| &mut p.y), ("dx", w, |p| &mut p.dx), ("dy", h, |p| &mut p.dy)];
        for (name, basis, field) in lists {
            let Some(v) = e.seen(name).filter(|_| e.name != "a" && e.name != "textPath") else { continue };
            for (p, v) in places.iter_mut().zip(lengths(v, basis, size)) {
                field(p).get_or_insert(v);
            }
        }
        let turns = e.seen("rotate").map(numbers).unwrap_or_default();
        for (i, p) in places.iter_mut().enumerate() {
            if let Some(&r) = turns.get(i).or(turns.last()) {
                p.rotate.get_or_insert(r);
            }
        }
    }

    fn text_path(&self, e: &Element) -> Option<TextPath> {
        let mut o = Outline::new(0.05);
        let mut wanted = None;
        // Its own path comes before that of another element.
        if let Some(d) = e.seen("path") {
            o.path_data(d);
        }
        if o.lines.is_empty() {
            let n = self.find(href(e)?)?;
            let target = self.doc.element(n)?;
            wanted = target.seen("pathLength").and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| *v > 0.0);
            let style = self.styles.get(n).filter(|s| s.is_transformed());
            let m = match style {
                Some(s) => crate::transform_matrix(s, Rect::new(0.0, 0.0, self.viewport.0, self.viewport.1)),
                None => super::transform(target.seen("transform").unwrap_or("")),
            };
            o = self.shape_of(n, target)?;
            o.lines.iter_mut().flat_map(|l| &mut l.points).for_each(|p| *p = m.apply(p.0, p.1));
        }
        let mut points: Vec<_> = Vec::new();
        for l in o.lines {
            points.extend(l.points.iter().copied());
            points.extend(l.points.first().filter(|_| l.closed));
        }
        if e.seen("side") == Some("right") {
            points.reverse();
        }
        if points.len() < 2 {
            return None;
        }
        let total: f32 = points.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum();
        let offset = e.seen("startOffset").unwrap_or("0").trim();
        let offset = match offset.strip_suffix('%') {
            Some(p) => p.parse::<f32>().unwrap_or(0.0) / 100.0 * total,
            None => length(offset).unwrap_or(0.0) * wanted.map_or(1.0, |w| total / w),
        };
        Some(TextPath { points, offset })
    }

    /// Shapes the text, at the size it has on the screen.
    fn runs(&mut self, all: &Characters, zoom: f32, spacing: f32) -> Vec<Run> {
        let mut runs = Vec::new();
        let Some(fonts) = self.fonts.as_deref_mut() else { return runs };
        let whole: String = all.list.iter().map(|c| c.0).collect();
        let rtl = all.owners.first().is_some_and(|o| o.style.text.rtl);
        let found = rustium_layout::text_levels(&whole, rtl);
        let mut levels = Vec::with_capacity(all.list.len());
        let mut at = 0;
        for c in &all.list {
            let s = &all.owners[c.1].style;
            let forced = matches!(s.unicode_bidi, UnicodeBidi::Override | UnicodeBidi::IsolateOverride).then_some(s.text.rtl as u8);
            levels.push(forced.or(found.as_ref().map(|l| l[at])).unwrap_or(0));
            at += c.0.len_utf8();
        }
        let mut from = 0;
        while from < all.list.len() {
            let owner = all.list[from].1;
            let place = &all.places[from];
            let mut to = from + 1;
            while to < all.list.len() && all.list[to].1 == owner && place.rotate.is_none() && levels[to] == levels[from] {
                let p = &all.places[to];
                if p.x.is_some() || p.y.is_some() || p.dx.is_some() || p.dy.is_some() || p.rotate.is_some() {
                    break;
                }
                to += 1;
            }
            let text: String = all.list[from..to].iter().map(|c| c.0).collect();
            let style = &all.owners[owner].style;
            let mut s = (*style.text).clone();
            s.font_size *= zoom;
            let size = all.owners[owner].style.text.font_size;
            s.letter_spacing = rustium_css::values::Lp::px((s.letter_spacing.resolve(size) + spacing) * zoom);
            s.word_spacing = rustium_css::values::Lp::px(s.word_spacing.resolve(size) * zoom);
            let known = (found.is_some() || levels[from] % 2 == 1).then_some(levels[from] % 2 == 1);
            let mut shaped = fonts.shape_run_to(&text, &s, known);
            shaped.width /= zoom;
            for g in &mut shaped.glyphs {
                (g.x, g.y, g.size) = (g.x / zoom, g.y / zoom, g.size / zoom);
            }
            let turn = if all.owners[owner].path.is_some() {
                0.0
            } else {
                match style.text.writing_mode {
                    WritingMode::HorizontalTb => 0.0,
                    WritingMode::SidewaysLr => -90.0,
                    _ => 90.0,
                }
            };
            let on_side = turn != 0.0;
            let f = fonts.metrics(&s);
            let (ascent, descent) = (f.ascent / zoom, f.descent / zoom);
            let down = match keyword(style, "dominant-baseline") {
                "middle" => f.x_height / zoom / 2.0,
                "central" => (ascent - descent) / 2.0,
                "hanging" => ascent * 0.8,
                "mathematical" => ascent * 0.5,
                "text-before-edge" | "text-top" => ascent,
                "text-after-edge" | "text-bottom" | "ideographic" => -descent,
                _ if on_side && style.text.is_central() => (ascent - descent) / 2.0,
                _ => 0.0,
            };
            // The place itself follows once all widths are known.
            runs.push(Run {
                owner,
                shaped,
                chars: from..to,
                x: 0.0,
                y: 0.0,
                down,
                turn,
                rotate: place.rotate.unwrap_or(0.0),
                level: levels[from],
                ascent,
                descent,
                size: style.text.font_size,
            });
            from = to;
        }
        runs
    }

    /// The outlines of a run's glyphs and the lines that decorate it.
    fn letters(&self, r: &Run, all: &Characters, squeeze: f32, zoom: f32) -> Outline {
        let mut out = Outline::new(1.0 / zoom);
        let Some(fonts) = self.fonts.as_deref() else { return out };
        let owner = &all.owners[r.owner];
        let path = owner.path.map(|i| &all.paths[i]);
        for (i, g) in r.shaped.glyphs.iter().enumerate() {
            let next = r.shaped.glyphs.get(i + 1).map_or(r.shaped.width, |n| n.x);
            let Some(m) = r.spot(path, g.x * squeeze, (next - g.x) * squeeze) else { continue };
            let m = m.then(turned(r.rotate));
            let m = match g.upright {
                Some((side, down)) => m.then(Matrix::translate(down / zoom, 0.0)).then(turned(-90.0)).then(Matrix::translate(side / zoom, 0.0)),
                None => m.then(Matrix::translate(0.0, r.down)),
            };
            let (glyph, k) = crate::glyph_path(fonts, g.face, g.id, g.size, zoom);
            let m = m.then(Matrix::translate(0.0, g.y)).then(Matrix::scale(k * squeeze, -k));
            out.lines.extend(glyph.polygons.into_iter().map(|p| Line {
                points: p.into_iter().map(|(x, y)| m.apply(x, y)).collect(),
                closed: true,
            }));
        }
        if path.is_none() {
            let thickness = r.size / 10.0;
            let frame = r.frame();
            let mut line = |on: bool, y: f32| {
                if on {
                    let (x0, x1) = (0.0, r.shaped.width * squeeze);
                    // Clockwise on the screen, as the outer contours of glyphs.
                    let points = [(x0, y), (x1, y), (x1, y + thickness), (x0, y + thickness)].map(|p| frame.apply(p.0, p.1)).to_vec();
                    out.lines.push(Line { points, closed: true });
                }
            };
            line(owner.lines.underline, r.size * 0.1);
            line(owner.lines.overline, -r.ascent);
            line(owner.lines.line_through, -r.size * 0.28);
        }
        out
    }
}

impl TextPath {
    /// The point at a distance from the start, and the direction there.
    fn at(&self, mut d: f32) -> Option<(f32, f32, f32)> {
        if d < 0.0 {
            return None;
        }
        for w in self.points.windows(2) {
            let (dx, dy) = (w[1].0 - w[0].0, w[1].1 - w[0].1);
            let l = dx.hypot(dy);
            if d <= l && l > 0.0 {
                return Some((w[0].0 + dx * d / l, w[0].1 + dy * d / l, dy.atan2(dx)));
            }
            d -= l;
        }
        None
    }
}

/// Moves the runs to their places. Each absolute position starts a chunk,
/// which `text-anchor` moves as a whole.
fn place(runs: &mut [Run], all: &Characters, squeeze: f32) {
    let (mut x, mut y) = (0.0, 0.0);
    let (mut chunk, mut path) = (0, None);
    // The direction in which the text goes on.
    let along = |r: &Run| match r.turn {
        t if t > 0.0 => (0.0, 1.0),
        t if t < 0.0 => (0.0, -1.0),
        _ => (1.0, 0.0),
    };
    let align = |chunk: &mut [Run], end: (f32, f32)| {
        let Some(first) = chunk.first() else { return };
        let (start, owner, way) = ((first.x, first.y), first.owner, along(first));
        if chunk.iter().any(|r| r.level != 0) && all.owners[first.owner].path.is_none() {
            // Text that goes to the left changes the order on the page.
            let down = first.turn != 0.0;
            let gap = |r: &Run| {
                let p = &all.places[r.chars.start];
                if down { p.dy } else { p.dx }.unwrap_or(0.0)
            };
            let sign = if first.turn < 0.0 { -1.0 } else { 1.0 };
            let mut at = if down { first.y } else { first.x } - gap(first);
            for i in rustium_layout::visual_order(&chunk.iter().map(|r| r.level).collect::<Vec<_>>()) {
                let r = &mut chunk[i];
                at += gap(r);
                *if down { &mut r.y } else { &mut r.x } = at;
                at += r.shaped.width * squeeze * sign;
            }
        }
        let s = &all.owners[owner].style;
        let width = (end.0 - start.0) * way.0 + (end.1 - start.1) * way.1;
        let left = match (keyword(s, "text-anchor"), s.text.rtl) {
            ("middle", _) => width / 2.0,
            ("end", false) | ("" | "start", true) => width,
            _ => return,
        };
        chunk.iter_mut().for_each(|r| (r.x, r.y) = (r.x - left * way.0, r.y - left * way.1));
    };
    for i in 0..runs.len() {
        let p = all.places[runs[i].chars.start];
        let on = all.owners[runs[i].owner].path;
        if p.x.is_some() || p.y.is_some() || on != path {
            align(&mut runs[chunk..i], (x, y));
            chunk = i;
        }
        if on != path {
            path = on;
            if let Some(p) = on {
                (x, y) = (all.paths[p].offset, 0.0);
            }
        }
        x = p.x.unwrap_or(x) + p.dx.unwrap_or(0.0);
        y = p.y.unwrap_or(y) + p.dy.unwrap_or(0.0);
        let r = &mut runs[i];
        (r.x, r.y) = (x, y);
        let (way, width) = (along(r), r.shaped.width * squeeze);
        (x, y) = (x + width * way.0, y + width * way.1);
    }
    align(&mut runs[chunk..], (x, y));
}

fn collapses(s: &ComputedStyle) -> bool {
    !s.text.white_space.keeps_spaces()
}

/// A list of lengths, with percentages and font-relative units.
fn lengths(list: &str, basis: f32, size: f32) -> impl Iterator<Item = f32> + '_ {
    list.split([' ', ',', '\t', '\n', '\r']).filter(|s| !s.is_empty()).map_while(move |s| {
        let number = |s: &str| s.parse::<f32>().ok();
        if let Some(p) = s.strip_suffix('%') {
            return number(p).map(|p| p / 100.0 * basis);
        }
        if let Some(v) = s.strip_suffix("em").filter(|v| !v.ends_with('r')) {
            return number(v).map(|v| v * size);
        }
        length(s)
    })
}
