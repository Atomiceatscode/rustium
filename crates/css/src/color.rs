//! Colours (CSS Color Module Levels 4 and 5): their spaces, the functions
//! that name, mix and change them, and how all of that is written.
//!
//! Everything that is painted has eight bits for a channel, which is what
//! [`Color`] holds. Colours of the newer kinds remember the numbers that they
//! were given with as well.

use crate::cssom::num;
use crate::gradient::{Hue, Space};
use crate::math::{self, Node, Unit};
use crate::tokenizer::Token;
use crate::values::{named_color, system_color, Color, Cursor, Units};
use std::sync::OnceLock;

// ---- spaces ------------------------------------------------------------

type M = [[f64; 3]; 3];
type V = [f64; 3];

const SRGB: M = [
    [506752.0 / 1228815.0, 87881.0 / 245763.0, 12673.0 / 70218.0],
    [87098.0 / 409605.0, 175762.0 / 245763.0, 12673.0 / 175545.0],
    [7918.0 / 409605.0, 87881.0 / 737289.0, 1001167.0 / 1053270.0],
];
const P3: M = [
    [608311.0 / 1250200.0, 189793.0 / 714400.0, 198249.0 / 1000160.0],
    [35783.0 / 156275.0, 247089.0 / 357200.0, 198249.0 / 2500400.0],
    [0.0, 32229.0 / 714400.0, 5220557.0 / 5000800.0],
];
const A98: M = [
    [573536.0 / 994567.0, 263643.0 / 1420810.0, 187206.0 / 994567.0],
    [591459.0 / 1989134.0, 6239551.0 / 9945670.0, 374412.0 / 4972835.0],
    [53769.0 / 1989134.0, 351524.0 / 4972835.0, 4929758.0 / 4972835.0],
];
const REC2020: M = [
    [63426534.0 / 99577255.0, 20160776.0 / 139408157.0, 47086771.0 / 278816314.0],
    [26158966.0 / 99577255.0, 472592308.0 / 697040785.0, 8267143.0 / 139408157.0],
    [0.0, 19567812.0 / 697040785.0, 295819943.0 / 278816314.0],
];
/// This one has a D50 white.
const PROPHOTO: M = [
    [0.797_766_644_900_642_3, 0.135_181_297_400_533_08, 0.031_347_734_128_392_2],
    [0.288_074_828_819_401_3, 0.711_835_234_241_873, 0.000_089_936_938_725_64],
    [0.0, 0.0, 0.825_104_602_510_460_2],
];
const D65_TO_D50: M = [
    [1.047_929_792_544_996_9, 0.022_946_870_601_609_652, -0.050_192_266_289_205_24],
    [0.029_627_808_770_055_99, 0.990_434_426_753_879_9, -0.017_073_799_063_418_826],
    [-0.009_243_040_646_204_504, 0.015_055_191_490_298_152, 0.751_874_281_428_137_1],
];
const XYZ_TO_LMS: M = [
    [0.819_022_437_996_703, 0.361_906_260_052_890_4, -0.128_873_781_520_987_9],
    [0.032_983_653_932_388_5, 0.929_286_861_586_343_4, 0.036_144_666_350_642_4],
    [0.048_177_189_359_624_2, 0.264_239_531_752_730_8, 0.633_547_828_469_430_9],
];
const LMS_TO_OKLAB: M = [
    [0.210_454_268_309_314, 0.793_617_774_702_305_4, -0.004_072_043_011_619_3],
    [1.977_998_532_431_168_4, -2.428_592_242_048_58, 0.450_593_709_617_411],
    [0.025_904_042_465_547_8, 0.782_771_712_457_529_6, -0.808_675_754_923_077_4],
];
const D50: V = [0.3457 / 0.3585, 1.0, (1.0 - 0.3457 - 0.3585) / 0.3585];

fn times(m: &M, v: V) -> V {
    m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2])
}
fn inverse(m: &M) -> M {
    let minor = |r: usize, c: usize| {
        let (a, b, x, y) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
        m[a][x] * m[b][y] - m[a][y] * m[b][x]
    };
    let det = (0..3).map(|c| m[0][c] * minor(0, c)).sum::<f64>();
    [0, 1, 2].map(|r| [0, 1, 2].map(|c| minor(c, r) / det))
}

/// The matrices that go the other way.
struct Back {
    srgb: M,
    p3: M,
    a98: M,
    rec2020: M,
    prophoto: M,
    d50: M,
    lms: M,
    oklab: M,
}
fn back() -> &'static Back {
    static BACK: OnceLock<Back> = OnceLock::new();
    BACK.get_or_init(|| Back {
        srgb: inverse(&SRGB),
        p3: inverse(&P3),
        a98: inverse(&A98),
        rec2020: inverse(&REC2020),
        prophoto: inverse(&PROPHOTO),
        d50: inverse(&D65_TO_D50),
        lms: inverse(&XYZ_TO_LMS),
        oklab: inverse(&LMS_TO_OKLAB),
    })
}

fn power(v: f64, e: f64) -> f64 {
    v.abs().powf(e).copysign(v)
}
fn linear(v: f64) -> f64 {
    if v.abs() <= 0.04045 { v / 12.92 } else { ((v.abs() + 0.055) / 1.055).powf(2.4).copysign(v) }
}
fn gamma(v: f64) -> f64 {
    if v.abs() <= 0.0031308 { 12.92 * v } else { (1.055 * v.abs().powf(1.0 / 2.4) - 0.055).copysign(v) }
}

/// From lightness and two axes to lightness, chroma and hue.
fn polar(v: V) -> V {
    [v[0], v[1].hypot(v[2]), v[2].atan2(v[1]).to_degrees().rem_euclid(360.0)]
}
fn flat(v: V) -> V {
    let (s, c) = v[2].to_radians().sin_cos();
    [v[0], v[1] * c, v[1] * s]
}
fn hsl_to_rgb(v: V) -> V {
    let [h, s, l] = v;
    [0.0, 8.0, 4.0].map(|n| {
        let k = (n + h.rem_euclid(360.0) / 30.0) % 12.0;
        l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    })
}
fn rgb_to_hsl(v: V) -> V {
    let (max, min) = (v[0].max(v[1]).max(v[2]), v[0].min(v[1]).min(v[2]));
    let l = (max + min) / 2.0;
    let d = max - min;
    if d == 0.0 {
        return [0.0, 0.0, l];
    }
    let s = if l == 0.0 || l == 1.0 { 0.0 } else { (max - l) / l.min(1.0 - l) };
    let h = if max == v[0] {
        (v[1] - v[2]) / d
    } else if max == v[1] {
        (v[2] - v[0]) / d + 2.0
    } else {
        (v[0] - v[1]) / d + 4.0
    };
    // Colours far outside the gamut come out with the opposite hue.
    let h = if s < 0.0 { h * 60.0 + 180.0 } else { h * 60.0 };
    [h.rem_euclid(360.0), s.abs(), l]
}
fn rgb_to_hwb(v: V) -> V {
    let hsl = rgb_to_hsl(v);
    let l = (v[0].max(v[1]).max(v[2]) + v[0].min(v[1]).min(v[2])) / 2.0;
    // This has no use for a hue that was turned around.
    [if (0.0..=1.0).contains(&l) { hsl[0] } else { (hsl[0] + 180.0) % 360.0 }, v[0].min(v[1]).min(v[2]), 1.0 - v[0].max(v[1]).max(v[2])]
}
fn hwb_to_rgb(v: V) -> V {
    if v[1] + v[2] >= 1.0 {
        return [v[1] / (v[1] + v[2]); 3];
    }
    hsl_to_rgb([v[0], 1.0, 0.5]).map(|x| x * (1.0 - v[1] - v[2]) + v[1])
}

impl Space {
    /// Which component is an angle.
    pub(crate) fn hue(self) -> Option<usize> {
        match self {
            Space::Hsl | Space::Hwb => Some(0),
            Space::Lch | Space::Oklch => Some(2),
            _ => None,
        }
    }
    fn is_srgb(self) -> bool {
        matches!(self, Space::Srgb | Space::Hsl | Space::Hwb)
    }
    /// Those that `color()` knows.
    fn is_plain(self) -> bool {
        !matches!(self, Space::Lab | Space::Oklab | Space::Hsl | Space::Hwb | Space::Lch | Space::Oklch)
    }
    fn to_srgb(self, v: V) -> V {
        match self {
            Space::Hsl => hsl_to_rgb(v),
            Space::Hwb => hwb_to_rgb(v),
            _ => v,
        }
    }
    fn to_xyz(self, v: V) -> V {
        let b = back();
        match self {
            Space::Srgb | Space::Hsl | Space::Hwb => times(&SRGB, self.to_srgb(v).map(linear)),
            Space::SrgbLinear => times(&SRGB, v),
            Space::DisplayP3 => times(&P3, v.map(linear)),
            Space::DisplayP3Linear => times(&P3, v),
            Space::A98 => times(&A98, v.map(|v| power(v, 563.0 / 256.0))),
            Space::Rec2020 => times(&REC2020, v.map(|v| power(v, 2.4))),
            Space::ProPhoto => {
                let f = |v: f64| if v.abs() <= 16.0 / 512.0 { v / 16.0 } else { power(v, 1.8) };
                times(&b.d50, times(&PROPHOTO, v.map(f)))
            }
            Space::XyzD65 => v,
            Space::XyzD50 => times(&b.d50, v),
            Space::Lab => {
                let y = (v[0] + 16.0) / 116.0;
                let f = [y + v[1] / 500.0, y, y - v[2] / 200.0];
                let p = std::array::from_fn(|i| D50[i] * if f[i] > 6.0 / 29.0 { f[i].powi(3) } else { (116.0 * f[i] - 16.0) / (24389.0 / 27.0) });
                times(&b.d50, p)
            }
            Space::Lch => Space::Lab.to_xyz(flat(v)),
            Space::Oklab => times(&b.lms, times(&b.oklab, v).map(|v| v * v * v)),
            Space::Oklch => Space::Oklab.to_xyz(flat(v)),
        }
    }
    fn from_xyz(self, v: V) -> V {
        let b = back();
        match self {
            Space::Srgb => times(&b.srgb, v).map(gamma),
            Space::Hsl => rgb_to_hsl(Space::Srgb.from_xyz(v)),
            Space::Hwb => rgb_to_hwb(Space::Srgb.from_xyz(v)),
            Space::SrgbLinear => times(&b.srgb, v),
            Space::DisplayP3 => times(&b.p3, v).map(gamma),
            Space::DisplayP3Linear => times(&b.p3, v),
            Space::A98 => times(&b.a98, v).map(|v| power(v, 256.0 / 563.0)),
            Space::Rec2020 => times(&b.rec2020, v).map(|v| power(v, 1.0 / 2.4)),
            Space::ProPhoto => {
                let f = |v: f64| if v.abs() < 1.0 / 512.0 { v * 16.0 } else { power(v, 1.0 / 1.8) };
                times(&b.prophoto, times(&D65_TO_D50, v)).map(f)
            }
            Space::XyzD65 => v,
            Space::XyzD50 => times(&D65_TO_D50, v),
            Space::Lab => {
                let p = times(&D65_TO_D50, v);
                let f: V = std::array::from_fn(|i| {
                    let t = p[i] / D50[i];
                    if t > 216.0 / 24389.0 { t.cbrt() } else { (24389.0 / 27.0 * t + 16.0) / 116.0 }
                });
                [116.0 * f[1] - 16.0, 500.0 * (f[0] - f[1]), 200.0 * (f[1] - f[2])]
            }
            Space::Lch => polar(Space::Lab.from_xyz(v)),
            Space::Oklab => times(&LMS_TO_OKLAB, times(&XYZ_TO_LMS, v).map(f64::cbrt)),
            Space::Oklch => polar(Space::Oklab.from_xyz(v)),
        }
    }
    /// Converts components, all of them present, from this space.
    pub fn convert(self, to: Space, v: V) -> V {
        if self == to {
            return v;
        }
        if self.is_srgb() && to.is_srgb() {
            let v = self.to_srgb(v);
            return match to {
                Space::Hsl => rgb_to_hsl(v),
                Space::Hwb => rgb_to_hwb(v),
                _ => v,
            };
        }
        match (self, to) {
            (Space::Lab, Space::Lch) | (Space::Oklab, Space::Oklch) => polar(v),
            (Space::Lch, Space::Lab) | (Space::Oklch, Space::Oklab) => flat(v),
            _ => to.from_xyz(self.to_xyz(v)),
        }
    }
    /// What a component stands for. Missing components are carried over to
    /// those of the same kind (CSS Color 4 §12.2).
    fn kinds(self) -> [u8; 3] {
        match self {
            Space::Hsl => *b"hcl",
            Space::Hwb => *b"hwk",
            Space::Lab | Space::Oklab => *b"lxy",
            Space::Lch | Space::Oklch => *b"lch",
            _ => *b"rgb",
        }
    }
    fn is_powerless(self, v: V) -> bool {
        match self {
            Space::Hsl => v[1] <= 1e-5 + 1e-12,
            Space::Hwb => v[1] + v[2] >= 0.99999 - 1e-12,
            Space::Lch => v[1] <= 0.0015,
            Space::Oklch => v[1] <= 4e-6,
            _ => false,
        }
    }
}

// ---- colours with all their numbers ------------------------------------

/// A colour in its space. Missing components are not numbers.
#[derive(Clone, Copy, Debug)]
pub struct Wide {
    pub space: Space,
    pub v: V,
    pub a: f64,
}

/// What a colour of a newer kind keeps next to its eight-bit channels: the
/// bits of its components and alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exact {
    space: Space,
    v: [u32; 4],
}

fn or_zero(v: f64) -> f64 {
    if v.is_nan() { 0.0 } else { v }
}

impl From<Color> for Wide {
    fn from(c: Color) -> Wide {
        match c.exact {
            Some(_) if c.beyond().is_some() => Wide::from(Color { exact: None, ..c }),
            Some(e) => {
                let v = e.v.map(|b| f32::from_bits(b) as f64);
                Wide { space: e.space, v: [v[0], v[1], v[2]], a: v[3] }
            }
            None => Wide {
                space: Space::Srgb,
                v: [c.r, c.g, c.b].map(|v| v as f64 / 255.0),
                a: written_alpha(c.a) as f64,
            },
        }
    }
}

/// The shortest alpha that gives a byte.
pub(crate) fn written_alpha(a: u8) -> f32 {
    let v = a as f32 / 255.0;
    let two = (v * 100.0).round() / 100.0;
    if (two * 255.0).round() as u8 == a { two } else { (v * 1000.0).round() / 1000.0 }
}

impl Wide {
    pub fn convert(self, to: Space) -> Wide {
        if self.space == to {
            return self;
        }
        let mut v = self.space.convert(to, self.v.map(or_zero));
        let (from, into) = (self.space.kinds(), to.kinds());
        if to.hue().is_some() && to.is_powerless(v) {
            v[to.hue().unwrap_or(0)] = f64::NAN;
        }
        let missing = |k: u8| from.iter().zip(self.v).any(|(f, v)| *f == k && v.is_nan());
        for (k, o) in into.iter().zip(&mut v) {
            if missing(*k) {
                *o = f64::NAN;
            }
        }
        // All that is not hue may be missing together, as may both axes.
        let all = |set: &[u8]| set.iter().all(|k| missing(*k));
        let mut lose = |set: &[u8]| {
            for (k, o) in into.iter().zip(&mut v) {
                if set.contains(k) {
                    *o = f64::NAN;
                }
            }
        };
        if self.v.iter().all(|v| v.is_nan()) {
            lose(b"hclwkxyrgb");
        }
        if all(b"wk") || all(b"cl") {
            lose(b"clwk");
        }
        if all(b"xy") {
            lose(b"ch");
        }
        if missing(b'c') && all(b"ch") {
            lose(b"xy");
        }
        Wide { space: to, v, a: self.a }
    }

    /// The colour with its numbers.
    fn exact(self) -> Color {
        // The older notations have too few numbers for what is made of them.
        let any = self.a.is_nan() || self.v.iter().any(|v| v.is_nan());
        let w = if matches!(self.space, Space::Hsl | Space::Hwb) && !any { self.convert(Space::Srgb) } else { self };
        let clean = |v: f64| if v.abs() < 1e-7 { 0f32 } else { v as f32 };
        Color { exact: Some(Exact { space: w.space, v: [w.v[0], w.v[1], w.v[2], w.a].map(|v| clean(v).to_bits()) }), ..self.bytes() }
    }
    /// The colour as the older notations have it.
    fn bytes(self) -> Color {
        let v = self.space.convert(Space::Srgb, self.v.map(or_zero));
        let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0 + 1e-3).round() as u8;
        Color { r: c(v[0]), g: c(v[1]), b: c(v[2]), a: c(or_zero(self.a)), exact: None }
    }

    fn text(self) -> String {
        let part = |v: f64, after: &str| match v {
            v if v.is_nan() => "none".to_string(),
            v if v.is_infinite() => format!("calc({}infinity)", if v < 0.0 { "-" } else { "" }),
            v => num(v as f32) + after,
        };
        let [x, y, z] = self.v;
        let body = match self.space {
            Space::Hsl | Space::Hwb => {
                let name = if self.space == Space::Hsl { "hsl" } else { "hwb" };
                format!("{name}({} {} {}", part(x, ""), part(y * 100.0, "%"), part(z * 100.0, "%"))
            }
            s if s.is_plain() => format!("color({} {} {} {}", s.name(), part(x, ""), part(y, ""), part(z, "")),
            s => format!("{}({} {} {}", s.name(), part(x, ""), part(y, ""), part(z, "")),
        };
        if self.a == 1.0 { body + ")" } else { format!("{body} / {})", part(self.a, "")) }
    }
}

/// The text of a colour that has been worked out.
pub(crate) fn text(c: Color) -> String {
    if c.exact.is_some() && c.beyond().is_none() {
        return Wide::from(c).text();
    }
    if c.a == 255 {
        return format!("rgb({}, {}, {})", c.r, c.g, c.b);
    }
    format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, num(written_alpha(c.a)))
}

/// Mixes some of `b` into `a` (CSS Color 4 §12).
fn interpolate(space: Space, hue: Hue, a: Wide, b: Wide, t: f64) -> Wide {
    let (a, b) = (a.convert(space), b.convert(space));
    let (mut p, mut q) = (a.v, b.v);
    // What one of them misses is as in the other one.
    let fill = |x: &mut f64, y: &mut f64| {
        if x.is_nan() {
            *x = *y;
        } else if y.is_nan() {
            *y = *x;
        }
    };
    for i in 0..3 {
        fill(&mut p[i], &mut q[i]);
    }
    let (mut aa, mut ab) = (a.a, b.a);
    fill(&mut aa, &mut ab);
    let no_alpha = aa.is_nan();
    if no_alpha {
        (aa, ab) = (1.0, 1.0);
    }
    let alpha = aa + (ab - aa) * t;
    if let Some(h) = space.hue().filter(|&h| !p[h].is_nan()) {
        (p[h], q[h]) = (p[h].rem_euclid(360.0), q[h].rem_euclid(360.0));
        let d = q[h] - p[h];
        q[h] += match hue {
            Hue::Shorter if d > 180.0 => -360.0,
            Hue::Shorter if d < -180.0 => 360.0,
            Hue::Longer if 0.0 < d && d < 180.0 => -360.0,
            Hue::Longer if -180.0 < d && d <= 0.0 => 360.0,
            Hue::Increasing if d < 0.0 => 360.0,
            Hue::Decreasing if d > 0.0 => -360.0,
            _ => 0.0,
        };
    }
    let v = std::array::from_fn(|i| {
        if space.hue() == Some(i) {
            (p[i] + (q[i] - p[i]) * t).rem_euclid(360.0)
        } else if alpha > 0.0 {
            (p[i] * aa * (1.0 - t) + q[i] * ab * t) / alpha
        } else {
            p[i] * 0.0
        }
    });
    Wide { space, v, a: if no_alpha { f64::NAN } else { alpha } }
}

/// Mixes two colours for painting: premultiplied sRGB.
pub(crate) fn tint(space: Space, hue: Hue, a: Color, b: Color, t: f32) -> [f32; 4] {
    let m = interpolate(space, hue, a.into(), b.into(), t as f64);
    let a = or_zero(m.a).clamp(0.0, 1.0);
    let [r, g, b] = m.space.convert(Space::Srgb, m.v.map(or_zero)).map(|v| (v.clamp(0.0, 1.0) * a) as f32);
    [r, g, b, a as f32]
}

/// What is between two colours in animations. Older ones are mixed in sRGB,
/// and any others in Oklab.
pub(crate) fn between(a: Color, b: Color, t: f32) -> Color {
    let old = |c: Color| c.exact.is_none() || c.beyond().is_some();
    if old(a) && old(b) {
        let (p, q, t) = (plain(a), plain(b), t as f64);
        let alpha = (p.a * (1.0 - t) + q.a * t).clamp(0.0, 1.0);
        if alpha == 0.0 {
            return Color::TRANSPARENT;
        }
        let v = std::array::from_fn(|i| (p.v[i] * p.a * (1.0 - t) + q.v[i] * q.a * t) / alpha);
        return Wide { space: Space::Srgb, v, a: alpha }.bytes();
    }
    between_modern(a, b, t)
}
/// White or black, whichever stands out more.
fn contrast_to(v: &Wide) -> Color {
    let y = v.space.convert(Space::XyzD65, v.v.map(or_zero))[1];
    if 1.05 / (y + 0.05) > (y + 0.05) / 0.05 { Color::WHITE } else { Color::BLACK }
}
pub(crate) fn contrast(c: Color) -> Color {
    contrast_to(&c.into())
}
/// What is between two colours in Oklab.
pub fn between_modern(a: Color, b: Color, t: f32) -> Color {
    let mut m = interpolate(Space::Oklab, Hue::Shorter, a.into(), b.into(), t as f64);
    m.a = m.a.clamp(0.0, 1.0);
    m.v[0] = m.v[0].clamp(0.0, 1.0);
    m.exact()
}
fn plain(c: Color) -> Wide {
    if let Some([r, g, b]) = c.beyond() {
        return Wide { space: Space::Srgb, v: [r, g, b], a: c.a as f64 / 255.0 };
    }
    Wide { space: Space::Srgb, v: [c.r, c.g, c.b].map(|v| v as f64 / 255.0), a: c.a as f64 / 255.0 }
}

/// The colour in a space for `<input type=color>`.
pub(crate) fn field(c: Color, space: Space) -> ([f64; 3], f64) {
    let w = Wide::from(c).convert(space);
    (w.v.map(or_zero), or_zero(w.a))
}

/// The alpha that marks colours of the older kind outside of their range.
const BEYOND: f32 = 9.0;
impl Color {
    /// The components of a colour of the older kind that sums have led out of
    /// its range, which only counts until it is shown.
    pub(crate) fn beyond(self) -> Option<[f64; 3]> {
        let e = self.exact.filter(|e| f32::from_bits(e.v[3]) == BEYOND)?;
        Some([0, 1, 2].map(|i| f32::from_bits(e.v[i]) as f64))
    }
    /// From components in 0 to 1, which may be beyond that.
    pub(crate) fn with_beyond(v: [f32; 3], a: u8) -> Color {
        let [r, g, b] = v.map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8);
        let far = v.iter().any(|v| !(-0.001..=1.001).contains(v));
        let exact = far.then(|| Exact { space: Space::Srgb, v: [v[0].to_bits(), v[1].to_bits(), v[2].to_bits(), BEYOND.to_bits()] });
        Color { exact, ..Color::rgba(r, g, b, a) }
    }
    /// The same colour, with some of its opacity.
    pub fn with_alpha(self, f: f32) -> Self {
        let f = f.clamp(0.0, 1.0);
        let exact = self.exact.map(|mut e| {
            e.v[3] = (f32::from_bits(e.v[3]) * f).to_bits();
            e
        });
        Self { a: (self.a as f32 * f).round() as u8, exact, ..self }
    }
}

// ---- what is written ---------------------------------------------------

/// A component as it was written.
#[derive(Clone, Debug, PartialEq)]
enum Part {
    None,
    /// A name that stands for a component of the colour that this one is
    /// made from.
    Name(&'static str),
    Value(f64, Unit),
    /// Something that is calculated.
    Math(Node),
}

/// A colour as it was written.
#[derive(Clone, Debug, PartialEq)]
enum Tree {
    Current,
    Named(String, Color),
    System(String),
    Hex(Color),
    Function { space: Space, legacy: bool, from: Option<Box<Tree>>, parts: [Part; 3], alpha: Option<Part> },
    Alpha(Box<Tree>, Part),
    Mix(Option<(Space, Hue)>, Vec<(Tree, Option<Part>)>),
    Layers(&'static str, Vec<Tree>),
    Contrast(Box<Tree>),
    LightDark(Box<Tree>, Box<Tree>),
}

const BLENDS: [&str; 16] = [
    "normal", "multiply", "screen", "overlay", "darken", "lighten", "color-dodge", "color-burn", "hard-light", "soft-light",
    "difference", "exclusion", "hue", "saturation", "color", "luminosity",
];
const FUNCTIONS: [&str; 15] = [
    "rgb", "rgba", "hsl", "hsla", "hwb", "lab", "lch", "oklab", "oklch", "color", "color-mix", "color-layers", "contrast-color",
    "light-dark", "alpha",
];

/// Any numbers for all names of components.
const ANY: [(&str, f64); 13] = [
    ("r", 0.0), ("g", 0.0), ("b", 0.0), ("h", 0.0), ("s", 0.0), ("l", 0.0), ("w", 0.0), ("a", 0.0), ("c", 0.0), ("x", 0.0), ("y", 0.0),
    ("z", 0.0), ("alpha", 0.0),
];

/// Whether a function gives a colour.
pub(crate) fn is_function(name: &str) -> bool {
    FUNCTIONS.iter().any(|f| name.eq_ignore_ascii_case(f))
}

/// The names of the components, the values that 100% stands for and what a
/// number is multiplied by to get the component.
fn channels(space: Space) -> ([&'static str; 3], [f64; 3], [f64; 3]) {
    const ONE: [f64; 3] = [1.0; 3];
    match space {
        Space::Hsl => (["h", "s", "l"], [0.0, 100.0, 100.0], [1.0, 0.01, 0.01]),
        Space::Hwb => (["h", "w", "b"], [0.0, 100.0, 100.0], [1.0, 0.01, 0.01]),
        Space::Lab => (["l", "a", "b"], [100.0, 125.0, 125.0], ONE),
        Space::Lch => (["l", "c", "h"], [100.0, 150.0, 0.0], ONE),
        Space::Oklab => (["l", "a", "b"], [1.0, 0.4, 0.4], ONE),
        Space::Oklch => (["l", "c", "h"], [1.0, 0.4, 0.0], ONE),
        Space::XyzD50 | Space::XyzD65 => (["x", "y", "z"], ONE, ONE),
        _ => (["r", "g", "b"], ONE, ONE),
    }
}

impl Part {
    /// `names` may stand for numbers. Only angles and numbers are accepted
    /// for a hue, and only percentages and numbers for anything else.
    fn parse(c: &mut Cursor, names: &[&'static str], hue: bool) -> Option<Part> {
        match c.peek()? {
            Token::Number(n) => {
                c.bump();
                return Some(Part::Value(math::exact(*n), Unit::None));
            }
            Token::Percentage(n) if !hue => {
                c.bump();
                return Some(Part::Value(math::exact(*n), Unit::Percent));
            }
            Token::Ident(i) => {
                let p = if i.eq_ignore_ascii_case("none") {
                    Part::None
                } else {
                    Part::Name(names.iter().find(|n| i.eq_ignore_ascii_case(n))?)
                };
                c.bump();
                return Some(p);
            }
            Token::Dimension(n, u) if hue => {
                let n = Node::Value(math::exact(*n), Unit::Dimension(u.to_ascii_lowercase().as_str().into()));
                let Node::Value(v, u) = n.simplify(None) else { return None };
                c.bump();
                return matches!(&u, Unit::Dimension(d) if &**d == "deg").then_some(Part::Value(v, u));
            }
            _ => {}
        }
        let (n, kind) = math::with_names(names, || math::parse(c))?;
        let fits = if hue { (kind == math::Kind::NUMBER || kind.is_angle()) && !n.has_percent() } else { kind == math::Kind::NUMBER || kind.is_percent() };
        fits.then_some(Part::Math(n))
    }

    /// Whether this can be worked out without anything else.
    fn is_known(&self) -> bool {
        match self {
            Part::Name(_) => false,
            Part::Math(n) => n.is_known(),
            _ => true,
        }
    }
    fn is_calculated(&self) -> bool {
        matches!(self, Part::Math(_))
    }

    /// The number, with percentages taken of `whole`. Those that are missing
    /// are not a number, and calculations that have no answer give zero.
    fn value(&self, whole: f64, units: &Units, names: &[(&'static str, f64)]) -> f64 {
        match self {
            Part::None => f64::NAN,
            Part::Name(n) => names.iter().find(|x| x.0 == *n).map_or(f64::NAN, |x| x.1),
            Part::Value(v, Unit::Percent) => v / 100.0 * whole,
            Part::Value(v, _) => *v,
            Part::Math(n) => {
                let n = if names.is_empty() { n.clone() } else { n.clone().with_values(names) };
                or_zero(n.simplify(Some(units)).resolve(whole))
            }
        }
    }

    fn text(&self) -> String {
        match self {
            Part::None => "none".into(),
            Part::Name(n) => n.to_string(),
            Part::Value(v, Unit::None) => num(*v as f32),
            Part::Value(v, Unit::Percent) => num(*v as f32) + "%",
            Part::Value(v, Unit::Dimension(u)) => num(*v as f32) + u,
            Part::Math(n) => {
                let mut n = n.clone().simplify(None);
                // Nothing here depends on the sign of a percentage.
                if n.is_known() && n.has_percent() {
                    n = Node::Value(n.resolve(100.0), Unit::Percent);
                }
                let text = n.text(false);
                if matches!(n, Node::Word(_)) { format!("calc({text})") } else { text }
            }
        }
    }
    /// The text where percentages and angles become numbers from `low` to
    /// `high`.
    fn number_text(&self, whole: f64, low: f64, high: f64, turns: bool) -> String {
        match self {
            Part::Value(v, u) => {
                let v = if *u == Unit::Percent { v / 100.0 * whole } else { *v };
                let v = if turns { v.rem_euclid(360.0) } else { v };
                num(v.clamp(low, high) as f32)
            }
            _ => self.text(),
        }
    }
}

/// The space of a function other than `color()`.
fn space_of(name: &str) -> Option<Space> {
    Some(match name {
        "rgb" | "rgba" => Space::Srgb,
        "hsl" | "hsla" => Space::Hsl,
        "hwb" => Space::Hwb,
        "lab" => Space::Lab,
        "lch" => Space::Lch,
        "oklab" => Space::Oklab,
        "oklch" => Space::Oklch,
        _ => return None,
    })
}

fn percentage(c: &mut Cursor) -> Option<Option<Part>> {
    match c.peek() {
        Some(Token::Percentage(_)) => {}
        Some(Token::Function(f)) if math::is_math(f) => {}
        _ => return Some(None),
    }
    let p = Part::parse(c, &[], false)?;
    match &p {
        Part::Value(v, u) if *u != Unit::Percent || !(0.0..=100.0).contains(v) => None,
        Part::Math(n) if !math::gives_percent(n) => None,
        _ => Some(Some(p)),
    }
}

impl Tree {
    fn parse(c: &mut Cursor) -> Option<Tree> {
        c.attempt(|c| match c.peek()? {
            Token::Hash(h, _) => {
                c.bump();
                crate::values::hex_color(h).map(Tree::Hex)
            }
            Token::Ident(i) => {
                c.bump();
                let i = i.to_ascii_lowercase();
                if i == "currentcolor" {
                    return Some(Tree::Current);
                }
                if system_color(&i, false).is_some() {
                    return Some(Tree::System(i));
                }
                let v = if i == "transparent" { Color::TRANSPARENT } else { named_color(&i)? };
                Some(Tree::Named(i, v))
            }
            Token::Function(f) => {
                let f = f.to_ascii_lowercase();
                let f = *FUNCTIONS.iter().find(|n| **n == f)?;
                let mut inner = c.enter()?;
                let t = Tree::function(f, &mut inner)?;
                inner.done().then_some(t)
            }
            _ => None,
        })
    }

    fn function(name: &'static str, c: &mut Cursor) -> Option<Tree> {
        match name {
            "light-dark" => {
                let a = Tree::parse(c)?;
                c.eat(&Token::Comma).then_some(())?;
                return Some(Tree::LightDark(a.into(), Tree::parse(c)?.into()));
            }
            "contrast-color" => return Some(Tree::Contrast(Tree::parse(c)?.into())),
            "color-mix" => return Tree::mix(c),
            "color-layers" => {
                let mode = c.attempt(|c| {
                    let i = c.ident()?;
                    let m = BLENDS.iter().find(|b| **b == i)?;
                    c.eat(&Token::Comma).then_some(*m)
                });
                let mut all = vec![Tree::parse(c)?];
                while c.eat(&Token::Comma) {
                    all.push(Tree::parse(c)?);
                }
                return Some(Tree::Layers(mode.unwrap_or("normal"), all));
            }
            "alpha" => {
                c.eat_ident("from").then_some(())?;
                let from = Tree::parse(c)?;
                c.eat(&Token::Delim('/')).then_some(())?;
                return Some(Tree::Alpha(from.into(), Part::parse(c, &["alpha"], false)?));
            }
            _ => {}
        }
        let from = if c.eat_ident("from") { Some(Box::new(Tree::parse(c)?)) } else { None };
        let space = match space_of(name) {
            Some(s) => s,
            None => {
                let i = c.ident()?;
                Space::by_name(&i).filter(|s| s.is_plain())?
            }
        };
        let legacy = matches!(space, Space::Hsl | Space::Hwb) || name.starts_with("rgb");
        let names = channels(space).0;
        let names: Vec<&'static str> = if from.is_some() { names.into_iter().chain(["alpha"]).collect() } else { Vec::new() };
        let hue = space.hue();
        let mut parts = [Part::None, Part::None, Part::None];
        parts[0] = Part::parse(c, &names, hue == Some(0))?;
        let commas = from.is_none() && name != "hwb" && legacy && c.eat(&Token::Comma);
        for i in 1..3 {
            if commas && i > 1 {
                c.eat(&Token::Comma).then_some(())?;
            }
            parts[i] = Part::parse(c, &names, hue == Some(i))?;
        }
        if commas {
            // The oldest notation wants all of them to be of one kind.
            let percent = |p: &Part| match p {
                Part::Value(_, u) => *u == Unit::Percent,
                Part::Math(n) => math::gives_percent(n),
                _ => false,
            };
            let first = percent(&parts[1]);
            let same = parts.contains(&Part::None)
                || if space == Space::Hsl { !first || !percent(&parts[2]) } else { parts.iter().any(|p| percent(p) != first) };
            if same {
                return None;
            }
        }
        let slash = c.eat(&if commas { Token::Comma } else { Token::Delim('/') });
        let alpha = if slash { Some(Part::parse(c, &names, false)?) } else { None };
        if commas && alpha == Some(Part::None) {
            return None;
        }
        Some(Tree::Function { space, legacy, from, parts, alpha })
    }

    fn mix(c: &mut Cursor) -> Option<Tree> {
        let mut method = None;
        if c.peek().is_some_and(|t| t.is_ident("in")) {
            method = Some(crate::gradient::method(c)?);
            c.eat(&Token::Comma).then_some(())?;
        }
        let mut all = Vec::new();
        loop {
            let before = percentage(c)?;
            let t = Tree::parse(c)?;
            let after = if before.is_none() { percentage(c)? } else { None };
            all.push((t, before.or(after)));
            if !c.eat(&Token::Comma) {
                break;
            }
        }
        Some(Tree::Mix(method, all))
    }

    /// Works the colour out.
    fn resolve(&self, units: &Units) -> Wide {
        match self {
            Tree::Current => units.current.into(),
            Tree::Named(_, c) | Tree::Hex(c) => (*c).into(),
            Tree::System(n) => units.system_color(n).unwrap_or(Color::BLACK).into(),
            Tree::LightDark(a, b) => if units.viewport.dark { b } else { a }.resolve(units),
            Tree::Alpha(from, alpha) => {
                let mut w = from.resolve(units);
                w.a = alpha.value(1.0, units, &[("alpha", w.a)]).clamp(0.0, 1.0);
                w
            }
            Tree::Contrast(t) => {
                let v = t.resolve(units);
                contrast_to(&v).into()
            }
            Tree::Function { space, legacy, from, parts, alpha } => {
                let (names, whole, scale) = channels(*space);
                // `rgb()` counts to 255.
                let bytes = *legacy && *space == Space::Srgb;
                let (whole, scale) = if bytes { ([255.0; 3], [1.0 / 255.0; 3]) } else { (whole, scale) };
                let mut given = Vec::new();
                let mut a = 1.0;
                if let Some(f) = from {
                    let o = f.resolve(units).convert(*space);
                    given.extend((0..3).map(|i| (names[i], o.v[i] / scale[i])));
                    given.push(("alpha", o.a));
                    a = o.a;
                }
                if let Some(p) = alpha {
                    a = p.value(1.0, units, &given);
                }
                let mut v: V = std::array::from_fn(|i| parts[i].value(whole[i], units, &given) * scale[i]);
                match space {
                    Space::Hsl => {
                        v[1] = v[1].max(0.0);
                        if from.is_none() {
                            v[2] = v[2].clamp(0.0, 1.0);
                            // The oldest colours have no more than all of it.
                            if parts.iter().chain(alpha).all(|p| *p != Part::None) {
                                v[1] = v[1].min(1.0);
                            }
                        }
                    }
                    Space::Hwb if from.is_none() && parts.iter().chain(alpha).all(|p| *p != Part::None) => (v[1], v[2]) = (v[1].max(0.0), v[2].max(0.0)),
                    Space::Lab => v[0] = v[0].clamp(0.0, 100.0),
                    Space::Oklab => v[0] = v[0].clamp(0.0, 1.0),
                    Space::Lch => (v[0], v[1]) = (v[0].clamp(0.0, 100.0), v[1].max(-0.0)),
                    Space::Oklch => (v[0], v[1]) = (v[0].clamp(0.0, 1.0), v[1].max(-0.0)),
                    _ if bytes && from.is_none() => v = v.map(|v| v.clamp(0.0, 1.0)),
                    _ => {}
                }
                // `max()` would have replaced those that are missing.
                for i in 0..3 {
                    if parts[i] == Part::None || matches!(parts[i], Part::Name(n) if given.iter().any(|g| g.0 == n && g.1.is_nan())) {
                        v[i] = f64::NAN;
                    }
                }
                if let Some(h) = space.hue().filter(|&h| !v[h].is_nan()) {
                    v[h] = if v[h].is_finite() { v[h].rem_euclid(360.0) } else { 0.0 };
                }
                Wide { space: *space, v, a: a.clamp(0.0, 1.0) }
            }
            Tree::Mix(method, all) => {
                let (space, hue) = method.unwrap_or((Space::Oklab, Hue::Shorter));
                let given = |p: &Option<Part>| p.as_ref().map(|p| (p.value(100.0, units, &[]) / 100.0).clamp(0.0, 1.0));
                let sum: f64 = all.iter().filter_map(|x| given(&x.1)).sum();
                let without = all.iter().filter(|x| x.1.is_none()).count();
                let rest = if without > 0 { (1.0 - sum).max(0.0) / without as f64 } else { 0.0 };
                let mut parts = all.iter().map(|(t, p)| (t.resolve(units), given(p).unwrap_or(rest)));
                let total = if without > 0 { sum.max(1.0) } else { sum };
                let Some((mut out, mut so_far)) = parts.next() else { return Color::TRANSPARENT.into() };
                out = out.convert(space);
                for (i, (w, p)) in parts.enumerate() {
                    // Nothing of any of them is the same of each.
                    let t = if total == 0.0 {
                        1.0 / (i + 2) as f64
                    } else if so_far + p == 0.0 {
                        0.0
                    } else {
                        p / (so_far + p)
                    };
                    out = interpolate(space, hue, out, w, t);
                    so_far += p;
                }
                out.a *= total.min(1.0);
                out
            }
            Tree::Layers(mode, all) => {
                // The first one is on top.
                let mut layers = all.iter().rev().map(|t| {
                    let w = t.resolve(units).convert(Space::Srgb);
                    (w.v.map(or_zero), or_zero(w.a))
                });
                let Some((mut cb, mut ab)) = layers.next() else { return Color::TRANSPARENT.into() };
                for (cs, a) in layers {
                    let mixed = blend(mode, cb, cs);
                    let o = a + ab * (1.0 - a);
                    cb = std::array::from_fn(|i| {
                        let s = (1.0 - ab) * cs[i] + ab * mixed[i];
                        if o > 0.0 { (a * s + (1.0 - a) * ab * cb[i]) / o } else { 0.0 }
                    });
                    ab = o;
                }
                Wide { space: Space::Srgb, v: cb, a: ab }
            }
        }
    }

    /// Whether lengths relative to an element or its siblings are in it.
    fn is_relative(&self) -> bool {
        let part = |p: &Part| matches!(p, Part::Math(n) if !n.is_known() && !n.clone().with_values(&ANY).is_known());
        match self {
            Tree::Function { from, parts, alpha, .. } => from.as_ref().is_some_and(|f| f.is_relative()) || parts.iter().chain(alpha).any(part),
            Tree::Alpha(f, a) => f.is_relative() || part(a),
            Tree::Mix(_, l) => l.iter().any(|(t, p)| t.is_relative() || p.as_ref().is_some_and(part)),
            Tree::Layers(_, l) => l.iter().any(Tree::is_relative),
            Tree::Contrast(t) => t.is_relative(),
            Tree::LightDark(a, b) => a.is_relative() || b.is_relative(),
            _ => false,
        }
    }

    /// Whether what comes out is one of the colours that need no more than
    /// eight bits.
    fn is_old(&self, dark: bool) -> bool {
        match self {
            Tree::Named(..) | Tree::System(_) | Tree::Hex(_) | Tree::Contrast(_) => true,
            Tree::Function { legacy, from: None, parts, alpha, .. } => {
                *legacy && !parts.contains(&Part::None) && *alpha != Some(Part::None)
            }
            Tree::LightDark(a, b) => if dark { b } else { a }.is_old(dark),
            _ => false,
        }
    }

    /// `None` for `currentcolor`.
    fn color(&self, units: &Units) -> Option<Color> {
        match self {
            Tree::Current => None,
            Tree::Named(_, c) | Tree::Hex(c) => Some(*c),
            Tree::LightDark(a, b) => if units.viewport.dark { b } else { a }.color(units),
            t => {
                let w = t.resolve(units);
                Some(if t.is_old(units.viewport.dark) { w.bytes() } else { w.exact() })
            }
        }
    }

    /// The text of a specified value.
    fn text(&self) -> String {
        match self {
            Tree::Current => "currentcolor".into(),
            Tree::Named(n, _) | Tree::System(n) => n.clone(),
            Tree::Hex(c) => text(*c),
            Tree::Contrast(t) => format!("contrast-color({})", t.text()),
            Tree::LightDark(a, b) => format!("light-dark({}, {})", a.text(), b.text()),
            Tree::Alpha(from, alpha) => {
                format!("alpha(from {} / {})", from.text(), alpha.text())
            }
            Tree::Layers(mode, all) => {
                let all: Vec<String> = all.iter().map(Tree::text).collect();
                let mode = if *mode == "normal" { String::new() } else { format!("{mode}, ") };
                format!("color-layers({mode}{})", all.join(", "))
            }
            Tree::Mix(method, all) => {
                let mut out = Vec::new();
                match method {
                    None | Some((Space::Oklab, _)) => {}
                    Some((s, h)) => {
                        let hue = match h {
                            Hue::Shorter => "",
                            Hue::Longer => " longer hue",
                            Hue::Increasing => " increasing hue",
                            Hue::Decreasing => " decreasing hue",
                        };
                        out.push(format!("in {}{hue}", s.name()));
                    }
                }
                out.extend(all.iter().zip(shares(all)).map(|((t, _), p)| t.text() + &p));
                format!("color-mix({})", out.join(", "))
            }
            Tree::Function { space, legacy, from, parts, alpha } => {
                let known = parts.iter().chain(alpha).all(Part::is_known);
                if *legacy && known && from.is_none() {
                    return self.color(&Units::default()).map_or(String::new(), text);
                }
                let bytes = *legacy && *space == Space::Srgb;
                let (_, whole, _) = channels(*space);
                let mut out = match space {
                    _ if bytes => "rgb(".to_string(),
                    Space::Hsl => "hsl(".to_string(),
                    s if s.is_plain() => "color(".to_string(),
                    s => format!("{}(", s.name()),
                };
                if let Some(f) = from {
                    out += &format!("from {} ", f.text());
                }
                if space.is_plain() && !bytes {
                    out += &format!("{} ", space.name());
                }
                for (i, p) in parts.iter().enumerate() {
                    let turns = space.hue() == Some(i);
                    let (low, high) = match (space, i) {
                        (Space::Lab | Space::Lch | Space::Oklab | Space::Oklch, 0) => (0.0, whole[0]),
                        (Space::Lch | Space::Oklch, 1) | (Space::Hsl | Space::Hwb, 1 | 2) => (0.0, f64::INFINITY),
                        _ if bytes => (0.0, 255.0),
                        _ => (f64::NEG_INFINITY, f64::INFINITY),
                    };
                    let whole = if bytes { 255.0 } else { whole[i] };
                    out += &if from.is_some() { p.text() } else { p.number_text(whole, low, high, turns) };
                    out.push(if i < 2 { ' ' } else { ')' });
                }
                if let Some(a) = alpha {
                    let a = if from.is_some() { a.text() } else { a.number_text(1.0, 0.0, 1.0, false) };
                    if from.is_some() || a != "1" {
                        out.pop();
                        out += &format!(" / {a})");
                    }
                }
                out
            }
        }
    }
}

/// How the percentages of a mix are written (CSS Color 5 §3.4).
fn shares(all: &[(Tree, Option<Part>)]) -> Vec<String> {
    let n = all.len() as f64;
    let given: Vec<&Part> = all.iter().filter_map(|x| x.1.as_ref()).collect();
    if given.is_empty() {
        return vec![String::new(); all.len()];
    }
    if given.iter().any(|p| p.is_calculated()) {
        return all.iter().map(|x| x.1.as_ref().map_or(String::new(), |p| format!(" {}", p.text()))).collect();
    }
    let value = |p: &Part| if let Part::Value(v, _) = p { *v } else { 0.0 };
    let sum: f64 = given.iter().map(|p| value(p)).sum();
    let rest = (100.0 - sum).max(0.0) / (all.len() - given.len()).max(1) as f64;
    let values: Vec<f64> = all.iter().map(|x| x.1.as_ref().map_or(rest, value)).collect();
    // The same of each goes without saying, if that is enough.
    if values.iter().all(|v| (v - values[0]).abs() < 1e-4) && values[0] >= 100.0 / n - 1e-4 {
        return vec![String::new(); all.len()];
    }
    values.iter().map(|v| format!(" {}%", num(*v as f32))).collect()
}

/// Blends a colour onto a backdrop (Compositing and Blending §9).
fn blend(mode: &str, b: V, s: V) -> V {
    let each = |f: &dyn Fn(f64, f64) -> f64| std::array::from_fn(|i| f(b[i], s[i]));
    let multiply = |b: f64, s: f64| b * s;
    let screen = |b: f64, s: f64| b + s - b * s;
    let hard = |b: f64, s: f64| if s <= 0.5 { multiply(b, 2.0 * s) } else { screen(b, 2.0 * s - 1.0) };
    let lum = |c: V| 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2];
    let set_lum = |c: V, l: f64| {
        let d = l - lum(c);
        let c = c.map(|v| v + d);
        let (l, n, x) = (lum(c), c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
        let c = if n < 0.0 { c.map(|v| l + (v - l) * l / (l - n)) } else { c };
        if x > 1.0 { c.map(|v| l + (v - l) * (1.0 - l) / (x - l)) } else { c }
    };
    let sat = |c: V| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
    let set_sat = |c: V, s: f64| {
        let (n, d) = (c[0].min(c[1]).min(c[2]), sat(c));
        c.map(|v| if d > 0.0 { (v - n) * s / d } else { 0.0 })
    };
    match mode {
        "multiply" => each(&multiply),
        "screen" => each(&screen),
        "overlay" => each(&|b, s| hard(s, b)),
        "darken" => each(&f64::min),
        "lighten" => each(&f64::max),
        "color-dodge" => each(&|b, s| if b == 0.0 { 0.0 } else if s >= 1.0 { 1.0 } else { (b / (1.0 - s)).min(1.0) }),
        "color-burn" => each(&|b, s| if b >= 1.0 { 1.0 } else if s <= 0.0 { 0.0 } else { 1.0 - ((1.0 - b) / s).min(1.0) }),
        "hard-light" => each(&hard),
        "soft-light" => each(&|b, s| {
            if s <= 0.5 {
                b - (1.0 - 2.0 * s) * b * (1.0 - b)
            } else {
                let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.max(0.0).sqrt() };
                b + (2.0 * s - 1.0) * (d - b)
            }
        }),
        "difference" => each(&|b, s| (b - s).abs()),
        "exclusion" => each(&|b, s| b + s - 2.0 * b * s),
        "hue" => set_lum(set_sat(s, sat(b)), lum(b)),
        "saturation" => set_lum(set_sat(b, sat(s)), lum(b)),
        "color" => set_lum(s, lum(b)),
        "luminosity" => set_lum(b, lum(s)),
        _ => s,
    }
}

/// Reads the colour function at the cursor. `None` inside the result means
/// `currentcolor`.
pub(crate) fn read(c: &mut Cursor) -> Option<Option<Color>> {
    let units = c.units;
    Tree::parse(c).map(|t| t.color(&units))
}

/// Whether a colour depends on lengths of an element.
pub fn is_relative(t: &[Token]) -> bool {
    Tree::parse(&mut Cursor::new(t, Units::default())).is_some_and(|t| t.is_relative())
}

/// The text of an opacity: percentages become numbers.
pub(crate) fn alpha_text(t: &[Token]) -> Option<String> {
    let mut c = Cursor::new(t, Units::default());
    let p = Part::parse(&mut c, &[], false).filter(|p| *p != Part::None && c.done())?;
    Some(p.number_text(1.0, f64::NEG_INFINITY, f64::INFINITY, false))
}

/// The canonical text of a colour function in a specified value.
pub(crate) fn specified(t: &[Token]) -> Option<String> {
    let mut c = Cursor::new(t, Units::default());
    let tree = Tree::parse(&mut c)?;
    c.done().then(|| tree.text())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::tokenize;

    fn computed(s: &str) -> String {
        let t = tokenize(s);
        let mut c = Cursor::new(&t, Units::default());
        match read(&mut c).filter(|_| c.done()) {
            Some(c) => c.map_or("currentcolor".into(), text),
            None => "invalid".into(),
        }
    }

    #[test]
    fn worked_out() {
        for (css, out) in [
            ("hsl(120 30% 50%)", "rgb(89, 166, 89)"),
            ("hsl(120 30 none / .5)", "hsl(120 30% none / 0.5)"),
            ("lab(400 0 10/50%)", "lab(100 0 10 / 0.5)"),
            ("color(xyz .2 none 25%)", "color(xyz-d65 0.2 none 0.25)"),
            ("lch(from oklch(none 0.2 none) l c h)", "lch(none 2.65039 none)"),
            ("hsl(from hsl(180 none none) h s l)", "hsl(180 none none)"),
            ("color-mix(in hsl decreasing hue, red, transparent)", "color(srgb 1 0 0 / 0.5)"),
            ("color-mix(in lch, lch(10 20 30deg), lch(none none none))", "lch(10 20 30)"),
            ("rgb(from red r calc(r / 5) b / 50%)", "color(srgb 1 0.2 0 / 0.5)"),
            ("color-layers(multiply, rgb(255 0 0), rgb(0 255 0))", "color(srgb 0 0 0)"),
            ("alpha(from red / none)", "color(srgb 1 0 0 / none)"),
            ("rgb(1, 2% 3)", "invalid"),
            ("rgb(1, 2%, 3)", "invalid"),
            ("hsl(1, 2, 3)", "invalid"),
            ("lab(1deg 2 3)", "invalid"),
        ] {
            assert_eq!(computed(css), out, "{css}");
        }
    }

    #[test]
    fn there_and_back() {
        let v = [0.7, 0.3, 0.1];
        for s in Space::ALL {
            let r = s.convert(Space::Srgb, Space::Srgb.convert(s, v));
            assert!((0..3).all(|i| (r[i] - v[i]).abs() < 1e-6), "{s:?}: {r:?}");
        }
    }

    #[test]
    fn as_written() {
        for (css, out) in [
            ("rgba(from rgb(20%, 40%, 60%, 80%) r g b / alpha)", "rgb(from rgba(51, 102, 153, 0.8) r g b / alpha)"),
            ("lab(calc(50%) 50% 0.5)", "lab(calc(50%) 62.5 0.5)"),
            ("color-mix(in hsl shorter hue, red 10%, blue)", "color-mix(in hsl, red 10%, blue 90%)"),
            ("color-mix(in oklab, red, blue 50%)", "color-mix(red, blue)"),
            ("lab(from lab(50 -30 40) calc(l - 20) a b)", "lab(from lab(50 -30 40) calc(-20 + l) a b)"),
            ("hsl(calc(50deg + (sign(1em - 10px) * 10deg)), 0%, 0%, 50%)", "hsl(calc(50deg + (10deg * sign(1em - 10px))) 0 0 / 0.5)"),
        ] {
            assert_eq!(specified(&tokenize(css)).unwrap_or_default(), out, "{css}");
        }
    }
}
