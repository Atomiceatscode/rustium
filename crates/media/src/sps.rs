//! The sequence parameter sets of H.264 (ITU-T H.264 §7.3.2.1.1 and §E.1.1):
//! what they say about colours, and how that and the size are changed.

use crate::bits::Bits;
use crate::raw::Codes;

/// Where things are in a set without what only avoids start codes, in bits.
struct Places {
    /// The flag that numbers may be left out, since pictures were.
    gaps: usize,
    /// The flag about parts that are cut off, and what is behind that.
    crop: usize,
    behind: usize,
    cut: [u32; 4],
    /// The flag about colours, if there is any of that kind, and the end.
    signal: Option<(usize, usize)>,
    colours: Option<(Codes, bool)>,
}

fn plain(set: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(set.len());
    for (i, &b) in set.iter().enumerate() {
        if !(b == 3 && i > 1 && set[i - 2..i] == [0, 0]) {
            out.push(b);
        }
    }
    out
}
struct Reader<'a>(Bits<'a>, usize);
impl Reader<'_> {
    fn get(&mut self, n: usize) -> Option<u32> {
        self.1 += n;
        self.0.get(n).ok()
    }
    fn ue(&mut self) -> Option<u32> {
        let mut n = 0;
        while self.get(1)? == 0 {
            n += 1;
            if n > 31 {
                return None;
            }
        }
        Some((1u32 << n) - 1 + self.get(n)?)
    }
}
fn places(b: &[u8]) -> Option<Places> {
    let mut b = Reader(Bits::new(b), 0);
    b.get(8)?;
    let profile = b.get(8)?;
    b.get(16)?;
    b.ue()?;
    if matches!(profile, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128) {
        if b.ue()? == 3 {
            b.get(1)?;
        }
        b.ue()?;
        b.ue()?;
        b.get(1)?;
        if b.get(1)? == 1 {
            return None;
        }
    }
    b.ue()?;
    match b.ue()? {
        0 => drop(b.ue()?),
        1 => {
            b.get(1)?;
            b.ue()?;
            b.ue()?;
            for _ in 0..b.ue()?.min(255) {
                b.ue()?;
            }
        }
        _ => {}
    }
    b.ue()?;
    let gaps = b.1;
    b.get(1)?;
    b.ue()?;
    b.ue()?;
    if b.get(1)? == 0 {
        b.get(1)?;
    }
    b.get(1)?;
    let crop = b.1;
    let mut cut = [0; 4];
    if b.get(1)? == 1 {
        for v in &mut cut {
            *v = b.ue()?;
        }
    }
    let behind = b.1;
    let mut out = Places { gaps, crop, behind, cut, signal: None, colours: None };
    if b.get(1)? == 0 {
        return Some(out);
    }
    if b.get(1)? == 1 && b.get(8)? == 255 {
        b.get(32)?;
    }
    if b.get(1)? == 1 {
        b.get(1)?;
    }
    let at = b.1;
    if b.get(1)? == 1 {
        b.get(3)?;
        let full = b.get(1)? == 1;
        let mut codes = Codes::default();
        if b.get(1)? == 1 {
            let mut one = || b.get(8).map(|v| v as u8);
            codes = Codes { primaries: one()?, transfer: one()?, matrix: one()? };
        }
        out.colours = Some((codes, full));
    }
    out.signal = Some((at, b.1));
    Some(out)
}

/// What the set in a configuration or a piece says about colours, and whether
/// all values are used.
pub fn colours(config: &[u8], data: &[u8]) -> Option<(Codes, bool)> {
    let set = if config.is_empty() {
        let at = data.windows(4).position(|w| w[..3] == [0, 0, 1] && w[3] & 31 == 7)?;
        let rest = &data[at + 3..];
        &rest[..rest.len().min(256)]
    } else {
        let n = u16::from_be_bytes([*config.get(6)?, *config.get(7)?]) as usize;
        config.get(8..8 + n)?
    };
    places(&plain(set))?.colours
}

#[derive(Default)]
struct Writer(Vec<bool>);
impl Writer {
    fn put(&mut self, v: u32, n: usize) {
        self.0.extend((0..n).rev().map(|i| v >> i & 1 == 1));
    }
    fn ue(&mut self, v: u32) {
        let n = (v + 1).ilog2() as usize;
        self.put(0, n);
        self.put(v + 1, n + 1);
    }
}

/// Gives a set other colours, and cuts off so many pixels at the right and at
/// the bottom. With `gaps` pictures may be missing.
fn changed(set: &[u8], codes: Codes, (right, bottom): (u32, u32), gaps: bool) -> Option<Vec<u8>> {
    let b = plain(set);
    let p = places(&b)?;
    let bit = |i: usize| b[i / 8] >> (7 - i % 8) & 1 == 1;
    // The last bit that is set ends it.
    let end = (0..b.len() * 8).rev().find(|&i| bit(i))?;
    let mut w = Writer::default();
    w.0.extend((0..p.crop).map(|i| bit(i) || gaps && i == p.gaps));
    let cut = [p.cut[0], p.cut[1] + right / 2, p.cut[2], p.cut[3] + bottom / 2];
    w.put((cut != [0; 4]) as u32, 1);
    if cut != [0; 4] {
        cut.iter().for_each(|&v| w.ue(v));
    }
    w.put(1, 1);
    match p.signal {
        Some((at, _)) => w.0.extend((p.behind + 1..at).map(bit)),
        None => w.put(0, 2),
    }
    // Of no known kind of television, with not all values used.
    w.put(0b1_101_0_1, 6);
    for v in [codes.primaries, codes.transfer, codes.matrix] {
        w.put(v as u32, 8);
    }
    match p.signal {
        Some((_, at)) => w.0.extend((at..end).map(bit)),
        None => w.put(0, 6),
    }
    w.put(1, 1);
    let mut out: Vec<u8> = Vec::new();
    for c in w.0.chunks(8) {
        let v = c.iter().enumerate().fold(0, |a, (i, &b)| a | (b as u8) << (7 - i));
        if v <= 3 && out.ends_with(&[0, 0]) {
            out.push(3);
        }
        out.push(v);
    }
    Some(out)
}
/// Does that to all sets among pieces with start codes.
pub fn change(data: Vec<u8>, codes: Codes, cut: (u32, u32), gaps: bool) -> Vec<u8> {
    let starts: Vec<usize> = data.windows(3).enumerate().filter(|(_, w)| *w == [0, 0, 1]).map(|(i, _)| i + 3).collect();
    let Some(at) = starts.iter().position(|&i| data.get(i).is_some_and(|b| b & 31 == 7)) else { return data };
    let from = starts[at];
    let mut to = starts.get(at + 1).map_or(data.len(), |n| n - 3);
    while to > from && data[to - 1] == 0 {
        to -= 1;
    }
    match changed(&data[from..to], codes, cut, gaps) {
        Some(set) => [&data[..from], &set, &data[to..]].concat(),
        None => data,
    }
}
