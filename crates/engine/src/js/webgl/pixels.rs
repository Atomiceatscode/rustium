//! The formats of WebGL's pictures: how many bytes they take, and how pixels
//! of images become them.

use rustium_js::heap::ElemType;

/// How pictures lie in the memory of a page, or in a buffer.
#[derive(Clone, Copy, Debug)]
pub(super) struct Store {
    pub align: i32,
    pub row: i32,
    pub rows: i32,
    pub skip: [i32; 3],
}
impl Default for Store {
    fn default() -> Store {
        Store { align: 4, row: 0, rows: 0, skip: [0; 3] }
    }
}

/// How many numbers each pixel of a format has.
pub(super) fn channels(format: u32) -> Option<usize> {
    Some(match format {
        // ALPHA, LUMINANCE, RED(_INTEGER), DEPTH_COMPONENT, STENCIL_INDEX
        0x1906 | 0x1909 | 0x1903 | 0x8D94 | 0x1902 | 0x1901 => 1,
        // LUMINANCE_ALPHA, RG(_INTEGER), DEPTH_STENCIL
        0x190A | 0x8227 | 0x8228 | 0x84F9 => 2,
        // RGB(_INTEGER), SRGB_EXT
        0x1907 | 0x8D98 | 0x8C40 => 3,
        // RGBA(_INTEGER), SRGB_ALPHA_EXT
        0x1908 | 0x8D99 | 0x8C42 => 4,
        _ => return None,
    })
}
/// The bytes of a number, or of a whole pixel if they are packed.
fn unit(kind: u32) -> Option<(usize, bool)> {
    Some(match kind {
        0x1400 | 0x1401 => (1, false),
        0x1402 | 0x1403 | 0x140B | 0x8D61 => (2, false),
        0x1404..=0x1406 => (4, false),
        // 4_4_4_4, 5_5_5_1, 5_6_5
        0x8033 | 0x8034 | 0x8363 => (2, true),
        // 2_10_10_10, 10F_11F_11F, 5_9_9_9, 24_8
        0x8368 | 0x8C3B | 0x8C3E | 0x84FA => (4, true),
        0x8DAD => (8, true),
        _ => return None,
    })
}
/// Bytes of a pixel, and of the numbers it is made of.
pub(super) fn pixel_size(format: u32, kind: u32) -> Option<(usize, usize)> {
    let (n, (size, packed)) = (channels(format)?, unit(kind)?);
    Some((if packed { size } else { n * size }, size))
}

/// Whether views of a type may hold pixels of a kind.
pub(super) fn fits(kind: u32, view: Option<ElemType>) -> bool {
    use ElemType::*;
    match kind {
        0x1400 => view == Some(I8),
        0x1401 => matches!(view, Some(U8 | U8Clamped)),
        0x1402 => view == Some(I16),
        0x1403 | 0x8033 | 0x8034 | 0x8363 | 0x140B | 0x8D61 => view == Some(U16),
        0x1404 => view == Some(I32),
        0x1405 | 0x8368 | 0x8C3B | 0x8C3E | 0x84FA => view == Some(U32),
        0x1406 => view == Some(F32),
        _ => false,
    }
}

impl Store {
    /// Whether what is skipped and taken stays within a row, and a layer if
    /// there are any.
    pub fn fits(&self, w: i32, h: i32, deep: bool) -> bool {
        let within = |skip: i32, n: i32, all: i32| skip as i64 + n as i64 <= if all > 0 { all } else { n } as i64;
        within(self.skip[0], w, self.row) && (!deep || within(self.skip[1], h, self.rows))
    }
    /// The bytes from one row to the next, and from one layer to the next.
    pub fn strides(&self, w: i32, h: i32, pixel: usize) -> (u64, u64) {
        let row = if self.row > 0 { self.row } else { w } as u64 * pixel as u64;
        let row = row.next_multiple_of(self.align as u64);
        (row, row * if self.rows > 0 { self.rows } else { h } as u64)
    }
    /// Where the first pixel is.
    pub fn start(&self, w: i32, h: i32, pixel: usize) -> u64 {
        let (row, layer) = self.strides(w, h, pixel);
        self.skip[0] as u64 * pixel as u64 + self.skip[1] as u64 * row + self.skip[2] as u64 * layer
    }
    /// How many bytes a picture needs, with what comes before it.
    pub fn needed(&self, w: i32, h: i32, d: i32, pixel: usize) -> u64 {
        if w <= 0 || h <= 0 || d <= 0 {
            return 0;
        }
        let (row, layer) = self.strides(w, h, pixel);
        self.start(w, h, pixel) + (d as u64 - 1) * layer + (h as u64 - 1) * row + w as u64 * pixel as u64
    }
    /// The picture without anything between its rows, upside down if asked.
    pub fn tight(&self, from: &[u8], (w, h, d): (i32, i32, i32), pixel: usize, flip: bool) -> Vec<u8> {
        let (row, layer) = self.strides(w, h, pixel);
        let (start, n) = (self.start(w, h, pixel), w as usize * pixel);
        let mut out = Vec::with_capacity(n * h as usize * d as usize);
        for z in 0..d as u64 {
            for y in 0..h as u64 {
                let y = if flip { h as u64 - 1 - y } else { y };
                let at = (start + z * layer + y * row) as usize;
                out.extend_from_slice(&from[at..at + n]);
            }
        }
        out
    }
}

/// Multiplies the colours of tight pixels by their alpha.
pub(super) fn premultiply(b: &mut [u8], format: u32, kind: u32) {
    let luminance = format == 0x190A;
    if !luminance && channels(format) != Some(4) {
        return;
    }
    match kind {
        0x1401 => {
            let n = if luminance { 2 } else { 4 };
            for p in b.chunks_exact_mut(n) {
                let a = p[n - 1] as u32;
                p[..n - 1].iter_mut().for_each(|c| *c = ((*c as u32 * a + 127) / 255) as u8);
            }
        }
        0x1406 => {
            let n = if luminance { 8 } else { 16 };
            for p in b.chunks_exact_mut(n) {
                let f = |p: &[u8], i: usize| f32::from_le_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]]);
                let a = f(p, n - 4);
                for i in (0..n - 4).step_by(4) {
                    let v = f(p, i) * a;
                    p[i..i + 4].copy_from_slice(&v.to_le_bytes());
                }
            }
        }
        0x140B | 0x8D61 => {
            use rustium_js::builtins::{f16_to_f64, f64_to_f16};
            let n = if luminance { 4 } else { 8 };
            for p in b.chunks_exact_mut(n) {
                let f = |p: &[u8], i: usize| f16_to_f64(u16::from_le_bytes([p[i], p[i + 1]]));
                let a = f(p, n - 2);
                for i in (0..n - 2).step_by(2) {
                    let v = f64_to_f16(f(p, i) * a);
                    p[i..i + 2].copy_from_slice(&v.to_le_bytes());
                }
            }
        }
        0x8033 | 0x8034 => {
            for p in b.chunks_exact_mut(2) {
                let v = u16::from_le_bytes([p[0], p[1]]);
                let v = if kind == 0x8033 {
                    let a = v & 15;
                    let m = |c: u16| (c * a + 7) / 15;
                    m(v >> 12) << 12 | m(v >> 8 & 15) << 8 | m(v >> 4 & 15) << 4 | a
                } else if v & 1 == 0 {
                    0
                } else {
                    v
                };
                p.copy_from_slice(&v.to_le_bytes());
            }
        }
        _ => {}
    }
}

/// Turns a colour of sRGB into the same one of Display P3, or back.
pub(super) fn to_wide(p: &mut [u8; 4], back: bool) {
    const TO: [[f32; 3]; 3] = [[0.822462, 0.177538, 0.0], [0.0331942, 0.9668058, 0.0], [0.0170826, 0.0723974, 0.91052]];
    const FROM: [[f32; 3]; 3] = [[1.2249402, -0.2249402, 0.0], [-0.0420569, 1.0420569, 0.0], [-0.0196376, -0.0786361, 1.0982736]];
    if p[0] == p[1] && p[1] == p[2] {
        return;
    }
    let c = [p[0], p[1], p[2]].map(|c| {
        let c = c as f32 / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    });
    for (to, m) in p.iter_mut().zip(if back { FROM } else { TO }) {
        let v = (m[0] * c[0] + m[1] * c[1] + m[2] * c[2]).clamp(0.0, 1.0);
        let v = if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
        *to = (v * 255.0).round() as u8;
    }
}

/// Makes pixels with four bytes, whose colours are not multiplied by alpha,
/// into those of another format.
pub(super) fn from_rgba(rgba: impl Iterator<Item = [u8; 4]>, count: usize, format: u32, kind: u32) -> Vec<u8> {
    use rustium_js::builtins::f64_to_f16;
    let size = pixel_size(format, kind).map_or(4, |p| p.0);
    let mut out = Vec::with_capacity(count * size);
    let pick = |p: [u8; 4]| -> ([u8; 4], usize) {
        match format {
            0x1906 => ([p[3], 0, 0, 0], 1),
            0x190A => ([p[0], p[3], 0, 0], 2),
            _ => (p, channels(format).unwrap_or(4)),
        }
    };
    let small = |v: f64, bits: i32| -> u32 {
        // An unsigned float with five bits of exponent.
        (f64_to_f16(v) as u32) >> (10 - bits)
    };
    for p in rgba {
        let (q, n) = pick(p);
        match kind {
            0x1406 => q[..n].iter().for_each(|&c| out.extend_from_slice(&(c as f32 / 255.0).to_le_bytes())),
            0x140B | 0x8D61 => q[..n].iter().for_each(|&c| out.extend_from_slice(&f64_to_f16(c as f64 / 255.0).to_le_bytes())),
            0x8363 => out.extend_from_slice(&((p[0] as u16 >> 3) << 11 | (p[1] as u16 >> 2) << 5 | p[2] as u16 >> 3).to_le_bytes()),
            0x8033 => {
                let c = |i: usize| p[i] as u16 >> 4;
                out.extend_from_slice(&(c(0) << 12 | c(1) << 8 | c(2) << 4 | c(3)).to_le_bytes());
            }
            0x8034 => {
                let c = |i: usize| p[i] as u16 >> 3;
                out.extend_from_slice(&(c(0) << 11 | c(1) << 6 | c(2) << 1 | p[3] as u16 >> 7).to_le_bytes());
            }
            0x8368 => {
                let c = |i: usize| (p[i] as u32 * 1023 + 127) / 255;
                out.extend_from_slice(&(c(0) | c(1) << 10 | c(2) << 20 | (p[3] as u32 >> 6) << 30).to_le_bytes());
            }
            0x8C3B => {
                let c = |i: usize| p[i] as f64 / 255.0;
                out.extend_from_slice(&(small(c(0), 6) | small(c(1), 6) << 11 | small(c(2), 5) << 22).to_le_bytes());
            }
            0x8C3E => {
                let c = [p[0], p[1], p[2]].map(|c| c as f64 / 255.0);
                let top = c[0].max(c[1]).max(c[2]);
                // Nine bits for each colour, with one exponent for all.
                let mut e = (top.max(2f64.powi(-16)).log2().floor() as i32 + 16).clamp(0, 31);
                if (top / 2f64.powi(e - 24)).round() >= 512.0 {
                    e += 1;
                }
                let m = c.map(|c| (c / 2f64.powi(e - 24)).round() as u32);
                out.extend_from_slice(&(m[0] | m[1] << 9 | m[2] << 18 | (e as u32) << 27).to_le_bytes());
            }
            0x1402 | 0x1403 => q[..n].iter().for_each(|&c| out.extend_from_slice(&(c as u16).to_le_bytes())),
            0x1404 | 0x1405 => q[..n].iter().for_each(|&c| out.extend_from_slice(&(c as u32).to_le_bytes())),
            _ => out.extend_from_slice(&q[..n]),
        }
    }
    out
}

/// Format and type that go with a sized format, for filling it with zeros.
pub(super) fn plain_format(inner: u32) -> (u32, u32) {
    match inner {
        0x8229 | 0x822A | 0x8F94 | 0x8F98 => (0x1903, 0x1401),
        0x822D | 0x822E => (0x1903, 0x1406),
        0x8231..=0x8236 => (0x8D94, if inner % 2 == 1 { 0x1404 } else { 0x1405 }),
        0x822B | 0x822C | 0x8F95 | 0x8F99 => (0x8227, 0x1401),
        0x822F | 0x8230 => (0x8227, 0x1406),
        0x8237..=0x823C => (0x8228, if inner % 2 == 1 { 0x1404 } else { 0x1405 }),
        0x8051 | 0x8C41 | 0x8D62 | 0x8F96 | 0x8054 | 0x8F9A => (0x1907, 0x1401),
        0x8C3A | 0x8C3D | 0x881B | 0x8815 => (0x1907, 0x1406),
        0x8D71 | 0x8D77 | 0x8D83 | 0x8D89 | 0x8D8F | 0x8D7D => (0x8D98, if matches!(inner, 0x8D8F | 0x8D83 | 0x8D89) { 0x1404 } else { 0x1405 }),
        0x8D7C | 0x8D8E | 0x8D76 | 0x8D88 | 0x8D70 | 0x8D82 | 0x906F => {
            (0x8D99, if matches!(inner, 0x8D8E | 0x8D88 | 0x8D82) { 0x1404 } else { 0x1405 })
        }
        0x881A | 0x8814 => (0x1908, 0x1406),
        0x81A5 | 0x81A6 | 0x1902 => (0x1902, 0x1405),
        0x8CAC => (0x1902, 0x1406),
        0x88F0 | 0x84F9 => (0x84F9, 0x84FA),
        0x8CAD => (0x84F9, 0x8DAD),
        _ => (0x1908, 0x1401),
    }
}
