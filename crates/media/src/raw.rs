//! Pictures as decoders and pages have them: in planes of brightness and
//! colour, or of red, green and blue.

use crate::Planes;
use rustium_paint::Bitmap;
use std::sync::{Arc, Mutex};

/// How the pixels of a picture are written down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub kind: Kind,
    /// 8, 10 or 12 for each sample; more than 8 take two bytes.
    pub bits: u8,
    pub alpha: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Three planes. How much smaller those with the colours are, as shifts.
    Planar(u8, u8),
    /// Two planes, where the second has both colours in turn.
    Pairs,
    /// One plane of four bytes a pixel, with red or blue first.
    Rgb { blue_first: bool },
}
impl Layout {
    pub fn new(name: &str) -> Option<Layout> {
        let l = |kind, bits, alpha| Some(Layout { kind, bits, alpha });
        match name {
            "NV12" => return l(Kind::Pairs, 8, false),
            "RGBA" | "RGBX" => return l(Kind::Rgb { blue_first: false }, 8, name == "RGBA"),
            "BGRA" | "BGRX" => return l(Kind::Rgb { blue_first: true }, 8, name == "BGRA"),
            _ => {}
        }
        let (kind, rest) = name.split_at_checked(4)?;
        let kind = match kind {
            "I420" => Kind::Planar(1, 1),
            "I422" => Kind::Planar(1, 0),
            "I444" => Kind::Planar(0, 0),
            _ => return None,
        };
        let (alpha, rest) = rest.strip_prefix('A').map_or((false, rest), |r| (true, r));
        match rest {
            "" => l(kind, 8, alpha),
            "P10" => l(kind, 10, alpha),
            "P12" => l(kind, 12, alpha),
            _ => None,
        }
    }
    /// The name that pages know it by.
    pub fn name(&self) -> String {
        let bits = if self.bits > 8 { format!("P{}", self.bits) } else { String::new() };
        let a = if self.alpha { "A" } else { "" };
        match self.kind {
            Kind::Pairs => "NV12".into(),
            Kind::Rgb { blue_first } => format!("{}{}", if blue_first { "BGR" } else { "RGB" }, if self.alpha { "A" } else { "X" }),
            Kind::Planar(0, 0) => format!("I444{a}{bits}"),
            Kind::Planar(_, 0) => format!("I422{a}{bits}"),
            Kind::Planar(..) => format!("I420{a}{bits}"),
        }
    }
    pub fn is_rgb(&self) -> bool {
        matches!(self.kind, Kind::Rgb { .. })
    }
}

/// Which weights brightness is made with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weights {
    Bt601,
    Bt709,
    Bt2020,
}
impl Weights {
    pub fn of(self) -> (f64, f64) {
        match self {
            Weights::Bt601 => (0.299, 0.114),
            Weights::Bt709 => (0.2126, 0.0722),
            Weights::Bt2020 => (0.2627, 0.0593),
        }
    }
}

/// The numbers of ITU-T H.273 for which red, green and blue are meant, how
/// bright each value is, and the weights. 2 is for what nobody said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Codes {
    pub primaries: u8,
    pub transfer: u8,
    pub matrix: u8,
}
impl Default for Codes {
    fn default() -> Codes {
        Codes { primaries: 2, transfer: 2, matrix: 2 }
    }
}
impl Codes {
    /// What was meant if some of it is not said: old weights are of television,
    /// which had colours of its own.
    fn guessed(self, weights: Weights) -> Codes {
        Codes { primaries: if self.primaries == 2 && weights == Weights::Bt601 { 6 } else { self.primaries }, ..self }
    }
    /// What turns colours of other spaces and with a high range into those of
    /// sRGB, if that is needed. What does not fit is cut off.
    pub(crate) fn plain(&self) -> Option<Arc<Plain>> {
        let to = match self.primaries {
            5 => [[1.0440, -0.0440, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0118, 0.9882]],
            // Those of old television (6 and 7) are close enough to sRGB's that
            // Chrome shows them as they are.
            9 => [[1.6605, -0.5876, -0.0728], [-0.1246, 1.1329, -0.0083], [-0.0182, -0.1006, 1.1187]],
            12 => [[1.2249, -0.2247, 0.0], [-0.0420, 1.0419, 0.0], [-0.0197, -0.0786, 1.0979]],
            _ if matches!(self.transfer, 16 | 18) => [[1.0f32, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            _ => return None,
        };
        // Videos have many pictures of the same kind.
        static LAST: Mutex<Option<((u8, u8), Arc<Plain>)>> = Mutex::new(None);
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, p)) = last.as_ref().filter(|l| l.0 == (self.primaries, self.transfer)) {
            return Some(p.clone());
        }
        let light = |v: f32| match self.transfer {
            // White on paper has 203 candelas (ITU-R BT.2408).
            16 => {
                let p = v.powf(1.0 / 78.84375);
                ((p - 0.8359375).max(0.0) / (18.8515625 - 18.6875 * p)).powf(1.0 / 0.1593017578125) * 10000.0 / 203.0
            }
            18 => (if v <= 0.5 { v * v / 3.0 } else { (((v - 0.55991073) / 0.17883277).exp() + 0.28466892) / 12.0 }) / 0.265,
            8 => v,
            _ if v <= 0.04045 => v / 12.92,
            _ => ((v + 0.055) / 1.055).powf(2.4),
        };
        let from: Vec<f32> = (0..256).map(|i| light(i as f32 / 255.0)).collect();
        let back: Vec<u8> = (0..4096)
            .map(|i| {
                let v = i as f32 / 4095.0;
                ((if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }) * 255.0).round() as u8
            })
            .collect();
        let p = Arc::new(Plain { from, to, back });
        *last = Some(((self.primaries, self.transfer), p.clone()));
        Some(p)
    }
}
/// Goes from the values of one colour space to light, from there to that of
/// the primaries of sRGB, and to its values.
pub(crate) struct Plain {
    from: Vec<f32>,
    to: [[f32; 3]; 3],
    back: Vec<u8>,
}
impl Plain {
    pub(crate) fn apply(&self, pixels: &mut [[u8; 4]]) {
        let Plain { from, to, back } = self;
        // Neighbours are often the same.
        let mut last = ([0u8; 3], [0u8; 3]);
        for p in pixels {
            let now = [p[0], p[1], p[2]];
            if now == last.0 {
                p[..3].copy_from_slice(&last.1);
                continue;
            }
            let l = [from[p[0] as usize], from[p[1] as usize], from[p[2] as usize]];
            for (v, m) in p.iter_mut().zip(to) {
                let x = m[0] * l[0] + m[1] * l[1] + m[2] * l[2];
                *v = back[(x.clamp(0.0, 1.0) * 4095.0).round() as usize];
            }
            last = (now, [p[0], p[1], p[2]]);
        }
    }
}

/// A picture and where everything is in its bytes.
#[derive(Clone, Debug)]
pub struct Raw<B = Vec<u8>> {
    pub layout: Layout,
    pub size: (usize, usize),
    /// Where each plane begins and how far it is from row to row.
    pub planes: Vec<(usize, usize)>,
    pub bytes: B,
    pub weights: Weights,
    pub full: bool,
    pub codes: Codes,
}
impl<B: AsRef<[u8]>> Raw<B> {
    /// A part of it in red, green, blue and alpha. Nothing if there are too
    /// few bytes.
    pub fn rgba(&self, (x0, y0, w, h): (usize, usize, usize, usize)) -> Option<Vec<[u8; 4]>> {
        let all = self.bytes.as_ref();
        let wide = if self.layout.bits > 8 { 2 } else { 1 };
        let row = |plane: usize, y: usize, bytes: usize| {
            let &(at, stride) = self.planes.get(plane)?;
            all.get(at.checked_add(y.checked_mul(stride)?)?..)?.get(..bytes)
        };
        let mut out = Vec::with_capacity(w.checked_mul(h)?);
        if x0 + w > self.size.0 || y0 + h > self.size.1 {
            return None;
        }
        if let Kind::Rgb { blue_first } = self.layout.kind {
            for y in y0..y0 + h {
                let r = &row(0, y, (x0 + w) * 4)?[x0 * 4..];
                out.extend(r.chunks_exact(4).map(|p| {
                    let a = if self.layout.alpha { p[3] } else { 255 };
                    if blue_first { [p[2], p[1], p[0], a] } else { [p[0], p[1], p[2], a] }
                }));
            }
            if let Some(p) = self.codes.plain() {
                p.apply(&mut out);
            }
            return Some(out);
        }
        let (kr, kb) = self.weights.of();
        let kg = 1.0 - kr - kb;
        let top = (1u32 << self.layout.bits) as f64;
        let (black, ys, cs) = if self.full { (0.0, 255.0 / (top - 1.0), 255.0 / (top - 1.0)) } else { (top / 16.0, 255.0 * 256.0 / (219.0 * top), 255.0 * 256.0 / (224.0 * top)) };
        let fix = |v: f64| (v * 65536.0).round() as i64;
        let (black, half, ky) = (black as i64, (top / 2.0) as i64, fix(ys));
        let (rv, gu) = (fix(2.0 * (1.0 - kr) * cs), fix(2.0 * (1.0 - kb) * kb / kg * cs));
        let (gv, bu) = (fix(2.0 * (1.0 - kr) * kr / kg * cs), fix(2.0 * (1.0 - kb) * cs));
        let (sx, sy) = match self.layout.kind {
            Kind::Planar(x, y) => (x as usize, y as usize),
            _ => (1, 1),
        };
        let pairs = self.layout.kind == Kind::Pairs;
        let cw = (x0 + w).div_ceil(1 << sx);
        let get = |r: &[u8], i: usize| if wide == 2 { u16::from_le_bytes([r[i * 2], r[i * 2 + 1]]) as i64 } else { r[i] as i64 };
        for y in y0..y0 + h {
            let bright = row(0, y, (x0 + w) * wide)?;
            let first = row(1, y >> sy, if pairs { cw * 2 } else { cw * wide })?;
            let second = if pairs { first } else { row(2, y >> sy, cw * wide)? };
            let alpha = if self.layout.alpha { Some(row(3, y, (x0 + w) * wide)?) } else { None };
            for x in x0..x0 + w {
                let c = x >> sx;
                let (u, v) = if pairs { (first[c * 2] as i64, first[c * 2 + 1] as i64) } else { (get(first, c), get(second, c)) };
                let (l, u, v) = ((get(bright, x) - black) * ky + 32768, u - half, v - half);
                let to = |v: i64| ((l + v) >> 16).clamp(0, 255) as u8;
                let a = alpha.map_or(255, |a| (get(a, x) >> (self.layout.bits - 8)).min(255) as u8);
                out.push([to(rv * v), to(-gu * u - gv * v), to(bu * u), a]);
            }
        }
        if let Some(p) = self.codes.guessed(self.weights).plain() {
            p.apply(&mut out);
        }
        Some(out)
    }

    /// A part of it for an encoder, brought to a size. It says which weights
    /// were used. With `dense` colours are there for each pixel.
    pub fn encodable(&self, part: (usize, usize, usize, usize), size: (u32, u32), dense: bool) -> Option<(Planes, Weights)> {
        let (x0, y0, w, h) = part;
        let same = (w, h) == (size.0 as usize, size.1 as usize);
        let small = !dense && self.layout.kind == Kind::Pairs || !dense && self.layout.kind == Kind::Planar(1, 1);
        if same && small && self.layout.bits == 8 && !self.full && x0 % 2 == 0 && y0 % 2 == 0 && !self.layout.is_rgb() {
            let all = self.bytes.as_ref();
            let plane = |i: usize, x: usize, y: usize, w: usize, h: usize| {
                let &(at, stride) = self.planes.get(i)?;
                let mut out = Vec::with_capacity(w * h);
                for r in y..y + h {
                    out.extend_from_slice(all.get(at + r * stride + x..)?.get(..w)?);
                }
                Some(out)
            };
            let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
            let y = plane(0, x0, y0, w, h)?;
            let (u, v) = if self.layout.kind == Kind::Pairs {
                let both = plane(1, x0, y0 / 2, cw * 2, ch)?;
                (both.iter().step_by(2).copied().collect(), both.iter().skip(1).step_by(2).copied().collect())
            } else {
                (plane(1, x0 / 2, y0 / 2, cw, ch)?, plane(2, x0 / 2, y0 / 2, cw, ch)?)
            };
            return Some((Planes { size, y, u, v, srgb: false }, self.weights));
        }
        let mut pixels = self.rgba(part)?;
        for p in &mut pixels {
            // What shows through is black.
            let a = p[3] as u32;
            if a < 255 {
                *p = [(p[0] as u32 * a / 255) as u8, (p[1] as u32 * a / 255) as u8, (p[2] as u32 * a / 255) as u8, 255];
            }
        }
        let b = Bitmap { width: w as u32, height: h as u32, size: (w as f32, h as f32), pixels, vector: None, turned: 0, exact: None, wide: None };
        let b = if same { b } else { b.scaled(size.0, size.1) };
        let weights = if self.layout.is_rgb() { Weights::Bt709 } else { self.weights };
        let mut p = if dense { Planes::dense(&b, size, weights.of()) } else { Planes::new(&b, size, weights.of()) };
        p.srgb = self.layout.is_rgb();
        Some((p, weights))
    }
}

impl Raw {
    /// The same without the picture itself.
    pub fn clone_head(&self) -> Raw {
        Raw { bytes: Vec::new(), planes: Vec::new(), ..*self }
    }
    /// Learns what its colours mean. Those that are red, green and blue in
    /// planes become one plane.
    pub fn with_codes(mut self, codes: Codes) -> Raw {
        self.codes = codes;
        self.weights = match codes.matrix {
            5 | 6 => Weights::Bt601,
            9 | 10 => Weights::Bt2020,
            2 => self.weights,
            _ => Weights::Bt709,
        };
        if codes.matrix != 0 || self.layout.kind != Kind::Planar(0, 0) {
            return self;
        }
        let (w, h) = self.size;
        let (bits, wide) = (self.layout.bits, if self.layout.bits > 8 { 2 } else { 1 });
        let get = |plane: usize, x: usize, y: usize| {
            let at = self.planes[plane].0 + y * self.planes[plane].1 + x * wide;
            let b = &self.bytes;
            if wide == 1 { b[at] } else { (u16::from_le_bytes([b[at], b[at + 1]]) >> (bits - 8)) as u8 }
        };
        let bytes = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).flat_map(|(x, y)| [get(2, x, y), get(0, x, y), get(1, x, y), if self.layout.alpha { get(3, x, y) } else { 255 }]).collect();
        Raw { layout: Layout { kind: Kind::Rgb { blue_first: false }, bits: 8, alpha: self.layout.alpha }, planes: vec![(0, w * 4)], bytes, full: true, ..self }
    }
}

/// A picture as files have it that keep only a quarter of the colours.
pub fn squeezed(pixels: &[[u8; 4]], (w, h): (usize, usize), full: bool) -> Raw {
    let (kr, kb) = Weights::Bt601.of();
    let kg = 1.0 - kr - kb;
    let (black, ys, cs) = if full { (0.0, 1.0, 1.0) } else { (16.0, 219.0 / 255.0, 224.0 / 255.0) };
    let bright = |p: &[f64; 3]| kr * p[0] + kg * p[1] + kb * p[2];
    let mut bytes: Vec<u8> = pixels.iter().map(|p| (bright(&[p[0] as f64, p[1] as f64, p[2] as f64]) * ys + black).round() as u8).collect();
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let mut other = Vec::with_capacity(cw * ch);
    for y in 0..ch {
        for x in 0..cw {
            let mut s = [0.0; 3];
            for (a, b) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let p = pixels[(y * 2 + b).min(h - 1) * w + (x * 2 + a).min(w - 1)];
                (0..3).for_each(|i| s[i] += p[i] as f64 / 4.0);
            }
            let l = bright(&s);
            bytes.push(((s[2] - l) / (2.0 - 2.0 * kb) * cs + 128.0).round() as u8);
            other.push(((s[0] - l) / (2.0 - 2.0 * kr) * cs + 128.0).round() as u8);
        }
    }
    bytes.extend(other);
    let codes = Codes { primaries: 1, transfer: 13, matrix: 6 };
    Raw { layout: Layout { kind: Kind::Planar(1, 1), bits: 8, alpha: false }, size: (w, h), planes: vec![(0, w), (w * h, cw), (w * h + cw * ch, cw)], bytes, weights: Weights::Bt601, full, codes }
}

/// Turns and mirrors a picture.
pub fn turned(pixels: Vec<[u8; 4]>, (w, h): (usize, usize), quarters: u32, flip: bool) -> (Vec<[u8; 4]>, (usize, usize)) {
    if quarters % 4 == 0 && !flip {
        return (pixels, (w, h));
    }
    let (ow, oh) = if quarters % 2 == 1 { (h, w) } else { (w, h) };
    let mut out = Vec::with_capacity(pixels.len());
    for y in 0..oh {
        for x in 0..ow {
            let x = if flip { ow - 1 - x } else { x };
            let (fx, fy) = match quarters % 4 {
                0 => (x, y),
                1 => (y, h - 1 - x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (w - 1 - y, x),
            };
            out.push(pixels[fy * w + fx]);
        }
    }
    (out, (ow, oh))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_survive() {
        let p = [50u8, 100, 150, 255];
        let raw = Raw { layout: Layout::new("RGBA").unwrap(), size: (4, 4), planes: vec![(0, 16)], bytes: p.repeat(16), weights: Weights::Bt709, full: true, codes: Codes::default() };
        let (planes, weights) = raw.encodable((0, 0, 4, 4), (4, 4), false).unwrap();
        let bytes = [planes.y, planes.u, planes.v].concat();
        let back = Raw { layout: Layout::new("I420").unwrap(), size: (4, 4), planes: vec![(0, 4), (16, 2), (20, 2)], bytes, weights, full: false, codes: Codes::default() };
        for q in back.rgba((0, 0, 4, 4)).unwrap() {
            assert!(q.iter().zip(&p).all(|(a, b)| a.abs_diff(*b) <= 2), "{q:?}");
        }
    }
    #[test]
    fn turns() {
        let l = |s: &str| s.bytes().map(|b| [b, 0, 0, 0]).collect::<Vec<_>>();
        assert_eq!(turned(l("abcdef"), (3, 2), 1, false), (l("daebfc"), (2, 3)));
        assert_eq!(turned(l("abcdef"), (3, 2), 3, false), (l("cfbead"), (2, 3)));
        assert_eq!(turned(l("abcdef"), (3, 2), 0, true), (l("cbafed"), (3, 2)));
    }
}
