//! A static SVG renderer: shapes, paths, text, groups, `use`, images, strokes,
//! markers, gradients, patterns, clip paths, masks and filters.

mod filter;
mod image;
mod markers;
mod noise;
mod refs;
mod servers;
mod text;
mod view;

pub use refs::{clip_reference, Outside};
pub use text::{text_cells, TextCell};

use crate::bitmap::Vector;
use rustium_dom::quick::HashMap;
use std::sync::Arc;
use crate::bitmap::Bitmap;
use crate::canvas::{Bounds, Canvas, Clip, Mask, Matrix, Path, PathBuilder, Rect};
use crate::{Resources, Scene};
use markers::{Tracer, Vertex};
use refs::Mode;
use rustium_css::style::{ComputedStyle, LineJoin, PointerEvents, SvgPaint};
use rustium_css::tokenizer::Token;
use rustium_css::values::{Cursor, Units};
pub use rustium_css::href;
use rustium_css::{Instance, MatchContext, NoFonts, Size, StyleTree, Stylesheet, Stylist, Viewport};
use rustium_dom::{Document, Element, NodeId};
use rustium_layout::{FontContext, Fragment};
use servers::Around;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

struct Renderer<'a> {
    doc: &'a Document,
    styles: &'a StyleTree,
    root: NodeId,
    clip: Clip,
    canvas: &'a mut Canvas,
    /// Size of the innermost viewport, for percentages.
    viewport: (f32, f32),
    /// Without fonts, text is left out.
    fonts: Option<&'a mut FontContext>,
    /// Holds the images.
    res: Option<&'a mut Resources>,
    mode: Mode,
    /// Device pixels per unit around the outermost `svg`.
    base: f32,
    /// Patterns and markers within each other.
    nesting: usize,
    /// The element that is being drawn.
    current: NodeId,
    /// The copy that a `use` element shows, and the outermost such element.
    instance: Option<&'a Instance>,
    used: Option<NodeId>,
    /// The size that a `use` element gives to what it shows.
    sized: Option<(Option<f32>, Option<f32>)>,
    around: Option<Rc<Around>>,
    /// Boxes for the contents of `foreignObject` elements.
    scene: Option<&'a Scene<'a>>,
    foreign: &'a [Fragment],
    /// How many more elements may be drawn.
    left: Rc<Cell<usize>>,
}

thread_local! {
    /// For images, which are decoded on threads of their own. Looking for the
    /// installed fonts takes time, so it waits for the first image with text.
    static FONTS: RefCell<Option<FontContext>> = const { RefCell::new(None) };
}

/// Guards against `use` cycles and runaway nesting.
const MAX_DEPTH: usize = 64;
/// Copies of copies can multiply without end.
const MAX_ELEMENTS: usize = 400_000;

/// With `zoom` a drawing becomes larger as a whole.
fn enlarged(styles: &StyleTree, node: NodeId, content: &Rect, m: &Matrix) -> (Rect, Matrix) {
    let k = styles.get(node).map_or(1.0, |s| s.zoom);
    if k == 1.0 || k <= 0.0 {
        return (*content, *m);
    }
    (Rect::new(content.x0 / k, content.y0 / k, content.w() / k, content.h() / k), m.then(Matrix::scale(k, k)))
}

/// Draws an `<svg>` element into a content box.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    doc: &Document,
    styles: &StyleTree,
    node: NodeId,
    boxes: Option<(&Scene, &[Fragment])>,
    content: &Rect,
    m: &Matrix,
    clip: &Clip,
    canvas: &mut Canvas,
    fonts: Option<&mut FontContext>,
    res: Option<&mut Resources>,
) {
    let (content, m) = enlarged(styles, node, content, m);
    let mut r = Renderer::new(doc, styles, node, clip.clone(), canvas, (content.w(), content.h()), fonts, res);
    if let Some((scene, foreign)) = boxes {
        (r.scene, r.foreign) = (Some(scene), foreign);
    }
    r.base = m.mean_scale();
    r.viewport_element(node, &content, &m, 0);
}

/// Finds the topmost element inside an `<svg>` element at a device position.
#[allow(clippy::too_many_arguments)]
pub fn hit(
    scene: &Scene,
    node: NodeId,
    foreign: &[Fragment],
    content: &Rect,
    m: &Matrix,
    at: (f32, f32),
    fonts: &mut FontContext,
    res: &mut Resources,
) -> Vec<NodeId> {
    // Clip paths only have to be known at this one pixel.
    let (x, y) = (at.0.floor() as i32, at.1.floor() as i32);
    let clip = Clip::new(Bounds { x0: x, y0: y, x1: x + 1, y1: y + 1 });
    let mut canvas = Canvas::new(1, 1);
    let (content, m) = &enlarged(scene.styles, node, content, m);
    let size = (content.w(), content.h());
    let mut r = Renderer::new(scene.doc, scene.styles, node, clip, &mut canvas, size, Some(fonts), Some(res));
    (r.scene, r.foreign) = (Some(scene), foreign);
    r.base = m.mean_scale();
    r.mode = Mode::Probe(at.0, at.1, Vec::new());
    r.viewport_element(node, content, m, 0);
    match r.mode {
        Mode::Probe(_, _, found) => found,
        _ => Vec::new(),
    }
}

/// The lines of a shape in the document, and whether they end where they began.
pub(crate) fn lines_of(doc: &Document, styles: &StyleTree, node: NodeId) -> Option<(Vec<Vec<(f32, f32)>>, bool)> {
    let mut canvas = Canvas::new(1, 1);
    let clip = Clip::new(canvas.bounds());
    let r = Renderer::new(doc, styles, node, clip, &mut canvas, (300.0, 150.0), None, None);
    let lines = r.outline(doc.element(node)?, styles.get(node)?, 0.001)?.lines;
    let closed = lines.last().is_some_and(|l| l.closed);
    let close = |mut l: Line| {
        if l.closed && l.points.first() != l.points.last() {
            l.points.push(l.points[0]);
        }
        l.points
    };
    Some((lines.into_iter().map(close).collect(), closed))
}

/// The spaces around the `foreignObject` elements inside an `<svg>` element.
pub fn foreign_spaces(doc: &Document, styles: &StyleTree, node: NodeId, content: &Rect) -> Vec<(NodeId, Matrix)> {
    let mut canvas = Canvas::new(1, 1);
    let clip = Clip::new(canvas.bounds());
    let mut r = Renderer::new(doc, styles, node, clip, &mut canvas, (content.w(), content.h()), None, None);
    r.mode = Mode::Locate(Vec::new());
    r.viewport_element(node, content, &Matrix::IDENTITY, 0);
    match r.mode {
        Mode::Locate(l) => l,
        _ => Vec::new(),
    }
}

/// The bounding boxes of the elements inside an `<svg>` element, whose content
/// box is given.
pub fn boxes(doc: &Document, styles: &StyleTree, node: NodeId, content: &Rect, fonts: &mut FontContext, res: &mut Resources) -> Vec<(NodeId, Rect)> {
    let mut canvas = Canvas::new(1, 1);
    let clip = Clip::new(canvas.bounds());
    let (content, m) = enlarged(styles, node, content, &Matrix::IDENTITY);
    let mut r = Renderer::new(doc, styles, node, clip, &mut canvas, (content.w(), content.h()), Some(fonts), Some(res));
    r.mode = Mode::Boxes(Vec::new());
    r.viewport_element(node, &content, &m, 0);
    match r.mode {
        Mode::Boxes(l) => l,
        _ => Vec::new(),
    }
}

/// The box around one element, in its own coordinates.
pub fn box_of(doc: &Document, styles: &StyleTree, node: NodeId, viewport: (f32, f32), fonts: &mut FontContext, res: &mut Resources) -> Option<Rect> {
    let mut canvas = Canvas::new(1, 1);
    let clip = Clip::new(canvas.bounds());
    let mut r = Renderer::new(doc, styles, node, clip, &mut canvas, viewport, Some(fonts), Some(res));
    let style = r.style(node)?;
    r.bounding_box(node, &style, 0)
}

/// The numbers of the matrix that a `transform` attribute stands for.
pub fn transform_values(v: &str) -> Option<[f32; 6]> {
    transform_of(v).map(|m| m.0)
}

/// Rasterises a standalone SVG document at a resolution of at least
/// `min_pixels` along its longer side.
pub fn render_document(source: &str, min_pixels: f32) -> Option<Bitmap> {
    render_document_with(source, min_pixels, "", &|_| None)
}

/// Rasterises a standalone SVG document. `load` decodes the images inside,
/// whose addresses are `data:` URLs.
/// `fragment` is that of its own address and can choose a part to show.
pub fn render_document_with(source: &str, min_pixels: f32, fragment: &str, load: &dyn Fn(&str) -> Option<Bitmap>) -> Option<Bitmap> {
    let doc = rustium_html::parse(source, false);
    let inside = doc.descendants(Document::ROOT).filter_map(|n| doc.element(n));
    let mut images = HashMap::default();
    for url in inside.filter(|e| matches!(e.name.as_str(), "image" | "feImage")).filter_map(href).filter(|u| u.starts_with("data:")) {
        if !images.contains_key(url) {
            images.extend(load(url).map(|b| (url.to_string(), b)));
        }
    }
    let root = doc.descendants(Document::ROOT).find(|&n| doc.element(n).is_some_and(|e| e.name == "svg"))?;
    let (width, height, ratio) = own_size(doc.element(root)?);
    let has_view = doc.element(root)?.seen("viewBox").map(numbers).is_some_and(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0);
    let v = Vector { source: source.into(), fragment: fragment.into(), width, height, ratio, fits: has_view, images };
    let size = crate::bitmap::default_size(width, height, ratio);
    if size.0 <= 0.0 || size.1 <= 0.0 {
        return Some(Bitmap { width: 1, height: 1, size, pixels: vec![[0; 4]], vector: Some(Arc::new(v)), turned: 0, exact: None, wide: None });
    }
    let (mut b, region) = draw_vector(&v, size, false, &|w, h| {
        let k = (min_pixels / w.max(h)).max(1.0).min(4096.0 / w.max(h));
        ((w * k).ceil(), (h * k).ceil())
    })?;
    if !region {
        b.vector = Some(Arc::new(v));
    }
    Some(b)
}

/// The size that an `<svg>` element wants to have in another page.
pub fn outline(e: &Element) -> rustium_layout::Outline {
    let (w, h, ratio) = own_size(e);
    rustium_layout::Outline { size: crate::bitmap::default_size(w, h, ratio), ratio, fills: w.is_none() && h.is_none() && ratio.is_some(), swapped: false }
}
/// Width, height and ratio that an `<svg>` element gives itself.
fn own_size(e: &Element) -> (Option<f32>, Option<f32>, Option<f32>) {
    let view = e.seen("viewBox").map(numbers).filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0);
    let dimension = |name| e.seen(name).filter(|v| !v.trim_end().ends_with('%')).and_then(length).filter(|v| *v >= 0.0);
    let (w, h) = (dimension("width"), dimension("height"));
    let ratio = match (w, h) {
        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some(w / h),
        _ => view.map(|v| v[2] / v[3]),
    };
    (w, h, ratio)
}

/// Draws an image again, `size` large and with other pixels.
pub(crate) fn redraw(v: &Vector, size: (f32, f32), pixels: (u32, u32), dark: bool) -> Option<Bitmap> {
    draw_vector(v, size, dark, &|_, _| (pixels.0 as f32, pixels.1 as f32)).map(|b| b.0)
}

/// The flag tells whether only a part was drawn, as the fragment asks for.
fn draw_vector(v: &Vector, size: (f32, f32), dark: bool, pixels: &dyn Fn(f32, f32) -> (f32, f32)) -> Option<(Bitmap, bool)> {
    let mut doc = rustium_html::parse(&v.source, false);
    let root = doc.descendants(Document::ROOT).find(|&n| doc.element(n).is_some_and(|e| e.name == "svg"))?;
    let sheets: Vec<_> = doc
        .descendants(root)
        .filter(|&n| doc.element(n).is_some_and(|e| e.name == "style"))
        .map(|n| Rc::new(Stylesheet::parse(&doc.text_content(n))))
        .collect();
    let region = view::choose(&mut doc, root, &v.fragment);
    let e = doc.element(root)?;
    let view = e.seen("viewBox").map(numbers).filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0);
    let (w, h) = size;
    if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()) {
        return None;
    }
    let region = region.and_then(|r| r.within(w, h));
    let part = region.is_some();
    let (w, h) = match region {
        Some([x, y, rw, rh]) => {
            let v = view.unwrap_or(vec![0.0, 0.0, w, h]);
            let (kx, ky) = (v[2] / w, v[3] / h);
            let area = format!("{} {} {} {}", v[0] + x * kx, v[1] + y * ky, rw * kx, rh * ky);
            doc.set_attr(root, "viewBox", &area);
            doc.set_attr(root, "width", &rw.to_string());
            doc.set_attr(root, "height", &rh.to_string());
            (rw, rh)
        }
        None => (w, h),
    };
    let vp = Viewport { width: w, height: h, scale: 1.0, dark, ..Default::default() };
    let styles = Stylist::new(&sheets, vp, false, false, false).style_document(&doc, &MatchContext::default(), &NoFonts, None);
    let (pw, ph) = pixels(w, h);
    let (pw, ph) = (pw.max(1.0), ph.max(1.0));
    let mut canvas = Canvas::new(pw as i32, ph as i32);
    let clip = Clip::new(Bounds { x0: 0, y0: 0, x1: pw as i32, y1: ph as i32 });
    let content = Rect::new(0.0, 0.0, w, h);
    let m = Matrix::scale(pw / w, ph / h);
    let mut res = Resources::default();
    for (url, b) in &v.images {
        res.add_image(url, b.clone());
    }
    if let Some(c) = styles.get(root).and_then(|s| s.background_color).filter(|c| c.a > 0) {
        canvas.fill_rect(&content, &m, &crate::canvas::premultiply(c), &clip);
    }
    let mut run = |fonts: Option<&mut FontContext>| draw(&doc, &styles, root, None, &content, &m, &clip, &mut canvas, fonts, Some(&mut res));
    if doc.descendants(root).any(|n| doc.element(n).is_some_and(|e| e.name == "text")) {
        FONTS.with_borrow_mut(|f| run(Some(f.get_or_insert_with(FontContext::new))));
    } else {
        run(None);
    }
    Some((Bitmap { width: pw as u32, height: ph as u32, size: (w, h), pixels: std::mem::take(&mut canvas.pixels), vector: None, turned: 0, exact: None, wide: None }, part))
}

fn keyword<'a>(s: &'a ComputedStyle, name: &str) -> &'a str {
    match s.raw(name).and_then(|t| t.first()) {
        Some(Token::Ident(k)) => k,
        _ => "",
    }
}

/// Fits a `viewBox` into an area (SVG 2 §8.2).
fn fit(v: &[f32], aspect: &str, w: f32, h: f32) -> Matrix {
    let (mut sx, mut sy) = (w / v[2], h / v[3]);
    let mut at = (0.0, 0.0);
    if !aspect.trim_start().starts_with("none") {
        let k = if aspect.contains("slice") { sx.max(sy) } else { sx.min(sy) };
        let align = |min: &str, max: &str| match () {
            _ if aspect.contains(min) => 0.0,
            _ if aspect.contains(max) => 1.0,
            _ => 0.5,
        };
        at = ((w - v[2] * k) * align("xMin", "xMax"), (h - v[3] * k) * align("YMin", "YMax"));
        (sx, sy) = (k, k);
    }
    Matrix::translate(at.0, at.1).then(Matrix::scale(sx, sy)).then(Matrix::translate(-v[0], -v[1]))
}

/// A `viewBox` with an area.
fn view_box(value: Option<&str>) -> Option<Vec<f32>> {
    value.map(numbers).filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0)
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
}

fn numbers(s: &str) -> Vec<f32> {
    let mut sc = Scanner(s.as_bytes());
    std::iter::from_fn(|| sc.number()).collect()
}

const SPACE: [char; 5] = [' ', '\t', '\n', '\r', '\x0c'];

/// The numbers of a function, if there is nothing else. One comma may stand
/// between two of them.
fn arguments(s: &str) -> Option<Vec<f32>> {
    let mut rest = s.trim_matches(SPACE);
    let mut out = Vec::new();
    while !rest.is_empty() {
        if !out.is_empty() {
            rest = rest.strip_prefix(',').unwrap_or(rest).trim_start_matches(SPACE);
        }
        let mut sc = Scanner(rest.as_bytes());
        if rest.starts_with(',') {
            return None;
        }
        out.push(sc.number()?);
        rest = rest[rest.len() - sc.0.len()..].trim_start_matches(SPACE);
    }
    Some(out)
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
    transform_of(s).unwrap_or(Matrix::IDENTITY)
}

/// The transform in an attribute, unless it is empty or wrong.
fn transform_of(s: &str) -> Option<Matrix> {
    let mut any = false;
    let mut m = Matrix::IDENTITY;
    let mut rest = s.trim_matches(SPACE);
    while !rest.is_empty() {
        let (part, after) = rest.split_once(')')?;
        // One comma may stand between two of them.
        let after = after.trim_start_matches(SPACE);
        rest = after.strip_prefix(',').map_or(after, |r| r.trim_start_matches(SPACE));
        if rest.is_empty() && after.starts_with(',') {
            return None;
        }
        let (name, args) = part.split_once('(')?;
        let a = arguments(args)?;
        let at = |i: usize| a.get(i).copied();
        let x = at(0)?;
        any = true;
        m = m.then(match name.trim_end_matches(SPACE) {
            "translate" if a.len() < 3 => Matrix::translate(x, at(1).unwrap_or(0.0)),
            "scale" if a.len() < 3 => Matrix::scale(x, at(1).unwrap_or(x)),
            "rotate" if matches!(a.len(), 1 | 3) => {
                let (cx, cy) = (at(1).unwrap_or(0.0), at(2).unwrap_or(0.0));
                Matrix::translate(cx, cy).then(Matrix::rotate(x.to_radians())).then(Matrix::translate(-cx, -cy))
            }
            "skewX" if a.len() == 1 => Matrix([1.0, 0.0, x.to_radians().tan(), 1.0, 0.0, 0.0]),
            "skewY" if a.len() == 1 => Matrix([1.0, x.to_radians().tan(), 0.0, 1.0, 0.0, 0.0]),
            "matrix" if a.len() == 6 => Matrix([a[0], a[1], a[2], a[3], a[4], a[5]]),
            _ => return None,
        });
    }
    any.then_some(m)
}

type Point = (f32, f32);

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
    /// Where markers go.
    marks: Vec<Vertex>,
}

/// The points along the subpaths of path data.
pub fn path_lines(d: &str) -> Vec<Vec<(f32, f32)>> {
    let mut o = Outline::new(0.001);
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
    pub fn new(tolerance: f32) -> Outline {
        Outline { lines: Vec::new(), tolerance, marks: Vec::new() }
    }
    fn length(&self) -> f32 {
        let step = |a: &Point, b: &Point| (b.0 - a.0).hypot(b.1 - a.1);
        let line = |l: &Line| {
            let back = l.points.first().zip(l.points.last()).filter(|_| l.closed).map_or(0.0, |(a, b)| step(a, b));
            l.points.windows(2).map(|w| step(&w[0], &w[1])).sum::<f32>() + back
        };
        self.lines.iter().map(line).sum()
    }
    fn builder(&self) -> PathBuilder {
        PathBuilder::new(self.tolerance)
    }
    fn push(&mut self, b: PathBuilder, closed: bool) {
        self.lines.extend(b.finish().polygons.into_iter().map(|points| Line { points, closed }));
    }

    /// Parses path data (SVG 2 §9.3). Errors end the path where they occur.
    pub fn path_data(&mut self, d: &str) {
        let mut b = self.builder();
        let (mut start, mut cur) = ((0.0, 0.0), (0.0, 0.0));
        // Previous control point, for the smooth curve commands.
        let mut control: Option<((f32, f32), bool)> = None;
        let mut open = false;
        // Whether there is nothing but the first point yet.
        let mut single = false;
        let mut marks = Tracer::default();
        for (kind, a) in rustium_css::path::parse(d) {
            let (rel, upper) = (kind.is_ascii_lowercase(), kind.to_ascii_uppercase());
            if upper == 'Z' {
                if open {
                    if single {
                        b.line_to(cur.0, cur.1);
                    }
                    let done = std::mem::replace(&mut b, self.builder());
                    self.push(done, true);
                    open = false;
                }
                marks.close(cur, start);
                cur = start;
                control = None;
                continue;
            }
            let base = if rel { cur } else { (0.0, 0.0) };
            let point = |i: usize| (a[i] + base.0, a[i + 1] + base.1);
            if upper != 'M' && !open {
                b.move_to(cur.0, cur.1);
                marks.start(cur);
                open = true;
            }
            let from = cur;
            let mut next = None;
            match upper {
                'M' => {
                    let done = std::mem::replace(&mut b, self.builder());
                    self.push(done, false);
                    cur = point(0);
                    b.move_to(cur.0, cur.1);
                    open = true;
                    marks.start(cur);
                    start = cur;
                }
                'L' | 'H' | 'V' => {
                    cur = match upper {
                        'L' => point(0),
                        'H' => (a[0] + base.0, cur.1),
                        _ => (cur.0, a[0] + base.1),
                    };
                    b.line_to(cur.0, cur.1);
                    marks.curve(&[from, cur]);
                }
                'C' | 'S' => {
                    let c1 = if upper == 'C' { point(0) } else { reflect(control, cur, true) };
                    let (c2, p) = (point(a.len() - 4), point(a.len() - 2));
                    b.cubic_to(c1.0, c1.1, c2.0, c2.1, p.0, p.1);
                    marks.curve(&[cur, c1, c2, p]);
                    cur = p;
                    next = Some((c2, true));
                }
                'Q' | 'T' => {
                    let c1 = if upper == 'Q' { point(0) } else { reflect(control, cur, false) };
                    let p = point(a.len() - 2);
                    b.quad_to(c1.0, c1.1, p.0, p.1);
                    marks.curve(&[cur, c1, p]);
                    cur = p;
                    next = Some((c1, false));
                }
                _ => {
                    let p = point(5);
                    let (first, last) = arc(&mut b, cur, p, a[0], a[1], a[2], a[3] != 0.0, a[4] != 0.0);
                    marks.add(p, first, last);
                    cur = p;
                }
            }
            control = next;
            single = upper == 'M';
        }
        self.push(b, false);
        self.marks = marks.0;
    }

    fn polygon(&mut self, points: &[f32], closed: bool) {
        let points: Vec<_> = points.chunks_exact(2).map(|p| (p[0], p[1])).collect();
        if let Some(&first) = points.first() {
            let mut marks = Tracer::default();
            marks.start(first);
            points.windows(2).for_each(|w| marks.curve(w));
            if closed {
                marks.close(points[points.len() - 1], first);
            }
            self.marks = marks.0;
        }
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
                } else if let (true, Some(&(x, y))) = (s.square_cap, p.first()) {
                    add(vec![(x - r, y - r), (x + r, y - r), (x + r, y + r), (x - r, y + r)]);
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
            // Curves are many short lines, whose edges meet between them. The
            // normal there, if the point before segment `i` is like that.
            let bend = |i: usize| -> Option<(f32, f32)> {
                if !l.closed && (i == 0 || i == n - 1) {
                    return None;
                }
                let (d, e) = (dir((i + n - 1) % n), dir(i % n));
                let dot = d.0 * e.0 + d.1 * e.1;
                let k = r / (1.0 + dot);
                (dot > 0.95).then(|| (-(d.1 + e.1) * k, (d.0 + e.0) * k))
            };
            // Where a curve ends, its direction is not that of the last short
            // line but turned on by half of what it turns there per line.
            let tip = |i: usize, next: usize, after: usize| -> Option<(f32, f32)> {
                let turn = |u: (f32, f32), v: (f32, f32)| (u.0 * v.1 - u.1 * v.0).atan2(u.0 * v.0 + u.1 * v.1);
                let long = |i: usize| (p[i + 1].0 - p[i].0).hypot(p[i + 1].1 - p[i].1);
                let (one, two) = (turn(dir(next), dir(i)), turn(dir(after), dir(next)));
                let alike = |a: f32, b: f32| (a - b).abs() <= 0.25 * a.abs().max(b.abs());
                if one.abs() < 1e-4 || one.abs() > 0.32 || !alike(one, two) || !alike(long(i), long(next)) {
                    return None;
                }
                let ((s, c), d) = ((one / 2.0).sin_cos(), dir(i));
                Some((-(d.0 * s + d.1 * c) * r, (d.0 * c - d.1 * s) * r))
            };
            let ends = if l.closed || n < 4 { (None, None) } else { (tip(0, 1, 2), tip(n - 2, n - 3, n - 4)) };
            for i in 0..count {
                let (mut a, mut b, d) = (p[i], p[(i + 1) % n], dir(i));
                let (mut start, mut end) = (bend(i), bend((i + 1) % n));
                if !l.closed && i == 0 {
                    start = ends.0;
                }
                if !l.closed && i == count - 1 {
                    end = ends.1;
                }
                if start.is_some() || end.is_some() {
                    let flat = (-d.1 * r, d.0 * r);
                    let (na, nb) = (start.unwrap_or(flat), end.unwrap_or(flat));
                    if s.square_cap && !l.closed {
                        if i == 0 {
                            a = (a.0 - d.0 * r, a.1 - d.1 * r);
                        }
                        if i == count - 1 {
                            b = (b.0 + d.0 * r, b.1 + d.1 * r);
                        }
                    }
                    let (a1, a2) = ((a.0 + na.0, a.1 + na.1), (a.0 - na.0, a.1 - na.1));
                    let (b1, b2) = ((b.0 + nb.0, b.1 + nb.1), (b.0 - nb.0, b.1 - nb.1));
                    let along = |p: (f32, f32), q: (f32, f32)| (q.0 - p.0) * d.0 + (q.1 - p.1) * d.1;
                    let (one, two) = (along(a1, b1), along(a2, b2));
                    if one >= 0.0 && two >= 0.0 {
                        add(vec![a1, b1, b2, a2]);
                    } else {
                        // The edges cross where the curve is tighter than the
                        // stroke is wide.
                        let t = one / (one - two);
                        let x = (a1.0 + (a2.0 - a1.0) * t, a1.1 + (a2.1 - a1.1) * t);
                        add(vec![a1, b1, x]);
                        add(vec![x, b2, a2]);
                    }
                    if end.is_some() {
                        continue;
                    }
                }
                let done = start.is_some();
                if s.square_cap && !l.closed && !done {
                    if i == 0 {
                        a = (a.0 - d.0 * r, a.1 - d.1 * r);
                    }
                    if i == count - 1 {
                        b = (b.0 + d.0 * r, b.1 + d.1 * r);
                    }
                }
                let (nx, ny) = (-d.1 * r, d.0 * r);
                if !done {
                    add(vec![(a.0 + nx, a.1 + ny), (b.0 + nx, b.1 + ny), (b.0 - nx, b.1 - ny), (a.0 - nx, a.1 - ny)]);
                }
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
        let mut out = Outline::new(self.tolerance);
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
/// (SVG 2 implementation notes, §B.2.4). Returns the directions at its ends.
#[allow(clippy::too_many_arguments)]
fn arc(b: &mut PathBuilder, from: (f32, f32), to: (f32, f32), rx: f32, ry: f32, angle: f32, large: bool, sweep: bool) -> (Point, Point) {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 || from == to {
        b.line_to(to.0, to.1);
        let d = (to.0 - from.0, to.1 - from.1);
        return (d, d);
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
    let direction = |t: f32| {
        let (s, c) = t.sin_cos();
        let (x, y) = (-rx * s * delta.signum(), ry * c * delta.signum());
        (cos * x - sin * y, sin * x + cos * y)
    };
    (direction(start), direction(start + delta))
}

impl<'a> Renderer<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        doc: &'a Document,
        styles: &'a StyleTree,
        root: NodeId,
        clip: Clip,
        canvas: &'a mut Canvas,
        viewport: (f32, f32),
        fonts: Option<&'a mut FontContext>,
        res: Option<&'a mut Resources>,
    ) -> Self {
        Renderer {
            doc,
            styles,
            root,
            clip,
            canvas,
            viewport,
            fonts,
            res,
            mode: Mode::Draw,
            base: 1.0,
            nesting: 0,
            current: root,
            instance: None,
            used: None,
            sized: None,
            around: None,
            scene: None,
            foreign: &[],
            left: Rc::new(Cell::new(MAX_ELEMENTS)),
        }
    }

    fn style(&self, n: NodeId) -> Option<Rc<ComputedStyle>> {
        self.instance.and_then(|i| i.get(n)).or_else(|| self.styles.get(n)).cloned()
    }

    /// An element that establishes a viewport: `svg` or a used `symbol`.
    fn viewport_element(&mut self, n: NodeId, area: &Rect, m: &Matrix, depth: usize) {
        let Some(e) = self.doc.element(n) else { return };
        let mut m = m.then(Matrix::translate(area.x0, area.y0));
        let saved = self.viewport;
        self.viewport = (area.w(), area.h());
        let view = e.seen("viewBox").map(numbers);
        if view.is_some_and(|v| v.len() == 4 && (v[2] == 0.0 || v[3] == 0.0)) {
            return;
        }
        if let Some(v) = view_box(e.seen("viewBox")) {
            m = m.then(fit(&v, e.seen("preserveAspectRatio").unwrap_or(""), area.w(), area.h()));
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

    /// What percentages of a coordinate refer to.
    fn basis(&self, name: &str) -> f32 {
        let (w, h) = self.viewport;
        match name {
            "x" | "cx" | "x1" | "x2" | "width" | "rx" | "refX" | "markerWidth" | "textLength" => w,
            "r" => ((w * w + h * h) / 2.0).sqrt(),
            _ => h,
        }
    }

    /// A length in an attribute.
    fn coordinate(&self, e: &Element, name: &str) -> Option<f32> {
        let v = e.seen(name)?.trim();
        match v.strip_suffix('%') {
            Some(p) => p.trim().parse::<f32>().ok().map(|p| p / 100.0 * self.basis(name)),
            None => length(v),
        }
    }

    /// A length that attributes and style sheets can set.
    fn geometry(&self, s: &ComputedStyle, name: &str) -> Option<f32> {
        let basis = self.basis(name);
        let size = match name {
            "width" => &s.width,
            "height" => &s.height,
            _ => return Cursor::new(s.raw(name)?, Units::default()).lp().map(|l| l.resolve(basis)),
        };
        match size {
            Size::Lp(l) => Some(l.resolve(basis)),
            _ => None,
        }
    }

    fn element(&mut self, n: NodeId, m: &Matrix, depth: usize) {
        let Some(e) = self.doc.element(n) else { return };
        if depth > MAX_DEPTH || self.left.get() == 0 {
            return;
        }
        self.left.set(self.left.get() - 1);
        if !suits(e) {
            return;
        }
        // Content of `defs` and `symbol` is styled but only drawn when used.
        let Some(style) = self.style(n) else { return };
        if style.display == rustium_css::style::Display::None || style.opacity <= 0.0 && matches!(self.mode, Mode::Draw) {
            return;
        }
        // The property takes the place of the attribute.
        let mut m = *m;
        if let Some(t) = e.shown_value(" motion") {
            m = m.then(transform(t));
        }
        let attribute = e.seen("transform").filter(|_| style.transform.is_empty());
        let mut area = Rect::new(0.0, 0.0, self.viewport.0, self.viewport.1);
        if style.is_transformed() || attribute.is_some() && style.transform_origin != (rustium_css::Lp::ZERO, rustium_css::Lp::ZERO) {
            let own = |t: &Token| ["fill-box", "content-box", "stroke-box", "border-box"].iter().any(|b| t.is_ident(b));
            if style.raw("transform-box").is_some_and(|v| v.iter().any(own)) {
                area = self.bounding_box(n, &style, depth).unwrap_or(area);
                let stroked = ["stroke-box", "border-box"].iter().any(|b| style.raw("transform-box").is_some_and(|v| v.iter().any(|t| t.is_ident(b))));
                if stroked && style.raw("stroke").is_some_and(|v| !v.iter().any(|t| t.is_ident("none"))) {
                    let by = -self.stroke_width(&style) / 2.0;
                    area = area.inset(by, by, by, by);
                }
            }
        }
        if style.is_transformed() {
            // The depth goes by how the parent is looked at.
            let up = self.doc.parent(n).and_then(|p| self.styles.get(p)).filter(|s| !s.raw.is_empty());
            if let Some(d) = up.and_then(|s| s.perspective()).filter(|_| self.used.is_none()) {
                let (w, h) = self.viewport;
                let at = up.map(|s| s.perspective_origin()).map_or((0.0, 0.0), |o| (o.0.resolve(w), o.1.resolve(h)));
                let near = crate::Space::translate(at.0, at.1, 0.0).then(crate::Space::perspective(d.max(1.0))).then(crate::Space::translate(-at.0, -at.1, 0.0));
                if let (Some(a), Some(back)) = (near.then(crate::transform_space(&style, area)).projection().affine(), crate::transform_matrix(&style, area).invert()) {
                    m = m.then(a).then(back);
                }
            }
            let motion = crate::path::motion(&style, &area, None, (self.doc, self.styles));
            if motion.is_some() {
                let mut placed = (*style).clone();
                placed.motion = motion;
                m = m.then(crate::transform_matrix(&placed, area));
            } else {
                m = m.then(crate::transform_matrix(&style, area));
            }
        }
        if let Some(t) = attribute {
            let o = &style.transform_origin;
            let (x, y) = (area.x0 + o.0.resolve(area.w()), area.y0 + o.1.resolve(area.h()));
            m = m.then(Matrix::translate(x, y)).then(transform(t)).then(Matrix::translate(-x, -y));
        }
        self.current = n;
        if matches!(self.mode, Mode::Boxes(_)) && self.used.is_none() {
            let b = self.bounding_box(n, &style, depth).unwrap_or_default().map(&m);
            if let Mode::Boxes(l) = &mut self.mode {
                l.push((n, b));
            }
        }
        match self.mode {
            Mode::Draw if self.has_effects(&style) => return self.with_effects(n, &style, &m, depth),
            Mode::Probe(..) if style.raw("clip-path").is_some() => {
                let bounds = self.bounding_box(n, &style, depth).unwrap_or_default();
                let area = self.clip.bounds;
                let clip = self.clipped(&style, &bounds, &m, &area, depth);
                let saved = std::mem::replace(&mut self.clip, clip);
                self.body(n, &style, &m, depth, 1.0);
                self.clip = saved;
                return;
            }
            _ => {}
        }
        // Containers do not have an area of their own otherwise.
        if style.text.pointer_events == PointerEvents::BoundingBox {
            if let Mode::Probe(x, y, _) = self.mode {
                let r = self.bounding_box(n, &style, depth);
                let inside = |r: Rect| m.invert().map(|i| i.apply(x, y)).is_some_and(|p| p.0 >= r.x0 && p.0 <= r.x1 && p.1 >= r.y0 && p.1 <= r.y1);
                if r.is_some_and(inside) && self.reachable(&style) {
                    self.found();
                }
                if !matches!(e.name.as_str(), "g" | "a" | "svg" | "switch" | "use" | "text") {
                    return;
                }
            }
        }
        let first = if let Mode::Stencil(l) = &self.mode { l.len() } else { 0 };
        self.body(n, &style, &m, depth, style.opacity);
        // Shapes that clip can be clipped themselves.
        if let (Mode::Stencil(_), Some(id)) = (&self.mode, clip_reference(&style)) {
            let bounds = self.bounding_box(n, &style, depth).unwrap_or_default();
            let area = self.clip.bounds;
            let mask = self.clip_mask(id, &bounds, &m, &area, depth + 8);
            if let (Mode::Stencil(l), Some(mask)) = (&mut self.mode, mask) {
                l[first..].iter_mut().for_each(|l| l.multiply(&mask));
            }
        }
    }

    /// Whether the parts of an element cover each other, so that opacity
    /// applies to all of them together.
    fn overlaps(&self, e: &Element, s: &ComputedStyle) -> bool {
        match e.name.as_str() {
            "path" | "line" | "polyline" | "polygon" | "rect" | "circle" | "ellipse" => {
                let stroked = s.text.stroke != SvgPaint::None && self.stroke_width(s) > 0.0;
                s.text.fill != SvgPaint::None && stroked || markers::any(s)
            }
            _ => true,
        }
    }

    fn mode_measures(&self) -> bool {
        matches!(self.mode, Mode::Measure(_))
    }

    /// The outline of a basic shape or path that another element refers to.
    fn shape_of(&self, n: NodeId, e: &Element) -> Option<Outline> {
        self.outline(e, &*self.style(n)?, 0.05)
    }

    /// The outline of a basic shape or path.
    fn outline(&self, e: &Element, style: &ComputedStyle, tolerance: f32) -> Option<Outline> {
        let get = |name: &str| self.geometry(style, name).unwrap_or(0.0);
        let mut shape = Outline::new(tolerance);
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
            "path" => match style.raw("d").map(|d| &**d) {
                Some([Token::Function(f), rest @ ..]) if f.eq_ignore_ascii_case("path") => {
                    if let Some(Token::String(d)) = rest.iter().find(|t| matches!(t, Token::String(_))) {
                        shape.path_data(d);
                    }
                }
                _ => shape.path_data(e.seen("d").unwrap_or("")),
            },
            "rect" => {
                let r = Rect::new(get("x"), get("y"), get("width"), get("height"));
                if r.is_empty() {
                    return None;
                }
                let (rx, ry) = (self.geometry(style, "rx"), self.geometry(style, "ry"));
                let (rx, ry) = (rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0));
                let c = (rx.clamp(0.0, r.w() / 2.0), ry.clamp(0.0, r.h() / 2.0));
                let p = Path::rounded(&r, &[c; 4]);
                shape.lines.extend(p.polygons.into_iter().map(|points| Line { points, closed: true }));
            }
            "circle" => ellipse(&mut shape, get("cx"), get("cy"), get("r"), get("r")),
            "ellipse" => {
                let (rx, ry) = (self.geometry(style, "rx"), self.geometry(style, "ry"));
                ellipse(&mut shape, get("cx"), get("cy"), rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0));
            }
            "line" => {
                let get = |name: &str| self.coordinate(e, name).unwrap_or(0.0);
                shape.polygon(&[get("x1"), get("y1"), get("x2"), get("y2")], false);
            }
            "polyline" => shape.polygon(&numbers(e.seen("points").unwrap_or("")), false),
            "polygon" => shape.polygon(&numbers(e.seen("points").unwrap_or("")), true),
            _ => return None,
        }
        Some(shape)
    }

    /// Draws an element whose transform and effects are taken care of.
    fn body(&mut self, n: NodeId, style: &ComputedStyle, m: &Matrix, depth: usize, opacity: f32) {
        let Some(e) = self.doc.element(n) else { return };
        if opacity < 1.0 && matches!(self.mode, Mode::Draw) && self.overlaps(e, style) {
            return self.group(n, style, m, depth, opacity);
        }
        let sized = self.sized.take();
        let get = |name: &str| self.geometry(style, name).unwrap_or(0.0);
        match e.name.as_str() {
            "g" | "a" => return self.children(n, m, depth),
            "switch" => {
                let fits = |c: &&NodeId| self.doc.element(**c).is_some_and(suits);
                if let Some(&c) = self.doc.children(n).iter().find(fits) {
                    self.element(c, m, depth + 1);
                }
                return;
            }
            "svg" | "symbol" => {
                if e.name == "symbol" && sized.is_none() {
                    return;
                }
                let (w, h) = self.viewport;
                let (sw, sh) = sized.unwrap_or_default();
                let w = sw.or_else(|| self.coordinate(e, "width")).unwrap_or(w);
                let h = sh.or_else(|| self.coordinate(e, "height")).unwrap_or(h);
                let area = Rect::new(get("x"), get("y"), w, h);
                if area.is_empty() {
                    return;
                }
                let saved = self.clip.clone();
                if style.clips() && !matches!(self.mode, Mode::Measure(_)) {
                    self.clip = self.clip.intersect(&area, &[(0.0, 0.0); 4], m);
                }
                self.viewport_element(n, &area, m, depth);
                self.clip = saved;
                return;
            }
            "use" => {
                let found = self.instance.and_then(|i| i.instance(n)).or_else(|| self.styles.instance(n));
                let Some((copy, target)) = found.and_then(|i| Some((i, i.target?))) else { return };
                let around = if copy.has_context_paint() && matches!(self.mode, Mode::Draw) {
                    let bounds = self.bounding_box(n, style, depth).unwrap_or_default();
                    Some(self.surroundings(style, bounds, m))
                } else {
                    None
                };
                let get = |name: &str| self.geometry(style, name).unwrap_or(0.0);
                let inner = m.then(Matrix::translate(get("x"), get("y")));
                let size = (self.coordinate(e, "width"), self.coordinate(e, "height"));
                let saved = (self.instance, self.used, self.around.clone());
                self.instance = Some(copy);
                self.used = self.used.or(Some(n));
                if around.is_some() {
                    self.around = around;
                }
                let t = self.doc.element(target);
                self.sized = Some(size).filter(|_| t.is_some_and(|t| matches!(t.name.as_str(), "svg" | "symbol")));
                self.element(target, &inner, depth + 1);
                self.sized = None;
                (self.instance, self.used, self.around) = saved;
                return;
            }
            "text" => return self.text(n, m),
            "image" => return self.image(e, style, m),
            "foreignObject" => return self.foreign_object(n, style, m),
            "circle" | "ellipse" if self.mode_measures() => {
                let (rx, ry) = match e.name.as_str() {
                    "circle" => (Some(get("r")), None),
                    _ => (self.geometry(style, "rx"), self.geometry(style, "ry")),
                };
                let (rx, ry) = (rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0));
                if rx > 0.0 && ry > 0.0 {
                    return self.mode.measure(Rect::new(get("cx") - rx, get("cy") - ry, 2.0 * rx, 2.0 * ry).map(m));
                }
            }
            "rect" if self.mode_measures() => {
                // Even without an area, it has a place.
                let r = Rect::new(get("x"), get("y"), get("width"), get("height"));
                if r.is_empty() && r.w() >= 0.0 && r.h() >= 0.0 {
                    return self.mode.measure(r.map(m));
                }
            }
            _ => {}
        }
        let Some(shape) = self.outline(e, style, 1.0 / m.mean_scale().max(1e-6)) else { return };
        if !shape.lines.is_empty() {
            self.fill_and_stroke(&shape, &shape.bounds(), style, opacity, m, e.name != "line");
        }
    }

    /// Paints the boxes inside an element for other kinds of content.
    fn foreign_object(&mut self, n: NodeId, style: &ComputedStyle, m: &Matrix) {
        let get = |name: &str| self.geometry(style, name).unwrap_or(0.0);
        let area = Rect::new(get("x"), get("y"), get("width"), get("height"));
        let boxes = self.foreign.iter().find(|f| f.node == Some(n));
        match &mut self.mode {
            Mode::Measure(_) => self.mode.measure(area.map(m)),
            Mode::Locate(l) => l.push((n, *m)),
            Mode::Stencil(_) | Mode::Boxes(_) => {}
            Mode::Draw | Mode::Probe(..) => {
                let (Some(scene), Some(boxes)) = (self.scene, boxes) else { return };
                let (Some(fonts), Some(res)) = (self.fonts.as_deref_mut(), self.res.as_deref_mut()) else { return };
                let at = if let Mode::Probe(x, y, _) = self.mode { Some((x, y)) } else { None };
                let hit = crate::paint_foreign(scene, boxes, m, &self.clip, at, self.canvas, fonts, res);
                if let Mode::Probe(_, _, found) = &mut self.mode {
                    found.extend(hit.into_iter().map(|hit| self.used.unwrap_or(hit)));
                }
            }
        }
    }

    /// What `context-fill` and `context-stroke` mean inside a copy.
    fn surroundings(&self, s: &ComputedStyle, bounds: Rect, m: &Matrix) -> Rc<Around> {
        let (fill, stroke) = (s.text.fill.clone(), s.text.stroke.clone());
        Rc::new(Around { fill, stroke, current: s.text.color, bounds, m: *m, outer: self.around.clone() })
    }

    fn fill_and_stroke(&mut self, shape: &Outline, bounds: &Rect, s: &ComputedStyle, opacity: f32, m: &Matrix, fill: bool) {
        let t = &s.text;
        match &mut self.mode {
            Mode::Draw => {}
            Mode::Measure(_) => return self.mode.measure(bounds.map(m)),
            Mode::Stencil(l) => {
                if t.visible {
                    let even_odd = s.raw("clip-rule").is_some_and(|v| v.iter().any(|t| t.is_ident("evenodd")));
                    l.push(Mask::from_path(&shape.fill(even_odd), m, &self.clip.bounds));
                }
                return;
            }
            Mode::Probe(..) => return self.probe(shape, s, m, fill),
            Mode::Locate(_) | Mode::Boxes(_) => return,
        }
        if !t.visible {
            return;
        }
        // Parts that are not mentioned follow in the usual order.
        const PARTS: [&str; 3] = ["fill", "stroke", "markers"];
        let named = s.raw("paint-order").map(|v| &**v).unwrap_or_default();
        let mut order: Vec<&str> = Vec::with_capacity(3);
        let mentioned = named.iter().filter_map(|t| PARTS.into_iter().find(|n| t.is_ident(n)));
        for part in mentioned.chain(PARTS) {
            if !order.contains(&part) {
                order.push(part);
            }
        }
        for part in order {
            match part {
                "fill" if fill && t.fill != SvgPaint::None => {
                    let path = shape.fill(t.fill_even_odd);
                    self.paint((&path, m), &t.fill, t.fill_opacity * opacity, bounds, t.color, m);
                }
                "stroke" if t.stroke != SvgPaint::None && self.stroke_width(s) > 0.0 => {
                    let (path, at) = self.stroke(shape, s, m);
                    self.paint((&path, &at), &t.stroke, t.stroke_opacity * opacity, bounds, t.color, m);
                }
                "markers" if !shape.marks.is_empty() && markers::any(s) => self.markers(&shape.marks, s, bounds, m),
                _ => {}
            }
        }
    }

    fn stroke_width(&self, s: &ComputedStyle) -> f32 {
        let (w, h) = self.viewport;
        s.text.stroke_width + s.text.stroke_part * ((w * w + h * h) / 2.0).sqrt()
    }

    /// The outline of a stroke, and where it is.
    fn stroke(&self, shape: &Outline, s: &ComputedStyle, m: &Matrix) -> (Path, Matrix) {
        let t = &s.text;
        let line = Stroke {
            width: self.stroke_width(s),
            round_cap: t.stroke_round_cap,
            square_cap: t.stroke_square_cap,
            round_join: t.stroke_join == LineJoin::Round,
            bevel_join: t.stroke_join == LineJoin::Bevel,
            miter_limit: self.lengths(s, "stroke-miterlimit").first().copied().unwrap_or(4.0),
        };
        let (mut moved, mut at) = (None, *m);
        if keyword(s, "vector-effect") == "non-scaling-stroke" && self.base > 0.0 {
            // The line is drawn outside of all transforms.
            let k = Matrix::scale(1.0 / self.base, 1.0 / self.base).then(*m);
            let mut o = Outline::new(1.0 / self.base);
            let map = |l: &Line| Line { points: l.points.iter().map(|p| k.apply(p.0, p.1)).collect(), closed: l.closed };
            o.lines = shape.lines.iter().map(map).collect();
            moved = Some(o);
            at = Matrix::scale(self.base, self.base);
        }
        let shape = moved.as_ref().unwrap_or(shape);
        let mut dashes = self.lengths(s, "stroke-dasharray");
        if dashes.iter().sum::<f32>() > 0.0 && dashes.iter().all(|&d| d >= 0.0) {
            let mut offset = self.lengths(s, "stroke-dashoffset").first().copied().unwrap_or(0.0);
            let wanted = self.doc.element(self.current).and_then(|e| e.seen("pathLength"));
            if let Some(wanted) = wanted.and_then(|v| v.trim().parse::<f32>().ok()).filter(|w| *w >= 0.0) {
                if wanted == 0.0 {
                    return (shape.stroke(&line), at);
                }
                let k = shape.length() / wanted;
                dashes.iter_mut().for_each(|d| *d *= k);
                offset *= k;
            }
            return (shape.dashed(&dashes, offset).stroke(&line), at);
        }
        (shape.stroke(&line), at)
    }

    /// Whether the pointer is on a shape (SVG 2 §15.6).
    fn probe(&mut self, shape: &Outline, s: &ComputedStyle, m: &Matrix, fill: bool) {
        use PointerEvents as On;
        let Mode::Probe(x, y, _) = self.mode else { return };
        let t = &s.text;
        let on = t.pointer_events;
        if !self.reachable(s) {
            return;
        }
        let painted = on.is_painted();
        // Points right on the edge count.
        const AROUND: [(f32, f32); 5] = [(0.0, 0.0), (-1e-3, -1e-3), (1e-3, -1e-3), (-1e-3, 1e-3), (1e-3, 1e-3)];
        let inside = |p: &Path, m: &Matrix| {
            m.invert().is_some_and(|i| AROUND.iter().map(|d| i.apply(x + d.0, y + d.1)).any(|(x, y)| p.contains(x, y)))
        };
        let whole = matches!(on, On::Visible | On::All);
        let in_fill = whole || matches!(on, On::VisibleFill | On::Fill | On::BoundingBox) || painted && t.fill != SvgPaint::None;
        let in_stroke = whole || matches!(on, On::VisibleStroke | On::Stroke) || painted && t.stroke != SvgPaint::None;
        let mut found = in_fill && fill && inside(&shape.fill(t.fill_even_odd), m);
        if !found && in_stroke && self.stroke_width(s) > 0.0 {
            let (path, at) = self.stroke(shape, s, m);
            found = inside(&path, &at);
        }
        if found {
            self.found();
        }
    }

    /// Whether the pointer can find an element where it is.
    fn reachable(&self, s: &ComputedStyle) -> bool {
        use PointerEvents as On;
        let Mode::Probe(x, y, _) = self.mode else { return false };
        let on = s.text.pointer_events;
        let sees = s.text.visible || matches!(on, On::Painted | On::Fill | On::Stroke | On::All | On::BoundingBox);
        on != On::None && !s.is_inert() && sees && self.clip.contains(x, y)
    }

    fn found(&mut self) {
        if let Mode::Probe(_, _, found) = &mut self.mode {
            found.push(self.used.unwrap_or(self.current));
        }
    }

    /// Draws an element with all its parts at the same opacity.
    fn group(&mut self, n: NodeId, s: &ComputedStyle, m: &Matrix, depth: usize, opacity: f32) {
        let mut b = self.clip.bounds.intersect(&self.canvas.bounds());
        let shape = self.doc.element(n).is_some_and(|e| matches!(e.name.as_str(), "path" | "rect" | "circle" | "ellipse"));
        if shape && !markers::any(s) {
            // Miters can reach far, but not further than their limit.
            let Some(r) = self.bounding_box(n, s, depth) else { return };
            let limit = self.lengths(s, "stroke-miterlimit").first().copied().unwrap_or(4.0).max(1.5);
            let pad = self.stroke_width(s) * limit * m.mean_scale().max(self.base) + 2.0;
            b = b.intersect(&Bounds::around(&r.map(m).inset(-pad, -pad, -pad, -pad)));
        }
        if b.is_empty() {
            return;
        }
        let mut layer = Canvas::layer(&b);
        let clip = self.clip.clone();
        self.onto(&mut layer, clip, Mode::Draw).body(n, s, m, depth, 1.0);
        self.sized = None;
        self.canvas.draw_layer(&layer, opacity);
    }

    /// The element that an address refers to, from the one being drawn.
    fn find(&self, url: &str) -> Option<NodeId> {
        let own = self.doc.referred(self.current, url);
        own.or_else(|| self.doc.referred(self.root, url)).or_else(|| self.doc.referred(self.doc.page, url))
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
}

/// Whether an element suits the user (SVG 2 §5.7).
pub fn suits(e: &Element) -> bool {
    let language = |l: &str| l.trim().split('-').next().is_some_and(|l| l.eq_ignore_ascii_case("en"));
    let speaks = e.seen("systemLanguage").is_none_or(|l| l.split(',').any(language));
    speaks && e.seen("requiredExtensions").is_none()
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
        let svg = |body: &str| format!("<svg xmlns='http://www.w3.org/2000/svg' width='100' height='100' viewBox='0 0 100 100'>{body}</svg>");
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
        let svg = |body: &str| format!("<svg xmlns='http://www.w3.org/2000/svg' width='100' height='100' viewBox='0 0 100 100'>{body}</svg>");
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
