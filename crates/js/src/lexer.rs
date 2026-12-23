//! Lexical grammar (ECMA-262 §12).

use crate::atoms::{self as a, Atom, Atoms};
use crate::string::StrBuf;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[rustfmt::skip]
pub enum P {
    LBrace, RBrace, LParen, RParen, LBracket, RBracket, Semi, Comma, Colon, Question, QuestionDot, Dot, Ellipsis,
    Arrow, Assign, Tilde, Not,
    Add, Sub, Mul, Div, Mod, Exp, Shl, Shr, UShr, And, Or, Xor, Lt, Gt, Le, Ge, Eq, Ne, StrictEq, StrictNe,
    AndAnd, OrOr, Nullish, Inc, Dec,
    AddAssign, SubAssign, MulAssign, DivAssign, ModAssign, ExpAssign, ShlAssign, ShrAssign, UShrAssign,
    AndAssign, OrAssign, XorAssign, AndAndAssign, OrOrAssign, NullishAssign,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Tok {
    Eof,
    /// Identifiers and keywords.
    Ident(Atom),
    Private(Atom),
    Punct(P),
    Num(f64),
    /// Decimal or prefixed digits, without the `n`.
    BigInt(Atom),
    Str(Atom),
    /// The text up to `${` or the closing backquote. No cooked value means it
    /// holds an invalid escape.
    Template { cooked: Option<Atom>, raw: Atom, tail: bool },
    Regex { body: Atom, flags: Atom },
}

#[derive(Clone, Debug)]
pub struct Token {
    pub t: Tok,
    pub start: u32,
    pub end: u32,
    /// A line terminator precedes the token.
    pub nl: bool,
    /// An identifier written with escapes, which is never a keyword, or a
    /// string or number in a form that strict mode forbids.
    pub odd: bool,
}

#[derive(Debug, Clone)]
pub struct SyntaxError {
    pub message: String,
    pub pos: u32,
}

pub type LexResult<T> = Result<T, SyntaxError>;

#[derive(Clone)]
pub struct Lexer {
    pub src: Rc<str>,
    pub pos: usize,
    /// `<!--` and `-->` start comments in scripts, but not in modules.
    pub html_comments: bool,
}

pub fn is_id_start(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphabetic() || c == '$' || c == '_';
    }
    unicode_ident::is_xid_start(c) || is_other_start(c)
}
pub fn is_id_part(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric() || c == '$' || c == '_';
    }
    unicode_ident::is_xid_continue(c) || is_other_start(c) || matches!(c, '\u{200c}' | '\u{200d}' | '\u{30fb}' | '\u{ff65}')
}
/// In ID_Start but not XID_Start.
fn is_other_start(c: char) -> bool {
    matches!(c as u32, 0x37a | 0x309b | 0x309c | 0xe33 | 0xeb3 | 0xff9e | 0xff9f | 0x2118 | 0x212e | 0x1885 | 0x1886
        | 0xfc5e..=0xfc63 | 0xfdfa | 0xfdfb | 0xfe70 | 0xfe72 | 0xfe74 | 0xfe76 | 0xfe78 | 0xfe7a | 0xfe7c | 0xfe7e)
}

fn is_line_end(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

const BAD_TOKEN: &str = "Invalid or unexpected token";

impl Lexer {
    pub fn new(src: Rc<str>) -> Lexer {
        Lexer { src, pos: 0, html_comments: true }
    }

    fn b(&self, i: usize) -> u8 {
        self.src.as_bytes().get(self.pos + i).copied().unwrap_or(0)
    }
    fn ch(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }
    fn fail<T>(&self, message: &str) -> LexResult<T> {
        Err(SyntaxError { message: message.into(), pos: self.pos as u32 })
    }

    /// Skips white space and comments. Returns whether a line ended.
    fn skip_space(&mut self) -> LexResult<bool> {
        let mut nl = self.pos == 0;
        loop {
            match self.b(0) {
                b' ' | b'\t' | 0x0b | 0x0c => self.pos += 1,
                b'\n' | b'\r' => {
                    nl = true;
                    self.pos += 1;
                }
                b'/' if self.b(1) == b'/' => self.skip_line(),
                b'/' if self.b(1) == b'*' => {
                    let Some(n) = self.src[self.pos + 2..].find("*/") else { return self.fail(BAD_TOKEN) };
                    nl |= self.src[self.pos..self.pos + 2 + n].contains(is_line_end);
                    self.pos += n + 4;
                }
                b'<' if self.html_comments && self.src[self.pos..].starts_with("<!--") => self.skip_line(),
                b'-' if self.html_comments && nl && self.src[self.pos..].starts_with("-->") => self.skip_line(),
                b'#' if self.pos == 0 && self.b(1) == b'!' => self.skip_line(),
                0..=0x7f => return Ok(nl),
                _ => match self.ch() {
                    Some(c) if is_line_end(c) => {
                        nl = true;
                        self.pos += c.len_utf8();
                    }
                    Some(c) if (c as u32) < 0x10000 && crate::string::is_space(c as u16) => self.pos += c.len_utf8(),
                    _ => return Ok(nl),
                },
            }
        }
    }

    fn skip_line(&mut self) {
        let rest = &self.src[self.pos..];
        self.pos += rest.find(is_line_end).unwrap_or(rest.len());
    }

    pub fn next(&mut self, atoms: &mut Atoms) -> LexResult<Token> {
        let nl = self.skip_space()?;
        let start = self.pos as u32;
        let mut odd = false;
        let c = self.b(0);
        let t = match c {
            0 if self.pos >= self.src.len() => Tok::Eof,
            b'a'..=b'z' | b'A'..=b'Z' | b'$' | b'_' | b'\\' => Tok::Ident(self.word(atoms, &mut odd)?),
            b'0'..=b'9' => self.number(atoms, &mut odd)?,
            b'.' if self.b(1).is_ascii_digit() => self.number(atoms, &mut odd)?,
            b'"' | b'\'' => self.string(c, atoms, &mut odd)?,
            b'`' => {
                self.pos += 1;
                self.template(atoms)?
            }
            b'#' => {
                self.pos += 1;
                let mut escaped = false;
                let name = self.word(atoms, &mut escaped)?;
                let name = format!("#{}", atoms.get(name));
                Tok::Private(atoms.intern(&name))
            }
            0..=0x7f => Tok::Punct(self.punct()?),
            _ => Tok::Ident(self.word(atoms, &mut odd)?),
        };
        Ok(Token { t, start, end: self.pos as u32, nl, odd })
    }

    fn word(&mut self, atoms: &mut Atoms, escaped: &mut bool) -> LexResult<Atom> {
        let start = self.pos;
        if !self.b(0).is_ascii_digit() {
            while matches!(self.b(0), b'a'..=b'z' | b'A'..=b'Z' | b'$' | b'_' | b'0'..=b'9') {
                self.pos += 1;
            }
            if self.pos > start && self.b(0) != b'\\' && self.b(0) < 0x80 {
                return Ok(atoms.intern(&self.src[start..self.pos]));
            }
        }
        self.pos = start;
        let mut s = String::new();
        loop {
            let (c, next) = match self.ch() {
                Some('\\') => {
                    *escaped = true;
                    let at = self.pos;
                    if self.b(1) != b'u' {
                        return self.fail("Invalid Unicode escape sequence");
                    }
                    self.pos += 2;
                    let c = self.unicode_escape().and_then(char::from_u32);
                    let end = std::mem::replace(&mut self.pos, at);
                    match c {
                        Some(c) if if s.is_empty() { is_id_start(c) } else { is_id_part(c) } => (c, end),
                        _ => return self.fail("Invalid Unicode escape sequence"),
                    }
                }
                Some(c) => (c, self.pos + c.len_utf8()),
                None => break,
            };
            if !(if s.is_empty() { is_id_start(c) } else { is_id_part(c) }) {
                break;
            }
            s.push(c);
            self.pos = next;
        }
        if s.is_empty() {
            return self.fail(BAD_TOKEN);
        }
        Ok(atoms.intern(&s))
    }

    /// The part of an escape after `\u`: four digits, or braces.
    fn unicode_escape(&mut self) -> Option<u32> {
        if self.b(0) == b'{' {
            let end = self.src[self.pos..].find('}')?;
            let digits = &self.src[self.pos + 1..self.pos + end];
            if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            let digits = digits.trim_start_matches('0');
            let v = if digits.is_empty() { 0 } else { u32::from_str_radix(digits, 16).ok()? };
            self.pos += end + 1;
            return (v <= 0x10ffff).then_some(v);
        }
        self.hex(4)
    }

    fn hex(&mut self, n: usize) -> Option<u32> {
        let mut v = 0;
        for i in 0..n {
            v = v * 16 + (self.b(i) as char).to_digit(16)?;
        }
        self.pos += n;
        Some(v)
    }

    /// Digits with single `_` separators between them.
    fn digits(&mut self, radix: u32, out: &mut String) -> LexResult<()> {
        let start = out.len();
        loop {
            let c = self.b(0) as char;
            if c.is_digit(radix) {
                out.push(c);
            } else if c == '_' {
                let before = self.src.as_bytes()[self.pos - 1];
                if out.len() == start || before == b'_' || !(self.b(1) as char).is_digit(radix) {
                    return self.fail("Numeric separators are not allowed here");
                }
            } else {
                return Ok(());
            }
            self.pos += 1;
        }
    }

    fn number(&mut self, atoms: &mut Atoms, odd: &mut bool) -> LexResult<Tok> {
        let (radix, prefix) = match (self.b(0), self.b(1) | 0x20) {
            (b'0', b'x') => (16, "0x"),
            (b'0', b'o') => (8, "0o"),
            (b'0', b'b') => (2, "0b"),
            _ => (10, ""),
        };
        let mut s = String::new();
        let value;
        if radix != 10 {
            self.pos += 2;
            self.digits(radix, &mut s)?;
            if s.is_empty() {
                return self.fail(BAD_TOKEN);
            }
            value = parse_radix(&s, radix);
        } else if self.b(0) == b'0' && (self.b(1).is_ascii_digit() || self.b(1) == b'_') {
            // Legacy octal such as `017`, or decimal such as `089`.
            *odd = true;
            while self.b(0).is_ascii_digit() {
                s.push(self.b(0) as char);
                self.pos += 1;
            }
            if s.bytes().all(|c| c < b'8') {
                value = parse_radix(&s, 8);
            } else {
                self.fraction(&mut s)?;
                value = s.parse().unwrap_or(f64::NAN);
            }
            self.after_number()?;
            return Ok(Tok::Num(value));
        } else {
            self.digits(10, &mut s)?;
            if self.b(0) != b'n' {
                let whole = s.len();
                self.fraction(&mut s)?;
                if self.b(0) == b'n' && s.len() != whole {
                    return self.fail(BAD_TOKEN);
                }
            }
            value = s.parse().unwrap_or(f64::NAN);
        }
        let big = self.b(0) == b'n';
        if big {
            self.pos += 1;
        }
        self.after_number()?;
        Ok(if big { Tok::BigInt(atoms.intern(&format!("{prefix}{s}"))) } else { Tok::Num(value) })
    }

    fn fraction(&mut self, s: &mut String) -> LexResult<()> {
        if self.b(0) == b'.' {
            self.pos += 1;
            s.push('.');
            self.digits(10, s)?;
        }
        if self.b(0) | 0x20 == b'e' {
            self.pos += 1;
            s.push('e');
            if matches!(self.b(0), b'+' | b'-') {
                s.push(self.b(0) as char);
                self.pos += 1;
            }
            let n = s.len();
            self.digits(10, s)?;
            if s.len() == n {
                return self.fail(BAD_TOKEN);
            }
        }
        Ok(())
    }

    fn after_number(&self) -> LexResult<()> {
        match self.ch() {
            Some(c) if is_id_start(c) || c.is_ascii_digit() || c == '\\' => self.fail(BAD_TOKEN),
            _ => Ok(()),
        }
    }

    fn string(&mut self, quote: u8, atoms: &mut Atoms, odd: &mut bool) -> LexResult<Tok> {
        self.pos += 1;
        let start = self.pos;
        // Most strings hold no escapes.
        loop {
            let c = self.b(0);
            if c == quote {
                let a = atoms.intern(&self.src[start..self.pos]);
                self.pos += 1;
                return Ok(Tok::Str(a));
            }
            if c == b'\\' || c == b'\n' || c == b'\r' || c == 0 {
                break;
            }
            self.pos += 1;
        }
        let mut out = StrBuf::new();
        out.push_str(&self.src[start..self.pos]);
        loop {
            let Some(c) = self.ch() else { return self.fail(BAD_TOKEN) };
            match c {
                '\n' | '\r' => return self.fail(BAD_TOKEN),
                '\\' => {
                    self.pos += 1;
                    if self.escape(&mut out, odd).is_none() {
                        return self.fail("Invalid escape sequence");
                    }
                }
                c if c as u32 == quote as u32 => {
                    self.pos += 1;
                    return Ok(Tok::Str(atoms.add(out.finish())));
                }
                c => {
                    out.push_code_point(c as u32);
                    self.pos += c.len_utf8();
                }
            }
        }
    }

    /// The part of an escape after the backslash. Sets `odd` for octal forms.
    fn escape(&mut self, out: &mut StrBuf, odd: &mut bool) -> Option<()> {
        let c = self.ch()?;
        self.pos += c.len_utf8();
        let u = match c {
            'n' => 10,
            't' => 9,
            'r' => 13,
            'b' => 8,
            'v' => 11,
            'f' => 12,
            '\r' => {
                if self.b(0) == b'\n' {
                    self.pos += 1;
                }
                return Some(());
            }
            '\n' | '\u{2028}' | '\u{2029}' => return Some(()),
            'x' => self.hex(2)?,
            'u' => self.unicode_escape()?,
            '0'..='7' => {
                let mut v = c as u32 - 48;
                if c != '0' || self.b(0).is_ascii_digit() {
                    *odd = true;
                }
                for _ in 0..if c <= '3' { 2 } else { 1 } {
                    match self.b(0) {
                        d @ b'0'..=b'7' => v = v * 8 + (d - b'0') as u32,
                        _ => break,
                    }
                    self.pos += 1;
                }
                v
            }
            '8' | '9' => {
                *odd = true;
                c as u32
            }
            c => c as u32,
        };
        out.push_code_point(u);
        Some(())
    }

    /// Reads template text, starting after the opening backquote or the `}`
    /// that ends a substitution.
    pub fn template(&mut self, atoms: &mut Atoms) -> LexResult<Tok> {
        let (mut cooked, mut raw) = (Some(StrBuf::new()), StrBuf::new());
        loop {
            let Some(c) = self.ch() else { return self.fail("Unterminated template literal") };
            let start = self.pos;
            self.pos += c.len_utf8();
            match c {
                '`' => break,
                '$' if self.b(0) == b'{' => {
                    self.pos += 1;
                    let cooked = cooked.map(|c| atoms.add(c.finish()));
                    return Ok(Tok::Template { cooked, raw: atoms.add(raw.finish()), tail: false });
                }
                '\\' => {
                    let mut octal = false;
                    let mut text = StrBuf::new();
                    let ok = self.escape(&mut text, &mut octal).is_some() && !octal;
                    if let (Some(c), true) = (&mut cooked, ok) {
                        c.push_js(&text.finish());
                    } else if !ok {
                        cooked = None;
                        // Continue right after the escaped character.
                        self.pos = start + 1;
                        self.pos += self.ch().map_or(0, char::len_utf8);
                    }
                    let text = self.src[start..self.pos].replace("\r\n", "\n").replace('\r', "\n");
                    raw.push_str(&text);
                }
                mut c => {
                    if c == '\r' {
                        c = '\n';
                        if self.b(0) == b'\n' {
                            self.pos += 1;
                        }
                    }
                    raw.push_code_point(c as u32);
                    if let Some(k) = &mut cooked {
                        k.push_code_point(c as u32);
                    }
                }
            }
        }
        let cooked = cooked.map(|c| atoms.add(c.finish()));
        Ok(Tok::Template { cooked, raw: atoms.add(raw.finish()), tail: true })
    }

    /// Reads a regular expression whose opening `/` is at `start`.
    pub fn regex(&mut self, start: u32, atoms: &mut Atoms) -> LexResult<Tok> {
        const UNFINISHED: &str = "Invalid regular expression: missing /";
        self.pos = start as usize + 1;
        let body_start = self.pos;
        let mut class = false;
        loop {
            let c = match self.ch() {
                Some(c) if !is_line_end(c) => c,
                _ => return self.fail(UNFINISHED),
            };
            match c {
                '\\' => {
                    self.pos += 1;
                    if self.ch().is_none_or(is_line_end) {
                        return self.fail(UNFINISHED);
                    }
                }
                '[' => class = true,
                ']' => class = false,
                '/' if !class => break,
                _ => {}
            }
            self.pos += self.ch().map_or(0, char::len_utf8);
        }
        let body = atoms.intern(&self.src[body_start..self.pos]);
        self.pos += 1;
        let flags_start = self.pos;
        while let Some(c) = self.ch().filter(|&c| is_id_part(c)) {
            self.pos += c.len_utf8();
        }
        if self.b(0) == b'\\' {
            return self.fail("Invalid regular expression flags");
        }
        Ok(Tok::Regex { body, flags: atoms.intern(&self.src[flags_start..self.pos]) })
    }

    #[rustfmt::skip]
    fn punct(&mut self) -> LexResult<P> {
        use P::*;
        let b = [self.b(0), self.b(1), self.b(2), self.b(3)];
        let (p, n) = match &b {
            b">>>=" => (UShrAssign, 4),
            [b'.', b'.', b'.', _] => (Ellipsis, 3),
            [b'=', b'=', b'=', _] => (StrictEq, 3),
            [b'!', b'=', b'=', _] => (StrictNe, 3),
            [b'*', b'*', b'=', _] => (ExpAssign, 3),
            [b'<', b'<', b'=', _] => (ShlAssign, 3),
            [b'>', b'>', b'=', _] => (ShrAssign, 3),
            [b'>', b'>', b'>', _] => (UShr, 3),
            [b'&', b'&', b'=', _] => (AndAndAssign, 3),
            [b'|', b'|', b'=', _] => (OrOrAssign, 3),
            [b'?', b'?', b'=', _] => (NullishAssign, 3),
            [b'=', b'>', ..] => (Arrow, 2),
            [b'=', b'=', ..] => (Eq, 2),
            [b'!', b'=', ..] => (Ne, 2),
            [b'<', b'=', ..] => (Le, 2),
            [b'>', b'=', ..] => (Ge, 2),
            [b'<', b'<', ..] => (Shl, 2),
            [b'>', b'>', ..] => (Shr, 2),
            [b'&', b'&', ..] => (AndAnd, 2),
            [b'|', b'|', ..] => (OrOr, 2),
            [b'?', b'?', ..] => (Nullish, 2),
            [b'?', b'.', d, _] if !d.is_ascii_digit() => (QuestionDot, 2),
            [b'+', b'+', ..] => (Inc, 2),
            [b'-', b'-', ..] => (Dec, 2),
            [b'*', b'*', ..] => (Exp, 2),
            [b'+', b'=', ..] => (AddAssign, 2),
            [b'-', b'=', ..] => (SubAssign, 2),
            [b'*', b'=', ..] => (MulAssign, 2),
            [b'/', b'=', ..] => (DivAssign, 2),
            [b'%', b'=', ..] => (ModAssign, 2),
            [b'&', b'=', ..] => (AndAssign, 2),
            [b'|', b'=', ..] => (OrAssign, 2),
            [b'^', b'=', ..] => (XorAssign, 2),
            [c, ..] => {
                let p = match c {
                    b'{' => LBrace, b'}' => RBrace, b'(' => LParen, b')' => RParen, b'[' => LBracket,
                    b']' => RBracket, b';' => Semi, b',' => Comma, b':' => Colon, b'?' => Question, b'.' => Dot,
                    b'=' => Assign, b'~' => Tilde, b'!' => Not, b'+' => Add, b'-' => Sub, b'*' => Mul, b'/' => Div,
                    b'%' => Mod, b'&' => And, b'|' => Or, b'^' => Xor, b'<' => Lt, b'>' => Gt,
                    _ => return self.fail(BAD_TOKEN),
                };
                (p, 1)
            }
        };
        self.pos += n;
        Ok(p)
    }
}

/// The value of digits in a power-of-two radix, correctly rounded.
pub fn parse_radix(s: &str, radix: u32) -> f64 {
    if !radix.is_power_of_two() {
        return s.chars().fold(0.0, |n, c| n * radix as f64 + c.to_digit(radix).unwrap_or(0) as f64);
    }
    let bits = radix.trailing_zeros();
    let mut m: u64 = 0;
    let mut dropped = 0u32;
    let mut sticky = false;
    for c in s.chars() {
        let d = c.to_digit(radix).unwrap_or(0) as u64;
        for k in (0..bits).rev() {
            let bit = d >> k & 1;
            if m >> 63 == 1 {
                dropped += 1;
                sticky |= bit == 1;
            } else {
                m = m << 1 | bit;
            }
        }
    }
    if sticky {
        m |= 1;
    }
    (m as f64) * 2f64.powi(dropped.min(2000) as i32)
}

/// How an unexpected token is reported.
pub fn describe(t: &Token, atoms: &Atoms, src: &str) -> String {
    match &t.t {
        Tok::Eof => "Unexpected end of input".into(),
        Tok::Str(_) => "Unexpected string".into(),
        Tok::Num(_) | Tok::BigInt(_) => "Unexpected number".into(),
        Tok::Template { .. } => "Unexpected template string".into(),
        Tok::Ident(w) if w.is_strict_reserved() => "Unexpected strict mode reserved word".into(),
        Tok::Ident(w) if !w.is_reserved() || *w == a::ENUM => format!("Unexpected identifier '{}'", atoms.get(*w)),
        _ => format!("Unexpected token '{}'", &src[t.start as usize..t.end as usize]),
    }
}
