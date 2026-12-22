//! Turning response bytes into text (Encoding Standard; HTML §13.2.3.2).

use encoding_rs::{Encoding, UTF_8};

/// The type and subtype of a MIME type, in lower case.
pub fn mime_essence(content_type: &str) -> String {
    content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

/// The encoding that a MIME type names.
pub fn charset(content_type: &str) -> Option<&'static Encoding> {
    content_type
        .split(';')
        .skip(1)
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("charset"))
        .and_then(|(_, v)| Encoding::for_label(v.trim().trim_matches(['"', '\'']).as_bytes()))
}

/// The text and the name of its encoding.
pub fn decode_as(bytes: &[u8], fallback: &'static Encoding) -> (String, &'static str) {
    // A byte order mark overrides everything else.
    let encoding = Encoding::for_bom(bytes).map_or(fallback, |b| b.0);
    (encoding.decode(bytes).0.into_owned(), encoding.name())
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
    decode_sheet(bytes, content_type, document).0
}
/// The same with the name of the encoding, which imported sheets inherit.
pub fn decode_sheet(bytes: &[u8], content_type: &str, document: Option<&'static Encoding>) -> (String, &'static str) {
    let rule = || {
        let rest = bytes.strip_prefix(b"@charset \"")?;
        let end = rest.iter().take(100).position(|&b| b == b'"')?;
        // What starts with ASCII is not UTF-16.
        Encoding::for_label(&rest[..end]).map(|e| e.output_encoding())
    };
    decode_as(bytes, charset(content_type).or_else(rule).or(document).unwrap_or(UTF_8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_encodings() {
        assert_eq!(decode_css(b"@charset \"windows-1252\";\xe9", "text/css", None), "@charset \"windows-1252\";\u{e9}");
    }
}
