//! `String`.

use crate::atoms as a;
use crate::heap::*;
use crate::string::{Str, StrBuf};
use crate::vm::*;
use std::cmp::Ordering;
use unicode_normalization::UnicodeNormalization;

pub fn install(vm: &mut Vm) {
    let p = vm.new_proto(P::String, P::Object);
    let Value::Str(empty) = vm.atom_value(a::EMPTY) else { return };
    vm.heap[p].kind = Kind::String(empty);
    let c = vm.class("String", 1, string, P::String);
    vm.method(c, "fromCharCode", 1, |vm, _, args| {
        if let [Value::Num(n)] = args {
            let u = crate::number::to_int32(*n) as u16;
            return Ok(Value::Str(vm.heap.unit_str(u)));
        }
        let mut out = StrBuf::new();
        for &v in args {
            out.push(vm.to_uint32(v)? as u16);
        }
        Ok(vm.new_str(out.finish()))
    });
    vm.method(c, "fromCodePoint", 1, |vm, _, args| {
        let mut out = StrBuf::new();
        for &v in args {
            let n = vm.to_number(v)?;
            if !(0.0..=1114111.0).contains(&n) || n.trunc() != n {
                let what = vm.to_text(v)?;
                return Err(vm.range_error(format!("Invalid code point {what}")));
            }
            out.push_code_point(n as u32);
        }
        Ok(vm.new_str(out.finish()))
    });
    vm.method(c, "raw", 1, raw);

    for (name, n, f) in [
        ("at", 1, at as Native),
        ("charAt", 1, char_at),
        ("charCodeAt", 1, char_code_at),
        ("codePointAt", 1, code_point_at),
        ("concat", 1, |vm, this, args| {
            let mut s = Value::Str(this_string(vm, this, "concat")?);
            for &v in args {
                let x = vm.to_string(v)?;
                if let Value::Str(y) = s {
                    s = vm.concat(y, x)?;
                }
            }
            Ok(s)
        }),
        ("endsWith", 1, |vm, this, args| contains(vm, this, args, "endsWith")),
        ("includes", 1, |vm, this, args| contains(vm, this, args, "includes")),
        ("indexOf", 1, index_of),
        ("isWellFormed", 0, |vm, this, _| {
            let s = this_str(vm, this, "isWellFormed")?;
            Ok(char::decode_utf16(s.units()).all(|c| c.is_ok()).into())
        }),
        ("lastIndexOf", 1, last_index_of),
        ("localeCompare", 1, |vm, this, args| {
            if let (Value::Str(s), [Value::Str(t)]) = (this, args) {
                if let (Some(x), Some(y)) = (vm.heap.narrow(s), vm.heap.narrow(*t)) {
                    if let Some(o) = super::intl::compare_ascii(x, y) {
                        return Ok(Value::Num(o.2 as i8 as f64));
                    }
                }
            }
            let s = this_str(vm, this, "localeCompare")?;
            let t = vm.to_str(arg(args, 0))?;
            Ok(Value::Num(match super::intl::locale_compare(vm, &s, &t, arg(args, 1), arg(args, 2))? {
                Ordering::Less => -1.0,
                Ordering::Equal => 0.0,
                Ordering::Greater => 1.0,
            }))
        }),
        ("match", 1, |vm, this, args| by_regexp(vm, this, args, SYM_MATCH, "match")),
        ("matchAll", 1, |vm, this, args| by_regexp(vm, this, args, SYM_MATCH_ALL, "matchAll")),
        ("normalize", 0, normalize),
        ("padEnd", 1, |vm, this, args| pad(vm, this, args, false)),
        ("padStart", 1, |vm, this, args| pad(vm, this, args, true)),
        ("repeat", 1, repeat),
        ("replace", 2, |vm, this, args| replace(vm, this, args, false)),
        ("replaceAll", 2, |vm, this, args| replace(vm, this, args, true)),
        ("search", 1, |vm, this, args| by_regexp(vm, this, args, SYM_SEARCH, "search")),
        ("slice", 2, |vm, this, args| {
            let s = this_string(vm, this, "slice")?;
            let n = vm.heap.str_len(s) as f64;
            let from = vm.relative(arg(args, 0), n, 0.0)?;
            let to = vm.relative(arg(args, 1), n, n)?;
            Ok(part(vm, s, from, to))
        }),
        ("split", 2, split),
        ("startsWith", 1, |vm, this, args| contains(vm, this, args, "startsWith")),
        ("substr", 2, |vm, this, args| {
            let s = this_string(vm, this, "substr")?;
            let n = vm.heap.str_len(s) as f64;
            let from = vm.relative(arg(args, 0), n, 0.0)?;
            let len = if arg(args, 1).is_undefined() { n } else { vm.to_integer(args[1])? };
            Ok(part(vm, s, from, (from + len).min(n)))
        }),
        ("substring", 2, |vm, this, args| {
            let s = this_string(vm, this, "substring")?;
            let n = vm.heap.str_len(s) as f64;
            let from = vm.to_integer(arg(args, 0))?.clamp(0.0, n);
            let to = if arg(args, 1).is_undefined() { n } else { vm.to_integer(args[1])?.clamp(0.0, n) };
            Ok(part(vm, s, from.min(to), from.max(to)))
        }),
        ("toLocaleLowerCase", 0, |vm, this, args| in_language(vm, this, args, false)),
        ("toLocaleUpperCase", 0, |vm, this, args| in_language(vm, this, args, true)),
        ("toLowerCase", 0, |vm, this, _| lower(vm, this, "toLowerCase")),
        ("toString", 0, |vm, this, _| this_value(vm, this, "toString")),
        ("toUpperCase", 0, |vm, this, _| upper(vm, this, "toUpperCase")),
        ("toWellFormed", 0, |vm, this, _| {
            let s = this_str(vm, this, "toWellFormed")?;
            let mut out = StrBuf::new();
            char::decode_utf16(s.units()).for_each(|c| out.push_code_point(c.unwrap_or('\u{fffd}') as u32));
            Ok(vm.new_str(out.finish()))
        }),
        ("trim", 0, |vm, this, _| {
            let s = this_str(vm, this, "trim")?.trim(true, true);
            Ok(vm.new_str(s))
        }),
        ("valueOf", 0, |vm, this, _| this_value(vm, this, "valueOf")),
    ] {
        vm.method(p, name, n, f);
    }
    for (name, old, f) in [
        ("trimStart", "trimLeft", (|vm, this, _| {
            let s = this_str(vm, this, "trimStart")?.trim(true, false);
            Ok(vm.new_str(s))
        }) as Native),
        ("trimEnd", "trimRight", |vm, this, _| {
            let s = this_str(vm, this, "trimEnd")?.trim(false, true);
            Ok(vm.new_str(s))
        }),
    ] {
        let m = vm.method(p, name, 0, f);
        vm.constant(p, old, m, WC);
    }
    html_methods(vm, p);
    vm.symbol_method(p, SYM_ITERATOR, 0, |vm, this, _| {
        let s = this_string(vm, this, "[Symbol.iterator]")?;
        Ok(Value::Obj(vm.new_kind(P::StringIterator, Kind::StringIter { s, next: 0 })))
    });
    let i = vm.new_proto(P::StringIterator, P::Iterator);
    vm.method(i, "next", 0, |vm, this, _| {
        let it = match this {
            Value::Obj(o) => match vm.heap[o].kind {
                Kind::StringIter { s, next } => Some((o, s, next)),
                _ => None,
            },
            _ => None,
        };
        let Some((o, s, i)) = it else { return vm.incompatible("String Iterator.prototype.next", this) };
        let s = vm.heap.str(s);
        if i >= s.len() {
            return Ok(vm.iter_result(Value::Undefined, true));
        }
        let n = s.code_point(i).1;
        if let Kind::StringIter { next, .. } = &mut vm.heap[o].kind {
            *next += n;
        }
        let v = vm.new_slice(&s, i, i + n);
        Ok(vm.iter_result(v, false))
    });
    vm.tag(i, "String Iterator");
}

pub(crate) fn string(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    if let (Value::Undefined, [v @ Value::Str(_)]) = (vm.new_target, args) {
        return Ok(*v);
    }
    let s = match args.first() {
        None => vm.atom_value(a::EMPTY),
        Some(&Value::Sym(s)) if vm.new_target.is_undefined() => {
            let t = vm.key_text(PropKey::Sym(s));
            return Ok(vm.new_str(t));
        }
        Some(&v) => Value::Str(vm.to_string(v)?),
    };
    match (vm.new_target, s) {
        (Value::Obj(t), Value::Str(s)) => vm.create_from(t, P::String, Kind::String(s)).map(Value::Obj),
        _ => Ok(s),
    }
}

fn this_string(vm: &mut Vm, this: Value, name: &str) -> Res<StrId> {
    if this.is_nullish() {
        return Err(vm.type_error(format!("String.prototype.{name} called on null or undefined")));
    }
    vm.to_string(this)
}
fn this_str(vm: &mut Vm, this: Value, name: &str) -> Res<Str> {
    let s = this_string(vm, this, name)?;
    Ok(vm.heap.str(s))
}
fn this_value(vm: &mut Vm, this: Value, name: &str) -> Res {
    match this {
        Value::Str(_) => return Ok(this),
        Value::Obj(o) => {
            if let Kind::String(s) = vm.heap[o].kind {
                return Ok(Value::Str(s));
            }
        }
        _ => {}
    }
    Err(vm.type_error(format!("String.prototype.{name} requires that 'this' be a String")))
}

pub(super) fn part(vm: &mut Vm, s: StrId, from: f64, to: f64) -> Value {
    if from >= to {
        return vm.atom_value(a::EMPTY);
    }
    if from == 0.0 && to == vm.heap.str_len(s) as f64 {
        return Value::Str(s);
    }
    let (from, to) = (from as usize, to as usize);
    let mut some = [0; 15];
    if let (1..=15, Some(all)) = (to - from, vm.heap.narrow(s)) {
        some[..to - from].copy_from_slice(&all[from..to]);
        return Value::Str(vm.heap.new_narrow(&some[..to - from]));
    }
    let t = vm.heap.str(s).slice(from, to);
    vm.new_str(t)
}

fn raw(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let t = vm.to_object(arg(args, 0))?;
    let r = vm.get(t, a::RAW)?;
    let r = vm.to_object(r)?;
    let n = vm.length_of(r)?;
    let mut parts = Vec::new();
    for i in 0..n as usize {
        let v = vm.get(r, PropKey::Index(i as u32))?;
        parts.push(vm.to_str(v)?);
        if (i + 1) < n as usize && i + 1 < args.len() {
            parts.push(vm.to_str(args[i + 1])?);
        }
    }
    vm.join(&parts, &Str::empty())
}

fn at(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let s = this_string(vm, this, "at")?;
    let n = vm.heap.str_len(s) as f64;
    let i = vm.to_integer(arg(args, 0))?;
    let i = if i < 0.0 { n + i } else { i };
    if i < 0.0 || i >= n {
        return Ok(Value::Undefined);
    }
    Ok(part(vm, s, i, i + 1.0))
}
fn char_at(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let s = this_string(vm, this, "charAt")?;
    let i = vm.to_integer(arg(args, 0))?;
    if i < 0.0 || i >= vm.heap.str_len(s) as f64 {
        return Ok(vm.atom_value(a::EMPTY));
    }
    Ok(part(vm, s, i, i + 1.0))
}
fn char_code_at(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    if let (Value::Str(s), Value::Num(n)) = (this, arg(args, 0)) {
        if n >= 0.0 {
            return Ok(Value::Num(vm.heap.unit_at(s, n as usize).map_or(f64::NAN, |u| u as f64)));
        }
    }
    if let (Value::Str(s), Some(&Value::Num(n))) = (this, args.first()) {
        let i = n as u32;
        if let (true, Some(u)) = (i as f64 == n, vm.heap.unit_at(s, i as usize)) {
            return Ok(Value::Num(u as f64));
        }
    }
    let s = this_str(vm, this, "charCodeAt")?;
    let i = vm.to_integer(arg(args, 0))?;
    if i < 0.0 || i >= s.len() as f64 {
        return Ok(Value::Num(f64::NAN));
    }
    Ok(Value::Num(s.at(i as usize) as f64))
}
fn code_point_at(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let s = this_str(vm, this, "codePointAt")?;
    let i = vm.to_integer(arg(args, 0))?;
    if i < 0.0 || i >= s.len() as f64 {
        return Ok(Value::Undefined);
    }
    Ok(Value::Num(s.code_point(i as usize).0 as f64))
}

fn contains(vm: &mut Vm, this: Value, args: &[Value], name: &str) -> Res {
    let s = this_str(vm, this, name)?;
    if vm.is_regexp(arg(args, 0))? {
        return Err(vm.type_error(format!("First argument to String.prototype.{name} must not be a regular expression")));
    }
    let t = vm.to_str(arg(args, 0))?;
    let n = s.len() as f64;
    let default = if name == "endsWith" { n } else { 0.0 };
    let pos = if arg(args, 1).is_undefined() { default } else { vm.to_integer(args[1])?.clamp(0.0, n) } as usize;
    Ok(match name {
        "includes" => s.find(&t, pos).is_some(),
        "startsWith" => s.matches_at(&t, pos),
        _ => pos >= t.len() && s.matches_at(&t, pos - t.len()),
    }
    .into())
}

fn index_of(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let s = this_str(vm, this, "indexOf")?;
    let t = vm.to_str(arg(args, 0))?;
    let from = vm.to_integer(arg(args, 1))?.clamp(0.0, s.len() as f64);
    Ok(Value::Num(s.find(&t, from as usize).map_or(-1.0, |i| i as f64)))
}
fn last_index_of(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let s = this_str(vm, this, "lastIndexOf")?;
    let t = vm.to_str(arg(args, 0))?;
    let n = vm.to_number(arg(args, 1))?;
    let from = if n.is_nan() { f64::INFINITY } else { n }.clamp(0.0, s.len() as f64);
    Ok(Value::Num(s.rfind(&t, from as usize).map_or(-1.0, |i| i as f64)))
}

fn normalize(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let s = this_str(vm, this, "normalize")?;
    let form = if arg(args, 0).is_undefined() { "NFC".into() } else { vm.to_text(args[0])? };
    if !["NFC", "NFD", "NFKC", "NFKD"].contains(&form.as_str()) {
        return Err(vm.range_error(format!("The normalization form should be one of NFC, NFD, NFKC, NFKD.")));
    }
    // Lone surrogates stay as they are, between pieces of proper text.
    let mut out = StrBuf::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut StrBuf| {
        let done: String = match form.as_str() {
            "NFC" => run.nfc().collect(),
            "NFD" => run.nfd().collect(),
            "NFKC" => run.nfkc().collect(),
            _ => run.nfkd().collect(),
        };
        out.push_str(&done);
        run.clear();
    };
    for c in char::decode_utf16(s.units()) {
        match c {
            Ok(c) => run.push(c),
            Err(e) => {
                flush(&mut run, &mut out);
                out.push(e.unpaired_surrogate());
            }
        }
    }
    flush(&mut run, &mut out);
    Ok(vm.new_str(out.finish()))
}

fn pad(vm: &mut Vm, this: Value, args: &[Value], start: bool) -> Res {
    let s = this_str(vm, this, if start { "padStart" } else { "padEnd" })?;
    let n = vm.to_length(arg(args, 0))?;
    if n <= s.len() as f64 {
        return Ok(vm.new_str(s));
    }
    let fill = if arg(args, 1).is_undefined() { " ".into() } else { vm.to_str(args[1])? };
    if fill.is_empty() {
        return Ok(vm.new_str(s));
    }
    if n > MAX_STRING as f64 {
        return Err(vm.range_error("Invalid string length"));
    }
    let mut out = StrBuf::new();
    if !start {
        out.push_js(&s);
    }
    let mut left = n as usize - s.len();
    while left > 0 {
        let k = left.min(fill.len());
        out.push_js(&fill.slice(0, k));
        left -= k;
    }
    if start {
        out.push_js(&s);
    }
    Ok(vm.new_str(out.finish()))
}

fn repeat(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let s = this_str(vm, this, "repeat")?;
    let n = vm.to_integer(arg(args, 0))?;
    if n < 0.0 || n.is_infinite() {
        let what = vm.to_text(arg(args, 0))?;
        return Err(vm.range_error(format!("Invalid count value: {what}")));
    }
    if n * s.len() as f64 > MAX_STRING as f64 {
        return Err(vm.range_error("Invalid string length"));
    }
    if s.is_empty() {
        return Ok(vm.new_str(s));
    }
    let r = match &s {
        Str::Narrow(b) => Str::Narrow(b.repeat(n as usize).into()),
        Str::Wide(b) if n > 0.0 => Str::Wide(b.repeat(n as usize).into()),
        _ => Str::empty(),
    };
    Ok(vm.new_str(r))
}

/// `toLocaleLowerCase` and `toLocaleUpperCase`. Three languages have letters
/// that go another way (Unicode SpecialCasing).
fn in_language(vm: &mut Vm, this: Value, args: &[Value], up: bool) -> Res {
    let name = if up { "toLocaleUpperCase" } else { "toLocaleLowerCase" };
    let s = this_str(vm, this, name)?;
    let language = super::intl::first_language(vm, arg(args, 0))?;
    // Whether the marks behind a letter contain one above it.
    let above = |rest: &str| {
        let mut marks = rest.chars().take_while(|c| ('\u{300}'..='\u{36f}').contains(c));
        marks.any(|c| matches!(c, '\u{300}'..='\u{314}' | '\u{33d}'..='\u{344}' | '\u{346}' | '\u{34a}'..='\u{34c}' | '\u{350}'..='\u{352}' | '\u{357}' | '\u{35b}' | '\u{363}'..='\u{36f}'))
    };
    let special = |t: &str, f: &dyn Fn(char, &str, &str) -> Option<&'static str>| {
        let mut out = String::new();
        let mut plain = 0;
        for (i, c) in t.char_indices() {
            if let Some(to) = f(c, &t[..i], &t[i + c.len_utf8()..]) {
                out += &if up { t[plain..i].to_uppercase() } else { t[plain..i].to_lowercase() };
                out += to;
                plain = i + c.len_utf8();
            }
        }
        out + &if up { t[plain..].to_uppercase() } else { t[plain..].to_lowercase() }
    };
    match (language.as_str(), up) {
        ("tr" | "az", true) => Ok(map_case(vm, &s, |t| special(t, &|c, _, _| (c == 'i').then_some("\u{130}")))),
        ("tr" | "az", false) => Ok(map_case(vm, &s, |t| {
            special(t, &|c, before, after| match c {
                '\u{130}' => Some("i"),
                'I' if after.starts_with('\u{307}') => Some("i"),
                'I' => Some("\u{131}"),
                '\u{307}' if before.ends_with('I') => Some(""),
                _ => None,
            })
        })),
        ("lt", true) => Ok(map_case(vm, &s, |t| {
            special(t, &|c, before, _| {
                let base = before.trim_end_matches(|c| ('\u{300}'..='\u{36f}').contains(&c) && !above(&c.to_string()));
                (c == '\u{307}' && base.ends_with(['i', 'j', '\u{12f}', '\u{268}', '\u{1ecb}', '\u{1e2d}', '\u{456}', '\u{458}', '\u{249}'])).then_some("")
            })
        })),
        ("lt", false) => Ok(map_case(vm, &s, |t| {
            special(t, &|c, _, after| match c {
                'I' if above(after) => Some("i\u{307}"),
                'J' if above(after) => Some("j\u{307}"),
                '\u{12e}' if above(after) => Some("\u{12f}\u{307}"),
                '\u{cc}' => Some("i\u{307}\u{300}"),
                '\u{cd}' => Some("i\u{307}\u{301}"),
                '\u{128}' => Some("i\u{307}\u{303}"),
                _ => None,
            })
        })),
        (_, true) => upper(vm, this, name),
        (_, false) => lower(vm, this, name),
    }
}
fn lower(vm: &mut Vm, this: Value, name: &str) -> Res {
    let s = this_str(vm, this, name)?;
    if let Str::Narrow(b) = &s {
        // Upper case letters are in two ranges, their lower case 32 higher.
        let up = |c: u8| c.is_ascii_uppercase() || (0xc0..=0xde).contains(&c) && c != 0xd7;
        if !b.iter().any(|&c| up(c)) {
            return Ok(vm.new_str(s));
        }
        return Ok(vm.new_str(Str::Narrow(b.iter().map(|&c| if up(c) { c + 32 } else { c }).collect())));
    }
    Ok(map_case(vm, &s, |t| t.to_lowercase()))
}
fn upper(vm: &mut Vm, this: Value, name: &str) -> Res {
    let s = this_str(vm, this, name)?;
    if let Str::Narrow(b) = &s {
        if b.is_ascii() {
            return Ok(vm.new_str(Str::Narrow(b.to_ascii_uppercase().into())));
        }
    }
    Ok(map_case(vm, &s, |t| t.to_uppercase()))
}
fn map_case(vm: &mut Vm, s: &Str, f: impl Fn(&str) -> String) -> Value {
    let mut out = StrBuf::new();
    let mut run = String::new();
    for c in char::decode_utf16(s.units()) {
        match c {
            Ok(c) => run.push(c),
            Err(e) => {
                out.push_str(&f(&run));
                run.clear();
                out.push(e.unpaired_surrogate());
            }
        }
    }
    out.push_str(&f(&run));
    vm.new_str(out.finish())
}

// ---- with regular expressions -----------------------------------------

fn by_regexp(vm: &mut Vm, this: Value, args: &[Value], sym: SymId, name: &str) -> Res {
    if this.is_nullish() {
        return Err(vm.type_error(format!("String.prototype.{name} called on null or undefined")));
    }
    let r = arg(args, 0);
    if r.as_obj().is_some() {
        if sym == SYM_MATCH_ALL && vm.is_regexp(r)? {
            let flags = vm.get_v(r, a::FLAGS)?;
            if flags.is_nullish() {
                return Err(vm.type_error("String.prototype.matchAll called with a non-global RegExp argument"));
            }
            if !vm.to_str(flags)?.units().any(|u| u == b'g' as u16) {
                return Err(vm.type_error("String.prototype.matchAll called with a non-global RegExp argument"));
            }
        }
        if let Some(f) = vm.get_method(r, PropKey::Sym(sym))? {
            return vm.call_with(f, r, [this]);
        }
    }
    let s = Value::Str(vm.to_string(this)?);
    let pattern = if r.is_undefined() { Str::empty() } else { vm.to_str(r)? };
    let regex = vm.new_regexp(pattern, if sym == SYM_MATCH_ALL { "g".into() } else { Str::empty() })?;
    vm.invoke(regex, PropKey::Sym(sym), &[s])
}

fn replace(vm: &mut Vm, this: Value, args: &[Value], all: bool) -> Res {
    let name = if all { "replaceAll" } else { "replace" };
    if this.is_nullish() {
        return Err(vm.type_error(format!("String.prototype.{name} called on null or undefined")));
    }
    let (pattern, mut with) = (arg(args, 0), arg(args, 1));
    if pattern.as_obj().is_some() {
        if all && vm.is_regexp(pattern)? {
            let flags = vm.get_v(pattern, a::FLAGS)?;
            if flags.is_nullish() || !vm.to_str(flags)?.units().any(|u| u == b'g' as u16) {
                return Err(vm.type_error("replaceAll must be called with a global RegExp"));
            }
        }
        if let Some(f) = vm.get_method(pattern, PropKey::Sym(SYM_REPLACE))? {
            return vm.call_with(f, pattern, [this, with]);
        }
    }
    let subject = Value::Str(vm.to_string(this)?);
    let s = vm.text(subject);
    let pat = vm.to_string(pattern)?;
    let t = vm.heap.str(pat);
    let function = vm.is_callable(with);
    if !function {
        with = Value::Str(vm.to_string(with)?);
    }
    let template = vm.text(with);
    let mut out = StrBuf::new();
    let mut end = 0;
    let mut from = 0;
    while let Some(i) = s.find(&t, from) {
        out.push_js(&s.slice(end, i));
        if function {
            let r = vm.call(with, Value::Undefined, &[Value::Str(pat), Value::Num(i as f64), subject])?;
            let r = vm.to_str(r)?;
            out.push_js(&r);
        } else {
            vm.substitute(&template, &s, i, &t, &[], Value::Undefined, &mut out)?;
        }
        end = i + t.len();
        if !all {
            break;
        }
        from = end.max(i + 1);
    }
    out.push_js(&s.slice(end, s.len()));
    if out.len() > MAX_STRING {
        return Err(vm.range_error("Invalid string length"));
    }
    Ok(vm.new_str(out.finish()))
}

fn split(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    if this.is_nullish() {
        return Err(vm.type_error("String.prototype.split called on null or undefined"));
    }
    let (sep, limit) = (arg(args, 0), arg(args, 1));
    if sep.as_obj().is_some() {
        if let Some(f) = vm.get_method(sep, PropKey::Sym(SYM_SPLIT))? {
            return vm.call_with(f, sep, [this, limit]);
        }
    }
    let s = vm.to_str(this)?;
    let limit = if limit.is_undefined() { u32::MAX } else { vm.to_uint32(limit)? } as usize;
    let t = vm.to_str(sep)?;
    if limit == 0 {
        return Ok(Value::Obj(vm.new_array(Vec::new())));
    }
    if sep.is_undefined() {
        let v = vm.new_str(s);
        return Ok(Value::Obj(vm.new_array(vec![v])));
    }
    let mut out = Vec::new();
    if t.is_empty() {
        for i in 0..s.len().min(limit) {
            out.push(vm.new_slice(&s, i, i + 1));
        }
        return Ok(Value::Obj(vm.new_array(out)));
    }
    let mut from = 0;
    while let Some(i) = s.find(&t, from) {
        out.push(vm.new_slice(&s, from, i));
        if out.len() >= limit {
            return Ok(Value::Obj(vm.new_array(out)));
        }
        from = i + t.len();
    }
    out.push(vm.new_slice(&s, from, s.len()));
    Ok(Value::Obj(vm.new_array(out)))
}

// ---- Annex B ----------------------------------------------------------

fn html_methods(vm: &mut Vm, p: ObjId) {
    macro_rules! html {
        ($($name:literal $tag:literal $attr:literal;)*) => { $(
            vm.method(p, $name, if $attr.is_empty() { 0 } else { 1 }, |vm, this, args| {
                let s = this_str(vm, this, $name)?;
                let mut open = format!("<{}", $tag);
                if !$attr.is_empty() {
                    let v = vm.to_text(arg(args, 0))?.replace('"', "&quot;");
                    open += &format!(" {}=\"{v}\"", $attr);
                }
                let close = format!("</{}>", $tag);
                vm.join(&[(open + ">").into(), s, close.into()], &Str::empty())
            });
        )* };
    }
    html! {
        "anchor" "a" "name"; "big" "big" ""; "blink" "blink" ""; "bold" "b" ""; "fixed" "tt" "";
        "fontcolor" "font" "color"; "fontsize" "font" "size"; "italics" "i" ""; "link" "a" "href";
        "small" "small" ""; "strike" "strike" ""; "sub" "sub" ""; "sup" "sup" "";
    }
}
