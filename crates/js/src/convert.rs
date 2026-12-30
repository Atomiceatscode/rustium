//! Type conversion, comparison and operators (ECMA-262 §7, §13).

use crate::atoms::{self as a, Atom};
use crate::bigint::BigInt;
use crate::code::Op;
use crate::code::Type;
use crate::heap::*;
use crate::number;
use crate::string::{Str, StrBuf};
use crate::vm::*;
use std::cmp::Ordering;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hint {
    Default,
    Number,
    String,
}

impl Vm {
    // ---- strings ------------------------------------------------------

    pub fn new_str(&mut self, s: impl Into<Str>) -> Value {
        Value::Str(self.heap.new_str(s.into()))
    }
    /// A string that is a part of another.
    pub fn new_slice(&mut self, s: &Str, from: usize, to: usize) -> Value {
        match s {
            Str::Narrow(n) => Value::Str(self.heap.new_narrow(&n[from..to])),
            Str::Wide(_) => self.new_str(s.slice(from, to)),
        }
    }
    pub fn atom_value(&mut self, a: Atom) -> Value {
        Value::Str(self.heap.atom_str(a))
    }
    /// The contents of a value known to be a string.
    pub fn text(&mut self, v: Value) -> Str {
        match v {
            Value::Str(s) => self.heap.str(s),
            _ => Str::empty(),
        }
    }
    pub fn key_value(&mut self, k: PropKey) -> Value {
        match k {
            PropKey::Str(a) => self.atom_value(a),
            PropKey::Index(i) => self.new_str(number::to_string(i as f64)),
            PropKey::Sym(s) => Value::Sym(s),
        }
    }
    /// A key for error messages.
    pub fn key_text(&self, k: PropKey) -> String {
        match k {
            PropKey::Str(a) => self.heap.atoms.get(a).to_string(),
            PropKey::Index(i) => i.to_string(),
            PropKey::Sym(s) => match &self.heap.syms[s.i()] {
                Symbol { private: true, description: Some(d), .. } => d.to_string(),
                s => format!("Symbol({})", s.description.as_ref().unwrap_or(&Str::empty())),
            },
        }
    }

    // ---- conversion ---------------------------------------------------

    pub fn truthy(&self, v: Value) -> bool {
        match v {
            Value::Bool(b) => b,
            Value::Undefined | Value::Null | Value::Empty => false,
            Value::Num(n) => n != 0.0 && !n.is_nan(),
            Value::Str(s) => self.heap.str_len(s) > 0,
            Value::Big(b) => !self.heap.big(b).is_zero(),
            Value::Obj(o) => self.undefined_like != Some(o),
            Value::Sym(_) => true,
        }
    }

    pub fn to_primitive(&mut self, v: Value, hint: Hint) -> Res {
        let Value::Obj(o) = v else { return Ok(v) };
        if let Some(f) = self.get_method(v, PropKey::Sym(SYM_TO_PRIMITIVE))? {
            let h = match hint {
                Hint::Default => a::DEFAULT,
                Hint::Number => a::NUMBER,
                Hint::String => a::STRING,
            };
            let h = self.atom_value(h);
            let r = self.call(f, v, &[h])?;
            if r.as_obj().is_none() {
                return Ok(r);
            }
            return Err(self.type_error("Cannot convert object to primitive value"));
        }
        self.ordinary_to_primitive(o, hint)
    }
    pub fn ordinary_to_primitive(&mut self, o: ObjId, hint: Hint) -> Res {
        let v = Value::Obj(o);
        let names = if hint == Hint::String { [a::TO_STRING, a::VALUE_OF] } else { [a::VALUE_OF, a::TO_STRING] };
        for n in names {
            let f = self.get(o, n)?;
            if self.is_callable(f) {
                let r = self.call(f, v, &[])?;
                if r.as_obj().is_none() {
                    return Ok(r);
                }
            }
        }
        Err(self.type_error("Cannot convert object to primitive value"))
    }

    pub fn to_number(&mut self, v: Value) -> Res<f64> {
        Ok(match v {
            Value::Num(n) => n,
            Value::Undefined | Value::Empty => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(b) => b as u8 as f64,
            Value::Str(s) => number::from_str(&self.heap.str(s)),
            Value::Sym(_) => return Err(self.type_error("Cannot convert a Symbol value to a number")),
            Value::Big(_) => return Err(self.type_error("Cannot convert a BigInt value to a number")),
            Value::Obj(_) => {
                let p = self.to_primitive(v, Hint::Number)?;
                return self.to_number(p);
            }
        })
    }
    /// A number or a big integer.
    pub fn to_numeric(&mut self, v: Value) -> Res {
        match v {
            Value::Num(_) | Value::Big(_) => Ok(v),
            Value::Obj(_) => {
                let p = self.to_primitive(v, Hint::Number)?;
                self.to_numeric(p)
            }
            _ => self.to_number(v).map(Value::Num),
        }
    }
    /// Truncated towards zero, with NaN as zero.
    pub fn to_integer(&mut self, v: Value) -> Res<f64> {
        let n = self.to_number(v)?;
        Ok(if n.is_nan() { 0.0 } else { n.trunc() + 0.0 })
    }
    pub fn to_int32(&mut self, v: Value) -> Res<i32> {
        match v {
            Value::Num(n) => Ok(number::to_int32(n)),
            _ => self.to_number(v).map(number::to_int32),
        }
    }
    pub fn to_uint32(&mut self, v: Value) -> Res<u32> {
        self.to_int32(v).map(|n| n as u32)
    }
    pub fn to_length(&mut self, v: Value) -> Res<f64> {
        Ok(self.to_integer(v)?.clamp(0.0, MAX_SAFE))
    }
    /// A non-negative integer, or a RangeError.
    pub fn to_index(&mut self, v: Value) -> Res<f64> {
        let n = self.to_integer(v)?;
        if !(0.0..=MAX_SAFE).contains(&n) {
            return Err(self.range_error("Invalid index"));
        }
        Ok(n)
    }
    /// A position relative to the start, or to the end if negative.
    pub fn relative(&mut self, v: Value, len: f64, default: f64) -> Res<f64> {
        if v.is_undefined() {
            return Ok(default);
        }
        let n = self.to_integer(v)?;
        Ok(if n < 0.0 { (len + n).max(0.0) } else { n.min(len) })
    }

    pub fn to_string(&mut self, v: Value) -> Res<StrId> {
        let atom = match v {
            Value::Str(s) => return Ok(s),
            Value::Num(n) => {
                if n >= 0.0 && n < 10.0 && n.trunc() == n {
                    return Ok(self.heap.unit_str(b'0' as u16 + n as u16));
                }
                if n.abs() < 1e15 && n.trunc() == n {
                    return Ok(self.heap.new_narrow(whole(n, &mut [0; 20])));
                }
                return Ok(self.heap.new_str(number::to_string(n).into()));
            }
            Value::Undefined | Value::Empty => a::UNDEFINED,
            Value::Null => a::NULL,
            Value::Bool(true) => a::TRUE,
            Value::Bool(false) => a::FALSE,
            Value::Big(b) => {
                let s = self.heap.big(b).to_string_radix(10);
                return Ok(self.heap.new_str(s.into()));
            }
            Value::Sym(_) => return Err(self.type_error("Cannot convert a Symbol value to a string")),
            Value::Obj(_) => {
                let p = self.to_primitive(v, Hint::String)?;
                return self.to_string(p);
            }
        };
        Ok(self.heap.atom_str(atom))
    }
    pub fn to_str(&mut self, v: Value) -> Res<Str> {
        let s = self.to_string(v)?;
        Ok(self.heap.str(s))
    }
    /// For natives that want an ordinary Rust string.
    pub fn to_text(&mut self, v: Value) -> Res<String> {
        self.to_str(v).map(|s| s.to_string())
    }

    pub fn to_key(&mut self, v: Value) -> Res<PropKey> {
        match v {
            Value::Str(s) => Ok(self.heap.str_key(s)),
            Value::Num(n) if n >= 0.0 && n < u32::MAX as f64 && n.trunc() == n => Ok(PropKey::Index(n as u32)),
            Value::Sym(s) => Ok(PropKey::Sym(s)),
            Value::Obj(_) => {
                let p = self.to_primitive(v, Hint::String)?;
                self.to_key(p)
            }
            _ => {
                let s = self.to_string(v)?;
                Ok(self.heap.str_key(s))
            }
        }
    }
    /// The key for a possibly large integer index.
    pub fn index_key(&mut self, i: f64) -> PropKey {
        if i < u32::MAX as f64 {
            return PropKey::Index(i as u32);
        }
        self.heap.key(&number::to_string(i))
    }

    pub fn to_object(&mut self, v: Value) -> Res<ObjId> {
        let kind = match v {
            Value::Obj(o) => return Ok(o),
            Value::Undefined | Value::Null | Value::Empty => {
                return Err(self.type_error("Cannot convert undefined or null to object"));
            }
            Value::Bool(b) => Kind::Boolean(b),
            Value::Num(n) => Kind::Number(n),
            Value::Str(s) => Kind::String(s),
            Value::Sym(s) => Kind::Symbol(s),
            Value::Big(b) => Kind::BigInt(b),
        };
        let proto = self.proto_of_primitive(v);
        Ok(self.new_with(proto, kind))
    }

    pub fn is_callable(&self, v: Value) -> bool {
        matches!(v, Value::Obj(o) if self.heap[o].is_callable())
    }
    pub fn is_constructor(&self, v: Value) -> bool {
        let Value::Obj(o) = v else { return false };
        match &self.heap[o].kind {
            Kind::Closure(c) => {
                use crate::ast::FuncKind::*;
                matches!(c.func.kind, Constructor | DerivedConstructor)
                    || c.func.kind == Normal && !c.func.is_async && !c.func.is_generator
            }
            Kind::Native(n) => n.constructor,
            Kind::Bound { target, .. } => self.is_constructor(Value::Obj(*target)),
            Kind::Proxy { constructor, .. } => *constructor,
            _ => false,
        }
    }
    pub fn is_array(&mut self, v: Value) -> Res<bool> {
        let Value::Obj(o) = v else { return Ok(false) };
        match self.heap[o].kind {
            Kind::Array { .. } => Ok(true),
            Kind::Proxy { target: Some(t), .. } => self.is_array(Value::Obj(t)),
            Kind::Proxy { .. } => Err(self.type_error("Cannot perform 'IsArray' on a proxy that has been revoked")),
            _ => Ok(false),
        }
    }

    pub fn type_name(&self, v: Value) -> Atom {
        match v {
            Value::Undefined | Value::Empty => a::UNDEFINED,
            Value::Null => a::OBJECT,
            Value::Bool(_) => a::BOOLEAN,
            Value::Num(_) => a::NUMBER,
            Value::Str(_) => a::STRING,
            Value::Sym(_) => a::SYMBOL,
            Value::Big(_) => a::BIGINT,
            Value::Obj(o) if self.undefined_like == Some(o) => a::UNDEFINED,
            Value::Obj(o) if self.heap[o].is_callable() => a::FUNCTION,
            Value::Obj(_) => a::OBJECT,
        }
    }

    // ---- comparison ---------------------------------------------------

    fn same_str(&mut self, x: StrId, y: StrId) -> bool {
        if x == y {
            return true;
        }
        match (self.heap.narrow(x), self.heap.narrow(y)) {
            (Some(x), Some(y)) => x == y,
            _ => self.heap.str_len(x) == self.heap.str_len(y) && self.heap.str(x) == self.heap.str(y),
        }
    }

    pub fn strict_eq(&mut self, x: Value, y: Value) -> bool {
        match (x, y) {
            (Value::Num(x), Value::Num(y)) => x == y,
            _ => self.same_non_number(x, y),
        }
    }
    fn same_non_number(&mut self, x: Value, y: Value) -> bool {
        match (x, y) {
            (Value::Str(x), Value::Str(y)) => self.same_str(x, y),
            (Value::Obj(x), Value::Obj(y)) => x == y,
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) | (Value::Empty, Value::Empty) => true,
            (Value::Bool(x), Value::Bool(y)) => x == y,
            (Value::Sym(x), Value::Sym(y)) => x == y,
            (Value::Big(x), Value::Big(y)) => x == y || self.heap.big(x) == self.heap.big(y),
            _ => false,
        }
    }
    pub fn same_value(&mut self, x: Value, y: Value) -> bool {
        match (x, y) {
            (Value::Num(x), Value::Num(y)) => x.to_bits() == y.to_bits() || x.is_nan() && y.is_nan(),
            _ => self.same_non_number(x, y),
        }
    }
    pub fn same_value_zero(&mut self, x: Value, y: Value) -> bool {
        match (x, y) {
            (Value::Num(x), Value::Num(y)) => x == y || x.is_nan() && y.is_nan(),
            _ => self.same_non_number(x, y),
        }
    }

    pub fn loose_eq(&mut self, x: Value, y: Value) -> Res<bool> {
        use Value::*;
        Ok(match (x, y) {
            (Undefined | Null, Undefined | Null) => true,
            (Undefined | Null, Obj(o)) | (Obj(o), Undefined | Null) => self.undefined_like == Some(o),
            (Undefined | Null, _) | (_, Undefined | Null) => false,
            (Num(_), Str(_)) => {
                let n = self.to_number(y)?;
                self.strict_eq(x, Num(n))
            }
            (Str(_), Num(_)) | (Str(_), Big(_)) => return self.loose_eq(y, x),
            (Big(b), Str(s)) => {
                let s = self.heap.str(s).to_string();
                BigInt::parse(&s).is_some_and(|n| n == *self.heap.big(b))
            }
            (Bool(b), _) => return self.loose_eq(Num(b as u8 as f64), y),
            (_, Bool(b)) => return self.loose_eq(x, Num(b as u8 as f64)),
            (Obj(_), Num(_) | Str(_) | Big(_) | Sym(_)) => {
                let p = self.to_primitive(x, Hint::Default)?;
                return self.loose_eq(p, y);
            }
            (Num(_) | Str(_) | Big(_) | Sym(_), Obj(_)) => {
                let p = self.to_primitive(y, Hint::Default)?;
                return self.loose_eq(x, p);
            }
            (Big(b), Num(n)) | (Num(n), Big(b)) => self.heap.big(b).cmp_f64(n) == Some(Ordering::Equal),
            _ => self.strict_eq(x, y),
        })
    }

    /// Orders two values, converting them left to right. `None` if either is
    /// not a number.
    pub fn compare(&mut self, x: Value, y: Value) -> Res<Option<Ordering>> {
        let x = self.to_primitive(x, Hint::Number)?;
        self.keep(x);
        let y = self.to_primitive(y, Hint::Number)?;
        self.compare_primitives(x, y)
    }
    fn compare_primitives(&mut self, x: Value, y: Value) -> Res<Option<Ordering>> {
        use Value::*;
        Ok(match (x, y) {
            (Str(x), Str(y)) => {
                if let (Some(x), Some(y)) = (self.heap.narrow(x), self.heap.narrow(y)) {
                    return Ok(Some(x.cmp(y)));
                }
                let (x, y) = (self.heap.str(x), self.heap.str(y));
                Some(x.cmp(&y))
            }
            (Big(x), Str(y)) => {
                let y = self.heap.str(y).to_string();
                BigInt::parse(&y).map(|y| self.heap.big(x).cmp(&y))
            }
            (Str(_), Big(_)) => self.compare_primitives(y, x)?.map(Ordering::reverse),
            _ => match (self.to_numeric(x)?, self.to_numeric(y)?) {
                (Num(x), Num(y)) => x.partial_cmp(&y),
                (Big(x), Big(y)) => Some(self.heap.big(x).cmp(&*self.heap.big(y))),
                (Big(x), Num(y)) => self.heap.big(x).cmp_f64(y),
                (Num(x), Big(y)) => self.heap.big(y).cmp_f64(x).map(Ordering::reverse),
                _ => None,
            },
        })
    }

    // ---- operators ----------------------------------------------------

    pub fn concat(&mut self, x: StrId, y: StrId) -> Res {
        match self.heap.concat(x, y) {
            Some(s) => Ok(Value::Str(s)),
            None => Err(self.range_error("Invalid string length")),
        }
    }

    /// What a value is before it becomes part of a string.
    pub(crate) fn to_part(&mut self, v: Value, template: bool) -> Res {
        match v {
            Value::Str(_) | Value::Num(_) | Value::Bool(_) | Value::Undefined | Value::Null => Ok(v),
            _ => {
                let v = self.to_primitive(v, if template { Hint::String } else { Hint::Default })?;
                Ok(Value::Str(self.to_string(v)?))
            }
        }
    }
    /// Puts texts together with values in registers, which are at `from` on
    /// the stack.
    pub(crate) fn join_parts(&mut self, texts: &[Atom], from: usize) -> Res {
        let mut all = [0u8; 160];
        let mut n = 0;
        let mut put = |s: &[u8]| {
            let Some(to) = all.get_mut(n..n + s.len()) else { return false };
            // Mostly a few characters, for which a call takes too long.
            if s.len() < 8 {
                to.iter_mut().zip(s).for_each(|(a, b)| *a = *b);
            } else {
                to.copy_from_slice(s);
            }
            n += s.len();
            true
        };
        let mut short = true;
        for (i, &t) in texts.iter().enumerate() {
            if t != a::EMPTY {
                let Str::Narrow(s) = self.heap.atoms.get(t) else {
                    short = false;
                    break;
                };
                short &= put(s);
            }
            if i + 1 < texts.len() {
                short &= match self.stack[from + i] {
                    Value::Str(s) => self.heap.narrow(s).is_some_and(&mut put),
                    Value::Num(n) if n.abs() < 1e15 && n.trunc() == n => {
                        let mut text = [0; 20];
                        put(whole(n, &mut text))
                    }
                    Value::Num(n) => put(number::to_string(n).as_bytes()),
                    Value::Bool(b) => put(if b { b"true" } else { b"false" }),
                    Value::Null => put(b"null"),
                    _ => put(b"undefined"),
                };
            }
            if !short {
                break;
            }
        }
        if short {
            return Ok(Value::Str(self.heap.new_narrow(&all[..n])));
        }
        let mut v = self.heap.atom_str(texts[0]);
        for (i, &t) in texts[1..].iter().enumerate() {
            let s = self.to_string(self.stack[from + i])?;
            for s in [s, self.heap.atom_str(t)] {
                v = self.heap.concat(v, s).ok_or(()).or_else(|_| Err(self.range_error("Invalid string length")))?;
            }
        }
        Ok(Value::Str(v))
    }

    pub fn add(&mut self, x: Value, y: Value) -> Res {
        match (x, y) {
            (Value::Num(x), Value::Num(y)) => return Ok(Value::Num(x + y)),
            (Value::Str(x), Value::Str(y)) => return self.concat(x, y),
            (Value::Num(x), Value::Bool(y)) => return Ok(Value::Num(x + y as u8 as f64)),
            _ => {}
        }
        let x = self.to_primitive(x, Hint::Default)?;
        self.keep(x);
        let y = self.to_primitive(y, Hint::Default)?;
        if matches!(x, Value::Str(_)) || matches!(y, Value::Str(_)) {
            let x = self.to_string(x)?;
            let y = self.to_string(y)?;
            return self.concat(x, y);
        }
        self.arithmetic(Op::Add { d: 0, a: 0, b: 0 }, x, y)
    }

    /// All binary operators on numbers. Only the kind of `op` matters.
    pub fn arithmetic(&mut self, op: Op, x: Value, y: Value) -> Res {
        let x = self.to_numeric(x)?;
        self.keep(x);
        let y = self.to_numeric(y)?;
        match (x, y) {
            (Value::Num(x), Value::Num(y)) => Ok(Value::Num(number_op(op, x, y))),
            (Value::Big(x), Value::Big(y)) => {
                let (x, y) = (self.heap.big(x), self.heap.big(y));
                self.big_op(op, &x, &y)
            }
            _ => Err(self.type_error("Cannot mix BigInt and other types, use explicit conversions")),
        }
    }

    fn big_op(&mut self, op: Op, x: &BigInt, y: &BigInt) -> Res {
        const TOO_BIG: &str = "Maximum BigInt size exceeded";
        let r = match op {
            Op::Add { .. } => x.add(y),
            Op::Sub { .. } => x.sub(y),
            Op::Mul { .. } => {
                if x.bits() + y.bits() > MAX_BIG_BITS + 64 {
                    return Err(self.range_error(TOO_BIG));
                }
                x.mul(y)
            }
            Op::Div { .. } | Op::Mod { .. } => match x.div_rem(y) {
                Some((q, r)) => {
                    if matches!(op, Op::Div { .. }) {
                        q
                    } else {
                        r
                    }
                }
                None => return Err(self.range_error("Division by zero")),
            },
            Op::Exp { .. } => {
                if y.is_negative() {
                    return Err(self.range_error("Exponent must be non-negative"));
                }
                match x.pow(y) {
                    Some(r) => r,
                    None => return Err(self.range_error(TOO_BIG)),
                }
            }
            Op::Shl { .. } | Op::Shr { .. } => match x.shift(y, matches!(op, Op::Shl { .. })) {
                Some(r) => r,
                None => return Err(self.range_error(TOO_BIG)),
            },
            Op::UShr { .. } => {
                return Err(self.type_error("BigInts have no unsigned right shift, use >> instead"));
            }
            Op::And { .. } => x.bitwise(y, |a, b| a & b),
            Op::Or { .. } => x.bitwise(y, |a, b| a | b),
            _ => x.bitwise(y, |a, b| a ^ b),
        };
        if r.bits() > MAX_BIG_BITS {
            return Err(self.range_error(TOO_BIG));
        }
        Ok(self.heap.new_big(Rc::new(r)))
    }

    pub fn negate(&mut self, v: Value) -> Res {
        Ok(match self.to_numeric(v)? {
            Value::Big(b) => {
                let r = self.heap.big(b).neg();
                self.heap.new_big(Rc::new(r))
            }
            Value::Num(n) => Value::Num(-n),
            v => v,
        })
    }
    pub fn bit_not(&mut self, v: Value) -> Res {
        Ok(match self.to_numeric(v)? {
            Value::Big(b) => {
                let r = self.heap.big(b).not();
                self.heap.new_big(Rc::new(r))
            }
            Value::Num(n) => Value::Num(!number::to_int32(n) as f64),
            v => v,
        })
    }
    /// Adds a small integer to a number or big integer.
    pub fn step(&mut self, v: Value, by: i32) -> Res {
        Ok(match self.to_numeric(v)? {
            Value::Big(b) => {
                let r = self.heap.big(b).add(&BigInt::from_i64(by as i64));
                self.heap.new_big(Rc::new(r))
            }
            Value::Num(n) => Value::Num(n + by as f64),
            v => v,
        })
    }

    /// The property `prototype` of a function.
    pub(crate) fn prototype_property(&mut self, f: ObjId) -> Res {
        let obj = &self.heap.objs[f.i()];
        if let Kind::Closure(_) | Kind::Native(_) = obj.kind {
            if let Some((slot, attrs)) = self.heap.shapes.find(obj.shape, a::PROTOTYPE.into()) {
                let v = obj.slots[slot];
                if attrs & ACCESSOR == 0 && !v.is_empty() {
                    return Ok(v);
                }
            }
        }
        self.get(f, a::PROTOTYPE)
    }
    /// Whether nothing but `Function.prototype` tells what is an instance of a
    /// function.
    fn is_plain_class(&self, f: ObjId) -> bool {
        let key = PropKey::Sym(SYM_HAS_INSTANCE);
        let mut o = f;
        for _ in 0..8 {
            let obj = &self.heap.objs[o.i()];
            if !matches!(obj.kind, Kind::Closure(_) | Kind::Native(_)) {
                return false;
            }
            if let Some((slot, _)) = self.heap.shapes.find(obj.shape, key) {
                return matches!(obj.slots[slot], Value::Obj(x) if x == self.p(P::FunctionHasInstance));
            }
            match self.heap.shapes.get(obj.shape).proto {
                Some(p) => o = p,
                None => return false,
            }
        }
        false
    }
    pub(crate) fn is_type(&self, v: Value, t: Type) -> bool {
        match (v, t) {
            (Value::Num(_), Type::Number) | (Value::Str(_), Type::String) => true,
            (Value::Num(_) | Value::Str(_), _) => false,
            _ => Type::named(self.type_name(v)) == Some(t),
        }
    }

    pub fn instance_of(&mut self, v: Value, class: Value) -> Res<bool> {
        let Value::Obj(_) = class else {
            return Err(self.type_error("Right-hand side of 'instanceof' is not callable"));
        };
        if matches!(class, Value::Obj(c) if self.is_plain_class(c)) {
            return self.ordinary_instance_of(v, class);
        }
        if let Some(f) = self.get_method(class, PropKey::Sym(SYM_HAS_INSTANCE))? {
            if matches!(f, Value::Obj(o) if o == self.p(P::FunctionHasInstance)) {
                return self.ordinary_instance_of(v, class);
            }
            let r = self.call(f, class, &[v])?;
            return Ok(self.truthy(r));
        }
        if !self.is_callable(class) {
            return Err(self.type_error("Right-hand side of 'instanceof' is not callable"));
        }
        self.ordinary_instance_of(v, class)
    }
    pub fn ordinary_instance_of(&mut self, v: Value, class: Value) -> Res<bool> {
        let Value::Obj(c) = class else { return Ok(false) };
        if !self.heap[c].is_callable() {
            return Ok(false);
        }
        if let Kind::Bound { target, .. } = self.heap[c].kind {
            return self.instance_of(v, Value::Obj(target));
        }
        let Value::Obj(mut o) = v else { return Ok(false) };
        let Value::Obj(proto) = self.prototype_property(c)? else {
            return Err(self.type_error("Function has non-object prototype in instanceof check"));
        };
        while let Some(p) = self.get_proto(o)? {
            if p == proto {
                return Ok(true);
            }
            o = p;
        }
        Ok(false)
    }

    // ---- descriptions for messages ------------------------------------

    /// A short rendering of a value for error messages.
    pub fn describe(&mut self, v: Value) -> String {
        match v {
            Value::Str(s) => format!("\"{}\"", self.heap.str(s)),
            Value::Sym(s) => self.key_text(PropKey::Sym(s)),
            Value::Obj(o) => self.describe_object(o),
            Value::Big(_) | Value::Num(_) | Value::Bool(_) | Value::Null | Value::Undefined | Value::Empty => {
                self.to_text(v).unwrap_or_default()
            }
        }
    }
    pub fn describe_object(&mut self, o: ObjId) -> String {
        match &self.heap[o].kind {
            Kind::Array { .. } => return "[object Array]".into(),
            Kind::Closure(c) => {
                let (start, end) = c.class.as_ref().map_or((c.func.start, c.func.end), |c| c.range);
                return c.unit.source.text.get(start as usize..end as usize).unwrap_or("").to_string();
            }
            Kind::Proxy { .. } => return "#<Object>".into(),
            _ => {}
        }
        // The name of the nearest constructor, found without running code.
        let mut p = Some(o);
        while let Some(x) = p {
            if matches!(self.heap[x].kind, Kind::Proxy { .. }) {
                break;
            }
            if let Some(Prop { value: Value::Obj(c), .. }) = self.slot(x, a::CONSTRUCTOR.into()) {
                let n = self.function_name(c);
                if !n.is_empty() {
                    return format!("#<{n}>");
                }
            }
            p = self.proto_of(x);
        }
        "#<Object>".into()
    }
    /// The `name` of a function if it is an ordinary string.
    pub fn function_name(&mut self, f: ObjId) -> Str {
        match self.slot(f, a::NAME.into()) {
            Some(Prop { value: Value::Str(s), .. }) => self.heap.str(s),
            _ => Str::empty(),
        }
    }

    /// Joins strings, failing if the result is too long.
    pub fn join(&mut self, parts: &[Str], sep: &Str) -> Res {
        let n: usize = parts.iter().map(Str::len).sum::<usize>() + sep.len() * parts.len().saturating_sub(1);
        if n > MAX_STRING {
            return Err(self.range_error("Invalid string length"));
        }
        let mut out = StrBuf::new();
        for (i, p) in parts.iter().enumerate() {
            if i > 0 {
                out.push_js(sep);
            }
            out.push_js(p);
        }
        Ok(self.new_str(out.finish()))
    }
}

use crate::object::Prop;

pub const MAX_SAFE: f64 = 9007199254740991.0;
const MAX_BIG_BITS: usize = 1 << 30;

pub fn number_op(op: Op, x: f64, y: f64) -> f64 {
    use number::to_int32 as int;
    match op {
        Op::Add { .. } => x + y,
        Op::Sub { .. } => x - y,
        Op::Mul { .. } => x * y,
        Op::Div { .. } => x / y,
        Op::Mod { .. } => remainder(x, y),
        Op::Exp { .. } => power(x, y),
        Op::Shl { .. } => (int(x) << (int(y) & 31)) as f64,
        Op::Shr { .. } => (int(x) >> (int(y) & 31)) as f64,
        Op::UShr { .. } => (int(x) as u32 >> (int(y) & 31)) as f64,
        Op::And { .. } => (int(x) & int(y)) as f64,
        Op::Or { .. } => (int(x) | int(y)) as f64,
        _ => (int(x) ^ int(y)) as f64,
    }
}

pub fn remainder(x: f64, y: f64) -> f64 {
    let (i, j) = (x as i32, y as i32);
    // A result of 0 for a negative number would have a sign.
    if i > 0 && j > 0 && i as f64 == x && j as f64 == y {
        return (i as u32 % j as u32) as f64;
    }
    if x > 0.0 && y > 0.0 && x < 9e15 && y < 9e15 {
        let (i, j) = (x as i64, y as i64);
        if i as f64 == x && j as f64 == y {
            return (i % j) as f64;
        }
    }
    x % y
}

pub fn power(x: f64, y: f64) -> f64 {
    // Rust says 1 where JavaScript wants NaN.
    if y.is_nan() || x.abs() == 1.0 && y.is_infinite() {
        return f64::NAN;
    }
    x.powf(y)
}

/// The digits of a whole number below 1e15, with a sign if it is negative.
fn whole(n: f64, text: &mut [u8; 20]) -> &[u8] {
    let (mut at, mut left) = (20, n.abs() as u64);
    loop {
        at -= 1;
        text[at] = b'0' + (left % 10) as u8;
        left /= 10;
        if left == 0 {
            break;
        }
    }
    if n < 0.0 {
        at -= 1;
        text[at] = b'-';
    }
    &text[at..]
}
