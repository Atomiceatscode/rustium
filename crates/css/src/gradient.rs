//! Gradients (CSS Images 4 §3): their syntax, and the colours along their
//! line in any interpolation space.

use crate::cssom::{color, lp, num};
use crate::properties::position;
use crate::style::Extent;
use crate::tokenizer::Token;
use crate::values::{Color, Cursor as Cur, Lp};

/// A place along the line, in pixels and as a fraction of its length. Turns
/// count as the length of a conic gradient.
type At = (f32, f32);

#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    /// `None` is `currentcolor`.
    Color(Option<Color>, Option<At>),
    /// Where the colours on both sides are mixed equally.
    Hint(At),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    /// The angle runs clockwise from straight up. A corner is the signs of
    /// its direction.
    Linear { corner: Option<(f32, f32)>, angle: f32 },
    Radial { circle: bool, extent: Extent, center: (Lp, Lp) },
    Conic { from: f32, center: (Lp, Lp) },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    Srgb,
    SrgbLinear,
    DisplayP3,
    A98,
    ProPhoto,
    Rec2020,
    Lab,
    Oklab,
    XyzD50,
    XyzD65,
    Hsl,
    Hwb,
    Lch,
    Oklch,
}
const SPACES: [(&str, Space); 15] = [
    ("srgb", Space::Srgb),
    ("srgb-linear", Space::SrgbLinear),
    ("display-p3", Space::DisplayP3),
    ("a98-rgb", Space::A98),
    ("prophoto-rgb", Space::ProPhoto),
    ("rec2020", Space::Rec2020),
    ("lab", Space::Lab),
    ("oklab", Space::Oklab),
    ("xyz-d65", Space::XyzD65),
    ("xyz", Space::XyzD65),
    ("xyz-d50", Space::XyzD50),
    ("hsl", Space::Hsl),
    ("hwb", Space::Hwb),
    ("lch", Space::Lch),
    ("oklch", Space::Oklch),
];

/// Which way round the hue goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hue {
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub line: Line,
    pub stops: Vec<Stop>,
    pub repeating: bool,
    pub space: Space,
    pub hue: Hue,
    /// Some colours use the newer syntaxes, which are mixed in Oklab unless
    /// something else is asked for.
    pub modern: bool,
}

fn is_modern(t: &[Token]) -> bool {
    let new = ["oklab", "oklch", "lab", "lch", "color", "color-mix"];
    t.iter().any(|t| matches!(t, Token::Function(f) if new.iter().any(|n| f.eq_ignore_ascii_case(n))))
}

/// `in <space> [<hue> hue]`.
pub(crate) fn method(c: &mut Cur) -> Option<(Space, Hue)> {
    c.eat_ident("in").then_some(())?;
    let k = c.ident()?;
    let space = SPACES.iter().find(|s| s.0 == k)?.1;
    let mut hue = Hue::Shorter;
    if matches!(space, Space::Hsl | Space::Hwb | Space::Lch | Space::Oklch) {
        let set = c.attempt(|c| {
            let h = match c.ident()?.as_str() {
                "shorter" => Hue::Shorter,
                "longer" => Hue::Longer,
                "increasing" => Hue::Increasing,
                "decreasing" => Hue::Decreasing,
                _ => return None,
            };
            c.eat_ident("hue").then_some(h)
        });
        hue = set.unwrap_or(hue);
    }
    Some((space, hue))
}

/// Parses what is in the parentheses of a gradient, by the function's name.
pub fn parse(name: &str, c: &mut Cur) -> Option<Gradient> {
    let old = name.strip_prefix("-webkit-");
    let plain = old.unwrap_or(name);
    if plain == "gradient" {
        return ancient(c);
    }
    let repeating = plain.starts_with("repeating-");
    let modern = is_modern(c.t);
    let mut way = None;
    let found = c.i;
    let mut line = match plain.strip_prefix("repeating-").unwrap_or(plain) {
        "linear-gradient" => Line::Linear { corner: None, angle: 180.0 },
        "radial-gradient" => Line::Radial { circle: false, extent: Extent::default(), center: middle() },
        "conic-gradient" if old.is_none() => Line::Conic { from: 0.0, center: middle() },
        _ => return None,
    };
    // Without a comma after it, this is the first colour.
    let first_is_color = c.color().is_some();
    c.i = found;
    if !first_is_color {
        let mut ellipse = false;
        while !c.eat(&Token::Comma) {
            if c.done() {
                return None;
            }
            if way.is_none() {
                way = c.attempt(method);
                if way.is_some() {
                    continue;
                }
            }
            match &mut line {
                Line::Linear { corner, angle } => {
                    let to = c.eat_ident("to");
                    let bare = matches!(c.peek(), Some(Token::Number(n)) if *n != 0.0);
                    if let Some(a) = c.number() {
                        if to || bare {
                            return None;
                        }
                        *angle = if old.is_some() { 90.0 - a } else { a };
                        continue;
                    }
                    let (mut x, mut y) = (0.0f32, 0.0f32);
                    let mut count = 0;
                    while let Some(k) = c.attempt(|c| c.ident().filter(|k| k != "in")) {
                        match k.as_str() {
                            "left" if x == 0.0 => x = -1.0,
                            "right" if x == 0.0 => x = 1.0,
                            "top" if y == 0.0 => y = -1.0,
                            "bottom" if y == 0.0 => y = 1.0,
                            _ => return None,
                        }
                        count += 1;
                    }
                    if count == 0 || to == old.is_some() {
                        return None;
                    }
                    if !to {
                        (x, y) = (-x, -y);
                    }
                    if x != 0.0 && y != 0.0 {
                        *corner = Some((x, y));
                    }
                    *angle = x.atan2(-y).to_degrees();
                }
                Line::Radial { circle, extent, center } => {
                    if c.eat_ident("circle") {
                        *circle = true;
                    } else if c.eat_ident("ellipse") {
                        ellipse = true;
                    } else if c.eat_ident("at") {
                        *center = position(c)?;
                    } else if let Some(p) = if old.is_some() { c.attempt(position) } else { None } {
                        // The prefixed form begins with the centre, and
                        // another argument may give the shape.
                        *center = p;
                        c.attempt(|c| {
                            c.eat(&Token::Comma).then_some(())?;
                            let word = c.peek().is_some_and(|t| ["circle", "ellipse"].iter().any(|w| t.is_ident(w)));
                            (word || extent_word(&mut c.clone()).is_some()).then_some(())
                        });
                        continue;
                    } else if let Some(x) = c.lp() {
                        *extent = match c.lp() {
                            Some(y) => Extent::Size(x, y),
                            None => {
                                *circle = true;
                                Extent::Size(x.clone(), x)
                            }
                        };
                    } else if let Some(e) = c.attempt(extent_word) {
                        *extent = e;
                    } else {
                        return None;
                    }
                    if ellipse && *circle || (*circle && matches!(extent, Extent::Size(x, y) if x != y)) {
                        return None;
                    }
                }
                Line::Conic { from, center } => {
                    if c.eat_ident("from") {
                        *from = c.number()?;
                    } else if c.eat_ident("at") {
                        *center = position(c)?;
                    } else {
                        return None;
                    }
                }
            }
        }
    }
    let conic = matches!(line, Line::Conic { .. });
    let stops = stops(c, conic)?;
    let usual = if modern { Space::Oklab } else { Space::Srgb };
    let (space, hue) = way.unwrap_or((usual, Hue::Shorter));
    Some(Gradient { line, stops, repeating, space, hue, modern })
}

fn middle() -> (Lp, Lp) {
    (Lp::pct(0.5), Lp::pct(0.5))
}

fn extent_word(c: &mut Cur) -> Option<Extent> {
    Some(match c.ident()?.as_str() {
        "closest-side" | "contain" => Extent::ClosestSide,
        "closest-corner" => Extent::ClosestCorner,
        "farthest-side" => Extent::FarthestSide,
        "farthest-corner" | "cover" => Extent::FarthestCorner,
        _ => return None,
    })
}

fn stops(c: &mut Cur, conic: bool) -> Option<Vec<Stop>> {
    let place = |c: &mut Cur| -> Option<At> {
        if conic {
            if let Some(a) = c.number() {
                return Some((0.0, a / 360.0));
            }
        }
        // Lengths mean nothing here and make the whole gradient invalid.
        c.attempt(|c| match c.lp()? {
            Lp::Linear { px, .. } if conic && px != 0.0 => None,
            Lp::Linear { px, pct } => Some((px, pct)),
            l => Some((l.resolve(0.0), l.resolve(1.0) - l.resolve(0.0))),
        })
    };
    let mut out = Vec::new();
    let mut colors = 0;
    loop {
        // The position may come first.
        let first = place(c);
        match c.color() {
            Some(v) => {
                let first = first.or_else(|| place(c));
                out.push(Stop::Color(v, first));
                if let (Some(_), Some(second)) = (first, place(c)) {
                    out.push(Stop::Color(v, Some(second)));
                }
                colors += 1;
            }
            None => {
                // Hints stand between two colours.
                let between = matches!(out.last(), Some(Stop::Color(..))) && c.peek() == Some(&Token::Comma);
                out.push(Stop::Hint(first.filter(|_| between)?));
            }
        }
        if !c.eat(&Token::Comma) {
            break;
        }
    }
    let ends = matches!(out.last(), Some(Stop::Color(..)));
    (c.done() && ends && colors > 0).then_some(out)
}

/// `-webkit-gradient(linear, left top, left bottom, from(red), to(blue))`,
/// as far as the points are on the edges of the box.
fn ancient(c: &mut Cur) -> Option<Gradient> {
    let radial = match c.ident()?.as_str() {
        "linear" => false,
        "radial" => true,
        _ => return None,
    };
    c.eat(&Token::Comma).then_some(())?;
    let from = position(c)?;
    c.eat(&Token::Comma).then_some(())?;
    if radial {
        c.number()?;
        c.eat(&Token::Comma).then_some(())?;
    }
    let to = position(c)?;
    let mut radius = 0.0;
    if radial {
        c.eat(&Token::Comma).then_some(())?;
        radius = c.number()?;
    }
    let mut list = Vec::new();
    while c.eat(&Token::Comma) {
        let Some(Token::Function(f)) = c.peek() else { return None };
        let f = f.to_ascii_lowercase();
        let mut a = c.enter()?;
        let at = match f.as_str() {
            "from" => 0.0,
            "to" => 1.0,
            "color-stop" => {
                let v = a.number().or_else(|| a.lp().map(|l| l.resolve(1.0)))?;
                a.eat(&Token::Comma);
                v
            }
            _ => return None,
        };
        list.push((at, a.color()?));
    }
    list.sort_by(|a, b| a.0.total_cmp(&b.0));
    if list.len() < 2 {
        return None;
    }
    let side = |l: &Lp| l.resolve(1.0);
    let (dx, dy) = (side(&to.0) - side(&from.0), side(&to.1) - side(&from.1));
    let line = if radial {
        Line::Radial { circle: true, extent: Extent::Size(Lp::px(radius), Lp::px(radius)), center: to }
    } else {
        let corner = (dx != 0.0 && dy != 0.0).then(|| (dx.signum(), dy.signum()));
        Line::Linear { corner, angle: dx.atan2(-dy).to_degrees() }
    };
    let stops = list.into_iter().map(|(at, c)| Stop::Color(c, Some((0.0, at)))).collect();
    Some(Gradient { line, stops, repeating: false, space: Space::Srgb, hue: Hue::Shorter, modern: false })
}

// ---- colours ----------------------------------------------------------

/// A colour on the way to being painted: red, green, blue and alpha from 0
/// to 1, premultiplied.
pub type Tint = [f32; 4];

const P3_TO_XYZ: [[f32; 3]; 3] =
    [[0.486_570_95, 0.265_667_7, 0.198_217_29], [0.228_974_56, 0.691_738_5, 0.079_286_91], [0.0, 0.045_113_38, 1.043_944_4]];
const A98_TO_XYZ: [[f32; 3]; 3] =
    [[0.576_669, 0.185_558_24, 0.188_228_65], [0.297_344_98, 0.627_363_57, 0.075_291_46], [0.027_031_36, 0.070_688_85, 0.991_337_54]];
const REC2020_TO_XYZ: [[f32; 3]; 3] =
    [[0.636_958_05, 0.144_616_9, 0.168_880_98], [0.262_700_2, 0.677_998_07, 0.059_301_716], [0.0, 0.028_072_693, 1.060_985_1]];
const PROPHOTO_TO_XYZ: [[f32; 3]; 3] =
    [[0.797_766_64, 0.135_181_3, 0.031_347_733], [0.288_074_83, 0.711_835_2, 0.000_089_936_94], [0.0, 0.0, 0.825_104_6]];
const D50_TO_D65: [[f32; 3]; 3] =
    [[0.955_473_4, -0.023_098_455, 0.063_259_24], [-0.028_369_71, 1.009_995_4, 0.021_041_44], [0.012_314_015, -0.020_507_65, 1.330_365_9]];
const XYZ_TO_SRGB: [[f32; 3]; 3] =
    [[3.240_97, -1.537_383_2, -0.498_610_76], [-0.969_243_65, 1.875_967_5, 0.041_555_06], [0.055_630_08, -0.203_976_96, 1.056_971_5]];

fn linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}
fn gamma(v: f32) -> f32 {
    if v <= 0.0031308 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}
fn inverse(m: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let m = m.map(|r| r.map(f64::from));
    let minor = |r: usize, c: usize| {
        let (a, b, x, y) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
        m[a][x] * m[b][y] - m[a][y] * m[b][x]
    };
    let det = (0..3).map(|c| m[0][c] * minor(0, c)).sum::<f64>();
    [0, 1, 2].map(|r| [0, 1, 2].map(|c| (minor(c, r) / det) as f32))
}
fn times(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2])
}
const TO_LMS: [[f32; 3]; 3] = [
    [0.412_221_47, 0.536_332_54, 0.051_445_99],
    [0.211_903_5, 0.680_699_5, 0.107_396_96],
    [0.088_302_46, 0.281_718_84, 0.629_978_7],
];
const TO_OKLAB: [[f32; 3]; 3] = [
    [0.210_454_26, 0.793_617_8, -0.004_072_047],
    [1.977_998_5, -2.428_592_2, 0.450_593_7],
    [0.025_904_037, 0.782_771_77, -0.808_675_77],
];
const FROM_OKLAB: [[f32; 3]; 3] = [
    [1.0, 0.396_337_78, 0.215_803_76],
    [1.0, -0.105_561_346, -0.063_854_17],
    [1.0, -0.089_484_18, -1.291_485_5],
];
const FROM_LMS: [[f32; 3]; 3] = [
    [4.076_741_7, -3.307_711_6, 0.230_969_94],
    [-1.268_438, 2.609_757_4, -0.341_319_4],
    [-0.0041960863, -0.703_418_6, 1.707_614_7],
];
/// Linear sRGB to and from XYZ with a D50 white.
const TO_D50: [[f32; 3]; 3] =
    [[0.4360747, 0.3850649, 0.1430804], [0.2225045, 0.7168786, 0.0606169], [0.0139322, 0.0971045, 0.7141733]];
const TO_D65: [[f32; 3]; 3] =
    [[0.4123908, 0.3575843, 0.1804808], [0.212639, 0.7151687, 0.0721923], [0.0193308, 0.1191948, 0.9505322]];
const FROM_D50: [[f32; 3]; 3] =
    [[3.1338561, -1.6168667, -0.4906146], [-0.9787684, 1.9161415, 0.033454], [0.0719453, -0.2289914, 1.4052427]];
const WHITE: [f32; 3] = [0.96422, 1.0, 0.82521];

fn polar(v: [f32; 3]) -> [f32; 3] {
    [v[0], v[1].hypot(v[2]), v[2].atan2(v[1]).to_degrees().rem_euclid(360.0)]
}
fn flat(v: [f32; 3]) -> [f32; 3] {
    let (s, c) = v[2].to_radians().sin_cos();
    [v[0], v[1] * c, v[1] * s]
}
fn hue_of(v: [f32; 3]) -> f32 {
    let (max, min) = (v[0].max(v[1]).max(v[2]), v[0].min(v[1]).min(v[2]));
    let d = max - min;
    if d <= 0.0 {
        return 0.0;
    }
    let h = if max == v[0] {
        (v[1] - v[2]) / d
    } else if max == v[1] {
        (v[2] - v[0]) / d + 2.0
    } else {
        (v[0] - v[1]) / d + 4.0
    };
    (h * 60.0).rem_euclid(360.0)
}
fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [f32; 3] {
    [0.0, 8.0, 4.0].map(|n| {
        let k = (n + h.rem_euclid(360.0) / 30.0) % 12.0;
        l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    })
}

impl Space {
    /// The component that is an angle.
    fn hue(self) -> Option<usize> {
        match self {
            Space::Hsl | Space::Hwb => Some(0),
            Space::Lch | Space::Oklch => Some(2),
            _ => None,
        }
    }
    pub(crate) fn encode(self, v: [f32; 3]) -> [f32; 3] {
        let (max, min) = (v[0].max(v[1]).max(v[2]), v[0].min(v[1]).min(v[2]));
        match self {
            Space::SrgbLinear | Space::XyzD50 | Space::XyzD65 => v.map(linear),
            Space::Oklab => times(&TO_OKLAB, times(&TO_LMS, v.map(linear)).map(f32::cbrt)),
            Space::Oklch => polar(Space::Oklab.encode(v)),
            Space::Lab => {
                let p = times(&TO_D50, v.map(linear));
                let f = |i: usize| {
                    let t = p[i] / WHITE[i];
                    if t > 0.008856452 { t.cbrt() } else { (903.2963 * t + 16.0) / 116.0 }
                };
                [116.0 * f(1) - 16.0, 500.0 * (f(0) - f(1)), 200.0 * (f(1) - f(2))]
            }
            Space::Lch => polar(Space::Lab.encode(v)),
            Space::Hsl => {
                let l = (max + min) / 2.0;
                let s = if max == min { 0.0 } else { (max - l) / l.min(1.0 - l) };
                [hue_of(v), s, l]
            }
            Space::Hwb => [hue_of(v), min, 1.0 - max],
            // The other RGB spaces are close enough to this one.
            _ => v,
        }
    }
    /// The spaces that `color()` knows.
    pub(crate) fn named(name: &str) -> Option<Space> {
        let polar = |s| matches!(s, Space::Lab | Space::Oklab | Space::Hsl | Space::Hwb | Space::Lch | Space::Oklch);
        SPACES.iter().find(|s| s.0.eq_ignore_ascii_case(name)).map(|s| s.1).filter(|&s| !polar(s))
    }
    /// The other way round.
    pub(crate) fn from_srgb(self, v: [f32; 3]) -> [f32; 3] {
        let power = |v: f32, e: f32| v.signum() * v.abs().powf(e);
        let xyz = || times(&TO_D65, v.map(linear));
        match self {
            Space::SrgbLinear => v.map(linear),
            Space::XyzD50 => times(&TO_D50, v.map(linear)),
            Space::XyzD65 => xyz(),
            Space::DisplayP3 => times(&inverse(&P3_TO_XYZ), xyz()).map(gamma),
            Space::A98 => times(&inverse(&A98_TO_XYZ), xyz()).map(|v| power(v, 256.0 / 563.0)),
            Space::Rec2020 => times(&inverse(&REC2020_TO_XYZ), xyz()).map(|v| power(v, 1.0 / 2.4)),
            Space::ProPhoto => {
                let f = |v: f32| if v.abs() < 1.0 / 512.0 { v * 16.0 } else { power(v, 1.0 / 1.8) };
                times(&inverse(&PROPHOTO_TO_XYZ), times(&TO_D50, v.map(linear))).map(f)
            }
            _ => v,
        }
    }
    /// Converts a colour of one of those spaces (CSS Color 4 §10).
    pub(crate) fn to_srgb(self, v: [f32; 3]) -> [f32; 3] {
        let power = |v: f32, e: f32| v.signum() * v.abs().powf(e);
        let xyz = match self {
            Space::SrgbLinear => return v.map(gamma),
            Space::XyzD65 => v,
            Space::XyzD50 => times(&D50_TO_D65, v),
            Space::DisplayP3 => times(&P3_TO_XYZ, v.map(linear)),
            Space::A98 => times(&A98_TO_XYZ, v.map(|v| power(v, 563.0 / 256.0))),
            Space::Rec2020 => times(&REC2020_TO_XYZ, v.map(|v| power(v, 2.4))),
            Space::ProPhoto => {
                let f = |v: f32| if v.abs() <= 16.0 / 512.0 { v / 16.0 } else { power(v, 1.8) };
                times(&D50_TO_D65, times(&PROPHOTO_TO_XYZ, v.map(f)))
            }
            _ => return v,
        };
        times(&XYZ_TO_SRGB, xyz).map(gamma)
    }
    fn decode(self, v: [f32; 3]) -> [f32; 3] {
        match self {
            Space::SrgbLinear | Space::XyzD50 | Space::XyzD65 => v.map(gamma),
            Space::Oklab => times(&FROM_LMS, times(&FROM_OKLAB, v).map(|v| v * v * v)).map(gamma),
            Space::Oklch => Space::Oklab.decode(flat(v)),
            Space::Lab => {
                let fy = (v[0] + 16.0) / 116.0;
                let f = [fy + v[1] / 500.0, fy, fy - v[2] / 200.0];
                let p = std::array::from_fn(|i| {
                    WHITE[i] * if f[i] > 6.0 / 29.0 { f[i].powi(3) } else { (116.0 * f[i] - 16.0) / 903.2963 }
                });
                times(&FROM_D50, p).map(gamma)
            }
            Space::Lch => Space::Lab.decode(flat(v)),
            Space::Hsl => hsl_to_rgb(v[0], v[1], v[2]),
            Space::Hwb => {
                if v[1] + v[2] >= 1.0 {
                    return [v[1] / (v[1] + v[2]); 3];
                }
                hsl_to_rgb(v[0], 1.0, 0.5).map(|x| x * (1.0 - v[1] - v[2]) + v[1])
            }
            _ => v,
        }
    }
    /// Whether a colour has no hue to speak of.
    fn is_gray(self, v: [f32; 3]) -> bool {
        match self {
            Space::Hsl => v[1] < 1e-3,
            Space::Hwb => v[1] + v[2] > 0.999,
            Space::Lch => v[1] < 0.015,
            _ => v[1] < 4e-4,
        }
    }
}

fn plain(c: Color) -> ([f32; 3], f32) {
    ([c.r, c.g, c.b].map(|v| v as f32 / 255.0), c.a as f32 / 255.0)
}
pub fn tint(c: Color) -> Tint {
    let (v, a) = plain(c);
    [v[0] * a, v[1] * a, v[2] * a, a]
}

/// Mixes two colours in a space.
pub fn mix(space: Space, hue: Hue, a: Color, b: Color, t: f32) -> Tint {
    let ((ca, aa), (cb, ab)) = (plain(a), plain(b));
    let (mut p, mut q) = (space.encode(ca), space.encode(cb));
    let alpha = aa + (ab - aa) * t;
    if let Some(h) = space.hue() {
        // A missing hue is that of the other colour.
        match (space.is_gray(p) || aa == 0.0, space.is_gray(q) || ab == 0.0) {
            (true, false) => p[h] = q[h],
            (false, true) => q[h] = p[h],
            _ => {}
        }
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
    let mut out = [0.0; 3];
    for i in 0..3 {
        out[i] = if space.hue() == Some(i) {
            p[i] + (q[i] - p[i]) * t
        } else if alpha > 0.0 {
            (p[i] * aa * (1.0 - t) + q[i] * ab * t) / alpha
        } else {
            0.0
        };
    }
    let v = space.decode(out).map(|v| v.clamp(0.0, 1.0) * alpha);
    [v[0], v[1], v[2], alpha]
}

impl Gradient {
    /// The colours along the line with their places as fractions of its
    /// length, close enough together to be mixed plainly in between.
    pub fn ramp(&self, length: f32, current: Color) -> Vec<(f32, Tint)> {
        let along = |(px, pct): At| pct + if length > 0.0 { px / length } else { 0.0 };
        let n = self.stops.len();
        let mut at: Vec<Option<f32>> = self
            .stops
            .iter()
            .map(|s| match s {
                Stop::Color(_, p) => p.map(along),
                Stop::Hint(p) => Some(along(*p)),
            })
            .collect();
        at[0] = at[0].or(Some(0.0));
        at[n - 1] = at[n - 1].or(Some(1.0));
        let mut max = f32::NEG_INFINITY;
        for a in at.iter_mut().flatten() {
            max = max.max(*a);
            *a = max;
        }
        // Stops without a place are spread evenly.
        for i in 1..n {
            if at[i].is_none() {
                let end = (i..n).find(|&j| at[j].is_some()).unwrap_or(n - 1);
                let (a, b) = (at[i - 1].unwrap_or(0.0), at[end].unwrap_or(1.0));
                at[i] = Some(a + (b - a) / (end - i + 1) as f32);
            }
        }
        let mut out: Vec<(f32, Tint)> = Vec::new();
        let mut last: Option<(f32, Color)> = None;
        let mut hint = None;
        for (s, t) in self.stops.iter().zip(at) {
            let t = t.unwrap_or(0.0);
            let c = match s {
                Stop::Hint(_) => {
                    hint = Some(t);
                    continue;
                }
                Stop::Color(c, _) => c.unwrap_or(current),
            };
            if let Some((t0, c0)) = last {
                // Where the halfway point is between the two.
                let h = hint.take().filter(|_| t > t0).map(|h: f32| ((h - t0) / (t - t0)).clamp(0.0, 1.0));
                match h {
                    Some(h) if h <= 0.0 => out.push((t0, tint(c))),
                    Some(h) if h >= 1.0 => out.push((t, tint(c0))),
                    _ if t > t0 && (self.space != Space::Srgb || h.is_some_and(|h| h != 0.5)) => {
                        let power = h.map_or(1.0, |h| 0.5f32.ln() / h.ln());
                        const PARTS: i32 = 32;
                        for i in 1..PARTS {
                            let f = i as f32 / PARTS as f32;
                            out.push((t0 + (t - t0) * f, mix(self.space, self.hue, c0, c, f.powf(power))));
                        }
                    }
                    _ => {}
                }
            }
            out.push((t, tint(c)));
            last = Some((t, c));
        }
        // Repeating something without a length gives its last colour.
        if let (true, Some(&(b, c))) = (self.repeating && out[0].0 >= out[out.len() - 1].0, out.last()) {
            return vec![(b, c), (b, c)];
        }
        out
    }

    pub fn text(&self, current: Color) -> String {
        let mut head = Vec::new();
        let at = |c: &(Lp, Lp)| (*c != middle()).then(|| format!("at {} {}", lp(&c.0), lp(&c.1)));
        let name = match &self.line {
            Line::Linear { corner, angle } => {
                match corner {
                    Some((x, y)) => {
                        let (x, y) = (if *x < 0.0 { "left" } else { "right" }, if *y < 0.0 { "top" } else { "bottom" });
                        head.push(format!("to {x} {y}"));
                    }
                    None if (*angle - 180.0).abs() < 1e-3 => {}
                    None => head.push(num(*angle) + "deg"),
                }
                "linear"
            }
            Line::Radial { circle, extent, center } => {
                if *circle && !matches!(extent, Extent::Size(..)) {
                    head.push("circle".into());
                }
                match extent {
                    Extent::ClosestSide => head.push("closest-side".into()),
                    Extent::ClosestCorner => head.push("closest-corner".into()),
                    Extent::FarthestSide => head.push("farthest-side".into()),
                    Extent::FarthestCorner => {}
                    Extent::Size(x, _) if *circle => head.push(lp(x)),
                    Extent::Size(x, y) => head.push(format!("{} {}", lp(x), lp(y))),
                }
                head.extend(at(center));
                "radial"
            }
            Line::Conic { from, center } => {
                if *from != 0.0 {
                    head.push(format!("from {}deg", num(*from)));
                }
                head.extend(at(center));
                "conic"
            }
        };
        let usual = if self.modern { Space::Oklab } else { Space::Srgb };
        if self.space != usual {
            let hue = match self.hue {
                Hue::Shorter => "",
                Hue::Longer => " longer hue",
                Hue::Increasing => " increasing hue",
                Hue::Decreasing => " decreasing hue",
            };
            head.push(format!("in {}{hue}", SPACES.iter().find(|s| s.1 == self.space).map_or("srgb", |s| s.0)));
        }
        let conic = matches!(self.line, Line::Conic { .. });
        let place = |&(px, pct): &At| match (px, pct) {
            (0.0, p) if conic => num(p * 100.0) + "%",
            (px, 0.0) if px != 0.0 => num(px) + "px",
            (0.0, p) => num(p * 100.0) + "%",
            (px, pct) => lp(&Lp::Linear { px, pct }),
        };
        let mut parts = if head.is_empty() { Vec::new() } else { vec![head.join(" ")] };
        parts.extend(self.stops.iter().map(|s| match s {
            Stop::Color(c, None) => color(c.unwrap_or(current)),
            Stop::Color(c, Some(p)) => format!("{} {}", color(c.unwrap_or(current)), place(p)),
            Stop::Hint(p) => place(p),
        }));
        format!("{}{name}-gradient({})", if self.repeating { "repeating-" } else { "" }, parts.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::tokenize;
    use crate::values::Units;

    fn gradient(s: &str) -> Option<Gradient> {
        let t = tokenize(s);
        let mut c = Cur::new(&t, Units::default());
        let Some(Token::Function(f)) = c.peek() else { return None };
        parse(f, &mut c.enter()?)
    }
    fn text(s: &str) -> String {
        gradient(s).map_or("invalid".into(), |g| g.text(Color::BLACK))
    }

    #[test]
    fn syntax() {
        assert_eq!(text("linear-gradient(red, 30%, blue)"), "linear-gradient(rgb(255, 0, 0), 30%, rgb(0, 0, 255))");
        assert_eq!(
            text("conic-gradient(from 45deg at 10px 20px in oklch longer hue, red 0deg 90deg, blue)"),
            "conic-gradient(from 45deg at 10px 20px in oklch longer hue, rgb(255, 0, 0) 0%, rgb(255, 0, 0) 25%, rgb(0, 0, 255))"
        );
        assert_eq!(text("-webkit-linear-gradient(left, red, blue)"), text("linear-gradient(90deg, red, blue)"));
        assert_eq!(text("-webkit-gradient(linear, 0 0, 0 100%, from(red), to(blue))"), "linear-gradient(rgb(255, 0, 0) 0%, rgb(0, 0, 255) 100%)");
        for bad in ["linear-gradient(red, 10%)", "linear-gradient(10%, red, blue)", "linear-gradient(left, red, blue)", "conic-gradient(red 5px, blue)"] {
            assert_eq!(text(bad), "invalid", "{bad}");
        }
    }

    #[test]
    fn colours_between() {
        for s in SPACES {
            let (a, b) = (Color::rgb(200, 30, 90), Color::rgb(20, 230, 120));
            for (t, want) in [(0.0, a), (1.0, b)] {
                let got = mix(s.1, Hue::Shorter, a, b, t);
                let want = tint(want);
                assert!(got.iter().zip(want).all(|(x, y)| (x - y).abs() < 0.004), "{} {got:?} {want:?}", s.0);
            }
        }
        // The hint is where both are mixed equally.
        let r = gradient("linear-gradient(black, 25%, white)").unwrap().ramp(100.0, Color::BLACK);
        let quarter = r.iter().find(|s| s.0 >= 0.25).unwrap();
        assert!((quarter.1[0] - 0.5).abs() < 0.01, "{quarter:?}");
        let r = gradient("linear-gradient(red, lime, blue 50px, red 20%, blue)").unwrap().ramp(100.0, Color::BLACK);
        assert_eq!(r.iter().map(|s| s.0).collect::<Vec<_>>(), [0.0, 0.25, 0.5, 0.5, 1.0]);
    }
}
