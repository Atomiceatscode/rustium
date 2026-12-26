//! `Intl` for English. Other languages are not available, which programs can
//! find out as the specification (ECMA-402) provides: requests for them
//! resolve to `en-US`.

use super::date::{self, Parts, DAYS, MONTHS};
use crate::heap::*;
use crate::number;
use crate::string::Str;
use crate::vm::*;
pub(super) use calendars::temporal_to_locale;
use super::temporal::calendar::{Cal, CALENDARS};
use chrono_tz::Tz;
use std::cmp::Ordering;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

/// A formatter or the like, and the function its `format` getter returned.
pub struct IntlObject {
    pub(crate) bound: Value,
    data: Data,
}

enum Data {
    Collator(Collator),
    Number(Box<NumberFormat>),
    Date(Box<DateFormat>),
    Duration(Box<duration::DurationFormat>),
    Plural(NumberFormat, bool),
    List { locale: String, kind: &'static str, style: &'static str },
    Relative { name: String, system: &'static str, style: &'static str, auto: bool },
    Segmenter { locale: String, granularity: &'static str },
    Segments { text: Str, granularity: &'static str },
    SegmentIter { text: Str, list: Vec<Segment>, next: usize, words: bool },
    Names { locale: String, kind: &'static str, style: &'static str, code: bool },
    Locale(Tag),
}

type Text = Vec<(&'static str, String)>;

fn plain(parts: &Text) -> String {
    parts.iter().map(|p| p.1.as_str()).collect()
}
fn part_objects(vm: &mut Vm, parts: Text, more: Option<(&str, Vec<&'static str>)>) -> Value {
    let mut out = Vec::with_capacity(parts.len());
    for (i, (kind, text)) in parts.into_iter().enumerate() {
        let o = vm.new_object();
        let kind = vm.new_str(kind);
        vm.constant(o, "type", kind, WEC);
        let text = vm.new_str(text);
        vm.constant(o, "value", text, WEC);
        if let Some((name, list)) = &more {
            if let Some(s) = list.get(i).filter(|s| !s.is_empty()) {
                let s = vm.new_str(*s);
                vm.constant(o, name, s, WEC);
            }
        }
        out.push(Value::Obj(o));
    }
    Value::Obj(vm.new_array(out))
}

// ---- language tags ----------------------------------------------------

#[derive(Clone, Default, Debug)]
struct Tag {
    language: String,
    script: String,
    region: String,
    variants: Vec<String>,
    /// Keywords of the `u` extension.
    keywords: Vec<(String, String)>,
    /// Other extensions, as they are.
    rest: String,
}

impl Tag {
    /// Checks and normalises a BCP 47 language tag.
    fn parse(s: &str) -> Option<Tag> {
        let all: Vec<String> = s.split('-').map(str::to_ascii_lowercase).collect();
        let alpha = |s: &str, n: std::ops::RangeInclusive<usize>| n.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphabetic());
        let alnum = |s: &str, n: std::ops::RangeInclusive<usize>| n.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric());
        let mut i = 1;
        let mut t = Tag::default();
        if !alpha(&all[0], 2..=3) && !alpha(&all[0], 5..=8) {
            return None;
        }
        t.language = match all[0].as_str() {
            "iw" => "he".into(),
            "in" => "id".into(),
            "ji" => "yi".into(),
            "mo" => "ro".into(),
            _ => all[0].clone(),
        };
        if let Some(s) = all.get(i).filter(|s| alpha(s, 4..=4)) {
            t.script = s[..1].to_ascii_uppercase() + &s[1..];
            i += 1;
        }
        if let Some(s) = all.get(i).filter(|s| alpha(s, 2..=2) || s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit())) {
            t.region = s.to_ascii_uppercase();
            i += 1;
        }
        while let Some(s) = all.get(i).filter(|s| alnum(s, 5..=8) || s.len() == 4 && s.as_bytes()[0].is_ascii_digit() && alnum(s, 4..=4)) {
            if t.variants.contains(s) {
                return None;
            }
            t.variants.push(s.clone());
            i += 1;
        }
        t.variants.sort();
        let mut seen = Vec::new();
        let mut others = Vec::new();
        while let Some(s) = all.get(i) {
            if !alnum(s, 1..=1) || seen.contains(s) {
                return None;
            }
            seen.push(s.clone());
            let start = i;
            i += 1;
            let private = s == "x";
            let from = i;
            while all.get(i).is_some_and(|s| alnum(s, if private { 1 } else { 2 }..=8)) {
                i += 1;
            }
            if i == from {
                return None;
            }
            if s == "u" {
                let mut k: Option<(String, String)> = None;
                for p in &all[from..i] {
                    if p.len() == 2 {
                        t.keywords.extend(k.take());
                        k = Some((p.clone(), String::new()));
                    } else if let Some((_, v)) = &mut k {
                        if !v.is_empty() {
                            v.push('-');
                        }
                        v.push_str(p);
                    }
                }
                t.keywords.extend(k);
                for k in &mut t.keywords {
                    if k.1 == "true" {
                        k.1.clear();
                    }
                }
                t.keywords.sort();
                t.keywords.dedup_by(|a, b| a.0 == b.0);
            } else {
                others.push(all[start..i].join("-"));
            }
            if private {
                break;
            }
        }
        others.sort_by_key(|o| o.starts_with('x'));
        t.rest = others.join("-");
        (i == all.len()).then_some(t)
    }

    fn base(&self) -> String {
        let mut s = self.language.clone();
        for p in [&self.script, &self.region].into_iter().chain(&self.variants) {
            if !p.is_empty() {
                s = s + "-" + p;
            }
        }
        s
    }
    fn keyword(&self, k: &str) -> Option<&str> {
        self.keywords.iter().find(|x| x.0 == k).map(|x| x.1.as_str())
    }
    fn set_keyword(&mut self, k: &str, v: &str) {
        self.keywords.retain(|x| x.0 != k);
        self.keywords.push((k.into(), v.into()));
        self.keywords.sort();
    }
}
impl std::fmt::Display for Tag {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.base())?;
        let private = self.rest.starts_with('x');
        if !self.rest.is_empty() && !private {
            write!(f, "-{}", self.rest)?;
        }
        if !self.keywords.is_empty() {
            f.write_str("-u")?;
            for (k, v) in &self.keywords {
                write!(f, "-{k}")?;
                if !v.is_empty() {
                    write!(f, "-{v}")?;
                }
            }
        }
        if private {
            write!(f, "-{}", self.rest)?;
        }
        Ok(())
    }
}

/// CanonicalizeLocaleList.
fn locale_list(vm: &mut Vm, v: Value) -> Res<Vec<Tag>> {
    let mut out: Vec<Tag> = Vec::new();
    let mut add = |vm: &mut Vm, v: Value| {
        if let Value::Obj(o) = v {
            if let Some(Data::Locale(t)) = data(vm, o) {
                out.push(t.clone());
                return Ok(());
            }
        } else if !matches!(v, Value::Str(_)) {
            return Err(vm.type_error("Incorrect locale information provided"));
        }
        let s = vm.to_text(v)?;
        match Tag::parse(&s) {
            Some(t) => {
                if !out.iter().any(|x| x.to_string() == t.to_string()) {
                    out.push(t);
                }
                Ok(())
            }
            None => Err(vm.range_error(format!("Incorrect locale information provided: {s}"))),
        }
    };
    match v {
        Value::Undefined => {}
        Value::Str(_) => add(vm, v)?,
        Value::Obj(o) if matches!(data(vm, o), Some(Data::Locale(_))) => add(vm, v)?,
        Value::Null => return Err(vm.type_error("Cannot convert undefined or null to object")),
        _ => {
            let o = vm.to_object(v)?;
            for i in 0..vm.length_of(o)? as u64 {
                let k = vm.index_key(i as f64);
                if vm.has_property(o, k)? {
                    let v = vm.get(o, k)?;
                    add(vm, v)?;
                }
            }
        }
    }
    Ok(out)
}

const REGIONS_EN: &[&str] = &["US", "GB", "CA", "AU", "NZ", "IE", "IN", "ZA", "SG", "HK", "PH"];

fn is_supported(t: &Tag) -> bool {
    t.language == "en"
}
/// The best available locale, and the keywords asked for with it.
fn choose(list: &[Tag]) -> (String, Tag) {
    for t in list {
        if is_supported(t) {
            let known = REGIONS_EN.contains(&t.region.as_str());
            return (if known { format!("en-{}", t.region) } else { "en".into() }, t.clone());
        }
    }
    ("en-US".into(), Tag::default())
}
fn day_first(locale: &str) -> bool {
    !matches!(locale, "en" | "en-US" | "en-PH")
}

// ---- options ----------------------------------------------------------

struct Options(Option<ObjId>);

impl Options {
    fn new(vm: &mut Vm, v: Value, coerce: bool) -> Res<Options> {
        Ok(Options(match v {
            Value::Undefined => None,
            Value::Obj(o) => Some(o),
            _ if coerce => Some(vm.to_object(v)?),
            _ => return Err(vm.type_error("Incorrect options information provided")),
        }))
    }
    fn get(&self, vm: &mut Vm, name: &str) -> Res {
        let Some(o) = self.0 else { return Ok(Value::Undefined) };
        let k = vm.heap.key(name);
        vm.get(o, k)
    }
    fn text(&self, vm: &mut Vm, name: &str) -> Res<Option<String>> {
        let v = self.get(vm, name)?;
        if v.is_undefined() {
            return Ok(None);
        }
        vm.to_text(v).map(Some)
    }
    fn one_of(&self, vm: &mut Vm, name: &str, allowed: &[&'static str]) -> Res<Option<&'static str>> {
        let Some(s) = self.text(vm, name)? else { return Ok(None) };
        match allowed.iter().find(|a| **a == s) {
            Some(a) => Ok(Some(a)),
            None => Err(vm.range_error(format!("Value {s} out of range for Intl options property {name}"))),
        }
    }
    fn flag(&self, vm: &mut Vm, name: &str) -> Res<Option<bool>> {
        let v = self.get(vm, name)?;
        Ok(if v.is_undefined() { None } else { Some(vm.truthy(v)) })
    }
    fn number(&self, vm: &mut Vm, name: &str, min: f64, max: f64) -> Res<Option<usize>> {
        let v = self.get(vm, name)?;
        if v.is_undefined() {
            return Ok(None);
        }
        let n = vm.to_number(v)?;
        if !(min..=max).contains(&n) {
            return Err(vm.range_error(format!("{name} value is out of range.")));
        }
        Ok(Some(n.floor() as usize))
    }
}

fn data(vm: &Vm, o: ObjId) -> Option<&Data> {
    match &vm.heap[o].kind {
        Kind::Intl(i) => Some(&i.data),
        _ => None,
    }
}
fn make(vm: &mut Vm, p: P, d: Data) -> Res {
    let kind = Kind::Intl(Box::new(IntlObject { bound: Value::Undefined, data: d }));
    match vm.new_target {
        Value::Obj(t) => vm.create_from(t, p, kind).map(Value::Obj),
        _ => Ok(Value::Obj(vm.new_kind(p, kind))),
    }
}
/// The data of the object a method was called on, if it is the right kind.
macro_rules! this {
    ($vm:expr, $this:expr, $name:literal, $pattern:pat => $out:expr) => {
        match $this.as_obj().and_then(|o| data($vm, o)) {
            Some($pattern) => $out,
            _ => return $vm.incompatible($name, $this),
        }
    };
}
mod calendars;
mod digits;
mod duration;
use digits::{numbering, with_keywords};

fn record(vm: &mut Vm, fields: &[(&str, Value)]) -> Value {
    let o = vm.new_object();
    for &(k, v) in fields {
        if !v.is_undefined() {
            vm.constant(o, k, v, WEC);
        }
    }
    Value::Obj(o)
}

fn supported_locales(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let list = locale_list(vm, arg(args, 0))?;
    let o = Options::new(vm, arg(args, 1), true)?;
    o.one_of(vm, "localeMatcher", &["lookup", "best fit"])?;
    let list: Vec<Value> = list.iter().filter(|t| is_supported(t)).map(|t| vm.new_str(t.to_string())).collect();
    Ok(Value::Obj(vm.new_array(list)))
}

// ---- comparing strings ------------------------------------------------

struct Collator {
    locale: String,
    usage: &'static str,
    sensitivity: &'static str,
    ignore_punctuation: bool,
    numeric: bool,
    case_first: &'static str,
}

/// How characters sort: most punctuation before digits before letters.
const ORDER: &str = "\t\n\u{b}\u{c}\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

const fn ascii_weights() -> [u8; 128] {
    let mut t = [0; 128];
    let o = ORDER.as_bytes();
    let mut i = 0;
    while i < o.len() {
        t[o[i] as usize] = i as u8 + 1;
        i += 1;
    }
    let mut c = 0;
    while c < 10 {
        t[b'0' as usize + c] = 50 + c as u8;
        c += 1;
    }
    c = 0;
    while c < 26 {
        t[b'a' as usize + c] = 60 + c as u8;
        t[b'A' as usize + c] = 60 + c as u8;
        c += 1;
    }
    t
}
static WEIGHTS: [u8; 128] = ascii_weights();

/// Compares as English speakers sort words: letters first, then accents, then
/// case.
pub fn collate(a: &Str, b: &Str) -> Ordering {
    let (primary, _, case) = compare(a, b, false, false);
    primary.then(case)
}

/// The order by letters alone, by letters and accents, and by everything.
fn compare(a: &Str, b: &Str, numeric: bool, ignore_punctuation: bool) -> (Ordering, Ordering, Ordering) {
    use Ordering::Equal;
    if let (Str::Narrow(x), Str::Narrow(y), false, false) = (a, b, numeric, ignore_punctuation) {
        if x.is_ascii() && y.is_ascii() {
            let (mut i, mut j) = (0, 0);
            let mut case = Equal;
            loop {
                while i < x.len() && WEIGHTS[x[i] as usize] == 0 {
                    i += 1;
                }
                while j < y.len() && WEIGHTS[y[j] as usize] == 0 {
                    j += 1;
                }
                if i == x.len() || j == y.len() {
                    let o = (i < x.len()).cmp(&(j < y.len()));
                    return (o, o, case);
                }
                let o = WEIGHTS[x[i] as usize].cmp(&WEIGHTS[y[j] as usize]);
                if o != Equal {
                    return (o, o, o);
                }
                // Lower case goes first.
                case = case.then(y[j].cmp(&x[i]));
                i += 1;
                j += 1;
            }
        }
    }
    let (x, y) = (weights(a, numeric, ignore_punctuation), weights(b, numeric, ignore_punctuation));
    let primary = x.0.cmp(&y.0);
    let accents = primary.then(x.1.cmp(&y.1));
    (primary, accents, accents.then(x.2.cmp(&y.2)))
}

type Weights = (Vec<u32>, Vec<u32>, Vec<u8>);

fn weights(s: &Str, numeric: bool, ignore_punctuation: bool) -> Weights {
    let mut out: Weights = Default::default();
    let text: String = char::decode_utf16(s.units()).map(|c| c.unwrap_or('\u{fffd}')).collect();
    let chars: Vec<char> = text.nfd().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        if numeric && c.is_ascii_digit() {
            let from = i - 1;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let run: Vec<char> = chars[from..i].iter().copied().skip_while(|&c| c == '0').collect();
            out.0.push(0x20_0100 + run.len() as u32);
            out.0.extend(run.iter().map(|&c| 0x20_0000 + c as u32));
            continue;
        }
        if unicode_normalization::char::is_combining_mark(c) {
            // Accents count with their place.
            out.1.extend([out.0.len() as u32, c as u32]);
            continue;
        }
        let expanded = match c {
            'ß' => "ss",
            'æ' => "ae",
            'Æ' => "AE",
            'œ' => "oe",
            'Œ' => "OE",
            'ø' => "o",
            'Ø' => "O",
            'đ' => "d",
            'Đ' => "D",
            'ł' => "l",
            'Ł' => "L",
            'ı' => "i",
            _ => "",
        };
        if !expanded.is_empty() {
            out.1.extend([out.0.len() as u32, c as u32]);
        }
        let mut b = [0; 4];
        let list: &str = if expanded.is_empty() { c.encode_utf8(&mut b) } else { expanded };
        for c in list.chars() {
            let w = match c as u32 {
                u @ 0..128 => match WEIGHTS[u as usize] as u32 {
                    0 => continue,
                    w @ 60.. => 0x30_0000 + w,
                    w @ 50..60 => 0x20_0000 + w - 2,
                    w => w,
                },
                _ if c.is_alphabetic() => 0x30_0100 + c.to_lowercase().next().unwrap_or(c) as u32,
                _ if c.is_numeric() => 0x20_0200 + c as u32,
                u => 0x100 + u,
            };
            if ignore_punctuation && w < 0x20_0000 {
                continue;
            }
            out.0.push(w);
            out.2.push(c.is_uppercase() as u8);
        }
    }
    out
}

impl Collator {
    fn compare(&self, a: &Str, b: &Str) -> Ordering {
        let (primary, accents, all) = compare(a, b, self.numeric, self.ignore_punctuation);
        match self.sensitivity {
            "base" => primary,
            "accent" => accents,
            "case" if accents == all || primary != Ordering::Equal => primary,
            _ if self.case_first == "upper" && accents == Ordering::Equal => all.reverse(),
            _ => all,
        }
    }
}

fn new_collator(vm: &mut Vm, locales: Value, options: Value) -> Res<Collator> {
    let list = locale_list(vm, locales)?;
    let (locale, tag) = choose(&list);
    let o = Options::new(vm, options, true)?;
    let usage = o.one_of(vm, "usage", &["sort", "search"])?.unwrap_or("sort");
    o.one_of(vm, "localeMatcher", &["lookup", "best fit"])?;
    let numeric = o.flag(vm, "numeric")?;
    let first = o.one_of(vm, "caseFirst", &["upper", "lower", "false"])?;
    let sensitivity = o.one_of(vm, "sensitivity", &["base", "accent", "case", "variant"])?.unwrap_or("variant");
    let ignore_punctuation = o.flag(vm, "ignorePunctuation")?.unwrap_or(false);
    Ok(Collator {
        locale,
        usage,
        sensitivity,
        ignore_punctuation,
        numeric: numeric.unwrap_or(tag.keyword("kn").is_some_and(|v| v != "false")),
        case_first: first.unwrap_or(match tag.keyword("kf") {
            Some("upper") => "upper",
            Some("lower") => "lower",
            _ => "false",
        }),
    })
}

/// `String.prototype.localeCompare`.
pub(super) fn locale_compare(vm: &mut Vm, a: &Str, b: &Str, locales: Value, options: Value) -> Res<Ordering> {
    if locales.is_undefined() && options.is_undefined() {
        return Ok(collate(a, b));
    }
    Ok(new_collator(vm, locales, options)?.compare(a, b))
}

// ---- numbers ----------------------------------------------------------

/// Decimal digits, with the point `exp` places after the start.
#[derive(Clone, Debug, PartialEq)]
struct Decimal {
    neg: bool,
    digits: Vec<u8>,
    exp: i32,
}

impl Decimal {
    fn parse(s: &str) -> Decimal {
        let (neg, s) = match s.strip_prefix('-') {
            Some(s) => (true, s),
            None => (false, s),
        };
        let (s, e) = s.split_once('e').unwrap_or((s, "0"));
        let (int, frac) = s.split_once('.').unwrap_or((s, ""));
        let digits = int.bytes().chain(frac.bytes()).map(|b| b - b'0').collect();
        let mut d = Decimal { neg, digits, exp: int.len() as i32 + e.parse::<i32>().unwrap_or(0) };
        d.trim();
        d
    }
    fn trim(&mut self) {
        let zeros = self.digits.iter().take_while(|&&d| d == 0).count();
        self.digits.drain(..zeros);
        self.exp -= zeros as i32;
        while self.digits.last() == Some(&0) {
            self.digits.pop();
        }
        if self.digits.is_empty() {
            self.exp = 0;
        }
    }
    fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }
    /// Keeps this many digits after the point (or before it, if negative).
    fn round(&mut self, places: i32, mode: &str) {
        let keep = self.exp + places;
        if keep >= self.digits.len() as i32 {
            return;
        }
        let k = keep.max(0) as usize;
        let next = if keep < 0 { 0 } else { self.digits[k] };
        let rest = keep < 0 || self.digits[k + 1..].iter().any(|&d| d > 0);
        let half = next.cmp(&5).then(if rest && next == 5 { Ordering::Greater } else { Ordering::Equal });
        let exact = next == 0 && !rest;
        let odd = k > 0 && self.digits[k - 1] % 2 == 1;
        let up = !exact
            && match mode {
                "ceil" => !self.neg,
                "floor" => self.neg,
                "expand" => true,
                "trunc" => false,
                "halfCeil" => half == Ordering::Greater || half == Ordering::Equal && !self.neg,
                "halfFloor" => half == Ordering::Greater || half == Ordering::Equal && self.neg,
                "halfTrunc" => half == Ordering::Greater,
                "halfEven" => half == Ordering::Greater || half == Ordering::Equal && odd,
                _ => half != Ordering::Less,
            };
        self.digits.truncate(k);
        if up {
            let mut i = k;
            loop {
                if i == 0 {
                    self.digits.insert(0, 1);
                    self.exp = if keep < 0 { 1 - places } else { self.exp + 1 };
                    break;
                }
                i -= 1;
                if self.digits[i] < 9 {
                    self.digits[i] += 1;
                    break;
                }
                self.digits[i] = 0;
            }
        }
        self.trim();
    }
    /// Digits before and after the point.
    fn split(&self) -> (String, String) {
        let digit = |i: i32| char::from(b'0' + self.digits.get(i as usize).copied().unwrap_or(0));
        let int: String = (0..self.exp.max(0)).map(digit).collect();
        let zeros = "0".repeat((-self.exp).max(0) as usize);
        let frac: String = (self.exp.max(0)..self.digits.len() as i32).map(digit).collect();
        (if int.is_empty() { "0".into() } else { int }, if self.is_zero() { frac } else { zeros + &frac })
    }
}

#[derive(Clone)]
struct NumberFormat {
    locale: String,
    /// The locale with its keywords, and the numbering system.
    name: String,
    system: &'static str,
    style: &'static str,
    currency: String,
    currency_display: &'static str,
    accounting: bool,
    unit: String,
    unit_display: &'static str,
    min_int: usize,
    min_frac: usize,
    max_frac: usize,
    significant: Option<(usize, usize)>,
    /// Digits were given, which overrides the rounding of compact numbers.
    explicit: bool,
    notation: &'static str,
    compact_long: bool,
    sign: &'static str,
    grouping: &'static str,
    rounding: &'static str,
    strip_zeros: bool,
}

/// Codes with their symbol in American English and their name.
const CURRENCIES: &[(&str, &str, &str, &str)] = &[
    ("USD", "$", "US dollar", "US dollars"),
    ("EUR", "€", "euro", "euros"),
    ("GBP", "£", "British pound", "British pounds"),
    ("JPY", "¥", "Japanese yen", "Japanese yen"),
    ("CNY", "CN¥", "Chinese yuan", "Chinese yuan"),
    ("INR", "₹", "Indian rupee", "Indian rupees"),
    ("KRW", "₩", "South Korean won", "South Korean won"),
    ("CAD", "CA$", "Canadian dollar", "Canadian dollars"),
    ("AUD", "A$", "Australian dollar", "Australian dollars"),
    ("NZD", "NZ$", "New Zealand dollar", "New Zealand dollars"),
    ("HKD", "HK$", "Hong Kong dollar", "Hong Kong dollars"),
    ("TWD", "NT$", "New Taiwan dollar", "New Taiwan dollars"),
    ("MXN", "MX$", "Mexican peso", "Mexican pesos"),
    ("BRL", "R$", "Brazilian real", "Brazilian reals"),
    ("ILS", "₪", "Israeli new shekel", "Israeli new shekels"),
    ("VND", "₫", "Vietnamese dong", "Vietnamese dong"),
    ("PHP", "₱", "Philippine peso", "Philippine pesos"),
    ("XAF", "FCFA", "Central African CFA franc", "Central African CFA francs"),
    ("XOF", "F\u{202f}CFA", "West African CFA franc", "West African CFA francs"),
    ("XCD", "EC$", "East Caribbean dollar", "East Caribbean dollars"),
    ("XPF", "CFPF", "CFP franc", "CFP francs"),
    ("CHF", "", "Swiss franc", "Swiss francs"),
    ("SEK", "", "Swedish krona", "Swedish kronor"),
    ("NOK", "", "Norwegian krone", "Norwegian kroner"),
    ("DKK", "", "Danish krone", "Danish kroner"),
    ("PLN", "", "Polish zloty", "Polish zlotys"),
    ("CZK", "", "Czech koruna", "Czech korunas"),
    ("HUF", "", "Hungarian forint", "Hungarian forints"),
    ("RUB", "", "Russian ruble", "Russian rubles"),
    ("TRY", "", "Turkish lira", "Turkish Lira"),
    ("UAH", "", "Ukrainian hryvnia", "Ukrainian hryvnias"),
    ("ZAR", "", "South African rand", "South African rand"),
    ("SGD", "", "Singapore dollar", "Singapore dollars"),
    ("THB", "", "Thai baht", "Thai baht"),
    ("IDR", "", "Indonesian rupiah", "Indonesian rupiahs"),
    ("MYR", "", "Malaysian ringgit", "Malaysian ringgits"),
    ("AED", "", "United Arab Emirates dirham", "UAE dirhams"),
    ("SAR", "", "Saudi riyal", "Saudi riyals"),
    ("EGP", "", "Egyptian pound", "Egyptian pounds"),
    ("NGN", "", "Nigerian naira", "Nigerian nairas"),
    ("ARS", "", "Argentine peso", "Argentine pesos"),
    ("CLP", "", "Chilean peso", "Chilean pesos"),
    ("COP", "", "Colombian peso", "Colombian pesos"),
    ("KWD", "", "Kuwaiti dinar", "Kuwaiti dinars"),
    ("BHD", "", "Bahraini dinar", "Bahraini dinars"),
];
fn currency_digits(code: &str) -> usize {
    match code {
        "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX" | "UYI" | "VND" | "VUV" | "XAF"
        | "XOF" | "XPF" => 0,
        "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
        "CLF" | "UYW" => 4,
        _ => 2,
    }
}
fn currency_symbol(code: &str, locale: &str, narrow: bool) -> String {
    // The home currency needs no country.
    let home = match locale {
        "en-CA" => "CAD",
        "en-AU" => "AUD",
        "en-NZ" => "NZD",
        "en-HK" => "HKD",
        "en-SG" => "SGD",
        _ => "",
    };
    if code == home {
        return "$".into();
    }
    if code == "USD" && !matches!(locale, "en" | "en-US" | "en-PH" | "en-IE") && !narrow {
        return "US$".into();
    }
    let s = CURRENCIES.iter().find(|c| c.0 == code).map_or("", |c| c.1);
    if narrow {
        if let Some(i) = s.find(['$', '¥']) {
            return s[i..].into();
        }
        let more = match code {
            "SEK" | "NOK" | "DKK" => "kr",
            "RUB" => "₽",
            "TRY" => "₺",
            "UAH" => "₴",
            "PLN" => "zł",
            "CZK" => "Kč",
            "HUF" => "Ft",
            "THB" => "฿",
            "NGN" => "₦",
            "ZAR" => "R",
            "SGD" | "ARS" | "CLP" | "COP" => "$",
            "IDR" => "Rp",
            "MYR" => "RM",
            "EGP" => "E£",
            _ => s,
        };
        return if more.is_empty() { code.into() } else { more.into() };
    }
    if s.is_empty() {
        code.into()
    } else {
        s.into()
    }
}

/// Units with the short form for one and many, the narrow form, and the full
/// name. A leading space separates the number.
const UNITS: &[(&str, &str, &str, &str, &str, &str)] = &[
    ("acre", " ac", " ac", "ac", "acre", "acres"),
    ("bit", " bit", " bit", "bit", "bit", "bits"),
    ("byte", " byte", " byte", "B", "byte", "bytes"),
    ("celsius", "°C", "°C", "°C", "degree Celsius", "degrees Celsius"),
    ("centimeter", " cm", " cm", "cm", "centimeter", "centimeters"),
    ("day", " day", " days", "d", "day", "days"),
    ("degree", " deg", " deg", "°", "degree", "degrees"),
    ("fahrenheit", "°F", "°F", "°", "degree Fahrenheit", "degrees Fahrenheit"),
    ("fluid-ounce", " fl oz", " fl oz", "fl oz", "fluid ounce", "fluid ounces"),
    ("foot", " ft", " ft", "′", "foot", "feet"),
    ("gallon", " gal", " gal", "gal", "gallon", "gallons"),
    ("gigabit", " Gb", " Gb", "Gb", "gigabit", "gigabits"),
    ("gigabyte", " GB", " GB", "GB", "gigabyte", "gigabytes"),
    ("gram", " g", " g", "g", "gram", "grams"),
    ("hectare", " ha", " ha", "ha", "hectare", "hectares"),
    ("hour", " hr", " hr", "h", "hour", "hours"),
    ("inch", " in", " in", "″", "inch", "inches"),
    ("kilobit", " kb", " kb", "kb", "kilobit", "kilobits"),
    ("kilobyte", " kB", " kB", "kB", "kilobyte", "kilobytes"),
    ("kilogram", " kg", " kg", "kg", "kilogram", "kilograms"),
    ("kilometer", " km", " km", "km", "kilometer", "kilometers"),
    ("liter", " L", " L", "L", "liter", "liters"),
    ("megabit", " Mb", " Mb", "Mb", "megabit", "megabits"),
    ("megabyte", " MB", " MB", "MB", "megabyte", "megabytes"),
    ("meter", " m", " m", "m", "meter", "meters"),
    ("microsecond", " μs", " μs", "μs", "microsecond", "microseconds"),
    ("mile", " mi", " mi", "mi", "mile", "miles"),
    ("mile-scandinavian", " smi", " smi", "smi", "mile-scandinavian", "miles-scandinavian"),
    ("milliliter", " mL", " mL", "mL", "milliliter", "milliliters"),
    ("millimeter", " mm", " mm", "mm", "millimeter", "millimeters"),
    ("millisecond", " ms", " ms", "ms", "millisecond", "milliseconds"),
    ("minute", " min", " min", "m", "minute", "minutes"),
    ("month", " mth", " mths", "m", "month", "months"),
    ("nanosecond", " ns", " ns", "ns", "nanosecond", "nanoseconds"),
    ("ounce", " oz", " oz", "oz", "ounce", "ounces"),
    ("percent", "%", "%", "%", "percent", "percent"),
    ("petabyte", " PB", " PB", "PB", "petabyte", "petabytes"),
    ("pound", " lb", " lb", "#", "pound", "pounds"),
    ("second", " sec", " sec", "s", "second", "seconds"),
    ("stone", " st", " st", "st", "stone", "stones"),
    ("terabit", " Tb", " Tb", "Tb", "terabit", "terabits"),
    ("terabyte", " TB", " TB", "TB", "terabyte", "terabytes"),
    ("week", " wk", " wks", "w", "week", "weeks"),
    ("yard", " yd", " yd", "yd", "yard", "yards"),
    ("year", " yr", " yrs", "y", "year", "years"),
];
fn is_unit(s: &str) -> bool {
    let known = |s: &str| UNITS.iter().any(|u| u.0 == s);
    known(s) || s.split_once("-per-").is_some_and(|(a, b)| known(a) && known(b))
}

const ROUNDING: &[&str] =
    &["ceil", "floor", "expand", "trunc", "halfCeil", "halfFloor", "halfExpand", "halfTrunc", "halfEven"];

impl NumberFormat {
    /// Plain decimal numbers.
    fn simple(locale: &str) -> NumberFormat {
        NumberFormat {
            locale: locale.into(),
            name: locale.into(),
            system: "latn",
            style: "decimal",
            currency: String::new(),
            currency_display: "symbol",
            accounting: false,
            unit: String::new(),
            unit_display: "short",
            min_int: 1,
            min_frac: 0,
            max_frac: 3,
            significant: None,
            explicit: false,
            notation: "standard",
            compact_long: false,
            sign: "auto",
            grouping: "auto",
            rounding: "halfExpand",
            strip_zeros: false,
        }
    }
}

fn new_number_format(vm: &mut Vm, locales: Value, options: Value) -> Res<NumberFormat> {
    let list = locale_list(vm, locales)?;
    let (locale, tag) = choose(&list);
    let o = Options::new(vm, options, true)?;
    let mut f = NumberFormat::simple(&locale);
    if o.0.is_none() && tag.keywords.is_empty() {
        return Ok(f);
    }
    o.one_of(vm, "localeMatcher", &["lookup", "best fit"])?;
    let mut kept = String::new();
    f.system = numbering(vm, &o, &tag, &mut kept)?;
    f.name = with_keywords(&f.locale, &kept);
    f.style = o.one_of(vm, "style", &["decimal", "percent", "currency", "unit"])?.unwrap_or("decimal");
    if let Some(c) = o.text(vm, "currency")? {
        if c.len() != 3 || !c.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Err(vm.range_error(format!("Invalid currency code : {c}")));
        }
        f.currency = c.to_ascii_uppercase();
    } else if f.style == "currency" {
        return Err(vm.type_error("Currency code is required with currency style."));
    }
    f.currency_display = o.one_of(vm, "currencyDisplay", &["code", "symbol", "narrowSymbol", "name"])?.unwrap_or("symbol");
    f.accounting = o.one_of(vm, "currencySign", &["standard", "accounting"])? == Some("accounting");
    if let Some(u) = o.text(vm, "unit")? {
        if !is_unit(&u) {
            return Err(vm.range_error(format!("Invalid unit argument for Intl.NumberFormat() '{u}'")));
        }
        f.unit = u;
    } else if f.style == "unit" {
        return Err(vm.type_error("Unit is required with unit style."));
    }
    f.unit_display = o.one_of(vm, "unitDisplay", &["short", "narrow", "long"])?.unwrap_or("short");
    f.notation = o.one_of(vm, "notation", &["standard", "scientific", "engineering", "compact"])?.unwrap_or("standard");
    let digits = if f.style == "currency" && f.notation == "standard" { currency_digits(&f.currency) } else { 0 };
    let (low, high) = match f.style {
        "currency" if f.notation == "standard" => (digits, digits),
        "percent" => (0, 0),
        _ => (0, 3),
    };
    digit_options(vm, &o, &mut f, low, high)?;
    f.compact_long = o.one_of(vm, "compactDisplay", &["short", "long"])? == Some("long");
    let default = if f.notation == "compact" { "min2" } else { "auto" };
    f.grouping = match o.get(vm, "useGrouping")? {
        Value::Undefined => default,
        Value::Bool(true) => "always",
        Value::Str(s) => match vm.heap.str(s).to_string().as_str() {
            "always" => "always",
            "auto" => "auto",
            "min2" => "min2",
            "true" | "false" => default,
            "" => "false",
            s => return Err(vm.range_error(format!("Value {s} out of range for Intl.NumberFormat options property useGrouping"))),
        },
        v => {
            if vm.truthy(v) {
                default
            } else {
                "false"
            }
        }
    };
    f.sign = o.one_of(vm, "signDisplay", &["auto", "never", "always", "exceptZero", "negative"])?.unwrap_or("auto");
    Ok(f)
}

/// SetNumberFormatDigitOptions.
fn digit_options(vm: &mut Vm, o: &Options, f: &mut NumberFormat, low: usize, high: usize) -> Res<()> {
    f.min_int = o.number(vm, "minimumIntegerDigits", 1.0, 21.0)?.unwrap_or(1);
    let range = |vm: &mut Vm, name: &str, v: Value, min: f64, max: f64| -> Res<Option<usize>> {
        if v.is_undefined() {
            return Ok(None);
        }
        let n = vm.to_number(v)?;
        if !(min..=max).contains(&n) {
            return Err(vm.range_error(format!("{name} value is out of range.")));
        }
        Ok(Some(n.floor() as usize))
    };
    let min_f = o.get(vm, "minimumFractionDigits")?;
    let max_f = o.get(vm, "maximumFractionDigits")?;
    let min_s = o.get(vm, "minimumSignificantDigits")?;
    let max_s = o.get(vm, "maximumSignificantDigits")?;
    o.number(vm, "roundingIncrement", 1.0, 5000.0)?;
    f.rounding = o.one_of(vm, "roundingMode", ROUNDING)?.unwrap_or("halfExpand");
    o.one_of(vm, "roundingPriority", &["auto", "morePrecision", "lessPrecision"])?;
    f.strip_zeros = o.one_of(vm, "trailingZeroDisplay", &["auto", "stripIfInteger"])? == Some("stripIfInteger");
    if !min_s.is_undefined() || !max_s.is_undefined() {
        let min = range(vm, "minimumSignificantDigits", min_s, 1.0, 21.0)?.unwrap_or(1);
        let max = range(vm, "maximumSignificantDigits", max_s, min as f64, 21.0)?.unwrap_or(21);
        f.significant = Some((min, max));
        f.explicit = true;
        return Ok(());
    }
    let min = range(vm, "minimumFractionDigits", min_f, 0.0, 100.0)?;
    let max = range(vm, "maximumFractionDigits", max_f, 0.0, 100.0)?;
    f.explicit = min.is_some() || max.is_some();
    (f.min_frac, f.max_frac) = match (min, max) {
        (None, None) => (low, high),
        (Some(a), None) => (a, high.max(a)),
        (None, Some(b)) => (low.min(b), b),
        (Some(a), Some(b)) if a > b => return Err(vm.range_error("maximumFractionDigits value is out of range.")),
        (Some(a), Some(b)) => (a, b),
    };
    Ok(())
}

/// A number as the formatters take it.
enum Amount {
    Nan,
    Infinite(bool),
    Finite(Decimal),
}

fn amount(vm: &mut Vm, v: Value) -> Res<Amount> {
    let v = vm.to_primitive(v, crate::convert::Hint::Number)?;
    if let Value::Big(b) = v {
        return Ok(Amount::Finite(Decimal::parse(&vm.heap.big(b).to_string_radix(10))));
    }
    if let Value::Str(s) = v {
        // Long decimal strings keep all of their digits.
        let t = vm.heap.str(s).to_string();
        let t = t.trim();
        let body = t.strip_prefix('-').unwrap_or(t);
        if body.len() > 15 && body.bytes().all(|b| b.is_ascii_digit() || b == b'.') && body.matches('.').count() < 2 {
            return Ok(Amount::Finite(Decimal::parse(t)));
        }
    }
    Ok(amount_of(vm.to_number(v)?))
}
fn amount_of(n: f64) -> Amount {
    if n.is_nan() {
        Amount::Nan
    } else if n.is_infinite() {
        Amount::Infinite(n < 0.0)
    } else {
        let mut d = Decimal::parse(&number::to_string(n));
        d.neg = n.is_sign_negative();
        Amount::Finite(d)
    }
}

impl NumberFormat {
    fn round(&self, d: &mut Decimal) -> (usize, usize) {
        if let Some((min, max)) = self.significant {
            d.round(max as i32 - d.exp, self.rounding);
            let first = if d.is_zero() { 1 } else { d.exp };
            return ((min as i32 - first).max(0) as usize, 100);
        }
        if self.notation == "compact" && !self.explicit {
            // Two digits, but never cutting into the integer.
            let places = (2 - d.exp).max(0);
            d.round(if d.is_zero() { 0 } else { places }, self.rounding);
            return (0, 100);
        }
        d.round(self.max_frac as i32, self.rounding);
        (self.min_frac, self.max_frac)
    }

    /// The digits with separators, without sign and unit.
    fn digits(&self, d: &Decimal, min_frac: usize) -> Text {
        let (int, mut frac) = d.split();
        let mut int = "0".repeat(self.min_int.saturating_sub(int.len())) + &int;
        while frac.len() < min_frac {
            frac.push('0');
        }
        if self.strip_zeros && frac.bytes().all(|b| b == b'0') {
            frac.clear();
        }
        let group = match self.grouping {
            "false" => false,
            "min2" => int.len() > 4,
            _ => int.len() > 3,
        };
        let mut out = Text::new();
        if group {
            // India groups by hundreds above the first thousand.
            let size = if self.locale == "en-IN" { 2 } else { 3 };
            let last = int.split_off(int.len() - 3);
            let first = int.len() % size;
            let mut parts = Vec::new();
            if first > 0 {
                parts.push(int[..first].to_string());
            }
            parts.extend(int.as_bytes()[first..].chunks(size).map(|c| String::from_utf8_lossy(c).into_owned()));
            for p in parts {
                out.push(("integer", p));
                out.push(("group", ",".into()));
            }
            out.push(("integer", last));
        } else {
            out.push(("integer", int));
        }
        if !frac.is_empty() {
            out.push(("decimal", ".".into()));
            out.push(("fraction", frac));
        }
        out
    }

    fn parts(&self, a: Amount) -> Text {
        let mut out = Text::new();
        let (mut neg, mut zero, mut one) = (false, false, false);
        match a {
            Amount::Nan => out.push(("nan", "NaN".into())),
            Amount::Infinite(n) => {
                neg = n;
                out.push(("infinity", "∞".into()));
            }
            Amount::Finite(mut d) => {
                neg = d.neg;
                if self.style == "percent" && !d.is_zero() {
                    d.exp += 2;
                }
                let mut suffix = None;
                let mut exponent = None;
                match self.notation {
                    "compact" if !d.is_zero() => {
                        let mut step = ((d.exp - 1) / 3).clamp(0, 4);
                        d.exp -= step * 3;
                        self.round(&mut d);
                        if d.exp > 3 && step < 4 {
                            // Rounding made it a thousand of the next.
                            d.exp -= 3;
                            step += 1;
                        }
                        let i = step as usize;
                        suffix = Some(if self.compact_long {
                            ["", " thousand", " million", " billion", " trillion"][i]
                        } else {
                            ["", "K", "M", "B", "T"][i]
                        });
                    }
                    "scientific" | "engineering" if !d.is_zero() => {
                        let step = if self.notation == "scientific" { 1 } else { 3 };
                        let mut e = (d.exp - 1).div_euclid(step) * step;
                        d.exp -= e;
                        self.round(&mut d);
                        if d.exp > step {
                            d.exp -= step;
                            e += step;
                        }
                        exponent = Some(e);
                    }
                    "scientific" | "engineering" => exponent = Some(0),
                    _ => {}
                }
                let (min, _) = self.round(&mut d);
                zero = d.is_zero();
                out = self.digits(&d, min);
                one = plain(&out) == "1" && suffix.is_none_or(str::is_empty);
                if let Some(s) = suffix.filter(|s| !s.is_empty()) {
                    match s.strip_prefix(' ') {
                        Some(s) => out.extend([("literal", " ".into()), ("compact", s.into())]),
                        None => out.push(("compact", s.into())),
                    }
                }
                if let Some(e) = exponent {
                    out.push(("exponentSeparator", "E".into()));
                    if e < 0 {
                        out.push(("exponentMinusSign", "-".into()));
                    }
                    out.push(("exponentInteger", e.abs().to_string()));
                }
            }
        }
        match self.style {
            "percent" => out.push(("percentSign", "%".into())),
            "unit" => self.add_unit(&mut out, one),
            "currency" => {
                if self.currency_display == "name" {
                    let name = CURRENCIES.iter().find(|c| c.0 == self.currency);
                    let name = name.map_or(self.currency.as_str(), |c| if one { c.2 } else { c.3 });
                    out.push(("literal", " ".into()));
                    out.push(("currency", name.into()));
                } else {
                    let symbol = match self.currency_display {
                        "code" => self.currency.clone(),
                        d => currency_symbol(&self.currency, &self.locale, d == "narrowSymbol"),
                    };
                    // Letters are kept apart from the digits.
                    if symbol.chars().last().is_some_and(char::is_alphabetic) {
                        out.insert(0, ("literal", "\u{a0}".into()));
                    }
                    out.insert(0, ("currency", symbol));
                }
            }
            _ => {}
        }
        let sign = match self.sign {
            "never" => "",
            "always" => ["+", "-"][neg as usize],
            "exceptZero" if zero => "",
            "exceptZero" => ["+", "-"][neg as usize],
            "negative" if zero => "",
            _ => ["", "-"][neg as usize],
        };
        match sign {
            "-" if self.accounting && self.style == "currency" => {
                out.insert(0, ("literal", "(".into()));
                out.push(("literal", ")".into()));
            }
            "-" => out.insert(0, ("minusSign", "-".into())),
            "+" => out.insert(0, ("plusSign", "+".into())),
            _ => {}
        }
        digits::show(out, self.system)
    }

    fn add_unit(&self, out: &mut Text, one: bool) {
        let find = |s: &str| UNITS.iter().find(|u| u.0 == s);
        let (a, b) = match find(&self.unit) {
            Some(u) => (u, None),
            None => match self.unit.split_once("-per-") {
                Some((a, b)) => match (find(a), find(b)) {
                    (Some(a), Some(b)) => (a, Some(b)),
                    _ => return,
                },
                None => return,
            },
        };
        let special = match (self.unit.as_str(), self.unit_display) {
            ("mile-per-hour", "short") => Some(" mph"),
            ("mile-per-hour", "narrow") => Some("mph"),
            ("mile-per-gallon", "short") => Some(" mpg"),
            ("mile-per-gallon", "narrow") => Some("mpg"),
            _ => None,
        };
        let mut text = special.map_or_else(
            || match self.unit_display {
                "long" => format!(" {}", if one { a.4 } else { a.5 }),
                "narrow" => a.3.to_string(),
                _ => (if one { a.1 } else { a.2 }).to_string(),
            },
            str::to_string,
        );
        if let (Some(b), None) = (b, special) {
            text += &match self.unit_display {
                "long" => format!(" per {}", b.4),
                "narrow" => format!("/{}", b.3),
                _ => format!("/{}", if b.0 == "hour" { "h" } else if b.0 == "second" { "s" } else { b.1.trim() }),
            };
        }
        if let Some(t) = text.strip_prefix(' ') {
            out.push(("literal", " ".into()));
            text = t.into();
        }
        out.push(("unit", text));
    }

    fn resolved(&self, vm: &mut Vm) -> Value {
        let mut f: Vec<(&str, Value)> = vec![("locale", vm.new_str(self.name.as_str())), ("numberingSystem", vm.new_str(self.system))];
        f.push(("style", vm.new_str(self.style)));
        if self.style == "currency" {
            f.push(("currency", vm.new_str(self.currency.as_str())));
            f.push(("currencyDisplay", vm.new_str(self.currency_display)));
            f.push(("currencySign", vm.new_str(if self.accounting { "accounting" } else { "standard" })));
        }
        if self.style == "unit" {
            f.push(("unit", vm.new_str(self.unit.as_str())));
            f.push(("unitDisplay", vm.new_str(self.unit_display)));
        }
        self.digit_fields(&mut f);
        f.push(("useGrouping", if self.grouping == "false" { false.into() } else { vm.new_str(self.grouping) }));
        f.push(("notation", vm.new_str(self.notation)));
        if self.notation == "compact" {
            f.push(("compactDisplay", vm.new_str(if self.compact_long { "long" } else { "short" })));
        }
        f.push(("signDisplay", vm.new_str(self.sign)));
        self.rounding_fields(vm, &mut f);
        record(vm, &f)
    }
    fn digit_fields(&self, f: &mut Vec<(&str, Value)>) {
        f.push(("minimumIntegerDigits", Value::Num(self.min_int as f64)));
        match self.significant {
            Some((a, b)) => {
                f.push(("minimumSignificantDigits", Value::Num(a as f64)));
                f.push(("maximumSignificantDigits", Value::Num(b as f64)));
            }
            None => {
                f.push(("minimumFractionDigits", Value::Num(self.min_frac as f64)));
                f.push(("maximumFractionDigits", Value::Num(self.max_frac as f64)));
            }
        }
    }
    fn rounding_fields(&self, vm: &mut Vm, f: &mut Vec<(&str, Value)>) {
        f.push(("roundingIncrement", Value::Num(1.0)));
        f.push(("roundingMode", vm.new_str(self.rounding)));
        f.push(("roundingPriority", vm.new_str("auto")));
        f.push(("trailingZeroDisplay", vm.new_str(if self.strip_zeros { "stripIfInteger" } else { "auto" })));
    }
}

fn number_to_locale(vm: &mut Vm, n: Value, args: &[Value]) -> Res {
    let f = new_number_format(vm, arg(args, 0), arg(args, 1))?;
    let a = amount(vm, n)?;
    Ok(vm.new_str(plain(&f.parts(a))))
}

// ---- dates ------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Zone {
    Named(Tz),
    /// Minutes ahead of UTC.
    Fixed(i32),
}

impl Zone {
    fn parse(s: &str) -> Option<Zone> {
        if s.eq_ignore_ascii_case("UTC") || s.eq_ignore_ascii_case("GMT") {
            return Some(Zone::Named(Tz::UTC));
        }
        if let Some(sign) = s.strip_prefix(['+', '-']) {
            let d: Vec<u32> = sign.chars().filter(|c| *c != ':').map(|c| c.to_digit(10)).collect::<Option<_>>()?;
            let colon = sign.find(':');
            let (h, m) = match (d.len(), colon) {
                (2, None) => (d[0] * 10 + d[1], 0),
                (4, None | Some(2)) => (d[0] * 10 + d[1], d[2] * 10 + d[3]),
                _ => return None,
            };
            if h > 23 || m > 59 {
                return None;
            }
            let n = (h * 60 + m) as i32;
            return Some(Zone::Fixed(if s.starts_with('-') { -n } else { n }));
        }
        chrono_tz::TZ_VARIANTS.iter().find(|z| z.name().eq_ignore_ascii_case(s)).map(|&z| Zone::Named(z))
    }
    fn offset(self, t: f64) -> f64 {
        match self {
            Zone::Named(z) => date::offset_at(z, t),
            Zone::Fixed(m) => m as f64 * 60_000.0,
        }
    }
    fn id(self) -> String {
        match self {
            Zone::Named(Tz::UTC) => "UTC".into(),
            Zone::Named(z) => super::temporal::zone::intl_name(z).into(),
            Zone::Fixed(m) => format!("{}{:02}:{:02}", if m < 0 { '-' } else { '+' }, m.abs() / 60, m.abs() % 60),
        }
    }
}

/// Zones that share names: standard and summer time, and short forms where
/// Americans know them.
const ZONE_NAMES: &[(&str, &str, &str, &str, &str)] = &[
    ("America/New_York America/Detroit America/Toronto America/Montreal America/Nassau America/Indiana/Indianapolis America/Kentucky/Louisville US/Eastern Canada/Eastern America/Jamaica America/Panama America/Cancun America/Port-au-Prince EST5EDT EST", "Eastern Standard Time", "Eastern Daylight Time", "EST", "EDT"),
    ("America/Chicago America/Winnipeg America/Mexico_City America/Menominee America/Costa_Rica America/Guatemala America/El_Salvador America/Tegucigalpa America/Managua America/Regina America/Matamoros America/Monterrey US/Central Canada/Central CST6CDT", "Central Standard Time", "Central Daylight Time", "CST", "CDT"),
    ("America/Denver America/Edmonton America/Boise America/Phoenix America/Ciudad_Juarez US/Mountain US/Arizona Canada/Mountain MST7MDT MST", "Mountain Standard Time", "Mountain Daylight Time", "MST", "MDT"),
    ("America/Los_Angeles America/Vancouver America/Tijuana US/Pacific Canada/Pacific PST8PDT", "Pacific Standard Time", "Pacific Daylight Time", "PST", "PDT"),
    ("America/Anchorage America/Juneau America/Sitka America/Nome US/Alaska", "Alaska Standard Time", "Alaska Daylight Time", "AKST", "AKDT"),
    ("Pacific/Honolulu US/Hawaii HST", "Hawaii-Aleutian Standard Time", "Hawaii-Aleutian Daylight Time", "HST", "HDT"),
    ("America/Halifax America/Puerto_Rico America/Moncton Atlantic/Bermuda America/Barbados America/Martinique America/Santo_Domingo Canada/Atlantic", "Atlantic Standard Time", "Atlantic Daylight Time", "AST", "ADT"),
    ("America/St_Johns Canada/Newfoundland", "Newfoundland Standard Time", "Newfoundland Daylight Time", "", ""),
    ("Europe/London", "Greenwich Mean Time", "British Summer Time", "GMT", ""),
    ("Europe/Dublin", "Greenwich Mean Time", "Irish Standard Time", "GMT", ""),
    ("Africa/Abidjan Africa/Accra Africa/Dakar Atlantic/Reykjavik", "Greenwich Mean Time", "Greenwich Mean Time", "GMT", "GMT"),
    ("Europe/Paris Europe/Berlin Europe/Madrid Europe/Rome Europe/Amsterdam Europe/Brussels Europe/Vienna Europe/Zurich Europe/Stockholm Europe/Oslo Europe/Copenhagen Europe/Prague Europe/Budapest Europe/Warsaw Europe/Belgrade Europe/Zagreb Europe/Ljubljana Europe/Bratislava Europe/Luxembourg Europe/Monaco Europe/Malta Europe/Andorra Europe/Tirane Europe/Sarajevo Europe/Skopje Europe/Podgorica Europe/San_Marino Europe/Vatican Europe/Vaduz Europe/Gibraltar Africa/Tunis Africa/Algiers", "Central European Standard Time", "Central European Summer Time", "", ""),
    ("Europe/Athens Europe/Helsinki Europe/Kiev Europe/Kyiv Europe/Bucharest Europe/Sofia Europe/Riga Europe/Tallinn Europe/Vilnius Europe/Chisinau Asia/Nicosia Asia/Beirut Africa/Cairo Africa/Tripoli Europe/Kaliningrad", "Eastern European Standard Time", "Eastern European Summer Time", "", ""),
    ("Europe/Lisbon Atlantic/Canary Atlantic/Madeira Atlantic/Faroe", "Western European Standard Time", "Western European Summer Time", "", ""),
    ("Europe/Moscow Europe/Minsk Europe/Simferopol", "Moscow Standard Time", "Moscow Summer Time", "", ""),
    ("Asia/Kolkata Asia/Calcutta Asia/Colombo", "India Standard Time", "India Standard Time", "", ""),
    ("Asia/Shanghai Asia/Chongqing Asia/Macau PRC", "China Standard Time", "China Daylight Time", "", ""),
    ("Asia/Hong_Kong Hongkong", "Hong Kong Standard Time", "Hong Kong Summer Time", "", ""),
    ("Asia/Taipei", "Taipei Standard Time", "Taipei Daylight Time", "", ""),
    ("Asia/Tokyo Japan", "Japan Standard Time", "Japan Daylight Time", "", ""),
    ("Asia/Seoul Asia/Pyongyang ROK", "Korean Standard Time", "Korean Daylight Time", "", ""),
    ("Asia/Singapore Singapore", "Singapore Standard Time", "Singapore Standard Time", "", ""),
    ("Asia/Kuala_Lumpur", "Malaysia Time", "Malaysia Time", "", ""),
    ("Asia/Manila", "Philippine Standard Time", "Philippine Summer Time", "", ""),
    ("Asia/Jakarta Asia/Pontianak", "Western Indonesia Time", "Western Indonesia Time", "", ""),
    ("Asia/Bangkok Asia/Ho_Chi_Minh Asia/Saigon Asia/Phnom_Penh Asia/Vientiane", "Indochina Time", "Indochina Time", "", ""),
    ("Asia/Karachi", "Pakistan Standard Time", "Pakistan Summer Time", "", ""),
    ("Asia/Dhaka", "Bangladesh Standard Time", "Bangladesh Summer Time", "", ""),
    ("Asia/Kathmandu Asia/Katmandu", "Nepal Time", "Nepal Time", "", ""),
    ("Asia/Dubai Asia/Muscat", "Gulf Standard Time", "Gulf Standard Time", "", ""),
    ("Asia/Tehran Iran", "Iran Standard Time", "Iran Daylight Time", "", ""),
    ("Asia/Jerusalem Asia/Tel_Aviv Israel", "Israel Standard Time", "Israel Daylight Time", "", ""),
    ("Asia/Riyadh Asia/Baghdad Asia/Kuwait Asia/Qatar Asia/Bahrain Asia/Aden", "Arabian Standard Time", "Arabian Daylight Time", "", ""),
    ("Australia/Sydney Australia/Melbourne Australia/Hobart Australia/Canberra Australia/Brisbane", "Australian Eastern Standard Time", "Australian Eastern Daylight Time", "", ""),
    ("Australia/Adelaide Australia/Darwin Australia/Broken_Hill", "Australian Central Standard Time", "Australian Central Daylight Time", "", ""),
    ("Australia/Perth", "Australian Western Standard Time", "Australian Western Daylight Time", "", ""),
    ("Pacific/Auckland NZ", "New Zealand Standard Time", "New Zealand Daylight Time", "", ""),
    ("America/Sao_Paulo America/Bahia America/Fortaleza America/Recife America/Belem Brazil/East", "Brasilia Standard Time", "Brasilia Summer Time", "", ""),
    ("America/Argentina/Buenos_Aires America/Buenos_Aires America/Argentina/Cordoba", "Argentina Standard Time", "Argentina Summer Time", "", ""),
    ("America/Santiago", "Chile Standard Time", "Chile Summer Time", "", ""),
    ("America/Bogota", "Colombia Standard Time", "Colombia Summer Time", "", ""),
    ("America/Lima", "Peru Standard Time", "Peru Summer Time", "", ""),
    ("America/Caracas", "Venezuela Time", "Venezuela Time", "", ""),
    ("Africa/Johannesburg", "South Africa Standard Time", "South Africa Standard Time", "", ""),
    ("Africa/Lagos Africa/Kinshasa Africa/Luanda", "West Africa Standard Time", "West Africa Summer Time", "", ""),
    ("Africa/Nairobi Africa/Addis_Ababa Africa/Mogadishu", "East Africa Time", "East Africa Time", "", ""),
    ("Africa/Harare Africa/Maputo Africa/Khartoum", "Central Africa Time", "Central Africa Time", "", ""),
];

/// The name of a zone at some instant, as in `Central European Summer Time`
/// or `GMT+2`.
pub fn zone_name(zone: Tz, t: f64, long: bool) -> String {
    zone_text(Zone::Named(zone), t, if long { "long" } else { "short" }, "en-US")
}
fn zone_text(zone: Zone, t: f64, style: &str, locale: &str) -> String {
    let offset = (zone.offset(t) / 60_000.0).trunc() as i32;
    let sign = if offset < 0 { '-' } else { '+' };
    let (h, m) = (offset.abs() / 60, offset.abs() % 60);
    if let (Zone::Named(z), "long" | "short" | "longGeneric" | "shortGeneric") = (zone, style) {
        if z == Tz::UTC {
            return if style.starts_with("long") { "Coordinated Universal Time" } else { "UTC" }.into();
        }
        if let Some(n) = ZONE_NAMES.iter().find(|n| n.0.split(' ').any(|x| x == z.name())) {
            let summer = date::is_daylight_time(z, t);
            // Ireland has it the other way round in the database.
            let summer = if z.name() == "Europe/Dublin" { offset != 0 } else { summer };
            if style == "longGeneric" {
                return n.1.replace(" Standard", "");
            }
            if style == "long" {
                return if summer { n.2 } else { n.1 }.into();
            }
            let short = if summer { n.4 } else { n.3 };
            if locale == "en-GB" {
                match (z.name(), summer) {
                    ("Europe/London", true) => return "BST".into(),
                    (_, _) if n.1.contains("European") => {
                        let c = &n.1[..1];
                        return if summer { format!("{c}EST") } else { format!("{c}ET") };
                    }
                    _ => {}
                }
            } else if !short.is_empty() {
                return if style == "shortGeneric" { short.replace(['S', 'D'], "") } else { short.into() };
            }
        }
    }
    if style.starts_with("long") {
        return if offset == 0 { "GMT".into() } else { format!("GMT{sign}{h:02}:{m:02}") };
    }
    match (offset, m) {
        (0, _) => "GMT".into(),
        (_, 0) => format!("GMT{sign}{h}"),
        _ => format!("GMT{sign}{h}:{m:02}"),
    }
}

#[derive(Clone)]
struct DateFormat {
    locale: String,
    /// The locale with its keywords, and the numbering system.
    name: String,
    system: &'static str,
    calendar: Cal,
    /// Whether no fields were asked for.
    bare: bool,
    zone: Zone,
    weekday: &'static str,
    era: &'static str,
    year: &'static str,
    month: &'static str,
    day: &'static str,
    period: &'static str,
    hour: &'static str,
    minute: &'static str,
    second: &'static str,
    fraction: usize,
    zone_name: &'static str,
    /// `h12`, `h23`…
    cycle: &'static str,
    date_style: &'static str,
    time_style: &'static str,
}

const NAMES: &[&str] = &["narrow", "short", "long"];
const TWO: &[&str] = &["2-digit", "numeric"];

/// An option whose value could be in a language tag.
fn keyword_option(vm: &mut Vm, o: &Options, name: &str) -> Res<Option<String>> {
    let Some(s) = o.text(vm, name)? else { return Ok(None) };
    if !s.split('-').all(|p| (3..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric())) {
        return Err(vm.range_error(format!("Invalid {name} : {s}")));
    }
    Ok(Some(s))
}

fn new_date_format(vm: &mut Vm, locales: Value, options: Value, date: bool, time: bool, required: (bool, bool)) -> Res<DateFormat> {
    let list = locale_list(vm, locales)?;
    let (locale, tag) = choose(&list);
    let o = Options::new(vm, options, true)?;
    o.one_of(vm, "localeMatcher", &["lookup", "best fit"])?;
    let calendar = keyword_option(vm, &o, "calendar")?;
    let mut kept = String::new();
    let known = |s: &str| Cal::parse(s).map(Cal::id);
    let calendar = digits::choose_keyword(&tag, "ca", calendar, known, &mut kept).and_then(Cal::parse).unwrap_or(Cal::Gregory);
    let mut more = String::new();
    let system = numbering(vm, &o, &tag, &mut more)?;
    let hour12 = o.flag(vm, "hour12")?;
    let cycle = o.one_of(vm, "hourCycle", &["h11", "h12", "h23", "h24"])?;
    if hour12.is_none() {
        let known = |s: &str| ["h11", "h12", "h23", "h24"].into_iter().find(|x| *x == s);
        digits::choose_keyword(&tag, "hc", cycle.map(String::from), known, &mut kept);
    }
    let name = with_keywords(&locale, &(kept + &more));
    let zone = match o.get(vm, "timeZone")? {
        Value::Undefined => Zone::Named(date::local_zone()),
        v => {
            let s = vm.to_text(v)?;
            match Zone::parse(&s) {
                Some(z) => z,
                None => return Err(vm.range_error(format!("Invalid time zone specified: {s}"))),
            }
        }
    };
    let twelve = matches!(locale.as_str(), "en" | "en-US" | "en-CA" | "en-AU" | "en-NZ" | "en-IN" | "en-PH" | "en-SG" | "en-HK");
    let default = if twelve { "h12" } else { "h23" };
    let cycle = match hour12 {
        Some(true) => "h12",
        Some(false) => "h23",
        None => cycle.unwrap_or(match tag.keyword("hc") {
            Some("h11") => "h11",
            Some("h12") => "h12",
            Some("h23") => "h23",
            Some("h24") => "h24",
            _ => default,
        }),
    };
    let mut f = DateFormat {
        locale,
        name,
        system,
        calendar,
        bare: false,
        zone,
        weekday: o.one_of(vm, "weekday", NAMES)?.unwrap_or(""),
        era: o.one_of(vm, "era", NAMES)?.unwrap_or(""),
        year: o.one_of(vm, "year", TWO)?.unwrap_or(""),
        month: o.one_of(vm, "month", &["2-digit", "numeric", "narrow", "short", "long"])?.unwrap_or(""),
        day: o.one_of(vm, "day", TWO)?.unwrap_or(""),
        period: o.one_of(vm, "dayPeriod", NAMES)?.unwrap_or(""),
        hour: o.one_of(vm, "hour", TWO)?.unwrap_or(""),
        minute: o.one_of(vm, "minute", TWO)?.unwrap_or(""),
        second: o.one_of(vm, "second", TWO)?.unwrap_or(""),
        fraction: o.number(vm, "fractionalSecondDigits", 1.0, 3.0)?.unwrap_or(0),
        zone_name: o
            .one_of(vm, "timeZoneName", &["short", "long", "shortOffset", "longOffset", "shortGeneric", "longGeneric"])?
            .unwrap_or(""),
        cycle,
        date_style: "",
        time_style: "",
    };
    o.one_of(vm, "formatMatcher", &["basic", "best fit"])?;
    let styles = &["full", "long", "medium", "short"];
    f.date_style = o.one_of(vm, "dateStyle", styles)?.unwrap_or("");
    f.time_style = o.one_of(vm, "timeStyle", styles)?.unwrap_or("");
    let has_date = [f.weekday, f.year, f.month, f.day].iter().any(|s| !s.is_empty());
    let has_time = [f.period, f.hour, f.minute, f.second].iter().any(|s| !s.is_empty()) || f.fraction > 0;
    if !f.date_style.is_empty() || !f.time_style.is_empty() {
        if has_date || has_time || !f.era.is_empty() || !f.zone_name.is_empty() {
            let which = if f.date_style.is_empty() { "timeStyle" } else { "dateStyle" };
            return Err(vm.type_error(format!("Can't set option when {which} is used")));
        }
        if !f.date_style.is_empty() && !required.0 || !f.time_style.is_empty() && !required.1 {
            return Err(vm.type_error("Invalid option : dateStyle or timeStyle"));
        }
        return Ok(f);
    }
    if !(has_date && required.0 || has_time && required.1) {
        f.bare = true;
        if date {
            (f.year, f.month, f.day) = ("numeric", "numeric", "numeric");
        }
        if time {
            (f.hour, f.minute, f.second) = ("numeric", "numeric", "numeric");
        }
    }
    Ok(f)
}

impl DateFormat {
    fn local(&self, t: f64) -> Parts {
        date::parts(t + self.zone.offset(t))
    }

    fn parts(&self, t: f64) -> Text {
        let p = self.local(t);
        let mut f = self.clone();
        let mut at = false;
        match self.date_style {
            "full" => (f.weekday, f.month, f.day, f.year) = ("long", "long", "numeric", "numeric"),
            "long" => (f.month, f.day, f.year) = ("long", "numeric", "numeric"),
            "medium" => (f.month, f.day, f.year) = ("short", "numeric", "numeric"),
            "short" if day_first(&self.locale) => (f.month, f.day, f.year) = ("2-digit", "2-digit", "numeric"),
            "short" => (f.month, f.day, f.year) = ("numeric", "numeric", "2-digit"),
            _ => {}
        }
        if matches!(self.date_style, "full" | "long") {
            at = true;
        }
        match self.time_style {
            "" => {}
            s => {
                (f.hour, f.minute) = ("numeric", "2-digit");
                if s != "short" {
                    f.second = "2-digit";
                }
                f.zone_name = match s {
                    "full" => "long",
                    "long" => "short",
                    _ => "",
                };
            }
        }
        let mut out = f.date(&p);
        let time = f.time(t, &p);
        if !out.is_empty() && !time.is_empty() {
            let only_zone = f.hour.is_empty() && f.minute.is_empty() && f.second.is_empty();
            out.push(("literal", if at && !only_zone { " at " } else { ", " }.into()));
        }
        out.extend(time);
        digits::show(out, self.system)
    }

    fn date(&self, p: &Parts) -> Text {
        let mut out = Text::new();
        let two = |n: i64, style: &str| if style == "2-digit" { format!("{:02}", n % 100) } else { n.to_string() };
        let british = day_first(&self.locale);
        let lit = |s: &str| ("literal", s.to_string());
        let usual = calendars::is_usual(self.calendar);
        if self.calendar == Cal::Iso && self.era.is_empty() {
            return self.iso_date(p);
        }
        let (iso, own) = calendars::fields(self.calendar, p);
        let eras = !self.era.is_empty() || !usual && !self.year.is_empty() && !calendars::is_named(self.calendar);
        let year = self.calendar.era(iso).filter(|_| eras).map_or(own.year, |e| e.1);
        let related = matches!(self.calendar, Cal::Chinese | Cal::Dangi);
        let years = |out: &mut Text| {
            if !related {
                return out.push(("year", two(year, self.year)));
            }
            out.push(("relatedYear", own.year.to_string()));
            if matches!(self.month, "" | "long") {
                out.extend([lit("("), ("yearName", calendars::year_name(own.year)), lit(")")]);
            }
        };
        let textual = matches!(self.month, "narrow" | "short" | "long") || calendars::is_named(self.calendar) && !self.month.is_empty();
        let (y, m, d) = (!self.year.is_empty(), !self.month.is_empty(), !self.day.is_empty());
        if textual {
            let name = MONTHS[p.month as usize - 1];
            let month = match self.month {
                s if !usual => calendars::month_name(self.calendar, &own, s),
                "long" => name.to_string(),
                "short" if british && p.month == 9 && self.locale != "en-CA" => "Sept".into(),
                "short" => name[..3].to_string(),
                _ => name[..1].to_string(),
            };
            let day = ("day", two(own.day, self.day));
            match (d, british) {
                (true, _) if calendars::is_named(self.calendar) => out.extend([day, lit(" "), ("month", month)]),
                (true, true) => out.extend([day, lit(" "), ("month", month)]),
                (true, false) => out.extend([("month", month), lit(" "), day]),
                _ => out.push(("month", month)),
            }
            if y {
                out.push(lit(if d && !british && !calendars::is_named(self.calendar) { ", " } else { " " }));
                years(&mut out);
            }
        } else {
            // Day and month have two digits in the British order.
            let pad = british && m && d;
            let style = |s: &'static str| if pad { "2-digit" } else { s };
            let bis = if related && own.code.1 { "bis" } else { "" };
            let number = if related { own.code.0 as i64 } else { own.month };
            let month = ("month", two(number, style(self.month)) + bis);
            let day = ("day", two(own.day, style(self.day)));
            let mut list = Vec::new();
            if british {
                list.extend(d.then_some(day));
                list.extend(m.then_some(month));
            } else {
                list.extend(m.then_some(month));
                list.extend(d.then_some(day));
            }
            for (i, x) in list.into_iter().enumerate() {
                if i > 0 {
                    out.push(lit("/"));
                }
                out.push(x);
            }
            if y {
                if !out.is_empty() {
                    out.push(lit("/"));
                }
                years(&mut out);
            }
        }
        if !self.weekday.is_empty() {
            let name = DAYS[p.weekday as usize];
            let name = match self.weekday {
                "long" => name,
                "short" => &name[..3],
                _ => &name[..1],
            };
            if d && !m && !y {
                out.extend([lit(" "), ("weekday", name.into())]);
            } else {
                if !out.is_empty() {
                    let bare = british && textual && self.weekday == "long";
                    out.insert(0, lit(if bare { " " } else { ", " }));
                }
                out.insert(0, ("weekday", name.into()));
            }
        }
        if eras && !usual {
            let style = match self.era {
                "" if self.month == "numeric" || self.month == "2-digit" => "narrow",
                "" => "short",
                e => e,
            };
            let name = calendars::era_name(self.calendar, iso, style);
            if !name.is_empty() {
                out.extend([lit(" "), ("era", name)]);
            }
        } else if eras {
            let past = p.year <= 0;
            let name = match self.era {
                "long" => ["Anno Domini", "Before Christ"][past as usize],
                "narrow" => ["A", "B"][past as usize],
                _ => ["AD", "BC"][past as usize],
            };
            if !out.is_empty() {
                out.push(lit(" "));
            }
            out.push(("era", name.into()));
        }
        out
    }

    fn time(&self, t: f64, p: &Parts) -> Text {
        let mut out = Text::new();
        let lit = |s: &str| ("literal", s.to_string());
        let (h, m, s) = (!self.hour.is_empty(), !self.minute.is_empty(), !self.second.is_empty());
        let twelve = matches!(self.cycle, "h11" | "h12");
        if h {
            let n = match self.cycle {
                "h11" => p.hour % 12,
                "h12" => (p.hour + 11) % 12 + 1,
                "h24" => (p.hour + 23) % 24 + 1,
                _ => p.hour,
            };
            let pad = self.hour == "2-digit" || !twelve;
            out.push(("hour", if pad { format!("{n:02}") } else { n.to_string() }));
        }
        if m {
            if h {
                out.push(lit(":"));
            }
            out.push(("minute", if h || s || self.minute == "x" { format!("{:02}", p.minute) } else { p.minute.to_string() }));
        }
        if s {
            if h || m {
                out.push(lit(":"));
            }
            out.push(("second", if h || m { format!("{:02}", p.second) } else { p.second.to_string() }));
        }
        if self.fraction > 0 {
            if s {
                out.push(lit("."));
            }
            out.push(("fractionalSecond", format!("{:03}", p.ms)[..self.fraction].into()));
        }
        if h && twelve {
            let name = if self.period.is_empty() {
                // American capitals; most others write them small.
                let lower = day_first(&self.locale) && self.locale != "en-CA";
                match (p.hour < 12, lower) {
                    (true, false) => "AM",
                    (false, false) => "PM",
                    (true, true) => "am",
                    (false, true) => "pm",
                }
            } else {
                match p.hour {
                    12 => "noon",
                    6..12 => "in the morning",
                    13..18 => "in the afternoon",
                    18..21 => "in the evening",
                    _ => "at night",
                }
            };
            out.extend([lit(" "), ("dayPeriod", name.into())]);
        } else if !self.period.is_empty() && !h {
            let name = match p.hour {
                12 => "noon",
                6..12 => "in the morning",
                13..18 => "in the afternoon",
                18..21 => "in the evening",
                _ => "at night",
            };
            out.push(("dayPeriod", name.into()));
        }
        if !self.zone_name.is_empty() {
            if !out.is_empty() {
                out.push(lit(" "));
            }
            out.push(("timeZoneName", zone_text(self.zone, t, self.zone_name, &self.locale)));
        }
        out
    }

    /// Two dates, without repeating what they share.
    fn range(&self, a: f64, b: f64) -> (Text, Vec<&'static str>) {
        let (x, y) = (self.parts(a), self.parts(b));
        if plain(&x) == plain(&y) {
            let n = x.len();
            return (x, vec!["shared"; n]);
        }
        let dash = ("literal", "\u{2009}–\u{2009}".to_string());
        let is_time = |k: &str| matches!(k, "hour" | "minute" | "second" | "fractionalSecond" | "dayPeriod" | "timeZoneName");
        let (p, q) = (self.local(a), self.local(b));
        let same_day = (p.year, p.month, p.day) == (q.year, q.month, q.day);
        // The date is said once if only the time differs.
        let mut start = 0;
        let mut end = 0;
        if same_day {
            start = x.iter().position(|p| is_time(p.0)).unwrap_or(0);
            if x.last().is_some_and(|p| p.0 == "timeZoneName") {
                end = 2;
            }
            // One "AM" is enough for both.
            let half = |t: &Text| t.iter().find(|p| p.0 == "dayPeriod").map(|p| p.1.clone());
            if half(&x).is_some() && half(&x) == half(&y) {
                end += 2;
            }
        } else if p.year == q.year && matches!(self.month, "short" | "long") && self.hour.is_empty() && !day_first(&self.locale) {
            // January 1 – 5, 2020
            if self.weekday.is_empty() && p.month == q.month {
                start = x.iter().position(|p| p.0 == "day").unwrap_or(0);
            }
            if x.last().is_some_and(|p| p.0 == "year") && x.len() > 2 {
                end = 2;
            }
        }
        let mut out = Text::new();
        let mut source = Vec::new();
        let mut add = |t: &[(&'static str, String)], s: &'static str| {
            out.extend_from_slice(t);
            source.extend(std::iter::repeat_n(s, t.len()));
        };
        add(&x[..start], "shared");
        add(&x[start..x.len() - end], "startRange");
        add(&[dash], "shared");
        add(&y[start..y.len() - end], "endRange");
        add(&y[y.len() - end..], "shared");
        (out, source)
    }

    fn resolved(&self, vm: &mut Vm) -> Value {
        let mut f: Vec<(&str, Value)> = vec![("locale", vm.new_str(self.name.as_str()))];
        f.push(("calendar", vm.new_str(self.calendar.id())));
        f.push(("numberingSystem", vm.new_str(self.system)));
        f.push(("timeZone", vm.new_str(self.zone.id())));
        if !self.hour.is_empty() || !self.time_style.is_empty() {
            f.push(("hourCycle", vm.new_str(self.cycle)));
            f.push(("hour12", matches!(self.cycle, "h11" | "h12").into()));
        }
        // What the pattern makes of the request.
        let both = !self.hour.is_empty();
        let h23 = both && !matches!(self.cycle, "h11" | "h12");
        for (name, v) in [
            ("weekday", self.weekday),
            ("era", self.era),
            ("year", self.year),
            ("month", self.month),
            ("day", self.day),
            ("dayPeriod", self.period),
            ("hour", if h23 { "2-digit" } else { self.hour }),
            ("minute", if both && !self.minute.is_empty() { "2-digit" } else { self.minute }),
            ("second", if !self.minute.is_empty() && !self.second.is_empty() { "2-digit" } else { self.second }),
        ] {
            if !v.is_empty() {
                f.push((name, vm.new_str(v)));
            }
        }
        if self.fraction > 0 {
            f.push(("fractionalSecondDigits", Value::Num(self.fraction as f64)));
        }
        for (name, v) in [("timeZoneName", self.zone_name), ("dateStyle", self.date_style), ("timeStyle", self.time_style)] {
            if !v.is_empty() {
                f.push((name, vm.new_str(v)));
            }
        }
        record(vm, &f)
    }
}

/// `toLocaleString` of dates, or the methods for the date or time alone.
pub(super) fn date_to_locale(vm: &mut Vm, t: f64, args: &[Value], date: bool, time: bool) -> Res {
    let f = new_date_format(vm, arg(args, 0), arg(args, 1), date, time, (date, time))?;
    if t.is_nan() {
        return Ok(vm.new_str("Invalid Date"));
    }
    Ok(vm.new_str(plain(&f.parts(t))))
}

fn date_arg(vm: &mut Vm, v: Value) -> Res<f64> {
    let t = if v.is_undefined() { date::now() } else { vm.to_number(v)? };
    if !(t.abs() <= 8.64e15) {
        return Err(vm.range_error("Invalid time value"));
    }
    Ok(t.trunc())
}

// ---- segments ---------------------------------------------------------

#[derive(Clone, Copy)]
struct Segment {
    from: usize,
    to: usize,
    word: bool,
}

fn segments(text: &Str, granularity: &str) -> Vec<Segment> {
    // Unpaired surrogates count as one unit each.
    let s: String = char::decode_utf16(text.units()).map(|c| c.unwrap_or('\u{fffd}')).collect();
    let mut at = 0;
    let mut out = Vec::new();
    let mut add = |piece: &str, word: bool| {
        let n = piece.encode_utf16().count();
        out.push(Segment { from: at, to: at + n, word });
        at += n;
    };
    match granularity {
        "word" => s.split_word_bounds().for_each(|w| add(w, w.chars().any(char::is_alphanumeric))),
        "sentence" => s.split_sentence_bounds().for_each(|w| add(w, false)),
        _ => s.graphemes(true).for_each(|w| add(w, false)),
    }
    out
}
fn segment_object(vm: &mut Vm, text: &Str, s: Segment, words: bool) -> Value {
    let part = vm.new_str(text.slice(s.from, s.to));
    let input = vm.new_str(text.clone());
    let mut f = vec![("segment", part), ("index", Value::Num(s.from as f64)), ("input", input)];
    if words {
        f.push(("isWordLike", s.word.into()));
    }
    record(vm, &f)
}

// ---- names ------------------------------------------------------------

const LANGUAGES: &[(&str, &str)] = &[
    ("ar", "Arabic"), ("bg", "Bulgarian"), ("bn", "Bangla"), ("ca", "Catalan"), ("cs", "Czech"), ("da", "Danish"), ("de", "German"),
    ("el", "Greek"), ("en", "English"), ("en-US", "American English"), ("en-GB", "British English"), ("en-AU", "Australian English"),
    ("en-CA", "Canadian English"), ("es", "Spanish"), ("es-419", "Latin American Spanish"), ("es-ES", "European Spanish"),
    ("es-MX", "Mexican Spanish"), ("et", "Estonian"), ("fa", "Persian"), ("fi", "Finnish"), ("fil", "Filipino"), ("fr", "French"),
    ("fr-CA", "Canadian French"), ("fr-CH", "Swiss French"), ("gu", "Gujarati"), ("he", "Hebrew"), ("hi", "Hindi"), ("hr", "Croatian"),
    ("hu", "Hungarian"), ("hy", "Armenian"), ("id", "Indonesian"), ("is", "Icelandic"), ("it", "Italian"), ("ja", "Japanese"),
    ("ka", "Georgian"), ("kk", "Kazakh"), ("kn", "Kannada"), ("ko", "Korean"), ("la", "Latin"), ("lt", "Lithuanian"), ("lv", "Latvian"),
    ("ml", "Malayalam"), ("mr", "Marathi"), ("ms", "Malay"), ("nb", "Norwegian Bokmål"), ("nl", "Dutch"), ("nl-BE", "Flemish"),
    ("no", "Norwegian"), ("pl", "Polish"), ("pt", "Portuguese"), ("pt-BR", "Brazilian Portuguese"), ("pt-PT", "European Portuguese"),
    ("ro", "Romanian"), ("ru", "Russian"), ("sk", "Slovak"), ("sl", "Slovenian"), ("sq", "Albanian"), ("sr", "Serbian"), ("sv", "Swedish"),
    ("sw", "Swahili"), ("ta", "Tamil"), ("te", "Telugu"), ("th", "Thai"), ("tr", "Turkish"), ("uk", "Ukrainian"), ("ur", "Urdu"),
    ("uz", "Uzbek"), ("vi", "Vietnamese"), ("zh", "Chinese"), ("zh-Hans", "Simplified Chinese"), ("zh-Hant", "Traditional Chinese"),
];
const REGIONS: &[(&str, &str)] = &[
    ("AE", "United Arab Emirates"), ("AR", "Argentina"), ("AT", "Austria"), ("AU", "Australia"), ("BD", "Bangladesh"), ("BE", "Belgium"),
    ("BG", "Bulgaria"), ("BR", "Brazil"), ("CA", "Canada"), ("CH", "Switzerland"), ("CL", "Chile"), ("CN", "China"), ("CO", "Colombia"),
    ("CZ", "Czechia"), ("DE", "Germany"), ("DK", "Denmark"), ("EE", "Estonia"), ("EG", "Egypt"), ("ES", "Spain"), ("FI", "Finland"),
    ("FR", "France"), ("GB", "United Kingdom"), ("GR", "Greece"), ("HK", "Hong Kong SAR China"), ("HR", "Croatia"), ("HU", "Hungary"),
    ("ID", "Indonesia"), ("IE", "Ireland"), ("IL", "Israel"), ("IN", "India"), ("IS", "Iceland"), ("IT", "Italy"), ("JP", "Japan"),
    ("KE", "Kenya"), ("KR", "South Korea"), ("KZ", "Kazakhstan"), ("LT", "Lithuania"), ("LU", "Luxembourg"), ("LV", "Latvia"),
    ("MA", "Morocco"), ("MX", "Mexico"), ("MY", "Malaysia"), ("NG", "Nigeria"), ("NL", "Netherlands"), ("NO", "Norway"),
    ("NZ", "New Zealand"), ("PE", "Peru"), ("PH", "Philippines"), ("PK", "Pakistan"), ("PL", "Poland"), ("PT", "Portugal"),
    ("RO", "Romania"), ("RS", "Serbia"), ("RU", "Russia"), ("SA", "Saudi Arabia"), ("SE", "Sweden"), ("SG", "Singapore"),
    ("SI", "Slovenia"), ("SK", "Slovakia"), ("TH", "Thailand"), ("TR", "Türkiye"), ("TW", "Taiwan"), ("UA", "Ukraine"),
    ("US", "United States"), ("UN", "United Nations"), ("VE", "Venezuela"), ("VN", "Vietnam"), ("ZA", "South Africa"),
    ("419", "Latin America"), ("001", "world"), ("150", "Europe"),
];
const SCRIPTS: &[(&str, &str)] = &[
    ("Arab", "Arabic"), ("Cyrl", "Cyrillic"), ("Deva", "Devanagari"), ("Grek", "Greek"), ("Hans", "Simplified Han"),
    ("Hant", "Traditional Han"), ("Hebr", "Hebrew"), ("Jpan", "Japanese"), ("Kore", "Korean"), ("Latn", "Latin"), ("Thai", "Thai"),
];
/// Likely script and region of languages.
const LIKELY: &[(&str, &str, &str)] = &[
    ("ar", "Arab", "EG"), ("bg", "Cyrl", "BG"), ("cs", "Latn", "CZ"), ("da", "Latn", "DK"), ("de", "Latn", "DE"), ("el", "Grek", "GR"),
    ("en", "Latn", "US"), ("es", "Latn", "ES"), ("et", "Latn", "EE"), ("fa", "Arab", "IR"), ("fi", "Latn", "FI"), ("fr", "Latn", "FR"),
    ("he", "Hebr", "IL"), ("hi", "Deva", "IN"), ("hr", "Latn", "HR"), ("hu", "Latn", "HU"), ("id", "Latn", "ID"), ("it", "Latn", "IT"),
    ("ja", "Jpan", "JP"), ("ko", "Kore", "KR"), ("lt", "Latn", "LT"), ("lv", "Latn", "LV"), ("nb", "Latn", "NO"), ("nl", "Latn", "NL"),
    ("no", "Latn", "NO"), ("pl", "Latn", "PL"), ("pt", "Latn", "BR"), ("ro", "Latn", "RO"), ("ru", "Cyrl", "RU"), ("sk", "Latn", "SK"),
    ("sl", "Latn", "SI"), ("sr", "Cyrl", "RS"), ("sv", "Latn", "SE"), ("th", "Thai", "TH"), ("tr", "Latn", "TR"), ("uk", "Cyrl", "UA"),
    ("ur", "Arab", "PK"), ("vi", "Latn", "VN"), ("zh", "Hans", "CN"),
];

fn find(list: &[(&str, &'static str)], k: &str) -> Option<&'static str> {
    list.iter().find(|x| x.0 == k).map(|x| x.1)
}

fn display_name(kind: &str, style: &str, code: &str) -> Option<String> {
    match kind {
        "region" => find(REGIONS, code).map(|n| match (code, style) {
            ("US", "short" | "narrow") => "US".into(),
            ("GB", "short" | "narrow") => "UK".into(),
            ("HK", "short" | "narrow") => "Hong Kong".into(),
            _ => n.to_string(),
        }),
        "script" => find(SCRIPTS, code).map(str::to_string),
        "currency" => {
            if style == "long" {
                let name = CURRENCIES.iter().find(|c| c.0 == code)?.2;
                // As titles, names are capitalised.
                let title: Vec<String> = name
                    .split(' ')
                    .map(|w| {
                        let mut c = w.chars();
                        c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
                    })
                    .collect();
                Some(title.join(" "))
            } else {
                Some(currency_symbol(code, "en-US", style == "narrow"))
            }
        }
        "language" => {
            if let Some(n) = find(LANGUAGES, code) {
                return Some(n.into());
            }
            let t = Tag::parse(code)?;
            let mut base = find(LANGUAGES, &t.language)?.to_string();
            let mut more = Vec::new();
            if !t.script.is_empty() {
                match find(LANGUAGES, &format!("{}-{}", t.language, t.script)) {
                    Some(n) => base = n.into(),
                    None => more.push(find(SCRIPTS, &t.script).unwrap_or(&t.script).to_string()),
                }
            }
            if !t.region.is_empty() {
                more.push(find(REGIONS, &t.region).unwrap_or(&t.region).to_string());
            }
            Some(if more.is_empty() { base } else { format!("{base} ({})", more.join(", ")) })
        }
        "calendar" => find(&[("gregory", "Gregorian Calendar"), ("iso8601", "Gregorian Calendar (Year First)")], code).map(str::to_string),
        _ => {
            let names = [
                ("era", "era"), ("year", "year"), ("quarter", "quarter"), ("month", "month"), ("weekOfYear", "week"), ("weekday", "day of the week"),
                ("day", "day"), ("dayPeriod", "AM/PM"), ("hour", "hour"), ("minute", "minute"), ("second", "second"), ("timeZoneName", "time zone"),
            ];
            find(&names, code).map(str::to_string)
        }
    }
}

// ---- plurals, lists, relative times -----------------------------------

fn plural(f: &NumberFormat, ordinal: bool, a: Amount) -> &'static str {
    let Amount::Finite(mut d) = a else { return "other" };
    let (min, _) = f.round(&mut d);
    let (int, frac) = d.split();
    if ordinal {
        let n: Vec<u8> = int.bytes().rev().map(|b| b - b'0').collect();
        let (one, ten) = (n[0], *n.get(1).unwrap_or(&0));
        return match (one, ten) {
            _ if !frac.is_empty() => "other",
            (1, t) if t != 1 => "one",
            (2, t) if t != 1 => "two",
            (3, t) if t != 1 => "few",
            _ => "other",
        };
    }
    if int == "1" && frac.is_empty() && min == 0 {
        "one"
    } else {
        "other"
    }
}

fn list_parts(items: Vec<String>, kind: &str, style: &str, locale: &str) -> Text {
    let n = items.len();
    let word = match (kind, style) {
        ("conjunction", "long") => "and ",
        ("conjunction", "short") if locale == "en" || locale == "en-US" => "& ",
        ("conjunction", "short") => "and ",
        ("disjunction", _) => "or ",
        _ => "",
    };
    let comma = if kind == "unit" && style == "narrow" { " " } else { ", " };
    let oxford = !(day_first(locale) && kind != "unit");
    let mut out = Text::new();
    for (i, s) in items.into_iter().enumerate() {
        if i > 0 {
            let last = i == n - 1;
            out.push((
                "literal",
                match (last, n) {
                    (true, 2) if !word.is_empty() => format!(" {word}"),
                    (true, _) if oxford || word.is_empty() => format!("{comma}{word}"),
                    (true, _) => format!(" {word}"),
                    _ => comma.into(),
                },
            ));
        }
        out.push(("element", s));
    }
    out
}

fn relative(vm: &mut Vm, this: Value, args: &[Value]) -> Res<(Text, Vec<&'static str>)> {
    let (system, style, auto) = this!(vm, this, "Intl.RelativeTimeFormat.prototype.format()", Data::Relative { system, style, auto, .. } => {
        (*system, *style, *auto)
    });
    let n = vm.to_number(arg(args, 0))?;
    let unit = vm.to_text(arg(args, 1))?;
    let units = ["second", "minute", "hour", "day", "week", "month", "quarter", "year"];
    let Some(unit) = units.into_iter().find(|u| *u == unit || unit.strip_suffix('s') == Some(u)) else {
        return Err(vm.range_error(format!("Invalid unit argument for format() '{unit}'")));
    };
    if !n.is_finite() {
        return Err(vm.range_error("Invalid number for Intl.RelativeTimeFormat.prototype.format()"));
    }
    if auto {
        let named = match (unit, n) {
            ("second", 0.0) => Some("now".to_string()),
            ("day", -1.0) => Some("yesterday".into()),
            ("day", 0.0) => Some("today".into()),
            ("day", 1.0) => Some("tomorrow".into()),
            ("minute" | "hour", 0.0) => Some(format!("this {unit}")),
            ("week" | "month" | "quarter" | "year", v) => {
                let unit = match (unit, style) {
                    (u, "long") => u,
                    ("week", _) => "wk.",
                    ("month", _) => "mo.",
                    ("quarter", _) => "qtr.",
                    _ => "yr.",
                };
                match v {
                    -1.0 => Some(format!("last {unit}")),
                    0.0 => Some(format!("this {unit}")),
                    1.0 => Some(format!("next {unit}")),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(s) = named {
            return Ok((vec![("literal", s)], vec![""]));
        }
    }
    let mut f = new_number_format(vm, Value::Undefined, Value::Undefined)?;
    f.system = system;
    let past = n.is_sign_negative();
    let number = f.parts(amount_of(n.abs()));
    let one = plain(&number) == "1";
    let name = match (style, unit) {
        ("long", u) => format!("{u}{}", if one { "" } else { "s" }),
        ("narrow", u) => match u {
            "second" => "s".into(),
            "minute" => "min".into(),
            "hour" => "h".into(),
            "day" => "d".into(),
            "week" => "w".into(),
            "month" => "mo".into(),
            "quarter" => "q".into(),
            _ => "y".into(),
        },
        (_, u) => match u {
            "second" => "sec.".into(),
            "minute" => "min.".into(),
            "hour" => "hr.".into(),
            "day" => if one { "day" } else { "days" }.into(),
            "week" => "wk.".into(),
            "month" => "mo.".into(),
            "quarter" => if one { "qtr." } else { "qtrs." }.into(),
            _ => "yr.".to_string(),
        },
    };
    let space = if style == "narrow" { "" } else { " " };
    let mut out = Text::new();
    if !past {
        out.push(("literal", "in ".into()));
    }
    let count = number.len();
    out.extend(number);
    out.push(("literal", format!("{space}{name}{}", if past { " ago" } else { "" })));
    let mut kinds = vec![unit; count];
    if !past {
        kinds.insert(0, "");
    }
    kinds.push("");
    Ok((out, kinds))
}

// ---- installation -----------------------------------------------------

pub fn install(vm: &mut Vm) {
    let i = vm.new_object();
    vm.tag(i, "Intl");
    let g = vm.global;
    vm.constant(g, "Intl", i, WC);
    vm.method(i, "getCanonicalLocales", 1, |vm, _, args| {
        let list = locale_list(vm, arg(args, 0))?;
        let list = list.iter().map(|t| vm.new_str(t.to_string())).collect();
        Ok(Value::Obj(vm.new_array(list)))
    });
    vm.method(i, "supportedValuesOf", 1, |vm, _, args| {
        let k = vm.to_text(arg(args, 0))?;
        let mut list: Vec<String> = match k.as_str() {
            "calendar" => CALENDARS.iter().map(|c| c.1.to_string()).collect(),
            "collation" => vec!["default".into()],
            "currency" => CURRENCIES.iter().map(|c| c.0.into()).collect(),
            "numberingSystem" => digits::SYSTEMS.iter().map(|s| s.0.into()).collect(),
            "timeZone" => super::temporal::zone::intl_names(),
            "unit" => UNITS.iter().map(|u| u.0.into()).collect(),
            _ => return Err(vm.range_error(format!("Invalid key : {k}"))),
        };
        list.sort();
        let list = list.into_iter().map(|s| vm.new_str(s)).collect();
        Ok(Value::Obj(vm.new_array(list)))
    });

    let (c, p) = class(vm, i, "Collator", 0, P::IntlCollator, |vm, _, args| {
        let c = new_collator(vm, arg(args, 0), arg(args, 1))?;
        make(vm, P::IntlCollator, Data::Collator(c))
    });
    let _ = c;
    vm.getter(p, "compare", |vm, this, _| {
        bound(vm, this, 2, "get Intl.Collator.prototype.compare", |d| matches!(d, Data::Collator(_)), |vm, _, args| {
            let (a, b) = (vm.to_str(arg(args, 0))?, vm.to_str(arg(args, 1))?);
            let f = vm.captured(0);
            let o = this!(vm, f, "compare", Data::Collator(c) => c.compare(&a, &b));
            Ok(Value::Num(o as i8 as f64))
        })
    });
    vm.method(p, "resolvedOptions", 0, |vm, this, _| {
        let (l, u, s, i, n, f) = this!(vm, this, "Intl.Collator.prototype.resolvedOptions", Data::Collator(c) => {
            (c.locale.clone(), c.usage, c.sensitivity, c.ignore_punctuation, c.numeric, c.case_first)
        });
        let fields = [
            ("locale", vm.new_str(l)),
            ("usage", vm.new_str(u)),
            ("sensitivity", vm.new_str(s)),
            ("ignorePunctuation", i.into()),
            ("collation", vm.new_str("default")),
            ("numeric", n.into()),
            ("caseFirst", vm.new_str(f)),
        ];
        Ok(record(vm, &fields))
    });

    numbers(vm, i);
    dates(vm, i);
    small(vm, i);
    duration::install(vm, i);
    segmenter(vm, i);
    locale(vm, i);
}

/// Creates a class of `Intl` and returns it with its prototype.
fn class(vm: &mut Vm, intl: ObjId, name: &str, length: u32, proto: P, f: Native) -> (ObjId, ObjId) {
    let p = vm.new_proto(proto, P::Object);
    let c = vm.new_native_with(name, length, f, Vec::new(), true);
    vm.link_class(c, p);
    vm.constant(intl, name, c, WC);
    vm.tag(p, &format!("Intl.{name}"));
    if name != "Locale" {
        vm.method(c, "supportedLocalesOf", 1, supported_locales);
    }
    (c, p)
}

/// The function that a getter such as `format` always returns.
fn bound(vm: &mut Vm, this: Value, length: u32, name: &str, right: fn(&Data) -> bool, f: Native) -> Res {
    let Some(o) = this.as_obj().filter(|&o| data(vm, o).is_some_and(right)) else { return vm.incompatible(name, this) };
    if let Kind::Intl(i) = &vm.heap[o].kind {
        if !i.bound.is_undefined() {
            return Ok(i.bound);
        }
    }
    let f = Value::Obj(vm.new_native_with("", length, f, vec![this], false));
    if let Kind::Intl(i) = &mut vm.heap[o].kind {
        i.bound = f;
    }
    Ok(f)
}

fn numbers(vm: &mut Vm, intl: ObjId) {
    let (_, p) = class(vm, intl, "NumberFormat", 0, P::IntlNumberFormat, |vm, _, args| {
        let f = new_number_format(vm, arg(args, 0), arg(args, 1))?;
        make(vm, P::IntlNumberFormat, Data::Number(Box::new(f)))
    });
    vm.getter(p, "format", |vm, this, _| {
        bound(vm, this, 1, "get Intl.NumberFormat.prototype.format", |d| matches!(d, Data::Number(_)), |vm, _, args| {
            let a = amount(vm, arg(args, 0))?;
            let f = vm.captured(0);
            let s = this!(vm, f, "format", Data::Number(f) => plain(&f.parts(a)));
            Ok(vm.new_str(s))
        })
    });
    vm.method(p, "formatToParts", 1, |vm, this, args| {
        let f = this!(vm, this, "Intl.NumberFormat.prototype.formatToParts", Data::Number(f) => f.clone());
        let a = amount(vm, arg(args, 0))?;
        Ok(part_objects(vm, f.parts(a), None))
    });
    fn range(vm: &mut Vm, this: Value, args: &[Value]) -> Res<(Text, Vec<&'static str>)> {
        let f = this!(vm, this, "Intl.NumberFormat.prototype.formatRange", Data::Number(f) => f.clone());
        if arg(args, 0).is_undefined() || arg(args, 1).is_undefined() {
            return Err(vm.type_error("start or end is undefined"));
        }
        let (a, b) = (amount(vm, args[0])?, amount(vm, args[1])?);
        if matches!(a, Amount::Nan) || matches!(b, Amount::Nan) {
            return Err(vm.range_error("Invalid number value: NaN"));
        }
        let (mut x, mut y) = (f.parts(a), f.parts(b));
        if x == y {
            x.insert(0, ("approximatelySign", "~".into()));
            let n = x.len();
            return Ok((x, vec!["shared"; n]));
        }
        // Symbols are said once where possible.
        let mut out = Text::new();
        let mut kinds = Vec::new();
        let symbol = |p: Option<&(&'static str, String)>| p.is_some_and(|p| p.0 == "currency");
        if symbol(x.first()) && x.first() == y.first() {
            out.push(x.remove(0));
            y.remove(0);
            kinds.push("shared");
        }
        let mut tail = Text::new();
        while x.len() > 1 && x.last() == y.last() && matches!(x.last().map(|p| p.0), Some("unit" | "percentSign" | "currency" | "literal")) {
            tail.insert(0, x.pop().unwrap_or_default());
            y.pop();
        }
        kinds.extend(std::iter::repeat_n("startRange", x.len()));
        out.extend(x);
        let wide = !kinds.contains(&"shared") && tail.is_empty();
        out.push(("literal", if wide || !tail.is_empty() { "–" } else { " – " }.into()));
        kinds.push("shared");
        kinds.extend(std::iter::repeat_n("endRange", y.len()));
        out.extend(y);
        kinds.extend(std::iter::repeat_n("shared", tail.len()));
        out.extend(tail);
        Ok((out, kinds))
    }
    vm.method(p, "formatRange", 2, |vm, this, args| {
        let (t, _) = range(vm, this, args)?;
        Ok(vm.new_str(plain(&t)))
    });
    vm.method(p, "formatRangeToParts", 2, |vm, this, args| {
        let (t, k) = range(vm, this, args)?;
        Ok(part_objects(vm, t, Some(("source", k))))
    });
    vm.method(p, "resolvedOptions", 0, |vm, this, _| {
        let f = this!(vm, this, "Intl.NumberFormat.prototype.resolvedOptions", Data::Number(f) => f.clone());
        Ok(f.resolved(vm))
    });

    let number = vm.p(P::Number);
    vm.method(number, "toLocaleString", 0, |vm, this, args| {
        let n = match this {
            Value::Num(_) => Some(this),
            Value::Obj(o) => match vm.heap[o].kind {
                Kind::Number(n) => Some(Value::Num(n)),
                _ => None,
            },
            _ => None,
        };
        match n {
            Some(n) => number_to_locale(vm, n, args),
            None => Err(vm.type_error("Number.prototype.toLocaleString requires that 'this' be a Number")),
        }
    });
    let big = vm.p(P::BigInt);
    vm.method(big, "toLocaleString", 0, |vm, this, args| {
        let n = match this {
            Value::Big(_) => Some(this),
            Value::Obj(o) => match vm.heap[o].kind {
                Kind::BigInt(b) => Some(Value::Big(b)),
                _ => None,
            },
            _ => None,
        };
        match n {
            Some(n) => number_to_locale(vm, n, args),
            None => Err(vm.type_error("BigInt.prototype.toLocaleString requires that 'this' be a BigInt")),
        }
    });

    let (_, p) = class(vm, intl, "PluralRules", 0, P::IntlPluralRules, |vm, _, args| {
        vm.need_new("Intl.PluralRules")?;
        let list = locale_list(vm, arg(args, 0))?;
        let o = Options::new(vm, arg(args, 1), true)?;
        o.one_of(vm, "localeMatcher", &["lookup", "best fit"])?;
        let ordinal = o.one_of(vm, "type", &["cardinal", "ordinal"])? == Some("ordinal");
        let mut f = new_number_format(vm, Value::Undefined, Value::Undefined)?;
        f.locale = choose(&list).0;
        digit_options(vm, &o, &mut f, 0, 3)?;
        make(vm, P::IntlPluralRules, Data::Plural(f, ordinal))
    });
    vm.method(p, "select", 1, |vm, this, args| {
        let (f, o) = this!(vm, this, "Intl.PluralRules.prototype.select", Data::Plural(f, o) => (f.clone(), *o));
        let n = vm.to_number(arg(args, 0))?;
        Ok(vm.new_str(plural(&f, o, amount_of(n))))
    });
    vm.method(p, "selectRange", 2, |vm, this, args| {
        let (f, o) = this!(vm, this, "Intl.PluralRules.prototype.selectRange", Data::Plural(f, o) => (f.clone(), *o));
        if arg(args, 0).is_undefined() || arg(args, 1).is_undefined() {
            return Err(vm.type_error("start or end is undefined"));
        }
        let (a, b) = (vm.to_number(args[0])?, vm.to_number(args[1])?);
        if a.is_nan() || b.is_nan() {
            return Err(vm.range_error("Invalid number value: NaN"));
        }
        // Ranges are plural in English; ordinals follow the end.
        let r = if o { plural(&f, o, amount_of(b)) } else { "other" };
        Ok(vm.new_str(r))
    });
    vm.method(p, "resolvedOptions", 0, |vm, this, _| {
        let (f, o) = this!(vm, this, "Intl.PluralRules.prototype.resolvedOptions", Data::Plural(f, o) => (f.clone(), *o));
        let mut fields = vec![("locale", vm.new_str(f.locale.as_str())), ("type", vm.new_str(if o { "ordinal" } else { "cardinal" }))];
        f.digit_fields(&mut fields);
        let names: Vec<Value> = if o { &["few", "one", "two", "other"][..] } else { &["one", "other"] }.iter().map(|s| vm.new_str(*s)).collect();
        fields.push(("pluralCategories", Value::Obj(vm.new_array(names))));
        f.rounding_fields(vm, &mut fields);
        Ok(record(vm, &fields))
    });
}

fn dates(vm: &mut Vm, intl: ObjId) {
    let (_, p) = class(vm, intl, "DateTimeFormat", 0, P::IntlDateTimeFormat, |vm, _, args| {
        let f = new_date_format(vm, arg(args, 0), arg(args, 1), true, false, (true, true))?;
        make(vm, P::IntlDateTimeFormat, Data::Date(Box::new(f)))
    });
    vm.getter(p, "format", |vm, this, _| {
        bound(vm, this, 1, "get Intl.DateTimeFormat.prototype.format", |d| matches!(d, Data::Date(_)), |vm, _, args| {
            let f = vm.captured(0);
            let f = this!(vm, f, "format", Data::Date(f) => f.clone());
            let (f, t) = calendars::formattable(vm, &f, arg(args, 0))?;
            Ok(vm.new_str(plain(&f.parts(t))))
        })
    });
    vm.method(p, "formatToParts", 1, |vm, this, args| {
        let f = this!(vm, this, "Intl.DateTimeFormat.prototype.formatToParts", Data::Date(f) => f.clone());
        let (f, t) = calendars::formattable(vm, &f, arg(args, 0))?;
        Ok(part_objects(vm, f.parts(t), None))
    });
    fn range(vm: &mut Vm, this: Value, args: &[Value]) -> Res<(Text, Vec<&'static str>)> {
        let f = this!(vm, this, "Intl.DateTimeFormat.prototype.formatRange", Data::Date(f) => f.clone());
        if arg(args, 0).is_undefined() || arg(args, 1).is_undefined() {
            return Err(vm.type_error("startDate or endDate cannot be undefined"));
        }
        let (f, a, b) = calendars::formattable_range(vm, &f, args[0], args[1])?;
        Ok(f.range(a, b))
    }
    vm.method(p, "formatRange", 2, |vm, this, args| {
        let (t, _) = range(vm, this, args)?;
        Ok(vm.new_str(plain(&t)))
    });
    vm.method(p, "formatRangeToParts", 2, |vm, this, args| {
        let (t, k) = range(vm, this, args)?;
        Ok(part_objects(vm, t, Some(("source", k))))
    });
    vm.method(p, "resolvedOptions", 0, |vm, this, _| {
        let f = this!(vm, this, "Intl.DateTimeFormat.prototype.resolvedOptions", Data::Date(f) => f.clone());
        Ok(f.resolved(vm))
    });
}

/// Lists, relative times and names.
fn small(vm: &mut Vm, intl: ObjId) {
    const STYLES: &[&str] = &["long", "short", "narrow"];
    let (_, p) = class(vm, intl, "ListFormat", 0, P::IntlListFormat, |vm, _, args| {
        vm.need_new("Intl.ListFormat")?;
        let list = locale_list(vm, arg(args, 0))?;
        let o = Options::new(vm, arg(args, 1), false)?;
        o.one_of(vm, "localeMatcher", &["lookup", "best fit"])?;
        let kind = o.one_of(vm, "type", &["conjunction", "disjunction", "unit"])?.unwrap_or("conjunction");
        let style = o.one_of(vm, "style", STYLES)?.unwrap_or("long");
        make(vm, P::IntlListFormat, Data::List { locale: choose(&list).0, kind, style })
    });
    fn list(vm: &mut Vm, this: Value, args: &[Value]) -> Res<Text> {
        let (l, k, s) = this!(vm, this, "Intl.ListFormat.prototype.format()", Data::List { locale, kind, style } => {
            (locale.clone(), *kind, *style)
        });
        let mut items = Vec::new();
        if !arg(args, 0).is_undefined() {
            let mut it = vm.iter_open(arg(args, 0))?;
            while let Some(v) = vm.iter_step(&mut it)? {
                if !matches!(v, Value::Str(_)) {
                    let what = vm.describe(v);
                    let e = vm.type_error(format!("Iterable yielded {what} which is not a string"));
                    return Err(vm.iter_abort(&it, e));
                }
                items.push(vm.text(v).to_string());
            }
        }
        Ok(list_parts(items, k, s, &l))
    }
    vm.method(p, "format", 1, |vm, this, args| {
        let t = list(vm, this, args)?;
        Ok(vm.new_str(plain(&t)))
    });
    vm.method(p, "formatToParts", 1, |vm, this, args| {
        let t = list(vm, this, args)?;
        Ok(part_objects(vm, t, None))
    });
    vm.method(p, "resolvedOptions", 0, |vm, this, _| {
        let (l, k, s) = this!(vm, this, "Intl.ListFormat.prototype.resolvedOptions()", Data::List { locale, kind, style } => {
            (locale.clone(), *kind, *style)
        });
        let f = [("locale", vm.new_str(l)), ("type", vm.new_str(k)), ("style", vm.new_str(s))];
        Ok(record(vm, &f))
    });

    let (_, p) = class(vm, intl, "RelativeTimeFormat", 0, P::IntlRelativeTimeFormat, |vm, _, args| {
        vm.need_new("Intl.RelativeTimeFormat")?;
        let list = locale_list(vm, arg(args, 0))?;
        let o = Options::new(vm, arg(args, 1), true)?;
        o.one_of(vm, "localeMatcher", &["lookup", "best fit"])?;
        let (locale, tag) = choose(&list);
        let mut kept = String::new();
        let system = numbering(vm, &o, &tag, &mut kept)?;
        let style = o.one_of(vm, "style", STYLES)?.unwrap_or("long");
        let auto = o.one_of(vm, "numeric", &["always", "auto"])? == Some("auto");
        make(vm, P::IntlRelativeTimeFormat, Data::Relative { name: with_keywords(&locale, &kept), system, style, auto })
    });
    vm.method(p, "format", 2, |vm, this, args| {
        let (t, _) = relative(vm, this, args)?;
        Ok(vm.new_str(plain(&t)))
    });
    vm.method(p, "formatToParts", 2, |vm, this, args| {
        let (t, k) = relative(vm, this, args)?;
        Ok(part_objects(vm, t, Some(("unit", k))))
    });
    vm.method(p, "resolvedOptions", 0, |vm, this, _| {
        let (l, n, s, a) = this!(vm, this, "Intl.RelativeTimeFormat.prototype.resolvedOptions()", Data::Relative { name, system, style, auto } => {
            (name.clone(), *system, *style, *auto)
        });
        let f = [
            ("locale", vm.new_str(l)),
            ("style", vm.new_str(s)),
            ("numeric", vm.new_str(if a { "auto" } else { "always" })),
            ("numberingSystem", vm.new_str(n)),
        ];
        Ok(record(vm, &f))
    });

    let (_, p) = class(vm, intl, "DisplayNames", 2, P::IntlDisplayNames, |vm, _, args| {
        vm.need_new("Intl.DisplayNames")?;
        let list = locale_list(vm, arg(args, 0))?;
        if arg(args, 1).is_undefined() {
            return Err(vm.type_error("Cannot convert undefined or null to object"));
        }
        let o = Options::new(vm, arg(args, 1), false)?;
        o.one_of(vm, "localeMatcher", &["lookup", "best fit"])?;
        let style = o.one_of(vm, "style", STYLES)?.unwrap_or("long");
        let kinds = &["language", "region", "script", "currency", "calendar", "dateTimeField"];
        let Some(kind) = o.one_of(vm, "type", kinds)? else {
            return Err(vm.type_error("Required option \"type\" must not be undefined"));
        };
        let code = o.one_of(vm, "fallback", &["code", "none"])? != Some("none");
        o.one_of(vm, "languageDisplay", &["dialect", "standard"])?;
        make(vm, P::IntlDisplayNames, Data::Names { locale: choose(&list).0, kind, style, code })
    });
    vm.method(p, "of", 1, |vm, this, args| {
        let (k, s, c) = this!(vm, this, "Intl.DisplayNames.prototype.of", Data::Names { kind, style, code, .. } => (*kind, *style, *code));
        let text = vm.to_text(arg(args, 0))?;
        let alpha = |n: usize| text.len() == n && text.bytes().all(|b| b.is_ascii_alphabetic());
        let canonical = match k {
            "language" => Tag::parse(&text).filter(|t| t.keywords.is_empty() && t.rest.is_empty()).map(|t| t.base()),
            "region" if alpha(2) || text.len() == 3 && text.bytes().all(|b| b.is_ascii_digit()) => Some(text.to_ascii_uppercase()),
            "script" if alpha(4) => Some(text[..1].to_ascii_uppercase() + &text[1..].to_ascii_lowercase()),
            "currency" if alpha(3) => Some(text.to_ascii_uppercase()),
            "calendar" if !text.is_empty() && text.is_ascii() => Some(text.to_ascii_lowercase()),
            "dateTimeField" if display_name(k, s, &text).is_some() => Some(text.clone()),
            _ => None,
        };
        let Some(t) = canonical else { return Err(vm.range_error(format!("Invalid argument to Intl.DisplayNames.prototype.of"))) };
        Ok(match display_name(k, s, &t) {
            Some(n) => vm.new_str(n),
            None if c => vm.new_str(t),
            None => Value::Undefined,
        })
    });
    vm.method(p, "resolvedOptions", 0, |vm, this, _| {
        let (l, k, s, c) = this!(vm, this, "Intl.DisplayNames.prototype.resolvedOptions", Data::Names { locale, kind, style, code } => {
            (locale.clone(), *kind, *style, *code)
        });
        let mut f = vec![
            ("locale", vm.new_str(l)),
            ("style", vm.new_str(s)),
            ("type", vm.new_str(k)),
            ("fallback", vm.new_str(if c { "code" } else { "none" })),
        ];
        if k == "language" {
            f.push(("languageDisplay", vm.new_str("dialect")));
        }
        Ok(record(vm, &f))
    });
}

fn segmenter(vm: &mut Vm, intl: ObjId) {
    let (_, p) = class(vm, intl, "Segmenter", 0, P::IntlSegmenter, |vm, _, args| {
        vm.need_new("Intl.Segmenter")?;
        let list = locale_list(vm, arg(args, 0))?;
        let o = Options::new(vm, arg(args, 1), false)?;
        o.one_of(vm, "localeMatcher", &["lookup", "best fit"])?;
        let granularity = o.one_of(vm, "granularity", &["grapheme", "word", "sentence"])?.unwrap_or("grapheme");
        make(vm, P::IntlSegmenter, Data::Segmenter { locale: choose(&list).0, granularity })
    });
    // Objects that nobody can construct.
    let segments_proto = vm.new_object();
    let iterator_proto = vm.new_kind(P::Iterator, Kind::Ordinary);
    let segment = vm.new_native_with(
        "segment",
        1,
        |vm, this, args| {
            let g = this!(vm, this, "Intl.Segmenter.prototype.segment", Data::Segmenter { granularity, .. } => *granularity);
            let text = vm.to_str(arg(args, 0))?;
            let proto = vm.captured(0).as_obj();
            let d = Data::Segments { text, granularity: g };
            Ok(Value::Obj(vm.new_with(proto, Kind::Intl(Box::new(IntlObject { bound: Value::Undefined, data: d })))))
        },
        vec![Value::Obj(segments_proto)],
        false,
    );
    vm.constant(p, "segment", segment, WC);
    vm.method(p, "resolvedOptions", 0, |vm, this, _| {
        let (l, g) = this!(vm, this, "Intl.Segmenter.prototype.resolvedOptions", Data::Segmenter { locale, granularity } => {
            (locale.clone(), *granularity)
        });
        let f = [("locale", vm.new_str(l)), ("granularity", vm.new_str(g))];
        Ok(record(vm, &f))
    });
    vm.method(segments_proto, "containing", 1, |vm, this, args| {
        let (text, g) = this!(vm, this, "%SegmentsPrototype%.containing", Data::Segments { text, granularity } => {
            (text.clone(), *granularity)
        });
        let n = vm.to_integer(arg(args, 0))?;
        if n < 0.0 || n >= text.len() as f64 {
            return Ok(Value::Undefined);
        }
        let s = segments(&text, g).into_iter().find(|s| s.to > n as usize);
        Ok(s.map_or(Value::Undefined, |s| segment_object(vm, &text, s, g == "word")))
    });
    let iterate = vm.new_native_with(
        "[Symbol.iterator]",
        0,
        |vm, this, _| {
            let (text, g) = this!(vm, this, "%SegmentsPrototype%[Symbol.iterator]", Data::Segments { text, granularity } => {
                (text.clone(), *granularity)
            });
            let list = segments(&text, g);
            let proto = vm.captured(0).as_obj();
            let d = Data::SegmentIter { text, list, next: 0, words: g == "word" };
            Ok(Value::Obj(vm.new_with(proto, Kind::Intl(Box::new(IntlObject { bound: Value::Undefined, data: d })))))
        },
        vec![Value::Obj(iterator_proto)],
        false,
    );
    vm.put(segments_proto, PropKey::Sym(SYM_ITERATOR), Value::Obj(iterate), WC);
    vm.method(iterator_proto, "next", 0, |vm, this, _| {
        let it = this.as_obj().and_then(|o| match &mut vm.heap[o].kind {
            Kind::Intl(i) => match &mut i.data {
                Data::SegmentIter { text, list, next, words } => {
                    *next += 1;
                    Some((text.clone(), list.get(*next - 1).copied(), *words))
                }
                _ => None,
            },
            _ => None,
        });
        match it {
            None => vm.incompatible("%SegmentIterator.prototype%.next", this),
            Some((text, Some(s), words)) => {
                let v = segment_object(vm, &text, s, words);
                Ok(vm.iter_result(v, false))
            }
            Some(_) => Ok(vm.iter_result(Value::Undefined, true)),
        }
    });
    vm.tag(iterator_proto, "Segmenter String Iterator");
}

fn locale(vm: &mut Vm, intl: ObjId) {
    let (_, p) = class(vm, intl, "Locale", 1, P::IntlLocale, |vm, _, args| {
        vm.need_new("Intl.Locale")?;
        let v = arg(args, 0);
        if !matches!(v, Value::Str(_) | Value::Obj(_)) {
            return Err(vm.type_error("First argument to Intl.Locale constructor can't be empty or missing"));
        }
        let given = v.as_obj().and_then(|o| data(vm, o)).and_then(|d| if let Data::Locale(t) = d { Some(t.clone()) } else { None });
        let mut t = match given {
            Some(t) => t,
            None => {
                let s = vm.to_text(v)?;
                match Tag::parse(&s) {
                    Some(t) => t,
                    None => return Err(vm.range_error(format!("Incorrect locale information provided"))),
                }
            }
        };
        let o = Options::new(vm, arg(args, 1), true)?;
        let bad = |vm: &mut Vm| vm.range_error("Incorrect locale information provided");
        if let Some(l) = o.text(vm, "language")? {
            match Tag::parse(&l).filter(|t| t.base() == t.language) {
                Some(x) => t.language = x.language,
                None => return Err(bad(vm)),
            }
        }
        for (name, is_script) in [("script", true), ("region", false)] {
            if let Some(s) = o.text(vm, name)? {
                let x = Tag::parse(&format!("en-{s}")).filter(|x| if is_script { !x.script.is_empty() } else { !x.region.is_empty() });
                match x {
                    Some(x) if is_script => t.script = x.script,
                    Some(x) => t.region = x.region,
                    None => return Err(bad(vm)),
                }
            }
        }
        for (name, k) in [("calendar", "ca"), ("collation", "co"), ("hourCycle", "hc"), ("caseFirst", "kf")] {
            let v = if name == "hourCycle" {
                o.one_of(vm, name, &["h11", "h12", "h23", "h24"])?.map(str::to_string)
            } else {
                o.text(vm, name)?
            };
            if let Some(v) = v {
                if !v.split('-').all(|p| (3..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric())) {
                    return Err(bad(vm));
                }
                t.set_keyword(k, &v);
            }
        }
        if let Some(n) = o.flag(vm, "numeric")? {
            t.set_keyword("kn", if n { "" } else { "false" });
        }
        if let Some(v) = o.text(vm, "numberingSystem")? {
            t.set_keyword("nu", &v);
        }
        make(vm, P::IntlLocale, Data::Locale(t))
    });
    macro_rules! getters {
        ($($name:literal $f:expr;)*) => { $(
            vm.getter(p, $name, |vm, this, _| {
                let t = this!(vm, this, $name, Data::Locale(t) => t.clone());
                let f: fn(&Tag) -> Option<String> = $f;
                Ok(match f(&t) {
                    Some(s) => vm.new_str(s),
                    None => Value::Undefined,
                })
            });
        )* };
    }
    getters! {
        "baseName" |t| Some(t.base());
        "language" |t| Some(t.language.clone());
        "script" |t| Some(t.script.clone()).filter(|s| !s.is_empty());
        "region" |t| Some(t.region.clone()).filter(|s| !s.is_empty());
        "calendar" |t| t.keyword("ca").map(str::to_string);
        "collation" |t| t.keyword("co").map(str::to_string);
        "hourCycle" |t| t.keyword("hc").map(str::to_string);
        "caseFirst" |t| t.keyword("kf").map(str::to_string);
        "numberingSystem" |t| t.keyword("nu").map(str::to_string);
    }
    vm.getter(p, "numeric", |vm, this, _| {
        let t = this!(vm, this, "numeric", Data::Locale(t) => t.clone());
        Ok(t.keyword("kn").is_some_and(|v| v != "false").into())
    });
    vm.method(p, "toString", 0, |vm, this, _| {
        let t = this!(vm, this, "Intl.Locale.prototype.toString", Data::Locale(t) => t.to_string());
        Ok(vm.new_str(t))
    });
    fn likely(vm: &mut Vm, this: Value, add: bool) -> Res {
        let mut t = this!(vm, this, "Intl.Locale.prototype.maximize", Data::Locale(t) => t.clone());
        if let Some(&(_, script, region)) = LIKELY.iter().find(|l| l.0 == t.language) {
            let script = match t.region.as_str() {
                "TW" | "HK" | "MO" if t.language == "zh" => "Hant",
                _ => script,
            };
            let region = if t.script == "Hant" && t.language == "zh" { "TW" } else { region };
            if add {
                if t.script.is_empty() {
                    t.script = script.into();
                }
                if t.region.is_empty() {
                    t.region = region.into();
                }
            } else {
                if t.script == script {
                    t.script.clear();
                }
                if t.region == region && t.script.is_empty() {
                    t.region.clear();
                }
            }
        }
        let kind = Kind::Intl(Box::new(IntlObject { bound: Value::Undefined, data: Data::Locale(t) }));
        Ok(Value::Obj(vm.new_kind(P::IntlLocale, kind)))
    }
    vm.method(p, "maximize", 0, |vm, this, _| likely(vm, this, true));
    vm.method(p, "minimize", 0, |vm, this, _| likely(vm, this, false));
}
