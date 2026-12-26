//! `data:` URLs (Fetch Standard, "data: URL processor").

use crate::mime::Mime;
use rustium_url::{percent_decode, Url};

/// Returns the MIME type and body.
pub fn parse(url: &Url) -> Option<(String, Vec<u8>)> {
    let full = url.without_fragment().to_string();
    let rest = full.strip_prefix("data:")?;
    let (meta, body) = rest.split_once(',')?;
    let space = |c: char| c.is_ascii_whitespace();
    let mut kind = meta.trim_matches(space).to_string();
    let mut body = percent_decode(body.as_bytes());
    let base64 = kind.rsplit_once(';').filter(|(_, p)| p.trim_start_matches(' ').eq_ignore_ascii_case("base64")).map(|(m, _)| m.to_string());
    if let Some(m) = base64 {
        kind = m;
        body = forgiving_base64(&body)?;
    }
    if kind.starts_with(';') {
        kind.insert_str(0, "text/plain");
    }
    let kind = Mime::parse(&kind).map_or("text/plain;charset=US-ASCII".into(), |m| m.to_string());
    Some((kind, body))
}

/// The Infra Standard's forgiving-base64 decode.
fn forgiving_base64(input: &[u8]) -> Option<Vec<u8>> {
    let mut data: Vec<u8> = input.iter().copied().filter(|b| !b.is_ascii_whitespace()).collect();
    if data.len() % 4 == 0 {
        for _ in 0..2 {
            if data.last() == Some(&b'=') {
                data.pop();
            }
        }
    }
    if data.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for b in data {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Option<(String, String)> {
        parse(&Url::parse(s).unwrap()).map(|(m, b)| (m, String::from_utf8(b).unwrap()))
    }

    #[test]
    fn data_urls() {
        let ok = |m: &str, b: &str| Some((m.to_string(), b.to_string()));
        assert_eq!(p("data:text/html,<b>hi%20x</b>"), ok("text/html", "<b>hi x</b>"));
        assert_eq!(p("data:text/plain;charset=utf-8;base64,SGk="), ok("text/plain;charset=utf-8", "Hi"));
        assert_eq!(p("data:;base64,SGkh"), ok("text/plain;charset=US-ASCII", "Hi!"));
        assert_eq!(p("data:,a"), ok("text/plain;charset=US-ASCII", "a"));
        assert_eq!(p("data:text/plain;base64,S"), None);
        assert_eq!(p("data:nocomma"), None);
    }
}
