//! Turning response bytes into text (Encoding Standard; HTML §13.2.3.2).

use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};

/// The type and subtype of a MIME type, in lower case.
pub fn mime_essence(content_type: &str) -> String {
    content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

fn charset(content_type: &str) -> Option<&'static Encoding> {
    content_type
        .split(';')
        .skip(1)
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("charset"))
        .and_then(|(_, v)| Encoding::for_label(v.trim().trim_matches(['"', '\'']).as_bytes()))
}

fn decode(bytes: &[u8], fallback: &'static Encoding) -> String {
    decode_as(bytes, fallback).0
}
/// The text and the name of its encoding.
fn decode_as(bytes: &[u8], fallback: &'static Encoding) -> (String, &'static str) {
    // A byte order mark overrides everything else.
    let encoding = Encoding::for_bom(bytes).map_or(fallback, |b| b.0);
    (encoding.decode(bytes).0.into_owned(), encoding.name())
}

/// Decodes an HTML document using the BOM, the `Content-Type` header, then a
/// `<meta>` declaration near the start. Undeclared text is taken as UTF-8 if
/// it is valid, and otherwise as windows-1252.
pub fn decode_html(bytes: &[u8], content_type: &str) -> (String, &'static str) {
    let declared = charset(content_type).or_else(|| prescan(&bytes[..bytes.len().min(1024)]));
    let guess = || if std::str::from_utf8(bytes).is_ok() { UTF_8 } else { WINDOWS_1252 };
    decode_as(bytes, declared.unwrap_or_else(guess))
}

/// Decodes an XML document, whose own declaration can name the encoding.
pub fn decode_xml(bytes: &[u8], content_type: &str) -> (String, &'static str) {
    let own = || {
        let start = String::from_utf8_lossy(&bytes[..bytes.len().min(200)]).into_owned();
        let rest = start.strip_prefix("<?xml")?.split("?>").next()?.split_once("encoding")?.1.trim_start().strip_prefix('=')?.trim_start().to_string();
        let quote = rest.chars().next().filter(|q| matches!(q, '"' | '\''))?;
        Encoding::for_label(rest[1..].split(quote).next()?.as_bytes())
    };
    decode_as(bytes, charset(content_type).or_else(own).unwrap_or(UTF_8))
}

/// Decodes a style sheet (CSS Syntax §3.2).
pub fn decode_css(bytes: &[u8], content_type: &str, document: Option<&'static Encoding>) -> String {
    let rule = || {
        let rest = bytes.strip_prefix(b"@charset \"")?;
        let end = rest.iter().take(100).position(|&b| b == b'"')?;
        Encoding::for_label(&rest[..end])
    };
    decode(bytes, charset(content_type).or_else(rule).or(document).unwrap_or(UTF_8))
}

/// Looks for `<meta charset>` or its `http-equiv` form.
fn prescan(bytes: &[u8]) -> Option<&'static Encoding> {
    let text = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    let mut rest = text.as_str();
    while let Some(i) = rest.find('<') {
        rest = &rest[i..];
        if rest.starts_with("<!--") {
            rest = &rest[rest.find("-->").map_or(rest.len(), |e| e + 3)..];
            continue;
        }
        let end = rest.find('>').map_or(rest.len(), |e| e + 1);
        let tag = &rest[..end];
        rest = &rest[end..];
        if !tag.starts_with("<meta") {
            continue;
        }
        let Some(c) = tag.find("charset") else { continue };
        let Some(v) = tag[c + 7..].trim_start().strip_prefix('=') else { continue };
        let v = v.trim_start().trim_start_matches(['"', '\'']);
        let label = v.split(['"', '\'', ' ', ';', '>', '/']).next().unwrap_or("");
        if let Some(e) = Encoding::for_label(label.as_bytes()) {
            // A page that could be read this far is not really UTF-16.
            return Some(if e.name().starts_with("UTF-16") { UTF_8 } else { e });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_encodings() {
        assert_eq!(decode_html(b"caf\xe9", "text/html").0, "caf\u{e9}");
        assert_eq!(decode_html("caf\u{e9}".as_bytes(), "text/html").0, "caf\u{e9}");
        assert_eq!(decode_html(b"\xef\xbb\xbfhi", "text/html; charset=windows-1252").0, "hi");
        assert_eq!(decode_html(b"\x82\xa0", "text/html; charset=\"Shift_JIS\"").0, "\u{3042}");
        let meta = b"<!-- <meta charset=big5> --><meta http-equiv=content-type content='text/html; charset=shift_jis'>\x82\xa0";
        assert!(decode_html(meta, "").0.ends_with('\u{3042}'));
    }

    #[test]
    fn css_encodings() {
        assert_eq!(decode_css(b"@charset \"windows-1252\";\xe9", "text/css", None), "@charset \"windows-1252\";\u{e9}");
    }
}
