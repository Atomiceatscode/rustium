//! Keeping media packets secret: SRTP and SRTCP (RFC 3711, and RFC 7714 for
//! AES-GCM), with the keys that DTLS has agreed on (RFC 5764).

use aws_lc_rs::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::cipher::{DecryptingKey, DecryptionContext, UnboundCipherKey, AES_128, AES_256};
use aws_lc_rs::hmac;
use aws_lc_rs::iv::FixedLength;
use dimpl::SrtpProfile;
use std::collections::HashMap;

/// XORs data with the AES counter stream that begins at a block.
fn counter(key: &[u8], iv: [u8; 16], data: &mut [u8]) {
    if data.is_empty() {
        return;
    }
    let Ok(k) = UnboundCipherKey::new(if key.len() == 32 { &AES_256 } else { &AES_128 }, key) else { return };
    if let Ok(k) = DecryptingKey::ctr(k) {
        let _ = k.decrypt(data, DecryptionContext::Iv128(FixedLength::from(iv)));
    }
}
/// Makes a key for one purpose out of the main one (RFC 3711 §4.3).
fn derive(key: &[u8], salt: &[u8], label: u8, len: usize) -> Vec<u8> {
    let mut iv = [0; 16];
    iv[..salt.len()].copy_from_slice(salt);
    // Salts of 12 bytes are taken as if there were two more zeros.
    iv[7] ^= label;
    let mut out = vec![0; len];
    counter(key, iv, &mut out);
    out
}

enum Cipher {
    /// AES-CM with HMAC-SHA1: the key, the salt and that of the check value.
    Counter { key: Vec<u8>, salt: [u8; 14], sign: hmac::Key },
    Gcm { key: LessSafeKey, salt: [u8; 12] },
}
impl Cipher {
    fn new(profile: SrtpProfile, key: &[u8], salt: &[u8], labels: u8) -> Option<Cipher> {
        let secret = derive(key, salt, labels, key.len());
        let salted = derive(key, salt, labels + 2, salt.len());
        Some(match profile {
            SrtpProfile::AES128_CM_SHA1_80 => {
                let sign = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &derive(key, salt, labels + 1, 20));
                Cipher::Counter { key: secret, salt: salted.try_into().ok()?, sign }
            }
            _ => {
                let kind = if key.len() == 32 { &aead::AES_256_GCM } else { &aead::AES_128_GCM };
                Cipher::Gcm { key: LessSafeKey::new(UnboundKey::new(kind, &secret).ok()?), salt: salted.try_into().ok()? }
            }
        })
    }
}
fn block(salt: &[u8; 14], ssrc: u32, index: u64) -> [u8; 16] {
    let mut iv = [0; 16];
    iv[..14].copy_from_slice(salt);
    for (i, b) in ssrc.to_be_bytes().iter().enumerate() {
        iv[4 + i] ^= b;
    }
    for (i, b) in index.to_be_bytes()[2..].iter().enumerate() {
        iv[8 + i] ^= b;
    }
    iv
}
fn nonce(salt: &[u8; 12], ssrc: u32, high: u32, low: u16) -> Nonce {
    let mut n = *salt;
    let all = [&ssrc.to_be_bytes()[..], &high.to_be_bytes(), &low.to_be_bytes()].concat();
    for (n, b) in n[2..].iter_mut().zip(all) {
        *n ^= b;
    }
    Nonce::assume_unique_for_key(n)
}

/// Where a stream is, and which packets have come lately.
#[derive(Default)]
struct Place {
    started: bool,
    turns: u32,
    last: u16,
    seen: u128,
}
impl Place {
    /// Which turn of the counter a number belongs to.
    fn turn(&self, seq: u16) -> u32 {
        match (self.last, seq) {
            _ if !self.started => 0,
            (l, s) if l < 0x8000 && s as i32 - l as i32 > 0x8000 => self.turns.wrapping_sub(1),
            (l, s) if l >= 0x8000 && (l as i32 - 0x8000) > s as i32 => self.turns.wrapping_add(1),
            _ => self.turns,
        }
    }
    fn is_old(&self, turn: u32, seq: u16) -> bool {
        let back = self.index() - (((turn as i64) << 16) + seq as i64);
        self.started && back >= 0 && (back >= 128 || self.seen >> back & 1 == 1)
    }
    fn index(&self) -> i64 {
        ((self.turns as i64) << 16) + self.last as i64
    }
    fn note(&mut self, turn: u32, seq: u16) {
        let new = ((turn as i64) << 16) + seq as i64;
        let ahead = new - self.index();
        if !self.started || ahead > 0 {
            self.seen = if !self.started || ahead >= 128 { 1 } else { self.seen << ahead | 1 };
            (self.started, self.turns, self.last) = (true, turn, seq);
        } else if ahead > -128 {
            self.seen |= 1 << -ahead;
        }
    }
}

/// One direction.
pub struct Srtp {
    media: Cipher,
    control: Cipher,
    places: HashMap<u32, Place>,
    index: u32,
}

/// How long the header of an RTP packet is, with its extensions.
pub fn header(p: &[u8]) -> Option<usize> {
    let mut n = 12 + (*p.first()? & 0xf) as usize * 4;
    if p[0] & 0x10 != 0 {
        n += 4 + u16::from_be_bytes([*p.get(n + 2)?, *p.get(n + 3)?]) as usize * 4;
    }
    (n <= p.len()).then_some(n)
}

/// Both directions, from what DTLS exports. The client's keys come first.
pub fn pair(profile: SrtpProfile, material: &[u8], client: bool) -> Option<(Srtp, Srtp)> {
    let (k, s) = match profile {
        SrtpProfile::AES128_CM_SHA1_80 => (16, 14),
        SrtpProfile::AEAD_AES_128_GCM => (16, 12),
        SrtpProfile::AEAD_AES_256_GCM => (32, 12),
        _ => return None,
    };
    let part = |from: usize, n: usize| material.get(from..from + n);
    let a = Srtp::new(profile, part(0, k)?, part(2 * k, s)?)?;
    let b = Srtp::new(profile, part(k, k)?, part(2 * k + s, s)?)?;
    Some(if client { (a, b) } else { (b, a) })
}

impl Srtp {
    fn new(profile: SrtpProfile, key: &[u8], salt: &[u8]) -> Option<Srtp> {
        Some(Srtp { media: Cipher::new(profile, key, salt, 0)?, control: Cipher::new(profile, key, salt, 3)?, places: HashMap::new(), index: 0 })
    }

    pub fn protect(&mut self, mut p: Vec<u8>) -> Option<Vec<u8>> {
        let h = header(&p)?;
        let (seq, ssrc) = (u16::from_be_bytes([p[2], p[3]]), u32::from_be_bytes(p[8..12].try_into().ok()?));
        let place = self.places.entry(ssrc).or_default();
        let turn = place.turn(seq);
        place.note(turn, seq);
        match &self.media {
            Cipher::Counter { key, salt, sign } => {
                counter(key, block(salt, ssrc, (turn as u64) << 16 | seq as u64), &mut p[h..]);
                let mut c = hmac::Context::with_key(sign);
                c.update(&p);
                c.update(&turn.to_be_bytes());
                p.extend(&c.sign().as_ref()[..10]);
            }
            Cipher::Gcm { key, salt } => {
                let (head, body) = p.split_at_mut(h);
                let tag = key.seal_in_place_separate_tag(nonce(salt, ssrc, turn, seq), Aad::from(&*head), body).ok()?;
                p.extend(tag.as_ref());
            }
        }
        Some(p)
    }
    pub fn unprotect(&mut self, p: &[u8]) -> Option<Vec<u8>> {
        let h = header(p)?;
        let (seq, ssrc) = (u16::from_be_bytes([p[2], p[3]]), u32::from_be_bytes(p[8..12].try_into().ok()?));
        let known = self.places.contains_key(&ssrc);
        let place = self.places.entry(ssrc).or_default();
        let turn = place.turn(seq);
        let old = place.is_old(turn, seq);
        let open = |media: &Cipher| match media {
            Cipher::Counter { key, salt, sign } => {
                let end = p.len().checked_sub(10).filter(|&e| e >= h)?;
                let mut c = hmac::Context::with_key(sign);
                c.update(&p[..end]);
                c.update(&turn.to_be_bytes());
                if c.sign().as_ref()[..10] != p[end..] {
                    return None;
                }
                let mut out = p[..end].to_vec();
                counter(key, block(salt, ssrc, (turn as u64) << 16 | seq as u64), &mut out[h..]);
                Some(out)
            }
            Cipher::Gcm { key, salt } => {
                let mut out = p.to_vec();
                let (head, body) = out.split_at_mut(h);
                let n = key.open_in_place(nonce(salt, ssrc, turn, seq), Aad::from(&*head), body).ok()?.len();
                out.truncate(h + n);
                Some(out)
            }
        };
        let out = if old { None } else { open(&self.media) };
        match (&out, self.places.get_mut(&ssrc)) {
            (Some(_), Some(place)) => place.note(turn, seq),
            _ if !known => drop(self.places.remove(&ssrc)),
            _ => {}
        }
        out
    }

    pub fn protect_control(&mut self, mut p: Vec<u8>) -> Option<Vec<u8>> {
        let ssrc = u32::from_be_bytes(p.get(4..8)?.try_into().ok()?);
        let index = self.index;
        self.index = (self.index + 1) & 0x7fff_ffff;
        let mark = (index | 0x8000_0000).to_be_bytes();
        match &self.control {
            Cipher::Counter { key, salt, sign } => {
                counter(key, block(salt, ssrc, index as u64), &mut p[8..]);
                p.extend(mark);
                let tag = hmac::sign(sign, &p);
                p.extend(&tag.as_ref()[..10]);
            }
            Cipher::Gcm { key, salt } => {
                let aad = [&p[..8], &mark].concat();
                let tag = key.seal_in_place_separate_tag(nonce(salt, ssrc, index >> 16, index as u16), Aad::from(aad), &mut p[8..]).ok()?;
                p.extend(tag.as_ref());
                p.extend(mark);
            }
        }
        Some(p)
    }
    pub fn unprotect_control(&mut self, p: &[u8]) -> Option<Vec<u8>> {
        let ssrc = u32::from_be_bytes(p.get(4..8)?.try_into().ok()?);
        match &self.control {
            Cipher::Counter { key, salt, sign } => {
                let end = p.len().checked_sub(14).filter(|&e| e >= 8)?;
                if hmac::sign(sign, &p[..end + 4]).as_ref()[..10] != p[end + 4..] {
                    return None;
                }
                let mark = u32::from_be_bytes(p[end..end + 4].try_into().ok()?);
                let mut out = p[..end].to_vec();
                if mark >> 31 == 1 {
                    counter(key, block(salt, ssrc, (mark & 0x7fff_ffff) as u64), &mut out[8..]);
                }
                Some(out)
            }
            Cipher::Gcm { key, salt } => {
                let end = p.len().checked_sub(4).filter(|&e| e >= 24)?;
                let mark = &p[end..];
                let index = u32::from_be_bytes(mark.try_into().ok()?) & 0x7fff_ffff;
                let aad = [&p[..8], mark].concat();
                let mut out = p[..end].to_vec();
                let n = key.open_in_place(nonce(salt, ssrc, index >> 16, index as u16), Aad::from(aad), &mut out[8..]).ok()?.len();
                out.truncate(8 + n);
                Some(out)
            }
        }
    }
}
