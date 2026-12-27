//! MP4 files (ISO/IEC 14496-12 and -14), whole ones and those in fragments.

use crate::bits::{aac_shape, Bytes, Tail};
use crate::lock::{Guard, Lock};
use crate::{Broken, Codec, Item, Packet, Read, Shape, Track};
use std::collections::VecDeque;
use std::sync::Arc;

pub struct Mp4 {
    file: Tail,
    /// Where the next box begins.
    at: u64,
    streams: Vec<Stream>,
    /// Samples whose bytes are still to come, by their place in the file.
    waiting: VecDeque<Sample>,
    started: bool,
    /// Whether boxes that nobody knows are an error.
    pub strict: bool,
}
/// All that can be outside of others.
const KNOWN: [&[u8; 4]; 18] = [
    b"ftyp", b"styp", b"moov", b"moof", b"mdat", b"sidx", b"ssix", b"free", b"skip", b"wide", b"uuid", b"udta", b"meta", b"mfra", b"pdin",
    b"prft", b"emsg", b"bloc",
];

struct Stream {
    track: Arc<Track>,
    /// The ways in which its samples are coded and encrypted.
    entries: Vec<Entry>,
    /// Those for groups of samples (`seig`).
    groups: Vec<Arc<Guard>>,
    scale: f64,
    /// Seconds by which an edit list moves the stream.
    shift: f64,
    /// Defaults for fragments: duration, size, flags and the kind of entry.
    defaults: (u32, u32, u32, u32),
    /// Where the next fragment begins if it does not say.
    next: u64,
}

#[derive(Clone)]
struct Entry {
    track: Arc<Track>,
    guard: Option<Arc<Guard>>,
}
/// What tells how a sample is encrypted.
#[derive(Clone)]
enum Secret {
    None,
    Known(Lock),
    /// It is elsewhere in the file: where, and how long it is.
    At(Arc<Guard>, u64, u8),
}

struct Sample {
    stream: usize,
    /// Which entry it goes by.
    entry: usize,
    secret: Secret,
    offset: u64,
    size: u32,
    dts: u64,
    /// By how much it is shown later than decoded.
    later: i64,
    duration: u32,
    key: bool,
}

/// More samples than this in one file are a mistake or an attack.
const MAX_SAMPLES: usize = 20_000_000;
/// No box that has to be read as a whole is larger.
const MAX_BOX: u64 = 256 << 20;

/// Goes through the boxes inside another one.
pub fn boxes(b: &[u8], mut f: impl FnMut(&[u8; 4], Bytes) -> Read<()>) -> Read<()> {
    let mut b = Bytes(b);
    while b.len() >= 8 {
        let mut size = b.u32()? as u64;
        let kind: [u8; 4] = b.take(4)?.try_into().unwrap_or_default();
        let mut head = 8;
        if size == 1 {
            size = b.u64()?;
            head = 16;
        }
        let n = if size == 0 { b.len() } else { size.checked_sub(head).ok_or(Broken("bad box"))? as usize };
        // Some writers leave the last box short.
        let body = b.take(n.min(b.len()))?;
        f(&kind, Bytes(body))?;
    }
    Ok(())
}
pub fn child<'a>(b: &'a [u8], want: &[u8; 4]) -> Option<&'a [u8]> {
    let mut found = None;
    let start = b.as_ptr() as usize;
    let _ = boxes(b, |k, body| {
        if k == want && found.is_none() {
            let at = body.0.as_ptr() as usize - start;
            found = Some(at..at + body.0.len());
        }
        Ok(())
    });
    b.get(found?)
}
pub fn needed<'a>(b: &'a [u8], want: &[u8; 4]) -> Read<&'a [u8]> {
    child(b, want).ok_or(Broken("a box is missing"))
}
/// The version of a box and its flags.
pub fn version(b: &mut Bytes) -> Read<(u8, u32)> {
    let v = b.u32()?;
    Ok(((v >> 24) as u8, v & 0xff_ffff))
}

impl Mp4 {
    pub fn new() -> Mp4 {
        Mp4 { file: Tail::default(), at: 0, streams: Vec::new(), waiting: VecDeque::new(), started: false, strict: false }
    }

    pub fn reset(&mut self) {
        self.file.clear();
        self.at = 0;
        self.waiting.clear();
    }

    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Item>) -> Read<()> {
        self.file.push(bytes);
        let r = self.read_boxes(out);
        self.emit(out);
        r
    }

    /// Whether a fragment has begun, but not all of its samples are there.
    pub fn is_within(&self) -> bool {
        !self.waiting.is_empty() || self.at > self.file.end() || self.file.from(self.at).get(4..8) == Some(b"moof")
    }

    fn read_boxes(&mut self, out: &mut Vec<Item>) -> Read<()> {
        loop {
            let mut head = Bytes(self.file.from(self.at));
            if self.at >= self.file.end() || head.len() < 8 {
                return Ok(());
            }
            let mut size = head.u32()? as u64;
            let kind: [u8; 4] = head.take(4)?.try_into().unwrap_or_default();
            if self.strict && !KNOWN.contains(&&kind) {
                return Err(Broken("unknown box"));
            }
            let mut skip = 8;
            if size == 1 {
                if head.len() < 8 {
                    return Ok(());
                }
                size = head.u64()?;
                skip = 16;
            }
            if size == 0 {
                size = u64::MAX - self.at;
            }
            if size < skip {
                return Err(Broken("bad box"));
            }
            if matches!(&kind, b"moov" | b"moof") {
                if size > MAX_BOX {
                    return Err(Broken("a box is too large"));
                }
                let Some(body) = self.file.get(self.at + skip, (size - skip) as usize) else { return Ok(()) };
                let body = body.to_vec();
                if &kind == b"moov" {
                    self.movie(&body, out)?;
                } else {
                    out.extend(secrets(&body));
                    self.fragment(&body, self.at, skip)?;
                }
            }
            self.at = self.at.saturating_add(size);
            self.emit(out);
        }
    }

    /// Hands out the samples that are there, and drops what is not needed.
    fn emit(&mut self, out: &mut Vec<Item>) {
        while let Some(s) = self.waiting.front() {
            let bytes = self.file.get(s.offset, s.size as usize);
            if bytes.is_none() && s.offset >= self.file.start {
                break;
            }
            let lock = match &s.secret {
                Secret::None => Some(None),
                Secret::Known(l) => Some(Some(l.clone())),
                Secret::At(g, at, n) => match self.file.get(*at, *n as usize) {
                    None if *at >= self.file.start => break,
                    b => b.and_then(|b| g.sample(&mut Bytes(b), *n as usize > g.iv_size).ok()).map(Some),
                },
            };
            if let (Some(b), Some(lock)) = (bytes, lock) {
                let t = &self.streams[s.stream];
                let dts = s.dts as f64 / t.scale + t.shift;
                out.push(Item::Packet(Packet {
                    track: t.entries.get(s.entry).map_or(&t.track, |e| &e.track).clone(),
                    dts,
                    pts: dts + s.later as f64 / t.scale,
                    duration: s.duration as f64 / t.scale,
                    key: s.key,
                    alpha: None,
                    lock,
                    data: b.into(),
                }));
            }
            self.waiting.pop_front();
        }
        // Without an index, all of it may be needed later.
        if self.started {
            self.file.drop_before(self.waiting.front().map_or(self.at, |s| match &s.secret {
                Secret::At(_, at, _) => s.offset.min(*at).min(self.at),
                _ => s.offset.min(self.at),
            }));
        }
    }

    fn queue(&mut self, mut new: Vec<Sample>) -> Read<()> {
        if self.waiting.len() + new.len() > MAX_SAMPLES {
            return Err(Broken("too many samples"));
        }
        new.sort_by_key(|s| s.offset);
        self.waiting.extend(new);
        Ok(())
    }

    fn movie(&mut self, b: &[u8], out: &mut Vec<Item>) -> Read<()> {
        let mut head = Bytes(needed(b, b"mvhd")?);
        let long = version(&mut head)?.0 == 1;
        head.skip(if long { 16 } else { 8 })?;
        let scale = head.u32()?.max(1) as f64;
        let length = head.either(long)?;
        let unknown = length == 0 || length == if long { u64::MAX } else { u32::MAX as u64 };
        let mut duration = (!unknown).then_some(length as f64 / scale);
        let old = std::mem::take(&mut self.streams);
        let mut samples = Vec::new();
        boxes(b, |kind, body| {
            if kind == b"trak" {
                // One odd track does not spoil the others.
                if let Ok(Some((s, mut list))) = stream(body.0, scale, self.streams.len()) {
                    samples.append(&mut list);
                    self.streams.push(s);
                }
            }
            Ok(())
        })?;
        for s in &mut self.streams {
            // Those that stay the same are told apart from changes this way.
            let known = old.iter().flat_map(|o| &o.entries).map(|e| &e.track);
            let known: Vec<&Arc<Track>> = known.collect();
            for t in s.entries.iter_mut().map(|e| &mut e.track).chain([&mut s.track]) {
                if let Some(o) = known.iter().find(|o| **o == t) {
                    *t = (*o).clone();
                }
            }
        }
        if let Some(mvex) = child(b, b"mvex") {
            if let Some(mut h) = child(mvex, b"mehd").map(Bytes) {
                let long = version(&mut h)?.0 == 1;
                duration = Some(h.either(long)? as f64 / scale).filter(|d| *d > 0.0).or(duration);
            }
            boxes(mvex, |kind, mut t| {
                if kind == b"trex" {
                    version(&mut t)?;
                    let id = t.u32()?;
                    let entry = t.u32()?;
                    let d = (t.u32()?, t.u32()?, t.u32()?, entry);
                    self.streams.iter_mut().filter(|s| s.track.id == id).for_each(|s| s.defaults = d);
                }
                Ok(())
            })?;
        }
        if self.streams.is_empty() {
            return Err(Broken("no stream that can be played"));
        }
        self.started = true;
        out.push(Item::Start { tracks: self.streams.iter().map(|s| s.track.clone()).collect(), duration });
        out.extend(secrets(b));
        self.queue(samples)
    }

    /// A `moof` box that begins at a position, `head` bytes before `b`.
    fn fragment(&mut self, b: &[u8], start: u64, head: u64) -> Read<()> {
        if !self.started {
            return Err(Broken("a fragment without its beginning"));
        }
        let mut samples = Vec::new();
        // Data follows that of the track before unless told otherwise.
        let mut end = start;
        let streams = &mut self.streams;
        boxes(b, |kind, body| {
            if kind != b"traf" {
                return Ok(());
            }
            let mut h = Bytes(needed(body.0, b"tfhd")?);
            let (_, flags) = version(&mut h)?;
            let id = h.u32()?;
            let Some((i, s)) = streams.iter_mut().enumerate().find(|(_, s)| s.track.id == id) else { return Ok(()) };
            let base = if flags & 1 != 0 { h.u64()? } else if flags & 0x20000 != 0 { start } else { end };
            let mut d = s.defaults;
            for (bit, v) in [(2, &mut d.3), (8, &mut d.0), (0x10, &mut d.1), (0x20, &mut d.2)] {
                if flags & bit != 0 {
                    *v = h.u32()?;
                }
            }
            if let Some(mut t) = child(body.0, b"tfdt").map(Bytes) {
                let long = version(&mut t)?.0 == 1;
                s.next = t.either(long)?;
            }
            let first = samples.len();
            let mut at = base;
            boxes(body.0, |kind, mut r| {
                if kind != b"trun" {
                    return Ok(());
                }
                let (_, flags) = version(&mut r)?;
                let count = r.u32()?;
                if flags & 1 != 0 {
                    at = base.wrapping_add_signed(r.u32()? as i32 as i64);
                }
                let mut first = if flags & 4 != 0 { Some(r.u32()?) } else { None };
                if count as usize + samples.len() > MAX_SAMPLES {
                    return Err(Broken("too many samples"));
                }
                for _ in 0..count {
                    let mut one = d;
                    for (bit, v) in [(0x100, &mut one.0), (0x200, &mut one.1), (0x400, &mut one.2)] {
                        if flags & bit != 0 {
                            *v = r.u32()?;
                        }
                    }
                    if let Some(f) = first.take() {
                        one.2 = f;
                    }
                    let later = if flags & 0x800 != 0 { r.u32()? as i32 as i64 } else { 0 };
                    let key = one.2 & 0x10000 == 0;
                    samples.push(Sample { stream: i, entry: (one.3 as usize).saturating_sub(1), secret: Secret::None, offset: at, size: one.1, dts: s.next, later, duration: one.0, key });
                    at = at.saturating_add(one.1 as u64);
                    s.next = s.next.saturating_add(one.0 as u64);
                }
                end = at;
                Ok(())
            })?;
            let inside = |from: u64, n: usize| b.get(usize::try_from(from.checked_sub(start + head)?).ok()?..)?.get(..n);
            secure(s, body.0, base, &mut samples[first..], inside)
        })?;
        self.queue(samples)
    }
}

/// Reads a `trak` box. Nothing if it is not sound or video.
fn stream(b: &[u8], movie_scale: f64, index: usize) -> Read<Option<(Stream, Vec<Sample>)>> {
    let mut h = Bytes(needed(b, b"tkhd")?);
    let long = version(&mut h)?.0 == 1;
    h.skip(if long { 16 } else { 8 })?;
    let id = h.u32()?;
    // Behind times, layers and volume: how the picture is turned.
    h.skip(if long { 28 } else { 24 })?;
    let mut m = [0i32; 5];
    for v in &mut m {
        *v = h.u32()? as i32;
    }
    let turn = match (m[0].signum(), m[1].signum(), m[3].signum(), m[4].signum()) {
        (0, 1, -1, 0) => 1,
        (-1, 0, 0, -1) => 2,
        (0, -1, 1, 0) => 3,
        _ => 0,
    };
    let media = needed(b, b"mdia")?;
    let mut h = Bytes(needed(media, b"mdhd")?);
    let long = version(&mut h)?.0 == 1;
    h.skip(if long { 16 } else { 8 })?;
    let scale = h.u32()?.max(1) as f64;
    let mut h = Bytes(needed(media, b"hdlr")?);
    h.skip(8)?;
    let handler = h.take(4)?;
    // Those of images in sequence, and what shows through them.
    let video = matches!(handler, b"vide" | b"pict" | b"auxv");
    if !video && handler != b"soun" {
        return Ok(None);
    }
    let table = needed(needed(media, b"minf")?, b"stbl")?;
    let mut list = Bytes(needed(table, b"stsd")?);
    list.skip(8)?;
    let mut aspect = 1.0;
    let mut found: Vec<(Coding, Option<Arc<Guard>>)> = Vec::new();
    let mut index_of = Vec::new();
    boxes(list.0, |kind, body| {
        if found.is_empty() {
            // The boxes of a picture begin after 78 bytes.
            if let Some(mut p) = body.0.get(78..).filter(|_| video).and_then(|b| child(b, b"pasp")).map(Bytes) {
                let (w, h) = (p.u32()? as f32, p.u32()? as f32);
                aspect = if w > 0.0 && h > 0.0 { w / h } else { 1.0 };
            }
        }
        let (real, guard) = match kind {
            b"encv" | b"enca" => protection(body.0, video)?.map_or((*kind, None), |(k, g)| (k, Some(Arc::new(g)))),
            k => (*k, None),
        };
        index_of.push(found.len());
        found.extend(entry(&real, body, video)?.map(|e| (e, guard)));
        Ok(())
    })?;
    let mut entries: Vec<Entry> = Vec::new();
    for ((codec, shape, config), guard) in found {
        let t = Track { id, codec, shape, config, turn, aspect };
        let track = entries.iter().find(|e| *e.track == t).map_or_else(|| Arc::new(t.clone()), |e| e.track.clone());
        entries.push(Entry { track, guard });
    }
    // Those that cannot be played leave no gaps in the numbers.
    let entries: Vec<Entry> = index_of.into_iter().filter_map(|i| entries.get(i).cloned()).collect();
    let Some(track) = entries.first().map(|e| e.track.clone()) else { return Ok(None) };
    let mut shift = 0.0;
    if let Some(mut l) = child(b, b"edts").and_then(|e| child(e, b"elst")).map(Bytes) {
        let long = version(&mut l)?.0 == 1;
        for _ in 0..l.u32()? {
            let n = l.either(long)?;
            let from = if long { l.u64()? as i64 } else { l.u32()? as i32 as i64 };
            l.skip(4)?;
            if from >= 0 {
                shift -= from as f64 / scale;
                break;
            }
            // An empty edit: the stream begins later.
            shift += n as f64 / movie_scale;
        }
    }
    let mut samples = samples(table, index)?;
    let chained = entries.iter().filter_map(|e| e.guard.as_ref()).any(|g| g.chained);
    let groups = groups(table, chained)?;
    let s = Stream { track, entries, groups, scale, shift, defaults: (0, 0, 0, 1), next: 0 };
    secure(&s, table, 0, &mut samples, |_, _| None)?;
    Ok(Some((s, samples)))
}

/// The initialization data of a protected file: all its `pssh` boxes.
fn secrets(b: &[u8]) -> Option<Item> {
    let mut all = Vec::new();
    let _ = boxes(b, |kind, body| {
        if kind == b"pssh" {
            all.extend((body.len() as u32 + 8).to_be_bytes());
            all.extend(kind);
            all.extend(body.0);
        }
        Ok(())
    });
    (!all.is_empty()).then_some(Item::Secret("cenc", all))
}
/// What an encrypted sample entry says: the kind it had before, and how it is
/// encrypted.
fn protection(b: &[u8], video: bool) -> Read<Option<([u8; 4], Guard)>> {
    // Behind the numbers of the entry, which depend on its version for sound.
    let skip = if video { 78 } else { match b.get(8..10) { Some([0, 1]) => 44, Some([0, 2]) => 64, _ => 28 } };
    let Some(sinf) = child(b.get(skip..).unwrap_or_default(), b"sinf") else { return Ok(None) };
    let kind = needed(sinf, b"frma")?.get(..4).and_then(|k| k.try_into().ok()).ok_or(Broken("cut off"))?;
    let scheme = needed(sinf, b"schm")?.get(4..8).ok_or(Broken("cut off"))?;
    let chained = match scheme {
        b"cenc" => false,
        b"cbcs" => true,
        _ => return Ok(None),
    };
    let tenc = needed(needed(sinf, b"schi")?, b"tenc")?;
    Ok(Some((kind, Guard::read(Bytes(tenc.get(4..).unwrap_or_default()), chained)?)))
}
/// The descriptions of groups of samples that are encrypted in their own way.
fn groups(b: &[u8], chained: bool) -> Read<Vec<Arc<Guard>>> {
    let mut out = Vec::new();
    boxes(b, |kind, mut b| {
        if kind != b"sgpd" {
            return Ok(());
        }
        let (v, _) = version(&mut b)?;
        if b.take(4)? != b"seig" {
            return Ok(());
        }
        let size = if v == 1 { b.u32()? } else { 0 };
        if v >= 2 {
            b.skip(4)?;
        }
        for _ in 0..b.u32()? {
            let n = if v == 1 && size == 0 { b.u32()? } else { size };
            let entry = if n == 0 { b.0 } else { b.take(n as usize)? };
            out.push(Arc::new(Guard::read(Bytes(entry), chained)?));
            if n == 0 {
                break;
            }
        }
        Ok(())
    })?;
    Ok(out)
}
/// Finds out how samples are encrypted. `b` is the `traf` or `stbl` box that
/// tells of them, `base` where offsets count from; `inside` gives bytes that
/// are at hand by their place in the file.
fn secure<'a>(s: &Stream, b: &[u8], base: u64, list: &mut [Sample], inside: impl Fn(u64, usize) -> Option<&'a [u8]>) -> Read<()> {
    if s.entries.iter().all(|e| e.guard.is_none()) {
        return Ok(());
    }
    let chained = s.entries.iter().filter_map(|e| e.guard.as_ref()).any(|g| g.chained);
    let own = groups(b, chained)?;
    let mut guards: Vec<Option<Arc<Guard>>> = list.iter().map(|x| s.entries.get(x.entry).and_then(|e| e.guard.clone())).collect();
    boxes(b, |kind, mut b| {
        if kind != b"sbgp" {
            return Ok(());
        }
        let (v, _) = version(&mut b)?;
        if b.take(4)? != b"seig" {
            return Ok(());
        }
        b.skip(if v == 1 { 4 } else { 0 })?;
        let mut at = 0usize;
        for _ in 0..b.u32()? {
            let (count, n) = (b.u32()? as usize, b.u32()? as usize);
            // Those of the fragment itself have larger numbers.
            let g = if n > 0x10000 { own.get(n - 0x10001) } else { n.checked_sub(1).and_then(|n| s.groups.get(n)) };
            if let Some(g) = g {
                guards.iter_mut().skip(at).take(count).for_each(|x| *x = Some(g.clone()));
            }
            at = at.saturating_add(count);
        }
        Ok(())
    })?;
    let guards: Vec<Option<Arc<Guard>>> = guards.into_iter().map(|g| g.filter(|g| g.on)).collect();
    if let Some(mut c) = child(b, b"senc").map(Bytes) {
        let (_, flags) = version(&mut c)?;
        let n = c.u32()? as usize;
        for (x, g) in list.iter_mut().zip(&guards).take(n) {
            if let Some(g) = g {
                x.secret = Secret::Known(g.sample(&mut c, flags & 2 != 0)?);
            }
        }
        return Ok(());
    }
    let sizes = child(b, b"saiz").map(Bytes);
    if let (Some(mut z), Some(mut o)) = (sizes, child(b, b"saio").map(Bytes)) {
        let (_, flags) = version(&mut z)?;
        z.skip(if flags & 1 != 0 { 8 } else { 0 })?;
        let (one, count) = (z.u8()?, z.u32()? as usize);
        let (v, flags) = version(&mut o)?;
        o.skip(if flags & 1 != 0 { 8 } else { 0 })?;
        // Only one place for all of it is understood.
        if o.u32()? != 1 {
            return Err(Broken("scattered encryption data"));
        }
        let mut at = base.saturating_add(o.either(v == 1)?);
        for (x, g) in list.iter_mut().zip(&guards).take(count) {
            let n = if one != 0 { one } else { z.u8()? };
            if let Some(g) = g {
                x.secret = match inside(at, n as usize) {
                    Some(b) => Secret::Known(g.sample(&mut Bytes(b), n as usize > g.iv_size)?),
                    None => Secret::At(g.clone(), at, n),
                };
            }
            at += n as u64;
        }
        return Ok(());
    }
    for (x, g) in list.iter_mut().zip(&guards) {
        if let Some(g) = g {
            // With one vector for all, whole samples need nothing else.
            if g.iv_size != 0 {
                return Err(Broken("encryption data is missing"));
            }
            x.secret = Secret::Known(g.sample(&mut Bytes(&[]), false)?);
        }
    }
    Ok(())
}

type Coding = (Codec, Shape, Vec<u8>);

/// A sample entry: how the samples are coded.
fn entry(kind: &[u8; 4], mut b: Bytes, video: bool) -> Read<Option<Coding>> {
    b.skip(8)?;
    if video {
        b.skip(16)?;
        let shape = Shape::Video { width: b.u16()? as u32, height: b.u16()? as u32 };
        b.skip(50)?;
        let (codec, name) = match kind {
            b"avc1" | b"avc3" => (Codec::H264, b"avcC"),
            b"hvc1" | b"hev1" => (Codec::H265, b"hvcC"),
            b"vp08" => (Codec::Vp8, b"vpcC"),
            b"vp09" => (Codec::Vp9, b"vpcC"),
            b"av01" => (Codec::Av1, b"av1C"),
            _ => return Ok(None),
        };
        let config = child(b.0, name).unwrap_or_default().to_vec();
        return Ok(Some((codec, shape, config)));
    }
    let version = b.u16()?;
    b.skip(6)?;
    let mut channels = b.u16()?;
    b.skip(6)?;
    let mut rate = b.u32()? >> 16;
    b.skip(match version { 1 => 16, 2 => 36, _ => 0 })?;
    let found = match kind {
        b"mp4a" => {
            let inner = child(b.0, b"wave").unwrap_or(b.0);
            let (object, config) = descriptor(needed(inner, b"esds")?)?;
            match object {
                0x69 | 0x6b => (Codec::Mp3, Vec::new()),
                0x40 | 0x66 | 0x67 | 0x68 => {
                    (rate, channels) = aac_shape(&config)?;
                    (Codec::Aac, config)
                }
                _ => return Ok(None),
            }
        }
        b".mp3" => (Codec::Mp3, Vec::new()),
        b"Opus" => {
            let d = needed(b.0, b"dOps")?;
            channels = *d.get(1).ok_or(Broken("cut off"))? as u16;
            rate = 48000;
            (Codec::Opus, d.to_vec())
        }
        b"fLaC" => (Codec::Flac, needed(b.0, b"dfLa")?.get(4..).unwrap_or_default().to_vec()),
        _ => return Ok(None),
    };
    Ok(Some((found.0, Shape::Audio { rate, channels }, found.1)))
}

/// The kind of object and the decoder's configuration in an `esds` box
/// (ISO/IEC 14496-1 §7.2.6.5).
fn descriptor(b: &[u8]) -> Read<(u8, Vec<u8>)> {
    fn next<'a>(b: &mut Bytes<'a>) -> Read<(u8, Bytes<'a>)> {
        let tag = b.u8()?;
        let mut n = 0usize;
        for _ in 0..4 {
            let v = b.u8()?;
            n = n << 7 | (v & 0x7f) as usize;
            if v < 0x80 {
                break;
            }
        }
        Ok((tag, Bytes(b.take(n.min(b.len()))?)))
    }
    let mut b = Bytes(b);
    b.skip(4)?;
    let (3, mut es) = next(&mut b)? else { return Err(Broken("bad descriptor")) };
    es.skip(2)?;
    let flags = es.u8()?;
    es.skip(if flags & 0x80 != 0 { 2 } else { 0 })?;
    if flags & 0x40 != 0 {
        let n = es.u8()?;
        es.skip(n as usize)?;
    }
    es.skip(if flags & 0x20 != 0 { 2 } else { 0 })?;
    let (4, mut d) = next(&mut es)? else { return Err(Broken("bad descriptor")) };
    let object = d.u8()?;
    d.skip(12)?;
    let config = match next(&mut d) {
        Ok((5, c)) => c.0.to_vec(),
        _ => Vec::new(),
    };
    Ok((object, config))
}

/// The samples of a file that is not in fragments.
fn samples(table: &[u8], stream: usize) -> Read<Vec<Sample>> {
    let open = |name| -> Read<Option<(Bytes, u32)>> {
        let Some(mut b) = child(table, name).map(Bytes) else { return Ok(None) };
        version(&mut b)?;
        let n = b.u32()?;
        Ok(Some((b, n)))
    };
    let Some((mut sizes, one)) = open(b"stsz")? else { return Ok(Vec::new()) };
    let count = sizes.u32()? as usize;
    if count > MAX_SAMPLES || one == 0 && count > sizes.len() / 4 {
        return Err(Broken("too many samples"));
    }
    let mut out = Vec::with_capacity(count.min(1 << 20));
    for _ in 0..count {
        let size = if one != 0 { one } else { sizes.u32()? };
        out.push(Sample { stream, entry: 0, secret: Secret::None, offset: 0, size, dts: 0, later: 0, duration: 0, key: true });
    }
    if out.is_empty() {
        return Ok(out);
    }

    let (mut times, n) = open(b"stts")?.ok_or(Broken("a box is missing"))?;
    let (mut i, mut now) = (0, 0u64);
    for _ in 0..n {
        let (count, d) = (times.u32()?, times.u32()?);
        for s in out.iter_mut().skip(i).take(count as usize) {
            (s.dts, s.duration) = (now, d);
            now += d as u64;
            i += 1;
        }
    }
    if let Some((mut b, n)) = open(b"ctts")? {
        let mut i = 0;
        for _ in 0..n {
            let (count, later) = (b.u32()? as usize, b.u32()? as i32 as i64);
            out.iter_mut().skip(i).take(count).for_each(|s| s.later = later);
            i = i.saturating_add(count);
        }
    }
    if let Some((mut b, n)) = open(b"stss")? {
        out.iter_mut().for_each(|s| s.key = false);
        for _ in 0..n {
            if let Some(s) = (b.u32()? as usize).checked_sub(1).and_then(|i| out.get_mut(i)) {
                s.key = true;
            }
        }
    }

    let (mut chunks, long) = match open(b"stco")? {
        Some(c) => (c, false),
        None => (open(b"co64")?.ok_or(Broken("a box is missing"))?, true),
    };
    let (mut runs, runs_left) = open(b"stsc")?.ok_or(Broken("a box is missing"))?;
    let mut plan = Vec::new();
    for _ in 0..runs_left {
        plan.push((runs.u32()?, runs.u32()?, runs.u32()?));
    }
    let (mut at, mut run) = (0, 0);
    for chunk in 1..=chunks.1 {
        let mut offset = chunks.0.either(long)?;
        while plan.get(run + 1).is_some_and(|r| r.0 <= chunk) {
            run += 1;
        }
        let per = plan.get(run).map_or(0, |r| r.1) as usize;
        let entry = plan.get(run).map_or(0, |r| r.2.saturating_sub(1)) as usize;
        for s in out.iter_mut().skip(at).take(per) {
            s.entry = entry;
            s.offset = offset;
            offset = offset.saturating_add(s.size as u64);
        }
        at = at.saturating_add(per);
    }
    out.truncate(at);
    Ok(out)
}
