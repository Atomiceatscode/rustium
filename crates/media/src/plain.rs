//! Files that are little more than one stream of sound: WAV, MP3 and ADTS.

use crate::bits::{Bits, Tail, AAC_RATES};
use crate::player::Decoded;
use crate::{Broken, Codec, Item, Packet, Read, Shape, Track};
use std::sync::Arc;

pub struct Plain {
    file: Tail,
    at: u64,
    what: What,
    track: Option<Arc<Track>>,
    /// Samples handed out so far.
    done: u64,
}
#[derive(Clone, Copy, PartialEq)]
enum What {
    /// The header of a WAV file.
    Wav,
    /// Its samples, which end somewhere.
    Samples { end: u64 },
    /// Frames that each begin with a header: MP3 if so, ADTS if not. The
    /// first of them tells which.
    Frames(Option<bool>),
}

/// One frame of MP3 or ADTS.
struct Frame {
    len: usize,
    /// How much of it is header, which the decoder does not want.
    head: usize,
    samples: u64,
    rate: u32,
    channels: u16,
    config: Vec<u8>,
}

impl Plain {
    pub fn sniff(b: &[u8]) -> Option<Plain> {
        let what = if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WAVE") {
            What::Wav
        } else if b.starts_with(b"ID3") || b.starts_with(b"ICY ") || mp3(b).is_some() || adts(b).is_some() {
            What::Frames(None)
        } else {
            return None;
        };
        Some(Plain { file: Tail::default(), at: 0, what, track: None, done: 0 })
    }

    pub fn reset(&mut self) {
        self.file.clear();
        self.at = 0;
    }

    /// Whether a frame has begun that is not complete.
    pub fn is_within(&self) -> bool {
        matches!(self.what, What::Frames(_)) && self.file.from(self.at).first() == Some(&0xff)
    }

    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Item>) -> Read<()> {
        self.file.push(bytes);
        if self.what == What::Wav && !self.header(out)? {
            return Ok(());
        }
        match self.what {
            What::Wav => {}
            What::Samples { end } => self.samples(end, out),
            What::Frames(_) => self.frames(out)?,
        }
        self.file.drop_before(self.at);
        Ok(())
    }

    /// Reads the chunks before the samples. Whether they are all there.
    fn header(&mut self, out: &mut Vec<Item>) -> Read<bool> {
        let all = self.file.from(0);
        let four = |at: usize| all.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let two = |at: usize| all.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        let mut at = 12;
        let mut format = None;
        loop {
            let (Some(kind), Some(size)) = (all.get(at..at + 4), four(at + 4)) else { return Ok(false) };
            let body = at + 8;
            if kind == b"data" {
                let (tag, channels, rate, bits) = format.ok_or(Broken("samples without a format"))?;
                let float = match tag {
                    1 => false,
                    3 => true,
                    _ => return Err(Broken("unknown kind of samples")),
                };
                if channels == 0 || rate == 0 || !matches!((bits, float), (8 | 16 | 24 | 32, false) | (32 | 64, true)) {
                    return Err(Broken("bad format of samples"));
                }
                let shape = Shape::Audio { rate, channels };
                let track = Arc::new(Track { id: 1, codec: Codec::Pcm(bits as u8, float), shape, config: Vec::new(), turn: 0, aspect: 1.0 });
                let step = channels as u32 * bits as u32 / 8;
                // Files that were recorded live do not know their size.
                let open = size == 0 || size >= u32::MAX - 64;
                let duration = (!open).then_some((size / step) as f64 / rate as f64);
                out.push(Item::Start { tracks: vec![track.clone()], duration });
                self.track = Some(track);
                self.at = body as u64;
                self.what = What::Samples { end: if open { u64::MAX } else { body as u64 + size as u64 } };
                return Ok(true);
            }
            if kind == b"fmt " {
                let (Some(tag), Some(channels), Some(rate), Some(bits)) = (two(body), two(body + 2), four(body + 4), two(body + 14)) else {
                    return Ok(false);
                };
                // The extended form has the real kind further on.
                let tag = if tag == 0xfffe { two(body + 24).unwrap_or(0) } else { tag };
                format = Some((tag, channels, rate, bits));
            }
            at = body + size as usize + (size & 1) as usize;
        }
    }

    fn samples(&mut self, end: u64, out: &mut Vec<Item>) {
        let Some(track) = &self.track else { return };
        let (Shape::Audio { rate, channels }, Codec::Pcm(bits, _)) = (track.shape, track.codec) else { return };
        let step = channels as usize * bits as usize / 8;
        loop {
            let left = end.saturating_sub(self.at).min(self.file.end().saturating_sub(self.at)) as usize;
            // A tenth of a second at a time, and at the end what there is.
            let most = rate as usize / 10 * step;
            let n = if left >= most { most } else if self.at + left as u64 == end { left / step * step } else { 0 };
            let Some(b) = self.file.get(self.at, n).filter(|b| !b.is_empty()) else { return };
            let count = (n / step) as u64;
            let (pts, duration) = (self.done as f64 / rate as f64, count as f64 / rate as f64);
            out.push(Item::Packet(Packet { track: track.clone(), dts: pts, pts, duration, key: true, lock: None, alpha: None, data: b.into() }));
            self.done += count;
            self.at += n as u64;
        }
    }

    fn frames(&mut self, out: &mut Vec<Item>) -> Read<()> {
        let mut lost = 0;
        loop {
            let b = self.file.from(self.at);
            if self.at > self.file.end() || b.len() < 10 {
                return Ok(());
            }
            if b.starts_with(b"ID3") {
                let size = b[6..10].iter().fold(0u64, |a, &v| a << 7 | (v & 0x7f) as u64);
                self.at += 10 + size + if b[5] & 0x10 != 0 { 10 } else { 0 };
                continue;
            }
            if b.starts_with(b"TAG") {
                self.at += 128;
                continue;
            }
            if b.starts_with(b"ICY ") {
                let Some(end) = b.windows(4).position(|w| w == b"\r\n\r\n") else { return Ok(()) };
                self.at += end as u64 + 4;
                continue;
            }
            let known = if let What::Frames(k) = self.what { k } else { None };
            let found = mp3(b).filter(|_| known != Some(false)).map(|f| (f, true));
            let found = found.or_else(|| adts(b).filter(|_| known != Some(true)).map(|f| (f, false)));
            let Some((f, is_mp3)) = found else {
                self.at += 1;
                lost += 1;
                if lost > 1 << 16 {
                    return Err(Broken("no sound in the file"));
                }
                continue;
            };
            let Some(data) = b.get(f.head..f.len) else { return Ok(()) };
            if self.track.is_none() {
                self.what = What::Frames(Some(is_mp3));
                let (codec, config) = if is_mp3 { (Codec::Mp3, Vec::new()) } else { (Codec::Aac, f.config) };
                let track = Track { id: 1, codec, shape: Shape::Audio { rate: f.rate, channels: f.channels }, config, turn: 0, aspect: 1.0 };
                let track = Arc::new(track);
                out.push(Item::Start { tracks: vec![track.clone()], duration: None });
                self.track = Some(track);
                // The first frame may only tell about the others.
                if is_mp3 && data.windows(4).take(48).any(|w| w == b"Xing" || w == b"Info") {
                    if let Some(count) = frame_count(data) {
                        let duration = Some((count as u64 * f.samples) as f64 / f.rate as f64);
                        let tracks = self.track.iter().cloned().collect();
                        out.pop();
                        out.push(Item::Start { tracks, duration });
                    }
                    self.at += f.len as u64;
                    continue;
                }
            }
            if let Some(track) = &self.track {
                let (pts, duration) = (self.done as f64 / f.rate as f64, f.samples as f64 / f.rate as f64);
                out.push(Item::Packet(Packet { track: track.clone(), dts: pts, pts, duration, key: true, lock: None, alpha: None, data: data.into() }));
            }
            self.done += f.samples;
            self.at += f.len as u64;
        }
    }
}

fn frame_count(b: &[u8]) -> Option<u32> {
    let at = b.windows(4).position(|w| w == b"Xing" || w == b"Info")?;
    let b = b.get(at + 4..at + 12)?;
    (b[3] & 1 != 0).then(|| u32::from_be_bytes([b[4], b[5], b[6], b[7]]))
}

/// The header of an MPEG audio frame of layer III.
fn mp3(b: &[u8]) -> Option<Frame> {
    const RATES: [[u32; 15]; 2] = [
        [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
        [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
    ];
    let &[0xff, h1, h2, h3, ..] = b else { return None };
    if h1 & 0xe6 != 0xe2 {
        return None;
    }
    let version = h1 >> 3 & 3;
    let shift = match version {
        3 => 0,
        2 => 1,
        0 => 2,
        _ => return None,
    };
    let kbit = *RATES[(version != 3) as usize].get(h2 as usize >> 4)?;
    let rate = *[44100, 48000, 32000].get(h2 as usize >> 2 & 3)? >> shift;
    if kbit == 0 {
        return None;
    }
    let samples = if version == 3 { 1152 } else { 576 };
    let len = (samples / 8 * kbit * 1000 / rate + (h2 >> 1 & 1) as u32) as usize;
    let channels = if h3 >> 6 == 3 { 1 } else { 2 };
    Some(Frame { len, head: 0, samples: samples as u64, rate, channels, config: Vec::new() })
}

/// The header of an ADTS frame (ISO/IEC 14496-3 §1.A.3.2).
fn adts(b: &[u8]) -> Option<Frame> {
    if b.len() < 7 || b[0] != 0xff || b[1] & 0xf6 != 0xf0 {
        return None;
    }
    let mut r = Bits::new(&b[2..]);
    let (profile, i) = (r.get(2).ok()?, r.get(4).ok()?);
    let rate = *AAC_RATES.get(i as usize)?;
    r.get(1).ok()?;
    let channels = r.get(3).ok()?;
    r.get(4).ok()?;
    let len = r.get(13).ok()? as usize;
    let head = if b[1] & 1 == 0 { 9 } else { 7 };
    let config = (profile + 1) << 11 | i << 7 | channels << 3;
    (len > head).then(|| Frame {
        len,
        head,
        samples: 1024,
        rate,
        channels: [2, 1, 2, 3, 4, 5, 6, 8][channels as usize],
        config: vec![(config >> 8) as u8, config as u8],
    })
}

/// What a decoder has to know about a frame with an ADTS header, and how long
/// that is.
pub(crate) fn adts_head(b: &[u8]) -> Option<(Vec<u8>, usize)> {
    adts(b).map(|f| (f.config, f.head))
}

/// Plain samples as floating point.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn decode(t: &Track, p: &Packet) -> Option<Decoded> {
    let (Shape::Audio { rate, channels }, Codec::Pcm(bits, float)) = (t.shape, t.codec) else { return None };
    let int = |b: &[u8]| b.iter().rev().fold(0i32, |a, &v| a << 8 | v as i32) << (32 - 8 * b.len());
    let one = |b: &[u8]| match (bits, float) {
        (8, _) => (b[0] as f32 - 128.0) / 128.0,
        (32, true) => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        (64, true) => b.try_into().map_or(0.0, |b| f64::from_le_bytes(b) as f32),
        _ => int(b) as f32 / 2147483648.0,
    };
    let samples = p.data.chunks_exact((bits as usize / 8).max(1)).map(one).collect();
    Some(Decoded::Audio { pts: p.pts, rate, channels, samples })
}
