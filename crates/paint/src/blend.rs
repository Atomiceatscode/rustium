//! Compositing operators and blend modes (Compositing and Blending Level 1).

use crate::canvas::{Canvas, Clip, Pixel};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operator {
    SourceOver,
    SourceIn,
    SourceOut,
    SourceAtop,
    DestinationOver,
    DestinationIn,
    DestinationOut,
    DestinationAtop,
    Lighter,
    Copy,
    Xor,
    Clear,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

use Operator::*;
const NAMES: [(&str, Operator); 27] = [
    ("source-over", SourceOver),
    ("source-in", SourceIn),
    ("source-out", SourceOut),
    ("source-atop", SourceAtop),
    ("destination-over", DestinationOver),
    ("destination-in", DestinationIn),
    ("destination-out", DestinationOut),
    ("destination-atop", DestinationAtop),
    ("lighter", Lighter),
    ("copy", Copy),
    ("xor", Xor),
    ("clear", Clear),
    ("multiply", Multiply),
    ("screen", Screen),
    ("overlay", Overlay),
    ("darken", Darken),
    ("lighten", Lighten),
    ("color-dodge", ColorDodge),
    ("color-burn", ColorBurn),
    ("hard-light", HardLight),
    ("soft-light", SoftLight),
    ("difference", Difference),
    ("exclusion", Exclusion),
    ("hue", Hue),
    ("saturation", Saturation),
    ("color", Color),
    ("luminosity", Luminosity),
];

impl Operator {
    /// Whether nothing changes where a layer is transparent.
    pub(crate) fn leaves(self) -> bool {
        matches!(self, SourceOver | Lighter | DestinationOver | DestinationOut | Xor | SourceAtop) || self as u8 >= Multiply as u8
    }
    pub fn from_name(s: &str) -> Option<Operator> {
        NAMES.iter().find(|n| n.0 == s).map(|n| n.1)
    }
    pub fn name(self) -> &'static str {
        NAMES.iter().find(|n| n.1 == self).map_or("source-over", |n| n.0)
    }
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}
fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    let c = c.map(|v| v + d);
    let l = lum(c);
    let (lo, hi) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
    if lo < 0.0 {
        c.map(|v| l + (v - l) * l / (l - lo))
    } else if hi > 1.0 {
        c.map(|v| l + (v - l) * (1.0 - l) / (hi - l))
    } else {
        c
    }
}
fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}
fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let lo = c[0].min(c[1]).min(c[2]);
    let range = sat(c);
    if range <= 0.0 { [0.0; 3] } else { c.map(|v| (v - lo) * s / range) }
}

/// The colour a mode mixes from a backdrop `b` and a source `s`.
fn mix(op: Operator, b: [f32; 3], s: [f32; 3]) -> [f32; 3] {
    let hard = |b: f32, s: f32| if s <= 0.5 { b * 2.0 * s } else { b + (2.0 * s - 1.0) - b * (2.0 * s - 1.0) };
    let each = |f: &dyn Fn(f32, f32) -> f32| [f(b[0], s[0]), f(b[1], s[1]), f(b[2], s[2])];
    match op {
        Multiply => each(&|b, s| b * s),
        Screen => each(&|b, s| b + s - b * s),
        Overlay => each(&|b, s| hard(s, b)),
        Darken => each(&|b, s| b.min(s)),
        Lighten => each(&|b, s| b.max(s)),
        ColorDodge => each(&|b, s| if b == 0.0 { 0.0 } else if s >= 1.0 { 1.0 } else { (b / (1.0 - s)).min(1.0) }),
        ColorBurn => each(&|b, s| if b >= 1.0 { 1.0 } else if s <= 0.0 { 0.0 } else { 1.0 - ((1.0 - b) / s).min(1.0) }),
        HardLight => each(&hard),
        SoftLight => each(&|b, s| {
            if s <= 0.5 {
                b - (1.0 - 2.0 * s) * b * (1.0 - b)
            } else {
                let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
                b + (2.0 * s - 1.0) * (d - b)
            }
        }),
        Difference => each(&|b, s| (b - s).abs()),
        Exclusion => each(&|b, s| b + s - 2.0 * b * s),
        Hue => set_lum(set_sat(s, sat(b)), lum(b)),
        Saturation => set_lum(set_sat(b, sat(s)), lum(b)),
        Color => set_lum(s, lum(b)),
        Luminosity => set_lum(b, lum(s)),
        _ => s,
    }
}

/// Combines two premultiplied pixels.
fn combine(op: Operator, d: Pixel, s: Pixel) -> Pixel {
    combine_exact(op, d.map(|v| v as f32 / 255.0), s.map(|v| v as f32 / 255.0)).map(|v| (v * 255.0 + 0.5) as u8)
}

/// The same with values from 0 to 1.
pub fn combine_exact(op: Operator, d: [f32; 4], s: [f32; 4]) -> [f32; 4] {
    combine_deep(op, d, s).map(|v| v.clamp(0.0, 1.0))
}
/// The same with colours that may go beyond that.
pub fn combine_deep(op: Operator, d: [f32; 4], s: [f32; 4]) -> [f32; 4] {
    let (ad, a_s) = (d[3], s[3]);
    let (fs, fd) = match op {
        SourceIn => (ad, 0.0),
        SourceOut => (1.0 - ad, 0.0),
        SourceAtop => (ad, 1.0 - a_s),
        DestinationOver => (1.0 - ad, 1.0),
        DestinationIn => (0.0, a_s),
        DestinationOut => (0.0, 1.0 - a_s),
        DestinationAtop => (1.0 - ad, a_s),
        Lighter => (1.0, 1.0),
        Copy => (1.0, 0.0),
        Clear => (0.0, 0.0),
        Xor => (1.0 - ad, 1.0 - a_s),
        _ => (1.0, 1.0 - a_s),
    };
    let mut out = [0.0; 4];
    for i in 0..4 {
        out[i] = s[i] * fs + d[i] * fd;
    }
    if op as u8 >= Multiply as u8 && ad > 0.0 && a_s > 0.0 {
        let plain = |p: [f32; 4]| [p[0] / p[3], p[1] / p[3], p[2] / p[3]];
        let m = mix(op, plain(d), plain(s));
        for i in 0..3 {
            out[i] = (1.0 - a_s) * d[i] + (1.0 - ad) * s[i] + ad * a_s * m[i];
        }
    }
    out[3] = out[3].clamp(0.0, 1.0);
    out
}

/// Puts a layer onto a canvas. Operators that remove what is underneath
/// affect everything inside the clip.
pub fn composite(to: &mut Canvas, layer: &Canvas, op: Operator, clip: &Clip) {
    let leaves = op.leaves();
    let mut area = clip.bounds.intersect(&to.bounds());
    if leaves {
        area = area.intersect(&layer.used());
    }
    if area.is_empty() {
        return;
    }
    if op == SourceOver && clip.is_plain() && area == layer.used().intersect(&to.bounds()) {
        return to.draw_layer(layer, 1.0);
    }
    if let Some(r) = to.notes() {
        return r.composite(layer, op, clip, area);
    }
    if to.deep().is_some() {
        return to.mix_layer(layer, 1.0, op, clip, &area);
    }
    to.mark(&area);
    let plain = clip.is_plain();
    let (from, base) = (layer.bounds(), to.bounds());
    let w = to.width as usize;
    let rows = (area.y0 - base.y0) as usize * w..(area.y1 - base.y0) as usize * w;
    crate::canvas::each_row(&mut to.pixels[rows], w, |i, row| {
        let y = area.y0 + i as i32;
        // Neighbours are often the same.
        let mut last = ([0; 4], [0; 4], combine(op, [0; 4], [0; 4]));
        for x in area.x0..area.x1 {
            let c = if plain { 1.0 } else { clip.coverage(x, y) };
            if c <= 0.0 {
                continue;
            }
            let inside = x >= from.x0 && x < from.x1 && y >= from.y0 && y < from.y1;
            let s = if inside { layer.pixels[((y - from.y0) * layer.width + x - from.x0) as usize] } else { [0; 4] };
            let d = &mut row[(x - base.x0) as usize];
            if s[3] == 0 && leaves {
                continue;
            }
            if (last.0, last.1) != (*d, s) {
                last = (*d, s, combine(op, *d, s));
            }
            let r = last.2;
            *d = if c >= 1.0 {
                r
            } else {
                let mut o = *d;
                for i in 0..4 {
                    o[i] = (o[i] as f32 + (r[i] as f32 - o[i] as f32) * c + 0.5) as u8;
                }
                o
            };
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operators() {
        let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
        assert_eq!(combine(SourceOver, red, blue), blue);
        assert_eq!(combine(DestinationOver, red, blue), red);
        assert_eq!(combine(Xor, red, blue), [0; 4]);
        assert_eq!(combine(Lighter, red, blue), [255, 0, 255, 255]);
        assert_eq!(combine(Multiply, red, blue), [0, 0, 0, 255]);
        assert_eq!(combine(Screen, red, blue), [255, 0, 255, 255]);
        assert_eq!(combine(Difference, [255; 4], red), [0, 255, 255, 255]);
        assert_eq!(Operator::from_name("color-burn").map(Operator::name), Some("color-burn"));
    }
}
