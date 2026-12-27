//! Codecs for pages that take files apart themselves: each has a thread that
//! decodes or encodes one piece after the other and tells what came out.

use crate::av1;
use crate::flac_frame::{self, Info};
use crate::opus::{Packer, Unpacker, Way};
use crate::raw::{Codes, Raw, Weights};
use crate::system::{self, Decoder};
use crate::{Codec, Decoded, Packet, Planes, Shape, Track};
use std::collections::VecDeque;
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;

/// What a codec does from now on.
pub enum Job {
    /// Decodes; `quick` has pictures come out without waiting for others.
    Decode { track: Track, quick: bool },
    Pictures(PicturePlan),
    Sound(SoundPlan),
}
#[derive(Clone, Debug)]
pub struct PicturePlan {
    pub codec: Codec,
    pub size: (u32, u32),
    /// Bits and frames in a second.
    pub bits: u32,
    pub rate: f64,
    pub constant: bool,
    /// Frames may be left out to keep up.
    pub realtime: bool,
    pub layers: u8,
    /// For H.264: with start codes in place of lengths, and which profile.
    pub start_codes: bool,
    /// For AV1 it is 1 if colours are kept for each pixel.
    pub profile: u32,
}
#[derive(Clone, Debug)]
pub struct SoundPlan {
    pub codec: Codec,
    pub rate: u32,
    pub channels: u16,
    pub bits: u32,
    pub constant: bool,
    /// For Opus: microseconds in a packet, and how much work it may be.
    pub frame: u32,
    pub complexity: i32,
    /// 0 for anything, 1 for speech, 2 for little delay.
    pub purpose: u8,
    /// 0 for not known, 1 for music, 2 for a voice.
    pub signal: u8,
    /// Hardly anything is made of silence, and each packet has some of the one
    /// before for the case that it is lost, as some in a hundred are.
    pub quiet: bool,
    pub repeats: bool,
    pub loss: u8,
}

/// Times are in microseconds.
pub enum Order {
    Job(Job),
    Data { data: Vec<u8>, time: i64, duration: Option<i64>, key: bool },
    Picture { planes: Planes, weights: Weights, time: i64, duration: Option<i64>, key: bool },
    /// Samples of all channels in turn.
    Samples { samples: Vec<f32>, rate: u32, channels: u16, time: i64 },
    /// Wants all that is still inside, and to know when that is out.
    Flush(u32),
}
pub enum Made {
    Picture { raw: Raw, time: i64, duration: Option<i64> },
    Sound { samples: Vec<f32>, rate: u32, channels: u16, time: i64 },
    /// `config` is what decoders have to know, if that is new.
    Piece { data: Vec<u8>, time: i64, duration: Option<i64>, key: bool, layer: u8, config: Option<Vec<u8>>, weights: Weights },
    /// One more piece of work has been begun.
    Taken,
    Flushed(u32),
    Failed(&'static str),
}

/// One codec. Its thread ends when this is dropped.
pub struct Work(Sender<Order>);
impl Work {
    pub fn new(tell: impl Fn(Vec<Made>) + Send + 'static) -> Option<Work> {
        let (to, orders) = channel::<Order>();
        let work = move || {
            let _system = system::enter();
            let mut now = Now::None;
            while let Ok(order) = orders.recv() {
                let mut out = Vec::new();
                if !matches!(order, Order::Job(_) | Order::Flush(_)) {
                    tell(vec![Made::Taken]);
                }
                let good = now.follow(order, &mut out);
                let bad = good.is_err();
                if let Err(why) = good {
                    out.push(Made::Failed(why));
                }
                if !out.is_empty() {
                    tell(out);
                }
                if bad {
                    return;
                }
            }
        };
        std::thread::Builder::new().name("codec".into()).spawn(work).ok()?;
        Some(Work(to))
    }
    pub fn order(&self, o: Order) {
        let _ = self.0.send(o);
    }
}

enum Now {
    None,
    Decoding(Box<Decoding>),
    Pictures(Box<Pictures>),
    Sound(Box<Sound>),
}
type Good = Result<(), &'static str>;
const BAD: &str = "Decoding error.";
const LOST: &str = "Encoding error.";

impl Now {
    fn follow(&mut self, order: Order, out: &mut Vec<Made>) -> Good {
        match (order, &mut *self) {
            (Order::Job(j), _) => {
                self.finish(out)?;
                *self = match j {
                    Job::Decode { track, quick } => Now::Decoding(Box::new(Decoding::new(track, quick))),
                    Job::Pictures(plan) => Now::Pictures(Box::new(Pictures { plan, inner: Compressor::None, told: false, times: VecDeque::new(), codes: Codes::default(), count: 0 })),
                    Job::Sound(plan) => Now::Sound(Box::new(Sound::new(plan)?)),
                };
                Ok(())
            }
            (Order::Data { data, time, duration, key }, Now::Decoding(d)) => d.push(data, time, duration, key, out),
            (Order::Picture { planes, weights, time, duration, key }, Now::Pictures(p)) => p.push(&planes, weights, time, duration, key, out),
            (Order::Samples { samples, rate, channels, time }, Now::Sound(s)) => s.push(&samples, rate, channels, time, out),
            (Order::Flush(n), _) => {
                self.finish(out)?;
                out.push(Made::Flushed(n));
                Ok(())
            }
            _ => Err("The codec is not configured."),
        }
    }
    fn finish(&mut self, out: &mut Vec<Made>) -> Good {
        match self {
            Now::None => Ok(()),
            Now::Decoding(d) => d.finish(out),
            Now::Pictures(p) => p.finish(out),
            Now::Sound(s) => s.finish(out),
        }
    }
}

enum Reader {
    None,
    System(Decoder),
    Opus(Box<Unpacker>),
    Flac(Info),
}
struct Decoding {
    track: Track,
    quick: bool,
    inner: Reader,
    /// The times of what is inside, as it was put in.
    times: VecDeque<(i64, Option<i64>)>,
    /// How many bytes at the beginning of each packet are not for the decoder.
    prefix: usize,
    /// When the next samples are heard, for codecs that do not tell.
    next: Option<i64>,
    /// How many samples a packet of MP3 has.
    each: usize,
    shift: i64,
    /// How many pictures came out since the last time that all did.
    shown: usize,
    /// What H.264 says about colours.
    codes: Option<(Codes, bool)>,
}
impl Decoding {
    fn new(track: Track, quick: bool) -> Decoding {
        Decoding { track, quick, inner: Reader::None, times: VecDeque::new(), prefix: 0, next: None, each: 1152, shift: 0, shown: 0, codes: None }
    }
    fn push(&mut self, mut data: Vec<u8>, time: i64, duration: Option<i64>, key: bool, out: &mut Vec<Made>) -> Good {
        if !is_sane(self.track.codec, &self.track.config, &data) {
            return Err(BAD);
        }
        let codec = self.track.codec;
        if codec == Codec::H264 && key {
            self.codes = crate::sps::colours(&self.track.config, &data);
        }
        if let Some(size) = key.then(|| picture_size(codec, &data)).flatten() {
            // The system wants to know, and begins anew with another one.
            let now = Shape::Video { width: size.0, height: size.1 };
            if self.track.shape != now {
                self.finish(out)?;
                self.track.shape = now;
                self.inner = Reader::None;
            }
        }
        if matches!(self.inner, Reader::None) {
            if self.track.codec == Codec::Aac && self.track.config.is_empty() {
                // The frames have headers of their own.
                let (config, head) = crate::plain::adts_head(&data).ok_or(BAD)?;
                (self.track.config, self.prefix) = (config, head);
            }
            const NONE: &str = "The decoder could not be started.";
            self.inner = match (codec, self.track.shape) {
                (Codec::Opus, Shape::Audio { channels, .. }) => Reader::Opus(Box::new(Unpacker::new(&self.track.config, channels as usize).ok_or(NONE)?)),
                (Codec::Flac, _) => Reader::Flac(Info::read(&self.track.config).ok_or(NONE)?),
                _ => {
                    if let Shape::Video { width, height } = &mut self.track.shape {
                        if *width == 0 || *height == 0 {
                            (*width, *height) = (640, 480);
                        }
                    }
                    Reader::System(Decoder::raw(&self.track, self.quick || codec == Codec::H264).ok_or(NONE)?)
                }
            };
        }
        if self.prefix > 0 {
            let head = crate::plain::adts_head(&data).map_or(self.prefix, |h| h.1);
            data.drain(..head.min(data.len()));
        }
        let shift = self.shift(time);
        let d = match &mut self.inner {
            Reader::None => return Ok(()),
            Reader::System(d) => d,
            Reader::Opus(u) => {
                let channels = u.channels();
                let mut samples = u.unpack(&data).ok_or(BAD)?;
                let mut time = time;
                if time < 0 && u.skip > 0 {
                    // What only gets the decoder going is not heard. Pages
                    // that begin at zero have it nevertheless.
                    let n = u.skip.min(samples.len() / channels);
                    samples.drain(..n * channels);
                    u.skip -= n;
                    time += n as i64 * 1_000_000 / 48000;
                } else {
                    u.skip = 0;
                }
                if !samples.is_empty() {
                    out.push(Made::Sound { samples, rate: 48000, channels: channels as u16, time });
                }
                return Ok(());
            }
            Reader::Flac(info) => {
                let (samples, rate, channels) = flac_frame::frame(&data, info).ok_or(BAD)?;
                out.push(Made::Sound { samples, rate, channels, time });
                return Ok(());
            }
        };
        if let (Codec::Pcm(16, false), Some(&law)) = (codec, self.track.config.first()) {
            data = data.iter().flat_map(|&b| if law == 1 { from_mu_law(b) } else { from_a_law(b) }.to_le_bytes()).collect();
        }
        if codec == Codec::Mp3 {
            self.each = if data.get(1).is_some_and(|b| b & 8 != 0) { 1152 } else { 576 };
        }
        // Those that are not shown are not waited for.
        if codec != Codec::Vp8 || data[0] & 0x10 != 0 {
            self.times.push_back((time, duration));
        }
        // The system leaves out what is before zero.
        let time = time.saturating_add(shift);
        let (t, l) = (time as f64 / 1e6, duration.unwrap_or(0) as f64 / 1e6);
        let p = Packet { track: Arc::new(self.track.clone()), dts: t, pts: t, duration: l, key, lock: None, alpha: None, data: data.into() };
        let mut made = Vec::new();
        if !d.try_push(&p, &mut made) {
            return Err(BAD);
        }
        self.tell(made, out);
        Ok(())
    }
    fn finish(&mut self, out: &mut Vec<Made>) -> Good {
        if let Reader::System(d) = &mut self.inner {
            let made = d.drain();
            d.flush();
            self.tell(made, out);
        }
        self.next = None;
        self.shift = 0;
        let left = std::mem::take(&mut self.times);
        let shown = std::mem::take(&mut self.shown);
        match self.track.codec {
            // It has said nothing about one that it could not read.
            Codec::Vp8 if !left.is_empty() => return Err(BAD),
            // Two fields can make one picture.
            Codec::H264 if !left.is_empty() && left.len() != shown => return Err(BAD),
            Codec::Mp3 => {
                if let Shape::Audio { rate, channels } = self.track.shape {
                    out.extend(left.iter().map(|&(time, _)| Made::Sound { samples: vec![0.0; self.each * channels as usize], rate, channels, time }));
                }
            }
            _ => {}
        }
        Ok(())
    }
    /// How much later than told the system is given pieces.
    fn shift(&mut self, time: i64) -> i64 {
        if time.saturating_add(self.shift) < 0 {
            self.shift = 1_000_000 - time;
        }
        self.shift
    }
    fn tell(&mut self, made: Vec<Decoded>, out: &mut Vec<Made>) {
        for m in made {
            match m {
                Decoded::Raw { pts, mut raw } => {
                    if let Some((codes, full)) = self.codes {
                        raw = Raw { full, ..raw }.with_codes(codes);
                    }
                    self.shown += 1;
                    let time = (pts * 1e6).round() as i64 - self.shift;
                    // The first that has this time, or else the nearest.
                    let at = self.times.iter().position(|t| t.0 == time).or_else(|| (0..self.times.len()).min_by_key(|&i| self.times[i].0.abs_diff(time)));
                    let (time, duration) = at.and_then(|i| self.times.remove(i)).unwrap_or((time, None));
                    out.push(Made::Picture { raw, time, duration });
                }
                Decoded::Audio { pts, rate, channels, samples } => {
                    let mut time = (pts * 1e6).round() as i64 - self.shift;
                    let length = (samples.len() / channels.max(1) as usize) as i64 * 1_000_000 / rate.max(1) as i64;
                    match self.track.codec {
                        // The first one needs what was before it and is left
                        // out by the system; it is silent then.
                        Codec::Mp3 => {
                            while self.times.front().is_some_and(|t| t.0 + length / 2 < time) {
                                let Some((time, _)) = self.times.pop_front() else { break };
                                out.push(Made::Sound { samples: vec![0.0; samples.len()], rate, channels, time });
                            }
                            self.times.pop_front();
                        }
                        // The first packet gives nothing, but its time counts.
                        Codec::Vorbis => {
                            time = self.next.unwrap_or_else(|| self.times.front().map_or(time, |t| if t.0 < 0 { time } else { t.0 }));
                            self.next = Some(time + length);
                        }
                        _ => {}
                    }
                    out.push(Made::Sound { samples, rate, channels, time });
                }
                Decoded::Video { .. } => {}
            }
        }
    }
}

/// The size of the picture in a key frame, for codecs that tell it at the
/// beginning (RFC 6386 §9.1; VP9 specification §6.2).
fn picture_size(c: Codec, b: &[u8]) -> Option<(u32, u32)> {
    if c == Codec::Vp8 {
        let b = b.get(3..10).filter(|b| b[..3] == [0x9d, 1, 0x2a])?;
        let size = |i: usize| (u16::from_le_bytes([b[i], b[i + 1]]) & 0x3fff) as u32;
        return Some((size(3), size(5))).filter(|s| s.0 > 0 && s.1 > 0);
    }
    // Two bits that say it is one, a key frame of profile 0 that is shown or
    // not, then a mark, and the colours in 3 or 4 bits.
    if c != Codec::Vp9 || b.len() < 10 || b[0] & 0xfc != 0x80 || b[1..4] != [0x49, 0x83, 0x42] {
        return None;
    }
    let bits = b[4..10].iter().fold(0u64, |a, &v| a << 8 | v as u64) << 16;
    let rest = bits << 4;
    Some(((rest >> 48) as u32 + 1, (rest << 16 >> 48) as u32 + 1))
}

/// Samples as telephones have them (ITU-T G.711).
fn from_mu_law(b: u8) -> i16 {
    let b = !b;
    let v = (((b as i32 & 15) << 3) + 0x84 << (b >> 4 & 7)) - 0x84;
    if b & 0x80 != 0 { -v as i16 } else { v as i16 }
}
fn from_a_law(b: u8) -> i16 {
    let b = b ^ 0x55;
    let v = (b as i32 & 15) << 4;
    let v = match b >> 4 & 7 {
        0 => v + 8,
        n => v + 0x108 << (n - 1),
    };
    if b & 0x80 != 0 { v as i16 } else { -v as i16 }
}

/// Whether data can be what it is said to be. Decoders of the system may just
/// say nothing about what they cannot read.
fn is_sane(c: Codec, config: &[u8], b: &[u8]) -> bool {
    let units = |n: usize| {
        let mut rest = b;
        while !rest.is_empty() {
            let Some((len, r)) = rest.split_at_checked(n) else { return false };
            let len = len.iter().fold(0usize, |a, &v| a << 8 | v as usize);
            let Some(r) = r.get(len..) else { return false };
            rest = r;
        }
        true
    };
    // Nothing but zeros goes before the first unit.
    let codes = || b.iter().position(|v| *v != 0).is_some_and(|i| i > 1 && b[i] == 1);
    !b.is_empty()
        && match c {
            Codec::H264 => config.get(4).map_or_else(codes, |n| units((n & 3) as usize + 1)),
            Codec::H265 => config.get(21).map_or_else(codes, |n| units((n & 3) as usize + 1)),
            // The size of the first part of a frame.
            Codec::Vp8 => b.len() > 3 && (b[0] as usize | (b[1] as usize) << 8 | (b[2] as usize) << 16) >> 5 <= b.len(),
            Codec::Vp9 => b[0] >> 6 == 2,
            Codec::Av1 => b[0] & 0x81 == 0,
            Codec::Mp3 => b[0] == 0xff && b.get(1).is_some_and(|b| b & 0xe0 == 0xe0 && b & 0x18 != 8),
            Codec::Flac => b[0] == 0xff && b.get(1).is_some_and(|b| b & 0xfe == 0xf8),
            Codec::Vorbis => b[0] & 1 == 0,
            _ => true,
        }
}

enum Compressor {
    None,
    Vp8(Box<vp8_encoder::Encoder>),
    Av1(Box<av1::Encoder>),
    System(system::Encoder),
}
struct Pictures {
    plan: PicturePlan,
    inner: Compressor,
    /// Whether it was said what decoders have to know.
    told: bool,
    times: VecDeque<(i64, Option<i64>, Weights)>,
    /// The colours of the last picture.
    codes: Codes,
    /// How many came since the last key frame.
    count: usize,
}
/// The encoder of the system wants pictures to be at least that large. What
/// is too much is cut off by those who show it.
fn least((w, h): (u32, u32)) -> (u32, u32) {
    if w < 64 || h < 64 { (w.max(64), h.max(64)) } else { (w, h) }
}
impl Pictures {
    fn push(&mut self, planes: &Planes, weights: Weights, time: i64, duration: Option<i64>, key: bool, out: &mut Vec<Made>) -> Good {
        let p = &self.plan;
        let fps = (p.rate.round() as u32).clamp(1, 240);
        if matches!(self.inner, Compressor::None) {
            self.inner = if p.codec == Codec::Vp8 {
                let mut c = vp8_encoder::EncoderConfig::new(p.size.0, p.size.1, fps, p.bits.max(1000));
                if !p.realtime {
                    c.max_bitrate_bps = u32::MAX;
                }
                let layers = match p.layers {
                    2 => vp8_encoder::TemporalLayers::L1T2,
                    3 => vp8_encoder::TemporalLayers::L1T3,
                    _ => vp8_encoder::TemporalLayers::L1T1,
                };
                Compressor::Vp8(Box::new(vp8_encoder::Encoder::new(c.with_temporal_layers(layers)).map_err(|_| LOST)?))
            } else if p.codec == Codec::Av1 {
                let e = av1::Encoder::new(p.size, p.bits.max(10_000), fps, p.constant, p.profile & 3 == 1, weights, planes.srgb);
                Compressor::Av1(Box::new(e.ok_or("The encoder could not be started.")?))
            } else {
                const NONE: &str = "The encoder could not be started.";
                let mut e = system::Encoder::pictures(least(p.size), p.bits, fps, p.profile, p.constant, (weights, planes.srgb)).ok_or(NONE)?;
                if p.layers > 1 && !e.layers(p.layers) {
                    return Err(NONE);
                }
                Compressor::System(e)
            };
        }
        match &mut self.inner {
            Compressor::Vp8(e) => {
                let f = e.encode(&planes.picture(), key).map_err(|_| LOST)?;
                if let Some(f) = f {
                    let config = (!self.told).then(Vec::new);
                    self.told = true;
                    out.push(Made::Piece { data: f.data, time, duration, key: f.keyframe, layer: f.temporal_id, config, weights });
                }
                Ok(())
            }
            Compressor::Av1(e) => {
                self.times.push_back((time, duration, weights));
                let made = e.push(planes, key).ok_or(LOST)?;
                self.pieces(made, out);
                Ok(())
            }
            Compressor::System(e) => {
                self.codes = Codes {
                    primaries: if weights == Weights::Bt601 { 6 } else { 1 },
                    transfer: if planes.srgb { 13 } else if weights == Weights::Bt601 { 6 } else { 1 },
                    matrix: if weights == Weights::Bt601 { 6 } else { 1 },
                };
                self.times.push_back((time, duration, weights));
                let l = duration.map_or(1.0 / fps as f64, |d| d as f64 / 1e6);
                let whole = least(p.size);
                let made = if whole == p.size { planes.interleaved() } else { planes.widened(whole).interleaved() };
                let made = e.push(&made, time as f64 / 1e6, l, key).ok_or(LOST)?;
                self.tell(made, out);
                Ok(())
            }
            Compressor::None => Err(LOST),
        }
    }
    fn pieces(&mut self, made: Vec<av1::Piece>, out: &mut Vec<Made>) {
        for m in made {
            let Some((time, duration, weights)) = self.times.pop_front() else { continue };
            let config = (!self.told).then(Vec::new);
            self.told = true;
            out.push(Made::Piece { data: m.data, time, duration, key: m.key, layer: 0, config, weights });
        }
    }
    fn tell(&mut self, made: Vec<system::Encoded>, out: &mut Vec<Made>) {
        for m in made {
            let (whole, own) = (least(self.plan.size), self.plan.size);
            let m = system::Encoded { data: crate::sps::change(m.data, self.codes, (whole.0 - own.0, whole.1 - own.1), self.plan.layers > 1), ..m };
            let (config, data, key) = crate::record::units(&m.data);
            let Some((time, duration, weights)) = self.times.pop_front() else { continue };
            let data = if self.plan.start_codes { m.data } else { data };
            let config = config.filter(|_| !self.told).map(|c| if self.plan.start_codes { Vec::new() } else { c });
            self.told |= config.is_some();
            self.count = if key { 0 } else { self.count + 1 };
            let layer = match self.plan.layers {
                2 => self.count % 2,
                3 => [0, 2, 1, 2][self.count % 4],
                _ => 0,
            };
            out.push(Made::Piece { data, time, duration, key, layer: layer as u8, config, weights });
        }
    }
    fn finish(&mut self, out: &mut Vec<Made>) -> Good {
        if let Compressor::System(e) = &mut self.inner {
            let made = e.drain();
            self.tell(made, out);
            // It wants to begin anew after that.
            self.inner = Compressor::None;
        }
        if let Compressor::Av1(e) = &mut self.inner {
            let made = e.drain();
            self.pieces(made, out);
            self.inner = Compressor::None;
        }
        self.times.clear();
        Ok(())
    }
}

enum Squeezer {
    Opus(Box<Packer>),
    System(system::Encoder),
    Plain,
}
struct Sound {
    plan: SoundPlan,
    inner: Squeezer,
    /// What it works with, which may differ from what comes and is told.
    rate: u32,
    samples: Vec<f32>,
    /// When the first of `samples` is heard, and how many packets were made
    /// since that was told.
    start: Option<i64>,
    packets: u64,
    told: bool,
    turner: Turner,
}
impl Sound {
    fn new(plan: SoundPlan) -> Result<Sound, &'static str> {
        const NONE: &str = "The encoder could not be started.";
        let per = plan.channels as usize;
        let mut rate = plan.rate;
        let inner = match plan.codec {
            Codec::Opus => {
                if !matches!(rate, 8000 | 12000 | 16000 | 24000 | 48000) {
                    rate = 48000;
                }
                let way = Way {
                    rate,
                    channels: per,
                    bits: plan.bits,
                    constant: plan.constant,
                    frame: plan.frame,
                    complexity: plan.complexity,
                    purpose: plan.purpose,
                    signal: plan.signal,
                    quiet: plan.quiet,
                    repeats: plan.repeats,
                    loss: plan.loss as i32,
                };
                Squeezer::Opus(Box::new(Packer::new(way).ok_or(NONE)?))
            }
            Codec::Aac => {
                if rate != 44100 {
                    rate = 48000;
                }
                Squeezer::System(system::Encoder::audio(rate, plan.channels, if plan.bits > 0 { plan.bits } else { 128_000 }).ok_or(NONE)?)
            }
            _ => Squeezer::Plain,
        };
        Ok(Sound { plan, inner, rate, samples: Vec::new(), start: None, packets: 0, told: false, turner: Turner::default() })
    }
    /// How many samples of one channel are in a packet.
    fn frame(&self) -> usize {
        if let Squeezer::Opus(e) = &self.inner {
            return e.size();
        }
        match self.plan.codec {
            Codec::Aac => 1024,
            _ => self.rate as usize / 100,
        }
    }
    fn push(&mut self, samples: &[f32], rate: u32, channels: u16, time: i64, out: &mut Vec<Made>) -> Good {
        if self.start.is_none() {
            (self.start, self.packets) = (Some(time), 0);
        }
        let samples = remixed(samples, channels as usize, self.plan.channels as usize);
        self.turner.turn(&samples, self.plan.channels as usize, rate, self.rate, &mut self.samples);
        let n = self.frame() * self.plan.channels as usize;
        while self.samples.len() >= n {
            let part: Vec<f32> = self.samples.drain(..n).collect();
            self.squeeze(&part, out)?;
        }
        Ok(())
    }
    fn squeeze(&mut self, part: &[f32], out: &mut Vec<Made>) -> Good {
        let frame = self.frame();
        let length = frame as f64 * 1e6 / self.rate as f64;
        let mut ready = Vec::new();
        match &mut self.inner {
            Squeezer::Opus(e) => {
                match e.pack(part).ok_or(LOST)? {
                    Some(p) => ready.push(p),
                    None => self.packets += 1,
                }
            }
            Squeezer::System(e) => {
                let bytes: Vec<u8> = part.iter().flat_map(|x| ((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
                let l = e.push(&bytes, 0.0, length / 1e6, false).ok_or(LOST)?;
                ready.extend(l.into_iter().map(|p| p.data));
            }
            Squeezer::Plain => ready.push(part.iter().flat_map(|x| x.to_le_bytes()).collect()),
        }
        self.tell(ready, out);
        Ok(())
    }
    fn tell(&mut self, ready: Vec<Vec<u8>>, out: &mut Vec<Made>) {
        let length = self.frame() as f64 * 1e6 / self.rate as f64;
        for data in ready {
            let time = self.start.unwrap_or(0) + (self.packets as f64 * length).round() as i64;
            self.packets += 1;
            let config = if self.told { None } else { Some(self.config()) };
            self.told = true;
            out.push(Made::Piece { data, time, duration: Some(length.round() as i64), key: true, layer: 0, config, weights: Weights::Bt709 });
        }
    }
    fn config(&self) -> Vec<u8> {
        match &self.inner {
            Squeezer::Opus(e) => e.head(self.plan.rate),
            Squeezer::System(e) => e.config(),
            Squeezer::Plain => Vec::new(),
        }
    }
    fn finish(&mut self, out: &mut Vec<Made>) -> Good {
        if !self.samples.is_empty() {
            let mut part = std::mem::take(&mut self.samples);
            part.resize(self.frame() * self.plan.channels as usize, 0.0);
            self.squeeze(&part, out)?;
        }
        if let Squeezer::System(e) = &mut self.inner {
            let l = e.drain().into_iter().map(|p| p.data).collect();
            self.tell(l, out);
            *self = Sound { told: true, ..Sound::new(self.plan.clone())? };
        }
        (self.start, self.packets, self.turner) = (None, 0, Turner::default());
        Ok(())
    }
}

/// Gives samples another number of channels.
fn remixed(samples: &[f32], from: usize, to: usize) -> Vec<f32> {
    if from == to || from == 0 {
        return samples.to_vec();
    }
    let mut out = Vec::with_capacity(samples.len() / from * to);
    for f in samples.chunks_exact(from) {
        match (from, to) {
            (_, 1) => out.push(f.iter().sum::<f32>() / from as f32),
            (1, _) => out.extend((0..to).map(|c| if c < 2 { f[0] } else { 0.0 })),
            _ => out.extend((0..to).map(|c| f.get(c).copied().unwrap_or(0.0))),
        }
    }
    out
}

/// Gives samples another rate, with straight lines from one to the next.
#[derive(Default)]
struct Turner {
    last: Vec<f32>,
    /// Where between the last sample and the next one the next result is.
    at: f64,
}
impl Turner {
    fn turn(&mut self, samples: &[f32], per: usize, from: u32, to: u32, out: &mut Vec<f32>) {
        if from == to || per == 0 {
            out.extend_from_slice(samples);
            return;
        }
        let step = from as f64 / to as f64;
        if self.last.is_empty() {
            self.last = samples.get(..per).unwrap_or_default().to_vec();
            self.at = 1.0;
        }
        for f in samples.chunks_exact(per) {
            while self.at <= 1.0 {
                let t = self.at as f32;
                out.extend(self.last.iter().zip(f).map(|(a, b)| a + (b - a) * t));
                self.at += step;
            }
            self.at -= 1.0;
            self.last.copy_from_slice(f);
        }
    }
}

/// The codec that a name in the form of WebCodecs means, and for H.264 which
/// profile, or how samples were made smaller. Unlike in the types of files, all parts have to be right.
pub fn named(name: &str) -> Option<(Codec, u32)> {
    let hex = |s: &str| (s.len() == 2 && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| u32::from_str_radix(s, 16).ok()).flatten();
    let two = |s: &str| (s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<u32>().ok()).flatten();
    let parts: Vec<&str> = name.split('.').collect();
    let c = match parts[..] {
        ["vp8"] => Codec::Vp8,
        ["vp09", profile, level, bits, ref rest @ ..] => {
            let good = matches!(two(level)?, 10 | 11 | 20 | 21 | 30 | 31 | 40 | 41 | 50 | 51 | 52 | 60 | 61 | 62);
            let known = rest.is_empty() || rest.len() <= 5 && rest.iter().all(|p| two(p).is_some());
            // Only 8 bits and a quarter of the colours.
            let plain = two(profile)? == 0 && two(bits)? == 8 && rest.first().is_none_or(|c| *c == "00" || *c == "01");
            (good && known && plain && rest.get(3) != Some(&"00")).then_some(Codec::Vp9)?
        }
        ["av01", profile, level, bits, ..] => {
            let (n, tier) = level.split_at_checked(2)?;
            let good = two(n)? <= 23 && matches!(tier, "M" | "H") && (tier == "M" || two(n)? >= 8);
            let good = good && matches!(bits, "08" | "10" | "12") && (bits != "12" || profile == "2");
            return (good && matches!(profile, "0" | "1" | "2")).then(|| (Codec::Av1, profile.parse().unwrap_or(0) | if bits == "08" { 0 } else { 8 }));
        }
        ["avc1" | "avc3", p] if p.len() == 6 && p.is_ascii() => {
            let (profile, level) = (hex(&p[..2])?, hex(&p[4..])?);
            hex(&p[2..4])?;
            let good = matches!(level, 9..=13 | 20..=22 | 30..=32 | 40..=42 | 50..=52 | 60..=62);
            return (good && matches!(profile, 0x42 | 0x4d | 0x58 | 0x64)).then_some((Codec::H264, profile));
        }
        ["hvc1" | "hev1", profile, compat, level, ..] => {
            let good = matches!(profile, "1" | "2" | "3") && u32::from_str_radix(compat, 16).is_ok();
            let n = level.strip_prefix(['L', 'H'])?.parse::<u32>().ok()?;
            (good && n % 3 == 0 && (30..=186).contains(&n)).then_some(Codec::H265)?
        }
        ["pcm-u8"] => Codec::Pcm(8, false),
        ["pcm-s16"] => Codec::Pcm(16, false),
        ["pcm-s24"] => Codec::Pcm(24, false),
        ["pcm-s32"] => Codec::Pcm(32, false),
        ["pcm-f32"] => Codec::Pcm(32, true),
        // The number tells which of them it is.
        ["ulaw"] => return Some((Codec::Pcm(16, false), 1)),
        ["alaw"] => return Some((Codec::Pcm(16, false), 2)),
        ["opus"] => Codec::Opus,
        ["flac"] => Codec::Flac,
        ["vorbis"] => Codec::Vorbis,
        ["mp3"] | ["mp4a", "69" | "6B" | "6b"] => Codec::Mp3,
        ["mp4a", "40", "2" | "02" | "5" | "05" | "29"] | ["mp4a", "67"] => Codec::Aac,
        _ => return None,
    };
    Some((c, 0))
}

/// Whether pictures of a size can be encoded.
pub fn encodes_pictures(p: &PicturePlan) -> bool {
    let (w, h) = p.size;
    match p.codec {
        Codec::Vp8 => w <= 16383 && h <= 16383 && w as u64 * h as u64 <= 1 << 26,
        Codec::Av1 => matches!(p.profile, 0 | 1) && p.layers < 2 && (16..=8192).contains(&w) && (16..=8192).contains(&h),
        Codec::H264 => w % 2 == 0 && h % 2 == 0 && w <= 4096 && h <= 4096 && w * h <= 4096 * 2304 && p.profile != 0x58 && system::encodes(Codec::H264),
        _ => false,
    }
}
pub fn encodes_sound(p: &SoundPlan) -> bool {
    let named = (3000..=384_000).contains(&p.rate);
    match p.codec {
        Codec::Opus => named && (1..=32).contains(&p.channels) && (p.bits == 0 || (6000..=510_000 * p.channels as u32).contains(&p.bits)),
        Codec::Aac => matches!(p.rate, 44100 | 48000) && matches!(p.channels, 1 | 2) && (p.bits == 0 || matches!(p.bits, 96_000 | 128_000 | 160_000 | 192_000)) && system::encodes(Codec::Aac),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn pictures_come_out_at_once() {
        let _system = system::enter();
        for (w, h) in [(320, 240), (32, 48)] {
        let n = (w * h) as usize;
        let p = Planes { size: (w, h), y: vec![100; n], u: vec![90; n / 4], v: vec![200; n / 4], srgb: true };
        let plan = PicturePlan { codec: Codec::H264, size: (w, h), bits: 500_000, rate: 30.0, constant: false, realtime: false, layers: if w == 32 { 1 } else { 3 }, start_codes: true, profile: 66 };
        let mut e = Pictures { plan, inner: Compressor::None, told: false, times: VecDeque::new(), codes: Codes::default(), count: 0 };
        let mut pieces = Vec::new();
        for i in 0..8 {
            if e.push(&p, Weights::Bt709, i * 33333, None, i == 0, &mut pieces).is_err() {
                return;
            }
        }
        e.finish(&mut pieces).unwrap();
        let track = Track { id: 1, codec: Codec::H264, shape: Shape::Video { width: w, height: h }, config: Vec::new(), turn: 0, aspect: 1.0 };
        let mut d = Decoding::new(track, true);
        let mut counts = Vec::new();
        for (i, p) in pieces.iter().enumerate() {
            let Made::Piece { data, .. } = p else { continue };
            let mut out = Vec::new();
            d.push(data.clone(), i as i64 * 33333, None, i == 0, &mut out).unwrap();
            counts.push(out.len());
            if let Some(Made::Picture { raw, .. }) = out.first() {
                assert_eq!((raw.codes.transfer, raw.size), (13, (w as usize, h as usize)));
            }
        }
        let mut out = Vec::new();
        assert_eq!((d.finish(&mut out), counts, out.len()), (Ok(()), vec![1; 8], 0));
        }
    }
}
