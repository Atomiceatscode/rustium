//! `JSON`.

use crate::atoms as a;
use crate::heap::*;
use crate::string::{Str, StrBuf};
use crate::vm::*;

pub fn install(vm: &mut Vm) {
    let j = vm.new_object();
    vm.method(j, "parse", 2, |vm, _, args| {
        let s = vm.to_str(arg(args, 0))?;
        if vm.is_callable(arg(args, 1)) {
            let mut p = Parser { s: &s, i: 0, trace: Some(Text::default()) };
            let v = p.all(vm)?;
            let root = vm.new_object();
            vm.put_data(root, a::EMPTY, v);
            return revive(vm, root, a::EMPTY.into(), arg(args, 1), p.trace.as_ref(), &s);
        }
        vm.parse_json(&s)
    });
    vm.method(j, "stringify", 3, stringify);
    vm.method(j, "rawJSON", 1, |vm, _, args| {
        let s = vm.to_string(arg(args, 0))?;
        let t = vm.heap.str(s);
        let bad = |u: u16| matches!(u, 9 | 10 | 13 | 32);
        if t.is_empty() || bad(t.at(0)) || bad(t.at(t.len() - 1)) || matches!(t.at(0), 0x5b | 0x7b) {
            return Err(vm.syntax_error("Invalid value for JSON.rawJSON"));
        }
        vm.parse_json(&t)?;
        let o = vm.new_with(None, Kind::RawJson);
        let k = vm.heap.key("rawJSON");
        vm.put(o, k, Value::Str(s), E);
        vm.heap[o].extensible = false;
        Ok(Value::Obj(o))
    });
    vm.method(j, "isRawJSON", 1, |vm, _, args| {
        Ok(matches!(arg(args, 0), Value::Obj(o) if matches!(vm.heap[o].kind, Kind::RawJson)).into())
    });
    vm.tag(j, "JSON");
    let g = vm.global;
    vm.constant(g, "JSON", j, WC);
}

/// Where a value came from, for `context.source`.
#[derive(Default)]
struct Text {
    value: Value,
    range: (usize, usize),
    parts: std::collections::HashMap<PropKey, Text>,
}

fn revive(vm: &mut Vm, holder: ObjId, key: PropKey, f: Value, text: Option<&Text>, s: &Str) -> Res {
    vm.check_stack()?;
    let v = vm.get(holder, key)?;
    // A value that was changed since has no source.
    let text = text.filter(|t| vm.same_value(t.value, v));
    if let Value::Obj(o) = v {
        let keys = if vm.is_array(v)? {
            (0..vm.length_of(o)? as u32).map(PropKey::Index).collect()
        } else {
            let keys = vm.enumerable_own(o, IterKind::Keys)?;
            keys.into_iter().map(|k| vm.to_key(k)).collect::<Res<Vec<_>>>()?
        };
        for k in keys {
            let new = revive(vm, o, k, f, text.and_then(|t| t.parts.get(&k)), s)?;
            if new.is_undefined() {
                vm.delete(o, k)?;
            } else {
                vm.define(o, k, crate::object::Desc::data(new, WEC))?;
            }
        }
    }
    let k = vm.key_value(key);
    let context = vm.new_object();
    if let (Some(t), false) = (text, matches!(v, Value::Obj(_))) {
        let k = vm.heap.key("source");
        let s = vm.new_str(s.slice(t.range.0, t.range.1));
        vm.put(context, k, s, WEC);
    }
    vm.call(f, Value::Obj(holder), &[k, v, Value::Obj(context)])
}

// ---- parsing ----------------------------------------------------------

struct Parser<'a> {
    s: &'a Str,
    i: usize,
    /// The text of the last value, if that is asked for.
    trace: Option<Text>,
}

impl Vm {
    pub fn parse_json(&mut self, s: &Str) -> Res {
        Parser { s, i: 0, trace: None }.all(self)
    }
}

impl Parser<'_> {
    fn all(&mut self, vm: &mut Vm) -> Res {
        let v = self.value(vm)?;
        self.space();
        if self.i < self.s.len() {
            return self.fail(vm);
        }
        Ok(v)
    }
    /// Remembers the text of the value just read as a part of another.
    #[inline]
    fn part(&mut self, parts: &mut std::collections::HashMap<PropKey, Text>, key: PropKey) {
        if let Some(t) = &mut self.trace {
            parts.insert(key, std::mem::take(t));
        }
    }
    fn value(&mut self, vm: &mut Vm) -> Res {
        self.space();
        let from = self.i;
        let v = self.any(vm)?;
        if let Some(t) = &mut self.trace {
            vm.keep(v);
            t.value = v;
            t.range = (from, self.i);
        }
        Ok(v)
    }
    fn end(&mut self, parts: std::collections::HashMap<PropKey, Text>) {
        if let Some(t) = &mut self.trace {
            t.parts = parts;
        }
    }
    #[inline]
    fn peek(&self) -> Option<u16> {
        (self.i < self.s.len()).then(|| self.s.at(self.i))
    }
    fn space(&mut self) {
        while let Some(9 | 10 | 13 | 32) = self.peek() {
            self.i += 1;
        }
    }
    fn fail<T>(&self, vm: &mut Vm) -> Res<T> {
        let Some(_) = self.peek() else { return Err(vm.syntax_error("Unexpected end of JSON input")) };
        let text = self.s.to_string();
        let c = char::from_u32(self.s.code_point(self.i).0).unwrap_or('\u{fffd}');
        let short = if text.chars().count() <= 40 {
            format!("\"{text}\" is not valid JSON")
        } else {
            let from = self.i.saturating_sub(10);
            let to = (self.i + 10).min(self.s.len());
            let dots = |b: bool| if b { "..." } else { "" };
            format!("{}\"{}\"{} is not valid JSON", dots(from > 0), self.s.slice(from, to), dots(to < self.s.len()))
        };
        Err(vm.syntax_error(format!("Unexpected token '{c}', {short}")))
    }
    fn word(&mut self, vm: &mut Vm, w: &str, v: Value) -> Res {
        for b in w.bytes() {
            if self.peek() != Some(b as u16) {
                return self.fail(vm);
            }
            self.i += 1;
        }
        Ok(v)
    }

    fn any(&mut self, vm: &mut Vm) -> Res {
        let Some(u) = self.peek() else { return self.fail(vm) };
        match u as u8 as char {
            _ if u > 127 => self.fail(vm),
            '{' => self.object(vm),
            '[' => {
                vm.check_stack()?;
                self.i += 1;
                let mut items = Vec::new();
                let mut parts = Default::default();
                self.space();
                if self.peek() == Some(b']' as u16) {
                    self.i += 1;
                    return Ok(Value::Obj(vm.new_array(items)));
                }
                loop {
                    items.push(self.value(vm)?);
                    self.part(&mut parts, PropKey::Index(items.len() as u32 - 1));
                    self.space();
                    match self.peek() {
                        Some(0x2c) => self.i += 1,
                        Some(0x5d) => {
                            self.i += 1;
                            self.end(parts);
                            return Ok(Value::Obj(vm.new_array(items)));
                        }
                        _ => return self.fail(vm),
                    }
                }
            }
            '"' => {
                let s = self.string(vm)?;
                Ok(vm.new_str(s))
            }
            't' => self.word(vm, "true", Value::Bool(true)),
            'f' => self.word(vm, "false", Value::Bool(false)),
            'n' => self.word(vm, "null", Value::Null),
            '-' | '0'..='9' => self.number(vm),
            _ => self.fail(vm),
        }
    }

    fn object(&mut self, vm: &mut Vm) -> Res {
        vm.check_stack()?;
        self.i += 1;
        let o = vm.new_object();
        let mut parts = Default::default();
        self.space();
        if self.peek() == Some(b'}' as u16) {
            self.i += 1;
            return Ok(Value::Obj(o));
        }
        loop {
            self.space();
            if self.peek() != Some(b'"' as u16) {
                return self.fail(vm);
            }
            let k = self.string(vm)?;
            let k = match k.array_index() {
                Some(i) => PropKey::Index(i),
                None => PropKey::Str(vm.heap.atoms.add(k)),
            };
            self.space();
            if self.peek() != Some(b':' as u16) {
                return self.fail(vm);
            }
            self.i += 1;
            let v = self.value(vm)?;
            vm.put(o, k, v, WEC);
            self.part(&mut parts, k);
            self.space();
            match self.peek() {
                Some(0x2c) => self.i += 1,
                Some(0x7d) => {
                    self.i += 1;
                    self.end(parts);
                    return Ok(Value::Obj(o));
                }
                _ => return self.fail(vm),
            }
        }
    }

    fn string(&mut self, vm: &mut Vm) -> Res<Str> {
        self.i += 1;
        let start = self.i;
        loop {
            match self.peek() {
                Some(0x22) => {
                    self.i += 1;
                    return Ok(self.s.slice(start, self.i - 1));
                }
                Some(0x5c) => break,
                Some(u) if u >= 32 => self.i += 1,
                Some(_) => return Err(vm.syntax_error(format!("Bad control character in string literal in JSON at position {}", self.i))),
                None => return Err(vm.syntax_error(format!("Unterminated string in JSON at position {}", self.i))),
            }
        }
        let mut out = StrBuf::new();
        out.push_js(&self.s.slice(start, self.i));
        loop {
            match self.peek() {
                Some(0x22) => {
                    self.i += 1;
                    return Ok(out.finish());
                }
                Some(0x5c) => {
                    self.i += 1;
                    let c = match self.peek() {
                        Some(u @ (0x22 | 0x5c | 0x2f)) => u,
                        Some(0x62) => 8,
                        Some(0x66) => 12,
                        Some(0x6e) => 10,
                        Some(0x72) => 13,
                        Some(0x74) => 9,
                        Some(0x75) => {
                            let hex = (1..5).try_fold(0u32, |n, k| {
                                let u = (self.i + k < self.s.len()).then(|| self.s.at(self.i + k))?;
                                Some(n * 16 + char::from_u32(u as u32)?.to_digit(16)?)
                            });
                            let Some(h) = hex else {
                                return Err(vm.syntax_error(format!("Bad Unicode escape in JSON at position {}", self.i + 1)));
                            };
                            self.i += 4;
                            h as u16
                        }
                        _ => return Err(vm.syntax_error(format!("Bad escaped character in JSON at position {}", self.i))),
                    };
                    out.push(c);
                    self.i += 1;
                }
                Some(u) if u >= 32 => {
                    out.push(u);
                    self.i += 1;
                }
                Some(_) => return Err(vm.syntax_error(format!("Bad control character in string literal in JSON at position {}", self.i))),
                None => return Err(vm.syntax_error(format!("Unterminated string in JSON at position {}", self.i))),
            }
        }
    }

    fn number(&mut self, vm: &mut Vm) -> Res {
        let start = self.i;
        if self.peek() == Some(b'-' as u16) {
            self.i += 1;
        }
        let digits = |p: &mut Self| {
            let from = p.i;
            while let Some(0x30..=0x39) = p.peek() {
                p.i += 1;
            }
            p.i > from
        };
        if self.peek() == Some(b'0' as u16) {
            self.i += 1;
        } else if !digits(self) {
            if self.peek().is_none() {
                return Err(vm.syntax_error("No number after minus sign in JSON at position 1"));
            }
            return self.fail(vm);
        }
        if self.peek() == Some(b'.' as u16) {
            self.i += 1;
            if !digits(self) {
                return Err(vm.syntax_error(format!("Unterminated fractional number in JSON at position {}", self.i)));
            }
        }
        if let Some(0x45 | 0x65) = self.peek() {
            self.i += 1;
            if let Some(0x2b | 0x2d) = self.peek() {
                self.i += 1;
            }
            if !digits(self) {
                return Err(vm.syntax_error(format!("Exponent part is missing a number in JSON at position {}", self.i)));
            }
        }
        let text: String = (start..self.i).map(|i| self.s.at(i) as u8 as char).collect();
        Ok(Value::Num(text.parse().unwrap_or(f64::NAN)))
    }
}

// ---- writing ----------------------------------------------------------

pub fn quote(s: &Str, out: &mut StrBuf) {
    out.push(b'"' as u16);
    let n = s.len();
    let mut i = 0;
    let mut start = 0;
    while i < n {
        let u = s.at(i);
        let escape: Option<String> = match u {
            0x22 => Some("\\\"".into()),
            0x5c => Some("\\\\".into()),
            8 => Some("\\b".into()),
            12 => Some("\\f".into()),
            10 => Some("\\n".into()),
            13 => Some("\\r".into()),
            9 => Some("\\t".into()),
            0..=31 => Some(format!("\\u{u:04x}")),
            0xd800..=0xdfff => {
                if s.code_point(i).1 == 2 {
                    i += 2;
                    continue;
                }
                Some(format!("\\u{u:04x}"))
            }
            _ => None,
        };
        if let Some(e) = escape {
            out.push_js(&s.slice(start, i));
            out.push_str(&e);
            start = i + 1;
        }
        i += 1;
    }
    out.push_js(&s.slice(start, n));
    out.push(b'"' as u16);
}

struct Writer {
    out: StrBuf,
    replacer: Value,
    list: Option<Vec<PropKey>>,
    gap: Str,
    indent: Str,
    stack: Vec<ObjId>,
}

fn stringify(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let mut w = Writer {
        out: StrBuf::new(),
        replacer: Value::Undefined,
        list: None,
        gap: Str::empty(),
        indent: Str::empty(),
        stack: Vec::new(),
    };
    if let Value::Obj(r) = arg(args, 1) {
        if vm.is_callable(args[1]) {
            w.replacer = args[1];
        } else if vm.is_array(args[1])? {
            let mut list = Vec::new();
            for i in 0..vm.length_of(r)? as u32 {
                let v = vm.get(r, PropKey::Index(i))?;
                let wanted = match v {
                    Value::Str(_) | Value::Num(_) => true,
                    Value::Obj(o) => matches!(vm.heap[o].kind, Kind::String(_) | Kind::Number(_)),
                    _ => false,
                };
                if wanted {
                    let s = vm.to_string(v)?;
                    let k = vm.heap.str_key(s);
                    if !list.contains(&k) {
                        list.push(k);
                    }
                }
            }
            w.list = Some(list);
        }
    }
    let mut space = arg(args, 2);
    if let Value::Obj(o) = space {
        match vm.heap[o].kind {
            Kind::Number(_) => space = Value::Num(vm.to_number(space)?),
            Kind::String(_) => space = Value::Str(vm.to_string(space)?),
            _ => {}
        }
    }
    w.gap = match space {
        Value::Num(_) => " ".repeat(vm.to_integer(space)?.clamp(0.0, 10.0) as usize).into(),
        Value::Str(s) => {
            let s = vm.heap.str(s);
            s.slice(0, s.len().min(10))
        }
        _ => Str::empty(),
    };
    let holder = vm.new_object();
    let v = arg(args, 0);
    if !w.replacer.is_undefined() {
        vm.put_data(holder, a::EMPTY, v);
    }
    if write(vm, &mut w, holder, a::EMPTY.into(), v)? {
        if w.out.len() > MAX_STRING {
            return Err(vm.range_error("Invalid string length"));
        }
        return Ok(vm.new_str(w.out.finish()));
    }
    Ok(Value::Undefined)
}

/// Writes a value, or nothing if it has no JSON form.
fn write(vm: &mut Vm, w: &mut Writer, holder: ObjId, key: PropKey, v: Value) -> Res<bool> {
    let mut v = v;
    if matches!(v, Value::Obj(_) | Value::Big(_)) {
        let f = vm.get_v(v, a::TO_JSON)?;
        if vm.is_callable(f) {
            let k = vm.key_value(key);
            v = vm.call(f, v, &[k])?;
        }
    }
    if !w.replacer.is_undefined() {
        let k = vm.key_value(key);
        v = vm.call(w.replacer, Value::Obj(holder), &[k, v])?;
    }
    if let Value::Obj(o) = v {
        match vm.heap[o].kind {
            Kind::Number(_) => v = Value::Num(vm.to_number(v)?),
            Kind::String(_) => v = Value::Str(vm.to_string(v)?),
            Kind::Boolean(b) => v = Value::Bool(b),
            Kind::BigInt(b) => v = Value::Big(b),
            Kind::RawJson => {
                let k = vm.heap.key("rawJSON");
                let s = vm.get(o, k)?;
                w.out.push_js(&vm.text(s));
                return Ok(true);
            }
            _ => {}
        }
    }
    match v {
        Value::Null => w.out.push_str("null"),
        Value::Bool(b) => w.out.push_str(if b { "true" } else { "false" }),
        Value::Num(n) => {
            if n.is_finite() {
                w.out.push_str(&crate::number::to_string(n));
            } else {
                w.out.push_str("null");
            }
        }
        Value::Str(s) => quote(&vm.heap.str(s), &mut w.out),
        Value::Big(_) => return Err(vm.type_error("Do not know how to serialize a BigInt")),
        Value::Obj(o) if !vm.heap[o].is_callable() => {
            write_object(vm, w, o)?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn write_object(vm: &mut Vm, w: &mut Writer, o: ObjId) -> Res<()> {
    vm.check_stack()?;
    if w.stack.contains(&o) {
        let what = vm.describe_object(o);
        let what = what.trim_start_matches("#<").trim_end_matches('>');
        return Err(vm.type_error(format!(
            "Converting circular structure to JSON\n    --> starting at object with constructor '{what}'\n    --- property closes the circle"
        )));
    }
    if w.out.len() > MAX_STRING {
        return Err(vm.range_error("Invalid string length"));
    }
    w.stack.push(o);
    let outer = w.indent.clone();
    if !w.gap.is_empty() {
        let mut b = StrBuf::new();
        b.push_js(&outer);
        b.push_js(&w.gap);
        w.indent = b.finish();
    }
    let line = |w: &mut Writer| {
        if !w.gap.is_empty() {
            w.out.push_str("\n");
            w.out.push_js(&w.indent.clone());
        }
    };
    let array = vm.is_array(Value::Obj(o))?;
    w.out.push_str(if array { "[" } else { "{" });
    let mut any = false;
    if array {
        let n = vm.length_of(o)?;
        for i in 0..n as u32 {
            if any {
                w.out.push_str(",");
            }
            any = true;
            line(w);
            let mark = vm.mark();
            let v = vm.get(o, PropKey::Index(i))?;
            if !write(vm, w, o, PropKey::Index(i), v)? {
                w.out.push_str("null");
            }
            vm.release(mark);
        }
    } else {
        let keys = match &w.list {
            Some(l) => l.clone(),
            None => {
                let mut keys = Vec::new();
                for k in vm.own_keys(o)? {
                    if !matches!(k, PropKey::Sym(_)) && vm.get_own(o, k)?.is_some_and(|p| p.attrs & E != 0) {
                        keys.push(k);
                    }
                }
                keys
            }
        };
        for k in keys {
            let mark = vm.mark();
            let v = vm.get(o, k)?;
            // The key is only written if a value follows, which a function
            // call may decide.
            let undo = w.out.len();
            if any {
                w.out.push_str(",");
            }
            line(w);
            let name = match k {
                PropKey::Str(a) => vm.heap.atoms.get(a).clone(),
                k => vm.key_text(k).into(),
            };
            quote(&name, &mut w.out);
            w.out.push_str(if w.gap.is_empty() { ":" } else { ": " });
            if write(vm, w, o, k, v)? {
                any = true;
            } else {
                w.out.truncate(undo);
            }
            vm.release(mark);
        }
    }
    w.stack.pop();
    w.indent = outer;
    if any {
        line(w);
    }
    w.out.push_str(if array { "]" } else { "}" });
    Ok(())
}
