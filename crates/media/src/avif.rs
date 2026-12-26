//! AVIF: pictures of AV1 in the boxes of HEIF (ISO/IEC 23008-12), single ones
//! and sequences.

use crate::bits::Bytes;
use crate::mp4::{boxes, child, needed, version, Mp4};
use crate::raw::{Codes, Kind, Raw};
use crate::{av1, Broken, Item, Read};

/// A picture, and how it is turned as EXIF has it.
pub struct Still {
    pub raw: Raw,
    pub turned: u8,
}

fn brands(b: &[u8]) -> Option<&[[u8; 4]]> {
    let n = u32::from_be_bytes(b.get(..4)?.try_into().ok()?) as usize;
    let body = b.get(8..n.min(b.len())).filter(|_| b[4..8] == *b"ftyp")?;
    Some(body.as_chunks().0)
}
/// Whether a file is one of these.
pub fn is(b: &[u8]) -> bool {
    brands(b).is_some_and(|l| l.iter().enumerate().any(|(i, k)| i != 1 && matches!(k, b"avif" | b"avis")))
}
/// Whether it has a sequence of pictures.
pub fn moves(b: &[u8]) -> bool {
    brands(b).is_some_and(|l| l.iter().enumerate().any(|(i, k)| i != 1 && k == b"avis"))
}
/// Whether it has a single picture as well.
pub fn stays(b: &[u8]) -> bool {
    child(b, b"meta").is_some()
}

struct Thing {
    id: u32,
    kind: [u8; 4],
    /// Where its parts are: in the file, or in a box of their own.
    parts: Vec<(u64, u64)>,
    inside: bool,
    properties: Vec<usize>,
}
struct Meta<'a> {
    file: &'a [u8],
    idat: &'a [u8],
    first: u32,
    things: Vec<Thing>,
    properties: Vec<([u8; 4], &'a [u8])>,
    /// Kind, from, to.
    links: Vec<([u8; 4], u32, Vec<u32>)>,
}

fn meta(file: &[u8]) -> Read<Meta<'_>> {
    let b = needed(file, b"meta")?.get(4..).ok_or(Broken("cut off"))?;
    let mut h = Bytes(needed(b, b"pitm")?);
    let first = if version(&mut h)?.0 == 0 { h.u16()? as u32 } else { h.u32()? };
    let mut out = Meta { file, idat: child(b, b"idat").unwrap_or_default(), first, things: Vec::new(), properties: Vec::new(), links: Vec::new() };
    let mut l = Bytes(needed(b, b"iinf")?);
    let v = version(&mut l)?.0;
    l.skip(if v == 0 { 2 } else { 4 })?;
    boxes(l.0, |k, mut e| {
        if k == b"infe" {
            let v = version(&mut e)?.0;
            if v >= 2 {
                let id = if v == 2 { e.u16()? as u32 } else { e.u32()? };
                e.skip(2)?;
                out.things.push(Thing { id, kind: e.take(4)?.try_into().unwrap_or_default(), parts: Vec::new(), inside: false, properties: Vec::new() });
            }
        }
        Ok(())
    })?;
    let mut l = Bytes(needed(b, b"iloc")?);
    let v = version(&mut l)?.0;
    let sizes = l.u16()?;
    let size = |i: u32| (sizes >> (12 - 4 * i) & 15) as usize;
    for _ in 0..if v < 2 { l.u16()? as u32 } else { l.u32()? } {
        let id = if v < 2 { l.u16()? as u32 } else { l.u32()? };
        let how = if v > 0 { l.u16()? & 15 } else { 0 };
        l.skip(2)?;
        let base = l.uint(size(2))?;
        let mut parts = Vec::new();
        for _ in 0..l.u16()? {
            l.skip(if v > 0 { size(3) } else { 0 })?;
            parts.push((base.saturating_add(l.uint(size(0))?), l.uint(size(1))?));
        }
        if let Some(t) = out.things.iter_mut().find(|t| t.id == id) {
            (t.parts, t.inside) = (parts, how == 1);
        }
    }
    let all = needed(b, b"iprp")?;
    let mut list = Vec::new();
    let own = needed(all, b"ipco")?;
    let mut rest = Bytes(own);
    while rest.len() >= 8 {
        let n = rest.u32()? as usize;
        let kind: [u8; 4] = rest.take(4)?.try_into().unwrap_or_default();
        list.push((kind, rest.take(n.checked_sub(8).ok_or(Broken("bad box"))?)?));
    }
    out.properties = list;
    boxes(all, |k, mut l| {
        if k != b"ipma" {
            return Ok(());
        }
        let (v, flags) = version(&mut l)?;
        for _ in 0..l.u32()? {
            let id = if v < 1 { l.u16()? as u32 } else { l.u32()? };
            let mut list = Vec::new();
            for _ in 0..l.u8()? {
                let i = if flags & 1 != 0 { (l.u16()? & 0x7fff) as usize } else { (l.u8()? & 0x7f) as usize };
                list.extend(i.checked_sub(1));
            }
            if let Some(t) = out.things.iter_mut().find(|t| t.id == id) {
                t.properties.extend(list);
            }
        }
        Ok(())
    })?;
    if let Some(mut l) = child(b, b"iref").map(Bytes) {
        let wide = version(&mut l)?.0 > 0;
        boxes(l.0, |k, mut e| {
            let id = |e: &mut Bytes| Ok(if wide { e.u32()? } else { e.u16()? as u32 });
            let from = id(&mut e)?;
            let mut to = Vec::new();
            for _ in 0..e.u16()? {
                to.push(id(&mut e)?);
            }
            out.links.push((*k, from, to));
            Ok(())
        })?;
    }
    Ok(out)
}

impl Meta<'_> {
    fn thing(&self, id: u32) -> Option<&Thing> {
        self.things.iter().find(|t| t.id == id)
    }
    fn property(&self, id: u32, kind: &[u8; 4]) -> Option<&[u8]> {
        self.thing(id)?.properties.iter().filter_map(|&i| self.properties.get(i)).find(|p| p.0 == *kind).map(|p| p.1)
    }
    fn bytes(&self, t: &Thing) -> Option<Vec<u8>> {
        let from = if t.inside { self.idat } else { self.file };
        let mut out = Vec::new();
        for &(at, n) in &t.parts {
            let rest = from.get(usize::try_from(at).ok()?..)?;
            out.extend_from_slice(if n == 0 { rest } else { rest.get(..n as usize)? });
        }
        Some(out)
    }
    fn picture(&self, id: u32) -> Option<Raw> {
        let t = self.thing(id)?;
        let raw = match &t.kind {
            b"av01" => av1::one(&self.bytes(t)?)?,
            b"grid" => self.grid(id, &self.bytes(t)?)?,
            _ => return None,
        };
        Some(match self.codes(id) {
            Some((codes, full)) => Raw { full, ..raw }.with_codes(codes),
            None => raw,
        })
        .map(|r| if r.codes.matrix == 2 { Raw { weights: crate::raw::Weights::Bt601, ..r } } else { r })
    }
    /// What the file says about colours goes before what the picture says.
    fn codes(&self, id: u32) -> Option<(Codes, bool)> {
        self.thing(id)?.properties.iter().filter_map(|&i| self.properties.get(i)).filter(|p| p.0 == *b"colr").find_map(|p| nclx(p.1))
    }
    /// One picture out of several of the same size.
    fn grid(&self, id: u32, how: &[u8]) -> Option<Raw> {
        let mut h = Bytes(how);
        let flags = h.u16().ok()? & 1;
        let (rows, columns) = (h.u8().ok()? as usize + 1, h.u8().ok()? as usize + 1);
        let n = if flags == 1 { 4 } else { 2 };
        let (w, hh) = (h.uint(n).ok()? as usize, h.uint(n).ok()? as usize);
        let tiles = &self.links.iter().find(|l| l.0 == *b"dimg" && l.1 == id)?.2;
        if w == 0 || hh == 0 || w > 32768 || hh > 32768 || tiles.len() < rows * columns {
            return None;
        }
        let mut out: Option<Raw> = None;
        for (i, &tile) in tiles.iter().take(rows * columns).enumerate() {
            let t = self.picture(tile)?;
            let to = out.get_or_insert_with(|| {
                let l = planes(&t, (w, hh));
                Raw { size: (w, hh), bytes: vec![0; l.iter().map(|p| p.1 * p.2).sum()], planes: l.iter().map(|p| (p.0, p.1)).collect(), ..t.clone_head() }
            });
            if to.layout != t.layout || t.size.0 * columns < w || t.size.1 * rows < hh {
                return None;
            }
            let (x, y) = (i % columns * t.size.0, i / columns * t.size.1);
            let (from, whole) = (planes(&t, t.size), planes(to, (w, hh)));
            let start = planes(to, (x, y));
            for p in 0..from.len() {
                let (left, top) = (start[p].1, start[p].2);
                for r in 0..from[p].2.min(whole[p].2.saturating_sub(top)) {
                    let n = from[p].1.min(whole[p].1.saturating_sub(left));
                    let (a, b) = (t.planes[p].0 + r * t.planes[p].1, whole[p].0 + (top + r) * whole[p].1 + left);
                    to.bytes[b..b + n].copy_from_slice(t.bytes.get(a..a + n)?);
                }
            }
        }
        out
    }
}
/// For each plane of a picture where it begins, the bytes in a row, and rows.
fn planes(r: &Raw, (w, h): (usize, usize)) -> Vec<(usize, usize, usize)> {
    let wide = if r.layout.bits > 8 { 2 } else { 1 };
    let mut at = 0;
    let mut one = |w: usize, h: usize| {
        at += w * h;
        (at - w * h, w, h)
    };
    match r.layout.kind {
        Kind::Planar(x, y) => {
            let (cw, ch) = (w.div_ceil(1 << x) * wide, h.div_ceil(1 << y));
            vec![one(w * wide, h), one(cw, ch), one(cw, ch)]
        }
        _ => vec![one(w * 4, h)],
    }
}
fn nclx(b: &[u8]) -> Option<(Codes, bool)> {
    let b = b.strip_prefix(b"nclx")?;
    Some((Codes { primaries: *b.get(1)?, transfer: *b.get(3)?, matrix: *b.get(5)? }, b.get(6)? >> 7 == 1))
}
/// Adds a plane that says how much of the picture is there.
fn with_alpha(mut raw: Raw, a: &Raw) -> Raw {
    if a.size != raw.size || a.layout.is_rgb() {
        return raw;
    }
    let (w, h) = raw.size;
    let (from, wide) = (a.layout.bits, if a.layout.bits > 8 { 2 } else { 1 });
    let to = if raw.layout.is_rgb() { 8 } else { raw.layout.bits };
    let top = (1u32 << from) - 1;
    let (least, range) = if a.full { (0, top) } else { (16 << (from - 8), 219 << (from - 8)) };
    let most = (1u32 << to) - 1;
    let values = (0..h).flat_map(|y| (0..w).map(move |x| a.planes[0].0 + y * a.planes[0].1 + x * wide)).map(|at| {
        let v = if wide == 1 { a.bytes[at] as u32 } else { u16::from_le_bytes([a.bytes[at], a.bytes[at + 1]]) as u32 };
        (((v.saturating_sub(least)) * most + range / 2) / range).min(most) as u16
    });
    if raw.layout.is_rgb() {
        let l: Vec<u16> = values.collect();
        raw.bytes.chunks_exact_mut(4).zip(l).for_each(|(p, a)| p[3] = a as u8);
    } else {
        let at = raw.bytes.len();
        raw.planes.push((at, w * if to > 8 { 2 } else { 1 }));
        if to > 8 {
            raw.bytes.extend(values.flat_map(u16::to_le_bytes));
        } else {
            raw.bytes.extend(values.map(|v| v as u8));
        }
    }
    raw.layout.alpha = true;
    raw
}

/// The single picture of a file.
pub fn still(b: &[u8]) -> Option<Still> {
    let m = meta(b).ok()?;
    let mut raw = m.picture(m.first)?;
    let alpha = m.links.iter().filter(|l| l.0 == *b"auxl" && l.2.contains(&m.first)).find_map(|l| {
        let kind = m.property(l.1, b"auxC")?;
        kind.get(4..)?.starts_with(b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha\0").then(|| m.picture(l.1))?
    });
    if let Some(a) = &alpha {
        raw = with_alpha(raw, a);
    }
    let angle = m.property(m.first, b"irot").and_then(|p| p.first()).map_or(0, |a| a & 3) as usize;
    let turned = match m.property(m.first, b"imir").and_then(|p| p.first()).map(|a| a & 1) {
        None => [1, 8, 3, 6][angle],
        Some(0) => [4, 5, 2, 7][angle],
        _ => [2, 7, 4, 5][angle],
    };
    Some(Still { raw, turned })
}

/// The pictures of a sequence with how many milliseconds each stays, and how
/// often they are repeated, if not for ever.
#[allow(clippy::type_complexity)]
pub fn sequence(b: &[u8]) -> Option<(Vec<(Raw, f64)>, Option<u32>)> {
    let mut file = Mp4::new();
    let mut items = Vec::new();
    file.push(b, &mut items).ok()?;
    let packets: Vec<_> = items.into_iter().filter_map(|i| if let Item::Packet(p) = i { Some(p) } else { None }).collect();
    let first = packets.first()?.track.clone();
    let of = |n: u32| packets.iter().filter(move |p| p.track.id == n);
    let read = |n: u32| {
        let track = &of(n).next()?.track;
        let mut d = av1::Decoder::new(track, true)?;
        d.raw = true;
        let mut out = Vec::new();
        for p in of(n) {
            if !d.push(p, &mut out) {
                break;
            }
        }
        out.extend(d.drain());
        Some(out.into_iter().filter_map(|m| if let crate::Decoded::Raw { raw, .. } = m { Some(raw) } else { None }).collect::<Vec<_>>())
    };
    let pictures = read(first.id)?;
    // The other track of pictures is the alpha of the first.
    let alpha = packets.iter().find(|p| p.track.id != first.id && p.track.is_video()).and_then(|p| read(p.track.id)).unwrap_or_default();
    let mut alpha = alpha.into_iter();
    let l: Vec<_> = pictures.into_iter().zip(of(first.id)).map(|(raw, p)| (match alpha.next() { Some(a) => with_alpha(raw, &a), None => raw }, p.duration * 1000.0)).collect();
    if l.is_empty() {
        return None;
    }
    // An edit list says whether it goes on: bit 0 of its flags.
    let trak = child(child(b, b"moov")?, b"trak")?;
    let again = child(trak, b"edts").and_then(|e| child(e, b"elst")).is_none_or(|l| l.get(3).is_some_and(|f| f & 1 == 1));
    let whole = l.iter().map(|p| p.1).sum::<f64>();
    let rounds = if !again { Some(0) } else { track_time(b, trak).filter(|t| *t > 0.0 && whole > 0.0).map(|t| ((t * 1000.0 / whole).round() as u32).max(1) - 1) };
    Some((l, rounds))
}
/// For how many seconds a track is shown, if that is known.
fn track_time(b: &[u8], trak: &[u8]) -> Option<f64> {
    let mut h = Bytes(child(child(b, b"moov")?, b"mvhd")?);
    let long = version(&mut h).ok()?.0 == 1;
    h.skip(if long { 16 } else { 8 }).ok()?;
    let scale = h.u32().ok()?;
    let mut h = Bytes(child(trak, b"tkhd")?);
    let long = version(&mut h).ok()?.0 == 1;
    h.skip(if long { 24 } else { 16 }).ok()?;
    let n = h.either(long).ok()?;
    let ever = n == if long { u64::MAX } else { u32::MAX as u64 };
    (!ever && scale > 0).then(|| n as f64 / scale as f64)
}
