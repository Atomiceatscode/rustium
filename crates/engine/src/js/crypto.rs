//! The algorithms of the Web Cryptography API. The script (`boot/2-crypto.js`)
//! knows the rules of the standard; here are plain functions from bytes to
//! bytes. Most call aws-lc directly, because its safe wrapper leaves out much
//! of what the standard allows.
//!
//! The key of an elliptic curve or a newer algorithm is the public key in its
//! raw form, after the secret if the key is private. Those of RSA are the DER
//! structures of PKCS #1.

mod curve448;
mod hash;

use super::worker::{from_items, to_items};
use super::*;
use crate::post::{self, Item};
use aws_lc_sys as sys;
use std::ptr::{null, null_mut};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, LazyLock, Mutex};

/// The name of the exception to throw.
type Fail = &'static str;
type Out<T = Vec<u8>> = Result<T, Fail>;
const OPERATION: Fail = "OperationError";
const DATA: Fail = "DataError";

/// Things of aws-lc that have to be freed.
macro_rules! owned {
    ($($name:ident $of:ident $free:ident;)*) => {$(
        struct $name(*mut sys::$of);
        impl $name {
            fn new(p: *mut sys::$of) -> Out<Self> {
                if p.is_null() { fail() } else { Ok(Self(p)) }
            }
        }
        impl Drop for $name {
            fn drop(&mut self) {
                // SAFETY: the pointer is not null and belongs to this object.
                unsafe { sys::$free(self.0) }
            }
        }
    )*};
}
owned! {
    Cipher EVP_CIPHER_CTX EVP_CIPHER_CTX_free;
    Aead EVP_AEAD_CTX EVP_AEAD_CTX_free;
    Digest EVP_MD_CTX EVP_MD_CTX_free;
    PKey EVP_PKEY EVP_PKEY_free;
    Context EVP_PKEY_CTX EVP_PKEY_CTX_free;
    Rsa RSA RSA_free;
    Big BIGNUM BN_free;
    Point EC_POINT EC_POINT_free;
    EcKey EC_KEY EC_KEY_free;
    Signature ECDSA_SIG ECDSA_SIG_free;
}

/// Forgets the errors of aws-lc, which would otherwise wait for the next one
/// who asks.
fn fail<T>() -> Out<T> {
    // SAFETY: only touches the list of this thread.
    unsafe { sys::ERR_clear_error() };
    Err(OPERATION)
}
/// Whether a function of aws-lc was happy.
fn check(result: i32) -> Out<()> {
    if result == 1 { Ok(()) } else { fail() }
}
fn random(n: usize) -> Out {
    let mut b = vec![0; n];
    aws_lc_rs::rand::fill(&mut b).map_err(|_| OPERATION)?;
    Ok(b)
}
/// Room for `n` bytes, which can be more than there are.
fn room(n: usize) -> Out {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| OPERATION)?;
    v.resize(n, 0);
    Ok(v)
}

// ---- hashes --------------------------------------------------------------

fn md(name: &str) -> Out<*const sys::EVP_MD> {
    // SAFETY: these give pointers to constants.
    unsafe {
        Ok(match name {
            "SHA-1" => sys::EVP_sha1(),
            "SHA-256" => sys::EVP_sha256(),
            "SHA-384" => sys::EVP_sha384(),
            "SHA-512" => sys::EVP_sha512(),
            "SHA3-256" => sys::EVP_sha3_256(),
            "SHA3-384" => sys::EVP_sha3_384(),
            "SHA3-512" => sys::EVP_sha3_512(),
            _ => return Err("NotSupportedError"),
        })
    }
}
/// The longest digest: SHA-512.
const LONGEST: usize = 64;
/// A digest, or nothing if there is no such algorithm.
pub(crate) fn plain(name: &str, data: &[u8]) -> Option<Vec<u8>> {
    digest(name, data).ok()
}
fn digest(name: &str, data: &[u8]) -> Out {
    let (md, mut out, mut n) = (md(name)?, vec![0; LONGEST], 0);
    // SAFETY: `out` has room for the longest digest.
    check(unsafe { sys::EVP_Digest(data.as_ptr().cast(), data.len(), out.as_mut_ptr(), &mut n, md, null_mut()) })?;
    out.truncate(n as usize);
    Ok(out)
}
/// The functions that give as many bytes as wanted.
fn free_digest(name: &str, data: &[u8], len: usize, function: &[u8], custom: &[u8], domain: u8) -> Out {
    room(len)?;
    let bits = if name.ends_with("128") { 128 } else { 256 };
    Ok(match name.as_bytes()[0] {
        b'c' => hash::cshake(bits, function, custom, &[data], len),
        b'T' => hash::turbo(bits, domain, &[data], len),
        _ => hash::kangaroo(bits, custom, data, len),
    })
}
fn hmac(hash: &str, key: &[u8], data: &[u8]) -> Out {
    let (md, mut out, mut n) = (md(hash)?, vec![0; LONGEST], 0);
    // SAFETY: `out` has room for the longest digest.
    if unsafe { sys::HMAC(md, key.as_ptr().cast(), key.len(), data.as_ptr(), data.len(), out.as_mut_ptr(), &mut n) }.is_null() {
        return fail();
    }
    out.truncate(n as usize);
    Ok(out)
}
fn hkdf(hash: &str, key: &[u8], salt: &[u8], info: &[u8], len: usize) -> Out {
    let (md, mut out) = (md(hash)?, room(len)?);
    // SAFETY: all lengths are those of the slices.
    check(unsafe { sys::HKDF(out.as_mut_ptr(), len, md, key.as_ptr(), key.len(), salt.as_ptr(), salt.len(), info.as_ptr(), info.len()) })?;
    Ok(out)
}
fn pbkdf2(hash: &str, key: &[u8], salt: &[u8], rounds: u32, len: usize) -> Out {
    let (md, mut out) = (md(hash)?, room(len)?);
    // SAFETY: all lengths are those of the slices.
    check(unsafe { sys::PKCS5_PBKDF2_HMAC(key.as_ptr().cast(), key.len(), salt.as_ptr(), salt.len(), rounds, md, len, out.as_mut_ptr()) })?;
    Ok(out)
}

// ---- AES and ChaCha20 ----------------------------------------------------

struct Mode<'a> {
    cipher: *const sys::EVP_CIPHER,
    seal: bool,
    key: &'a [u8],
    iv: &'a [u8],
}

/// Runs a cipher over the data. `tag` is the length of the tag that is made
/// and follows the output, or that ends the data and is checked.
fn cipher(m: Mode, extra: &[u8], data: &[u8], tag: Option<usize>) -> Out {
    let (data, expected) = match tag {
        Some(n) if !m.seal => data.split_at(data.len().checked_sub(n).ok_or(OPERATION)?),
        _ => (data, &[][..]),
    };
    let mut out = room(data.len() + 32)?;
    let mut at = 0;
    // SAFETY: the callers pick the cipher by the length of the key and check
    // that of the IV; the output never gets longer than the data and one block.
    unsafe {
        let c = Cipher::new(sys::EVP_CIPHER_CTX_new())?;
        check(sys::EVP_CipherInit_ex(c.0, m.cipher, null_mut(), null(), null(), m.seal as i32))?;
        if tag.is_some() {
            check(sys::EVP_CIPHER_CTX_ctrl(c.0, sys::EVP_CTRL_AEAD_SET_IVLEN, m.iv.len() as i32, null_mut()))?;
        }
        check(sys::EVP_CipherInit_ex(c.0, null(), null_mut(), m.key.as_ptr(), m.iv.as_ptr(), m.seal as i32))?;
        if !expected.is_empty() {
            let mut t = expected.to_vec();
            check(sys::EVP_CIPHER_CTX_ctrl(c.0, sys::EVP_CTRL_AEAD_SET_TAG, t.len() as i32, t.as_mut_ptr().cast()))?;
        }
        let mut n = 0;
        // Lengths are C ints.
        for part in extra.chunks(1 << 30) {
            check(sys::EVP_CipherUpdate(c.0, null_mut(), &mut n, part.as_ptr(), part.len() as i32))?;
        }
        for part in data.chunks(1 << 30) {
            check(sys::EVP_CipherUpdate(c.0, out[at..].as_mut_ptr(), &mut n, part.as_ptr(), part.len() as i32))?;
            at += n as usize;
        }
        check(sys::EVP_CipherFinal_ex(c.0, out[at..].as_mut_ptr(), &mut n))?;
        out.truncate(at + n as usize);
        if let (Some(n), true) = (tag, m.seal) {
            let mut t = [0u8; 16];
            check(sys::EVP_CIPHER_CTX_ctrl(c.0, sys::EVP_CTRL_AEAD_GET_TAG, 16, t.as_mut_ptr().cast()))?;
            out.extend_from_slice(&t[..n]);
        }
    }
    Ok(out)
}
fn by_size(key: &[u8], ciphers: [unsafe extern "C" fn() -> *const sys::EVP_CIPHER; 3]) -> Out<*const sys::EVP_CIPHER> {
    let i = [16, 24, 32].iter().position(|&n| n == key.len()).ok_or(OPERATION)?;
    // SAFETY: these give pointers to constants.
    Ok(unsafe { ciphers[i]() })
}
fn aes_cbc(seal: bool, key: &[u8], iv: &[u8], data: &[u8]) -> Out {
    if iv.len() != 16 {
        return Err(OPERATION);
    }
    let c = by_size(key, [sys::EVP_aes_128_cbc, sys::EVP_aes_192_cbc, sys::EVP_aes_256_cbc])?;
    cipher(Mode { cipher: c, seal, key, iv }, &[], data, None)
}
fn aes_gcm(seal: bool, key: &[u8], iv: &[u8], data: &[u8], extra: &[u8], tag: usize) -> Out {
    if iv.is_empty() || iv.len() > i32::MAX as usize || !(4..=16).contains(&tag) {
        return Err(OPERATION);
    }
    let c = by_size(key, [sys::EVP_aes_128_gcm, sys::EVP_aes_192_gcm, sys::EVP_aes_256_gcm])?;
    cipher(Mode { cipher: c, seal, key, iv }, extra, data, Some(tag))
}
/// Only the last `bits` bits of the counter count. When they start over, the
/// rest stays, so the data has to be split there.
fn aes_ctr(key: &[u8], counter: &[u8], bits: u32, data: &[u8]) -> Out {
    let counter = u128::from_be_bytes(counter.try_into().map_err(|_| OPERATION)?);
    if !(1..=128).contains(&bits) {
        return Err(OPERATION);
    }
    let mask = u128::MAX >> (128 - bits);
    // No counter may come twice.
    if (data.len().div_ceil(16) as u128).saturating_sub(1) > mask {
        return Err(OPERATION);
    }
    let before = (mask - (counter & mask)).saturating_add(1).saturating_mul(16);
    let (first, second) = data.split_at(before.min(data.len() as u128) as usize);
    let c = by_size(key, [sys::EVP_aes_128_ctr, sys::EVP_aes_192_ctr, sys::EVP_aes_256_ctr])?;
    let run = |counter: u128, data: &[u8]| cipher(Mode { cipher: c, seal: true, key, iv: &counter.to_be_bytes() }, &[], data, None);
    let mut out = run(counter, first)?;
    if !second.is_empty() {
        out.extend(run(counter & !mask, second)?);
    }
    Ok(out)
}

/// An expanded key for single blocks of AES.
struct Aes(sys::AES_KEY);
impl Aes {
    fn new(seal: bool, key: &[u8]) -> Out<Aes> {
        // SAFETY: plain numbers, which the next call fills.
        let mut k = Aes(unsafe { std::mem::zeroed() });
        let set = if seal { sys::AES_set_encrypt_key } else { sys::AES_set_decrypt_key };
        // SAFETY: the length is that of the slice; those that AES does not have are refused.
        if unsafe { set(key.as_ptr(), key.len() as u32 * 8, &mut k.0) } != 0 {
            return Err(OPERATION);
        }
        Ok(k)
    }
    fn block(&self, seal: bool, b: u128) -> u128 {
        let (b, mut out) = (b.to_be_bytes(), [0; 16]);
        let run = if seal { sys::AES_encrypt } else { sys::AES_decrypt };
        // SAFETY: both are one block long.
        unsafe { run(b.as_ptr(), out.as_mut_ptr(), &self.0) };
        u128::from_be_bytes(out)
    }
}
fn aes_kw(seal: bool, key: &[u8], data: &[u8]) -> Out {
    if data.len() % 8 != 0 || data.len() < if seal { 16 } else { 24 } {
        return Err(OPERATION);
    }
    let (k, mut out) = (Aes::new(seal, key)?, vec![0; data.len() + 8]);
    let run = if seal { sys::AES_wrap_key } else { sys::AES_unwrap_key };
    // SAFETY: the output is at most 8 bytes longer than the data.
    let n = unsafe { run(&k.0, null(), out.as_mut_ptr(), data.as_ptr(), data.len()) };
    if n < 0 {
        return fail();
    }
    out.truncate(n as usize);
    Ok(out)
}
/// AES-OCB (RFC 7253).
fn aes_ocb(seal: bool, key: &[u8], iv: &[u8], data: &[u8], extra: &[u8], tag: usize) -> Out {
    if !(1..=15).contains(&iv.len()) || !(1..=16).contains(&tag) {
        return Err(OPERATION);
    }
    let (data, expected) = if seal { (data, &[][..]) } else { data.split_at(data.len().checked_sub(tag).ok_or(OPERATION)?) };
    let (e, d) = (Aes::new(true, key)?, Aes::new(seal, key)?);
    let double = |x: u128| x << 1 ^ (x >> 127) * 0x87;
    let star = e.block(true, 0);
    let dollar = double(star);
    let mut l = vec![double(dollar)];
    while l.len() < 64 {
        l.push(double(l[l.len() - 1]));
    }
    // Up to 16 bytes, with zeros behind.
    let block = |b: &[u8]| b.iter().enumerate().fold(0, |n, (i, &b)| n | (b as u128) << (120 - 8 * i));
    let end = |n: usize| 1u128 << (127 - 8 * n);

    let nonce = block(iv) >> (128 - 8 * iv.len()) | 1 << (8 * iv.len()) | (tag as u128 * 8 % 128) << 121;
    let bottom = (nonce & 63) as u32;
    let top = e.block(true, nonce & !63);
    let stretch = (top >> 64 ^ top >> 56) as u64 as u128;
    let mut offset = if bottom == 0 { top } else { top << bottom | stretch >> (64 - bottom) };

    let (mut sum, mut out) = (0, Vec::with_capacity(data.len() + 16));
    for (i, part) in data.chunks(16).enumerate() {
        let b = block(part);
        if part.len() == 16 {
            offset ^= l[(i + 1).trailing_zeros() as usize];
            let r = offset ^ d.block(seal, b ^ offset);
            sum ^= if seal { b } else { r };
            out.extend(r.to_be_bytes());
        } else {
            offset ^= star;
            let r = (b ^ e.block(true, offset)).to_be_bytes();
            let r = &r[..part.len()];
            out.extend_from_slice(r);
            sum ^= end(part.len()) | if seal { b } else { block(r) };
        }
    }
    let mut t = e.block(true, sum ^ offset ^ dollar);
    offset = 0;
    for (i, part) in extra.chunks(16).enumerate() {
        let mut b = block(part);
        if part.len() == 16 {
            offset ^= l[(i + 1).trailing_zeros() as usize];
        } else {
            offset ^= star;
            b |= end(part.len());
        }
        t ^= e.block(true, b ^ offset);
    }
    let t = &t.to_be_bytes()[..tag];
    if seal {
        out.extend_from_slice(t);
    } else if !equal(t, expected) {
        return Err(OPERATION);
    }
    Ok(out)
}
/// Compares in a time that tells nothing about the bytes.
fn equal(a: &[u8], b: &[u8]) -> bool {
    aws_lc_rs::constant_time::verify_slices_are_equal(a, b).is_ok()
}
fn chacha(seal: bool, key: &[u8], iv: &[u8], data: &[u8], extra: &[u8]) -> Out {
    let (mut out, mut n) = (room(data.len() + 16)?, 0);
    // SAFETY: all lengths are those of the slices, and wrong ones are refused.
    unsafe {
        let c = Aead::new(sys::EVP_AEAD_CTX_new(sys::EVP_aead_chacha20_poly1305(), key.as_ptr(), key.len(), 16))?;
        let run = if seal { sys::EVP_AEAD_CTX_seal } else { sys::EVP_AEAD_CTX_open };
        check(run(c.0, out.as_mut_ptr(), &mut n, out.len(), iv.as_ptr(), iv.len(), data.as_ptr(), data.len(), extra.as_ptr(), extra.len()))?;
    }
    out.truncate(n);
    Ok(out)
}

// ---- RSA -----------------------------------------------------------------

fn big(b: &[u8]) -> Out<Big> {
    // SAFETY: reads the slice into a new number.
    Big::new(unsafe { sys::BN_bin2bn(b.as_ptr(), b.len(), null_mut()) })
}
/// A number as bytes, without zeros in front.
///
/// # Safety
/// The pointer has to be good or null.
unsafe fn big_bytes(n: *const sys::BIGNUM) -> Vec<u8> {
    if n.is_null() {
        return Vec::new();
    }
    // SAFETY: the first function gives the length for the second.
    unsafe {
        let mut out = vec![0; sys::BN_num_bytes(n) as usize];
        sys::BN_bn2bin(n, out.as_mut_ptr());
        out
    }
}
fn rsa(private: bool, der: &[u8]) -> Out<Rsa> {
    let read = if private { sys::RSA_private_key_from_bytes } else { sys::RSA_public_key_from_bytes };
    // SAFETY: reads the slice into a new key and checks it.
    Rsa::new(unsafe { read(der.as_ptr(), der.len()) }).map_err(|_| DATA)
}
fn rsa_der(private: bool, k: &Rsa) -> Out {
    let write = if private { sys::RSA_private_key_to_bytes } else { sys::RSA_public_key_to_bytes };
    let (mut p, mut n) = (null_mut(), 0);
    // SAFETY: on success `p` points to `n` bytes that belong to us.
    unsafe {
        check(write(&mut p, &mut n, k.0))?;
        let out = std::slice::from_raw_parts(p, n).to_vec();
        sys::OPENSSL_free(p.cast());
        Ok(out)
    }
}
/// The numbers of a key: n and e, then d, p, q, dp, dq and qi.
fn rsa_parts(private: bool, der: &[u8]) -> Out<Vec<Vec<u8>>> {
    let k = rsa(private, der)?;
    // SAFETY: the numbers belong to the key, which lives until the end.
    unsafe {
        let mut l = vec![big_bytes(sys::RSA_get0_n(k.0)), big_bytes(sys::RSA_get0_e(k.0))];
        if private {
            for get in [sys::RSA_get0_d, sys::RSA_get0_p, sys::RSA_get0_q, sys::RSA_get0_dmp1, sys::RSA_get0_dmq1, sys::RSA_get0_iqmp] {
                l.push(big_bytes(get(k.0)));
            }
        }
        Ok(l)
    }
}
/// Makes a key from such numbers.
fn rsa_from(parts: &[&[u8]]) -> Out {
    let private = parts.len() == 8;
    let mut numbers = Vec::new();
    if private {
        // The version.
        numbers.push(der(2, &[&[0]]));
    }
    for p in parts {
        let p = &p[p.iter().take_while(|&&b| b == 0).count()..];
        // A number whose first bit is set would be negative.
        let zero: &[u8] = if p.first().is_none_or(|b| b & 128 != 0) { &[0] } else { &[] };
        numbers.push(der(2, &[zero, p]));
    }
    let l: Vec<&[u8]> = numbers.iter().map(|n| &n[..]).collect();
    let k = der(0x30, &l);
    rsa(private, &k)?;
    Ok(k)
}
fn rsa_generate(bits: usize, e: &[u8]) -> Out<Vec<Vec<u8>>> {
    if !(512..=16384).contains(&bits) || !bits.is_multiple_of(8) {
        return Err(OPERATION);
    }
    let e = big(e)?;
    // SAFETY: a new key, which is filled.
    unsafe {
        let k = Rsa::new(sys::RSA_new())?;
        check(sys::RSA_generate_key_ex(k.0, bits as i32, e.0, null_mut()))?;
        // Lengths that it does not like are rounded.
        if sys::BN_num_bits(sys::RSA_get0_n(k.0)) as usize != bits {
            return Err(OPERATION);
        }
        Ok(vec![rsa_der(true, &k)?, rsa_der(false, &k)?])
    }
}
fn rsa_public(der: &[u8]) -> Out {
    let parts = rsa_parts(true, der)?;
    rsa_from(&[&parts[0], &parts[1]])
}
fn nid(hash: &str) -> i32 {
    match hash {
        "SHA-1" => sys::NID_sha1,
        "SHA-256" => sys::NID_sha256,
        "SHA-384" => sys::NID_sha384,
        "SHA-512" => sys::NID_sha512,
        "SHA3-256" => sys::NID_sha3_256,
        "SHA3-384" => sys::NID_sha3_384,
        _ => sys::NID_sha3_512,
    }
}
/// With a salt for RSA-PSS, without for PKCS #1 v1.5.
fn rsa_sign(hash: &str, key: &[u8], salt: Option<i32>, data: &[u8]) -> Out {
    let (k, md, d) = (rsa(true, key)?, md(hash)?, digest(hash, data)?);
    // SAFETY: a signature is as long as the modulus.
    unsafe {
        let mut out = vec![0; sys::RSA_size(k.0) as usize];
        if let Some(salt) = salt {
            let mut n = 0;
            check(sys::RSA_sign_pss_mgf1(k.0, &mut n, out.as_mut_ptr(), out.len(), d.as_ptr(), d.len(), md, md, salt))?;
            out.truncate(n);
        } else {
            let mut n = 0;
            check(sys::RSA_sign(nid(hash), d.as_ptr(), d.len(), out.as_mut_ptr(), &mut n, k.0))?;
            out.truncate(n as usize);
        }
        Ok(out)
    }
}
fn rsa_verify(hash: &str, key: &[u8], salt: Option<i32>, sig: &[u8], data: &[u8]) -> Out<bool> {
    let (k, md, d) = (rsa(false, key)?, md(hash)?, digest(hash, data)?);
    // SAFETY: all lengths are those of the slices.
    let r = unsafe {
        match salt {
            Some(salt) => sys::RSA_verify_pss_mgf1(k.0, d.as_ptr(), d.len(), md, md, salt, sig.as_ptr(), sig.len()),
            None => sys::RSA_verify(nid(hash), d.as_ptr(), d.len(), sig.as_ptr(), sig.len(), k.0),
        }
    };
    Ok(check(r).is_ok())
}
fn rsa_oaep(seal: bool, hash: &str, key: &[u8], label: &[u8], data: &[u8]) -> Out {
    let (k, md) = (rsa(!seal, key)?, md(hash)?);
    // SAFETY: the output has room for the modulus; the label is given away as
    // memory of aws-lc, as the function wants.
    unsafe {
        let p = PKey::new(sys::EVP_PKEY_new())?;
        check(sys::EVP_PKEY_set1_RSA(p.0, k.0))?;
        let c = Context::new(sys::EVP_PKEY_CTX_new(p.0, null_mut()))?;
        check(if seal { sys::EVP_PKEY_encrypt_init(c.0) } else { sys::EVP_PKEY_decrypt_init(c.0) })?;
        check(sys::EVP_PKEY_CTX_set_rsa_padding(c.0, sys::RSA_PKCS1_OAEP_PADDING))?;
        check(sys::EVP_PKEY_CTX_set_rsa_oaep_md(c.0, md))?;
        check(sys::EVP_PKEY_CTX_set_rsa_mgf1_md(c.0, md))?;
        if !label.is_empty() {
            let copy = sys::OPENSSL_memdup(label.as_ptr().cast(), label.len());
            if copy.is_null() || check(sys::EVP_PKEY_CTX_set0_rsa_oaep_label(c.0, copy.cast(), label.len())).is_err() {
                sys::OPENSSL_free(copy);
                return Err(OPERATION);
            }
        }
        let mut n = sys::RSA_size(k.0) as usize;
        let mut out = vec![0; n];
        let run = if seal { sys::EVP_PKEY_encrypt } else { sys::EVP_PKEY_decrypt };
        check(run(c.0, out.as_mut_ptr(), &mut n, data.as_ptr(), data.len()))?;
        out.truncate(n);
        Ok(out)
    }
}

// ---- the curves of NIST --------------------------------------------------

/// A curve and the length of its coordinates and scalars.
#[derive(Clone, Copy)]
struct Curve(i32, usize);

impl Curve {
    fn find(name: &str) -> Option<Curve> {
        Some(match name {
            "P-256" => Curve(sys::NID_X9_62_prime256v1, 32),
            "P-384" => Curve(sys::NID_secp384r1, 48),
            "P-521" => Curve(sys::NID_secp521r1, 66),
            _ => return None,
        })
    }
    fn group(self) -> *const sys::EC_GROUP {
        // SAFETY: gives a constant for the curves above.
        unsafe { sys::EC_GROUP_new_by_curve_name(self.0) }
    }
    fn blank(self) -> Out<Point> {
        // SAFETY: a new point.
        Point::new(unsafe { sys::EC_POINT_new(self.group()) })
    }
    /// Reads a point, which can be compressed. It has to be on the curve.
    fn point(self, b: &[u8]) -> Out<Point> {
        let p = self.blank()?;
        let good = match b.first() {
            Some(2 | 3) => b.len() == 1 + self.1,
            Some(4) => b.len() == 1 + 2 * self.1,
            _ => false,
        };
        // SAFETY: the length is that of the slice.
        if !good || check(unsafe { sys::EC_POINT_oct2point(self.group(), p.0, b.as_ptr(), b.len(), null_mut()) }).is_err() {
            return Err(DATA);
        }
        Ok(p)
    }
    fn write(self, p: &Point) -> Out {
        let mut out = vec![0; 1 + 2 * self.1];
        let form = sys::point_conversion_form_t::POINT_CONVERSION_UNCOMPRESSED;
        // SAFETY: the length is that of the buffer.
        let n = unsafe { sys::EC_POINT_point2oct(self.group(), p.0, form, out.as_mut_ptr(), out.len(), null_mut()) };
        if n == out.len() { Ok(out) } else { fail() }
    }
    /// The scalar times a point, or times the base point.
    fn times(self, d: &[u8], q: Option<&Point>) -> Out<Point> {
        let (r, n) = (self.blank()?, big(d)?);
        // SAFETY: everything belongs to the same curve.
        check(unsafe {
            if sys::BN_is_zero(n.0) == 1 || sys::BN_cmp(n.0, sys::EC_GROUP_get0_order(self.group())) >= 0 {
                return Err(DATA);
            }
            match q {
                Some(q) => sys::EC_POINT_mul(self.group(), r.0, null(), q.0, n.0, null_mut()),
                None => sys::EC_POINT_mul(self.group(), r.0, n.0, null(), null(), null_mut()),
            }
        })?;
        Ok(r)
    }
    fn agree(self, key: &[u8], peer: &[u8]) -> Out {
        Ok(self.write(&self.times(&key[..self.1], Some(&self.point(peer)?))?)?[1..=self.1].to_vec())
    }
    fn key(self, secret: &[u8], public: &[u8]) -> Out<EcKey> {
        let p = self.point(public)?;
        // SAFETY: the key makes its own copies.
        unsafe {
            let k = EcKey::new(sys::EC_KEY_new_by_curve_name(self.0))?;
            check(sys::EC_KEY_set_public_key(k.0, p.0))?;
            if !secret.is_empty() {
                check(sys::EC_KEY_set_private_key(k.0, big(secret)?.0))?;
            }
            Ok(k)
        }
    }
    fn sign(self, hash: &str, key: &[u8], data: &[u8]) -> Out {
        let (k, d) = (self.key(&key[..self.1], &key[self.1..])?, digest(hash, data)?);
        let mut out = vec![0; 2 * self.1];
        // SAFETY: both numbers are smaller than the order, so they fit.
        unsafe {
            let s = Signature::new(sys::ECDSA_do_sign(d.as_ptr(), d.len(), k.0))?;
            check(sys::BN_bn2bin_padded(out.as_mut_ptr(), self.1, sys::ECDSA_SIG_get0_r(s.0)))?;
            check(sys::BN_bn2bin_padded(out[self.1..].as_mut_ptr(), self.1, sys::ECDSA_SIG_get0_s(s.0)))?;
        }
        Ok(out)
    }
    fn verify(self, hash: &str, key: &[u8], sig: &[u8], data: &[u8]) -> Out<bool> {
        if sig.len() != 2 * self.1 {
            return Ok(false);
        }
        let (k, d) = (self.key(&[], key)?, digest(hash, data)?);
        let (r, s) = (big(&sig[..self.1])?, big(&sig[self.1..])?);
        // SAFETY: on success the signature takes over both numbers.
        unsafe {
            let t = Signature::new(sys::ECDSA_SIG_new())?;
            check(sys::ECDSA_SIG_set0(t.0, r.0, s.0))?;
            std::mem::forget((r, s));
            Ok(check(sys::ECDSA_do_verify(d.as_ptr(), d.len(), t.0, k.0)).is_ok())
        }
    }
}

// ---- ML-KEM and ML-DSA ---------------------------------------------------

/// The number that aws-lc has for a kind of lattice key, and the length of
/// its public key.
fn lattice(name: &str) -> Option<(i32, usize)> {
    Some(match name {
        "ML-DSA-44" => (sys::NID_MLDSA44, 1312),
        "ML-DSA-65" => (sys::NID_MLDSA65, 1952),
        "ML-DSA-87" => (sys::NID_MLDSA87, 2592),
        "ML-KEM-512" => (sys::NID_MLKEM512, 800),
        "ML-KEM-768" => (sys::NID_MLKEM768, 1184),
        "ML-KEM-1024" => (sys::NID_MLKEM1024, 1568),
        _ => return None,
    })
}
/// The key that a seed or the bytes of a public key stand for.
fn lattice_key(name: &str, secret: bool, b: &[u8]) -> Out<PKey> {
    let (nid, _) = lattice(name).ok_or(OPERATION)?;
    // SAFETY: all lengths are those of the slice, and wrong ones are refused.
    unsafe {
        PKey::new(match (name.starts_with("ML-DSA"), secret) {
            (true, true) => sys::EVP_PKEY_pqdsa_new_raw_private_key(nid, b.as_ptr(), b.len()),
            (true, false) => sys::EVP_PKEY_pqdsa_new_raw_public_key(nid, b.as_ptr(), b.len()),
            (false, false) => sys::EVP_PKEY_kem_new_raw_public_key(nid, b.as_ptr(), b.len()),
            (false, true) => {
                let c = Context::new(sys::EVP_PKEY_CTX_new_id(sys::EVP_PKEY_KEM, null_mut()))?;
                check(sys::EVP_PKEY_CTX_kem_set_params(c.0, nid))?;
                check(sys::EVP_PKEY_keygen_init(c.0))?;
                let (mut k, mut n) = (null_mut(), b.len());
                check(sys::EVP_PKEY_keygen_deterministic(c.0, &mut k, b.as_ptr(), &mut n))?;
                k
            }
        })
    }
}
fn lattice_public(name: &str, seed: &[u8]) -> Out {
    let k = lattice_key(name, true, seed)?;
    let mut n = lattice(name).ok_or(OPERATION)?.1;
    let mut out = vec![0; n];
    // SAFETY: the length is that of the buffer.
    check(unsafe { sys::EVP_PKEY_get_raw_public_key(k.0, out.as_mut_ptr(), &mut n) })?;
    Ok(out)
}
/// The expanded private key.
fn lattice_long(name: &str, seed: &[u8]) -> Out {
    let (k, mut n) = (lattice_key(name, true, seed)?, 0);
    // SAFETY: the first call gives the length for the second.
    unsafe {
        check(sys::EVP_PKEY_get_raw_private_key(k.0, null_mut(), &mut n))?;
        let mut out = vec![0; n];
        check(sys::EVP_PKEY_get_raw_private_key(k.0, out.as_mut_ptr(), &mut n))?;
        Ok(out)
    }
}
/// Gives the ciphertext and the shared secret.
fn lattice_seal(name: &str, public: &[u8]) -> Out<(Vec<u8>, Vec<u8>)> {
    let k = lattice_key(name, false, public)?;
    // SAFETY: the first call gives the lengths for the second.
    unsafe {
        let c = Context::new(sys::EVP_PKEY_CTX_new(k.0, null_mut()))?;
        let (mut n, mut m) = (0, 0);
        check(sys::EVP_PKEY_encapsulate(c.0, null_mut(), &mut n, null_mut(), &mut m))?;
        let (mut text, mut shared) = (vec![0; n], vec![0; m]);
        check(sys::EVP_PKEY_encapsulate(c.0, text.as_mut_ptr(), &mut n, shared.as_mut_ptr(), &mut m))?;
        Ok((text, shared))
    }
}
fn lattice_open(name: &str, seed: &[u8], text: &[u8]) -> Out {
    let k = lattice_key(name, true, seed)?;
    let (mut n, mut out) = (32, vec![0; 32]);
    // SAFETY: shared secrets are 32 bytes long; a wrong length of the text is refused.
    unsafe {
        let c = Context::new(sys::EVP_PKEY_CTX_new(k.0, null_mut()))?;
        check(sys::EVP_PKEY_decapsulate(c.0, out.as_mut_ptr(), &mut n, text.as_ptr(), text.len()))?;
    }
    Ok(out)
}
fn dsa_sign(name: &str, seed: &[u8], context: &[u8], data: &[u8]) -> Out {
    let k = lattice_key(name, true, seed)?;
    // SAFETY: the first call gives the length for the second.
    unsafe {
        let (c, mut p, mut n) = (Digest::new(sys::EVP_MD_CTX_new())?, null_mut(), 0);
        check(sys::EVP_DigestSignInit(c.0, &mut p, null(), null_mut(), k.0))?;
        if !context.is_empty() {
            check(sys::EVP_PKEY_CTX_set1_signature_context_string(p, context.as_ptr(), context.len()))?;
        }
        check(sys::EVP_DigestSign(c.0, null_mut(), &mut n, data.as_ptr(), data.len()))?;
        let mut out = vec![0; n];
        check(sys::EVP_DigestSign(c.0, out.as_mut_ptr(), &mut n, data.as_ptr(), data.len()))?;
        out.truncate(n);
        Ok(out)
    }
}
fn dsa_verify(name: &str, public: &[u8], context: &[u8], sig: &[u8], data: &[u8]) -> Out<bool> {
    let k = lattice_key(name, false, public)?;
    // SAFETY: all lengths are those of the slices.
    unsafe {
        let (c, mut p) = (Digest::new(sys::EVP_MD_CTX_new())?, null_mut());
        check(sys::EVP_DigestVerifyInit(c.0, &mut p, null(), null_mut(), k.0))?;
        if !context.is_empty() {
            check(sys::EVP_PKEY_CTX_set1_signature_context_string(p, context.as_ptr(), context.len()))?;
        }
        Ok(check(sys::EVP_DigestVerify(c.0, sig.as_ptr(), sig.len(), data.as_ptr(), data.len())).is_ok())
    }
}

/// A key that joins ML-KEM with a curve (draft-irtf-cfrg-concrete-hybrid-kems).
struct Hybrid {
    lattice: &'static str,
    curve: &'static str,
    label: &'static [u8],
    /// How many bytes a scalar takes, and how many are made to find one.
    scalar: (usize, usize),
    /// The lengths of the ciphertext and the public key of ML-KEM.
    sizes: (usize, usize),
}
impl Hybrid {
    fn find(name: &str) -> Option<Hybrid> {
        Some(match name {
            "MLKEM768-P256" => Hybrid { lattice: "ML-KEM-768", curve: "P-256", label: b"MLKEM768-P256", scalar: (32, 128), sizes: (1088, 1184) },
            "MLKEM768-X25519" => Hybrid { lattice: "ML-KEM-768", curve: "X25519", label: b"\\.//^\\", scalar: (32, 32), sizes: (1088, 1184) },
            "MLKEM1024-P384" => Hybrid { lattice: "ML-KEM-1024", curve: "P-384", label: b"MLKEM1024-P384", scalar: (48, 48), sizes: (1568, 1568) },
            _ => return None,
        })
    }
    /// The seed for ML-KEM and the private key for the curve.
    fn expand(&self, seed: &[u8]) -> Out<(Vec<u8>, Vec<u8>)> {
        let mut all = hash::shake(256, &[seed], 64 + self.scalar.1);
        let rest = all.split_off(64);
        // The first number that is a scalar.
        let key = rest.chunks(self.scalar.0).find_map(|s| private(self.curve, s).ok()).ok_or(OPERATION)?;
        Ok((all, key))
    }
    fn combine(&self, one: &[u8], two: &[u8], text: &[u8], public: &[u8]) -> Vec<u8> {
        hash::sha3(32, &[one, two, text, public, self.label].concat())
    }
}

// ---- keys by name --------------------------------------------------------

/// The length of a private key. All but RSA's have one.
fn secret_size(name: &str) -> usize {
    match name {
        "P-384" => 48,
        "P-521" => 66,
        "Ed448" => 57,
        "X448" => 56,
        _ if name.starts_with("ML-KEM") => 64,
        _ => 32,
    }
}
/// The whole key for a secret.
fn private(name: &str, secret: &[u8]) -> Out {
    if secret.len() != secret_size(name) {
        return Err(DATA);
    }
    let public = if let Some(c) = Curve::find(name) {
        c.write(&c.times(secret, None)?)?
    } else if lattice(name).is_some() {
        lattice_public(name, secret)?
    } else if let Some(h) = Hybrid::find(name) {
        let (seed, key) = h.expand(secret)?;
        [&lattice_public(h.lattice, &seed)?, &key[h.scalar.0..]].concat()
    } else {
        let (mut out, mut both) = (vec![0; 32], [0; 64]);
        match name {
            // SAFETY: these take and give 32 bytes, and the second writes 64 more.
            "X25519" => unsafe { sys::X25519_public_from_private(out.as_mut_ptr(), secret.as_ptr()) },
            "Ed25519" => unsafe { sys::ED25519_keypair_from_seed(out.as_mut_ptr(), both.as_mut_ptr(), secret.as_ptr()) },
            "X448" => out = curve448::x448_public(secret).to_vec(),
            "Ed448" => out = curve448::ed448_public(secret).to_vec(),
            _ => return Err(OPERATION),
        }
        out
    };
    Ok([secret, &public].concat())
}
/// Checks a public key and gives it in the form that is kept.
fn public(name: &str, b: &[u8]) -> Out {
    if let Some(c) = Curve::find(name) {
        return c.write(&c.point(b)?);
    }
    if let Some(h) = Hybrid::find(name) {
        let (one, two) = b.split_at_checked(h.sizes.1).ok_or(DATA)?;
        // Compressed points are not allowed here.
        return if public(h.lattice, one)?.len() + public(h.curve, two)?.len() == b.len() { Ok(b.to_vec()) } else { Err(DATA) };
    }
    if b.len() != lattice(name).map_or(secret_size(name), |l| l.1) {
        return Err(DATA);
    }
    if lattice(name).is_some() {
        lattice_key(name, false, b).map_err(|_| DATA)?;
    }
    // Each three bytes of an ML-KEM key hold two numbers modulo 3329.
    let numbers = if name.starts_with("ML-KEM") { &b[..b.len() - 32] } else { &[] };
    if numbers.chunks_exact(3).any(|c| (c[0] as u32 | (c[1] as u32 & 15) << 8) >= 3329 || (c[1] as u32 >> 4 | (c[2] as u32) << 4) >= 3329) {
        return Err(DATA);
    }
    Ok(b.to_vec())
}
fn generate(name: &str) -> Out {
    for _ in 0..100 {
        let mut secret = random(secret_size(name))?;
        if name == "P-521" {
            secret[0] &= 1;
        }
        // Scalars of curves can turn out too large.
        match private(name, &secret) {
            Err(DATA) => {}
            r => return r,
        }
    }
    Err(OPERATION)
}
/// The secret that a private and a public key share.
fn agree(name: &str, key: &[u8], peer: &[u8]) -> Out {
    if let Some(c) = Curve::find(name) {
        return c.agree(key, peer);
    }
    let mut out = vec![0; 32];
    if name == "X448" {
        out = curve448::x448(key, peer).to_vec();
    } else {
        // SAFETY: all are 32 bytes long. It fails if the result is zero.
        check(unsafe { sys::X25519(out.as_mut_ptr(), key.as_ptr(), peer.as_ptr()) })?;
    }
    // The peer picked a point of a small order.
    if out.iter().fold(0, |n, b| n | b) == 0 { Err(OPERATION) } else { Ok(out) }
}
/// Whether an encoded point of Ed25519 has a small order.
fn is_small(point: &[u8]) -> bool {
    // One y of the points of order 8. The other is p = 2^255 - 19 minus this.
    const EIGHTH: [u8; 32] = [
        0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98, 0xf0, 0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38,
        0x02, 0x88, 0x6d, 0x53, 0xfc, 0x05,
    ];
    let y: [u8; 32] = std::array::from_fn(|i| if i == 31 { point[i] & 127 } else { point[i] });
    let middle = |v: u8| y[1..31].iter().all(|&b| b == v);
    let mut borrow = 0;
    let other: [u8; 32] = std::array::from_fn(|i| {
        let d = [0xff, 0xed, 0x7f][(i == 0) as usize + 2 * (i == 31) as usize] - EIGHTH[i] as i32 - borrow;
        borrow = (d < 0) as i32;
        d as u8
    });
    // The rest have 0, 1 or p - 1, and numbers from p on mean the same as less p.
    middle(0) && y[31] == 0 && y[0] <= 1 || middle(255) && y[31] == 127 && (0xec..=0xee).contains(&y[0]) || y == EIGHTH || y == other
}
fn sign(name: &str, hash: &str, key: &[u8], context: &[u8], data: &[u8]) -> Out {
    if let Some(c) = Curve::find(name) {
        return c.sign(hash, key, data);
    }
    let (secret, public) = key.split_at(secret_size(name));
    match name {
        "Ed25519" => {
            let mut out = vec![0; 64];
            // SAFETY: a signature has 64 bytes, and so does the key: the seed and the public key.
            check(unsafe { sys::ED25519_sign(out.as_mut_ptr(), data.as_ptr(), data.len(), key.as_ptr()) })?;
            Ok(out)
        }
        "Ed448" => Ok(curve448::ed448_sign(secret, public, context, data)),
        _ => dsa_sign(name, secret, context, data),
    }
}
fn verify(name: &str, hash: &str, key: &[u8], context: &[u8], sig: &[u8], data: &[u8]) -> Out<bool> {
    if let Some(c) = Curve::find(name) {
        return c.verify(hash, key, sig, data);
    }
    match name {
        "Ed25519" => {
            if sig.len() != 64 || is_small(key) || is_small(sig) {
                return Ok(false);
            }
            // SAFETY: the lengths of the signature and the key are right.
            Ok(check(unsafe { sys::ED25519_verify(data.as_ptr(), data.len(), sig.as_ptr(), key.as_ptr()) }).is_ok())
        }
        "Ed448" => Ok(curve448::ed448_verify(key, context, sig, data)),
        _ => dsa_verify(name, key, context, sig, data),
    }
}
/// Gives the shared secret and the ciphertext.
fn encapsulate(name: &str, key: &[u8]) -> Out<Vec<Vec<u8>>> {
    let Some(h) = Hybrid::find(name) else { return lattice_seal(name, key).map(|(text, shared)| vec![shared, text]) };
    let (one, two) = key.split_at(h.sizes.1);
    let (mut text, shared) = lattice_seal(h.lattice, one)?;
    let own = generate(h.curve)?;
    let sent = &own[h.scalar.0..];
    let out = h.combine(&shared, &agree(h.curve, &own, two)?, sent, two);
    text.extend_from_slice(sent);
    Ok(vec![out, text])
}
fn decapsulate(name: &str, key: &[u8], text: &[u8]) -> Out {
    let (secret, public) = key.split_at(secret_size(name));
    let Some(h) = Hybrid::find(name) else { return lattice_open(name, secret, text) };
    let (one, two) = text.split_at_checked(h.sizes.0).ok_or(OPERATION)?;
    let public = &public[h.sizes.1..];
    if two.len() != public.len() {
        return Err(OPERATION);
    }
    let (seed, own) = h.expand(secret)?;
    let shared = agree(h.curve, &own, two).map_err(|_| OPERATION)?;
    Ok(h.combine(&lattice_open(h.lattice, &seed, one)?, &shared, two, public))
}

// ---- DER -----------------------------------------------------------------

fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let n: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = vec![tag];
    if n < 128 {
        out.push(n as u8);
    } else {
        let b = n.to_be_bytes();
        let b = &b[n.leading_zeros() as usize / 8..];
        out.push(128 | b.len() as u8);
        out.extend_from_slice(b);
    }
    parts.iter().for_each(|p| out.extend_from_slice(p));
    out
}
/// Takes the next value, which has to have this tag.
fn next<'a>(b: &mut &'a [u8], tag: u8) -> Out<&'a [u8]> {
    let [t, n, rest @ ..] = *b else { return Err(DATA) };
    let (mut n, mut rest) = (*n as usize, rest);
    if *t != tag {
        return Err(DATA);
    }
    if n >= 128 {
        let (size, after) = rest.split_at_checked(n - 128).ok_or(DATA)?;
        // Only the shortest form is DER.
        if size.is_empty() || size.len() > 4 || size[0] == 0 {
            return Err(DATA);
        }
        n = size.iter().fold(0, |n, &b| n << 8 | b as usize);
        if n < 128 {
            return Err(DATA);
        }
        rest = after;
    }
    let (value, after) = rest.split_at_checked(n).ok_or(DATA)?;
    *b = after;
    Ok(value)
}
/// Reads a value that has to be there alone.
fn only(mut b: &[u8], tag: u8) -> Out<&[u8]> {
    let v = next(&mut b, tag)?;
    if b.is_empty() { Ok(v) } else { Err(DATA) }
}
/// The bytes of a bit string.
fn bits(b: &[u8]) -> Out<&[u8]> {
    b.strip_prefix(&[0]).ok_or(DATA)
}
/// The AlgorithmIdentifier for a name.
fn identifier(name: &str) -> Out {
    const EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1];
    let nist = |kind, n| der(0x30, &[&der(6, &[&[0x60, 0x86, 0x48, 1, 0x65, 3, 4, kind, n]])]);
    let curve = |b: &[u8]| der(0x30, &[&der(6, &[EC]), &der(6, &[b])]);
    let short = |n| der(0x30, &[&der(6, &[&[0x2b, 0x65, n]])]);
    Ok(match name {
        "RSA" => der(0x30, &[&der(6, &[&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1]]), &[5, 0]]),
        "P-256" => curve(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7]),
        "P-384" => curve(&[0x2b, 0x81, 4, 0, 0x22]),
        "P-521" => curve(&[0x2b, 0x81, 4, 0, 0x23]),
        "X25519" => short(0x6e),
        "X448" => short(0x6f),
        "Ed25519" => short(0x70),
        "Ed448" => short(0x71),
        "ML-KEM-512" => nist(4, 1),
        "ML-KEM-768" => nist(4, 2),
        "ML-KEM-1024" => nist(4, 3),
        "ML-DSA-44" => nist(3, 17),
        "ML-DSA-65" => nist(3, 18),
        "ML-DSA-87" => nist(3, 19),
        _ => return Err("NotSupportedError"),
    })
}
fn to_spki(name: &str, key: &[u8]) -> Out {
    Ok(der(0x30, &[&identifier(name)?, &der(3, &[&[0], key])]))
}
fn from_spki(name: &str, b: &[u8]) -> Out {
    let id = identifier(name)?;
    let b = only(b, 0x30)?.strip_prefix(&id[..]).ok_or(DATA)?;
    let key = bits(only(b, 3)?)?;
    if name == "RSA" { rsa(false, key).map(|_| key.to_vec()) } else { public(name, key) }
}
fn to_pkcs8(name: &str, key: &[u8]) -> Out {
    let id = identifier(name)?;
    let (secret, public) = key.split_at(secret_size(name));
    let inner = if name == "RSA" {
        key.to_vec()
    } else if Curve::find(name).is_some() {
        der(0x30, &[&[2, 1, 1], &der(4, &[secret]), &der(0xa1, &[&der(3, &[&[0], public])])])
    } else {
        der(if name.starts_with("ML-") { 0x80 } else { 4 }, &[secret])
    };
    Ok(der(0x30, &[&[2, 1, 0], &id, &der(4, &[&inner])]))
}
fn from_pkcs8(name: &str, b: &[u8]) -> Out {
    let id = identifier(name)?;
    let mut b = only(b, 0x30)?;
    let version = next(&mut b, 2)?;
    b = b.strip_prefix(&id[..]).ok_or(DATA)?;
    let inner = next(&mut b, 4)?;
    // Attributes, and since version 1 the public key.
    if b.first() == Some(&0xa0) {
        next(&mut b, 0xa0)?;
    }
    let mut given = None;
    if version == [1] && b.first() == Some(&0x81) {
        given = Some(bits(next(&mut b, 0x81)?)?);
    }
    if !b.is_empty() || !matches!(version, [0 | 1]) {
        return Err(DATA);
    }
    if name == "RSA" {
        return rsa(true, inner).map(|_| inner.to_vec());
    }
    let key = if Curve::find(name).is_some() {
        let mut b = only(inner, 0x30)?;
        if next(&mut b, 2)? != [1] {
            return Err(DATA);
        }
        let secret = next(&mut b, 4)?;
        // The curve once more.
        if b.first() == Some(&0xa0) && !id.ends_with(next(&mut b, 0xa0)?) {
            return Err(DATA);
        }
        if !b.is_empty() {
            given = Some(bits(only(only(b, 0xa1)?, 3)?)?);
        }
        private(name, secret)?
    } else if !name.starts_with("ML-") {
        private(name, only(inner, 4)?)?
    } else {
        match inner.first() {
            Some(0x80) => private(name, only(inner, 0x80)?)?,
            // The seed and the long form, which has to fit.
            Some(0x30) => {
                let mut b = only(inner, 0x30)?;
                let seed = next(&mut b, 4)?;
                let key = private(name, seed)?;
                if lattice_long(name, seed)? != only(b, 4)? {
                    return Err(DATA);
                }
                key
            }
            // The long form alone cannot give back the seed.
            Some(4) => return Err("NotSupportedError"),
            _ => return Err(DATA),
        }
    };
    if let Some(p) = given {
        if public(name, p)? != key[secret_size(name)..] {
            return Err(DATA);
        }
    }
    Ok(key)
}

// ---- for the script ------------------------------------------------------

struct Args(Vec<Item>);
impl Args {
    fn bytes(&self, i: usize) -> &[u8] {
        if let Some(Item::Bytes(b)) = self.0.get(i) { b } else { &[] }
    }
    fn number(&self, i: usize) -> usize {
        if let Some(Item::Num(n)) = self.0.get(i) { *n as usize } else { 0 }
    }
    fn flag(&self, i: usize) -> bool {
        matches!(self.0.get(i), Some(Item::Bool(true)))
    }
    /// All names are ASCII.
    fn text(&self, i: usize) -> &str {
        if let Some(Item::Latin(b)) = self.0.get(i) { std::str::from_utf8(b).unwrap_or("") } else { "" }
    }
    /// The length of a salt, if there is one.
    fn salt(&self, i: usize) -> Option<i32> {
        if let Some(Item::Num(n)) = self.0.get(i) { Some(n.min(i32::MAX as f64) as i32) } else { None }
    }
}

fn run(name: &str, a: &Args) -> Out<Vec<Item>> {
    let flag = |b: Out<bool>| b.map(|b| vec![Item::Bool(b)]);
    let all = |l: Vec<Vec<u8>>| l.into_iter().map(Item::Bytes).collect();
    let bytes = match name {
        "digest" => digest(a.text(0), a.bytes(1)),
        "freeDigest" => free_digest(a.text(0), a.bytes(1), a.number(2), a.bytes(3), a.bytes(4), a.number(5) as u8),
        "hmac" => hmac(a.text(0), a.bytes(1), a.bytes(2)),
        "kmac" => room(a.number(4)).map(|_| hash::kmac(a.number(0), a.bytes(1), a.bytes(2), a.bytes(3), a.number(4))),
        "hkdf" => hkdf(a.text(0), a.bytes(1), a.bytes(2), a.bytes(3), a.number(4)),
        "pbkdf2" => pbkdf2(a.text(0), a.bytes(1), a.bytes(2), a.number(3) as u32, a.number(4)),
        "argon2" => {
            let [kind, lanes, memory, passes] = [0, 5, 6, 7].map(|i| a.number(i) as u32);
            let k = hash::Argon2 { kind, password: a.bytes(1), salt: a.bytes(2), secret: a.bytes(3), data: a.bytes(4), lanes, memory, passes };
            room(a.number(8)).and_then(|_| k.derive(a.number(8)).ok_or(OPERATION))
        }
        "aesCbc" => aes_cbc(a.flag(0), a.bytes(1), a.bytes(2), a.bytes(3)),
        "aesCtr" => aes_ctr(a.bytes(0), a.bytes(1), a.number(2) as u32, a.bytes(3)),
        "aesGcm" => aes_gcm(a.flag(0), a.bytes(1), a.bytes(2), a.bytes(3), a.bytes(4), a.number(5)),
        "aesOcb" => aes_ocb(a.flag(0), a.bytes(1), a.bytes(2), a.bytes(3), a.bytes(4), a.number(5)),
        "aesKw" => aes_kw(a.flag(0), a.bytes(1), a.bytes(2)),
        "chacha" => chacha(a.flag(0), a.bytes(1), a.bytes(2), a.bytes(3), a.bytes(4)),
        "rsaGenerate" => return rsa_generate(a.number(0), a.bytes(1)).map(all),
        "rsaParts" => return rsa_parts(a.flag(0), a.bytes(1)).map(all),
        "rsaFrom" => rsa_from(&(0..a.0.len()).map(|i| a.bytes(i)).collect::<Vec<_>>()),
        "rsaPublic" => rsa_public(a.bytes(0)),
        "rsaSign" => rsa_sign(a.text(0), a.bytes(1), a.salt(2), a.bytes(3)),
        "rsaVerify" => return flag(rsa_verify(a.text(0), a.bytes(1), a.salt(2), a.bytes(3), a.bytes(4))),
        "rsaOaep" => rsa_oaep(a.flag(0), a.text(1), a.bytes(2), a.bytes(3), a.bytes(4)),
        "generate" => generate(a.text(0)),
        "private" => private(a.text(0), a.bytes(1)),
        "public" => public(a.text(0), a.bytes(1)),
        "toSpki" => to_spki(a.text(0), a.bytes(1)),
        "fromSpki" => from_spki(a.text(0), a.bytes(1)),
        "toPkcs8" => to_pkcs8(a.text(0), a.bytes(1)),
        "fromPkcs8" => from_pkcs8(a.text(0), a.bytes(1)),
        "agree" => agree(a.text(0), a.bytes(1), a.bytes(2)),
        "sign" => sign(a.text(0), a.text(1), a.bytes(2), a.bytes(3), a.bytes(4)),
        "verify" => return flag(verify(a.text(0), a.text(1), a.bytes(2), a.bytes(3), a.bytes(4), a.bytes(5))),
        "encapsulate" => return encapsulate(a.text(0), a.bytes(1)).map(all),
        "decapsulate" => decapsulate(a.text(0), a.bytes(1), a.bytes(2)),
        "equal" => return flag(Ok(equal(a.bytes(0), a.bytes(1)))),
        _ => Err(OPERATION),
    };
    bytes.map(|b| vec![Item::Bytes(b)])
}

type Job = Box<dyn FnOnce() + Send>;
/// Gives slow work to one of a few threads.
fn later(job: Job) {
    static QUEUE: LazyLock<Sender<Job>> = LazyLock::new(|| {
        let (tx, rx) = channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        for _ in 0..4 {
            let rx = rx.clone();
            std::thread::spawn(move || loop {
                let job = rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
                match job {
                    Ok(job) => job(),
                    Err(_) => return,
                }
            });
        }
        tx
    });
    let _ = QUEUE.send(job);
}

/// A result as a list: null and the values, or the name of an exception.
fn reply(r: Out<Vec<Item>>) -> Vec<Item> {
    match r {
        Ok(l) => std::iter::once(Item::Null).chain(l).collect(),
        Err(name) => vec![Item::Latin(name.as_bytes().into())],
    }
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        // `crypto(port, id, name, args)` gives the reply. With a port the work
        // happens in the background, and the reply comes as a message
        // that starts with the id.
        M::Fn("crypto", 4, |vm, _, args| {
            let port = vm.to_number(arg(args, 0))? as u64;
            let id = vm.to_number(arg(args, 1))?;
            let name = text(vm, args, 2)?;
            let a = Args(to_items(vm, arg(args, 3))?);
            if port == 0 {
                return Ok(from_items(vm, reply(run(&name, &a))));
            }
            later(Box::new(move || {
                let mut l = vec![Item::Num(id)];
                l.extend(reply(run(&name, &a)));
                post::send(port, l);
            }));
            Ok(Value::Undefined)
        }),
        // A copy of the bytes of a buffer or view; nothing if they are gone.
        M::Fn("copyBytes", 1, |vm, _, args| {
            let bytes = vm.view_bytes(arg(args, 0)).unwrap_or_default();
            Ok(Value::Obj(vm.new_buffer(bytes)))
        }),
    ];
    define(vm, o, "", NATIVES, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_starts_over() {
        let (key, mut counter) = ([1; 16], [7; 16]);
        counter[15] = 0xff;
        let whole = aes_ctr(&key, &counter, 8, &[0; 32]).unwrap();
        counter[15] = 0;
        assert_eq!(whole[16..], aes_ctr(&key, &counter, 8, &[0; 16]).unwrap()[..]);
        assert!(aes_ctr(&key, &counter, 1, &[0; 48]).is_err());
    }
    #[test]
    fn keys_survive_their_formats() {
        for name in ["P-256", "P-384", "P-521", "Ed25519", "X25519", "Ed448", "X448", "ML-KEM-512", "ML-DSA-44"] {
            let key = generate(name).unwrap();
            assert_eq!(from_pkcs8(name, &to_pkcs8(name, &key).unwrap()).unwrap(), key, "{name}");
            let p = &key[secret_size(name)..];
            let spki = to_spki(name, p).unwrap();
            assert_eq!(from_spki(name, &spki).unwrap(), p, "{name}");
            assert!(from_spki(name, &spki[..spki.len() - 1]).is_err());
        }
        let l = rsa_generate(2048, &[1, 0, 1]).unwrap();
        assert_eq!(rsa_public(&l[0]).unwrap(), l[1]);
        assert_eq!(from_pkcs8("RSA", &to_pkcs8("RSA", &l[0]).unwrap()).unwrap(), l[0]);
    }
    #[test]
    fn hybrids_agree() {
        for name in ["ML-KEM-768", "MLKEM768-P256", "MLKEM768-X25519", "MLKEM1024-P384"] {
            let key = generate(name).unwrap();
            let l = encapsulate(name, &key[secret_size(name)..]).unwrap();
            assert_eq!(decapsulate(name, &key, &l[1]).unwrap(), l[0], "{name}");
        }
    }
    #[test]
    fn small_orders_are_refused() {
        let one: [u8; 32] = std::array::from_fn(|i| (i == 0) as u8);
        assert!(is_small(&one) && is_small(&[0; 32]));
        assert!(!is_small(&generate("Ed25519").unwrap()[32..]));
    }
}
