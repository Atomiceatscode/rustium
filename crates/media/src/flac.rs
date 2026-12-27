//! FLAC files (RFC 9639): the header and where each frame ends.

use crate::bits::Tail;
use crate::{Broken, Codec, Item, Packet, Read, Shape, Track};
use std::sync::Arc;

/// The rate, the channels and the number of samples that a list of metadata
/// blocks tells, of which the first is always the one about the stream.
pub fn shape(blocks: &[u8]) -> Option<(u32, u16, u64)> {
    let b = blocks.get(4..38)?;
    (blocks[0] & 0x7f == 0).then_some(())?;
    let v = u64::from_be_bytes(b[10..18].try_into().ok()?);
    let rate = (v >> 44) as u32;
    (rate > 0).then_some((rate, (v >> 41 & 7) as u16 + 1, v & 0xf_ffff_ffff))
}

/// The header of a frame (§9.1).
pub struct Head {
    pub samples: u32,
    /// The number of the frame or of its first sample.
    number: u64,
}
impl Head {
    pub fn read(b: &[u8]) -> Option<Head> {
        if b.len() < 6 || b[0] != 0xff || b[1] & 0xfe != 0xf8 || b[3] & 1 != 0 || b[3] >> 4 > 10 {
            return None;
        }
        // Written like a character in UTF-8, but up to 36 bits long.
        let more = b[4].leading_ones() as usize;
        if more == 1 || more > 7 {
            return None;
        }
        let mut number = if more > 6 { 0 } else { (b[4] & (0x7f >> more)) as u64 };
        for &c in b.get(5..4 + more.max(1))? {
            if c & 0xc0 != 0x80 {
                return None;
            }
            number = number << 6 | (c & 0x3f) as u64;
        }
        let mut at = 4 + more.max(1);
        let samples = match b[2] >> 4 {
            0 => return None,
            1 => 192,
            n @ 2..=5 => 576 << (n - 2),
            6 => *b.get(at)? as u32 + 1,
            7 => (*b.get(at)? as u32) << 8 | *b.get(at + 1)? as u32,
            n => 256 << (n - 8),
        };
        at += match b[2] >> 4 {
            6 => 1,
            7 => 2,
            _ => 0,
        };
        at += match b[2] & 15 {
            12 => 1,
            13 | 14 => 2,
            15 => return None,
            _ => 0,
        };
        let sum = b.get(..at)?.iter().fold(0u8, |crc, &v| (0..8).fold(crc ^ v, |c, _| c << 1 ^ if c & 0x80 != 0 { 7 } else { 0 }));
        (sum == *b.get(at)?).then_some(Head { samples, number })
    }
}

#[derive(Default)]
pub struct Flac {
    file: Tail,
    at: u64,
    track: Option<Arc<Track>>,
    /// How far the end of the current frame has been looked for.
    looked: usize,
    done: u64,
    total: u64,
}
impl Flac {
    pub fn reset(&mut self) {
        self.file.clear();
        (self.at, self.looked) = (0, 0);
    }
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Item>) -> Read<()> {
        self.file.push(bytes);
        if self.track.is_none() && !self.header(out)? {
            return Ok(());
        }
        let Some(track) = self.track.clone() else { return Ok(()) };
        let Shape::Audio { rate, .. } = track.shape else { return Ok(()) };
        loop {
            self.file.drop_before(self.at);
            let b = self.file.from(self.at);
            let Some(head) = Head::read(b) else {
                // Not a frame, or not all of its header yet.
                if b.len() < 16 {
                    return Ok(());
                }
                self.at += 1;
                self.looked = 0;
                continue;
            };
            // The frame goes on until the next one begins.
            let is_last = self.total > 0 && self.done + head.samples as u64 >= self.total;
            let next = |i: &usize| {
                b[*i] == 0xff && Head::read(&b[*i..]).is_some_and(|n| [head.number + 1, head.number + head.samples as u64].contains(&n.number))
            };
            let from = self.looked.max(6);
            let end = (from..b.len().saturating_sub(16).max(from)).find(next);
            let len = match end {
                Some(e) => e,
                None if is_last && crc16(b) == 0 => b.len(),
                None => {
                    self.looked = b.len().saturating_sub(16);
                    return Ok(());
                }
            };
            let (pts, duration) = (self.done as f64 / rate as f64, head.samples as f64 / rate as f64);
            out.push(Item::Packet(Packet { track: track.clone(), dts: pts, pts, duration, key: true, lock: None, alpha: None, data: b[..len].into() }));
            self.done += head.samples as u64;
            self.at += len as u64;
            self.looked = 0;
        }
    }
    /// Reads the metadata. Whether it is all there.
    fn header(&mut self, out: &mut Vec<Item>) -> Read<bool> {
        let b = self.file.from(0);
        let mut at = 4;
        loop {
            let Some(&[kind, x, y, z]) = b.get(at..at + 4) else { return Ok(false) };
            at += 4 + u32::from_be_bytes([0, x, y, z]) as usize;
            if kind & 0x80 != 0 {
                break;
            }
        }
        // The first block is all that is needed, marked as the last one.
        if b.len() < at.max(42) {
            return Ok(false);
        }
        let mut config = b[4..42].to_vec();
        let (rate, channels, total) = shape(&config).ok_or(Broken("bad FLAC header"))?;
        config[0] |= 0x80;
        let track = Arc::new(Track { id: 1, codec: Codec::Flac, shape: Shape::Audio { rate, channels }, config, turn: 0, aspect: 1.0 });
        let duration = (total > 0).then_some(total as f64 / rate as f64);
        out.push(Item::Start { tracks: vec![track.clone()], duration });
        (self.track, self.total, self.at) = (Some(track), total, at as u64);
        Ok(true)
    }
}
/// The check that makes a whole frame come out as zero.
fn crc16(b: &[u8]) -> u16 {
    b.iter().fold(0, |crc, &v| (0..8).fold(crc ^ (v as u16) << 8, |c: u16, _| c << 1 ^ if c & 0x8000 != 0 { 0x8005 } else { 0 }))
}
