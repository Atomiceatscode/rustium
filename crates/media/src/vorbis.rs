//! Decoding Vorbis, after the "Vorbis I specification" of Xiph.Org. Windows
//! has no decoder for it.

use crate::player::Decoded;
use crate::{Broken, Packet, Read, Shape, Track};
use std::f32::consts::PI;

const SHORT: Broken = Broken("cut off");
const BAD: Broken = Broken("bad Vorbis header");

/// Reads single bits, the lowest of each byte first (§2).
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}
impl Bits<'_> {
    fn get(&mut self, n: u32) -> Read<u32> {
        let end = self.at + n as usize;
        if end > self.data.len() * 8 {
            self.at = self.data.len() * 8;
            return Err(SHORT);
        }
        let v = self.peek() & if n == 32 { u32::MAX } else { (1 << n) - 1 };
        self.at = end;
        Ok(v)
    }
    fn flag(&mut self) -> Read<bool> {
        Ok(self.get(1)? == 1)
    }
    /// The next 32 bits, with zeros behind the end.
    fn peek(&self) -> u32 {
        let (byte, bit) = (self.at / 8, self.at % 8);
        let mut b = [0u8; 8];
        let rest = &self.data[byte.min(self.data.len())..];
        let n = rest.len().min(8);
        b[..n].copy_from_slice(&rest[..n]);
        (u64::from_le_bytes(b) >> bit) as u32
    }
}

/// How many bits a number needs.
fn width(v: u32) -> u32 {
    32 - v.leading_zeros()
}

/// How many bits of a code are looked up at once.
const QUICK: u32 = 10;

/// A codebook (§3): a Huffman code, and vectors that its values stand for.
#[derive(Default)]
struct Book {
    dims: usize,
    /// The value and the length of the code for each way that the next bits
    /// can be. Longer codes have the node to go on from, and no length.
    quick: Vec<(u32, u8)>,
    /// Pairs of nodes. Even numbers lead on, odd ones to a value.
    tree: Vec<[u32; 2]>,
    vectors: Vec<f32>,
}
const NOWHERE: u32 = u32::MAX;

impl Book {
    fn read(b: &mut Bits) -> Read<Book> {
        if b.get(24)? != 0x564342 {
            return Err(BAD);
        }
        let dims = b.get(16)? as usize;
        let entries = b.get(24)? as usize;
        // More than that would not fit into any sensible header.
        if entries > b.data.len() * 8 * 32 {
            return Err(BAD);
        }
        let mut lengths = Vec::with_capacity(entries.min(1 << 16));
        if b.flag()? {
            let mut len = b.get(5)? + 1;
            while lengths.len() < entries {
                let n = b.get(width((entries - lengths.len()) as u32))? as usize;
                if n > entries - lengths.len() || len > 32 {
                    return Err(BAD);
                }
                lengths.resize(lengths.len() + n, len as u8);
                len += 1;
            }
        } else {
            let sparse = b.flag()?;
            for _ in 0..entries {
                let used = !sparse || b.flag()?;
                lengths.push(if used { b.get(5)? as u8 + 1 } else { 0 });
            }
        }
        let mut book = Book { dims, ..Default::default() };
        book.plant(&lengths)?;
        let kind = b.get(4)?;
        if kind == 0 {
            return Ok(book);
        }
        if kind > 2 || dims == 0 {
            return Err(BAD);
        }
        let (min, step) = (float(b.get(32)?), float(b.get(32)?));
        let bits = b.get(4)? + 1;
        let sums = b.flag()?;
        let count = if kind == 1 { root(entries, dims) } else { entries.checked_mul(dims).ok_or(BAD)? };
        if count > b.data.len() * 8 || entries.saturating_mul(dims) > 1 << 24 {
            return Err(BAD);
        }
        let numbers = (0..count).map(|_| Ok(b.get(bits)? as f32 * step + min)).collect::<Read<Vec<f32>>>()?;
        for e in 0..entries {
            let (mut last, mut rest) = (0.0, e);
            for i in 0..dims {
                let at = if kind == 1 { rest % count } else { e * dims + i };
                rest /= count.max(1);
                let v = numbers[at] + last;
                if sums {
                    last = v;
                }
                book.vectors.push(v);
            }
        }
        Ok(book)
    }

    /// Gives each value the first code of its length that is left.
    fn plant(&mut self, lengths: &[u8]) -> Read<()> {
        // Whether everything below a node is taken.
        let mut full = vec![false];
        self.tree.push([NOWHERE; 2]);
        for (value, &len) in lengths.iter().enumerate().filter(|l| *l.1 > 0) {
            if !put(&mut self.tree, &mut full, 0, len, value as u32) {
                return Err(BAD);
            }
        }
        // A single value has a code of one bit, whatever that is.
        if lengths.iter().filter(|&&l| l > 0).count() == 1 {
            let only = self.tree[0].into_iter().find(|&n| n != NOWHERE).unwrap_or(NOWHERE);
            self.tree[0] = [only; 2];
        }
        self.quick = (0..1u32 << QUICK).map(|bits| self.follow(bits)).collect();
        Ok(())
    }
    /// Where the first bits lead.
    fn follow(&self, bits: u32) -> (u32, u8) {
        let mut node = 0;
        for i in 0..QUICK {
            let next = self.tree[node as usize][(bits >> i & 1) as usize];
            if next == NOWHERE {
                return (NOWHERE, 0);
            }
            if next & 1 == 1 {
                return (next >> 1, i as u8 + 1);
            }
            node = next >> 1;
        }
        (node, 0)
    }

    fn value(&self, b: &mut Bits) -> Read<u32> {
        let (v, n) = self.quick[(b.peek() & ((1 << QUICK) - 1)) as usize];
        if n > 0 {
            b.get(n as u32)?;
            return Ok(v);
        }
        if v == NOWHERE {
            return Err(SHORT);
        }
        b.get(QUICK)?;
        let mut node = v;
        loop {
            let next = self.tree[node as usize][b.get(1)? as usize];
            if next == NOWHERE {
                return Err(SHORT);
            }
            if next & 1 == 1 {
                return Ok(next >> 1);
            }
            node = next >> 1;
        }
    }
    fn vector(&self, b: &mut Bits) -> Read<&[f32]> {
        let v = self.value(b)? as usize;
        self.vectors.get(v * self.dims..(v + 1) * self.dims).ok_or(SHORT)
    }
}
fn put(tree: &mut Vec<[u32; 2]>, full: &mut Vec<bool>, node: usize, depth: u8, value: u32) -> bool {
    for side in 0..2 {
        let next = tree[node][side];
        if depth == 1 {
            if next != NOWHERE {
                continue;
            }
            tree[node][side] = value << 1 | 1;
        } else {
            if next != NOWHERE && (next & 1 == 1 || full[(next >> 1) as usize]) {
                continue;
            }
            if next == NOWHERE {
                tree[node][side] = (tree.len() as u32) << 1;
                tree.push([NOWHERE; 2]);
                full.push(false);
            }
            let next = (tree[node][side] >> 1) as usize;
            if !put(tree, full, next, depth - 1, value) {
                continue;
            }
        }
        full[node] = tree[node].iter().all(|&n| n != NOWHERE && (n & 1 == 1 || full[(n >> 1) as usize]));
        return true;
    }
    false
}
/// A number in the form of §9.2.2.
fn float(v: u32) -> f32 {
    let n = (v & 0x1f_ffff) as f64 * 2f64.powi((v >> 21 & 0x3ff) as i32 - 788);
    if v >> 31 == 1 { -n as f32 } else { n as f32 }
}
/// The largest number that is at most `n` when raised to a power (§9.2.3).
fn root(n: usize, power: usize) -> usize {
    let fits = |r: usize| (0..power).try_fold(1usize, |a, _| a.checked_mul(r).filter(|&a| a <= n)).is_some();
    let mut r = (n as f64).powf(1.0 / power as f64) as usize + 1;
    while r > 0 && !fits(r) {
        r -= 1;
    }
    r
}

enum Floor {
    /// Line spectral pairs (§6).
    Pairs { order: usize, rate: u32, map: usize, bits: u32, offset: u32, books: Vec<u8> },
    /// Straight lines between points (§7).
    Lines { classes: Vec<Class>, parts: Vec<u8>, multiplier: u32, points: Vec<Point>, order: Vec<usize> },
}
#[derive(Default)]
struct Class {
    dims: usize,
    bits: u32,
    master: u8,
    /// The book for each case, plus one, or none.
    books: Vec<u8>,
}
/// Where a point is, and the nearest ones among those before it.
struct Point {
    x: u32,
    low: usize,
    high: usize,
}

struct Residue {
    kind: u32,
    begin: usize,
    end: usize,
    size: usize,
    classes: usize,
    class_book: usize,
    /// The books for each class and pass.
    books: Vec<[Option<u8>; 8]>,
}
struct Mapping {
    coupling: Vec<(usize, usize)>,
    /// The part that each channel belongs to.
    of_channel: Vec<usize>,
    /// The floor and residue of each part.
    parts: Vec<(usize, usize)>,
}

/// What the three headers say.
pub struct Setup {
    pub channels: usize,
    pub rate: u32,
    blocks: [usize; 2],
    books: Vec<Book>,
    floors: Vec<Floor>,
    residues: Vec<Residue>,
    mappings: Vec<Mapping>,
    /// Whether the block is long, and the mapping.
    modes: Vec<(bool, usize)>,
}

/// Joins the headers in the form that Matroska keeps them in.
pub fn pack(headers: &[Vec<u8>; 3]) -> Vec<u8> {
    let mut out = vec![2];
    for h in &headers[..2] {
        out.extend(std::iter::repeat_n(255, h.len() / 255));
        out.push((h.len() % 255) as u8);
    }
    out.extend(headers.concat());
    out
}
fn unpack(config: &[u8]) -> Option<[&[u8]; 3]> {
    let (&2, mut rest) = config.split_first()? else { return None };
    let mut size = || {
        let mut n = 0;
        loop {
            let (&b, r) = rest.split_first()?;
            rest = r;
            n += b as usize;
            if b < 255 {
                return Some(n);
            }
        }
    };
    let (a, b) = (size()?, size()?);
    Some([rest.get(..a)?, rest.get(a..a + b)?, rest.get(a + b..)?])
}

impl Setup {
    pub fn new(config: &[u8]) -> Read<Setup> {
        let [first, _, last] = unpack(config).ok_or(BAD)?;
        let mut b = Bits { data: first.strip_prefix(b"\x01vorbis").ok_or(BAD)?, at: 0 };
        b.get(32)?;
        let (channels, rate) = (b.get(8)? as usize, b.get(32)?);
        b.at += 96;
        let blocks = [1 << b.get(4)?, 1 << b.get(4)?];
        if channels == 0 || rate == 0 || blocks[0] < 64 || blocks[1] < blocks[0] || blocks[1] > 8192 {
            return Err(BAD);
        }
        let mut b = Bits { data: last.strip_prefix(b"\x05vorbis").ok_or(BAD)?, at: 0 };
        let b = &mut b;
        let books = many(b, 8, Book::read)?;
        let known = |i: u32| if (i as usize) < books.len() { Ok(i as u8) } else { Err(BAD) };
        many(b, 6, |b| b.get(16))?;
        let floors = many(b, 6, |b| Floor::read(b, &known))?;
        let residues = many(b, 6, |b| Residue::read(b, &known))?;
        if residues.iter().any(|r| books[r.class_book].dims == 0) {
            return Err(BAD);
        }
        let mappings = many(b, 6, |b| {
            let m = Mapping::read(b, channels)?;
            let good = m.parts.iter().all(|p| p.0 < floors.len() && p.1 < residues.len());
            if good { Ok(m) } else { Err(BAD) }
        })?;
        let modes = many(b, 6, |b| {
            let long = b.flag()?;
            b.get(32)?;
            let m = b.get(8)? as usize;
            if m < mappings.len() { Ok((long, m)) } else { Err(BAD) }
        })?;
        Ok(Setup { channels, rate, blocks, books, floors, residues, mappings, modes })
    }

    /// The size of the block in a packet.
    pub fn block(&self, data: &[u8]) -> Option<usize> {
        let mut b = Bits { data, at: 0 };
        self.mode(&mut b).ok().map(|m| self.blocks[m.0 as usize])
    }
    fn mode(&self, b: &mut Bits) -> Read<(bool, usize)> {
        if b.flag()? {
            return Err(Broken("no packet with sound"));
        }
        self.modes.get(b.get(width(self.modes.len() as u32 - 1))? as usize).copied().ok_or(SHORT)
    }
}
/// Reads how many there are, less one, and then that many.
fn many<T>(b: &mut Bits, bits: u32, one: impl Fn(&mut Bits) -> Read<T>) -> Read<Vec<T>> {
    let n = b.get(bits)?;
    (0..=n).map(|_| one(b)).collect()
}

impl Mapping {
    fn read(b: &mut Bits, channels: usize) -> Read<Mapping> {
        b.get(16)?;
        let parts = if b.flag()? { b.get(4)? + 1 } else { 1 };
        let mut coupling = Vec::new();
        if b.flag()? {
            let bits = width(channels as u32 - 1);
            coupling = many(b, 8, |b| {
                let (m, a) = (b.get(bits)? as usize, b.get(bits)? as usize);
                if m == a || m >= channels || a >= channels { Err(BAD) } else { Ok((m, a)) }
            })?;
        }
        b.get(2)?;
        let mut of_channel = vec![0; channels];
        if parts > 1 {
            for c in &mut of_channel {
                *c = Some(b.get(4)?).filter(|&p| p < parts).ok_or(BAD)? as usize;
            }
        }
        let mut list = Vec::new();
        for _ in 0..parts {
            b.get(8)?;
            list.push((b.get(8)? as usize, b.get(8)? as usize));
        }
        Ok(Mapping { coupling, of_channel, parts: list })
    }
}

impl Floor {
    fn read(b: &mut Bits, known: &dyn Fn(u32) -> Read<u8>) -> Read<Floor> {
        if b.get(16)? == 0 {
            let (order, rate, map) = (b.get(8)? as usize, b.get(16)?, b.get(16)? as usize);
            let (bits, offset) = (b.get(6)?, b.get(8)?);
            let books = many(b, 4, |b| known(b.get(8)?))?;
            if order == 0 || map == 0 || rate == 0 || bits > 31 {
                return Err(BAD);
            }
            return Ok(Floor::Pairs { order, rate, map, bits, offset, books });
        }
        let mut parts = Vec::new();
        for _ in 0..b.get(5)? {
            parts.push(b.get(4)? as u8);
        }
        let mut classes = Vec::new();
        for _ in 0..parts.iter().max().map_or(0, |&m| m + 1) {
            let mut c = Class { dims: b.get(3)? as usize + 1, bits: b.get(2)?, ..Default::default() };
            if c.bits > 0 {
                c.master = known(b.get(8)?)?;
            }
            for _ in 0..1 << c.bits {
                let i = b.get(8)?;
                if i > 0 {
                    known(i - 1)?;
                }
                c.books.push(i as u8);
            }
            classes.push(c);
        }
        let (multiplier, bits) = (b.get(2)? + 1, b.get(4)?);
        let mut x = vec![0, 1 << bits];
        for &p in &parts {
            for _ in 0..classes[p as usize].dims {
                x.push(b.get(bits)?);
            }
        }
        let near = |i: usize| {
            let (mut low, mut high) = (0, 1);
            for j in 0..i {
                if x[j] < x[i] && x[j] >= x[low] {
                    low = j;
                }
                if x[j] > x[i] && x[j] <= x[high] {
                    high = j;
                }
            }
            Point { x: x[i], low, high }
        };
        let points: Vec<Point> = (0..x.len()).map(near).collect();
        let mut order: Vec<usize> = (0..x.len()).collect();
        order.sort_by_key(|&i| x[i]);
        if order.windows(2).any(|w| x[w[0]] == x[w[1]]) {
            return Err(BAD);
        }
        Ok(Floor::Lines { classes, parts, multiplier, points, order })
    }

    /// Reads the curve for a block, or that there is no sound.
    fn curve(&self, books: &[Book], b: &mut Bits, out: &mut [f32]) -> Read<bool> {
        match self {
            Floor::Pairs { order, rate, map, bits, offset, books: own } => {
                let loud = b.get(*bits)?;
                if loud == 0 {
                    return Ok(false);
                }
                let book = *own.get(b.get(width(own.len() as u32))? as usize).ok_or(SHORT)?;
                let mut c = Vec::new();
                let mut last = 0.0;
                while c.len() < *order {
                    let v = books[book as usize].vector(b)?;
                    c.extend(v.iter().map(|v| (v + last).cos()));
                    last += v.last().copied().ok_or(SHORT)?;
                }
                let bark = |x: f32| 13.1 * (0.00074 * x).atan() + 2.24 * (1.85e-8 * x * x).atan() + 1e-4 * x;
                let (n, rate) = (out.len() as f32, *rate as f32);
                let scale = *map as f32 / bark(rate / 2.0);
                let most = loud as f32 * *offset as f32 / ((1u64 << bits) - 1) as f32;
                let mut known = (usize::MAX, 0.0);
                for (i, o) in out.iter_mut().enumerate() {
                    let at = ((bark(rate * i as f32 / (2.0 * n)) * scale) as usize).min(map - 1);
                    if known.0 != at {
                        let w = (PI * at as f32 / *map as f32).cos();
                        let product = |from: usize| c[..*order].iter().skip(from).step_by(2).map(|c| 4.0 * (c - w) * (c - w)).product::<f32>();
                        let (p, q) = match order % 2 {
                            1 => (product(1) * (1.0 - w * w), product(0) * 0.25),
                            _ => (product(1) * (1.0 - w) / 2.0, product(0) * (1.0 + w) / 2.0),
                        };
                        known = (at, (0.115_129_25 * (most / (p + q).sqrt() - *offset as f32)).exp());
                    }
                    *o = known.1;
                }
                Ok(true)
            }
            Floor::Lines { classes, parts, multiplier, points, order } => {
                if !b.flag()? {
                    return Ok(false);
                }
                let range = [256, 128, 86, 64][*multiplier as usize - 1];
                let mut y = vec![b.get(width(range - 1))? as i32, b.get(width(range - 1))? as i32];
                for &p in parts {
                    let c = &classes[p as usize];
                    let mut which = if c.bits > 0 { books[c.master as usize].value(b)? } else { 0 };
                    for _ in 0..c.dims {
                        let book = c.books[(which & ((1 << c.bits) - 1)) as usize];
                        which >>= c.bits;
                        y.push(if book > 0 { books[book as usize - 1].value(b)? as i32 } else { 0 });
                    }
                }
                let range = range as i32;
                let used = straighten(points, &mut y, range);
                let (mut x0, mut y0) = (0, y[0] * *multiplier as i32);
                for &i in order[1..].iter().filter(|&&i| used[i]) {
                    let (x1, y1) = (points[i].x, y[i] * *multiplier as i32);
                    line(x0, y0, x1, y1, out);
                    (x0, y0) = (x1, y1);
                }
                if let Some(rest) = out.get_mut(x0 as usize..) {
                    rest.fill(level(y0));
                }
                Ok(true)
            }
        }
    }
}
/// Each point is told by how much it is off the line between its neighbours.
/// Finds where they really are, and which ones matter (§7.2.4).
fn straighten(points: &[Point], y: &mut [i32], range: i32) -> Vec<bool> {
    let mut used = vec![true; y.len()];
    for i in 2..y.len() {
        let p = &points[i];
        let guess = on_line(points[p.low].x, y[p.low], points[p.high].x, y[p.high], p.x);
        let v = y[i];
        if v == 0 {
            (used[i], y[i]) = (false, guess);
            continue;
        }
        (used[p.low], used[p.high]) = (true, true);
        let (above, below) = (range - guess, guess);
        let real = if v >= 2 * above.min(below) {
            if above > below { v } else { guess - (v - above) - 1 }
        } else if v % 2 == 1 {
            guess - (v + 1) / 2
        } else {
            guess + v / 2
        };
        y[i] = real.clamp(0, range - 1);
    }
    used
}
fn on_line(x0: u32, y0: i32, x1: u32, y1: i32, x: u32) -> i32 {
    let off = (y1 - y0).abs() * (x - x0) as i32 / (x1 - x0).max(1) as i32;
    if y1 < y0 { y0 - off } else { y0 + off }
}
/// Draws a line in whole numbers (§9.2.7). How it is rounded does matter.
fn line(x0: u32, y0: i32, x1: u32, y1: i32, out: &mut [f32]) {
    let (dx, dy) = ((x1 - x0) as i32, y1 - y0);
    let base = dy / dx;
    let (step, rest) = (if dy < 0 { base - 1 } else { base + 1 }, dy.abs() - base.abs() * dx);
    let (mut y, mut err) = (y0, 0);
    for o in out.iter_mut().take(x1 as usize).skip(x0 as usize) {
        *o = level(y);
        err += rest;
        if err >= dx {
            err -= dx;
            y += step;
        } else {
            y += base;
        }
    }
}
/// The loudness for a step of the curve: 256 of them make 140 dB (§10.1).
fn level(y: i32) -> f32 {
    static LEVELS: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    let levels = LEVELS.get_or_init(|| (0..256).map(|i| 10f64.powf((i - 255) as f64 * 140.0 / 256.0 / 20.0) as f32).collect());
    levels[y.clamp(0, 255) as usize]
}

impl Residue {
    fn read(b: &mut Bits, known: &dyn Fn(u32) -> Read<u8>) -> Read<Residue> {
        let kind = b.get(16)?;
        let (begin, end, size) = (b.get(24)? as usize, b.get(24)? as usize, b.get(24)? as usize + 1);
        let classes = b.get(6)? as usize + 1;
        let class_book = known(b.get(8)?)? as usize;
        if kind > 2 || end < begin {
            return Err(BAD);
        }
        let mut passes = Vec::new();
        for _ in 0..classes {
            let low = b.get(3)?;
            passes.push(low | if b.flag()? { b.get(5)? << 3 } else { 0 });
        }
        let mut books = vec![[None; 8]; classes];
        for (p, l) in passes.into_iter().zip(&mut books) {
            for (_, l) in l.iter_mut().enumerate().filter(|(i, _)| p >> i & 1 == 1) {
                *l = Some(known(b.get(8)?)?);
            }
        }
        Ok(Residue { kind, begin, end, size, classes, class_book, books })
    }

    /// Reads the details of some channels, as far as the packet goes. Those
    /// without sound are `None`.
    fn fill(&self, books: &[Book], b: &mut Bits, out: &mut [Option<&mut [f32]>], n: usize) {
        if out.iter().all(Option::is_none) {
            return;
        }
        if self.kind != 2 {
            let _ = self.read_into(books, b, out, n);
            return;
        }
        // All channels in one, taking turns.
        let count = out.len();
        let mut all = vec![0.0; n * count];
        let _ = self.read_into(books, b, &mut [Some(&mut all[..])], n * count);
        for (c, o) in out.iter_mut().enumerate() {
            if let Some(o) = o {
                all.iter().skip(c).step_by(count).zip(o.iter_mut()).for_each(|(v, o)| *o = *v);
            }
        }
    }
    fn read_into(&self, books: &[Book], b: &mut Bits, out: &mut [Option<&mut [f32]>], n: usize) -> Read<()> {
        let (begin, end) = (self.begin.min(n), self.end.min(n));
        let parts = (end - begin) / self.size;
        let at_once = books[self.class_book].dims;
        let mut class = vec![vec![0usize; parts + at_once]; out.len()];
        for pass in 0..8 {
            let mut part = 0;
            while part < parts {
                if pass == 0 {
                    for (c, _) in out.iter().enumerate().filter(|(_, o)| o.is_some()) {
                        let mut v = books[self.class_book].value(b)? as usize;
                        for i in (0..at_once).rev() {
                            class[c][part + i] = v % self.classes;
                            v /= self.classes;
                        }
                    }
                }
                for part in part..(part + at_once).min(parts) {
                    let from = begin + part * self.size;
                    for (c, o) in out.iter_mut().enumerate() {
                        let (Some(o), Some(book)) = (o, self.books[class[c][part]][pass]) else { continue };
                        self.piece(&books[book as usize], b, &mut o[from..from + self.size])?;
                    }
                }
                part += at_once;
            }
        }
        Ok(())
    }
    /// Adds one pass over a part of a channel.
    fn piece(&self, book: &Book, b: &mut Bits, out: &mut [f32]) -> Read<()> {
        if book.dims == 0 {
            return Err(BAD);
        }
        if self.kind == 0 {
            let step = out.len() / book.dims;
            for i in 0..step {
                book.vector(b)?.iter().enumerate().for_each(|(j, v)| out[i + j * step] += v);
            }
        } else {
            for o in out.chunks_mut(book.dims) {
                o.iter_mut().zip(book.vector(b)?).for_each(|(o, v)| *o += v);
            }
        }
        Ok(())
    }
}

type Complex = (f32, f32);
fn mul(a: Complex, b: Complex) -> Complex {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}

/// The inverse MDCT for one size of blocks, by way of a Fourier transform of
/// a quarter of that size.
struct Transform {
    /// Turns before and after.
    turns: Vec<Complex>,
    /// Those within the Fourier transform.
    roots: Vec<Complex>,
    /// How a block of this size fades in.
    slope: Vec<f32>,
}
impl Transform {
    fn new(n: usize) -> Transform {
        let half = n / 2;
        let pi = std::f64::consts::PI;
        let turn = |a: f64| (a.cos() as f32, a.sin() as f32);
        let slope = |i: usize| (pi / 2.0 * (pi * (i as f64 + 0.5) / n as f64).sin().powi(2)).sin() as f32;
        Transform {
            turns: (0..half / 2).map(|i| turn(-pi * (8 * i + 1) as f64 / (8 * half) as f64)).collect(),
            roots: (0..half / 4).map(|i| turn(-4.0 * pi * i as f64 / half as f64)).collect(),
            slope: (0..half).map(slope).collect(),
        }
    }
    /// From half as many values as samples come out.
    fn run(&self, x: &[f32]) -> Vec<f32> {
        let half = x.len();
        let mut t: Vec<_> = self.turns.iter().enumerate().map(|(i, &w)| mul((x[2 * i], x[half - 1 - 2 * i]), w)).collect();
        fourier(&mut t, &self.roots);
        // Now it is a DCT of type IV, which only has to be laid out.
        let mut u = vec![0.0; half];
        for (i, (&t, &w)) in t.iter().zip(&self.turns).enumerate() {
            let v = mul(t, w);
            (u[2 * i], u[half - 1 - 2 * i]) = (v.0, -v.1);
        }
        let q = half / 2;
        let mut out = Vec::with_capacity(half * 2);
        out.extend_from_slice(&u[q..]);
        out.extend(u.iter().rev().map(|v| -v));
        out.extend(u[..q].iter().map(|v| -v));
        out
    }
}
/// A Fourier transform in place, of a power of two.
fn fourier(t: &mut [Complex], roots: &[Complex]) {
    let n = t.len();
    let shift = usize::BITS - n.trailing_zeros();
    for i in 0..n {
        let j = if n > 1 { i.reverse_bits() >> shift } else { 0 };
        if i < j {
            t.swap(i, j);
        }
    }
    let mut size = 1;
    while size < n {
        let step = n / 2 / size;
        for group in t.chunks_exact_mut(size * 2) {
            let (a, b) = group.split_at_mut(size);
            for (i, (a, b)) in a.iter_mut().zip(b).enumerate() {
                let v = mul(*b, roots[i * step]);
                (*a, *b) = ((a.0 + v.0, a.1 + v.1), (a.0 - v.0, a.1 - v.1));
            }
        }
        size *= 2;
    }
}

pub struct Decoder {
    setup: Setup,
    transforms: [Transform; 2],
    /// The second half of the last block of each channel.
    before: Vec<Vec<f32>>,
}
impl Decoder {
    pub fn new(t: &Track) -> Option<Decoder> {
        let setup = Setup::new(&t.config).ok()?;
        matches!(t.shape, Shape::Audio { .. }).then_some(())?;
        Some(Decoder { transforms: setup.blocks.map(Transform::new), setup, before: Vec::new() })
    }
    pub fn flush(&mut self) {
        self.before.clear();
    }
    /// The first packet only prepares for the next one.
    pub fn push(&mut self, p: &Packet) -> Option<Decoded> {
        let blocks = self.block(&p.data).ok()?;
        let n = blocks[0].len();
        let halves: Vec<Vec<f32>> = blocks.iter().map(|b| b[n / 2..].to_vec()).collect();
        let before = std::mem::replace(&mut self.before, halves);
        let last = before.first()?.len() * 2;
        // From the middle of one block to that of the next.
        let len = last / 4 + n / 4;
        let count = blocks.len();
        let mut samples = vec![0.0; len * count];
        for (c, (old, new)) in before.iter().zip(&blocks).enumerate() {
            let place = place(count, c);
            for i in 0..len {
                let a = old.get(i).copied().unwrap_or(0.0);
                let b = (i + n / 4).checked_sub(last / 4).map_or(0.0, |i| new[i]);
                samples[i * count + place] = a + b;
            }
        }
        Some(Decoded::Audio { pts: p.pts, rate: self.setup.rate, channels: count as u16, samples })
    }
    /// The samples of one block for each channel, with soft ends.
    fn block(&self, data: &[u8]) -> Read<Vec<Vec<f32>>> {
        let s = &self.setup;
        let b = &mut Bits { data, at: 0 };
        let (long, mapping) = s.mode(b)?;
        let n = s.blocks[long as usize];
        let (before, after) = if long { (b.flag()?, b.flag()?) } else { (false, false) };
        let m = &s.mappings[mapping];
        let mut floors = vec![vec![0.0f32; n / 2]; s.channels];
        let mut heard = Vec::new();
        for (c, f) in floors.iter_mut().enumerate() {
            let floor = &s.floors[m.parts[m.of_channel[c]].0];
            heard.push(floor.curve(&s.books, b, f).unwrap_or(false));
        }
        let has_floor = heard.clone();
        for &(x, y) in &m.coupling {
            let any = heard[x] || heard[y];
            (heard[x], heard[y]) = (any, any);
        }
        let mut sound = vec![vec![0.0f32; n / 2]; s.channels];
        for (i, part) in m.parts.iter().enumerate() {
            let own = sound.iter_mut().enumerate().filter(|(c, _)| m.of_channel[*c] == i);
            let mut out: Vec<Option<&mut [f32]>> = own.map(|(c, v)| heard[c].then_some(&mut v[..])).collect();
            s.residues[part.1].fill(&s.books, b, &mut out, n / 2);
        }
        // One of two channels is told by how it differs from the other.
        for &(x, y) in m.coupling.iter().rev() {
            for i in 0..n / 2 {
                let (a, d) = (sound[x][i], sound[y][i]);
                (sound[x][i], sound[y][i]) = match (a > 0.0, d > 0.0) {
                    (true, true) => (a, a - d),
                    (true, false) => (a + d, a),
                    (false, true) => (a, a + d),
                    (false, false) => (a - d, a),
                };
            }
        }
        let out = sound.iter_mut().zip(&floors).zip(has_floor).map(|((v, f), has)| {
            if !has {
                return vec![0.0; n];
            }
            v.iter_mut().zip(f).for_each(|(v, f)| *v *= f);
            let mut out = self.transforms[long as usize].run(v);
            self.soften(&mut out, long && before, long && after);
            out
        });
        Ok(out.collect())
    }
    /// Fades a block in and out (§4.3.1): slowly beside a long one if it is
    /// long as well, and otherwise quickly.
    fn soften(&self, v: &mut [f32], before: bool, after: bool) {
        let n = v.len();
        for (end, slow) in [(false, before), (true, after)] {
            let slope = &self.transforms[slow as usize].slope;
            // The slope is in the middle of the half, with silence before it.
            let start = n / 4 - slope.len() / 2;
            for i in 0..n / 2 {
                let w = match i.checked_sub(start) {
                    None => 0.0,
                    Some(i) => slope.get(i).copied().unwrap_or(1.0),
                };
                v[if end { n - 1 - i } else { i }] *= w;
            }
        }
    }
}
/// Where a channel goes in the order that everyone else has (§4.3.9).
fn place(channels: usize, c: usize) -> usize {
    let order: &[usize] = match channels {
        3 => &[0, 2, 1],
        5 => &[0, 2, 1, 3, 4],
        6 => &[0, 2, 1, 4, 5, 3],
        7 => &[0, 2, 1, 5, 6, 4, 3],
        8 => &[0, 2, 1, 6, 7, 4, 5, 3],
        _ => return c,
    };
    order[c]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transform_is_right() {
        let n = 64;
        let x: Vec<f32> = (0..n / 2).map(|i| ((i * 37 % 19) as f32 - 9.0) / 9.0).collect();
        let fast = Transform::new(n).run(&x);
        for (i, f) in fast.iter().enumerate() {
            let turn = |k: usize| std::f64::consts::PI / (2 * n) as f64 * ((2 * i + 1 + n / 2) * (2 * k + 1)) as f64;
            let slow = x.iter().enumerate().map(|(k, x)| *x as f64 * turn(k).cos()).sum::<f64>() as f32;
            assert!((f - slow).abs() < 1e-3, "{i}: {f} {slow}");
        }
    }
    #[test]
    fn codes_are_given_in_order() {
        // The example of §3.2.1.
        let mut b = Book::default();
        b.plant(&[2, 4, 4, 4, 4, 2, 3, 3]).unwrap();
        for (value, code) in ["00", "0100", "0101", "0110", "0111", "10", "110", "111"].iter().enumerate() {
            let bits = code.bytes().enumerate().fold(0u8, |a, (i, c)| a | (c - b'0') << i);
            assert_eq!(b.value(&mut Bits { data: &[bits, 0], at: 0 }), Ok(value as u32));
        }
        assert_eq!((root(100, 2), root(99, 2), root(1, 5), root(81, 4)), (10, 9, 1, 3));
    }
}
