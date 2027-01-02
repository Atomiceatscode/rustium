//! Counter styles: how numbers and markers of lists are written (CSS Counter
//! Styles Level 3).
use crate::cssom::{escape, quoted};
use crate::parser::{trim, Declaration};
use crate::style::ListStyle;
use crate::tokenizer::Token;
use crate::values::{Cursor, Units};
use rustium_dom::quick::HashMap;
use std::rc::Rc;

/// An `@counter-style` rule.
#[derive(Clone, Debug, PartialEq)]
pub struct CounterRule {
    pub name: Rc<str>,
    pub media: Vec<Rc<[Token]>>,
    pub layer: Option<Rc<str>>,
    own: Descriptors,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Descriptors {
    system: Option<System>,
    negative: Option<(Rc<str>, Rc<str>)>,
    prefix: Option<Rc<str>>,
    suffix: Option<Rc<str>>,
    /// No list means `auto`.
    range: Option<Option<Vec<(i64, i64)>>>,
    pad: Option<(usize, Rc<str>)>,
    fallback: Option<Rc<str>>,
    symbols: Vec<Rc<str>>,
    additive: Vec<(i64, Rc<str>)>,
}

#[derive(Clone, Debug, PartialEq)]
enum System {
    Cyclic,
    Numeric,
    Alphabetic,
    Symbolic,
    Additive,
    Fixed(i64),
    Extends(Rc<str>),
    /// The ways to write numbers that rules cannot describe.
    Chinese { digits: &'static str, units: &'static str, informal: bool },
    Korean { digits: &'static str, units: &'static str },
    Ethiopic,
}

/// A style with everything settled.
#[derive(Clone, Debug, PartialEq)]
pub struct CounterStyle {
    system: System,
    negative: (Rc<str>, Rc<str>),
    prefix: Rc<str>,
    suffix: Rc<str>,
    range: Option<Vec<(i64, i64)>>,
    pad: (usize, Rc<str>),
    fallback: Rc<str>,
    symbols: Vec<Rc<str>>,
    additive: Vec<(i64, Rc<str>)>,
}

/// The counter styles that the rules of a page define.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CounterStyles(HashMap<Rc<str>, Rc<CounterStyle>>);

// ---- descriptors -------------------------------------------------------

fn symbol(t: &Token) -> Option<Rc<str>> {
    match t {
        Token::String(s) => Some(s.clone()),
        Token::Ident(s) if !is_wide(s) => Some(s.clone()),
        _ => None,
    }
}
fn is_wide(n: &str) -> bool {
    ["initial", "inherit", "unset", "revert", "revert-layer", "default"].iter().any(|w| n.eq_ignore_ascii_case(w))
}
/// The name of a style, as rules and properties refer to it.
pub(crate) fn style_name(n: &str) -> Option<Rc<str>> {
    if n.eq_ignore_ascii_case("none") || is_wide(n) {
        return None;
    }
    let lower = n.to_ascii_lowercase();
    Some(if known(&lower).is_some() { lower.into() } else { n.into() })
}
/// Whether browsers bring a style of this name.
pub(crate) fn is_known(lower: &str) -> bool {
    known(lower).is_some()
}
/// A name that rules may define.
pub fn rule_name(prelude: &[Token]) -> Option<Rc<str>> {
    let [Token::Ident(n)] = trim(prelude) else { return None };
    let fixed = ["decimal", "disc", "square", "circle", "disclosure-open", "disclosure-closed"];
    style_name(n).filter(|n| !fixed.contains(&&**n))
}

fn integer(c: &mut Cursor) -> Option<i64> {
    let written = matches!(c.peek(), Some(Token::Number(_)));
    let n = c.number()?;
    (!written || n.fract() == 0.0).then_some(n.round() as i64)
}

/// A symbol as it is written.
fn show(t: &Token) -> Option<String> {
    match t {
        Token::Ident(s) => Some(escape(s)),
        Token::String(s) => Some(quoted(s)),
        _ => None,
    }
}

/// Reads one descriptor and returns how scripts see it.
fn read(d: &mut Descriptors, name: &str, value: &[Token]) -> Option<String> {
    let mut c = Cursor::new(trim(value), Units::default());
    let c = &mut c;
    let out = match name {
        "system" => {
            let kind = c.ident()?;
            let (system, text) = match kind.as_str() {
                "cyclic" => (System::Cyclic, kind),
                "numeric" => (System::Numeric, kind),
                "alphabetic" => (System::Alphabetic, kind),
                "symbolic" => (System::Symbolic, kind),
                "additive" => (System::Additive, kind),
                "fixed" => {
                    if c.done() {
                        (System::Fixed(1), kind)
                    } else {
                        let n = integer(c)?;
                        (System::Fixed(n), format!("fixed {n}"))
                    }
                }
                "extends" => {
                    let Token::Ident(n) = c.bump()? else { return None };
                    let n = style_name(n)?;
                    let text = format!("extends {}", escape(&n));
                    (System::Extends(n), text)
                }
                _ => return None,
            };
            c.done().then_some(())?;
            d.system = Some(system);
            text
        }
        "negative" => {
            let t = c.bump()?;
            let a = symbol(t)?;
            let mut text = show(t)?;
            let mut b: Rc<str> = "".into();
            if let Some(t) = c.bump() {
                b = symbol(t)?;
                text = format!("{text} {}", show(t)?);
            }
            c.done().then_some(())?;
            d.negative = Some((a, b));
            text
        }
        "prefix" | "suffix" => {
            let t = c.bump()?;
            let s = symbol(t).filter(|_| c.done())?;
            *if name == "prefix" { &mut d.prefix } else { &mut d.suffix } = Some(s);
            show(t)?
        }
        "range" => {
            if c.eat_ident("auto") {
                c.done().then_some(())?;
                d.range = Some(None);
                "auto".into()
            } else {
                let (mut list, mut text) = (Vec::new(), Vec::new());
                loop {
                    let mut end = |far: i64| {
                        if c.eat_ident("infinite") {
                            return Some((far, "infinite".to_string()));
                        }
                        integer(c).map(|n| (n, n.to_string()))
                    };
                    let (a, b) = (end(i64::MIN)?, end(i64::MAX)?);
                    (a.0 <= b.0).then_some(())?;
                    list.push((a.0, b.0));
                    text.push(format!("{} {}", a.1, b.1));
                    if !c.eat(&Token::Comma) {
                        break;
                    }
                }
                c.done().then_some(())?;
                d.range = Some(Some(list));
                text.join(", ")
            }
        }
        "pad" => {
            let (n, s, text) = weighted(c)?;
            c.done().then_some(())?;
            d.pad = Some((n as usize, s));
            text
        }
        "fallback" => {
            let Token::Ident(n) = c.bump()? else { return None };
            let n = style_name(n).filter(|_| c.done())?;
            let text = escape(&n);
            d.fallback = Some(n);
            text
        }
        "symbols" => {
            let (mut list, mut text) = (Vec::new(), Vec::new());
            while let Some(t) = c.bump() {
                list.push(symbol(t)?);
                text.push(show(t)?);
            }
            (!list.is_empty()).then_some(())?;
            d.symbols = list;
            text.join(" ")
        }
        "additive-symbols" => {
            let (mut list, mut text) = (Vec::<(i64, Rc<str>)>::new(), Vec::new());
            loop {
                let (n, s, t) = weighted(c)?;
                list.last().is_none_or(|l| l.0 > n).then_some(())?;
                list.push((n, s));
                text.push(t);
                if !c.eat(&Token::Comma) {
                    break;
                }
            }
            c.done().then_some(())?;
            d.additive = list;
            text.join(", ")
        }
        "speak-as" => {
            let Token::Ident(n) = c.bump()? else { return None };
            let known = ["auto", "bullets", "numbers", "words", "spell-out"];
            c.done().then_some(())?;
            match known.into_iter().find(|k| n.eq_ignore_ascii_case(k)) {
                Some(k) => k.into(),
                None => escape(&style_name(n)?),
            }
        }
        _ => return None,
    };
    Some(out)
}
/// A number and a symbol, in either order.
fn weighted(c: &mut Cursor) -> Option<(i64, Rc<str>, String)> {
    let first = c.peek().filter(|t| symbol(t).is_some());
    if first.is_some() {
        c.bump();
    }
    let n = integer(c).filter(|n| *n >= 0)?;
    let t = match first {
        Some(t) => t,
        None => c.bump()?,
    };
    Some((n, symbol(t)?, format!("{n} {}", show(t)?)))
}

/// A descriptor as scripts see it, or nothing if it is not valid.
pub fn descriptor(name: &str, value: &[Token]) -> Option<String> {
    read(&mut Descriptors::default(), name, value)
}

impl CounterRule {
    pub(crate) fn new(
        prelude: &[Token],
        list: &[Declaration],
        media: &[Rc<[Token]>],
        layer: &Option<Rc<str>>,
    ) -> Option<CounterRule> {
        let name = rule_name(prelude)?;
        let mut own = Descriptors::default();
        for d in list.iter().filter(|d| !d.important) {
            read(&mut own, &d.name, &d.value);
        }
        own.is_valid().then(|| CounterRule { name, media: media.to_vec(), layer: layer.clone(), own })
    }
}

impl Descriptors {
    fn is_valid(&self) -> bool {
        match self.system.as_ref().unwrap_or(&System::Symbolic) {
            System::Cyclic | System::Symbolic | System::Fixed(_) => !self.symbols.is_empty(),
            System::Numeric | System::Alphabetic => self.symbols.len() > 1,
            System::Additive => !self.additive.is_empty(),
            System::Extends(_) => self.symbols.is_empty() && self.additive.is_empty(),
            _ => true,
        }
    }

    /// Fills in what is not given, from another style if it extends one.
    fn settle(&self, base: Option<&CounterStyle>) -> CounterStyle {
        let mut s = match base {
            Some(b) => b.clone(),
            None => CounterStyle {
                system: self.system.clone().unwrap_or(System::Symbolic),
                negative: ("-".into(), "".into()),
                prefix: "".into(),
                suffix: ". ".into(),
                range: None,
                pad: (0, "".into()),
                fallback: "decimal".into(),
                symbols: self.symbols.clone(),
                additive: self.additive.clone(),
            },
        };
        if let Some(v) = &self.negative {
            s.negative = v.clone();
        }
        if let Some(v) = &self.prefix {
            s.prefix = v.clone();
        }
        if let Some(v) = &self.suffix {
            s.suffix = v.clone();
        }
        if let Some(v) = &self.range {
            s.range = v.clone();
        }
        if let Some(v) = &self.pad {
            s.pad = v.clone();
        }
        if let Some(v) = &self.fallback {
            s.fallback = v.clone();
        }
        s
    }
}

// ---- writing numbers ---------------------------------------------------

impl CounterStyle {
    /// What `symbols()` stands for.
    pub(crate) fn from_symbols(kind: &str, symbols: Vec<Rc<str>>) -> Option<CounterStyle> {
        let system = match kind {
            "cyclic" => System::Cyclic,
            "numeric" => System::Numeric,
            "alphabetic" => System::Alphabetic,
            "symbolic" => System::Symbolic,
            "fixed" => System::Fixed(1),
            _ => return None,
        };
        let d = Descriptors { system: Some(system), symbols, suffix: Some(" ".into()), ..Default::default() };
        d.is_valid().then(|| d.settle(None))
    }
    /// `symbols()` as it is written.
    pub(crate) fn text(&self) -> String {
        let kind = match self.system {
            System::Cyclic => "cyclic ",
            System::Numeric => "numeric ",
            System::Alphabetic => "alphabetic ",
            System::Fixed(_) => "fixed ",
            _ => "",
        };
        format!("symbols({kind}{})", self.symbols.iter().map(|s| quoted(s)).collect::<Vec<_>>().join(" "))
    }

    fn covers(&self, v: i64) -> bool {
        match &self.range {
            Some(l) => l.iter().any(|r| (r.0..=r.1).contains(&v)),
            None => match self.system {
                System::Alphabetic | System::Symbolic | System::Ethiopic => v > 0,
                System::Additive => v >= 0,
                _ => true,
            },
        }
    }

    fn write(&self, v: i64) -> Option<String> {
        if !self.covers(v) {
            return None;
        }
        let signed = !matches!(self.system, System::Cyclic | System::Fixed(_));
        let minus = signed && v < 0;
        let mut n = if signed { v.abs() } else { v };
        let all = &self.symbols;
        let len = all.len() as i64;
        let mut s = String::new();
        let mut digits: Vec<&str> = Vec::new();
        match &self.system {
            System::Cyclic => s.push_str(&all[(n - 1).rem_euclid(len) as usize]),
            System::Fixed(first) => s.push_str(all.get(usize::try_from(n - first).ok()?)?),
            System::Numeric => loop {
                digits.push(&all[(n % len) as usize]);
                n /= len;
                if n == 0 {
                    break;
                }
            },
            System::Alphabetic => {
                (n > 0).then_some(())?;
                while n > 0 {
                    n -= 1;
                    digits.push(&all[(n % len) as usize]);
                    n /= len;
                }
            }
            System::Symbolic => {
                let times = (n + len - 1) / len;
                // Nobody can read more than that.
                (1..=120).contains(&times).then_some(())?;
                s = all[((n - 1) % len) as usize].repeat(times as usize);
            }
            System::Additive => {
                if n == 0 {
                    s.push_str(&self.additive.iter().find(|a| a.0 == 0)?.1);
                }
                for (w, t) in self.additive.iter().filter(|a| a.0 > 0) {
                    let times = n / w;
                    if times > 120 {
                        return None;
                    }
                    s.push_str(&t.repeat(times as usize));
                    n -= times * w;
                }
                (n == 0).then_some(())?;
            }
            System::Chinese { digits, units, informal } => s = chinese(n, digits, units, *informal),
            System::Ethiopic => {
                (n > 0).then_some(())?;
                s = ethiopic(n);
            }
            System::Korean { digits, units } => s = korean(n, digits, units),
            System::Extends(_) => return None,
        }
        s.extend(digits.into_iter().rev());
        let mut count = clusters(&s);
        if minus {
            count += clusters(&self.negative.0) + clusters(&self.negative.1);
        }
        if self.pad.0 > count {
            s = self.pad.1.repeat((self.pad.0 - count).min(120)) + &s;
        }
        if minus {
            s = format!("{}{s}{}", self.negative.0, self.negative.1);
        }
        Some(s)
    }
}

/// How many characters somebody would count.
fn clusters(s: &str) -> usize {
    let joins = |c: char| matches!(c as u32, 0x300..=0x36f | 0x200d | 0xfe00..=0xfe0f | 0x20d0..=0x20ff | 0x1f3fb..=0x1f3ff);
    s.chars().filter(|&c| !joins(c)).count()
}

fn chinese(n: i64, digits: &str, units: &str, informal: bool) -> String {
    let digits: Vec<char> = digits.chars().collect();
    let units: Vec<char> = units.chars().collect();
    if n == 0 {
        return digits[0].into();
    }
    let mut s = String::new();
    let mut zero = false;
    // Groups of four digits, each with a unit of its own.
    for group in (0..5u32).rev() {
        let part = n / 10i64.pow(group * 4) % 10_000;
        if part == 0 {
            zero |= !s.is_empty();
            continue;
        }
        for place in (0..4u32).rev() {
            let d = (part / 10i64.pow(place) % 10) as usize;
            if d == 0 {
                zero |= !s.is_empty();
                continue;
            }
            if std::mem::take(&mut zero) {
                s.push(digits[0]);
            }
            if !(informal && place == 1 && d == 1 && part < 20) {
                s.push(digits[d]);
            }
            if place > 0 {
                s.push(units[place as usize - 1]);
            }
        }
        if group > 0 {
            s.push(units[group as usize + 2]);
        }
        // Zeros at its end are of no interest to the next one.
        zero = false;
    }
    s
}

fn korean(n: i64, digits: &str, units: &str) -> String {
    let digits: Vec<char> = digits.chars().collect();
    let units: Vec<char> = units.chars().collect();
    if n == 0 {
        return digits[0].into();
    }
    let mut parts = Vec::new();
    for group in (0..5u32).rev() {
        let part = n / 10i64.pow(group * 4) % 10_000;
        let mut s = String::new();
        for place in (0..4u32).rev() {
            let d = (part / 10i64.pow(place) % 10) as usize;
            if d > 0 {
                s.push(digits[d]);
                s.extend(place.checked_sub(1).map(|p| units[p as usize]));
            }
        }
        if part > 0 {
            s.extend((group > 0).then(|| units[group as usize + 2]));
            parts.push(s);
        }
    }
    parts.join(" ")
}

fn ethiopic(n: i64) -> String {
    if n == 1 {
        return "\u{1369}".into();
    }
    let mut groups = Vec::new();
    let mut rest = n;
    while rest > 0 {
        groups.push(rest % 100);
        rest /= 100;
    }
    let mut s = String::new();
    let last = groups.len() - 1;
    for (i, &g) in groups.iter().enumerate().rev() {
        let odd = i % 2 == 1;
        if g != 0 && !(g == 1 && (i == last || odd)) {
            s.extend((g >= 10).then(|| char::from_u32(0x1371 + (g / 10) as u32)).flatten());
            s.extend((g % 10 > 0).then(|| char::from_u32(0x1368 + (g % 10) as u32)).flatten());
        }
        if odd && g != 0 {
            s.push('\u{137b}');
        }
        if !odd && i > 0 {
            s.push('\u{137c}');
        }
    }
    s
}

// ---- known styles ------------------------------------------------------

/// Ten digits in a row, by the first of them.
const DIGITS: [(&str, u32); 18] = [
    ("arabic-indic", 0x660), ("bengali", 0x9e6), ("cambodian", 0x17e0), ("khmer", 0x17e0), ("devanagari", 0x966),
    ("gujarati", 0xae6), ("gurmukhi", 0xa66), ("kannada", 0xce6), ("lao", 0xed0), ("malayalam", 0xd66),
    ("mongolian", 0x1810), ("myanmar", 0x1040), ("oriya", 0xb66), ("persian", 0x6f0), ("tamil", 0xbe6),
    ("telugu", 0xc66), ("thai", 0xe50), ("tibetan", 0xf20),
];
/// Styles that go through a list of characters.
const LISTS: [(&str, &str, &str, &str); 24] = [
    ("hangul", "alphabetic", "가나다라마바사아자차카타파하", ". "),
    ("hangul-consonant", "alphabetic", "ㄱㄴㄷㄹㅁㅂㅅㅇㅈㅊㅋㅌㅍㅎ", ". "),
    ("ethiopic-halehame", "alphabetic", "ሀለሐመሠረሰቀበተኀነአከወዐዘየደገጠጰጸፀፈፐ", "፦"),
    ("ethiopic-halehame-am", "alphabetic", "ሀለሐመሠረሰሸቀበተቸኀነኘአከኸወዐዘዠየደጀገጠጨጰጸፀፈፐ", "፦"),
    ("ethiopic-halehame-ti-er", "alphabetic", "ሀለሐመረሰሸቀቐበተቸነኘአከኸወዐዘዠየደጀገጠጨጰጸፈፐ", "፦"),
    ("ethiopic-halehame-ti-et", "alphabetic", "ሀለሐመሠረሰሸቀቐበተቸኀነኘአከኸወዐዘዠየደጀገጠጨጰጸፀፈፐ", "፦"),
    ("decimal", "numeric", "0123456789", ". "),
    ("lower-alpha", "alphabetic", "abcdefghijklmnopqrstuvwxyz", ". "),
    ("lower-latin", "alphabetic", "abcdefghijklmnopqrstuvwxyz", ". "),
    ("upper-alpha", "alphabetic", "ABCDEFGHIJKLMNOPQRSTUVWXYZ", ". "),
    ("upper-latin", "alphabetic", "ABCDEFGHIJKLMNOPQRSTUVWXYZ", ". "),
    ("lower-greek", "alphabetic", "αβγδεζηθικλμνξοπρστυφχψω", ". "),
    ("cjk-decimal", "numeric", "〇一二三四五六七八九", "、"),
    ("hiragana", "alphabetic", "あいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめもやゆよらりるれろわゐゑをん", "、"),
    ("hiragana-iroha", "alphabetic", "いろはにほへとちりぬるをわかよたれそつねならむうゐのおくやまけふこえてあさきゆめみしゑひもせす", "、"),
    ("katakana", "alphabetic", "アイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワヰヱヲン", "、"),
    ("katakana-iroha", "alphabetic", "イロハニホヘトチリヌルヲワカヨタレソツネナラムウヰノオクヤマケフコエテアサキユメミシヱヒモセス", "、"),
    ("cjk-earthly-branch", "fixed", "子丑寅卯辰巳午未申酉戌亥", "、"),
    ("cjk-heavenly-stem", "fixed", "甲乙丙丁戊己庚辛壬癸", "、"),
    ("disc", "cyclic", "•", " "),
    ("circle", "cyclic", "◦", " "),
    ("square", "cyclic", "▪", " "),
    ("disclosure-open", "cyclic", "▾", " "),
    ("disclosure-closed", "cyclic", "▸", " "),
];
/// Additive systems of digits and units: digits from zero, then ten, a
/// hundred and a thousand, whether a one is written before those, the
/// suffix, and what stands before negative numbers.
type WithUnits = (&'static str, &'static str, &'static str, bool, &'static str, &'static str);
const UNITS: [WithUnits; 5] = [
    ("japanese-informal", "〇一二三四五六七八九", "十百千", false, "、", "マイナス"),
    ("japanese-formal", "零壱弐参四伍六七八九", "拾百阡", true, "、", "マイナス"),
    ("korean-hangul-formal", "영일이삼사오육칠팔구", "십백천만억조", true, ", ", "마이너스  "),
    ("korean-hanja-informal", "零一二三四五六七八九", "十百千", false, ", ", "마이너스  "),
    ("korean-hanja-formal", "零壹貳參四五六七八九", "拾百仟萬億兆", true, ", ", "마이너스  "),
];
const CHINESE: [(&str, &str, &str, bool, &str); 5] = [
    ("simp-chinese-informal", "零一二三四五六七八九", "十百千万亿兆", true, "负"),
    ("simp-chinese-formal", "零壹贰叁肆伍陆柒捌玖", "拾佰仟万亿兆", false, "负"),
    ("trad-chinese-informal", "零一二三四五六七八九", "十百千萬億兆", true, "負"),
    ("trad-chinese-formal", "零壹貳參肆伍陸柒捌玖", "拾佰仟萬億兆", false, "負"),
    ("cjk-ideographic", "零一二三四五六七八九", "十百千萬億兆", true, "負"),
];
const ROMAN: [(i64, &str); 13] = [
    (1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"),
    (9, "ix"), (5, "v"), (4, "iv"), (1, "i"),
];
/// From ten thousand down to one.
const GEORGIAN: [u32; 37] = [
    0x10f5, 0x10f0, 0x10ef, 0x10f4, 0x10ee, 0x10ed, 0x10ec, 0x10eb, 0x10ea, 0x10e9, 0x10e8, 0x10e7, 0x10e6, 0x10e5,
    0x10e4, 0x10f3, 0x10e2, 0x10e1, 0x10e0, 0x10df, 0x10de, 0x10dd, 0x10f2, 0x10dc, 0x10db, 0x10da, 0x10d9, 0x10d8,
    0x10d7, 0x10f1, 0x10d6, 0x10d5, 0x10d4, 0x10d3, 0x10d2, 0x10d1, 0x10d0,
];
const HEBREW: [(i64, &str); 27] = [
    (400, "\u{5ea}"), (300, "\u{5e9}"), (200, "\u{5e8}"), (100, "\u{5e7}"), (90, "\u{5e6}"), (80, "\u{5e4}"),
    (70, "\u{5e2}"), (60, "\u{5e1}"), (50, "\u{5e0}"), (40, "\u{5de}"), (30, "\u{5dc}"), (20, "\u{5db}"),
    (19, "\u{5d9}\u{5d8}"), (18, "\u{5d9}\u{5d7}"), (17, "\u{5d9}\u{5d6}"), (16, "\u{5d8}\u{5d6}"),
    (15, "\u{5d8}\u{5d5}"), (10, "\u{5d9}"), (9, "\u{5d8}"), (8, "\u{5d7}"), (7, "\u{5d6}"), (6, "\u{5d5}"),
    (5, "\u{5d4}"), (4, "\u{5d3}"), (3, "\u{5d2}"), (2, "\u{5d1}"), (1, "\u{5d0}"),
];

fn known(name: &str) -> Option<Rc<CounterStyle>> {
    thread_local!(static ALL: HashMap<&'static str, Rc<CounterStyle>> = predefined());
    ALL.with(|a| a.get(name).cloned())
}

fn predefined() -> HashMap<&'static str, Rc<CounterStyle>> {
    let mut all = HashMap::default();
    let mut add = |name: &'static str, d: Descriptors| drop(all.insert(name, Rc::new(d.settle(None))));
    let each = |s: &str| s.chars().map(|c| Rc::from(c.to_string())).collect::<Vec<Rc<str>>>();
    let one = |c: u32| char::from_u32(c).map_or_else(|| Rc::from(""), |c| Rc::from(c.to_string()));
    let cjk = || Some(Rc::from("cjk-decimal"));
    for (name, first) in DIGITS {
        let symbols = (0..10).map(|i| one(first + i)).collect();
        add(name, Descriptors { system: Some(System::Numeric), symbols, ..Default::default() });
    }
    for (name, kind, list, suffix) in LISTS {
        let system = match kind {
            "numeric" => System::Numeric,
            "alphabetic" => System::Alphabetic,
            "fixed" => System::Fixed(1),
            _ => System::Cyclic,
        };
        let mut d = Descriptors { symbols: each(list), suffix: Some(suffix.into()), ..Default::default() };
        if name == "cjk-decimal" {
            d.range = Some(Some(vec![(0, i64::MAX)]));
        } else if kind == "fixed" {
            d.fallback = cjk();
        }
        d.system = Some(system);
        add(name, d);
    }
    let symbols = each("0123456789");
    add("decimal-leading-zero", Descriptors { system: Some(System::Numeric), symbols, pad: Some((2, "0".into())), ..Default::default() });

    let weights = |from: i64| {
        let mut out = Vec::new();
        let mut unit = from;
        while unit > 0 {
            out.extend((1..10).rev().map(|d| d * unit));
            unit /= 10;
        }
        out
    };
    for (name, digits, units, all, suffix, minus) in UNITS {
        if units.chars().count() > 3 {
            let (suffix, negative) = (Some(suffix.into()), Some((minus.into(), "".into())));
            let system = Some(System::Korean { digits, units });
            add(name, Descriptors { system, suffix, negative, fallback: cjk(), ..Default::default() });
            continue;
        }
        let (digits, units) = (each(digits), each(units));
        let mut additive = Vec::new();
        for w in weights(1000) {
            let place = w.ilog10() as usize;
            let d = (w / 10i64.pow(place as u32)) as usize;
            let mut s = if place == 0 || d > 1 || all { digits[d].to_string() } else { String::new() };
            if place > 0 {
                s += &units[place - 1];
            }
            additive.push((w, Rc::from(s)));
        }
        additive.push((0, digits[0].clone()));
        let range = Some(Some(vec![(-9999, 9999)]));
        let (suffix, negative) = (Some(suffix.into()), Some((minus.into(), "".into())));
        add(name, Descriptors { system: Some(System::Additive), range, additive, suffix, negative, fallback: cjk(), ..Default::default() });
    }
    for (name, digits, units, informal, minus) in CHINESE {
        let (suffix, negative) = (Some("、".into()), Some((minus.into(), "".into())));
        let system = Some(System::Chinese { digits, units, informal });
        add(name, Descriptors { system, suffix, negative, fallback: cjk(), ..Default::default() });
    }
    add("ethiopic-numeric", Descriptors { system: Some(System::Ethiopic), suffix: Some("/ ".into()), ..Default::default() });

    let mut sum = |name, max, additive: Vec<(i64, Rc<str>)>| {
        let range = Some(Some(vec![(1, max)]));
        add(name, Descriptors { system: Some(System::Additive), range, additive, ..Default::default() })
    };
    sum("lower-roman", 3999, ROMAN.iter().map(|&(n, s)| (n, s.into())).collect());
    sum("upper-roman", 3999, ROMAN.iter().map(|&(n, s)| (n, s.to_ascii_uppercase().into())).collect());
    let armenian = |first: u32| weights(1000).into_iter().map(|w| {
        let place = w.ilog10();
        (w, one(first + place * 9 + (w / 10i64.pow(place)) as u32 - 1))
    }).collect::<Vec<_>>();
    sum("armenian", 9999, armenian(0x531));
    sum("upper-armenian", 9999, armenian(0x531));
    sum("lower-armenian", 9999, armenian(0x561));
    sum("georgian", 19_999, std::iter::once(10_000).chain(weights(1000)).zip(GEORGIAN.map(one)).collect());
    let thousand = |n: i64| HEBREW.iter().find(|h| h.0 == n).map(|h| (n * 1000, Rc::from(format!("{}\u{5f3}", h.1))));
    let high = (1..=10).rev().filter_map(thousand);
    sum("hebrew", 10_999, high.chain(HEBREW.iter().map(|&(n, s)| (n, s.into()))).collect());
    all
}

impl CounterStyles {
    /// Later rules replace earlier ones.
    pub(crate) fn new<'a>(rules: impl Iterator<Item = &'a CounterRule>) -> CounterStyles {
        let rules: HashMap<Rc<str>, &Descriptors> = rules.map(|r| (r.name.clone(), &r.own)).collect();
        let mut done = CounterStyles::default();
        for name in rules.keys() {
            // The chain of styles that extend others.
            let mut chain = vec![name.clone()];
            while let Some(System::Extends(n)) = chain.last().and_then(|n| rules.get(n)).and_then(|d| d.system.as_ref()) {
                if let Some(i) = chain.iter().position(|c| c == n) {
                    // All in a circle are based on decimal numbers.
                    chain.truncate(i + 1);
                    chain.push("decimal".into());
                    break;
                }
                chain.push(n.clone());
            }
            let mut style: Option<Rc<CounterStyle>> = None;
            for n in chain.iter().rev() {
                style = Some(match rules.get(n) {
                    Some(d) => Rc::new(d.settle(style.as_deref())),
                    None => known(n).or_else(|| known("decimal")).expect("decimal is always there"),
                });
            }
            done.0.extend(style.map(|s| (name.clone(), s)));
        }
        done
    }

    fn get(&self, name: &str) -> Rc<CounterStyle> {
        self.0.get(name).cloned().or_else(|| known(name)).or_else(|| known("decimal")).expect("decimal is always there")
    }

    fn write(&self, s: &CounterStyle, v: i64) -> String {
        if let Some(t) = s.write(v) {
            return t;
        }
        let mut seen: Vec<Rc<str>> = Vec::new();
        let mut next = s.fallback.clone();
        while !seen.contains(&next) {
            let s = self.get(&next);
            if let Some(t) = s.write(v) {
                return t;
            }
            seen.push(std::mem::replace(&mut next, s.fallback.clone()));
        }
        v.to_string()
    }

    fn style_of(&self, l: &ListStyle) -> Option<Rc<CounterStyle>> {
        Some(match l {
            ListStyle::None | ListStyle::Text(_) => return None,
            ListStyle::Symbols(s) => s.clone(),
            ListStyle::Named(n) => self.get(n),
            l => self.get(l.name()),
        })
    }

    /// The value of a counter, as `counter()` shows it.
    pub fn counter(&self, l: &ListStyle, v: i32) -> String {
        match l {
            ListStyle::Text(t) => t.to_string(),
            l => self.style_of(l).map_or_else(String::new, |s| self.write(&s, v as i64)),
        }
    }
    /// The marker of a list item.
    pub fn marker(&self, l: &ListStyle, v: i32) -> String {
        match l {
            ListStyle::Text(t) => t.to_string(),
            l => {
                let around = |s: Rc<CounterStyle>| format!("{}{}{}", s.prefix, self.write(&s, v as i64), s.suffix);
                self.style_of(l).map_or_else(String::new, around)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        let all = CounterStyles::default();
        let c = |n: &str, v| all.counter(&ListStyle::Named(n.into()), v);
        assert_eq!(c("lower-alpha", 28), "ab");
        assert_eq!(c("upper-alpha", 26), "Z");
        assert_eq!(c("upper-roman", 1994), "MCMXCIV");
        assert_eq!(c("lower-roman", 0), "0");
        assert_eq!(c("decimal-leading-zero", 3), "03");
        assert_eq!(c("decimal-leading-zero", -5), "-5");
        assert_eq!(c("armenian", 1), "\u{531}");
        assert_eq!(c("armenian", 9999), "\u{554}\u{54b}\u{542}\u{539}");
        assert_eq!(c("georgian", 10_001), "\u{10f5}\u{10d0}");
        assert_eq!(c("trad-chinese-informal", 11), "十一");
        assert_eq!(c("simp-chinese-informal", 1001), "一千零一");
        assert_eq!(c("simp-chinese-informal", 120), "一百二十");
        assert_eq!(c("japanese-informal", 1015), "千十五");
        assert_eq!(c("ethiopic-numeric", 100), "\u{137b}");
        assert_eq!(c("ethiopic-numeric", 78_010_092), "\u{1378}\u{1370}\u{137b}\u{1369}\u{137c}\u{137a}\u{136a}");
        assert_eq!(c("hebrew", 1015), "\u{5d0}\u{5f3}\u{5d8}\u{5d5}");
    }

    #[test]
    fn rules() {
        let css = "@counter-style a { system: fixed; symbols: x y; fallback: lower-roman; suffix: ')' }
                   @counter-style b { system: extends a; prefix: '(' }
                   @counter-style c { system: numeric; symbols: x }";
        let s = crate::Stylesheet::parse(css);
        let all = CounterStyles::new(s.counter_styles.iter());
        assert_eq!(all.marker(&ListStyle::Named("b".into()), 2), "(y)");
        assert_eq!(all.marker(&ListStyle::Named("b".into()), 4), "(iv)");
        assert_eq!(all.marker(&ListStyle::Named("c".into()), 4), "4. ");
    }
}
