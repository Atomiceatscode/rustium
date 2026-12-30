//! Short forms of common functions, which machine code calls directly.
//!
//! They only deal with what is usual and cannot fail or run a script. For
//! anything else they say so, having changed nothing, and the function proper
//! gets called.

use super::*;
use crate::heap::*;
use crate::vm::Vm;

/// What machine code calls: with `this`, which the arguments follow, how many
/// of those there are, and where the result goes. Says whether it worked.
pub type Short = extern "win64" fn(&mut Vm, *const Value, usize, *mut Value) -> u32;

extern "win64" fn enter<F: Fn(&mut Vm, Value, &[Value]) -> Option<Value> + Copy>(vm: &mut Vm, this: *const Value, n: usize, to: *mut Value) -> u32 {
    // The function proper sees to that.
    if vm.heap.wants_collection() || vm.stress {
        return 0;
    }
    // SAFETY: `short` made sure that there is nothing to read from it.
    let f = unsafe { std::ptr::NonNull::<F>::dangling().as_ref() };
    // SAFETY: they are registers of the function that calls, to which nothing
    // here writes.
    let (this, args) = unsafe { (*this, std::slice::from_raw_parts(this.add(1), n)) };
    let mark = vm.heap.temps.len();
    let made = f(vm, this, args);
    vm.heap.temps.truncate(mark);
    let Some(v) = made else { return 0 };
    // SAFETY: a register as well.
    unsafe { *to = v };
    1
}

/// Gives a method of an object a short form.
fn short<F: Fn(&mut Vm, Value, &[Value]) -> Option<Value> + Copy + 'static>(vm: &mut Vm, o: ObjId, name: &str, _: F) {
    const { assert!(size_of::<F>() == 0) };
    let key = vm.heap.key(name);
    let shape = vm.heap[o].shape;
    let Some((slot, _)) = vm.heap.shapes.find(shape, key) else { return };
    let Some(&Value::Obj(f)) = vm.heap[o].slots.get(slot) else { return };
    if let Kind::Native(n) = &mut vm.heap[f].kind {
        n.short = enter::<F> as Short as usize;
    }
}

/// The class of this name and its prototype.
fn class(vm: &mut Vm, name: &str) -> Option<(ObjId, ObjId)> {
    let g = vm.global;
    let c = own(vm, g, name)?;
    Some((c, own(vm, c, "prototype")?))
}
fn own(vm: &mut Vm, o: ObjId, name: &str) -> Option<ObjId> {
    let key = vm.heap.key(name);
    let (slot, _) = vm.heap.shapes.find(vm.heap[o].shape, key)?;
    vm.heap[o].slots.get(slot)?.as_obj()
}

/// The longest text that is searched here.
const LONGEST: usize = 256;

fn find(s: &[u8], t: &[u8]) -> Option<usize> {
    let Some((&first, rest)) = t.split_first() else { return Some(0) };
    let mut from = 0;
    loop {
        from += s.get(from..)?.iter().position(|&c| c == first)?;
        if s[from + 1..].starts_with(rest) {
            return Some(from);
        }
        from += 1;
    }
}
/// Does something with a text and the one that is given.
fn both<R>(vm: &Vm, this: Value, args: &[Value], f: impl FnOnce(&[u8], &[u8]) -> R) -> Option<R> {
    let (Value::Str(s), &[Value::Str(t)]) = (this, args) else { return None };
    let (s, t) = (vm.heap.narrow(s)?, vm.heap.narrow(t)?);
    (s.len() <= LONGEST).then(|| f(s, t))
}
/// A place in something of a length, counted from the end if negative.
fn place(v: Option<&Value>, len: f64, default: f64, wraps: bool) -> Option<f64> {
    match v {
        None | Some(Value::Undefined) => Some(default),
        Some(&Value::Num(n)) => {
            let n = if n.is_nan() { 0.0 } else { n.trunc() };
            Some(if n < 0.0 { if wraps { (len + n).max(0.0) } else { 0.0 } } else { n.min(len) })
        }
        _ => None,
    }
}
fn changed(vm: &mut Vm, this: Value, changes: impl Fn(u8) -> bool, to: impl Fn(u8) -> u8) -> Option<Value> {
    let Value::Str(id) = this else { return None };
    let s = vm.heap.narrow(id)?;
    if s.len() > LONGEST {
        return None;
    }
    if !s.iter().any(|&c| changes(c)) {
        return Some(this);
    }
    let mut some = [0; 15];
    let some = some.get_mut(..s.len())?;
    some.iter_mut().zip(s).for_each(|(x, &c)| *x = to(c));
    Some(Value::Str(vm.heap.new_narrow(some)))
}
/// The key that something has in a collection, and the value to keep of it.
fn key(vm: &mut Vm, args: &[Value]) -> (HashKey, Value) {
    let k = args.first().copied().unwrap_or_default();
    (vm.hash_key(k), if let Value::Num(n) = k { Value::Num(n + 0.0) } else { k })
}

pub fn install(vm: &mut Vm) {
    texts(vm);
    if let Some((c, _)) = class(vm, "Number") {
        short(vm, c, "isFinite", |_, _, args| Some(matches!(args.first(), Some(Value::Num(n)) if n.is_finite()).into()));
        short(vm, c, "isNaN", |_, _, args| Some(matches!(args.first(), Some(Value::Num(n)) if n.is_nan()).into()));
        short(vm, c, "isInteger", |_, _, args| Some(matches!(args.first(), Some(Value::Num(n)) if n.is_finite() && n.trunc() == *n).into()));
        let g = vm.global;
        short(vm, g, "Number", |vm, _, args| match *args.first()? {
            v @ Value::Num(_) => Some(v),
            Value::Bool(b) => Some(Value::Num(b as u8 as f64)),
            v @ Value::Str(_) => vm.to_number(v).ok().map(Value::Num),
            _ => None,
        });
        short(vm, g, "String", |vm, _, args| match *args.first()? {
            v @ (Value::Str(_) | Value::Num(_) | Value::Bool(_)) => vm.to_string(v).ok().map(Value::Str),
            _ => None,
        });
        short(vm, g, "isNaN", |_, _, args| if let Value::Num(n) = args.first()? { Some(n.is_nan().into()) } else { None });
        short(vm, g, "isFinite", |_, _, args| if let Value::Num(n) = args.first()? { Some(n.is_finite().into()) } else { None });
    }
    if let Some((c, p)) = class(vm, "Array") {
        short(vm, c, "isArray", |vm, _, args| match *args.first()? {
            Value::Obj(o) => match vm.heap[o].kind {
                Kind::Array { .. } => Some(true.into()),
                Kind::Proxy { .. } => None,
                _ => Some(false.into()),
            },
            _ => Some(false.into()),
        });
        short(vm, p, "push", |vm, this, args| {
            if vm.indexed_protos {
                return None;
            }
            let o = this.as_obj()?;
            let v = vm.simple(o)?;
            crate::object::make_room(v, v.len() + args.len());
            v.extend_from_slice(args);
            let n = v.len();
            vm.sync_len(o);
            vm.heap.allocated += args.len() * 16;
            Some(Value::Num(n as f64))
        });
        short(vm, p, "pop", |vm, this, _| {
            let o = this.as_obj()?;
            let v = vm.simple(o)?;
            let x = *v.last().filter(|v| !v.is_empty())?;
            v.pop();
            vm.sync_len(o);
            Some(x)
        });
    }
    if let Some((_, p)) = class(vm, "Map") {
        short(vm, p, "get", |vm, this, args| {
            vm.map_data(this, false)?;
            let h = key(vm, args).0;
            Some(vm.map_data(this, false)?.get(&h).unwrap_or_default())
        });
        short(vm, p, "has", |vm, this, args| has(vm, this, args, false));
        short(vm, p, "set", |vm, this, args| {
            let v = args.get(1).copied().unwrap_or_default();
            add(vm, this, args, v, false)
        });
    }
    if let Some((_, p)) = class(vm, "Set") {
        short(vm, p, "has", |vm, this, args| has(vm, this, args, true));
        short(vm, p, "add", |vm, this, args| add(vm, this, args, Value::Undefined, true));
    }
}
fn has(vm: &mut Vm, this: Value, args: &[Value], set: bool) -> Option<Value> {
    vm.map_data(this, set)?;
    let h = key(vm, args).0;
    Some(vm.map_data(this, set)?.index.contains_key(&h).into())
}
fn add(vm: &mut Vm, this: Value, args: &[Value], v: Value, set: bool) -> Option<Value> {
    vm.map_data(this, set)?;
    let (h, k) = key(vm, args);
    vm.map_data(this, set)?.set(h, k, v);
    vm.heap.allocated += 64;
    Some(this)
}

fn texts(vm: &mut Vm) {
    let Some((c, p)) = class(vm, "String") else { return };
    short(vm, c, "fromCharCode", |vm, _, args| match args {
        [Value::Num(n)] => Some(Value::Str(vm.heap.unit_str(crate::number::to_int32(*n) as u16))),
        _ => None,
    });
    short(vm, p, "charCodeAt", |vm, this, args| {
        let Value::Str(s) = this else { return None };
        let i = place(args.first(), f64::MAX, 0.0, false)?;
        if matches!(args.first(), Some(&Value::Num(n)) if n <= -1.0) {
            return Some(Value::Num(f64::NAN));
        }
        Some(Value::Num(vm.heap.unit_at(s, i as usize).map_or(f64::NAN, |u| u as f64)))
    });
    short(vm, p, "charAt", |vm, this, args| {
        let (Value::Str(s), &[Value::Num(n)]) = (this, args) else { return None };
        if n < 0.0 || n.is_nan() {
            return None;
        }
        let u = vm.heap.unit_at(s, n as usize)?;
        Some(Value::Str(vm.heap.unit_str(u)))
    });
    short(vm, p, "indexOf", |vm, this, args| both(vm, this, args, |s, t| Value::Num(find(s, t).map_or(-1.0, |i| i as f64))));
    short(vm, p, "includes", |vm, this, args| both(vm, this, args, |s, t| find(s, t).is_some().into()));
    short(vm, p, "startsWith", |vm, this, args| both(vm, this, args, |s, t| s.starts_with(t).into()));
    short(vm, p, "endsWith", |vm, this, args| both(vm, this, args, |s, t| s.ends_with(t).into()));
    short(vm, p, "localeCompare", |vm, this, args| both(vm, this, args, |s, t| super::intl::compare_ascii(s, t).map(|o| Value::Num(o.2 as i8 as f64)))?);
    short(vm, p, "slice", |vm, this, args| {
        let Value::Str(s) = this else { return None };
        let n = vm.heap.str_len(s) as f64;
        let (from, to) = (place(args.first(), n, 0.0, true)?, place(args.get(1), n, n, true)?);
        piece(vm, s, from, to)
    });
    short(vm, p, "substring", |vm, this, args| {
        let Value::Str(s) = this else { return None };
        let n = vm.heap.str_len(s) as f64;
        let (from, to) = (place(args.first(), n, 0.0, false)?, place(args.get(1), n, n, false)?);
        piece(vm, s, from.min(to), from.max(to))
    });
    short(vm, p, "trim", |vm, this, _| {
        let Value::Str(id) = this else { return None };
        let s = vm.heap.narrow(id)?;
        let blank = |c: &u8| matches!(c, 9..=13 | 32 | 160);
        let from = s.iter().position(|c| !blank(c)).unwrap_or(s.len());
        let to = s.iter().rposition(|c| !blank(c)).map_or(from, |i| i + 1);
        piece(vm, id, from as f64, to as f64)
    });
    short(vm, p, "toLowerCase", |vm, this, _| {
        let up = |c: u8| c.is_ascii_uppercase() || (0xc0..=0xde).contains(&c) && c != 0xd7;
        changed(vm, this, up, |c| if up(c) { c + 32 } else { c })
    });
    short(vm, p, "toUpperCase", |vm, this, _| {
        let Value::Str(s) = this else { return None };
        if !vm.heap.narrow(s)?.is_ascii() {
            return None;
        }
        changed(vm, this, |c| c.is_ascii_lowercase(), |c| c.to_ascii_uppercase())
    });
}
fn piece(vm: &mut Vm, s: StrId, from: f64, to: f64) -> Option<Value> {
    Some(super::string::part(vm, s, from, to))
}
