//! Boxes whose edges follow shapes, as `border-shape` asks for.
use super::*;
use crate::canvas::Bounds;
use rustium_css::effects::ClipPath;

/// The edges of such a box.
pub(crate) struct Rim {
    /// The outer edge, or the middle of the border if there is only one shape.
    path: Path,
    /// The inner edge, if there are two.
    inner: Option<Path>,
    /// How wide the border along a single shape is.
    width: f32,
    pub color: Color,
}

impl Rim {
    pub fn new(f: &Fragment, x: f32, y: f32) -> Option<Rim> {
        let s = &f.style;
        if s.raw.is_empty() || !matches!(f.kind, FragmentKind::Box | FragmentKind::Replaced(_)) {
            return None;
        }
        let (outer, inner) = s.border_shape()?;
        let course = s.text.course();
        let ([a, c], [b, d]) = (course.block_sides(), course.inline_sides());
        // The first side that has a border says what it looks like.
        let side = [a, b, c, d].into_iter().find(|&i| s.border(i) > 0.0).unwrap_or(a);
        let of = |c: &ClipPath| clip_outline(f, x, y, c);
        let width = if inner.is_none() { s.border(side) } else { 0.0 };
        Some(Rim { path: of(&outer), inner: inner.as_ref().map(of), width, color: s.border_color(side) })
    }

    /// Whether there is a border.
    pub fn is_drawn(&self) -> bool {
        self.color.a != 0 && (self.width > 0.0 || self.inner.is_some())
    }

    /// Whether a point is within the outer edge.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.path.contains(x, y) || self.width > 0.0 && !is_flat(&self.path) && along(&self.path, self.width, 0.1).contains(x, y)
    }

    /// A rectangle around all of it.
    pub fn around(&self) -> Rect {
        extent(&self.path).map_or(Rect::new(0.0, 0.0, 0.0, 0.0), |r| {
            let w = self.width / 2.0;
            r.inset(-w, -w, -w, -w)
        })
    }

    /// What is within the outer edge once that has moved outwards.
    pub fn outside(&self, by: f32, m: &Matrix, limit: &Bounds) -> Mask {
        grown(&self.path, self.width / 2.0 + by, m, limit)
    }
    /// What is within the inner edge once that has moved outwards.
    pub fn inside(&self, by: f32, m: &Matrix, limit: &Bounds) -> Mask {
        grown(self.inner.as_ref().unwrap_or(&self.path), by - self.width / 2.0, m, limit)
    }
    /// Where contents are cut off.
    pub fn cut(&self, s: &ComputedStyle, m: &Matrix, limit: &Bounds) -> Mask {
        match s.clip_margin() {
            _ if is_scrolled(s) => self.inside(0.0, m, limit),
            (Some(ClipBox::Border), by) => self.outside(by, m, limit),
            (_, by) => self.inside(by, m, limit),
        }
    }
    /// What the background covers.
    pub fn ground(&self, m: &Matrix, limit: &Bounds) -> Mask {
        grown(self.inner.as_ref().unwrap_or(&self.path), 0.0, m, limit)
    }
}

fn extent(p: &Path) -> Option<Rect> {
    let mut r: Option<Rect> = None;
    for &(x, y) in p.polygons.iter().flatten() {
        let r = r.get_or_insert(Rect { x0: x, y0: y, x1: x, y1: y });
        *r = Rect { x0: r.x0.min(x), y0: r.y0.min(y), x1: r.x1.max(x), y1: r.y1.max(y) };
    }
    r
}

/// Whether there is nothing inside of a path.
fn is_flat(p: &Path) -> bool {
    extent(p).is_none_or(|r| r.is_empty())
}

/// A line along a path.
fn along(path: &Path, width: f32, tolerance: f32) -> Path {
    let mut o = svg::Outline::new(tolerance);
    let line = |p: &Vec<(f32, f32)>| {
        let far = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).hypot(a.1 - b.1) > 0.01;
        let mut points: Vec<(f32, f32)> = Vec::with_capacity(p.len());
        for &q in p {
            if points.last().is_none_or(|&l| far(l, q)) {
                points.push(q);
            }
        }
        while points.len() > 1 && !far(points[0], points[points.len() - 1]) {
            points.pop();
        }
        svg::Line { points, closed: true }
    };
    o.lines = path.polygons.iter().map(line).collect();
    // Not so far that cusps between curves grow spikes.
    o.stroke(&svg::Stroke { width, miter_limit: 20.0, ..Default::default() })
}

/// The inside of a path that every point of was moved outwards, or inwards
/// where the distance is negative.
fn grown(path: &Path, by: f32, m: &Matrix, limit: &Bounds) -> Mask {
    if is_flat(path) {
        return Mask::from_path(&Path::default(), m, limit);
    }
    let mask = Mask::from_path(path, m, limit);
    if by.abs() < 0.01 {
        return mask;
    }
    let line = Mask::from_path(&along(path, by.abs() * 2.0, 0.1 / m.mean_scale().max(0.01)), m, limit);
    if by > 0.0 {
        let mut all = line;
        all.unite(&mask);
        all
    } else {
        let mut left = line.rest_of(&mask.bounds);
        left.multiply(&mask);
        left
    }
}

impl Painter<'_> {
    /// Fills what one mask covers and another does not.
    pub(crate) fn fill_between(&mut self, outer: Mask, inner: &Mask, color: Color, cx: &Context) {
        let mut mask = inner.rest_of(&outer.bounds);
        mask.multiply(&outer);
        if let (Target::Canvas(c), false) = (&mut self.target, mask.bounds.is_empty()) {
            c.fill_mask(&mask, 0, 0, &premultiply(color), &cx.clip);
        }
    }

    /// The shadow of such a box, or the one inside of it.
    pub(crate) fn paint_rim_shadow(&mut self, b: &Shadow, s: &ComputedStyle, rim: &Rim, cx: &Context) {
        let color = b.color.unwrap_or(s.text.color);
        if color.a == 0 || cx.clip.is_empty() {
            return;
        }
        let sigma = b.blur / 2.0 * cx.m.mean_scale();
        let (v, pad) = (cx.clip.bounds, (sigma * 3.0).ceil() as i32 + 2);
        let limit = Bounds { x0: v.x0 - pad, y0: v.y0 - pad, x1: v.x1 + pad, y1: v.y1 + pad };
        let moved = cx.m.then(Matrix::translate(b.x, b.y));
        let (mut mask, clip) = if b.inset {
            let edge = rim.inside(0.0, &cx.m, &v);
            if edge.bounds.is_empty() {
                return;
            }
            (rim.inside(-b.spread, &moved, &limit).rest_of(&limit), edge)
        } else {
            (rim.outside(b.spread, &moved, &limit), rim.outside(0.0, &cx.m, &v).rest_of(&v))
        };
        if mask.bounds.is_empty() {
            return;
        }
        if sigma >= 0.3 {
            mask = mask.blurred(sigma);
        }
        let clip = cx.clip.intersect_mask(clip);
        if let Target::Canvas(c) = &mut self.target {
            c.fill_mask(&mask, 0, 0, &premultiply(color), &clip);
        }
    }

    pub(crate) fn paint_rim(&mut self, rim: &Rim, cx: &Context) {
        if rim.is_drawn() {
            let b = &cx.clip.bounds;
            self.fill_between(rim.outside(0.0, &cx.m, b), &rim.inside(0.0, &cx.m, b), rim.color, cx);
        }
    }

    /// An outline that follows the shape.
    pub(crate) fn paint_rim_outline(&mut self, rim: &Rim, from: f32, w: f32, double: bool, color: Color, cx: &Context) {
        let b = cx.clip.bounds;
        let mut ring = |a: f32, z: f32| self.fill_between(rim.outside(z, &cx.m, &b), &rim.outside(a, &cx.m, &b), color, cx);
        if double && w >= 3.0 {
            let part = (w / 3.0).ceil();
            ring(from, from + part);
            ring(from + w - part, from + w);
        } else {
            ring(from, from + w);
        }
    }
}
