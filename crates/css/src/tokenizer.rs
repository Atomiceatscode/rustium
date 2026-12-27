//! CSS tokenizer (CSS Syntax Module Level 3, §4).

use std::rc::Rc;

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    Ident(Rc<str>),
    Function(Rc<str>),
    AtKeyword(Rc<str>),
    /// The flag is true when the hash is a valid identifier (an ID selector).
    Hash(Rc<str>, bool),
    String(Rc<str>),
    BadString,
    Url(Rc<str>),
    BadUrl,
    Delim(char),
    Number(f32),
    Percentage(f32),
    Dimension(f32, Rc<str>),
    Whitespace,
    Cdo,
    Cdc,
    Colon,
    Semicolon,
    Comma,
    OpenSquare,
    CloseSquare,
    OpenParen,
    CloseParen,
    OpenCurly,
    CloseCurly,
}

impl Token {
    pub fn is_ident(&self, name: &str) -> bool {
        matches!(self, Token::Ident(i) if i.eq_ignore_ascii_case(name))
    }
    /// The token that closes this one, for blocks and functions.
    pub fn closer(&self) -> Option<Token> {
        match self {
            Token::OpenCurly => Some(Token::CloseCurly),
            Token::OpenSquare => Some(Token::CloseSquare),
            Token::OpenParen | Token::Function(_) => Some(Token::CloseParen),
            _ => None,
        }
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c >= '\u{80}'
}
fn is_ident_char(c: char) -> bool {
    is_ident_start(c) || c.is_ascii_digit() || c == '-'
}
fn is_ws(c: char) -> bool {
    matches!(c, '\n' | '\t' | ' ')
}

struct Tokenizer {
    s: Vec<char>,
    p: usize,
}

pub fn tokenize(input: &str) -> Vec<Token> {
    let mut all = tokenize_at(input).0;
    // What is still open at the end is closed there.
    let mut open: Vec<Token> = Vec::new();
    for t in &all {
        if let Some(c) = t.closer() {
            open.push(c);
        } else if open.last() == Some(t) {
            open.pop();
        }
    }
    all.extend(open.into_iter().rev());
    all
}
/// Makes one token of each address that says how to ask for it. `places` are
/// where the tokens stand in the text.
fn join_wishes(all: &mut Vec<Token>, places: &mut Vec<(u32, u32)>) {
    let mut i = 0;
    while let Some(k) = all.get(i..).and_then(|l| l.iter().position(|t| matches!(t, Token::Function(f) if f.eq_ignore_ascii_case("url")))) {
        i += k;
        let end = crate::parser::block_end(all, i);
        if let Some(url) = with_wishes(&all[i + 1..end]) {
            let last = end.min(all.len() - 1);
            all.splice(i..=last, [Token::Url(url.into())]);
            let whole = (places[i].0, places[last].1);
            places.splice(i..=last, [whole]);
        }
        i += 1;
    }
}

/// An address and how to ask for it, as one text: what comes after the mark is
/// in canonical form (CSS Values and Units 5, request URL modifiers).
fn with_wishes(inside: &[Token]) -> Option<String> {
    let mut rest = inside.iter().filter(|t| **t != Token::Whitespace);
    let Some(Token::String(url)) = rest.next() else { return None };
    let mut said: [Option<String>; 3] = Default::default();
    while let Some(t) = rest.next() {
        let Token::Function(f) = t else { return None };
        let f = f.to_ascii_lowercase();
        let (place, text) = match (&*f, rest.next()?) {
            ("cross-origin", Token::Ident(i)) => (0, i.to_ascii_lowercase()),
            ("integrity", Token::String(s)) => (1, crate::cssom::quoted(s)),
            ("referrer-policy", Token::Ident(i)) => (2, i.to_ascii_lowercase()),
            _ => return None,
        };
        const POLICIES: [&str; 8] = [
            "no-referrer", "no-referrer-when-downgrade", "same-origin", "origin", "strict-origin", "origin-when-cross-origin",
            "strict-origin-when-cross-origin", "unsafe-url",
        ];
        let known = match place {
            0 => matches!(&*text, "anonymous" | "use-credentials"),
            1 => true,
            _ => POLICIES.contains(&&*text),
        };
        if !known || said[place].is_some() || rest.next() != Some(&Token::CloseParen) {
            return None;
        }
        said[place] = Some(format!("{f}({text})"));
    }
    let said: Vec<String> = said.into_iter().flatten().collect();
    (!said.is_empty()).then(|| format!("{url}{MARK}{}", said.join(" ")))
}
const MARK: char = '\u{1}';

/// How to ask for something.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wishes {
    /// With credentials or without.
    pub cross_origin: Option<bool>,
    pub integrity: Option<Rc<str>>,
    pub policy: Option<Rc<str>>,
}
/// Takes an address apart from how to ask for it.
pub fn wishes(url: &str) -> (&str, Wishes) {
    let Some((url, rest)) = url.split_once(MARK) else { return (url, Wishes::default()) };
    let mut w = Wishes::default();
    let all = tokenize(rest);
    for t in all.windows(2) {
        match t {
            [Token::Function(f), Token::Ident(i)] if &**f == "cross-origin" => w.cross_origin = Some(&**i == "use-credentials"),
            [Token::Function(f), Token::Ident(i)] if &**f == "referrer-policy" => w.policy = Some(i.clone()),
            [Token::Function(f), Token::String(s)] if &**f == "integrity" => w.integrity = Some(s.clone()),
            _ => {}
        }
    }
    (url, w)
}
/// Changes the address and leaves how to ask for it.
pub fn with_address(url: &str, f: impl FnOnce(&str) -> String) -> String {
    match url.split_once(MARK) {
        Some((url, rest)) => format!("{}{MARK}{rest}", f(url)),
        None => f(url),
    }
}
/// The text of an address in a style sheet.
pub fn url_text(url: &str) -> String {
    match url.split_once(MARK) {
        Some((url, rest)) => format!("url({} {rest})", crate::cssom::quoted(url)),
        None => format!("url({})", crate::cssom::quoted(url)),
    }
}
/// The tokens, where each of them starts and ends, and the text after preprocessing.
pub(crate) fn tokenize_at(input: &str) -> (Vec<Token>, Vec<(u32, u32)>, Vec<char>) {
    let mut s = Vec::with_capacity(input.len());
    let mut it = input.chars().peekable();
    while let Some(c) = it.next() {
        s.push(match c {
            '\r' => {
                it.next_if_eq(&'\n');
                '\n'
            }
            '\x0c' => '\n',
            '\0' => '\u{fffd}',
            c => c,
        });
    }
    let mut t = Tokenizer { s, p: 0 };
    let mut out = Vec::new();
    let mut places = Vec::new();
    loop {
        t.skip_comments();
        let from = t.p as u32;
        let Some(tok) = t.next() else { break };
        let ranges = tok.is_ident("unicode-range");
        out.push(tok);
        places.push((from, t.p as u32));
        // Code point ranges do not follow the usual token syntax. They are
        // kept as one identifier per range.
        while ranges {
            let raw = t.raw_until(&[',', ';', '}']);
            let raw = raw.trim().trim_start_matches(':').trim();
            if !raw.is_empty() {
                out.push(if out.last().is_some_and(|t| t.is_ident("unicode-range")) { Token::Colon } else { Token::Comma });
                out.push(Token::Ident(raw.into()));
                places.resize(out.len(), (from, t.p as u32));
            }
            if t.peek(0) != Some(',') {
                break;
            }
            t.p += 1;
        }
    }
    join_wishes(&mut out, &mut places);
    (out, places, t.s)
}

impl Tokenizer {
    fn peek(&self, n: usize) -> Option<char> {
        self.s.get(self.p + n).copied()
    }
    fn valid_escape(&self, n: usize) -> bool {
        self.peek(n) == Some('\\') && self.peek(n + 1) != Some('\n')
    }
    fn starts_ident(&self, n: usize) -> bool {
        match self.peek(n) {
            Some('-') => {
                self.peek(n + 1).is_some_and(|c| is_ident_start(c) || c == '-') || self.valid_escape(n + 1)
            }
            Some('\\') => self.valid_escape(n),
            Some(c) => is_ident_start(c),
            None => false,
        }
    }
    fn starts_number(&self) -> bool {
        let digit = |n| self.peek(n).is_some_and(|c| c.is_ascii_digit());
        match self.peek(0) {
            Some('+' | '-') => digit(1) || (self.peek(1) == Some('.') && digit(2)),
            Some('.') => digit(1),
            _ => digit(0),
        }
    }

    fn skip_ws(&mut self) {
        while self.peek(0).is_some_and(is_ws) {
            self.p += 1;
        }
    }

    fn escape(&mut self) -> char {
        // The backslash has been consumed.
        let Some(c) = self.peek(0) else { return '\u{fffd}' };
        if !c.is_ascii_hexdigit() {
            self.p += 1;
            return c;
        }
        let mut v = 0;
        for _ in 0..6 {
            let Some(d) = self.peek(0).and_then(|c| c.to_digit(16)) else { break };
            v = v * 16 + d;
            self.p += 1;
        }
        if self.peek(0).is_some_and(is_ws) {
            self.p += 1;
        }
        char::from_u32(v).filter(|&c| c != '\0').unwrap_or('\u{fffd}')
    }

    fn ident(&mut self) -> String {
        let mut out = String::new();
        loop {
            match self.peek(0) {
                Some(c) if is_ident_char(c) => {
                    out.push(c);
                    self.p += 1;
                }
                Some('\\') if self.valid_escape(0) => {
                    self.p += 1;
                    out.push(self.escape());
                }
                _ => return out,
            }
        }
    }

    fn number(&mut self) -> f32 {
        let start = self.p;
        if matches!(self.peek(0), Some('+' | '-')) {
            self.p += 1;
        }
        let digits = |t: &mut Self| {
            while t.peek(0).is_some_and(|c| c.is_ascii_digit()) {
                t.p += 1;
            }
        };
        digits(self);
        if self.peek(0) == Some('.') && self.peek(1).is_some_and(|c| c.is_ascii_digit()) {
            self.p += 1;
            digits(self);
        }
        let mut exponent = false;
        if matches!(self.peek(0), Some('e' | 'E')) {
            let sign = matches!(self.peek(1), Some('+' | '-')) as usize;
            if self.peek(1 + sign).is_some_and(|c| c.is_ascii_digit()) {
                self.p += 1 + sign;
                digits(self);
                exponent = true;
            }
        }
        let v: f32 = self.s[start..self.p].iter().collect::<String>().parse().unwrap_or(0.0);
        // `1e1` is a number, but no integer: the smallest step away from 10 keeps it from being taken for one.
        if exponent && v != 0.0 && v.fract() == 0.0 && v.abs() < 1e6 && !self.starts_ident(0) && self.peek(0) != Some('%') { f32::from_bits(v.to_bits() + 1) } else { v }
    }

    fn string(&mut self, quote: char) -> Token {
        let mut out = String::new();
        loop {
            match self.peek(0) {
                None => break,
                Some(c) if c == quote => {
                    self.p += 1;
                    break;
                }
                Some('\n') => return Token::BadString,
                Some('\\') => {
                    self.p += 1;
                    match self.peek(0) {
                        None => {}
                        Some('\n') => self.p += 1,
                        Some(_) => out.push(self.escape()),
                    }
                }
                Some(c) => {
                    out.push(c);
                    self.p += 1;
                }
            }
        }
        Token::String(out.into())
    }

    fn url(&mut self) -> Token {
        let mut out = String::new();
        self.skip_ws();
        loop {
            match self.peek(0) {
                None => break,
                Some(')') => {
                    self.p += 1;
                    break;
                }
                Some(c) if is_ws(c) => {
                    self.skip_ws();
                    if !matches!(self.peek(0), None | Some(')')) {
                        return self.bad_url();
                    }
                }
                Some('"' | '\'' | '(') => return self.bad_url(),
                Some('\\') => {
                    if !self.valid_escape(0) {
                        return self.bad_url();
                    }
                    self.p += 1;
                    out.push(self.escape());
                }
                Some(c) => {
                    out.push(c);
                    self.p += 1;
                }
            }
        }
        Token::Url(out.into())
    }

    fn bad_url(&mut self) -> Token {
        while let Some(c) = self.peek(0) {
            if self.valid_escape(0) {
                self.p += 1;
                self.escape();
                continue;
            }
            self.p += 1;
            if c == ')' {
                break;
            }
        }
        Token::BadUrl
    }

    fn raw_until(&mut self, stop: &[char]) -> String {
        let start = self.p;
        while self.peek(0).is_some_and(|c| !stop.contains(&c)) {
            self.p += 1;
        }
        self.s[start..self.p].iter().collect()
    }

    fn skip_comments(&mut self) {
        while self.peek(0) == Some('/') && self.peek(1) == Some('*') {
            self.p += 2;
            while self.p < self.s.len() && !(self.peek(0) == Some('*') && self.peek(1) == Some('/')) {
                self.p += 1;
            }
            self.p = (self.p + 2).min(self.s.len());
        }
    }

    fn next(&mut self) -> Option<Token> {
        self.skip_comments();
        let c = self.peek(0)?;
        if is_ws(c) {
            self.skip_ws();
            return Some(Token::Whitespace);
        }
        if self.starts_number() {
            let v = self.number();
            return Some(if self.starts_ident(0) {
                Token::Dimension(v, self.ident().to_ascii_lowercase().into())
            } else if self.peek(0) == Some('%') {
                self.p += 1;
                Token::Percentage(v)
            } else {
                Token::Number(v)
            });
        }
        if c == '-' && self.peek(1) == Some('-') && self.peek(2) == Some('>') {
            self.p += 3;
            return Some(Token::Cdc);
        }
        if self.starts_ident(0) {
            let name = self.ident();
            if self.peek(0) != Some('(') {
                return Some(Token::Ident(name.into()));
            }
            self.p += 1;
            if name.eq_ignore_ascii_case("url") {
                let mut n = 0;
                while self.peek(n).is_some_and(is_ws) {
                    n += 1;
                }
                if !matches!(self.peek(n), Some('"' | '\'')) {
                    return Some(self.url());
                }
                self.p += n;
            }
            return Some(Token::Function(name.to_ascii_lowercase().into()));
        }
        self.p += 1;
        Some(match c {
            '"' | '\'' => self.string(c),
            '#' if self.peek(0).is_some_and(is_ident_char) || self.valid_escape(0) => {
                let id = self.starts_ident(0);
                Token::Hash(self.ident().into(), id)
            }
            '@' if self.starts_ident(0) => Token::AtKeyword(self.ident().to_ascii_lowercase().into()),
            '<' if self.peek(0) == Some('!') && self.peek(1) == Some('-') && self.peek(2) == Some('-') => {
                self.p += 3;
                Token::Cdo
            }
            '(' => Token::OpenParen,
            ')' => Token::CloseParen,
            '[' => Token::OpenSquare,
            ']' => Token::CloseSquare,
            '{' => Token::OpenCurly,
            '}' => Token::CloseCurly,
            ',' => Token::Comma,
            ':' => Token::Colon,
            ';' => Token::Semicolon,
            c => Token::Delim(c),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens() {
        use Token::*;
        assert_eq!(
            tokenize("a-b#1x .5e1px/**/50% url( x.png ) url('q') @media -->--x\\31 "),
            vec![
                Ident("a-b".into()),
                Hash("1x".into(), false),
                Whitespace,
                Dimension(5.0, "px".into()),
                Percentage(50.0),
                Whitespace,
                Url("x.png".into()),
                Whitespace,
                Function("url".into()),
                String("q".into()),
                CloseParen,
                Whitespace,
                AtKeyword("media".into()),
                Whitespace,
                Cdc,
                Ident("--x1".into()),
            ]
        );
    }
}
