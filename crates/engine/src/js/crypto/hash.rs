//! Hash functions that aws-lc does not offer: everything around Keccak
//! (FIPS 202, SP 800-185, RFC 9861), and Argon2 (RFC 9106) on BLAKE2b
//! (RFC 7693).

/// The permutation Keccak-p[1600] with the last `rounds` of its 24 rounds.
fn permute(a: &mut [u64; 25], rounds: usize) {
    const RC: [u64; 24] = [
        0x1, 0x8082, 0x800000000000808a, 0x8000000080008000, 0x808b, 0x80000001, 0x8000000080008081, 0x8000000000008009, 0x8a, 0x88, 0x80008009, 0x8000000a,
        0x8000808b, 0x800000000000008b, 0x8000000000008089, 0x8000000000008003, 0x8000000000008002, 0x8000000000000080, 0x800a, 0x800000008000000a,
        0x8000000080008081, 0x8000000000008080, 0x80000001, 0x8000000080008008,
    ];
    /// Where each lane goes, starting from lane 1, and how far it turns.
    const MOVES: [(usize, u32); 24] = [
        (10, 1), (7, 3), (11, 6), (17, 10), (18, 15), (3, 21), (5, 28), (16, 36), (8, 45), (21, 55), (24, 2), (4, 14),
        (15, 27), (23, 41), (19, 56), (13, 8), (12, 25), (2, 43), (20, 62), (14, 18), (22, 39), (9, 61), (6, 20), (1, 44),
    ];
    for rc in &RC[24 - rounds..] {
        let c: [u64; 5] = std::array::from_fn(|x| a[x] ^ a[x + 5] ^ a[x + 10] ^ a[x + 15] ^ a[x + 20]);
        for i in 0..25 {
            a[i] ^= c[(i + 4) % 5] ^ c[(i + 1) % 5].rotate_left(1);
        }
        let mut t = a[1];
        for (to, by) in MOVES {
            t = std::mem::replace(&mut a[to], t.rotate_left(by));
        }
        for row in a.chunks_exact_mut(5) {
            let r: [u64; 5] = std::array::from_fn(|x| row[x]);
            for x in 0..5 {
                row[x] = r[x] ^ !r[(x + 1) % 5] & r[(x + 2) % 5];
            }
        }
        a[0] ^= rc;
    }
}

/// The sponge: takes in all parts, ends them with `domain` and gives `len` bytes.
fn sponge(rate: usize, rounds: usize, domain: u8, parts: &[&[u8]], len: usize) -> Vec<u8> {
    let (mut a, mut at) = ([0u64; 25], 0);
    let mix = |a: &mut [u64; 25], at: usize, b: u8| a[at / 8] ^= (b as u64) << (at % 8 * 8);
    for part in parts {
        let mut part = *part;
        while !part.is_empty() {
            if at == 0 && part.len() >= rate {
                for (lane, b) in a.iter_mut().zip(part[..rate].chunks_exact(8)) {
                    *lane ^= u64::from_le_bytes(std::array::from_fn(|i| b[i]));
                }
                permute(&mut a, rounds);
                part = &part[rate..];
                continue;
            }
            let n = part.len().min(rate - at);
            part[..n].iter().enumerate().for_each(|(i, &b)| mix(&mut a, at + i, b));
            (at, part) = (at + n, &part[n..]);
            if at == rate {
                permute(&mut a, rounds);
                at = 0;
            }
        }
    }
    mix(&mut a, at, domain);
    mix(&mut a, rate - 1, 0x80);
    let mut out = Vec::new();
    while out.len() < len {
        permute(&mut a, rounds);
        out.extend(a[..rate / 8].iter().flat_map(|l| l.to_le_bytes()));
    }
    out.truncate(len);
    out
}

/// SHA3 with a digest of `size` bytes.
pub fn sha3(size: usize, data: &[u8]) -> Vec<u8> {
    sponge(200 - 2 * size, 24, 6, &[data], size)
}
/// The rate for a security of 128 or 256 bits.
fn rate(bits: usize) -> usize {
    200 - bits / 4
}
pub fn shake(bits: usize, parts: &[&[u8]], len: usize) -> Vec<u8> {
    sponge(rate(bits), 24, 0x1f, parts, len)
}
pub fn turbo(bits: usize, domain: u8, parts: &[&[u8]], len: usize) -> Vec<u8> {
    sponge(rate(bits), 12, domain, parts, len)
}

/// The bytes of a number, the highest first, without zeros in front.
fn number(n: usize, least: usize) -> Vec<u8> {
    let b = (n as u64).to_be_bytes();
    b[((n as u64).leading_zeros() as usize / 8).min(8 - least)..].to_vec()
}
fn left_encode(n: usize) -> Vec<u8> {
    let b = number(n, 1);
    [&[b.len() as u8], &b[..]].concat()
}
fn right_encode(n: usize, least: usize) -> Vec<u8> {
    let b = number(n, least);
    [&b[..], &[b.len() as u8]].concat()
}
/// `bytepad` of the encoded strings.
fn padded(rate: usize, strings: &[&[u8]]) -> Vec<u8> {
    let mut out = left_encode(rate);
    for s in strings {
        out.extend(left_encode(s.len() * 8));
        out.extend_from_slice(s);
    }
    out.resize(out.len().next_multiple_of(rate), 0);
    out
}

pub fn cshake(bits: usize, name: &[u8], custom: &[u8], parts: &[&[u8]], len: usize) -> Vec<u8> {
    if name.is_empty() && custom.is_empty() {
        return shake(bits, parts, len);
    }
    let start = padded(rate(bits), &[name, custom]);
    let all: Vec<&[u8]> = std::iter::once(&start[..]).chain(parts.iter().copied()).collect();
    sponge(rate(bits), 24, 4, &all, len)
}
pub fn kmac(bits: usize, key: &[u8], custom: &[u8], data: &[u8], len: usize) -> Vec<u8> {
    cshake(bits, b"KMAC", custom, &[&padded(rate(bits), &[key]), data, &right_encode(len * 8, 1)], len)
}
/// KT128 and KT256: chunks of 8 KiB after the first are hashed on their own.
pub fn kangaroo(bits: usize, custom: &[u8], data: &[u8], len: usize) -> Vec<u8> {
    const CHUNK: usize = 8192;
    let all = [data, custom, &right_encode(custom.len(), 0)].concat();
    if all.len() <= CHUNK {
        return turbo(bits, 7, &[&all], len);
    }
    let mut node = all[..CHUNK].to_vec();
    node.extend([3, 0, 0, 0, 0, 0, 0, 0]);
    let rest = all[CHUNK..].chunks(CHUNK);
    let end = [&right_encode(rest.len(), 0)[..], &[0xff, 0xff]].concat();
    rest.for_each(|c| node.extend(turbo(bits, 0x0b, &[c], bits / 4)));
    turbo(bits, 6, &[&node, &end], len)
}

/// The words that BLAKE2b mixes: first the columns, then the diagonals.
const QUARTERS: [[usize; 4]; 8] =
    [[0, 4, 8, 12], [1, 5, 9, 13], [2, 6, 10, 14], [3, 7, 11, 15], [0, 5, 10, 15], [1, 6, 11, 12], [2, 7, 8, 13], [3, 4, 9, 14]];

/// BLAKE2b without a key.
fn blake2b(len: usize, parts: &[&[u8]]) -> Vec<u8> {
    const IV: [u64; 8] = [
        0x6a09e667f3bcc908, 0xbb67ae8584caa73b, 0x3c6ef372fe94f82b, 0xa54ff53a5f1d36f1, 0x510e527fade682d1, 0x9b05688c2b3e6c1f, 0x1f83d9abfb41bd6b, 0x5be0cd19137e2179,
    ];
    const ORDER: [[usize; 16]; 10] = [
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
        [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
        [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
        [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
        [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
        [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
        [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
        [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
        [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
        [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
    ];
    let data = parts.concat();
    let mut h = IV;
    h[0] ^= 0x01010000 ^ len as u64;
    let blocks = data.len().div_ceil(128).max(1);
    for n in 0..blocks {
        let part = &data[n * 128..data.len().min(n * 128 + 128)];
        let mut block = [0; 128];
        block[..part.len()].copy_from_slice(part);
        let m: [u64; 16] = std::array::from_fn(|i| u64::from_le_bytes(std::array::from_fn(|k| block[i * 8 + k])));
        let mut v: [u64; 16] = std::array::from_fn(|i| if i < 8 { h[i] } else { IV[i - 8] });
        v[12] ^= (n * 128 + part.len()) as u64;
        if n + 1 == blocks {
            v[14] = !v[14];
        }
        for round in 0..12 {
            let s = &ORDER[round % 10];
            for (i, [a, b, c, d]) in QUARTERS.into_iter().enumerate() {
                v[a] = v[a].wrapping_add(v[b]).wrapping_add(m[s[2 * i]]);
                v[d] = (v[d] ^ v[a]).rotate_right(32);
                v[c] = v[c].wrapping_add(v[d]);
                v[b] = (v[b] ^ v[c]).rotate_right(24);
                v[a] = v[a].wrapping_add(v[b]).wrapping_add(m[s[2 * i + 1]]);
                v[d] = (v[d] ^ v[a]).rotate_right(16);
                v[c] = v[c].wrapping_add(v[d]);
                v[b] = (v[b] ^ v[c]).rotate_right(63);
            }
        }
        for i in 0..8 {
            h[i] ^= v[i] ^ v[i + 8];
        }
    }
    let mut out: Vec<u8> = h.iter().flat_map(|x| x.to_le_bytes()).collect();
    out.truncate(len);
    out
}

type Block = [u64; 128];

/// The function G of Argon2. The old content of `out` is mixed in if `keep` is set.
fn compress(x: &Block, y: &Block, out: &mut Block, keep: bool) {
    let r: Block = std::array::from_fn(|i| x[i] ^ y[i]);
    let mut z = r;
    let mut mix = |at: [usize; 16]| {
        let f = |a: u64, b: u64| a.wrapping_add(b).wrapping_add(((a as u32 as u64) * (b as u32 as u64)) << 1);
        for q in QUARTERS {
            let [a, b, c, d] = q.map(|i| at[i]);
            z[a] = f(z[a], z[b]);
            z[d] = (z[d] ^ z[a]).rotate_right(32);
            z[c] = f(z[c], z[d]);
            z[b] = (z[b] ^ z[c]).rotate_right(24);
            z[a] = f(z[a], z[b]);
            z[d] = (z[d] ^ z[a]).rotate_right(16);
            z[c] = f(z[c], z[d]);
            z[b] = (z[b] ^ z[c]).rotate_right(63);
        }
    };
    for row in 0..8 {
        mix(std::array::from_fn(|i| row * 16 + i));
    }
    for col in 0..8 {
        mix(std::array::from_fn(|i| i / 2 * 16 + col * 2 + i % 2));
    }
    for i in 0..128 {
        out[i] = z[i] ^ r[i] ^ if keep { out[i] } else { 0 };
    }
}

/// The variable-length hash H' of Argon2.
fn long_hash(len: usize, parts: &[&[u8]]) -> Vec<u8> {
    let size = (len as u32).to_le_bytes();
    let all: Vec<&[u8]> = std::iter::once(&size[..]).chain(parts.iter().copied()).collect();
    if len <= 64 {
        return blake2b(len, &all);
    }
    let (mut v, mut out) = (blake2b(64, &all), Vec::new());
    while len - out.len() > 64 {
        out.extend_from_slice(&v[..32]);
        v = blake2b((len - out.len()).min(64), &[&v]);
    }
    out.extend(v);
    out
}

pub struct Argon2<'a> {
    /// 0 for Argon2d, 1 for Argon2i, 2 for Argon2id.
    pub kind: u32,
    pub password: &'a [u8],
    pub salt: &'a [u8],
    pub secret: &'a [u8],
    pub data: &'a [u8],
    pub lanes: u32,
    /// In KiB, at least 8 for each lane.
    pub memory: u32,
    pub passes: u32,
}

impl Argon2<'_> {
    /// Gives nothing if there is not enough memory.
    pub fn derive(&self, len: usize) -> Option<Vec<u8>> {
        let lanes = self.lanes as usize;
        let segment = self.memory as usize / (4 * lanes);
        let width = segment * 4;
        let mut start = Vec::new();
        for n in [self.lanes, len as u32, self.memory, self.passes, 0x13, self.kind] {
            start.extend(n.to_le_bytes());
        }
        for part in [self.password, self.salt, self.secret, self.data] {
            start.extend((part.len() as u32).to_le_bytes());
            start.extend_from_slice(part);
        }
        let h0 = blake2b(64, &[&start]);
        let mut m: Vec<Block> = Vec::new();
        m.try_reserve_exact(lanes * width).ok()?;
        m.resize(lanes * width, [0; 128]);
        for lane in 0..lanes {
            for i in 0..2 {
                let b = long_hash(1024, &[&h0, &(i as u32).to_le_bytes(), &(lane as u32).to_le_bytes()]);
                m[lane * width + i] = std::array::from_fn(|k| u64::from_le_bytes(std::array::from_fn(|j| b[k * 8 + j])));
            }
        }
        for pass in 0..self.passes as usize {
            for slice in 0..4 {
                for lane in 0..lanes {
                    self.fill(&mut m, pass, slice, lane, segment);
                }
            }
        }
        let mut last = m[width - 1];
        for lane in 1..lanes {
            last.iter_mut().zip(&m[lane * width + width - 1]).for_each(|(a, b)| *a ^= b);
        }
        let last: Vec<u8> = last.iter().flat_map(|x| x.to_le_bytes()).collect();
        Some(long_hash(len, &[&last]))
    }
    fn fill(&self, m: &mut [Block], pass: usize, slice: usize, lane: usize, segment: usize) {
        let (lanes, width) = (self.lanes as usize, segment * 4);
        // Whether the places to read do not depend on the password.
        let independent = self.kind == 1 || self.kind == 2 && pass == 0 && slice < 2;
        let (mut input, mut addresses): (Block, Block) = ([0; 128], [0; 128]);
        for (i, n) in [pass, lane, slice, m.len(), self.passes as usize, self.kind as usize].into_iter().enumerate() {
            input[i] = n as u64;
        }
        for i in 0..segment {
            if independent && i % 128 == 0 {
                input[6] += 1;
                let mut once = [0; 128];
                compress(&[0; 128], &input, &mut once, false);
                compress(&[0; 128], &once, &mut addresses, false);
            }
            if pass == 0 && slice == 0 && i < 2 {
                continue;
            }
            let at = slice * segment + i;
            let before = m[lane * width + (at + width - 1) % width];
            let j = if independent { addresses[i % 128] } else { before[0] };
            let from = if pass == 0 && slice == 0 { lane } else { (j >> 32) as usize % lanes };
            // How many blocks can be read, and where they begin.
            let done = if pass == 0 { slice * segment } else { width - segment };
            let area = if from == lane { done + i - 1 } else { done - (i == 0) as usize };
            let j = j as u32 as u64;
            let back = (area as u64 * ((j * j) >> 32)) >> 32;
            let first = if pass == 0 || slice == 3 { 0 } else { (slice + 1) * segment };
            let there = (first + area - 1 - back as usize) % width;
            let other = m[from * width + there];
            compress(&before, &other, &mut m[lane * width + at], pass > 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }
    #[test]
    fn keccak_family() {
        assert_eq!(hex(&sha3(32, b"abc")), "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532");
        assert_eq!(hex(&kangaroo(128, b"", b"", 32)), "1ac2d450fc3b4205d19da7bfca1b37513c0803577ac7167f06fe2ce1f0ef39e5");
    }
    #[test]
    fn blake() {
        assert!(hex(&blake2b(64, &[b"abc"])).starts_with("ba80a53f981c4d0d6a2797b69f12f6e94c212f14685ac4b74b12bb6fdbffa2d1"));
    }
    #[test]
    fn argon2id() {
        let a = Argon2 { kind: 2, password: &[1; 32], salt: &[2; 16], secret: &[3; 8], data: &[4; 12], lanes: 4, memory: 32, passes: 3 };
        assert_eq!(hex(&a.derive(32).unwrap()), "0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659");
    }
}
