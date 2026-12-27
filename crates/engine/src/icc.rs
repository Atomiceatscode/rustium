//! Colour profiles in pictures (ICC.1), as far as they are made of a curve
//! for each colour and a matrix, which is what files for screens have.

use rustium_css::gradient::Space;
use rustium_paint::spaces::{from_light, level, matrix, times, M};

enum Curve {
    Gamma(f32),
    Table(Vec<u16>),
    /// Numbers g, a, b, c, d, e and f of the general form.
    Parts([f32; 7]),
}
impl Curve {
    fn read(b: &[u8]) -> Option<Curve> {
        let word = |i: usize| Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?));
        let half = |i: usize| Some(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?));
        match b.get(..4)? {
            b"curv" => Some(match word(8)? {
                0 => Curve::Gamma(1.0),
                1 => Curve::Gamma(half(12)? as f32 / 256.0),
                n => Curve::Table((0..n.min(1 << 16) as usize).map(|i| half(12 + i * 2)).collect::<Option<_>>()?),
            }),
            b"para" => {
                let v = |i: usize| Some(word(12 + i * 4)? as i32 as f32 / 65536.0);
                let g = v(0)?;
                Some(match half(8)? {
                    0 => Curve::Gamma(g),
                    1 => Curve::Parts([g, v(1)?, v(2)?, 0.0, -v(2)? / v(1)?, 0.0, 0.0]),
                    2 => Curve::Parts([g, v(1)?, v(2)?, 0.0, -v(2)? / v(1)?, v(3)?, v(3)?]),
                    3 => Curve::Parts([g, v(1)?, v(2)?, v(3)?, v(4)?, 0.0, 0.0]),
                    4 => Curve::Parts([g, v(1)?, v(2)?, v(3)?, v(4)?, v(5)?, v(6)?]),
                    _ => return None,
                })
            }
            _ => None,
        }
    }
    fn at(&self, x: f32) -> f32 {
        match self {
            Curve::Gamma(g) => x.powf(*g),
            Curve::Table(t) => {
                let p = x * (t.len() - 1) as f32;
                let i = (p as usize).min(t.len() - 2);
                let (a, b) = (t[i] as f32, t[i + 1] as f32);
                (a + (b - a) * (p - i as f32)) / 65535.0
            }
            Curve::Parts([g, a, b, c, d, e, f]) => if x >= *d { (a * x + b).max(0.0).powf(*g) + e } else { c * x + f },
        }
    }
}

pub struct Profile {
    curves: [[f32; 256]; 3],
    /// From light to XYZ with the white of D50.
    m: M,
}
impl Profile {
    pub fn read(b: &[u8]) -> Option<Profile> {
        if b.get(16..20)? != b"RGB " || b.get(20..24)? != b"XYZ " {
            return None;
        }
        let word = |i: usize| Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?));
        let tag = |name: &[u8; 4]| {
            (0..word(128)?.min(200) as usize).map(|i| 132 + i * 12).find(|i| b.get(*i..i + 4) == Some(name)).and_then(|i| {
                let at = word(i + 4)? as usize;
                b.get(at..at.checked_add(word(i + 8)? as usize)?)
            })
        };
        let curve = |name| {
            let c = Curve::read(tag(name)?)?;
            Some(std::array::from_fn(|i| c.at(i as f32 / 255.0).clamp(0.0, 1.0)))
        };
        let column = |name| {
            let t = tag(name)?;
            let v = |i: usize| Some(i32::from_be_bytes(t.get(8 + i * 4..12 + i * 4)?.try_into().ok()?) as f32 / 65536.0);
            Some([v(0)?, v(1)?, v(2)?])
        };
        let c = [column(b"rXYZ")?, column(b"gXYZ")?, column(b"bXYZ")?];
        let m = std::array::from_fn(|i| std::array::from_fn(|j| c[j][i]));
        Some(Profile { curves: [curve(b"rTRC")?, curve(b"gTRC")?, curve(b"bTRC")?], m })
    }

    fn all(&self, to: Space) -> M {
        let light = if to == Space::DisplayP3 { Space::DisplayP3Linear } else { Space::SrgbLinear };
        let last = matrix(Space::XyzD50, light);
        std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| last[i][k] * self.m[k][j]).sum()))
    }
    fn apply(&self, m: &M, p: [u8; 3]) -> [f32; 3] {
        times(m, std::array::from_fn(|i| self.curves[i][p[i] as usize]))
    }
    /// Whether it does what sRGB does, as most profiles in files do.
    pub fn is_plain(&self) -> bool {
        let m = self.all(Space::Srgb);
        const TRIES: [[u8; 3]; 9] =
            [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255; 3], [128; 3], [40; 3], [200, 100, 50], [30, 90, 180], [90, 200, 60]];
        TRIES.iter().all(|p| {
            let v = self.apply(&m, *p);
            (0..3).all(|i| (from_light(v[i]) * 255.0 - p[i] as f32).abs() < 2.5)
        })
    }
    /// Changes straight RGBA bytes to a space.
    pub fn convert(&self, rgba: &mut [u8], to: Space) {
        let m = self.all(to);
        let mut last = ([0u8; 3], None);
        for p in rgba.as_chunks_mut::<4>().0 {
            let from = [p[0], p[1], p[2]];
            let v = match last {
                (l, Some(v)) if l == from => v,
                _ => self.apply(&m, from).map(level),
            };
            last = (from, Some(v));
            p[..3].copy_from_slice(&v);
        }
    }
}

/// A profile for printing: a table from amounts of four inks to Lab.
pub struct Inks {
    before: Vec<Vec<f32>>,
    /// How many points the table has in each direction.
    points: usize,
    table: Vec<f32>,
    after: Vec<Vec<f32>>,
    /// Whether the numbers have 16 bits, for which Lab is written differently.
    wide: bool,
}
impl Inks {
    pub fn read(b: &[u8]) -> Option<Inks> {
        if b.get(16..20)? != b"CMYK" || b.get(20..24)? != b"Lab " {
            return None;
        }
        let word = |i: usize| Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize);
        let i = (0..word(128)?.min(200)).map(|i| 132 + i * 12).find(|i| b.get(*i..i + 4) == Some(b"A2B0"))?;
        let t = b.get(word(i + 4)?..)?;
        let wide = match t.get(..4)? {
            b"mft1" => false,
            b"mft2" => true,
            _ => return None,
        };
        let half = |i: usize| Some(u16::from_be_bytes(t.get(i..i + 2)?.try_into().ok()?) as usize);
        let points = *t.get(10)? as usize;
        if t.get(8..10)? != [4, 3] || points < 2 {
            return None;
        }
        let (sizes, mut at): ([usize; 2], usize) = if wide { ([half(48)?, half(50)?], 52) } else { ([256; 2], 48) };
        if sizes.iter().any(|n| !(2..=4096).contains(n)) {
            return None;
        }
        let mut take = |n: usize| -> Option<Vec<f32>> {
            let long = if wide { n * 2 } else { n };
            let part = t.get(at..at.checked_add(long)?)?;
            at += long;
            Some(if wide {
                part.as_chunks::<2>().0.iter().map(|b| u16::from_be_bytes(*b) as f32 / 65535.0).collect()
            } else {
                part.iter().map(|b| *b as f32 / 255.0).collect()
            })
        };
        let before = (0..4).map(|_| take(sizes[0])).collect::<Option<_>>()?;
        let table = take(points.pow(4) * 3)?;
        let after = (0..3).map(|_| take(sizes[1])).collect::<Option<_>>()?;
        Some(Inks { before, points, table, after, wide })
    }
    /// The Lab colour of amounts from 0 to 1.
    fn lab(&self, inks: [f32; 4]) -> [f32; 3] {
        let within = |t: &[f32], x: f32| {
            let p = x.clamp(0.0, 1.0) * (t.len() - 1) as f32;
            let i = (p as usize).min(t.len() - 2);
            t[i] + (t[i + 1] - t[i]) * (p - i as f32)
        };
        let mut spots = [(0usize, 0.0f32); 16];
        spots[0].1 = 1.0;
        let mut n = 1;
        for (k, ink) in inks.into_iter().enumerate() {
            let p = within(&self.before[k], ink) * (self.points - 1) as f32;
            let i = (p as usize).min(self.points - 2);
            for s in 0..n {
                let (at, part) = spots[s];
                spots[s + n] = ((at * self.points) + i + 1, part * (p - i as f32));
                spots[s] = (at * self.points + i, part * (1.0 - (p - i as f32)));
            }
            n *= 2;
        }
        let v: [f32; 3] = std::array::from_fn(|c| {
            within(&self.after[c], spots.iter().filter(|s| s.1 > 0.0).map(|s| self.table[s.0 * 3 + c] * s.1).sum())
        });
        if self.wide {
            [v[0] * 100.0 * 65535.0 / 65280.0, v[1] * 65535.0 / 256.0 - 128.0, v[2] * 65535.0 / 256.0 - 128.0]
        } else {
            [v[0] * 100.0, v[1] * 255.0 - 128.0, v[2] * 255.0 - 128.0]
        }
    }
    /// The colours of what a JPEG file has, where 255 stands for no ink.
    pub fn convert(&self, cmyk: &[u8], to: Space) -> Vec<u8> {
        let light = if to == Space::DisplayP3 { Space::DisplayP3Linear } else { Space::SrgbLinear };
        let m = matrix(Space::XyzD50, light);
        let mut last = ([255u8; 4], None);
        let mut out = Vec::with_capacity(cmyk.len());
        for p in cmyk.as_chunks::<4>().0 {
            let v = match last {
                (l, Some(v)) if l == *p => v,
                _ => {
                    let [l, a, b] = self.lab(p.map(|v| 1.0 - v as f32 / 255.0));
                    let y = (l + 16.0) / 116.0;
                    let back = |t: f32| if t > 6.0 / 29.0 { t * t * t } else { (t - 4.0 / 29.0) * 108.0 / 841.0 };
                    times(&m, [back(y + a / 500.0) * 0.9642, back(y), back(y - b / 200.0) * 0.8249]).map(level)
                }
            };
            last = (*p, Some(v));
            out.extend([v[0], v[1], v[2], 255]);
        }
        out
    }
}

/// A profile for files with the colours of Display P3.
pub fn display_p3() -> Vec<u8> {
    let fixed = |v: f32| ((v * 65536.0).round() as i32).to_be_bytes();
    let xyz = |v: [f32; 3]| [b"XYZ \0\0\0\0".to_vec(), v.map(fixed).concat()].concat();
    let text = |s: &str| {
        let wide: Vec<u8> = s.encode_utf16().flat_map(u16::to_be_bytes).collect();
        let mut o = b"mluc\0\0\0\0\0\0\0\x01\0\0\0\x0cenUS".to_vec();
        o.extend((wide.len() as u32).to_be_bytes());
        o.extend(28u32.to_be_bytes());
        o.extend(wide);
        o
    };
    let m = matrix(Space::DisplayP3Linear, Space::XyzD50);
    let column = |j: usize| xyz([m[0][j], m[1][j], m[2][j]]);
    let curve = [b"para\0\0\0\0\0\x03\0\0".to_vec(), [2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045].map(fixed).concat()].concat();
    let tags: [(&[u8; 4], Vec<u8>); 9] = [
        (b"desc", text("Display P3")),
        (b"cprt", text("No copyright, use freely")),
        (b"wtpt", xyz([0.9642, 1.0, 0.8249])),
        (b"rXYZ", column(0)),
        (b"gXYZ", column(1)),
        (b"bXYZ", column(2)),
        (b"rTRC", curve.clone()),
        (b"gTRC", curve.clone()),
        (b"bTRC", curve),
    ];
    let mut head = vec![0; 128];
    head[8..12].copy_from_slice(&[4, 0x30, 0, 0]);
    head[12..24].copy_from_slice(b"mntrRGB XYZ ");
    head[24..36].copy_from_slice(&[7, 0xea, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0]);
    head[36..40].copy_from_slice(b"acsp");
    head[68..80].copy_from_slice(&xyz([0.9642, 1.0, 0.8249])[8..]);
    head.extend((tags.len() as u32).to_be_bytes());
    let (mut at, mut body) = (132 + tags.len() * 12, Vec::new());
    for (name, mut data) in tags {
        head.extend(name);
        head.extend((at as u32).to_be_bytes());
        head.extend((data.len() as u32).to_be_bytes());
        data.resize(data.len().next_multiple_of(4), 0);
        at += data.len();
        body.extend(data);
    }
    head.extend(body);
    let size = head.len() as u32;
    head[..4].copy_from_slice(&size.to_be_bytes());
    head
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustium_paint::spaces::to_light;

    #[test]
    fn own_profile() {
        let p = Profile::read(&display_p3()).unwrap();
        assert!(!p.is_plain());
        let mut b = [255, 0, 0, 255, 187, 0, 0, 9, 128, 128, 128, 255];
        let mut same = b;
        p.convert(&mut same, Space::DisplayP3);
        assert!(same.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 2), "{same:?}");
        p.convert(&mut b, Space::Srgb);
        assert_eq!(b, [255, 0, 0, 255, 205, 0, 0, 9, 128, 128, 128, 255]);
        assert!((to_light(0.5) - 0.2140).abs() < 0.001);
    }
}
