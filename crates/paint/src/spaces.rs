//! Pixels in other colour spaces: canvases may use those with more colours
//! than sRGB, and pictures may be stored in them.

use crate::bitmap::{Bitmap, Wide};
use crate::canvas::{deepened, flattened, Deep, Pixel};
use rustium_css::gradient::Space;
use rustium_css::Color;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

/// The space of this name, if canvases can have it.
pub fn named(name: &str) -> Option<Space> {
    Some(match name {
        "srgb" => Space::Srgb,
        "display-p3" => Space::DisplayP3,
        "srgb-linear" => Space::SrgbLinear,
        "display-p3-linear" => Space::DisplayP3Linear,
        _ => return None,
    })
}
pub fn name(s: Space) -> &'static str {
    match s {
        Space::DisplayP3 => "display-p3",
        Space::SrgbLinear => "srgb-linear",
        Space::DisplayP3Linear => "display-p3-linear",
        _ => "srgb",
    }
}

fn is_linear(s: Space) -> bool {
    matches!(s, Space::SrgbLinear | Space::DisplayP3Linear)
}
fn is_wide(s: Space) -> bool {
    matches!(s, Space::DisplayP3 | Space::DisplayP3Linear)
}
/// The light that a value of the curve of sRGB stands for, also beyond it.
pub fn to_light(v: f32) -> f32 {
    let a = v.abs();
    (if a <= 0.04045 { a / 12.92 } else { ((a + 0.055) / 1.055).powf(2.4) }).copysign(v)
}
pub fn from_light(v: f32) -> f32 {
    let a = v.abs();
    (if a <= 0.003_130_8 { a * 12.92 } else { 1.055 * a.powf(1.0 / 2.4) - 0.055 }).copysign(v)
}
/// `to_light` for whole numbers up to 255.
pub fn lights() -> &'static [f32; 256] {
    static T: OnceLock<[f32; 256]> = OnceLock::new();
    T.get_or_init(|| std::array::from_fn(|i| to_light(i as f32 / 255.0)))
}
/// `from_light` in 0..=1 as eight bits, for many pixels.
pub fn level(v: f32) -> u8 {
    static T: OnceLock<Vec<u8>> = OnceLock::new();
    const N: f32 = 16383.0;
    let t = T.get_or_init(|| (0..=N as u32).map(|i| (from_light(i as f32 / N) * 255.0 + 0.5) as u8).collect());
    t[(v.clamp(0.0, 1.0) * N + 0.5) as usize]
}

pub type M = [[f32; 3]; 3];
pub fn times(m: &M, v: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}
/// How light in the colours of one space becomes that of another.
pub fn matrix(from: Space, to: Space) -> M {
    let columns = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|v| from.convert(to, v));
    std::array::from_fn(|i| std::array::from_fn(|j| columns[j][i] as f32))
}

/// Changes colours without alpha in them from one space to another.
pub struct Change {
    from: Space,
    to: Space,
    m: Option<M>,
}
impl Change {
    pub fn new(from: Space, to: Space) -> Change {
        let light = |s| if is_wide(s) { Space::DisplayP3Linear } else { Space::SrgbLinear };
        Change { from, to, m: (is_wide(from) != is_wide(to)).then(|| matrix(light(from), light(to))) }
    }
    pub fn is_none(&self) -> bool {
        self.from == self.to
    }
    fn light(&self, v: [f32; 3]) -> [f32; 3] {
        self.m.as_ref().map_or(v, |m| times(m, v))
    }
    pub fn apply(&self, v: [f32; 3]) -> [f32; 3] {
        if self.is_none() {
            return v;
        }
        let v = self.light(if is_linear(self.from) { v } else { v.map(to_light) });
        if is_linear(self.to) { v } else { v.map(from_light) }
    }
    /// The same for a premultiplied pixel.
    pub fn pixel(&self, p: Pixel) -> Pixel {
        if p[3] == 0 || self.is_none() {
            return p;
        }
        let a = p[3] as f32 / 255.0;
        let v = if p[3] == 255 && !is_linear(self.from) {
            self.light([lights()[p[0] as usize], lights()[p[1] as usize], lights()[p[2] as usize]])
        } else {
            let v = [p[0], p[1], p[2]].map(|c| (c as f32 / p[3] as f32).min(1.0));
            self.light(if is_linear(self.from) { v } else { v.map(to_light) })
        };
        let put = |v: f32| {
            let v = v.clamp(0.0, 1.0);
            if is_linear(self.to) {
                (v * a * 255.0 + 0.5) as u8
            } else if p[3] == 255 {
                level(v)
            } else {
                (from_light(v) * a * 255.0 + 0.5) as u8
            }
        };
        [put(v[0]), put(v[1]), put(v[2]), p[3]]
    }
    /// The same for a whole picture, where neighbours are often alike.
    pub fn pixels(&self, l: &[Pixel]) -> Vec<Pixel> {
        let mut last = ([0; 4], [0; 4]);
        l.iter()
            .map(|p| {
                if *p != last.0 {
                    last = (*p, self.pixel(*p));
                }
                last.1
            })
            .collect()
    }
}

/// A colour of CSS as a space has it, cut to what it can show.
pub fn color_in(c: Color, space: Space) -> Color {
    let w = rustium_css::color::Wide::from(c).convert(space);
    let v = w.v.map(|v| if v.is_nan() { 0 } else { (v.clamp(0.0, 1.0) * 255.0).round() as u8 });
    Color { r: v[0], g: v[1], b: v[2], a: c.a, exact: None }
}

/// Half-precision numbers.
pub fn to_half(v: f32) -> u16 {
    let b = v.to_bits();
    let sign = (b >> 16) as u16 & 0x8000;
    let a = v.abs();
    if a.is_nan() {
        return 0x7e00;
    }
    if a >= 65520.0 {
        return sign | 0x7c00;
    }
    if a < 6.103_515_6e-5 {
        return sign | (a * 16_777_216.0).round_ties_even() as u16;
    }
    // Rounds to even, which may carry into the exponent.
    let m = (b & 0x7fff_ffff) - 0x3800_0000;
    let (half, rest) = (m >> 13, m & 0x1fff);
    sign | (half + (rest > 0x1000 || rest == 0x1000 && half & 1 == 1) as u32) as u16
}
pub fn from_half(h: u16) -> f32 {
    let (e, m) = (h >> 10 & 31, (h & 0x3ff) as f32);
    let v = match e {
        0 => m / 16_777_216.0,
        31 if m == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        _ => (1.0 + m / 1024.0) * 2f32.powi(e as i32 - 15),
    };
    if h & 0x8000 != 0 { -v } else { v }
}

/// Straight RGBA for scripts, in eight bits or half-precision numbers, from
/// premultiplied pixels.
pub fn export(l: &[Pixel], from: Space, to: Space, half: bool) -> Vec<u8> {
    let change = Change::new(from, to);
    if !half && change.is_none() {
        return l
            .iter()
            .flat_map(|p| {
                let a = p[3] as u32;
                let f = |v: u8| if a == 0 { 0 } else { ((v as u32 * 255 + a / 2) / a).min(255) as u8 };
                [f(p[0]), f(p[1]), f(p[2]), p[3]]
            })
            .collect();
    }
    let mut out = Vec::with_capacity(l.len() * if half { 8 } else { 4 });
    for p in l {
        let v = if p[3] == 0 { [0.0; 3] } else { change.apply([p[0], p[1], p[2]].map(|c| (c as f32 / p[3] as f32).min(1.0))) };
        if half {
            for v in [v[0], v[1], v[2], p[3] as f32 / 255.0] {
                out.extend(to_half(v).to_le_bytes());
            }
        } else {
            out.extend(v.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8));
            out.push(p[3]);
        }
    }
    out
}
/// Straight eight-bit RGBA from what scripts have.
pub fn import(bytes: &[u8], from: Space, to: Space, half: bool) -> Vec<[u8; 4]> {
    let change = Change::new(from, to);
    if !half && change.is_none() {
        return bytes.as_chunks::<4>().0.to_vec();
    }
    let done = |v: [f32; 4]| {
        let c = change.apply([v[0], v[1], v[2]]);
        [c[0], c[1], c[2], v[3]].map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
    };
    if half {
        let f = |p: &[u8; 8]| std::array::from_fn(|i| from_half(u16::from_le_bytes([p[i * 2], p[i * 2 + 1]])));
        bytes.as_chunks::<8>().0.iter().map(|p| done(f(p))).collect()
    } else {
        bytes.as_chunks::<4>().0.iter().map(|p| done(p.map(|v| v as f32 / 255.0))).collect()
    }
}

/// Premultiplied colours in floating point in another space.
fn deep_to(l: &[Deep], from: Space, to: Space) -> Vec<Deep> {
    let change = Change::new(from, to);
    l.iter()
        .map(|&p| {
            if p[3] <= 0.0 || change.is_none() {
                return p;
            }
            let c = change.apply([p[0] / p[3], p[1] / p[3], p[2] / p[3]]);
            [c[0] * p[3], c[1] * p[3], c[2] * p[3], p[3]]
        })
        .collect()
}
/// The same as eight bits.
pub fn flat_in(l: &[Deep], from: Space, to: Space) -> Vec<Pixel> {
    deep_to(l, from, to).into_iter().map(flattened).collect()
}
/// All that is known of the pixels of a picture, in a space.
pub fn deep_in(b: &Bitmap, space: Space) -> Arc<Vec<Deep>> {
    let deepen = |l: &[Pixel]| l.iter().map(|p| deepened(*p)).collect::<Vec<_>>();
    match &b.wide {
        Some(Wide::Deep(s, p)) if *s == space => p.clone(),
        Some(Wide::Deep(s, p)) => Arc::new(deep_to(p, *s, space)),
        Some(Wide::Pixels(p)) => Arc::new(deep_to(&deepen(p), Space::DisplayP3, space)),
        _ => Arc::new(deep_to(&deepen(&b.pixels), Space::Srgb, space)),
    }
}
/// `export` for pixels in floating point.
pub fn export_deep(l: &[Deep], from: Space, to: Space, half: bool) -> Vec<u8> {
    let change = Change::new(from, to);
    let mut out = Vec::with_capacity(l.len() * if half { 8 } else { 4 });
    for p in l {
        let v = if p[3] <= 0.0 { [0.0; 3] } else { change.apply([p[0] / p[3], p[1] / p[3], p[2] / p[3]]) };
        for v in [v[0], v[1], v[2], p[3]] {
            if half {
                out.extend(to_half(v).to_le_bytes());
            } else {
                out.push((v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            }
        }
    }
    out
}
/// Premultiplied pixels in floating point from what scripts have.
pub fn import_deep(bytes: &[u8], from: Space, to: Space, half: bool) -> Vec<Deep> {
    let change = Change::new(from, to);
    let done = |v: Deep| {
        let (c, a) = (change.apply([v[0], v[1], v[2]]), if v[3].is_nan() { 0.0 } else { v[3].clamp(0.0, 1.0) });
        [c[0] * a, c[1] * a, c[2] * a, a].map(|v| if v.is_finite() { v } else { 0.0 })
    };
    if half {
        let f = |p: &[u8; 8]| std::array::from_fn(|i| from_half(u16::from_le_bytes([p[i * 2], p[i * 2 + 1]])));
        bytes.as_chunks::<8>().0.iter().map(|p| done(f(p))).collect()
    } else {
        bytes.as_chunks::<4>().0.iter().map(|p| done(deepened(*p))).collect()
    }
}

/// The picture with pixels as a canvas of a space needs them.
pub fn picture_in(b: &Rc<Bitmap>, space: Space) -> Rc<Bitmap> {
    if space == Space::Srgb || b.vector.is_some() {
        return b.clone();
    }
    if let Some(Wide::Deep(s, p)) = &b.wide {
        return Rc::new(Bitmap { pixels: flat_in(p, *s, space), exact: None, wide: None, ..(**b).clone() });
    }
    let (from, pixels) = match &b.wide {
        Some(Wide::Pixels(p)) => (Space::DisplayP3, &**p),
        _ => (Space::Srgb, &b.pixels),
    };
    let pixels = Change::new(from, space).pixels(pixels);
    Rc::new(Bitmap { width: b.width, height: b.height, size: b.size, pixels, vector: None, turned: b.turned, exact: None, wide: None })
}
/// A picture of pixels that are in some space.
pub fn picture_from(width: u32, height: u32, pixels: Vec<Pixel>, space: Space) -> Bitmap {
    let size = (width as f32, height as f32);
    let wide = is_wide(space).then(|| Wide::Pixels(Arc::new(Change::new(space, Space::DisplayP3).pixels(&pixels))));
    let pixels = if space == Space::Srgb { pixels } else { Change::new(space, Space::Srgb).pixels(&pixels) };
    Bitmap { width, height, size, pixels, vector: None, turned: 0, exact: None, wide }
}

/// The same from pixels in floating point.
pub fn deep_picture(width: u32, height: u32, deep: Vec<Deep>, space: Space) -> Bitmap {
    let pixels = flat_in(&deep, space, Space::Srgb);
    let wide = Some(Wide::Deep(space, Arc::new(deep)));
    Bitmap { width, height, size: (width as f32, height as f32), pixels, vector: None, turned: 0, exact: None, wide }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn red_in_other_spaces() {
        let p3 = Change::new(Space::Srgb, Space::DisplayP3).pixel([255, 0, 0, 255]);
        assert_eq!(p3, [234, 51, 35, 255]);
        let back = Change::new(Space::DisplayP3, Space::Srgb).pixel(p3);
        assert!(back[0] >= 254 && back[1] <= 1 && back[2] <= 1, "{back:?}");
    }
    #[test]
    fn halves() {
        for h in 0..=0x7bffu16 {
            assert_eq!(to_half(from_half(h)), h);
        }
        assert_eq!(to_half(-1.0), 0xbc00);
        assert_eq!(to_half(1e9), 0x7c00);
    }
}
