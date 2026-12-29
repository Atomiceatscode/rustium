//! Where sound begins: when sources play, recordings, and other threads.

use crate::bus::Bus;
use crate::param::Values;
use crate::q;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

/// When a source plays, in frames.
#[derive(Default)]
pub struct Schedule {
    pub start: Option<f64>,
    pub stop: Option<f64>,
    /// It has played its last frame.
    pub done: bool,
    pub running: bool,
    told: bool,
}
impl Schedule {
    pub fn from(start: f64) -> Schedule {
        Schedule { start: Some(start), ..Schedule::default() }
    }
    /// The part of a quantum in which it is to be heard.
    pub fn span(&mut self, now: u64) -> Option<(usize, usize)> {
        let start = self.start.filter(|_| !self.done)?;
        let end = now as f64 + q() as f64;
        let stop = self.stop.unwrap_or(f64::INFINITY);
        let from = (start.ceil() - now as f64).max(0.0);
        let to = (stop.ceil().min(end) - now as f64).max(0.0);
        if stop <= end {
            self.done = true;
        }
        (start < end && from < to).then_some((from as usize, to as usize))
    }
    /// Whether it has just ended.
    pub fn over(&mut self) -> bool {
        self.done && !std::mem::replace(&mut self.told, true)
    }
}

/// A recording.
pub struct Clip {
    pub rate: f32,
    pub channels: Vec<Vec<f32>>,
}

/// `AudioBufferSourceNode`
#[derive(Default)]
pub struct Player {
    pub clip: Option<Arc<Clip>>,
    pub repeat: bool,
    /// In seconds of the recording, as everything here.
    pub loop_start: f64,
    pub loop_end: f64,
    pub offset: f64,
    pub duration: Option<f64>,
    /// Where it is, in frames of the recording, and how many it has played.
    at: Option<f64>,
    played: f64,
    entered: bool,
}
impl Player {
    pub fn run(&mut self, s: &mut Schedule, v: &[Values], now: u64, rate: f64) -> Bus {
        let Some(start) = s.start.filter(|_| !s.done) else { return Bus::default() };
        let Some((from, to)) = s.span(now) else { return Bus::default() };
        let Some(clip) = self.clip.clone().filter(|c| c.channels.first().is_some_and(|c| !c.is_empty())) else { return Bus::default() };
        let length = clip.channels[0].len();
        let own = clip.rate as f64;
        let step = v[0].first() as f64 * 2f64.powf(v[1].first() as f64 / 1200.0) * own / rate;
        let step = if step.is_finite() { step } else { own / rate };
        let snap = |x: f64| if (x - x.round()).abs() < 1e-6 { x.round() } else { x };
        // Only a part may be repeated.
        let end = length as f64;
        let (mut first, mut last) = (0.0, end);
        if self.loop_start >= 0.0 && self.loop_end > 0.0 && self.loop_start < self.loop_end {
            let (a, b) = (snap(self.loop_start * own), snap(self.loop_end * own).min(end));
            if a < b {
                (first, last) = (a, b);
            }
        }
        let most = self.duration.map_or(f64::INFINITY, |d| snap(d * own));
        let mut out = Bus::silent(clip.channels.len());
        let mut at = match self.at {
            Some(at) => at,
            None => {
                let mut at = snap(self.offset * own).clamp(0.0, end);
                if self.repeat && at >= last && step >= 0.0 {
                    at = first;
                }
                let late = (now + from as u64) as f64 - start;
                self.played = late * step.abs();
                at + late * step
            }
        };
        for i in from..to {
            if self.played >= most - 1e-9 {
                s.done = true;
                break;
            }
            if self.repeat {
                if !self.entered && (step >= 0.0 && at >= first || step < 0.0 && at < last) {
                    self.entered = true;
                }
                if self.entered && (at < first || at >= last) {
                    at = snap(first + (at - first).rem_euclid(last - first));
                    if at >= last {
                        at = first;
                    }
                }
            } else if at >= end && step >= 0.0 || at < 0.0 && step <= 0.0 {
                s.done = true;
                break;
            }
            if at >= 0.0 && at < end {
                let at = snap(at);
                let k = (at as usize).min(length - 1);
                let f = (at - k as f64) as f32;
                let inside = k + 1 < length && !(self.repeat && self.entered && (k + 1) as f64 >= last);
                let next = if inside { k + 1 } else if self.repeat { first as usize } else { length };
                for (o, c) in out.0.iter_mut().zip(&clip.channels) {
                    o[i] = if f == 0.0 {
                        c[k]
                    } else if next < length {
                        c[k] + (c[next] - c[k]) * f
                    } else if k > 0 {
                        // After the last frame it goes on as it went.
                        c[k] + (c[k] - c[k - 1]) * f
                    } else {
                        c[k]
                    };
                }
            }
            at += step;
            self.played += step.abs();
        }
        // It ends in the quantum of its last frame.
        if !self.repeat && step > 0.0 && at >= end - 1e-9 || self.played >= most - 1e-9 {
            s.done = true;
        }
        self.at = Some(at);
        out
    }
}

/// Sound on its way from one thread to others.
#[derive(Default)]
pub struct Tap {
    pub rate: f64,
    channels: Vec<VecDeque<f32>>,
    /// The number of the first frame that is still there, and of the next.
    first: u64,
    last: u64,
}
pub(crate) fn locked(t: &Mutex<Tap>) -> MutexGuard<'_, Tap> {
    t.lock().unwrap_or_else(|e| e.into_inner())
}
impl Tap {
    pub fn end(&self) -> u64 {
        self.last
    }
    /// Adds samples of all channels in turn.
    pub fn pour(&mut self, samples: &[f32], channels: usize, rate: f64) {
        self.set(channels, rate);
        for (i, x) in samples.iter().enumerate() {
            self.channels[i % channels].push_back(*x);
        }
        self.last += (samples.len() / channels) as u64;
        self.trim();
    }
    pub(crate) fn write(&mut self, b: &Bus, channels: usize, rate: f64) {
        let b = if b.is_empty() { Bus::silent(channels) } else { b.clone() };
        self.set(b.len(), rate);
        for (to, from) in self.channels.iter_mut().zip(&b.0) {
            to.extend(from);
        }
        self.last += q() as u64;
        self.trim();
    }
    fn set(&mut self, channels: usize, rate: f64) {
        if self.channels.len() != channels || self.rate != rate {
            self.rate = rate;
            self.channels = vec![VecDeque::new(); channels];
            self.first = self.last;
        }
    }
    /// A second is the most that is kept.
    fn trim(&mut self) {
        let extra = self.channels.first().map_or(0, |c| c.len()).saturating_sub((self.rate as usize).max(8192));
        self.channels.iter_mut().for_each(|c| drop(c.drain(..extra)));
        self.first += extra as u64;
    }
    /// The next frames after `at`, of which nothing may be there yet.
    pub(crate) fn read(&mut self, at: &mut u64, rate: f64) -> Bus {
        if self.channels.is_empty() || self.rate <= 0.0 {
            return Bus::default();
        }
        let step = self.rate / rate;
        let need = (q() as f64 * step).ceil() as u64;
        // Neither too far behind nor before what is there.
        let far = (self.rate * 0.2) as u64;
        if *at < self.first || *at + need + far < self.last {
            *at = self.last.saturating_sub(need + far / 4).max(self.first);
        }
        if *at + need > self.last {
            return Bus::silent(self.channels.len());
        }
        let from = (*at - self.first) as f64;
        let mut out = Bus::silent(self.channels.len());
        for (o, c) in out.0.iter_mut().zip(&self.channels) {
            for (i, o) in o.iter_mut().enumerate() {
                let x = from + i as f64 * step;
                let (k, f) = (x as usize, x.fract() as f32);
                let a = c.get(k).copied().unwrap_or(0.0);
                *o = if f == 0.0 { a } else { a + (c.get(k + 1).copied().unwrap_or(a) - a) * f };
            }
        }
        *at += (q() as f64 * step).round() as u64;
        out
    }
    /// What has come after frame `at`, of as many channels in turn as wanted
    /// and at another rate. `at` is moved on.
    pub fn pull(&self, at: &mut f64, channels: usize, rate: f64) -> Vec<f32> {
        if self.channels.is_empty() || self.rate <= 0.0 {
            return Vec::new();
        }
        *at = at.max(self.first as f64);
        let step = self.rate / rate;
        let n = ((self.last as f64 - 1.0 - *at) / step).floor().max(0.0) as usize;
        let from = *at - self.first as f64;
        let mut out = vec![0.0; n * channels];
        let there = self.channels.len();
        for (c, own) in self.channels.iter().enumerate().take(if channels == 1 { there } else { channels }) {
            for i in 0..n {
                let x = from + i as f64 * step;
                let (k, f) = (x as usize, x.fract() as f32);
                let a = own.get(k).copied().unwrap_or(0.0);
                let v = if f == 0.0 { a } else { a + (own.get(k + 1).copied().unwrap_or(a) - a) * f };
                if channels == 1 {
                    out[i] += v / there as f32;
                } else {
                    // One channel is heard on both sides.
                    out[i * channels + c..(i + 1) * channels].iter_mut().take(if there == 1 { channels } else { 1 }).for_each(|o| *o = v);
                }
            }
        }
        *at += n as f64 * step;
        out
    }
    /// All from `at` on, one list for each channel.
    pub fn take(&self, at: &mut u64) -> Vec<Vec<f32>> {
        let skip = (at.saturating_sub(self.first) as usize).min(self.channels.first().map_or(0, |c| c.len()));
        *at = self.last;
        self.channels.iter().map(|c| c.iter().skip(skip).copied().collect()).collect()
    }
}
