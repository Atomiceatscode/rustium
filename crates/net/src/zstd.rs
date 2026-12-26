//! Unpacking Zstandard data (RFC 8878) that comes in pieces. All that can be
//! known of the output is handed out at once, so that pages which send a line
//! now and then work.

/// The data is not what the format allows.
#[derive(Debug, PartialEq)]
pub struct Broken;
type Res<T> = Result<T, Broken>;

/// Larger windows are not allowed on the web (RFC 9659).
const MAX_WINDOW: u64 = 8 << 20;
const MAX_BLOCK: usize = 128 << 10;

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Start,
    /// So much of a frame is left that means nothing.
    Skip(u64),
    Block,
    Sum,
}

pub struct Zstd {
    /// What has come and is not enough for the next step.
    input: Vec<u8>,
    step: Step,
    /// The last output, for matches.
    past: Vec<u8>,
    keep: usize,
    /// Text that both sides know.
    known: Vec<u8>,
    window: usize,
    size: Option<u64>,
    made: u64,
    sum: Option<Hash>,
    offsets: [usize; 3],
    huffman: Option<Huffman>,
    /// For the lengths of literals, offsets and lengths of matches.
    tables: [Option<Fse>; 3],
    literals: Vec<u8>,
    done: bool,
}

impl Zstd {
    pub fn new(known: Vec<u8>) -> Zstd {
        Zstd {
            input: Vec::new(),
            step: Step::Start,
            past: Vec::new(),
            keep: 0,
            known,
            window: 0,
            size: None,
            made: 0,
            sum: None,
            offsets: [1, 4, 8],
            huffman: None,
            tables: [None, None, None],
            literals: Vec::new(),
            done: false,
        }
    }
    /// Whether the data so far is whole.
    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Vec<u8>>) -> Res<()> {
        let mut input = std::mem::take(&mut self.input);
        input.extend_from_slice(bytes);
        let mut at = 0;
        let mut r = Ok(());
        loop {
            match self.next(&input[at..], out) {
                Ok(Some(n)) => at += n,
                Ok(None) => break,
                Err(e) => {
                    r = Err(e);
                    break;
                }
            }
        }
        input.drain(..at);
        self.input = input;
        r
    }

    /// Does one step, and returns how much it took if there was enough.
    fn next(&mut self, b: &[u8], out: &mut Vec<Vec<u8>>) -> Res<Option<usize>> {
        match self.step {
            Step::Start => self.start(b),
            Step::Skip(left) => {
                let n = left.min(b.len() as u64);
                self.step = if n == left { Step::Start } else { Step::Skip(left - n) };
                self.done = n == left;
                Ok((n > 0 || n == left).then_some(n as usize))
            }
            Step::Sum => {
                let Some(told) = b.get(..4) else { return Ok(None) };
                if self.sum.take().is_some_and(|s| (s.finish() as u32).to_le_bytes() != *told) {
                    return Err(Broken);
                }
                (self.step, self.done) = (Step::Start, true);
                Ok(Some(4))
            }
            Step::Block => {
                let Some(h) = b.get(..3) else { return Ok(None) };
                let h = number(h) as usize;
                let (last, kind, size) = (h & 1 != 0, h >> 1 & 3, h >> 3);
                let most = MAX_BLOCK.min(self.window);
                let take = if kind == 1 { 1 } else { size };
                if size > most || kind == 3 {
                    return Err(Broken);
                }
                let Some(body) = b.get(3..3 + take) else { return Ok(None) };
                let from = self.past.len();
                match kind {
                    0 => self.past.extend_from_slice(body),
                    1 => self.past.resize(from + size, body[0]),
                    _ => self.unpack(body)?,
                }
                let new = &self.past[from..];
                if new.len() > most {
                    return Err(Broken);
                }
                self.made += new.len() as u64;
                if let Some(s) = &mut self.sum {
                    s.push(new);
                }
                if !new.is_empty() {
                    out.push(new.to_vec());
                }
                if self.past.len() > 2 * self.keep + MAX_BLOCK {
                    self.past.drain(..self.past.len() - self.keep);
                }
                if last {
                    if self.size.is_some_and(|s| s != self.made) {
                        return Err(Broken);
                    }
                    self.step = if self.sum.is_some() { Step::Sum } else { Step::Start };
                    self.done = self.sum.is_none();
                }
                Ok(Some(3 + take))
            }
        }
    }

    /// Reads the head of a frame.
    fn start(&mut self, b: &[u8]) -> Res<Option<usize>> {
        const MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
        if b.is_empty() {
            return Ok(None);
        }
        self.done = false;
        let known = b.len().min(4);
        let skipped = b[0] & 0xf0 == 0x50 && b[1..known] == [0x2a, 0x4d, 0x18][..known - 1];
        if !skipped && b[..known] != MAGIC[..known] {
            return Err(Broken);
        }
        if skipped {
            let Some(n) = b.get(4..8) else { return Ok(None) };
            self.step = Step::Skip(number(n));
            return Ok(Some(8));
        }
        let Some(&how) = b.get(4) else { return Ok(None) };
        let single = how & 0x20 != 0;
        let name = [0, 1, 2, 4][how as usize & 3];
        let length = [single as usize, 2, 4, 8][how as usize >> 6];
        let mut at = 5;
        let all = at + !single as usize + name + length;
        if b.len() < all {
            return Ok(None);
        }
        let mut window = 0;
        if !single {
            let w = b[at] as u64;
            window = (8 + (w & 7)) << (7 + (w >> 3));
            at += 1;
        }
        let named = number(&b[at..at + name]);
        at += name;
        self.size = (length > 0).then(|| number(&b[at..at + length]) + if length == 2 { 256 } else { 0 });
        if single {
            window = self.size.unwrap_or(0);
        }
        if how & 8 != 0 || named != 0 || window > MAX_WINDOW.max(self.known.len() as u64 * 5 / 4) {
            return Err(Broken);
        }
        self.window = window as usize;
        self.keep = self.window + self.known.len();
        self.past.clear();
        self.past.extend_from_slice(&self.known);
        self.sum = (how & 4 != 0).then(Hash::new);
        self.made = 0;
        self.offsets = [1, 4, 8];
        self.huffman = None;
        self.tables = [None, None, None];
        self.step = Step::Block;
        // An empty frame may have a window of nothing, and still a block.
        Ok(Some(all))
    }

    fn unpack(&mut self, b: &[u8]) -> Res<()> {
        let used = self.read_literals(b)?;
        let b = &b[used..];
        let (n, mut at) = match *b {
            [0, ..] => (0, 1),
            [x @ 1..=127, ..] => (x as usize, 1),
            [x @ 128..=254, y, ..] => ((x as usize - 128) << 8 | y as usize, 2),
            [255, x, y, ..] => ((x as usize | (y as usize) << 8) + 0x7f00, 3),
            _ => return Err(Broken),
        };
        if n == 0 {
            if at != b.len() {
                return Err(Broken);
            }
            self.past.extend_from_slice(&self.literals);
            return Ok(());
        }
        let modes = *b.get(at).ok_or(Broken)?;
        at += 1;
        if modes & 3 != 0 {
            return Err(Broken);
        }
        for i in 0..3 {
            let (usual, log, most) = USUAL[i];
            match modes >> (6 - 2 * i) & 3 {
                0 => self.tables[i] = Some(Fse::build(usual, [6, 5, 6][i])),
                1 => {
                    let s = *b.get(at).ok_or(Broken)?;
                    if s as usize > most {
                        return Err(Broken);
                    }
                    self.tables[i] = Some(Fse { log: 0, cells: vec![Cell { symbol: s, bits: 0, base: 0 }] });
                    at += 1;
                }
                2 => {
                    let (t, n) = Fse::read(&b[at..], log, most)?;
                    self.tables[i] = Some(t);
                    at += n;
                }
                _ if self.tables[i].is_none() => return Err(Broken),
                _ => {}
            }
        }
        let [Some(lt), Some(ot), Some(mt)] = &self.tables else { return Err(Broken) };
        let mut r = Back::new(&b[at..])?;
        let mut l = r.take(lt.log) as usize;
        let mut o = r.take(ot.log) as usize;
        let mut m = r.take(mt.log) as usize;
        let from = self.past.len();
        let mut lit = 0;
        for i in 0..n {
            let (lc, oc, mc) = (lt.cells[l], ot.cells[o], mt.cells[m]);
            let v = (1usize << oc.symbol) + r.take(oc.symbol) as usize;
            let (base, bits) = MATCHES[mc.symbol as usize];
            let long = base as usize + r.take(bits) as usize;
            let (base, bits) = LITERALS[lc.symbol as usize];
            let plain = base as usize + r.take(bits) as usize;
            if i + 1 < n {
                l = lc.base as usize + r.take(lc.bits) as usize;
                m = mc.base as usize + r.take(mc.bits) as usize;
                o = oc.base as usize + r.take(oc.bits) as usize;
            }
            let [a, b, c] = self.offsets;
            let offset = match (v, plain) {
                (1, 1..) => a,
                (1, 0) | (2, 1..) => {
                    self.offsets = [b, a, c];
                    b
                }
                (2, 0) | (3, 1..) => {
                    self.offsets = [c, a, b];
                    c
                }
                (3, 0) => {
                    self.offsets = [a.wrapping_sub(1), a, b];
                    a.wrapping_sub(1)
                }
                _ => {
                    self.offsets = [v - 3, a, b];
                    v - 3
                }
            };
            self.past.extend_from_slice(self.literals.get(lit..lit + plain).ok_or(Broken)?);
            lit += plain;
            let len = self.past.len();
            if offset == 0 || offset > len || len + long - from > MAX_BLOCK || r.left < 0 {
                return Err(Broken);
            }
            if offset >= long {
                self.past.extend_from_within(len - offset..len - offset + long);
            } else {
                for i in 0..long {
                    let c = self.past[len - offset + i];
                    self.past.push(c);
                }
            }
        }
        if r.left != 0 {
            return Err(Broken);
        }
        self.past.extend_from_slice(&self.literals[lit..]);
        Ok(())
    }

    /// Fills `literals`, and returns how long their section is.
    fn read_literals(&mut self, b: &[u8]) -> Res<usize> {
        let first = *b.first().ok_or(Broken)?;
        let (kind, how) = (first & 3, first >> 2 & 3);
        self.literals.clear();
        if kind < 2 {
            let (head, shift) = [(1, 3), (2, 4), (1, 3), (3, 4)][how as usize];
            let size = number(b.get(..head).ok_or(Broken)?) as usize >> shift;
            if size > MAX_BLOCK {
                return Err(Broken);
            }
            if kind == 1 {
                self.literals.resize(size, *b.get(head).ok_or(Broken)?);
                return Ok(head + 1);
            }
            self.literals.extend_from_slice(b.get(head..head + size).ok_or(Broken)?);
            return Ok(head + size);
        }
        let (head, bits) = [(3, 10), (3, 10), (4, 14), (5, 18)][how as usize];
        let v = number(b.get(..head).ok_or(Broken)?) >> 4;
        let mask = (1u64 << bits) - 1;
        let (size, packed) = ((v & mask) as usize, (v >> bits & mask) as usize);
        let mut b = b.get(head..head + packed).ok_or(Broken)?;
        if size > MAX_BLOCK {
            return Err(Broken);
        }
        if kind == 2 {
            let (h, n) = Huffman::read(b)?;
            self.huffman = Some(h);
            b = &b[n..];
        }
        let h = self.huffman.as_ref().ok_or(Broken)?;
        if how == 0 {
            h.unpack(b, size, &mut self.literals)?;
        } else {
            let each = size.div_ceil(4);
            let (jump, mut rest) = b.split_at_checked(6).ok_or(Broken)?;
            for i in 0..4 {
                let n = if i < 3 { number(&jump[2 * i..2 * i + 2]) as usize } else { rest.len() };
                let (now, then) = rest.split_at_checked(n).ok_or(Broken)?;
                let size = if i < 3 { each } else { size.checked_sub(3 * each).ok_or(Broken)? };
                h.unpack(now, size, &mut self.literals)?;
                rest = then;
            }
        }
        Ok(head + packed)
    }
}

fn number(b: &[u8]) -> u64 {
    b.iter().rev().fold(0, |n, &b| n << 8 | b as u64)
}

/// Reads bits from the end of some bytes to their beginning.
struct Back<'a> {
    b: &'a [u8],
    /// How many bits are left. Less than none if too many were taken.
    left: isize,
}
impl<'a> Back<'a> {
    fn new(b: &'a [u8]) -> Res<Back<'a>> {
        // The highest bit that is set only marks the end.
        let last = *b.last().filter(|b| **b != 0).ok_or(Broken)?;
        Ok(Back { b, left: b.len() as isize * 8 - last.leading_zeros() as isize - 1 })
    }
    /// The next bits without taking them. Zeros follow the end.
    #[inline]
    fn see(&self, n: u8) -> u64 {
        let at = self.left - n as isize;
        let (word, shift) = if at >= 0 {
            let (i, s) = (at as usize / 8, at as usize % 8);
            let w = match self.b.get(i..i + 8) {
                Some(w) => u64::from_le_bytes(w.try_into().unwrap_or_default()),
                None => number(self.b.get(i..).unwrap_or(&[])),
            };
            (w >> s, 0)
        } else if self.left > 0 {
            (number(&self.b[..self.b.len().min(8)]) & ((1 << self.left) - 1), -at)
        } else {
            (0, 0)
        };
        word << shift & ((1 << n) - 1)
    }
    #[inline]
    fn take(&mut self, n: u8) -> u64 {
        let v = self.see(n);
        self.left -= n as isize;
        v
    }
}

#[derive(Clone, Copy, Default)]
struct Cell {
    symbol: u8,
    bits: u8,
    base: u16,
}
/// A table of finite state entropy.
struct Fse {
    log: u8,
    cells: Vec<Cell>,
}
impl Fse {
    /// From the shares of the symbols, where -1 is less than one.
    fn build(shares: &[i16], log: u8) -> Fse {
        let size = 1usize << log;
        let mut cells = vec![Cell::default(); size];
        let mut next = [0u16; 256];
        let mut high = size;
        for (s, &n) in shares.iter().enumerate() {
            next[s] = n.unsigned_abs();
            if n < 0 {
                high -= 1;
                cells[high].symbol = s as u8;
            }
        }
        let mut at = 0;
        for (s, &n) in shares.iter().enumerate() {
            for _ in 0..n.max(0) {
                cells[at].symbol = s as u8;
                loop {
                    at = (at + (size >> 1) + (size >> 3) + 3) & (size - 1);
                    if at < high {
                        break;
                    }
                }
            }
        }
        for c in &mut cells {
            let n = next[c.symbol as usize];
            next[c.symbol as usize] += 1;
            c.bits = log - n.ilog2() as u8;
            c.base = ((n as usize) << c.bits).wrapping_sub(size) as u16;
        }
        Fse { log, cells }
    }
    /// Reads the shares of a table. Also returns their size.
    fn read(b: &[u8], max_log: u8, most: usize) -> Res<(Fse, usize)> {
        let mut at = 0;
        let mut take = |n: usize| {
            let i = at / 8;
            let v = number(&b[i.min(b.len())..b.len().min(i + 8)]) >> (at % 8) & ((1 << n) - 1);
            at += n;
            (v as usize, at)
        };
        let log = take(4).0 as u8 + 5;
        if log > max_log {
            return Err(Broken);
        }
        let mut left = 1usize << log;
        let mut shares: Vec<i16> = Vec::new();
        let mut end = 4;
        while left > 0 {
            if shares.len() > most {
                return Err(Broken);
            }
            let bits = (left + 1).ilog2() as usize + 1;
            let less = (1 << bits) - 2 - left;
            let (mut v, e) = take(bits - 1);
            end = e;
            if v >= less {
                let (high, e) = take(1);
                end = e;
                if high == 1 {
                    v += (1 << (bits - 1)) - less;
                }
            }
            let share = v as i16 - 1;
            left = left.checked_sub(share.unsigned_abs() as usize).ok_or(Broken)?;
            shares.push(share);
            while share == 0 {
                let (n, e) = take(2);
                end = e;
                shares.resize(shares.len() + n, 0);
                if n < 3 {
                    break;
                }
                if shares.len() > most {
                    return Err(Broken);
                }
            }
        }
        let used = end.div_ceil(8);
        if shares.len() > most + 1 || used > b.len() {
            return Err(Broken);
        }
        Ok((Fse::build(&shares, log), used))
    }
}

struct Huffman {
    log: u8,
    /// The symbol that some bits begin with, and how many are its own.
    cells: Vec<(u8, u8)>,
}
impl Huffman {
    fn read(b: &[u8]) -> Res<(Huffman, usize)> {
        let (&head, b) = b.split_first().ok_or(Broken)?;
        let mut weights = Vec::new();
        let used;
        if head >= 128 {
            let n = head as usize - 127;
            used = n.div_ceil(2);
            let b = b.get(..used).ok_or(Broken)?;
            weights.extend(b.iter().flat_map(|b| [b >> 4, b & 15]).take(n));
        } else {
            used = head as usize;
            let b = b.get(..used).ok_or(Broken)?;
            let (t, n) = Fse::read(b, 6, 255)?;
            let mut r = Back::new(&b[n..])?;
            // Two states take turns.
            let mut now = t.cells[r.take(t.log) as usize];
            let mut then = t.cells[r.take(t.log) as usize];
            loop {
                weights.push(now.symbol);
                let next = now.base as u64 + r.take(now.bits);
                if r.left < 0 {
                    weights.push(then.symbol);
                    break;
                }
                if weights.len() > 254 {
                    return Err(Broken);
                }
                (now, then) = (then, t.cells[next as usize]);
            }
        }
        if weights.iter().any(|w| *w > 11) {
            return Err(Broken);
        }
        let sum: usize = weights.iter().filter(|w| **w > 0).map(|w| 1 << (w - 1)).sum();
        if sum == 0 || weights.len() > 255 {
            return Err(Broken);
        }
        let log = sum.ilog2() as u8 + 1;
        let rest = (1usize << log) - sum;
        if log > 11 || !rest.is_power_of_two() {
            return Err(Broken);
        }
        weights.push(rest.ilog2() as u8 + 1);
        let mut cells = Vec::with_capacity(1 << log);
        for w in 1..=log {
            for (s, _) in weights.iter().enumerate().filter(|x| *x.1 == w) {
                cells.resize(cells.len() + (1 << (w - 1)), (s as u8, log + 1 - w));
            }
        }
        Ok((Huffman { log, cells }, used + 1))
    }
    fn unpack(&self, b: &[u8], size: usize, out: &mut Vec<u8>) -> Res<()> {
        let mut r = Back::new(b)?;
        for _ in 0..size {
            let (s, n) = self.cells[r.see(self.log) as usize];
            r.left -= n as isize;
            out.push(s);
        }
        if r.left == 0 { Ok(()) } else { Err(Broken) }
    }
}

/// The usual shares, the largest table and the highest symbol.
const USUAL: [(&[i16], u8, usize); 3] = [
    (&[4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1, 1, 1, -1, -1, -1, -1], 9, 35),
    (&[1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1], 8, 31),
    (
        &[
            1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1,
            -1, -1,
        ],
        9,
        52,
    ),
];
/// What the codes of lengths begin at, and how many bits are added.
const LITERALS: [(u32, u8); 36] = [
    (0, 0), (1, 0), (2, 0), (3, 0), (4, 0), (5, 0), (6, 0), (7, 0), (8, 0), (9, 0), (10, 0), (11, 0), (12, 0), (13, 0), (14, 0), (15, 0),
    (16, 1), (18, 1), (20, 1), (22, 1), (24, 2), (28, 2), (32, 3), (40, 3), (48, 4), (64, 6), (128, 7), (256, 8), (512, 9), (1024, 10),
    (2048, 11), (4096, 12), (8192, 13), (16384, 14), (32768, 15), (65536, 16),
];
const MATCHES: [(u32, u8); 53] = [
    (3, 0), (4, 0), (5, 0), (6, 0), (7, 0), (8, 0), (9, 0), (10, 0), (11, 0), (12, 0), (13, 0), (14, 0), (15, 0), (16, 0), (17, 0), (18, 0),
    (19, 0), (20, 0), (21, 0), (22, 0), (23, 0), (24, 0), (25, 0), (26, 0), (27, 0), (28, 0), (29, 0), (30, 0), (31, 0), (32, 0), (33, 0), (34, 0),
    (35, 1), (37, 1), (39, 1), (41, 1), (43, 2), (47, 2), (51, 3), (59, 3), (67, 4), (83, 4), (99, 5), (131, 7), (259, 8), (515, 9), (1027, 10),
    (2051, 11), (4099, 12), (8195, 13), (16387, 14), (32771, 15), (65539, 16),
];

/// XXH64, the checksum of frames.
struct Hash {
    lanes: [u64; 4],
    part: Vec<u8>,
    len: u64,
}
const P: [u64; 5] = [0x9E3779B185EBCA87, 0xC2B2AE3D27D4EB4F, 0x165667B19E3779F9, 0x85EBCA77C2B2AE63, 0x27D4EB2F165667C5];
fn round(lane: u64, word: u64) -> u64 {
    lane.wrapping_add(word.wrapping_mul(P[1])).rotate_left(31).wrapping_mul(P[0])
}
impl Hash {
    fn new() -> Hash {
        Hash { lanes: [P[0].wrapping_add(P[1]), P[1], 0, 0u64.wrapping_sub(P[0])], part: Vec::new(), len: 0 }
    }
    fn stripe(&mut self, b: &[u8]) {
        for (l, w) in self.lanes.iter_mut().zip(b.chunks_exact(8)) {
            *l = round(*l, number(w));
        }
    }
    fn push(&mut self, mut b: &[u8]) {
        self.len += b.len() as u64;
        if !self.part.is_empty() {
            let n = b.len().min(32 - self.part.len());
            self.part.extend_from_slice(&b[..n]);
            b = &b[n..];
            if self.part.len() < 32 {
                return;
            }
            let p = std::mem::take(&mut self.part);
            self.stripe(&p);
        }
        let all = b.chunks_exact(32);
        self.part.extend_from_slice(all.remainder());
        all.for_each(|c| self.stripe(c));
    }
    fn finish(&self) -> u64 {
        let l = self.lanes;
        let mut h = if self.len >= 32 {
            let h = l[0].rotate_left(1).wrapping_add(l[1].rotate_left(7)).wrapping_add(l[2].rotate_left(12)).wrapping_add(l[3].rotate_left(18));
            l.iter().fold(h, |h, l| (h ^ round(0, *l)).wrapping_mul(P[0]).wrapping_add(P[3]))
        } else {
            P[4]
        };
        h = h.wrapping_add(self.len);
        let words = self.part.chunks_exact(8);
        let rest = words.remainder();
        for w in words {
            h = (h ^ round(0, number(w))).rotate_left(27).wrapping_mul(P[0]).wrapping_add(P[3]);
        }
        let rest = match rest.split_at_checked(4) {
            Some((w, r)) => {
                h = (h ^ number(w).wrapping_mul(P[0])).rotate_left(23).wrapping_mul(P[1]).wrapping_add(P[2]);
                r
            }
            None => rest,
        };
        for b in rest {
            h = (h ^ (*b as u64).wrapping_mul(P[4])).rotate_left(11).wrapping_mul(P[0]);
        }
        h = (h ^ h >> 33).wrapping_mul(P[1]);
        h = (h ^ h >> 29).wrapping_mul(P[2]);
        h ^ h >> 32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpack(b: &[u8], step: usize) -> Res<Vec<u8>> {
        let (mut z, mut out) = (Zstd::new(Vec::new()), Vec::new());
        for c in b.chunks(step) {
            z.push(c, &mut out)?;
        }
        if z.is_done() { Ok(out.concat()) } else { Err(Broken) }
    }

    #[test]
    fn frames() {
        // Raw, repeated and skipped.
        let raw = [0x28, 0xb5, 0x2f, 0xfd, 0x20, 6, 0x18, 0, 0, b'a', b'b', b'c', 0x1b, 0, 0, b'x', 0x50, 0x2a, 0x4d, 0x18, 2, 0, 0, 0, 9, 9];
        for step in [1, 5, 100] {
            assert_eq!(unpack(&raw, step).as_deref(), Ok(&b"abcxxx"[..]));
        }
        assert_eq!(unpack(&raw[..15], 9), Err(Broken));
        assert_eq!(unpack(b"hello", 9), Err(Broken));
    }

    #[test]
    fn checksums() {
        let h = |s: &[u8]| {
            let mut h = Hash::new();
            s.chunks(7).for_each(|c| h.push(c));
            h.finish()
        };
        assert_eq!(h(b""), 0xEF46DB3751D8E999);
        assert_eq!(h(b"abc"), 0x44BC2CF5AD770999);
    }

    /// Files made by the reference tool: `RUSTIUM_ZSTD=DIR` with pairs of `x`
    /// and `x.zst`.
    #[test]
    #[ignore]
    fn files() {
        let dir = std::env::var("RUSTIUM_ZSTD").unwrap();
        for f in std::fs::read_dir(dir).unwrap() {
            let p = f.unwrap().path();
            if p.extension().is_some_and(|e| e == "zst") {
                let (packed, plain) = (std::fs::read(&p).unwrap(), std::fs::read(p.with_extension("")).unwrap());
                let start = std::time::Instant::now();
                for step in [977, 1 << 20] {
                    assert!(unpack(&packed, step).is_ok_and(|b| b == plain), "{p:?} {step}");
                }
                eprintln!("{p:?} {} in {:?}", plain.len(), start.elapsed());
            }
        }
    }
}
