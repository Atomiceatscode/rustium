//! WebM and Matroska files (RFC 8794 and RFC 9559).

use crate::bits::{Bytes, Tail};
use crate::lock::{self, Guard};
use crate::{Broken, Codec, Item, Packet, Read, Shape, Track};
use std::sync::Arc;

pub struct Webm {
    file: Tail,
    at: u64,
    streams: Vec<Stream>,
    /// Seconds in one unit of time.
    unit: f64,
    duration: Option<f64>,
    /// The time of the current cluster.
    cluster: i64,
    /// Where it ends.
    cluster_end: u64,
    started: bool,
    /// Whether blocks of unknown streams are an error.
    pub strict: bool,
    /// Streams that cannot be played.
    others: Vec<u32>,
}

struct Stream {
    track: Arc<Track>,
    /// The length of a frame, if the file says so.
    every: Option<f64>,
    /// The time of the last block and the shortest step so far.
    last: Option<f64>,
    step: f64,
    /// Vorbis packets tell how long they are along with the one before.
    vorbis: Option<(Box<crate::vorbis::Setup>, usize)>,
    guard: Option<Arc<Guard>>,
}

const EBML: u32 = 0x1a45_dfa3;
const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_a966;
const TRACKS: u32 = 0x1654_ae6b;
const CLUSTER: u32 = 0x1f43_b675;
const MAX_ELEMENT: u64 = 64 << 20;

/// A number whose length is told by its first byte; with the mark or without.
fn vint(b: &mut Bytes, marked: bool) -> Read<u64> {
    let first = b.u8()?;
    let n = first.leading_zeros() as usize;
    if n > 7 {
        return Err(Broken("bad number"));
    }
    let top = if marked { first as u64 } else { first as u64 & (0x7f >> n) };
    Ok(top << (8 * n) | b.uint(n)?)
}
/// The size of an element. Nothing if it is unknown.
fn size(b: &mut Bytes) -> Read<Option<u64>> {
    let n = b.len();
    let v = vint(b, false)?;
    let bits = 7 * (n - b.len()) as u32;
    Ok((v != (1 << bits) - 1).then_some(v))
}
fn elements(b: Bytes, mut f: impl FnMut(u32, Bytes) -> Read<()>) -> Read<()> {
    let mut b = b;
    while b.len() > 0 {
        let id = vint(&mut b, true)? as u32;
        let n = size(&mut b)?.map_or(b.len(), |n| n as usize);
        f(id, Bytes(b.take(n)?))?;
    }
    Ok(())
}
fn uint(b: Bytes) -> u64 {
    b.0.iter().take(8).fold(0, |a, &v| a << 8 | v as u64)
}
fn float(b: Bytes) -> f64 {
    match b.0 {
        &[a, b, c, d] => f32::from_be_bytes([a, b, c, d]) as f64,
        b => b.try_into().map_or(0.0, f64::from_be_bytes),
    }
}

impl Webm {
    pub fn new() -> Webm {
        Webm {
            file: Tail::default(),
            at: 0,
            streams: Vec::new(),
            unit: 1e-3,
            duration: None,
            cluster: 0,
            cluster_end: 0,
            started: false,
            strict: false,
            others: Vec::new(),
        }
    }
    pub fn reset(&mut self) {
        self.file.clear();
        (self.at, self.cluster_end) = (0, 0);
    }
    pub fn is_within(&self) -> bool {
        self.at < self.cluster_end
    }

    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Item>) -> Read<()> {
        self.file.push(bytes);
        loop {
            self.file.drop_before(self.at);
            if self.at > self.file.end() {
                return Ok(());
            }
            let mut b = Bytes(self.file.from(self.at));
            let have = b.len();
            // An identifier has up to four bytes and a size up to eight.
            let head = vint(&mut b, true).and_then(|id| Ok((id as u32, size(&mut b)?)));
            let (id, len) = match head {
                Ok(h) => h,
                Err(_) if have < 12 => return Ok(()),
                Err(e) => return Err(e),
            };
            let begin = self.at + (have - b.len()) as u64;
            match (id, len) {
                // What is in these is read like what is beside them.
                (SEGMENT | CLUSTER, _) => {
                    self.at = begin;
                    self.cluster_end = if id == CLUSTER { len.map_or(u64::MAX, |n| begin.saturating_add(n)) } else { 0 };
                }
                // The time of a cluster, blocks, and what is always short.
                (EBML | INFO | TRACKS | 0xe7 | 0xa3 | 0xa0, Some(n)) => {
                    if n > MAX_ELEMENT {
                        return Err(Broken("an element is too large"));
                    }
                    let Some(body) = self.file.get(begin, n as usize) else { return Ok(()) };
                    let body = body.to_vec();
                    self.at = begin + n;
                    self.element(id, Bytes(&body), out)?;
                }
                (_, Some(n)) => self.at = begin.saturating_add(n),
                _ => return Err(Broken("an element without a size")),
            }
        }
    }

    fn element(&mut self, id: u32, b: Bytes, out: &mut Vec<Item>) -> Read<()> {
        match id {
            EBML => (self.unit, self.duration) = (1e-3, None),
            INFO => {
                let mut length = None;
                elements(b, |id, b| {
                    match id {
                        0x2a_d7b1 => self.unit = uint(b) as f64 / 1e9,
                        0x4489 => length = Some(float(b)),
                        _ => {}
                    }
                    Ok(())
                })?;
                self.duration = length.map(|l| l * self.unit).filter(|d| *d > 0.0);
            }
            TRACKS => {
                let old = std::mem::take(&mut self.streams);
                elements(b, |id, b| {
                    if id == 0xae {
                        match stream(b)? {
                            Ok(s) => self.streams.push(s),
                            Err(id) => self.others.push(id),
                        }
                    }
                    Ok(())
                })?;
                for s in &mut self.streams {
                    if let Some(o) = old.iter().find(|o| o.track == s.track) {
                        s.track = o.track.clone();
                    }
                }
                if self.streams.is_empty() {
                    return Err(Broken("no stream that can be played"));
                }
                self.started = true;
                out.push(Item::Start { tracks: self.streams.iter().map(|s| s.track.clone()).collect(), duration: self.duration });
                for g in self.streams.iter().filter_map(|s| s.guard.as_ref()) {
                    out.push(Item::Secret("webm", g.key.clone()));
                }
            }
            0xe7 => self.cluster = uint(b) as i64,
            0xa3 => self.block(b, None, None, None, out)?,
            // A group: the block, its length and what it refers to.
            0xa0 => {
                let (mut block, mut length, mut key, mut alpha) = (None, None, true, None);
                elements(b, |id, b| {
                    match id {
                        0xa1 => block = Some(b.0.to_vec()),
                        0x9b => length = Some(uint(b)),
                        0xfb => key = false,
                        // What is added to a block; the first addition is
                        // the opacity.
                        0x75a1 => elements(b, |id, b| {
                            let (mut which, mut data) = (1, None);
                            if id == 0xa6 {
                                elements(b, |id, b| {
                                    match id {
                                        0xee => which = uint(b),
                                        0xa5 => data = Some(b.0.to_vec()),
                                        _ => {}
                                    }
                                    Ok(())
                                })?;
                            }
                            if which == 1 && data.is_some() {
                                alpha = data;
                            }
                            Ok(())
                        })?,
                        _ => {}
                    }
                    Ok(())
                })?;
                if let Some(b) = block {
                    self.block(Bytes(&b), Some(key), length, alpha, out)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn block(&mut self, mut b: Bytes, key: Option<bool>, length: Option<u64>, alpha: Option<Vec<u8>>, out: &mut Vec<Item>) -> Read<()> {
        if !self.started {
            return Err(Broken("a block without its beginning"));
        }
        let id = vint(&mut b, false)? as u32;
        let time = self.cluster + b.u16()? as i16 as i64;
        let flags = b.u8()?;
        let Some(s) = self.streams.iter_mut().find(|s| s.track.id == id) else {
            let known = !self.strict || self.others.contains(&id);
            return if known { Ok(()) } else { Err(Broken("a block of no stream")) };
        };
        let key = key.unwrap_or(flags & 0x80 != 0);
        let frames = unlace(b, flags >> 1 & 3)?;
        let mut pts = time as f64 * self.unit;
        if let Some(l) = s.last.filter(|l| pts > *l) {
            s.step = s.step.min(pts - l);
        }
        s.last = Some(pts);
        let whole = length.map(|n| n as f64 * self.unit / frames.len() as f64);
        for data in frames {
            let (data, lock) = match &s.guard {
                Some(g) => lock::webm(data, g)?,
                None => (data, None),
            };
            let own = match (&mut s.vorbis, &s.track.shape) {
                (Some((setup, last)), Shape::Audio { rate, .. }) => setup.block(data).map(|n| {
                    let old = std::mem::replace(last, n);
                    if old == 0 { 0.0 } else { (old / 4 + n / 4) as f64 / (*rate).max(1) as f64 }
                }),
                _ if s.track.codec == Codec::Opus => opus_length(data),
                _ => None,
            };
            // Without any hint, a usual length until the next frame tells.
            let guess = if s.step.is_finite() { s.step } else { 1.0 / 30.0 };
            let duration = whole.or(own).or(s.every).unwrap_or(guess);
            out.push(Item::Packet(Packet { track: s.track.clone(), dts: pts, pts, duration, key, lock, alpha: alpha.as_deref().map(Into::into), data: data.into() }));
            pts += duration;
        }
        Ok(())
    }
}

/// The frames in a block.
fn unlace(mut b: Bytes<'_>, how: u8) -> Read<Vec<&'_ [u8]>> {
    if how == 0 {
        return Ok(vec![b.0]);
    }
    let n = b.u8()? as usize + 1;
    let mut sizes = Vec::with_capacity(n);
    match how {
        1 => {
            for _ in 1..n {
                let mut size = 0;
                loop {
                    let v = b.u8()?;
                    size += v as usize;
                    if v < 255 {
                        break;
                    }
                }
                sizes.push(size);
            }
        }
        2 => sizes = vec![b.len() / n; n - 1],
        _ => {
            let mut size = 0i64;
            for i in 1..n {
                let before = b.len();
                let v = vint(&mut b, false)? as i64;
                // All but the first are differences, with their sign.
                size = if i == 1 { v } else { size + v - ((1i64 << (7 * (before - b.len()) - 1)) - 1) };
                sizes.push(usize::try_from(size).map_err(|_| Broken("bad lacing"))?);
            }
        }
    }
    let mut out = Vec::with_capacity(n);
    for s in sizes {
        out.push(b.take(s)?);
    }
    out.push(b.0);
    Ok(out)
}

/// How long an Opus packet is (RFC 6716 §3.1).
pub(crate) fn opus_length(b: &[u8]) -> Option<f64> {
    let first = *b.first()?;
    let config = first >> 3;
    let ms = match config {
        0..=11 => [10.0, 20.0, 40.0, 60.0][config as usize & 3],
        12..=15 => [10.0, 20.0][config as usize & 1],
        _ => [2.5, 5.0, 10.0, 20.0][config as usize & 3],
    };
    let frames = match first & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => b.get(1)? & 63,
    };
    Some(ms * frames as f64 / 1000.0)
}

/// What a track is, or its number if it cannot be played.
fn stream(b: Bytes) -> Read<Result<Stream, u32>> {
    let (mut id, mut name, mut config, mut every) = (0, String::new(), Vec::new(), None);
    let (mut width, mut height, mut rate, mut channels, mut bits, mut locked, mut guard) = (0, 0, 8000.0, 1, 16, false, None);
    elements(b, |tag, b| {
        match tag {
            0xd7 => id = uint(b) as u32,
            0x86 => name = String::from_utf8_lossy(b.0).trim_end_matches('\0').to_string(),
            0x63a2 => config = b.0.to_vec(),
            0x23_e383 => every = Some(uint(b) as f64 / 1e9),
            // The contents are packed or encrypted.
            0x6d80 => {
                guard = encryption(b)?;
                locked = guard.is_none();
            }
            0xe0 => elements(b, |tag, b| {
                match tag {
                    0xb0 => width = uint(b) as u32,
                    0xba => height = uint(b) as u32,
                    _ => {}
                }
                Ok(())
            })?,
            0xe1 => elements(b, |tag, b| {
                match tag {
                    0xb5 => rate = float(b),
                    0x9f => channels = uint(b) as u16,
                    0x6264 => bits = uint(b) as u8,
                    _ => {}
                }
                Ok(())
            })?,
            _ => {}
        }
        Ok(())
    })?;
    let codec = match name.as_str() {
        _ if locked => return Ok(Err(id)),
        "V_VP8" => Codec::Vp8,
        "V_VP9" => Codec::Vp9,
        "V_AV1" => Codec::Av1,
        "V_MPEG4/ISO/AVC" => Codec::H264,
        "V_MPEGH/ISO/HEVC" => Codec::H265,
        "A_OPUS" => {
            // The same as in MP4, but with the lower bytes first.
            config = opus_config(&config).ok_or(Broken("bad Opus header"))?;
            Codec::Opus
        }
        "A_VORBIS" => Codec::Vorbis,
        "A_FLAC" => {
            config = config.get(4..).unwrap_or_default().to_vec();
            Codec::Flac
        }
        "A_MPEG/L3" => Codec::Mp3,
        "A_PCM/INT/LIT" => Codec::Pcm(bits, false),
        "A_PCM/FLOAT/IEEE" => Codec::Pcm(bits, true),
        n if n.starts_with("A_AAC") => Codec::Aac,
        _ => return Ok(Err(id)),
    };
    let shape = match name.starts_with('V') {
        true => Shape::Video { width, height },
        false => Shape::Audio { rate: rate as u32, channels },
    };
    let vorbis = if codec == Codec::Vorbis { crate::vorbis::Setup::new(&config).ok().map(|s| (Box::new(s), 0)) } else { None };
    Ok(Ok(Stream { guard, vorbis, track: Arc::new(Track { id, codec, shape, config, turn: 0, aspect: 1.0 }), every, last: None, step: f64::INFINITY }))
}

/// How a `ContentEncodings` element says that a track is encrypted. Nothing if
/// it is something else.
fn encryption(b: Bytes) -> Read<Option<Arc<Guard>>> {
    let (mut key, mut kind, mut algo, mut mode, mut count) = (Vec::new(), 0, 0, 1, 0);
    elements(b, |tag, b| {
        if tag != 0x6240 {
            return Ok(());
        }
        count += 1;
        elements(b, |tag, b| {
            match tag {
                0x5033 => kind = uint(b),
                0x5035 => elements(b, |tag, b| {
                    match tag {
                        0x47e1 => algo = uint(b),
                        0x47e2 => key = b.0.to_vec(),
                        0x47e7 => elements(b, |tag, b| {
                            if tag == 0x47e8 {
                                mode = uint(b);
                            }
                            Ok(())
                        })?,
                        _ => {}
                    }
                    Ok(())
                })?,
                _ => {}
            }
            Ok(())
        })
    })?;
    let known = count == 1 && kind == 1 && algo == 5 && mode == 1 && !key.is_empty();
    Ok(known.then(|| Arc::new(Guard { chained: false, on: true, pattern: (0, 0), iv_size: 8, iv: Vec::new(), key })))
}

/// Turns an `OpusHead` (RFC 7845 §5.1) into the contents of a `dOps` box.
pub(crate) fn opus_config(head: &[u8]) -> Option<Vec<u8>> {
    let b = head.strip_prefix(b"OpusHead")?.get(1..)?;
    let mut out = vec![0, *b.first()?];
    out.extend([*b.get(2)?, *b.get(1)?]);
    out.extend(b.get(3..7)?.iter().rev());
    out.extend([*b.get(8)?, *b.get(7)?]);
    out.extend(b.get(9..)?);
    Some(out)
}
