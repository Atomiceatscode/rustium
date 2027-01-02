//! Regular expressions (ECMA-262 §22.2): a parser, and a backtracking matcher
//! that runs compiled instructions.

use smallvec::SmallVec;
use crate::string::Str;
use regex_syntax::hir::{ClassUnicode, ClassUnicodeRange};
use std::cell::{OnceCell, RefCell};

/// Marks a capture group that took part in no match.
pub const NONE: usize = usize::MAX;
const MAX_REPEAT: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Flags {
    pub global: bool,
    pub ignore_case: bool,
    pub multiline: bool,
    pub dot_all: bool,
    pub unicode: bool,
    pub unicode_sets: bool,
    pub sticky: bool,
    pub indices: bool,
}

impl Flags {
    pub fn parse(s: &Str) -> Option<Flags> {
        let mut f = Flags::default();
        for u in s.units() {
            let flag = match u as u8 as char {
                _ if u > 127 => return None,
                'g' => &mut f.global,
                'i' => &mut f.ignore_case,
                'm' => &mut f.multiline,
                's' => &mut f.dot_all,
                'u' => &mut f.unicode,
                'v' => &mut f.unicode_sets,
                'y' => &mut f.sticky,
                'd' => &mut f.indices,
                _ => return None,
            };
            if std::mem::replace(flag, true) {
                return None;
            }
        }
        (!(f.unicode && f.unicode_sets)).then_some(f)
    }
    fn full_unicode(&self) -> bool {
        self.unicode || self.unicode_sets
    }
}

type Ranges = Vec<(u32, u32)>;

/// A set of code points, with a bitmap for the first 256.
#[derive(Debug, Clone, Default)]
struct Set {
    low: [u64; 4],
    ranges: Ranges,
}

impl Set {
    fn new(ranges: Ranges) -> Set {
        let mut low = [0; 4];
        for &(a, b) in &ranges {
            for c in a..=b.min(255) {
                low[c as usize / 64] |= 1 << (c % 64);
            }
        }
        Set { low, ranges }
    }
    #[inline]
    fn has(&self, c: u32) -> bool {
        if c < 256 {
            return self.low[c as usize / 64] >> (c % 64) & 1 == 1;
        }
        let i = self.ranges.partition_point(|r| r.1 < c);
        self.ranges.get(i).is_some_and(|r| r.0 <= c)
    }
}

fn normalize(mut r: Ranges) -> Ranges {
    r.sort_unstable();
    let mut out: Ranges = Vec::with_capacity(r.len());
    for (a, b) in r {
        match out.last_mut() {
            Some(l) if a <= l.1.saturating_add(1) => l.1 = l.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

fn invert(r: &Ranges) -> Ranges {
    let mut out = Vec::new();
    let mut next = 0;
    for &(a, b) in r {
        if a > next {
            out.push((next, a - 1));
        }
        next = b + 1;
    }
    if next <= 0x10ffff {
        out.push((next, 0x10ffff));
    }
    out
}

fn intersect(a: &Ranges, b: &Ranges) -> Ranges {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let (lo, hi) = (a[i].0.max(b[j].0), a[i].1.min(b[j].1));
        if lo <= hi {
            out.push((lo, hi));
        }
        if a[i].1 < b[j].1 {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

fn contains(r: &Ranges, c: u32) -> bool {
    r.iter().any(|&(a, b)| a <= c && c <= b)
}

/// `Canonicalize` without the `u` flag.
fn upper(c: u32) -> u32 {
    if c < 128 {
        return if (97..123).contains(&c) { c - 32 } else { c };
    }
    let Some(ch) = char::from_u32(c).filter(|_| c < 0x10000) else { return c };
    let mut u = ch.to_uppercase();
    match (u.next(), u.next()) {
        (Some(x), None) if x as u32 >= 128 && (x as u32) < 0x10000 => x as u32,
        _ => c,
    }
}

/// Adds everything that differs only in case.
fn fold(r: &Ranges, unicode: bool) -> Ranges {
    if r.iter().all(|r| r.1 < 128) && !unicode {
        let mut out = r.clone();
        for &(a, b) in r {
            for c in a..=b {
                if (c as u8).is_ascii_alphabetic() {
                    out.push((c ^ 32, c ^ 32));
                }
            }
        }
        // Some letters outside ASCII have uppercase forms of one unit there.
        return normalize(out);
    }
    // Pages use the same few classes in many expressions.
    thread_local!(static KNOWN: std::cell::RefCell<std::collections::HashMap<(Ranges, bool), Ranges>> = Default::default());
    let key = (r.clone(), unicode);
    if let Some(out) = KNOWN.with_borrow(|k| k.get(&key).cloned()) {
        return out;
    }
    let out = fold_all(r, unicode);
    KNOWN.with_borrow_mut(|k| {
        if k.len() >= 64 {
            k.clear();
        }
        k.insert(key, out.clone());
    });
    out
}
fn fold_all(r: &Ranges, unicode: bool) -> Ranges {
    let class = |r: &Ranges| {
        let mut c = ClassUnicode::empty();
        for &(a, b) in r {
            // Surrogates have no case.
            for (a, b) in [(a, b.min(0xd7ff)), (a.max(0xe000), b)] {
                if let (true, Some(a), Some(b)) = (a <= b, char::from_u32(a), char::from_u32(b)) {
                    c.push(ClassUnicodeRange::new(a, b));
                }
            }
        }
        let _ = c.try_case_fold_simple();
        c.iter().map(|r| (r.start() as u32, r.end() as u32)).collect::<Ranges>()
    };
    let folded = class(r);
    let mut out = r.clone();
    if unicode {
        out.extend(folded);
        return normalize(out);
    }
    for (a, b) in intersect(&folded, &invert(&normalize(r.clone()))) {
        for c in a..=b {
            let same = class(&vec![(c, c)]);
            if same.iter().any(|&(x, y)| (x..=y).any(|e| contains(r, e) && upper(e) == upper(c))) {
                out.push((c, c));
            }
        }
    }
    normalize(out)
}

fn canonical(c: u32, unicode: bool) -> u32 {
    if c < 128 || !unicode {
        return if unicode && (65..91).contains(&c) { c + 32 } else if unicode { c } else { upper(c) };
    }
    fold(&vec![(c, c)], true).first().map_or(c, |r| if (65..91).contains(&r.0) { r.0 + 32 } else { r.0 })
}

#[derive(Debug, Clone)]
enum Node {
    Empty,
    Set(Ranges),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Capture(Box<Node>, u32),
    Repeat { node: Box<Node>, min: u32, max: u32, greedy: bool, caps: (u32, u32) },
    LineStart(bool),
    LineEnd(bool),
    WordEdge { negate: bool, folded: bool },
    Look { node: Box<Node>, ahead: bool, negate: bool },
    Back { groups: Vec<u32>, ignore_case: bool },
    /// Named groups may be defined after the reference.
    BackName { name: String, ignore_case: bool },
}

#[derive(Debug)]
enum Inst {
    Char { c: u32, back: bool },
    Set { set: u32, back: bool },
    /// A loop over single characters that needs no other bookkeeping.
    Run { set: u32, min: u32, max: u32, greedy: bool, back: bool },
    /// Continues after this instruction, or at `other` if that fails.
    Try(u32),
    Jump(u32),
    Save(u32),
    LoopStart(u32),
    /// `out` is where the loop ends. The body follows.
    Loop { n: u32, min: u32, max: u32, greedy: bool, caps: (u32, u32), out: u32 },
    LoopEnd { n: u32, min: u32, head: u32 },
    LineStart(bool),
    LineEnd(bool),
    WordEdge { negate: bool, folded: bool },
    Look { negate: bool, end: u32 },
    Back { groups: Vec<u32>, ignore_case: bool, back: bool },
    Match,
}

pub struct Regex {
    pub flags: Flags,
    /// Number of groups, counting the whole match.
    pub groups: usize,
    /// Names with the groups that have them.
    pub names: Vec<(String, Vec<u32>)>,
    pattern: Str,
    /// Made when it is first looked for: pages have many that never are.
    program: OnceCell<Program>,
    stack: RefCell<Vec<Undo>>,
}
/// What is run to find matches.
struct Program {
    insts: Vec<Inst>,
    sets: Vec<Set>,
    loops: usize,
    /// Code points that a match can start with, if it cannot be empty.
    first: Option<Set>,
}

struct Parser<'a> {
    src: &'a [u32],
    pos: usize,
    flags: Flags,
    unicode: bool,
    groups: u32,
    total: u32,
    has_names: bool,
    /// Name, group and the alternatives around it as (disjunction, branch).
    names: Vec<(String, u32, Vec<(u32, u32)>)>,
    path: Vec<(u32, u32)>,
    disjunctions: u32,
    depth: u32,
}

type R<T> = Result<T, String>;

const DIGITS: [(u32, u32); 1] = [(48, 57)];
const WORD: [(u32, u32); 4] = [(48, 57), (65, 90), (95, 95), (97, 122)];
const SPACE: [(u32, u32); 10] = [
    (9, 13),
    (32, 32),
    (0xa0, 0xa0),
    (0x1680, 0x1680),
    (0x2000, 0x200a),
    (0x2028, 0x2029),
    (0x202f, 0x202f),
    (0x205f, 0x205f),
    (0x3000, 0x3000),
    (0xfeff, 0xfeff),
];
const NEWLINES: [(u32, u32); 3] = [(10, 10), (13, 13), (0x2028, 0x2029)];

/// Characters and, with the `v` flag, strings that a class matches.
#[derive(Default, Clone)]
struct ClassItems {
    chars: Ranges,
    strings: Vec<Vec<u32>>,
}

fn err<T>(m: &str) -> R<T> {
    Err(m.to_string())
}

fn property(name: &str, value: Option<&str>) -> Option<Ranges> {
    let valid = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_');
    if !valid(name) || !value.is_none_or(valid) {
        return None;
    }
    let query = match (name, value) {
        ("General_Category" | "gc", Some(v)) => format!(r"\p{{gc={v}}}"),
        ("Script" | "sc", Some(v)) => format!(r"\p{{sc={v}}}"),
        ("Script_Extensions" | "scx", Some(v)) => format!(r"\p{{scx={v}}}"),
        (_, Some(_)) => return None,
        ("Any", None) => return Some(vec![(0, 0x10ffff)]),
        ("ASCII", None) => return Some(vec![(0, 127)]),
        ("Assigned", None) => return property("Cn", None).map(|r| invert(&r)),
        (n, None) => {
            // Names are case-sensitive, and scripts need their prefix.
            let good_case = n.starts_with(|c: char| c.is_ascii_uppercase()) || matches!(n, "cntrl" | "digit" | "punct");
            if !good_case || n.bytes().all(|c| c.is_ascii_lowercase() && n.len() > 5) {
                return None;
            }
            format!(r"\p{{{n}}}")
        }
    };
    let hir = regex_syntax::parse(&query).ok()?;
    let regex_syntax::hir::HirKind::Class(regex_syntax::hir::Class::Unicode(c)) = hir.kind() else {
        // A class with one member is reduced to a literal.
        let regex_syntax::hir::HirKind::Literal(l) = hir.kind() else { return None };
        let c = std::str::from_utf8(&l.0).ok()?.chars().next()? as u32;
        return Some(vec![(c, c)]);
    };
    if value.is_none() {
        // A bare script name would be accepted by the library.
        let script = regex_syntax::parse(&format!(r"\p{{sc={name}}}")).is_ok();
        let category = regex_syntax::parse(&format!(r"\p{{gc={name}}}")).is_ok();
        if script && !category {
            return None;
        }
    }
    Some(c.iter().map(|r| (r.start() as u32, r.end() as u32)).collect())
}

impl Parser<'_> {
    fn peek(&self) -> Option<u32> {
        self.src.get(self.pos).copied()
    }
    fn is(&self, c: char) -> bool {
        self.peek() == Some(c as u32)
    }
    fn eat(&mut self, c: char) -> bool {
        let hit = self.is(c);
        self.pos += hit as usize;
        hit
    }
    fn starts(&self, s: &str) -> bool {
        s.chars().enumerate().all(|(i, c)| self.src.get(self.pos + i) == Some(&(c as u32)))
    }
    fn eat_str(&mut self, s: &str) -> bool {
        let hit = self.starts(s);
        if hit {
            self.pos += s.chars().count();
        }
        hit
    }

    fn set(&self, r: Ranges) -> Node {
        let r = normalize(r);
        Node::Set(if self.flags.ignore_case { fold(&r, self.unicode) } else { r })
    }

    fn disjunction(&mut self) -> R<Node> {
        self.depth += 1;
        if self.depth > 500 {
            return err("Regular expression too large");
        }
        let id = self.disjunctions;
        self.disjunctions += 1;
        let mut branches = Vec::new();
        loop {
            self.path.push((id, branches.len() as u32));
            let b = self.alternative();
            self.path.pop();
            branches.push(b?);
            if !self.eat('|') {
                break;
            }
        }
        self.depth -= 1;
        Ok(if branches.len() == 1 { branches.remove(0) } else { Node::Alt(branches) })
    }

    fn alternative(&mut self) -> R<Node> {
        let mut seq = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' as u32 || c == ')' as u32 {
                break;
            }
            let caps = self.groups;
            let (node, quantifiable) = self.term()?;
            let node = self.quantifier(node, quantifiable, caps)?;
            seq.push(node);
        }
        Ok(match seq.len() {
            0 => Node::Empty,
            1 => seq.remove(0),
            _ => Node::Seq(seq),
        })
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.pos;
        let mut n = 0u32;
        while let Some(d) = self.peek().and_then(char::from_u32).and_then(|c| c.to_digit(10)) {
            n = n.saturating_mul(10).saturating_add(d);
            self.pos += 1;
        }
        (self.pos > start).then_some(n)
    }

    /// `{n}`, `{n,}` or `{n,m}`; restores the position if it is none of them.
    fn braces(&mut self) -> Option<(u32, u32)> {
        let start = self.pos;
        self.pos += 1;
        let r = (|| {
            let min = self.number()?;
            let max = if self.eat(',') { if self.is('}') { MAX_REPEAT } else { self.number()? } } else { min };
            self.eat('}').then_some((min, max))
        })();
        if r.is_none() {
            self.pos = start;
        }
        r
    }

    fn quantifier(&mut self, node: Node, quantifiable: bool, first: u32) -> R<Node> {
        let (min, max) = match self.peek().and_then(char::from_u32) {
            Some('*') => (0, MAX_REPEAT),
            Some('+') => (1, MAX_REPEAT),
            Some('?') => (0, 1),
            Some('{') => match self.braces() {
                Some(r) => {
                    self.pos -= 1;
                    r
                }
                None if self.unicode => return err("Incomplete quantifier"),
                None => return Ok(node),
            },
            _ => return Ok(node),
        };
        self.pos += 1;
        if !quantifiable {
            return err("Nothing to repeat");
        }
        if min > max {
            return err("numbers out of order in {} quantifier");
        }
        let greedy = !self.eat('?');
        Ok(Node::Repeat { node: Box::new(node), min, max, greedy, caps: (first, self.groups) })
    }

    fn group_name(&mut self) -> R<String> {
        let mut name = String::new();
        loop {
            let Some(mut c) = self.peek() else { return err("Invalid capture group name") };
            self.pos += 1;
            if c == '>' as u32 {
                break;
            }
            if c == '\\' as u32 {
                if !self.eat('u') {
                    return err("Invalid Unicode escape");
                }
                c = match self.unicode_escape(true) {
                    Some(c) => c,
                    None => return err("Invalid Unicode escape"),
                };
            } else if (0xd800..0xdc00).contains(&c) {
                // Without the `u` flag the source is in code units.
                if let Some(low) = self.peek().filter(|l| (0xdc00..0xe000).contains(l)) {
                    c = 0x10000 + ((c - 0xd800) << 10) + (low - 0xdc00);
                    self.pos += 1;
                }
            }
            let ok = char::from_u32(c).filter(|&c| {
                if name.is_empty() {
                    crate::lexer::is_id_start(c)
                } else {
                    crate::lexer::is_id_part(c)
                }
            });
            match ok {
                Some(c) => name.push(c),
                None => return err("Invalid capture group name"),
            }
        }
        if name.is_empty() {
            return err("Invalid capture group name");
        }
        Ok(name)
    }

    /// Returns the node and whether a quantifier may follow.
    fn term(&mut self) -> R<(Node, bool)> {
        let c = self.src[self.pos];
        self.pos += 1;
        let node = match char::from_u32(c).unwrap_or('\0') {
            '^' => return Ok((Node::LineStart(self.flags.multiline), false)),
            '$' => return Ok((Node::LineEnd(self.flags.multiline), false)),
            '(' => return self.group(),
            '.' => Node::Set(if self.flags.dot_all { vec![(0, 0x10ffff)] } else { invert(&NEWLINES.to_vec()) }),
            '[' => self.class()?,
            '\\' => return self.escape(),
            '*' | '+' | '?' => return err("Nothing to repeat"),
            '{' => {
                self.pos -= 1;
                if self.unicode || self.braces().is_some() {
                    return err("Nothing to repeat");
                }
                self.pos += 1;
                self.set(vec![(c, c)])
            }
            ']' | '}' if self.unicode => return err("Lone quantifier brackets"),
            _ => self.set(vec![(c, c)]),
        };
        Ok((node, true))
    }

    fn group(&mut self) -> R<(Node, bool)> {
        if !self.eat('?') {
            self.groups += 1;
            return self.capture();
        }
        let look = [("=", true, false), ("!", true, true), ("<=", false, false), ("<!", false, true)];
        for (s, ahead, negate) in look {
            if self.eat_str(s) {
                let node = Box::new(self.disjunction()?);
                self.close()?;
                return Ok((Node::Look { node, ahead, negate }, ahead && !self.unicode));
            }
        }
        if self.eat('<') {
            let name = self.group_name()?;
            self.groups += 1;
            // The same name is allowed in alternatives that exclude each other.
            let clash = self.names.iter().any(|(n, _, path)| {
                *n == name && !path.iter().zip(&self.path).any(|(a, b)| a.0 == b.0 && a.1 != b.1)
            });
            if clash {
                return err("Duplicate capture group name");
            }
            self.names.push((name, self.groups, self.path.clone()));
            return self.capture();
        }
        // `(?:…)`, or `(?ims-ims:…)`.
        let outer = self.flags;
        let mut seen = String::new();
        let mut on = true;
        loop {
            let Some(c) = self.peek().and_then(char::from_u32) else { return err("Invalid group") };
            self.pos += 1;
            match c {
                ':' if on || seen.len() > 1 => break,
                '-' if on => on = false,
                'i' | 'm' | 's' if !seen.contains(c) => match c {
                    'i' => self.flags.ignore_case = on,
                    'm' => self.flags.multiline = on,
                    _ => self.flags.dot_all = on,
                },
                _ => return err("Invalid group"),
            }
            seen.push(c);
        }
        let node = self.disjunction()?;
        self.flags = outer;
        self.close()?;
        Ok((node, true))
    }

    fn capture(&mut self) -> R<(Node, bool)> {
        let n = self.groups;
        let node = self.disjunction()?;
        self.close()?;
        Ok((Node::Capture(Box::new(node), n), true))
    }

    fn close(&mut self) -> R<()> {
        if !self.eat(')') {
            return err("Unterminated group");
        }
        Ok(())
    }

    fn hex(&mut self, n: usize) -> Option<u32> {
        let mut v = 0;
        for i in 0..n {
            v = v * 16 + char::from_u32(*self.src.get(self.pos + i)?)?.to_digit(16)?;
        }
        self.pos += n;
        Some(v)
    }

    /// After `\u`. Braces and surrogate pairs need the `u` flag.
    fn unicode_escape(&mut self, unicode: bool) -> Option<u32> {
        let start = self.pos;
        if unicode && self.eat('{') {
            let mut v = 0u32;
            let from = self.pos;
            while let Some(d) = self.peek().and_then(char::from_u32).and_then(|c| c.to_digit(16)) {
                v = v.saturating_mul(16).saturating_add(d);
                self.pos += 1;
            }
            if self.pos > from && self.eat('}') && v <= 0x10ffff {
                return Some(v);
            }
            self.pos = start;
            return None;
        }
        let high = self.hex(4)?;
        if unicode && (0xd800..0xdc00).contains(&high) && self.starts("\\u") {
            let at = self.pos;
            self.pos += 2;
            if let Some(low) = self.hex(4).filter(|l| (0xdc00..0xe000).contains(l)) {
                return Some(0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00));
            }
            self.pos = at;
        }
        Some(high)
    }

    fn escape(&mut self) -> R<(Node, bool)> {
        let Some(c) = self.peek() else { return err("\\ at end of pattern") };
        let ch = char::from_u32(c).unwrap_or('\0');
        match ch {
            'A' | 'z' | 'Z' if self.unicode => {
                self.pos += 1;
                let edge = match ch {
                    'A' => Node::LineStart(false),
                    'z' => Node::LineEnd(false),
                    _ => {
                        let set = |c: u32| Node::Set(vec![(c, c)]);
                        let ends = vec![
                            Node::LineEnd(false),
                            Node::Seq(vec![Node::Set(NEWLINES.to_vec()), Node::LineEnd(false)]),
                            Node::Seq(vec![set(13), set(10), Node::LineEnd(false)]),
                        ];
                        Node::Look { node: Box::new(Node::Alt(ends)), ahead: true, negate: false }
                    }
                };
                return Ok((edge, false));
            }
            'b' | 'B' => {
                self.pos += 1;
                let folded = self.unicode && self.flags.ignore_case;
                return Ok((Node::WordEdge { negate: ch == 'B', folded }, false));
            }
            '1'..='9' => {
                let start = self.pos;
                let n = self.number().unwrap_or(0);
                if n <= self.total {
                    return Ok((Node::Back { groups: vec![n], ignore_case: self.flags.ignore_case }, true));
                }
                if self.unicode {
                    return err("Invalid escape");
                }
                self.pos = start;
            }
            'k' if self.unicode || self.has_names => {
                self.pos += 1;
                if !self.eat('<') {
                    return err("Invalid named reference");
                }
                let name = self.group_name().map_err(|_| "Invalid named reference".to_string())?;
                return Ok((Node::BackName { name, ignore_case: self.flags.ignore_case }, true));
            }
            _ => {}
        }
        if let Some(items) = self.class_escape()? {
            return Ok((self.items_node(items, false), true));
        }
        let c = self.char_escape(false)?;
        Ok((self.set(vec![(c, c)]), true))
    }

    fn word(&self) -> Ranges {
        let w = WORD.to_vec();
        if self.unicode && self.flags.ignore_case {
            return fold(&w, true);
        }
        w
    }

    /// `\d`, `\p{…}` and the like, at the position after the backslash.
    fn class_escape(&mut self) -> R<Option<ClassItems>> {
        let ch = self.peek().and_then(char::from_u32).unwrap_or('\0');
        let r = match ch {
            'd' => DIGITS.to_vec(),
            'D' => invert(&DIGITS.to_vec()),
            's' => SPACE.to_vec(),
            'S' => invert(&SPACE.to_vec()),
            'w' => self.word(),
            'W' => invert(&self.word()),
            'p' | 'P' if self.unicode => {
                self.pos += 1;
                if !self.eat('{') {
                    return err("Invalid property name");
                }
                let mut text = String::new();
                loop {
                    let Some(c) = self.peek().and_then(char::from_u32) else { return err("Invalid property name") };
                    self.pos += 1;
                    if c == '}' {
                        break;
                    }
                    text.push(c);
                }
                let (name, value) = match text.split_once('=') {
                    Some((n, v)) => (n, Some(v)),
                    None => (&*text, None),
                };
                let Some(r) = property(name, value) else { return err("Invalid property name") };
                self.pos -= 1;
                if ch == 'P' {
                    // Case matters before the complement is taken.
                    let r = if self.flags.unicode_sets && self.flags.ignore_case { fold(&r, true) } else { r };
                    invert(&normalize(r))
                } else {
                    r
                }
            }
            _ => return Ok(None),
        };
        self.pos += 1;
        Ok(Some(ClassItems { chars: r, strings: vec![] }))
    }

    /// An escape that stands for one character.
    fn char_escape(&mut self, in_class: bool) -> R<u32> {
        let Some(c) = self.peek() else { return err("\\ at end of pattern") };
        self.pos += 1;
        let ch = char::from_u32(c).unwrap_or('\0');
        Ok(match ch {
            't' => 9,
            'n' => 10,
            'v' => 11,
            'f' => 12,
            'r' => 13,
            'b' if in_class => 8,
            '-' if in_class && self.unicode => c,
            'c' => {
                let next = self.peek().and_then(char::from_u32).unwrap_or('\0');
                if next.is_ascii_alphabetic() || (in_class && !self.unicode && (next.is_ascii_digit() || next == '_')) {
                    self.pos += 1;
                    next as u32 % 32
                } else if self.unicode {
                    return err("Invalid unicode escape");
                } else {
                    self.pos -= 1;
                    '\\' as u32
                }
            }
            '0' if !self.peek().and_then(char::from_u32).is_some_and(|c| c.is_ascii_digit()) => 0,
            '0'..='7' if !self.unicode => {
                let mut v = c - 48;
                for _ in 0..if ch <= '3' { 2 } else { 1 } {
                    match self.peek().and_then(char::from_u32) {
                        Some(d @ '0'..='7') => v = v * 8 + d as u32 - 48,
                        _ => break,
                    }
                    self.pos += 1;
                }
                v
            }
            'x' => match self.hex(2) {
                Some(v) => v,
                None if self.unicode => return err("Invalid escape"),
                None => c,
            },
            'u' => match self.unicode_escape(self.unicode) {
                Some(v) => v,
                None if self.unicode => return err("Invalid Unicode escape"),
                None => c,
            },
            _ if self.unicode => {
                let syntax = "^$\\.*+?()[]{}|/".contains(ch) && c != 0;
                let sets = self.flags.unicode_sets && in_class && "&-!#%,:;<=>@`~".contains(ch);
                if !syntax && !sets {
                    return err("Invalid escape");
                }
                c
            }
            'k' if self.has_names => return err("Invalid escape"),
            _ => c,
        })
    }

    fn items_node(&self, items: ClassItems, negate: bool) -> Node {
        let mut r = normalize(items.chars);
        if self.flags.ignore_case {
            r = fold(&r, self.unicode);
        }
        if negate {
            r = invert(&r);
        }
        if items.strings.is_empty() {
            return Node::Set(r);
        }
        // Longer strings are tried first.
        let mut strings = items.strings;
        strings.sort_by_key(|s| std::cmp::Reverse(s.len()));
        strings.dedup();
        let mut out = Vec::new();
        let mut single = Some(Node::Set(r));
        for s in strings {
            if s.len() < 2 {
                out.extend(single.take());
            }
            out.push(Node::Seq(s.into_iter().map(|c| self.set(vec![(c, c)])).collect()));
        }
        out.extend(single);
        Node::Alt(out)
    }

    fn class(&mut self) -> R<Node> {
        let negate = self.eat('^');
        if self.flags.unicode_sets {
            let items = self.class_set()?;
            if negate && !items.strings.is_empty() {
                return err("Negated character class may contain strings");
            }
            return Ok(self.items_node(items, negate));
        }
        let mut out = ClassItems::default();
        loop {
            let Some(c) = self.peek() else { return err("Unterminated character class") };
            if c == ']' as u32 {
                self.pos += 1;
                return Ok(self.items_node(out, negate));
            }
            let a = self.class_atom(&mut out)?;
            if self.is('-') && self.src.get(self.pos + 1).is_some_and(|&c| c != ']' as u32) {
                self.pos += 1;
                let b = self.class_atom(&mut out)?;
                match (a, b) {
                    (Some(a), Some(b)) if a > b => return err("Range out of order in character class"),
                    (Some(a), Some(b)) => out.chars.push((a, b)),
                    _ if self.unicode => return err("Invalid character class"),
                    // `[\d-x]` takes the hyphen literally.
                    _ => out.chars.extend([a, b, Some('-' as u32)].into_iter().flatten().map(|c| (c, c))),
                }
            } else if let Some(a) = a {
                out.chars.push((a, a));
            }
        }
    }

    /// One character, or `None` for a class escape, which is added to `out`.
    fn class_atom(&mut self, out: &mut ClassItems) -> R<Option<u32>> {
        let c = self.src[self.pos];
        self.pos += 1;
        if c != '\\' as u32 {
            return Ok(Some(c));
        }
        if let Some(items) = self.class_escape()? {
            out.chars.extend(items.chars);
            return Ok(None);
        }
        self.char_escape(true).map(Some)
    }

    // ---- the `v` flag ---------------------------------------------------

    /// The contents of a class up to and including `]`.
    fn class_set(&mut self) -> R<ClassItems> {
        let mut out = ClassItems::default();
        let mut first = true;
        loop {
            if self.peek().is_none() {
                return err("Unterminated character class");
            }
            if self.eat(']') {
                out.chars = normalize(out.chars);
                return Ok(out);
            }
            let (item, single) = self.set_operand()?;
            if first && (self.starts("--") || self.starts("&&")) {
                let mut left = item;
                left.chars = self.folded(left.chars);
                let subtract = self.starts("--");
                while !self.eat(']') {
                    if !self.eat_str(if subtract { "--" } else { "&&" }) || self.is('&') {
                        return err("Invalid set operation in character class");
                    }
                    let (right, _) = self.set_operand()?;
                    let r = self.folded(right.chars);
                    if subtract {
                        left.chars = intersect(&left.chars, &invert(&r));
                        left.strings.retain(|s| !right.strings.contains(s));
                    } else {
                        left.chars = intersect(&left.chars, &r);
                        left.strings.retain(|s| right.strings.contains(s));
                    }
                }
                return Ok(left);
            }
            first = false;
            if self.starts("--") || self.starts("&&") {
                return err("Invalid set operation in character class");
            }
            match single {
                Some(a) if self.eat('-') => {
                    let (_, Some(b)) = self.set_operand()? else { return err("Invalid character class") };
                    if a > b {
                        return err("Range out of order in character class");
                    }
                    out.chars.push((a, b));
                }
                _ => {
                    out.chars.extend(item.chars);
                    out.strings.extend(item.strings);
                }
            }
        }
    }

    fn folded(&self, r: Ranges) -> Ranges {
        let r = normalize(r);
        if self.flags.ignore_case {
            fold(&r, true)
        } else {
            r
        }
    }

    fn set_operand(&mut self) -> R<(ClassItems, Option<u32>)> {
        if self.eat('[') {
            let negate = self.eat('^');
            let mut items = self.class_set()?;
            if negate {
                if !items.strings.is_empty() {
                    return err("Negated character class may contain strings");
                }
                items.chars = invert(&self.folded(items.chars));
            }
            return Ok((items, None));
        }
        let Some(c) = self.peek() else { return err("Unterminated character class") };
        if self.eat_str("\\q{") {
            let mut items = ClassItems::default();
            let mut cur = Vec::new();
            loop {
                let Some(c) = self.peek() else { return err("Invalid escape") };
                if c == '|' as u32 || c == '}' as u32 {
                    self.pos += 1;
                    match cur[..] {
                        [one] => items.chars.push((one, one)),
                        _ => items.strings.push(std::mem::take(&mut cur)),
                    }
                    cur.clear();
                    if c == '}' as u32 {
                        return Ok((items, None));
                    }
                    continue;
                }
                cur.push(self.set_char()?);
            }
        }
        if c == '\\' as u32 {
            self.pos += 1;
            if let Some(items) = self.class_escape()? {
                return Ok((items, None));
            }
            self.pos -= 1;
        }
        let c = self.set_char()?;
        Ok((ClassItems { chars: vec![(c, c)], strings: vec![] }, Some(c)))
    }

    fn set_char(&mut self) -> R<u32> {
        let c = self.src[self.pos];
        self.pos += 1;
        if c == '\\' as u32 {
            return self.char_escape(true);
        }
        let ch = char::from_u32(c).unwrap_or('\0');
        if "()[]{}/-|".contains(ch) {
            return err("Invalid character in character class");
        }
        if "&!#$%*+,.:;<=>?@^`~".contains(ch) && self.peek() == Some(c) {
            return err("Invalid set operation in character class");
        }
        Ok(c)
    }
}

/// Counts the capture groups ahead of parsing. Also tells if any are named.
fn count_groups(src: &[u32]) -> (u32, bool) {
    let at = |i: usize| src.get(i).and_then(|&c| char::from_u32(c)).unwrap_or('\0');
    let (mut n, mut named, mut class, mut i) = (0, false, false, 0);
    while i < src.len() {
        match at(i) {
            '\\' => i += 1,
            '[' => class = true,
            ']' => class = false,
            '(' if !class => {
                if at(i + 1) != '?' {
                    n += 1;
                } else if at(i + 2) == '<' && at(i + 3) != '=' && at(i + 3) != '!' {
                    n += 1;
                    named = true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    (n, named)
}

struct Compiler {
    insts: Vec<Inst>,
    sets: Vec<Set>,
    loops: u32,
    names: Vec<(String, Vec<u32>)>,
}

impl Compiler {
    fn emit(&mut self, i: Inst) -> usize {
        self.insts.push(i);
        self.insts.len() - 1
    }
    fn here(&self) -> u32 {
        self.insts.len() as u32
    }
    fn add_set(&mut self, r: Ranges) -> u32 {
        self.sets.push(Set::new(r));
        self.sets.len() as u32 - 1
    }

    fn node(&mut self, n: &Node, back: bool) -> R<()> {
        if self.insts.len() > 2_000_000 {
            return err("Regular expression too large");
        }
        match n {
            Node::Empty => {}
            Node::Set(r) => match r[..] {
                [(a, b)] if a == b => drop(self.emit(Inst::Char { c: a, back })),
                _ => {
                    let set = self.add_set(r.clone());
                    self.emit(Inst::Set { set, back });
                }
            },
            Node::Seq(l) if back => l.iter().rev().try_for_each(|n| self.node(n, back))?,
            Node::Seq(l) => l.iter().try_for_each(|n| self.node(n, back))?,
            Node::Alt(l) => {
                let mut done = Vec::new();
                for (i, n) in l.iter().enumerate() {
                    if i + 1 == l.len() {
                        self.node(n, back)?;
                        break;
                    }
                    let at = self.emit(Inst::Try(0));
                    self.node(n, back)?;
                    done.push(self.emit(Inst::Jump(0)));
                    self.insts[at] = Inst::Try(self.here());
                }
                for d in done {
                    self.insts[d] = Inst::Jump(self.here());
                }
            }
            Node::Capture(n, i) => {
                self.emit(Inst::Save(i * 2 + back as u32));
                self.node(n, back)?;
                self.emit(Inst::Save(i * 2 + !back as u32));
            }
            Node::Repeat { node, min, max, greedy, caps } => {
                let (min, max, greedy) = (*min, *max, *greedy);
                if max == 0 {
                    return Ok(());
                }
                if let Node::Set(r) = &**node {
                    let set = self.add_set(r.clone());
                    self.emit(Inst::Run { set, min, max, greedy, back });
                    return Ok(());
                }
                if min == 1 && max == 1 {
                    return self.node(node, back);
                }
                let n = self.loops;
                self.loops += 1;
                self.emit(Inst::LoopStart(n));
                let head = self.here();
                let at = self.emit(Inst::Jump(0));
                self.node(node, back)?;
                self.emit(Inst::LoopEnd { n, min, head });
                let out = self.here();
                self.insts[at] = Inst::Loop { n, min, max, greedy, caps: *caps, out };
            }
            Node::LineStart(m) => drop(self.emit(Inst::LineStart(*m))),
            Node::LineEnd(m) => drop(self.emit(Inst::LineEnd(*m))),
            Node::WordEdge { negate, folded } => drop(self.emit(Inst::WordEdge { negate: *negate, folded: *folded })),
            Node::Look { node, ahead, negate } => {
                let at = self.emit(Inst::Jump(0));
                self.node(node, !ahead)?;
                self.emit(Inst::Match);
                self.insts[at] = Inst::Look { negate: *negate, end: self.here() };
            }
            Node::Back { groups, ignore_case } => {
                self.emit(Inst::Back { groups: groups.clone(), ignore_case: *ignore_case, back });
            }
            Node::BackName { name, ignore_case } => {
                let Some((_, groups)) = self.names.iter().find(|n| n.0 == *name) else {
                    return err("Invalid named capture referenced");
                };
                let groups = groups.clone();
                self.emit(Inst::Back { groups, ignore_case: *ignore_case, back });
            }
        }
        Ok(())
    }
}

/// The characters a node can start with, and whether it can match nothing.
fn first_set(n: &Node) -> Option<(Ranges, bool)> {
    match n {
        Node::Empty | Node::LineStart(_) | Node::LineEnd(_) | Node::WordEdge { .. } => Some((vec![], true)),
        Node::Look { .. } => Some((vec![], true)),
        Node::Set(r) => Some((r.clone(), false)),
        Node::Capture(n, _) => first_set(n),
        Node::Repeat { node, min, max, .. } => {
            if *max == 0 {
                return Some((vec![], true));
            }
            let (r, empty) = first_set(node)?;
            Some((r, empty || *min == 0))
        }
        Node::Seq(l) => {
            let mut out = Vec::new();
            for n in l {
                let (r, empty) = first_set(n)?;
                out.extend(r);
                if !empty {
                    return Some((out, false));
                }
            }
            Some((out, true))
        }
        Node::Alt(l) => {
            let (mut out, mut any_empty) = (Vec::new(), false);
            for n in l {
                let (r, empty) = first_set(n)?;
                out.extend(r);
                any_empty |= empty;
            }
            Some((out, any_empty))
        }
        Node::Back { .. } | Node::BackName { .. } => None,
    }
}

/// How to go back to an earlier state.
enum Undo {
    /// Continue at an instruction and position.
    Retry(u32, usize),
    /// A run that can still give up (or take on) characters: the instruction,
    /// the position, and the furthest position back.
    Run { pc: u32, pos: usize, limit: usize },
    Save(u32, usize),
    Loop(u32, u32, usize),
}

trait Input {
    fn len(&self) -> usize;
    fn unit(&self, i: usize) -> u32;
}
impl Input for [u8] {
    fn len(&self) -> usize {
        self.len()
    }
    #[inline]
    fn unit(&self, i: usize) -> u32 {
        self[i] as u32
    }
}
impl Input for [u16] {
    fn len(&self) -> usize {
        self.len()
    }
    #[inline]
    fn unit(&self, i: usize) -> u32 {
        self[i] as u32
    }
}

/// Where every group starts and ends.
pub type Caps = SmallVec<[usize; 8]>;

struct Matcher<'a, I: Input + ?Sized> {
    re: &'a Regex,
    program: &'a Program,
    input: &'a I,
    /// Whether positions step over surrogate pairs.
    pairs: bool,
    caps: Caps,
    /// Iterations so far, and where the current one started.
    loops: SmallVec<[(u32, usize); 4]>,
}

impl<I: Input + ?Sized> Matcher<'_, I> {
    /// The character after (or before) a position and the position beyond it.
    #[inline]
    fn step(&self, pos: usize, back: bool) -> Option<(u32, usize)> {
        if back {
            let p = pos.checked_sub(1)?;
            let c = self.input.unit(p);
            if self.pairs && (0xdc00..0xe000).contains(&c) && p > 0 {
                let h = self.input.unit(p - 1);
                if (0xd800..0xdc00).contains(&h) {
                    return Some((0x10000 + ((h - 0xd800) << 10) + (c - 0xdc00), p - 1));
                }
            }
            return Some((c, p));
        }
        if pos >= self.input.len() {
            return None;
        }
        let c = self.input.unit(pos);
        if self.pairs && (0xd800..0xdc00).contains(&c) && pos + 1 < self.input.len() {
            let l = self.input.unit(pos + 1);
            if (0xdc00..0xe000).contains(&l) {
                return Some((0x10000 + ((c - 0xd800) << 10) + (l - 0xdc00), pos + 2));
            }
        }
        Some((c, pos + 1))
    }

    fn is_word(&self, pos: Option<usize>, folded: bool) -> bool {
        let Some(c) = pos.filter(|&p| p < self.input.len()).map(|p| self.input.unit(p)) else { return false };
        (c < 128 && ((c as u8).is_ascii_alphanumeric() || c == 95)) || (folded && matches!(c, 0x17f | 0x212a))
    }

    fn is_newline(c: u32) -> bool {
        matches!(c, 10 | 13 | 0x2028 | 0x2029)
    }

    fn run(&mut self, mut pc: usize, mut pos: usize, stack: &mut Vec<Undo>) -> Option<usize> {
        let base = stack.len();
        let re = self.program;
        loop {
            let ok = match &re.insts[pc] {
                Inst::Char { c, back } => match self.step(pos, *back) {
                    Some((x, next)) if x == *c => {
                        pos = next;
                        true
                    }
                    _ => false,
                },
                Inst::Set { set, back } => match self.step(pos, *back) {
                    Some((x, next)) if re.sets[*set as usize].has(x) => {
                        pos = next;
                        true
                    }
                    _ => false,
                },
                Inst::Run { set, min, max, greedy, back } => {
                    let set = &re.sets[*set as usize];
                    let mut n = 0;
                    let mut limit = pos;
                    let want = if *greedy { *max } else { *min };
                    while n < want {
                        match self.step(pos, *back) {
                            Some((x, next)) if set.has(x) => pos = next,
                            _ => break,
                        }
                        n += 1;
                        if n == *min {
                            limit = pos;
                        }
                    }
                    if n < *min {
                        false
                    } else {
                        if *greedy && pos != limit {
                            stack.push(Undo::Run { pc: pc as u32, pos, limit });
                        } else if !*greedy && *max > *min {
                            // Here `limit` counts what may still be taken.
                            stack.push(Undo::Run { pc: pc as u32, pos, limit: (*max - *min) as usize });
                        }
                        true
                    }
                }
                Inst::Try(other) => {
                    stack.push(Undo::Retry(*other, pos));
                    true
                }
                Inst::Jump(to) => {
                    pc = *to as usize;
                    continue;
                }
                Inst::Save(i) => {
                    stack.push(Undo::Save(*i, self.caps[*i as usize]));
                    self.caps[*i as usize] = pos;
                    true
                }
                Inst::LoopStart(n) => {
                    let old = self.loops[*n as usize];
                    stack.push(Undo::Loop(*n, old.0, old.1));
                    self.loops[*n as usize] = (0, NONE);
                    true
                }
                Inst::Loop { n, min, max, greedy, caps, out } => {
                    let (marked, start) = self.loops[*n as usize];
                    let count = marked & !(1 << 31);
                    if count >= *max {
                        pc = *out as usize;
                        continue;
                    }
                    if count >= *min {
                        if !*greedy && marked == count {
                            // First try to leave; `Retry` on this instruction
                            // then finds the mark and stays.
                            stack.push(Undo::Loop(*n, count | 1 << 31, start));
                            let at = stack.len();
                            stack.push(Undo::Retry(pc as u32, pos));
                            stack.swap(at - 1, at);
                            pc = *out as usize;
                            continue;
                        }
                        if *greedy {
                            stack.push(Undo::Retry(*out, pos));
                        }
                    }
                    stack.push(Undo::Loop(*n, count, start));
                    self.loops[*n as usize] = (count + 1, pos);
                    for g in caps.0 + 1..=caps.1 {
                        for i in [g * 2, g * 2 + 1] {
                            if self.caps[i as usize] != NONE {
                                stack.push(Undo::Save(i, self.caps[i as usize]));
                                self.caps[i as usize] = NONE;
                            }
                        }
                    }
                    true
                }
                Inst::LoopEnd { n, min, head } => {
                    let (count, start) = self.loops[*n as usize];
                    if start == pos && count > *min {
                        false
                    } else {
                        pc = *head as usize;
                        continue;
                    }
                }
                Inst::LineStart(m) => pos == 0 || (*m && Self::is_newline(self.input.unit(pos - 1))),
                Inst::LineEnd(m) => pos == self.input.len() || (*m && Self::is_newline(self.input.unit(pos))),
                Inst::WordEdge { negate, folded } => {
                    let edge = self.is_word(pos.checked_sub(1), *folded) != self.is_word(Some(pos), *folded);
                    edge != *negate
                }
                Inst::Look { negate, end } => {
                    let mark = stack.len();
                    let caps = self.caps.clone();
                    let loops = self.loops.clone();
                    let found = self.run(pc + 1, pos, stack).is_some();
                    stack.truncate(mark);
                    self.loops = loops;
                    if *negate || !found {
                        self.caps = caps;
                    } else {
                        for (i, old) in caps.iter().enumerate() {
                            if self.caps[i] != *old {
                                stack.push(Undo::Save(i as u32, *old));
                            }
                        }
                    }
                    if found != *negate {
                        pc = *end as usize;
                        continue;
                    }
                    false
                }
                Inst::Back { groups, ignore_case, back } => {
                    let g = groups.iter().map(|&g| g as usize * 2).find(|&i| self.caps[i] != NONE && self.caps[i + 1] != NONE);
                    match g.map(|i| (self.caps[i], self.caps[i + 1])) {
                        None => true,
                        Some((a, b)) => match self.same_text(a, b, pos, *ignore_case, *back) {
                            Some(p) => {
                                pos = p;
                                true
                            }
                            None => false,
                        },
                    }
                }
                Inst::Match => return Some(pos),
            };
            if ok {
                pc += 1;
                continue;
            }
            // Go back to the last choice.
            loop {
                if stack.len() == base {
                    return None;
                }
                match stack.pop() {
                    Some(Undo::Save(i, old)) => self.caps[i as usize] = old,
                    Some(Undo::Loop(n, count, start)) => self.loops[n as usize] = (count, start),
                    Some(Undo::Retry(to, at)) => {
                        (pc, pos) = (to as usize, at);
                        break;
                    }
                    Some(Undo::Run { pc: at, pos: p, limit }) => {
                        let Inst::Run { set, greedy, back, .. } = &re.insts[at as usize] else { return None };
                        if *greedy {
                            // Give back one character.
                            let next = match self.step(p, !*back) {
                                Some((_, q)) if self.pairs => q,
                                _ if *back => p + 1,
                                _ => p - 1,
                            };
                            if next != limit {
                                stack.push(Undo::Run { pc: at, pos: next, limit });
                            }
                            pos = next;
                        } else {
                            match self.step(p, *back) {
                                Some((x, next)) if re.sets[*set as usize].has(x) => {
                                    if limit > 1 {
                                        stack.push(Undo::Run { pc: at, pos: next, limit: limit - 1 });
                                    }
                                    pos = next;
                                }
                                _ => continue,
                            }
                        }
                        pc = at as usize + 1;
                        break;
                    }
                    None => return None,
                }
            }
        }
    }

    fn same_text(&self, a: usize, b: usize, pos: usize, ignore_case: bool, back: bool) -> Option<usize> {
        let n = b - a;
        let start = if back { pos.checked_sub(n)? } else { pos };
        if start + n > self.input.len() {
            return None;
        }
        let unicode = self.re.flags.full_unicode();
        for i in 0..n {
            let (x, y) = (self.input.unit(a + i), self.input.unit(start + i));
            if x != y && !(ignore_case && canonical(x, unicode) == canonical(y, unicode)) {
                return None;
            }
        }
        Some(if back { start } else { start + n })
    }

    /// The next place to look for a match, which is not within a pair.
    #[inline]
    fn after(&self, at: usize) -> usize {
        if self.pairs && at + 1 < self.input.len() {
            let (h, l) = (self.input.unit(at), self.input.unit(at + 1));
            if (0xd800..0xdc00).contains(&h) && (0xdc00..0xe000).contains(&l) {
                return at + 2;
            }
        }
        at + 1
    }
    fn search(&mut self, mut at: usize, sticky: bool) -> bool {
        let mut stack = self.re.stack.take();
        stack.clear();
        let mut found = false;
        // Starting within a pair means starting with that pair.
        if self.pairs && at > 0 && self.after(at - 1) > at {
            at -= 1;
        }
        loop {
            if let (Some(first), false) = (&self.program.first, sticky) {
                // Skip places where no match can start.
                while at < self.input.len() {
                    match self.step(at, false) {
                        Some((c, _)) if first.has(c) => break,
                        _ => at = self.after(at),
                    }
                }
                if at >= self.input.len() {
                    break;
                }
            }
            if let Some(end) = self.run(0, at, &mut stack) {
                self.caps[0] = at;
                self.caps[1] = end;
                found = true;
                break;
            }
            if sticky || at >= self.input.len() {
                break;
            }
            at = self.after(at);
        }
        *self.re.stack.borrow_mut() = stack;
        found
    }
}

/// Whether a pattern without other mistakes may refer to groups that it does
/// not have, or be too large because of what it repeats.
fn may_fail(pattern: &Str) -> bool {
    let (mut size, mut n, mut before) = (pattern.len(), 0usize, 0);
    for i in 0..pattern.len() {
        let c = pattern.at(i);
        if before == b'\\' as u16 && c == b'k' as u16 {
            return true;
        }
        before = c;
        match c {
            48..=57 => n = n.saturating_mul(10).saturating_add(c as usize - 48),
            _ => {
                if c == b'}' as u16 || c == b',' as u16 {
                    size = size.saturating_mul(n.max(1));
                }
                n = 0;
            }
        }
    }
    size > 1_000_000
}

impl Regex {
    pub fn new(pattern: &Str, flags: &Str) -> Result<Regex, String> {
        let Some(flags) = Flags::parse(flags) else { return err("Invalid flags") };
        let (mut re, node) = Regex::read(pattern, flags)?;
        // Some mistakes are only found in what is made of it.
        if may_fail(pattern) {
            re.program = Regex::prepare(&node, re.names.clone())?.into();
        }
        Ok(re)
    }
    fn program(&self) -> &Program {
        self.program.get_or_init(|| {
            let made = Regex::read(&self.pattern, self.flags).and_then(|(re, node)| Regex::prepare(&node, re.names));
            // `new` has found everything that can be wrong.
            made.unwrap_or_else(|_| Program { insts: vec![Inst::Set { set: 0, back: false }, Inst::Match], sets: vec![Set::new(Ranges::default())], loops: 0, first: None })
        })
    }
    fn read(pattern: &Str, flags: Flags) -> Result<(Regex, Node), String> {
        let unicode = flags.full_unicode();
        let mut src = Vec::with_capacity(pattern.len());
        let mut i = 0;
        while i < pattern.len() {
            let (c, n) = if unicode { pattern.code_point(i) } else { (pattern.at(i) as u32, 1) };
            src.push(c);
            i += n;
        }
        let (total, has_names) = count_groups(&src);
        let mut p = Parser {
            src: &src,
            pos: 0,
            flags,
            unicode,
            groups: 0,
            total,
            has_names,
            names: Vec::new(),
            path: Vec::new(),
            disjunctions: 0,
            depth: 0,
        };
        let node = p.disjunction()?;
        if p.pos < src.len() {
            return err("Unmatched ')'");
        }
        let mut names: Vec<(String, Vec<u32>)> = Vec::new();
        for (n, g, _) in p.names {
            match names.iter_mut().find(|x| x.0 == n) {
                Some(x) => x.1.push(g),
                None => names.push((n, vec![g])),
            }
        }
        let groups = p.groups as usize + 1;
        Ok((Regex { flags, groups, names, pattern: pattern.clone(), program: OnceCell::new(), stack: RefCell::default() }, node))
    }
    fn prepare(node: &Node, names: Vec<(String, Vec<u32>)>) -> Result<Program, String> {
        let first = first_set(node).filter(|f| !f.1).map(|f| Set::new(normalize(f.0)));
        let mut c = Compiler { insts: Vec::new(), sets: Vec::new(), loops: 0, names };
        c.node(node, false)?;
        c.emit(Inst::Match);
        c.insts.shrink_to_fit();
        c.sets.shrink_to_fit();
        Ok(Program { insts: c.insts, sets: c.sets, loops: c.loops as usize, first })
    }

    /// Finds a match at or after `from`. Returns the start and end of every
    /// group, or [`NONE`].
    pub fn exec(&self, s: &Str, from: usize, sticky: bool) -> Option<Caps> {
        let caps = Caps::from_elem(NONE, self.groups * 2);
        let program = self.program();
        let loops = SmallVec::from_elem((0, NONE), program.loops);
        let pairs = self.flags.full_unicode();
        match s {
            Str::Narrow(b) => {
                let mut m = Matcher { re: self, program, input: &**b, pairs: false, caps, loops };
                m.search(from, sticky).then_some(m.caps)
            }
            Str::Wide(b) => {
                let mut m = Matcher { re: self, program, input: &**b, pairs, caps, loops };
                m.search(from, sticky).then_some(m.caps)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(p: &str, f: &str, s: &str) -> Option<Vec<String>> {
        let re = Regex::new(&p.into(), &f.into()).unwrap_or_else(|e| panic!("{p}: {e}"));
        let s: Str = s.into();
        let caps = re.exec(&s, 0, false)?;
        Some(caps.chunks(2).map(|c| if c[0] == NONE { "-".into() } else { s.slice(c[0], c[1]).to_string() }).collect())
    }

    #[test]
    fn matches() {
        for (p, f, s, want) in [
            ("a(b|c)*d", "", "xabcbd", "abcbd,b"),
            ("(a*)*", "", "b", ",-"),
            ("(z)((a+)?(b+)?(c))*", "", "zaacbbbcac", "zaacbbbcac,z,ac,a,-,c"),
            ("(?=(a+))a*b\\1", "", "baaabac", "aba,a"),
            ("(?<=\\$)\\d+(\\.\\d*)?", "", "$10.53", "10.53,.53"),
            ("(?<!\\$)\\b\\d+", "", "$10 20", "20"),
            ("(?<=(\\d+)(\\d+))$", "", "1053", ",1,053"),
            ("(?<y>\\d{4})-(?<m>\\d\\d)", "", "on 2026-12", "2026-12,2026,12"),
            ("[^a-c]+", "i", "ABCdefA", "def"),
            ("a.c", "s", "a\nc", "a\nc"),
            ("^b$", "m", "a\nb\nc", "b"),
            ("x{2,3}?", "", "xxxx", "xx"),
            ("(?:ab){2,}", "", "ababab", "ababab"),
            ("(a|ab)(c|bcd)(d*)", "", "abcd", "abcd,a,bcd,"),
            ("\\u{1F600}", "u", "x\u{1f600}", "\u{1f600}"),
            ("^.$", "u", "\u{1f600}", "\u{1f600}"),
            ("\\p{Lu}+", "u", "abCDe", "CD"),
            ("[\\p{L}--[a-z]]+", "v", "abCDe", "CD"),
            ("[\\w-]+", "", "a-b c", "a-b"),
            ("\\0|\\101", "", "A", "A"),
            ("(?i:A)b", "", "ab", "ab"),
            ("(a+)+?$", "", "aaaa", "aaaa,aaaa"),
            ("(?:a|b)+?c", "", "ababc", "ababc"),
            ("a{,2}", "", "a{,2}", "a{,2}"),
        ] {
            assert_eq!(find(p, f, s).map(|c| c.join(",")).as_deref(), Some(want), "/{p}/{f}");
        }
        assert_eq!(find("^(?:(a)|b)*\\1$", "", "ab"), find("^ab$", "", "ab").map(|mut v| {
            v.push("-".into());
            v
        }));
        assert_eq!(find("(?!foo)...", "", "foobar").unwrap()[0], "oob");
        assert_eq!(find("\u{17f}", "i", "s"), None);
        assert_eq!(find("\u{17f}", "iu", "s").unwrap()[0], "s");
    }

    #[test]
    fn errors() {
        for (p, f) in [("(", ""), ("a**", ""), ("[b-a]", ""), ("(?<a>.)(?<a>.)", ""), ("\\u{110000}", "u"), ("a{2,1}", ""), ("\\-", "u"), ("", "gg"), ("", "uv")] {
            assert!(Regex::new(&p.into(), &f.into()).is_err(), "/{p}/{f}");
        }
        for (p, f) in [("(?<a>.)|(?<a>.)", ""), ("]", ""), ("{", ""), ("\\c", ""), ("(?=a)*", ""), ("[\\d-x]", "")] {
            assert!(Regex::new(&p.into(), &f.into()).is_ok(), "/{p}/{f}");
        }
    }
}
