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
