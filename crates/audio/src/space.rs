//! Where sounds come from: `PannerNode` and `StereoPannerNode`.

use crate::bus::{Block, Bus};
use crate::param::Values;
use crate::{q, zeros};
use std::f64::consts::PI;

pub type V3 = [f64; 3];
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn less(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn unit(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    if l == 0.0 { a } else { a.map(|x| x / l) }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Falloff {
    Linear,
    Inverse,
    Exponential,
}

/// The settings of a panner that are not parameters.
#[derive(Clone)]
pub struct Setting {
    /// By a model of a head rather than by volume alone.
    pub head: bool,
    pub falloff: Falloff,
    pub near: f64,
    pub far: f64,
    pub rolloff: f64,
    pub inner: f64,
    pub outer: f64,
    pub outside: f64,
}
impl Default for Setting {
    fn default() -> Setting {
        Setting { head: false, falloff: Falloff::Inverse, near: 1.0, far: 10000.0, rolloff: 1.0, inner: 360.0, outer: 360.0, outside: 0.0 }
    }
}

/// The place and direction of a source and those of the listener.
#[derive(Clone, Copy, PartialEq)]
struct Scene {
    source: V3,
    facing: V3,
    listener: V3,
    forward: V3,
    up: V3,
}

/// Azimuth and elevation in degrees (§6.2).
fn direction(s: &Scene) -> (f64, f64) {
    let to = less(s.source, s.listener);
    if dot(to, to) == 0.0 {
        return (0.0, 0.0);
    }
    let to = unit(to);
    let right = cross(s.forward, s.up);
    if dot(right, right) == 0.0 {
        return (0.0, 0.0);
    }
    let (right, ahead) = (unit(right), unit(s.forward));
    let up = cross(right, ahead);
    let high = dot(to, up);
    let flat = unit(less(to, up.map(|x| x * high)));
    let mut azimuth = 180.0 * dot(flat, right).clamp(-1.0, 1.0).acos() / PI;
    if dot(flat, ahead) < 0.0 {
        azimuth = 360.0 - azimuth;
    }
    azimuth = if (0.0..=270.0).contains(&azimuth) { 90.0 - azimuth } else { 450.0 - azimuth };
    let mut elevation = 90.0 - 180.0 * dot(to, up).clamp(-1.0, 1.0).acos() / PI;
    if elevation > 90.0 {
        elevation = 180.0 - elevation;
    } else if elevation < -90.0 {
        elevation = -180.0 - elevation;
    }
    (azimuth, elevation)
}

impl Setting {
    fn distance_gain(&self, s: &Scene) -> f64 {
        let d = less(s.source, s.listener);
        let d = dot(d, d).sqrt();
        match self.falloff {
            Falloff::Linear => {
                let (near, far) = (self.near.min(self.far), self.near.max(self.far));
                let f = self.rolloff.clamp(0.0, 1.0);
                if near == far { 1.0 - f } else { 1.0 - f * (d.clamp(near, far) - near) / (far - near) }
            }
            Falloff::Inverse if self.near == 0.0 => 0.0,
            Falloff::Inverse => self.near / (self.near + self.rolloff * (d.max(self.near) - self.near)),
            Falloff::Exponential if self.near == 0.0 => 0.0,
            Falloff::Exponential => (d.max(self.near) / self.near).powf(-self.rolloff),
        }
    }
    fn cone_gain(&self, s: &Scene) -> f64 {
        if dot(s.facing, s.facing) == 0.0 || (self.inner == 360.0 && self.outer == 360.0) {
            return 1.0;
        }
        let to = less(s.listener, s.source);
        let angle = if dot(to, to) == 0.0 { 0.0 } else { (180.0 * dot(unit(to), unit(s.facing)).clamp(-1.0, 1.0).acos() / PI).abs() };
        let (inner, outer) = (self.inner.abs() / 2.0, self.outer.abs() / 2.0);
        if angle < inner {
            1.0
        } else if angle >= outer {
            self.outside
        } else {
            let x = (angle - inner) / (outer - inner);
            (1.0 - x) + self.outside * x
        }
    }
}

#[derive(Default)]
pub struct Panner {
    pub setting: Setting,
    /// The last samples of each channel, and the shadow of the head on each
    /// ear, for the model of a head.
    past: Vec<Vec<f32>>,
    shadow: [[f64; 2]; 2],
    delays: Option<[f64; 2]>,
    gains: [f64; 2],
    tail: usize,
}
/// For how many frames one ear may be behind.
const BEHIND: usize = 256;

impl Panner {
    /// `own` has the position and orientation, `ears` the position, the
    /// direction ahead and the one up of the listener.
    pub fn run(&mut self, input: &Bus, own: &[Values], ears: &[Values], rate: f64) -> Bus {
        if input.is_empty() {
            if !self.setting.head || self.tail == 0 {
                return Bus::default();
            }
            self.tail -= 1;
        } else {
            self.tail = BEHIND / q() + 1;
        }
        let steady = own.iter().chain(ears).all(|v| v.steady().is_some());
        let scene = |i: usize| {
            let three = |l: &[Values], k: usize| [0, 1, 2].map(|j| l[k + j].at(i) as f64);
            Scene { source: three(own, 0), facing: three(own, 3), listener: three(ears, 0), forward: three(ears, 3), up: three(ears, 6) }
        };
        let whole = |s: &Scene| self.setting.distance_gain(s) * self.setting.cone_gain(s);
        let first = scene(0);
        if self.setting.head {
            let gain = whole(&first);
            return self.with_head(input, direction(&first), gain, rate);
        }
        let mut out = Bus::silent(2);
        let mut last = (first, direction(&first).0, whole(&first));
        for i in 0..q() {
            if !steady && i > 0 {
                let s = scene(i);
                if s != last.0 {
                    last = (s, direction(&s).0, whole(&s));
                }
            }
            let (_, azimuth, gain) = last;
            let mut a = azimuth.clamp(-180.0, 180.0);
            if a < -90.0 {
                a = -180.0 - a;
            } else if a > 90.0 {
                a = 180.0 - a;
            }
            let x = |c: usize| input.0[c][i] as f64;
            let (l, r) = if input.len() == 1 {
                let (r, l) = ((a + 90.0) / 180.0 * PI / 2.0).sin_cos();
                (x(0) * l, x(0) * r)
            } else {
                let (r, l) = (if a <= 0.0 { a + 90.0 } else { a } / 90.0 * PI / 2.0).sin_cos();
                if a <= 0.0 { (x(0) + x(1) * l, x(1) * r) } else { (x(0) * l, x(1) + x(0) * r) }
            };
            out.0[0][i] = (l * gain) as f32;
            out.0[1][i] = (r * gain) as f32;
        }
        out
    }
    /// A round head between two ears: the far one hears later and duller.
    fn with_head(&mut self, input: &Bus, (azimuth, elevation): (f64, f64), gain: f64, rate: f64) -> Bus {
        let n = input.len().max(self.past.len()).max(1);
        self.past.resize(n, vec![0.0; BEHIND]);
        for (c, p) in self.past.iter_mut().enumerate() {
            p.extend(input.0.get(c).unwrap_or(&zeros()));
        }
        // Between the direction and the axis through the ears, to the right.
        let side = (azimuth * PI / 180.0).sin() * (elevation * PI / 180.0).cos();
        let radius_time = 0.0875 / 343.0;
        let ear = |towards: f64| {
            // The way around the head (Woodworth), from the near ear on.
            let angle = towards.clamp(-1.0, 1.0).acos();
            let late = if angle <= PI / 2.0 { 1.0 - angle.cos() } else { 1.0 + angle - PI / 2.0 };
            // What is high does not get around it (Brown and Duda).
            let alpha = 1.05 + 0.95 * (angle * 180.0 / 150.0).cos();
            ((late * radius_time * rate).min((BEHIND - 2) as f64), alpha)
        };
        let ears = [ear(-side), ear(side)];
        let old = self.delays.unwrap_or([ears[0].0, ears[1].0]);
        let before = if self.delays.is_some() { self.gains } else { [gain; 2] };
        // What the folds of the outer ear send on tells above from below.
        let folds = [(0.5, 1.0, 2.0, 1.0), (-1.0, 5.0, 4.0, 0.5), (0.5, 5.0, 7.0, 0.5)].map(|(k, a, b, d)| {
            let t = a * (azimuth * PI / 360.0).cos() * (d * (90.0 - elevation) * PI / 180.0).sin() + b;
            ((t * rate / 44100.0).round().max(1.0) as usize, k * 0.25)
        });
        let mut out = Bus::silent(2);
        let w = 343.0 / 0.0875;
        let k = 2.0 * rate;
        for (e, o) in out.0.iter_mut().enumerate() {
            let (late, alpha) = ears[e];
            // Two channels go to an ear each.
            let from = if n > 1 { &self.past[e] } else { &self.past[0] };
            let (b0, b1, a0, a1) = (2.0 * w + alpha * k, 2.0 * w - alpha * k, 2.0 * w + k, 2.0 * w - k);
            let s = &mut self.shadow[e];
            for (i, o) in o.iter_mut().enumerate() {
                let t = (i + 1) as f64 / q() as f64;
                let at = (BEHIND + i) as f64 - (old[e] + (late - old[e]) * t);
                let j = at as usize;
                let f = (at - j as f64) as f32;
                let mut x = (from[j] * (1.0 - f) + if f > 0.0 { from[j + 1] * f } else { 0.0 }) as f64;
                for &(late, k) in &folds {
                    x += from[j - late.min(j)] as f64 * k;
                }
                let y = (b0 * x + b1 * s[0] - a1 * s[1]) / a0;
                *s = [x, if y.abs() < 1e-20 { 0.0 } else { y }];
                *o = (y * (before[e] + (gain - before[e]) * t) * std::f64::consts::FRAC_1_SQRT_2) as f32;
            }
        }
        self.delays = Some([ears[0].0, ears[1].0]);
        self.gains = [gain; 2];
        self.past.iter_mut().for_each(|p| drop(p.drain(..q())));
        out
    }
}

/// `StereoPannerNode` (§1.26.4)
pub fn stereo(input: &Bus, pan: &Values) -> Bus {
    if input.is_empty() {
        return Bus::default();
    }
    let mut out = Bus::silent(2);
    let (left, right): (&Block, Option<&Block>) = (&input.0[0], input.0.get(1));
    for i in 0..q() {
        let p = pan.at(i).clamp(-1.0, 1.0) as f64;
        let l = left[i] as f64;
        let (a, b) = match right {
            None => {
                let (r, g) = ((p + 1.0) / 2.0 * PI / 2.0).sin_cos();
                (l * g, l * r)
            }
            Some(right) => {
                let r = right[i] as f64;
                let (gr, gl) = (if p <= 0.0 { p + 1.0 } else { p } * PI / 2.0).sin_cos();
                if p <= 0.0 { (l + r * gl, r * gr) } else { (l * gl, r + l * gr) }
            }
        };
        (out.0[0][i], out.0[1][i]) = (a as f32, b as f32);
    }
    out
}
