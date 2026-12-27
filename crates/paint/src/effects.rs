//! What happens to a finished layer before it joins the page: filters,
//! shapes to clip to, blending and turns in space.

use crate::blend::{composite, Operator};
use crate::canvas::{premultiply, Bounds, Canvas, Clip, Matrix, Path, Pixel, Rect};
use crate::space::Space;
use crate::{border_box, svg, Corners};
use rustium_css::effects::{BasicShape, Filter, Reach, Step};
use rustium_css::style::ComputedStyle;
use rustium_css::{Color, Lp};
use rustium_dom::NodeId;
use rustium_layout::Fragment;

/// Puts a layer onto a canvas.
pub fn place(to: &mut Canvas, layer: &Canvas, opacity: f32, op: Operator, clip: &Clip) {
    let b = layer.bounds().intersect(&clip.bounds).intersect(&to.bounds());
    if b.is_empty() {
        return;
    }
    if op == Operator::SourceOver && clip.is_plain() && b == layer.bounds().intersect(&to.bounds()) {
        return to.draw_layer(layer, opacity);
    }
    if op == Operator::SourceOver {
        let b = b.intersect(&layer.used());
        if b.is_empty() {
            return;
        }
        let paint = Texels(layer, opacity);
        let r = Rect { x0: b.x0 as f32, y0: b.y0 as f32, x1: b.x1 as f32, y1: b.y1 as f32 };
        to.fill_rect(&r, &Matrix::IDENTITY, &paint, clip);
        return;
    }
    if opacity >= 1.0 {
        return composite(to, layer, op, clip);
    }
    let mut faded = Canvas::layer(&layer.bounds());
    for (d, s) in faded.pixels.iter_mut().zip(&layer.pixels) {
        *d = s.map(|v| (v as f32 * opacity + 0.5) as u8);
    }
    faded.touch();
    composite(to, &faded, op, clip);
}

/// The pixels of a layer as a paint, for the same positions.
struct Texels<'a>(&'a Canvas, f32);

impl crate::canvas::Paint for Texels<'_> {
    fn at(&self, x: f32, y: f32) -> Pixel {
        let (c, b) = (self.0, self.0.bounds());
        let p = c.pixels[((y as i32 - b.y0) * c.width + x as i32 - b.x0) as usize];
        if self.1 >= 1.0 { p } else { p.map(|v| (v as f32 * self.1 + 0.5) as u8) }
    }
    fn row(&self, x: i32, y: i32, out: &mut [Pixel]) {
        let (c, b) = (self.0, self.0.bounds());
        let from = &c.pixels[((y - b.y0) * c.width + x - b.x0) as usize..];
        for (o, p) in out.iter_mut().zip(from) {
            *o = if self.1 >= 1.0 { *p } else { p.map(|v| (v as f32 * self.1 + 0.5) as u8) };
        }
    }
}

/// How many pixels around the visible part filters can bring into view.
pub fn reach(filters: &[Filter], scale: f32, bounds: &Rect) -> i32 {
    let one = |f: &Filter| match f {
        Filter::Blur(r) => r * 3.0,
        Filter::DropShadow(x, y, r, _) => r * 3.0 + x.abs().max(y.abs()),
        // Most filter elements reach a tenth further on each side.
        Filter::Url(_) => (bounds.w().max(bounds.h()) * 0.2 + 20.0).min(600.0),
        _ => 0.0,
    };
    (filters.iter().map(one).sum::<f32>() * scale).ceil().min(4000.0) as i32 + if filters.is_empty() { 0 } else { 2 }
}

/// Runs a layer through a list of filters.
pub fn filter(layer: &mut Canvas, filters: &[Filter], scale: f32, current: Color) {
    for f in filters {
        match f {
            Filter::Blur(r) => blur(layer, r * scale),
            Filter::DropShadow(x, y, r, color) => {
                let b = layer.bounds();
                let mask = layer.alpha_mask().blurred(r * scale);
                let mut out = Canvas::layer(&b);
                let (dx, dy) = ((x * scale).round() as i32, (y * scale).round() as i32);
                out.fill_mask(&mask, dx, dy, &premultiply(color.unwrap_or(current)), &Clip::new(b));
                place(&mut out, layer, 1.0, Operator::SourceOver, &Clip::new(b));
                std::mem::swap(layer, &mut out);
            }
            Filter::Opacity(a) => layer.used_rows().flatten().for_each(|p| *p = p.map(|v| (v as f32 * a + 0.5) as u8)),
            Filter::Url(_) => {}
            _ => recolor(layer, &matrix(f)),
        }
    }
}

/// Rows of factors for red, green and blue, and something to add.
pub(crate) type ColorMatrix = [[f32; 4]; 3];

/// The matrices of Filter Effects 1 §9.
pub(crate) fn matrix(f: &Filter) -> ColorMatrix {
    let each = |k: f32, add: f32| [[k, 0.0, 0.0, add], [0.0, k, 0.0, add], [0.0, 0.0, k, add]];
    // Between the plain colours and a matrix.
    let part = |full: [[f32; 3]; 3], a: f32| -> ColorMatrix {
        std::array::from_fn(|i| {
            std::array::from_fn(|j| if j == 3 { 0.0 } else { full[i][j] * a + if i == j { 1.0 - a } else { 0.0 } })
        })
    };
    const GRAY: [[f32; 3]; 3] = [[0.2126, 0.7152, 0.0722]; 3];
    const SATURATE: [[f32; 3]; 3] = [[0.213, 0.715, 0.072]; 3];
    match *f {
        Filter::Brightness(v) => each(v, 0.0),
        Filter::Contrast(v) => each(v, 0.5 - 0.5 * v),
        Filter::Invert(v) => each(1.0 - 2.0 * v, v),
        Filter::Grayscale(v) => part(GRAY, v),
        Filter::Saturate(v) => part(SATURATE, 1.0 - v),
        Filter::Sepia(v) => part([[0.393, 0.769, 0.189], [0.349, 0.686, 0.168], [0.272, 0.534, 0.131]], v),
        Filter::HueRotate(deg) => {
            let (s, c) = deg.to_radians().sin_cos();
            const COS: [[f32; 3]; 3] = [[0.787, -0.715, -0.072], [-0.213, 0.285, -0.072], [-0.213, -0.715, 0.928]];
            const SIN: [[f32; 3]; 3] = [[-0.213, -0.715, 0.928], [0.143, 0.140, -0.283], [-0.787, 0.715, 0.072]];
            std::array::from_fn(|i| {
                std::array::from_fn(|j| if j == 3 { 0.0 } else { SATURATE[i][j] + c * COS[i][j] + s * SIN[i][j] })
            })
        }
        _ => each(1.0, 0.0),
    }
}

fn recolor(layer: &mut Canvas, m: &ColorMatrix) {
    // Runs of one colour are common.
    let mut last = ([0u8; 4], [0u8; 4]);
    for p in layer.used_rows().flatten() {
        if p[3] == 0 {
            continue;
        }
        if *p != last.0 {
            let a = p[3] as f32;
            let v = [p[0] as f32 / a, p[1] as f32 / a, p[2] as f32 / a];
            let c = |r: &[f32; 4]| ((r[0] * v[0] + r[1] * v[1] + r[2] * v[2] + r[3]).clamp(0.0, 1.0) * a + 0.5) as u8;
            last = (*p, [c(&m[0]), c(&m[1]), c(&m[2]), p[3]]);
        }
        *p = last.1;
    }
}

/// How far each of three box blurs reaches for a Gaussian one.
pub fn box_size(sigma: f32) -> usize {
    ((((sigma * sigma * 4.0 + 1.0).sqrt() - 1.0) / 2.0).round() as usize).min(1000)
}

/// Approximates a Gaussian blur with three box blurs. What is outside of the
/// layer counts as transparent.
pub fn blur(layer: &mut Canvas, sigma: f32) {
    let r = box_size(sigma);
    if r == 0 {
        return;
    }
    // Only what is there can spread, and only so far.
    let used = layer.used();
    if used.is_empty() {
        return;
    }
    let part = used.grown(3 * r as i32).intersect(&layer.bounds());
    let (w, h) = ((part.x1 - part.x0) as usize, (part.y1 - part.y0) as usize);
    let mut data = layer.copy_of(&part);
    let pass = |data: &mut [Pixel], w: usize| {
        crate::canvas::each_row(data, w, |_, row| {
            if row.iter().any(|p| p[3] != 0) {
                let mut line = Vec::with_capacity(row.len());
                for _ in 0..3 {
                    box_blur(row, r, &mut line);
                    row.copy_from_slice(&line);
                }
            }
        });
    };
    pass(&mut data, w);
    let mut t = vec![[0u8; 4]; w * h];
    crate::canvas::each_row(&mut t, h, |x, column| {
        for (y, p) in column.iter_mut().enumerate() {
            *p = data[y * w + x];
        }
    });
    pass(&mut t, h);
    layer.mark(&part);
    for (y, row) in layer.used_rows().enumerate() {
        for (x, p) in row.iter_mut().enumerate() {
            *p = t[x * h + y];
        }
    }
}

fn box_blur(src: &[Pixel], r: usize, out: &mut Vec<Pixel>) {
    let size = (2 * r + 1) as u32;
    // Dividing by multiplying, which is exact for sums as small as these.
    let part = (1u64 << 40).div_ceil(size as u64);
    out.clear();
    let mut sum = [0u32; 4];
    for p in src.iter().take(r) {
        (0..4).for_each(|i| sum[i] += p[i] as u32);
    }
    for i in 0..src.len() {
        if let Some(p) = src.get(i + r) {
            (0..4).for_each(|k| sum[k] += p[k] as u32);
        }
        out.push(sum.map(|s| (((s + size / 2) as u64 * part) >> 40) as u8));
        if i >= r {
            (0..4).for_each(|k| sum[k] -= src[i - r][k] as u32);
        }
    }
}

/// What is behind a box, ready to be filtered. The edges are mirrored, so
/// that nothing from outside of the box shows in it.
pub fn backdrop(from: &Canvas, area: &Bounds, pad: i32) -> Option<Canvas> {
    let area = area.intersect(&from.bounds());
    if area.is_empty() {
        return None;
    }
    let from = &from.look(&area);
    let all = area;
    let mut wide = Canvas::layer(&Bounds { x0: area.x0 - pad, y0: area.y0 - pad, x1: area.x1 + pad, y1: area.y1 + pad });
    let mirror = |v: i32, a: i32, b: i32| {
        let n = b - a;
        let k = (v - a).rem_euclid(2 * n);
        a + if k < n { k } else { 2 * n - 1 - k }
    };
    let b = wide.bounds();
    for y in b.y0..b.y1 {
        let sy = mirror(y, area.y0, area.y1);
        for x in b.x0..b.x1 {
            let sx = mirror(x, area.x0, area.x1);
            wide.pixels[((y - b.y0) * wide.width + x - b.x0) as usize] =
                from.pixels[((sy - all.y0) * from.width + sx - all.x0) as usize];
        }
    }
    wide.touch();
    Some(wide)
}

/// Turns luminance into coverage, for masks.
pub fn luminance(layer: &mut Canvas) {
    for p in layer.used_rows().flatten() {
        let l = 0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32;
        *p = [0, 0, 0, (l + 0.5) as u8];
    }
}

// ---- shapes -----------------------------------------------------------

/// The outline of a basic shape in a reference box.
pub fn shape_path(shape: &BasicShape, r: &Rect) -> Path {
    let (w, h) = (r.w(), r.h());
    let at = |p: &(Lp, Lp)| (r.x0 + p.0.resolve(w), r.y0 + p.1.resolve(h));
    let ellipse = |x: &Reach, y: &Reach, center: &Option<(Lp, Lp)>, circle: bool| {
        let (cx, cy) = center.as_ref().map_or((r.x0 + w / 2.0, r.y0 + h / 2.0), at);
        let across = [(cx - r.x0).abs(), (r.x1 - cx).abs()];
        let down = [(cy - r.y0).abs(), (r.y1 - cy).abs()];
        let near = |v: [f32; 2]| v[0].min(v[1]);
        let far = |v: [f32; 2]| v[0].max(v[1]);
        let size = |reach: &Reach, own: [f32; 2], other: [f32; 2], basis: f32| match reach {
            Reach::Size(l) => l.resolve(basis).max(0.0),
            Reach::Closest if circle => near(own).min(near(other)),
            Reach::Closest => near(own),
            Reach::Farthest if circle => far(own).max(far(other)),
            Reach::Farthest => far(own),
            Reach::ClosestCorner if circle => near(own).hypot(near(other)),
            Reach::ClosestCorner => near(own) * std::f32::consts::SQRT_2,
            Reach::FarthestCorner if circle => far(own).hypot(far(other)),
            Reach::FarthestCorner => far(own) * std::f32::consts::SQRT_2,
        };
        // Percentages of a circle's radius refer to the diagonal.
        let diagonal = ((w * w + h * h) / 2.0).sqrt();
        let rx = size(x, across, down, if circle { diagonal } else { w });
        let ry = if circle { rx } else { size(y, down, across, h) };
        if rx <= 0.0 || ry <= 0.0 {
            return Path::default();
        }
        let n = (rx.max(ry).sqrt() * 10.0).ceil().clamp(96.0, 256.0) as i32;
        let point = |i| {
            let (s, c) = (i as f32 / n as f32 * std::f32::consts::TAU).sin_cos();
            (cx + rx * c, cy + ry * s)
        };
        Path::polygon((0..n).map(point).collect())
    };
    match shape {
        BasicShape::Inset(sides, corners) => {
            let [mut t, mut right, mut b, mut l] =
                [sides[0].resolve(h), sides[1].resolve(w), sides[2].resolve(h), sides[3].resolve(w)];
            // Opposite sides that would cross meet instead.
            for (a, b, len) in [(&mut t, &mut b, h), (&mut l, &mut right, w)] {
                if *a + *b > len {
                    let k = len / (*a + *b);
                    (*a, *b) = (*a * k, *b * k);
                }
            }
            let inner = r.inset(t, right, b, l);
            let corners = [0, 1, 2, 3].map(|i| (corners[i].0.resolve(w).max(0.0), corners[i].1.resolve(h).max(0.0)));
            Path::rounded(&inner, fit_corners(corners.into(), &inner))
        }
        BasicShape::Circle(reach, center) => ellipse(reach, reach, center, true),
        BasicShape::Ellipse(x, y, center) => ellipse(x, y, center, false),
        BasicShape::Polygon { even_odd, round, points } => {
            let points: Vec<_> = points.iter().map(at).collect();
            Path { even_odd: *even_odd, ..Path::polygon(if *round > 0.0 { round_polygon(&points, *round) } else { points }) }
        }
        BasicShape::Path { even_odd, data } => from_data(data, *even_odd, r),
        BasicShape::Shape { even_odd, from, steps } => {
            let start = (from.0.resolve(w), from.1.resolve(h));
            from_data(&step_data(start, steps, w, h), *even_odd, r)
        }
    }
}

/// A polygon whose corners are arcs of a circle, which reach at most to the middle of the edges.
fn round_polygon(points: &[(f32, f32)], round: f32) -> Vec<(f32, f32)> {
    let mut points = points.to_vec();
    points.dedup();
    if points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    let n = points.len();
    if n < 3 {
        return points;
    }
    let mut out = Vec::new();
    for i in 0..n {
        let (a, b, c) = (points[(i + n - 1) % n], points[i], points[(i + 1) % n]);
        let (u, v) = ((a.0 - b.0, a.1 - b.1), (c.0 - b.0, c.1 - b.1));
        let (lu, lv) = (u.0.hypot(u.1), v.0.hypot(v.1));
        let (u, v) = ((u.0 / lu, u.1 / lu), (v.0 / lv, v.1 / lv));
        // Of half the angle between the edges.
        let cos = (u.0 * v.0 + u.1 * v.1).clamp(-1.0, 1.0);
        let (sin, cos) = (((1.0 - cos) / 2.0).sqrt(), ((1.0 + cos) / 2.0).sqrt());
        if cos < 1e-4 || sin < 1e-4 {
            out.push(b);
            continue;
        }
        let far = (round * cos / sin).min(lu / 2.0).min(lv / 2.0);
        let (p, q) = ((b.0 + u.0 * far, b.1 + u.1 * far), (b.0 + v.0 * far, b.1 + v.1 * far));
        out.extend((0..=16).map(|k| {
            let t = k as f32 / 16.0;
            let (x, y, z) = ((1.0 - t) * (1.0 - t), 2.0 * sin * t * (1.0 - t), t * t);
            let all = x + y + z;
            ((p.0 * x + b.0 * y + q.0 * z) / all, (p.1 * x + b.1 * y + q.1 * z) / all)
        }));
    }
    out
}

fn from_data(data: &str, even_odd: bool, r: &Rect) -> Path {
    let place = |l: Vec<(f32, f32)>| l.into_iter().map(|p| (p.0 + r.x0, p.1 + r.y0)).collect();
    Path { polygons: svg::path_lines(data).into_iter().map(place).collect(), even_odd }
}

/// The commands of `shape()` as path data.
fn step_data(start: (f32, f32), steps: &[Step], w: f32, h: f32) -> String {
    use std::fmt::Write;
    let mut out = format!("M{} {}", start.0, start.1);
    let (mut from, mut cur) = (start, start);
    for s in steps {
        let point = |i: usize| s.points.get(i).map(|p| (p.0 .0.resolve(w), p.0 .1.resolve(h)));
        let Some(mut end) = point(0) else {
            out.push('Z');
            cur = from;
            continue;
        };
        if s.by {
            end = (end.0 + cur.0, end.1 + cur.1);
        }
        match s.kind {
            'h' => end.1 = cur.1,
            'v' => end.0 = cur.0,
            _ => {}
        }
        let control = |i: usize| {
            let p = point(i).unwrap_or_default();
            let base = match s.points.get(i).map(|p| p.1) {
                Some('s') => cur,
                Some('e') => end,
                _ => (0.0, 0.0),
            };
            (p.0 + base.0, p.1 + base.1)
        };
        let letter = match s.kind {
            'h' | 'v' => 'L',
            k => k.to_ascii_uppercase(),
        };
        out.push(letter);
        if s.kind == 'a' {
            let (rx, ry) = point(1).unwrap_or_default();
            let (sweep, large, angle) = s.arc;
            let _ = write!(out, "{rx} {ry} {angle} {} {} ", large as u8, sweep as u8);
        } else {
            for i in 1..s.points.len() {
                let c = control(i);
                let _ = write!(out, "{} {} ", c.0, c.1);
            }
        }
        let _ = write!(out, "{} {}", end.0, end.1);
        cur = end;
        if s.kind == 'm' {
            from = end;
        }
    }
    out
}

/// Scales corner radii down when neighbours would overlap.
pub fn fit_corners(mut c: Corners, r: &Rect) -> Corners {
    let (w, h) = (r.w(), r.h());
    let fit = |sum: f32, len: f32| if sum > len && sum > 0.0 { len.max(0.0) / sum } else { 1.0 };
    let k = fit(c[0].0 + c[1].0, w)
        .min(fit(c[3].0 + c[2].0, w))
        .min(fit(c[0].1 + c[3].1, h))
        .min(fit(c[1].1 + c[2].1, h));
    let fitted = c.radii.map(|r| (r.0 * k, r.1 * k));
    (c.radii, c.from) = (fitted, fitted);
    c
}

// ---- space ------------------------------------------------------------

/// How children end up on the screen when they are not simply in the plane
/// of their parent.
#[derive(Clone, Debug)]
pub struct Lens {
    /// Of the plane that everything is finally drawn on.
    pub base: Matrix,
    pub space: Space,
    /// The children share the depth of their parent, and are sorted by it.
    pub kept: bool,
    /// The element whose children this is for.
    pub owner: Option<NodeId>,
}

/// The lens for the children of a box, whose own is `own`.
pub fn lens_below(f: &Fragment, r: &Rect, m: &Matrix, own: Option<Lens>) -> Option<Lens> {
    let s = &f.style;
    let plain = Lens { base: *m, space: Space::IDENTITY, kept: false, owner: f.node };
    let mut lens = s.preserves_3d().then(|| own.unwrap_or(plain.clone()));
    if let Some(l) = &mut lens {
        l.kept = true;
        l.owner = f.node;
    }
    if let Some(p) = perspective(s, r) {
        let l = lens.unwrap_or(plain);
        lens = Some(Lens { space: l.space.then(p), ..l });
    }
    lens
}

/// What `perspective` does to the children of a box.
pub fn perspective(s: &ComputedStyle, r: &Rect) -> Option<Space> {
    let d = s.perspective()?;
    let at = s.perspective_origin();
    let (x, y) = (r.x0 + at.0.resolve(r.w()), r.y0 + at.1.resolve(r.h()));
    Some(Space::translate(x, y, 0.0).then(Space::perspective(d)).then(Space::translate(-x, -y, 0.0)))
}

/// Whether anything that blends belongs to the group of this box.
pub fn blends_within(f: &Fragment, scene: &crate::Scene) -> bool {
    picture_blends(f, scene)
        || f.children.iter().any(|c| {
            !c.style.raw.is_empty() && c.style.blend_mode().is_some()
                || (!crate::is_stacking_context(&c.style) && blends_within(c, scene))
        })
}

/// Whether anything blends inside of a box, however deep.
pub fn blends_anywhere(f: &Fragment, scene: &crate::Scene) -> bool {
    f.children.iter().any(|c| {
        !c.style.raw.is_empty() && c.style.blend_mode().is_some() || picture_blends(c, scene) || blends_anywhere(c, scene)
    })
}

/// Whether a part of an SVG image in the page blends.
fn picture_blends(f: &Fragment, scene: &crate::Scene) -> bool {
    let svg = matches!(f.kind, rustium_layout::FragmentKind::Replaced(rustium_layout::Replaced::Svg { .. }));
    let Some(n) = f.node.filter(|_| svg) else { return false };
    svg_blends(n, scene.doc, scene.styles)
}

pub fn svg_blends(n: rustium_dom::NodeId, doc: &rustium_dom::Document, styles: &rustium_css::StyleTree) -> bool {
    doc.descendants(n).any(|c| styles.get(c).is_some_and(|s| !s.raw.is_empty() && s.blend_mode().is_some()))
}

/// Whether something is true of the style of anything inside.
pub fn any(f: &Fragment, test: &dyn Fn(&ComputedStyle) -> bool) -> bool {
    f.children.iter().any(|c| !c.style.raw.is_empty() && test(&c.style) || any(c, test))
}

/// The margin box, without `auto` and percentages.
pub fn margin_box(f: &Fragment, x: f32, y: f32) -> Rect {
    let m = [0, 1, 2, 3].map(|i| match &f.style.margin[i] {
        rustium_css::Size::Lp(l) => l.resolve(0.0),
        _ => 0.0,
    });
    border_box(f, x, y).inset(-m[0], -m[1], -m[2], -m[3])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(f: Filter, p: Pixel) -> Pixel {
        let mut c = Canvas::new(1, 1);
        c.pixels[0] = p;
        c.touch();
        filter(&mut c, &[f], 1.0, Color::BLACK);
        c.pixels[0]
    }

    #[test]
    fn colours() {
        assert_eq!(one(Filter::Invert(1.0), [255, 0, 0, 255]), [0, 255, 255, 255]);
        assert_eq!(one(Filter::Grayscale(1.0), [255, 0, 0, 255]), [54, 54, 54, 255]);
        assert_eq!(one(Filter::Saturate(1.0), [10, 200, 30, 255]), [10, 200, 30, 255]);
        assert_eq!(one(Filter::Brightness(2.0), [50, 100, 200, 255]), [100, 200, 255, 255]);
        assert_eq!(one(Filter::Contrast(0.0), [50, 100, 200, 255]), [128, 128, 128, 255]);
        assert_eq!(one(Filter::Opacity(0.5), [100, 0, 0, 200]), [50, 0, 0, 100]);
        assert_eq!(one(Filter::HueRotate(0.0), [10, 200, 30, 255]), [10, 200, 30, 255]);
    }

    #[test]
    fn blurring_keeps_the_amount() {
        let mut c = Canvas::new(61, 61);
        c.pixels[30 * 61 + 30] = [255; 4];
        c.touch();
        for y in 25..36 {
            for x in 25..36 {
                c.pixels[y * 61 + x] = [200, 100, 0, 200];
            }
        }
        let sum = |c: &Canvas, i: usize| c.pixels.iter().map(|p| p[i] as f32).sum::<f32>();
        let before = sum(&c, 3);
        blur(&mut c, 3.0);
        assert!((sum(&c, 3) - before).abs() < before * 0.05);
        assert!(c.pixels[30 * 61 + 22][3] > 0);
    }

    #[test]
    fn outlines() {
        let r = Rect::new(10.0, 10.0, 100.0, 50.0);
        let p = shape_path(&BasicShape::Circle(Reach::Closest, None), &r);
        assert!(p.contains(60.0, 35.0) && p.contains(84.0, 35.0) && !p.contains(86.0, 35.0));
        let l = |v| (Lp::px(v), Lp::px(v));
        let p = shape_path(&BasicShape::Polygon { even_odd: false, round: 0.0, points: vec![l(0.0), l(20.0), (Lp::ZERO, Lp::px(20.0))] }, &r);
        assert!(p.contains(12.0, 20.0) && !p.contains(20.0, 12.0));
    }
}
