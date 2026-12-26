//! Header compression for HTTP/3 (RFC 9204). We promise no room for a dynamic
//! table and do not use one, so that no block ever has to wait for another:
//! only the static table and packed strings are left.

use crate::hpack::{put_int, put_text, take_int, take_text, Broken, Field};

pub fn encode(fields: &[(&str, &str)]) -> Vec<u8> {
    // Nothing of a dynamic table is needed.
    let mut out = vec![0, 0];
    for &(name, value) in fields {
        let same = STATIC.iter().position(|f| *f == (name, value));
        let secret = matches!(name, "authorization" | "proxy-authorization");
        if let Some(i) = same {
            put_int(&mut out, 0xc0, 6, i);
            continue;
        }
        match STATIC.iter().position(|f| f.0 == name) {
            Some(i) => put_int(&mut out, if secret { 0x70 } else { 0x50 }, 4, i),
            None => put_text(&mut out, if secret { 0x30 } else { 0x20 }, 3, name.as_bytes()),
        }
        put_text(&mut out, 0, 7, value.as_bytes());
    }
    out
}

/// Unpacks one block. Fields beyond `limit` are left out, which the flag
/// tells.
pub fn decode(mut b: &[u8], limit: usize) -> Result<(Vec<Field>, bool), Broken> {
    // How much of the dynamic table it needs, and where it counts from.
    if take_int(&mut b, 8)? != 0 {
        return Err(Broken);
    }
    take_int(&mut b, 7)?;
    let known = |i: usize| STATIC.get(i).ok_or(Broken);
    let (mut out, mut size) = (Vec::new(), 0);
    while let Some(&first) = b.first() {
        let (name, value) = if first & 0xc0 == 0xc0 {
            let f = known(take_int(&mut b, 6)?)?;
            (f.0.as_bytes().to_vec(), f.1.as_bytes().to_vec())
        } else if first & 0xd0 == 0x50 {
            let name = known(take_int(&mut b, 4)?)?.0;
            (name.as_bytes().to_vec(), take_text(&mut b, 7)?)
        } else if first & 0xe0 == 0x20 {
            (take_text(&mut b, 3)?, take_text(&mut b, 7)?)
        } else {
            return Err(Broken);
        };
        size += name.len() + value.len() + 32;
        if size <= limit {
            out.push((name, value));
        }
    }
    Ok((out, size > limit))
}

/// Appendix A.
const STATIC: [(&str, &str); 99] = [
    (":authority", ""), (":path", "/"), ("age", "0"), ("content-disposition", ""), ("content-length", "0"), ("cookie", ""), ("date", ""),
    ("etag", ""), ("if-modified-since", ""), ("if-none-match", ""), ("last-modified", ""), ("link", ""), ("location", ""), ("referer", ""),
    ("set-cookie", ""), (":method", "CONNECT"), (":method", "DELETE"), (":method", "GET"), (":method", "HEAD"), (":method", "OPTIONS"),
    (":method", "POST"), (":method", "PUT"), (":scheme", "http"), (":scheme", "https"), (":status", "103"), (":status", "200"),
    (":status", "304"), (":status", "404"), (":status", "503"), ("accept", "*/*"), ("accept", "application/dns-message"),
    ("accept-encoding", "gzip, deflate, br"), ("accept-ranges", "bytes"), ("access-control-allow-headers", "cache-control"),
    ("access-control-allow-headers", "content-type"), ("access-control-allow-origin", "*"), ("cache-control", "max-age=0"),
    ("cache-control", "max-age=2592000"), ("cache-control", "max-age=604800"), ("cache-control", "no-cache"), ("cache-control", "no-store"),
    ("cache-control", "public, max-age=31536000"), ("content-encoding", "br"), ("content-encoding", "gzip"),
    ("content-type", "application/dns-message"), ("content-type", "application/javascript"), ("content-type", "application/json"),
    ("content-type", "application/x-www-form-urlencoded"), ("content-type", "image/gif"), ("content-type", "image/jpeg"),
    ("content-type", "image/png"), ("content-type", "text/css"), ("content-type", "text/html; charset=utf-8"),
    ("content-type", "text/plain"), ("content-type", "text/plain;charset=utf-8"), ("range", "bytes=0-"),
    ("strict-transport-security", "max-age=31536000"), ("strict-transport-security", "max-age=31536000; includesubdomains"),
    ("strict-transport-security", "max-age=31536000; includesubdomains; preload"), ("vary", "accept-encoding"), ("vary", "origin"),
    ("x-content-type-options", "nosniff"), ("x-xss-protection", "1; mode=block"), (":status", "100"), (":status", "204"),
    (":status", "206"), (":status", "302"), (":status", "400"), (":status", "403"), (":status", "421"), (":status", "425"),
    (":status", "500"), ("accept-language", ""), ("access-control-allow-credentials", "FALSE"),
    ("access-control-allow-credentials", "TRUE"), ("access-control-allow-headers", "*"), ("access-control-allow-methods", "get"),
    ("access-control-allow-methods", "get, post, options"), ("access-control-allow-methods", "options"),
    ("access-control-expose-headers", "content-length"), ("access-control-request-headers", "content-type"),
    ("access-control-request-method", "get"), ("access-control-request-method", "post"), ("alt-svc", "clear"), ("authorization", ""),
    ("content-security-policy", "script-src 'none'; object-src 'none'; base-uri 'none'"), ("early-data", "1"), ("expect-ct", ""),
    ("forwarded", ""), ("if-range", ""), ("origin", ""), ("purpose", "prefetch"), ("server", ""), ("timing-allow-origin", "*"),
    ("upgrade-insecure-requests", "1"), ("user-agent", ""), ("x-forwarded-for", ""), ("x-frame-options", "deny"),
    ("x-frame-options", "sameorigin"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ways() {
        let fields = [(":method", "GET"), (":path", "/index.html"), ("x-own", "\u{e9} and more"), ("authorization", "secret"), ("accept", "*/*"), ("empty", "")];
        let b = encode(&fields);
        let (l, cut) = decode(&b, 9999).unwrap();
        let l: Vec<(&str, &str)> = l.iter().map(|f| (std::str::from_utf8(&f.0).unwrap(), std::str::from_utf8(&f.1).unwrap())).collect();
        assert_eq!((l, cut), (fields.to_vec(), false));
        assert!(decode(&b, 100).unwrap().1);
        // RFC 9204, B.1.
        let b = [&[0, 0, 0x51, 0x0b][..], b"/index.html"].concat();
        assert_eq!(decode(&b, 999).unwrap().0, [(b":path".to_vec(), b"/index.html".to_vec())]);
        for n in 1..b.len() {
            assert!(decode(&b[..n], 999).is_err() || n == 2);
        }
        // Something of a dynamic table that does not exist.
        assert_eq!(decode(&[2, 0, 0x80], 999), Err(Broken));
        assert_eq!(decode(&[0, 0, 0xff, 0x24], 999), Err(Broken));
    }
}
