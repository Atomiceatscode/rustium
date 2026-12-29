//! Oscillators, and the shaping of waves by a curve.

use crate::bus::Block;
use crate::fft::Fft;
use crate::param::Values;
use crate::zeros;
use std::f64::consts::PI;
use std::sync::Arc;

#[derive(Clone)]
pub enum Tone {
    Sine,
    Wave(Arc<Wave>),
}

/// One turn of a sound, in versions with fewer and fewer of its harmonics, so
/// that none is above what can be heard at a frequency.
pub struct Wave {
    size: usize,
    /// How many harmonics each has.
    tables: Vec<(usize, Vec<f32>)>,
}
/// Tables for each octave.
const STEPS: f64 = 4.0;

impl Wave {
    /// Makes one from the cosine and sine terms, from the first harmonic on;
    /// the first of each list is not used.
    pub fn new(real: &[f32], imag: &[f32], normalize: bool, rate: f32) -> Wave {
        let size = if rate <= 24000.0 { 2048 } else if rate <= 88200.0 { 4096 } else { 16384 };
        let fft = Fft::new(size);
        let most = size / 2 - 1;
        let there = real.len().min(imag.len()).saturating_sub(1).min(most);
        let mut tables = Vec::new();
        let mut scale = 1.0 / size as f32;
        let mut n = most;
        loop {
            let used = n.min(there);
            let (mut re, mut im) = (vec![0.0f32; size], vec![0.0f32; size]);
            for k in 1..=used {
                // a cos + b sin is the real part of (a - bi) e^(i).
                (re[k], im[k]) = (real[k], -imag[k]);
            }
            fft.run(&mut re, &mut im, true);
            if tables.is_empty() {
                let high = re.iter().fold(0.0f32, |m, x| m.max(x.abs()));
                scale = if normalize && high > 0.0 { 1.0 / high } else { 1.0 };
            }
            re.iter_mut().for_each(|x| *x *= scale);
            tables.push((n, re));
            if n == 1 {
                break;
            }
            n = ((most as f64 * 2f64.powf(-(tables.len() as f64) / STEPS)) as usize).clamp(1, n - 1);
        }
        Wave { size, tables }
    }
    pub fn square(rate: f32) -> Wave {
        Wave::of(rate, |n| if n % 2 == 1 { 4.0 / (n as f64 * PI) } else { 0.0 })
    }
    pub fn sawtooth(rate: f32) -> Wave {
        Wave::of(rate, |n| if n % 2 == 1 { 2.0 } else { -2.0 } / (n as f64 * PI))
    }
    pub fn triangle(rate: f32) -> Wave {
        Wave::of(rate, |n| 8.0 * (n as f64 * PI / 2.0).sin().round() / (n as f64 * PI).powi(2))
    }
    fn of(rate: f32, term: impl Fn(usize) -> f64) -> Wave {
        let imag: Vec<f32> = (0..8192).map(|n| if n == 0 { 0.0 } else { term(n) as f32 }).collect();
        Wave::new(&vec![0.0; imag.len()], &imag, true, rate)
    }
    /// The value at a part of a turn, for a frequency in turns per frame.
    fn at(&self, phase: f64, turn: f64) -> f32 {
        let room = if turn > 0.0 { (0.5 / turn) as usize } else { usize::MAX };
        let i = self.tables.partition_point(|t| t.0 > room);
        let Some((_, t)) = self.tables.get(i) else { return 0.0 };
        let x = phase * self.size as f64;
        let (k, f) = (x as usize, x.fract() as f32);
        let mask = self.size - 1;
        let p = |i: usize| t[(k + i) & mask];
        // A cubic through the four points around.
        let (a, b, c, d) = (p(self.size - 1), p(0), p(1), p(2));
        b + f * (c - a / 3.0 - b / 2.0 - d / 6.0 + f * ((a + c) / 2.0 - b + f * ((d - a) / 6.0 + (b - c) / 2.0)))
    }
}

pub struct Oscillator {
    pub tone: Tone,
    phase: f64,
}
impl Oscillator {
    pub fn new(tone: Tone) -> Oscillator {
        Oscillator { tone, phase: 0.0 }
    }
    /// Writes the frames `from..to`, of which the first is `late` frames
    /// after the start.
    pub fn run(&mut self, out: &mut Block, from: usize, to: usize, late: f64, values: &[Values], rate: f64) {
        let steady = values[0].steady().zip(values[1].steady());
        let turns = |f: f32, d: f32| {
            let f = f as f64 * if d == 0.0 { 1.0 } else { 2f64.powf(d as f64 / 1200.0) } / rate;
            if f.is_finite() { f } else { 0.0 }
        };
        let one = steady.map(|(f, d)| turns(f, d));
        for i in from..to {
            let turn = one.unwrap_or_else(|| turns(values[0].at(i), values[1].at(i)));
            if i == from && late > 0.0 {
                self.phase = (late * turn).rem_euclid(1.0);
            }
            out[i] = match &self.tone {
                _ if turn.abs() >= 0.5 && !matches!(self.tone, Tone::Sine) => 0.0,
                Tone::Sine => if turn.abs() >= 0.5 { 0.0 } else { (self.phase * 2.0 * PI).sin() as f32 },
                Tone::Wave(w) => w.at(self.phase, turn.abs()),
            };
            self.phase = (self.phase + turn).rem_euclid(1.0);
        }
    }
}

/// `WaveShaperNode`
#[derive(Default)]
pub struct Shaper {
    pub curve: Option<Vec<f32>>,
    /// 1, 2 or 4 values for each frame.
    pub times: usize,
    states: Vec<Resampler>,
}
#[derive(Clone)]
struct Resampler {
    /// Inputs of the steps up, then of those down.
    up: [Vec<f32>; 2],
    down: [Vec<f32>; 2],
}
/// The length of the filter between two rates.
const TAPS: usize = 63;

fn half_band() -> &'static [f32; TAPS] {
    static L: std::sync::OnceLock<[f32; TAPS]> = std::sync::OnceLock::new();
    L.get_or_init(|| {
        let m = (TAPS / 2) as f64;
        let mut l = [0.0; TAPS];
        for (i, x) in l.iter_mut().enumerate() {
            let t = i as f64 - m;
            let sinc = if t == 0.0 { 0.5 } else { (PI * t / 2.0).sin() / (PI * t) };
            let w = 2.0 * PI * (i as f64 + 1.0) / (TAPS as f64 + 1.0);
            *x = (sinc * (0.42 - 0.5 * w.cos() + 0.08 * (2.0 * w).cos())) as f32;
        }
        l
    })
}
/// Doubles the rate.
fn up(x: &[f32], past: &mut Vec<f32>) -> Vec<f32> {
    let taps = half_band();
    past.resize(TAPS / 2, 0.0);
    past.extend(x);
    let keep = TAPS / 2;
    let out = (0..x.len() * 2).map(|i| {
        let newest = keep + i / 2;
        (i % 2..TAPS).step_by(2).map(|k| 2.0 * taps[k] * past.get(newest.wrapping_sub(k / 2)).copied().unwrap_or(0.0)).sum()
    }).collect();
    past.drain(..x.len());
    out
}
/// Halves it.
fn down(x: &[f32], past: &mut Vec<f32>) -> Vec<f32> {
    let taps = half_band();
    past.resize(TAPS - 1, 0.0);
    past.extend(x);
    let out = (0..x.len() / 2).map(|i| {
        let newest = TAPS - 1 + 2 * i;
        taps.iter().enumerate().map(|(k, t)| t * past[newest - k]).sum()
    }).collect();
    past.drain(..x.len());
    out
}

impl Shaper {
    fn bend(curve: &[f32], x: f32) -> f32 {
        let last = curve.len() - 1;
        let v = last as f32 / 2.0 * (x + 1.0);
        if v.is_nan() || v <= 0.0 {
            return curve[0];
        }
        if v >= last as f32 {
            return curve[last];
        }
        let k = v as usize;
        let f = v - k as f32;
        (1.0 - f) * curve[k] + f * curve[k + 1]
    }
    /// What it makes of silence, if that is not silent.
    pub fn hums(&self) -> bool {
        self.curve.as_ref().is_some_and(|c| !c.is_empty() && Shaper::bend(c, 0.0) != 0.0)
    }
    pub fn run(&mut self, channel: usize, x: &Block) -> Block {
        let Some(curve) = self.curve.as_ref().filter(|c| !c.is_empty()) else { return x.clone() };
        if self.times < 2 {
            return x.iter().map(|&x| Shaper::bend(curve, x)).collect();
        }
        while self.states.len() <= channel {
            self.states.push(Resampler { up: Default::default(), down: Default::default() });
        }
        let s = &mut self.states[channel];
        let mut l = up(x, &mut s.up[0]);
        if self.times > 2 {
            l = up(&l, &mut s.up[1]);
        }
        l.iter_mut().for_each(|x| *x = Shaper::bend(curve, *x));
        if self.times > 2 {
            l = down(&l, &mut s.down[1]);
        }
        let l = down(&l, &mut s.down[0]);
        let mut out = zeros();
        out.copy_from_slice(&l);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waves() {
        let w = Wave::square(48000.0);
        assert!((w.at(0.25, 0.001) - 0.85).abs() < 0.05);
        assert!((w.at(0.75, 0.001) + 0.85).abs() < 0.05);
        let t = Wave::triangle(48000.0);
        assert!((t.at(0.25, 0.0005) - 1.0).abs() < 0.01 && t.at(0.0, 0.0005).abs() < 0.01);
    }
}
