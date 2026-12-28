//! Iterators, their helpers, and generators.

use crate::atoms as a;
use crate::heap::*;
use crate::interp::Iter;
use crate::object::Desc;
use crate::vm::*;

pub fn install(vm: &mut Vm) {
    let p = vm.new_proto(P::Iterator, P::Object);
    vm.symbol_method(p, SYM_ITERATOR, 0, |_, this, _| Ok(this));
    let c = vm.class("Iterator", 0, iterator, P::Iterator);
    vm.put(c, a::PROTOTYPE.into(), Value::Obj(p), 0);
    vm.method(c, "from", 1, from);
    vm.method(c, "concat", 0, concat);
    vm.method(c, "zip", 1, |vm, _, args| zip(vm, args, false));
    vm.method(c, "zipKeyed", 1, |vm, _, args| zip(vm, args, true));
    for (name, n, f) in [
        ("map", 1, (|vm, this, args| helper(vm, this, args, MAP)) as Native),
        ("filter", 1, |vm, this, args| helper(vm, this, args, FILTER)),
        ("flatMap", 1, |vm, this, args| helper(vm, this, args, FLAT_MAP)),
        ("take", 1, |vm, this, args| helper(vm, this, args, TAKE)),
        ("drop", 1, |vm, this, args| helper(vm, this, args, DROP)),
        ("chunks", 1, |vm, this, args| sized(vm, this, args, CHUNKS)),
        ("windows", 1, |vm, this, args| sized(vm, this, args, WINDOWS)),
        ("includes", 1, includes),
        ("join", 1, join),
        ("reduce", 1, reduce),
        ("toArray", 0, to_array),
        ("forEach", 1, |vm, this, args| consume(vm, this, args, 0)),
        ("some", 1, |vm, this, args| consume(vm, this, args, 1)),
        ("every", 1, |vm, this, args| consume(vm, this, args, 2)),
        ("find", 1, |vm, this, args| consume(vm, this, args, 3)),
    ] {
        vm.method(p, name, n, f);
    }
    // For compatibility these are accessors that pretend to be data.
    weird(vm, p, PropKey::Sym(SYM_TO_STRING_TAG), "[Symbol.toStringTag]", |vm, _, _| Ok(vm.new_str("Iterator")));
    weird(vm, p, a::CONSTRUCTOR.into(), "constructor", |vm, _, _| {
        let g = vm.global;
        let k = vm.heap.key("Iterator");
        Ok(vm.slot(g, k).map_or(Value::Undefined, |p| p.value))
    });

    let h = vm.new_proto(P::IteratorHelper, P::Iterator);
    vm.method(h, "next", 0, helper_next);
    vm.method(h, "return", 0, helper_return);
    vm.tag(h, "Iterator Helper");

    let w = vm.new_proto(P::WrapIterator, P::Iterator);
    vm.method(w, "next", 0, |vm, this, _| match wrapped(vm, this) {
        Some((iter, next)) => vm.call(next, iter, &[]),
        None => vm.incompatible("%WrapForValidIteratorPrototype%.next", this),
    });
    vm.method(w, "return", 0, |vm, this, _| match wrapped(vm, this) {
        Some((iter, _)) => match vm.get_method(iter, a::RETURN)? {
            Some(f) => vm.call(f, iter, &[]),
            None => Ok(vm.iter_result(Value::Undefined, true)),
        },
        None => vm.incompatible("%WrapForValidIteratorPrototype%.return", this),
    });

    let p = vm.new_proto(P::AsyncIterator, P::Object);
    vm.symbol_method(p, SYM_ASYNC_ITERATOR, 0, |_, this, _| Ok(this));

    let p = vm.new_proto(P::AsyncFromSyncIterator, P::AsyncIterator);
    vm.method(p, "next", 1, |vm, this, args| from_sync(vm, this, args, Resume::Next));
    vm.method(p, "return", 1, |vm, this, args| from_sync(vm, this, args, Resume::Return));
    vm.method(p, "throw", 1, |vm, this, args| from_sync(vm, this, args, Resume::Throw));

    generators(vm);
}

fn weird(vm: &mut Vm, home: ObjId, key: PropKey, name: &str, get: Native) {
    let g = vm.new_native(format!("get {name}").as_str(), 0, get);
    let k = vm.key_value(key);
    let s = vm.new_native_with(
        format!("set {name}").as_str(),
        1,
        |vm, this, args| {
            // SetterThatIgnoresPrototypeProperties (§27.1.4.1)
            let key = vm.captured(0);
            let key = vm.to_key(key)?;
            let Value::Obj(o) = this else { return Err(vm.type_error("Iterator setter called on non-object")) };
            if o == vm.p(P::Iterator) {
                let k = vm.key_text(key);
                return Err(vm.type_error(format!("Cannot assign to read only property '{k}' of object")));
            }
            if vm.get_own(o, key)?.is_none() {
                vm.create(o, key, arg(args, 0))?;
            } else {
                vm.set(o, key, arg(args, 0))?;
            }
            Ok(Value::Undefined)
        },
        vec![k],
        false,
    );
    let d = Desc { get: Some(Value::Obj(g)), set: Some(Value::Obj(s)), attrs: C, has: E | C, value: None };
    if vm.define(home, key, d).is_err() {
        debug_assert!(false);
    }
}

fn iterator(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
    match vm.new_target {
        Value::Obj(t) if t != vm.callee => vm.create_from(t, P::Iterator, Kind::Ordinary).map(Value::Obj),
        Value::Undefined => Err(vm.type_error("Constructor Iterator requires 'new'")),
        _ => Err(vm.type_error("Abstract class Iterator not directly constructable")),
    }
}

fn wrapped(vm: &Vm, v: Value) -> Option<(Value, Value)> {
    match vm.heap[v.as_obj()?].kind {
        Kind::WrapIter { iter, next } => Some((iter, next)),
        _ => None,
    }
}

/// GetIteratorDirect (§7.4.3).
fn direct(vm: &mut Vm, v: Value) -> Res<Iter> {
    let next = vm.get_v(v, a::NEXT)?;
    Ok(Iter { iter: v, next, index: Value::Undefined })
}

/// GetIteratorFlattenable (§7.4.4).
fn flattenable(vm: &mut Vm, v: Value, strings: bool) -> Res<Iter> {
    if v.as_obj().is_none() && !(strings && matches!(v, Value::Str(_))) {
        let what = vm.describe(v);
        return Err(vm.type_error(format!("{what} is not an object")));
    }
    let iter = match vm.get_method(v, PropKey::Sym(SYM_ITERATOR))? {
        Some(f) => vm.call(f, v, &[])?,
        None => v,
    };
    if iter.as_obj().is_none() {
        let what = vm.describe(iter);
        return Err(vm.type_error(format!("{what} is not an object")));
    }
    direct(vm, iter)
}

fn from(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let it = flattenable(vm, arg(args, 0), true)?;
    let proto = Value::Obj(vm.p(P::Iterator));
    if let Value::Obj(mut o) = it.iter {
        while let Some(p) = vm.get_proto(o)? {
            if matches!(proto, Value::Obj(x) if x == p) {
                return Ok(it.iter);
            }
            o = p;
        }
    }
    Ok(Value::Obj(vm.new_kind(P::WrapIterator, Kind::WrapIter { iter: it.iter, next: it.next })))
}

const MAP: u8 = 0;
const FILTER: u8 = 1;
const FLAT_MAP: u8 = 2;
const TAKE: u8 = 3;
const DROP: u8 = 4;
const CONCAT: u8 = 5;
const CHUNKS: u8 = 6;
const WINDOWS: u8 = 7;
/// `windows` that also gives a window that is too short.
const PARTIAL: u8 = 8;
/// `func` holds the iterators and their `next` methods, `inner` what to use for
/// finished ones and the names of the results, `count` one of `MODES`.
const ZIP: u8 = 9;

fn need_object(vm: &mut Vm, this: Value) -> Res<()> {
    if this.as_obj().is_none() {
        return Err(vm.type_error("Iterator helper called on non-object"));
    }
    Ok(())
}

fn helper(vm: &mut Vm, this: Value, args: &[Value], kind: u8) -> Res {
    need_object(vm, this)?;
    let open = Iter { iter: this, next: Value::Undefined, index: Value::Undefined };
    let v = arg(args, 0);
    let mut count = 0.0;
    if matches!(kind, TAKE | DROP) {
        let n = match vm.to_number(v) {
            Ok(n) => n,
            Err(e) => return Err(vm.iter_abort(&open, e)),
        };
        count = if n.is_nan() { -1.0 } else { n.trunc() };
        if n.is_nan() || count < 0.0 || n.is_finite() && n > crate::convert::MAX_SAFE {
            let what = vm.describe(v);
            let e = vm.range_error(format!("{what} must be positive"));
            return Err(vm.iter_abort(&open, e));
        }
    } else if !vm.is_callable(v) {
        let what = vm.describe(v);
        let e = vm.type_error(format!("{what} is not a function"));
        return Err(vm.iter_abort(&open, e));
    }
    let it = direct(vm, this)?;
    let func = if matches!(kind, TAKE | DROP) { Value::Undefined } else { v };
    let h = Helper { kind, iter: it.iter, next: it.next, func, count, inner: None, state: GenState::Start };
    Ok(Value::Obj(vm.new_kind(P::IteratorHelper, Kind::Helper(Box::new(h)))))
}

fn concat(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    // The items and their iterator methods alternate.
    let mut list = Vec::new();
    for &v in args {
        if v.as_obj().is_none() {
            let what = vm.describe(v);
            return Err(vm.type_error(format!("{what} is not an object")));
        }
        let Some(f) = vm.get_method(v, PropKey::Sym(SYM_ITERATOR))? else {
            let what = vm.describe(v);
            return Err(vm.type_error(format!("{what} is not iterable")));
        };
        list.extend([v, f]);
    }
    let func = Value::Obj(vm.new_array(list));
    let u = Value::Undefined;
    let h = Helper { kind: CONCAT, iter: u, next: u, func, count: 0.0, inner: None, state: GenState::Start };
    Ok(Value::Obj(vm.new_kind(P::IteratorHelper, Kind::Helper(Box::new(h)))))
}

/// `chunks` and `windows`.
fn sized(vm: &mut Vm, this: Value, args: &[Value], mut kind: u8) -> Res {
    need_object(vm, this)?;
    let open = Iter { iter: this, next: Value::Undefined, index: Value::Undefined };
    let size = match arg(args, 0) {
        Value::Num(n) if n.is_finite() && n.fract() == 0.0 => n,
        v => {
            let what = vm.describe(v);
            let e = vm.type_error(format!("{what} is not an integer"));
            return Err(vm.iter_abort(&open, e));
        }
    };
    if !(1.0..=u32::MAX as f64).contains(&size) {
        let e = vm.range_error(format!("Size {size} is out of range"));
        return Err(vm.iter_abort(&open, e));
    }
    if kind == WINDOWS {
        let how = arg(args, 1);
        let text = if let Value::Str(s) = how { vm.heap.str(s).to_string() } else { String::new() };
        if text == "allow-partial" {
            kind = PARTIAL;
        } else if !how.is_undefined() && text != "only-full" {
            let what = vm.describe(how);
            let e = vm.type_error(format!("{what} must be 'only-full' or 'allow-partial'"));
            return Err(vm.iter_abort(&open, e));
        }
    }
    let it = direct(vm, this)?;
    let func = Value::Obj(vm.new_array(Vec::new()));
    let h = Helper { kind, iter: it.iter, next: it.next, func, count: size, inner: None, state: GenState::Start };
    Ok(Value::Obj(vm.new_kind(P::IteratorHelper, Kind::Helper(Box::new(h)))))
}

fn includes(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    need_object(vm, this)?;
    let open = Iter { iter: this, next: Value::Undefined, index: Value::Undefined };
    let mut skip = match arg(args, 1) {
        Value::Undefined => 0.0,
        Value::Num(n) if n.is_infinite() || n.fract() == 0.0 => n,
        v => {
            let what = vm.describe(v);
            let e = vm.type_error(format!("{what} is not an integer"));
            return Err(vm.iter_abort(&open, e));
        }
    };
    if skip < 0.0 || skip.is_finite() && skip > crate::convert::MAX_SAFE {
        let e = vm.range_error(format!("{skip} is out of range"));
        return Err(vm.iter_abort(&open, e));
    }
    let mut it = direct(vm, this)?;
    let wanted = vm.hash_key(arg(args, 0));
    while let Some(v) = vm.iter_step(&mut it)? {
        if skip > 0.0 {
            skip -= 1.0;
        } else if vm.hash_key(v) == wanted {
            vm.iter_close(&it)?;
            return Ok(true.into());
        }
    }
    Ok(false.into())
}

fn join(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    need_object(vm, this)?;
    let open = Iter { iter: this, next: Value::Undefined, index: Value::Undefined };
    let sep = match arg(args, 0) {
        Value::Undefined => ",".into(),
        v => match vm.to_str(v) {
            Ok(s) => s,
            Err(e) => return Err(vm.iter_abort(&open, e)),
        },
    };
    let mut it = direct(vm, this)?;
    let mut parts = Vec::new();
    while let Some(v) = vm.iter_step(&mut it)? {
        parts.push(match v {
            Value::Undefined | Value::Null => crate::string::Str::empty(),
            v => match vm.to_str(v) {
                Ok(s) => s,
                Err(e) => return Err(vm.iter_abort(&it, e)),
            },
        });
    }
    vm.join(&parts, &sep)
}

const MODES: [&str; 3] = ["shortest", "longest", "strict"];
const LONGEST: usize = 1;
const STRICT: usize = 2;

/// Closes iterators, last first. The first error wins (IteratorCloseAll).
fn close_all(vm: &mut Vm, list: &[Iter], mut r: Res<()>) -> Res<()> {
    for it in list.iter().rev() {
        r = match r {
            Err(e) => Err(vm.iter_abort(it, e)),
            Ok(()) => vm.iter_close(it),
        };
    }
    r
}

/// `Iterator.zip` and `Iterator.zipKeyed` (joint iteration proposal).
fn zip(vm: &mut Vm, args: &[Value], keyed: bool) -> Res {
    let (Value::Obj(items), options) = (arg(args, 0), arg(args, 1)) else {
        let what = vm.describe(arg(args, 0));
        return Err(vm.type_error(format!("{what} is not an object")));
    };
    let mut mode = 0;
    let mut padding = Value::Undefined;
    match options {
        Value::Undefined => {}
        Value::Obj(o) => {
            let k = vm.heap.key("mode");
            let m = vm.get(o, k)?;
            if !m.is_undefined() {
                let text = if let Value::Str(s) = m { vm.heap.str(s).to_string() } else { String::new() };
                let Some(i) = MODES.iter().position(|x| *x == text) else {
                    let what = vm.describe(m);
                    return Err(vm.type_error(format!("{what} is not a valid mode")));
                };
                mode = i;
            }
            if mode == LONGEST {
                let k = vm.heap.key("padding");
                padding = vm.get(o, k)?;
                if !padding.is_undefined() && padding.as_obj().is_none() {
                    return Err(vm.type_error("padding is not an object"));
                }
            }
        }
        _ => return Err(vm.type_error("options is not an object")),
    }
    let mut iters: Vec<Iter> = Vec::new();
    let mut keys = Vec::new();
    // What is found here stays alive until the helper holds it.
    macro_rules! check {
        ($e:expr) => {
            match $e {
                Ok(v) => v,
                Err(e) => return Err(close_all(vm, &iters, Err(e)).err().unwrap_or(e)),
            }
        };
    }
    if keyed {
        for k in vm.own_keys(items)? {
            if !check!(vm.get_own(items, k)).is_some_and(|p| p.attrs & E != 0) {
                continue;
            }
            let v = check!(vm.get(items, k));
            if v.is_undefined() {
                continue;
            }
            let it = check!(flattenable(vm, v, false));
            vm.keep(it.iter);
            vm.keep(it.next);
            keys.push(k);
            iters.push(it);
        }
    } else {
        let mut list = vm.iter_open(Value::Obj(items))?;
        while let Some(v) = check!(vm.iter_step(&mut list)) {
            match flattenable(vm, v, false) {
                Ok(it) => {
                    vm.keep(it.iter);
                    vm.keep(it.next);
                    iters.push(it);
                }
                Err(e) => {
                    iters.insert(0, list);
                    return Err(close_all(vm, &iters, Err(e)).err().unwrap_or(e));
                }
            }
        }
    }
    let mut pads = vec![Value::Undefined; iters.len()];
    if let Value::Obj(p) = padding {
        if keyed {
            for (i, &k) in keys.iter().enumerate() {
                pads[i] = check!(vm.get(p, k));
                vm.keep(pads[i]);
            }
        } else {
            let mut list = check!(vm.iter_open(padding));
            let mut more = true;
            for x in &mut pads {
                match check!(vm.iter_step(&mut list)) {
                    Some(v) => *x = v,
                    None => {
                        more = false;
                        break;
                    }
                }
                vm.keep(*x);
            }
            if more {
                check!(vm.iter_close(&list));
            }
        }
    }
    let names = if keyed {
        let names = keys.into_iter().map(|k| vm.key_value(k)).collect();
        Value::Obj(vm.new_array(names))
    } else {
        Value::Undefined
    };
    let func = Value::Obj(vm.new_array(iters.iter().flat_map(|i| [i.iter, i.next]).collect()));
    let inner = Some((Value::Obj(vm.new_array(pads)), names));
    let u = Value::Undefined;
    let h = Helper { kind: ZIP, iter: u, next: u, func, count: mode as f64, inner, state: GenState::Start };
    Ok(Value::Obj(vm.new_kind(P::IteratorHelper, Kind::Helper(Box::new(h)))))
}

/// The items of an array that only this file knows about.
fn items(vm: &Vm, v: Value) -> Vec<Value> {
    match v {
        Value::Obj(o) => match &vm.heap[o].elems {
            Elems::Dense(v) => v.clone(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}
/// The iterators of a `zip` that are not finished.
fn open_ones(vm: &Vm, list: Value) -> Vec<Iter> {
    let all = items(vm, list);
    all.chunks(2).filter(|c| !c[0].is_undefined()).map(|c| Iter { iter: c[0], next: c[1], index: Value::Undefined }).collect()
}

fn zip_next(vm: &mut Vm, o: ObjId) -> Res<Option<Value>> {
    let h = state(vm, o);
    let (list, mode) = (h.func, h.count as usize);
    let Some((pads, names)) = h.inner else { return Ok(None) };
    let (all, pads) = (items(vm, list), items(vm, pads));
    let n = pads.len();
    let mut out = Vec::with_capacity(n);
    let finished = |vm: &mut Vm, i: usize| {
        if let Value::Obj(l) = list {
            vm.put(l, PropKey::Index(i as u32 * 2), Value::Undefined, WEC);
        }
    };
    for i in 0..n {
        let mut it = Iter { iter: all[i * 2], next: all[i * 2 + 1], index: Value::Undefined };
        if it.iter.is_undefined() {
            out.push(pads[i]);
            continue;
        }
        match vm.iter_step(&mut it) {
            Ok(Some(v)) => {
                vm.keep(v);
                out.push(v);
                continue;
            }
            Err(e) => {
                finished(vm, i);
                let open = open_ones(vm, list);
                return close_all(vm, &open, Err(e)).map(|_| None);
            }
            Ok(None) => finished(vm, i),
        }
        if mode == LONGEST {
            if open_ones(vm, list).is_empty() {
                return Ok(None);
            }
            out.push(pads[i]);
            continue;
        }
        let mut r = Ok(());
        if mode == STRICT {
            let mut uneven = i > 0;
            for k in 1..if uneven { 0 } else { n } {
                let mut it = Iter { iter: all[k * 2], next: all[k * 2 + 1], index: Value::Undefined };
                match step_only(vm, &mut it) {
                    Ok(true) => {
                        uneven = true;
                        break;
                    }
                    Ok(false) => finished(vm, k),
                    Err(e) => {
                        finished(vm, k);
                        r = Err(e);
                        break;
                    }
                }
            }
            if uneven {
                r = Err(vm.type_error("Iterators passed to Iterator.zip have different lengths"));
            }
        }
        let open = open_ones(vm, list);
        return close_all(vm, &open, r).map(|_| None);
    }
    if n == 0 {
        return Ok(None);
    }
    if names.is_undefined() {
        return Ok(Some(Value::Obj(vm.new_array(out))));
    }
    let result = vm.new_with(None, Kind::Ordinary);
    for (k, v) in items(vm, names).into_iter().zip(out) {
        let k = vm.to_key(k)?;
        vm.put(result, k, v, WEC);
    }
    Ok(Some(Value::Obj(result)))
}
/// Whether there is another value, without asking for it.
fn step_only(vm: &mut Vm, it: &mut Iter) -> Res<bool> {
    let r = vm.call(it.next, it.iter, &[])?;
    let Value::Obj(r) = r else {
        let what = vm.describe(r);
        return Err(vm.type_error(format!("Iterator result {what} is not an object")));
    };
    let done = vm.get(r, a::DONE)?;
    Ok(!vm.truthy(done))
}

fn this_helper<'a>(vm: &'a mut Vm, this: Value, name: &str) -> Res<(ObjId, &'a mut Helper)> {
    match this {
        Value::Obj(o) if matches!(vm.heap[o].kind, Kind::Helper(_)) => Ok((o, state(vm, o))),
        _ => vm.incompatible(name, this),
    }
}
fn state(vm: &mut Vm, o: ObjId) -> &mut Helper {
    match &mut vm.heap[o].kind {
        Kind::Helper(h) => h,
        _ => unreachable!("checked by the caller"),
    }
}

fn helper_next(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let (o, h) = this_helper(vm, this, "Iterator Helper.prototype.next")?;
    match h.state {
        GenState::Running => return Err(vm.type_error("Generator is already running")),
        GenState::Done => return Ok(vm.iter_result(Value::Undefined, true)),
        _ => {}
    }
    h.state = GenState::Running;
    let r = advance(vm, o);
    let h = state(vm, o);
    match r {
        Ok(Some(v)) => {
            h.state = GenState::Suspended;
            Ok(vm.iter_result(v, false))
        }
        Ok(None) => {
            h.state = GenState::Done;
            Ok(vm.iter_result(Value::Undefined, true))
        }
        Err(e) => {
            h.state = GenState::Done;
            Err(e)
        }
    }
}

fn advance(vm: &mut Vm, o: ObjId) -> Res<Option<Value>> {
    let h = state(vm, o);
    let (kind, func) = (h.kind, h.func);
    let mut it = Iter { iter: h.iter, next: h.next, index: Value::Undefined };
    loop {
        let n = state(vm, o).count;
        match kind {
            MAP | FILTER => {
                let Some(v) = vm.iter_step(&mut it)? else { return Ok(None) };
                state(vm, o).count += 1.0;
                let r = match vm.call(func, Value::Undefined, &[v, Value::Num(n)]) {
                    Ok(r) => r,
                    Err(e) => return Err(vm.iter_abort(&it, e)),
                };
                if kind == MAP {
                    return Ok(Some(r));
                }
                if vm.truthy(r) {
                    return Ok(Some(v));
                }
            }
            TAKE => {
                if n == 0.0 {
                    vm.iter_close(&it)?;
                    return Ok(None);
                }
                state(vm, o).count -= 1.0;
                return vm.iter_step(&mut it);
            }
            DROP => {
                if n == 0.0 {
                    return vm.iter_step(&mut it);
                }
                if !step_only(vm, &mut it)? {
                    return Ok(None);
                }
                state(vm, o).count -= 1.0;
            }
            CHUNKS | WINDOWS | PARTIAL => {
                let Value::Obj(buffer) = func else { return Ok(None) };
                let v = vm.iter_step(&mut it)?;
                let Elems::Dense(list) = &mut vm.heap[buffer].elems else { return Ok(None) };
                if v.is_some() && list.len() as f64 == n {
                    list.remove(0);
                }
                list.extend(v);
                let full = list.len() as f64 == n;
                let copy = if kind == CHUNKS && (full || v.is_none()) { std::mem::take(list) } else { list.clone() };
                if v.is_none() {
                    // What is left comes out once, and then it is over.
                    state(vm, o).iter = Value::Undefined;
                    if copy.is_empty() || kind == WINDOWS || kind == PARTIAL && full {
                        return Ok(None);
                    }
                } else if !full {
                    continue;
                }
                if v.is_none() && kind == PARTIAL {
                    vm.heap[buffer].elems = Elems::Dense(Vec::new());
                }
                return Ok(Some(Value::Obj(vm.new_array(copy))));
            }
            ZIP => return zip_next(vm, o),
            FLAT_MAP => {
                if let Some((iter, next)) = state(vm, o).inner {
                    let mut inner = Iter { iter, next, index: Value::Undefined };
                    match vm.iter_step(&mut inner) {
                        Ok(Some(v)) => return Ok(Some(v)),
                        Ok(None) => state(vm, o).inner = None,
                        Err(e) => return Err(vm.iter_abort(&it, e)),
                    }
                    continue;
                }
                let Some(v) = vm.iter_step(&mut it)? else { return Ok(None) };
                state(vm, o).count += 1.0;
                let r = vm.call(func, Value::Undefined, &[v, Value::Num(n)]).and_then(|r| flattenable(vm, r, false));
                match r {
                    Ok(i) => state(vm, o).inner = Some((i.iter, i.next)),
                    Err(e) => return Err(vm.iter_abort(&it, e)),
                }
            }
            _ => {
                if let Some((iter, next)) = state(vm, o).inner {
                    let mut inner = Iter { iter, next, index: Value::Undefined };
                    if let Some(v) = vm.iter_step(&mut inner)? {
                        return Ok(Some(v));
                    }
                    state(vm, o).inner = None;
                    continue;
                }
                let Value::Obj(list) = func else { return Ok(None) };
                let item = |vm: &Vm, i: f64| vm.heap[list].elem(i as u32).map(|p| p.value);
                let (Some(v), Some(f)) = (item(vm, n), item(vm, n + 1.0)) else { return Ok(None) };
                state(vm, o).count += 2.0;
                let i = vm.iter_from(v, f)?;
                state(vm, o).inner = Some((i.iter, i.next));
            }
        }
    }
}

fn helper_return(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let (o, h) = this_helper(vm, this, "Iterator Helper.prototype.return")?;
    match h.state {
        GenState::Running => return Err(vm.type_error("Generator is already running")),
        GenState::Done => {}
        s => {
            // It counts as running only once it has begun.
            h.state = if s == GenState::Start { GenState::Done } else { GenState::Running };
            if h.kind == ZIP {
                let list = h.func;
                let open = open_ones(vm, list);
                let r = close_all(vm, &open, Ok(()));
                state(vm, o).state = GenState::Done;
                r?;
                return Ok(vm.iter_result(Value::Undefined, true));
            }
            let (iter, next, inner) = (h.iter, h.next, h.inner.take());
            let outer = Iter { iter, next, index: Value::Undefined };
            let mut r = Ok(());
            if let (Some((iter, next)), GenState::Suspended) = (inner, s) {
                r = vm.iter_close(&Iter { iter, next, index: Value::Undefined });
            }
            let r = match r {
                Err(e) if !outer.iter.is_undefined() => Err(vm.iter_abort(&outer, e)),
                Err(e) => Err(e),
                Ok(()) => vm.iter_close(&outer),
            };
            state(vm, o).state = GenState::Done;
            r?;
        }
    }
    Ok(vm.iter_result(Value::Undefined, true))
}

fn reduce(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    need_object(vm, this)?;
    let f = consumer(vm, this, arg(args, 0))?;
    let mut it = direct(vm, this)?;
    let mut n = 0.0;
    let mut acc = match args.get(1) {
        Some(&v) => v,
        None => {
            n = 1.0;
            match vm.iter_step(&mut it)? {
                Some(v) => v,
                None => return Err(vm.type_error("Reduce of a done iterator with no initial value")),
            }
        }
    };
    vm.keep(acc);
    while let Some(v) = vm.iter_step(&mut it)? {
        acc = match vm.call_with(f, Value::Undefined, [acc, v, Value::Num(n)]) {
            Ok(v) => v,
            Err(e) => return Err(vm.iter_abort(&it, e)),
        };
        n += 1.0;
    }
    Ok(acc)
}
/// Checks a callback, closing the iterator if it is not one.
fn consumer(vm: &mut Vm, this: Value, f: Value) -> Res {
    if vm.is_callable(f) {
        return Ok(f);
    }
    let what = vm.describe(f);
    let e = vm.type_error(format!("{what} is not a function"));
    let open = Iter { iter: this, next: Value::Undefined, index: Value::Undefined };
    Err(vm.iter_abort(&open, e))
}

fn to_array(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    need_object(vm, this)?;
    let mut it = direct(vm, this)?;
    let mut out = Vec::new();
    while let Some(v) = vm.iter_step(&mut it)? {
        vm.keep(v);
        out.push(v);
    }
    Ok(Value::Obj(vm.new_array(out)))
}

fn consume(vm: &mut Vm, this: Value, args: &[Value], kind: u8) -> Res {
    need_object(vm, this)?;
    let f = consumer(vm, this, arg(args, 0))?;
    let mut it = direct(vm, this)?;
    let mut n = 0.0;
    while let Some(v) = vm.iter_step(&mut it)? {
        let r = match vm.call_with(f, Value::Undefined, [v, Value::Num(n)]) {
            Ok(r) => vm.truthy(r),
            Err(e) => return Err(vm.iter_abort(&it, e)),
        };
        let found = match kind {
            1 if r => Some(true.into()),
            2 if !r => Some(false.into()),
            3 if r => Some(v),
            _ => None,
        };
        if let Some(v) = found {
            vm.keep(v);
            vm.iter_close(&it)?;
            return Ok(v);
        }
        n += 1.0;
    }
    Ok(match kind {
        1 => false.into(),
        2 => true.into(),
        _ => Value::Undefined,
    })
}

// ---- async iteration over sync iterators ------------------------------

fn from_sync(vm: &mut Vm, this: Value, args: &[Value], how: Resume) -> Res {
    let p = vm.new_promise();
    if let Err(e) = from_sync_inner(vm, this, args, how, p) {
        vm.reject_promise(p, e);
    }
    Ok(Value::Obj(p))
}
fn from_sync_inner(vm: &mut Vm, this: Value, args: &[Value], how: Resume, p: ObjId) -> Res<()> {
    let Value::Obj(o) = this else { return Ok(()) };
    let Kind::AsyncFromSync { iter, next } = vm.heap[o].kind else { return Ok(()) };
    let it = Iter { iter, next, index: Value::Undefined };
    let r = match how {
        Resume::Next => vm.call(next, iter, args)?,
        Resume::Return => match vm.get_method(iter, a::RETURN)? {
            Some(f) => vm.call(f, iter, args)?,
            None => {
                let r = vm.iter_result(arg(args, 0), true);
                vm.resolve_promise(p, r);
                return Ok(());
            }
        },
        Resume::Throw => match vm.get_method(iter, a::THROW)? {
            Some(f) => vm.call(f, iter, args)?,
            None => {
                vm.iter_close(&it)?;
                return Err(vm.type_error("The iterator does not provide a 'throw' method"));
            }
        },
    };
    let Value::Obj(r) = r else {
        let what = vm.describe(r);
        return Err(vm.type_error(format!("Iterator result {what} is not an object")));
    };
    let done = vm.get(r, a::DONE)?;
    let done = vm.truthy(done);
    let v = vm.get(r, a::VALUE)?;
    let close = !done && how != Resume::Return;
    let inner = match vm.promise_for(v) {
        Ok(x) => x,
        Err(e) if close => return Err(vm.iter_abort(&it, e)),
        Err(e) => return Err(e),
    };
    let wrap = vm.new_native_with(
        "",
        1,
        |vm, _, args| {
            let done = matches!(vm.captured(0), Value::Bool(true));
            Ok(vm.iter_result(arg(args, 0), done))
        },
        vec![done.into()],
        false,
    );
    let mut rejected = Value::Undefined;
    if close {
        let f = vm.new_native_with(
            "",
            1,
            |vm, _, args| {
                let open = Iter { iter: vm.captured(0), next: Value::Undefined, index: Value::Undefined };
                Err(vm.iter_abort(&open, arg(args, 0)))
            },
            vec![iter],
            false,
        );
        rejected = Value::Obj(f);
    }
    let (promise, resolve, reject) = (Value::Obj(p), Value::Empty, Value::Empty);
    vm.add_reaction(inner, Reaction::Then { fulfilled: Value::Obj(wrap), rejected, promise, resolve, reject });
    Ok(())
}

// ---- generators -------------------------------------------------------

fn generators(vm: &mut Vm) {
    let g = vm.new_proto(P::Generator, P::Iterator);
    let next = vm.method(g, "next", 1, |vm, this, args| resume(vm, this, args, Resume::Next, "next"));
    vm.set_intrinsic(P::GeneratorNext, next);
    vm.method(g, "return", 1, |vm, this, args| resume(vm, this, args, Resume::Return, "return"));
    vm.method(g, "throw", 1, |vm, this, args| resume(vm, this, args, Resume::Throw, "throw"));
    vm.tag(g, "Generator");
    let f = vm.p(P::GeneratorFunction);
    vm.put(f, a::PROTOTYPE.into(), Value::Obj(g), C);
    vm.put(g, a::CONSTRUCTOR.into(), Value::Obj(f), C);

    let g = vm.new_proto(P::AsyncGenerator, P::AsyncIterator);
    vm.method(g, "next", 1, |vm, this, args| enqueue(vm, this, args, Resume::Next));
    vm.method(g, "return", 1, |vm, this, args| enqueue(vm, this, args, Resume::Return));
    vm.method(g, "throw", 1, |vm, this, args| enqueue(vm, this, args, Resume::Throw));
    vm.tag(g, "AsyncGenerator");
    let f = vm.p(P::AsyncGeneratorFunction);
    vm.put(f, a::PROTOTYPE.into(), Value::Obj(g), C);
    vm.put(g, a::CONSTRUCTOR.into(), Value::Obj(f), C);
}

fn resume(vm: &mut Vm, this: Value, args: &[Value], how: Resume, name: &str) -> Res {
    let v = arg(args, 0);
    let c = match this {
        Value::Obj(o) => vm.coroutine(o).filter(|c| !c.is_async_generator).map(|c| (o, c)),
        _ => None,
    };
    let Some((o, c)) = c else {
        let what = vm.describe(this);
        return Err(vm.type_error(format!("{name} method called on incompatible receiver {what}")));
    };
    match c.state {
        GenState::Running | GenState::Finishing => return Err(vm.type_error("Generator is already running")),
        GenState::Start if how != Resume::Next => vm.finish(o),
        GenState::Start | GenState::Suspended => {
            let v = vm.resume(o, how, v)?;
            let c = vm.coroutine(o).map(|c| (c.state, c.wait));
            return match c {
                // `yield*` passes on the inner iterator's result object.
                Some((GenState::Suspended, Wait::Raw)) => Ok(v),
                Some((s, _)) => Ok(vm.iter_result(v, s == GenState::Done)),
                None => Ok(Value::Undefined),
            };
        }
        GenState::Done => {}
    }
    match how {
        Resume::Next => Ok(vm.iter_result(Value::Undefined, true)),
        Resume::Return => Ok(vm.iter_result(v, true)),
        Resume::Throw => Err(v),
    }
}

fn enqueue(vm: &mut Vm, this: Value, args: &[Value], how: Resume) -> Res {
    let p = vm.new_promise();
    let c = match this {
        Value::Obj(o) => vm.coroutine(o).filter(|c| c.is_async_generator).map(|c| (o, c)),
        _ => None,
    };
    let Some((o, c)) = c else {
        let what = vm.describe(this);
        let e = vm.type_error(format!("method called on incompatible receiver {what}"));
        vm.reject_promise(p, e);
        return Ok(Value::Obj(p));
    };
    c.queue.push_back((how, arg(args, 0), p));
    vm.serve(o);
    Ok(Value::Obj(p))
}
