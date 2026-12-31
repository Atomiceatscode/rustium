//! Machine code for instructions on vectors, with what every processor of the
//! last fifteen years has (SSE4.2).

use super::*;

/// Registers that never keep anything.
const T0: X = 0;
const T1: X = 1;
const T2: X = 2;

/// `pcmpeq` and the like by their opcodes, for lanes of 8 to 64 bits.
const EQUAL: [&[u8]; 4] = [&[0x74], &[0x75], &[0x76], &[0x38, 0x29]];
const GREATER: [&[u8]; 4] = [&[0x64], &[0x65], &[0x66], &[0x38, 0x37]];
const LEAST: [&[u8]; 3] = [&[0xda], &[0x38, 0x3a], &[0x38, 0x3b]];
const MOST: [&[u8]; 3] = [&[0xde], &[0x38, 0x3e], &[0x38, 0x3f]];
const MINUS: [&[u8]; 4] = [&[0xf8], &[0xf9], &[0xfa], &[0xfb]];

/// Instructions that the processor has just like that: the prefix, the opcode
/// after `0f`, whether the operands change places and whether that makes no
/// difference.
fn direct(sub: u32) -> Option<(u8, &'static [u8], bool, bool)> {
    const NO: bool = false;
    const YES: bool = true;
    let (op, swaps, either): (&[u8], bool, bool) = match sub {
        0x4e => (&[0xdb], NO, YES),
        0x4f => (&[0xdf], YES, NO),
        0x50 => (&[0xeb], NO, YES),
        0x51 => (&[0xef], NO, YES),
        0x6e => (&[0xfc], NO, YES),
        0x6f => (&[0xec], NO, YES),
        0x70 => (&[0xdc], NO, YES),
        0x71 => (&[0xf8], NO, NO),
        0x72 => (&[0xe8], NO, NO),
        0x73 => (&[0xd8], NO, NO),
        0x76 => (&[0x38, 0x38], NO, YES),
        0x77 => (&[0xda], NO, YES),
        0x78 => (&[0x38, 0x3c], NO, YES),
        0x79 => (&[0xde], NO, YES),
        0x7b => (&[0xe0], NO, YES),
        0x8e => (&[0xfd], NO, YES),
        0x8f => (&[0xed], NO, YES),
        0x90 => (&[0xdd], NO, YES),
        0x91 => (&[0xf9], NO, NO),
        0x92 => (&[0xe9], NO, NO),
        0x93 => (&[0xd9], NO, NO),
        0x95 => (&[0xd5], NO, YES),
        0x96 => (&[0xea], NO, YES),
        0x97 => (&[0x38, 0x3a], NO, YES),
        0x98 => (&[0xee], NO, YES),
        0x99 => (&[0x38, 0x3e], NO, YES),
        0x9b => (&[0xe3], NO, YES),
        0xae => (&[0xfe], NO, YES),
        0xb1 => (&[0xfa], NO, NO),
        0xb5 => (&[0x38, 0x40], NO, YES),
        0xb6 => (&[0x38, 0x39], NO, YES),
        0xb7 => (&[0x38, 0x3b], NO, YES),
        0xb8 => (&[0x38, 0x3d], NO, YES),
        0xb9 => (&[0x38, 0x3f], NO, YES),
        0xba => (&[0xf5], NO, YES),
        0xce => (&[0xd4], NO, YES),
        0xd1 => (&[0xfb], NO, NO),
        0x65 => (&[0x63], NO, NO),
        0x66 => (&[0x67], NO, NO),
        0x85 => (&[0x6b], NO, NO),
        0x86 => (&[0x38, 0x2b], NO, NO),
        // Equal and greater.
        0x23 | 0x2d | 0x37 => (EQUAL[(sub as usize - 0x23) / 10], NO, YES),
        0x25 | 0x2f | 0x39 => (GREATER[(sub as usize - 0x25) / 10], YES, NO),
        0x27 | 0x31 | 0x3b => (GREATER[(sub as usize - 0x27) / 10], NO, NO),
        0xd6 => (EQUAL[3], NO, YES),
        0xd8 => (GREATER[3], YES, NO),
        0xd9 => (GREATER[3], NO, NO),
        // Numbers.
        0xe4 | 0xf0 => (&[0x58], NO, NO),
        0xe5 | 0xf1 => (&[0x5c], NO, NO),
        0xe6 | 0xf2 => (&[0x59], NO, NO),
        0xe7 | 0xf3 => (&[0x5e], NO, NO),
        0xea | 0xf6 => (&[0x5d], YES, NO),
        0xeb | 0xf7 => (&[0x5f], YES, NO),
        0x112 => (&[0x38, 0x04], YES, NO),
        _ => return None,
    };
    Some((if (0xe4..=0xeb).contains(&sub) { 0 } else { 0x66 }, op, swaps, either))
}

/// Whether an instruction only takes one vector.
pub fn is_unary(sub: u16) -> bool {
    matches!(
        sub,
        0x4d | 0x5e..=0x62 | 0x67..=0x6a | 0x74 | 0x75 | 0x7a | 0x7c..=0x81 | 0x87..=0x8a | 0x94 | 0xa0 | 0xa1 | 0xa7..=0xaa
            | 0xc0 | 0xc1 | 0xc7..=0xca | 0xe0 | 0xe1 | 0xe3 | 0xec | 0xed | 0xef | 0xf8..=0xff | 0x101..=0x104
    )
}
/// Which bytes of two vectors an instruction takes that interleaves lanes of
/// `n` bytes.
fn interleaved(n: usize, high: bool) -> [u8; 16] {
    std::array::from_fn(|i| {
        let (lane, at) = (i / n, i % n);
        let half = if high { 8 } else { 0 };
        let second = if lane % 2 == 1 { 16 } else { 0 };
        (lane / 2 * n + at + half + second) as u8
    })
}
fn four(v: u32) -> u128 {
    let v = v as u128;
    v | v << 32 | v << 64 | v << 96
}
fn twice(v: f64) -> u128 {
    let v = v.to_bits() as u128;
    v | v << 64
}

impl Gen<'_> {
    /// An instruction with the prefix `66` and `0f`.
    fn p(&mut self, op: &[u8], d: X, s: X) {
        self.with(0x66, op, d, s);
    }
    fn with(&mut self, prefix: u8, op: &[u8], d: X, s: X) {
        let (mut all, n) = ([0x0f; 3], op.len() + 1);
        all[1..n].copy_from_slice(op);
        self.a.any(prefix, false, &all[..n], d, s);
    }
    /// The same with a number at the end.
    fn pi(&mut self, op: &[u8], d: X, s: X, by: u8) {
        self.p(op, d, s);
        self.a.tail(by);
    }
    /// Copies lanes of 32 bits.
    fn lanes(&mut self, d: X, s: X, which: u8) {
        self.pi(&[0x70], d, s, which);
    }
    fn zero(&mut self, d: X) {
        self.p(&[0xef], d, d);
    }
    fn ones(&mut self, d: X) {
        self.p(&[0x76], d, d);
    }
    fn invert(&mut self, d: X, with: X) {
        self.ones(with);
        self.p(&[0xef], d, with);
    }
    /// `psll`, `psrl` or `psra` (6, 2, 4) of lanes of 16, 32 or 64 bits.
    fn shift_lanes(&mut self, bits: u8, op: u8, d: X, by: u8) {
        self.a.any(0x66, false, &[0x0f, [0x71, 0x72, 0x73][bits as usize / 32]], op, d);
        self.a.tail(by);
    }
    fn constant(&mut self, d: X, v: u128) {
        let l = match self.constants.iter().find(|c| c.1 == v) {
            Some(c) => c.0,
            None => {
                let l = self.a.label();
                self.constants.push((l, v));
                l
            }
        };
        self.a.address(RDX, l);
        self.a.load_wide(d, M(RDX, 0));
    }

    fn v(&mut self, s: u16, or: X) -> X {
        if let Loc::V(x) = self.loc[s as usize] {
            return x;
        }
        self.a.load_wide(or, self.mem(s as usize));
        or
    }
    fn v_to(&mut self, s: u16, to: X) {
        let x = self.v(s, to);
        self.a.movaps(to, x);
    }
    fn into_v(&self, s: u16, or: X) -> X {
        if let Loc::V(x) = self.loc[s as usize] { x } else { or }
    }
    fn set_v(&mut self, s: u16, x: X) {
        match self.loc[s as usize] {
            Loc::V(d) => self.a.movaps(d, x),
            _ => self.a.store_wide(self.mem(s as usize), x),
        }
        self.changed(s);
        self.changed(s + 1);
    }

    pub(super) fn copy_wide(&mut self, from: u16, to: u16) {
        let x = self.v(from, T0);
        self.set_v(to, x);
    }
    pub(super) fn select_wide(&mut self, i: &Ins) {
        self.compare(i.imm as u16, Err(0), false);
        self.v_to(i.b, T0);
        let done = self.a.label();
        self.a.jcc(Cc::NE, done);
        self.v_to(i.c, T0);
        self.a.bind(done);
        self.set_v(i.a, T0);
    }
    pub(super) fn constant_wide(&mut self, a: u16, v: u128) {
        let d = self.into_v(a, T0);
        match v {
            0 => self.zero(d),
            u128::MAX => self.ones(d),
            _ => self.constant(d, v),
        }
        self.set_v(a, d);
    }
    /// A global whose place is in `rax`.
    pub(super) fn global_wide(&mut self, i: &Ins) {
        if i.op == Op::GlobalSet2 {
            let x = self.v(i.b, T0);
            self.a.store_wide(M(RAX, 0), x);
        } else {
            let d = self.into_v(i.a, T0);
            self.a.load_wide(d, M(RAX, 0));
            self.set_v(i.a, d);
        }
    }

    pub(super) fn vector(&mut self, i: &Ins) {
        let sub = i.imm as u16 as u32;
        let third = (i.imm >> 16) as u16;
        if let Some((prefix, op, swaps, either)) = direct(sub) {
            let (b, c) = if swaps { (i.c, i.b) } else { (i.b, i.c) };
            let mut d = self.into_v(i.a, T0);
            let mut s = self.v(c, T1);
            if s == d && b != c {
                if either {
                    s = self.v(b, T1);
                } else {
                    d = T0;
                    self.v_to(b, d);
                }
            } else {
                self.v_to(b, d);
            }
            self.with(prefix, op, d, s);
            return self.set_v(i.a, d);
        }
        // Everything else is made in the first of the free ones.
        match sub {
            // Lanes by their number.
            0x0e | 0x100 => {
                self.constant(T1, four(0x7070_7070));
                let c = self.v(i.c, T0);
                self.p(&[0xdc], T1, c);
                self.v_to(i.b, T0);
                self.p(&[0x38, 0x00], T0, T1);
            }
            0x23..=0x40 => {
                let (lane, k) = ((sub as usize - 0x23) / 10, (sub - 0x23) % 10);
                // Not equal, and what is not greater.
                if matches!(k, 1 | 6 | 8) {
                    let (b, c) = if k == 8 { (i.c, i.b) } else { (i.b, i.c) };
                    self.v_to(b, T0);
                    let c = self.v(c, T1);
                    self.p(if k == 1 { EQUAL[lane] } else { GREATER[lane] }, T0, c);
                    self.invert(T0, T1);
                } else {
                    self.v_to(i.b, T0);
                    let c = self.v(i.c, T1);
                    self.p(if matches!(k, 5 | 7) { LEAST[lane] } else { MOST[lane] }, T0, c);
                    let b = self.v(i.b, T1);
                    self.p(EQUAL[lane], T0, b);
                    if matches!(k, 3 | 5) {
                        self.invert(T0, T1);
                    }
                }
            }
            0xd7 | 0xda | 0xdb => {
                let (b, c) = if sub == 0xdb { (i.c, i.b) } else { (i.b, i.c) };
                self.v_to(b, T0);
                let c = self.v(c, T1);
                self.p(if sub == 0xd7 { EQUAL[3] } else { GREATER[3] }, T0, c);
                self.invert(T0, T1);
            }
            0x41..=0x4c => {
                let (prefix, k) = if sub < 0x47 { (0, sub - 0x41) } else { (0x66, sub - 0x47) };
                let (b, c) = if matches!(k, 3 | 5) { (i.c, i.b) } else { (i.b, i.c) };
                self.v_to(b, T0);
                let c = self.v(c, T1);
                self.with(prefix, &[0xc2], T0, c);
                self.a.tail([0, 4, 1, 1, 2, 2][k as usize]);
            }
            0x4d => {
                self.v_to(i.b, T0);
                self.invert(T0, T1);
            }
            // One or the other, bit by bit.
            0x52 | 0x109..=0x10c => {
                self.v_to(i.b, T0);
                let c = self.v(i.c, T1);
                self.p(&[0xef], T0, c);
                let m = self.v(third, T2);
                self.p(&[0xdb], T0, m);
                self.p(&[0xef], T0, c);
            }
            0x5e | 0x5f => {
                let b = self.v(i.b, T0);
                self.with(if sub == 0x5e { 0x66 } else { 0 }, &[0x5a], T0, b);
            }
            0x60 | 0x80 | 0xa0 => {
                let b = self.v(i.b, T0);
                self.p(&[0x38, 0x1c + (sub as u8 - 0x60) / 0x20], T0, b);
            }
            0x61 | 0x81 | 0xa1 | 0xc1 => {
                let b = self.v(i.b, T1);
                self.zero(T0);
                self.p(MINUS[(sub as usize - 0x61) / 0x20], T0, b);
            }
            0xc0 => {
                self.v_to(i.b, T0);
                self.zero(T1);
                self.p(GREATER[3], T1, T0);
                self.p(&[0xef], T0, T1);
                self.p(MINUS[3], T0, T1);
            }
            // Counts bits by looking up both halves of every byte.
            0x62 => {
                let table = u128::from_le_bytes([0, 1, 1, 2, 1, 2, 2, 3, 1, 2, 2, 3, 2, 3, 3, 4]);
                self.v_to(i.b, T0);
                self.constant(T1, four(0x0f0f_0f0f));
                self.a.movaps(T2, T0);
                self.p(&[0xdb], T2, T1);
                self.shift_lanes(16, 2, T0, 4);
                self.p(&[0xdb], T0, T1);
                self.constant(T1, table);
                self.p(&[0x38, 0x00], T1, T2);
                self.constant(T2, table);
                self.p(&[0x38, 0x00], T2, T0);
                self.a.movaps(T0, T1);
                self.p(&[0xfc], T0, T2);
            }
            0x67..=0x6a | 0x74 | 0x75 | 0x7a | 0x94 => {
                let (op, how) = match sub {
                    0x67..=0x6a => (0x08, [2, 1, 3, 0][sub as usize - 0x67]),
                    0x74 => (0x09, 2),
                    0x75 => (0x09, 1),
                    0x7a => (0x09, 3),
                    _ => (0x09, 0),
                };
                let b = self.v(i.b, T0);
                self.pi(&[0x3a, op], T0, b, 8 | how);
            }
            // Sums of neighbours.
            0x7c => {
                self.ones(T0);
                self.p(&[0x38, 0x1c], T0, T0);
                let b = self.v(i.b, T1);
                self.p(&[0x38, 0x04], T0, b);
            }
            0x7d => {
                self.v_to(i.b, T0);
                self.ones(T1);
                self.p(&[0x38, 0x1c], T1, T1);
                self.p(&[0x38, 0x04], T0, T1);
            }
            0x7e => {
                self.v_to(i.b, T0);
                self.ones(T1);
                self.shift_lanes(16, 2, T1, 15);
                self.p(&[0xf5], T0, T1);
            }
            0x7f => {
                self.v_to(i.b, T0);
                self.a.movaps(T1, T0);
                self.shift_lanes(32, 2, T1, 16);
                self.shift_lanes(32, 6, T0, 16);
                self.shift_lanes(32, 2, T0, 16);
                self.p(&[0xfe], T0, T1);
            }
            0x82 | 0x111 => {
                self.v_to(i.b, T0);
                let c = self.v(i.c, T1);
                self.p(&[0x38, 0x0b], T0, c);
                // One times one does not fit.
                self.ones(T1);
                self.shift_lanes(16, 6, T1, 15);
                self.p(EQUAL[1], T1, T0);
                self.p(&[0xef], T0, T1);
            }
            0x87..=0x8a | 0xa7..=0xaa | 0xc7..=0xca => self.widen(T0, i.b, (sub - 0x87) / 0x20, (sub - 0x87) % 0x20),
            0x9c..=0x9f | 0xbc..=0xbf => {
                let (lane, k) = ((sub - 0x9c) / 0x20, (sub - 0x9c) % 0x20);
                self.widen(T0, i.b, lane, k);
                self.widen(T1, i.c, lane, k);
                self.p(if lane == 0 { &[0xd5] } else { &[0x38, 0x40] }, T0, T1);
            }
            0xdc..=0xdf => {
                let k = sub - 0xdc;
                let which = if k % 2 == 0 { 0x50 } else { 0xfa };
                let b = self.v(i.b, T0);
                self.lanes(T0, b, which);
                let c = self.v(i.c, T1);
                self.lanes(T1, c, which);
                self.p(if k < 2 { &[0x38, 0x28] } else { &[0xf4] }, T0, T1);
            }
            0xd5 => {
                // The upper halves only matter for the upper half.
                self.v_to(i.b, T1);
                self.shift_lanes(64, 2, T1, 32);
                let c = self.v(i.c, T2);
                self.p(&[0xf4], T1, c);
                self.a.movaps(T0, c);
                self.shift_lanes(64, 2, T0, 32);
                let b = self.v(i.b, T2);
                self.p(&[0xf4], T0, b);
                self.p(&[0xd4], T1, T0);
                self.shift_lanes(64, 6, T1, 32);
                self.v_to(i.b, T0);
                let c = self.v(i.c, T2);
                self.p(&[0xf4], T0, c);
                self.p(&[0xd4], T0, T1);
            }
            0xe0 | 0xe1 | 0xec | 0xed => {
                let bits = if sub < 0xe8 { 32 } else { 64 };
                let clears = matches!(sub, 0xe0 | 0xec);
                self.v_to(i.b, T0);
                self.ones(T1);
                if clears {
                    self.shift_lanes(bits, 2, T1, 1);
                } else {
                    self.shift_lanes(bits, 6, T1, bits - 1);
                }
                self.p(if clears { &[0xdb] } else { &[0xef] }, T0, T1);
            }
            0xe3 | 0xef => {
                let b = self.v(i.b, T0);
                self.with(if sub == 0xe3 { 0 } else { 0x66 }, &[0x51], T0, b);
            }
            // The smaller and the larger one, with care for zeros and for what
            // is not a number.
            0xe8 | 0xf4 | 0x10d | 0x10f => {
                let p = if matches!(sub, 0xe8 | 0x10d) { 0 } else { 0x66 };
                self.v_to(i.b, T0);
                self.v_to(i.c, T1);
                self.a.movaps(T2, T0);
                self.with(p, &[0x5d], T0, T1);
                self.with(p, &[0x5d], T1, T2);
                self.with(p, &[0x56], T0, T1);
                self.zero(T1);
                self.with(p, &[0x5c], T0, T1);
                self.canonical(p);
            }
            0xe9 | 0xf5 | 0x10e | 0x110 => {
                let p = if matches!(sub, 0xe9 | 0x10e) { 0 } else { 0x66 };
                self.v_to(i.b, T0);
                self.v_to(i.c, T1);
                self.a.movaps(T2, T0);
                self.with(p, &[0x5f], T0, T1);
                self.with(p, &[0x5f], T1, T2);
                self.with(p, &[0x57], T1, T0);
                self.with(p, &[0x56], T0, T1);
                self.with(p, &[0x5c], T0, T1);
                self.canonical(p);
            }
            0xfa => {
                let b = self.v(i.b, T0);
                self.with(0, &[0x5b], T0, b);
            }
            0xfb => {
                self.v_to(i.b, T0);
                self.a.movaps(T1, T0);
                self.shift_lanes(32, 6, T0, 16);
                self.shift_lanes(32, 2, T0, 16);
                self.shift_lanes(32, 2, T1, 16);
                self.with(0, &[0x5b], T0, T0);
                self.with(0, &[0x5b], T1, T1);
                self.constant(T2, four(65536f32.to_bits()));
                self.with(0, &[0x59], T1, T2);
                self.with(0, &[0x58], T0, T1);
            }
            0xf8 | 0x101 => {
                self.v_to(i.b, T0);
                self.a.movaps(T1, T0);
                self.with(0, &[0xc2], T1, T1);
                self.a.tail(0);
                self.p(&[0xdb], T0, T1);
                self.p(&[0xef], T1, T0);
                self.with(0xf3, &[0x5b], T0, T0);
                // Set where a number above zero has become one below.
                self.p(&[0xdb], T1, T0);
                self.shift_lanes(32, 4, T1, 31);
                self.p(&[0xef], T0, T1);
            }
            0xf9 | 0x102 => {
                self.v_to(i.b, T0);
                self.zero(T1);
                self.with(0, &[0x5f], T0, T1);
                self.a.movaps(T1, T0);
                self.constant(T2, four(2147483648f32.to_bits()));
                self.with(0, &[0x5c], T1, T2);
                self.with(0xf3, &[0x5b], T0, T0);
                self.with(0, &[0xc2], T2, T1);
                self.a.tail(2);
                self.with(0xf3, &[0x5b], T1, T1);
                self.p(&[0xef], T1, T2);
                self.zero(T2);
                self.p(&[0x38, 0x3d], T1, T2);
                self.p(&[0xfe], T0, T1);
            }
            0xfc | 0x103 => {
                self.v_to(i.b, T0);
                self.a.movaps(T1, T0);
                self.pi(&[0xc2], T1, T1, 0);
                self.constant(T2, twice(2147483647f64));
                self.p(&[0xdb], T1, T2);
                self.p(&[0x5d], T0, T1);
                self.p(&[0xe6], T0, T0);
            }
            0xfd | 0x104 => {
                self.v_to(i.b, T0);
                self.zero(T1);
                self.p(&[0x5f], T0, T1);
                self.constant(T2, twice(4294967295f64));
                self.p(&[0x5d], T0, T2);
                self.pi(&[0x3a, 0x09], T0, T0, 11);
                self.constant(T2, twice(4503599627370496f64));
                self.p(&[0x58], T0, T2);
                self.with(0, &[0xc6], T0, T1);
                self.a.tail(0x88);
            }
            0xfe => {
                let b = self.v(i.b, T0);
                self.with(0xf3, &[0xe6], T0, b);
            }
            0xff => {
                self.v_to(i.b, T0);
                self.constant(T1, four(0x4330_0000));
                self.p(&[0x62], T0, T1);
                self.constant(T1, twice(4503599627370496f64));
                self.p(&[0x5c], T0, T1);
            }
            0x105..=0x108 => {
                let p = if sub < 0x107 { 0 } else { 0x66 };
                self.v_to(i.b, T1);
                let c = self.v(i.c, T2);
                self.with(p, &[0x59], T1, c);
                self.v_to(third, T0);
                self.with(p, &[if sub % 2 == 1 { 0x58 } else { 0x5c }], T0, T1);
            }
            _ => {
                debug_assert_eq!(sub, 0x113);
                self.v_to(i.c, T0);
                let b = self.v(i.b, T1);
                self.p(&[0x38, 0x04], T0, b);
                self.ones(T1);
                self.shift_lanes(16, 2, T1, 15);
                self.p(&[0xf5], T0, T1);
                let c = self.v(third, T1);
                self.p(&[0xfe], T0, c);
            }
        }
        self.set_v(i.a, T0);
    }

    /// Leaves what is not a number with only the first bit of its fraction.
    fn canonical(&mut self, prefix: u8) {
        self.a.movaps(T1, T0);
        self.with(prefix, &[0xc2], T1, T1);
        self.a.tail(3);
        if prefix == 0 {
            self.shift_lanes(32, 2, T1, 10);
        } else {
            self.shift_lanes(64, 2, T1, 13);
        }
        self.p(&[0xdf], T1, T0);
        self.a.movaps(T0, T1);
    }

    /// Makes lanes twice as wide: from the lower or upper half, with a sign or
    /// without (0 to 3).
    fn widen(&mut self, d: X, b: u16, lane: u32, k: u32) {
        let mut s = self.v(b, d);
        if k % 2 == 1 {
            self.lanes(d, s, 0xee);
            s = d;
        }
        let op = [0x20, 0x23, 0x25][lane as usize] + if k >= 2 { 0x10 } else { 0 };
        self.p(&[0x38, op], d, s);
    }

    pub(super) fn vector_shift(&mut self, i: &Ins) {
        let by = self.g(i.c, RAX);
        self.a.mov32(RAX, by);
        let bits = [8, 16, 32, 64][(i.imm as usize - 0x6b) / 0x20];
        let k = (i.imm as usize - 0x6b) % 0x20;
        self.a.alu_int(4, false, RAX, bits - 1);
        self.v_to(i.b, T0);
        match (bits, k) {
            (8, 1) => {
                self.a.alu_int(0, false, RAX, 8);
                self.a.bits_from(T2, RAX);
                self.a.movaps(T1, T0);
                self.p(&[0x60], T0, T0);
                self.p(&[0x68], T1, T1);
                self.p(&[0xe1], T0, T2);
                self.p(&[0xe1], T1, T2);
                self.p(&[0x63], T0, T1);
            }
            (8, _) => {
                self.a.bits_from(T1, RAX);
                // Bits that have come from the next byte are taken away.
                self.a.mov32(RCX, RAX);
                self.a.int32(RAX, 0xff);
                self.a.shift(if k == 0 { 4 } else { 5 }, RAX);
                self.a.any_low(false, &[0x0f, 0xb6], RAX, RAX);
                self.a.any(0, false, &[0x69], RAX, RAX);
                self.a.code.extend(0x0101_0101u32.to_le_bytes());
                self.a.bits_from(T2, RAX);
                self.lanes(T2, T2, 0);
                self.p(if k == 0 { &[0xf1] } else { &[0xd1] }, T0, T1);
                self.p(&[0xdb], T0, T2);
            }
            (64, 1) => {
                // Where the sign has gone to is where it starts from.
                self.a.bits_from(T1, RAX);
                self.ones(T2);
                self.shift_lanes(64, 6, T2, 63);
                self.p(&[0xd3], T0, T1);
                self.p(&[0xd3], T2, T1);
                self.p(&[0xef], T0, T2);
                self.p(MINUS[3], T0, T2);
            }
            _ => {
                self.a.bits_from(T1, RAX);
                let op = [0xf0, 0xe0, 0xd0][k] + [1, 2, 3][bits as usize / 32];
                self.p(&[op], T0, T1);
            }
        }
        self.set_v(i.a, T0);
    }

    /// Fills all lanes with the value in the lowest one, of 1 to 8 bytes.
    fn repeat(&mut self, size: u32, d: X) {
        match size {
            1 => {
                self.zero(T1);
                self.p(&[0x38, 0x00], d, T1);
            }
            2 => {
                self.with(0xf2, &[0x70], d, d);
                self.a.tail(0);
                self.lanes(d, d, 0);
            }
            4 => self.lanes(d, d, 0),
            _ => self.lanes(d, d, 0x44),
        }
    }
    pub(super) fn splat(&mut self, i: &Ins) {
        self.x_to(i.b, T0);
        self.repeat([1, 2, 4, 8, 4, 8][i.c as usize - 0x0f], T0);
        self.set_v(i.a, T0);
    }
    pub(super) fn vector_test(&mut self, i: &Ins) {
        let b = self.v(i.b, T0);
        let lane = (i.c as usize / 0x20).saturating_sub(3);
        match i.c {
            0x53 => {
                self.p(&[0x38, 0x17], b, b);
                self.set_flag(Cc::NE, i.a);
            }
            0x63 | 0x83 | 0xa3 | 0xc3 => {
                self.zero(T1);
                self.p(EQUAL[lane], T1, b);
                self.p(&[0x38, 0x17], T1, T1);
                self.set_flag(Cc::E, i.a);
            }
            _ => {
                match lane {
                    0 => self.p(&[0xd7], RAX, b),
                    1 => {
                        self.a.movaps(T0, b);
                        self.p(&[0x63], T0, T0);
                        self.p(&[0xd7], RAX, T0);
                        self.a.any_low(false, &[0x0f, 0xb6], RAX, RAX);
                    }
                    2 => self.with(0, &[0x50], RAX, b),
                    _ => self.p(&[0x50], RAX, b),
                }
                self.set_g(i.a, RAX);
            }
        }
    }
    pub(super) fn extract(&mut self, i: &Ins) {
        let x = self.v(i.b, T0);
        let lane = i.imm as u8;
        match i.c {
            0x1f => {
                // The other lanes are cleared.
                self.pi(&[0x3a, 0x21], T0, x, lane << 6 | 14);
                self.set_x(i.a, T0);
            }
            0x21 => {
                self.lanes(T0, x, if lane == 0 { 0x44 } else { 0xee });
                self.set_x(i.a, T0);
            }
            _ => {
                match i.c {
                    0x15 | 0x16 => self.pi(&[0x3a, 0x14], x, RAX, lane),
                    0x18 | 0x19 => self.pi(&[0xc5], RAX, x, lane),
                    0x1b => self.pi(&[0x3a, 0x16], x, RAX, lane),
                    _ => {
                        self.a.any(0x66, true, &[0x0f, 0x3a, 0x16], x, RAX);
                        self.a.tail(lane);
                    }
                }
                if matches!(i.c, 0x15 | 0x18) {
                    self.a.any_low(false, &[0x0f, if i.c == 0x15 { 0xbe } else { 0xbf }], RAX, RAX);
                }
                self.set_g(i.a, RAX);
            }
        }
    }
    pub(super) fn replace(&mut self, i: &Ins) {
        let lane = (i.imm >> 16) as u8;
        let sub = i.imm as u16;
        if matches!(sub, 0x20 | 0x22) {
            let x = self.x(i.c, T1);
            self.v_to(i.b, T0);
            match (sub, lane) {
                (0x20, _) => self.pi(&[0x3a, 0x21], T0, x, lane << 4),
                (_, 0) => self.with(0xf2, &[0x10], T0, x),
                _ => self.p(&[0x6c], T0, x),
            }
        } else {
            let r = self.g(i.c, RAX);
            self.v_to(i.b, T0);
            match sub {
                0x17 => self.pi(&[0x3a, 0x20], T0, r, lane),
                0x1a => self.pi(&[0xc4], T0, r, lane),
                0x1c => self.pi(&[0x3a, 0x22], T0, r, lane),
                _ => {
                    self.a.any(0x66, true, &[0x0f, 0x3a, 0x22], T0, r);
                    self.a.tail(lane);
                }
            }
        }
        self.set_v(i.a, T0);
    }

    pub(super) fn vector_load(&mut self, pc: usize, i: &Ins) {
        let size = crate::wasm::simd::load_size(i.c as u32) as u64;
        let (index, by) = self.address(pc, i.b, i.imm, size);
        let d = self.into_v(i.a, T0);
        match i.c {
            1..=6 => {
                let op = [0x20, 0x30, 0x23, 0x33, 0x25, 0x35][i.c as usize - 1];
                self.a.any_at(0x66, false, &[0x0f, 0x38, op], d, MEM, index, by);
            }
            7 | 8 => {
                self.a.any_at(0, false, &[0x0f, if i.c == 7 { 0xb6 } else { 0xb7 }], RAX, MEM, index, by);
                self.a.bits_from(d, RAX);
                self.repeat(size as u32, d);
            }
            _ => {
                self.a.any_at(if size == 4 { 0xf3 } else { 0xf2 }, false, &[0x0f, 0x10], d, MEM, index, by);
                if i.c < 0x20 {
                    self.repeat(size as u32, d);
                }
            }
        }
        self.set_v(i.a, d);
    }
    pub(super) fn load_wide(&mut self, pc: usize, i: &Ins) {
        let (index, by) = self.address(pc, i.b, i.imm, 16);
        let d = self.into_v(i.a, T0);
        self.a.any_at(0, false, &[0x0f, 0x10], d, MEM, index, by);
        self.set_v(i.a, d);
    }
    pub(super) fn store_wide(&mut self, pc: usize, i: &Ins) {
        let (index, by) = self.address(pc, i.b, i.imm, 16);
        let x = self.v(i.c, T0);
        self.a.any_at(0, false, &[0x0f, 0x11], x, MEM, index, by);
    }
    pub(super) fn lane_in_memory(&mut self, pc: usize, i: &Ins) {
        let (lane, log) = ((i.imm >> 32) as u8, (i.imm >> 40) as usize);
        let (index, by) = self.address(pc, i.b, i.imm & 0xffff_ffff, 1 << log);
        if i.op == Op::LoadLane {
            self.v_to(i.c, T0);
            let op: &[u8] = [&[0x0f, 0x3a, 0x20][..], &[0x0f, 0xc4], &[0x0f, 0x3a, 0x22], &[0x0f, 0x3a, 0x22]][log];
            self.a.any_at(0x66, log == 3, op, T0, MEM, index, by);
            self.a.tail(lane);
            self.set_v(i.a, T0);
        } else {
            let x = self.v(i.c, T0);
            self.a.any_at(0x66, log == 3, &[0x0f, 0x3a, [0x14, 0x15, 0x16, 0x16][log]], x, MEM, index, by);
            self.a.tail(lane);
        }
    }

    pub(super) fn shuffle(&mut self, a: u16, mut b: u16, mut c: u16, lanes: u128) {
        let mut l = lanes.to_le_bytes();
        if l.iter().all(|&i| i >= 16) {
            b = c;
        }
        if b == c {
            l.iter_mut().for_each(|i| *i &= 15);
        }
        if l.iter().all(|&i| i < 16) {
            c = b;
        }
        // Lanes of 32 bits, if it is only about those.
        let mut words = Some([0; 4]);
        for (i, four) in l.chunks_exact(4).enumerate() {
            if four[0] % 4 != 0 || !four.windows(2).all(|p| p[1] == p[0] + 1) {
                words = None;
            }
            if let Some(w) = &mut words {
                w[i] = four[0] / 4;
            }
        }
        let which = |w: [u8; 4]| w.iter().rev().fold(0, |m, i| m << 2 | i & 3);
        let swapped = l.map(|i| i ^ 16);
        if let Some(w) = words.filter(|_| b == c) {
            let s = self.v(b, T0);
            self.lanes(T0, s, which(w));
            return self.set_v(a, T0);
        }
        for (l, b, c) in [(&l, b, c), (&swapped, c, b)] {
            for k in 0..8 {
                let (n, high) = (k / 2, k % 2 == 1);
                let one = interleaved(1 << n, high);
                if one == *l || b == c && one.iter().zip(l).all(|(x, y)| x & 15 == *y) {
                    self.v_to(b, T0);
                    let c = self.v(c, T1);
                    let op = [0x60, 0x68, 0x61, 0x69, 0x62, 0x6a, 0x6c, 0x6d][k];
                    self.p(&[op], T0, c);
                    return self.set_v(a, T0);
                }
            }
        }
        if let Some(w) = words.filter(|w| w[0] < 4 && w[1] < 4 && w[2] >= 4 && w[3] >= 4) {
            self.v_to(b, T0);
            let c = self.v(c, T1);
            self.with(0, &[0xc6], T0, c);
            self.a.tail(which(w));
            return self.set_v(a, T0);
        }
        let ring = if b == c { 16 } else { 32 };
        for (l, b, c) in [(&l, b, c), (&swapped, c, b)] {
            if l[0] < 16 && (0..16).all(|i| l[i] == (l[0] + i as u8) % ring) {
                self.v_to(c, T0);
                let s = self.v(b, T1);
                self.pi(&[0x3a, 0x0f], T0, s, l[0]);
                return self.set_v(a, T0);
            }
        }
        // Any bytes at all.
        let from = |l: &[u8; 16]| u128::from_le_bytes(l.map(|i| if i < 16 { i } else { 0x80 }));
        self.constant(T1, from(&l));
        self.v_to(b, T0);
        self.p(&[0x38, 0x00], T0, T1);
        if b != c {
            self.constant(T2, from(&swapped));
            self.v_to(c, T1);
            self.p(&[0x38, 0x00], T1, T2);
            self.p(&[0xeb], T0, T1);
        }
        self.set_v(a, T0);
    }
}
