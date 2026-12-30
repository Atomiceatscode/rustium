//! What values properties take, written in a short form of the CSS value
//! definition syntax (css-values-4 §2). `grammar.txt` has the values.

use crate::parser::{block_end, trim};
use crate::tokenizer::Token;
use crate::values::{Cursor as Cur, Units};
use std::borrow::Cow;
use rustium_dom::quick::HashMap;
use std::sync::OnceLock;

#[derive(Debug)]
enum Node {
    /// A keyword, or a slash or comma.
    Word(String),
    /// Something with a least value.
    Type(Kind, f32),
    /// A custom identifier other than some.
    Name(Vec<String>),
    /// Another definition.
    Of(String),
    Call(String, Option<Box<Node>>),
    Seq(Vec<Node>),
    /// All of them in any order.
    All(Vec<Node>),
    /// At least one of them in any order, which can matter.
    Any(Vec<Node>, bool),
    One(Vec<Node>),
    /// `same` ones follow the rules of `margin` for values that are left out.
    Many { of: Box<Node>, min: usize, max: usize, commas: bool, same: Same },
    /// What is written although nothing stands for it.
    Text(String),
    /// What is not written.
    Gone(Box<Node>),
}

/// Which repeated values can be left out.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Same {
    None,
    /// Those of `margin`.
    Sides,
    /// Any that is like the one before.
    Last,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Length,
    LengthPercent,
    Number,
    Integer,
    Percent,
    NumberPercent,
    /// Likewise, but written as a number.
    Factor,
    /// Likewise, but not above one.
    Share,
    Time,
    Angle,
    /// An angle or a plain zero.
    Turn,
    /// An angle or a percentage of a turn.
    TurnShare,
    /// A colour in one of the notations for sRGB.
    OldColor,
    /// A string with the data of a path.
    Path,
    /// A length or percentage that has its unit.
    Unit,
    Color,
    Image,
    Url,
    Text,
    Dashed,
    Any,
    /// A length that is zero.
    Zero,
    ZeroTurn,
    /// A percentage, or one as a number.
    Exactly,
}

// ---- reading the table ------------------------------------------------

struct Reader<'a> {
    words: Vec<&'a str>,
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(s: &'a str) -> Reader<'a> {
        let mut words = Vec::new();
        let b = s.as_bytes();
        let mut i = 0;
        while i < b.len() {
            let start = i;
            i += match b[i] {
                b' ' => {
                    i += 1;
                    continue;
                }
                b'<' => s[i..].find('>').expect("an end") + 1,
                b'{' => s[i..].find('}').expect("an end") + 1,
                b'|' if s[i..].starts_with("|||") => 3,
                b'|' | b'&' if b.get(i + 1) == Some(&b[i]) => 2,
                b'|' | b'[' | b']' | b'(' | b')' | b'?' | b'*' | b'+' | b'#' | b'/' | b',' | b'^' | b'=' => 1,
                b'"' => s[i + 1..].find('"').expect("an end") + 2,
                _ => s[i..].find([' ', '|', '[', ']', '(', ')', '?', '*', '+', '#', '/', ',', '{', '^', '=']).unwrap_or(b.len() - i),
            };
            words.push(&s[start..i]);
        }
        Reader { words, at: 0 }
    }
    fn peek(&self) -> &'a str {
        self.words.get(self.at).copied().unwrap_or("")
    }
    fn eat(&mut self, w: &str) -> bool {
        let is = self.peek() == w;
        self.at += is as usize;
        is
    }
    /// The combinators, of which later ones bind closer.
    fn level(&mut self, k: usize) -> Node {
        const BY: [&str; 3] = ["|", "||", "&&"];
        if k == 3 {
            let mut l = Vec::new();
            while !matches!(self.peek(), "" | "]" | ")" | "|" | "||" | "|||" | "&&") {
                l.push(self.part());
            }
            return if l.len() == 1 { l.pop().expect("one") } else { Node::Seq(l) };
        }
        let mut l = vec![self.level(k + 1)];
        if k == 1 && self.peek() == "|||" {
            while self.eat("|||") {
                l.push(self.level(k + 1));
            }
            return Node::Any(l, true);
        }
        while self.eat(BY[k]) {
            l.push(self.level(k + 1));
        }
        match k {
            _ if l.len() == 1 => l.pop().expect("one"),
            0 => Node::One(l),
            1 => Node::Any(l, false),
            _ => Node::All(l),
        }
    }
    fn part(&mut self) -> Node {
        let w = self.peek();
        self.at += 1;
        let mut n = if w == "[" {
            let n = self.level(0);
            assert!(self.eat("]"), "no ] in {:?}", self.words);
            n
        } else if let Some(t) = w.strip_prefix('<') {
            kind(&t[..t.len() - 1])
        } else if w.starts_with('"') {
            Node::Text(w.trim_matches('"').into())
        } else if self.eat("(") {
            let inner = (self.peek() != ")").then(|| Box::new(self.level(0)));
            assert!(self.eat(")"), "no ) in {:?}", self.words);
            Node::Call(w.into(), inner)
        } else {
            Node::Word(w.into())
        };
        loop {
            if self.eat("^") {
                n = Node::Gone(Box::new(n));
                continue;
            }
            let (min, max, commas) = match self.peek() {
                "?" => (0, 1, false),
                "*" => (0, usize::MAX, false),
                "+" => (1, usize::MAX, false),
                "#" => (1, usize::MAX, true),
                w if w.starts_with('{') => {
                    let w = &w[1..w.len() - 1];
                    let (a, b) = w.split_once(',').unwrap_or((w, w));
                    (a.parse().expect("a number"), b.parse().unwrap_or(usize::MAX), false)
                }
                _ => return n,
            };
            self.at += 1;
            let same = if !self.eat("=") { Same::None } else if self.eat("=") { Same::Last } else { Same::Sides };
            n = Node::Many { of: Box::new(n), min, max, commas, same };
        }
    }
}

fn kind(t: &str) -> Node {
    if let Some(not) = t.strip_prefix("ident") {
        return Node::Name(not.trim_start_matches('!').split(',').filter(|s| !s.is_empty()).map(Into::into).collect());
    }
    if let Ok(n) = t.parse() {
        return Node::Type(Kind::Exactly, n);
    }
    let (name, least) = match t.strip_suffix(['+', '1']) {
        Some(n) => (n, if t.ends_with('1') { 1.0 } else { 0.0 }),
        None => (t, f32::NEG_INFINITY),
    };
    let k = match name {
        "length" => Kind::Length,
        "lp" => Kind::LengthPercent,
        "number" => Kind::Number,
        "integer" => Kind::Integer,
        "percentage" => Kind::Percent,
        "np" => Kind::NumberPercent,
        "factor" => Kind::Factor,
        "share" => Kind::Share,
        "zero" => Kind::Zero,
        "zero-turn" => Kind::ZeroTurn,

        "time" => Kind::Time,
        "angle" => Kind::Angle,
        "turn" => Kind::Turn,
        "path" => Kind::Path,
        "old-color" => Kind::OldColor,
        "turn-share" => Kind::TurnShare,
        "length-unit" => Kind::Unit,
        "color" => Kind::Color,
        "image" => Kind::Image,
        "url" => Kind::Url,
        "string" => Kind::Text,
        "dashed" => Kind::Dashed,
        "any" => Kind::Any,
        _ => return Node::Of(format!("<{t}>")),
    };
    Node::Type(k, least)
}

fn table() -> &'static HashMap<&'static str, Node> {
    static TABLE: OnceLock<HashMap<&'static str, Node>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = HashMap::default();
        for line in include_str!("grammar.txt").lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
            let (names, value) = line.split_once(": ").expect("a name and a value");
            for n in names.split(' ') {
                t.insert(n, Reader::new(value).level(0));
            }
        }
        t
    })
}

// ---- matching ---------------------------------------------------------

type Words<'a> = [&'a [Token]];

/// A word of the value as it is written out, and whether that can do without.
#[derive(Clone)]
struct Piece<'a> {
    text: Cow<'a, [Token]>,
    gone: bool,
}
/// Where a match ends, and its words in the usual order.
type Match<'a> = (usize, Vec<Piece<'a>>);

/// The first way to get somewhere is as good as any other.
fn add<'a>(l: &mut Vec<Match<'a>>, m: Match<'a>) {
    if !l.iter().any(|o| o.0 == m.0) {
        l.push(m);
    }
}
fn all_of<'a>(l: impl Iterator<Item = Match<'a>>) -> Vec<Match<'a>> {
    let mut out = Vec::new();
    l.for_each(|m| add(&mut out, m));
    out
}
fn after<'a>(before: &[Piece<'a>], mut m: Match<'a>) -> Match<'a> {
    if !before.is_empty() {
        m.1.splice(0..0, before.iter().cloned());
    }
    m
}

/// Where a value can end that starts at `at`.
fn ends<'a>(n: &Node, w: &Words<'a>, at: usize) -> Vec<Match<'a>> {
    let as_is = |is: bool| if is { vec![(at + 1, vec![Piece { text: w[at].into(), gone: false }])] } else { Vec::new() };
    match n {
        Node::Word(k) => as_is(match w.get(at) {
            Some([Token::Ident(i)]) => i.eq_ignore_ascii_case(k),
            Some([Token::Delim('/')]) => k == "/",
            Some([Token::Comma]) => k == ",",
            _ => false,
        }),
        Node::Type(k, least) => {
            let Some(t) = w.get(at).filter(|t| is_kind(t, *k, *least)) else { return Vec::new() };
            if let ([Token::Function(f), rest @ ..], Kind::Image) = (t, k) {
                let kind = ["<linear-gradient>", "<radial-gradient>", "<conic-gradient>"].iter().find(|k| {
                    let k = &k[1..k.len() - 1];
                    f.eq_ignore_ascii_case(k) || f.strip_prefix("repeating-").is_some_and(|f| f.eq_ignore_ascii_case(k))
                });
                if let Some(k) = kind {
                    let rest = rest.strip_suffix(&[Token::CloseParen]).unwrap_or(rest);
                    let Some(inside) = arranged(&table()[k], rest, true) else { return Vec::new() };
                    return vec![(at + 1, vec![Piece { text: call(f, &inside).into(), gone: false }])];
                }
            }
            let text = normal(t, *k).map_or(Cow::from(*t), |t| Cow::from(vec![t]));
            vec![(at + 1, vec![Piece { text, gone: false }])]
        }
        Node::Name(not) => {
            as_is(matches!(w.get(at), Some([Token::Ident(i)]) if !is_reserved(i) && !not.iter().any(|n| i.eq_ignore_ascii_case(n))))
        }
        Node::Of(name) => ends(table().get(&**name).unwrap_or_else(|| panic!("no value {name}")), w, at),
        Node::Call(name, inner) => match w.get(at) {
            Some([Token::Function(f), rest @ ..]) if f.eq_ignore_ascii_case(name) => {
                let Some(inner) = inner else { return as_is(true) };
                let rest = rest.strip_suffix(&[Token::CloseParen]).unwrap_or(rest);
                let Some(inside) = arranged(inner, rest, true) else { return Vec::new() };
                vec![(at + 1, vec![Piece { text: call(f, &inside).into(), gone: false }])]
            }
            _ => Vec::new(),
        },
        Node::Text(t) => vec![(at, vec![Piece { text: crate::tokenizer::tokenize(t).into(), gone: false }])],
        Node::Gone(n) => {
            let mut l = ends(n, w, at);
            l.iter_mut().flat_map(|m| &mut m.1).for_each(|p| p.gone = true);
            l
        }
        Node::Seq(l) => l.iter().fold(vec![(at, Vec::new())], |from, n| {
            all_of(from.into_iter().flat_map(|(a, before)| ends(n, w, a).into_iter().map(move |m| after(&before, m))))
        }),
        Node::One(l) => all_of(l.iter().flat_map(|n| ends(n, w, at))),
        Node::All(l) => {
            let mut out = Vec::new();
            any_order(l, true, &mut vec![None; l.len()], w, at, &mut out);
            out
        }
        Node::Any(l, matters) => {
            let mut out = Vec::new();
            any_order(l, false, &mut vec![None; l.len()], w, at, &mut out);
            if *matters {
                out.iter_mut().for_each(|m| m.1 = w[at..m.0].iter().map(|t| Piece { text: (*t).into(), gone: false }).collect());
            }
            out
        }
        Node::Many { of, min, max, commas, same } => {
            let (mut now, mut out, mut count) = (vec![(at, Vec::new())], Vec::new(), 0);
            if *min == 0 {
                out.push((at, Vec::new()));
            }
            while count < *max && !now.is_empty() {
                let mut next = Vec::new();
                for (a, mut before) in now {
                    let from = match w.get(a) {
                        _ if !*commas || count == 0 => a,
                        Some(t @ [Token::Comma]) => {
                            before.push(Piece { text: (*t).into(), gone: false });
                            a + 1
                        }
                        _ => continue,
                    };
                    let l = ends(of, w, from).into_iter().filter(|e| e.0 > from || count < *min);
                    l.for_each(|e| add(&mut next, after(&before, e)));
                }
                count += 1;
                if count >= *min {
                    next.iter().for_each(|e| add(&mut out, e.clone()));
                }
                now = next;
            }
            for m in out.iter_mut().filter(|_| *same != Same::None) {
                shorten(&mut m.1, *same);
            }
            // The longest first.
            out.reverse();
            out
        }
    }
}

fn call(f: &str, inside: &[Token]) -> Vec<Token> {
    [&[Token::Function(f.to_ascii_lowercase().into())], inside, &[Token::CloseParen]].concat()
}

/// Drops what follows from the values before, as in `1px 2px 1px`.
fn shorten(l: &mut Vec<Piece>, same: Same) {
    while same == Same::Last && l.len() > 1 && l[l.len() - 1].text == l[l.len() - 2].text {
        l.pop();
    }
    for (last, like) in [(3, 1), (2, 0), (1, 0)] {
        if l.len() == last + 1 && l[last].text == l[like].text {
            l.pop();
        }
    }
}

fn any_order<'a>(l: &[Node], all: bool, found: &mut Vec<Option<Vec<Piece<'a>>>>, w: &Words<'a>, at: usize, out: &mut Vec<Match<'a>>) {
    let count = found.iter().flatten().count();
    if if all { count == l.len() } else { count > 0 } && !out.iter().any(|m| m.0 == at) {
        out.push((at, found.iter().flatten().flatten().cloned().collect()));
    }
    for (i, n) in l.iter().enumerate() {
        if found[i].is_some() {
            continue;
        }
        for (e, m) in ends(n, w, at) {
            if e > at || all {
                found[i] = Some(m);
                any_order(l, all, found, w, e, out);
                found[i] = None;
            }
        }
    }
}

/// How a value of some kind is written, if that is not as it was.
fn normal(t: &[Token], k: Kind) -> Option<Token> {
    Some(match (k, t) {
        (Kind::Length | Kind::LengthPercent, [Token::Number(_)]) => Token::Dimension(0.0, "px".into()),
        (Kind::Turn | Kind::TurnShare, [Token::Number(_)]) => Token::Dimension(0.0, "deg".into()),
        (Kind::Path, [Token::String(d)]) => Token::String(crate::path::text(&crate::path::parse(d)).replace('z', "Z").into()),
        (Kind::Factor, [Token::Percentage(p)]) => Token::Number(p / 100.0),
        (Kind::Share, [Token::Number(n)]) => Token::Number(n.min(1.0)),
        (Kind::Share, [Token::Percentage(n)]) => Token::Percentage(n.min(100.0)),
        _ => return None,
    })
}

fn is_reserved(s: &str) -> bool {
    ["initial", "inherit", "unset", "revert", "revert-layer", "revert-rule", "default"].iter().any(|w| s.eq_ignore_ascii_case(w))
}

fn is_kind(t: &[Token], k: Kind, least: f32) -> bool {
    let is_math = matches!(t, [Token::Function(_), ..]);
    let mut c = Cur::new(t, Units::default());
    let value = match k {
        Kind::Length => return is_length(t, least, false),
        Kind::LengthPercent => return is_length(t, least, true),
        Kind::Number => return is_number(t, least),
        Kind::Percent => return is_percent(t, least),
        Kind::ZeroTurn => return c.angle() == Some(0.0) && !is_math && c.done(),
        Kind::Exactly => return matches!(t, [Token::Percentage(n)] if *n == least) || least == 1.0 && matches!(t, [Token::Number(1.0) | Token::Percentage(100.0)]),
        Kind::Zero => return matches!(t, [Token::Number(n) | Token::Dimension(n, _)] if *n == 0.0),
        Kind::NumberPercent | Kind::Factor | Kind::Share => return is_number(t, least) || is_percent(t, least),
        Kind::Integer => c.integer().map(|n| n as f32),
        Kind::Time => c.time(),
        Kind::Angle if matches!(t, [Token::Number(_)]) => None,
        Kind::Angle | Kind::Turn => c.angle(),
        Kind::Path => return matches!(t, [Token::String(d)] if !crate::path::parse(d).is_empty() && crate::path::is_whole(d)),
        Kind::Unit => return !matches!(t, [Token::Number(_)]) && is_length(t, least, true),
        Kind::TurnShare => {
            let angle = c.angle().is_some() && c.done();
            return angle || is_percent(t, least) || is_math && crate::math::is_math(name_of(t));
        }
        Kind::OldColor => {
            let old = ["rgb", "rgba", "hsl", "hsla", "hwb"].iter().any(|f| name_of(t).eq_ignore_ascii_case(f));
            return (old || !is_math) && c.color().is_some() && c.done();
        }
        Kind::Color => return c.color().is_some() && c.done(),
        Kind::Image => return !matches!(t, [Token::Function(f), ..] if f.eq_ignore_ascii_case("cross-fade")) && crate::properties::image(&mut c).is_some() && c.done(),
        Kind::Url => {
            let quoted = |f: &str| f.eq_ignore_ascii_case("url") || f.eq_ignore_ascii_case("src");
            return matches!(t, [Token::Url(_)]) || matches!(t, [Token::Function(f), ..] if quoted(f));
        }
        Kind::Text => return matches!(t, [Token::String(_)]),
        Kind::Dashed => return matches!(t, [Token::Ident(i)] if i.starts_with("--")),
        Kind::Any => return !matches!(t, [Token::Comma]),
    };
    // Only numbers that are written out have to be in range.
    value.is_some_and(|v| is_math || v >= least) && c.done()
}
fn name_of(t: &[Token]) -> &str {
    if let [Token::Function(f), ..] = t { f } else { "" }
}
fn is_number(t: &[Token], least: f32) -> bool {
    match t {
        [Token::Number(n)] => *n >= least,
        _ => crate::math::gives(t, ""),
    }
}
fn is_percent(t: &[Token], least: f32) -> bool {
    match t {
        [Token::Percentage(n)] => *n >= least,
        _ => crate::math::gives(t, "%"),
    }
}
fn is_length(t: &[Token], least: f32, percent: bool) -> bool {
    match t {
        [Token::Percentage(n)] => percent && *n >= least,
        [Token::Number(n)] => *n == 0.0,
        [Token::Dimension(n, _)] => *n >= least && Cur::new(t, Units::default()).length().is_some(),
        [Token::Function(_), ..] => {
            let mut c = Cur::new(t, Units::default());
            c.lp().is_some_and(|l| percent || !l.has_pct()) && c.done() && (percent || !crate::math::gives(t, "%"))
        }
        _ => false,
    }
}

/// A whole value in its usual order, or `None` if it does not match.
fn arranged(n: &Node, t: &[Token], inside: bool) -> Option<Vec<Token>> {
    let t = trim(t);
    let (mut words, mut i) = (Vec::new(), 0);
    while i < t.len() {
        let start = i;
        i = if t[i].closer().is_some() { block_end(t, i) + 1 } else { i + 1 };
        if t[start] != Token::Whitespace {
            words.push(&t[start..i.min(t.len())]);
        }
    }
    let (_, l) = ends(n, &words, 0).into_iter().find(|m| m.0 == words.len())?;
    let mut out: Vec<Token> = Vec::new();
    // Something has to be left outside of functions.
    let none = !inside && l.iter().all(|p| p.gone);
    for p in l.iter().take(if none { 1 } else { usize::MAX }).filter(|p| none || !p.gone) {
        if !out.is_empty() && p.text[..] != [Token::Comma] {
            out.push(Token::Whitespace);
        }
        out.extend_from_slice(&p.text);
    }
    Some(out)
}

/// Gives every part of `palette-mix()` a percentage unless all are the same.
/// `None` if they have wrong ones.
fn tidy_palettes(t: &mut Vec<Token>) -> Option<()> {
    let mut i = 0;
    while let Some(k) = t[i..].iter().position(|t| matches!(t, Token::Function(f) if &**f == "palette-mix")).map(|k| k + i) {
        i = k + 1;
        let end = block_end(t, k);
        let mut parts = crate::selector::split_commas(&t[i..end]);
        let space = parts[0].first().is_some_and(|t| t.is_ident("in")).then(|| [parts.remove(0), &[Token::Comma, Token::Whitespace]].concat());
        let share = |t: &[Token]| if let Some(Token::Percentage(p)) = trim(t).last() { Some(*p) } else { None };
        let given: Vec<Option<f32>> = parts.iter().map(|p| share(p)).collect();
        if given.iter().flatten().any(|p| *p > 100.0) {
            return None;
        }
        // It is not known yet what others come to.
        let is_known = |p: &&[Token]| trim(p).last() != Some(&Token::CloseParen) || matches!(trim(p).first(), Some(Token::Function(_))) && block_end(trim(p), 0) + 1 == trim(p).len();
        if !parts.iter().all(is_known) {
            continue;
        }
        let sum: f32 = given.iter().flatten().sum();
        let missing = given.iter().filter(|p| p.is_none()).count();
        let each = (100.0 - sum).max(0.0) / missing.max(1) as f32;
        let all: Vec<f32> = given.iter().map(|p| p.unwrap_or(each)).collect();
        let same = all.iter().all(|p| (p - 100.0 / all.len() as f32).abs() < 1e-3);
        let mut new = space.unwrap_or_default();
        for (n, (p, share)) in parts.iter().zip(all).enumerate() {
            let mut p = trim(p).to_vec();
            if given[n].is_some() {
                p.truncate(p.len() - 2);
            }
            if n > 0 {
                new.extend([Token::Comma, Token::Whitespace]);
            }
            new.extend(p);
            if !same {
                new.extend([Token::Whitespace, Token::Percentage(share)]);
            }
        }
        t.splice(i..end, new);
    }
    Some(())
}

/// The tokens that are not inside functions.
fn plain_ones(t: &[Token]) -> impl Iterator<Item = &Token> {
    let mut depth = 0;
    t.iter().filter(move |t| {
        if t.closer().is_some() {
            depth += 1;
        } else if matches!(t, Token::CloseParen) {
            depth -= 1;
        }
        depth == 0
    })
}

/// The rest of the rules for properties and descriptors of fonts.
fn tidy_font(name: &str, mut t: Vec<Token>) -> Option<Vec<Token>> {
    match name {
        // What calculations give is brought into the range later.
        "font-weight" if plain_ones(&t).any(|t| matches!(t, Token::Number(n) if !(1.0..=1000.0).contains(n))) => return None,
        "font-style" => {
            for k in plain_ones(&t) {
                if let Token::Dimension(..) = k {
                    let angle = Cur::new(std::slice::from_ref(k), Units::default()).angle()?;
                    if !(-90.0..=90.0).contains(&angle) {
                        return None;
                    }
                    if angle == 0.0 && t.len() == 3 {
                        return Some(vec![Token::Ident("normal".into())]);
                    }
                }
            }
        }
        "font-feature-settings" | "font-variation-settings" => {
            let sound = |s: &str| s.len() == 4 && s.bytes().all(|b| (0x20..0x7f).contains(&b));
            if t.iter().any(|t| matches!(t, Token::String(s) if !sound(s))) {
                return None;
            }
            t.iter_mut().filter(|t| t.is_ident("off")).for_each(|t| *t = Token::Number(0.0));
        }
        "font-language-override" => {
            if let [Token::String(s)] = &mut t[..] {
                if s.trim_end().is_empty() || s.len() > 4 || !s.bytes().all(|b| (0x20..0x7f).contains(&b)) {
                    return None;
                }
                *s = s.trim_end().into();
            }
        }
        "font-palette" => tidy_palettes(&mut t)?,
        _ => {}
    }
    Some(t)
}

fn is_image_set(t: &Token) -> bool {
    matches!(t, Token::Function(f) if f.eq_ignore_ascii_case("image-set") || f.eq_ignore_ascii_case("-webkit-image-set"))
}

/// Sets of images have addresses, resolutions and types in this order.
fn tidy_sets(t: &mut Vec<Token>) {
    let mut i = 0;
    while let Some(k) = t[i..].iter().position(is_image_set).map(|k| k + i) {
        i = k + 1;
        t[k] = Token::Function("image-set".into());
        let end = block_end(t, k);
        let mut new = Vec::new();
        for (n, part) in crate::selector::split_commas(&t[i..end]).into_iter().enumerate() {
            if n > 0 {
                new.extend([Token::Comma, Token::Whitespace]);
            }
            let words = crate::cssom::words(trim(part));
            let is_type = |w: &&[Token]| matches!(w.first(), Some(Token::Function(f)) if f.eq_ignore_ascii_case("type"));
            for (n, w) in words.iter().enumerate().filter(|(_, w)| !is_type(w)) {
                match w {
                    [Token::String(u)] if n == 0 => new.push(Token::Url(u.clone())),
                    [Token::Function(f), rest @ ..] if n > 0 && crate::math::is_math(f) && !rest.iter().any(|t| matches!(t, Token::Function(f) if f.starts_with("sibling")) || matches!(t, Token::Dimension(_, u) if &**u == "em")) => {
                        match crate::math::specified(w).filter(|_| crate::math::gives(w, "x")) {
                            Some(text) => new.extend(crate::tokenizer::tokenize(&text)),
                            _ => new.extend_from_slice(w),
                        }
                    }
                    _ => new.extend_from_slice(w),
                }
                new.push(Token::Whitespace);
            }
            if words.iter().skip(1).all(|w| is_type(&&**w)) {
                new.extend([Token::Dimension(1.0, "x".into()), Token::Whitespace]);
            }
            match words.iter().find(|w| is_type(w)) {
                Some(w) => new.extend_from_slice(w),
                None => drop(new.pop()),
            }
        }
        t.splice(i..end, new);
    }
}

/// Colours of gradients with two positions stand for two stops.
fn part_stops(t: &mut Vec<Token>) {
    let mut i = 0;
    while let Some(k) = t[i..].iter().position(|t| matches!(t, Token::Function(f) if f.ends_with("-gradient"))).map(|k| k + i) {
        i = k + 1;
        let end = block_end(t, k);
        let mut new = Vec::new();
        for (n, part) in crate::selector::split_commas(&t[i..end]).into_iter().enumerate() {
            if n > 0 {
                new.extend([Token::Comma, Token::Whitespace]);
            }
            let part = trim(part);
            match crate::cssom::words(part)[..] {
                [c, a, b] if crate::cssom::is_color(c) && !a.iter().chain(b).any(|t| matches!(t, Token::Ident(_))) => {
                    new.extend([c, &[Token::Whitespace], a, &[Token::Comma, Token::Whitespace], c, &[Token::Whitespace], b].concat());
                }
                _ => new.extend_from_slice(part),
            }
        }
        t.splice(i..end, new);
    }
}

/// What the notation cannot say.
fn tidy(name: &str, mut t: Vec<Token>) -> Vec<Token> {
    if let ("rotate", [Token::Number(x), _, Token::Number(y), _, Token::Number(z), _, angle]) = (name, &t[..]) {
        let (word, by) = match (*x, *y, *z) {
            (x, 0.0, 0.0) if x != 0.0 => (Some("x"), x),
            (0.0, y, 0.0) if y != 0.0 => (Some("y"), y),
            (0.0, 0.0, z) if z != 0.0 => (None, z),
            _ => return t,
        };
        let angle = match angle {
            Token::Dimension(a, u) => Token::Dimension(if by < 0.0 { -a } else { *a }, u.clone()),
            _ => return t,
        };
        t = word.map_or(Vec::new(), |w| vec![Token::Ident(w.into()), Token::Whitespace]);
        t.push(angle);
    }
    // The counter styles that everyone knows have one way of writing them.
    if matches!(name, "list-style-type" | "list-style" | "content") {
        let mut deep = 0;
        let counts: Vec<bool> = t.iter().map(|t| {
            deep = match t {
                Token::Function(f) if matches!(&**f, "counter" | "counters") => 1,
                Token::Comma if deep > 0 => deep + 1,
                Token::CloseParen => 0,
                _ => deep,
            };
            deep > 1
        }).collect();
        for (t, inside) in t.iter_mut().zip(counts) {
            let Token::Ident(i) = t else { continue };
            if (inside || name != "content") && i.bytes().any(|b| b.is_ascii_uppercase()) {
                let low = i.to_ascii_lowercase();
                if low == "none" || crate::counter_style::is_known(&low) {
                    *i = low.into();
                }
            }
        }
    }
    if t.iter().any(|t| matches!(t, Token::Function(f) if f.ends_with("-gradient"))) {
        part_stops(&mut t);
    }
    if t.iter().any(is_image_set) {
        tidy_sets(&mut t);
    }
    if matches!(name, "clip-path" | "shape-outside" | "offset-path" | "border-shape") {
        // Vertical radii that are the horizontal ones again go without saying.
        if let Some(from) = t.iter().position(|t| t.is_ident("round")) {
            let end = t.iter().position(|t| *t == Token::CloseParen && from > 0).map_or(t.len(), |_| {
                let mut deep = 0;
                (from..t.len()).find(|&i| {
                    deep += t[i].closer().is_some() as i32 - (t[i] == Token::CloseParen) as i32;
                    deep < 0
                }).unwrap_or(t.len())
            });
            if let Some(slash) = t[from..end].iter().position(|t| *t == Token::Delim('/')).map(|i| i + from) {
                if crate::parser::trim(&t[from + 1..slash]) == crate::parser::trim(&t[slash + 1..end]) {
                    let keep = from + 1 + t[from + 1..slash].iter().rposition(|t| *t != Token::Whitespace).map_or(0, |i| i + 1);
                    t.drain(keep..end);
                }
            }
        }
    }
    t
}

/// Whether a value is one for a property, or `None` if that is not known here.
/// CSS-wide keywords and values that need substitution are for the caller.
pub fn check(name: &str, value: &[Token]) -> Option<bool> {
    if crate::math::has_stray_anchor(name, value) {
        return Some(false);
    }
    if name == "mask" {
        return Some(crate::cssom::mask(value).is_some());
    }
    table().get(name).map(|n| arranged(n, value, false).is_some())
}

/// The value of a declaration in its usual order, or as it is if nothing is
/// known about it here. `None` if it is not valid.
pub fn arrange<'a>(name: &str, value: &'a [Token]) -> Option<Cow<'a, [Token]>> {
    if name.starts_with("--") || crate::cssom::is_wide(value) || crate::substitute::is_pending(value) {
        return Some(value.into());
    }
    if crate::math::has_stray_anchor(name, value) {
        return None;
    }
    if matches!(name, "mask" | "-webkit-mask") {
        return crate::cssom::mask(value).map(|v| crate::tokenizer::tokenize(&v).into());
    }
    let name = if table().contains_key(name) { name } else { crate::cssom::canonical(name) };
    if name == "font-family" && crate::fonts::families(value).is_none() {
        return None;
    }
    match table().get(name) {
        Some(n) => arranged(n, value, false).and_then(|mut v| {
            if name.contains("rule") && crate::cssom::commas(value).into_iter().filter(|t| matches!(crate::parser::trim(t), [Token::Function(_), Token::Ident(k), ..] if k.eq_ignore_ascii_case("auto"))).count() > 1 {
                return None;
            }
            if name.starts_with("font-") {
                v = tidy_font(name, v)?;
            }
            Some(tidy(name, v).into())
        }),
        None => Some(value.into()),
    }
}

/// The same for a value of a descriptor, whose entry in the table is `key`.
pub fn arrange_as(name: &str, key: &str, value: &[Token]) -> Option<Vec<Token>> {
    tidy_font(name, arranged(table().get(key)?, value, false)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::tokenize;

    #[test]
    fn whole_table_is_sound() {
        fn walk(n: &Node) {
            match n {
                Node::Of(k) => assert!(table().contains_key(&**k), "{k}"),
                Node::Call(_, Some(n)) => walk(n),
                Node::Many { of, .. } | Node::Gone(of) => walk(of),
                Node::Seq(l) | Node::All(l) | Node::Any(l, _) | Node::One(l) => l.iter().for_each(walk),
                _ => {}
            }
        }
        table().values().for_each(walk);
    }
    #[test]
    fn usual_order() {
        let is = |name: &str, v: &str, out: &str| {
            assert_eq!(crate::cssom::token_text(&arrange(name, &tokenize(v)).expect("a valid value")), out, "{name}: {v}")
        };
        is("box-shadow", "inset 1px 0 red, 2px 2px", "red 1px 0px inset, 2px 2px");
        is("text-decoration-line", "overline underline", "underline overline");
        is("scroll-snap-type", "x proximity", "x");
        is("text-wrap", "wrap auto", "wrap");
        is("flex", "3px 1 2", "1 2 3px");
        is("scroll-padding", "1px 2px 1px 2px", "1px 2px");
        is("filter", "grayscale(300%) blur(0)", "grayscale(100%) blur(0px)");
        is("object-position", "top", "center top");
    }
    #[test]
    fn values() {
        let is = |name: &str, v: &str| check(name, &tokenize(v)).expect("a known name");
        assert!(is("width", "calc(-1px)") && is("width", "0") && !is("width", "-1px") && !is("width", "1px 2px"));
        assert!(is("flex", "1 2 3px") && is("flex", "3px 1") && !is("flex", "1 3px 2") && !is("flex", "5px 7%"));
        assert!(is("box-shadow", "red 1px 2px, inset 1px 2px 3px 4px") && !is("box-shadow", "1px 2px -3px"));
        assert!(is("scroll-snap-type", "x mandatory") && !is("scroll-snap-type", "mandatory x"));
        assert!(is("object-position", "right 3% bottom 1px") && !is("object-position", "right 3% center"));
    }
}
