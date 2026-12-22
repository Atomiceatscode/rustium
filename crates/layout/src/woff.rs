//! Web font containers: WOFF 1.0 and WOFF 2.0 (W3C Recommendations). Both are
//! unpacked into the plain OpenType form the shaper reads.

use std::io::Read;

/// Fonts larger than this once unpacked are rejected.
const MAX_SIZE: usize = 64 << 20;

struct Reader<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Reader<'a> {
    fn new(d: &'a [u8]) -> Self {
        Reader { d, p: 0 }
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.d.get(self.p..self.p.checked_add(n)?)?;
        self.p += n;
        Some(s)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }
    fn i16(&mut self) -> Option<i16> {
        self.u16().map(|v| v as i16)
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    /// WOFF2 `UIntBase128`.
    fn base128(&mut self) -> Option<u32> {
        let mut v = 0u32;
        for i in 0..5 {
            let b = self.u8()?;
            if (i == 0 && b == 0x80) || v & 0xfe00_0000 != 0 {
                return None;
            }
            v = v << 7 | (b & 0x7f) as u32;
            if b & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }
    /// WOFF2 `255UInt16`.
    fn short(&mut self) -> Option<u16> {
        Some(match self.u8()? {
            253 => self.u16()?,
            254 => self.u8()? as u16 + 506,
            255 => self.u8()? as u16 + 253,
            b => b as u16,
        })
    }
}

/// Turns font data in any supported container into an OpenType font.
pub fn unpack(d: &[u8]) -> Option<Vec<u8>> {
    match d.get(..4)? {
        b"wOFF" => woff1(d),
        b"wOF2" => woff2(d),
        b"\0\x01\0\0" | b"OTTO" | b"true" | b"ttcf" => Some(d.to_vec()),
        _ => None,
    }
}

/// Assembles tables into a font file.
fn build(flavor: u32, mut tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    tables.sort_by_key(|t| t.0);
    let n = tables.len() as u16;
    let log = 15 - n.max(1).leading_zeros() as u16;
    let mut out = flavor.to_be_bytes().to_vec();
    for v in [n, 16 << log, log, n.wrapping_mul(16).wrapping_sub(16 << log)] {
        out.extend(v.to_be_bytes());
    }
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in &tables {
        out.extend(tag);
        // Readers here do not verify checksums.
        for v in [0, offset as u32, data.len() as u32] {
            out.extend(v.to_be_bytes());
        }
        offset += data.len().next_multiple_of(4);
    }
    for (_, data) in tables {
        out.extend(&data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

fn woff1(d: &[u8]) -> Option<Vec<u8>> {
    let mut r = Reader::new(d);
    r.take(4)?;
    let flavor = r.u32()?;
    r.u32()?;
    let n = r.u16()?;
    r.take(30)?;
    let mut tables = Vec::new();
    let mut total = 0;
    for _ in 0..n {
        let tag: [u8; 4] = r.take(4)?.try_into().ok()?;
        let (offset, packed, size) = (r.u32()? as usize, r.u32()? as usize, r.u32()? as usize);
        r.u32()?;
        total += size;
        let src = d.get(offset..offset.checked_add(packed)?)?;
        if total > MAX_SIZE {
            return None;
        }
        let data = if packed < size {
            let mut v = Vec::with_capacity(size);
            flate2::read::ZlibDecoder::new(src).take(size as u64).read_to_end(&mut v).ok()?;
            v
        } else {
            src.to_vec()
        };
        (data.len() == size).then_some(())?;
        tables.push((tag, data));
    }
    Some(build(flavor, tables))
}

const KNOWN_TAGS: &[u8; 63 * 4] = b"cmapheadhheahmtxmaxpnameOS/2postcvt fpgmglyflocaprepCFF VORGEBDTEBLCgasphdmxkern\
LTSHPCLTVDMXvheavmtxBASEGDEFGPOSGSUBEBSCJSTFMATHCBDTCBLCCOLRCPALSVG sbixacntavarbdatblocbslncvarfdscfeatfmtxfvargvar\
hstyjustlcarmortmorxopbdproptrakZapfSilfGlatGlocFeatSill";

struct Entry {
    tag: [u8; 4],
    transformed: bool,
    /// Size of the stored form of the table.
    size: usize,
}

fn woff2(d: &[u8]) -> Option<Vec<u8>> {
    let mut r = Reader::new(d);
    r.take(4)?;
    let flavor = r.u32()?;
    if flavor == u32::from_be_bytes(*b"ttcf") {
        return None;
    }
    r.u32()?;
    let n = r.u16()?;
    r.take(6)?;
    let packed = r.u32()? as usize;
    r.take(24)?;
    let mut entries = Vec::new();
    for _ in 0..n {
        let flags = r.u8()?;
        let tag: [u8; 4] = match (flags & 0x3f) as usize {
            63 => r.take(4)?.try_into().ok()?,
            i => KNOWN_TAGS[i * 4..i * 4 + 4].try_into().ok()?,
        };
        let version = flags >> 6;
        // For glyf and loca the null transform is version 3, not 0.
        let transformed = if matches!(&tag, b"glyf" | b"loca") { version != 3 } else { version != 0 };
        let original = r.base128()? as usize;
        let size = if transformed { r.base128()? as usize } else { original };
        entries.push(Entry { tag, transformed, size });
    }
    let total: usize = entries.iter().map(|e| e.size).sum();
    if total > MAX_SIZE {
        return None;
    }
    let mut data = Vec::with_capacity(total);
    brotli::Decompressor::new(r.take(packed)?, 4096).take(total as u64).read_to_end(&mut data).ok()?;
    (data.len() == total).then_some(())?;

    let mut stored = Reader::new(&data);
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    let mut glyphs = None;
    let mut metrics = None;
    for e in &entries {
        let body = stored.take(e.size)?;
        match (&e.tag, e.transformed) {
            (b"glyf", true) => glyphs = Some(decode_glyphs(body)?),
            // Rebuilt together with glyf.
            (b"loca", true) => {}
            (b"hmtx", true) => metrics = Some(body),
            (_, true) => return None,
            _ => tables.push((e.tag, body.to_vec())),
        }
    }
    if let Some(body) = metrics {
        let hhea = &tables.iter().find(|t| &t.0 == b"hhea")?.1;
        let long = u16::from_be_bytes([*hhea.get(34)?, *hhea.get(35)?]) as usize;
        tables.push((*b"hmtx", decode_metrics(body, long, &glyphs.as_ref()?.x_mins)?));
    }
    if let Some(g) = glyphs {
        tables.push((*b"glyf", g.glyf));
        tables.push((*b"loca", g.loca));
        // The offsets below are always written in the long format.
        let head = &mut tables.iter_mut().find(|t| &t.0 == b"head")?.1;
        head.get_mut(50..52)?.copy_from_slice(&[0, 1]);
    }
    Some(build(flavor, tables))
}

struct Glyphs {
    glyf: Vec<u8>,
    loca: Vec<u8>,
    x_mins: Vec<i16>,
}

/// Reverses the glyf table transform (WOFF2 §5.1).
fn decode_glyphs(d: &[u8]) -> Option<Glyphs> {
    let mut r = Reader::new(d);
    r.u16()?;
    r.u16()?;
    let n = r.u16()? as usize;
    r.u16()?;
    let mut sizes = [0usize; 7];
    for s in &mut sizes {
        *s = r.u32()? as usize;
    }
    let mut stream = |i: usize| r.take(sizes[i]).map(Reader::new);
    let (mut contours, mut points, mut flags, mut coords) = (stream(0)?, stream(1)?, stream(2)?, stream(3)?);
    let (mut composites, mut boxes, mut code) = (stream(4)?, stream(5)?, stream(6)?);
    let has_box = boxes.take(n.div_ceil(32) * 4)?;

    let mut g = Glyphs { glyf: Vec::new(), loca: Vec::with_capacity(4 * n + 4), x_mins: Vec::with_capacity(n) };
    for i in 0..n {
        g.loca.extend((g.glyf.len() as u32).to_be_bytes());
        let count = contours.i16()?;
        let explicit = has_box[i / 8] & (0x80 >> (i % 8)) != 0;
        if count == 0 {
            g.x_mins.push(0);
            continue;
        }
        let bbox = if explicit { Some([boxes.i16()?, boxes.i16()?, boxes.i16()?, boxes.i16()?]) } else { None };
        if count < 0 {
            let bbox = bbox?;
            g.x_mins.push(bbox[0]);
            g.glyf.extend((-1i16).to_be_bytes());
            bbox.iter().for_each(|v| g.glyf.extend(v.to_be_bytes()));
            let mut has_code = false;
            loop {
                let start = composites.p;
                let f = composites.u16()?;
                composites.u16()?;
                let args = if f & 1 != 0 { 4 } else { 2 };
                let scale = if f & 0x08 != 0 {
                    2
                } else if f & 0x40 != 0 {
                    4
                } else if f & 0x80 != 0 {
                    8
                } else {
                    0
                };
                composites.take(args + scale)?;
                g.glyf.extend(&composites.d[start..composites.p]);
                has_code |= f & 0x100 != 0;
                if f & 0x20 == 0 {
                    break;
                }
            }
            if has_code {
                let len = coords.short()?;
                g.glyf.extend(len.to_be_bytes());
                g.glyf.extend(code.take(len as usize)?);
            }
        } else {
            let mut ends = Vec::with_capacity(count as usize);
            let mut total = 0usize;
            for _ in 0..count {
                total += points.short()? as usize;
                ends.push(total.checked_sub(1)? as u16);
            }
            let (mut x, mut y) = (0i32, 0i32);
            let mut deltas = Vec::with_capacity(total);
            let mut found = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
            for _ in 0..total {
                let f = flags.u8()?;
                let (dx, dy) = triplet(f & 0x7f, &mut coords)?;
                (x, y) = (x + dx, y + dy);
                found = [found[0].min(x), found[1].min(y), found[2].max(x), found[3].max(y)];
                deltas.push((f & 0x80 == 0, dx as i16, dy as i16));
            }
            let len = coords.short()?;
            let program = code.take(len as usize)?;
            let bbox = bbox.unwrap_or(if total == 0 { [0; 4] } else { found.map(|v| v as i16) });
            g.x_mins.push(bbox[0]);
            g.glyf.extend(count.to_be_bytes());
            bbox.iter().for_each(|v| g.glyf.extend(v.to_be_bytes()));
            ends.iter().for_each(|v| g.glyf.extend(v.to_be_bytes()));
            g.glyf.extend(len.to_be_bytes());
            g.glyf.extend(program);
            // Every coordinate is written in the plain two-byte form.
            g.glyf.extend(deltas.iter().map(|p| p.0 as u8));
            deltas.iter().for_each(|p| g.glyf.extend(p.1.to_be_bytes()));
            deltas.iter().for_each(|p| g.glyf.extend(p.2.to_be_bytes()));
        }
        g.glyf.resize(g.glyf.len().next_multiple_of(4), 0);
        if g.glyf.len() > MAX_SIZE {
            return None;
        }
    }
    g.loca.extend((g.glyf.len() as u32).to_be_bytes());
    Some(g)
}

/// Decodes one point's coordinate deltas (WOFF2 §5.2).
fn triplet(f: u8, r: &mut Reader) -> Option<(i32, i32)> {
    let sign = |f: u8, v: i32| if f & 1 != 0 { v } else { -v };
    let f32 = f as i32;
    let mut b = || r.u8().map(|v| v as i32);
    Some(match f {
        0..=9 => (0, sign(f, ((f32 & 14) << 7) + b()?)),
        10..=19 => (sign(f, (((f32 - 10) & 14) << 7) + b()?), 0),
        20..=83 => {
            let (b0, b1) = (f32 - 20, b()?);
            (sign(f, 1 + (b0 & 0x30) + (b1 >> 4)), sign(f >> 1, 1 + ((b0 & 0x0c) << 2) + (b1 & 0x0f)))
        }
        84..=119 => {
            let b0 = f32 - 84;
            (sign(f, 1 + ((b0 / 12) << 8) + b()?), sign(f >> 1, 1 + (((b0 % 12) >> 2) << 8) + b()?))
        }
        120..=123 => {
            let (b0, b1, b2) = (b()?, b()?, b()?);
            (sign(f, (b0 << 4) + (b1 >> 4)), sign(f >> 1, ((b1 & 0x0f) << 8) + b2))
        }
        _ => {
            let (b0, b1, b2, b3) = (b()?, b()?, b()?, b()?);
            (sign(f, (b0 << 8) + b1), sign(f >> 1, (b2 << 8) + b3))
        }
    })
}

/// Reverses the hmtx transform, which drops side bearings equal to the
/// glyph's left edge (WOFF2 §5.4).
fn decode_metrics(d: &[u8], long: usize, x_mins: &[i16]) -> Option<Vec<u8>> {
    let mut r = Reader::new(d);
    let flags = r.u8()?;
    let advances = r.take(2 * long)?;
    let mut bearings = Vec::with_capacity(x_mins.len());
    for (i, x) in x_mins.iter().enumerate() {
        let omitted = flags & if i < long { 1 } else { 2 } != 0;
        bearings.push(if omitted { *x } else { r.i16()? });
    }
    let mut out = Vec::new();
    for (i, b) in bearings.iter().enumerate() {
        if i < long {
            out.extend(&advances[2 * i..2 * i + 2]);
        }
        out.extend(b.to_be_bytes());
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variable_length_numbers() {
        assert_eq!(Reader::new(&[0x3f]).base128(), Some(63));
        assert_eq!(Reader::new(&[0x81, 0x00]).base128(), Some(128));
        assert_eq!(Reader::new(&[0x80, 0x01]).base128(), None);
        assert_eq!(Reader::new(&[252]).short(), Some(252));
        // The specification's three encodings of 506.
        for d in [&[255, 253][..], &[254, 0], &[253, 1, 250]] {
            assert_eq!(Reader::new(d).short(), Some(506));
        }
    }

    #[test]
    fn rejects_damaged_fonts() {
        assert_eq!(unpack(b"wOF2\0\x01\0\0"), None);
        assert_eq!(unpack(b"wOFF"), None);
        assert_eq!(unpack(b"<html>"), None);
    }
}
