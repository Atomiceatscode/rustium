//! Protected streams: how their packets are encrypted (ISO/IEC 23001-7, and
//! the encryption of WebM files), and undoing that with a key.

use crate::bits::Bytes;
use crate::{Broken, Read};
use aws_lc_rs::cipher::{DecryptingKey, DecryptionContext, UnboundCipherKey, AES_128};
use aws_lc_rs::iv::FixedLength;
use std::collections::HashMap;
use std::sync::Arc;

/// The keys that a player has, by their names.
pub type Keys = HashMap<Vec<u8>, [u8; 16]>;

/// How the samples of a stream, or some of them, are encrypted.
#[derive(Clone, Debug, PartialEq)]
pub struct Guard {
    /// AES in CBC mode with a pattern (`cbcs`) rather than CTR mode (`cenc`).
    pub chained: bool,
    /// Whether they are encrypted at all.
    pub on: bool,
    /// Of every so many blocks, these are encrypted and those are not.
    pub pattern: (u8, u8),
    /// The bytes of the initialization vector that each sample has. Without
    /// any, `iv` is that of all.
    pub iv_size: usize,
    pub iv: Vec<u8>,
    pub key: Vec<u8>,
}
impl Guard {
    /// Reads what a `tenc` box has behind its version, or an entry of the group
    /// `seig`.
    pub fn read(mut b: Bytes, chained: bool) -> Read<Guard> {
        b.skip(1)?;
        let p = b.u8()?;
        let on = b.u8()? != 0;
        let iv_size = b.u8()? as usize;
        if !matches!(iv_size, 0 | 8 | 16) {
            return Err(Broken("bad encryption"));
        }
        let key = b.take(16)?.to_vec();
        let mut iv = Vec::new();
        if on && iv_size == 0 {
            let n = b.u8()? as usize;
            if !matches!(n, 8 | 16) {
                return Err(Broken("bad encryption"));
            }
            iv = b.take(n)?.to_vec();
        }
        Ok(Guard { chained, on, pattern: (p >> 4, p & 15), iv_size, iv, key })
    }

    /// Reads what is said about one sample.
    pub fn sample(self: &Arc<Guard>, b: &mut Bytes, parts: bool) -> Read<Lock> {
        let own = b.take(self.iv_size)?;
        let mut iv = [0; 16];
        let from = if self.iv_size == 0 { &self.iv[..] } else { own };
        iv[..from.len()].copy_from_slice(from);
        let mut list = Vec::new();
        if parts {
            for _ in 0..b.u16()? {
                list.push((b.u16()? as u32, b.u32()?));
            }
        }
        Ok(Lock { guard: self.clone(), iv, parts: list })
    }
}

/// How one packet is encrypted.
#[derive(Clone, Debug, PartialEq)]
pub struct Lock {
    pub guard: Arc<Guard>,
    pub iv: [u8; 16],
    /// How many bytes are plain and how many are encrypted, in turn. Nothing
    /// means that all is encrypted.
    pub parts: Vec<(u32, u32)>,
}
impl Lock {
    /// Makes a packet readable.
    pub fn open(&self, data: &[u8], key: &[u8; 16]) -> Read<Vec<u8>> {
        const BAD: Broken = Broken("bad encryption");
        let mut out = data.to_vec();
        let mut places = Vec::new();
        if self.parts.is_empty() {
            places.push(0..data.len());
        }
        let mut at = 0usize;
        for &(plain, locked) in &self.parts {
            let from = at + plain as usize;
            at = from + locked as usize;
            if at > data.len() {
                return Err(BAD);
            }
            places.push(from..at);
        }
        let new = || UnboundCipherKey::new(&AES_128, key).map_err(|_| BAD);
        if !self.guard.chained {
            // The stream of key bytes goes on from one part to the next.
            let mut all: Vec<u8> = places.iter().flat_map(|p| &data[p.clone()]).copied().collect();
            let k = DecryptingKey::ctr(new()?).map_err(|_| BAD)?;
            k.decrypt(&mut all, DecryptionContext::Iv128(FixedLength::from(self.iv))).map_err(|_| BAD)?;
            let mut rest = &all[..];
            for p in places {
                let (now, later) = rest.split_at(p.len());
                out[p].copy_from_slice(now);
                rest = later;
            }
            return Ok(out);
        }
        let (on, off) = match self.guard.pattern {
            (0, _) => (1, 0),
            (a, b) => (a as usize, b as usize),
        };
        for p in places {
            let part = &mut out[p];
            // Blocks that are encrypted follow each other, whatever is between.
            let starts: Vec<usize> = (0..part.len() / 16).filter(|i| i % (on + off) < on).map(|i| i * 16).collect();
            let mut blocks: Vec<u8> = starts.iter().flat_map(|&i| part[i..i + 16].to_vec()).collect();
            if blocks.is_empty() {
                continue;
            }
            let locked = blocks.clone();
            let k = DecryptingKey::ecb(new()?).map_err(|_| BAD)?;
            k.decrypt(&mut blocks, DecryptionContext::None).map_err(|_| BAD)?;
            for (i, b) in blocks.iter_mut().enumerate() {
                *b ^= if i < 16 { self.iv[i] } else { locked[i - 16] };
            }
            for (n, i) in starts.into_iter().enumerate() {
                part[i..i + 16].copy_from_slice(&blocks[n * 16..n * 16 + 16]);
            }
        }
        Ok(out)
    }
}

/// A frame in an encrypted WebM stream: the bytes themselves, and how they are
/// encrypted, if they are.
pub fn webm<'a>(data: &'a [u8], guard: &Arc<Guard>) -> Read<(&'a [u8], Option<Lock>)> {
    let mut b = Bytes(data);
    let signal = b.u8()?;
    if signal & 1 == 0 {
        return Ok((b.0, None));
    }
    let mut iv = [0; 16];
    iv[..8].copy_from_slice(b.take(8)?);
    let mut parts = Vec::new();
    if signal & 2 != 0 {
        // Where it changes between plain and encrypted, beginning with plain.
        let mut ends = Vec::new();
        for _ in 0..b.u8()? {
            ends.push(b.u32()?);
        }
        ends.push(b.len() as u32);
        let mut at = 0;
        let mut plain = None;
        for e in ends {
            let n = e.checked_sub(at).ok_or(Broken("bad encryption"))?;
            at = e;
            match plain.take() {
                None => plain = Some(n),
                Some(p) => parts.push((p, n)),
            }
        }
        parts.extend(plain.map(|p| (p, 0)));
    }
    Ok((b.0, Some(Lock { guard: guard.clone(), iv, parts })))
}
