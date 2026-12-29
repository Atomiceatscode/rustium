//! Filters: of second order, of any order, and by convolution.

use crate::bus::{Block, Bus};
use crate::fft::Fft;
use crate::param::Values;
use crate::{q, zeros};
use std::f64::consts::PI;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Shape {
    Lowpass,
    Highpass,
    Bandpass,
    Lowshelf,
    Highshelf,
    Peaking,
    Notch,
    Allpass,
}

/// b0, b1, b2, a1 and a2, where a0 is 1.
pub type Second = [f64; 5];

/// `frequency` in hertz and `gain` in decibels (§1.13.5).
pub fn second(shape: Shape, frequency: f64, q: f64, gain: f64, rate: f64) -> Second {
    let whole = |g: f64| [g, 0.0, 0.0, 0.0, 0.0];
    let f = (frequency / (rate / 2.0)).clamp(0.0, 1.0);
    let a = 10f64.powf(gain / 40.0);
    let ends = f <= 0.0 || f >= 1.0;
    match shape {
        Shape::Lowpass if ends => return whole(f),
        Shape::Highpass if ends => return whole(1.0 - f),
        Shape::Bandpass if ends => return whole(0.0),
        Shape::Bandpass if q <= 0.0 => return whole(1.0),
        Shape::Notch | Shape::Allpass | Shape::Peaking if ends => return whole(1.0),
        Shape::Notch if q <= 0.0 => return whole(0.0),
        Shape::Allpass if q <= 0.0 => return whole(-1.0),
        Shape::Peaking if q <= 0.0 => return whole(a * a),
        Shape::Lowshelf if ends => return whole(if f >= 1.0 { a * a } else { 1.0 }),
        Shape::Highshelf if ends => return whole(if f >= 1.0 { 1.0 } else { a * a }),
        _ => {}
    }
    let w = PI * f;
    let (s, c) = w.sin_cos();
    let (alpha, alpha_db) = (s / (2.0 * q), s / (2.0 * 10f64.powf(q / 20.0)));
    // The shelves have a slope of one.
    let slope = s / 2.0 * std::f64::consts::SQRT_2;
    let root = 2.0 * slope * a.sqrt();
    let (b0, b1, b2, a0, a1, a2) = match shape {
        Shape::Lowpass => ((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + alpha_db, -2.0 * c, 1.0 - alpha_db),
        Shape::Highpass => ((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + alpha_db, -2.0 * c, 1.0 - alpha_db),
        Shape::Bandpass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * c, 1.0 - alpha),
        Shape::Notch => (1.0, -2.0 * c, 1.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha),
        Shape::Allpass => (1.0 - alpha, -2.0 * c, 1.0 + alpha, 1.0 + alpha, -2.0 * c, 1.0 - alpha),
        Shape::Peaking => (1.0 + alpha * a, -2.0 * c, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * c, 1.0 - alpha / a),
        Shape::Lowshelf => (
            a * ((a + 1.0) - (a - 1.0) * c + root),
            2.0 * a * ((a - 1.0) - (a + 1.0) * c),
            a * ((a + 1.0) - (a - 1.0) * c - root),
            (a + 1.0) + (a - 1.0) * c + root,
            -2.0 * ((a - 1.0) + (a + 1.0) * c),
            (a + 1.0) + (a - 1.0) * c - root,
        ),
        Shape::Highshelf => (
            a * ((a + 1.0) + (a - 1.0) * c + root),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
            a * ((a + 1.0) + (a - 1.0) * c - root),
            (a + 1.0) - (a - 1.0) * c + root,
            2.0 * ((a - 1.0) - (a + 1.0) * c),
            (a + 1.0) - (a - 1.0) * c - root,
        ),
    };
    [b0, b1, b2, a1, a2].map(|x| x / a0)
}

/// The gain and phase of a filter at a frequency.
pub fn response(b: &[f64], a: &[f64], frequency: f64, rate: f64) -> (f32, f32) {
    if !(0.0..=rate / 2.0).contains(&frequency) {
        return (f32::NAN, f32::NAN);
    }
    let w = -2.0 * PI * frequency / rate;
    let sum = |l: &[f64]| l.iter().enumerate().fold((0.0, 0.0), |(x, y), (i, c)| (x + c * (w * i as f64).cos(), y + c * (w * i as f64).sin()));
    let ((nr, ni), (dr, di)) = (sum(b), sum(a));
    let d = dr * dr + di * di;
    let (r, i) = ((nr * dr + ni * di) / d, (ni * dr - nr * di) / d);
    (r.hypot(i) as f32, i.atan2(r) as f32)
}

pub struct Biquad {
    pub shape: Shape,
    /// The last two inputs and outputs of each channel.
    past: Vec<[f64; 4]>,
}
impl Biquad {
    pub fn new() -> Biquad {
        Biquad { shape: Shape::Lowpass, past: Vec::new() }
    }
    /// frequency, detune, Q and gain
    pub fn coefficients(&self, v: [f32; 4], rate: f64) -> Second {
        second(self.shape, v[0] as f64 * 2f64.powf(v[1] as f64 / 1200.0), v[2] as f64, v[3] as f64, rate)
    }
    pub fn run(&mut self, input: &Bus, values: &[Values], rate: f64) -> Bus {
        let n = if input.is_empty() { self.past.len() } else { input.len() };
        if input.is_empty() && !self.sounds() {
            self.past.clear();
            return Bus::default();
        }
        self.past.resize(n, [0.0; 4]);
        let mut out = Bus::silent(n);
        let steady = values.iter().all(|v| v.steady().is_some());
        let at = |i: usize| [0, 1, 2, 3].map(|k| values[k].at(i));
        let mut coefficients = vec![self.coefficients(at(0), rate)];
        if !steady {
            coefficients.extend((1..q()).map(|i| self.coefficients(at(i), rate)));
        }
        for (c, (o, p)) in out.0.iter_mut().zip(&mut self.past).enumerate() {
            let from = input.0.get(c);
            for (i, o) in o.iter_mut().enumerate() {
                let [b0, b1, b2, a1, a2] = if steady { coefficients[0] } else { coefficients[i] };
                let x = from.map_or(0.0, |f| f[i]) as f64;
                let y = b0 * x + b1 * p[0] + b2 * p[1] - a1 * p[2] - a2 * p[3];
                *p = [x, p[0], y, p[2]];
                *o = y as f32;
            }
            quiet(p);
        }
        out
    }
    fn sounds(&self) -> bool {
        self.past.iter().flatten().any(|&x| x != 0.0)
    }
}
/// Numbers next to nothing would take long to work with, and never end.
fn quiet(l: &mut [f64]) {
    if l.iter().all(|x| x.abs() < 1e-15) {
        l.fill(0.0);
    }
}

pub struct Iir {
    pub b: Vec<f64>,
    pub a: Vec<f64>,
    past: Vec<Vec<f64>>,
}
impl Iir {
    pub fn new(mut b: Vec<f64>, mut a: Vec<f64>) -> Iir {
        let k = a[0];
        a.iter_mut().chain(&mut b).for_each(|x| *x /= k);
        Iir { b, a, past: Vec::new() }
    }
    pub fn run(&mut self, input: &Bus) -> Bus {
        if input.is_empty() && !self.past.iter().flatten().any(|&x| x != 0.0) {
            self.past.clear();
            return Bus::default();
        }
        let n = if input.is_empty() { self.past.len() } else { input.len() };
        let order = self.a.len().max(self.b.len());
        self.past.resize(n, vec![0.0; order]);
        let mut out = Bus::silent(n);
        let (a, b) = (&self.a, &self.b);
        for (c, (o, s)) in out.0.iter_mut().zip(&mut self.past).enumerate() {
            let from = input.0.get(c);
            for (i, o) in o.iter_mut().enumerate() {
                // The transposed second form.
                let x = from.map_or(0.0, |f| f[i]) as f64;
                let y = b[0] * x + s[0];
                for k in 1..order {
                    let next = if k + 1 <= order - 1 { s[k] } else { 0.0 };
                    s[k - 1] = next + b.get(k).map_or(0.0, |b| b * x) - a.get(k).map_or(0.0, |a| a * y);
                }
                *o = y as f32;
            }
            quiet(s);
        }
        out
    }
}

/// Convolution with one channel, in pieces of a quantum.
struct Convolver {
    /// The transforms of the pieces of the response.
    pieces: Vec<(Vec<f32>, Vec<f32>)>,
    /// Those of the input, the last one at `at`.
    past: Vec<(Vec<f32>, Vec<f32>)>,
    at: usize,
    /// The last samples, as many as are transformed at once.
    last: Vec<f32>,
}
impl Convolver {
    fn new(response: &[f32], scale: f32, fft: &Fft) -> Convolver {
        let (q, n) = (q(), fft.size());
        let pieces: Vec<_> = response.chunks(q).map(|c| {
            let (mut re, mut im) = (vec![0.0; n], vec![0.0; n]);
            re.iter_mut().zip(c).for_each(|(r, x)| *r = x * scale);
            fft.run(&mut re, &mut im, false);
            re.truncate(n / 2 + 1);
            im.truncate(n / 2 + 1);
            (re, im)
        }).collect();
        let past = vec![(vec![0.0; n / 2 + 1], vec![0.0; n / 2 + 1]); pieces.len().max(1)];
        Convolver { pieces, past, at: 0, last: vec![0.0; n] }
    }
    fn run(&mut self, x: &Block, fft: &Fft) -> Block {
        let (q, n) = (q(), fft.size());
        self.last.copy_within(q.., 0);
        self.last[n - q..].copy_from_slice(x);
        let (mut re, mut im) = (self.last.clone(), vec![0.0; n]);
        fft.run(&mut re, &mut im, false);
        self.at = (self.at + self.past.len() - 1) % self.past.len();
        let p = &mut self.past[self.at];
        p.0.copy_from_slice(&re[..n / 2 + 1]);
        p.1.copy_from_slice(&im[..n / 2 + 1]);
        let (mut re, mut im) = (vec![0.0f32; n], vec![0.0f32; n]);
        for (k, (hr, hi)) in self.pieces.iter().enumerate() {
            let (xr, xi) = &self.past[(self.at + k) % self.past.len()];
            for i in 0..=n / 2 {
                re[i] += xr[i] * hr[i] - xi[i] * hi[i];
                im[i] += xr[i] * hi[i] + xi[i] * hr[i];
            }
        }
        for i in 1..n / 2 {
            (re[n - i], im[n - i]) = (re[i], -im[i]);
        }
        fft.run(&mut re, &mut im, true);
        // The rest is mixed up with what comes around from the other end.
        re[n - q..].iter().map(|x| x / n as f32).collect()
    }
}

/// `ConvolverNode`
#[derive(Default)]
pub struct Room {
    /// One for each channel of the response.
    ways: Vec<Convolver>,
    /// The same for a right channel, if the response has one or two.
    right: Vec<Convolver>,
    fft: Option<Fft>,
    /// For how many more quanta something is to be heard.
    tail: usize,
    wide: bool,
}
impl Room {
    pub fn new(response: &[Vec<f32>], rate: f32, normalize: bool) -> Room {
        if response.is_empty() {
            return Room::default();
        }
        let scale = if normalize {
            let n = (response.len() * response[0].len()) as f64;
            let sum: f64 = response.iter().flatten().map(|&x| x as f64 * x as f64).sum();
            let mut power = (sum / n).sqrt();
            if !power.is_finite() || power < 0.000125 {
                power = 0.000125;
            }
            let mut s = 1.0 / power * 0.00125;
            s *= 44100.0 / rate as f64;
            if response.len() == 4 {
                s *= 0.5;
            }
            s
        } else {
            1.0
        } as f32;
        let fft = Fft::new((2 * q()).next_power_of_two());
        let make = || response.iter().map(|r| Convolver::new(r, scale, &fft)).collect::<Vec<_>>();
        Room { ways: make(), right: if response.len() <= 2 { make() } else { Vec::new() }, tail: 0, wide: false, fft: Some(fft) }
    }
    pub fn run(&mut self, input: &Bus) -> Bus {
        let Some(fft) = &self.fft else { return if input.is_empty() { Bus::default() } else { Bus::silent(1) } };
        let length = self.ways[0].pieces.len() + 1;
        if input.is_empty() {
            if self.tail == 0 {
                return Bus::default();
            }
            self.tail -= 1;
        } else {
            self.tail = length;
            self.wide = input.len() > 1;
        }
        let none = zeros();
        let left = input.0.first().unwrap_or(&none);
        let right = input.0.get(1).unwrap_or(left);
        let plus = |a: Block, b: Block| { let mut a = a; a.iter_mut().zip(&b).for_each(|(a, b)| *a += b); a };
        match self.ways.len() {
            1 if !self.wide => Bus(vec![self.ways[0].run(left, fft)]),
            1 => Bus(vec![self.ways[0].run(left, fft), self.right[0].run(right, fft)]),
            2 => Bus(vec![self.ways[0].run(left, fft), self.ways[1].run(right, fft)]),
            _ => {
                let [ll, lr, rl, rr] = [(0, left), (1, left), (2, right), (3, right)].map(|(i, x)| self.ways[i].run(x, fft));
                Bus(vec![plus(ll, rl), plus(lr, rr)])
            }
        }
    }
}
