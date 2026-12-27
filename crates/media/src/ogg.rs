//! Ogg files (RFC 3533) with Vorbis, Opus (RFC 7845) or FLAC in them.

use crate::bits::Tail;
use crate::{flac, vorbis, webm, Broken, Codec, Item, Packet, Read, Shape, Track};
use std::sync::Arc;

#[derive(Default)]
pub struct Ogg {
    file: Tail,
    at: u64,
    streams: Vec<Stream>,
    started: bool,
    /// Where the next stream begins if several follow each other.
    base: f64,
}

struct Stream {
    serial: u32,
    /// The header packets so far, until there is a track.
    heads: Vec<Vec<u8>>,
    /// A packet that goes on in the next page.
    part: Vec<u8>,
    kind: Kind,
    track: Option<Arc<Track>>,
    base: f64,
    rate: u32,
    /// Samples handed out so far.
    done: u64,
}
enum Kind {
    /// The headers, and the size of the block before.
    Vorbis(Option<Box<vorbis::Setup>>, usize),
    Opus,
    Flac,
    /// Nothing that can be played.
    Other,
}

impl Ogg {
    pub fn reset(&mut self) {
        self.file.clear();
        self.at = 0;
    }
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Item>) -> Read<()> {
        self.file.push(bytes);
        loop {
            self.file.drop_before(self.at);
            let b = self.file.from(self.at);
            if b.len() < 27 {
                return Ok(());
            }
            if !b.starts_with(b"OggS") {
                // Something was lost; the next page helps.
                self.at += b.windows(4).position(|w| w == b"OggS").unwrap_or(b.len() - 3) as u64;
                continue;
            }
            let head = 27 + b[26] as usize;
            let Some(sizes) = b.get(27..head) else { return Ok(()) };
            let len = sizes.iter().map(|&s| s as usize).sum::<usize>();
            let Some(body) = b.get(head..head + len) else { return Ok(()) };
            let page = Page {
                flags: b[5],
                end: i64::from_le_bytes(std::array::from_fn(|i| b[6 + i])),
                serial: u32::from_le_bytes(std::array::from_fn(|i| b[14 + i])),
                sizes: sizes.to_vec(),
                body: body.to_vec(),
            };
            self.at += (head + len) as u64;
            self.page(&page, out)?;
        }
    }

    fn page(&mut self, page: &Page, out: &mut Vec<Item>) -> Read<()> {
        if page.flags & 2 != 0 {
            if self.started {
                self.streams.clear();
                self.started = false;
            }
            self.streams.push(Stream::new(page.serial, self.base));
        }
        let Some(s) = self.streams.iter_mut().find(|s| s.serial == page.serial) else { return Ok(()) };
        if page.flags & 1 == 0 {
            s.part.clear();
        }
        // The first piece goes on with a packet whose beginning is lost.
        let mut lost = page.flags & 1 != 0 && s.part.is_empty();
        let mut packets = Vec::new();
        let mut at = 0;
        for &size in &page.sizes {
            s.part.extend_from_slice(&page.body[at..at + size as usize]);
            at += size as usize;
            if size < 255 {
                let p = std::mem::take(&mut s.part);
                if !std::mem::take(&mut lost) {
                    packets.push(p);
                }
            }
        }
        let first = out.len();
        for p in packets {
            s.packet(p, out)?;
        }
        // The last page tells which of the last samples are none.
        if page.flags & 4 != 0 && page.end >= 0 {
            if let Some(Item::Packet(p)) = out[first..].last_mut() {
                let end = s.base + page.end as f64 / s.rate as f64;
                if end > p.pts && end < p.pts + p.duration {
                    p.duration = end - p.pts;
                }
            }
        }
        if let Some(Item::Packet(p)) = out[first..].last() {
            self.base = self.base.max(p.pts + p.duration);
        }
        let ready = self.streams.iter().all(|s| s.track.is_some() || matches!(s.kind, Kind::Other));
        if !self.started && ready {
            let tracks: Vec<_> = self.streams.iter().filter_map(|s| s.track.clone()).collect();
            // Only the first page of each stream comes before all others.
            if tracks.is_empty() {
                return if page.flags & 2 != 0 { Ok(()) } else { Err(Broken("no stream that can be played")) };
            }
            self.started = true;
            out.insert(first, Item::Start { tracks, duration: None });
        }
        Ok(())
    }
}

struct Page {
    /// Whether it goes on with a packet (1), and is the first (2) or last (4).
    flags: u8,
    /// How many samples there are at its end.
    end: i64,
    serial: u32,
    sizes: Vec<u8>,
    body: Vec<u8>,
}

impl Stream {
    fn new(serial: u32, base: f64) -> Stream {
        Stream { serial, heads: Vec::new(), part: Vec::new(), kind: Kind::Other, track: None, base, rate: 48000, done: 0 }
    }
    fn begin(&mut self, codec: Codec, rate: u32, channels: u16, config: Vec<u8>) {
        self.rate = rate;
        self.track = Some(Arc::new(Track { id: self.serial, codec, shape: Shape::Audio { rate, channels }, config, turn: 0, aspect: 1.0 }));
        self.heads.clear();
    }
    fn packet(&mut self, p: Vec<u8>, out: &mut Vec<Item>) -> Read<()> {
        if self.track.is_none() {
            return self.header(p);
        }
        let count = match &mut self.kind {
            Kind::Vorbis(setup, last) => {
                let Some(n) = setup.as_ref().and_then(|s| s.block(&p)) else { return Ok(()) };
                let old = std::mem::replace(last, n);
                if old == 0 { 0 } else { old / 4 + n / 4 }
            }
            Kind::Opus => match webm::opus_length(&p) {
                // This holds the title and the like.
                _ if p.starts_with(b"OpusTags") => return Ok(()),
                Some(s) => (s * 48000.0) as usize,
                None => return Ok(()),
            },
            Kind::Flac => match flac::Head::read(&p) {
                Some(h) => h.samples as usize,
                None => return Ok(()),
            },
            Kind::Other => return Ok(()),
        };
        let Some(track) = self.track.clone() else { return Ok(()) };
        let pts = self.base + self.done as f64 / self.rate as f64;
        let duration = count as f64 / self.rate as f64;
        out.push(Item::Packet(Packet { track, dts: pts, pts, duration, key: true, lock: None, alpha: None, data: p.into() }));
        self.done += count as u64;
        Ok(())
    }
    fn header(&mut self, p: Vec<u8>) -> Read<()> {
        if self.heads.is_empty() {
            if p.starts_with(b"OpusHead") {
                let config = webm::opus_config(&p).ok_or(Broken("bad Opus header"))?;
                self.kind = Kind::Opus;
                self.begin(Codec::Opus, 48000, config[1] as u16, config);
                return Ok(());
            }
            if p.starts_with(b"\x7fFLAC") {
                let config = p.get(13..).unwrap_or_default().to_vec();
                let (rate, channels, _) = flac::shape(&config).ok_or(Broken("bad FLAC header"))?;
                self.kind = Kind::Flac;
                self.begin(Codec::Flac, rate, channels, config);
                return Ok(());
            }
            if !p.starts_with(b"\x01vorbis") {
                return Ok(());
            }
            self.kind = Kind::Vorbis(None, 0);
        }
        self.heads.push(p);
        if let Ok(heads) = <&[Vec<u8>; 3]>::try_from(&self.heads[..]) {
            let config = vorbis::pack(heads);
            let setup = vorbis::Setup::new(&config)?;
            let (rate, channels) = (setup.rate, setup.channels as u16);
            self.kind = Kind::Vorbis(Some(Box::new(setup)), 0);
            self.begin(Codec::Vorbis, rate, channels, config);
        }
        Ok(())
    }
}
