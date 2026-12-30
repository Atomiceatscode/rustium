//! The standard library.

pub(crate) mod array;
pub(crate) mod collections;
mod date;
mod dispose;
mod error;
mod function;
mod intl;
mod iterator;
mod json;
mod number;
mod object;
mod promise;
mod regexp;
mod short;
mod string;
mod symbol;
mod temporal;
mod typed;

use crate::atoms as a;
use crate::heap::*;
use crate::number::parse_decimal_prefix;
use crate::string::{is_space, Str, StrBuf};
use crate::vm::*;

pub use date::{abbreviation, local_parts, now, set_local_zone, to_iso, Parts};
pub use dispose::Disposer;
pub(crate) use error::error as new_error;
pub use intl::IntlObject;
pub use temporal::Temporal;
pub use number::arith_of;
pub use typed::{f16_to_f64, f64_to_f16};

/// Creates all standard objects.
pub(crate) fn install(vm: &mut Vm) {
    // Everything inherits from these, so they come first.
    let object = vm.p(P::Object);
    vm.object_shape = vm.shape_for(Some(object));
    let function = vm.new_with(Some(object), Kind::Ordinary);
    vm.set_intrinsic(P::Function, function);
    let base = vm.shape_for(Some(function));
    let plain = vm.heap.shapes.with(base, a::LENGTH.into(), C);
    let plain = vm.heap.shapes.with(plain, a::NAME.into(), C);
    vm.fn_shapes = [plain, vm.heap.shapes.with(plain, a::PROTOTYPE.into(), W), plain, plain];

    vm.global = vm.new_with(Some(object), Kind::Ordinary);
    vm.global_this = vm.global;
    // Changes to it have to invalidate caches like those to prototypes.
    let g = vm.global;
    vm.heap[g].is_proto = true;

    function::install(vm);
    object::install(vm);
    symbol::install(vm);
    error::install(vm);
    iterator::install(vm);
    array::install(vm);
    string::install(vm);
    number::install(vm);
    collections::install(vm);
    promise::install(vm);
    dispose::install(vm);
    regexp::install(vm);
    date::install(vm);
    json::install(vm);
    typed::install(vm);
    intl::install(vm);
    temporal::install(vm);
    crate::wasm::install(vm);
    globals(vm);
    short::install(vm);
}

impl Vm {
    pub fn method(&mut self, o: ObjId, name: &str, length: u32, f: Native) -> ObjId {
        let m = self.new_native(name, length, f);
        let key = self.heap.key(name);
        self.put(o, key, Value::Obj(m), WC);
        m
    }
    pub fn symbol_method(&mut self, o: ObjId, s: SymId, length: u32, f: Native) -> ObjId {
        let m = self.new_native(format!("[{}]", symbol_text(s)).as_str(), length, f);
        self.put(o, PropKey::Sym(s), Value::Obj(m), WC);
        m
    }
    pub fn getter(&mut self, o: ObjId, name: &str, f: Native) {
        let key = self.heap.key(name);
        self.getter_at(o, key, name, f);
    }
    pub fn getter_at(&mut self, o: ObjId, key: PropKey, name: &str, f: Native) {
        let m = self.new_native(format!("get {name}").as_str(), 0, f);
        let v = self.accessor(Value::Obj(m), Value::Undefined);
        self.put(o, key, v, C | ACCESSOR);
    }
    /// `get [Symbol.species]`, which returns the constructor itself.
    pub fn species(&mut self, o: ObjId) {
        fn species(_: &mut Vm, this: Value, _: &[Value]) -> Res {
            Ok(this)
        }
        self.getter_at(o, PropKey::Sym(SYM_SPECIES), "[Symbol.species]", species);
    }
    pub fn constant(&mut self, o: ObjId, name: &str, v: impl Into<Value>, attrs: Attrs) {
        let key = self.heap.key(name);
        self.put(o, key, v.into(), attrs);
    }
    /// Sets `Symbol.toStringTag`.
    pub fn tag(&mut self, o: ObjId, text: &str) {
        let v = self.new_str(text);
        self.put(o, PropKey::Sym(SYM_TO_STRING_TAG), v, C);
        // They hardly ever change, so what they have can be remembered like
        // what prototypes have.
        self.heap[o].is_proto = true;
    }
    /// Creates a constructor for the prototype and makes it a global.
    pub fn class(&mut self, name: &str, length: u32, f: Native, proto: P) -> ObjId {
        let c = self.new_native_with(name, length, f, Vec::new(), true);
        let p = self.p(proto);
        self.link_class(c, p);
        let g = self.global;
        self.constant(g, name, c, WC);
        c
    }
    pub fn link_class(&mut self, class: ObjId, proto: ObjId) {
        self.put(class, a::PROTOTYPE.into(), Value::Obj(proto), 0);
        self.put(proto, a::CONSTRUCTOR.into(), Value::Obj(class), WC);
    }
    /// Creates a prototype object and registers it.
    pub fn new_proto(&mut self, p: P, parent: P) -> ObjId {
        let parent = self.p(parent);
        let o = self.new_prototype(Some(parent));
        self.set_intrinsic(p, o);
        o
    }

    /// For constructors that must be called with `new`.
    pub fn need_new(&mut self, name: &str) -> Res<ObjId> {
        match self.new_target {
            Value::Obj(t) => Ok(t),
            _ => Err(self.type_error(format!("Class constructor {name} cannot be invoked without 'new'"))),
        }
    }
    /// The error for a method called on the wrong kind of object.
    pub fn incompatible<T>(&mut self, method: &str, this: Value) -> Res<T> {
        let what = self.describe(this);
        Err(self.type_error(format!("Method {method} called on incompatible receiver {what}")))
    }

    /// SpeciesConstructor (§7.3.22).
    pub fn species_constructor(&mut self, o: ObjId, default: ObjId) -> Res<ObjId> {
        let c = self.get(o, a::CONSTRUCTOR)?;
        if c.is_undefined() {
            return Ok(default);
        }
        let Value::Obj(c) = c else {
            return Err(self.type_error("object.constructor is not an object"));
        };
        let s = self.get(c, PropKey::Sym(SYM_SPECIES))?;
        match s {
            Value::Undefined | Value::Null => Ok(default),
            Value::Obj(x) if self.is_constructor(s) => Ok(x),
            _ => Err(self.type_error("object.constructor[Symbol.species] is not a constructor")),
        }
    }
}

fn symbol_text(s: SymId) -> String {
    SYMBOLS.iter().find(|x| x.0 == s).map_or(String::new(), |x| format!("Symbol.{}", x.1))
}

// ---- global functions -------------------------------------------------

fn globals(vm: &mut Vm) {
    let g = vm.global;
    vm.put(g, a::GLOBAL_THIS.into(), Value::Obj(vm.global_this), WC);
    vm.put(g, a::UNDEFINED.into(), Value::Undefined, 0);
    vm.put(g, a::NAN.into(), Value::Num(f64::NAN), 0);
    vm.put(g, a::INFINITY.into(), Value::Num(f64::INFINITY), 0);
    fn eval(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
        vm.eval(arg(args, 0), None)
    }
    let e = vm.method(g, "eval", 1, eval);
    vm.set_intrinsic(P::Eval, e);
    vm.method(g, "isNaN", 1, |vm, _, args| Ok(vm.to_number(arg(args, 0))?.is_nan().into()));
    vm.method(g, "isFinite", 1, |vm, _, args| Ok(vm.to_number(arg(args, 0))?.is_finite().into()));
    // `Number` has the same functions.
    let number = vm.get(g, a::NUMBER_CTOR).ok().and_then(Value::as_obj);
    for (name, n, f) in [("parseInt", 2, parse_int as Native), ("parseFloat", 1, parse_float)] {
        let f = vm.method(g, name, n, f);
        if let Some(o) = number {
            vm.constant(o, name, f, WC);
        }
    }
    vm.method(g, "encodeURIComponent", 1, |vm, _, args| encode(vm, arg(args, 0), ""));
    vm.method(g, "encodeURI", 1, |vm, _, args| encode(vm, arg(args, 0), ";/?:@&=+$,#"));
    vm.method(g, "decodeURIComponent", 1, |vm, _, args| decode(vm, arg(args, 0), ""));
    vm.method(g, "decodeURI", 1, |vm, _, args| decode(vm, arg(args, 0), ";/?:@&=+$,#"));
    vm.method(g, "escape", 1, escape);
    vm.method(g, "unescape", 1, unescape);
}

fn parse_float(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    if let Value::Num(n) = arg(args, 0) {
        // Printing it and reading it back changes nothing, except for -0.
        return Ok(Value::Num(n + 0.0));
    }
    let s = vm.to_str(arg(args, 0))?.trim(true, false);
    let bytes: Vec<u8> = s.units().map(|u| if u < 128 { u as u8 } else { b' ' }).collect();
    let (neg, rest) = match bytes.first() {
        Some(b'-') => (true, &bytes[1..]),
        Some(b'+') => (false, &bytes[1..]),
        _ => (false, &bytes[..]),
    };
    let n = if rest.starts_with(b"Infinity") { f64::INFINITY } else { parse_decimal_prefix(rest).map_or(f64::NAN, |p| p.0) };
    Ok(Value::Num(if neg { -n } else { n }))
}

fn parse_int(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    if let (Value::Num(n), Value::Undefined) = (arg(args, 0), arg(args, 1)) {
        if n.trunc() == n && n.abs() < 1e21 {
            return Ok(Value::Num(n + 0.0));
        }
    }
    let s = vm.to_str(arg(args, 0))?;
    let mut radix = vm.to_int32(arg(args, 1))?;
    let units: Vec<u16> = s.units().skip_while(|&u| is_space(u)).collect();
    let mut rest = &units[..];
    let mut neg = false;
    if let Some(&c @ (0x2b | 0x2d)) = rest.first() {
        neg = c == 0x2d;
        rest = &rest[1..];
    }
    let hex = rest.len() >= 2 && rest[0] == b'0' as u16 && rest[1] | 32 == b'x' as u16;
    if hex && (radix == 0 || radix == 16) {
        rest = &rest[2..];
        radix = 16;
    }
    if radix == 0 {
        radix = 10;
    }
    if !(2..=36).contains(&radix) {
        return Ok(Value::Num(f64::NAN));
    }
    let digits: String =
        rest.iter().map_while(|&u| char::from_u32(u as u32).filter(|c| c.is_ascii() && c.is_digit(radix as u32))).collect();
    if digits.is_empty() {
        return Ok(Value::Num(f64::NAN));
    }
    let n = if radix == 10 {
        digits.parse().unwrap_or(f64::NAN)
    } else {
        crate::lexer::parse_radix(&digits, radix as u32)
    };
    Ok(Value::Num(if neg { -n } else { n }))
}

fn encode(vm: &mut Vm, v: Value, keep: &str) -> Res {
    let s = vm.to_str(v)?;
    let mut out = String::with_capacity(s.len());
    for c in char::decode_utf16(s.units()) {
        let Ok(c) = c else { return Err(vm.make_error(P::UriError, "URI malformed")) };
        if c.is_ascii_alphanumeric() || "-_.!~*'()".contains(c) || keep.contains(c) {
            out.push(c);
        } else {
            let mut b = [0; 4];
            c.encode_utf8(&mut b).bytes().for_each(|b| out += &format!("%{b:02X}"));
        }
    }
    Ok(vm.new_str(out))
}

fn hex_at(s: &Str, i: usize, n: usize) -> Option<u32> {
    if i + n > s.len() {
        return None;
    }
    (i..i + n).try_fold(0, |v, k| Some(v * 16 + char::from_u32(s.at(k) as u32)?.to_digit(16)?))
}

fn decode(vm: &mut Vm, v: Value, keep: &str) -> Res {
    let s = vm.to_str(v)?;
    let mut out = StrBuf::new();
    let mut i = 0;
    while i < s.len() {
        if s.at(i) != b'%' as u16 {
            out.push(s.at(i));
            i += 1;
            continue;
        }
        let start = i;
        let mut bytes = Vec::new();
        let mut want = 1;
        while bytes.len() < want {
            let b = if i < s.len() && s.at(i) == b'%' as u16 { hex_at(&s, i + 1, 2) } else { None };
            let Some(b) = b else { return Err(vm.make_error(P::UriError, "URI malformed")) };
            if bytes.is_empty() {
                want = match b {
                    0xc0..=0xdf => 2,
                    0xe0..=0xef => 3,
                    0xf0..=0xf7 => 4,
                    _ => 1,
                };
            }
            bytes.push(b as u8);
            i += 3;
        }
        match std::str::from_utf8(&bytes).ok().and_then(|t| t.chars().next()) {
            Some(c) if c.is_ascii() && keep.contains(c) => out.push_js(&s.slice(start, i)),
            Some(c) => out.push_code_point(c as u32),
            None => return Err(vm.make_error(P::UriError, "URI malformed")),
        }
    }
    Ok(vm.new_str(out.finish()))
}

fn escape(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let s = vm.to_str(arg(args, 0))?;
    let mut out = String::new();
    for u in s.units() {
        match char::from_u32(u as u32).filter(|c| c.is_ascii_alphanumeric() || "@*_+-./".contains(*c)) {
            Some(c) => out.push(c),
            None if u < 256 => out += &format!("%{u:02X}"),
            None => out += &format!("%u{u:04X}"),
        }
    }
    Ok(vm.new_str(out))
}

fn unescape(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let s = vm.to_str(arg(args, 0))?;
    let mut out = StrBuf::new();
    let mut i = 0;
    while i < s.len() {
        if s.at(i) == b'%' as u16 {
            let long = i + 1 < s.len() && s.at(i + 1) == b'u' as u16;
            let (skip, n) = if long { (2, 4) } else { (1, 2) };
            if let Some(c) = hex_at(&s, i + skip, n) {
                out.push(c as u16);
                i += skip + n;
                continue;
            }
        }
        out.push(s.at(i));
        i += 1;
    }
    Ok(vm.new_str(out.finish()))
}
