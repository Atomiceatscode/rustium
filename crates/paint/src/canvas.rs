//! A software canvas: anti-aliased path filling, clipping and compositing.

use crate::blend::Operator;
use crate::record::{Ink, Record};
use rustium_css::Color;
use std::sync::Arc;

/// Premultiplied RGBA.
pub type Pixel = [u8; 4];
/// The same in floating point, where 1 is full. Colours may go beyond that.
pub type Deep = [f32; 4];
pub fn deepened(p: Pixel) -> Deep {
    p.map(|v| v as f32 / 255.0)
}
pub fn flattened(p: Deep) -> Pixel {
    let a = p[3].clamp(0.0, 1.0);
    [p[0].clamp(0.0, a), p[1].clamp(0.0, a), p[2].clamp(0.0, a), a].map(|v| (v * 255.0 + 0.5) as u8)
}

pub fn premultiply(c: Color) -> Pixel {
    let m = |v: u8| ((v as u32 * c.a as u32 + 127) / 255) as u8;
    [m(c.r), m(c.g), m(c.b), c.a]
}

/// An affine transform, in the order of CSS `matrix()`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix(pub [f32; 6]);

impl Matrix {
    pub const IDENTITY: Matrix = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub fn scale(x: f32, y: f32) -> Self {
        Matrix([x, 0.0, 0.0, y, 0.0, 0.0])
    }
    pub fn translate(x: f32, y: f32) -> Self {
        Matrix([1.0, 0.0, 0.0, 1.0, x, y])
    }
    pub fn rotate(radians: f32) -> Self {
        let (s, c) = radians.sin_cos();
        Matrix([c, s, -s, c, 0.0, 0.0])
    }
    /// Applies `inner` first, then `self`.
    pub fn then(self, inner: Matrix) -> Matrix {
        let (a, b) = (self.0, inner.0);
        Matrix([
            a[0] * b[0] + a[2] * b[1],
            a[1] * b[0] + a[3] * b[1],
            a[0] * b[2] + a[2] * b[3],
            a[1] * b[2] + a[3] * b[3],
            a[0] * b[4] + a[2] * b[5] + a[4],
            a[1] * b[4] + a[3] * b[5] + a[5],
        ])
    }
    pub fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        let m = &self.0;
        (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
    }
    pub fn invert(&self) -> Option<Matrix> {
        let [a, b, c, d, e, f] = self.0;
        let det = a * d - b * c;
        if det.abs() < 1e-9 {
            return None;
        }
        let k = 1.0 / det;
        Some(Matrix([d * k, -b * k, -c * k, a * k, (c * f - d * e) * k, (b * e - a * f) * k]))
    }
    /// No rotation or skew, so rectangles stay rectangles.
    pub fn is_axis_aligned(&self) -> bool {
        self.0[1].abs() < 1e-6 && self.0[2].abs() < 1e-6
    }
    /// The uniform scale that best matches the transform.
    pub fn mean_scale(&self) -> f32 {
        let m = &self.0;
        (m[0] * m[3] - m[1] * m[2]).abs().sqrt()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Rect { x0: x, y0: y, x1: x + w, y1: y + h }
    }
    pub fn w(&self) -> f32 {
        self.x1 - self.x0
    }
    pub fn h(&self) -> f32 {
        self.y1 - self.y0
    }
    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        Rect { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }
    pub fn inset(&self, top: f32, right: f32, bottom: f32, left: f32) -> Rect {
        Rect { x0: self.x0 + left, y0: self.y0 + top, x1: self.x1 - right, y1: self.y1 - bottom }
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }
    /// Bounding box after a transform.
    pub fn map(&self, m: &Matrix) -> Rect {
        let p = [m.apply(self.x0, self.y0), m.apply(self.x1, self.y0), m.apply(self.x0, self.y1), m.apply(self.x1, self.y1)];
        Rect {
            x0: p.iter().map(|p| p.0).fold(f32::INFINITY, f32::min),
            y0: p.iter().map(|p| p.1).fold(f32::INFINITY, f32::min),
            x1: p.iter().map(|p| p.0).fold(f32::NEG_INFINITY, f32::max),
            y1: p.iter().map(|p| p.1).fold(f32::NEG_INFINITY, f32::max),
        }
    }
}

/// Integer pixel bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Bounds {
    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
    /// The smallest bounds around both.
    pub(crate) fn unite(&self, o: &Bounds) -> Bounds {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        Bounds { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }
    pub(crate) fn grown(&self, by: i32) -> Bounds {
        Bounds { x0: self.x0 - by, y0: self.y0 - by, x1: self.x1 + by, y1: self.y1 + by }
    }
    pub fn intersect(&self, o: &Bounds) -> Bounds {
        Bounds { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }
    pub(crate) fn around(r: &Rect) -> Bounds {
        // Limits keep the conversion and later arithmetic in range.
        let c = |v: f32| v.clamp(-1e8, 1e8);
        Bounds {
            x0: c(r.x0).floor() as i32,
            y0: c(r.y0).floor() as i32,
            x1: c(r.x1).ceil() as i32,
            y1: c(r.y1).ceil() as i32,
        }
    }
}

/// The corners of a box: their radii, horizontal and vertical, from the top
/// left one clockwise.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Corners {
    pub radii: [(f32, f32); 4],
    /// The kinds of curves; 1 is round. See `rustium_css::effects::corner_shape`.
    pub shape: [f32; 4],
    /// The radii of the box that this one is made from, and how far each edge
    /// was moved inwards, from the top one clockwise.
    pub from: [(f32, f32); 4],
    pub moved: [f32; 4],
}

impl Default for Corners {
    fn default() -> Self {
        [(0.0, 0.0); 4].into()
    }
}
impl From<[(f32, f32); 4]> for Corners {
    fn from(radii: [(f32, f32); 4]) -> Self {
        Corners { radii, shape: [1.0; 4], from: radii, moved: [0.0; 4] }
    }
}
impl From<&[(f32, f32); 4]> for Corners {
    fn from(radii: &[(f32, f32); 4]) -> Self {
        (*radii).into()
    }
}
impl From<&Corners> for Corners {
    fn from(c: &Corners) -> Self {
        *c
    }
}
impl std::ops::Deref for Corners {
    type Target = [(f32, f32); 4];
    fn deref(&self) -> &Self::Target {
        &self.radii
    }
}

impl Corners {
    /// Whether they are all round, or not there.
    pub fn is_usual(&self) -> bool {
        (0..4).all(|i| self.shape[i] == 1.0 || self.from[i].0 <= 0.0 || self.from[i].1 <= 0.0)
    }
    /// Whether the box is just a rectangle.
    pub fn is_square(&self) -> bool {
        let none = |l: &[(f32, f32); 4]| l.iter().all(|r| r.0 <= 0.0 || r.1 <= 0.0);
        none(&self.radii) && (self.is_usual() || none(&self.from))
    }
    /// The same with other radii, for edges that were moved.
    pub fn moved(&self, by: [f32; 4], radii: [(f32, f32); 4]) -> Corners {
        Corners { radii, moved: std::array::from_fn(|i| self.moved[i] + by[i]), ..*self }
    }

    /// What a corner cuts off: a line from the vertical edge to the
    /// horizontal one, as distances from the corner. Empty if nothing is.
    fn line(&self, i: usize) -> Vec<(f32, f32)> {
        let ((rx, ry), k) = (self.from[i], self.shape[i]);
        if rx <= 0.0 || ry <= 0.0 || k >= 10.0 {
            return Vec::new();
        }
        let a = self.moved[if i == 0 || i == 3 { 3 } else { 1 }];
        let b = self.moved[if i < 2 { 0 } else { 2 }];
        // How round the ends are: 1 if they go on straight from the edges, and
        // 0 if they are at right angles to them.
        let middle = 0.5f32.powf(0.5f32.powf(k.abs()));
        let middle = if k < 0.0 { 1.0 - middle } else { middle };
        let bend = (middle / (std::f32::consts::SQRT_2 - 1.0) - std::f32::consts::FRAC_1_SQRT_2).clamp(0.0, 1.0);
        let (mut first, mut last) = (bend, bend);
        let apart = (b - a).clamp(-ry, rx);
        if k < 0.0 && k > f32::NEG_INFINITY && (apart == -ry || apart == rx) && a != b {
            return Vec::new();
        }
        if apart != 0.0 && k.is_finite() {
            // The line that is at a different distance from each end.
            let d = (rx * rx + ry * ry - apart * apart).max(0.0).sqrt();
            let (nx, ny) = (ry * d - rx * apart, ry * apart + rx * d);
            let at = ry * nx / (ry * nx + rx * ny);
            let at = if at.is_finite() { 1.0 - at } else { 0.5 };
            first = if k < 0.0 { (1.0 - at) * 2.0 * bend } else { 1.0 - at * 2.0 * (1.0 - bend) };
            last = 2.0 * bend - first;
        }
        let normal = |x: f32, y: f32| {
            let l = x.hypot(y).max(1e-6);
            (x / l, y / l)
        };
        let n = normal(first * ry, (1.0 - first) * rx);
        let m = normal((1.0 - last) * ry, last * rx);
        let start = (n.0 * a - a, ry + n.1 * a - b);
        let end = (rx + m.0 * b - a, m.1 * b - b);
        if k > 0.0 && (end.0 <= start.0 || start.1 <= end.1) {
            return Vec::new();
        }
        let mut out = Vec::new();
        // The ends go on until they meet the edges.
        if start.0 > 0.0 {
            out.push((0.0, start.1 + start.0 * n.0 / n.1.max(1e-3)));
        }
        if k == f32::NEG_INFINITY || k <= -10.0 {
            out.extend([start, (end.0, start.1), end]);
        } else {
            let e = 0.5f32.powf(k.abs());
            let steps = ((end.0 - start.0).abs().max((start.1 - end.1).abs()).sqrt() * 4.0).ceil().clamp(6.0, 96.0) as i32;
            for s in 0..=steps {
                let (y, x) = (s as f32 / steps as f32 * std::f32::consts::FRAC_PI_2).sin_cos();
                let (p, q) = ((x * x).powf(e), (y * y).powf(e));
                out.push(if k >= 0.0 {
                    (end.0 + (start.0 - end.0) * p, start.1 + (end.1 - start.1) * q)
                } else {
                    (start.0 + (end.0 - start.0) * q, end.1 + (start.1 - end.1) * p)
                });
            }
        }
        if end.1 > 0.0 {
            out.push((end.0 + end.1 * m.1 / m.0.max(1e-3), 0.0));
        }
        out
    }

    /// A box with such corners.
    fn outline(&self, r: &Rect) -> Path {
        let lines: [Vec<(f32, f32)>; 4] = std::array::from_fn(|i| self.line(i));
        // Every row goes from one place to another.
        let mut rows = vec![r.y0, r.y1];
        for (i, l) in lines.iter().enumerate() {
            rows.extend(l.iter().map(|p| if i < 2 { r.y0 + p.1 } else { r.y1 - p.1 }).filter(|y| *y > r.y0 && *y < r.y1));
        }
        rows.sort_by(f32::total_cmp);
        rows.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
        let cut = |i: usize, y: f32| {
            let l = &lines[i];
            let v = if i < 2 { y - r.y0 } else { r.y1 - y };
            let mut most = 0.0f32;
            for w in l.windows(2) {
                let (p, q) = (w[0], w[1]);
                let (low, high) = (p.1.min(q.1), p.1.max(q.1));
                if v >= low && v <= high && high > low {
                    most = most.max(p.0 + (q.0 - p.0) * (v - p.1) / (q.1 - p.1));
                }
            }
            most
        };
        let ends = |y: f32| (r.x0 + cut(0, y).max(cut(3, y)), r.x1 - cut(1, y).max(cut(2, y)));
        let mut path = Path::default();
        let (mut left, mut right) = (Vec::new(), Vec::new());
        let mut close = |left: &mut Vec<(f32, f32)>, right: &mut Vec<(f32, f32)>| {
            if left.len() > 1 {
                let mut p = std::mem::take(right);
                p.extend(left.drain(..).rev());
                path.polygons.push(p);
            }
            left.clear();
            right.clear();
        };
        for w in rows.windows(2) {
            let e = ((w[1] - w[0]) * 0.01).min(1e-3);
            let ((a, b), (c, d)) = (ends(w[0] + e), ends(w[1] - e));
            // A line without width counts still, for what floats beside it.
            if a > b + 1e-3 && c > d + 1e-3 {
                close(&mut left, &mut right);
                continue;
            }
            if a > b + 1e-3 {
                close(&mut left, &mut right);
            }
            let at = |a: f32, b: f32| if a > b { ((a + b) / 2.0, (a + b) / 2.0) } else { (a, b) };
            let ((a, b), (c, d)) = (at(a, b), at(c, d));
            left.extend([(a, w[0]), (c, w[1])]);
            right.extend([(b, w[0]), (d, w[1])]);
            if c > d + 1e-3 {
                close(&mut left, &mut right);
            }
        }
        close(&mut left, &mut right);
        path
    }
}

/// A path as closed polygons in local coordinates; curves are flattened.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    pub polygons: Vec<Vec<(f32, f32)>>,
    /// Fill with the even-odd rule instead of non-zero.
    pub even_odd: bool,
}

impl Path {
    pub fn polygon(points: Vec<(f32, f32)>) -> Path {
        Path { polygons: vec![points], even_odd: false }
    }

    pub fn rect(r: &Rect) -> Path {
        Path::polygon(vec![(r.x0, r.y0), (r.x1, r.y0), (r.x1, r.y1), (r.x0, r.y1)])
    }

    /// A rectangle with elliptical corners: top-left, top-right,
    /// bottom-right, bottom-left radii as (horizontal, vertical).
    pub fn rounded(r: &Rect, corners: impl Into<Corners>) -> Path {
        let radii: Corners = corners.into();
        if !radii.is_usual() {
            return radii.outline(r);
        }
        let mut p = Vec::new();
        let corners = [
            (r.x0, r.y0, 1.0, 1.0, 180.0f32),
            (r.x1, r.y0, -1.0, 1.0, 270.0),
            (r.x1, r.y1, -1.0, -1.0, 0.0),
            (r.x0, r.y1, 1.0, -1.0, 90.0),
        ];
        for (&(x, y, sx, sy, start), &(rx, ry)) in corners.iter().zip(&radii.radii) {
            if rx <= 0.0 || ry <= 0.0 {
                p.push((x, y));
                continue;
            }
            let (cx, cy) = (x + sx * rx, y + sy * ry);
            let n = (rx.max(ry).sqrt() * 2.5).ceil().clamp(4.0, 64.0) as i32;
            for i in 0..=n {
                let (s, c) = (start + 90.0 * i as f32 / n as f32).to_radians().sin_cos();
                p.push((cx + rx * c, cy + ry * s));
            }
        }
        Path::polygon(p)
    }

    /// Whether a point is inside.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        let mut winding = 0;
        for p in &self.polygons {
            for (i, a) in p.iter().enumerate() {
                let b = p[(i + 1) % p.len()];
                let side = (b.0 - a.0) * (y - a.1) - (x - a.0) * (b.1 - a.1);
                if a.1 <= y && b.1 > y && side > 0.0 {
                    winding += 1;
                } else if a.1 > y && b.1 <= y && side < 0.0 {
                    winding -= 1;
                }
            }
        }
        if self.even_odd { winding % 2 != 0 } else { winding != 0 }
    }

    /// Adds `inner` with the opposite winding, cutting a hole.
    pub fn minus(mut self, inner: Path) -> Path {
        self.polygons.extend(inner.polygons.into_iter().map(|mut p| {
            p.reverse();
            p
        }));
        self
    }

}

/// Builds a [`Path`] from drawing commands. `tolerance` is the size of a
/// device pixel in path units.
pub struct PathBuilder {
    pub path: Path,
    current: Vec<(f32, f32)>,
    pub tolerance: f32,
}

impl PathBuilder {
    pub fn new(tolerance: f32) -> Self {
        PathBuilder { path: Path::default(), current: Vec::new(), tolerance: tolerance.max(1e-6) }
    }
    pub fn last(&self) -> (f32, f32) {
        self.current.last().copied().unwrap_or_default()
    }
    pub fn move_to(&mut self, x: f32, y: f32) {
        self.finish_polygon();
        self.current.push((x, y));
    }
    pub fn line_to(&mut self, x: f32, y: f32) {
        self.current.push((x, y));
    }
    fn steps(&self, length: f32) -> i32 {
        ((length / self.tolerance).sqrt() * 1.5).ceil().clamp(2.0, 64.0) as i32
    }
    pub fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (x0, y0) = self.last();
        let n = self.steps((x1 - x0).hypot(y1 - y0) + (x - x1).hypot(y - y1));
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            self.current.push((
                u * u * x0 + 2.0 * u * t * x1 + t * t * x,
                u * u * y0 + 2.0 * u * t * y1 + t * t * y,
            ));
        }
    }
    pub fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (x0, y0) = self.last();
        let n = self.steps((x1 - x0).hypot(y1 - y0) + (x2 - x1).hypot(y2 - y1) + (x - x2).hypot(y - y2));
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            self.current.push((a * x0 + b * x1 + c * x2 + d * x, a * y0 + b * y1 + c * y2 + d * y));
        }
    }
    pub fn finish_polygon(&mut self) {
        let p = std::mem::take(&mut self.current);
        if p.len() > 1 {
            self.path.polygons.push(p);
        }
    }
    pub fn finish(mut self) -> Path {
        self.finish_polygon();
        self.path
    }
}

/// Coverage values for a rectangle of pixels.
#[derive(Clone, Debug)]
pub struct Mask {
    pub bounds: Bounds,
    pub data: Vec<u8>,
}

impl Mask {
    fn width(&self) -> usize {
        (self.bounds.x1 - self.bounds.x0).max(0) as usize
    }

    pub fn from_path(path: &Path, m: &Matrix, limit: &Bounds) -> Mask {
        let mut mask = Mask { bounds: path_bounds(path, m).intersect(limit), data: Vec::new() };
        if mask.bounds.is_empty() {
            mask.bounds = Bounds { x0: 0, y0: 0, x1: 0, y1: 0 };
            return mask;
        }
        let w = mask.width();
        let b = mask.bounds;
        mask.data = vec![0; w * (b.y1 - b.y0) as usize];
        rasterize(path, m, &b, |y, x, cov| {
            let row = (y - b.y0) as usize * w + (x - b.x0) as usize;
            for (d, c) in mask.data[row..].iter_mut().zip(cov) {
                *d = (c * 255.0 + 0.5) as u8;
            }
        });
        mask
    }

    /// Covers what another mask of the same place covers as well.
    pub fn unite(&mut self, o: &Mask) {
        let b = self.bounds.intersect(&o.bounds);
        let (w, ow) = (self.width(), o.width());
        for y in b.y0..b.y1 {
            for x in b.x0..b.x1 {
                let v = o.data[(y - o.bounds.y0) as usize * ow + (x - o.bounds.x0) as usize];
                let d = &mut self.data[(y - self.bounds.y0) as usize * w + (x - self.bounds.x0) as usize];
                *d = v.max(*d);
            }
        }
    }
    /// What this one does not cover, within bounds.
    pub fn rest_of(&self, within: &Bounds) -> Mask {
        if within.is_empty() {
            return Mask { bounds: Bounds { x0: 0, y0: 0, x1: 0, y1: 0 }, data: Vec::new() };
        }
        let w = (within.x1 - within.x0) as usize;
        let mut out = Mask { bounds: *within, data: vec![255; w * (within.y1 - within.y0) as usize] };
        let b = self.bounds.intersect(within);
        for y in b.y0..b.y1 {
            let Some(row) = self.row(y) else { continue };
            let row = &row[(b.x0 - self.bounds.x0) as usize..];
            let to = (y - within.y0) as usize * w + (b.x0 - within.x0) as usize;
            for (d, v) in out.data[to..].iter_mut().zip(row).take((b.x1 - b.x0).max(0) as usize) {
                *d = 255 - v;
            }
        }
        out
    }
    /// Keeps only what another mask covers.
    pub fn multiply(&mut self, o: &Mask) {
        let (b, w) = (self.bounds, self.width().max(1));
        for (i, d) in self.data.iter_mut().enumerate() {
            let (x, y) = (b.x0 + (i % w) as i32, b.y0 + (i / w) as i32);
            let inside = x >= o.bounds.x0 && x < o.bounds.x1;
            let v = o.row(y).filter(|_| inside).map_or(0, |r| r[(x - o.bounds.x0) as usize]);
            *d = ((*d as u32 * v as u32 + 127) / 255) as u8;
        }
    }

    fn row(&self, y: i32) -> Option<&[u8]> {
        if y < self.bounds.y0 || y >= self.bounds.y1 {
            return None;
        }
        let w = self.width();
        let start = (y - self.bounds.y0) as usize * w;
        Some(&self.data[start..start + w])
    }

    /// Approximates a Gaussian blur with three box blurs.
    pub fn blurred(&self, sigma: f32) -> Mask {
        let ideal = (sigma * sigma * 4.0 + 1.0).sqrt();
        let r = (((ideal - 1.0) / 2.0).round() as i32).max(0);
        if r == 0 {
            return self.clone();
        }
        let pad = 3 * r;
        let b = Bounds {
            x0: self.bounds.x0 - pad,
            y0: self.bounds.y0 - pad,
            x1: self.bounds.x1 + pad,
            y1: self.bounds.y1 + pad,
        };
        let (w, h) = ((b.x1 - b.x0) as usize, (b.y1 - b.y0) as usize);
        let mut data = vec![0u8; w * h];
        for (i, row) in self.data.chunks_exact(self.width().max(1)).enumerate() {
            let at = (i + pad as usize) * w + pad as usize;
            data[at..at + row.len()].copy_from_slice(row);
        }
        let mut line = Vec::new();
        for _ in 0..3 {
            for row in data.chunks_exact_mut(w) {
                box_blur(row.iter().copied(), r as usize, &mut line);
                row.copy_from_slice(&line);
            }
        }
        // Work on columns through a transposed copy, which is kinder to caches.
        let mut t = vec![0u8; w * h];
        for y in 0..h {
            for x in 0..w {
                t[x * h + y] = data[y * w + x];
            }
        }
        for _ in 0..3 {
            for col in t.chunks_exact_mut(h) {
                box_blur(col.iter().copied(), r as usize, &mut line);
                col.copy_from_slice(&line);
            }
        }
        for y in 0..h {
            for x in 0..w {
                data[y * w + x] = t[x * h + y];
            }
        }
        Mask { bounds: b, data }
    }
}

fn box_blur(src: impl Iterator<Item = u8>, r: usize, out: &mut Vec<u8>) {
    let src: Vec<u8> = src.collect();
    let n = src.len();
    let size = (2 * r + 1) as u32;
    out.clear();
    let mut sum: u32 = src.iter().take(r).map(|&v| v as u32).sum();
    for i in 0..n {
        if i + r < n {
            sum += src[i + r] as u32;
        }
        out.push(((sum + size / 2) / size) as u8);
        if i >= r {
            sum -= src[i - r] as u32;
        }
    }
}

fn path_bounds(path: &Path, m: &Matrix) -> Bounds {
    let mut r = Rect { x0: f32::INFINITY, y0: f32::INFINITY, x1: f32::NEG_INFINITY, y1: f32::NEG_INFINITY };
    for &(x, y) in path.polygons.iter().flatten() {
        let (x, y) = m.apply(x, y);
        r = Rect { x0: r.x0.min(x), y0: r.y0.min(y), x1: r.x1.max(x), y1: r.y1.max(y) };
    }
    if r.x0 > r.x1 || !(r.w() + r.h()).is_finite() {
        return Bounds { x0: 0, y0: 0, x1: 0, y1: 0 };
    }
    Bounds::around(&r)
}

struct Edge {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    dir: f32,
}

/// Scan-converts a path with exact area coverage. `emit` receives a row, the
/// first pixel and coverage values from 0 to 1. Overlaps saturate, which
/// matches the non-zero rule for the shapes drawn here.
fn rasterize(path: &Path, m: &Matrix, b: &Bounds, mut emit: impl FnMut(i32, i32, &[f32])) {
    let (w, h) = ((b.x1 - b.x0) as usize, b.y1 - b.y0);
    let (ox, oy) = (b.x0 as f32, b.y0 as f32);
    let mut edges = Vec::new();
    for p in &path.polygons {
        let pt = |i: usize| {
            let (x, y) = m.apply(p[i].0, p[i].1);
            (x - ox, y - oy)
        };
        for i in 0..p.len() {
            let (a, c) = (pt(i), pt((i + 1) % p.len()));
            if a.1 == c.1 {
                continue;
            }
            let (a, c, dir) = if a.1 < c.1 { (a, c, 1.0) } else { (c, a, -1.0) };
            if c.1 > 0.0 && a.1 < h as f32 {
                edges.push(Edge { x0: a.0, y0: a.1, x1: c.0, y1: c.1, dir });
            }
        }
    }
    edges.sort_by(|a, b| a.y0.total_cmp(&b.y0));
    let mut active: Vec<usize> = Vec::new();
    let mut next = 0;
    let mut acc = vec![0.0f32; w + 2];
    let mut cov = vec![0.0f32; w];
    let maxx = w as f32;
    // The pixels that edges go through in a row.
    let mut touched: Vec<(usize, usize)> = Vec::new();
    for y in 0..h {
        let (top, bottom) = (y as f32, (y + 1) as f32);
        while next < edges.len() && edges[next].y0 < bottom {
            active.push(next);
            next += 1;
        }
        active.retain(|&e| edges[e].y1 > top);
        if active.is_empty() {
            if next == edges.len() {
                break;
            }
            continue;
        }
        touched.clear();
        for &e in &active {
            let e = &edges[e];
            let slope = (e.x1 - e.x0) / (e.y1 - e.y0);
            let (ya, yb) = (e.y0.max(top), e.y1.min(bottom));
            let xa = (e.x0 + (ya - e.y0) * slope).clamp(0.0, maxx);
            let xb = (e.x0 + (yb - e.y0) * slope).clamp(0.0, maxx);
            let d = (yb - ya) * e.dir;
            let (x0, x1) = if xa < xb { (xa, xb) } else { (xb, xa) };
            let first = x0.floor();
            let i = first as usize;
            let last = x1.ceil() as usize;
            touched.push((i, (last + 1).max(i + 2)));
            if last <= i + 1 {
                // Within one pixel column.
                let mid = 0.5 * (x0 + x1) - first;
                acc[i] += d * (1.0 - mid);
                acc[i + 1] += d * mid;
            } else {
                let s = 1.0 / (x1 - x0);
                let f0 = 1.0 - (x0 - first);
                let a0 = 0.5 * s * f0 * f0;
                let f1 = x1 - last as f32 + 1.0;
                let am = 0.5 * s * f1 * f1;
                acc[i] += d * a0;
                if last == i + 2 {
                    acc[i + 1] += d * (1.0 - a0 - am);
                } else {
                    let a1 = s * (1.5 - (x0 - first));
                    acc[i + 1] += d * (a1 - a0);
                    for v in &mut acc[i + 2..last - 1] {
                        *v += d * s;
                    }
                    let a2 = a1 + (last - i - 3) as f32 * s;
                    acc[last - 1] += d * (1.0 - a2 - am);
                }
                acc[last] += d * am;
            }
        }
        let covered = |sum: f32| {
            let mut c = sum.abs();
            if path.even_odd {
                c %= 2.0;
                c = c.min(2.0 - c);
            }
            if c > 0.998 { 1.0 } else if c < 0.002 { 0.0 } else { c }
        };
        // Between edges that are far apart nothing changes.
        touched.sort_unstable();
        let mut sum = 0.0;
        let mut at = 0;
        while at < touched.len() {
            let (lo, mut hi) = touched[at];
            at += 1;
            while at < touched.len() && touched[at].0 <= hi + 16 {
                hi = hi.max(touched[at].1);
                at += 1;
            }
            let end = hi.min(w);
            if lo < end {
                for i in lo..end {
                    sum += acc[i];
                    cov[i] = covered(sum);
                }
                emit(b.y0 + y, b.x0 + lo as i32, &cov[lo..end]);
            }
            let next = touched.get(at).map_or(end, |t| t.0.min(w));
            let c = covered(sum);
            if end < next && c > 0.0 {
                cov[end..next].fill(c);
                emit(b.y0 + y, b.x0 + end as i32, &cov[end..next]);
            }
            acc[lo.min(w + 2)..hi.min(w + 2)].fill(0.0);
        }
        acc[w..].fill(0.0);
    }
}

thread_local! {
    /// Whether this thread is one of several that draw already.
    static BUSY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// Runs something that must not ask for more threads.
pub(crate) fn alone(f: impl FnOnce()) {
    let before = BUSY.replace(true);
    f();
    BUSY.set(before);
}

/// Does something with every row of a picture, on several threads if it is
/// large.
pub(crate) fn each_row<T: Send>(data: &mut [T], w: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let rows = data.len() / w.max(1);
    let many = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    if data.len() < 150_000 || many < 2 || rows < many || BUSY.get() {
        return data.chunks_exact_mut(w.max(1)).enumerate().for_each(|(i, r)| f(i, r));
    }
    let each = rows.div_ceil(many);
    std::thread::scope(|s| {
        for (k, part) in data.chunks_mut(each * w).enumerate() {
            let f = &f;
            s.spawn(move || part.chunks_exact_mut(w).enumerate().for_each(|(i, r)| f(k * each + i, r)));
        }
    });
}

/// What a shape is filled with, sampled at device pixel centres.
pub trait Paint {
    fn at(&self, x: f32, y: f32) -> Pixel;
    /// The colour with all that is known of it.
    fn deep(&self, x: f32, y: f32) -> Deep {
        deepened(self.at(x, y))
    }
    fn solid(&self) -> Option<Pixel> {
        None
    }
    /// A copy to draw with later.
    fn keep(&self) -> Option<Ink> {
        None
    }
    /// A row of pixels from the one at `x`.
    fn row(&self, x: i32, y: i32, out: &mut [Pixel]) {
        for (i, p) in out.iter_mut().enumerate() {
            *p = self.at((x + i as i32) as f32 + 0.5, y as f32 + 0.5);
        }
    }
}

impl Paint for Pixel {
    fn at(&self, _: f32, _: f32) -> Pixel {
        *self
    }
    fn solid(&self) -> Option<Pixel> {
        Some(*self)
    }
    fn keep(&self) -> Option<Ink> {
        Some(Ink::Solid(*self))
    }
}

#[derive(Clone, Debug)]
enum Shape {
    /// An axis-aligned rounded rectangle, evaluated analytically.
    Rounded(Rect, [(f32, f32); 4]),
    Mask(Arc<Mask>),
}

/// The intersection of a pixel rectangle and any number of shapes.
#[derive(Clone, Debug)]
pub struct Clip {
    pub bounds: Bounds,
    shapes: Vec<Shape>,
}

impl Clip {
    pub fn new(bounds: Bounds) -> Self {
        Clip { bounds, shapes: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.bounds.is_empty()
    }

    /// Whether another one is the same after moving down by `dy`, as far as
    /// that can be seen.
    pub(crate) fn is(&self, old: &Clip, dy: i32, seen: &Bounds) -> bool {
        let b = |c: &Clip, dy: i32| Bounds { y0: c.bounds.y0 + dy, y1: c.bounds.y1 + dy, ..c.bounds }.intersect(seen);
        let (x, y) = (b(self, 0), b(old, dy));
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        let same = |(a, b): (&Shape, &Shape)| match (a, b) {
            (Shape::Rounded(r, c), Shape::Rounded(s, d)) => {
                let dy = dy as f32;
                c == d && near(r.x0, s.x0) && near(r.x1, s.x1) && near(r.y0, s.y0 + dy) && near(r.y1, s.y1 + dy)
            }
            (Shape::Mask(m), Shape::Mask(n)) => {
                let moved = Bounds { y0: n.bounds.y0 + dy, y1: n.bounds.y1 + dy, ..n.bounds };
                dy == 0 && Arc::ptr_eq(m, n) || m.bounds == moved && m.data == n.data
            }
            _ => false,
        };
        (x == y || x.is_empty() && y.is_empty()) && self.shapes.len() == old.shapes.len() && self.shapes.iter().zip(&old.shapes).all(same)
    }

    /// Whether only the bounds matter.
    pub fn is_plain(&self) -> bool {
        self.shapes.is_empty()
    }

    pub fn intersect(&self, r: &Rect, corners: impl Into<Corners>, m: &Matrix) -> Clip {
        let radii: Corners = corners.into();
        if !radii.is_usual() {
            return self.intersect_path(&Path::rounded(r, radii), m);
        }
        let mut c = self.clone();
        let mapped = r.map(m);
        let round = |v: f32| v.clamp(-1e8, 1e8).round() as i32;
        let square = radii.iter().all(|r| r.0 <= 0.0 || r.1 <= 0.0);
        if !m.is_axis_aligned() {
            let mask = Mask::from_path(&Path::rounded(r, radii), m, &self.bounds);
            c.bounds = c.bounds.intersect(&mask.bounds);
            c.shapes.push(Shape::Mask(Arc::new(mask)));
            return c;
        }
        // Rectangular clips snap to whole pixels.
        let b = Bounds { x0: round(mapped.x0), y0: round(mapped.y0), x1: round(mapped.x1), y1: round(mapped.y1) };
        c.bounds = c.bounds.intersect(&b);
        if !square {
            let (sx, sy) = (m.0[0].abs(), m.0[3].abs());
            c.shapes.push(Shape::Rounded(mapped, radii.map(|r| (r.0 * sx, r.1 * sy))));
        }
        c
    }

    pub fn intersect_path(&self, p: &Path, m: &Matrix) -> Clip {
        let mask = Mask::from_path(p, m, &self.bounds);
        let mut c = self.clone();
        c.bounds = c.bounds.intersect(&mask.bounds);
        c.shapes.push(Shape::Mask(Arc::new(mask)));
        c
    }

    pub fn intersect_mask(&self, mask: Mask) -> Clip {
        let mut c = self.clone();
        c.bounds = c.bounds.intersect(&mask.bounds);
        c.shapes.push(Shape::Mask(Arc::new(mask)));
        c
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        let (ix, iy) = (x.floor() as i32, y.floor() as i32);
        let b = &self.bounds;
        ix >= b.x0 && ix < b.x1 && iy >= b.y0 && iy < b.y1 && self.coverage(ix, iy) > 0.5
    }

    pub(crate) fn coverage(&self, x: i32, y: i32) -> f32 {
        let mut c = 1.0;
        for s in &self.shapes {
            c *= match s {
                Shape::Rounded(r, radii) => rounded_coverage(r, radii, x as f32 + 0.5, y as f32 + 0.5),
                Shape::Mask(m) => {
                    if x < m.bounds.x0 || x >= m.bounds.x1 {
                        0.0
                    } else {
                        m.row(y).map_or(0.0, |r| r[(x - m.bounds.x0) as usize] as f32 / 255.0)
                    }
                }
            };
        }
        c
    }

    /// A part of a row span in which every pixel is fully inside. It can be
    /// empty even if there are some.
    fn open_span(&self, y: i32, x0: i32, x1: i32) -> (i32, i32) {
        let (mut a, mut b) = (x0, x1);
        for s in &self.shapes {
            match s {
                Shape::Rounded(r, radii) => {
                    let yc = y as f32 + 0.5;
                    for (i, &(rx, ry)) in radii.iter().enumerate() {
                        let (left, top) = (i == 0 || i == 3, i < 2);
                        if rx <= 0.0 || ry <= 0.0 || !(if top { yc < r.y0 + ry } else { yc > r.y1 - ry }) {
                            continue;
                        }
                        if left {
                            a = a.max((r.x0 + rx - 0.5).ceil() as i32);
                        } else {
                            b = b.min((r.x1 - rx - 0.5).floor() as i32 + 1);
                        }
                    }
                }
                Shape::Mask(m) => {
                    (a, b) = (a.max(m.bounds.x0), b.min(m.bounds.x1));
                    let Some(row) = m.row(y).filter(|_| a < b) else { return (x0, x0) };
                    let row = &row[(a - m.bounds.x0) as usize..(b - m.bounds.x0) as usize];
                    // From the middle, which is the likeliest to be inside.
                    let mid = row.len() / 2;
                    let from = row[..mid].iter().rposition(|&v| v != 255).map_or(0, |i| i + 1);
                    let to = row[mid..].iter().position(|&v| v != 255).map_or(row.len(), |i| i + mid);
                    (a, b) = (a + from as i32, a + to as i32);
                }
            }
            if a >= b {
                return (x0, x0);
            }
        }
        (a, b)
    }
}

fn rounded_coverage(r: &Rect, radii: &[(f32, f32); 4], x: f32, y: f32) -> f32 {
    let (left, top) = (x < (r.x0 + r.x1) / 2.0, y < (r.y0 + r.y1) / 2.0);
    let (rx, ry) = radii[match (left, top) {
        (true, true) => 0,
        (false, true) => 1,
        (false, false) => 2,
        (true, false) => 3,
    }];
    if rx <= 0.0 || ry <= 0.0 {
        return 1.0;
    }
    let dx = if left { r.x0 + rx - x } else { x - (r.x1 - rx) };
    let dy = if top { r.y0 + ry - y } else { y - (r.y1 - ry) };
    if dx <= 0.0 || dy <= 0.0 {
        return 1.0;
    }
    // First-order distance to the ellipse.
    let (nx, ny) = (dx / rx, dy / ry);
    let f = nx.hypot(ny);
    let grad = (nx / rx).hypot(ny / ry) / f.max(1e-6);
    (0.5 - (f - 1.0) / grad.max(1e-6)).clamp(0.0, 1.0)
}

pub struct Canvas {
    pub width: i32,
    pub height: i32,
    /// Device position of the top-left pixel; non-zero for layers.
    origin: (i32, i32),
    pub pixels: Vec<Pixel>,
    /// The pixels in floating point, for canvases that keep them so. The
    /// others are rounded from these.
    deep: Option<Vec<Deep>>,
    /// What has been drawn to. The rest of a layer is transparent.
    used: Bounds,
    /// For layers, how many pixels their memory was made for.
    whole: usize,
    /// Steps that are only noted down for now.
    record: Option<Box<Record>>,
}

thread_local! {
    /// The memory of earlier layers, all of it transparent.
    static SPARE: std::cell::RefCell<Vec<Vec<Pixel>>> = const { std::cell::RefCell::new(Vec::new()) };
}
/// Smaller ones are not worth keeping, nor are larger ones.
const KEPT: std::ops::RangeInclusive<usize> = 4096..=16 << 20;

impl Drop for Canvas {
    fn drop(&mut self) {
        let size = (self.width * self.height) as usize;
        if !KEPT.contains(&self.whole) || self.pixels.len() != size || self.pixels.capacity() < self.whole {
            return;
        }
        self.used_rows().for_each(|r| r.fill([0; 4]));
        let mut all = std::mem::take(&mut self.pixels);
        // SAFETY: `layer` has only shortened it, so the rest is still there,
        // and pixels need no care.
        unsafe { all.set_len(self.whole) }
        let _ = SPARE.try_with(|s| {
            if let Ok(mut s) = s.try_borrow_mut() {
                if s.len() < 8 {
                    s.push(all);
                }
            }
        });
    }
}

#[inline]
fn blend(dst: &mut Pixel, src: Pixel, coverage: u32) {
    if coverage == 255 && src[3] == 255 {
        *dst = src;
        return;
    }
    over(dst, scaled(src, coverage));
}

const LOW: u64 = 0x00ff_00ff_00ff_00ff;
/// The four channels of a pixel, each in 16 bits.
#[inline(always)]
fn wide(p: Pixel) -> u64 {
    let v = u32::from_le_bytes(p) as u64;
    let v = (v | v << 16) & 0x0000_ffff_0000_ffff;
    (v | v << 8) & LOW
}
#[inline(always)]
fn narrow(v: u64) -> Pixel {
    let v = (v | v >> 8) & 0x0000_ffff_0000_ffff;
    ((v | v >> 16) as u32).to_le_bytes()
}
/// Multiplies all channels by `k` of 255.
#[inline(always)]
fn times(v: u64, k: u32) -> u64 {
    let v = v * k as u64 + 0x0080_0080_0080_0080;
    (v + (v >> 8 & LOW)) >> 8 & LOW
}
#[inline(always)]
fn scaled(p: Pixel, k: u32) -> Pixel {
    narrow(times(wide(p), k))
}

/// Draws a pixel over another.
#[inline(always)]
fn over(d: &mut Pixel, s: Pixel) {
    let v = times(wide(*d), 255 - s[3] as u32) + wide(s);
    // What went past 255 stays there.
    let more = v & 0x0100_0100_0100_0100;
    *d = narrow((v | (more - (more >> 8))) & LOW);
}

/// Lets several threads use a paint at once.
struct Shared<'a>(&'a dyn Paint);
// SAFETY: paints only read what they have, and the one who lent it waits
// until all threads are done. None of them counts references or keeps notes.
unsafe impl Sync for Shared<'_> {}
impl Shared<'_> {
    fn get(&self) -> &dyn Paint {
        self.0
    }
}

/// Fills pixels next to each other, as far as they are covered.
fn fill_part(row: &mut [Pixel], y: i32, x: i32, cov: Option<&[f32]>, paint: &dyn Paint, clip: Option<&Clip>) {
    let solid = paint.solid();
    if let (None, None) = (cov, clip) {
        if let Some(p) = solid {
            if p[3] == 255 {
                row.fill(p);
            } else if p != [0; 4] {
                row.iter_mut().for_each(|d| over(d, p));
            }
            return;
        }
        let mut part = [[0; 4]; 256];
        for (i, row) in row.chunks_mut(256).enumerate() {
            let part = &mut part[..row.len()];
            paint.row(x + i as i32 * 256, y, part);
            if part.iter().all(|p| p[3] == 255) {
                row.copy_from_slice(part);
            } else {
                row.iter_mut().zip(part).for_each(|(d, s)| over(d, *s));
            }
        }
        return;
    }
    let mut part = [[0; 4]; 64];
    for (n, row) in row.chunks_mut(64).enumerate() {
        let n = n * 64;
        let cov = cov.map(|c| &c[n..n + row.len()]);
        // Only what is covered at all.
        let (a, b) = match cov {
            Some(c) => match c.iter().position(|&c| c > 0.0) {
                Some(a) => (a, c.iter().rposition(|&c| c > 0.0).map_or(a, |b| b + 1)),
                None => continue,
            },
            None => (0, row.len()),
        };
        let x = x + n as i32;
        if solid.is_none() {
            paint.row(x + a as i32, y, &mut part[a..b]);
        }
        for i in a..b {
            let mut c = cov.map_or(1.0, |c| c[i]);
            if c <= 0.0 {
                continue;
            }
            if let Some(clip) = clip {
                c *= clip.coverage(x + i as i32, y);
            }
            blend(&mut row[i], solid.unwrap_or(part[i]), (c * 255.0 + 0.5) as u32);
        }
    }
}

/// Fills a part of a row that begins at `x`.
fn fill_line(row: &mut [Pixel], y: i32, x: i32, cov: Option<&[f32]>, paint: &dyn Paint, clip: &Clip) {
    let x1 = x + row.len() as i32;
    let (a, b) = if clip.is_plain() { (x, x1) } else { clip.open_span(y, x, x1) };
    for (from, to, open) in [(x, a, false), (a, b, true), (b, x1, false)] {
        if from < to {
            let (i, j) = ((from - x) as usize, (to - x) as usize);
            let clip = if open { None } else { Some(clip) };
            let cov = cov.map(|c| &c[i..j]);
            let row = &mut row[i..j];
            let Some(cov) = cov.filter(|c| open && c.len() > 24 && c[c.len() / 2] == 1.0) else {
                fill_part(row, y, from, cov, paint, clip);
                continue;
            };
            // The middle of a shape is covered fully.
            let mid = cov.len() / 2;
            let l = cov[..mid].iter().rposition(|&c| c != 1.0).map_or(0, |i| i + 1);
            let r = cov[mid..].iter().position(|&c| c != 1.0).map_or(cov.len(), |i| i + mid);
            fill_part(&mut row[..l], y, from, Some(&cov[..l]), paint, None);
            fill_part(&mut row[l..r], y, from + l as i32, None, paint, None);
            fill_part(&mut row[r..], y, from + r as i32, Some(&cov[r..]), paint, None);
        }
    }
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Self {
        let (width, height) = (width.max(1), height.max(1));
        let used = Bounds { x0: 0, y0: 0, x1: 0, y1: 0 };
        Canvas { width, height, origin: (0, 0), pixels: vec![[0; 4]; (width * height) as usize], deep: None, used, whole: 0, record: None }
    }

    pub fn layer(b: &Bounds) -> Self {
        let (width, height) = ((b.x1 - b.x0).max(1), (b.y1 - b.y0).max(1));
        let size = (width * height) as usize;
        let old = SPARE.with_borrow_mut(|s| {
            // The smallest that is large enough, but not by far.
            let fits = s.iter().enumerate().filter(|(_, v)| v.len() >= size && v.len() / 16 <= size);
            let i = fits.min_by_key(|(_, v)| v.len())?.0;
            Some(s.swap_remove(i))
        });
        let mut pixels = old.unwrap_or_else(|| vec![[0; 4]; size]);
        let whole = pixels.len();
        pixels.truncate(size);
        let used = Bounds { x0: b.x0, y0: b.y0, x1: b.x0, y1: b.y0 };
        Canvas { width, height, origin: (b.x0, b.y0), pixels, deep: None, used, whole, record: None }
    }

    /// From now on everything drawn is only noted down.
    pub fn record(&mut self) {
        self.record = Some(Box::default());
    }
    pub fn stop_recording(&mut self) {
        self.record = None;
    }
    pub(crate) fn take_record(&mut self) -> Option<Record> {
        self.record.take().map(|r| *r)
    }
    /// Drops all that was drawn since the canvas had these pixels.
    pub fn start_again(&mut self, before: Vec<Pixel>) {
        self.pixels = before;
        if self.record.is_some() {
            self.record();
        }
    }
    /// Draws all that was noted down so far.
    pub fn settle(&mut self) {
        if let Some(mut r) = self.record.take() {
            let all = r.area().intersect(&self.bounds());
            if self.pixels.is_empty() {
                *self = Canvas::layer(&self.bounds());
            }
            if !all.is_empty() {
                r.settle(self, &[all]);
            }
            self.record = Some(r);
        }
    }
    /// A copy with only what has been drawn.
    pub(crate) fn kept(&self) -> Canvas {
        let b = self.used();
        let (width, height) = ((b.x1 - b.x0).max(0), (b.y1 - b.y0).max(0));
        let pixels = if b.is_empty() { Vec::new() } else { self.copy_of(&b) };
        Canvas { width, height, origin: (b.x0, b.y0), pixels, deep: None, used: b, whole: 0, record: None }
    }
    /// What is drawn in a part of it.
    pub(crate) fn look(&self, b: &Bounds) -> Canvas {
        let mut c = Canvas::layer(b);
        match &self.record {
            Some(r) => r.look(&mut c),
            None => c.copy_from(self, b),
        }
        c
    }
    /// A layer of which only the steps are noted down if it is large.
    /// `settle_down` has to come before anything looks at the pixels.
    pub(crate) fn group(b: &Bounds) -> Canvas {
        let (width, height) = ((b.x1 - b.x0).max(1), (b.y1 - b.y0).max(1));
        if (width as i64) * (height as i64) < 40_000 {
            return Canvas::layer(b);
        }
        let used = Bounds { x0: b.x0, y0: b.y0, x1: b.x0, y1: b.y0 };
        Canvas { width, height, origin: (b.x0, b.y0), pixels: Vec::new(), deep: None, used, whole: 0, record: Some(Box::default()) }
    }
    pub(crate) fn settle_down(&mut self) {
        self.settle();
        self.record = None;
    }
    /// The same, but keeps only what is drawn, and as much around it as that
    /// can spread.
    pub(crate) fn settle_within(&mut self, pad: i32) {
        if let Some(r) = self.record.as_ref().filter(|r| !r.is_mixed() && self.pixels.is_empty()) {
            let area = r.area();
            let b = if area.is_empty() { Bounds { x0: self.origin.0, y0: self.origin.1, x1: self.origin.0 + 1, y1: self.origin.1 + 1 } } else { area.grown(pad).intersect(&self.bounds()) };
            (self.width, self.height, self.origin) = (b.x1 - b.x0, b.y1 - b.y0, (b.x0, b.y0));
        }
        self.settle_down();
    }
    /// Puts a layer on it that is not needed any more.
    pub(crate) fn place(&mut self, mut layer: Canvas, opacity: f32, op: Operator, clip: &Clip) {
        let bounds = self.bounds();
        if let (Some(to), true) = (&mut self.record, layer.record.is_some()) {
            let steps = layer.record.take().unwrap_or_default();
            if !steps.is_mixed() {
                return to.group(steps, opacity, op, clip, &bounds);
            }
            layer.record = Some(steps);
        }
        layer.settle_down();
        crate::effects::place(self, &layer, opacity, op, clip);
    }
    pub(crate) fn copy_from(&mut self, from: &Canvas, b: &Bounds) {
        let b = b.intersect(&self.bounds()).intersect(&from.bounds());
        if b.is_empty() {
            return;
        }
        self.mark(&b);
        for y in b.y0..b.y1 {
            let at = (y - from.origin.1) as usize * from.width as usize;
            let row = &from.pixels[at + (b.x0 - from.origin.0) as usize..at + (b.x1 - from.origin.0) as usize];
            self.span(y, b.x0, b.x1).copy_from_slice(row);
        }
    }
    /// Takes over pixels of the same size and moves them down.
    pub(crate) fn moved_from(&mut self, mut pixels: Vec<Pixel>, dy: i32) {
        let (by, len) = (dy.unsigned_abs() as usize * self.width as usize, pixels.len());
        if dy > 0 {
            pixels.copy_within(..len - by, by);
        } else {
            pixels.copy_within(by.., 0);
        }
        self.pixels = pixels;
        self.touch();
    }
    /// Around the pixels that are not the same in another one, which has been
    /// moved down by `dy`. Others are transparent.
    pub(crate) fn unlike(&self, old: &Canvas, dy: i32, seen: &Bounds) -> Option<Bounds> {
        let was = Bounds { y0: old.used.y0 + dy, y1: old.used.y1 + dy, ..old.used };
        let all = self.used.unite(&was).intersect(seen);
        let mut out = Bounds { x0: 0, y0: 0, x1: 0, y1: 0 };
        if all.is_empty() {
            return Some(out);
        }
        let pixel = |c: &Canvas, x: i32, y: i32| {
            let b = &c.used;
            let inside = x >= b.x0 && x < b.x1 && y >= b.y0 && y < b.y1;
            if inside { c.pixels[((y - b.y0) * c.width + x - b.x0) as usize] } else { [0; 4] }
        };
        let row = |c: &Canvas, y: i32| {
            let b = &c.used;
            let at = (y >= b.y0 && y < b.y1 && all.x0 >= b.x0 && all.x1 <= b.x1).then(|| ((y - b.y0) * c.width + all.x0 - b.x0) as usize);
            at.map(|at| at..at + (all.x1 - all.x0) as usize)
        };
        for y in all.y0..all.y1 {
            if let (Some(a), Some(b)) = (row(self, y), row(old, y - dy)) {
                if self.pixels[a] == old.pixels[b] {
                    continue;
                }
            }
            let other = |x: &i32| pixel(self, *x, y) != pixel(old, *x, y - dy);
            let Some(x0) = (all.x0..all.x1).find(other) else { continue };
            let x1 = (all.x0..all.x1).rev().find(other).map_or(x0, |x| x + 1);
            out = out.unite(&Bounds { x0, y0: y, x1, y1: y + 1 });
        }
        Some(out)
    }
    /// Notes something down, if everything is.
    pub(crate) fn notes(&mut self) -> Option<&mut Record> {
        self.record.as_deref_mut()
    }
    /// Notes down what a paint does that cannot be kept.
    fn note_as_layer(&mut self, b: &Bounds, draw: impl FnOnce(&mut Canvas)) {
        let mut layer = Canvas::layer(b);
        draw(&mut layer);
        let used = layer.used();
        if let (Some(r), false) = (self.notes(), used.is_empty()) {
            r.layer(&layer, 1.0, used);
        }
    }

    /// From now on all pixels are kept in floating point as well.
    pub fn deepen(&mut self) {
        self.deep = Some(self.pixels.iter().map(|p| deepened(*p)).collect());
    }
    pub fn deep(&self) -> Option<&[Deep]> {
        self.deep.as_deref()
    }
    pub fn put_deep(&mut self, i: usize, p: Deep) {
        if let Some(d) = &mut self.deep {
            (d[i], self.pixels[i]) = (p, flattened(p));
        }
    }
    fn deep_at(&self, x: i32, y: i32) -> Deep {
        let (x, y) = (x - self.origin.0, y - self.origin.1);
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return [0.0; 4];
        }
        let i = (y * self.width + x) as usize;
        self.deep.as_ref().map_or_else(|| deepened(self.pixels[i]), |d| d[i])
    }
    /// Combines a part of a row with colours in floating point.
    fn mix(&mut self, y: i32, x0: i32, x1: i32, color: &dyn Fn(i32) -> Deep, cov: Option<&[f32]>, op: Operator, clip: &Clip) {
        let row = (y - self.origin.1) as usize * self.width as usize;
        let Some(deep) = &mut self.deep else { return };
        for x in x0..x1 {
            let c = cov.map_or(1.0, |c| c[(x - x0) as usize]);
            let c = if c > 0.0 { c * clip.coverage(x, y) } else { 0.0 };
            if c <= 0.0 {
                continue;
            }
            let (i, s) = (row + (x - self.origin.0) as usize, color(x));
            let d = deep[i];
            let r = if op == Operator::SourceOver {
                std::array::from_fn(|k| s[k] * c + d[k] * (1.0 - s[3] * c))
            } else {
                let r = crate::blend::combine_deep(op, d, s);
                std::array::from_fn(|k| d[k] + (r[k] - d[k]) * c)
            };
            (deep[i], self.pixels[i]) = (r, flattened(r));
        }
    }
    /// The same with those of a layer.
    pub(crate) fn mix_layer(&mut self, layer: &Canvas, opacity: f32, op: Operator, clip: &Clip, area: &Bounds) {
        self.mark(area);
        for y in area.y0..area.y1 {
            self.mix(y, area.x0, area.x1, &|x| layer.deep_at(x, y).map(|v| v * opacity), None, op, clip);
        }
    }

    /// Has to be called after writing to the pixels themselves.
    pub fn touch(&mut self) {
        self.used = self.bounds();
    }
    /// Around everything that has been drawn.
    pub(crate) fn used(&self) -> Bounds {
        self.used.intersect(&self.bounds())
    }
    pub(crate) fn mark(&mut self, b: &Bounds) {
        self.used = self.used.unite(b);
    }
    /// The parts of rows that may not be transparent.
    pub(crate) fn used_rows(&mut self) -> impl Iterator<Item = &mut [Pixel]> {
        let (u, (ox, oy)) = (self.used(), self.origin);
        let (from, to, n) = if u.is_empty() { (0, 0, 0) } else { ((u.x0 - ox) as usize, (u.x1 - ox) as usize, (u.y1 - u.y0) as usize) };
        let skip = if n == 0 { 0 } else { (u.y0 - oy) as usize };
        self.pixels.chunks_exact_mut(self.width as usize).skip(skip).take(n).map(move |r| &mut r[from..to])
    }
    /// A copy of some of the pixels, row by row.
    pub(crate) fn copy_of(&self, b: &Bounds) -> Vec<Pixel> {
        let (w, (ox, oy)) = (self.width as usize, self.origin);
        (b.y0..b.y1).flat_map(|y| &self.pixels[(y - oy) as usize * w..][(b.x0 - ox) as usize..(b.x1 - ox) as usize]).copied().collect()
    }

    pub fn bounds(&self) -> Bounds {
        let (x, y) = self.origin;
        Bounds { x0: x, y0: y, x1: x + self.width, y1: y + self.height }
    }

    fn span(&mut self, y: i32, x0: i32, x1: i32) -> &mut [Pixel] {
        let row = (y - self.origin.1) as usize * self.width as usize;
        let at = |x: i32| row + (x - self.origin.0) as usize;
        let (a, b) = (at(x0), at(x1));
        &mut self.pixels[a..b]
    }

    fn fill_row(&mut self, y: i32, x: i32, cov: Option<&[f32]>, len: usize, paint: &dyn Paint, clip: &Clip) {
        let x1 = x + len as i32;
        self.mark(&Bounds { x0: x, y0: y, x1, y1: y + 1 });
        if self.deep.is_some() {
            return self.mix(y, x, x1, &|x| paint.deep(x as f32 + 0.5, y as f32 + 0.5), cov, Operator::SourceOver, clip);
        }
        fill_line(self.span(y, x, x1), y, x, cov, paint, clip);
    }

    pub fn fill_path(&mut self, path: &Path, m: &Matrix, paint: &dyn Paint, clip: &Clip) {
        let b = path_bounds(path, m).intersect(&clip.bounds).intersect(&self.bounds());
        if b.is_empty() {
            return;
        }
        if let Some(r) = self.notes() {
            return match paint.keep() {
                Some(ink) => r.path(path, m, ink, clip, b),
                None => self.note_as_layer(&b, |c| c.fill_path(path, m, paint, clip)),
            };
        }
        if paint.solid().is_some() || self.deep.is_some() || ((b.x1 - b.x0) as i64 * (b.y1 - b.y0) as i64) < 100_000 {
            return rasterize(path, m, &b, |y, x, cov| self.fill_row(y, x, Some(cov), cov.len(), paint, clip));
        }
        // The colours take longer than the shape, so they are shared out.
        let mut all: Vec<f32> = Vec::new();
        let mut rows: Vec<Vec<(i32, std::ops::Range<usize>)>> = vec![Vec::new(); (b.y1 - b.y0) as usize];
        rasterize(path, m, &b, |y, x, cov| {
            rows[(y - b.y0) as usize].push((x, all.len()..all.len() + cov.len()));
            all.extend_from_slice(cov);
        });
        self.mark(&b);
        let (w, (ox, oy), paint) = (self.width as usize, self.origin, Shared(paint));
        each_row(&mut self.pixels[(b.y0 - oy) as usize * w..(b.y1 - oy) as usize * w], w, |i, row| {
            for (x, cov) in &rows[i] {
                let (at, cov) = ((x - ox) as usize, &all[cov.clone()]);
                fill_line(&mut row[at..at + cov.len()], b.y0 + i as i32, *x, Some(cov), paint.get(), clip);
            }
        });
    }

    pub fn fill_rect(&mut self, r: &Rect, m: &Matrix, paint: &dyn Paint, clip: &Clip) {
        if r.is_empty() {
            return;
        }
        if self.record.is_some() {
            let b = Bounds::around(&r.map(m)).grown(1).intersect(&clip.bounds).intersect(&self.bounds());
            if let (Some(notes), false) = (self.notes(), b.is_empty()) {
                match paint.keep() {
                    Some(ink) => notes.rect(r, m, ink, clip, b),
                    None => self.note_as_layer(&b, |c| c.fill_rect(r, m, paint, clip)),
                }
            }
            return;
        }
        if !m.is_axis_aligned() {
            return self.fill_path(&Path::rect(r), m, paint, clip);
        }
        let d = r.map(m);
        let near = |v: f32| (v - v.round()).abs() < 0.01;
        if !(near(d.x0) && near(d.y0) && near(d.x1) && near(d.y1)) {
            return self.fill_uneven(&d, paint, clip);
        }
        let d = Rect { x0: d.x0.round(), y0: d.y0.round(), x1: d.x1.round(), y1: d.y1.round() };
        let b = Bounds::around(&d).intersect(&clip.bounds).intersect(&self.bounds());
        if b.is_empty() {
            return;
        }
        if self.deep.is_some() {
            return (b.y0..b.y1).for_each(|y| self.fill_row(y, b.x0, None, (b.x1 - b.x0) as usize, paint, clip));
        }
        self.mark(&b);
        // Pictures and gradients take time, so large ones are shared out.
        let (w, (ox, oy)) = (self.width as usize, self.origin);
        let (from, to) = ((b.x0 - ox) as usize, (b.x1 - ox) as usize);
        let rows = &mut self.pixels[(b.y0 - oy) as usize * w..(b.y1 - oy) as usize * w];
        if paint.solid().is_some() || (to - from) * 2 < w {
            for (y, row) in (b.y0..b.y1).zip(rows.chunks_exact_mut(w)) {
                fill_line(&mut row[from..to], y, b.x0, None, paint, clip);
            }
            return;
        }
        let paint = Shared(paint);
        each_row(rows, w, |i, row| fill_line(&mut row[from..to], b.y0 + i as i32, b.x0, None, paint.get(), clip));
    }

    /// Fills a rectangle that covers some pixels at its edges in part.
    fn fill_uneven(&mut self, d: &Rect, paint: &dyn Paint, clip: &Clip) {
        let d = Rect { x0: d.x0.min(d.x1), y0: d.y0.min(d.y1), x1: d.x1.max(d.x0), y1: d.y1.max(d.y0) };
        let b = Bounds::around(&d).intersect(&clip.bounds).intersect(&self.bounds());
        if b.is_empty() || !(d.w() + d.h()).is_finite() {
            return;
        }
        let part = |p: i32, from: f32, to: f32| ((p + 1) as f32).min(to) - (p as f32).max(from);
        let across: Vec<f32> = (b.x0..b.x1).map(|x| part(x, d.x0, d.x1)).collect();
        let mut cov = Vec::new();
        let mut last = f32::NAN;
        for y in b.y0..b.y1 {
            let down = part(y, d.y0, d.y1);
            if down != last {
                last = down;
                cov.clear();
                cov.extend(across.iter().map(|c| c * down).map(|c| if c > 0.998 { 1.0 } else if c < 0.002 { 0.0 } else { c }));
            }
            self.fill_row(y, b.x0, Some(&cov), cov.len(), paint, clip);
        }
    }

    /// Fills through a mask placed at an offset.
    pub fn fill_mask(&mut self, mask: &Mask, dx: i32, dy: i32, paint: &dyn Paint, clip: &Clip) {
        let mb = &mask.bounds;
        let at = Bounds { x0: mb.x0 + dx, y0: mb.y0 + dy, x1: mb.x1 + dx, y1: mb.y1 + dy };
        self.fill_coverage(&mask.data, &at, paint, clip);
    }

    /// Fills as far as the pixels of an area are covered.
    pub(crate) fn fill_coverage(&mut self, data: &[u8], at: &Bounds, paint: &dyn Paint, clip: &Clip) {
        let b = at.intersect(&clip.bounds).intersect(&self.bounds());
        if b.is_empty() {
            return;
        }
        if let Some(r) = self.notes() {
            return match paint.keep() {
                Some(ink) => r.mask(data, *at, ink, clip, b),
                None => self.note_as_layer(&b, |c| c.fill_coverage(data, at, paint, clip)),
            };
        }
        let wide = (at.x1 - at.x0) as usize;
        let line = |y: i32| data.get((y - at.y0) as usize * wide..).and_then(|d| d.get(..wide));
        if let (Some(p), true, None) = (paint.solid(), clip.is_plain(), &self.deep) {
            self.mark(&b);
            let (w, (ox, oy)) = (self.width as usize, self.origin);
            let (from, to) = ((b.x0 - ox) as usize, (b.x1 - ox) as usize);
            each_row(&mut self.pixels[(b.y0 - oy) as usize * w..(b.y1 - oy) as usize * w], w, |i, row| {
                let Some(m) = line(b.y0 + i as i32) else { return };
                let mut last = (0, [0; 4]);
                for (d, &v) in row[from..to].iter_mut().zip(&m[(b.x0 - at.x0) as usize..]) {
                    if v != 0 {
                        // Neighbours are often covered as much.
                        if last.0 != v {
                            last = (v, scaled(p, v as u32));
                        }
                        over(d, last.1);
                    }
                }
            });
            return;
        }
        let mut cov = vec![0.0; (b.x1 - b.x0) as usize];
        for y in b.y0..b.y1 {
            let Some(row) = line(y) else { continue };
            let row = &row[(b.x0 - at.x0) as usize..];
            if row.iter().take(cov.len()).all(|&v| v == 0) {
                continue;
            }
            for (c, v) in cov.iter_mut().zip(row) {
                *c = *v as f32 / 255.0;
            }
            self.fill_row(y, b.x0, Some(&cov), cov.len(), paint, clip);
        }
    }

    /// Fills a rectangle given in CSS pixels, ignoring clips.
    pub fn fill_box(&mut self, r: &Rect, scale: f32, color: Pixel) {
        let clip = Clip::new(self.bounds());
        let d = r.map(&Matrix::scale(scale, scale));
        let d = Rect { x0: d.x0.round(), y0: d.y0.round(), x1: d.x1.round().max(d.x0.round() + 1.0), y1: d.y1.round() };
        self.fill_rect(&d, &Matrix::IDENTITY, &color, &clip);
    }

    /// Scales this layer by the alpha of another of the same size.
    pub fn multiply_alpha(&mut self, mask: &Canvas) {
        debug_assert_eq!(self.pixels.len(), mask.pixels.len());
        let (u, w) = (self.used(), self.width as usize);
        let (x, y) = ((u.x0 - self.origin.0) as usize, (u.y0 - self.origin.1) as usize);
        for (row, m) in self.used_rows().zip(mask.pixels.chunks_exact(w).skip(y)) {
            for (d, m) in row.iter_mut().zip(&m[x..]) {
                if m[3] != 255 {
                    *d = d.map(|v| ((v as u32 * m[3] as u32 + 127) / 255) as u8);
                }
            }
        }
    }

    /// The alpha channel as a mask.
    pub fn alpha_mask(&self) -> Mask {
        let bounds = self.used();
        if bounds.is_empty() {
            return Mask { bounds: Bounds { x1: bounds.x0, y1: bounds.y0, ..bounds }, data: Vec::new() };
        }
        Mask { bounds, data: self.copy_of(&bounds).into_iter().map(|p| p[3]).collect() }
    }

    /// Composites a layer with uniform opacity.
    pub fn draw_layer(&mut self, layer: &Canvas, opacity: f32) {
        let b = layer.used().intersect(&self.bounds());
        let alpha = (opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        if b.is_empty() || alpha == 0 {
            return;
        }
        if let Some(r) = self.notes() {
            return r.layer(layer, opacity, b);
        }
        if self.deep.is_some() {
            return self.mix_layer(layer, opacity.clamp(0.0, 1.0), Operator::SourceOver, &Clip::new(b), &b);
        }
        self.mark(&b);
        let (w, (ox, oy)) = (self.width as usize, self.origin);
        let (from, to) = ((b.x0 - ox) as usize, (b.x1 - ox) as usize);
        each_row(&mut self.pixels[(b.y0 - oy) as usize * w..(b.y1 - oy) as usize * w], w, |i, row| {
            let y = b.y0 + i as i32;
            let start = (y - layer.origin.1) as usize * layer.width as usize + (b.x0 - layer.origin.0) as usize;
            for (d, s) in row[from..to].iter_mut().zip(&layer.pixels[start..]) {
                match s[3] {
                    0 => {}
                    255 if alpha == 255 => *d = *s,
                    _ if alpha == 255 => over(d, *s),
                    _ => blend(d, *s, alpha),
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Pixel = [255, 0, 0, 255];

    fn total(c: &Canvas) -> f32 {
        c.pixels.iter().map(|p| p[3] as f32 / 255.0).sum()
    }

    #[test]
    fn coverage_equals_area() {
        let clip = Clip::new(Bounds { x0: 0, y0: 0, x1: 100, y1: 100 });
        let shapes = [
            (Path::rect(&Rect::new(10.3, 20.6, 30.5, 7.25)), 30.5 * 7.25),
            (Path::polygon(vec![(5.0, 5.0), (90.0, 20.0), (30.0, 80.0)]), 0.5 * (85.0 * 75.0 - 25.0 * 15.0)),
            (Path::rounded(&Rect::new(10.0, 10.0, 60.0, 60.0), &[(30.0, 30.0); 4]), std::f32::consts::PI * 900.0),
        ];
        for (p, area) in shapes {
            let mut c = Canvas::new(100, 100);
            c.fill_path(&p, &Matrix::IDENTITY, &RED, &clip);
            let got = total(&c);
            assert!((got - area).abs() < area * 0.005, "{got} vs {area}");
        }
    }

    #[test]
    fn paths_leaving_the_canvas() {
        // Parts outside on the left must still fill the pixels inside.
        let clip = Clip::new(Bounds { x0: 0, y0: 0, x1: 10, y1: 10 });
        let mut c = Canvas::new(10, 10);
        c.fill_path(&Path::rect(&Rect::new(-50.0, -50.0, 55.0, 200.0)), &Matrix::IDENTITY, &RED, &clip);
        assert!((total(&c) - 50.0).abs() < 0.01);
        assert_eq!((c.pixels[4], c.pixels[5]), (RED, [0; 4]));
    }

    #[test]
    fn rounded_clip_matches_rounded_path() {
        let r = Rect::new(10.0, 10.0, 60.0, 40.0);
        let radii = [(20.0, 20.0), (5.0, 5.0), (0.0, 0.0), (20.0, 10.0)];
        let full = Clip::new(Bounds { x0: 0, y0: 0, x1: 100, y1: 100 });
        let (mut a, mut b) = (Canvas::new(100, 100), Canvas::new(100, 100));
        a.fill_path(&Path::rounded(&r, &radii), &Matrix::IDENTITY, &RED, &full);
        let clip = full.intersect(&r, &radii, &Matrix::IDENTITY);
        b.fill_rect(&Rect::new(0.0, 0.0, 100.0, 100.0), &Matrix::IDENTITY, &RED, &clip);
        assert!((total(&a) - total(&b)).abs() < 5.0, "{} vs {}", total(&a), total(&b));
    }

    #[test]
    fn four_channels_at_once() {
        let div = |v: u32| (v + 128 + ((v + 128) >> 8)) >> 8;
        for i in 0..200_000u32 {
            let n = i.wrapping_mul(2_654_435_761);
            let (a, b, k) = (n.to_le_bytes(), n.rotate_left(13).wrapping_mul(31).to_le_bytes(), n >> 7 & 255);
            let s = b.map(|v| div(v as u32 * k));
            let want: Pixel = std::array::from_fn(|c| (s[c] + div(a[c] as u32 * (255 - s[3]))).min(255) as u8);
            let mut d = a;
            over(&mut d, scaled(b, k));
            assert_eq!(d, want);
        }
    }

    #[test]
    fn blending() {
        let mut d = [255, 255, 255, 255];
        blend(&mut d, premultiply(Color::rgba(0, 0, 0, 128)), 255);
        assert_eq!(d, [127, 127, 127, 255]);
    }

    #[test]
    fn blur_preserves_mass() {
        let b = Bounds { x0: 0, y0: 0, x1: 20, y1: 20 };
        let m = Mask { bounds: b, data: vec![255; 400] }.blurred(4.0);
        let sum: f32 = m.data.iter().map(|&v| v as f32 / 255.0).sum();
        assert!((sum - 400.0).abs() < 12.0, "{sum}");
    }

    #[test]
    fn matrices() {
        let m = Matrix::translate(5.0, 0.0).then(Matrix::rotate(std::f32::consts::FRAC_PI_2));
        let (x, y) = m.apply(1.0, 0.0);
        assert!((x - 5.0).abs() < 1e-5 && (y - 1.0).abs() < 1e-5);
        let (x, y) = m.invert().unwrap().apply(x, y);
        assert!((x - 1.0).abs() < 1e-5 && y.abs() < 1e-5);
    }
}
