//! Bitmaps, resampling, and the image and gradient paints.

use crate::record::Ink;
use crate::canvas::{premultiply, Deep, Matrix, Paint, Pixel};
use rustium_css::gradient::Space;
use rustium_css::style::ColorStop;
use rustium_css::Color;
use std::cell::RefCell;
use rustium_dom::quick::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// A decoded image with premultiplied pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    /// Natural size in CSS pixels, which differs for rasterised SVG.
    pub size: (f32, f32),
    pub pixels: Vec<Pixel>,
    /// The drawing that the pixels were made from, for other sizes.
    pub vector: Option<Arc<Vector>>,
    /// How the file says that the picture is to be turned, as EXIF counts it.
    /// The pixels here are turned already; zero is for those that were not,
    /// or that nobody may know about.
    pub turned: u8,
    /// The colours as they were before alpha was multiplied into them, for
    /// those that want them exactly.
    pub exact: Option<Exact>,
    /// The picture with the colours of Display P3, if it has more of them than
    /// sRGB, in which all other pixels here are.
    pub wide: Option<Wide>,
}

/// Where the pixels in Display P3 are.
#[derive(Clone, PartialEq)]
pub enum Wide {
    /// In the file that it came from.
    File(Arc<Vec<u8>>),
    Pixels(Arc<Vec<Pixel>>),
    /// In floating point, and in a space of their own.
    Deep(Space, Arc<Vec<Deep>>),
}
impl std::fmt::Debug for Wide {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("wide colours")
    }
}

/// Where the exact colours of a picture are.
#[derive(Clone, PartialEq)]
pub enum Exact {
    /// In the file that it came from.
    File(Arc<Vec<u8>>),
    Pixels(Arc<Vec<[u8; 4]>>),
}
impl std::fmt::Debug for Exact {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("exact colours")
    }
}

/// An SVG document that is used as an image.
#[derive(Debug, PartialEq)]
pub struct Vector {
    pub source: String,
    pub fragment: String,
    /// Sizes that it gives itself, and its ratio of width to height.
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub ratio: Option<f32>,
    /// Whether it says how it fits into other sizes, by a `viewBox`.
    pub fits: bool,
    /// The images inside.
    pub images: HashMap<String, Bitmap>,
}

impl Vector {
    /// Whether it looks different with a dark colour scheme.
    pub fn has_schemes(&self) -> bool {
        self.source.contains("color-scheme") || self.source.contains("light-dark(")
    }
}

/// The size of something that may only know a part of it (CSS Images 3 §5.3.1).
pub fn default_size(width: Option<f32>, height: Option<f32>, ratio: Option<f32>) -> (f32, f32) {
    match (width, height, ratio) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some(r)) => (w, w / r),
        (None, Some(h), Some(r)) => (h * r, h),
        (None, None, Some(r)) => (r * 150.0f32.min(300.0 / r), 150.0f32.min(300.0 / r)),
        (w, h, None) => (w.unwrap_or(300.0), h.unwrap_or(150.0)),
    }
}

type Redrawn = Vec<((usize, u32, u32, u32, u32), Rc<Bitmap>)>;
thread_local! {
    /// Drawings of late, by where their source is and how large they are.
    static REDRAWN: RefCell<Redrawn> = const { RefCell::new(Vec::new()) };
}

impl Bitmap {
    /// A drawing with as many pixels as this, or nothing for pictures made
    /// of pixels.
    pub fn drawn_at(&self, w: u32, h: u32) -> Option<Rc<Bitmap>> {
        let v = self.vector.as_ref()?;
        if w == 0 || h == 0 || w as u64 * h as u64 > 1 << 24 {
            return None;
        }
        let key = (Arc::as_ptr(v) as usize, w, h, self.size.0.to_bits(), self.size.1.to_bits());
        REDRAWN.with_borrow_mut(|l| {
            if let Some(i) = l.iter().position(|x| x.0 == key) {
                let x = l.remove(i);
                l.push(x);
            } else {
                // The source stays with it, so that its place is its own.
                let mut b = crate::svg::redraw(v, self.size, (w, h), false)?;
                b.vector = Some(v.clone());
                if l.len() >= 16 {
                    l.remove(0);
                }
                l.push((key, Rc::new(b)));
            }
            l.last().map(|x| x.1.clone())
        })
    }
    /// A drawing with the size that it takes where `space` is offered to it,
    /// if it does not have one of its own.
    pub fn within(&self, space: (f32, f32)) -> Option<Rc<Bitmap>> {
        let size = match self.natural() {
            (Some(_), Some(_), _) => return None,
            (None, None, Some(r)) => (space.0.min(space.1 * r), space.1.min(space.0 / r)),
            (w, h, None) => (w.unwrap_or(space.0), h.unwrap_or(space.1)),
            _ => return None,
        };
        let own = Bitmap { width: 0, height: 0, size, pixels: Vec::new(), vector: self.vector.clone(), turned: 0, exact: None, wide: None };
        own.drawn_at(size.0.round() as u32, size.1.round() as u32)
    }
    /// Natural width, height and ratio, as far as there are any.
    pub fn natural(&self) -> (Option<f32>, Option<f32>, Option<f32>) {
        match &self.vector {
            Some(v) => (v.width, v.height, v.ratio),
            None => (Some(self.size.0), Some(self.size.1), Some(self.size.0 / self.size.1)),
        }
    }
    /// What layout wants to know.
    pub fn outline(&self) -> rustium_layout::Outline {
        let (w, h, ratio) = self.natural();
        let ratio = ratio.filter(|_| self.size.0 > 0.0 && self.size.1 > 0.0);
        rustium_layout::Outline { size: self.size, ratio, fills: w.is_none() && h.is_none() && ratio.is_some(), swapped: self.turned > 4 }
    }
    /// Changes how many of its pixels make a CSS pixel. The default size of
    /// drawings without one of their own stays as it is.
    pub fn set_density(&mut self, old: f32, new: f32) {
        self.size = match &self.vector {
            Some(v) => default_size(v.width.map(|w| w / new), v.height.map(|h| h / new), v.ratio),
            None => (self.size.0 * old / new, self.size.1 * old / new),
        };
    }
    /// The picture as its file has it, not turned.
    pub fn unturned(&self) -> Bitmap {
        let swap = self.turned > 4;
        let (w, h) = if swap { (self.height, self.width) } else { (self.width, self.height) };
        let size = if swap { (self.size.1, self.size.0) } else { self.size };
        let at = |(x, y): (u32, u32)| match self.turned {
            2 => (w - 1 - x, y),
            3 => (w - 1 - x, h - 1 - y),
            4 => (x, h - 1 - y),
            5 => (y, x),
            6 => (h - 1 - y, x),
            7 => (h - 1 - y, w - 1 - x),
            8 => (y, w - 1 - x),
            _ => (x, y),
        };
        let pixels = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|p| {
            let (x, y) = at(p);
            self.pixels[(y * self.width + x) as usize]
        });
        Bitmap { width: w, height: h, size, pixels: pixels.collect(), vector: None, turned: 0, exact: None, wide: None }
    }

    /// From straight-alpha RGBA bytes.
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Bitmap {
        let pixels =
            rgba.chunks_exact(4).map(|p| premultiply(Color::rgba(p[0], p[1], p[2], p[3]))).collect();
        Bitmap { width, height, size: (width as f32, height as f32), pixels, vector: None, turned: 0, exact: None, wide: None }
    }

    /// Resamples with a triangle filter that widens when shrinking.
    /// Brings it to a size with whole pixels of its own.
    pub fn scaled_hard(&self, w: u32, h: u32) -> Bitmap {
        let (w, h) = (w.max(1), h.max(1));
        let at = |i: u32, from: u32, to: u32| ((i as u64 * 2 + 1) * from as u64 / (to as u64 * 2)) as usize;
        let mut pixels = Vec::with_capacity(w as usize * h as usize);
        for y in 0..h {
            let row = self.pixels.get(at(y, self.height, h) * self.width as usize..).unwrap_or_default();
            pixels.extend((0..w).map(|x| row.get(at(x, self.width, w)).copied().unwrap_or_default()));
        }
        Bitmap { width: w, height: h, size: self.size, pixels, vector: None, turned: 0, exact: None, wide: None }
    }
    pub fn scaled(&self, w: u32, h: u32) -> Bitmap {
        let (w, h) = (w.max(1), h.max(1));
        if (w, h) == (self.width, self.height) || self.pixels.is_empty() {
            return self.clone();
        }
        let xs = filter(self.width, w);
        let ys = filter(self.height, h);
        // Rows first, keeping full precision between the passes.
        let mut mid = vec![[0.0f32; 4]; (w * self.height) as usize];
        for y in 0..self.height as usize {
            let src = &self.pixels[y * self.width as usize..][..self.width as usize];
            for (d, (start, weights)) in mid[y * w as usize..].iter_mut().zip(&xs) {
                for (s, k) in src[*start..].iter().zip(weights) {
                    for c in 0..4 {
                        d[c] += s[c] as f32 * k;
                    }
                }
            }
        }
        let mut pixels = Vec::with_capacity((w * h) as usize);
        let mut row = vec![[0.0f32; 4]; w as usize];
        for (start, weights) in &ys {
            row.fill([0.0; 4]);
            for (i, k) in weights.iter().enumerate() {
                let src = &mid[(start + i) * w as usize..][..w as usize];
                for (d, s) in row.iter_mut().zip(src) {
                    for c in 0..4 {
                        d[c] += s[c] * k;
                    }
                }
            }
            pixels.extend(row.iter().map(|p| p.map(|v| (v + 0.5) as u8)));
        }
        Bitmap { width: w, height: h, size: self.size, pixels, vector: None, turned: 0, exact: None, wide: None }
    }
}

/// For each output sample, the first input sample and the weights to apply.
fn filter(from: u32, to: u32) -> Vec<(usize, Vec<f32>)> {
    let ratio = from as f32 / to as f32;
    let radius = ratio.max(1.0);
    (0..to)
        .map(|i| {
            let center = (i as f32 + 0.5) * ratio - 0.5;
            let lo = ((center - radius).ceil().max(0.0)) as usize;
            let hi = ((center + radius).floor() as usize).min(from as usize - 1);
            let mut w: Vec<f32> = (lo..=hi).map(|j| (1.0 - (j as f32 - center).abs() / radius).max(0.0)).collect();
            let sum: f32 = w.iter().sum();
            if sum > 0.0 {
                w.iter_mut().for_each(|v| *v /= sum);
            } else {
                w = vec![1.0];
            }
            (lo.min(from as usize - 1), w)
        })
        .collect()
}

/// Tiles a bitmap. `inverse` maps device pixels to units of one tile.
#[derive(Clone)]
pub struct ImagePaint {
    pub bitmap: Rc<Bitmap>,
    pub inverse: Matrix,
    pub repeat: (bool, bool),
    pub smooth: bool,
}

impl ImagePaint {
    /// Whether another one is the same after moving down by `dy` pixels.
    pub(crate) fn is(&self, old: &ImagePaint, dy: i32) -> bool {
        let (a, b) = (&*self.bitmap, &*old.bitmap);
        let near = |p: (f32, f32), q: (f32, f32)| ((p.0 - q.0) * a.width as f32).abs() < 0.01 && ((p.1 - q.1) * a.height as f32).abs() < 0.01;
        (self.repeat, self.smooth) == (old.repeat, old.smooth)
            && self.inverse.0[..4] == old.inverse.0[..4]
            && near(self.inverse.apply(0.0, dy as f32), old.inverse.apply(0.0, 0.0))
            && (Rc::ptr_eq(&self.bitmap, &old.bitmap) || (a.width, a.height) == (b.width, b.height) && a.pixels == b.pixels)
    }
    fn texel(&self, x: i32, y: i32) -> Pixel {
        let b = &self.bitmap;
        let (w, h) = (b.width as i32, b.height as i32);
        let fit = |v: i32, n: i32, repeat: bool| if repeat { v.rem_euclid(n) } else { v.clamp(0, n - 1) };
        b.pixels[(fit(y, h, self.repeat.1) * w + fit(x, w, self.repeat.0)) as usize]
    }
}

/// A picture whose pixels are known in floating point.
pub struct DeepImage {
    pub image: ImagePaint,
    pub pixels: Arc<Vec<Deep>>,
}
impl Paint for DeepImage {
    fn at(&self, x: f32, y: f32) -> Pixel {
        self.image.at(x, y)
    }
    fn deep(&self, x: f32, y: f32) -> Deep {
        let (i, b) = (&self.image, &self.image.bitmap);
        let (u, v) = i.inverse.apply(x, y);
        const EPS: f32 = 1e-4;
        let inside = |v: f32, repeat: bool| repeat || (-EPS..1.0 + EPS).contains(&v);
        if !inside(u, i.repeat.0) || !inside(v, i.repeat.1) {
            return [0.0; 4];
        }
        let (w, h) = (b.width as i32, b.height as i32);
        let fit = |v: i32, n: i32, repeat: bool| if repeat { v.rem_euclid(n) } else { v.clamp(0, n - 1) };
        let texel = |x: i32, y: i32| self.pixels[(fit(y, h, i.repeat.1) * w + fit(x, w, i.repeat.0)) as usize];
        let shift = if i.smooth { 0.5 } else { 0.0 };
        let (tx, ty) = (u * w as f32 - shift, v * h as f32 - shift);
        let (x0, y0) = (tx.floor(), ty.floor());
        let (fx, fy) = (tx - x0, ty - y0);
        let (x0, y0) = (x0 as i32, y0 as i32);
        if !i.smooth {
            return texel(x0, y0);
        }
        let (a, b, c, d) = (texel(x0, y0), texel(x0 + 1, y0), texel(x0, y0 + 1), texel(x0 + 1, y0 + 1));
        std::array::from_fn(|k| (a[k] * (1.0 - fx) + b[k] * fx) * (1.0 - fy) + (c[k] * (1.0 - fx) + d[k] * fx) * fy)
    }
}

impl Paint for ImagePaint {
    fn keep(&self) -> Option<Ink> {
        Some(Ink::Image(self.clone()))
    }
    fn at(&self, x: f32, y: f32) -> Pixel {
        let (u, v) = self.inverse.apply(x, y);
        // Pixels just past the edge belong to a neighbouring tile.
        const EPS: f32 = 1e-4;
        if (!self.repeat.0 && !(-EPS..1.0 + EPS).contains(&u)) || (!self.repeat.1 && !(-EPS..1.0 + EPS).contains(&v)) {
            return [0; 4];
        }
        let (tx, ty) = (u * self.bitmap.width as f32, v * self.bitmap.height as f32);
        if !self.smooth {
            return self.texel(tx.floor() as i32, ty.floor() as i32);
        }
        let (tx, ty) = (tx - 0.5, ty - 0.5);
        let (x0, y0) = (tx.floor(), ty.floor());
        let (fx, fy) = (tx - x0, ty - y0);
        let (x0, y0) = (x0 as i32, y0 as i32);
        let p = [self.texel(x0, y0), self.texel(x0 + 1, y0), self.texel(x0, y0 + 1), self.texel(x0 + 1, y0 + 1)];
        between(p, fx, fy)
    }
    fn row(&self, x: i32, y: i32, out: &mut [Pixel]) {
        let (m, b) = (self.inverse.0, &*self.bitmap);
        let (w, h) = (b.width as usize, b.height as usize);
        let first = self.inverse.apply(x as f32 + 0.5, y as f32 + 0.5);
        let last = self.inverse.apply((x + out.len() as i32 - 1) as f32 + 0.5, y as f32 + 0.5);
        let inside = |v: f32| (0.0..1.0).contains(&v);
        let straight = m[1] == 0.0 && m[2] == 0.0 && inside(first.0) && inside(last.0) && inside(first.1);
        // Pixels that fall on pixels are only copied.
        let shift = if self.smooth { 0.5 } else { 0.0 };
        let (tx, ty, end) = (first.0 * w as f32 - shift, first.1 * h as f32 - shift, last.0 * w as f32 - shift);
        let near = |v: f32| (v - v.round()).abs() < 0.002;
        let fits = (end - tx - (out.len() - 1) as f32).abs() < 0.002;
        if straight && fits && (!self.smooth || near(tx) && near(ty) && near(end)) {
            let whole = |v: f32| if self.smooth { v.round() } else { v.floor() } as usize;
            let at = whole(ty).min(h - 1) * w + whole(tx);
            if whole(tx) + out.len() <= w {
                return out.copy_from_slice(&b.pixels[at..at + out.len()]);
            }
        }
        if !self.smooth || w < 2 || h < 2 {
            for (i, p) in out.iter_mut().enumerate() {
                *p = self.at((x + i as i32) as f32 + 0.5, y as f32 + 0.5);
            }
            return;
        }
        for (i, p) in out.iter_mut().enumerate() {
            let (px, py) = ((x + i as i32) as f32 + 0.5, y as f32 + 0.5);
            let (u, v) = self.inverse.apply(px, py);
            let (tx, ty) = (u * w as f32 - 0.5, v * h as f32 - 0.5);
            // Away from the edges there is nothing to look out for.
            *p = if tx >= 0.0 && ty >= 0.0 && tx < (w - 1) as f32 && ty < (h - 1) as f32 {
                let (x0, y0) = (tx as i32, ty as i32);
                let at = y0 as usize * w + x0 as usize;
                let (top, bottom) = (&b.pixels[at..at + 2], &b.pixels[at + w..at + w + 2]);
                between([top[0], top[1], bottom[0], bottom[1]], tx - x0 as f32, ty - y0 as f32)
            } else {
                self.at(px, py)
            };
        }
    }
}

/// Mixes four neighbours, by how far a point is from the first.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn between(p: [Pixel; 4], fx: f32, fy: f32) -> Pixel {
    use std::arch::x86_64::*;
    if p[0] == p[1] && p[0] == p[2] && p[0] == p[3] {
        return p[0];
    }
    // SAFETY: every processor of this kind has SSE2.
    unsafe {
        let zero = _mm_setzero_si128();
        let wide = |p: Pixel| {
            let v = _mm_cvtsi32_si128(i32::from_ne_bytes(p));
            _mm_cvtepi32_ps(_mm_unpacklo_epi16(_mm_unpacklo_epi8(v, zero), zero))
        };
        let mix = |a, b, f: f32| _mm_add_ps(_mm_mul_ps(a, _mm_set1_ps(1.0 - f)), _mm_mul_ps(b, _mm_set1_ps(f)));
        let top = mix(wide(p[0]), wide(p[1]), fx);
        let bottom = mix(wide(p[2]), wide(p[3]), fx);
        let v = _mm_cvttps_epi32(_mm_add_ps(mix(top, bottom, fy), _mm_set1_ps(0.5)));
        let v = _mm_packs_epi32(v, zero);
        _mm_cvtsi128_si32(_mm_packus_epi16(v, zero)).to_ne_bytes()
    }
}
#[cfg(not(target_arch = "x86_64"))]
fn between(p: [Pixel; 4], fx: f32, fy: f32) -> Pixel {
    std::array::from_fn(|c| {
        let top = p[0][c] as f32 * (1.0 - fx) + p[1][c] as f32 * fx;
        let bottom = p[2][c] as f32 * (1.0 - fx) + p[3][c] as f32 * fx;
        (top * (1.0 - fy) + bottom * fy + 0.5) as u8
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientShape {
    /// Position along the gradient is `x` after the inverse transform.
    Linear,
    /// Position is the distance from the origin.
    Radial,
    /// Position is the angle around the origin.
    Conic,
    /// Position grows from one circle to another, each a centre and radius.
    Circles([f32; 6]),
}

#[derive(Clone)]
pub struct GradientPaint {
    shape: GradientShape,
    inverse: Matrix,
    /// Colours along the line, premultiplied, from 0 to 255.
    ramp: Vec<(f32, [f32; 4])>,
    /// The colours at both ends of equal parts of the range, or `None` where
    /// there is a stop in between.
    table: Vec<Option<[[f32; 4]; 2]>>,
    range: (f32, f32),
    repeating: bool,
    /// Every other repetition runs backwards.
    pub reflect: bool,
    /// The colours are not premultiplied yet.
    straight: bool,
    linear: bool,
}

const PARTS: usize = 256;

impl GradientPaint {
    /// A gradient whose colours mix without regard to their alpha, as in SVG
    /// and on canvases. All stops have a position.
    pub fn straight(shape: GradientShape, inverse: Matrix, stops: &[ColorStop], repeating: bool) -> Self {
        let plain = |c: Color| [c.r, c.g, c.b, c.a].map(|v| v as f32 / 255.0);
        let ramp = resolve_stops(stops, 1.0).into_iter().map(|(t, c)| (t, plain(c)));
        GradientPaint { straight: true, ..GradientPaint::from_ramp(shape, inverse, ramp.collect(), repeating) }
    }

    /// The same from colours in floating point, from 0 to 1.
    pub fn from_straight_ramp(shape: GradientShape, inverse: Matrix, ramp: Vec<(f32, Deep)>) -> Self {
        GradientPaint { straight: true, ..GradientPaint::from_ramp(shape, inverse, ramp, false) }
    }

    /// Mixes the colours by their light.
    pub fn in_linear_light(mut self) -> Self {
        let to = |v: f32| {
            let v = v / 255.0;
            255.0 * if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        let all = |c: &mut [f32; 4]| c[..3].iter_mut().for_each(|v| *v = to(*v));
        self.linear = true;
        self.ramp.iter_mut().for_each(|s| all(&mut s.1));
        // The parts of the table are mixed anew.
        self.table.iter_mut().for_each(|t| *t = None);
        self
    }

    /// `inverse` maps device pixels to a space where the gradient runs from
    /// 0 to 1. The colours are premultiplied, from 0 to 1.
    pub fn from_ramp(shape: GradientShape, inverse: Matrix, ramp: Vec<(f32, [f32; 4])>, repeating: bool) -> Self {
        let ramp: Vec<_> = ramp.into_iter().map(|(t, c)| (t, c.map(|v| v * 255.0))).collect();
        let range = (ramp[0].0, ramp[ramp.len() - 1].0);
        let at = |k: usize| range.0 + (range.1 - range.0) * k as f32 / PARTS as f32;
        let table = (0..PARTS)
            .map(|k| {
                let (a, b) = (at(k), at(k + 1));
                let clear = !ramp.iter().any(|s| s.0 > a && s.0 < b) && b > a;
                // Just inside, for stops on the border.
                let e = (b - a) * 1e-3;
                clear.then(|| [color_at(&ramp, a + e), color_at(&ramp, b - e)])
            })
            .collect();
        GradientPaint { shape, inverse, ramp, table, range, repeating, reflect: false, straight: false, linear: false }
    }
}

fn color_at(ramp: &[(f32, [f32; 4])], t: f32) -> [f32; 4] {
    let i = ramp.partition_point(|s| s.0 <= t);
    if i == 0 {
        return ramp[0].1;
    }
    let (a, Some(b)) = (&ramp[i - 1], ramp.get(i)) else { return ramp[i - 1].1 };
    let f = (t - a.0) / (b.0 - a.0);
    std::array::from_fn(|k| a.1[k] + (b.1[k] - a.1[k]) * f)
}

/// Fills in missing stop positions and makes them non-decreasing
/// (CSS Images 3 §3.4.3).
fn resolve_stops(stops: &[ColorStop], length: f32) -> Vec<(f32, Color)> {
    let mut at: Vec<Option<f32>> = stops
        .iter()
        .map(|s| s.at.map(|(px, pct)| pct + if length > 0.0 { px / length } else { 0.0 }))
        .collect();
    let n = at.len();
    at[0] = at[0].or(Some(0.0));
    at[n - 1] = at[n - 1].or(Some(1.0));
    let mut max = f32::NEG_INFINITY;
    for a in at.iter_mut().flatten() {
        max = max.max(*a);
        *a = max;
    }
    let mut i = 0;
    while i < n {
        if at[i].is_some() {
            i += 1;
            continue;
        }
        let end = (i..n).find(|&j| at[j].is_some()).unwrap_or(n - 1);
        let (a, b) = (at[i - 1].unwrap_or(0.0), at[end].unwrap_or(1.0));
        let count = (end - i + 1) as f32;
        for (k, slot) in at[i..end].iter_mut().enumerate() {
            *slot = Some(a + (b - a) * (k + 1) as f32 / count);
        }
        i = end;
    }
    at.iter().zip(stops).map(|(a, s)| (a.unwrap_or(0.0), s.color)).collect()
}

/// The largest `t` for which the point is on the circle that is `t` of the
/// way between two others.
fn on_circles(c: &[f32; 6], x: f32, y: f32) -> Option<f32> {
    let (dx, dy, dr) = (c[3] - c[0], c[4] - c[1], c[5] - c[2]);
    let (px, py, r0) = (x - c[0], y - c[1], c[2]);
    let a = dx * dx + dy * dy - dr * dr;
    let b = px * dx + py * dy + r0 * dr;
    let k = px * px + py * py - r0 * r0;
    let valid = |t: &f32| r0 + t * dr >= 0.0;
    if a.abs() < 1e-6 {
        return (b != 0.0).then(|| k / (2.0 * b)).filter(valid);
    }
    let d = b * b - a * k;
    if d < 0.0 {
        return None;
    }
    let d = d.sqrt();
    let (t, u) = ((b + d) / a, (b - d) / a);
    Some(t.max(u)).filter(valid).or(Some(t.min(u)).filter(valid))
}

impl GradientPaint {
    /// Whether another one is the same after moving down by `dy` pixels.
    pub(crate) fn is(&self, old: &GradientPaint, dy: i32) -> bool {
        let how = |g: &GradientPaint| (g.shape, g.range, g.repeating, g.reflect, g.straight, g.linear);
        let near = |p: (f32, f32), q: (f32, f32)| (p.0 - q.0).abs() < 1e-4 && (p.1 - q.1).abs() < 1e-4;
        how(self) == how(old)
            && self.ramp == old.ramp
            && self.inverse.0[..4] == old.inverse.0[..4]
            && near(self.inverse.apply(0.0, dy as f32), old.inverse.apply(0.0, 0.0))
    }
}

impl GradientPaint {
    /// The premultiplied colour at a point, from 0 to 255.
    fn value(&self, x: f32, y: f32) -> [f32; 4] {
        let (u, v) = self.inverse.apply(x, y);
        let t = match self.shape {
            GradientShape::Linear => u,
            GradientShape::Radial => u.hypot(v),
            GradientShape::Conic => (v.atan2(u) / std::f32::consts::TAU).rem_euclid(1.0),
            GradientShape::Circles(c) => match on_circles(&c, u, v) {
                Some(t) => t,
                None => return [0.0; 4],
            },
        };
        let (a, b) = self.range;
        let f = if b > a {
            let f = (t - a) / (b - a);
            match (self.reflect, self.repeating) {
                (true, _) => 1.0 - (f.rem_euclid(2.0) - 1.0).abs(),
                (_, true) => f.rem_euclid(1.0),
                _ => f.clamp(0.0, 1.0),
            }
        } else if t < a {
            0.0
        } else {
            1.0
        };
        let place = f * PARTS as f32;
        let k = (place as usize).min(PARTS - 1);
        let once = !self.reflect && !self.repeating;
        let c = match &self.table[k] {
            // Two stops at an end change the colour right there.
            _ if once && t < a => self.ramp[0].1,
            _ if once && t >= b => self.ramp[self.ramp.len() - 1].1,
            Some([p, q]) if b > a => {
                let f = place - k as f32;
                std::array::from_fn(|i| p[i] + (q[i] - p[i]) * f)
            }
            _ if b > a => color_at(&self.ramp, a + (b - a) * f),
            _ => self.ramp[if f < 1.0 { 0 } else { self.ramp.len() - 1 }].1,
        };
        if self.straight {
            let a = c[3] / 255.0;
            let from = |v: f32| {
                let v = v / 255.0;
                255.0 * if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
            };
            let c = if self.linear { [from(c[0]), from(c[1]), from(c[2]), c[3]] } else { c };
            return [c[0] * a, c[1] * a, c[2] * a, c[3]];
        }
        c
    }
}

impl Paint for GradientPaint {
    fn keep(&self) -> Option<Ink> {
        Some(Ink::Gradient(Box::new(self.clone())))
    }
    fn at(&self, x: f32, y: f32) -> Pixel {
        self.value(x, y).map(|v| (v + 0.5) as u8)
    }
    fn deep(&self, x: f32, y: f32) -> Deep {
        self.value(x, y).map(|v| v / 255.0)
    }
    fn row(&self, x: i32, y: i32, out: &mut [Pixel]) {
        let m = self.inverse.0;
        let py = y as f32 + 0.5;
        // Across the direction of a line nothing changes.
        if matches!(self.shape, GradientShape::Linear) && m[0] == 0.0 {
            return out.fill(self.at(x as f32 + 0.5, py));
        }
        let (a, b) = self.range;
        let plain = matches!(self.shape, GradientShape::Linear) && b > a && !self.reflect && !self.repeating && !self.linear;
        for (i, p) in out.iter_mut().enumerate() {
            let px = (x + i as i32) as f32 + 0.5;
            if plain {
                let t = self.inverse.apply(px, py).0;
                let place = (t - a) / (b - a) * PARTS as f32;
                if place >= 0.0 && place < PARTS as f32 {
                    let k = place as usize;
                    if let Some([p0, p1]) = &self.table[k] {
                        *p = along(p0, p1, place - k as f32, self.straight);
                        continue;
                    }
                }
            }
            *p = self.at(px, py);
        }
    }
}

/// A colour between two, from 0 to 255. `straight` ones are premultiplied.
#[inline(always)]
fn along(a: &[f32; 4], b: &[f32; 4], f: f32, straight: bool) -> Pixel {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: every processor of this kind has SSE2.
    unsafe {
        use std::arch::x86_64::*;
        let (a, b) = (_mm_loadu_ps(a.as_ptr()), _mm_loadu_ps(b.as_ptr()));
        let mut c = _mm_add_ps(a, _mm_mul_ps(_mm_sub_ps(b, a), _mm_set1_ps(f)));
        if straight {
            let alpha = _mm_shuffle_ps::<0xff>(c, c);
            let by = _mm_div_ps(alpha, _mm_set1_ps(255.0));
            // Not the alpha itself.
            let last = _mm_castsi128_ps(_mm_set_epi32(-1, 0, 0, 0));
            c = _mm_or_ps(_mm_andnot_ps(last, _mm_mul_ps(c, by)), _mm_and_ps(last, c));
        }
        let v = _mm_cvttps_epi32(_mm_add_ps(c, _mm_set1_ps(0.5)));
        let v = _mm_packs_epi32(v, v);
        _mm_cvtsi128_si32(_mm_packus_epi16(v, v)).to_ne_bytes()
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let c: [f32; 4] = std::array::from_fn(|i| a[i] + (b[i] - a[i]) * f);
        let k = if straight { c[3] / 255.0 } else { 1.0 };
        [c[0] * k, c[1] * k, c[2] * k, c[3]].map(|v| (v + 0.5) as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_of_gradients_are_like_single_pixels() {
        let stop = |r, a, at| ColorStop { color: Color::rgba(r, 90, 255 - r, a), at: Some((0.0, at)) };
        let stops = [stop(0, 255, 0.1), stop(200, 60, 0.4), stop(90, 255, 0.41), stop(255, 0, 1.0)];
        for m in [Matrix([50.0, 7.0, 3.0, 40.0, 2.0, 1.0]), Matrix([0.0, 40.0, -30.0, 0.0, 4.0, 4.0])] {
            for repeating in [false, true] {
                let p = GradientPaint::straight(GradientShape::Linear, m.invert().unwrap(), &stops, repeating);
                for y in -9..50 {
                    let mut row = [[0; 4]; 80];
                    p.row(-7, y, &mut row);
                    for (i, r) in row.iter().enumerate() {
                        assert_eq!(*r, p.at((i as i32 - 7) as f32 + 0.5, y as f32 + 0.5), "{i} {y}");
                    }
                }
            }
        }
    }

    #[test]
    fn rows_are_like_single_pixels() {
        let pixels = (0..63u32).map(|i| [(i * 37) as u8, (i * 91) as u8, (i * 13) as u8, 255]).collect();
        let b = Bitmap { width: 9, height: 7, size: (9.0, 7.0), pixels, vector: None, turned: 0, exact: None, wide: None };
        for m in [Matrix::scale(40.0, 30.0), Matrix::translate(3.3, 2.1).then(Matrix([30.0, 9.0, -8.0, 25.0, 4.0, 1.0]))] {
            for repeat in [(false, false), (true, true)] {
                let p = ImagePaint { bitmap: Rc::new(b.clone()), inverse: m.invert().unwrap(), repeat, smooth: true };
                for y in -2..45 {
                    let mut row = [[0; 4]; 60];
                    p.row(-5, y, &mut row);
                    for (i, r) in row.iter().enumerate() {
                        let one = p.at((i as i32 - 5) as f32 + 0.5, y as f32 + 0.5);
                        assert_eq!(*r, one, "{i} {y}");
                    }
                }
            }
        }
    }

    #[test]
    fn scaling_keeps_flat_colours() {
        let b = Bitmap { width: 7, height: 5, size: (7.0, 5.0), pixels: vec![[10, 20, 30, 255]; 35], vector: None, turned: 0, exact: None, wide: None };
        for (w, h) in [(3, 2), (20, 11), (1, 1)] {
            let s = b.scaled(w, h);
            assert_eq!(s.pixels.len(), (w * h) as usize);
            assert!(s.pixels.iter().all(|p| *p == [10, 20, 30, 255]));
        }
    }

    #[test]
    fn halving_averages() {
        let b = Bitmap { width: 4, height: 1, size: (4.0, 1.0), pixels: vec![[0; 4], [0; 4], [200; 4], [200; 4]], vector: None, turned: 0, exact: None, wide: None };
        let s = b.scaled(2, 1);
        assert!(s.pixels[0][0] < 60 && s.pixels[1][0] > 140, "{:?}", s.pixels);
    }

    #[test]
    fn stop_positions() {
        let c = Color::BLACK;
        let s = |at| ColorStop { color: c, at };
        let r = resolve_stops(&[s(None), s(None), s(Some((50.0, 0.0))), s(Some((0.0, 0.2))), s(None)], 100.0);
        assert_eq!(r.iter().map(|x| x.0).collect::<Vec<_>>(), [0.0, 0.25, 0.5, 0.5, 1.0]);
    }
}
