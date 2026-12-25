//! Writing files while they are being made: WebM and Matroska (RFC 9559), and
//! MP4 in fragments (ISO/IEC 14496-12 §8.8).

use crate::{Codec, Shape};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Webm,
    Matroska,
    Mp4,
}

/// A stream to write.
#[derive(Clone, Debug)]
pub struct Stream {
    pub codec: Codec,
    pub shape: Shape,
    /// `avcC`, `OpusHead` or the configuration of AAC.
    pub config: Vec<u8>,
}

/// A compressed frame; times are in seconds.
pub struct Piece {
    pub stream: usize,
    pub time: f64,
    pub duration: f64,
    pub key: bool,
    pub data: Vec<u8>,
}

pub struct Writer {
    kind: Container,
    streams: Vec<Stream>,
    /// Where the current cluster began, in milliseconds.
    cluster: Option<i64>,
    /// Frames of the next fragment, for each stream.
    held: Vec<Vec<Piece>>,
    fragments: u32,
}

impl Writer {
    /// Starts a file with these streams, which `out` gets the beginning of.
    pub fn new(kind: Container, streams: Vec<Stream>, out: &mut Vec<u8>) -> Writer {
        match kind {
            Container::Mp4 => mp4_start(&streams, out),
            _ => webm_start(kind, &streams, out),
        }
        let held = streams.iter().map(|_| Vec::new()).collect();
        Writer { kind, streams, cluster: None, held, fragments: 0 }
    }

    pub fn add(&mut self, p: Piece, out: &mut Vec<u8>) {
        if self.kind != Container::Mp4 {
            return self.block(p, out);
        }
        let video = matches!(self.streams[p.stream].shape, Shape::Video { .. });
        let long = self.held[p.stream].first().is_some_and(|f| p.time - f.time > 1.0);
        if long || video && p.key && !self.held[p.stream].is_empty() {
            self.fragment(Some((p.stream, p.time)), out);
        }
        self.held[p.stream].push(p);
    }
    /// Writes what is held back.
    pub fn flush(&mut self, out: &mut Vec<u8>) {
        self.fragment(None, out);
    }

    fn block(&mut self, p: Piece, out: &mut Vec<u8>) {
        let t = (p.time * 1000.0).round().max(0.0) as i64;
        let video = matches!(self.streams[p.stream].shape, Shape::Video { .. });
        let start = match self.cluster {
            Some(c) if t - c < if video && p.key { 1000 } else { 10_000 } && t - c > -30_000 => c,
            _ => {
                out.extend([0x1f, 0x43, 0xb6, 0x75, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
                element(out, 0xe7, &be(t as u64));
                self.cluster = Some(t);
                t
            }
        };
        let mut b = vec![0x80 | (p.stream as u8 + 1)];
        b.extend(((t - start) as i16).to_be_bytes());
        b.push(if p.key { 0x80 } else { 0 });
        b.extend(p.data);
        element(out, 0xa3, &b);
    }

    /// `next` is what follows in a stream, which tells how long its last frame
    /// lasts.
    fn fragment(&mut self, next: Option<(usize, f64)>, out: &mut Vec<u8>) {
        if self.held.iter().all(|h| h.is_empty()) {
            return;
        }
        self.fragments += 1;
        let mut moof = Vec::new();
        full(&mut moof, b"mfhd", 0, &self.fragments.to_be_bytes());
        let mut places = Vec::new();
        let mut data = Vec::new();
        for (i, l) in self.held.iter().enumerate().filter(|h| !h.1.is_empty()) {
            let scale = scale(&self.streams[i]) as f64;
            let ticks = |t: f64| (t * scale).round().max(0.0) as u64;
            let mut traf = Vec::new();
            // Its data is found from the start of this box.
            full(&mut traf, b"tfhd", 0x2_0000, &(i as u32 + 1).to_be_bytes());
            full(&mut traf, b"tfdt", 1 << 24, &ticks(l[0].time).to_be_bytes());
            let mut trun = (l.len() as u32).to_be_bytes().to_vec();
            let place = trun.len();
            trun.extend((data.len() as u32).to_be_bytes());
            for (k, p) in l.iter().enumerate() {
                let end = match l.get(k + 1) {
                    Some(n) => n.time,
                    None => next.filter(|n| n.0 == i).map_or(p.time + p.duration, |n| n.1),
                };
                trun.extend((ticks(end).saturating_sub(ticks(p.time)) as u32).to_be_bytes());
                trun.extend((p.data.len() as u32).to_be_bytes());
                trun.extend(if p.key { 0x0200_0000u32 } else { 0x0101_0000 }.to_be_bytes());
                data.extend_from_slice(&p.data);
            }
            // A full box has 12 bytes before its contents.
            places.push(moof.len() + 8 + traf.len() + 12 + place);
            full(&mut traf, b"trun", 0x701, &trun);
            boxed(&mut moof, b"traf", &traf);
        }
        let start = moof.len() as u32 + 16;
        for at in places {
            let old = u32::from_be_bytes([moof[at], moof[at + 1], moof[at + 2], moof[at + 3]]);
            moof[at..at + 4].copy_from_slice(&(old + start).to_be_bytes());
        }
        boxed(out, b"moof", &moof);
        boxed(out, b"mdat", &data);
        self.held.iter_mut().for_each(Vec::clear);
    }
}

// ---- WebM ----------------------------------------------------------------

/// A number without zeros in front, but at least one byte.
fn be(v: u64) -> Vec<u8> {
    let b = v.to_be_bytes();
    b[(v.leading_zeros() as usize / 8).min(7)..].to_vec()
}
fn element(out: &mut Vec<u8>, id: u32, body: &[u8]) {
    out.extend(be(id as u64));
    let n = body.len() as u64;
    if n < 127 {
        out.push(0x80 | n as u8);
    } else {
        out.extend((n | 1 << 56).to_be_bytes());
    }
    out.extend_from_slice(body);
}

fn webm_start(kind: Container, streams: &[Stream], out: &mut Vec<u8>) {
    let mut e = Vec::new();
    for (id, v) in [(0x4286, 1), (0x42f7, 1), (0x42f2, 4), (0x42f3, 8)] {
        element(&mut e, id, &[v]);
    }
    element(&mut e, 0x4282, if kind == Container::Webm { b"webm" } else { b"matroska" });
    element(&mut e, 0x4287, &[4]);
    element(&mut e, 0x4285, &[2]);
    element(out, 0x1a45_dfa3, &e);
    // The length of the segment is not known.
    out.extend([0x18, 0x53, 0x80, 0x67, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    let mut e = Vec::new();
    element(&mut e, 0x2a_d7b1, &be(1_000_000));
    element(&mut e, 0x4d80, b"Rustium");
    element(&mut e, 0x5741, b"Rustium");
    element(out, 0x1549_a966, &e);
    let mut all = Vec::new();
    for (i, s) in streams.iter().enumerate() {
        let mut t = Vec::new();
        element(&mut t, 0xd7, &[i as u8 + 1]);
        element(&mut t, 0x73c5, &be(i as u64 + 1));
        element(&mut t, 0x9c, &[0]);
        element(&mut t, 0x83, &[if matches!(s.shape, Shape::Video { .. }) { 1 } else { 2 }]);
        element(&mut t, 0x86, match s.codec {
            Codec::H264 => b"V_MPEG4/ISO/AVC",
            Codec::Vp9 => b"V_VP9",
            Codec::Vp8 => b"V_VP8",
            Codec::Aac => b"A_AAC",
            Codec::Pcm(..) => b"A_PCM/FLOAT/IEEE",
            _ => b"A_OPUS",
        });
        if !s.config.is_empty() {
            element(&mut t, 0x63a2, &s.config);
        }
        let mut e = Vec::new();
        match s.shape {
            Shape::Video { width, height } => {
                element(&mut e, 0xb0, &be(width as u64));
                element(&mut e, 0xba, &be(height as u64));
                element(&mut t, 0xe0, &e);
            }
            Shape::Audio { rate, channels } => {
                element(&mut e, 0xb5, &(rate as f64).to_be_bytes());
                element(&mut e, 0x9f, &be(channels as u64));
                if matches!(s.codec, Codec::Pcm(..)) {
                    element(&mut e, 0x6264, &[32]);
                }
                element(&mut t, 0xe1, &e);
            }
        }
        element(&mut all, 0xae, &t);
    }
    element(out, 0x1654_ae6b, &all);
}

// ---- MP4 -----------------------------------------------------------------

fn boxed(out: &mut Vec<u8>, name: &[u8; 4], body: &[u8]) {
    out.extend((body.len() as u32 + 8).to_be_bytes());
    out.extend(name);
    out.extend_from_slice(body);
}
/// A box whose contents begin with its version and flags.
fn full(out: &mut Vec<u8>, name: &[u8; 4], flags: u32, body: &[u8]) {
    let mut b = flags.to_be_bytes().to_vec();
    b.extend_from_slice(body);
    boxed(out, name, &b);
}
/// Ticks in a second.
fn scale(s: &Stream) -> u32 {
    match s.shape {
        Shape::Video { .. } => 60_000,
        Shape::Audio { rate, .. } => rate,
    }
}
const UNIT: [u32; 9] = [0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000];
fn words(l: &[u32]) -> Vec<u8> {
    l.iter().flat_map(|v| v.to_be_bytes()).collect()
}

fn mp4_start(streams: &[Stream], out: &mut Vec<u8>) {
    boxed(out, b"ftyp", b"iso5\0\0\x02\0iso5iso6mp41");
    let mut moov = Vec::new();
    let mut b = words(&[0, 0, 1000, 0, 0x1_0000, 0x0100_0000, 0, 0]);
    b.extend(words(&UNIT));
    b.extend(words(&[0, 0, 0, 0, 0, 0, streams.len() as u32 + 1]));
    full(&mut moov, b"mvhd", 0, &b);
    for (i, s) in streams.iter().enumerate() {
        boxed(&mut moov, b"trak", &mp4_track(i as u32 + 1, s));
    }
    let mut mvex = Vec::new();
    for i in 0..streams.len() as u32 {
        full(&mut mvex, b"trex", 0, &words(&[i + 1, 1, 0, 0, 0]));
    }
    boxed(&mut moov, b"mvex", &mvex);
    boxed(out, b"moov", &moov);
}
fn mp4_track(id: u32, s: &Stream) -> Vec<u8> {
    let (video, w, h) = match s.shape {
        Shape::Video { width, height } => (true, width, height),
        _ => (false, 0, 0),
    };
    let mut trak = Vec::new();
    let mut b = words(&[0, 0, id, 0, 0, 0, 0, 0, if video { 0 } else { 0x0100_0000 }]);
    b.extend(words(&UNIT));
    b.extend(words(&[w << 16, h << 16]));
    full(&mut trak, b"tkhd", 3, &b);
    let mut mdia = Vec::new();
    // The language is "und".
    full(&mut mdia, b"mdhd", 0, &words(&[0, 0, scale(s), 0, 0x55c4_0000]));
    let mut b = vec![0; 4];
    b.extend(if video { b"vide" } else { b"soun" });
    b.extend([0; 12]);
    b.extend(if video { b"video\0" } else { b"sound\0" });
    full(&mut mdia, b"hdlr", 0, &b);
    let mut minf = Vec::new();
    if video { full(&mut minf, b"vmhd", 1, &[0; 8]) } else { full(&mut minf, b"smhd", 0, &[0; 4]) }
    let mut dref = 1u32.to_be_bytes().to_vec();
    full(&mut dref, b"url ", 1, &[]);
    let mut dinf = Vec::new();
    full(&mut dinf, b"dref", 0, &dref);
    boxed(&mut minf, b"dinf", &dinf);
    let mut stbl = Vec::new();
    let mut stsd = 1u32.to_be_bytes().to_vec();
    entry(&mut stsd, s);
    full(&mut stbl, b"stsd", 0, &stsd);
    for name in [b"stts", b"stsc", b"stco"] {
        full(&mut stbl, name, 0, &[0; 4]);
    }
    full(&mut stbl, b"stsz", 0, &[0; 8]);
    boxed(&mut minf, b"stbl", &stbl);
    boxed(&mut mdia, b"minf", &minf);
    boxed(&mut trak, b"mdia", &mdia);
    trak
}
fn entry(out: &mut Vec<u8>, s: &Stream) {
    let mut b = vec![0, 0, 0, 0, 0, 0, 0, 1];
    match s.shape {
        Shape::Video { width, height } => {
            b.extend([0; 16]);
            b.extend(words(&[width << 16 | height, 0x48_0000, 0x48_0000, 0]));
            b.extend([0, 1]);
            b.extend([0; 32]);
            b.extend([0, 24, 255, 255]);
            boxed(&mut b, b"avcC", &s.config);
            boxed(out, b"avc1", &b);
        }
        Shape::Audio { rate, channels } => {
            b.extend([0; 8]);
            b.extend(words(&[(channels as u32) << 16 | 16, 0, rate << 16]));
            if s.codec == Codec::Opus {
                boxed(&mut b, b"dOps", &crate::webm::opus_config(&s.config).unwrap_or_default());
                return boxed(out, b"Opus", &b);
            }
            // Descriptors (ISO/IEC 14496-1): the stream, how it is decoded,
            // its configuration, and how it is packed.
            let mut inner = vec![0x40, 0x15, 0, 0, 0];
            inner.extend(words(&[0, 0]));
            descriptor(&mut inner, 5, &s.config);
            // In MP4 files, the stream has no number here.
            let mut es = vec![0, 0, 0];
            descriptor(&mut es, 4, &inner);
            descriptor(&mut es, 6, &[2]);
            let mut all = Vec::new();
            descriptor(&mut all, 3, &es);
            full(&mut b, b"esds", 0, &all);
            boxed(out, b"mp4a", &b);
        }
    }
}
fn descriptor(out: &mut Vec<u8>, tag: u8, body: &[u8]) {
    out.extend([tag, body.len() as u8]);
    out.extend_from_slice(body);
}
