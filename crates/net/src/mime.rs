//! MIME types (MIME Sniffing Standard), and which one the headers of a
//! response mean (Fetch Standard, "extract a MIME type").

use crate::Headers;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mime {
    /// Type and subtype in lower case.
    pub essence: String,
    pub params: Vec<(String, String)>,
}

const SPACE: [char; 4] = [' ', '\t', '\n', '\r'];

fn is_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

impl Mime {
    pub fn parse(s: &str) -> Option<Mime> {
        let s = s.trim_matches(SPACE);
        let (kind, mut rest) = s.split_at(s.find(';').unwrap_or(s.len()));
        let (a, b) = kind.trim_end_matches(SPACE).split_once('/')?;
        if !is_token(a) || !is_token(b) {
            return None;
        }
        let mut m = Mime { essence: format!("{a}/{b}").to_ascii_lowercase(), params: Vec::new() };
        while let Some(r) = rest.strip_prefix(';') {
            let r = r.trim_start_matches(SPACE);
            let end = r.find([';', '=']).unwrap_or(r.len());
            let name = r[..end].to_ascii_lowercase();
            rest = &r[end..];
            let Some(r) = rest.strip_prefix('=') else { continue };
            let value;
            if r.starts_with('"') {
                let (v, n) = quoted(r);
                rest = &r[n..];
                rest = &rest[rest.find(';').unwrap_or(rest.len())..];
                value = v;
            } else {
                let end = r.find(';').unwrap_or(r.len());
                value = r[..end].trim_end_matches(SPACE).to_string();
                rest = &r[end..];
                if value.is_empty() {
                    continue;
                }
            }
            let good = value.chars().all(|c| matches!(c, '\t' | ' '..='~' | '\u{80}'..='\u{ff}'));
            if is_token(&name) && good && m.param(&name).is_none() {
                m.params.push((name, value));
            }
        }
        Some(m)
    }
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params.iter().find(|p| p.0 == name).map(|p| p.1.as_str())
    }
    pub fn is_xml(&self) -> bool {
        self.essence.ends_with("+xml") || matches!(self.essence.as_str(), "text/xml" | "application/xml")
    }
    pub fn is_json(&self) -> bool {
        self.essence.ends_with("+json") || matches!(self.essence.as_str(), "text/json" | "application/json")
    }
    pub fn is_javascript(&self) -> bool {
        let (a, b) = self.essence.split_once('/').unwrap_or_default();
        match a {
            "application" => matches!(b, "ecmascript" | "javascript" | "x-ecmascript" | "x-javascript"),
            "text" => {
                matches!(b, "ecmascript" | "javascript" | "jscript" | "livescript" | "x-ecmascript" | "x-javascript")
                    || matches!(b.strip_prefix("javascript1."), Some("0" | "1" | "2" | "3" | "4" | "5"))
            }
            _ => false,
        }
    }
    pub fn is_media(&self) -> bool {
        ["image/", "audio/", "video/"].iter().any(|p| self.essence.starts_with(p))
    }
}
impl std::fmt::Display for Mime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.essence)?;
        for (k, v) in &self.params {
            if is_token(v) {
                write!(f, ";{k}={v}")?;
            } else {
                write!(f, ";{k}=\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))?;
            }
        }
        Ok(())
    }
}

/// The value of a quoted string at the beginning of a text, and how much of
/// the text it takes. It may lack its end.
fn quoted(s: &str) -> (String, usize) {
    let mut out = String::new();
    let mut chars = s.char_indices().skip(1);
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return (out, i + 1),
            '\\' => out.push(chars.next().map_or('\\', |c| c.1)),
            c => out.push(c),
        }
    }
    (out, s.len())
}

/// Splits a list at its commas, but not at those in quotes.
pub fn split(s: &str) -> Vec<&str> {
    let (mut out, mut from, mut i) = (Vec::new(), 0, 0);
    while let Some(n) = s[i..].find([',', '"']) {
        i += n;
        if s.as_bytes()[i] == b'"' {
            i += quoted(&s[i..]).1;
        } else {
            out.push(&s[from..i]);
            (from, i) = (i + 1, i + 1);
        }
    }
    out.push(&s[from..]);
    out.iter().map(|p| p.trim_matches([' ', '\t'])).collect()
}

/// A structured header that is one word, with its parameters. Those that are
/// not strings have no value here.
pub fn word(s: &str) -> Option<(&str, Vec<(String, Option<String>)>)> {
    let s = s.trim_matches(' ');
    let (word, mut rest) = s.split_at(s.find(|c: char| !c.is_ascii_alphanumeric() && !"!#$%&'*+-.^_`|~:/".contains(c)).unwrap_or(s.len()));
    if !word.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
        return None;
    }
    let mut params = Vec::new();
    while !rest.is_empty() {
        rest = rest.strip_prefix(';')?.trim_start_matches(' ');
        let end = rest.find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || "_-.*".contains(c))).unwrap_or(rest.len());
        let name = rest[..end].to_string();
        if !name.starts_with(|c: char| c.is_ascii_lowercase() || c == '*') {
            return None;
        }
        rest = &rest[end..];
        let mut value = None;
        if let Some(r) = rest.strip_prefix('=') {
            if r.starts_with('"') {
                let (v, n) = quoted(r);
                if n < 2 || !r[..n].ends_with('"') {
                    return None;
                }
                (value, rest) = (Some(v), &r[n..]);
            } else {
                let n = r.find(';').unwrap_or(r.len());
                if n == 0 || r[..n].contains([' ', ',']) {
                    return None;
                }
                rest = &r[n..];
            }
        }
        params.push((name, value));
    }
    Some((word, params))
}

/// The type that a response has by its headers.
pub fn of(headers: &Headers) -> Option<Mime> {
    let all = headers.all("content-type")?;
    let mut found: Option<Mime> = None;
    let mut charset = None;
    for m in split(&all).into_iter().filter_map(Mime::parse).filter(|m| m.essence != "*/*") {
        let mut m = m;
        if found.as_ref().is_none_or(|f| f.essence != m.essence) {
            charset = m.param("charset").map(str::to_string);
        } else if let (None, Some(c)) = (m.param("charset"), &charset) {
            m.params.push(("charset".into(), c.clone()));
        }
        found = Some(m);
    }
    found
}
/// Whether nobody may guess what a response is.
pub fn is_strict(headers: &Headers) -> bool {
    let v = headers.all("x-content-type-options");
    v.is_some_and(|v| split(&v)[0].eq_ignore_ascii_case("nosniff"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        assert_eq!(word("a;b; c=\"x\\\"y\";d=1").map(|w| (w.0, w.1.len(), w.1[1].1.clone())), Some(("a", 3, Some("x\"y".into()))));
        for s in ["", "a;", "a b", "a,a", "\"a\"", "a;\tb", "a;b=\"", ":a:"] {
            assert_eq!(word(s), None, "{s}");
        }
    }

    #[test]
    fn types() {
        for (from, to) in [
            ("text/html;charset=gbk", Some("text/html;charset=gbk")),
            (" TEXT/HTML ;CHARSET=\"gbk\"", Some("text/html;charset=gbk")),
            ("text/html;charset =gbk", Some("text/html")),
            ("text/html;charset= gbk", Some("text/html;charset=\" gbk\"")),
            ("text/html;charset=;charset=\"\";a=b", Some("text/html;charset=\"\";a=b")),
            ("x/x;x=\"a\\\"b;c\"foo;y=1", Some("x/x;x=\"a\\\"b;c\";y=1")),
            ("x/x;x=\"\\", Some("x/x;x=\"\\\\\"")),
            ("x/x;;;x;a=1;a=2", Some("x/x;a=1")),
            ("text", None),
            ("/x", None),
            ("te xt/x", None),
        ] {
            assert_eq!(Mime::parse(from).map(|m| m.to_string()).as_deref(), to, "{from}");
        }
        let of = |l: &[&str]| super::of(&Headers(l.iter().map(|v| ("Content-Type".into(), v.to_string())).collect())).map(|m| m.to_string());
        assert_eq!(of(&["text/plain;charset=gbk", "text/plain"]).as_deref(), Some("text/plain;charset=gbk"));
        assert_eq!(of(&["text/html;charset=gbk, text/plain, text/html"]).as_deref(), Some("text/html"));
        assert_eq!(of(&["text/html;x=\",text/plain", "*/*"]).as_deref(), Some("text/html;x=\",text/plain, */*\""));
        assert_eq!(of(&["", "x"]), None);
    }
}
