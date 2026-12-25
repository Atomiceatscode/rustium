//! The preprocessor of shaders (GLSL ES 1.00 and 3.00 §3.4): makes the text
//! of a page into tokens without comments, macros and directives.

use super::{fail, Options, Res};
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum K {
    Id,
    Int,
    Uint,
    Float,
    /// An operator or bracket.
    P,
    /// Something that is not allowed, which only matters if it is used.
    Bad,
    End,
}
#[derive(Clone, Debug)]
pub struct Tok {
    pub k: K,
    pub t: Rc<str>,
    pub line: u32,
    /// Whether there is room before it, which tells macros with arguments
    /// from those without.
    space: bool,
    /// The macros that it came from, which are not expanded again.
    hidden: Option<Rc<Vec<Rc<str>>>>,
}
impl Tok {
    pub fn is(&self, s: &str) -> bool {
        self.k == K::P && &*self.t == s
    }
    pub fn new(k: K, t: &str, line: u32) -> Tok {
        Tok { k, t: t.into(), line, space: true, hidden: None }
    }
}

/// What came out, and what the directives said.
pub struct Text {
    pub tokens: Vec<Tok>,
    pub three: bool,
    /// Extensions that are switched on.
    pub on: Vec<String>,
    pub all_invariant: bool,
}

#[derive(Clone)]
struct Macro {
    params: Option<Vec<Rc<str>>>,
    body: Vec<Tok>,
    own: bool,
}

/// Comments as spaces, with the ends of lines kept.
fn without_comments(s: &str) -> Res<String> {
    let s = s.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    let (mut line, mut owed) = (1, 0);
    while let Some(c) = it.next() {
        match (c, it.peek()) {
            ('\\', Some('\n')) => {
                it.next();
                (line, owed) = (line + 1, owed + 1);
            }
            ('/', Some('/')) => {
                while let Some(&c) = it.peek() {
                    if c == '\\' {
                        it.next();
                        if it.peek() == Some(&'\n') {
                            it.next();
                            (line, owed) = (line + 1, owed + 1);
                        }
                        continue;
                    }
                    if c == '\n' {
                        break;
                    }
                    it.next();
                }
            }
            ('/', Some('*')) => {
                it.next();
                out.push(' ');
                let (mut last, mut closed) = (' ', false);
                for c in it.by_ref() {
                    if last == '*' && c == '/' {
                        closed = true;
                        break;
                    }
                    if c == '\n' {
                        // A directive goes on after a comment with lines.
                        (line, owed) = (line + 1, owed + 1);
                    }
                    last = c;
                }
                if !closed {
                    return fail(line, "EOF", "unexpected end of file found in comment");
                }
            }
            ('\n', _) => {
                line += 1;
                (0..=std::mem::take(&mut owed)).for_each(|_| out.push('\n'));
            }
            _ => out.push(c),
        }
    }
    Ok(out)
}

const LONG: [&str; 14] = ["<<=", ">>=", "++", "--", "<=", ">=", "==", "!=", "&&", "||", "^^", "<<", ">>", "+="];
const PAIRS: [&str; 9] = ["-=", "*=", "/=", "%=", "&=", "|=", "^=", "##", ""];

fn scan(s: &str, line: u32) -> Vec<Tok> {
    let b = s.as_bytes();
    let (mut i, mut out, mut space) = (0, Vec::new(), true);
    while i < b.len() {
        let c = b[i];
        if matches!(c, b' ' | 9..=13) {
            (i, space) = (i + 1, true);
            continue;
        }
        let from = i;
        let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
        let k = if c.is_ascii_digit() || c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
            let hex = c == b'0' && b.get(i + 1).is_some_and(|c| c | 32 == b'x');
            let mut float = false;
            while i < b.len() && (word(b[i]) || b[i] == b'.') {
                float |= b[i] == b'.' || !hex && b[i] | 32 == b'e';
                i += 1;
                if !hex && b[i - 1] | 32 == b'e' && b.get(i).is_some_and(|c| matches!(c, b'+' | b'-')) {
                    i += 1;
                }
            }
            float |= !hex && s[from..i].ends_with(['f', 'F']);
            if float { K::Float } else if s[from..i].ends_with(['u', 'U']) { K::Uint } else { K::Int }
        } else if word(c) {
            while i < b.len() && word(b[i]) {
                i += 1;
            }
            K::Id
        } else if !c.is_ascii() || matches!(c, b'"' | b'$' | b'`' | b'@' | b'\\' | b'\'') || c < 32 || c == 127 {
            i += s[i..].chars().next().map_or(1, char::len_utf8);
            K::Bad
        } else {
            let long = LONG.iter().chain(&PAIRS).find(|p| !p.is_empty() && s[i..].starts_with(**p));
            i += long.map_or(1, |p| p.len());
            K::P
        };
        out.push(Tok { k, t: s[from..i].into(), line, space, hidden: None });
        space = false;
    }
    out
}

pub fn int_value(t: &str) -> Option<u32> {
    let t = t.trim_end_matches(['u', 'U']);
    let v = if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(h, 16)
    } else if t.len() > 1 && t.starts_with('0') {
        u64::from_str_radix(t, 8)
    } else {
        t.parse()
    };
    v.ok().and_then(|v| v.try_into().ok())
}

struct Pre<'a> {
    o: &'a Options<'a>,
    macros: HashMap<Rc<str>, Macro>,
    three: bool,
    on: Vec<String>,
}

impl Pre<'_> {
    fn expand(&self, l: Vec<Tok>) -> Res<Vec<Tok>> {
        // Works from a stack whose last item comes next.
        let mut stack = l;
        stack.reverse();
        let mut out: Vec<Tok> = Vec::new();
        let mut steps = 0;
        while let Some(t) = stack.pop() {
            if t.k != K::Id {
                out.push(t);
                continue;
            }
            if &*t.t == "__LINE__" {
                out.push(Tok { k: K::Int, t: t.line.to_string().into(), ..t });
                continue;
            }
            let hidden = t.hidden.as_ref().is_some_and(|h| h.contains(&t.t));
            let Some(m) = self.macros.get(&t.t).filter(|_| !hidden) else {
                out.push(t);
                continue;
            };
            steps += 1;
            if steps > 1 << 20 || stack.len() > 1 << 23 {
                return fail(t.line, &t.t, "macro expansion is too long");
            }
            let mut hide = t.hidden.as_ref().map_or_else(Vec::new, |h| h.to_vec());
            hide.push(t.t.clone());
            let hide = Rc::new(hide);
            let mark = |x: &Tok| {
                let mut h = hide.clone();
                if let Some(old) = &x.hidden {
                    h = Rc::new(h.iter().chain(old.iter()).cloned().collect());
                }
                Tok { line: t.line, hidden: Some(h), ..x.clone() }
            };
            let Some(params) = &m.params else {
                stack.extend(m.body.iter().rev().map(mark));
                continue;
            };
            if stack.last().is_none_or(|n| !n.is("(")) {
                out.push(t);
                continue;
            }
            stack.pop();
            let (mut args, mut depth) = (vec![Vec::new()], 0);
            loop {
                let Some(n) = stack.pop() else { return fail(t.line, &t.t, "unterminated macro invocation") };
                match &*n.t {
                    ")" if depth == 0 => break,
                    "," if depth == 0 => {
                        args.push(Vec::new());
                        continue;
                    }
                    "(" => depth += 1,
                    ")" => depth -= 1,
                    _ => {}
                }
                args.last_mut().expect("there is one").push(n);
            }
            if params.is_empty() && args.len() == 1 && args[0].is_empty() {
                args.clear();
            }
            if args.len() != params.len() {
                return fail(t.line, &t.t, if args.len() < params.len() { "not enough arguments for macro" } else { "too many arguments for macro" });
            }
            let args = args.into_iter().map(|a| self.expand(a)).collect::<Res<Vec<_>>>()?;
            let mut body = Vec::new();
            for x in &m.body {
                match params.iter().position(|p| x.k == K::Id && *p == x.t) {
                    Some(i) => body.extend(args[i].iter().map(mark)),
                    None => body.push(mark(x)),
                }
            }
            stack.extend(body.into_iter().rev());
        }
        Ok(out)
    }

    fn define(&mut self, l: &[Tok], line: u32) -> Res<()> {
        let Some(name) = l.first().filter(|t| t.k == K::Id) else { return fail(line, "define", "macro name missing") };
        if name.t.starts_with("GL_") || name.t.starts_with("gl_") || matches!(&*name.t, "defined" | "__LINE__" | "__FILE__" | "__VERSION__") {
            return fail(line, &name.t, "macro name is reserved");
        }
        if name.t.contains("webgl_") && (name.t.starts_with("webgl_") || name.t.starts_with("_webgl_")) {
            return fail(line, &name.t, "macro name is reserved");
        }
        self.long(name)?;
        l.iter().filter(|t| t.k == K::Id).try_for_each(|t| self.long(t))?;
        if let Some(b) = l.iter().find(|t| t.k == K::Bad || t.is("##")) {
            return fail(line, &b.t, "invalid character");
        }
        let mut m = Macro { params: None, body: Vec::new(), own: false };
        let mut rest = &l[1..];
        if let Some(true) = rest.first().map(|t| t.is("(") && !t.space) {
            let Some(end) = rest.iter().position(|t| t.is(")")) else { return fail(line, &name.t, "macro parameters are not closed") };
            let inside = &rest[1..end];
            let mut params: Vec<Rc<str>> = Vec::new();
            for (i, t) in inside.iter().enumerate() {
                let fine = if i % 2 == 0 { t.k == K::Id && !params.contains(&t.t) } else { t.is(",") };
                if !fine {
                    return fail(line, &t.t, "bad macro parameter");
                }
                if i % 2 == 0 {
                    params.push(t.t.clone());
                }
            }
            if !inside.is_empty() && inside.len() % 2 == 0 {
                return fail(line, &name.t, "macro parameter missing");
            }
            m.params = Some(params);
            rest = &rest[end + 1..];
        }
        m.body = rest.to_vec();
        if let Some(f) = m.body.first_mut() {
            f.space = true;
        }
        if let Some(old) = self.macros.get(&name.t) {
            let same = !old.own && old.params == m.params && old.body.len() == m.body.len() && old.body.iter().zip(&m.body).all(|(a, b)| a.t == b.t && a.space == b.space);
            if !same {
                return fail(line, &name.t, "macro redefined");
            }
        }
        self.macros.insert(name.t.clone(), m);
        Ok(())
    }
    fn long(&self, t: &Tok) -> Res<()> {
        if t.t.len() > if self.o.two { 1024 } else { 256 } {
            return fail(t.line, &t.t[..32], "identifier is too long");
        }
        Ok(())
    }

    /// Whether the condition of `#if` or `#elif` holds.
    fn condition(&self, l: &[Tok], line: u32) -> Res<bool> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < l.len() {
            let t = &l[i];
            i += 1;
            if t.k != K::Id || &*t.t != "defined" {
                out.push(t.clone());
                continue;
            }
            let bracket = l.get(i).is_some_and(|t| t.is("("));
            i += bracket as usize;
            let Some(name) = l.get(i).filter(|t| t.k == K::Id) else { return fail(line, "defined", "macro name missing") };
            i += 1;
            if bracket {
                if !l.get(i).is_some_and(|t| t.is(")")) {
                    return fail(line, "defined", "missing )");
                }
                i += 1;
            }
            let there = self.macros.contains_key(&name.t) || matches!(&*name.t, "__LINE__");
            out.push(Tok::new(K::Int, if there { "1" } else { "0" }, line));
        }
        let l = self.expand(out)?;
        if l.is_empty() {
            return fail(line, "if", "expression missing");
        }
        let mut e = Eval { l: &l, at: 0, line };
        let v = e.binary(0, true)?;
        if e.at < l.len() {
            return fail(line, &l[e.at].t, "unexpected token after the expression");
        }
        Ok(v != 0)
    }

    fn extension(&mut self, l: &[Tok], line: u32) -> Res<()> {
        let [name, colon, how] = l else { return fail(line, "extension", "extension directive is not correct") };
        if name.k != K::Id || !colon.is(":") || how.k != K::Id {
            return fail(line, "extension", "extension directive is not correct");
        }
        let on = match &*how.t {
            "require" | "enable" | "warn" => true,
            "disable" => false,
            _ => return fail(line, &how.t, "behavior invalid"),
        };
        if &*name.t == "all" {
            return if matches!(&*how.t, "warn" | "disable") {
                if &*how.t == "disable" {
                    self.on.clear();
                }
                Ok(())
            } else {
                fail(line, "all", "extension cannot have 'require' or 'enable' behavior")
            };
        }
        if (self.o.allows)(&name.t, self.three) {
            self.on.retain(|n| **n != *name.t);
            if on {
                self.on.push(name.t.to_string());
            }
        } else if &*how.t == "require" {
            return fail(line, &name.t, "extension is not supported");
        }
        Ok(())
    }
}

/// Whole numbers and their operators in `#if`.
struct Eval<'a> {
    l: &'a [Tok],
    at: usize,
    line: u32,
}
impl Eval<'_> {
    fn unary(&mut self, live: bool) -> Res<i64> {
        let Some(t) = self.l.get(self.at) else { return fail(self.line, "if", "expression is not complete") };
        self.at += 1;
        match (t.k, &*t.t) {
            (K::Int, n) => int_value(n).map(|v| v as i32 as i64).map_or_else(|| fail(self.line, n, "integer overflow"), Ok),
            (K::P, "(") => {
                let v = self.binary(0, live)?;
                if !self.l.get(self.at).is_some_and(|t| t.is(")")) {
                    return fail(self.line, "if", "missing )");
                }
                self.at += 1;
                Ok(v)
            }
            (K::P, "-") => Ok(-self.unary(live)?),
            (K::P, "+") => self.unary(live),
            (K::P, "!") => Ok((self.unary(live)? == 0) as i64),
            (K::P, "~") => Ok(!self.unary(live)?),
            // What is not looked at may be undefined.
            (K::Id, _) if !live => Ok(0),
            _ => fail(self.line, &t.t, "unexpected token in the expression"),
        }
    }
    fn binary(&mut self, least: u8, live: bool) -> Res<i64> {
        let mut a = self.unary(live)?;
        loop {
            let Some(op) = self.l.get(self.at).filter(|t| t.k == K::P) else { return Ok(a) };
            let level = match &*op.t {
                "||" => 1,
                "&&" => 2,
                "|" => 3,
                "^" => 4,
                "&" => 5,
                "==" | "!=" => 6,
                "<" | ">" | "<=" | ">=" => 7,
                "<<" | ">>" => 8,
                "+" | "-" => 9,
                "*" | "/" | "%" => 10,
                _ => return Ok(a),
            };
            if level <= least {
                return Ok(a);
            }
            self.at += 1;
            let live = live && !(&*op.t == "||" && a != 0 || &*op.t == "&&" && a == 0);
            let b = self.binary(level, live)?;
            a = match &*op.t {
                "||" => (a != 0 || b != 0) as i64,
                "&&" => (a != 0 && b != 0) as i64,
                "|" => a | b,
                "^" => a ^ b,
                "&" => a & b,
                "==" => (a == b) as i64,
                "!=" => (a != b) as i64,
                "<" => (a < b) as i64,
                ">" => (a > b) as i64,
                "<=" => (a <= b) as i64,
                ">=" => (a >= b) as i64,
                "<<" | ">>" if live && !(0..32).contains(&b) => return fail(self.line, &op.t, "shift is out of range"),
                "<<" => ((a as i32) << (b & 31)) as i64,
                ">>" => a >> (b & 31),
                "+" => a.wrapping_add(b),
                "-" => a.wrapping_sub(b),
                "*" => a.wrapping_mul(b),
                _ if b == 0 && live => return fail(self.line, &op.t, "division by zero"),
                _ if b == 0 => 0,
                "/" => a / b,
                _ => a % b,
            };
        }
    }
}

/// A block of `#if`: whether it is being read, whether one of its parts
/// was, whether `#else` came, and its line.
struct Block(bool, bool, bool, u32);

pub fn preprocess(source: &str, o: &Options) -> Res<Text> {
    // The version comes before anything else, so it is found first.
    let three = source.trim_start_matches([' ', '\t']).starts_with('#') && {
        let l = scan(source.lines().next().unwrap_or(""), 1);
        l.get(1).is_some_and(|t| &*t.t == "version") && l.get(2).is_some_and(|t| &*t.t == "300")
    };
    let text = without_comments(source)?;
    let mut p = Pre { o, macros: HashMap::new(), three, on: Vec::new() };
    let mut own = |name: &str, v: &str| {
        p.macros.insert(name.into(), Macro { params: None, body: vec![Tok::new(K::Int, v, 0)], own: true });
    };
    own("GL_ES", "1");
    own("GL_FRAGMENT_PRECISION_HIGH", "1");
    own("__VERSION__", if three { "300" } else { "100" });
    own("__FILE__", "0");
    (o.extensions)(three).iter().for_each(|n| own(n, "1"));

    let mut out: Vec<Tok> = Vec::new();
    let mut wait: Vec<Tok> = Vec::new();
    let mut blocks: Vec<Block> = Vec::new();
    let (mut begun, mut invariant, mut shift) = (false, false, 0i64);
    for (i, raw) in text.split('\n').enumerate() {
        let line = (i as i64 + 1 + shift).max(0) as u32;
        let mut l = scan(raw, line);
        let live = blocks.iter().all(|b| b.0);
        if !l.first().is_some_and(|t| t.is("#")) {
            if live && !l.is_empty() {
                begun = true;
                wait.append(&mut l);
            }
            continue;
        }
        let first = !std::mem::replace(&mut begun, true);
        let Some(d) = l.get(1).cloned() else { continue };
        let rest = &l[2..];
        match &*d.t {
            "ifdef" | "ifndef" | "if" => {
                let is = live && match &*d.t {
                    "if" => {
                        out.extend(p.expand(std::mem::take(&mut wait))?);
                        p.condition(rest, line)?
                    }
                    how => {
                        let [name] = rest else { return fail(line, how, "macro name missing or followed by something") };
                        if name.k != K::Id {
                            return fail(line, &name.t, "macro name missing");
                        }
                        (p.macros.contains_key(&name.t) || &*name.t == "__LINE__") == (how == "ifdef")
                    }
                };
                blocks.push(Block(is, is || !live, false, line));
            }
            "elif" | "else" | "endif" => {
                let outer = blocks[..blocks.len().saturating_sub(1)].iter().all(|b| b.0);
                let Some(b) = blocks.last_mut() else { return fail(line, &d.t, "unexpected directive found without a matching #if") };
                if &*d.t == "endif" {
                    if outer && !rest.is_empty() {
                        return fail(line, "endif", "unexpected token after the directive");
                    }
                    blocks.pop();
                    continue;
                }
                if b.2 {
                    return fail(line, &d.t, "unexpected directive found after #else");
                }
                if &*d.t == "else" {
                    if outer && !rest.is_empty() {
                        return fail(line, "else", "unexpected token after the directive");
                    }
                    b.2 = true;
                    b.0 = !b.1;
                } else {
                    let look = outer && !b.1;
                    b.0 = false;
                    let is = look && p.condition(rest, line)?;
                    blocks.last_mut().expect("still there").0 = is;
                }
                let b = blocks.last_mut().expect("still there");
                b.1 |= b.0;
            }
            _ if !live => {}
            "define" => {
                out.extend(p.expand(std::mem::take(&mut wait))?);
                p.define(rest, line)?;
            }
            "undef" => {
                out.extend(p.expand(std::mem::take(&mut wait))?);
                let Some(name) = rest.first().filter(|t| t.k == K::Id) else { return fail(line, "undef", "macro name missing") };
                if p.macros.get(&name.t).is_some_and(|m| m.own) || &*name.t == "__LINE__" || name.t.starts_with("GL_") {
                    return fail(line, &name.t, "macro name is predefined");
                }
                if rest.len() > 1 {
                    return fail(line, "undef", "unexpected token after the directive");
                }
                p.macros.remove(&name.t);
            }
            "error" => {
                let t: Vec<&str> = rest.iter().map(|t| &*t.t).collect();
                return fail(line, "error", &t.join(" "));
            }
            "pragma" => {
                let t: String = rest.iter().map(|t| &*t.t).collect();
                if t == "STDGLinvariant(all)" {
                    if three && !o.vertex {
                        return fail(line, "invariant", "#pragma STDGL invariant(all) can not be used in fragment shader");
                    }
                    invariant = true;
                }
            }
            "extension" => {
                out.extend(p.expand(std::mem::take(&mut wait))?);
                if three && !out.is_empty() {
                    return fail(line, "extension", "extension directive must occur before any non-preprocessor tokens");
                }
                p.extension(rest, line)?;
            }
            "version" => {
                if !first {
                    return fail(line, "version", "#version directive must occur before anything else, except for comments and white space");
                }
                let t: Vec<&str> = rest.iter().map(|t| &*t.t).collect();
                match t[..] {
                    ["100"] => {}
                    ["300", "es"] if o.two && three => {}
                    ["300", "es"] if o.two => return fail(line, "version", "#version directive must occur on the first line of the shader"),
                    _ => return fail(line, t.first().unwrap_or(&"version"), "client/version number not supported"),
                }
            }
            "line" => {
                let l = p.expand(rest.to_vec())?;
                let fine = matches!(l.len(), 1 | 2) && l.iter().all(|t| t.k == K::Int);
                let Some(v) = l.first().filter(|_| fine).and_then(|t| int_value(&t.t)) else { return fail(line, "line", "invalid line directive") };
                // In both versions the number is that of the next line.
                shift = v as i64 - (i as i64 + 2);
            }
            _ if d.k == K::Bad => return fail(line, &d.t, "invalid character"),
            _ => return fail(line, &d.t, "invalid directive name"),
        }
    }
    if let Some(b) = blocks.last() {
        return fail(b.3, "if", "unterminated #if");
    }
    out.extend(p.expand(wait)?);
    for t in &out {
        match t.k {
            K::Bad => return fail(t.line, &t.t, "invalid character"),
            K::P if matches!(&*t.t, "#" | "##") => return fail(t.line, &t.t, "unexpected token"),
            K::Id => p.long(t)?,
            _ => {}
        }
    }
    Ok(Text { tokens: out, three, on: p.on, all_invariant: invariant })
}
