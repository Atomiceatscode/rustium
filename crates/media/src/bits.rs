//! Reading numbers out of bytes without ever going past the end.

use crate::{Broken, Read};

const SHORT: Broken = Broken("cut off");

/// Reads big-endian numbers from the front.
#[derive(Clone, Copy)]
pub struct Bytes<'a>(pub &'a [u8]);

impl<'a> Bytes<'a> {
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn take(&mut self, n: usize) -> Read<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).ok_or(SHORT)?;
        self.0 = b;
        Ok(a)
    }
    pub fn skip(&mut self, n: usize) -> Read<()> {
        self.take(n).map(|_| ())
    }
    /// A number of up to eight bytes.
    pub fn uint(&mut self, n: usize) -> Read<u64> {
        Ok(self.take(n)?.iter().fold(0, |a, &b| a << 8 | b as u64))
    }
    pub fn u8(&mut self) -> Read<u8> {
        self.uint(1).map(|v| v as u8)
    }
    pub fn u16(&mut self) -> Read<u16> {
        self.uint(2).map(|v| v as u16)
    }
    pub fn u32(&mut self) -> Read<u32> {
        self.uint(4).map(|v| v as u32)
    }
    pub fn u64(&mut self) -> Read<u64> {
        self.uint(8)
    }
    /// 64 bits, or 32 in the older version of a box.
    pub fn either(&mut self, long: bool) -> Read<u64> {
        self.uint(if long { 8 } else { 4 })
    }
}

/// Reads single bits, the highest of each byte first.
pub struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}
impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Bits<'a> {
        Bits { data, at: 0 }
    }
    pub fn get(&mut self, n: usize) -> Read<u32> {
        let mut v = 0;
        for _ in 0..n {
            let b = self.data.get(self.at / 8).ok_or(SHORT)?;
            v = v << 1 | (b >> (7 - self.at % 8) & 1) as u32;
            self.at += 1;
        }
        Ok(v)
    }
}

/// Bytes that come in at one end and are dropped at the other, by their
/// position in the whole file.
#[derive(Default)]
pub struct Tail {
    data: Vec<u8>,
    /// How much at the front of `data` is not needed any more.
    gone: usize,
    /// The position of the first byte that is still here.
    pub start: u64,
}
impl Tail {
    pub fn push(&mut self, b: &[u8]) {
        self.data.extend_from_slice(b);
    }
    pub fn end(&self) -> u64 {
        self.start + (self.data.len() - self.gone) as u64
    }
    /// What is here from a position on.
    pub fn from(&self, at: u64) -> &[u8] {
        let skip = at.saturating_sub(self.start).min(self.end() - self.start) as usize;
        &self.data[self.gone + skip..]
    }
    pub fn get(&self, at: u64, len: usize) -> Option<&[u8]> {
        if at < self.start {
            return None;
        }
        self.from(at).get(..len)
    }
    /// Drops everything before a position, which may be yet to come.
    pub fn drop_before(&mut self, at: u64) {
        let n = at.min(self.end()).saturating_sub(self.start);
        self.gone += n as usize;
        self.start += n;
        // Moving the rest down pays off only now and then.
        if self.gone > 1 << 20 && self.gone * 2 > self.data.len() || self.gone == self.data.len() {
            self.data.drain(..self.gone);
            self.gone = 0;
        }
    }
    pub fn clear(&mut self) {
        *self = Tail::default();
    }
}

/// What an AudioSpecificConfig (ISO/IEC 14496-3 §1.6.2.1) says of the rate
/// and the number of channels.
pub fn aac_shape(config: &[u8]) -> Read<(u32, u16)> {
    let mut b = Bits::new(config);
    let kind = |b: &mut Bits| -> Read<u32> {
        let k = b.get(5)?;
        Ok(if k == 31 { 32 + b.get(6)? } else { k })
    };
    let rate = |b: &mut Bits| -> Read<u32> {
        let i = b.get(4)?;
        if i == 15 { b.get(24) } else { AAC_RATES.get(i as usize).copied().ok_or(Broken("bad sample rate")) }
    };
    let object = kind(&mut b)?;
    let mut hz = rate(&mut b)?;
    let channels = [2, 1, 2, 3, 4, 5, 6, 8][b.get(4)?.min(7) as usize];
    if object == 5 || object == 29 {
        hz = rate(&mut b)?;
    }
    Ok((hz, channels))
}
pub const AAC_RATES: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];
