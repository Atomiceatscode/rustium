//! A static SVG renderer: shapes, paths, text, groups, `use`, strokes and
//! gradients, patterns, clip paths, masks and filters.

mod filter;
mod noise;
mod refs;
mod text;

pub use refs::{clip_reference, Outside};

use crate::bitmap::{Bitmap, GradientPaint, GradientShape};
use crate::canvas::{premultiply, Bounds, Canvas, Clip, Mask, Matrix, Path, PathBuilder, Rect};
use refs::Mode;
use rustium_css::style::{ColorStop, ComputedStyle, SvgPaint};
use rustium_css::tokenizer::Token;
use rustium_css::values::{Cursor, Units};
use rustium_css::{Color, MatchContext, NoFonts, StyleTree, Stylesheet, Stylist, Viewport};
use rustium_dom::{Document, Element, NodeId};
use rustium_layout::FontContext;
use std::cell::RefCell;
use std::rc::Rc;

struct Renderer<'a> {
    doc: &'a Document,
    styles: &'a StyleTree,
    root: NodeId,
    clip: &'a Clip,
    canvas: &'a mut Canvas,
    /// Size of the innermost viewport, for percentages.
    viewport: (f32, f32),
    /// Without fonts, text is left out.
    fonts: Option<&'a mut FontContext>,
    mode: Mode,
    /// Patterns within patterns.
    nesting: usize,
}

thread_local! {
    /// For images, which are decoded on threads of their own. Looking for the
    /// installed fonts takes time, so it waits for the first image with text.
    static FONTS: RefCell<Option<FontContext>> = const { RefCell::new(None) };
}

/// Guards against `use` cycles and runaway nesting.
const MAX_DEPTH: usize = 64;

/// Draws an `<svg>` element into a content box.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    doc: &Document,
    styles: &StyleTree,
    node: NodeId,
    content: &Rect,
    m: &Matrix,
    clip: &Clip,
    canvas: &mut Canvas,
    fonts: Option<&mut FontContext>,
) {
    let mut r = Renderer { doc, styles, root: node, clip, canvas, viewport: (content.w(), content.h()), fonts, mode: Mode::Draw, nesting: 0 };
    r.viewport_element(node, content, m, 0);
}

/// Rasterises a standalone SVG document at a resolution of at least
/// `min_pixels` along its longer side.
pub fn render_document(source: &str, min_pixels: f32) -> Option<Bitmap> {
    let doc = rustium_html::parse(source, false);
    let root = doc.descendants(Document::ROOT).find(|&n| doc.element(n).is_some_and(|e| e.name == "svg"))?;
    let sheets: Vec<_> = doc
        .descendants(root)
        .filter(|&n| doc.element(n).is_some_and(|e| e.name == "style"))
        .map(|n| Rc::new(Stylesheet::parse(&doc.text_content(n))))
        .collect();
    let e = doc.element(root)?;
    let view = e.attr("viewBox").map(numbers).filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0);
    let dimension = |name| e.attr(name).filter(|v| !v.trim_end().ends_with('%')).and_then(length);
    let (w, h) = match (dimension("width"), dimension("height"), &view) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some(v)) => (w, w * v[3] / v[2]),
        (None, Some(h), Some(v)) => (h * v[2] / v[3], h),
        (None, None, Some(v)) => (v[2], v[3]),
        (w, h, None) => (w.unwrap_or(300.0), h.unwrap_or(150.0)),
    };
    if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()) {
        return None;
    }
    let vp = Viewport { width: w, height: h, scale: 1.0, dark: false };
    let styles = Stylist::new(&sheets, vp, false).style_document(&doc, &MatchContext::default(), &NoFonts, None);
    let k = (min_pixels / w.max(h)).max(1.0).min(4096.0 / w.max(h));
    let (pw, ph) = ((w * k).ceil().max(1.0), (h * k).ceil().max(1.0));
    let mut canvas = Canvas::new(pw as i32, ph as i32);
    let clip = Clip::new(Bounds { x0: 0, y0: 0, x1: pw as i32, y1: ph as i32 });
    let content = Rect::new(0.0, 0.0, w, h);
    let m = Matrix::scale(pw / w, ph / h);
    if doc.descendants(root).any(|n| doc.element(n).is_some_and(|e| e.name == "text")) {
        FONTS.with_borrow_mut(|f| {
            draw(&doc, &styles, root, &content, &m, &clip, &mut canvas, Some(f.get_or_insert_with(FontContext::new)));
        });
    } else {
        draw(&doc, &styles, root, &content, &m, &clip, &mut canvas, None);
    }
    Some(Bitmap { width: pw as u32, height: ph as u32, size: (w, h), pixels: canvas.pixels })
}

/// Scans a list of numbers in SVG's compact notation.
struct Scanner<'a>(&'a [u8]);

impl Scanner<'_> {
    fn skip_separators(&mut self) {
        while let [b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b',', rest @ ..] = self.0 {
            self.0 = rest;
        }
    }
    fn number(&mut self) -> Option<f32> {
        self.skip_separators();
        let s = self.0;
        let digits = |mut i: usize| {
            while s.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            i
        };
        let start = matches!(s.first(), Some(b'+' | b'-')) as usize;
        let mut i = digits(start);
        let mut any = i > start;
        if s.get(i) == Some(&b'.') {
            let end = digits(i + 1);
            any |= end > i + 1;
            i = end;
        }
        if !any {
            return None;
        }
        if matches!(s.get(i), Some(b'e' | b'E')) {
            let sign = matches!(s.get(i + 1), Some(b'+' | b'-')) as usize;
            let end = digits(i + 1 + sign);
            if end > i + 1 + sign {
                i = end;
            }
        }
        self.0 = &s[i..];
        std::str::from_utf8(&s[..i]).ok()?.parse().ok()
    }
    /// Arc flags may be written without separators.
    fn flag(&mut self) -> Option<bool> {
        self.skip_separators();
        let (&f, rest) = self.0.split_first()?;
        self.0 = rest;
        match f {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    }
}

fn numbers(s: &str) -> Vec<f32> {
    let mut sc = Scanner(s.as_bytes());
    std::iter::from_fn(|| sc.number()).collect()
}

/// An absolute length; unitless numbers are pixels.
fn length(s: &str) -> Option<f32> {
    let s = s.trim();
    let mut sc = Scanner(s.as_bytes());
    let v = sc.number()?;
    let unit = &s[s.len() - sc.0.len()..];
    Some(match unit.trim() {
        "" | "px" => v,
        "pt" => v * 4.0 / 3.0,
        "pc" => v * 16.0,
        "in" => v * 96.0,
        "cm" => v * 96.0 / 2.54,
        "mm" => v * 96.0 / 25.4,
        "em" | "rem" => v * 16.0,
        "ex" => v * 8.0,
        _ => return None,
    })
}

fn transform(s: &str) -> Matrix {
    let mut m = Matrix::IDENTITY;
    for part in s.split(')') {
        let Some((name, args)) = part.split_once('(') else { continue };
        let a = numbers(args);
        let at = |i: usize| a.get(i).copied();
        let x = at(0).unwrap_or(0.0);
        m = m.then(match name.trim_matches([' ', ',', '\n', '\t', '\r']) {
            "translate" => Matrix::translate(x, at(1).unwrap_or(0.0)),
            "scale" => Matrix::scale(x, at(1).unwrap_or(x)),
            "rotate" => {
                let (cx, cy) = (at(1).unwrap_or(0.0), at(2).unwrap_or(0.0));
                Matrix::translate(cx, cy).then(Matrix::rotate(x.to_radians())).then(Matrix::translate(-cx, -cy))
            }
            "skewX" => Matrix([1.0, 0.0, x.to_radians().tan(), 1.0, 0.0, 0.0]),
            "skewY" => Matrix([1.0, x.to_radians().tan(), 0.0, 1.0, 0.0, 0.0]),
            "matrix" if a.len() >= 6 => Matrix([a[0], a[1], a[2], a[3], a[4], a[5]]),
            _ => Matrix::IDENTITY,
        });
    }
    m
}

/// A flattened subpath.
#[derive(Clone, Debug)]
pub(crate) struct Line {
    pub points: Vec<(f32, f32)>,
    pub closed: bool,
}

/// How to draw along a line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    pub width: f32,
    pub round_cap: bool,
    pub square_cap: bool,
    pub round_join: bool,
    pub bevel_join: bool,
    pub miter_limit: f32,
}

impl Default for Stroke {
    fn default() -> Stroke {
        Stroke { width: 1.0, round_cap: false, square_cap: false, round_join: false, bevel_join: false, miter_limit: 10.0 }
    }
}

pub(crate) struct Outline {
    pub lines: Vec<Line>,
    pub tolerance: f32,
}

/// The points along the subpaths of path data.
pub fn path_lines(d: &str) -> Vec<Vec<(f32, f32)>> {
    let mut o = Outline { lines: Vec::new(), tolerance: 0.001 };
    o.path_data(d);
    let close = |mut l: Line| {
        if l.closed && l.points.first() != l.points.last() {
            l.points.push(l.points[0]);
        }
        l.points
    };
    o.lines.into_iter().map(close).collect()
}

impl Outline {
    fn builder(&self) -> PathBuilder {
        PathBuilder::new(self.tolerance)
    }
    fn push(&mut self, b: PathBuilder, closed: bool) {
        self.lines.extend(b.finish().polygons.into_iter().map(|points| Line { points, closed }));
    }

    /// Parses path data (SVG 2 §9.3). Errors end the path where they occur.
    pub fn path_data(&mut self, d: &str) {
        let mut s = Scanner(d.as_bytes());
        let mut b = self.builder();
        let (mut start, mut cur) = ((0.0, 0.0), (0.0, 0.0));
        // Previous control point, for the smooth curve commands.
        let mut control: Option<((f32, f32), bool)> = None;
        let mut cmd = b'M';
        let mut open = false;
        loop {
            s.skip_separators();
            let Some(&c) = s.0.first() else { break };
            if c.is_ascii_alphabetic() {
                s.0 = &s.0[1..];
                cmd = c;
                if matches!(c, b'z' | b'Z') {
                    if open {
                        let done = std::mem::replace(&mut b, self.builder());
                        self.push(done, true);
                        open = false;
                    }
                    cur = start;
                    control = None;
                    continue;
                }
            } else if matches!(cmd, b'z' | b'Z') {
                break;
            }
            let rel = cmd.is_ascii_lowercase();
            let base = if rel { cur } else { (0.0, 0.0) };
            let mut point = || Some((s.number()? + base.0, s.number()? + base.1));
            let upper = cmd.to_ascii_uppercase();
            if upper != b'M' && !open {
                b.move_to(cur.0, cur.1);
                open = true;
            }
            let mut next = None;
            let parsed = match upper {
                b'M' => point().map(|p| {
                    let done = std::mem::replace(&mut b, self.builder());
                    self.push(done, false);
                    b.move_to(p.0, p.1);
                    open = true;
                    start = p;
                    cur = p;
                    // Further coordinates are implicit lines.
                    cmd = if rel { b'l' } else { b'L' };
                }),
                b'L' => point().map(|p| {
                    b.line_to(p.0, p.1);
                    cur = p;
                }),
                b'H' => s.number().map(|x| {
                    cur.0 = x + base.0;
                    b.line_to(cur.0, cur.1);
                }),
                b'V' => s.number().map(|y| {
                    cur.1 = y + base.1;
                    b.line_to(cur.0, cur.1);
                }),
                b'C' | b'S' => (|| {
                    let c1 = if upper == b'C' { point()? } else { reflect(control, cur, true) };
                    let (c2, p) = (point()?, point()?);
                    b.cubic_to(c1.0, c1.1, c2.0, c2.1, p.0, p.1);
                    cur = p;
                    next = Some((c2, true));
                    Some(())
                })(),
                b'Q' | b'T' => (|| {
                    let c1 = if upper == b'Q' { point()? } else { reflect(control, cur, false) };
                    let p = point()?;
                    b.quad_to(c1.0, c1.1, p.0, p.1);
                    cur = p;
                    next = Some((c1, false));
                    Some(())
                })(),
                b'A' => (|| {
                    let (rx, ry, angle) = (s.number()?, s.number()?, s.number()?);
                    let (large, sweep) = (s.flag()?, s.flag()?);
                    let p = (s.number()? + base.0, s.number()? + base.1);
                    arc(&mut b, cur, p, rx, ry, angle, large, sweep);
                    cur = p;
                    Some(())
                })(),
                _ => None,
            };
            control = next;
            if parsed.is_none() {
                break;
            }
        }
        self.push(b, false);
    }

    fn polygon(&mut self, points: &[f32], closed: bool) {
        let points: Vec<_> = points.chunks_exact(2).map(|p| (p[0], p[1])).collect();
        if points.len() > 1 {
            self.lines.push(Line { points, closed });
        }
    }

    fn fill(&self, even_odd: bool) -> Path {
        Path { polygons: self.lines.iter().map(|l| l.points.clone()).collect(), even_odd }
    }

    /// The outline of a stroke, as overlapping polygons that all wind the
    /// same way so that their union fills correctly.
    pub fn stroke(&self, s: &Stroke) -> Path {
        let r = s.width / 2.0;
        let mut out = Path::default();
        let mut add = |mut p: Vec<(f32, f32)>| {
            let area: f32 = (0..p.len())
                .map(|i| {
                    let (a, b) = (p[i], p[(i + 1) % p.len()]);
                    a.0 * b.1 - b.0 * a.1
                })
                .sum();
            if area < 0.0 {
                p.reverse();
            }
            out.polygons.push(p);
        };
        let circle = |c: (f32, f32)| {
            let n = (std::f32::consts::TAU * arc_density(r / self.tolerance)).ceil().clamp(8.0, 128.0) as i32;
            (0..n)
                .map(|i| {
                    let (sin, cos) = (i as f32 / n as f32 * std::f32::consts::TAU).sin_cos();
                    (c.0 + r * cos, c.1 + r * sin)
                })
                .collect::<Vec<_>>()
        };
        for l in &self.lines {
            let mut p = l.points.clone();
            p.dedup();
            if l.closed && p.len() > 1 && p[0] == p[p.len() - 1] {
                p.pop();
            }
            if p.len() < 2 {
                if s.round_cap && !p.is_empty() {
                    add(circle(p[0]));
                }
                continue;
            }
            let n = p.len();
            let count = if l.closed { n } else { n - 1 };
            let dir = |i: usize| {
                let (a, b) = (p[i % n], p[(i + 1) % n]);
                let len = (b.0 - a.0).hypot(b.1 - a.1).max(1e-9);
                ((b.0 - a.0) / len, (b.1 - a.1) / len)
            };
            for i in 0..count {
                let (mut a, mut b, d) = (p[i], p[(i + 1) % n], dir(i));
                if s.square_cap && !l.closed {
                    if i == 0 {
                        a = (a.0 - d.0 * r, a.1 - d.1 * r);
                    }
                    if i == count - 1 {
                        b = (b.0 + d.0 * r, b.1 + d.1 * r);
                    }
                }
                let (nx, ny) = (-d.1 * r, d.0 * r);
                add(vec![(a.0 + nx, a.1 + ny), (b.0 + nx, b.1 + ny), (b.0 - nx, b.1 - ny), (a.0 - nx, a.1 - ny)]);
                // Join with the following segment.
                if !l.closed && i == count - 1 {
                    continue;
                }
                let c = p[(i + 1) % n];
                let e = dir((i + 1) % n);
                let cross = d.0 * e.1 - d.1 * e.0;
                let dot = d.0 * e.0 + d.1 * e.1;
                if cross.abs() < 1e-4 && dot > 0.0 {
                    continue;
                }
                if s.round_join {
                    add(circle(c));
                    continue;
                }
                let side = if cross > 0.0 { -1.0 } else { 1.0 };
                let p1 = (c.0 - d.1 * r * side, c.1 + d.0 * r * side);
                let p2 = (c.0 - e.1 * r * side, c.1 + e.0 * r * side);
                // Mitre length over width is 1 / sin(half the join angle).
                let half = ((1.0 + dot) / 2.0).max(0.0).sqrt();
                if !s.bevel_join && half * s.miter_limit > 1.0 {
                    let mid = ((p1.0 + p2.0) / 2.0 - c.0, (p1.1 + p2.1) / 2.0 - c.1);
                    let len = mid.0.hypot(mid.1).max(1e-9);
                    let k = r / half / len;
                    add(vec![c, p1, (c.0 + mid.0 * k, c.1 + mid.1 * k), p2]);
                } else {
                    add(vec![c, p1, p2]);
                }
            }
            if s.round_cap && !l.closed {
                add(circle(p[0]));
                add(circle(p[n - 1]));
            }
        }
        out
    }

    /// The parts of the lines that dashes cover.
    pub fn dashed(&self, pattern: &[f32], offset: f32) -> Outline {
        let total: f32 = pattern.iter().sum();
        let mut out = Outline { lines: Vec::new(), tolerance: self.tolerance };
        if total <= 0.0 {
            out.lines = self.lines.clone();
            return out;
        }
        for l in &self.lines {
            let mut points = l.points.clone();
            if l.closed {
                points.push(points[0]);
            }
            let length: f32 = points.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum();
            if length / total > 100_000.0 {
                out.lines.push(l.clone());
                continue;
            }
            // Find the place in the pattern to start from.
            let period = if pattern.len() % 2 == 1 { total * 2.0 } else { total };
            let (mut i, mut at) = (0, offset.rem_euclid(period));
            while at >= pattern[i % pattern.len()] {
                at -= pattern[i % pattern.len()];
                i += 1;
            }
            let mut left = pattern[i % pattern.len()] - at;
            let mut dash: Vec<(f32, f32)> = if i % 2 == 0 { vec![points[0]] } else { Vec::new() };
            for w in points.windows(2) {
                let (a, b) = (w[0], w[1]);
                let len = (b.0 - a.0).hypot(b.1 - a.1);
                let mut done = 0.0;
                while len - done > left {
                    done += left;
                    let p = (a.0 + (b.0 - a.0) * done / len, a.1 + (b.1 - a.1) * done / len);
                    if i % 2 == 0 {
                        dash.push(p);
                        out.lines.push(Line { points: std::mem::take(&mut dash), closed: false });
                    } else {
                        dash = vec![p];
                    }
                    i += 1;
                    left = pattern[i % pattern.len()].max(1e-4);
                }
                left -= len - done;
                if i % 2 == 0 {
                    dash.push(b);
                }
            }
            if dash.len() > 1 {
                out.lines.push(Line { points: dash, closed: false });
            }
        }
        out
    }

    fn bounds(&self) -> Rect {
        let mut r = Rect { x0: f32::MAX, y0: f32::MAX, x1: f32::MIN, y1: f32::MIN };
        for &(x, y) in self.lines.iter().flat_map(|l| &l.points) {
            r = Rect { x0: r.x0.min(x), y0: r.y0.min(y), x1: r.x1.max(x), y1: r.y1.max(y) };
        }
        r
    }
}

/// The implied first control point of a smooth curve.
fn reflect(control: Option<((f32, f32), bool)>, cur: (f32, f32), cubic: bool) -> (f32, f32) {
    match control {
        Some((c, kind)) if kind == cubic => (2.0 * cur.0 - c.0, 2.0 * cur.1 - c.1),
        _ => cur,
    }
}

/// Line segments per radian that keep an arc within 1/20 of a pixel.
pub(crate) fn arc_density(radius_in_pixels: f32) -> f32 {
    (2.5 * radius_in_pixels).sqrt()
}

/// Adds an elliptical arc, converting from endpoints to a centre
/// (SVG 2 implementation notes, §B.2.4).
#[allow(clippy::too_many_arguments)]
fn arc(b: &mut PathBuilder, from: (f32, f32), to: (f32, f32), rx: f32, ry: f32, angle: f32, large: bool, sweep: bool) {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 || from == to {
        b.line_to(to.0, to.1);
        return;
    }
    let (sin, cos) = angle.to_radians().sin_cos();
    let (dx, dy) = ((from.0 - to.0) / 2.0, (from.1 - to.1) / 2.0);
    let (x1, y1) = (cos * dx + sin * dy, -sin * dx + cos * dy);
    let lambda = (x1 / rx).powi(2) + (y1 / ry).powi(2);
    if lambda > 1.0 {
        rx *= lambda.sqrt();
        ry *= lambda.sqrt();
    }
    let den = (rx * y1).powi(2) + (ry * x1).powi(2);
    let mut k = (((rx * ry).powi(2) - den) / den).max(0.0).sqrt();
    if large == sweep {
        k = -k;
    }
    let (cxp, cyp) = (k * rx * y1 / ry, -k * ry * x1 / rx);
    let cx = cos * cxp - sin * cyp + (from.0 + to.0) / 2.0;
    let cy = sin * cxp + cos * cyp + (from.1 + to.1) / 2.0;
    let start = ((y1 - cyp) / ry).atan2((x1 - cxp) / rx);
    let end = ((-y1 - cyp) / ry).atan2((-x1 - cxp) / rx);
    let mut delta = end - start;
    let tau = std::f32::consts::TAU;
    if sweep && delta < 0.0 {
        delta += tau;
    } else if !sweep && delta > 0.0 {
        delta -= tau;
    }
    let n = (delta.abs() * arc_density(rx.max(ry) / b.tolerance)).ceil().clamp(4.0, 256.0) as i32;
    for i in 1..n {
        let (s, c) = (start + delta * i as f32 / n as f32).sin_cos();
        let (x, y) = (rx * c, ry * s);
        b.line_to(cos * x - sin * y + cx, sin * x + cos * y + cy);
    }
    b.line_to(to.0, to.1);
}

impl Renderer<'_> {
    /// An element that establishes a viewport: `svg` or a used `symbol`.
    fn viewport_element(&mut self, n: NodeId, area: &Rect, m: &Matrix, depth: usize) {
        let Some(e) = self.doc.element(n) else { return };
        let mut m = m.then(Matrix::translate(area.x0, area.y0));
        let saved = self.viewport;
        self.viewport = (area.w(), area.h());
        let view = e.attr("viewBox").map(numbers).filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0);
        if let Some(v) = view {
            let (sx, sy) = (area.w() / v[2], area.h() / v[3]);
            let aspect = e.attr("preserveAspectRatio").unwrap_or("xMidYMid");
            if aspect.trim_start().starts_with("none") {
                m = m.then(Matrix::scale(sx, sy));
            } else {
                let k = if aspect.contains("slice") { sx.max(sy) } else { sx.min(sy) };
                let align = |min: &str, max: &str| {
                    if aspect.contains(min) {
                        0.0
                    } else if aspect.contains(max) {
                        1.0
                    } else {
                        0.5
                    }
                };
                let tx = (area.w() - v[2] * k) * align("xMin", "xMax");
                let ty = (area.h() - v[3] * k) * align("YMin", "YMax");
                m = m.then(Matrix::translate(tx, ty)).then(Matrix::scale(k, k));
            }
            m = m.then(Matrix::translate(-v[0], -v[1]));
            self.viewport = (v[2], v[3]);
        }
        self.children(n, &m, depth);
        self.viewport = saved;
    }

    fn children(&mut self, n: NodeId, m: &Matrix, depth: usize) {
        for &c in self.doc.children(n) {
            self.element(c, m, depth + 1);
        }
    }

    fn coordinate(&self, e: &Element, name: &str) -> Option<f32> {
        let v = e.attr(name)?.trim();
        if let Some(p) = v.strip_suffix('%') {
            let (w, h) = self.viewport;
            let basis = match name {
                "x" | "cx" | "x1" | "x2" | "width" | "rx" => w,
                "r" => ((w * w + h * h) / 2.0).sqrt(),
                _ => h,
            };
            return p.trim().parse::<f32>().ok().map(|p| p / 100.0 * basis);
        }
        length(v)
    }

    fn element(&mut self, n: NodeId, m: &Matrix, depth: usize) {
        let Some(e) = self.doc.element(n) else { return };
        if depth > MAX_DEPTH {
            return;
        }
        // Content of `defs` and `symbol` is styled but only drawn when used.
        let Some(style) = self.styles.get(n).cloned() else { return };
        if style.display == rustium_css::style::Display::None || style.opacity <= 0.0 {
            return;
        }
        // The property takes the place of the attribute.
        let mut m = *m;
        let moved = style.translate.is_some() || style.rotate.is_some() || style.scale.is_some();
        if moved || !style.transform.is_empty() {
            let (w, h) = self.viewport;
            let mut area = Rect::new(0.0, 0.0, w, h);
            let own = |t: &Token| ["fill-box", "content-box", "stroke-box", "border-box"].iter().any(|b| t.is_ident(b));
            if style.raw("transform-box").is_some_and(|v| v.iter().any(own)) {
                area = self.bounding_box(n, &style, depth).unwrap_or(area);
            }
            m = m.then(crate::transform_matrix(&style, area));
        }
        if let Some(t) = e.attr("transform").filter(|_| style.transform.is_empty()) {
            m = m.then(transform(t));
        }
        let drawing = matches!(self.mode, Mode::Draw);
        if drawing && self.has_effects(&style) {
            return self.with_effects(n, &style, &m, depth);
        }
        let first = if let Mode::Stencil(l) = &self.mode { l.len() } else { 0 };
        self.body(n, &style, &m, depth, style.opacity);
        // Shapes that clip can be clipped themselves.
        if let (Mode::Stencil(_), Some(id)) = (&self.mode, clip_reference(&style)) {
            let bounds = self.bounding_box(n, &style, depth).unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0));
            let area = self.clip.bounds;
            let mask = self.clip_mask(id, &bounds, &m, &area, depth + 8);
            if let (Mode::Stencil(l), Some(mask)) = (&mut self.mode, mask) {
                l[first..].iter_mut().for_each(|l| l.multiply(&mask));
            }
        }
    }

    /// Draws an element whose transform and effects are taken care of.
    fn body(&mut self, n: NodeId, style: &ComputedStyle, m: &Matrix, depth: usize, opacity: f32) {
        let Some(e) = self.doc.element(n) else { return };
        let get = |name: &str| self.coordinate(e, name).unwrap_or(0.0);
        let mut shape = Outline { lines: Vec::new(), tolerance: 1.0 / m.mean_scale().max(1e-6) };
        let ellipse = |shape: &mut Outline, cx: f32, cy: f32, rx: f32, ry: f32| {
            if rx > 0.0 && ry > 0.0 {
                let tau = std::f32::consts::TAU;
                let n = (tau * arc_density(rx.max(ry) / shape.tolerance)).ceil().clamp(12.0, 256.0) as i32;
                let point = |i: i32| {
                    let (s, c) = (i as f32 / n as f32 * tau).sin_cos();
                    (cx + rx * c, cy + ry * s)
                };
                let points = (0..n).map(point).collect();
                shape.lines.push(Line { points, closed: true });
            }
        };
        match e.name.as_str() {
            "g" | "a" | "switch" => {
                if opacity < 1.0 && matches!(self.mode, Mode::Draw) {
                    return self.group(n, m, depth, opacity);
                }
                return self.children(n, m, depth);
            }
            "svg" => {
                let (w, h) = self.viewport;
                let area = Rect::new(
                    get("x"),
                    get("y"),
                    self.coordinate(e, "width").unwrap_or(w),
                    self.coordinate(e, "height").unwrap_or(h),
                );
                return self.viewport_element(n, &area, m, depth);
            }
            "use" => {
                let href = e.attrs.iter().find(|a| a.name == "href" || a.name == "xlink:href").map(|a| a.value.as_str());
                let Some(id) = href.and_then(|h| h.strip_prefix('#')) else { return };
                let Some(target) = self.by_id(id) else { return };
                let m = m.then(Matrix::translate(get("x"), get("y")));
                let Some(t) = self.doc.element(target) else { return };
                if t.name == "symbol" || t.name == "svg" {
                    let (w, h) = self.viewport;
                    let (w, h) = (
                        self.coordinate(e, "width").unwrap_or(w),
                        self.coordinate(e, "height").unwrap_or(h),
                    );
                    return self.viewport_element(target, &Rect::new(0.0, 0.0, w, h), &m, depth + 1);
                }
                return self.element(target, &m, depth + 1);
            }
            "text" => return self.text(n, m),
            "path" => shape.path_data(e.attr("d").unwrap_or("")),
            "rect" => {
                let r = Rect::new(get("x"), get("y"), get("width"), get("height"));
                if r.is_empty() {
                    return;
                }
                let (rx, ry) = (self.coordinate(e, "rx"), self.coordinate(e, "ry"));
                let (rx, ry) = (rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0));
                let c = (rx.clamp(0.0, r.w() / 2.0), ry.clamp(0.0, r.h() / 2.0));
                let p = Path::rounded(&r, &[c; 4]);
                shape.lines.extend(p.polygons.into_iter().map(|points| Line { points, closed: true }));
            }
            "circle" => ellipse(&mut shape, get("cx"), get("cy"), get("r"), get("r")),
            "ellipse" => ellipse(&mut shape, get("cx"), get("cy"), get("rx"), get("ry")),
            "line" => shape.polygon(&[get("x1"), get("y1"), get("x2"), get("y2")], false),
            "polyline" => shape.polygon(&numbers(e.attr("points").unwrap_or("")), false),
            "polygon" => shape.polygon(&numbers(e.attr("points").unwrap_or("")), true),
            _ => return,
        }
        if !shape.lines.is_empty() && style.text.visible {
            self.fill_and_stroke(&shape, &shape.bounds(), style, opacity, m, e.name != "line");
        }
    }

    fn fill_and_stroke(&mut self, shape: &Outline, bounds: &Rect, s: &ComputedStyle, opacity: f32, m: &Matrix, fill: bool) {
        let t = &s.text;
        match &mut self.mode {
            Mode::Draw => {}
            Mode::Measure(_) => return self.mode.measure(bounds.map(m)),
            Mode::Stencil(l) => {
                let even_odd = s.raw("clip-rule").is_some_and(|v| v.iter().any(|t| t.is_ident("evenodd")));
                l.push(Mask::from_path(&shape.fill(even_odd), m, &self.clip.bounds));
                return;
            }
        }
        if fill {
            let path = shape.fill(t.fill_even_odd);
            self.paint(&path, bounds, &t.fill, t.fill_opacity * opacity, t.color, m);
        }
        if t.stroke != SvgPaint::None && t.stroke_width > 0.0 {
            let line = Stroke {
                width: t.stroke_width,
                round_cap: t.stroke_round_cap,
                square_cap: t.stroke_square_cap,
                round_join: t.stroke_round_join,
                miter_limit: self.lengths(s, "stroke-miterlimit").first().copied().unwrap_or(4.0),
                ..Stroke::default()
            };
            let dashes = self.lengths(s, "stroke-dasharray");
            let path = if dashes.iter().sum::<f32>() > 0.0 && dashes.iter().all(|&d| d >= 0.0) {
                let offset = self.lengths(s, "stroke-dashoffset").first().copied().unwrap_or(0.0);
                shape.dashed(&dashes, offset).stroke(&line)
            } else {
                shape.stroke(&line)
            };
            self.paint(&path, bounds, &t.stroke, t.stroke_opacity * opacity, t.color, m);
        }
    }

    fn group(&mut self, n: NodeId, m: &Matrix, depth: usize, opacity: f32) {
        let b = self.clip.bounds.intersect(&self.canvas.bounds());
        if b.is_empty() {
            return;
        }
        let mut layer = Canvas::layer(&b);
        let clip = self.clip;
        self.onto(&mut layer, clip, Mode::Draw).children(n, m, depth);
        self.canvas.draw_layer(&layer, opacity);
    }

    fn by_id(&self, id: &str) -> Option<NodeId> {
        let find = |root| self.doc.descendants(root).find(|&n| self.doc.attr(n, "id") == Some(id));
        find(self.root).or_else(|| find(self.doc.page))
    }

    /// The numbers and lengths of a property without a field of its own.
    fn lengths(&self, s: &ComputedStyle, name: &str) -> Vec<f32> {
        let (w, h) = self.viewport;
        let value = |t: &Token| match t {
            Token::Number(v) => Some(*v),
            Token::Percentage(p) => Some(p / 100.0 * ((w * w + h * h) / 2.0).sqrt()),
            Token::Dimension(v, u) => Some(match &**u {
                "em" => v * s.text.font_size,
                _ => length(&format!("{v}{u}"))?,
            }),
            _ => None,
        };
        s.raw(name).map(|t| t.iter().filter_map(value).collect()).unwrap_or_default()
    }

    fn paint(&mut self, path: &Path, bounds: &Rect, p: &SvgPaint, opacity: f32, current: Color, m: &Matrix) {
        match p {
            SvgPaint::None => {}
            SvgPaint::Color(c) => {
                let c = c.unwrap_or(current).with_alpha(opacity);
                if c.a > 0 {
                    self.canvas.fill_path(path, m, &premultiply(c), self.clip);
                }
            }
            SvgPaint::Url(id) => {
                if let Some(g) = self.gradient(id, bounds, opacity, current, m) {
                    self.canvas.fill_path(path, m, &g, self.clip);
                } else if let Some(p) = self.pattern(id, bounds, opacity, m) {
                    self.canvas.fill_path(path, m, &p, self.clip);
                }
            }
        }
    }

    fn gradient(&self, id: &str, bounds: &Rect, opacity: f32, current: Color, m: &Matrix) -> Option<GradientPaint> {
        let n = self.by_id(id)?;
        let e = self.doc.element(n).filter(|e| e.name.ends_with("Gradient"))?;
        // Attributes and stops may come from a referenced gradient.
        let mut chain = vec![(n, e)];
        while chain.len() < 8 {
            let last = chain[chain.len() - 1].1;
            let href = last.attrs.iter().find(|a| a.name == "href" || a.name == "xlink:href");
            let Some(next) = href.and_then(|a| self.by_id(a.value.trim_start_matches('#'))) else { break };
            chain.push((next, self.doc.element(next)?));
        }
        let attr = |name: &str| chain.iter().find_map(|(_, e)| e.attr(name));
        let user_space = attr("gradientUnits") == Some("userSpaceOnUse");
        let (vw, vh) = if user_space { self.viewport } else { (1.0, 1.0) };
        let num = |name: &str, default: f32, basis: f32| match attr(name) {
            Some(v) => match v.trim().strip_suffix('%') {
                Some(p) => p.parse::<f32>().map_or(default * basis, |p| p / 100.0 * basis),
                None => length(v).unwrap_or(default * basis),
            },
            None => default * basis,
        };
        let stops: Vec<ColorStop> = chain
            .iter()
            .map(|(n, _)| self.doc.children(*n))
            .find(|c| c.iter().any(|&s| self.doc.element(s).is_some_and(|e| e.name == "stop")))?
            .iter()
            .filter_map(|&s| self.doc.element(s).filter(|e| e.name == "stop"))
            .map(|e| stop(e, opacity, current))
            .collect();
        let stops = if stops.len() == 1 { vec![stops[0], stops[0]] } else { stops };
        let mut m = *m;
        if !user_space {
            m = m.then(Matrix::translate(bounds.x0, bounds.y0)).then(Matrix::scale(bounds.w(), bounds.h()));
        }
        if let Some(t) = attr("gradientTransform") {
            m = m.then(transform(t));
        }
        let repeating = attr("spreadMethod").is_some_and(|s| s != "pad");
        let (shape, local) = if chain.iter().any(|(_, e)| e.name.eq_ignore_ascii_case("radialGradient")) {
            let r = num("r", 0.5, vw.max(vh)).max(1e-6);
            (GradientShape::Radial, Matrix::translate(num("cx", 0.5, vw), num("cy", 0.5, vh)).then(Matrix::scale(r, r)))
        } else {
            let (x1, y1) = (num("x1", 0.0, vw), num("y1", 0.0, vh));
            let (dx, dy) = (num("x2", 1.0, vw) - x1, num("y2", 0.0, vh) - y1);
            (GradientShape::Linear, Matrix([dx, dy, -dy, dx, x1, y1]))
        };
        Some(GradientPaint::new(shape, m.then(local).invert()?, &stops, 1.0, repeating))
    }
}

fn stop(e: &Element, opacity: f32, current: Color) -> ColorStop {
    let inline = |name: &str| {
        e.attr("style")?.split(';').filter_map(|d| d.split_once(':')).find(|d| d.0.trim() == name).map(|d| d.1.trim())
    };
    let get = |name: &str| inline(name).or_else(|| e.attr(name));
    let ratio = |v: &str| match v.trim().strip_suffix('%') {
        Some(p) => p.parse::<f32>().ok().map(|p| p / 100.0),
        None => v.trim().parse().ok(),
    };
    let color = get("stop-color").map_or(Color::BLACK, |c| {
        let tokens = rustium_css::tokenizer::tokenize(c);
        Cursor::new(&tokens, Units::default()).color().map_or(Color::BLACK, |c| c.unwrap_or(current))
    });
    let alpha = get("stop-opacity").and_then(ratio).unwrap_or(1.0);
    let at = e.attr("offset").and_then(ratio).unwrap_or(0.0).clamp(0.0, 1.0);
    ColorStop { color: color.with_alpha(alpha * opacity), at: Some((0.0, at)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opaque(svg: &str, size: f32) -> f32 {
        let b = render_document(svg, size).unwrap();
        b.pixels.iter().map(|p| p[3] as f32 / 255.0).sum()
    }

    #[test]
    fn number_lists() {
        assert_eq!(numbers("1.5.5-2,3e1 +4"), [1.5, 0.5, -2.0, 30.0, 4.0]);
        assert_eq!(length("1in"), Some(96.0));
    }

    #[test]
    fn shapes_cover_their_area() {
        let svg = |body: &str| format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100'>{body}</svg>");
        let cases = [
            ("<rect x=10 y=10 width=50 height=20 />", 1000.0),
            ("<circle cx=50 cy=50 r=20 />", std::f32::consts::PI * 400.0),
            // Two half-circle arcs, with compact flags.
            ("<path d='M30 50a20 20 0 1140 0a20 20 0 11-40 0z'/>", std::f32::consts::PI * 400.0),
            ("<path d='M10 10H60V60H10ZM20 20H40V40H20Z' fill-rule='evenodd'/>", 2100.0),
            ("<path d='M10,10 h50 v50 h-50z' fill='none' stroke='red' stroke-width='4'/>", 54.0 * 54.0 - 46.0 * 46.0),
            ("<defs><g id=a><rect width=10 height=10 /></g></defs><use href='#a' x=5 /><use href='#a' x=50 />", 200.0),
            ("<g transform='translate(50 50) scale(2)'><rect width=10 height=10 /></g>", 400.0),
            ("<rect width=10 height=10 style='display:none'/>", 0.0),
        ];
        for (body, area) in cases {
            let got = opaque(&svg(body), 100.0);
            assert!((got - area).abs() < area * 0.01 + 0.5, "{body}: {got} vs {area}");
        }
    }

    #[test]
    fn text_and_dashes() {
        let svg = |body: &str| format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100'>{body}</svg>");
        // The middle of the ink, for text that is placed around x = 50.
        let middle = |anchor: &str| {
            let b = render_document(&svg(&format!("<text x=50 y=50 font-size=20 text-anchor={anchor}>HHH</text>")), 100.0).unwrap();
            let ink = || b.pixels.iter().enumerate().filter(|p| p.1[3] > 0).map(|p| p.0 % 100);
            (ink().min().unwrap() + ink().max().unwrap()) / 2
        };
        // Systems without any font draw nothing, which is no failure here.
        if opaque(&svg("<text y=50>HHH</text>"), 100.0) > 0.0 {
            assert!(middle("start") > 60 && (48..=52).contains(&middle("middle")) && middle("end") < 40);
        }
        let dashed = opaque(&svg("<path d='M0 50H100' stroke='red' stroke-width='10' stroke-dasharray='5'/>"), 100.0);
        assert!((dashed - 500.0).abs() < 5.0, "{dashed}");
    }

    #[test]
    fn gradients_and_styles() {
        let b = render_document(
            "<svg xmlns='http://www.w3.org/2000/svg' width='100' height='10'><style>.r{fill:url(#g)}</style>\
             <linearGradient id='g'><stop offset='0' stop-color='#f00'/><stop offset='1' stop-color='#00f'/></linearGradient>\
             <rect class='r' width='100' height='10'/></svg>",
            1.0,
        )
        .unwrap();
        assert_eq!(b.size, (100.0, 10.0));
        let (l, r) = (b.pixels[2], b.pixels[97]);
        assert!(l[0] > 240 && l[2] < 15 && r[2] > 240 && r[0] < 15, "{l:?} {r:?}");
    }
}
