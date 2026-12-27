//! JavaScript strings: sequences of 16-bit code units.

use std::cmp::Ordering;
use std::fmt;
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::rc::Rc;

/// A string, stored in 8 bits per unit when every unit fits.
///
/// `Wide` always holds at least one unit above 0xff, so equal strings have
/// equal representations.
#[derive(Clone)]
pub enum Str {
    Narrow(Rc<[u8]>),
    Wide(Rc<[u16]>),
}

/// A fast hash for keys that do not come from an adversary.
#[derive(Default, Clone)]
pub struct FastHasher(u64);

pub type FastBuild = BuildHasherDefault<FastHasher>;
pub type FastMap<K, V> = std::collections::HashMap<K, V, FastBuild>;

impl FastHasher {
    fn add(&mut self, v: u64) {
        // Whole numbers have all of their bits at the upper end.
        self.0 = (self.0.rotate_left(5) ^ v ^ (v >> 32)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}

impl Hasher for FastHasher {
    fn write(&mut self, bytes: &[u8]) {
        for c in bytes.chunks(8) {
            let mut b = [0; 8];
            b[..c.len()].copy_from_slice(c);
            self.add(u64::from_le_bytes(b));
        }
    }
    fn write_u8(&mut self, v: u8) {
        self.add(v as u64);
    }
    fn write_u16(&mut self, v: u16) {
        self.add(v as u64);
    }
    fn write_u32(&mut self, v: u32) {
        self.add(v as u64);
    }
    fn write_u64(&mut self, v: u64) {
        self.add(v);
    }
    fn write_usize(&mut self, v: usize) {
        self.add(v as u64);
    }
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

impl PartialEq for Str {
    fn eq(&self, o: &Str) -> bool {
        match (self, o) {
            (Str::Narrow(a), Str::Narrow(b)) => a == b,
            (Str::Wide(a), Str::Wide(b)) => a == b,
            _ => false,
        }
    }
}
impl Eq for Str {}

/// The index of an element that some characters stand for.
#[inline]
pub fn array_index(s: &[u8]) -> Option<u32> {
    if s.is_empty() || s.len() > 10 || !s[0].is_ascii_digit() || (s[0] == b'0' && s.len() > 1) {
        return None;
    }
    let mut n = 0u64;
    for &c in s {
        if !c.is_ascii_digit() {
            return None;
        }
        n = n * 10 + (c - b'0') as u64;
    }
    (n < u32::MAX as u64).then_some(n as u32)
}

impl Hash for Str {
    fn hash<H: Hasher>(&self, h: &mut H) {
        match self {
            Str::Narrow(s) => h.write(s),
            Str::Wide(s) => s.iter().for_each(|u| h.write_u16(*u)),
        }
    }
}

impl PartialOrd for Str {
    fn partial_cmp(&self, o: &Str) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Str {
    fn cmp(&self, o: &Str) -> Ordering {
        match (self, o) {
            (Str::Narrow(a), Str::Narrow(b)) => a.cmp(b),
            (Str::Wide(a), Str::Wide(b)) => a.cmp(b),
            _ => self.units().cmp(o.units()),
        }
    }
}

impl From<&str> for Str {
    fn from(s: &str) -> Str {
        if s.is_ascii() {
            return Str::Narrow(s.as_bytes().into());
        }
        if s.chars().all(|c| (c as u32) < 256) {
            return Str::Narrow(s.chars().map(|c| c as u8).collect());
        }
        Str::Wide(s.encode_utf16().collect())
    }
}
impl From<String> for Str {
    fn from(s: String) -> Str {
        s.as_str().into()
    }
}

impl fmt::Display for Str {
    /// Lone surrogates are shown as U+FFFD.
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for c in char::decode_utf16(self.units()) {
            fmt::Write::write_char(f, c.unwrap_or('\u{fffd}'))?;
        }
        Ok(())
    }
}
impl fmt::Debug for Str {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:?}", self.to_string())
    }
}

/// White space and line terminators, as `trim` and number parsing see them.
pub fn is_space(u: u16) -> bool {
    matches!(u, 9..=13 | 32 | 0xa0 | 0x1680 | 0x2000..=0x200a | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000 | 0xfeff)
}

impl Str {
    pub fn empty() -> Str {
        Str::Narrow(Rc::from([]))
    }

    pub fn from_units(u: &[u16]) -> Str {
        if u.iter().all(|&c| c < 256) {
            Str::Narrow(u.iter().map(|&c| c as u8).collect())
        } else {
            Str::Wide(u.into())
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Str::Narrow(s) => s.len(),
            Str::Wide(s) => s.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The code unit at `i`, which must be in range.
    pub fn at(&self, i: usize) -> u16 {
        match self {
            Str::Narrow(s) => s[i] as u16,
            Str::Wide(s) => s[i],
        }
    }

    pub fn units(&self) -> Units<'_> {
        Units { s: self, i: 0, end: self.len() }
    }

    pub fn to_units(&self) -> Vec<u16> {
        match self {
            Str::Narrow(s) => s.iter().map(|&c| c as u16).collect(),
            Str::Wide(s) => s.to_vec(),
        }
    }

    /// The code point starting at `i` and its length in units.
    pub fn code_point(&self, i: usize) -> (u32, usize) {
        let a = self.at(i) as u32;
        if (0xd800..0xdc00).contains(&a) && i + 1 < self.len() {
            let b = self.at(i + 1) as u32;
            if (0xdc00..0xe000).contains(&b) {
                return (0x10000 + ((a - 0xd800) << 10) + (b - 0xdc00), 2);
            }
        }
        (a, 1)
    }

    pub fn slice(&self, from: usize, to: usize) -> Str {
        if from == 0 && to == self.len() {
            return self.clone();
        }
        match self {
            Str::Narrow(s) => Str::Narrow(s[from..to].into()),
            Str::Wide(s) => Str::from_units(&s[from..to]),
        }
    }

    pub fn find(&self, needle: &Str, from: usize) -> Option<usize> {
        let (n, m) = (self.len(), needle.len());
        if m == 0 {
            return (from <= n).then_some(from);
        }
        if m > n || from > n - m {
            return None;
        }
        match (self, needle) {
            (Str::Narrow(a), Str::Narrow(b)) => {
                let mut at = from;
                while at <= n - m {
                    let hit = a[at..=n - m].iter().position(|&c| c == b[0])? + at;
                    if a[hit..hit + m] == b[..] {
                        return Some(hit);
                    }
                    at = hit + 1;
                }
                None
            }
            (Str::Wide(a), Str::Wide(b)) => (from..=n - m).find(|&i| a[i..i + m] == b[..]),
            (Str::Narrow(_), Str::Wide(_)) => None,
            _ => (from..=n - m).find(|&i| self.matches_at(needle, i)),
        }
    }

    pub fn rfind(&self, needle: &Str, from: usize) -> Option<usize> {
        let last = self.len().checked_sub(needle.len())?.min(from);
        (0..=last).rev().find(|&i| self.matches_at(needle, i))
    }

    pub fn matches_at(&self, needle: &Str, at: usize) -> bool {
        at + needle.len() <= self.len() && (0..needle.len()).all(|k| self.at(at + k) == needle.at(k))
    }

    pub fn trim(&self, start: bool, end: bool) -> Str {
        let (mut a, mut b) = (0, self.len());
        while start && a < b && is_space(self.at(a)) {
            a += 1;
        }
        while end && b > a && is_space(self.at(b - 1)) {
            b -= 1;
        }
        self.slice(a, b)
    }

    /// The value of a canonical array index such as `"12"`.
    pub fn array_index(&self) -> Option<u32> {
        let Str::Narrow(s) = self else { return None };
        array_index(s)
    }

    pub fn is(&self, s: &str) -> bool {
        matches!(self, Str::Narrow(n) if &**n == s.as_bytes())
    }
}

#[derive(Clone)]
pub struct Units<'a> {
    s: &'a Str,
    i: usize,
    end: usize,
}
impl Iterator for Units<'_> {
    type Item = u16;
    fn next(&mut self) -> Option<u16> {
        (self.i < self.end).then(|| {
            self.i += 1;
            self.s.at(self.i - 1)
        })
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.end - self.i, Some(self.end - self.i))
    }
}

/// Builds a string piece by piece, widening only when needed.
#[derive(Default)]
pub struct StrBuf {
    narrow: Vec<u8>,
    wide: Option<Vec<u16>>,
}

impl StrBuf {
    pub fn new() -> StrBuf {
        StrBuf::default()
    }
    pub fn len(&self) -> usize {
        self.wide.as_ref().map_or(self.narrow.len(), Vec::len)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn truncate(&mut self, len: usize) {
        match &mut self.wide {
            Some(w) => w.truncate(len),
            None => self.narrow.truncate(len),
        }
    }
    pub fn push(&mut self, u: u16) {
        match &mut self.wide {
            Some(w) => w.push(u),
            None if u < 256 => self.narrow.push(u as u8),
            None => {
                self.widen(1).push(u);
            }
        }
    }
    fn widen(&mut self, more: usize) -> &mut Vec<u16> {
        let narrow = &self.narrow;
        self.wide.get_or_insert_with(|| {
            let mut w = Vec::with_capacity(narrow.len() + more);
            w.extend(narrow.iter().map(|&c| c as u16));
            w
        })
    }
    pub fn push_code_point(&mut self, c: u32) {
        if c < 0x10000 {
            self.push(c as u16);
        } else {
            self.push((0xd800 + ((c - 0x10000) >> 10)) as u16);
            self.push((0xdc00 + ((c - 0x10000) & 0x3ff)) as u16);
        }
    }
    pub fn push_str(&mut self, s: &str) {
        if self.wide.is_none() && s.is_ascii() {
            self.narrow.extend_from_slice(s.as_bytes());
        } else {
            s.encode_utf16().for_each(|u| self.push(u));
        }
    }
    pub fn push_narrow(&mut self, s: &[u8]) {
        match &mut self.wide {
            None => self.narrow.extend_from_slice(s),
            Some(w) => w.extend(s.iter().map(|&c| c as u16)),
        }
    }
    pub fn push_js(&mut self, s: &Str) {
        self.push_slice(s, 0, s.len());
    }
    pub fn push_slice(&mut self, s: &Str, from: usize, to: usize) {
        match (&mut self.wide, s) {
            (None, Str::Narrow(n)) => self.narrow.extend_from_slice(&n[from..to]),
            (Some(w), Str::Narrow(n)) => w.extend(n[from..to].iter().map(|&c| c as u16)),
            (_, Str::Wide(n)) => self.widen(to - from).extend_from_slice(&n[from..to]),
        }
    }
    pub fn finish(self) -> Str {
        match self.wide {
            Some(w) => Str::from_units(&w),
            None => Str::Narrow(self.narrow.into()),
        }
    }
}
