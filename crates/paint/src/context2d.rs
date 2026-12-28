//! The drawing state and operations of a 2D canvas context (HTML Standard
//! §4.12.5), without anything that belongs to scripts.

use crate::bitmap::{Bitmap, DeepImage, GradientPaint, GradientShape, ImagePaint};
use crate::blend::{composite, Operator};
use crate::canvas::{deepened, flattened, premultiply, Bounds, Canvas, Clip, Deep, Matrix, Paint, Path, PathBuilder, Pixel, Rect};
use crate::svg::{arc_density, Line, Outline, Stroke};
use rustium_css::gradient::Space;
use rustium_css::effects::Filter;
use rustium_css::style::{ColorStop, TextStyle};
use rustium_css::Color;
use rustium_layout::{FontContext, FontMetrics};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Copy, Debug)]
pub enum GradientKind {
    Linear([f32; 4]),
    /// Centre and radius of the first circle, then of the second.
    Radial([f32; 6]),
    /// Angle and centre.
    Conic([f32; 3]),
}

pub struct Gradient {
    pub kind: GradientKind,
    pub stops: RefCell<Vec<(f32, Color)>>,
}

pub struct Pattern {
    pub bitmap: Rc<Bitmap>,
    pub repeat: (bool, bool),
    pub transform: Cell<Matrix>,
}

#[derive(Clone)]
pub enum Fill {
    Color(Color),
    Gradient(Rc<Gradient>),
    Pattern(Rc<Pattern>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Align {
    Start,
    End,
    Left,
    Right,
    Center,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Baseline {
    Top,
    Hanging,
    Middle,
    Alphabetic,
    Ideographic,
    Bottom,
}

/// What `save()` saves.
#[derive(Clone)]
pub struct State {
    pub m: Matrix,
    clip: Clip,
    pub fill: Fill,
    pub stroke: Fill,
    pub line: Stroke,
    pub dash: Vec<f32>,
    pub dash_offset: f32,
    pub alpha: f32,
    pub operator: Operator,
    pub shadow_color: Color,
    pub shadow_blur: f32,
    pub shadow_offset: (f32, f32),
    pub smooth: bool,
    pub text: Rc<TextStyle>,
    pub align: Align,
    pub baseline: Baseline,
    /// The filters, and how they were written.
    pub filters: Rc<(String, Vec<Filter>)>,
    /// The page that filters refer to elements of, as it was then.
    pub page: Option<Rc<(rustium_dom::Document, rustium_css::StyleTree)>>,
}

/// Scales the alpha of another paint.
struct Faded<'a>(&'a dyn Paint, f32);
impl Paint for Faded<'_> {
    fn at(&self, x: f32, y: f32) -> Pixel {
        self.0.at(x, y).map(|v| (v as f32 * self.1 + 0.5) as u8)
    }
    fn row(&self, x: i32, y: i32, out: &mut [Pixel]) {
        self.0.row(x, y, out);
        out.iter_mut().for_each(|p| *p = p.map(|v| (v as f32 * self.1 + 0.5) as u8));
    }
    fn deep(&self, x: f32, y: f32) -> Deep {
        self.0.deep(x, y).map(|v| v * self.1)
    }
}
/// One premultiplied colour in floating point.
struct Tone(Deep);
impl Paint for Tone {
    fn at(&self, _: f32, _: f32) -> Pixel {
        flattened(self.0)
    }
    fn deep(&self, _: f32, _: f32) -> Deep {
        self.0
    }
}

/// A path that is being built. Points are kept flattened.
#[derive(Clone, Default)]
pub struct Path2d {
    lines: Vec<Line>,
}

/// Whether a point lies on the edge of a polygon.
fn on_edge(points: &[(f32, f32)], x: f32, y: f32) -> bool {
    let last = points.last().zip(points.first()).map(|(a, b)| [*a, *b]);
    points.windows(2).map(|w| [w[0], w[1]]).chain(last).any(|[a, b]| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let long = dx * dx + dy * dy;
        let t = if long > 0.0 { (((x - a.0) * dx + (y - a.1) * dy) / long).clamp(0.0, 1.0) } else { 0.0 };
        (a.0 + dx * t - x).hypot(a.1 + dy * t - y) < 1e-4
    })
}

impl Path2d {
    fn last(&self) -> Option<(f32, f32)> {
        self.lines.last().and_then(|l| if l.closed { l.points.first() } else { l.points.last() }).copied()
    }
    /// The subpath that lines are added to, starting one if needed.
    fn open(&mut self, at: (f32, f32)) -> &mut Line {
        if self.lines.last().is_none_or(|l| l.closed) {
            let start = self.last().unwrap_or(at);
            self.lines.push(Line { points: vec![start], closed: false });
        }
        self.lines.last_mut().expect("just added")
    }
    fn add(&mut self, m: &Matrix, points: impl IntoIterator<Item = (f32, f32)>) {
        for (x, y) in points {
            let p = m.apply(x, y);
            if p.0.is_finite() && p.1.is_finite() {
                self.open(p).points.push(p);
            }
        }
    }
    pub fn move_to(&mut self, m: &Matrix, x: f32, y: f32) {
        let p = m.apply(x, y);
        if self.lines.last().is_some_and(|l| !l.closed && l.points.len() == 1) {
            self.lines.pop();
        }
        self.lines.push(Line { points: vec![p], closed: false });
    }
    pub fn line_to(&mut self, m: &Matrix, x: f32, y: f32) {
        let p = m.apply(x, y);
        self.open(p).points.push(p);
    }
    fn curve(&mut self, m: &Matrix, first: (f32, f32), draw: impl FnOnce(&mut PathBuilder)) {
        // Control points are mapped, as curves survive that.
        let start = self.open(m.apply(first.0, first.1)).points.last().copied().unwrap_or_default();
        let mut b = PathBuilder::new(1.0);
        b.move_to(start.0, start.1);
        draw(&mut b);
        let points = b.finish().polygons.pop().unwrap_or_default();
        self.open(start).points.extend(points.into_iter().skip(1));
    }
    pub fn quad_to(&mut self, m: &Matrix, c: [f32; 4]) {
        let (a, b) = (m.apply(c[0], c[1]), m.apply(c[2], c[3]));
        self.curve(m, (c[0], c[1]), |p| p.quad_to(a.0, a.1, b.0, b.1));
    }
    pub fn cubic_to(&mut self, m: &Matrix, c: [f32; 6]) {
        let (a, b, e) = (m.apply(c[0], c[1]), m.apply(c[2], c[3]), m.apply(c[4], c[5]));
        self.curve(m, (c[0], c[1]), |p| p.cubic_to(a.0, a.1, b.0, b.1, e.0, e.1));
    }
    #[allow(clippy::too_many_arguments)]
    pub fn ellipse(&mut self, m: &Matrix, x: f32, y: f32, rx: f32, ry: f32, turn: f32, from: f32, to: f32, left: bool) {
        let tau = std::f32::consts::TAU;
        let mut sweep = to - from;
        if !left && sweep >= tau || left && sweep <= -tau {
            sweep = if left { -tau } else { tau };
        } else {
            // The other way round it is a whole turn that is left, not none.
            sweep = match (left, sweep < 0.0) {
                (false, true) => tau - (-sweep) % tau,
                (true, false) if sweep > 0.0 => sweep % tau - tau,
                _ => sweep,
            };
        }
        let (ts, tc) = turn.sin_cos();
        let n = (sweep.abs() * arc_density(rx.max(ry) * m.mean_scale())).ceil().clamp(1.0, 512.0) as i32;
        let points: Vec<_> = (0..=n)
            .map(|i| {
                let (s, c) = (from + sweep * i as f32 / n as f32).sin_cos();
                let (px, py) = (rx * c, ry * s);
                (x + px * tc - py * ts, y + px * ts + py * tc)
            })
            .collect();
        if self.lines.is_empty() {
            self.move_to(m, points[0].0, points[0].1);
        }
        self.add(m, points);
    }
    pub fn arc_to(&mut self, m: &Matrix, x1: f32, y1: f32, x2: f32, y2: f32, r: f32) {
        let corner = m.apply(x1, y1);
        let start = self.open(corner).points.last().copied().unwrap_or(corner);
        let Some(back) = m.invert() else { return };
        let (x0, y0) = back.apply(start.0, start.1);
        let (a, b) = ((x0 - x1, y0 - y1), (x2 - x1, y2 - y1));
        let (la, lb) = (a.0.hypot(a.1), b.0.hypot(b.1));
        let cross = a.0 * b.1 - a.1 * b.0;
        if r == 0.0 || la < 1e-6 || lb < 1e-6 || cross.abs() < 1e-6 * la * lb {
            return self.line_to(m, x1, y1);
        }
        let (a, b) = ((a.0 / la, a.1 / la), (b.0 / lb, b.1 / lb));
        let half = (a.0 * b.0 + a.1 * b.1).clamp(-1.0, 1.0).acos() / 2.0;
        let reach = r / half.tan();
        let (p, q) = ((x1 + a.0 * reach, y1 + a.1 * reach), (x1 + b.0 * reach, y1 + b.1 * reach));
        let mid = (a.0 + b.0, a.1 + b.1);
        let k = r / half.sin() / mid.0.hypot(mid.1);
        let c = (x1 + mid.0 * k, y1 + mid.1 * k);
        let angle = |p: (f32, f32)| (p.1 - c.1).atan2(p.0 - c.0);
        self.line_to(m, p.0, p.1);
        self.ellipse(m, c.0, c.1, r, r, 0.0, angle(p), angle(q), cross > 0.0);
    }
    pub fn rect(&mut self, m: &Matrix, x: f32, y: f32, w: f32, h: f32) {
        let points = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)].map(|p| m.apply(p.0, p.1)).to_vec();
        self.lines.push(Line { points, closed: true });
        self.move_to(m, x, y);
    }
    pub fn round_rect(&mut self, m: &Matrix, x: f32, y: f32, w: f32, h: f32, mut radii: [(f32, f32); 4]) {
        // Negative sizes flip the shape along with its corners.
        let (mut r, flip) = (Rect::new(x, y, w, h), (w < 0.0, h < 0.0));
        if flip.0 {
            (r.x0, r.x1) = (r.x1, r.x0);
            radii = [radii[1], radii[0], radii[3], radii[2]];
        }
        if flip.1 {
            (r.y0, r.y1) = (r.y1, r.y0);
            radii = [radii[3], radii[2], radii[1], radii[0]];
        }
        let fit = |space: f32, a: f32, b: f32| if a + b > space { space / (a + b) } else { 1.0 };
        let k = [
            fit(r.w(), radii[0].0, radii[1].0),
            fit(r.w(), radii[3].0, radii[2].0),
            fit(r.h(), radii[0].1, radii[3].1),
            fit(r.h(), radii[1].1, radii[2].1),
        ]
        .into_iter()
        .fold(1.0, f32::min);
        let mut points = Path::rounded(&r, &radii.map(|c| (c.0 * k, c.1 * k))).polygons.remove(0);
        if flip.0 != flip.1 {
            points.reverse();
        }
        self.lines.push(Line { points: points.into_iter().map(|p| m.apply(p.0, p.1)).collect(), closed: true });
        self.move_to(m, x, y);
    }
    pub fn close(&mut self) {
        if let Some(l) = self.lines.last_mut().filter(|l| l.points.len() > 1) {
            l.closed = true;
        }
    }
    /// Adds another path under a transform.
    pub fn append(&mut self, m: &Matrix, other: &Path2d) {
        let lines = other.lines.iter();
        self.lines.extend(lines.map(|l| Line { points: l.points.iter().map(|p| m.apply(p.0, p.1)).collect(), closed: l.closed }));
    }
    /// Adds SVG path data.
    pub fn append_data(&mut self, d: &str) {
        let mut o = Outline::new(0.25);
        o.path_data(d);
        self.lines.append(&mut o.lines);
    }
    fn fill(&self, even_odd: bool) -> Path {
        let polygons = self.lines.iter().filter(|l| l.points.len() > 2).map(|l| l.points.clone()).collect();
        Path { polygons, even_odd }
    }
}

pub struct TextMeasure {
    pub width: f32,
    /// How far the ink reaches from the alignment point: left, right, up, down.
    pub ink: [f32; 4],
    pub font: FontMetrics,
    /// The distance from the alphabetic baseline to the one in use.
    pub shift: f32,
    /// The em square above and below it.
    pub em: [f32; 2],
    pub hanging: f32,
    pub ideographic: f32,
}

pub struct Context2d {
    pub canvas: Canvas,
    pub state: State,
    stack: Vec<State>,
    pub path: Path2d,
    /// Scripts may read the pixels: nothing from other sites was drawn.
    pub clean: bool,
    pub opaque: bool,
    /// The colours that the pixels are in.
    pub space: Space,
    /// The pixels are kept in floating point.
    deep: bool,
}

fn clip_of(w: i32, h: i32) -> Clip {
    Clip::new(Bounds { x0: 0, y0: 0, x1: w, y1: h })
}

impl Context2d {
    pub fn new(w: u32, h: u32, text: Rc<TextStyle>, opaque: bool) -> Context2d {
        let canvas = Canvas::new(w as i32, h as i32);
        let state = State {
            m: Matrix::IDENTITY,
            clip: clip_of(w as i32, h as i32),
            fill: Fill::Color(Color::BLACK),
            stroke: Fill::Color(Color::BLACK),
            line: Stroke::default(),
            dash: Vec::new(),
            dash_offset: 0.0,
            alpha: 1.0,
            operator: Operator::SourceOver,
            shadow_color: Color::rgba(0, 0, 0, 0),
            shadow_blur: 0.0,
            shadow_offset: (0.0, 0.0),
            smooth: true,
            text,
            align: Align::Start,
            baseline: Baseline::Alphabetic,
            filters: Rc::default(),
            page: None,
        };
        let mut c = Context2d { canvas, state, stack: Vec::new(), path: Path2d::default(), clean: true, opaque, space: Space::Srgb, deep: false };
        c.erase();
        c
    }
    fn erase(&mut self) {
        self.canvas.pixels.fill(if self.opaque { [0, 0, 0, 255] } else { [0; 4] });
    }
    pub fn is_deep(&self) -> bool {
        self.deep
    }
    /// Keeps the pixels in floating point from now on.
    pub fn with_depth(mut self, deep: bool) -> Context2d {
        self.deep = deep;
        if deep {
            self.canvas.deepen();
        }
        self
    }
    pub fn with_space(mut self, space: Space) -> Context2d {
        self.space = space;
        self
    }
    /// Starts over with another size, or the same one.
    pub fn reset(&mut self, w: u32, h: u32, text: Rc<TextStyle>) {
        *self = Context2d::new(w, h, text, self.opaque).with_space(self.space).with_depth(self.deep);
    }
    /// Empties the picture and leaves everything else as it is.
    pub fn wipe(&mut self) {
        let blank = [0, 0, 0, if self.opaque { 255 } else { 0 }];
        self.canvas.pixels.iter_mut().for_each(|p| *p = blank);
        if self.deep {
            self.canvas.deepen();
        }
    }
    pub fn save(&mut self) {
        // Pages that never restore should not run out of memory.
        if self.stack.len() < 100_000 {
            self.stack.push(self.state.clone());
        }
    }
    pub fn restore(&mut self) -> bool {
        self.stack.pop().map(|s| self.state = s).is_some()
    }

    /// A colour as the canvas has it.
    fn tone(&self, c: Color) -> Color {
        if self.space == Space::Srgb { c } else { crate::spaces::color_in(c, self.space) }
    }
    /// The same with all that is known of it, and without its alpha in it.
    fn deep_tone(&self, c: Color) -> Deep {
        let w = rustium_css::color::Wide::from(c).convert(self.space);
        let or_zero = |v: f64| if v.is_nan() { 0.0 } else { v as f32 };
        [or_zero(w.v[0]), or_zero(w.v[1]), or_zero(w.v[2]), or_zero(w.a).clamp(0.0, 1.0)]
    }
    fn paint_of(&self, c: Color) -> Box<dyn Paint> {
        if !self.deep {
            return Box::new(premultiply(self.tone(c)));
        }
        let [r, g, b, a] = self.deep_tone(c);
        Box::new(Tone([r * a, g * a, b * a, a]))
    }
    /// A picture whose first form was `whole`.
    fn paint_image(&self, image: ImagePaint, whole: &Rc<Bitmap>) -> Box<dyn Paint> {
        if !self.deep {
            return Box::new(image);
        }
        // Copies of another size are in the space of the canvas already.
        let same = (image.bitmap.width, image.bitmap.height) == (whole.width, whole.height) && whole.vector.is_none();
        let pixels = if same { crate::spaces::deep_in(whole, self.space) } else { image.bitmap.pixels.iter().map(|p| deepened(*p)).collect::<Vec<_>>().into() };
        Box::new(DeepImage { image, pixels })
    }
    fn paint_for(&self, fill: &Fill, m: &Matrix) -> Option<Box<dyn Paint>> {
        Some(match fill {
            Fill::Color(c) => self.paint_of(*c),
            Fill::Gradient(g) => {
                // Colours in floating point are only converted at the end.
                let raw = self.deep && self.space == Space::Srgb;
                let mut stops: Vec<ColorStop> =
                    g.stops.borrow().iter().map(|s| ColorStop { color: if self.deep { s.1 } else { self.tone(s.1) }, at: Some((0.0, s.0)) }).collect();
                stops.sort_by(|a, b| a.at.map(|x| x.1).unwrap_or(0.0).total_cmp(&b.at.map(|x| x.1).unwrap_or(0.0)));
                // The newer colours are mixed evenly for the eye.
                if (raw || !self.deep) && stops.iter().any(|s| s.color.exact.is_some()) {
                    let mut all = Vec::new();
                    for s in stops {
                        let last: Option<&ColorStop> = all.last();
                        if let Some((l, a, b)) = last.and_then(|l| Some((l.color, l.at?.1, s.at?.1))).filter(|x| x.2 > x.1) {
                            const PARTS: usize = 32;
                            all.extend((1..PARTS).map(|i| {
                                let t = i as f32 / PARTS as f32;
                                let ok = |c| if raw { c } else { Color { exact: None, ..c } };
                                let color = ok(rustium_css::color::between_modern(l, s.color, t));
                                ColorStop { color, at: Some((0.0, a + (b - a) * t)) }
                            }));
                        }
                        all.push(s);
                    }
                    stops = all;
                }
                let first = stops.first()?.clone();
                if stops.len() == 1 {
                    stops.push(first);
                }
                let (shape, local) = match g.kind {
                    GradientKind::Linear([x0, y0, x1, y1]) => {
                        let (dx, dy) = (x1 - x0, y1 - y0);
                        if dx == 0.0 && dy == 0.0 {
                            return None;
                        }
                        (GradientShape::Linear, Matrix([dx, dy, -dy, dx, x0, y0]))
                    }
                    GradientKind::Radial(c) => {
                        if c[0] == c[3] && c[1] == c[4] && c[2] == c[5] {
                            return None;
                        }
                        (GradientShape::Circles(c), Matrix::IDENTITY)
                    }
                    GradientKind::Conic([angle, x, y]) => {
                        (GradientShape::Conic, Matrix::translate(x, y).then(Matrix::rotate(angle)))
                    }
                };
                let inverse = m.then(local).invert()?;
                if self.deep {
                    let ramp = stops.iter().map(|s| (s.at.map_or(0.0, |a| a.1), self.deep_tone(s.color))).collect();
                    return Some(Box::new(GradientPaint::from_straight_ramp(shape, inverse, ramp)));
                }
                Box::new(GradientPaint::straight(shape, inverse, &stops, false))
            }
            Fill::Pattern(p) => {
                let b = &p.bitmap;
                if b.width == 0 || b.height == 0 {
                    return None;
                }
                let tile = p.transform.get().then(Matrix::scale(b.width as f32, b.height as f32));
                let inverse = m.then(tile).invert()?;
                self.paint_image(ImagePaint { bitmap: crate::spaces::picture_in(b, self.space), inverse, repeat: p.repeat, smooth: self.state.smooth }, b)
            }
        })
    }

    /// Runs a drawing step with the shadow, alpha and compositing in effect.
    fn draw(&mut self, paint: &dyn Paint, step: &dyn Fn(&mut Canvas, &dyn Paint, &Clip)) {
        let s = &self.state;
        let faded = Faded(paint, s.alpha);
        let solid = paint.solid().map(|p| p.map(|v| (v as f32 * s.alpha + 0.5) as u8));
        let paint: &dyn Paint = match &solid {
            Some(p) if !self.deep => p,
            _ if s.alpha < 1.0 => &faded,
            _ => paint,
        };
        let has_shadow = s.shadow_color.a > 0 && (s.shadow_blur > 0.0 || s.shadow_offset != (0.0, 0.0));
        let filters = &s.filters.1;
        if s.operator == Operator::SourceOver && !has_shadow && filters.is_empty() {
            return step(&mut self.canvas, paint, &s.clip);
        }
        let all = self.canvas.bounds();
        // Shadows can fall into view from outside of it.
        let reach = if has_shadow { (s.shadow_blur * 1.5 + s.shadow_offset.0.abs().max(s.shadow_offset.1.abs())).min(4096.0) as i32 + 2 } else { 0 } + crate::effects::reach(filters, 1.0, &Rect::new(0.0, 0.0, 0.0, 0.0));
        let size = ((all.x1 - all.x0) as f32, (all.y1 - all.y0) as f32);
        let around = Bounds { x0: all.x0 - reach, y0: all.y0 - reach, x1: all.x1 + reach, y1: all.y1 + reach };
        let mut layer = Canvas::layer(&around);
        if self.deep {
            layer.deepen();
        }
        step(&mut layer, paint, &Clip::new(around));
        if !filters.is_empty() {
            for f in filters {
                match (f, &s.page) {
                    (Filter::Url(u), Some(p)) => {
                        crate::svg::Outside::filter_apart(&p.0, &p.1, u, &mut layer, size);
                        layer.touch();
                    }
                    _ => crate::effects::filter(&mut layer, std::slice::from_ref(f), 1.0, Color::BLACK),
                }
            }
            // Filters know of eight bits only.
            if self.deep {
                layer.deepen();
            }
        }
        if has_shadow {
            let mask = layer.alpha_mask().blurred(s.shadow_blur / 2.0);
            let mut shade = Canvas::layer(&all);
            let (dx, dy) = (s.shadow_offset.0.round() as i32, s.shadow_offset.1.round() as i32);
            if self.deep {
                shade.deepen();
            }
            shade.fill_mask(&mask, dx, dy, &*self.paint_of(s.shadow_color), &Clip::new(all));
            composite(&mut self.canvas, &shade, s.operator, &s.clip);
        }
        composite(&mut self.canvas, &layer, s.operator, &s.clip);
    }

    fn draw_path(&mut self, path: &Path, m: &Matrix, stroke: bool) {
        let fill = if stroke { self.state.stroke.clone() } else { self.state.fill.clone() };
        let Some(paint) = self.paint_for(&fill, &self.state.m) else { return };
        self.draw(&*paint, &|c, p, clip| c.fill_path(path, m, p, clip));
    }

    /// A path in the space of the canvas, from `path` or the current one.
    fn placed(&self, path: Option<&Path2d>) -> Path2d {
        match path {
            None => self.path.clone(),
            Some(p) => {
                let mut o = Path2d::default();
                o.append(&self.state.m, p);
                o
            }
        }
    }
    pub fn fill(&mut self, path: Option<&Path2d>, even_odd: bool) {
        let p = self.placed(path).fill(even_odd);
        self.draw_path(&p, &Matrix::IDENTITY, false);
    }
    /// The outline of a stroke, in user space.
    fn outline(&self, path: &Path2d) -> Option<Path> {
        let s = &self.state;
        let back = s.m.invert()?;
        let mut o = Outline::new(1.0 / s.m.mean_scale().max(1e-6));
        // Segments without a length are not there, caps or not.
        let back = |l: &Line| {
            let mut points: Vec<_> = l.points.iter().map(|p| back.apply(p.0, p.1)).collect();
            points.dedup();
            Line { points, closed: l.closed }
        };
        o.lines = path.lines.iter().map(back).filter(|l| l.points.len() > 1).collect();
        if !s.dash.is_empty() {
            o = o.dashed(&s.dash, s.dash_offset);
        }
        Some(o.stroke(&s.line))
    }
    pub fn stroke(&mut self, path: Option<&Path2d>) {
        let p = self.placed(path);
        if let Some(o) = self.outline(&p) {
            let m = self.state.m;
            self.draw_path(&o, &m, true);
        }
    }
    /// Draws a ring along a path for an element with the focus.
    pub fn focus_ring(&mut self, path: Option<&Path2d>) {
        let mut ring = self.state.clone();
        (ring.alpha, ring.operator, ring.shadow_color) = (1.0, Operator::SourceOver, Color::rgba(0, 0, 0, 0));
        (ring.dash, ring.filters) = (Vec::new(), Rc::default());
        ring.stroke = Fill::Color(Color::rgb(0x10, 0x10, 0x10));
        ring.line.width = 2.0;
        let old = std::mem::replace(&mut self.state, ring);
        self.stroke(path);
        self.state = old;
    }
    pub fn clip(&mut self, path: Option<&Path2d>, even_odd: bool) {
        let p = self.placed(path).fill(even_odd);
        self.state.clip = self.state.clip.intersect_path(&p, &Matrix::IDENTITY);
    }
    pub fn contains(&self, path: Option<&Path2d>, x: f32, y: f32, even_odd: bool) -> bool {
        if self.state.m.0[..4] == [0.0; 4] {
            return false;
        }
        let p = self.placed(path);
        // The edges count as well.
        p.lines.iter().any(|l| l.points.len() > 1 && on_edge(&l.points, x, y)) || p.fill(even_odd).contains(x, y)
    }
    pub fn stroke_contains(&self, path: Option<&Path2d>, x: f32, y: f32) -> bool {
        let (Some(o), Some(back)) = (self.outline(&self.placed(path)), self.state.m.invert()) else { return false };
        let (x, y) = back.apply(x, y);
        o.contains(x, y) || o.polygons.iter().any(|p| on_edge(p, x, y))
    }

    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let fill = self.state.fill.clone();
        let m = self.state.m;
        let Some(paint) = self.paint_for(&fill, &m) else { return };
        let r = ordered(x, y, w, h);
        self.draw(&*paint, &|c, p, clip| c.fill_rect(&r, &m, p, clip));
    }
    pub fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let mut p = Path2d::default();
        if w == 0.0 || h == 0.0 {
            p.move_to(&Matrix::IDENTITY, x, y);
            p.line_to(&Matrix::IDENTITY, x + w, y + h);
            // There and back again: it has corners, but no ends.
            if w != h {
                p.close();
            }
        } else {
            p.rect(&Matrix::IDENTITY, x, y, w, h);
        }
        self.stroke(Some(&p));
    }
    pub fn clear_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let all = self.canvas.bounds();
        let mut hole = Canvas::layer(&all);
        hole.fill_rect(&ordered(x, y, w, h), &self.state.m, &[0, 0, 0, 255], &Clip::new(all));
        composite(&mut self.canvas, &hole, Operator::DestinationOut, &self.state.clip);
        if self.opaque {
            self.canvas.pixels.iter_mut().for_each(|p| p[3] = 255);
            self.canvas.touch();
            for i in 0..if self.deep { self.canvas.pixels.len() } else { 0 } {
                let p = self.canvas.deep().map_or([0.0; 4], |d| d[i]);
                self.canvas.put_deep(i, [p[0], p[1], p[2], 1.0]);
            }
        }
    }

    /// Draws part of an image (`from`, in its pixels) into a rectangle.
    pub fn draw_image(&mut self, b: &Rc<Bitmap>, from: [f32; 4], to: [f32; 4]) {
        let whole_image = b;
        let b = &crate::spaces::picture_in(b, self.space);
        let (src, dst) = (ordered(from[0], from[1], from[2], from[3]), ordered(to[0], to[1], to[2], to[3]));
        let (bw, bh) = (b.width as f32, b.height as f32);
        if src.is_empty() || bw == 0.0 || bh == 0.0 {
            return;
        }
        // Where the whole image would be, and the part of it that is shown.
        let (kx, ky) = (dst.w() / src.w(), dst.h() / src.h());
        let whole = Rect::new(dst.x0 - src.x0 * kx, dst.y0 - src.y0 * ky, bw * kx, bh * ky);
        let area = dst.intersect(&whole);
        let m = self.state.m;
        // Shrinking averages all pixels, on a copy of the right size.
        let (sx, sy) = (m.0[0].hypot(m.0[1]) * kx, m.0[2].hypot(m.0[3]) * ky);
        let small = self.state.smooth && (sx < 0.75 || sy < 0.75);
        let fit = |n: f32, k: f32| (n * k.min(1.0)).ceil().max(1.0) as u32;
        let own = |n: f32, k: f32| (n * k).round().clamp(1.0, 8192.0) as u32;
        let redrawn = if b.vector.is_some() { b.drawn_at(own(bw, sx), own(bh, sy)) } else { None };
        let bitmap = if let Some(b) = redrawn {
            b
        } else if b.vector.is_some() && self.space != Space::Srgb { b.clone() } else if small { Rc::new(b.scaled(fit(bw, sx), fit(bh, sy))) } else { b.clone() };
        // Drawings have their colours only now.
        let bitmap = if b.vector.is_some() { crate::spaces::picture_in(&bitmap, self.space) } else { bitmap };
        let to_device = m.then(Matrix::translate(whole.x0, whole.y0)).then(Matrix::scale(whole.w(), whole.h()));
        let Some(inverse) = to_device.invert() else { return };
        let paint = self.paint_image(ImagePaint { bitmap, inverse, repeat: (false, false), smooth: self.state.smooth }, whole_image);
        self.draw(&*paint, &|c, p, clip| c.fill_rect(&area, &m, p, clip));
    }

    /// The pixels of an area in floating point, if there are such.
    pub fn deep_pixels(&self, x: i32, y: i32, w: u32, h: u32) -> Option<Vec<Deep>> {
        let deep = self.canvas.deep()?;
        let mut out = vec![[0.0; 4]; w as usize * h as usize];
        for (i, o) in out.iter_mut().enumerate() {
            let (px, py) = (x.saturating_add((i as u32 % w) as i32), y.saturating_add((i as u32 / w) as i32));
            if px >= 0 && py >= 0 && px < self.canvas.width && py < self.canvas.height {
                *o = deep[(py * self.canvas.width + px) as usize];
            }
        }
        Some(out)
    }
    /// `put_pixels` with premultiplied ones in floating point.
    pub fn put_deep(&mut self, data: &[Deep], w: i32, h: i32, x: i32, y: i32, dirty: [i32; 4]) {
        let [dx, dy, dw, dh] = dirty;
        for iy in dy.max(0).max(-y)..dy.saturating_add(dh).min(h).min(self.canvas.height - y) {
            for ix in dx.max(0).max(-x)..dx.saturating_add(dw).min(w).min(self.canvas.width - x) {
                let Some(&[r, g, b, a]) = data.get((iy * w + ix) as usize) else { return };
                self.canvas.put_deep(((y + iy) * self.canvas.width + x + ix) as usize, [r, g, b, if self.opaque { 1.0 } else { a }]);
            }
        }
    }
    /// The pixels of an area, which may reach outside.
    pub fn pixels(&self, x: i32, y: i32, w: u32, h: u32) -> Vec<Pixel> {
        let mut out = vec![[0; 4]; w as usize * h as usize];
        for (i, o) in out.iter_mut().enumerate() {
            let (px, py) = (x.saturating_add((i as u32 % w) as i32), y.saturating_add((i as u32 / w) as i32));
            if px >= 0 && py >= 0 && px < self.canvas.width && py < self.canvas.height {
                *o = self.canvas.pixels[(py * self.canvas.width + px) as usize];
            }
        }
        out
    }
    /// Replaces pixels with those of an image of width `w`; `dirty` is the
    /// part of it to use.
    pub fn put_pixels(&mut self, data: &[[u8; 4]], w: i32, h: i32, x: i32, y: i32, dirty: [i32; 4]) {
        let [dx, dy, dw, dh] = dirty;
        for iy in dy.max(0).max(-y)..dy.saturating_add(dh).min(h).min(self.canvas.height - y) {
            for ix in dx.max(0).max(-x)..dx.saturating_add(dw).min(w).min(self.canvas.width - x) {
                let Some(p) = data.get((iy * w + ix) as usize) else { return };
                let mut c = premultiply(Color::rgba(p[0], p[1], p[2], p[3]));
                if self.opaque {
                    c[3] = 255;
                }
                self.canvas.pixels[((y + iy) * self.canvas.width + x + ix) as usize] = c;
            }
        }
    }
    pub fn bitmap(&self) -> Bitmap {
        let (w, h) = (self.canvas.width as u32, self.canvas.height as u32);
        if let Some(d) = self.canvas.deep() {
            return crate::spaces::deep_picture(w, h, d.to_vec(), self.space);
        }
        crate::spaces::picture_from(w, h, self.canvas.pixels.clone(), self.space)
    }

    // ---- text ---------------------------------------------------------

    /// The outlines of text, and parts of it that have colours of their own.
    fn text_path(&self, text: &str, fonts: &mut FontContext, plain: bool) -> (Path, Vec<(Path, Color)>, TextMeasure) {
        let s = &self.state;
        let text: String = text.chars().map(|c| if matches!(c, '\t' | '\n' | '\x0b' | '\x0c' | '\r') { ' ' } else { c }).collect();
        let shaped = fonts.shape(&text, &s.text);
        let font = fonts.metrics(&s.text);
        // The em square is as high as the font size.
        let k = if font.ascent + font.descent > 0.0 { s.text.font_size / (font.ascent + font.descent) } else { 0.0 };
        let em = [font.ascent * k, font.descent * k];
        let (hanging, ideographic) = fonts.baselines(&s.text);
        let (hanging, ideographic) = (hanging.unwrap_or(font.ascent * 0.8), ideographic.unwrap_or(-font.descent));
        let shift = match s.baseline {
            Baseline::Alphabetic => 0.0,
            Baseline::Top => em[0],
            Baseline::Hanging => hanging,
            Baseline::Middle => (em[0] - em[1]) / 2.0,
            Baseline::Ideographic => ideographic,
            Baseline::Bottom => -em[1],
        };
        let left = match s.align {
            Align::Left => 0.0,
            Align::Right => -shaped.width,
            Align::Center => -shaped.width / 2.0,
            a => if (a == Align::Start) == s.text.rtl { -shaped.width } else { 0.0 },
        };
        let mut path = Path::default();
        let mut parts = Vec::new();
        for g in &shaped.glyphs {
            let layers = if plain { None } else { fonts.color_layers(g.face, g.id, Color::BLACK) };
            let colored = layers.is_some();
            for l in layers.into_iter().flatten() {
                let (p, k) = crate::glyph_path(fonts, g.face, l.glyph, g.size, s.m.mean_scale());
                let m = Matrix::translate(left + g.x, shift + g.y).then(Matrix::scale(k, -k)).then(Matrix(l.transform));
                let place = |p: Vec<(f32, f32)>| p.into_iter().map(|(x, y)| m.apply(x, y)).collect();
                parts.push((Path { polygons: p.polygons.into_iter().map(place).collect(), ..Path::default() }, l.color));
            }
            if colored {
                continue;
            }
            let (p, k) = crate::glyph_path(fonts, g.face, g.id, g.size, s.m.mean_scale());
            for polygon in p.polygons {
                path.polygons.push(polygon.into_iter().map(|(x, y)| (left + g.x + x * k, shift + g.y - y * k)).collect());
            }
        }
        let mut ink = [f32::MIN; 4];
        for &(x, y) in path.polygons.iter().chain(parts.iter().flat_map(|p| &p.0.polygons)).flatten() {
            ink = [ink[0].max(-x), ink[1].max(x), ink[2].max(-y), ink[3].max(y)];
        }
        if path.polygons.is_empty() && parts.is_empty() {
            ink = [0.0; 4];
        }
        (path, parts, TextMeasure { width: shaped.width, ink, font, shift, em, hanging, ideographic })
    }
    pub fn measure(&self, text: &str, fonts: &mut FontContext) -> TextMeasure {
        self.text_path(text, fonts, true).2
    }
    pub fn draw_text(&mut self, text: &str, x: f32, y: f32, max: Option<f32>, stroke: bool, fonts: &mut FontContext) {
        let (path, parts, measure) = self.text_path(text, fonts, stroke);
        let squeeze = max.filter(|&w| w < measure.width).map_or(1.0, |w| w / measure.width);
        if max.is_some_and(|w| w <= 0.0) {
            return;
        }
        let local = Matrix::translate(x, y).then(Matrix::scale(squeeze, 1.0));
        let m = self.state.m.then(local);
        if !stroke {
            self.draw_path(&path, &m, false);
            for (path, color) in parts {
                let own = std::mem::replace(&mut self.state.fill, Fill::Color(color));
                self.draw_path(&path, &m, false);
                self.state.fill = own;
            }
            return;
        }
        let mut p = Path2d::default();
        p.lines = path.polygons.into_iter().map(|points| Line { points, closed: true }).collect();
        let mut placed = Path2d::default();
        placed.append(&local, &p);
        self.stroke(Some(&placed));
    }
}

fn ordered(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x0: x.min(x + w), y0: y.min(y + h), x1: x.max(x + w), y1: y.max(y + h) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> Context2d {
        Context2d::new(20, 20, Rc::new(TextStyle::default()), false)
    }
    fn at(c: &Context2d, x: i32, y: i32) -> Pixel {
        c.canvas.pixels[(y * c.canvas.width + x) as usize]
    }

    #[test]
    fn state_and_transforms() {
        let mut c = context();
        c.save();
        c.state.m = Matrix::translate(5.0, 5.0);
        c.state.fill = Fill::Color(Color::rgba(255, 0, 0, 255));
        c.fill_rect(0.0, 0.0, 5.0, 5.0);
        assert!(c.restore() && !c.restore());
        assert_eq!((at(&c, 4, 4), at(&c, 5, 5), at(&c, 10, 10)), ([0; 4], [255, 0, 0, 255], [0; 4]));
        c.clear_rect(0.0, 0.0, 6.0, 20.0);
        assert_eq!((at(&c, 5, 5), at(&c, 6, 5)), ([0; 4], [255, 0, 0, 255]));
        assert_eq!(c.pixels(6, 5, 1, 1).len(), 1);
    }

    #[test]
    fn colours_in_floating_point() {
        let mut c = Context2d::new(20, 20, Rc::new(TextStyle::default()), false).with_depth(true);
        let near = |c: &Context2d, x: i32, want: Deep| {
            let p = c.deep_pixels(x, 5, 1, 1).unwrap()[0];
            assert!(p.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-4), "{p:?} {want:?}");
        };
        c.put_deep(&[[2.0, -0.5, 0.3, 1.0]], 1, 1, 5, 5, [0, 0, 1, 1]);
        near(&c, 5, [2.0, -0.5, 0.3, 1.0]);
        let whole = Rc::new(c.bitmap());
        assert_eq!(whole.pixels[5 * 20 + 5], [255, 0, 77, 255]);
        c.draw_image(&whole, [0.0, 0.0, 20.0, 20.0], [5.0, 0.0, 20.0, 20.0]);
        near(&c, 10, [2.0, -0.5, 0.3, 1.0]);
        c.state.alpha = 0.3;
        c.fill_rect(10.0, 0.0, 1.0, 20.0);
        near(&c, 10, [1.4, -0.35, 0.21, 1.0]);
        c.clear_rect(0.0, 0.0, 20.0, 20.0);
        near(&c, 10, [0.0; 4]);
    }

    #[test]
    fn strokes_dashes_and_hits() {
        let mut c = context();
        c.state.line.width = 2.0;
        c.state.dash = vec![4.0, 4.0];
        c.path.move_to(&Matrix::IDENTITY, 0.0, 10.0);
        c.path.line_to(&Matrix::IDENTITY, 20.0, 10.0);
        c.stroke(None);
        assert_eq!((at(&c, 1, 9)[3], at(&c, 5, 9)[3], at(&c, 9, 10)[3]), (255, 0, 255));
        assert!(c.stroke_contains(None, 1.0, 10.5) && !c.stroke_contains(None, 5.0, 10.5));
        let mut p = Path2d::default();
        p.ellipse(&Matrix::IDENTITY, 10.0, 10.0, 5.0, 5.0, 0.0, 0.0, 7.0, false);
        assert!(c.contains(Some(&p), 13.0, 10.0, false) && !c.contains(Some(&p), 14.0, 14.0, false));
    }

    #[test]
    fn operators_and_gradients() {
        let mut c = context();
        c.fill_rect(0.0, 0.0, 10.0, 20.0);
        c.state.operator = Operator::SourceIn;
        let g = Gradient { kind: GradientKind::Linear([0.0, 0.0, 20.0, 0.0]), stops: RefCell::new(vec![(0.0, Color::BLACK), (1.0, Color::rgba(255, 255, 255, 255))]) };
        c.state.fill = Fill::Gradient(Rc::new(g));
        c.fill_rect(0.0, 0.0, 20.0, 20.0);
        assert_eq!(at(&c, 15, 5), [0; 4]);
        let p = at(&c, 9, 5);
        assert!(p[3] == 255 && (115..130).contains(&p[0]), "{p:?}");
    }
}
