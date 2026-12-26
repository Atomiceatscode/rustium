//! Recording: compresses pictures and sound as they come, on a thread of its
//! own, and puts them into a file.

use crate::mux::{Container, Piece, Stream, Writer};
use crate::raw::Weights;
use crate::system;
use crate::{Codec, Shape};
use rustium_paint::Bitmap;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What is to be made.
#[derive(Clone, Debug)]
pub struct Plan {
    pub container: Container,
    pub video: Option<Codec>,
    pub audio: Option<Codec>,
    pub channels: u16,
    /// Bits in a second.
    pub video_rate: u32,
    pub audio_rate: u32,
    /// Whether that is always the same for sound.
    pub constant: bool,
    /// How often there is a key frame, in seconds and in frames.
    pub key_time: Option<f64>,
    pub key_count: Option<u32>,
}

/// Gives the samples that have come since the last call, of all channels in
/// turn, at 48000 in a second.
pub type Source = Box<dyn FnMut(&mut Vec<f32>) + Send>;

pub enum News {
    Bytes(Vec<u8>),
    /// All up to a certain request has been given out.
    Flushed(u64),
    Done,
    Failed,
}

enum Order {
    Picture(Arc<Bitmap>, Instant),
    Pause(bool, Instant),
    Flush(u64),
    Stop,
}

/// A recording, which ends when this is dropped.
pub struct Recorder(Sender<Order>);

impl Recorder {
    pub fn new(plan: Plan, source: Option<Source>, tell: impl Fn(News) + Send + 'static) -> Option<Recorder> {
        let (to, orders) = channel();
        let work = move || {
            let _system = system::enter();
            let mut w = Work::new(plan, source);
            let mut out = Vec::new();
            loop {
                let order = orders.recv_timeout(Duration::from_millis(20));
                let good = match order {
                    Ok(Order::Picture(b, at)) => w.picture(b, at),
                    Ok(Order::Pause(yes, at)) => {
                        w.sound(false);
                        w.pause(yes, at);
                        true
                    }
                    Ok(Order::Flush(n)) => {
                        let good = w.sound(false);
                        w.write(&mut out, true);
                        if !out.is_empty() {
                            tell(News::Bytes(std::mem::take(&mut out)));
                        }
                        tell(News::Flushed(n));
                        good
                    }
                    Ok(Order::Stop) => {
                        w.sound(true);
                        w.finish(&mut out);
                        tell(News::Bytes(std::mem::take(&mut out)));
                        tell(News::Done);
                        return;
                    }
                    Err(RecvTimeoutError::Timeout) => w.sound(false),
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                if !good {
                    tell(News::Failed);
                    return;
                }
                w.write(&mut out, false);
                if !out.is_empty() {
                    tell(News::Bytes(std::mem::take(&mut out)));
                }
            }
        };
        std::thread::Builder::new().name("recorder".into()).spawn(work).ok()?;
        Some(Recorder(to))
    }
    pub fn picture(&self, b: Arc<Bitmap>) {
        let _ = self.0.send(Order::Picture(b, Instant::now()));
    }
    pub fn pause(&self, yes: bool) {
        let _ = self.0.send(Order::Pause(yes, Instant::now()));
    }
    /// Asks for all that has been recorded so far.
    pub fn flush(&self, n: u64) {
        let _ = self.0.send(Order::Flush(n));
    }
    pub fn stop(&self) {
        let _ = self.0.send(Order::Stop);
    }
}

/// Whether there is something that makes this.
pub fn encodes(c: Codec) -> bool {
    matches!(c, Codec::Vp8 | Codec::Opus | Codec::Pcm(32, true)) || matches!(c, Codec::H264 | Codec::Aac) && system::encodes(c)
}

enum Pictures {
    None,
    Vp8(Box<vp8_encoder::Encoder>),
    System(system::Encoder),
}
enum Sounds {
    None,
    Opus(Box<opus_pure::OpusEncoder>),
    System(system::Encoder),
    Plain,
}

struct Work {
    plan: Plan,
    start: Instant,
    paused: Option<Instant>,
    /// How long it was paused in all.
    lost: f64,
    source: Option<Source>,
    pictures: Pictures,
    /// The size that they are encoded in, and that the file tells.
    size: (u32, u32),
    /// When the last picture and the last key frame were.
    last: Option<f64>,
    key: (f64, u32),
    sounds: Sounds,
    samples: Vec<f32>,
    /// When the first of `samples` is heard.
    at: Option<f64>,
    streams: Vec<Option<Stream>>,
    /// What has been encoded, in the order of time.
    ready: Vec<Piece>,
    writer: Option<Writer>,
    /// The places of the streams in the file.
    places: Vec<Option<usize>>,
}

const RATE: u32 = 48000;

impl Work {
    fn new(plan: Plan, source: Option<Source>) -> Work {
        Work {
            start: Instant::now(),
            paused: None,
            lost: 0.0,
            source,
            pictures: Pictures::None,
            size: (0, 0),
            last: None,
            key: (0.0, 0),
            sounds: Sounds::None,
            samples: Vec::new(),
            at: None,
            streams: vec![None, None],
            ready: Vec::new(),
            writer: None,
            places: Vec::new(),
            plan,
        }
    }
    fn time(&self, t: Instant) -> f64 {
        (t.saturating_duration_since(self.start).as_secs_f64() - self.lost).max(0.0)
    }
    fn pause(&mut self, yes: bool, t: Instant) {
        match (yes, self.paused) {
            (true, None) => self.paused = Some(t),
            (false, Some(p)) => {
                self.lost += (t - p).as_secs_f64();
                self.paused = None;
            }
            _ => {}
        }
    }

    /// Compresses a picture. Whether that worked.
    fn picture(&mut self, b: Arc<Bitmap>, at: Instant) -> bool {
        let Some(codec) = self.plan.video else { return true };
        if self.paused.is_some() || b.width == 0 || b.height == 0 {
            return true;
        }
        // No two at the same time.
        let time = self.last.map_or(0.0, |l| l + 0.001).max(self.time(at));
        let step = self.last.map_or(1.0 / 30.0, |l| (time - l).clamp(0.001, 1.0));
        self.last = Some(time);
        self.key.1 += 1;
        let due = self.plan.key_time.is_some_and(|n| time - self.key.0 >= n) || self.plan.key_count.is_some_and(|n| self.key.1 > n);
        let due = due || self.plan.key_time.is_none() && self.plan.key_count.is_none() && self.key.1 > 100;
        let rate = self.plan.video_rate.max(1000);
        let mut out = Vec::new();
        if codec == Codec::Vp8 {
            let size = (b.width.min(16383), b.height.min(16383));
            if self.size != size || matches!(self.pictures, Pictures::None) {
                let Ok(e) = vp8_encoder::Encoder::new(vp8_encoder::EncoderConfig::new(size.0, size.1, 30, rate)) else { return false };
                (self.pictures, self.size) = (Pictures::Vp8(Box::new(e)), size);
            }
            let planes = Planes::new(&b, size, Weights::Bt601.of());
            let Pictures::Vp8(e) = &mut self.pictures else { return false };
            match e.encode(&planes.picture(), due) {
                Ok(Some(f)) => out.push((time, f.keyframe, f.data)),
                Ok(None) => {}
                Err(_) => return false,
            }
            self.streams[0].get_or_insert_with(|| Stream { codec, shape: Shape::Video { width: size.0, height: size.1 }, config: Vec::new() });
        } else {
            // The size stays what it was, and is even.
            if matches!(self.pictures, Pictures::None) {
                self.size = ((b.width & !1).clamp(64, 4096), (b.height & !1).clamp(64, 2304));
                let Some(e) = system::Encoder::video(self.size, rate) else { return false };
                self.pictures = Pictures::System(e);
            }
            let weights = if self.size.1 >= 720 { Weights::Bt709 } else { Weights::Bt601 };
            let planes = Planes::new(&b, self.size, weights.of());
            let Pictures::System(e) = &mut self.pictures else { return false };
            let Some(l) = e.push(&planes.interleaved(), time, step, due) else { return false };
            self.video_out(l, &mut out);
        }
        self.add_pictures(out, step);
        true
    }
    /// Turns what the system made into what the file wants.
    fn video_out(&mut self, l: Vec<system::Encoded>, out: &mut Vec<(f64, bool, Vec<u8>)>) {
        for p in l {
            let (config, data, key) = units(&p.data);
            if let (Some(config), None) = (config, &self.streams[0]) {
                let shape = Shape::Video { width: self.size.0, height: self.size.1 };
                self.streams[0] = Some(Stream { codec: Codec::H264, shape, config });
            }
            out.push((p.time, key, data));
        }
    }
    fn add_pictures(&mut self, l: Vec<(f64, bool, Vec<u8>)>, duration: f64) {
        for (time, key, data) in l {
            if key {
                self.key = (time, 1);
            }
            self.ready.push(Piece { stream: 0, time, duration, key, data });
        }
    }

    /// Takes the sound that has come. Whether that worked.
    fn sound(&mut self, last: bool) -> bool {
        let (Some(source), Some(codec)) = (&mut self.source, self.plan.audio) else { return true };
        let old = self.samples.len();
        source(&mut self.samples);
        if self.paused.is_some() {
            self.samples.truncate(old);
        }
        let per = self.plan.channels.max(1) as usize;
        let rate = self.plan.audio_rate;
        if matches!(self.sounds, Sounds::None) {
            let mut config = Vec::new();
            match codec {
                Codec::Opus => {
                    let Ok(mut e) = opus_pure::OpusEncoder::new(RATE as i32, per, opus_pure::Application::Audio) else { return false };
                    e.bitrate_bps = rate.clamp(6000, 510_000) as i32;
                    if self.plan.constant {
                        e.rate_control = opus_pure::RateControl::Cbr;
                    }
                    e.complexity = 5;
                    // RFC 7845 §5.1.
                    config = b"OpusHead\x01".to_vec();
                    config.push(per as u8);
                    config.extend((e.lookahead() as u16).to_le_bytes());
                    config.extend(RATE.to_le_bytes());
                    config.extend([0, 0, 0]);
                    self.sounds = Sounds::Opus(Box::new(e));
                }
                Codec::Aac => {
                    let Some(e) = system::Encoder::audio(RATE, per as u16, rate) else { return false };
                    config = e.config();
                    self.sounds = Sounds::System(e);
                }
                _ => self.sounds = Sounds::Plain,
            }
            self.streams[1] = Some(Stream { codec, shape: Shape::Audio { rate: RATE, channels: per as u16 }, config });
        }
        if self.samples.len() > old {
            // Follows the clock if the sound had stopped for a while.
            let now = self.time(self.paused.unwrap_or_else(Instant::now));
            let end = now - (self.samples.len() - old) as f64 / (per * RATE as usize) as f64;
            let here = self.at.map(|t| t + old as f64 / (per * RATE as usize) as f64);
            match here {
                Some(h) if end - h < 0.2 => {}
                Some(h) => self.at = self.at.map(|t| t + end - h),
                None => self.at = Some(end.max(0.0)),
            }
        }
        let frame = match codec {
            Codec::Aac => 1024,
            Codec::Opus => 960,
            _ => 480,
        } * per;
        if last && !self.samples.is_empty() {
            self.samples.resize(self.samples.len().next_multiple_of(frame), 0.0);
        }
        let mut at = self.at.unwrap_or(0.0);
        let mut packets = Vec::new();
        let duration = (frame / per) as f64 / RATE as f64;
        let mut good = true;
        for part in self.samples.chunks_exact(frame) {
            match &mut self.sounds {
                Sounds::Opus(e) => {
                    let mut to = [0u8; 1500];
                    match e.encode(part, frame / per, &mut to) {
                        Ok(n) => packets.push((at, to[..n].to_vec())),
                        Err(_) => good = false,
                    }
                }
                Sounds::System(e) => {
                    let bytes: Vec<u8> = part.iter().flat_map(|x| ((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
                    match e.push(&bytes, at, duration, false) {
                        Some(l) => packets.extend(l.into_iter().map(|p| (p.time, p.data))),
                        None => good = false,
                    }
                }
                _ => packets.push((at, part.iter().flat_map(|x| x.to_le_bytes()).collect())),
            }
            at += duration;
        }
        let used = self.samples.len() / frame * frame;
        self.samples.drain(..used);
        self.at = self.at.map(|_| at);
        self.ready.extend(packets.into_iter().map(|(time, data)| Piece { stream: 1, time, duration, key: true, data }));
        good
    }

    /// Writes what is certain to come before all that follows; everything if
    /// `all` is true.
    fn write(&mut self, out: &mut Vec<u8>, all: bool) {
        let wanted = [self.plan.video.is_some(), self.plan.audio.is_some()];
        if self.writer.is_none() {
            // Pictures may never come.
            let missing = (0..2).any(|i| wanted[i] && self.streams[i].is_none());
            if self.ready.is_empty() || missing && self.time(Instant::now()) < 3.0 {
                return;
            }
            let mut n = 0;
            self.places = self.streams.iter().map(|s| s.is_some().then(|| { n += 1; n - 1 })).collect();
            self.writer = Some(Writer::new(self.plan.container, self.streams.iter().flatten().cloned().collect(), out));
            // The beginning comes by itself.
            if !all {
                return;
            }
        }
        let Some(w) = &mut self.writer else { return };
        self.ready.sort_by(|a, b| a.time.total_cmp(&b.time));
        // The other stream may lag behind, but not for long.
        let newest = |i: usize| self.ready.iter().filter(|p| p.stream == i).map(|p| p.time).next_back();
        let latest = self.ready.last().map_or(0.0, |p| p.time);
        let safe = (0..2).filter(|&i| self.places[i].is_some()).map(|i| newest(i).unwrap_or(0.0)).fold(f64::INFINITY, f64::min);
        let until = if all { f64::INFINITY } else { safe.max(latest - 0.5) };
        let n = self.ready.partition_point(|p| p.time <= until);
        for mut p in self.ready.drain(..n) {
            if let Some(i) = self.places[p.stream] {
                p.stream = i;
                w.add(p, out);
            }
        }
        if all {
            w.flush(out);
        }
    }
    fn finish(&mut self, out: &mut Vec<u8>) {
        if let Pictures::System(e) = &mut self.pictures {
            let l = e.drain();
            let mut more = Vec::new();
            self.video_out(l, &mut more);
            self.add_pictures(more, 1.0 / 30.0);
        }
        if let Sounds::System(e) = &mut self.sounds {
            let l = e.drain();
            self.ready.extend(l.into_iter().map(|p| Piece { stream: 1, time: p.time, duration: 1024.0 / RATE as f64, key: true, data: p.data }));
        }
        // Nothing more comes for a stream that has not begun.
        self.start = self.start.checked_sub(Duration::from_secs(3)).unwrap_or(self.start);
        self.write(out, true);
    }
}

/// A picture in YUV with a quarter of the colours.
pub struct Planes {
    pub size: (u32, u32),
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    /// Whether each value is as bright as in sRGB, and not as in films.
    pub srgb: bool,
}
impl Planes {
    /// The colours of a picture over black, brought to a size.
    pub fn new(b: &Bitmap, size: (u32, u32), (kr, kb): (f64, f64)) -> Planes {
        let (w, h) = (size.0 as usize, size.1 as usize);
        let (bw, bh) = (b.width as usize, b.height as usize);
        let same = (bw, bh) == (w, h);
        let row = |y: usize, to: &mut Vec<[u8; 4]>| {
            to.clear();
            if same {
                to.extend_from_slice(&b.pixels[y * w..][..w]);
            } else {
                let from = &b.pixels[(y * bh / h) * bw..][..bw];
                to.extend((0..w).map(|x| from[x * bw / w]));
            }
        };
        let fix = |v: f64| (v * 65536.0).round() as i32;
        let (yr, yg, yb) = (fix(kr * 219.0 / 255.0), fix((1.0 - kr - kb) * 219.0 / 255.0), fix(kb * 219.0 / 255.0));
        let c = 112.0 / 255.0;
        let (ur, ug) = (fix(-kr / (1.0 - kb) * c), fix(-(1.0 - kr - kb) / (1.0 - kb) * c));
        let (vg, vb) = (fix(-(1.0 - kr - kb) / (1.0 - kr) * c), fix(-kb / (1.0 - kr) * c));
        let half = fix(c);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let (mut ys, mut us, mut vs) = (Vec::with_capacity(w * h), Vec::with_capacity(cw * ch), Vec::with_capacity(cw * ch));
        let (mut one, mut two) = (Vec::with_capacity(w), Vec::with_capacity(w));
        for y in (0..h).step_by(2) {
            row(y, &mut one);
            row((y + 1).min(h - 1), &mut two);
            let bright = |p: &[u8; 4]| (((yr * p[0] as i32 + yg * p[1] as i32 + yb * p[2] as i32 + 0x8000) >> 16) + 16) as u8;
            ys.extend(one.iter().map(bright));
            if y + 1 < h {
                ys.extend(two.iter().map(bright));
            }
            for x in (0..w).step_by(2) {
                let n = (x + 1).min(w - 1);
                let s = |i: usize| one[x][i] as i32 + one[n][i] as i32 + two[x][i] as i32 + two[n][i] as i32;
                let (r, g, b) = (s(0), s(1), s(2));
                us.push((((ur * r + ug * g + half * b + 0x2_0000) >> 18) + 128) as u8);
                vs.push((((half * r + vg * g + vb * b + 0x2_0000) >> 18) + 128) as u8);
            }
        }
        Planes { size, y: ys, u: us, v: vs, srgb: false }
    }
    /// The same with colours for each pixel.
    pub fn dense(b: &Bitmap, size: (u32, u32), (kr, kb): (f64, f64)) -> Planes {
        let (mut ys, mut us, mut vs) = (Vec::new(), Vec::new(), Vec::new());
        for p in &b.pixels {
            let [r, g, bl] = [p[0] as f64, p[1] as f64, p[2] as f64];
            let y = kr * r + (1.0 - kr - kb) * g + kb * bl;
            ys.push((y * 219.0 / 255.0 + 16.0).round() as u8);
            us.push(((bl - y) / (2.0 - 2.0 * kb) * 224.0 / 255.0 + 128.0).round() as u8);
            vs.push(((r - y) / (2.0 - 2.0 * kr) * 224.0 / 255.0 + 128.0).round() as u8);
        }
        Planes { size, y: ys, u: us, v: vs, srgb: false }
    }
    /// The same on a larger picture, where the edges go on.
    pub(crate) fn widened(&self, (w, h): (u32, u32)) -> Planes {
        let grow = |p: &[u8], (a, b): (u32, u32), (w, h): (u32, u32)| {
            (0..h).flat_map(|y| (0..w).map(move |x| p[(y.min(b - 1) * a + x.min(a - 1)) as usize])).collect()
        };
        let half = |s: (u32, u32)| (s.0.div_ceil(2), s.1.div_ceil(2));
        let (from, to) = (half(self.size), half((w, h)));
        Planes { size: (w, h), y: grow(&self.y, self.size, (w, h)), u: grow(&self.u, from, to), v: grow(&self.v, from, to), srgb: self.srgb }
    }
    pub fn picture(&self) -> vp8_encoder::Picture<'_> {
        let (w, h) = self.size;
        let cw = w.div_ceil(2) as usize;
        vp8_encoder::Picture { width: w, height: h, y: &self.y, u: &self.u, v: &self.v, y_stride: w as usize, uv_stride: cw }
    }
    /// As NV12: the two colours in turn after the brightness.
    pub(crate) fn interleaved(&self) -> Vec<u8> {
        let mut out = self.y.clone();
        out.extend(self.u.iter().zip(&self.v).flat_map(|(u, v)| [*u, *v]));
        out
    }
}

/// Splits a frame of H.264 with start codes: an `avcC` if it has parameter
/// sets, the frame with lengths in front of its units, and whether it is a key
/// frame.
pub(crate) fn units(b: &[u8]) -> (Option<Vec<u8>>, Vec<u8>, bool) {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= b.len() {
        if b[i..i + 3] == [0, 0, 1] {
            starts.push(i);
            i += 3;
        } else {
            i += 1;
        }
    }
    let (mut sps, mut pps, mut out, mut key) = (None, None, Vec::new(), false);
    for (k, &s) in starts.iter().enumerate() {
        let mut u = &b[s + 3..starts.get(k + 1).copied().unwrap_or(b.len())];
        while let [rest @ .., 0] = u {
            u = rest;
        }
        match u.first().map(|t| t & 31) {
            Some(7) => sps = Some(u),
            Some(8) => pps = Some(u),
            Some(9) | None => {}
            Some(t) => {
                key |= t == 5;
                out.extend((u.len() as u32).to_be_bytes());
                out.extend_from_slice(u);
            }
        }
    }
    let config = sps.zip(pps).filter(|(s, _)| s.len() > 3).map(|(s, p)| {
        let mut c = vec![1, s[1], s[2], s[3], 0xff, 0xe1];
        for (i, u) in [s, p].into_iter().enumerate() {
            if i == 1 {
                c.push(1);
            }
            c.extend((u.len() as u16).to_be_bytes());
            c.extend_from_slice(u);
        }
        c
    });
    (config, out, key)
}
