//! What looks at how loud something is: compression and analysis.

use crate::bus::{Bus, Meaning};
use crate::fft::Fft;
use crate::param::Values;
use crate::{q, zeros};
use std::f64::consts::PI;

/// `DynamicsCompressorNode`
#[derive(Default)]
pub struct Compressor {
    /// What came in during the last six milliseconds.
    past: Vec<Vec<f32>>,
    /// The level that it follows, and the gain, as factors.
    average: f64,
    gain: f64,
    /// In decibels.
    pub reduction: f32,
    tail: usize,
}

struct Bend {
    threshold: f64,
    knee: f64,
    ratio: f64,
}
impl Bend {
    /// The level that comes out for one that goes in, both as factors.
    fn at(&self, x: f64) -> f64 {
        if x <= 0.0 {
            return x;
        }
        let db = 20.0 * x.log10();
        let over = db - self.threshold;
        if over <= 0.0 {
            return x;
        }
        // In the knee the slope goes from one to that of the ratio.
        let slope = 1.0 / self.ratio;
        let out = if over < self.knee {
            db + (slope - 1.0) * over * over / (2.0 * self.knee)
        } else {
            self.threshold + self.knee + (slope - 1.0) * self.knee / 2.0 + (over - self.knee) * slope
        };
        10f64.powf(out / 20.0)
    }
}

impl Compressor {
    pub fn new() -> Compressor {
        Compressor { average: 1.0, gain: 1.0, ..Compressor::default() }
    }
    /// threshold, knee, ratio, attack and release
    pub fn run(&mut self, input: &Bus, v: &[Values], rate: f64) -> Bus {
        let ahead = (0.006 * rate) as usize;
        if input.is_empty() {
            if self.tail == 0 {
                self.past.clear();
                self.reduction = 0.0;
                (self.average, self.gain) = (1.0, 1.0);
                return Bus::default();
            }
            self.tail -= 1;
        } else {
            self.tail = ahead / q() + 1;
        }
        let n = if input.is_empty() { self.past.len() } else { input.len() };
        self.past.resize(n, vec![0.0; ahead]);
        for (c, p) in self.past.iter_mut().enumerate() {
            p.extend(input.0.get(c).unwrap_or(&zeros()));
        }
        let bend = Bend { threshold: v[0].first() as f64, knee: v[1].first() as f64, ratio: (v[2].first() as f64).max(1.0) };
        let makeup = (1.0 / bend.at(1.0)).powf(0.6);
        let ease = |seconds: f32| 1.0 - (-1.0 / (seconds as f64 * rate).max(1.0)).exp();
        let (attack, release, down, up) = (ease(v[3].first()), ease(v[4].first()), ease(0.0005), ease(0.005));
        let mut out = Bus::silent(n);
        for i in 0..q() {
            let level = input.0.iter().map(|c| (c[i] as f64).abs()).fold(0.0, f64::max);
            let wanted = if level < 0.0001 { 1.0 } else { bend.at(level) / level };
            // Short peaks are smoothed a little first.
            self.average += (wanted - self.average) * if wanted < self.average { down } else { up };
            self.gain += (self.average - self.gain) * if self.average < self.gain { attack } else { release };
            let g = (self.gain * makeup) as f32;
            for (o, p) in out.0.iter_mut().zip(&self.past) {
                o[i] = p[i] * g;
            }
        }
        self.past.iter_mut().for_each(|p| drop(p.drain(..q())));
        self.reduction = (20.0 * self.gain.max(1e-6).log10()) as f32;
        out
    }
}

/// `AnalyserNode`
pub struct Analyser {
    pub size: usize,
    pub smoothing: f64,
    pub low: f64,
    pub high: f64,
    /// The last samples of all channels together.
    past: Vec<f32>,
    at: usize,
    /// How loud each frequency is, as a factor, and in which quantum that was
    /// worked out.
    levels: Vec<f32>,
    known: Option<u64>,
}
const MOST: usize = 32768;
impl Default for Analyser {
    fn default() -> Analyser {
        Analyser { size: 2048, smoothing: 0.8, low: -100.0, high: -30.0, past: vec![0.0; 2 * MOST], at: 0, levels: vec![0.0; 1024], known: None }
    }
}
impl Analyser {
    pub fn resize(&mut self, size: usize) {
        if self.size != size {
            self.size = size;
            self.levels = vec![0.0; size / 2];
            self.known = None;
        }
    }
    pub(crate) fn hear(&mut self, b: &Bus) {
        let x = if b.is_empty() { zeros() } else { b.mixed(1, Meaning::Speakers).0.swap_remove(0) };
        for x in x {
            self.past[self.at] = x;
            self.at = (self.at + 1) % self.past.len();
        }
    }
    pub fn wave(&self) -> Vec<f32> {
        let n = self.past.len();
        (0..self.size).map(|i| self.past[(self.at + n - self.size + i) % n]).collect()
    }
    /// In decibels.
    pub fn spectrum(&mut self, now: u64) -> Vec<f32> {
        if self.known != Some(now) {
            self.known = Some(now);
            let n = self.size;
            let mut re = self.wave();
            for (i, x) in re.iter_mut().enumerate() {
                let t = 2.0 * PI * i as f64 / n as f64;
                *x *= (0.42 - 0.5 * t.cos() + 0.08 * (2.0 * t).cos()) as f32;
            }
            let mut im = vec![0.0; n];
            Fft::new(n).run(&mut re, &mut im, false);
            for (i, l) in self.levels.iter_mut().enumerate() {
                let x = (re[i] as f64).hypot(im[i] as f64) / n as f64;
                let y = self.smoothing * *l as f64 + (1.0 - self.smoothing) * x;
                *l = if y.is_finite() { y as f32 } else { 0.0 };
            }
        }
        self.levels.iter().map(|&x| 20.0 * x.log10()).collect()
    }
    /// A level between the two ends as a byte.
    pub fn as_byte(&self, db: f32) -> u8 {
        (255.0 / (self.high - self.low) * (db as f64 - self.low)).clamp(0.0, 255.0) as u8
    }
}
