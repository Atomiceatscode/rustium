//! Transforms in three dimensions (CSS Transforms 2). Boxes stay flat: each
//! is a plane in space, which ends up on the screen with a projection.

use crate::canvas::{Bounds, Canvas, Clip, Matrix, Rect};
use crate::mix_matrices;
use rustium_css::style::{ComputedStyle, Transform};
use rustium_css::tokenizer::Token;

/// A 4×4 matrix in the order of CSS `matrix3d()`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Space(pub [f32; 16]);

impl From<Matrix> for Space {
    fn from(m: Matrix) -> Space {
        let [a, b, c, d, e, f] = m.0;
        Space([a, b, 0.0, 0.0, c, d, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, e, f, 0.0, 1.0])
    }
}

impl Space {
    pub const IDENTITY: Space =
        Space([1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);

    pub fn translate(x: f32, y: f32, z: f32) -> Space {
        let mut s = Space::IDENTITY;
        (s.0[12], s.0[13], s.0[14]) = (x, y, z);
        s
    }
    pub fn perspective(d: f32) -> Space {
        let mut s = Space::IDENTITY;
        s.0[11] = -1.0 / d.max(1.0);
        s
    }
    pub fn rotate([x, y, z, degrees]: [f32; 4]) -> Space {
        let l = (x * x + y * y + z * z).sqrt();
        if l == 0.0 {
            return Space::IDENTITY;
        }
        let (x, y, z) = (x / l, y / l, z / l);
        let (s, c) = degrees.to_radians().sin_cos();
        // Quarter turns stay exact.
        let near = |v: f32| if v.abs() < 1e-6 { 0.0 } else { v };
        let (s, c) = (near(s), near(c));
        let t = 1.0 - c;
        let mut m = Space::IDENTITY;
        let v = &mut m.0;
        (v[0], v[1], v[2]) = (t * x * x + c, t * x * y + s * z, t * x * z - s * y);
        (v[4], v[5], v[6]) = (t * x * y - s * z, t * y * y + c, t * y * z + s * x);
        (v[8], v[9], v[10]) = (t * x * z + s * y, t * y * z - s * x, t * z * z + c);
        // A turn in the plane stays there.
        if x == 0.0 && y == 0.0 {
            (v[0], v[5], v[10]) = (c, c, 1.0);
        }
        m
    }
    /// Applies `inner` first, then `self`.
    pub fn then(self, inner: Space) -> Space {
        let (a, b) = (&self.0, &inner.0);
        Space(std::array::from_fn(|i| {
            let (col, row) = (i / 4, i % 4);
            (0..4).map(|k| a[k * 4 + row] * b[col * 4 + k]).sum()
        }))
    }
    /// What undoes it, if anything can.
    pub fn inverse(&self) -> Option<Space> {
        let mut m: [[f64; 8]; 4] = std::array::from_fn(|r| std::array::from_fn(|c| if c < 4 { self.0[c * 4 + r] as f64 } else { (c - 4 == r) as u8 as f64 }));
        for c in 0..4 {
            let best = (c..4).max_by(|&a, &b| m[a][c].abs().total_cmp(&m[b][c].abs()))?;
            m.swap(c, best);
            let by = m[c][c];
            if by.abs() < 1e-9 {
                return None;
            }
            m[c].iter_mut().for_each(|v| *v /= by);
            let row = m[c];
            for (r, other) in m.iter_mut().enumerate().filter(|(r, _)| *r != c) {
                let _ = r;
                let by = other[c];
                other.iter_mut().zip(row).for_each(|(v, w)| *v -= by * w);
            }
        }
        Some(Space(std::array::from_fn(|i| m[i % 4][4 + i / 4] as f32)))
    }
    /// Whether nothing leaves the plane.
    pub fn is_flat(&self) -> bool {
        let m = &self.0;
        [2, 3, 6, 7, 8, 9, 11, 14].iter().all(|&i| m[i] == 0.0) && m[10] == 1.0 && m[15] == 1.0
    }
    /// As `getComputedStyle()` shows it.
    pub fn text(&self) -> String {
        let m = &self.0;
        let list = |v: &[f32]| v.iter().map(|&v| rustium_css::cssom::num(v)).collect::<Vec<_>>().join(", ");
        if self.is_flat() {
            format!("matrix({})", list(&[m[0], m[1], m[4], m[5], m[12], m[13]]))
        } else {
            format!("matrix3d({})", list(m))
        }
    }
    /// What happens to the plane of the page, without its depth.
    pub fn projection(&self) -> Projection {
        let m = &self.0;
        Projection([m[0], m[4], m[12], m[1], m[5], m[13], m[3], m[7], m[15]])
    }
    /// Whether the viewer sees the plane from behind.
    pub fn shows_back(&self) -> bool {
        invert(&self.0).is_some_and(|m| m[10] < 0.0)
    }
    /// The same without depth, as for a parent that is flat.
    pub fn flat(mut self) -> Space {
        for i in [2, 6, 8, 9, 11, 14] {
            self.0[i] = 0.0;
        }
        self.0[10] = 1.0;
        self
    }
    /// The depth at which a point of the plane ends up.
    pub fn depth(&self, x: f32, y: f32) -> f32 {
        let m = &self.0;
        let w = m[3] * x + m[7] * y + m[15];
        (m[2] * x + m[6] * y + m[14]) / if w.abs() < 1e-6 { 1e-6 } else { w }
    }
}

/// Maps a plane to the screen, by rows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Projection(pub [f32; 9]);

impl Projection {
    pub fn det(&self) -> f32 {
        let m = &self.0;
        m[0] * (m[4] * m[8] - m[5] * m[7]) - m[1] * (m[3] * m[8] - m[5] * m[6]) + m[2] * (m[3] * m[7] - m[4] * m[6])
    }
    /// The same as a plain matrix, if it has no vanishing point.
    pub fn affine(&self) -> Option<Matrix> {
        let m = &self.0;
        if m[6].abs() > 1e-7 || m[7].abs() > 1e-7 || m[8].abs() < 1e-7 {
            return None;
        }
        Some(Matrix([m[0], m[3], m[1], m[4], m[2], m[5]].map(|v| v / m[8])))
    }
    pub fn space(&self) -> Space {
        let m = &self.0;
        Space([m[0], m[3], 0.0, m[6], m[1], m[4], 0.0, m[7], 0.0, 0.0, 1.0, 0.0, m[2], m[5], 0.0, m[8]])
    }
    pub fn apply(&self, x: f32, y: f32) -> (f32, f32, f32) {
        let m = &self.0;
        let w = m[6] * x + m[7] * y + m[8];
        ((m[0] * x + m[1] * y + m[2]) / w, (m[3] * x + m[4] * y + m[5]) / w, w)
    }
    pub fn invert(&self) -> Option<Projection> {
        let d = self.det();
        if d.abs() < 1e-12 {
            return None;
        }
        let m = &self.0;
        let c = |a: usize, b: usize, c: usize, e: usize| (m[a] * m[b] - m[c] * m[e]) / d;
        Some(Projection([
            c(4, 8, 5, 7), c(2, 7, 1, 8), c(1, 5, 2, 4),
            c(5, 6, 3, 8), c(0, 8, 2, 6), c(2, 3, 0, 5),
            c(3, 7, 4, 6), c(1, 6, 0, 7), c(0, 4, 1, 3),
        ]))
    }
    /// The box around a rectangle, without the parts behind the viewer.
    pub fn bounds(&self, r: &Rect) -> Rect {
        let m = &self.0;
        let corners = [(r.x0, r.y0), (r.x1, r.y0), (r.x1, r.y1), (r.x0, r.y1)];
        let w = |p: (f32, f32)| m[6] * p.0 + m[7] * p.1 + m[8];
        const NEAR: f32 = 1e-3;
        let mut points = Vec::new();
        for i in 0..4 {
            let (a, b) = (corners[i], corners[(i + 1) % 4]);
            let (wa, wb) = (w(a), w(b));
            if wa > NEAR {
                points.push(a);
            }
            if (wa > NEAR) != (wb > NEAR) {
                let t = (NEAR - wa) / (wb - wa);
                points.push((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
            }
        }
        let mut out = Rect { x0: f32::INFINITY, y0: f32::INFINITY, x1: f32::NEG_INFINITY, y1: f32::NEG_INFINITY };
        for (x, y) in points {
            let (x, y, _) = self.apply(x, y);
            out = Rect { x0: out.x0.min(x), y0: out.y0.min(y), x1: out.x1.max(x), y1: out.y1.max(y) };
        }
        out
    }
}

/// Draws a layer through a projection from its device positions.
pub fn warp(to: &mut Canvas, layer: &Canvas, p: &Projection, clip: &Clip) {
    let Some(back) = p.invert() else { return };
    let from = layer.bounds();
    let edges = Rect { x0: from.x0 as f32, y0: from.y0 as f32, x1: from.x1 as f32, y1: from.y1 as f32 };
    let around = p.bounds(&edges);
    if around.x0 > around.x1 {
        return;
    }
    let mut out = Canvas::layer(&Bounds::around(&around).intersect(&clip.bounds).intersect(&to.bounds()));
    let b = out.bounds();
    let texel = |x: i32, y: i32| {
        if x < 0 || y < 0 || x >= layer.width || y >= layer.height {
            return [0.0; 4];
        }
        layer.pixels[(y * layer.width + x) as usize].map(|v| v as f32)
    };
    for y in b.y0..b.y1 {
        for x in b.x0..b.x1 {
            let (u, v, _) = back.apply(x as f32 + 0.5, y as f32 + 0.5);
            // Behind the viewer.
            if p.apply(u, v).2 <= 0.0 {
                continue;
            }
            let (u, v) = (u - from.x0 as f32 - 0.5, v - from.y0 as f32 - 0.5);
            let (i, j) = (u.floor(), v.floor());
            let (fx, fy) = (u - i, v - j);
            let (i, j) = (i as i32, j as i32);
            if i < -1 || j < -1 || i >= layer.width || j >= layer.height {
                continue;
            }
            let (a, b2, c, d) = (texel(i, j), texel(i + 1, j), texel(i, j + 1), texel(i + 1, j + 1));
            out.pixels[((y - b.y0) * out.width + x - b.x0) as usize] = std::array::from_fn(|k| {
                let top = a[k] + (b2[k] - a[k]) * fx;
                let bottom = c[k] + (d[k] - c[k]) * fx;
                (top + (bottom - top) * fy + 0.5) as u8
            });
        }
    }
    out.touch();
    crate::effects::place(to, &out, 1.0, crate::Operator::SourceOver, clip);
}

/// The space of the children of a box that itself is in `own`.
pub fn space_below(s: &ComputedStyle, r: &Rect, own: Space) -> Space {
    let own = if s.preserves_3d() { own } else { own.flat() };
    crate::effects::perspective(s, r).map_or(own, |p| own.then(p))
}

/// For boxes that are placed by others, which may be transformed.
pub const SPACES: rustium_layout::Spaces = rustium_layout::Spaces {
    enter: |s, [x0, y0, x1, y1], around| {
        let r = Rect { x0, y0, x1, y1 };
        let own = if s.is_transformed() { Space(*around).then(transform_space(s, r)) } else { Space(*around) };
        (own.0, space_below(s, &r, own).0)
    },
    bounds: |m, [x0, y0, x1, y1]| {
        let r = Space(*m).projection().bounds(&Rect { x0, y0, x1, y1 });
        [r.x0, r.y0, r.x1, r.y1]
    },
};

impl Space {
    /// Nothing can be seen of what a matrix without an inverse is for.
    pub fn det(&self) -> f32 {
        let m = &self.0;
        let two = |a: usize, b: usize, i: usize, j: usize| m[a + i] * m[b + j] - m[a + j] * m[b + i];
        let s = [two(0, 4, 0, 1), two(0, 4, 0, 2), two(0, 4, 0, 3), two(0, 4, 1, 2), two(0, 4, 1, 3), two(0, 4, 2, 3)];
        let c = [two(8, 12, 0, 1), two(8, 12, 0, 2), two(8, 12, 0, 3), two(8, 12, 1, 2), two(8, 12, 1, 3), two(8, 12, 2, 3)];
        s[0] * c[5] - s[1] * c[4] + s[2] * c[3] + s[3] * c[2] - s[4] * c[1] + s[5] * c[0]
    }
}

/// The transform of a box, about the origin in the area that `transform-box`
/// tells. `r` is its border box.
pub fn box_space(f: &rustium_layout::Fragment, r: Rect) -> Space {
    let s = &f.style;
    let inner = |v: &std::rc::Rc<[Token]>| v.iter().any(|t| t.is_ident("content-box") || t.is_ident("fill-box"));
    if s.raw.is_empty() || !s.raw("transform-box").is_some_and(inner) {
        return transform_space(s, r);
    }
    let side = |i: usize| s.border(i) + f.padding[i];
    transform_space(s, r.inset(side(0), side(1), side(2), side(3)))
}

/// The combined transform of a box, about its transform origin.
pub fn transform_space(s: &ComputedStyle, r: Rect) -> Space {
    let (w, h) = (r.w(), r.h());
    let (ox, oy, oz) = (r.x0 + s.transform_origin.0.resolve(w), r.y0 + s.transform_origin.1.resolve(h), s.transform_depth);
    let mut m = Space::translate(ox, oy, oz);
    if let Some((x, y, z)) = &s.translate {
        m = m.then(Space::translate(x.resolve(w), y.resolve(h), *z));
    }
    if let Some(r) = s.rotate {
        m = m.then(Space::rotate(r));
    }
    if let Some(v) = s.scale {
        m = m.then(scale(v));
    }
    if let Some(v) = s.motion {
        // It is about the corner of the box rather than the origin.
        let (x, y) = (ox - r.x0, oy - r.y0);
        m = m.then(Space::translate(-x, -y, 0.0)).then(Matrix(v).into()).then(Space::translate(x, y, 0.0));
    }
    m.then(transform_list(&s.transform, w, h)).then(Space::translate(-ox, -oy, -oz))
}

fn scale([x, y, z]: [f32; 3]) -> Space {
    Space([x, 0.0, 0.0, 0.0, 0.0, y, 0.0, 0.0, 0.0, 0.0, z, 0.0, 0.0, 0.0, 0.0, 1.0])
}

/// The tangent of an angle in degrees.
fn slope(degrees: f64) -> f32 {
    degrees.to_radians().tan() as f32
}

pub fn transform_list(l: &[Transform], w: f32, h: f32) -> Space {
    l.iter().fold(Space::IDENTITY, |m, t| {
        m.then(match t {
            Transform::Translate(x, y) => Space::translate(x.resolve(w), y.resolve(h), 0.0),
            Transform::Scale(x, y) => scale([*x, *y, 1.0]),
            Transform::Rotate(deg) => Space::rotate([0.0, 0.0, 1.0, *deg]),
            Transform::Matrix(v) => Matrix(*v).into(),
            Transform::Translate3(x, y, z) => Space::translate(x.resolve(w), y.resolve(h), *z),
            Transform::Scale3(v) => scale(*v),
            Transform::Rotate3(v) => Space::rotate(*v),
            Transform::TranslateOn(..) | Transform::ScaleOn(..) | Transform::RotateOn(..) => transform_list(&[t.plain()], w, h),
            Transform::Matrix3(v) => Space(*v),
            Transform::Perspective(d) => d.map_or(Space::IDENTITY, Space::perspective),
            Transform::SkewX(x) => Matrix([1.0, 0.0, slope(*x), 1.0, 0.0, 0.0]).into(),
            Transform::SkewY(y) => Matrix([1.0, slope(*y), 0.0, 1.0, 0.0, 0.0]).into(),
            Transform::Skew(x, y) => Matrix([1.0, slope(*y), slope(*x), 1.0, 0.0, 0.0]).into(),
            Transform::Sum(a, b) => {
                let (a, b) = (transform_list(a, w, h), transform_list(b, w, h));
                if a.is_flat() && b.is_flat() {
                    let plain = |s: &Space| s.projection().affine().unwrap_or(Matrix::IDENTITY);
                    crate::sum_matrices(plain(&a), plain(&b)).into()
                } else {
                    sum(&a, &b)
                }
            }
            Transform::Mix(a, b, p) => {
                let (a, b) = (transform_list(a, w, h), transform_list(b, w, h));
                if a.is_flat() && b.is_flat() {
                    let plain = |s: &Space| s.projection().affine().unwrap_or(Matrix::IDENTITY);
                    mix_matrices(plain(&a), plain(&b), *p).into()
                } else {
                    let mut m = mix(&a, &b, *p);
                    // What is left of nothing after all these steps.
                    m.0.iter_mut().filter(|v| v.abs() < 1e-7).for_each(|v| *v = 0.0);
                    m
                }
            }
        })
    })
}

/// A matrix taken apart (CSS Transforms 2, "Decomposing a 3D matrix").
struct Parts {
    translate: [f32; 3],
    scale: [f32; 3],
    skew: [f32; 3],
    perspective: [f32; 4],
    turn: [f32; 4],
}

fn take_apart(s: &Space) -> Option<Parts> {
    let mut m = s.0;
    if m[15] == 0.0 {
        return None;
    }
    let k = m[15];
    m.iter_mut().for_each(|v| *v /= k);
    let mut plain = m;
    (plain[3], plain[7], plain[11], plain[15]) = (0.0, 0.0, 0.0, 1.0);
    let inverse = invert(&plain)?;
    let mut perspective = [0.0, 0.0, 0.0, 1.0];
    if m[3] != 0.0 || m[7] != 0.0 || m[11] != 0.0 {
        // The right-hand side times the transposed inverse.
        let rhs = [m[3], m[7], m[11], m[15]];
        perspective = std::array::from_fn(|i| (0..4).map(|j| rhs[j] * inverse[i * 4 + j]).sum());
    }
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let minus = |a: [f32; 3], b: [f32; 3], k: f32| [a[0] - b[0] * k, a[1] - b[1] * k, a[2] - b[2] * k];
    let len = |a: [f32; 3]| dot(a, a).sqrt();
    let mut r: [[f32; 3]; 3] = std::array::from_fn(|i| [m[i * 4], m[i * 4 + 1], m[i * 4 + 2]]);
    let (mut scale, mut skew) = ([0.0; 3], [0.0; 3]);
    let unit = |v: [f32; 3], l: f32| v.map(|x| if l > 0.0 { x / l } else { 0.0 });
    scale[0] = len(r[0]);
    r[0] = unit(r[0], scale[0]);
    skew[0] = dot(r[0], r[1]);
    r[1] = minus(r[1], r[0], skew[0]);
    scale[1] = len(r[1]);
    r[1] = unit(r[1], scale[1]);
    skew[0] /= scale[1];
    skew[1] = dot(r[0], r[2]);
    r[2] = minus(r[2], r[0], skew[1]);
    skew[2] = dot(r[1], r[2]);
    r[2] = minus(r[2], r[1], skew[2]);
    scale[2] = len(r[2]);
    r[2] = unit(r[2], scale[2]);
    skew[1] /= scale[2];
    skew[2] /= scale[2];
    let cross = [
        r[1][1] * r[2][2] - r[1][2] * r[2][1],
        r[1][2] * r[2][0] - r[1][0] * r[2][2],
        r[1][0] * r[2][1] - r[1][1] * r[2][0],
    ];
    if dot(r[0], cross) < 0.0 {
        scale = scale.map(|v| -v);
        r = r.map(|v| v.map(|x| -x));
    }
    let half = |a: f32, b: f32, c: f32| 0.5 * (1.0 + a + b + c).max(0.0).sqrt();
    let mut turn = [
        half(r[0][0], -r[1][1], -r[2][2]),
        half(-r[0][0], r[1][1], -r[2][2]),
        half(-r[0][0], -r[1][1], r[2][2]),
        half(r[0][0], r[1][1], r[2][2]),
    ];
    for (i, flip) in [r[2][1] > r[1][2], r[0][2] > r[2][0], r[1][0] > r[0][1]].into_iter().enumerate() {
        if flip {
            turn[i] = -turn[i];
        }
    }
    Some(Parts { translate: [m[12], m[13], m[14]], scale, skew, perspective, turn })
}

fn invert(m: &[f32; 16]) -> Option<[f32; 16]> {
    // Gauss-Jordan elimination on rows of the transposed matrix, which
    // inverts just as well.
    let mut a: [[f64; 8]; 4] = std::array::from_fn(|i| {
        std::array::from_fn(|j| if j < 4 { m[i * 4 + j] as f64 } else { (j - 4 == i) as u8 as f64 })
    });
    for i in 0..4 {
        let best = (i..4).max_by(|&p, &q| a[p][i].abs().total_cmp(&a[q][i].abs()))?;
        a.swap(i, best);
        let k = a[i][i];
        if k.abs() < 1e-12 {
            return None;
        }
        a[i].iter_mut().for_each(|v| *v /= k);
        let row = a[i];
        for (j, other) in a.iter_mut().enumerate() {
            if j != i {
                let k = other[i];
                other.iter_mut().zip(row).for_each(|(v, r)| *v -= r * k);
            }
        }
    }
    Some(std::array::from_fn(|i| a[i / 4][i % 4 + 4] as f32))
}

fn mix(a: &Space, b: &Space, p: f32) -> Space {
    let (Some(x), Some(y)) = (take_apart(a), take_apart(b)) else { return if p < 0.5 { *a } else { *b } };
    let m = |a: f32, b: f32| a + (b - a) * p;
    let three = |a: [f32; 3], b: [f32; 3]| -> [f32; 3] { std::array::from_fn(|i| m(a[i], b[i])) };
    let mut dot: f32 = x.turn.iter().zip(y.turn).map(|(a, b)| a * b).sum();
    let mut to = y.turn;
    if dot < 0.0 {
        (to, dot) = (to.map(|v| -v), -dot);
    }
    let q: [f32; 4] = if dot > 0.99999 {
        x.turn
    } else {
        let t = dot.min(1.0).acos();
        let (u, v) = (((1.0 - p) * t).sin() / t.sin(), (p * t).sin() / t.sin());
        std::array::from_fn(|i| x.turn[i] * u + to[i] * v)
    };
    let q = Parts { translate: three(x.translate, y.translate), scale: three(x.scale, y.scale), skew: three(x.skew, y.skew), perspective: std::array::from_fn(|i| m(x.perspective[i], y.perspective[i])), turn: q };
    put_together(&q)
}
/// What one transform does added to what another one does.
fn sum(a: &Space, b: &Space) -> Space {
    let (Some(x), Some(y)) = (take_apart(a), take_apart(b)) else { return *b };
    let three = |a: [f32; 3], b: [f32; 3], less: f32| -> [f32; 3] { std::array::from_fn(|i| a[i] + b[i] - less) };
    let ([a, b, c, d], [e, f, g, h]) = (x.turn, y.turn);
    put_together(&Parts {
        translate: three(x.translate, y.translate, 0.0),
        scale: three(x.scale, y.scale, 1.0),
        skew: three(x.skew, y.skew, 0.0),
        perspective: std::array::from_fn(|i| x.perspective[i] + y.perspective[i] - (i == 3) as u8 as f32),
        turn: [d * e + a * h + b * g - c * f, d * f - a * g + b * h + c * e, d * g + a * f - b * e + c * h, d * h - a * e - b * f - c * g],
    })
}
fn put_together(p: &Parts) -> Space {
    let mut out = Space::IDENTITY;
    for (i, slot) in [3, 7, 11, 15].into_iter().enumerate() {
        out.0[slot] = p.perspective[i];
    }
    let t = p.translate;
    out = out.then(Space::translate(t[0], t[1], t[2]));
    let [a, b, c, w] = p.turn;
    let mut r = Space::IDENTITY;
    r.0[0] = 1.0 - 2.0 * (b * b + c * c);
    r.0[1] = 2.0 * (a * b + c * w);
    r.0[2] = 2.0 * (a * c - b * w);
    r.0[4] = 2.0 * (a * b - c * w);
    r.0[5] = 1.0 - 2.0 * (a * a + c * c);
    r.0[6] = 2.0 * (b * c + a * w);
    r.0[8] = 2.0 * (a * c + b * w);
    r.0[9] = 2.0 * (b * c - a * w);
    r.0[10] = 1.0 - 2.0 * (a * a + b * b);
    out = out.then(r);
    let k = p.skew;
    let mut skew = Space::IDENTITY;
    skew.0[9] = k[2];
    out = out.then(skew);
    skew = Space::IDENTITY;
    skew.0[8] = k[1];
    out = out.then(skew);
    skew = Space::IDENTITY;
    skew.0[4] = k[0];
    out.then(skew).then(scale(p.scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: &Space, b: &Space) -> bool {
        a.0.iter().zip(b.0).all(|(x, y)| (x - y).abs() < 1e-3)
    }

    #[test]
    fn projections() {
        // Seen from 100 pixels away, something 50 closer is twice as large.
        let m = Space::perspective(100.0).then(Space::translate(0.0, 0.0, 50.0)).projection();
        assert_eq!(m.affine().map(|m| m.apply(10.0, 5.0)), Some((20.0, 10.0)));
        let m = Space::perspective(200.0).then(Space::rotate([0.0, 1.0, 0.0, 60.0])).projection();
        assert!(m.affine().is_none());
        let (x, y, _) = m.apply(30.0, 40.0);
        let (u, v, _) = m.invert().unwrap().apply(x, y);
        assert!((u - 30.0).abs() < 0.01 && (v - 40.0).abs() < 0.01);
        // The back of a card is seen after half a turn.
        assert!(Space::rotate([1.0, 0.0, 0.0, 180.0]).projection().det() < 0.0);
    }

    #[test]
    fn between() {
        let a = Space::translate(10.0, 0.0, 20.0).then(Space::rotate([1.0, 0.0, 0.0, 20.0])).then(scale([1.0, 2.0, 1.0]));
        let b = Space::perspective(500.0).then(Space::rotate([1.0, 0.0, 0.0, 60.0]));
        for (p, want) in [(0.0, &a), (1.0, &b)] {
            let got = mix(&a, &b, p);
            assert!(close(&got, want), "{got:?} {want:?}");
        }
        let r = |d| Space::rotate([1.0, 0.0, 0.0, d]);
        assert!(close(&mix(&r(20.0), &r(60.0), 0.5), &r(40.0)));
    }
}
