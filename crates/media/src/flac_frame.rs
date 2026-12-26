//! A decoder for frames of FLAC (RFC 9639).

/// What a stream says of itself (§8.2), as far as frames leave it out.
#[derive(Clone, Copy, Debug, Default)]
pub struct Info {
    pub rate: u32,
    pub bits: u32,
}
impl Info {
    /// Reads the first block of a description, which may begin with `fLaC`.
    pub fn read(b: &[u8]) -> Option<Info> {
        let b = b.strip_prefix(b"fLaC").unwrap_or(b).get(4..38)?;
        Some(Info {
            rate: (b[10] as u32) << 12 | (b[11] as u32) << 4 | b[12] as u32 >> 4,
            bits: ((b[12] as u32 & 1) << 4 | b[13] as u32 >> 4) + 1,
        })
    }
}

struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl Bits<'_> {
    fn bit(&mut self) -> Option<u32> {
        let b = *self.bytes.get(self.at / 8)? >> (7 - self.at % 8) & 1;
        self.at += 1;
        Some(b as u32)
    }
    fn get(&mut self, n: u32) -> Option<u64> {
        let mut v = 0u64;
        let mut left = n as usize;
        while left > 0 {
            let b = *self.bytes.get(self.at / 8)? as u64;
            let free = 8 - self.at % 8;
            let take = free.min(left);
            v = v << take | b >> (free - take) & ((1 << take) - 1);
            self.at += take;
            left -= take;
        }
        Some(v)
    }
    fn signed(&mut self, n: u32) -> Option<i64> {
        if n == 0 {
            return Some(0);
        }
        let v = self.get(n)?;
        Some((v << (64 - n)) as i64 >> (64 - n))
    }
    /// How many zeros there are before the next one.
    fn zeros(&mut self) -> Option<u64> {
        let mut n = 0;
        loop {
            let b = *self.bytes.get(self.at / 8)? << (self.at % 8);
            if b != 0 {
                let z = b.leading_zeros() as usize;
                self.at += z + 1;
                return Some(n + z as u64);
            }
            let left = 8 - self.at % 8;
            n += left as u64;
            self.at += left;
        }
    }
}

/// The samples of one frame, of all channels in turn, with the rate and how
/// many channels there are.
pub fn frame(b: &[u8], info: &Info) -> Option<(Vec<f32>, u32, u16)> {
    let mut b = Bits { bytes: b, at: 0 };
    // §9.1: the header.
    if b.get(15)? != 0x7ffc {
        return None;
    }
    b.bit()?;
    let (size, rate, channels, depth) = (b.get(4)?, b.get(4)?, b.get(4)?, b.get(3)?);
    b.bit()?;
    // The number of the frame or sample, written as UTF-8 writes characters.
    let first = b.get(8)? as u8;
    let more = first.leading_ones();
    b.get(8 * more.saturating_sub(1))?;
    let size = match size {
        1 => 192,
        2..=5 => 144 << size,
        6 => b.get(8)? as usize + 1,
        7 => b.get(16)? as usize + 1,
        8..=15 => 1 << size,
        _ => return None,
    };
    let rate = match rate {
        0 => info.rate,
        1..=11 => [88200, 176_400, 192_000, 8000, 16000, 22050, 24000, 32000, 44100, 48000, 96000][rate as usize - 1],
        12 => b.get(8)? as u32 * 1000,
        13 => b.get(16)? as u32,
        14 => b.get(16)? as u32 * 10,
        _ => return None,
    };
    let depth = match depth {
        0 => info.bits,
        3 => return None,
        n => [8, 12, 0, 16, 20, 24, 32][n as usize - 1],
    };
    b.get(8)?;
    let count = match channels {
        0..=7 => channels as usize + 1,
        8..=10 => 2,
        _ => return None,
    };
    let mut parts = Vec::with_capacity(count);
    for i in 0..count {
        // The difference of two channels takes one more bit.
        let side = matches!((channels, i), (8, 1) | (9, 0) | (10, 1));
        parts.push(part(&mut b, size, depth + side as u32)?);
    }
    // §4.2: left and right again.
    if let [a, b] = &mut parts[..] {
        for (a, b) in a.iter_mut().zip(b) {
            match channels {
                8 => *b = *a - *b,
                9 => *a += *b,
                10 => {
                    let mid = *a << 1 | *b & 1;
                    (*a, *b) = ((mid + *b) >> 1, (mid - *b) >> 1);
                }
                _ => {}
            }
        }
    }
    let scale = 1.0 / (1u64 << (depth - 1)) as f64;
    let samples = (0..size).flat_map(|i| parts.iter().map(move |p| (p[i] as f64 * scale) as f32)).collect();
    Some((samples, rate, count as u16))
}

/// One channel of a frame (§9.2).
fn part(b: &mut Bits, size: usize, depth: u32) -> Option<Vec<i64>> {
    b.bit()?;
    let kind = b.get(6)?;
    let wasted = if b.bit()? == 1 { b.zeros()? as u32 + 1 } else { 0 };
    let depth = depth.checked_sub(wasted)?;
    let mut out = match kind {
        0 => vec![b.signed(depth)?; size],
        1 => (0..size).map(|_| b.signed(depth)).collect::<Option<_>>()?,
        8..=12 => {
            const FIXED: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];
            predicted(b, size, depth, FIXED[kind as usize - 8].to_vec(), 0)?
        }
        32.. => predicted(b, size, depth, vec![0; kind as usize - 31], 1)?,
        _ => return None,
    };
    if wasted > 0 {
        out.iter_mut().for_each(|s| *s <<= wasted);
    }
    Some(out)
}

/// Samples that are guessed from those before. If `own` is set the weights are
/// written after the first samples.
fn predicted(b: &mut Bits, size: usize, depth: u32, mut weights: Vec<i64>, own: u32) -> Option<Vec<i64>> {
    let order = weights.len();
    if order > size {
        return None;
    }
    let mut out = Vec::with_capacity(size);
    for _ in 0..order {
        out.push(b.signed(depth)?);
    }
    let mut shift = 0;
    if own == 1 {
        let precision = b.get(4)? as u32 + 1;
        shift = b.signed(5)?.max(0);
        for w in &mut weights {
            *w = b.signed(precision)?;
        }
    }
    // §9.2.7: what the guesses are off by.
    let (wide, all) = match b.get(2)? {
        0 => (4, 15),
        1 => (5, 31),
        _ => return None,
    };
    let parts = 1usize << b.get(4)?;
    for i in 0..parts {
        let n = (size / parts).checked_sub(if i == 0 { order } else { 0 })?;
        let k = b.get(wide)?;
        let raw = if k == all { Some(b.get(5)? as u32) } else { None };
        for _ in 0..n {
            let rest = match raw {
                Some(n) => b.signed(n)?,
                None => {
                    let v = b.zeros()? << k | b.get(k as u32)?;
                    (v >> 1) as i64 ^ -((v & 1) as i64)
                }
            };
            let guess = out.iter().rev().zip(&weights).fold(0i64, |a, (s, w)| a.wrapping_add(s.wrapping_mul(*w))) >> shift;
            out.push(guess.wrapping_add(rest));
        }
    }
    (out.len() == size).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_what_was_written_by_hand() {
        // 1 channel, 16 bits, 8 samples: weights of order 1, differences of 1.
        let mut bits = String::from("1111111111111000" /* sync */);
        bits += "0110" /* size in 8 bits */;
        bits += "1010" /* 48000 */;
        bits += "0000" /* mono */;
        bits += "1000" /* 16 bits */;
        bits += "00000000" /* number */;
        bits += "00000111" /* 8 samples */;
        bits += "00000000" /* checksum */;
        bits += "0" /* always */;
        bits += "001001" /* fixed, order 1 */;
        bits += "0" /* nothing wasted */;
        bits += "0000000001100100" /* 100 */;
        bits += "00" /* four bits */;
        bits += "0000" /* one part */;
        bits += "0000" /* no lower bits */;
        // 1 is written as 2, so as two zeros and a one.
        bits += &"001".repeat(7);
        while bits.len() % 8 != 0 {
            bits.push('0');
        }
        let bytes: Vec<u8> = bits.as_bytes().chunks(8).map(|c| c.iter().fold(0, |a, &b| a << 1 | (b - b'0'))).collect();
        let (samples, rate, channels) = frame(&bytes, &Info::default()).unwrap();
        assert_eq!((rate, channels), (48000, 1));
        assert_eq!(samples, (100..108).map(|n| n as f32 / 32768.0).collect::<Vec<_>>());
    }
}
