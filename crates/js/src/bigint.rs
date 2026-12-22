//! Integers of any size, as sign and magnitude.

use std::cmp::Ordering;

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct BigInt {
    /// Never set for zero.
    negative: bool,
    /// 32-bit digits, least significant first, without leading zeros.
    mag: Vec<u32>,
}

fn trim(v: &mut Vec<u32>) {
    while v.last() == Some(&0) {
        v.pop();
    }
}

fn cmp_mag(a: &[u32], b: &[u32]) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.iter().rev().cmp(b.iter().rev()))
}

fn add_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len().max(b.len()) + 1);
    let mut carry = 0u64;
    for i in 0..a.len().max(b.len()) {
        let s = carry + *a.get(i).unwrap_or(&0) as u64 + *b.get(i).unwrap_or(&0) as u64;
        out.push(s as u32);
        carry = s >> 32;
    }
    if carry > 0 {
        out.push(carry as u32);
    }
    out
}

/// `a - b` for `a >= b`.
fn sub_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow = 0i64;
    for (i, &x) in a.iter().enumerate() {
        let d = x as i64 - *b.get(i).unwrap_or(&0) as i64 - borrow;
        borrow = (d < 0) as i64;
        out.push(d as u32);
    }
    trim(&mut out);
    out
}

fn mul_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = vec![0u32; a.len() + b.len()];
    for (i, &x) in a.iter().enumerate() {
        let mut carry = 0u64;
        for (j, &y) in b.iter().enumerate() {
            let t = x as u64 * y as u64 + out[i + j] as u64 + carry;
            out[i + j] = t as u32;
            carry = t >> 32;
        }
        out[i + b.len()] = carry as u32;
    }
    trim(&mut out);
    out
}

fn div_small(a: &[u32], d: u32) -> (Vec<u32>, u32) {
    let mut out = vec![0; a.len()];
    let mut rem = 0u64;
    for i in (0..a.len()).rev() {
        let cur = rem << 32 | a[i] as u64;
        out[i] = (cur / d as u64) as u32;
        rem = cur % d as u64;
    }
    trim(&mut out);
    (out, rem as u32)
}

/// Long division (Knuth's algorithm D): quotient and remainder.
fn div_mag(a: &[u32], b: &[u32]) -> (Vec<u32>, Vec<u32>) {
    if cmp_mag(a, b) == Ordering::Less {
        return (vec![], a.to_vec());
    }
    if b.len() == 1 {
        let (q, r) = div_small(a, b[0]);
        return (q, if r == 0 { vec![] } else { vec![r] });
    }
    let shift = b[b.len() - 1].leading_zeros() as usize;
    let b = shl_mag(b, shift);
    let mut a = shl_mag(a, shift);
    a.push(0);
    let n = b.len();
    let m = a.len() - n;
    let mut q = vec![0u32; m];
    let (top, second) = (b[n - 1] as u64, b[n - 2] as u64);
    for j in (0..m).rev() {
        let head = (a[j + n] as u64) << 32 | a[j + n - 1] as u64;
        let mut guess = head / top;
        let mut rem = head % top;
        while guess >> 32 != 0 || guess * second > (rem << 32 | a[j + n - 2] as u64) {
            guess -= 1;
            rem += top;
            if rem >> 32 != 0 {
                break;
            }
        }
        let (mut borrow, mut carry) = (0i64, 0u64);
        for i in 0..n {
            let p = guess * b[i] as u64 + carry;
            carry = p >> 32;
            let t = a[i + j] as i64 - borrow - (p & 0xffff_ffff) as i64;
            a[i + j] = t as u32;
            borrow = (t < 0) as i64;
        }
        let t = a[j + n] as i64 - borrow - carry as i64;
        a[j + n] = t as u32;
        if t < 0 {
            guess -= 1;
            let mut carry = 0u64;
            for i in 0..n {
                let s = a[i + j] as u64 + b[i] as u64 + carry;
                a[i + j] = s as u32;
                carry = s >> 32;
            }
            a[j + n] = a[j + n].wrapping_add(carry as u32);
        }
        q[j] = guess as u32;
    }
    trim(&mut q);
    a.truncate(n);
    trim(&mut a);
    (q, shr_mag(&a, shift).0)
}

fn shl_mag(a: &[u32], n: usize) -> Vec<u32> {
    let (words, bits) = (n / 32, n % 32);
    let mut out = vec![0; words];
    let mut carry = 0;
    for &x in a {
        out.push(if bits == 0 { x } else { x << bits | carry });
        carry = if bits == 0 { 0 } else { x >> (32 - bits) };
    }
    out.push(carry);
    trim(&mut out);
    out
}

/// Also tells whether any set bit was shifted out.
fn shr_mag(a: &[u32], n: usize) -> (Vec<u32>, bool) {
    let (words, bits) = (n / 32, n % 32);
    if words >= a.len() {
        return (vec![], a.iter().any(|&x| x != 0));
    }
    let mut lost = a[..words].iter().any(|&x| x != 0);
    if bits > 0 {
        lost |= a[words] << (32 - bits) != 0;
    }
    let mut out = Vec::with_capacity(a.len() - words);
    for i in words..a.len() {
        let high = *a.get(i + 1).unwrap_or(&0);
        out.push(if bits == 0 { a[i] } else { a[i] >> bits | high << (32 - bits) });
    }
    trim(&mut out);
    (out, lost)
}

impl BigInt {
    fn new(negative: bool, mut mag: Vec<u32>) -> BigInt {
        trim(&mut mag);
        BigInt { negative: negative && !mag.is_empty(), mag }
    }

    pub fn from_u64(n: u64) -> BigInt {
        BigInt::new(false, vec![n as u32, (n >> 32) as u32])
    }
    pub fn from_i64(n: i64) -> BigInt {
        BigInt { negative: n < 0, ..BigInt::from_u64(n.unsigned_abs()) }
    }

    /// Converts a number that must be a whole one.
    pub fn from_f64(n: f64) -> Option<BigInt> {
        if !n.is_finite() || n.fract() != 0.0 {
            return None;
        }
        let bits = n.abs().to_bits();
        let exp = (bits >> 52) as i32;
        if exp == 0 {
            return Some(BigInt::default());
        }
        let m = BigInt::from_u64(bits & ((1 << 52) - 1) | 1 << 52);
        let shift = exp - 1075;
        let mag = if shift >= 0 { shl_mag(&m.mag, shift as usize) } else { shr_mag(&m.mag, -shift as usize).0 };
        Some(BigInt::new(n < 0.0, mag))
    }

    pub fn is_zero(&self) -> bool {
        self.mag.is_empty()
    }
    pub fn is_negative(&self) -> bool {
        self.negative
    }
    fn is_odd(&self) -> bool {
        self.mag.first().is_some_and(|x| x & 1 == 1)
    }
    /// Number of bits of the magnitude.
    pub fn bits(&self) -> usize {
        self.mag.last().map_or(0, |x| self.mag.len() * 32 - x.leading_zeros() as usize)
    }

    /// Parses digits in a radix from 2 to 36.
    pub fn parse_radix(s: &str, radix: u32) -> Option<BigInt> {
        if s.is_empty() {
            return None;
        }
        let mut mag: Vec<u32> = Vec::new();
        for c in s.chars() {
            let mut carry = c.to_digit(radix)? as u64;
            for d in mag.iter_mut() {
                let t = *d as u64 * radix as u64 + carry;
                *d = t as u32;
                carry = t >> 32;
            }
            if carry > 0 {
                mag.push(carry as u32);
            }
        }
        Some(BigInt::new(false, mag))
    }

    /// Parses a literal without its `n`: decimal, or with a `0x` style prefix.
    pub fn parse_literal(s: &str) -> Option<BigInt> {
        match s.get(..2) {
            Some("0x" | "0X") => BigInt::parse_radix(&s[2..], 16),
            Some("0o" | "0O") => BigInt::parse_radix(&s[2..], 8),
            Some("0b" | "0B") => BigInt::parse_radix(&s[2..], 2),
            _ => BigInt::parse_radix(s, 10),
        }
    }

    /// `StringToBigInt`: a literal with optional sign and white space.
    pub fn parse(s: &str) -> Option<BigInt> {
        let s = s.trim_matches(|c: char| (c as u32) < 0x10000 && crate::string::is_space(c as u16));
        if s.is_empty() {
            return Some(BigInt::default());
        }
        if let Some(r) = s.strip_prefix('-') {
            return BigInt::parse_radix(r, 10).map(|b| b.neg());
        }
        if let Some(r) = s.strip_prefix('+') {
            return BigInt::parse_radix(r, 10);
        }
        BigInt::parse_literal(s)
    }

    pub fn to_string_radix(&self, radix: u32) -> String {
        if self.is_zero() {
            return "0".into();
        }
        // Peel off as many digits as fit in one word at a time.
        let (mut chunk, mut digits) = (radix, 1);
        while let Some(next) = chunk.checked_mul(radix) {
            chunk = next;
            digits += 1;
        }
        let mut out: Vec<u8> = Vec::new();
        let mut rest = self.mag.clone();
        while !rest.is_empty() {
            let (q, mut r) = div_small(&rest, chunk);
            rest = q;
            for _ in 0..digits {
                if rest.is_empty() && r == 0 {
                    break;
                }
                out.push(std::char::from_digit(r % radix, radix).unwrap_or('0') as u8);
                r /= radix;
            }
        }
        if self.negative {
            out.push(b'-');
        }
        out.reverse();
        String::from_utf8(out).unwrap_or_default()
    }

    /// The nearest number, ties to even.
    pub fn to_f64(&self) -> f64 {
        let bits = self.bits();
        let v = if bits <= 64 {
            let low = *self.mag.first().unwrap_or(&0) as u64;
            (low | (*self.mag.get(1).unwrap_or(&0) as u64) << 32) as f64
        } else {
            let (top, lost) = shr_mag(&self.mag, bits - 64);
            let m = top[0] as u64 | (top[1] as u64) << 32 | lost as u64;
            if bits > 1100 {
                f64::INFINITY
            } else {
                // Two steps, as the factor alone can exceed the range.
                let e = (bits - 64) as i32;
                m as f64 * 2f64.powi(e / 2) * 2f64.powi(e - e / 2)
            }
        };
        if self.negative {
            -v
        } else {
            v
        }
    }

    pub fn neg(&self) -> BigInt {
        BigInt::new(!self.negative, self.mag.clone())
    }

    pub fn add(&self, o: &BigInt) -> BigInt {
        if self.negative == o.negative {
            return BigInt::new(self.negative, add_mag(&self.mag, &o.mag));
        }
        match cmp_mag(&self.mag, &o.mag) {
            Ordering::Less => BigInt::new(o.negative, sub_mag(&o.mag, &self.mag)),
            _ => BigInt::new(self.negative, sub_mag(&self.mag, &o.mag)),
        }
    }
    pub fn sub(&self, o: &BigInt) -> BigInt {
        self.add(&o.neg())
    }
    pub fn mul(&self, o: &BigInt) -> BigInt {
        BigInt::new(self.negative != o.negative, mul_mag(&self.mag, &o.mag))
    }
    /// Truncating division, or `None` for a zero divisor.
    pub fn div_rem(&self, o: &BigInt) -> Option<(BigInt, BigInt)> {
        if o.is_zero() {
            return None;
        }
        let (q, r) = div_mag(&self.mag, &o.mag);
        Some((BigInt::new(self.negative != o.negative, q), BigInt::new(self.negative, r)))
    }

    /// `None` if the result would be absurdly large.
    pub fn pow(&self, e: &BigInt) -> Option<BigInt> {
        if e.is_zero() {
            return Some(BigInt::from_u64(1));
        }
        if self.bits() <= 1 {
            // 0, 1 and -1 stay small for any exponent.
            return Some(BigInt::new(self.negative && e.is_odd(), self.mag.clone()));
        }
        let n = u32::try_from(e.to_f64() as u64).ok().filter(|&n| n as u64 * self.bits() as u64 <= MAX_BITS as u64)?;
        let mut out = BigInt::from_u64(1);
        for i in (0..32 - n.leading_zeros()).rev() {
            out = out.mul(&out);
            if n >> i & 1 == 1 {
                out = out.mul(self);
            }
        }
        Some(out)
    }

    /// Shifts left for positive `n`, right (rounding down) for negative.
    pub fn shift(&self, n: &BigInt, left: bool) -> Option<BigInt> {
        let left = left != n.negative;
        let by = n.to_f64().abs();
        if left {
            if self.is_zero() {
                return Some(self.clone());
            }
            if by > MAX_BITS as f64 {
                return None;
            }
            return Some(BigInt::new(self.negative, shl_mag(&self.mag, by as usize)));
        }
        let (mag, lost) = shr_mag(&self.mag, by.min(1e15) as usize);
        let r = BigInt::new(self.negative, mag);
        Some(if self.negative && lost { r.sub(&BigInt::from_u64(1)) } else { r })
    }

    /// Two's complement with `n` digits.
    fn twos(&self, n: usize) -> Vec<u32> {
        let mut v = self.mag.clone();
        v.resize(n, 0);
        if self.negative {
            let mut carry = true;
            for d in v.iter_mut() {
                let (x, c) = (!*d).overflowing_add(carry as u32);
                *d = x;
                carry = c;
            }
        }
        v
    }
    fn from_twos(mut v: Vec<u32>) -> BigInt {
        let negative = v.last().is_some_and(|x| x >> 31 == 1);
        if negative {
            let mut carry = true;
            for d in v.iter_mut() {
                let (x, c) = (!*d).overflowing_add(carry as u32);
                *d = x;
                carry = c;
            }
        }
        BigInt::new(negative, v)
    }
    pub fn bitwise(&self, o: &BigInt, f: impl Fn(u32, u32) -> u32) -> BigInt {
        let n = self.mag.len().max(o.mag.len()) + 1;
        let (a, b) = (self.twos(n), o.twos(n));
        BigInt::from_twos(a.iter().zip(&b).map(|(x, y)| f(*x, *y)).collect())
    }
    pub fn not(&self) -> BigInt {
        self.neg().sub(&BigInt::from_u64(1))
    }

    /// Wraps to `bits` bits, signed or unsigned.
    pub fn wrap(&self, bits: usize, signed: bool) -> BigInt {
        if bits == 0 {
            return BigInt::default();
        }
        if self.bits() < bits && (signed || !self.negative) {
            return self.clone();
        }
        let n = bits.div_ceil(32) + 1;
        let mut v = self.twos(n.max(self.mag.len() + 1));
        v.truncate(n);
        let (word, bit) = (bits / 32, bits % 32);
        v[word] &= (1u32 << bit) - 1;
        v[word + 1..].iter_mut().for_each(|x| *x = 0);
        let r = BigInt::new(false, v);
        if signed && r.bits() == bits {
            return r.sub(&BigInt::new(false, shl_mag(&[1], bits)));
        }
        r
    }

    /// The low 64 bits in two's complement.
    pub fn low_u64(&self) -> u64 {
        let v = self.twos(self.mag.len().max(2));
        v[0] as u64 | (v[1] as u64) << 32
    }

    pub fn cmp(&self, o: &BigInt) -> Ordering {
        match (self.negative, o.negative) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => cmp_mag(&self.mag, &o.mag),
            (true, true) => cmp_mag(&o.mag, &self.mag),
        }
    }

    /// Compares with a number exactly. `None` for NaN.
    pub fn cmp_f64(&self, n: f64) -> Option<Ordering> {
        if n.is_nan() {
            return None;
        }
        if n.is_infinite() {
            return Some(if n > 0.0 { Ordering::Less } else { Ordering::Greater });
        }
        let whole = BigInt::from_f64(n.trunc()).unwrap_or_default();
        let fraction = n - n.trunc();
        Some(self.cmp(&whole).then(0.0f64.partial_cmp(&fraction).unwrap_or(Ordering::Equal)))
    }
}

/// Larger values than this are refused.
const MAX_BITS: u32 = 1 << 30;

#[cfg(test)]
mod tests {
    use super::*;

    fn b(s: &str) -> BigInt {
        BigInt::parse(s).unwrap()
    }

    #[test]
    fn arithmetic() {
        let x = b("123456789012345678901234567890");
        let y = b("-987654321098765432109876543210");
        assert_eq!(x.mul(&y).to_string_radix(10), "-121932631137021795226185032733622923332237463801111263526900");
        assert_eq!(x.add(&y).to_string_radix(10), "-864197532086419753208641975320");
        let (q, r) = x.mul(&y).add(&b("17")).div_rem(&y).unwrap();
        assert_eq!((q.add(&b("0")), r.to_string_radix(10)), (x.sub(&b("1")).add(&b("0")), b("17").add(&y).to_string_radix(10)));
        assert_eq!(b("2").pow(&b("100")).unwrap().to_string_radix(16), "10000000000000000000000000");
        assert_eq!(b("0xff").to_string_radix(2), "11111111");
    }

    #[test]
    fn bits() {
        assert_eq!(b("-5").shift(&b("1"), false).unwrap(), b("-3"));
        assert_eq!(b("-1").bitwise(&b("0xffffffffff"), |x, y| x & y), b("0xffffffffff"));
        assert_eq!(b("5").not(), b("-6"));
        assert_eq!(b("255").wrap(8, true), b("-1"));
        assert_eq!(b("-1").wrap(64, false).to_string_radix(16), "ffffffffffffffff");
        assert_eq!(b("-129").wrap(8, true), b("127"));
        assert_eq!(b("9007199254740993").to_f64(), 9007199254740992.0);
        assert_eq!(BigInt::from_f64(1e21).unwrap().to_string_radix(10), "1000000000000000000000");
        assert_eq!(b("1").cmp_f64(1.5), Some(Ordering::Less));
        assert_eq!(b("-1").cmp_f64(-1.5), Some(Ordering::Greater));
    }
}
