//! The `filter` element (Filter Effects 1): a graph of steps that each make
//! a picture from others.

use super::noise::Noise;
use super::refs::Mode;
use super::{href, length, numbers, Renderer};
use crate::canvas::{premultiply, Bounds, Canvas, Clip, Matrix, Rect};
use crate::{blend, effects, Operator};
use rustium_css::effects::Filter;
use rustium_css::values::{Cursor, Units};
use rustium_css::Color;
use rustium_dom::{Element, NodeId};
use rustium_dom::quick::HashMap;
use std::rc::Rc;

type Pixel = [f32; 4];

/// Premultiplied colours from 0 to 1. All pictures of a filter have the same
/// size.
#[derive(Clone)]
struct Picture {
    pixels: Vec<Pixel>,
    /// In linear light rather than sRGB.
    linear: bool,
}

fn to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}
fn to_srgb(v: f32) -> f32 {
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// Applies a function to the colours without their alpha.
fn plainly(p: Pixel, f: impl Fn([f32; 4]) -> [f32; 4]) -> Pixel {
    let a = p[3];
    let c = if a > 0.0 { [p[0] / a, p[1] / a, p[2] / a, a] } else { [0.0; 4] };
    let o = f(c).map(|v| v.clamp(0.0, 1.0));
    [o[0] * o[3], o[1] * o[3], o[2] * o[3], o[3]]
}

fn over(s: &Pixel, d: &Pixel) -> Pixel {
    std::array::from_fn(|i| s[i] + d[i] * (1.0 - s[3]))
}

/// A colour with alpha again, after steps that work on premultiplied ones.
fn valid(o: Pixel) -> Pixel {
    let o = o.map(|v| v.clamp(0.0, 1.0));
    [o[0].min(o[3]), o[1].min(o[3]), o[2].min(o[3]), o[3]]
}

impl Picture {
    fn filled(n: usize, c: Pixel, linear: bool) -> Picture {
        Picture { pixels: vec![c; n], linear }
    }
    fn of(c: &Canvas) -> Picture {
        Picture { pixels: c.pixels.iter().map(|p| p.map(|v| v as f32 / 255.0)).collect(), linear: false }
    }
    fn write(&self, c: &mut Canvas) {
        for (d, s) in c.pixels.iter_mut().zip(&self.pixels) {
            *d = s.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        }
        c.touch();
    }
    fn converted(mut self, linear: bool) -> Picture {
        if self.linear != linear {
            // Runs of the same colour are common.
            let mut last = ([0.0; 4], [0.0; 4]);
            let f = if linear { to_linear } else { to_srgb };
            for p in self.pixels.iter_mut().filter(|p| p[3] > 0.0) {
                if *p != last.0 {
                    last = (*p, plainly(*p, |c| [f(c[0]), f(c[1]), f(c[2]), c[3]]));
                }
                *p = last.1;
            }
            self.linear = linear;
        }
        self
    }
    fn with(&self, other: &Picture, f: impl Fn(&Pixel, &Pixel) -> Pixel) -> Picture {
        Picture { pixels: self.pixels.iter().zip(&other.pixels).map(|(a, b)| f(a, b)).collect(), linear: self.linear }
    }
}

/// The surroundings of a step.
struct Step<'a> {
    e: &'a Element,
    w: i64,
    h: i64,
    /// Of the pictures in device pixels.
    origin: (i32, i32),
    /// The size of units.
    scale: (f32, f32),
    /// From the units of the filter to the device.
    m: Matrix,
}

impl Step<'_> {
    fn num(&self, name: &str, usual: f32) -> f32 {
        number(self.e, name, usual)
    }
    fn pair(&self, name: &str, usual: f32) -> (f32, f32) {
        let v = self.e.seen(name).map(numbers).unwrap_or_default();
        let x = v.first().copied().unwrap_or(usual);
        (x, v.get(1).copied().unwrap_or(x))
    }
    fn word(&self, name: &str) -> &str {
        self.e.seen(name).map_or("", str::trim)
    }
    fn get(&self, p: &Picture, x: i64, y: i64) -> Pixel {
        if x < 0 || y < 0 || x >= self.w || y >= self.h { [0.0; 4] } else { p.pixels[(y * self.w + x) as usize] }
    }
    /// Makes a picture pixel by pixel.
    fn each(&self, linear: bool, f: impl Fn(i64, i64) -> Pixel) -> Picture {
        let f = &f;
        Picture { pixels: (0..self.h).flat_map(|y| (0..self.w).map(move |x| f(x, y))).collect(), linear }
    }

    fn offset(&self, p: &Picture, dx: f32, dy: f32) -> Picture {
        let (dx, dy) = ((dx * self.scale.0).round() as i64, (dy * self.scale.1).round() as i64);
        self.each(p.linear, |x, y| self.get(p, x - dx, y - dy))
    }

    fn blur(&self, p: &Picture, (sx, sy): (f32, f32)) -> Picture {
        let mut p = p.clone();
        let (w, h) = (self.w as usize, self.h as usize);
        let mut copy = Vec::new();
        let r = effects::box_size(sx.max(0.0) * self.scale.0);
        if r > 0 {
            p.pixels.chunks_exact_mut(w).for_each(|row| three_boxes(row, r, &mut copy));
        }
        let r = effects::box_size(sy.max(0.0) * self.scale.1);
        if r > 0 {
            let mut column = vec![[0.0; 4]; h];
            for x in 0..w {
                (0..h).for_each(|y| column[y] = p.pixels[y * w + x]);
                three_boxes(&mut column, r, &mut copy);
                (0..h).for_each(|y| p.pixels[y * w + x] = column[y]);
            }
        }
        p
    }

    fn color_matrix(&self, p: &mut Picture) {
        let v = self.e.seen("values").map(numbers).unwrap_or_default();
        let m: [[f32; 5]; 4] = match self.word("type") {
            "saturate" => from_function(Filter::Saturate(v.first().copied().unwrap_or(1.0))),
            "hueRotate" => from_function(Filter::HueRotate(v.first().copied().unwrap_or(0.0))),
            "luminanceToAlpha" => [[0.0; 5], [0.0; 5], [0.0; 5], [0.2125, 0.7154, 0.0721, 0.0, 0.0]],
            _ if v.len() == 20 => std::array::from_fn(|i| std::array::from_fn(|j| v[i * 5 + j])),
            _ => return,
        };
        for p in &mut p.pixels {
            *p = plainly(*p, |c| m.map(|r| r[0] * c[0] + r[1] * c[1] + r[2] * c[2] + r[3] * c[3] + r[4]));
        }
    }

    fn morphology(&self, p: &Picture) -> Picture {
        let (rx, ry) = self.pair("radius", 0.0);
        let (rx, ry) = ((rx * self.scale.0).round() as i64, (ry * self.scale.1).round() as i64);
        if rx < 0 || ry < 0 {
            return Picture::filled(p.pixels.len(), [0.0; 4], p.linear);
        }
        let grow = self.word("operator") == "dilate";
        let pick = |a: Pixel, b: Pixel| std::array::from_fn(|c| if grow { a[c].max(b[c]) } else { a[c].min(b[c]) });
        let pass = |from: &Picture, dx: i64, dy: i64, r: i64| {
            self.each(from.linear, |x, y| {
                (-r..=r).map(|k| self.get(from, x + dx * k, y + dy * k)).reduce(pick).unwrap_or_default()
            })
        };
        pass(&pass(p, 1, 0, rx.min(200)), 0, 1, ry.min(200))
    }

    fn composite(&self, a: &Picture, b: &Picture) -> Picture {
        let k = [self.num("k1", 0.0), self.num("k2", 0.0), self.num("k3", 0.0), self.num("k4", 0.0)];
        let op = self.word("operator");
        a.with(b, |s, d| {
            let (fs, fd) = match op {
                "in" => (d[3], 0.0),
                "out" => (1.0 - d[3], 0.0),
                "atop" => (d[3], 1.0 - s[3]),
                "xor" => (1.0 - d[3], 1.0 - s[3]),
                "lighter" => (1.0, 1.0),
                "arithmetic" => {
                    return valid(std::array::from_fn(|i| k[0] * s[i] * d[i] + k[1] * s[i] + k[2] * d[i] + k[3]));
                }
                _ => (1.0, 1.0 - s[3]),
            };
            std::array::from_fn(|i| (s[i] * fs + d[i] * fd).min(1.0))
        })
    }

    fn displacement(&self, p: &Picture, map: &Picture) -> Picture {
        let k = self.num("scale", 0.0);
        let channel = |name: &str| ["R", "G", "B"].iter().position(|c| *c == self.word(name)).unwrap_or(3);
        let (cx, cy) = (channel("xChannelSelector"), channel("yChannelSelector"));
        self.each(p.linear, |x, y| {
            let c = self.get(map, x, y);
            let part = |i: usize| match i {
                3 => c[3],
                _ if c[3] > 0.0 => c[i] / c[3],
                _ => 0.0,
            };
            let sx = (x as f32 + 0.5 + k * self.scale.0 * (part(cx) - 0.5)).floor();
            let sy = (y as f32 + 0.5 + k * self.scale.1 * (part(cy) - 0.5)).floor();
            self.get(p, sx as i64, sy as i64)
        })
    }

    fn convolve(&self, p: &Picture) -> Picture {
        let (ox, oy) = self.pair("order", 3.0);
        let (ox, oy) = (ox as i64, oy as i64);
        let k = self.e.seen("kernelMatrix").map(numbers).unwrap_or_default();
        if ox < 1 || oy < 1 || k.len() as i64 != ox * oy {
            return Picture::filled(p.pixels.len(), [0.0; 4], p.linear);
        }
        let sum: f32 = k.iter().sum();
        let divisor = match self.num("divisor", 0.0) {
            0.0 if sum != 0.0 => sum,
            0.0 => 1.0,
            d => d,
        };
        let bias = self.num("bias", 0.0);
        let (tx, ty) = (self.num("targetX", (ox / 2) as f32) as i64, self.num("targetY", (oy / 2) as f32) as i64);
        let keep = self.word("preserveAlpha") == "true";
        let edge = self.word("edgeMode");
        let get = |x: i64, y: i64| match edge {
            "none" => self.get(p, x, y),
            "wrap" => self.get(p, x.rem_euclid(self.w), y.rem_euclid(self.h)),
            _ => self.get(p, x.clamp(0, self.w - 1), y.clamp(0, self.h - 1)),
        };
        self.each(p.linear, |x, y| {
            let mut s = [0.0; 4];
            for j in 0..oy {
                for i in 0..ox {
                    let mut c = get(x - tx + i, y - ty + j);
                    if keep && c[3] > 0.0 {
                        c = [c[0] / c[3], c[1] / c[3], c[2] / c[3], c[3]];
                    }
                    let f = k[((oy - 1 - j) * ox + ox - 1 - i) as usize];
                    (0..4).for_each(|n| s[n] += c[n] * f);
                }
            }
            let a = self.get(p, x, y)[3];
            let o = s.map(|v| (v / divisor + bias * if keep { 1.0 } else { a }).clamp(0.0, 1.0));
            if keep { [o[0] * a, o[1] * a, o[2] * a, a] } else { valid(o) }
        })
    }

    /// The place of a pixel in the units of the filter.
    fn user(&self, x: i64, y: i64, back: &Matrix) -> (f32, f32) {
        back.apply(self.origin.0 as f32 + x as f32 + 0.5, self.origin.1 as f32 + y as f32 + 0.5)
    }

    fn turbulence(&self, linear: bool, region: &Rect) -> Picture {
        let frequency = self.pair("baseFrequency", 0.0);
        let back = self.m.invert().filter(|_| frequency.0 >= 0.0 && frequency.1 >= 0.0);
        let Some(back) = back else { return Picture::filled((self.w * self.h) as usize, [0.0; 4], linear) };
        let octaves = (self.num("numOctaves", 1.0) as i32).min(12);
        let fractal = self.word("type") == "fractalNoise";
        let noise = Noise::new(self.num("seed", 0.0) as i64);
        let tile = (self.word("stitchTiles") == "stitch").then_some(*region);
        self.each(linear, |x, y| {
            let p = self.user(x, y, &back);
            let c: Pixel = std::array::from_fn(|i| {
                let t = noise.turbulence(i, p, frequency, octaves, fractal, tile);
                (if fractal { (t + 1.0) / 2.0 } else { t }).clamp(0.0, 1.0)
            });
            [c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]]
        })
    }

    fn lighting(&self, p: &Picture, color: Pixel, light: Option<&Element>, linear: bool) -> Picture {
        let (Some(light), Some(back)) = (light, self.m.invert()) else {
            return Picture::filled(p.pixels.len(), [0.0; 4], linear);
        };
        let at = |name: &str, usual: f32| number(light, name, usual);
        let specular = self.e.name == "feSpecularLighting";
        let height = self.num("surfaceScale", 1.0);
        let k = self.num(if specular { "specularConstant" } else { "diffuseConstant" }, 1.0);
        let shine = self.num("specularExponent", 1.0);
        let (w, h) = (self.w, self.h);
        let alpha = |x: i64, y: i64| self.get(p, x, y)[3];
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let unit = |v: [f32; 3]| {
            let l = dot(v, v).sqrt();
            if l > 0.0 { v.map(|x| x / l) } else { v }
        };
        let source = [at("x", 0.0), at("y", 0.0), at("z", 0.0)];
        let (azimuth, elevation) = (at("azimuth", 0.0).to_radians(), at("elevation", 0.0).to_radians());
        let distant = [azimuth.cos() * elevation.cos(), azimuth.sin() * elevation.cos(), elevation.sin()];
        let axis = unit([at("pointsAtX", 0.0) - source[0], at("pointsAtY", 0.0) - source[1], at("pointsAtZ", 0.0) - source[2]]);
        let focus = at("specularExponent", 1.0);
        let cone = light.seen("limitingConeAngle").map(|_| at("limitingConeAngle", 90.0).to_radians().cos());
        self.each(linear, |x, y| {
            // Slopes by Sobel's kernels, which are one-sided at the edges.
            let slope = |across: bool| {
                let ((n, i), (m, j)) = if across { ((w, x), (h, y)) } else { ((h, y), (w, x)) };
                let get = |i: i64, j: i64| if across { alpha(i, j) } else { alpha(j, i) };
                let (lo, hi) = ((i - 1).max(0), (i + 1).min(n - 1));
                let (mut sum, mut weight) = (0.0, 0.0);
                for d in (-1..=1i64).filter(|d| (0..m).contains(&(j + d))) {
                    let f = if d == 0 { 2.0 } else { 1.0 };
                    sum += f * (get(hi, j + d) - get(lo, j + d));
                    weight += f;
                }
                sum / (weight * (hi - lo).max(1) as f32)
            };
            let n = unit([-height * slope(true) * self.scale.0, -height * slope(false) * self.scale.1, 1.0]);
            let (u, v) = self.user(x, y, &back);
            let to = match light.name.as_str() {
                "feDistantLight" => distant,
                _ => unit([source[0] - u, source[1] - v, source[2] - height * alpha(x, y)]),
            };
            let mut strength = 1.0;
            if light.name == "feSpotLight" {
                let c = -dot(to, axis);
                strength = if c <= 0.0 || cone.is_some_and(|l| c < l) { 0.0 } else { c.powf(focus) };
            }
            let lit = if specular {
                dot(n, unit([to[0], to[1], to[2] + 1.0])).max(0.0).powf(shine)
            } else {
                dot(n, to).max(0.0)
            };
            let c = [0, 1, 2].map(|i| (color[i] * k * lit * strength).clamp(0.0, 1.0));
            [c[0], c[1], c[2], if specular { c[0].max(c[1]).max(c[2]) } else { 1.0 }]
        })
    }
}

fn number(e: &Element, name: &str, usual: f32) -> f32 {
    e.seen(name).and_then(|v| numbers(v).first().copied()).unwrap_or(usual)
}

fn from_function(f: Filter) -> [[f32; 5]; 4] {
    let m = effects::matrix(&f);
    std::array::from_fn(|i| {
        std::array::from_fn(|j| if i == 3 { (j == 3) as u8 as f32 } else if j < 3 { m[i][j] } else { 0.0 })
    })
}

fn three_boxes(line: &mut [Pixel], r: usize, copy: &mut Vec<Pixel>) {
    if line.iter().all(|p| p[3] == 0.0) {
        return;
    }
    let size = (2 * r + 1) as f64;
    for _ in 0..3 {
        copy.clear();
        copy.extend_from_slice(line);
        let mut sum = [0.0f64; 4];
        copy.iter().take(r).for_each(|p| (0..4).for_each(|i| sum[i] += p[i] as f64));
        for i in 0..line.len() {
            if let Some(p) = copy.get(i + r) {
                (0..4).for_each(|k| sum[k] += p[k] as f64);
            }
            line[i] = sum.map(|s| (s.max(0.0) / size) as f32);
            if i >= r {
                (0..4).for_each(|k| sum[k] -= copy[i - r][k] as f64);
            }
        }
    }
}

/// The function of one channel in `feComponentTransfer`.
fn transfer(e: &Element) -> impl Fn(f32) -> f32 + '_ {
    let table = e.seen("tableValues").map(numbers).unwrap_or_default();
    let (slope, intercept) = (number(e, "slope", 1.0), number(e, "intercept", 0.0));
    let (amplitude, exponent, offset) = (number(e, "amplitude", 1.0), number(e, "exponent", 1.0), number(e, "offset", 0.0));
    let kind = e.seen("type").unwrap_or("identity");
    move |v| match kind {
        "table" if !table.is_empty() => {
            let n = table.len() - 1;
            let k = ((v * n as f32) as usize).min(n);
            table[k] + (v * n as f32 - k as f32) * (table[(k + 1).min(n)] - table[k])
        }
        "discrete" if !table.is_empty() => table[((v * table.len() as f32) as usize).min(table.len() - 1)],
        "linear" => slope * v + intercept,
        "gamma" => amplitude * v.powf(exponent) + offset,
        _ => v,
    }
}

impl Renderer<'_> {
    /// A colour property of a filter step with its opacity.
    fn step_color(&self, n: NodeId, name: &str, current: Color) -> Pixel {
        let s = self.styles.get(n);
        let own = s.map_or(current, |s| s.text.color);
        let color = s.and_then(|s| s.raw(name)).and_then(|v| Cursor::new(v, Units::default()).color());
        let usual = if name == "lighting-color" { Color::rgba(255, 255, 255, 255) } else { Color::BLACK };
        let opacity = s.filter(|_| name == "flood-color").and_then(|s| s.raw("flood-opacity"));
        let a = opacity.and_then(|v| Cursor::new(v, Units::default()).number()).unwrap_or(1.0).clamp(0.0, 1.0);
        premultiply(color.map_or(usual, |c| c.unwrap_or(own))).map(|v| v as f32 / 255.0 * a)
    }

    /// Draws what an `feImage` element refers to.
    fn filter_image(&mut self, e: &Element, layer: &mut Canvas, area: &Rect, m: &Matrix) {
        let Some(link) = href(e) else { return };
        let clip = Clip::new(layer.bounds());
        self.nesting += 1;
        if self.nesting < 6 {
            let own = link.starts_with('#').then(|| self.find(link)).flatten();
            let mut r = self.apart(layer, clip, Mode::Draw);
            match own {
                Some(n) => r.element(n, m, 1),
                None => r.picture(link, area, e.seen("preserveAspectRatio").unwrap_or(""), m, false),
            }
        }
        self.nesting -= 1;
    }

    /// Runs the steps of a `filter` element on a layer.
    pub(super) fn filter_element(&mut self, id: &str, layer: &mut Canvas, bounds: &Rect, m: &Matrix, current: Color) {
        let Some(n) = self.find(id) else { return };
        let Some(e) = self.doc.element(n).filter(|e| e.name == "filter") else { return };
        let region = self.region(e, "filterUnits", bounds);
        let in_box = e.seen("primitiveUnits") == Some("objectBoundingBox");
        let size = (bounds.w(), bounds.h());
        let unit = if in_box { size } else { (1.0, 1.0) };
        let scale = (m.0[0].hypot(m.0[1]) * unit.0, m.0[2].hypot(m.0[3]) * unit.1);
        let b = layer.bounds();
        let (w, h) = (layer.width, layer.height);
        let count = layer.pixels.len();
        let device = |r: &Rect| {
            let r = r.map(m);
            Bounds { x0: r.x0.round() as i32, y0: r.y0.round() as i32, x1: r.x1.round() as i32, y1: r.y1.round() as i32 }
        };
        // Clears what is outside of a rectangle.
        let cut = |p: &mut Picture, r: &Bounds| {
            for (i, p) in p.pixels.iter_mut().enumerate() {
                let (x, y) = (b.x0 + i as i32 % w, b.y0 + i as i32 / w);
                if x < r.x0 || x >= r.x1 || y < r.y0 || y >= r.y1 {
                    *p = [0.0; 4];
                }
            }
        };
        let mut source = Picture::of(layer);
        cut(&mut source, &device(&region));
        let source = Rc::new(source);
        // Pictures by name, with the part that they fill, and whether they
        // could tell a page about colours that it may not know.
        type Made = (Rc<Picture>, Bounds, bool);
        let whole = device(&region);
        let mut named: HashMap<&str, Made> = HashMap::default();
        let mut last: Option<Made> = None;
        for &c in self.doc.children(n) {
            let Some(e) = self.doc.element(c).filter(|e| e.name.starts_with("fe")) else { continue };
            let space = self.styles.get(c).and_then(|s| s.raw("color-interpolation-filters"));
            let linear = !space.is_some_and(|v| v.iter().any(|t| t.is_ident("srgb") || t.is_ident("sRGB")));
            let input = |e: &Element, name: &str| -> Made {
                match e.seen(name).map(str::trim) {
                    Some("SourceGraphic") => (source.clone(), whole, false),
                    Some("SourceAlpha") => {
                        let pixels = source.pixels.iter().map(|p| [0.0, 0.0, 0.0, p[3]]).collect();
                        (Rc::new(Picture { pixels, linear: false }), whole, false)
                    }
                    Some("BackgroundImage" | "BackgroundAlpha" | "FillPaint" | "StrokePaint") => {
                        (Rc::new(Picture::filled(count, [0.0; 4], false)), whole, false)
                    }
                    Some(k) if named.contains_key(k) => named[k].clone(),
                    _ => last.clone().unwrap_or_else(|| (source.clone(), whole, false)),
                }
            };
            let get = |name: &str| (*input(e, name).0).clone().converted(linear);
            let color = |name: &str| {
                let c = Picture::filled(1, self.step_color(c, name, current), false);
                c.converted(linear).pixels[0]
            };
            // The part of the filter's area that the step fills.
            let side = |name: &str, own: f32, from: f32| {
                let v = e.seen(name)?.trim();
                let basis = match name {
                    _ if in_box => own,
                    "x" | "width" => self.viewport.0,
                    _ => self.viewport.1,
                };
                match v.strip_suffix('%') {
                    Some(p) => Some(p.parse::<f32>().ok()? / 100.0 * basis + from),
                    None => Some(length(v)? * if in_box { own } else { 1.0 } + from),
                }
            };
            let start = if in_box { (bounds.x0, bounds.y0) } else { (0.0, 0.0) };
            let mut area = region;
            area.x0 = side("x", size.0, start.0).unwrap_or(area.x0);
            area.y0 = side("y", size.1, start.1).unwrap_or(area.y0);
            area.x1 = side("width", size.0, area.x0).unwrap_or(area.x1);
            area.y1 = side("height", size.1, area.y0).unwrap_or(area.y1);
            let step = Step { e, w: w as i64, h: h as i64, origin: (b.x0, b.y0), scale, m: *m };
            let elements = || self.doc.children(c).iter().filter_map(|&c| self.doc.element(c));
            let mut out = match e.name.as_str() {
                "feImage" => {
                    let mut layer = Canvas::layer(&b);
                    self.filter_image(e, &mut layer, &area, m);
                    Picture::of(&layer).converted(linear)
                }
                "feFlood" => Picture::filled(count, color("flood-color"), linear),
                "feOffset" => step.offset(&get("in"), step.num("dx", 0.0), step.num("dy", 0.0)),
                "feGaussianBlur" => step.blur(&get("in"), step.pair("stdDeviation", 0.0)),
                "feDropShadow" => {
                    let p = get("in");
                    let shade = step.blur(&p, step.pair("stdDeviation", 2.0));
                    let shade = step.offset(&shade, step.num("dx", 2.0), step.num("dy", 2.0));
                    let c = color("flood-color");
                    p.with(&shade, |s, d| over(s, &c.map(|v| v * d[3])))
                }
                "feColorMatrix" => {
                    let mut p = get("in");
                    step.color_matrix(&mut p);
                    p
                }
                "feComponentTransfer" => {
                    let mut p = get("in");
                    for (i, name) in ["feFuncR", "feFuncG", "feFuncB", "feFuncA"].into_iter().enumerate() {
                        let Some(f) = elements().filter(|e| e.name == name).last().map(transfer) else { continue };
                        for p in &mut p.pixels {
                            *p = plainly(*p, |mut c| {
                                c[i] = f(c[i]);
                                c
                            });
                        }
                    }
                    p
                }
                "feComposite" => step.composite(&get("in"), &get("in2")),
                "feBlend" => {
                    let op = Operator::from_name(step.word("mode")).filter(|&o| o != Operator::Clear).unwrap_or(Operator::SourceOver);
                    get("in").with(&get("in2"), |s, d| blend::combine_exact(op, *d, *s))
                }
                "feMerge" => {
                    let nodes = elements().filter(|e| e.name == "feMergeNode");
                    nodes.fold(Picture::filled(count, [0.0; 4], linear), |all, e| {
                        (*input(e, "in").0).clone().converted(linear).with(&all, over)
                    })
                }
                "feMorphology" => step.morphology(&get("in")),
                "feDisplacementMap" if input(e, "in2").2 => get("in"),
                "feDisplacementMap" => step.displacement(&get("in"), &get("in2")),
                "feConvolveMatrix" => step.convolve(&get("in")),
                "feTile" => {
                    let (from, r, _) = input(e, "in");
                    let (tw, th) = ((r.x1 - r.x0).max(1) as i64, (r.y1 - r.y0).max(1) as i64);
                    let (ox, oy) = ((r.x0 - b.x0) as i64, (r.y0 - b.y0) as i64);
                    step.each(from.linear, |x, y| step.get(&from, ox + (x - ox).rem_euclid(tw), oy + (y - oy).rem_euclid(th)))
                }
                "feTurbulence" => step.turbulence(linear, &region),
                "feDiffuseLighting" | "feSpecularLighting" => {
                    let light = elements().find(|e| e.name.ends_with("Light"));
                    step.lighting(&get("in"), color("lighting-color"), light, linear)
                }
                _ => Picture::filled(count, [0.0; 4], linear),
            };
            let area = device(&area.intersect(&region));
            cut(&mut out, &area);
            let own = ["flood-color", "lighting-color"].iter().any(|p| {
                let v = self.styles.get(c).and_then(|s| s.raw(p));
                v.and_then(|v| Cursor::new(v, Units::default()).color()).is_some_and(|c| c.is_none())
            });
            let nodes = elements().filter(|e| e.name == "feMergeNode");
            let secret = match e.name.as_str() {
                "feFlood" | "feTurbulence" | "feImage" => own,
                "feMerge" => nodes.into_iter().any(|e| input(e, "in").2),
                "feBlend" | "feComposite" | "feDisplacementMap" => input(e, "in").2 || input(e, "in2").2,
                _ => own || input(e, "in").2,
            };
            let made = (Rc::new(out), area, secret);
            if let Some(name) = e.seen("result") {
                named.insert(name.trim(), made.clone());
            }
            last = Some(made);
        }
        match last {
            Some((p, ..)) => (*p).clone().converted(false).write(layer),
            None => layer.pixels.fill([0; 4]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_spaces() {
        let p = Picture { pixels: vec![[0.25, 0.1, 0.5, 0.5]], linear: false };
        let q = p.clone().converted(true).converted(false);
        assert!(p.pixels[0].iter().zip(q.pixels[0]).all(|(a, b)| (a - b).abs() < 1e-4));
    }
}
