//! What instructions on vectors do.

/// A vector as lanes of some type.
trait Lanes: Copy {
    fn of(v: u128) -> Self;
    fn all(self) -> u128;
}
macro_rules! lanes {
    ($($t:ty, $n:literal;)*) => {
        $(impl Lanes for [$t; $n] {
            #[inline(always)]
            fn of(v: u128) -> Self {
                let b = v.to_le_bytes();
                std::array::from_fn(|i| {
                    const N: usize = size_of::<$t>();
                    let mut one = [0; N];
                    one.copy_from_slice(&b[i * N..i * N + N]);
                    <$t>::from_le_bytes(one)
                })
            }
            #[inline(always)]
            fn all(self) -> u128 {
                let mut b = [0; 16];
                for (to, from) in b.chunks_exact_mut(size_of::<$t>()).zip(self) {
                    to.copy_from_slice(&from.to_le_bytes());
                }
                u128::from_le_bytes(b)
            }
        })*
    };
}
lanes! { i8, 16; u8, 16; i16, 8; u16, 8; i32, 4; u32, 4; i64, 2; u64, 2; f32, 4; f64, 2; }

pub fn min32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        a + b
    } else if a == b {
        f32::from_bits(a.to_bits() | b.to_bits())
    } else {
        a.min(b)
    }
}
pub fn max32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        a + b
    } else if a == b {
        f32::from_bits(a.to_bits() & b.to_bits())
    } else {
        a.max(b)
    }
}
pub fn min64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        a + b
    } else if a == b {
        f64::from_bits(a.to_bits() | b.to_bits())
    } else {
        a.min(b)
    }
}
pub fn max64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        a + b
    } else if a == b {
        f64::from_bits(a.to_bits() & b.to_bits())
    } else {
        a.max(b)
    }
}
/// Rounds with a function. What is not a number becomes a quiet one.
pub fn round32(a: f32, f: impl Fn(f32) -> f32) -> f32 {
    if a.is_nan() { a + a } else { f(a) }
}
pub fn round64(a: f64, f: impl Fn(f64) -> f64) -> f64 {
    if a.is_nan() { a + a } else { f(a) }
}

macro_rules! map {
    ($t:ty, $n:literal, $a:expr, |$x:ident| $e:expr) => {{
        let a = <[$t; $n]>::of($a);
        a.map(|$x| $e).all()
    }};
}
macro_rules! zip {
    ($t:ty, $n:literal, $a:expr, $b:expr, |$x:ident, $y:ident| $e:expr) => {{
        let (a, b) = (<[$t; $n]>::of($a), <[$t; $n]>::of($b));
        let out: [$t; $n] = std::array::from_fn(|i| {
            let ($x, $y) = (a[i], b[i]);
            $e
        });
        out.all()
    }};
}
/// Lanes with all bits set where something holds.
macro_rules! test {
    ($t:ty, $m:ty, $n:literal, $a:expr, $b:expr, |$x:ident, $y:ident| $e:expr) => {{
        let (a, b) = (<[$t; $n]>::of($a), <[$t; $n]>::of($b));
        let out: [$m; $n] = std::array::from_fn(|i| {
            let ($x, $y) = (a[i], b[i]);
            if $e { <$m>::MAX } else { 0 }
        });
        out.all()
    }};
}
macro_rules! narrow {
    ($from:ty, $n:literal, $to:ty, $m:literal, $a:expr, $b:expr) => {{
        let (a, b) = (<[$from; $n]>::of($a), <[$from; $n]>::of($b));
        let out: [$to; $m] = std::array::from_fn(|i| {
            let v = if i < $n { a[i] } else { b[i - $n] };
            v.clamp(<$to>::MIN as $from, <$to>::MAX as $from) as $to
        });
        out.all()
    }};
}
macro_rules! extend {
    ($from:ty, $n:literal, $to:ty, $m:literal, $a:expr, $first:expr) => {{
        let a = <[$from; $n]>::of($a);
        let out: [$to; $m] = std::array::from_fn(|i| a[$first + i] as $to);
        out.all()
    }};
}
macro_rules! long_mul {
    ($from:ty, $n:literal, $to:ty, $m:literal, $a:expr, $b:expr, $first:expr) => {{
        let (a, b) = (<[$from; $n]>::of($a), <[$from; $n]>::of($b));
        let out: [$to; $m] = std::array::from_fn(|i| (a[$first + i] as $to).wrapping_mul(b[$first + i] as $to));
        out.all()
    }};
}
macro_rules! pairs {
    ($from:ty, $n:literal, $to:ty, $m:literal, $a:expr) => {{
        let a = <[$from; $n]>::of($a);
        let out: [$to; $m] = std::array::from_fn(|i| (a[2 * i] as $to).wrapping_add(a[2 * i + 1] as $to));
        out.all()
    }};
}

fn select(a: u128, b: u128, mask: u128) -> u128 {
    a & mask | b & !mask
}
fn compare(op: u32, a: u128, b: u128) -> u128 {
    macro_rules! whole {
        ($k:expr, $s:ty, $u:ty, $n:literal) => {
            match $k {
                0 => test!($u, $u, $n, a, b, |x, y| x == y),
                1 => test!($u, $u, $n, a, b, |x, y| x != y),
                2 => test!($s, $u, $n, a, b, |x, y| x < y),
                3 => test!($u, $u, $n, a, b, |x, y| x < y),
                4 => test!($s, $u, $n, a, b, |x, y| x > y),
                5 => test!($u, $u, $n, a, b, |x, y| x > y),
                6 => test!($s, $u, $n, a, b, |x, y| x <= y),
                7 => test!($u, $u, $n, a, b, |x, y| x <= y),
                8 => test!($s, $u, $n, a, b, |x, y| x >= y),
                _ => test!($u, $u, $n, a, b, |x, y| x >= y),
            }
        };
    }
    macro_rules! float {
        ($k:expr, $t:ty, $u:ty, $n:literal) => {
            match $k {
                0 => test!($t, $u, $n, a, b, |x, y| x == y),
                1 => test!($t, $u, $n, a, b, |x, y| x != y),
                2 => test!($t, $u, $n, a, b, |x, y| x < y),
                3 => test!($t, $u, $n, a, b, |x, y| x > y),
                4 => test!($t, $u, $n, a, b, |x, y| x <= y),
                _ => test!($t, $u, $n, a, b, |x, y| x >= y),
            }
        };
    }
    match op {
        0x23..=0x2c => whole!(op - 0x23, i8, u8, 16),
        0x2d..=0x36 => whole!(op - 0x2d, i16, u16, 8),
        0x37..=0x40 => whole!(op - 0x37, i32, u32, 4),
        0x41..=0x46 => float!(op - 0x41, f32, u32, 4),
        _ => float!(op - 0x47, f64, u64, 2),
    }
}

/// Instructions that make a vector from up to three.
pub fn run(op: u32, a: u128, b: u128, c: u128) -> u128 {
    let q15 = |x: i16, y: i16| ((x as i32 * y as i32 + 0x4000) >> 15).min(i16::MAX as i32) as i16;
    match op {
        0x0e | 0x100 => {
            let from = a.to_le_bytes();
            let l = b.to_le_bytes().map(|i| if i < 16 { from[i as usize] } else { 0 });
            u128::from_le_bytes(l)
        }
        0x23..=0x4c => compare(op, a, b),
        0x4d => !a,
        0x4e => a & b,
        0x4f => a & !b,
        0x50 => a | b,
        0x51 => a ^ b,
        0x52 | 0x109..=0x10c => select(a, b, c),
        0x5e => {
            let a = <[f64; 2]>::of(a);
            [a[0] as f32, a[1] as f32, 0.0, 0.0].all()
        }
        0x5f => {
            let a = <[f32; 4]>::of(a);
            [a[0] as f64, a[1] as f64].all()
        }
        0x60 => map!(i8, 16, a, |x| x.wrapping_abs()),
        0x61 => map!(i8, 16, a, |x| x.wrapping_neg()),
        0x62 => map!(u8, 16, a, |x| x.count_ones() as u8),
        0x65 => narrow!(i16, 8, i8, 16, a, b),
        0x66 => narrow!(i16, 8, u8, 16, a, b),
        0x67 => map!(f32, 4, a, |x| round32(x, f32::ceil)),
        0x68 => map!(f32, 4, a, |x| round32(x, f32::floor)),
        0x69 => map!(f32, 4, a, |x| round32(x, f32::trunc)),
        0x6a => map!(f32, 4, a, |x| round32(x, f32::round_ties_even)),
        0x6e => zip!(i8, 16, a, b, |x, y| x.wrapping_add(y)),
        0x6f => zip!(i8, 16, a, b, |x, y| x.saturating_add(y)),
        0x70 => zip!(u8, 16, a, b, |x, y| x.saturating_add(y)),
        0x71 => zip!(i8, 16, a, b, |x, y| x.wrapping_sub(y)),
        0x72 => zip!(i8, 16, a, b, |x, y| x.saturating_sub(y)),
        0x73 => zip!(u8, 16, a, b, |x, y| x.saturating_sub(y)),
        0x74 => map!(f64, 2, a, |x| round64(x, f64::ceil)),
        0x75 => map!(f64, 2, a, |x| round64(x, f64::floor)),
        0x76 => zip!(i8, 16, a, b, |x, y| x.min(y)),
        0x77 => zip!(u8, 16, a, b, |x, y| x.min(y)),
        0x78 => zip!(i8, 16, a, b, |x, y| x.max(y)),
        0x79 => zip!(u8, 16, a, b, |x, y| x.max(y)),
        0x7a => map!(f64, 2, a, |x| round64(x, f64::trunc)),
        0x7b => zip!(u8, 16, a, b, |x, y| ((x as u16 + y as u16 + 1) / 2) as u8),
        0x7c => pairs!(i8, 16, i16, 8, a),
        0x7d => pairs!(u8, 16, u16, 8, a),
        0x7e => pairs!(i16, 8, i32, 4, a),
        0x7f => pairs!(u16, 8, u32, 4, a),
        0x80 => map!(i16, 8, a, |x| x.wrapping_abs()),
        0x81 => map!(i16, 8, a, |x| x.wrapping_neg()),
        0x82 | 0x111 => zip!(i16, 8, a, b, |x, y| q15(x, y)),
        0x85 => narrow!(i32, 4, i16, 8, a, b),
        0x86 => narrow!(i32, 4, u16, 8, a, b),
        0x87 => extend!(i8, 16, i16, 8, a, 0),
        0x88 => extend!(i8, 16, i16, 8, a, 8),
        0x89 => extend!(u8, 16, u16, 8, a, 0),
        0x8a => extend!(u8, 16, u16, 8, a, 8),
        0x8e => zip!(i16, 8, a, b, |x, y| x.wrapping_add(y)),
        0x8f => zip!(i16, 8, a, b, |x, y| x.saturating_add(y)),
        0x90 => zip!(u16, 8, a, b, |x, y| x.saturating_add(y)),
        0x91 => zip!(i16, 8, a, b, |x, y| x.wrapping_sub(y)),
        0x92 => zip!(i16, 8, a, b, |x, y| x.saturating_sub(y)),
        0x93 => zip!(u16, 8, a, b, |x, y| x.saturating_sub(y)),
        0x94 => map!(f64, 2, a, |x| round64(x, f64::round_ties_even)),
        0x95 => zip!(i16, 8, a, b, |x, y| x.wrapping_mul(y)),
        0x96 => zip!(i16, 8, a, b, |x, y| x.min(y)),
        0x97 => zip!(u16, 8, a, b, |x, y| x.min(y)),
        0x98 => zip!(i16, 8, a, b, |x, y| x.max(y)),
        0x99 => zip!(u16, 8, a, b, |x, y| x.max(y)),
        0x9b => zip!(u16, 8, a, b, |x, y| ((x as u32 + y as u32 + 1) / 2) as u16),
        0x9c => long_mul!(i8, 16, i16, 8, a, b, 0),
        0x9d => long_mul!(i8, 16, i16, 8, a, b, 8),
        0x9e => long_mul!(u8, 16, u16, 8, a, b, 0),
        0x9f => long_mul!(u8, 16, u16, 8, a, b, 8),
        0xa0 => map!(i32, 4, a, |x| x.wrapping_abs()),
        0xa1 => map!(i32, 4, a, |x| x.wrapping_neg()),
        0xa7 => extend!(i16, 8, i32, 4, a, 0),
        0xa8 => extend!(i16, 8, i32, 4, a, 4),
        0xa9 => extend!(u16, 8, u32, 4, a, 0),
        0xaa => extend!(u16, 8, u32, 4, a, 4),
        0xae => zip!(i32, 4, a, b, |x, y| x.wrapping_add(y)),
        0xb1 => zip!(i32, 4, a, b, |x, y| x.wrapping_sub(y)),
        0xb5 => zip!(i32, 4, a, b, |x, y| x.wrapping_mul(y)),
        0xb6 => zip!(i32, 4, a, b, |x, y| x.min(y)),
        0xb7 => zip!(u32, 4, a, b, |x, y| x.min(y)),
        0xb8 => zip!(i32, 4, a, b, |x, y| x.max(y)),
        0xb9 => zip!(u32, 4, a, b, |x, y| x.max(y)),
        0xba => {
            let (a, b) = (<[i16; 8]>::of(a), <[i16; 8]>::of(b));
            let one = |i: usize| a[i] as i32 * b[i] as i32;
            std::array::from_fn::<i32, 4, _>(|i| one(2 * i).wrapping_add(one(2 * i + 1))).all()
        }
        0xbc => long_mul!(i16, 8, i32, 4, a, b, 0),
        0xbd => long_mul!(i16, 8, i32, 4, a, b, 4),
        0xbe => long_mul!(u16, 8, u32, 4, a, b, 0),
        0xbf => long_mul!(u16, 8, u32, 4, a, b, 4),
        0xc0 => map!(i64, 2, a, |x| x.wrapping_abs()),
        0xc1 => map!(i64, 2, a, |x| x.wrapping_neg()),
        0xc7 => extend!(i32, 4, i64, 2, a, 0),
        0xc8 => extend!(i32, 4, i64, 2, a, 2),
        0xc9 => extend!(u32, 4, u64, 2, a, 0),
        0xca => extend!(u32, 4, u64, 2, a, 2),
        0xce => zip!(i64, 2, a, b, |x, y| x.wrapping_add(y)),
        0xd1 => zip!(i64, 2, a, b, |x, y| x.wrapping_sub(y)),
        0xd5 => zip!(i64, 2, a, b, |x, y| x.wrapping_mul(y)),
        0xd6 => test!(i64, u64, 2, a, b, |x, y| x == y),
        0xd7 => test!(i64, u64, 2, a, b, |x, y| x != y),
        0xd8 => test!(i64, u64, 2, a, b, |x, y| x < y),
        0xd9 => test!(i64, u64, 2, a, b, |x, y| x > y),
        0xda => test!(i64, u64, 2, a, b, |x, y| x <= y),
        0xdb => test!(i64, u64, 2, a, b, |x, y| x >= y),
        0xdc => long_mul!(i32, 4, i64, 2, a, b, 0),
        0xdd => long_mul!(i32, 4, i64, 2, a, b, 2),
        0xde => long_mul!(u32, 4, u64, 2, a, b, 0),
        0xdf => long_mul!(u32, 4, u64, 2, a, b, 2),
        0xe0 => map!(u32, 4, a, |x| x & 0x7fff_ffff),
        0xe1 => map!(u32, 4, a, |x| x ^ 0x8000_0000),
        0xe3 => map!(f32, 4, a, |x| x.sqrt()),
        0xe4 => zip!(f32, 4, a, b, |x, y| x + y),
        0xe5 => zip!(f32, 4, a, b, |x, y| x - y),
        0xe6 => zip!(f32, 4, a, b, |x, y| x * y),
        0xe7 => zip!(f32, 4, a, b, |x, y| x / y),
        0xe8 | 0x10d => zip!(f32, 4, a, b, |x, y| min32(x, y)),
        0xe9 | 0x10e => zip!(f32, 4, a, b, |x, y| max32(x, y)),
        0xea => zip!(f32, 4, a, b, |x, y| if y < x { y } else { x }),
        0xeb => zip!(f32, 4, a, b, |x, y| if x < y { y } else { x }),
        0xec => map!(u64, 2, a, |x| x & !(1 << 63)),
        0xed => map!(u64, 2, a, |x| x ^ 1 << 63),
        0xef => map!(f64, 2, a, |x| x.sqrt()),
        0xf0 => zip!(f64, 2, a, b, |x, y| x + y),
        0xf1 => zip!(f64, 2, a, b, |x, y| x - y),
        0xf2 => zip!(f64, 2, a, b, |x, y| x * y),
        0xf3 => zip!(f64, 2, a, b, |x, y| x / y),
        0xf4 | 0x10f => zip!(f64, 2, a, b, |x, y| min64(x, y)),
        0xf5 | 0x110 => zip!(f64, 2, a, b, |x, y| max64(x, y)),
        0xf6 => zip!(f64, 2, a, b, |x, y| if y < x { y } else { x }),
        0xf7 => zip!(f64, 2, a, b, |x, y| if x < y { y } else { x }),
        0xf8 | 0x101 => <[f32; 4]>::of(a).map(|x| x as i32).all(),
        0xf9 | 0x102 => <[f32; 4]>::of(a).map(|x| x as u32).all(),
        0xfa => <[i32; 4]>::of(a).map(|x| x as f32).all(),
        0xfb => <[u32; 4]>::of(a).map(|x| x as f32).all(),
        0xfc | 0x103 => {
            let a = <[f64; 2]>::of(a);
            [a[0] as i32, a[1] as i32, 0, 0].all()
        }
        0xfd | 0x104 => {
            let a = <[f64; 2]>::of(a);
            [a[0] as u32, a[1] as u32, 0, 0].all()
        }
        0xfe => {
            let a = <[i32; 4]>::of(a);
            [a[0] as f64, a[1] as f64].all()
        }
        0xff => {
            let a = <[u32; 4]>::of(a);
            [a[0] as f64, a[1] as f64].all()
        }
        0x105 => {
            let c = <[f32; 4]>::of(c);
            let (a, b) = (<[f32; 4]>::of(a), <[f32; 4]>::of(b));
            std::array::from_fn::<f32, 4, _>(|i| a[i].mul_add(b[i], c[i])).all()
        }
        0x106 => {
            let c = <[f32; 4]>::of(c);
            let (a, b) = (<[f32; 4]>::of(a), <[f32; 4]>::of(b));
            std::array::from_fn::<f32, 4, _>(|i| (-a[i]).mul_add(b[i], c[i])).all()
        }
        0x107 => {
            let c = <[f64; 2]>::of(c);
            let (a, b) = (<[f64; 2]>::of(a), <[f64; 2]>::of(b));
            std::array::from_fn::<f64, 2, _>(|i| a[i].mul_add(b[i], c[i])).all()
        }
        0x108 => {
            let c = <[f64; 2]>::of(c);
            let (a, b) = (<[f64; 2]>::of(a), <[f64; 2]>::of(b));
            std::array::from_fn::<f64, 2, _>(|i| (-a[i]).mul_add(b[i], c[i])).all()
        }
        0x112 | 0x113 => {
            // Like x86 does it: the second operand has no sign.
            let (a, b) = (<[i8; 16]>::of(a), <[u8; 16]>::of(b));
            let one = |i: usize| a[i] as i32 * b[i] as i32;
            let l: [i16; 8] = std::array::from_fn(|i| (one(2 * i) + one(2 * i + 1)).clamp(i16::MIN as i32, i16::MAX as i32) as i16);
            if op == 0x112 {
                return l.all();
            }
            let c = <[i32; 4]>::of(c);
            std::array::from_fn::<i32, 4, _>(|i| (l[2 * i] as i32 + l[2 * i + 1] as i32).wrapping_add(c[i])).all()
        }
        _ => 0,
    }
}

pub fn shift(op: u32, a: u128, n: u32) -> u128 {
    match op {
        0x6b => map!(u8, 16, a, |x| x << (n % 8)),
        0x6c => map!(i8, 16, a, |x| x >> (n % 8)),
        0x6d => map!(u8, 16, a, |x| x >> (n % 8)),
        0x8b => map!(u16, 8, a, |x| x << (n % 16)),
        0x8c => map!(i16, 8, a, |x| x >> (n % 16)),
        0x8d => map!(u16, 8, a, |x| x >> (n % 16)),
        0xab => map!(u32, 4, a, |x| x << (n % 32)),
        0xac => map!(i32, 4, a, |x| x >> (n % 32)),
        0xad => map!(u32, 4, a, |x| x >> (n % 32)),
        0xcb => map!(u64, 2, a, |x| x << (n % 64)),
        0xcc => map!(i64, 2, a, |x| x >> (n % 64)),
        _ => map!(u64, 2, a, |x| x >> (n % 64)),
    }
}

/// Whether any or all lanes are set, or their highest bits.
pub fn test(op: u32, a: u128) -> u32 {
    fn bits<const N: usize>(l: [bool; N]) -> u32 {
        l.iter().rev().fold(0, |m, &b| m << 1 | b as u32)
    }
    match op {
        0x53 => (a != 0) as u32,
        0x63 => <[u8; 16]>::of(a).iter().all(|&x| x != 0) as u32,
        0x83 => <[u16; 8]>::of(a).iter().all(|&x| x != 0) as u32,
        0xa3 => <[u32; 4]>::of(a).iter().all(|&x| x != 0) as u32,
        0xc3 => <[u64; 2]>::of(a).iter().all(|&x| x != 0) as u32,
        0x64 => bits(<[i8; 16]>::of(a).map(|x| x < 0)),
        0x84 => bits(<[i16; 8]>::of(a).map(|x| x < 0)),
        0xa4 => bits(<[i32; 4]>::of(a).map(|x| x < 0)),
        _ => bits(<[i64; 2]>::of(a).map(|x| x < 0)),
    }
}

pub fn shuffle(a: u128, b: u128, lanes: u128) -> u128 {
    let (a, b) = (a.to_le_bytes(), b.to_le_bytes());
    u128::from_le_bytes(lanes.to_le_bytes().map(|i| if i < 16 { a[i as usize] } else { b[(i & 15) as usize] }))
}
pub fn splat(op: u32, v: u64) -> u128 {
    match op {
        0x0f => [v as u8; 16].all(),
        0x10 => [v as u16; 8].all(),
        0x11 | 0x13 => [v as u32; 4].all(),
        _ => [v; 2].all(),
    }
}
pub fn extract(op: u32, a: u128, lane: usize) -> u64 {
    match op {
        0x15 => <[i8; 16]>::of(a)[lane & 15] as i32 as u32 as u64,
        0x16 => <[u8; 16]>::of(a)[lane & 15] as u64,
        0x18 => <[i16; 8]>::of(a)[lane & 7] as i32 as u32 as u64,
        0x19 => <[u16; 8]>::of(a)[lane & 7] as u64,
        0x1b | 0x1f => <[u32; 4]>::of(a)[lane & 3] as u64,
        _ => <[u64; 2]>::of(a)[lane & 1],
    }
}
pub fn replace(op: u32, a: u128, lane: usize, v: u64) -> u128 {
    let bits = match op {
        0x17 => 8,
        0x1a => 16,
        0x1c | 0x20 => 32,
        _ => 64,
    };
    let at = (lane as u32 * bits) % 128;
    let mask = (1u128 << bits) - 1;
    a & !(mask << at) | (v as u128 & mask) << at
}
/// Loads that widen, repeat or fill up what is in memory.
pub fn load(op: u32, v: u64) -> u128 {
    let a = v as u128;
    match op {
        0x01 => extend!(i8, 16, i16, 8, a, 0),
        0x02 => extend!(u8, 16, u16, 8, a, 0),
        0x03 => extend!(i16, 8, i32, 4, a, 0),
        0x04 => extend!(u16, 8, u32, 4, a, 0),
        0x05 => extend!(i32, 4, i64, 2, a, 0),
        0x06 => extend!(u32, 4, u64, 2, a, 0),
        0x07 => splat(0x0f, v),
        0x08 => splat(0x10, v),
        0x09 => splat(0x11, v),
        0x0a => splat(0x12, v),
        _ => a,
    }
}
/// How many bytes such a load reads.
pub fn load_size(op: u32) -> usize {
    match op {
        0x07 => 1,
        0x08 => 2,
        0x09 | 0x5c => 4,
        _ => 8,
    }
}
