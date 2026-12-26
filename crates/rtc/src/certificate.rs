//! The certificates that peers know each other by. They are signed by nobody
//! but themselves: what counts is their fingerprint (RFC 8122).

use aws_lc_rs::digest;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use dimpl::DtlsCertificate;

fn der(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    let mut out = vec![kind];
    match body.len() {
        n @ 0..=127 => out.push(n as u8),
        n @ 128..=255 => out.extend([0x81, n as u8]),
        n => out.extend([0x82, (n >> 8) as u8, n as u8]),
    }
    out.extend(body);
    out
}
/// A time in seconds since 1970, as certificates write it.
fn date(t: i64) -> Vec<u8> {
    let (days, secs) = (t.div_euclid(86400), t.rem_euclid(86400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + (m <= 2) as i64;
    let rest = format!("{m:02}{d:02}{:02}{:02}{:02}Z", secs / 3600, secs / 60 % 60, secs % 60);
    if y < 2050 {
        der(0x17, &[format!("{:02}{rest}", y % 100).as_bytes()])
    } else {
        der(0x18, &[format!("{:04}{rest}", y.min(9999)).as_bytes()])
    }
}

/// Makes one that is good from a day before `now` until `end`, both in
/// seconds since 1970.
pub fn make(now: i64, end: i64) -> Option<DtlsCertificate> {
    let rng = SystemRandom::new();
    let key = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).ok()?;
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, key.as_ref()).ok()?;
    let method = der(0x30, &[&[6, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2]]);
    let name = der(0x30, &[&der(0x31, &[&der(0x30, &[&[6, 3, 0x55, 4, 3], &der(0x0c, &[b"WebRTC"])])])]);
    let mut serial: [u8; 9] = crate::random();
    serial[0] = 0x40 | serial[0] & 0x3f;
    let curve = [&[6, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1][..], &[6, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7]].concat();
    let public = der(0x30, &[&der(0x30, &[&curve]), &der(3, &[&[0], pair.public_key().as_ref()])]);
    let times = der(0x30, &[&date(now - 86400), &date(end)]);
    // Version 3 has to be said, even without extensions.
    let body = der(0x30, &[&[0xa0, 3, 2, 1, 2], &der(2, &[&serial]), &method, &name, &times, &name, &public]);
    let signature = pair.sign(&rng, &body).ok()?;
    let certificate = der(0x30, &[&body, &method, &der(3, &[&[0], signature.as_ref()])]);
    Some(DtlsCertificate { certificate, private_key: key.as_ref().to_vec() })
}

/// The hash of a certificate by the name of the method, as SDP writes it.
pub fn fingerprint(method: &str, certificate: &[u8]) -> Option<String> {
    let kind = match method.to_ascii_lowercase().as_str() {
        "sha-1" => &digest::SHA1_FOR_LEGACY_USE_ONLY,
        "sha-224" => &digest::SHA224,
        "sha-256" => &digest::SHA256,
        "sha-384" => &digest::SHA384,
        "sha-512" => &digest::SHA512,
        _ => return None,
    };
    Some(digest::digest(kind, certificate).as_ref().iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":"))
}
