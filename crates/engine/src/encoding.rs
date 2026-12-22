//! Which encoding a document is in, and what it does to the text that leaves
//! the page (HTML Standard §13.2.3, Encoding Standard, URL Standard §5.2).

use encoding_rs::{EncoderResult, Encoding, UTF_8, WINDOWS_1252};
use rustium_html::tokenizer::{RawKind, State, Token, Tokenizer};
use rustium_net::text::{charset, decode_as};

/// Decodes an HTML or plain text document. What declares no encoding gets
/// that of the document around it, or the traditional one.
pub(crate) fn decode_html(bytes: &[u8], content_type: &str, around: Option<&'static str>, local: bool) -> (String, &'static str) {
    let html = !content_type.trim_start().get(..5).is_some_and(|t| t.eq_ignore_ascii_case("text/")) || content_type.to_ascii_lowercase().contains("html");
    let declared = charset(content_type).or_else(|| if html { prescan(bytes) } else { None });
    let fallback = || match around.map(named) {
        Some(e) if !e.name().starts_with("UTF-16") => e,
        // Files are not made by servers that would say what they are.
        _ if local && std::str::from_utf8(bytes).is_ok() => UTF_8,
        _ => WINDOWS_1252,
    };
    decode_as(bytes, declared.unwrap_or_else(fallback))
}

/// The encoding with a name that came from `Encoding::name`.
pub(crate) fn named(name: &str) -> &'static Encoding {
    Encoding::for_label(name.as_bytes()).unwrap_or(UTF_8)
}

/// Looks for a declaration in the markup: a `<meta>` in the first 1024 bytes,
/// or anywhere in the head, or one that looks like that of XML.
fn prescan(bytes: &[u8]) -> Option<&'static Encoding> {
    match bytes {
        [0x3c, 0, 0x3f, 0, 0x78, 0, ..] => return Some(encoding_rs::UTF_16LE),
        [0, 0x3c, 0, 0x3f, 0, 0x78, ..] => return Some(encoding_rs::UTF_16BE),
        _ => {}
    }
    const START: usize = 1024;
    let bytes = &bytes[..bytes.len().min(1 << 18)];
    // Names are ASCII, and this way a character is a byte.
    let text: String = bytes.iter().map(|&b| if b == b'\r' { ' ' } else { b as char }).collect();
    let mut t = Tokenizer::new(&text);
    let (mut foreign, mut inert, mut in_head) = (0u32, 0u32, true);
    loop {
        let at = t.position();
        if at >= START && !in_head {
            break;
        }
        t.allow_cdata = foreign > 0;
        match t.next_token() {
            Token::Start(tag) => {
                let name = tag.name.as_str();
                if name == "meta" && (at < START || inert == 0) {
                    if let Some(e) = declared(&tag) {
                        return Some(e);
                    }
                }
                let state = match name {
                    "svg" | "math" if !tag.self_closing => {
                        foreign += 1;
                        None
                    }
                    _ if foreign > 0 => None,
                    "title" | "textarea" => Some(State::Rcdata),
                    "style" | "xmp" | "iframe" | "noembed" | "noframes" => Some(State::Rawtext),
                    "script" => Some(State::ScriptData),
                    "plaintext" => Some(State::Plaintext),
                    "template" | "noscript" => {
                        inert += 1;
                        None
                    }
                    _ => None,
                };
                if let Some(s) = state {
                    t.state = s;
                }
                in_head &= inert > 0
                    || matches!(
                        name,
                        "html" | "head" | "meta" | "title" | "style" | "script" | "link" | "base" | "basefont" | "bgsound" | "noframes" | "template" | "noscript"
                    );
            }
            Token::End(tag) => match tag.name.as_str() {
                "svg" | "math" => foreign = foreign.saturating_sub(1),
                "template" | "noscript" => inert = inert.saturating_sub(1),
                "head" | "body" | "html" => in_head = false,
                _ => {}
            },
            Token::Char(c) => in_head &= inert > 0 || c.is_ascii_whitespace() || t.state != State::Data,
            Token::Eof => break,
            _ => {}
        }
    }
    xml_declared(bytes)
}

/// The encoding that a `<meta>` declares.
fn declared(tag: &rustium_html::tokenizer::Tag) -> Option<&'static Encoding> {
    let label = match tag.attr("charset") {
        Some(c) => c,
        None if tag.attr("http-equiv").is_some_and(|h| h.eq_ignore_ascii_case("content-type")) => from_content(tag.attr("content")?)?,
        None => return None,
    };
    usable(Encoding::for_label(label.as_bytes())?)
}
fn usable(e: &'static Encoding) -> Option<&'static Encoding> {
    Some(match e.name() {
        // What could be read this far is not UTF-16.
        "UTF-16LE" | "UTF-16BE" => UTF_8,
        "x-user-defined" => WINDOWS_1252,
        _ => e,
    })
}

/// "Extracting a character encoding from a meta element".
fn from_content(s: &str) -> Option<&str> {
    let lower = s.to_ascii_lowercase();
    let mut from = 0;
    let rest = loop {
        let i = lower[from..].find("charset")? + from + 7;
        match s[i..].trim_ascii_start().strip_prefix('=') {
            Some(r) => break r.trim_ascii_start(),
            None => from = i,
        }
    };
    match rest.chars().next()? {
        q @ ('"' | '\'') => rest[1..].split_once(q).map(|r| r.0),
        _ => rest.split([';', ' ', '\t', '\n', '\r', '\x0c']).next(),
    }
}

/// "Get an XML encoding".
fn xml_declared(bytes: &[u8]) -> Option<&'static Encoding> {
    let rest = bytes.strip_prefix(b"<?xml")?;
    let rest = &rest[..rest.iter().position(|&b| b == b'>')?];
    let at = rest.windows(8).position(|w| w == b"encoding")? + 8;
    let skip = |b: &[u8]| b.iter().position(|&b| b > b' ').unwrap_or(b.len());
    let rest = &rest[at..];
    let rest = rest[skip(rest)..].strip_prefix(b"=")?;
    let rest = &rest[skip(rest)..];
    let quote = *rest.first().filter(|q| matches!(q, b'"' | b'\''))?;
    let label = &rest[1..];
    let label = &label[..label.iter().position(|&b| b == quote)?];
    if label.iter().any(|&b| b <= b' ') {
        return None;
    }
    usable(Encoding::for_label(label)?)
}

/// Encodes text and writes the bytes, with `%XX` for all that `keep` does not
/// want. Characters that the encoding lacks become `&#…;`, percent-encoded.
pub(crate) fn percent_encode(e: &'static Encoding, text: &str, keep: impl Fn(u8) -> bool, out: &mut String) {
    encode(e, text, |b, lacking| {
        if !lacking && keep(b) {
            out.push(b as char);
        } else if lacking && b.is_ascii_digit() {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    });
}

/// Encodes text byte by byte. The second argument tells that a byte belongs to
/// the replacement of a character that the encoding lacks.
pub(crate) fn encode(e: &'static Encoding, text: &str, mut put: impl FnMut(u8, bool)) {
    let mut encoder = e.output_encoding().new_encoder();
    let mut rest = text;
    let mut buf = [0u8; 512];
    loop {
        let (r, read, written) = encoder.encode_from_utf8_without_replacement(rest, &mut buf, true);
        buf[..written].iter().for_each(|&b| put(b, false));
        rest = &rest[read..];
        match r {
            EncoderResult::InputEmpty => break,
            EncoderResult::OutputFull => {}
            EncoderResult::Unmappable(c) => format!("&#{};", c as u32).bytes().for_each(|b| put(b, true)),
        }
    }
}

/// How the queries of addresses in a document are encoded, if not in UTF-8.
pub(crate) fn query_encoder(name: &str) -> Option<impl Fn(&str, &mut String)> {
    let e = named(name).output_encoding();
    let keep = |b: u8| (0x21..=0x7e).contains(&b) && !matches!(b, b'"' | b'#' | b'<' | b'>' | b'\'');
    (e != UTF_8).then_some(move |s: &str, out: &mut String| percent_encode(e, s, keep, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(html: &[u8]) -> &'static str {
        decode_html(html, "text/html", None, false).1
    }

    #[test]
    fn declarations() {
        assert_eq!(decode_html(b"caf\xe9", "text/html", None, false).0, "caf\u{e9}");
        assert_eq!(name("caf\u{e9}".as_bytes()), "windows-1252");
        assert_eq!(decode_html("caf\u{e9}".as_bytes(), "text/html", None, true).1, "UTF-8");
        assert_eq!(decode_html(b"a", "text/html", Some("Big5"), false).1, "Big5");
        assert_eq!(decode_html(b"a", "text/html", Some("UTF-16LE"), false).1, "windows-1252");
        assert_eq!(decode_html(b"\xef\xbb\xbfhi", "text/html; charset=windows-1252", None, false), ("hi".into(), "UTF-8"));
        assert_eq!(decode_html(b"\x82\xa0", "text/html; charset=\"Shift_JIS\"", None, false).0, "\u{3042}");
        assert_eq!(name(b"<!-- <meta charset=big5> --><meta http-equiv=content-type content='text/html; charset=shift_jis'>"), "Shift_JIS");
        assert_eq!(name(b"<title><meta charset=big5></title><meta charset=koi8-r>"), "KOI8-R");
        assert_eq!(name(b"<svg><![CDATA[<meta charset=big5>]]></svg>"), "windows-1252");
        assert_eq!(name(b"<?xml version='1.0' encoding = 'cp1251'?><p>"), "windows-1251");
        assert_eq!(name(b"<meta charset=utf-16>"), "UTF-8");
        let late = |s: &str| name(format!("<head>{}{s}", " ".repeat(1100)).as_bytes());
        assert_eq!(late("<meta charset=big5>"), "Big5");
        assert_eq!(late("</head><meta charset=big5>"), "windows-1252");
        assert_eq!(late("<template><meta charset=big5></template>"), "windows-1252");
    }

    #[test]
    fn queries() {
        let q = |name: &str, s: &str| {
            let mut out = String::new();
            query_encoder(name).unwrap()(s, &mut out);
            out
        };
        assert_eq!(q("windows-1252", "\u{e5}&'"), "%E5&%27");
        assert_eq!(q("windows-1251", "\u{e5}"), "%26%23229%3B");
        assert_eq!(q("Shift_JIS", "\u{3042}"), "%82%A0");
        assert!(query_encoder("UTF-16LE").is_none() && query_encoder("UTF-8").is_none());
    }
}
