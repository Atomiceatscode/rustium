//! URL parsing and serialisation, following the WHATWG URL Standard.
//!
//! State names and ordering mirror the "basic URL parser" so the code can be
//! checked against the specification line by line.

mod host;
mod setters;

pub use host::Host;
pub use setters::Part;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Path {
    Opaque(String),
    List(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub scheme: String,
    pub username: String,
    pub password: String,
    pub host: Option<Host>,
    pub port: Option<u16>,
    pub path: Path,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseError;

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid URL")
    }
}
impl std::error::Error for ParseError {}

pub fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

fn is_special_scheme(s: &str) -> bool {
    matches!(s, "http" | "https" | "ws" | "wss" | "ftp" | "file")
}

// Percent-encode sets. Each extends the previous one as described in the spec.
pub(crate) fn c0_set(c: char) -> bool {
    !(' '..='~').contains(&c)
}
fn fragment_set(c: char) -> bool {
    c0_set(c) || matches!(c, ' ' | '"' | '<' | '>' | '`')
}
fn query_set(c: char) -> bool {
    c0_set(c) || matches!(c, ' ' | '"' | '#' | '<' | '>')
}
fn special_query_set(c: char) -> bool {
    query_set(c) || c == '\''
}
fn path_set(c: char) -> bool {
    query_set(c) || matches!(c, '?' | '^' | '`' | '{' | '}')
}
fn userinfo_set(c: char) -> bool {
    path_set(c) || matches!(c, '/' | ':' | ';' | '=' | '@' | '['..=']' | '|')
}
/// The component percent-encode set (equivalent to `encodeURIComponent`).
pub fn component_set(c: char) -> bool {
    userinfo_set(c) || matches!(c, '$'..='&' | '+' | ',')
}

pub fn percent_encode_char(c: char, set: fn(char) -> bool, out: &mut String) {
    if !set(c) {
        out.push(c);
        return;
    }
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut buf = [0; 4];
    for b in c.encode_utf8(&mut buf).bytes() {
        out.push('%');
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 15) as usize] as char);
    }
}

pub fn percent_encode(s: &str, set: fn(char) -> bool) -> String {
    let mut out = String::with_capacity(s.len());
    s.chars().for_each(|c| percent_encode_char(c, set, &mut out));
    out
}

pub fn percent_decode(s: &[u8]) -> Vec<u8> {
    let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16));
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%' {
            if let (Some(h), Some(l)) = (hex(s.get(i + 1)), hex(s.get(i + 2))) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(s[i]);
        i += 1;
    }
    out
}

fn is_drive_letter(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && matches!(b[1], b':' | b'|')
}
fn is_normalized_drive_letter(s: &str) -> bool {
    is_drive_letter(s) && s.ends_with(':')
}
fn starts_with_drive_letter(s: &[char]) -> bool {
    s.len() >= 2
        && s[0].is_ascii_alphabetic()
        && matches!(s[1], ':' | '|')
        && (s.len() == 2 || matches!(s[2], '/' | '\\' | '?' | '#'))
}
fn is_single_dot(s: &str) -> bool {
    s == "." || s.eq_ignore_ascii_case("%2e")
}
fn is_double_dot(s: &str) -> bool {
    s == ".." || ["%2e.", ".%2e", "%2e%2e"].iter().any(|d| s.eq_ignore_ascii_case(d))
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    SchemeStart,
    Scheme,
    NoScheme,
    SpecialRelativeOrAuthority,
    PathOrAuthority,
    Relative,
    RelativeSlash,
    SpecialAuthoritySlashes,
    SpecialAuthorityIgnoreSlashes,
    Authority,
    Host,
    Port,
    File,
    FileSlash,
    FileHost,
    PathStart,
    Path,
    OpaquePath,
    Query,
    Fragment,
}

impl Url {
    fn empty() -> Self {
        Url {
            scheme: String::new(),
            username: String::new(),
            password: String::new(),
            host: None,
            port: None,
            path: Path::List(Vec::new()),
            query: None,
            fragment: None,
        }
    }

    pub fn parse(input: &str) -> Result<Url, ParseError> {
        Self::parse_with_base(input, None)
    }

    pub fn join(&self, input: &str) -> Result<Url, ParseError> {
        Self::parse_with_base(input, Some(self))
    }

    pub fn is_special(&self) -> bool {
        is_special_scheme(&self.scheme)
    }
    pub fn has_opaque_path(&self) -> bool {
        matches!(self.path, Path::Opaque(_))
    }

    fn segments(&mut self) -> &mut Vec<String> {
        if let Path::Opaque(_) = self.path {
            self.path = Path::List(Vec::new());
        }
        match &mut self.path {
            Path::List(l) => l,
            Path::Opaque(_) => unreachable!(),
        }
    }

    fn shorten(&mut self) {
        let file = self.scheme == "file";
        let path = self.segments();
        if file && path.len() == 1 && is_normalized_drive_letter(&path[0]) {
            return;
        }
        path.pop();
    }

    fn copy_authority(&mut self, b: &Url) {
        self.username = b.username.clone();
        self.password = b.password.clone();
        self.host = b.host.clone();
        self.port = b.port;
    }

    /// Handles the `?` and `#` transitions shared by most states.
    fn begin_suffix(&mut self, c: Option<char>, state: &mut State) -> bool {
        match c {
            Some('?') => {
                self.query = Some(String::new());
                *state = State::Query;
            }
            Some('#') => {
                self.fragment = Some(String::new());
                *state = State::Fragment;
            }
            _ => return false,
        }
        true
    }

    pub fn parse_with_base(input: &str, base: Option<&Url>) -> Result<Url, ParseError> {
        Self::parse_encoding(input, base, None)
    }

    /// Parses with another encoding for the query than UTF-8. `encode` appends
    /// the percent-encoded bytes of a text.
    pub fn parse_encoding(input: &str, base: Option<&Url>, encode: Option<&dyn Fn(&str, &mut String)>) -> Result<Url, ParseError> {
        let input: Vec<char> = input
            .trim_matches(|c: char| c <= ' ')
            .chars()
            .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
            .collect();
        let mut url = Url::empty();
        let mut state = State::SchemeStart;
        let mut buf = String::new();
        let (mut at_seen, mut in_brackets, mut password_seen) = (false, false, false);
        let mut p: isize = 0;

        loop {
            let c = input.get(p as usize).copied();
            let rest = &input[(p as usize + 1).min(input.len())..];
            let special = url.is_special();
            // True at the end of an authority-like component.
            let at_delim = matches!(c, None | Some('/' | '?' | '#')) || (special && c == Some('\\'));

            match state {
                State::SchemeStart => match c {
                    Some(c) if c.is_ascii_alphabetic() => {
                        buf.push(c.to_ascii_lowercase());
                        state = State::Scheme;
                    }
                    _ => {
                        state = State::NoScheme;
                        p -= 1;
                    }
                },
                State::Scheme => match c {
                    Some(c) if c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.') => {
                        buf.push(c.to_ascii_lowercase())
                    }
                    Some(':') => {
                        url.scheme = std::mem::take(&mut buf);
                        if url.scheme == "file" {
                            state = State::File;
                        } else if url.is_special() {
                            state = if base.is_some_and(|b| b.scheme == url.scheme) {
                                State::SpecialRelativeOrAuthority
                            } else {
                                State::SpecialAuthoritySlashes
                            };
                        } else if rest.first() == Some(&'/') {
                            state = State::PathOrAuthority;
                            p += 1;
                        } else {
                            url.path = Path::Opaque(String::new());
                            state = State::OpaquePath;
                        }
                    }
                    _ => {
                        buf.clear();
                        state = State::NoScheme;
                        p = -1;
                    }
                },
                State::NoScheme => {
                    let b = base.ok_or(ParseError)?;
                    if b.has_opaque_path() {
                        if c != Some('#') {
                            return Err(ParseError);
                        }
                        url.scheme = b.scheme.clone();
                        url.path = b.path.clone();
                        url.query = b.query.clone();
                        url.begin_suffix(c, &mut state);
                    } else {
                        state = if b.scheme == "file" { State::File } else { State::Relative };
                        p -= 1;
                    }
                }
                State::SpecialRelativeOrAuthority => {
                    if c == Some('/') && rest.first() == Some(&'/') {
                        state = State::SpecialAuthorityIgnoreSlashes;
                        p += 1;
                    } else {
                        state = State::Relative;
                        p -= 1;
                    }
                }
                State::PathOrAuthority => {
                    if c == Some('/') {
                        state = State::Authority;
                    } else {
                        state = State::Path;
                        p -= 1;
                    }
                }
                State::Relative => {
                    let b = base.ok_or(ParseError)?;
                    url.scheme = b.scheme.clone();
                    if c == Some('/') || (url.is_special() && c == Some('\\')) {
                        state = State::RelativeSlash;
                    } else {
                        url.copy_authority(b);
                        url.path = b.path.clone();
                        url.query = b.query.clone();
                        if !url.begin_suffix(c, &mut state) && c.is_some() {
                            url.query = None;
                            url.shorten();
                            state = State::Path;
                            p -= 1;
                        }
                    }
                }
                State::RelativeSlash => {
                    if special && matches!(c, Some('/' | '\\')) {
                        state = State::SpecialAuthorityIgnoreSlashes;
                    } else if c == Some('/') {
                        state = State::Authority;
                    } else {
                        url.copy_authority(base.ok_or(ParseError)?);
                        state = State::Path;
                        p -= 1;
                    }
                }
                State::SpecialAuthoritySlashes => {
                    state = State::SpecialAuthorityIgnoreSlashes;
                    if c == Some('/') && rest.first() == Some(&'/') {
                        p += 1;
                    } else {
                        p -= 1;
                    }
                }
                State::SpecialAuthorityIgnoreSlashes => {
                    if !matches!(c, Some('/' | '\\')) {
                        state = State::Authority;
                        p -= 1;
                    }
                }
                State::Authority => {
                    if c == Some('@') {
                        if at_seen {
                            buf.insert_str(0, "%40");
                        }
                        at_seen = true;
                        for ch in buf.chars() {
                            if ch == ':' && !password_seen {
                                password_seen = true;
                                continue;
                            }
                            let target = if password_seen { &mut url.password } else { &mut url.username };
                            percent_encode_char(ch, userinfo_set, target);
                        }
                        buf.clear();
                    } else if at_delim {
                        if at_seen && buf.is_empty() {
                            return Err(ParseError);
                        }
                        p -= buf.chars().count() as isize + 1;
                        buf.clear();
                        state = State::Host;
                    } else if let Some(c) = c {
                        buf.push(c);
                    }
                }
                State::Host => {
                    if c == Some(':') && !in_brackets {
                        if buf.is_empty() {
                            return Err(ParseError);
                        }
                        url.host = Some(Host::parse(&buf, !special)?);
                        buf.clear();
                        state = State::Port;
                    } else if at_delim {
                        p -= 1;
                        if special && buf.is_empty() {
                            return Err(ParseError);
                        }
                        url.host = Some(Host::parse(&buf, !special)?);
                        buf.clear();
                        state = State::PathStart;
                    } else if let Some(c) = c {
                        match c {
                            '[' => in_brackets = true,
                            ']' => in_brackets = false,
                            _ => {}
                        }
                        buf.push(c);
                    }
                }
                State::Port => match c {
                    Some(d) if d.is_ascii_digit() => buf.push(d),
                    _ if at_delim => {
                        if !buf.is_empty() {
                            let digits = buf.trim_start_matches('0');
                            let port: u16 =
                                if digits.is_empty() { 0 } else { digits.parse().map_err(|_| ParseError)? };
                            url.port = (default_port(&url.scheme) != Some(port)).then_some(port);
                            buf.clear();
                        }
                        state = State::PathStart;
                        p -= 1;
                    }
                    _ => return Err(ParseError),
                },
                State::File => {
                    url.scheme = "file".into();
                    url.host = Some(Host::Empty);
                    let file_base = base.filter(|b| b.scheme == "file");
                    if matches!(c, Some('/' | '\\')) {
                        state = State::FileSlash;
                    } else if let Some(b) = file_base {
                        url.host = b.host.clone();
                        url.path = b.path.clone();
                        url.query = b.query.clone();
                        if !url.begin_suffix(c, &mut state) && c.is_some() {
                            url.query = None;
                            if starts_with_drive_letter(&input[p as usize..]) {
                                url.path = Path::List(Vec::new());
                            } else {
                                url.shorten();
                            }
                            state = State::Path;
                            p -= 1;
                        }
                    } else {
                        state = State::Path;
                        p -= 1;
                    }
                }
                State::FileSlash => {
                    if matches!(c, Some('/' | '\\')) {
                        state = State::FileHost;
                    } else {
                        if let Some(b) = base.filter(|b| b.scheme == "file") {
                            url.host = b.host.clone();
                            if !starts_with_drive_letter(&input[(p as usize).min(input.len())..]) {
                                if let Path::List(l) = &b.path {
                                    if let Some(d) = l.first().filter(|s| is_normalized_drive_letter(s)) {
                                        url.segments().push(d.clone());
                                    }
                                }
                            }
                        }
                        state = State::Path;
                        p -= 1;
                    }
                }
                State::FileHost => {
                    if matches!(c, None | Some('/' | '\\' | '?' | '#')) {
                        p -= 1;
                        if is_drive_letter(&buf) {
                            // Quirk: the buffer is kept and consumed by the path state.
                            state = State::Path;
                        } else {
                            if buf.is_empty() {
                                url.host = Some(Host::Empty);
                            } else {
                                let h = Host::parse(&buf, false)?;
                                let local = matches!(&h, Host::Domain(d) if d == "localhost");
                                url.host = Some(if local { Host::Empty } else { h });
                                buf.clear();
                            }
                            state = State::PathStart;
                        }
                    } else if let Some(c) = c {
                        buf.push(c);
                    }
                }
                State::PathStart => {
                    if special {
                        state = State::Path;
                        if !matches!(c, Some('/' | '\\')) {
                            p -= 1;
                        }
                    } else if !url.begin_suffix(c, &mut state) && c.is_some() {
                        state = State::Path;
                        if c != Some('/') {
                            p -= 1;
                        }
                    }
                }
                State::Path => {
                    if at_delim {
                        let slash = c == Some('/') || (special && c == Some('\\'));
                        if is_double_dot(&buf) {
                            url.shorten();
                            if !slash {
                                url.segments().push(String::new());
                            }
                        } else if is_single_dot(&buf) {
                            if !slash {
                                url.segments().push(String::new());
                            }
                        } else {
                            if url.scheme == "file" && url.segments().is_empty() && is_drive_letter(&buf) {
                                buf.replace_range(1..2, ":");
                            }
                            url.segments().push(buf.clone());
                        }
                        buf.clear();
                        url.begin_suffix(c, &mut state);
                    } else if let Some(c) = c {
                        percent_encode_char(c, path_set, &mut buf);
                    }
                }
                State::OpaquePath => {
                    if !url.begin_suffix(c, &mut state) {
                        let Path::Opaque(path) = &mut url.path else { unreachable!() };
                        match c {
                            Some(' ') if matches!(rest.first(), Some('?' | '#')) => path.push_str("%20"),
                            Some(' ') => path.push(' '),
                            Some(c) => percent_encode_char(c, c0_set, path),
                            None => {}
                        }
                    }
                }
                State::Query => {
                    let encode = encode.filter(|_| special && !matches!(url.scheme.as_str(), "ws" | "wss"));
                    if let Some(encode) = encode {
                        // Some encodings have states, so the whole query is encoded at once.
                        match c.filter(|&c| c != '#') {
                            Some(c) => buf.push(c),
                            None => {
                                encode(&buf, url.query.get_or_insert_default());
                                buf.clear();
                                url.begin_suffix(c, &mut state);
                            }
                        }
                    } else if c == Some('#') {
                        url.begin_suffix(c, &mut state);
                    } else if let Some(c) = c {
                        let set = if special { special_query_set } else { query_set };
                        percent_encode_char(c, set, url.query.get_or_insert_default());
                    }
                }
                State::Fragment => {
                    if let Some(c) = c {
                        percent_encode_char(c, fragment_set, url.fragment.get_or_insert_default());
                    }
                }
            }
            // `p` may have been moved back to re-run this code point (or EOF).
            if p >= input.len() as isize {
                break;
            }
            p += 1;
        }
        Ok(url)
    }

    pub fn pathname(&self) -> String {
        match &self.path {
            Path::Opaque(s) => s.clone(),
            Path::List(l) => l.iter().flat_map(|s| ["/", s.as_str()]).collect(),
        }
    }

    pub fn host_str(&self) -> String {
        self.host.as_ref().map(|h| h.to_string()).unwrap_or_default()
    }

    /// Path and query, as sent in an HTTP request line.
    pub fn request_target(&self) -> String {
        let mut t = self.pathname();
        if t.is_empty() {
            t.push('/');
        }
        if let Some(q) = &self.query {
            t.push('?');
            t.push_str(q);
        }
        t
    }

    pub fn without_fragment(&self) -> Url {
        Url { fragment: None, ..self.clone() }
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:", self.scheme)?;
        if let Some(h) = &self.host {
            f.write_str("//")?;
            if !self.username.is_empty() || !self.password.is_empty() {
                f.write_str(&self.username)?;
                if !self.password.is_empty() {
                    write!(f, ":{}", self.password)?;
                }
                f.write_str("@")?;
            }
            write!(f, "{h}")?;
            if let Some(p) = self.port {
                write!(f, ":{p}")?;
            }
        } else if matches!(&self.path, Path::List(l) if l.len() > 1 && l[0].is_empty()) {
            f.write_str("/.")?;
        }
        f.write_str(&self.pathname())?;
        if let Some(q) = &self.query {
            write!(f, "?{q}")?;
        }
        if let Some(h) = &self.fragment {
            write!(f, "#{h}")?;
        }
        Ok(())
    }
}
