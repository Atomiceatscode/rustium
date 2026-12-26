//! Header compression for HTTP/2 (RFC 7541).

use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;

/// What a decoder found wrong. The whole connection is lost then, as both
/// sides no longer agree on the table.
#[derive(Debug, PartialEq)]
pub struct Broken;

pub(crate) type Field = (Vec<u8>, Vec<u8>);

/// The table of recent fields, newest first.
#[derive(Default)]
struct Table {
    fields: VecDeque<Field>,
    size: usize,
    limit: usize,
}

fn cost(name: &[u8], value: &[u8]) -> usize {
    name.len() + value.len() + 32
}

impl Table {
    fn shrink(&mut self, to: usize) {
        while self.size > to {
            let Some((n, v)) = self.fields.pop_back() else { break };
            self.size -= cost(&n, &v);
        }
    }
    fn set_limit(&mut self, limit: usize) {
        self.limit = limit;
        self.shrink(limit);
    }
    fn add(&mut self, name: Vec<u8>, value: Vec<u8>) {
        let size = cost(&name, &value);
        // A field that is too large empties the table, which is no error.
        self.shrink(self.limit.saturating_sub(size));
        if size <= self.limit {
            self.size += size;
            self.fields.push_front((name, value));
        }
    }
    fn get(&self, index: usize) -> Result<(&[u8], &[u8]), Broken> {
        match index {
            0 => Err(Broken),
            1..=61 => Ok((STATIC[index - 1].0.as_bytes(), STATIC[index - 1].1.as_bytes())),
            _ => self.fields.get(index - 62).map(|f| (&f.0[..], &f.1[..])).ok_or(Broken),
        }
    }
}

// ---- integers and strings ----------------------------------------------

/// Appends a number whose first bits share a byte with `flags`.
pub(crate) fn put_int(out: &mut Vec<u8>, flags: u8, bits: u32, mut n: usize) {
    let max = (1usize << bits) - 1;
    if n < max {
        return out.push(flags | n as u8);
    }
    out.push(flags | max as u8);
    n -= max;
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

pub(crate) fn take_int(b: &mut &[u8], bits: u32) -> Result<usize, Broken> {
    let max = (1usize << bits) - 1;
    let (&first, mut rest) = b.split_first().ok_or(Broken)?;
    let mut n = first as usize & max;
    if n == max {
        for shift in (0..).step_by(7) {
            let (&x, r) = rest.split_first().ok_or(Broken)?;
            rest = r;
            // Nothing that makes sense here needs more than 28 bits.
            if shift > 21 {
                return Err(Broken);
            }
            n += (x as usize & 127) << shift;
            if x < 128 {
                break;
            }
        }
    }
    *b = rest;
    Ok(n)
}

fn put_string(out: &mut Vec<u8>, s: &[u8]) {
    put_text(out, 0, 7, s);
}
/// Appends a string whose length has so many bits of the first byte. The bit
/// before them says whether it is packed.
pub(crate) fn put_text(out: &mut Vec<u8>, flags: u8, length_bits: u32, s: &[u8]) {
    let bits: usize = s.iter().map(|&b| CODES[b as usize].1 as usize).sum();
    let len = bits.div_ceil(8);
    if len >= s.len() {
        put_int(out, flags, length_bits, s.len());
        return out.extend_from_slice(s);
    }
    put_int(out, flags | 1 << length_bits, length_bits, len);
    let (mut acc, mut n) = (0u64, 0);
    for &b in s {
        let (code, bits) = CODES[b as usize];
        acc = acc << bits | code as u64;
        n += bits as u32;
        while n >= 8 {
            n -= 8;
            out.push((acc >> n) as u8);
        }
    }
    if n > 0 {
        // The rest is filled with ones, the start of the end mark.
        out.push((acc << (8 - n)) as u8 | (0xff >> n));
    }
}

fn take_string(b: &mut &[u8]) -> Result<Vec<u8>, Broken> {
    take_text(b, 7)
}
pub(crate) fn take_text(b: &mut &[u8], length_bits: u32) -> Result<Vec<u8>, Broken> {
    let packed = b.first().ok_or(Broken)? & 1 << length_bits != 0;
    let len = take_int(b, length_bits)?;
    if len > b.len() {
        return Err(Broken);
    }
    let (s, rest) = b.split_at(len);
    *b = rest;
    if packed { unpack(s) } else { Ok(s.to_vec()) }
}

/// The codes as a tree: each node has the next node for 0 and 1. Symbols are
/// numbers from `LEAF` on.
fn tree() -> &'static [[u16; 2]] {
    static TREE: OnceLock<Vec<[u16; 2]>> = OnceLock::new();
    TREE.get_or_init(|| {
        let mut t = vec![[0; 2]];
        for (symbol, &(code, bits)) in CODES.iter().enumerate() {
            let mut at = 0;
            for i in (0..bits).rev() {
                let bit = (code >> i & 1) as usize;
                if i == 0 {
                    t[at][bit] = LEAF + symbol as u16;
                } else {
                    if t[at][bit] == 0 {
                        t[at][bit] = t.len() as u16;
                        t.push([0; 2]);
                    }
                    at = t[at][bit] as usize;
                }
            }
        }
        t
    })
}
const LEAF: u16 = 1 << 12;

fn unpack(s: &[u8]) -> Result<Vec<u8>, Broken> {
    let tree = tree();
    let mut out = Vec::with_capacity(s.len() * 8 / 5);
    // How many bits came since the last symbol, and whether all were ones.
    let (mut at, mut depth, mut ones) = (0, 0, true);
    for b in s {
        for i in (0..8).rev() {
            let bit = (b >> i & 1) as usize;
            let next = tree[at][bit];
            (depth, ones) = (depth + 1, ones && bit == 1);
            if next >= LEAF {
                // The end mark must not appear.
                out.push(u8::try_from(next - LEAF).map_err(|_| Broken)?);
                (at, depth, ones) = (0, 0, true);
            } else {
                at = next as usize;
            }
        }
    }
    if depth > 7 || !ones { Err(Broken) } else { Ok(out) }
}

// ---- both directions ---------------------------------------------------

pub struct Decoder {
    table: Table,
    /// The size of the table that we have promised at most.
    promised: usize,
}

impl Decoder {
    pub fn new(promised: usize) -> Self {
        // Until the other side knows our settings, 4096 holds.
        Decoder { table: Table { limit: 4096, ..Default::default() }, promised }
    }
    /// Unpacks one block. Fields beyond `limit` are left out, which the flag
    /// tells; the table stays right all the same.
    pub fn decode(&mut self, mut b: &[u8], limit: usize) -> Result<(Vec<Field>, bool), Broken> {
        let (mut out, mut size, mut started) = (Vec::new(), 0, false);
        while let Some(&first) = b.first() {
            let (name, value);
            if first & 0x80 != 0 {
                let f = self.table.get(take_int(&mut b, 7)?)?;
                (name, value) = (f.0.to_vec(), f.1.to_vec());
            } else if first & 0xe0 == 0x20 {
                let n = take_int(&mut b, 5)?;
                if started || n > self.promised {
                    return Err(Broken);
                }
                self.table.set_limit(n);
                continue;
            } else {
                let keep = first & 0x40 != 0;
                let index = take_int(&mut b, if keep { 6 } else { 4 })?;
                name = if index == 0 { take_string(&mut b)? } else { self.table.get(index)?.0.to_vec() };
                value = take_string(&mut b)?;
                if keep {
                    self.table.add(name.clone(), value.clone());
                }
            }
            started = true;
            size += cost(&name, &value);
            if size <= limit {
                out.push((name, value));
            }
        }
        Ok((out, size > limit))
    }
}

pub struct Encoder {
    table: Table,
    /// A new size of the table that the next block has to announce.
    resized: Option<usize>,
}

impl Encoder {
    pub fn new() -> Self {
        Encoder { table: Table { limit: 4096, ..Default::default() }, resized: None }
    }
    /// The other side allows this much. More than the default gains little.
    pub fn allow(&mut self, limit: usize) {
        let limit = limit.min(4096);
        if limit != self.table.limit {
            self.table.set_limit(limit);
            // The smallest size in between has to be told, too, so that the
            // other side drops the same fields.
            self.resized = Some(self.resized.unwrap_or(limit).min(limit));
        }
    }
    pub fn encode(&mut self, fields: &[(&str, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(low) = self.resized.take() {
            put_int(&mut out, 0x20, 5, low);
            if low != self.table.limit {
                put_int(&mut out, 0x20, 5, self.table.limit);
            }
        }
        for &(name, value) in fields {
            let known = names().get(name).copied().unwrap_or(&[]);
            let same = known.iter().copied().find(|&i| STATIC[i - 1].1 == value);
            let recent = || self.table.fields.iter().position(|f| f.0 == name.as_bytes() && f.1 == value.as_bytes());
            if let Some(i) = same.or_else(|| recent().map(|i| i + 62)) {
                put_int(&mut out, 0x80, 7, i);
                continue;
            }
            let index = known.first().copied();
            let index = index.or_else(|| self.table.fields.iter().position(|f| f.0 == name.as_bytes()).map(|i| i + 62));
            // Secrets stay out of all tables, and so does what never repeats.
            let (flags, bits) = match name {
                "authorization" | "proxy-authorization" => (0x10, 4),
                ":path" | "content-length" | "if-none-match" | "if-modified-since" | "range" => (0, 4),
                _ => (0x40, 6),
            };
            put_int(&mut out, flags, bits, index.unwrap_or(0));
            if index.is_none() {
                put_string(&mut out, name.as_bytes());
            }
            put_string(&mut out, value.as_bytes());
            if flags == 0x40 {
                self.table.add(name.into(), value.into());
            }
        }
        out
    }
}

/// Where each name is in the static table.
fn names() -> &'static HashMap<&'static str, &'static [usize]> {
    static NAMES: OnceLock<HashMap<&str, &[usize]>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let mut m: HashMap<&str, Vec<usize>> = HashMap::new();
        STATIC.iter().enumerate().for_each(|(i, f)| m.entry(f.0).or_default().push(i + 1));
        m.into_iter().map(|(k, v)| (k, &*v.leak())).collect()
    })
}

/// Appendix A.
const STATIC: [(&str, &str); 61] = [
    (":authority", ""), (":method", "GET"), (":method", "POST"), (":path", "/"), (":path", "/index.html"),
    (":scheme", "http"), (":scheme", "https"), (":status", "200"), (":status", "204"), (":status", "206"),
    (":status", "304"), (":status", "400"), (":status", "404"), (":status", "500"), ("accept-charset", ""),
    ("accept-encoding", "gzip, deflate"), ("accept-language", ""), ("accept-ranges", ""), ("accept", ""),
    ("access-control-allow-origin", ""), ("age", ""), ("allow", ""), ("authorization", ""), ("cache-control", ""),
    ("content-disposition", ""), ("content-encoding", ""), ("content-language", ""), ("content-length", ""),
    ("content-location", ""), ("content-range", ""), ("content-type", ""), ("cookie", ""), ("date", ""), ("etag", ""),
    ("expect", ""), ("expires", ""), ("from", ""), ("host", ""), ("if-match", ""), ("if-modified-since", ""),
    ("if-none-match", ""), ("if-range", ""), ("if-unmodified-since", ""), ("last-modified", ""), ("link", ""),
    ("location", ""), ("max-forwards", ""), ("proxy-authenticate", ""), ("proxy-authorization", ""), ("range", ""),
    ("referer", ""), ("refresh", ""), ("retry-after", ""), ("server", ""), ("set-cookie", ""),
    ("strict-transport-security", ""), ("transfer-encoding", ""), ("user-agent", ""), ("vary", ""), ("via", ""),
    ("www-authenticate", ""),
];

/// Appendix B: the code and its length in bits of each byte, and of the end.
const CODES: [(u32, u8); 257] = [
    (0x1ff8, 13), (0x7fffd8, 23), (0xfffffe2, 28), (0xfffffe3, 28), (0xfffffe4, 28), (0xfffffe5, 28), (0xfffffe6, 28),
    (0xfffffe7, 28), (0xfffffe8, 28), (0xffffea, 24), (0x3ffffffc, 30), (0xfffffe9, 28), (0xfffffea, 28),
    (0x3ffffffd, 30), (0xfffffeb, 28), (0xfffffec, 28), (0xfffffed, 28), (0xfffffee, 28), (0xfffffef, 28),
    (0xffffff0, 28), (0xffffff1, 28), (0xffffff2, 28), (0x3ffffffe, 30), (0xffffff3, 28), (0xffffff4, 28),
    (0xffffff5, 28), (0xffffff6, 28), (0xffffff7, 28), (0xffffff8, 28), (0xffffff9, 28), (0xffffffa, 28),
    (0xffffffb, 28), (0x14, 6), (0x3f8, 10), (0x3f9, 10), (0xffa, 12), (0x1ff9, 13), (0x15, 6), (0xf8, 8),
    (0x7fa, 11), (0x3fa, 10), (0x3fb, 10), (0xf9, 8), (0x7fb, 11), (0xfa, 8), (0x16, 6), (0x17, 6), (0x18, 6),
    (0x0, 5), (0x1, 5), (0x2, 5), (0x19, 6), (0x1a, 6), (0x1b, 6), (0x1c, 6), (0x1d, 6), (0x1e, 6), (0x1f, 6),
    (0x5c, 7), (0xfb, 8), (0x7ffc, 15), (0x20, 6), (0xffb, 12), (0x3fc, 10), (0x1ffa, 13), (0x21, 6), (0x5d, 7),
    (0x5e, 7), (0x5f, 7), (0x60, 7), (0x61, 7), (0x62, 7), (0x63, 7), (0x64, 7), (0x65, 7), (0x66, 7), (0x67, 7),
    (0x68, 7), (0x69, 7), (0x6a, 7), (0x6b, 7), (0x6c, 7), (0x6d, 7), (0x6e, 7), (0x6f, 7), (0x70, 7), (0x71, 7),
    (0x72, 7), (0xfc, 8), (0x73, 7), (0xfd, 8), (0x1ffb, 13), (0x7fff0, 19), (0x1ffc, 13), (0x3ffc, 14), (0x22, 6),
    (0x7ffd, 15), (0x3, 5), (0x23, 6), (0x4, 5), (0x24, 6), (0x5, 5), (0x25, 6), (0x26, 6), (0x27, 6), (0x6, 5),
    (0x74, 7), (0x75, 7), (0x28, 6), (0x29, 6), (0x2a, 6), (0x7, 5), (0x2b, 6), (0x76, 7), (0x2c, 6), (0x8, 5),
    (0x9, 5), (0x2d, 6), (0x77, 7), (0x78, 7), (0x79, 7), (0x7a, 7), (0x7b, 7), (0x7ffe, 15), (0x7fc, 11),
    (0x3ffd, 14), (0x1ffd, 13), (0xffffffc, 28), (0xfffe6, 20), (0x3fffd2, 22), (0xfffe7, 20), (0xfffe8, 20),
    (0x3fffd3, 22), (0x3fffd4, 22), (0x3fffd5, 22), (0x7fffd9, 23), (0x3fffd6, 22), (0x7fffda, 23), (0x7fffdb, 23),
    (0x7fffdc, 23), (0x7fffdd, 23), (0x7fffde, 23), (0xffffeb, 24), (0x7fffdf, 23), (0xffffec, 24), (0xffffed, 24),
    (0x3fffd7, 22), (0x7fffe0, 23), (0xffffee, 24), (0x7fffe1, 23), (0x7fffe2, 23), (0x7fffe3, 23), (0x7fffe4, 23),
    (0x1fffdc, 21), (0x3fffd8, 22), (0x7fffe5, 23), (0x3fffd9, 22), (0x7fffe6, 23), (0x7fffe7, 23), (0xffffef, 24),
    (0x3fffda, 22), (0x1fffdd, 21), (0xfffe9, 20), (0x3fffdb, 22), (0x3fffdc, 22), (0x7fffe8, 23), (0x7fffe9, 23),
    (0x1fffde, 21), (0x7fffea, 23), (0x3fffdd, 22), (0x3fffde, 22), (0xfffff0, 24), (0x1fffdf, 21), (0x3fffdf, 22),
    (0x7fffeb, 23), (0x7fffec, 23), (0x1fffe0, 21), (0x1fffe1, 21), (0x3fffe0, 22), (0x1fffe2, 21), (0x7fffed, 23),
    (0x3fffe1, 22), (0x7fffee, 23), (0x7fffef, 23), (0xfffea, 20), (0x3fffe2, 22), (0x3fffe3, 22), (0x3fffe4, 22),
    (0x7ffff0, 23), (0x3fffe5, 22), (0x3fffe6, 22), (0x7ffff1, 23), (0x3ffffe0, 26), (0x3ffffe1, 26), (0xfffeb, 20),
    (0x7fff1, 19), (0x3fffe7, 22), (0x7ffff2, 23), (0x3fffe8, 22), (0x1ffffec, 25), (0x3ffffe2, 26), (0x3ffffe3, 26),
    (0x3ffffe4, 26), (0x7ffffde, 27), (0x7ffffdf, 27), (0x3ffffe5, 26), (0xfffff1, 24), (0x1ffffed, 25),
    (0x7fff2, 19), (0x1fffe3, 21), (0x3ffffe6, 26), (0x7ffffe0, 27), (0x7ffffe1, 27), (0x3ffffe7, 26),
    (0x7ffffe2, 27), (0xfffff2, 24), (0x1fffe4, 21), (0x1fffe5, 21), (0x3ffffe8, 26), (0x3ffffe9, 26),
    (0xffffffd, 28), (0x7ffffe3, 27), (0x7ffffe4, 27), (0x7ffffe5, 27), (0xfffec, 20), (0xfffff3, 24), (0xfffed, 20),
    (0x1fffe6, 21), (0x3fffe9, 22), (0x1fffe7, 21), (0x1fffe8, 21), (0x7ffff3, 23), (0x3fffea, 22), (0x3fffeb, 22),
    (0x1ffffee, 25), (0x1ffffef, 25), (0xfffff4, 24), (0xfffff5, 24), (0x3ffffea, 26), (0x7ffff4, 23),
    (0x3ffffeb, 26), (0x7ffffe6, 27), (0x3ffffec, 26), (0x3ffffed, 26), (0x7ffffe7, 27), (0x7ffffe8, 27),
    (0x7ffffe9, 27), (0x7ffffea, 27), (0x7ffffeb, 27), (0xffffffe, 28), (0x7ffffec, 27), (0x7ffffed, 27),
    (0x7ffffee, 27), (0x7ffffef, 27), (0x7fffff0, 27), (0x3ffffee, 26), (0x3fffffff, 30),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: Vec<char> = s.chars().filter(|c| !c.is_whitespace()).collect();
        s.chunks(2).map(|p| u8::from_str_radix(&p.iter().collect::<String>(), 16).unwrap()).collect()
    }
    fn check(d: &mut Decoder, block: &str, want: &[(&str, &str)], size: usize) {
        let (got, big) = d.decode(&hex(block), 10_000).unwrap();
        let want: Vec<Field> = want.iter().map(|f| (f.0.into(), f.1.into())).collect();
        assert_eq!((got, big, d.table.size), (want, false, size));
    }

    #[test]
    fn integers() {
        // C.1
        for (n, bits, want) in [(10, 5, &[10][..]), (1337, 5, &[31, 154, 10]), (42, 8, &[42])] {
            let mut out = Vec::new();
            put_int(&mut out, 0, bits, n);
            assert_eq!(out, want);
            assert_eq!(take_int(&mut &out[..], bits), Ok(n));
        }
        assert_eq!(take_int(&mut &[255, 255, 255, 255, 255, 255, 1][..], 7), Err(Broken));
    }

    #[test]
    fn single_fields() {
        // C.2
        let mut d = Decoder::new(4096);
        check(&mut d, "400a 6375 7374 6f6d 2d6b 6579 0d63 7573 746f 6d2d 6865 6164 6572", &[("custom-key", "custom-header")], 55);
        check(&mut d, "040c 2f73 616d 706c 652f 7061 7468", &[(":path", "/sample/path")], 55);
        check(&mut d, "1008 7061 7373 776f 7264 0673 6563 7265 74", &[("password", "secret")], 55);
        check(&mut d, "82", &[(":method", "GET")], 55);
    }

    #[test]
    fn requests() {
        let first = [(":method", "GET"), (":scheme", "http"), (":path", "/"), (":authority", "www.example.com")];
        let second = [first[0], first[1], first[2], first[3], ("cache-control", "no-cache")];
        let third = [first[0], (":scheme", "https"), (":path", "/index.html"), first[3], ("custom-key", "custom-value")];
        // C.3 and C.4
        let plain = ["8286 8441 0f77 7777 2e65 7861 6d70 6c65 2e63 6f6d", "8286 84be 5808 6e6f 2d63 6163 6865",
            "8287 85bf 400a 6375 7374 6f6d 2d6b 6579 0c63 7573 746f 6d2d 7661 6c75 65"];
        let packed = ["8286 8441 8cf1 e3c2 e5f2 3a6b a0ab 90f4 ff", "8286 84be 5886 a8eb 1064 9cbf",
            "8287 85bf 4088 25a8 49e9 5ba9 7d7f 8925 a849 e95b b8e8 b4bf"];
        for blocks in [plain, packed] {
            let mut d = Decoder::new(4096);
            check(&mut d, blocks[0], &first, 57);
            check(&mut d, blocks[1], &second, 110);
            check(&mut d, blocks[2], &third, 164);
        }
        let mut e = Encoder::new();
        for (fields, want) in [(&first[..], packed[0]), (&second, packed[1]), (&third, packed[2])] {
            assert_eq!(e.encode(fields), hex(want));
        }
    }

    #[test]
    fn responses() {
        // C.5 and C.6, with a table of 256 bytes that has to drop fields.
        let date = ("date", "Mon, 21 Oct 2013 20:13:21 GMT");
        let place = ("location", "https://www.example.com");
        let first = [(":status", "302"), ("cache-control", "private"), date, place];
        let second = [(":status", "307"), first[1], date, place];
        let third = [(":status", "200"), first[1], ("date", "Mon, 21 Oct 2013 20:13:22 GMT"), place, ("content-encoding", "gzip"),
            ("set-cookie", "foo=ASDJKHQKBZXOQWEOPIUAXQWEOIU; max-age=3600; version=1")];
        let plain = ["4803 3330 3258 0770 7269 7661 7465 611d 4d6f 6e2c 2032 3120 4f63 7420 3230 3133 2032 303a 3133 3a32 3120 474d 546e
            1768 7474 7073 3a2f 2f77 7777 2e65 7861 6d70 6c65 2e63 6f6d", "4803 3330 37c1 c0bf",
            "88c1 611d 4d6f 6e2c 2032 3120 4f63 7420 3230 3133 2032 303a 3133 3a32 3220 474d 54c0 5a04 677a 6970 7738 666f 6f3d 4153
            444a 4b48 514b 425a 584f 5157 454f 5049 5541 5851 5745 4f49 553b 206d 6178 2d61 6765 3d33 3630 303b 2076 6572 7369 6f6e 3d31"];
        let packed = ["4882 6402 5885 aec3 771a 4b61 96d0 7abe 9410 54d4 44a8 2005 9504 0b81 66e0 82a6 2d1b ff6e 919d 29ad 1718 63c7
            8f0b 97c8 e9ae 82ae 43d3", "4883 640e ffc1 c0bf",
            "88c1 6196 d07a be94 1054 d444 a820 0595 040b 8166 e084 a62d 1bff c05a 839b d9ab 77ad 94e7 821d d7f2 e6c7 b335 dfdf cd5b
            3960 d5af 2708 7f36 72c1 ab27 0fb5 291f 9587 3160 65c0 03ed 4ee5 b106 3d50 07"];
        for blocks in [plain, packed] {
            let mut d = Decoder::new(4096);
            d.table.set_limit(256);
            check(&mut d, blocks[0], &first, 222);
            check(&mut d, blocks[1], &second, 222);
            check(&mut d, blocks[2], &third, 215);
        }
    }

    #[test]
    fn round_trips_and_nonsense() {
        let all: String = (1..=255u8).map(|b| b as char).collect();
        let long = "x".repeat(5000);
        let (mut e, mut d) = (Encoder::new(), Decoder::new(4096));
        for i in 0..200 {
            if i == 100 {
                e.allow(100);
                e.allow(3000);
            }
            let n = i.to_string();
            let fields = [("a", &*n), ("cookie", &all), ("b", &long), ("authorization", "secret"), (":path", &n)];
            let (got, _) = d.decode(&e.encode(&fields), 1 << 20).unwrap();
            assert!(got.iter().zip(&fields).all(|(g, f)| g.0 == f.0.as_bytes() && g.1 == f.1.as_bytes()) && got.len() == 5);
            assert_eq!(d.table.fields, e.table.fields);
        }
        // Index 0, one that is not there, a table larger than promised, an
        // end that is missing, wrong filling, and the end mark.
        for bad in ["80", "ff 20", "3f e2 1f", "40 05 61", "00 81 00 00", "00 84 ff ff ff ff 00"] {
            assert_eq!(Decoder::new(4096).decode(&hex(bad), 100).err(), Some(Broken), "{bad}");
        }
        assert_eq!(Decoder::new(4096).decode(&hex("82 82 82"), 90).unwrap(), (vec![(b":method".to_vec(), b"GET".to_vec()); 2], true));
    }
}
