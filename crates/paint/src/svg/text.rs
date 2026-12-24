//! Text in SVG (SVG 2 §11): `text`, `tspan` and `textPath`. Runs of
//! characters are shaped as usual and then placed one by one.

use super::{href, keyword, length, numbers, Line, Outline, Renderer, MAX_DEPTH};
use super::refs::Mode;
use crate::canvas::{Matrix, Rect};
use rustium_css::style::{ComputedStyle, SvgPaint, DecorationLines, Display};
use rustium_dom::{Element, NodeData, NodeId};
use rustium_layout::ShapedText;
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
    places: Vec<Place>,
    owners: Vec<Owner>,
    paths: Vec<TextPath>,
}

/// Characters that are shaped together.
struct Run {
    owner: usize,
    shaped: ShapedText,
    /// Where it starts: on the baseline, or along the path in `x`.
    x: f32,
    y: f32,
    rotate: f32,
    ascent: f32,
    descent: f32,
    size: f32,
}

impl Renderer<'_> {
    pub(super) fn text(&mut self, n: NodeId, m: &Matrix) {
        let Some(e) = self.doc.element(n) else { return };
        let mut all = Characters::default();
        self.collect(n, e, DecorationLines::default(), None, &mut all, 0);
        while all.list.last().is_some_and(|c| c.0 == ' ' && collapses(&all.owners[c.1].style)) {
            all.list.pop();
            all.places.pop();
        }
        if all.list.is_empty() {
            return;
        }
        let zoom = m.mean_scale().max(1e-6);
        let wanted = self.coordinate(e, "textLength").filter(|l| *l > 0.0);
        let mut runs = self.runs(&all, zoom, 0.0);
        let mut squeeze = 1.0;
        if let Some(wanted) = wanted {
            let natural: f32 = runs.iter().map(|r| r.shaped.width).sum();
            if e.attr("lengthAdjust") == Some("spacingAndGlyphs") {
                squeeze = if natural > 0.0 { wanted / natural } else { 1.0 };
            } else if all.list.len() > 1 {
                let extra = (wanted - natural) / (all.list.len() - 1) as f32;
                runs = self.runs(&all, zoom, extra);
                if let Some(last) = runs.last_mut() {
                    last.shaped.width -= extra;
                }
            }
        }
        place(&mut runs, &all, squeeze);
        let mut bounds: Option<Rect> = None;
        let drawn: Vec<_> = runs.iter().map(|r| self.letters(r, &all, squeeze, zoom)).collect();
        for (r, _) in runs.iter().zip(&drawn) {
            let w = r.shaped.width * squeeze;
            let b = Rect { x0: r.x, y0: r.y - r.ascent, x1: r.x + w, y1: r.y + r.descent };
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
            for r in &runs {
                let turn = Matrix::translate(r.x, r.y).then(Matrix::rotate(r.rotate.to_radians()));
                let cell = Rect::new(0.0, -r.ascent, r.shaped.width * squeeze, r.ascent + r.descent).map(&m.then(turn));
                let mut at = Some(all.owners[r.owner].node);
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
                let turn = Matrix::translate(r.x, r.y).then(Matrix::rotate(r.rotate.to_radians()));
                let cell = Rect::new(0.0, -r.ascent, r.shaped.width * squeeze, r.ascent + r.descent);
                if m.then(turn).invert().map(|i| i.apply(x, y)).is_some_and(|(x, y)| cell.contains(x, y)) {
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
            match &self.doc.node(c).data {
                NodeData::Text(t) => {
                    for c in t.chars() {
                        let c = if matches!(c, '\t' | '\n' | '\r' | '\x0c') { ' ' } else { c };
                        if c != ' ' || !collapse || all.list.last().is_some_and(|l| l.0 != ' ') {
                            all.list.push((c, owner));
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
            let Some(v) = e.attr(name).filter(|_| e.name != "a" && e.name != "textPath") else { continue };
            for (p, v) in places.iter_mut().zip(lengths(v, basis, size)) {
                field(p).get_or_insert(v);
            }
        }
        let turns = e.attr("rotate").map(numbers).unwrap_or_default();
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
        if let Some(d) = e.attr("path") {
            o.path_data(d);
        }
        if o.lines.is_empty() {
            let n = self.find(href(e)?)?;
            let target = self.doc.element(n)?;
            wanted = target.attr("pathLength").and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| *v > 0.0);
            let style = self.styles.get(n).filter(|s| s.is_transformed());
            let m = match style {
                Some(s) => crate::transform_matrix(s, Rect::new(0.0, 0.0, self.viewport.0, self.viewport.1)),
                None => super::transform(target.attr("transform").unwrap_or("")),
            };
            o = self.shape_of(n, target)?;
            o.lines.iter_mut().flat_map(|l| &mut l.points).for_each(|p| *p = m.apply(p.0, p.1));
        }
        let mut points: Vec<_> = Vec::new();
        for l in o.lines {
            points.extend(l.points.iter().copied());
            points.extend(l.points.first().filter(|_| l.closed));
        }
        if e.attr("side") == Some("right") {
            points.reverse();
        }
        if points.len() < 2 {
            return None;
        }
        let total: f32 = points.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum();
        let offset = e.attr("startOffset").unwrap_or("0").trim();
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
        let mut from = 0;
        while from < all.list.len() {
            let owner = all.list[from].1;
            let place = &all.places[from];
            let mut to = from + 1;
            while to < all.list.len() && all.list[to].1 == owner && place.rotate.is_none() {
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
            let mut shaped = fonts.shape(&text, &s);
            shaped.width /= zoom;
            for g in &mut shaped.glyphs {
                (g.x, g.y, g.size) = (g.x / zoom, g.y / zoom, g.size / zoom);
            }
            let f = fonts.metrics(&s);
            let (ascent, descent) = (f.ascent / zoom, f.descent / zoom);
            let down = match keyword(style, "dominant-baseline") {
                "middle" => f.x_height / zoom / 2.0,
                "central" => (ascent - descent) / 2.0,
                "hanging" => ascent * 0.8,
                "mathematical" => ascent * 0.5,
                "text-before-edge" | "text-top" => ascent,
                "text-after-edge" | "text-bottom" | "ideographic" => -descent,
                _ => 0.0,
            };
            // The place itself follows once all widths are known.
            runs.push(Run {
                owner,
                shaped,
                x: from as f32,
                y: down,
                rotate: place.rotate.unwrap_or(0.0),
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
            let half = (next - g.x) * squeeze / 2.0;
            let mut m = match path {
                None => Matrix::translate(r.x + g.x * squeeze, r.y),
                Some(p) => {
                    let Some((x, y, angle)) = p.at(r.x + g.x * squeeze + half) else { continue };
                    Matrix::translate(x, y).then(Matrix::rotate(angle)).then(Matrix::translate(-half, r.y))
                }
            };
            if r.rotate != 0.0 {
                m = m.then(Matrix::rotate(r.rotate.to_radians()));
            }
            let (glyph, k) = crate::glyph_path(fonts, g.face, g.id, g.size, zoom);
            let m = m.then(Matrix::translate(0.0, g.y)).then(Matrix::scale(k * squeeze, -k));
            out.lines.extend(glyph.polygons.into_iter().map(|p| Line {
                points: p.into_iter().map(|(x, y)| m.apply(x, y)).collect(),
                closed: true,
            }));
        }
        if path.is_none() {
            let thickness = r.size / 10.0;
            let mut line = |on: bool, y: f32| {
                if on {
                    let (x0, x1) = (r.x, r.x + r.shaped.width * squeeze);
                    // Clockwise on the screen, as the outer contours of glyphs.
                    let points = vec![(x0, y), (x1, y), (x1, y + thickness), (x0, y + thickness)];
                    out.lines.push(Line { points, closed: true });
                }
            };
            line(owner.lines.underline, r.y + r.size * 0.1);
            line(owner.lines.overline, r.y - r.ascent);
            line(owner.lines.line_through, r.y - r.size * 0.28);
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
    let align = |chunk: &mut [Run], end: f32| {
        let Some(first) = chunk.first() else { return };
        let s = &all.owners[first.owner].style;
        let width = end - first.x;
        let left = match (keyword(s, "text-anchor"), s.text.rtl) {
            ("middle", _) => width / 2.0,
            ("end", false) | ("" | "start", true) => width,
            _ => return,
        };
        chunk.iter_mut().for_each(|r| r.x -= left);
    };
    for i in 0..runs.len() {
        let p = all.places[runs[i].x as usize];
        let on = all.owners[runs[i].owner].path;
        if p.x.is_some() || p.y.is_some() || on != path {
            align(&mut runs[chunk..i], x);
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
        r.x = x;
        r.y += y;
        x += r.shaped.width * squeeze;
    }
    align(&mut runs[chunk..], x);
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
