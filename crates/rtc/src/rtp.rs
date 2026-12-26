//! Packets of media (RTP, RFC 3550), and how the frames of each format are
//! split over them.

/// What a packet has besides its payload.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Header {
    pub marker: bool,
    pub kind: u8,
    pub seq: u16,
    pub time: u32,
    pub ssrc: u32,
    pub csrcs: Vec<u32>,
    /// Extensions by number (RFC 8285).
    pub extras: Vec<(u8, Vec<u8>)>,
}

impl Header {
    pub fn read(p: &[u8]) -> Option<(Header, &[u8])> {
        if p.len() < 12 || p[0] >> 6 != 2 {
            return None;
        }
        let word = |at: usize| Some(u32::from_be_bytes(p.get(at..at + 4)?.try_into().ok()?));
        let mut h = Header { marker: p[1] & 0x80 != 0, kind: p[1] & 0x7f, seq: u16::from_be_bytes([p[2], p[3]]), time: word(4)?, ssrc: word(8)?, ..Header::default() };
        let mut at = 12;
        for _ in 0..p[0] & 0xf {
            h.csrcs.push(word(at)?);
            at += 4;
        }
        if p[0] & 0x10 != 0 {
            let head = word(at)?;
            let e = p.get(at + 4..at + 4 + (head & 0xffff) as usize * 4)?;
            at += 4 + e.len();
            h.read_extras((head >> 16) as u16, e);
        }
        let mut end = p.len();
        if p[0] & 0x20 != 0 {
            end = end.checked_sub(p[end - 1] as usize).filter(|&e| e >= at)?;
        }
        Some((h, p.get(at..end)?))
    }
    fn read_extras(&mut self, kind: u16, e: &[u8]) {
        let short = kind == 0xbede;
        if !short && kind & 0xfff0 != 0x1000 {
            return;
        }
        let mut i = 0;
        while i < e.len() {
            if e[i] == 0 {
                i += 1;
                continue;
            }
            let (id, len, n) = match short {
                true => (e[i] >> 4, (e[i] & 0xf) as usize + 1, 1),
                false => (e[i], e.get(i + 1).copied().unwrap_or(0) as usize, 2),
            };
            if short && id == 15 {
                return;
            }
            let Some(v) = e.get(i + n..i + n + len) else { return };
            self.extras.push((id, v.to_vec()));
            i += n + len;
        }
    }
    pub fn extra(&self, id: u8) -> Option<&[u8]> {
        self.extras.iter().find(|e| e.0 == id && id != 0).map(|e| &e.1[..])
    }
    pub fn write(&self, payload: &[u8]) -> Vec<u8> {
        let mut p = Vec::with_capacity(payload.len() + 60);
        p.push(0x80 | self.csrcs.len() as u8 | if self.extras.is_empty() { 0 } else { 0x10 });
        p.push(self.kind | (self.marker as u8) << 7);
        p.extend(self.seq.to_be_bytes());
        p.extend(self.time.to_be_bytes());
        p.extend(self.ssrc.to_be_bytes());
        for c in &self.csrcs {
            p.extend(c.to_be_bytes());
        }
        if !self.extras.is_empty() {
            let short = self.extras.iter().all(|(id, v)| *id < 15 && (1..=16).contains(&v.len()));
            p.extend(if short { 0xbedeu16 } else { 0x1000 }.to_be_bytes());
            let at = p.len();
            p.extend([0, 0]);
            for (id, v) in &self.extras {
                match short {
                    true => p.push(id << 4 | (v.len() - 1) as u8),
                    false => p.extend([*id, v.len() as u8]),
                }
                p.extend(v);
            }
            let n = (p.len() - at - 2).next_multiple_of(4);
            p.resize(at + 2 + n, 0);
            p[at..at + 2].copy_from_slice(&((n / 4) as u16).to_be_bytes());
        }
        p.extend(payload);
        p
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Format {
    /// Formats whose frames fit in a packet, as sound has them.
    Whole,
    Vp8,
    Vp9,
    H264,
    Av1,
}

/// How much of a frame goes into one packet.
const ROOM: usize = 1150;

/// What a frame needs besides its data to be sent.
#[derive(Clone, Copy, Default, Debug)]
pub struct Place {
    /// Counts the frames.
    pub picture: u16,
    pub key: bool,
    pub width: u16,
    pub height: u16,
}

/// Splits a frame into the payloads of packets.
pub fn split(format: Format, data: &[u8], at: Place) -> Vec<Vec<u8>> {
    match format {
        Format::Whole => vec![data.to_vec()],
        Format::Vp8 => pieces(data, |first, _| {
            // With the number of the picture, of 15 bits (RFC 7741).
            let n = at.picture | 0x8000;
            vec![0x80 | (first as u8) << 4, 0x80, (n >> 8) as u8, n as u8]
        }),
        Format::Vp9 => pieces(data, |first, last| {
            let n = at.picture | 0x8000;
            let shape = first && at.key;
            let flags = 0x80 | (!at.key as u8) << 6 | 0x10 | (first as u8) << 3 | (last as u8) << 2 | (shape as u8) << 1;
            let mut h = vec![flags, (n >> 8) as u8, n as u8];
            if !at.key {
                h.push(1 << 1);
            }
            if shape {
                h.push(0x10);
                h.extend(at.width.to_be_bytes());
                h.extend(at.height.to_be_bytes());
            }
            h
        }),
        Format::H264 => split_h264(data),
        Format::Av1 => split_av1(data, at.key),
    }
}
fn pieces(data: &[u8], head: impl Fn(bool, bool) -> Vec<u8>) -> Vec<Vec<u8>> {
    let n = data.len().div_ceil(ROOM).max(1);
    let size = data.len().div_ceil(n).max(1);
    let all: Vec<&[u8]> = if data.is_empty() { vec![data] } else { data.chunks(size).collect() };
    all.iter().enumerate().map(|(i, c)| [&head(i == 0, i + 1 == all.len())[..], c].concat()).collect()
}

/// The units of an H.264 stream with start codes.
pub fn units(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i..i + 3] == [0, 0, 1] {
            starts.push(i);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let end = starts.get(k + 1).copied().unwrap_or(data.len());
        let mut unit = &data[s + 3..end];
        while let [rest @ .., 0] = unit {
            unit = rest;
        }
        if !unit.is_empty() {
            out.push(unit);
        }
    }
    out
}
fn split_h264(data: &[u8]) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut small: Vec<&[u8]> = Vec::new();
    // Small ones that follow each other share a packet (RFC 6184 §5.7.1).
    let flush = |small: &mut Vec<&[u8]>, out: &mut Vec<Vec<u8>>| {
        match small[..] {
            [] => {}
            [one] => out.push(one.to_vec()),
            _ => {
                let mut p = vec![24 | small.iter().map(|u| u[0] & 0x60).max().unwrap_or(0)];
                for u in small.iter() {
                    p.extend((u.len() as u16).to_be_bytes());
                    p.extend(*u);
                }
                out.push(p);
            }
        }
        small.clear();
    };
    for u in units(data) {
        if u[0] & 0x1f == 9 {
            continue;
        }
        if u.len() <= ROOM {
            if small.iter().map(|u| u.len() + 2).sum::<usize>() + u.len() + 3 > ROOM {
                flush(&mut small, &mut out);
            }
            small.push(u);
            continue;
        }
        flush(&mut small, &mut out);
        let size = (u.len() - 1).div_ceil((u.len() - 1).div_ceil(ROOM));
        let all: Vec<&[u8]> = u[1..].chunks(size).collect();
        for (i, c) in all.iter().enumerate() {
            let ends = (i == 0) as u8 * 0x80 | (i + 1 == all.len()) as u8 * 0x40;
            out.push([&[u[0] & 0xe0 | 28, ends | u[0] & 0x1f][..], c].concat());
        }
    }
    flush(&mut small, &mut out);
    out
}

/// A number in groups of seven bits. Returns how many bytes it took.
fn groups(d: &[u8]) -> Option<(usize, usize)> {
    let mut v = 0;
    for (i, b) in d.iter().take(8).enumerate() {
        v |= (*b as usize & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}
fn to_groups(mut v: usize, out: &mut Vec<u8>) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}
/// The parts of an AV1 frame, without their sizes.
fn av1_units(mut d: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while !d.is_empty() {
        let head = 1 + (d[0] >> 2 & 1) as usize;
        if d.len() < head {
            break;
        }
        let (size, n) = if d[0] & 2 != 0 { groups(&d[head..]).unwrap_or((0, 1)) } else { (d.len() - head, 0) };
        let end = (head + n + size).min(d.len());
        // Those that only mark places are left out.
        if !matches!(d[0] >> 3 & 0xf, 2 | 8 | 15) {
            let mut u = vec![d[0] & !2];
            u.extend(&d[1..head]);
            u.extend(&d[(head + n).min(end)..end]);
            out.push(u);
        }
        d = &d[end..];
    }
    out
}
fn split_av1(data: &[u8], key: bool) -> Vec<Vec<u8>> {
    // Every part has its size before it, which is always allowed.
    let mut out: Vec<Vec<u8>> = vec![vec![(key as u8) << 3]];
    let count = |p: &Vec<u8>| p.len();
    for u in av1_units(data) {
        let mut rest = &u[..];
        loop {
            let last = out.len() - 1;
            let room = ROOM.saturating_sub(count(&out[last]) + 2);
            if room < 16 && !rest.is_empty() {
                out.push(vec![0]);
                continue;
            }
            let n = rest.len().min(room);
            to_groups(n, &mut out[last]);
            out[last].extend(&rest[..n]);
            rest = &rest[n..];
            if rest.is_empty() {
                break;
            }
            // It goes on in the next packet.
            out[last][0] |= 0x40;
            out.push(vec![0x80]);
        }
    }
    out
}

/// A frame put together again.
#[derive(Clone, Debug, Default)]
pub struct Joined {
    pub data: Vec<u8>,
    pub key: bool,
    pub width: u16,
    pub height: u16,
}
/// Whether a payload begins a frame, as far as the format says.
pub fn begins(format: Format, p: &[u8]) -> bool {
    match format {
        Format::Whole => true,
        Format::Vp8 => p.first().is_some_and(|b| b & 0x17 == 0x10),
        Format::Vp9 => p.first().is_some_and(|b| b & 8 != 0),
        Format::H264 => match p {
            [a, b, ..] if a & 0x1f == 28 => b & 0x80 != 0,
            _ => !p.is_empty(),
        },
        Format::Av1 => p.first().is_some_and(|b| b & 0x80 == 0),
    }
}
/// Puts the payloads of a frame together.
pub fn join(format: Format, parts: &[&[u8]]) -> Option<Joined> {
    let mut f = Joined::default();
    match format {
        Format::Whole => {
            f.data = parts.concat();
            f.key = true;
        }
        Format::Vp8 => {
            for p in parts {
                f.data.extend(vp8_body(p)?);
            }
            let d = &f.data;
            f.key = d.first()? & 1 == 0;
            if f.key && d.len() >= 10 {
                (f.width, f.height) = (u16::from_le_bytes([d[6], d[7]]) & 0x3fff, u16::from_le_bytes([d[8], d[9]]) & 0x3fff);
            }
        }
        Format::Vp9 => {
            for (i, p) in parts.iter().enumerate() {
                let (n, key, size) = vp9_head(p)?;
                f.data.extend(p.get(n..)?);
                if i == 0 {
                    f.key = key;
                }
                if let Some(s) = size {
                    (f.width, f.height) = s;
                }
            }
        }
        Format::H264 => {
            for p in parts {
                let start = [0, 0, 0, 1];
                match p.first()? & 0x1f {
                    24 => {
                        let mut d = &p[1..];
                        while d.len() > 2 {
                            let n = u16::from_be_bytes([d[0], d[1]]) as usize;
                            let u = d.get(2..2 + n)?;
                            f.key |= u.first().is_some_and(|b| b & 0x1f == 5);
                            f.data.extend(start);
                            f.data.extend(u);
                            d = &d[2 + n..];
                        }
                    }
                    28 => {
                        let b = *p.get(1)?;
                        if b & 0x80 != 0 {
                            f.data.extend(start);
                            f.data.push(p[0] & 0xe0 | b & 0x1f);
                        }
                        f.key |= b & 0x1f == 5;
                        f.data.extend(&p[2..]);
                    }
                    k => {
                        f.key |= k == 5;
                        f.data.extend(start);
                        f.data.extend(*p);
                    }
                }
            }
        }
        Format::Av1 => {
            let mut units: Vec<Vec<u8>> = Vec::new();
            for p in parts {
                let (head, mut d) = p.split_first()?;
                let (mut goes_on, count) = (head & 0x80 != 0, head >> 4 & 3);
                f.key |= head & 8 != 0;
                let mut i = 0;
                while !d.is_empty() {
                    i += 1;
                    let (n, at) = if count == i { (d.len(), 0) } else { groups(d)? };
                    let u = d.get(at..at + n)?;
                    match units.last_mut().filter(|_| std::mem::take(&mut goes_on)) {
                        Some(last) => last.extend(u),
                        None => units.push(u.to_vec()),
                    }
                    d = &d[at + n..];
                }
            }
            // Each gets its size back, and the frame its mark.
            f.data = vec![0x12, 0];
            for u in units.iter().filter(|u| !u.is_empty()) {
                let head = 1 + (u[0] >> 2 & 1) as usize;
                f.data.push(u[0] | 2);
                f.data.extend(u.get(1..head)?);
                to_groups(u.len() - head, &mut f.data);
                f.data.extend(&u[head..]);
            }
        }
    }
    Some(f)
}
fn vp8_body(p: &[u8]) -> Option<&[u8]> {
    let mut n = 1;
    if p.first()? & 0x80 != 0 {
        let x = *p.get(1)?;
        n = 2;
        if x & 0x80 != 0 {
            n += 1 + (*p.get(n)? >> 7) as usize;
        }
        n += (x >> 6 & 1) as usize + (x & 0x30 != 0) as usize;
    }
    p.get(n..)
}
/// How long the head of a VP9 payload is, whether the picture stands on its
/// own, and its size.
fn vp9_head(p: &[u8]) -> Option<(usize, bool, Option<(u16, u16)>)> {
    let b = *p.first()?;
    let mut n = 1;
    if b & 0x80 != 0 {
        n += 1 + (*p.get(n)? >> 7) as usize;
    }
    if b & 0x20 != 0 {
        n += 1 + (b & 0x10 == 0) as usize;
    }
    if b & 0x50 == 0x50 {
        while *p.get(n)? & 1 != 0 {
            n += 1;
        }
        n += 1;
    }
    let mut size = None;
    if b & 2 != 0 {
        let v = *p.get(n)?;
        n += 1;
        let layers = (v >> 5) as usize + 1;
        if v & 0x10 != 0 {
            for _ in 0..layers {
                let s = p.get(n..n + 4)?;
                size = Some((u16::from_be_bytes([s[0], s[1]]), u16::from_be_bytes([s[2], s[3]])));
                n += 4;
            }
        }
        if v & 8 != 0 {
            let count = *p.get(n)?;
            n += 1;
            for _ in 0..count {
                n += 1 + (*p.get(n)? >> 2 & 3) as usize;
            }
        }
    }
    Some((n, b & 0x40 == 0, size))
}
