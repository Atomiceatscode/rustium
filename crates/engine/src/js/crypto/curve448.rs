//! X448 (RFC 7748) and Ed448 (RFC 8032), which aws-lc does not have. No
//! branch or address depends on a secret.

use super::hash::shake;

/// A number modulo p = 2^448 - 2^224 - 1, in limbs of 56 bits.
#[derive(Clone, Copy)]
struct Field([u64; 8]);

const MASK: u64 = (1 << 56) - 1;
const P: [u64; 8] = [MASK, MASK, MASK, MASK, MASK - 1, MASK, MASK, MASK];
const ZERO: Field = Field([0; 8]);
const ONE: Field = Field([1, 0, 0, 0, 0, 0, 0, 0]);

impl Field {
    fn small(n: u64) -> Field {
        Field([n, 0, 0, 0, 0, 0, 0, 0])
    }
    /// From 56 bytes, the lowest first.
    fn from(b: &[u8]) -> Field {
        Field(std::array::from_fn(|i| (0..7).fold(0, |n, k| n | (b[i * 7 + k] as u64) << (8 * k))))
    }
    /// The one form below p.
    fn bytes(self) -> [u8; 56] {
        let mut a = self.0;
        for _ in 0..3 {
            let mut carry = 0;
            for l in &mut a {
                carry += *l;
                (*l, carry) = (carry & MASK, carry >> 56);
            }
            a[0] += carry;
            a[4] += carry;
        }
        let (mut t, mut borrow) = ([0; 8], 0);
        for i in 0..8 {
            let d = a[i].wrapping_sub(P[i]).wrapping_sub(borrow);
            (t[i], borrow) = (d & MASK, d >> 63);
        }
        let keep = borrow.wrapping_neg();
        let a: [u64; 8] = std::array::from_fn(|i| a[i] & keep | t[i] & !keep);
        std::array::from_fn(|i| (a[i / 7] >> (i % 7 * 8)) as u8)
    }
    /// Makes the limbs small again, up to one bit.
    fn carried(self) -> Field {
        let a = self.0;
        let top = a[7] >> 56;
        Field(std::array::from_fn(|i| (a[i] & MASK) + if i == 0 { top } else { a[i - 1] >> 56 } + if i == 4 { top } else { 0 }))
    }
    fn add(self, o: Field) -> Field {
        Field(std::array::from_fn(|i| self.0[i] + o.0[i])).carried()
    }
    fn sub(self, o: Field) -> Field {
        Field(std::array::from_fn(|i| self.0[i] + 2 * P[i] - o.0[i])).carried()
    }
    fn mul(self, o: Field) -> Field {
        let mut c = [0u128; 15];
        for i in 0..8 {
            for j in 0..8 {
                c[i + j] += self.0[i] as u128 * o.0[j] as u128;
            }
        }
        // 2^448 = 2^224 + 1
        for i in (8..15).rev() {
            c[i - 8] += c[i];
            c[i - 4] += c[i];
        }
        for _ in 0..2 {
            let mut carry = 0;
            for l in &mut c[..8] {
                carry += *l;
                (*l, carry) = (carry & MASK as u128, carry >> 56);
            }
            c[0] += carry;
            c[4] += carry;
        }
        Field(std::array::from_fn(|i| c[i] as u64))
    }
    fn square(self) -> Field {
        self.mul(self)
    }
    /// To the power of 2^446 - 2^222 - 1, which is (p - 3) / 4.
    fn power(self) -> Field {
        let mut r = ONE;
        for bit in (0..446).rev() {
            r = r.square();
            if bit != 222 {
                r = r.mul(self);
            }
        }
        r
    }
    /// To the power of p - 2. Zero stays zero.
    fn inverse(self) -> Field {
        self.power().square().square().mul(self)
    }
    fn is(self, o: Field) -> bool {
        self.bytes() == o.bytes()
    }
    /// Swaps two numbers if `bit` is 1.
    fn swap(a: &mut Field, b: &mut Field, bit: u64) {
        let mask = bit.wrapping_neg();
        for i in 0..8 {
            let t = (a.0[i] ^ b.0[i]) & mask;
            a.0[i] ^= t;
            b.0[i] ^= t;
        }
    }
}

/// X448 of a scalar and the coordinate of a point.
pub fn x448(scalar: &[u8], x: &[u8]) -> [u8; 56] {
    let mut k: [u8; 56] = std::array::from_fn(|i| scalar[i]);
    k[0] &= 252;
    k[55] |= 128;
    let x1 = Field::from(x);
    let (mut x2, mut z2, mut x3, mut z3, mut last) = (ONE, ZERO, x1, ONE, 0);
    for t in (0..448).rev() {
        let bit = (k[t / 8] >> (t % 8) & 1) as u64;
        Field::swap(&mut x2, &mut x3, last ^ bit);
        Field::swap(&mut z2, &mut z3, last ^ bit);
        last = bit;
        let (a, b, c, d) = (x2.add(z2), x2.sub(z2), x3.add(z3), x3.sub(z3));
        let (aa, bb, da, cb) = (a.square(), b.square(), d.mul(a), c.mul(b));
        let e = aa.sub(bb);
        x3 = da.add(cb).square();
        z3 = x1.mul(da.sub(cb).square());
        x2 = aa.mul(bb);
        z2 = e.mul(aa.add(Field::small(39081).mul(e)));
    }
    Field::swap(&mut x2, &mut x3, last);
    Field::swap(&mut z2, &mut z3, last);
    x2.mul(z2.inverse()).bytes()
}
pub fn x448_public(scalar: &[u8]) -> [u8; 56] {
    let mut base = [0; 56];
    base[0] = 5;
    x448(scalar, &base)
}

/// A point of edwards448 in projective coordinates.
#[derive(Clone, Copy)]
struct Point(Field, Field, Field);

const NEUTRAL: Point = Point(ZERO, ONE, ONE);

impl Point {
    fn base() -> Point {
        let read = |s: &str| {
            let b: Vec<u8> = (0..56).rev().map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap_or(0)).collect();
            Field::from(&b)
        };
        let x = read("4f1970c66bed0ded221d15a622bf36da9e146570470f1767ea6de324a3d3a46412ae1af72ab66511433b80e18b00938e2626a82bc70cc05e");
        let y = read("693f46716eb6bc248876203756c9c7624bea73736ca3984087789c1e05a0c2d73ad3ff1ce67c39c4fdbd132c4ed7c8ad9808795bf230fa14");
        Point(x, y, ONE)
    }
    fn add(self, o: Point) -> Point {
        let (a, c, d) = (self.2.mul(o.2), self.0.mul(o.0), self.1.mul(o.1));
        let b = a.square();
        // The d of the curve is -39081.
        let e = ZERO.sub(Field::small(39081).mul(c).mul(d));
        let (f, g) = (b.sub(e), b.add(e));
        let h = self.0.add(self.1).mul(o.0.add(o.1));
        Point(a.mul(f).mul(h.sub(c).sub(d)), a.mul(g).mul(d.sub(c)), f.mul(g))
    }
    fn double(self) -> Point {
        let b = self.0.add(self.1).square();
        let (c, d) = (self.0.square(), self.1.square());
        let e = c.add(d);
        let h = self.2.square();
        let j = e.sub(h.add(h));
        Point(b.sub(e).mul(j), e.mul(c.sub(d)), e.mul(j))
    }
    fn times(self, k: &[u8]) -> Point {
        let mut r = NEUTRAL;
        for t in (0..k.len() * 8).rev() {
            r = r.double();
            let (bit, mut s) = ((k[t / 8] >> (t % 8) & 1) as u64, r.add(self));
            Field::swap(&mut r.0, &mut s.0, bit);
            Field::swap(&mut r.1, &mut s.1, bit);
            Field::swap(&mut r.2, &mut s.2, bit);
        }
        r
    }
    fn negative(self) -> Point {
        Point(ZERO.sub(self.0), self.1, self.2)
    }
    fn encode(self) -> [u8; 57] {
        let z = self.2.inverse();
        let (x, y) = (self.0.mul(z).bytes(), self.1.mul(z).bytes());
        std::array::from_fn(|i| if i < 56 { y[i] } else { x[0] << 7 })
    }
    fn decode(b: &[u8]) -> Option<Point> {
        let y = Field::from(&b[..56]);
        if b[56] & 127 != 0 || y.bytes()[..] != b[..56] {
            return None;
        }
        let yy = y.square();
        let u = yy.sub(ONE);
        let v = ZERO.sub(Field::small(39081).mul(yy)).sub(ONE);
        let u3v = u.square().mul(u).mul(v);
        let mut x = u3v.mul(u3v.mul(u.square()).mul(v.square()).power());
        if !v.mul(x.square()).is(u) {
            return None;
        }
        let sign = b[56] >> 7;
        if x.is(ZERO) && sign == 1 {
            return None;
        }
        if x.bytes()[0] & 1 != sign {
            x = ZERO.sub(x);
        }
        Some(Point(x, y, ONE))
    }
    /// Whether four times the point is nothing.
    fn is_small(self) -> bool {
        let p = self.double().double();
        p.0.is(ZERO) && p.1.is(p.2)
    }
}

/// The order of the base point, the lowest limb first.
const L: [u64; 7] = [
    0x2378c292ab5844f3, 0x216cc2728dc58f55, 0xc44edb49aed63690, 0xffffffff7cca23e9, 0xffffffffffffffff, 0xffffffffffffffff, 0x3fffffffffffffff,
];
/// A number modulo L, bit by bit from the top.
fn reduce(n: &[u8]) -> [u64; 7] {
    let mut r = [0u64; 7];
    for t in (0..n.len() * 8).rev() {
        let mut bit = (n[t / 8] >> (t % 8) & 1) as u64;
        for l in &mut r {
            (*l, bit) = (*l << 1 | bit, *l >> 63);
        }
        let (mut s, mut borrow) = ([0; 7], 0);
        for i in 0..7 {
            let d = r[i] as i128 - L[i] as i128 - borrow;
            (s[i], borrow) = (d as u64, d >> 127 & 1);
        }
        let keep = (borrow as u64).wrapping_neg();
        r = std::array::from_fn(|i| r[i] & keep | s[i] & !keep);
    }
    r
}
fn scalar_bytes(n: &[u64]) -> Vec<u8> {
    n.iter().flat_map(|l| l.to_le_bytes()).collect()
}
/// a * b + c modulo L.
fn mul_add(a: &[u64; 7], b: &[u64; 7], c: &[u64; 7]) -> [u64; 7] {
    let mut t = [0u64; 15];
    t[..7].copy_from_slice(c);
    for i in 0..7 {
        let mut carry = 0u128;
        for j in 0..7 {
            carry += t[i + j] as u128 + a[i] as u128 * b[j] as u128;
            (t[i + j], carry) = (carry as u64, carry >> 64);
        }
        for l in &mut t[i + 7..] {
            carry += *l as u128;
            (*l, carry) = (carry as u64, carry >> 64);
        }
    }
    reduce(&scalar_bytes(&t))
}

/// The scalar and the prefix that a seed stands for, 57 bytes each.
fn expand(seed: &[u8]) -> Vec<u8> {
    let mut h = shake(256, &[seed], 114);
    h[0] &= 252;
    h[55] |= 128;
    h[56] = 0;
    h
}
fn hashed(context: &[u8], parts: [&[u8]; 3]) -> [u64; 7] {
    reduce(&shake(256, &[b"SigEd448\0", &[context.len() as u8], context, parts[0], parts[1], parts[2]], 114))
}
pub fn ed448_public(seed: &[u8]) -> [u8; 57] {
    Point::base().times(&expand(seed)[..57]).encode()
}
/// The context has to be shorter than 256 bytes.
pub fn ed448_sign(seed: &[u8], public: &[u8], context: &[u8], message: &[u8]) -> Vec<u8> {
    let h = expand(seed);
    let r = hashed(context, [&h[57..], message, &[]]);
    let point = Point::base().times(&scalar_bytes(&r)).encode();
    let k = hashed(context, [&point, public, message]);
    let s = mul_add(&k, &reduce(&h[..57]), &r);
    [&point[..], &scalar_bytes(&s), &[0]].concat()
}
pub fn ed448_verify(public: &[u8], context: &[u8], signature: &[u8], message: &[u8]) -> bool {
    if signature.len() != 114 || signature[113] != 0 || scalar_bytes(&reduce(&signature[57..])) != signature[57..113] {
        return false;
    }
    let (Some(a), Some(r)) = (Point::decode(public), Point::decode(&signature[..57])) else { return false };
    if a.is_small() || r.is_small() {
        return false;
    }
    let k = hashed(context, [&signature[..57], public, message]);
    let p = Point::base().times(&signature[57..113]).add(a.negative().times(&scalar_bytes(&k)));
    p.encode()[..] == signature[..57]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_and_agrees() {
        // The order of the base point is L.
        let p = Point::base().times(&scalar_bytes(&L));
        assert!(p.0.is(ZERO) && p.1.is(p.2));
        let seed = [7; 57];
        let public = ed448_public(&seed);
        let s = ed448_sign(&seed, &public, b"c", b"hello");
        assert!(ed448_verify(&public, b"c", &s, b"hello"));
        assert!(!ed448_verify(&public, b"", &s, b"hello"));
        let (a, b) = ([3; 56], [9; 56]);
        assert_eq!(x448(&a, &x448_public(&b)), x448(&b, &x448_public(&a)));
        // RFC 7748 §5.2, after one iteration.
        let r = x448(&x448_public_base(), &x448_public_base());
        assert_eq!(r[..8], [0x3f, 0x48, 0x2c, 0x8a, 0x9f, 0x19, 0xb0, 0x1e]);
    }
    fn x448_public_base() -> [u8; 56] {
        std::array::from_fn(|i| if i == 0 { 5 } else { 0 })
    }
}
