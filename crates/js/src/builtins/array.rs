//! `Array`.

use crate::atoms as a;
use crate::convert::MAX_SAFE;
use crate::interp::Line;
use crate::heap::*;
use crate::string::Str;
use crate::vm::*;
use std::cmp::Ordering;

pub fn install(vm: &mut Vm) {
    let p = vm.new_proto(P::Array, P::Object);
    vm.heap[p].kind = Kind::Array { len: 0, fixed: false };
    vm.array_shape = vm.shape_for(Some(p));
    let c = vm.class("Array", 1, array, P::Array);
    vm.set_intrinsic(P::ArrayCtor, c);
    vm.method(c, "from", 1, from);
    vm.method(c, "fromAsync", 1, from_async);
    vm.method(c, "isArray", 1, |vm, _, args| Ok(vm.is_array(arg(args, 0))?.into()));
    vm.method(c, "of", 0, |vm, this, args| {
        let o = construct_len(vm, this, Some(args.len() as f64))?;
        for (i, &v) in args.iter().enumerate() {
            vm.create(o, PropKey::Index(i as u32), v)?;
        }
        set_len(vm, o, args.len() as f64)?;
        Ok(Value::Obj(o))
    });
    vm.species(c);

    for (name, n, f) in [
        ("at", 1, at as Native),
        ("concat", 1, concat),
        ("copyWithin", 2, copy_within),
        ("entries", 0, |vm, this, _| iterate(vm, this, IterKind::Entries)),
        ("every", 1, |vm, this, args| each(vm, this, args, Each::Every)),
        ("fill", 1, fill),
        ("filter", 1, |vm, this, args| each(vm, this, args, Each::Filter)),
        ("find", 1, |vm, this, args| find(vm, this, args, false, false)),
        ("findIndex", 1, |vm, this, args| find(vm, this, args, true, false)),
        ("findLast", 1, |vm, this, args| find(vm, this, args, false, true)),
        ("findLastIndex", 1, |vm, this, args| find(vm, this, args, true, true)),
        ("flat", 0, flat),
        ("flatMap", 1, flat_map),
        ("forEach", 1, |vm, this, args| each(vm, this, args, Each::ForEach)),
        ("includes", 1, includes),
        ("indexOf", 1, index_of),
        ("join", 1, join),
        ("keys", 0, |vm, this, _| iterate(vm, this, IterKind::Keys)),
        ("lastIndexOf", 1, last_index_of),
        ("map", 1, |vm, this, args| each(vm, this, args, Each::Map)),
        ("pop", 0, pop),
        ("push", 1, push),
        ("reduce", 1, |vm, this, args| reduce(vm, this, args, false)),
        ("reduceRight", 1, |vm, this, args| reduce(vm, this, args, true)),
        ("reverse", 0, reverse),
        ("shift", 0, shift),
        ("slice", 2, slice),
        ("some", 1, |vm, this, args| each(vm, this, args, Each::Some)),
        ("sort", 1, sort),
        ("splice", 2, splice),
        ("toLocaleString", 0, to_locale_string),
        ("toReversed", 0, to_reversed),
        ("toSorted", 1, to_sorted),
        ("toSpliced", 2, to_spliced),
        ("toString", 0, to_string),
        ("unshift", 1, unshift),
        ("with", 2, with),
    ] {
        vm.method(p, name, n, f);
    }
    let values = vm.method(p, "values", 0, |vm, this, _| iterate(vm, this, IterKind::Values));
    vm.set_intrinsic(P::ArrayValues, values);
    vm.put(p, PropKey::Sym(SYM_ITERATOR), Value::Obj(values), WC);
    let u = vm.new_with(None, Kind::Ordinary);
    for name in [
        "at", "copyWithin", "entries", "fill", "find", "findIndex", "findLast", "findLastIndex", "flat", "flatMap", "includes",
        "keys", "toReversed", "toSorted", "toSpliced", "values",
    ] {
        vm.constant(u, name, true, WEC);
    }
    vm.put(p, PropKey::Sym(SYM_UNSCOPABLES), Value::Obj(u), C);

    let i = vm.new_proto(P::ArrayIterator, P::Iterator);
    let next = vm.method(i, "next", 0, iterator_next);
    vm.set_intrinsic(P::ArrayIteratorNext, next);
    vm.tag(i, "Array Iterator");
}

fn array(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let t = if vm.new_target.is_undefined() { Value::Obj(vm.callee) } else { vm.new_target };
    let proto = vm.proto_from(t, P::Array)?;
    let o = vm.new_with(Some(proto), Kind::Array { len: 0, fixed: false });
    if let [Value::Num(n)] = args {
        let len = *n as u32;
        if len as f64 != *n {
            return Err(vm.range_error("Invalid array length"));
        }
        vm.heap[o].kind = Kind::Array { len, fixed: false };
    } else {
        vm.heap.allocated += args.len() * 16;
        vm.heap[o].elems = Elems::Dense(args.to_vec());
        vm.heap[o].kind = Kind::Array { len: args.len() as u32, fixed: false };
    }
    Ok(Value::Obj(o))
}

/// An array, or what the constructor `c` makes.
fn construct_len(vm: &mut Vm, c: Value, len: Option<f64>) -> Res<ObjId> {
    match c {
        Value::Obj(x) if x != vm.p(P::ArrayCtor) && vm.is_constructor(c) => {
            let n = len.map(Value::Num);
            vm.construct(x, n.as_slice(), x)
        }
        _ => new_len(vm, len.unwrap_or(0.0)),
    }
}
fn new_len(vm: &mut Vm, len: f64) -> Res<ObjId> {
    if len > u32::MAX as f64 {
        return Err(vm.range_error("Invalid array length"));
    }
    let o = vm.new_array(Vec::new());
    vm.heap[o].kind = Kind::Array { len: len as u32, fixed: false };
    Ok(o)
}

/// ArraySpeciesCreate (§10.4.2.2).
fn species(vm: &mut Vm, o: ObjId, len: f64) -> Res<ObjId> {
    if !vm.is_array(Value::Obj(o))? {
        return new_len(vm, len);
    }
    let mut c = vm.get(o, a::CONSTRUCTOR)?;
    if let Value::Obj(x) = c {
        if x == vm.p(P::ArrayCtor) && vm.has_own_species(x) {
            return new_len(vm, len);
        }
        if !vm.parked.is_empty() && vm.is_constructor(c) {
            let r = vm.realm_of_function(x);
            if r != vm.realm && x == vm.intrinsic_of(r, P::ArrayCtor) {
                return new_len(vm, len);
            }
        }
        c = vm.get(x, PropKey::Sym(SYM_SPECIES))?;
        if matches!(c, Value::Null) {
            c = Value::Undefined;
        }
    }
    match c {
        Value::Undefined => new_len(vm, len),
        Value::Obj(x) if vm.is_constructor(c) => vm.construct(x, &[Value::Num(len)], x),
        _ => Err(vm.type_error("object.constructor[Symbol.species] is not a constructor")),
    }
}

fn set_len(vm: &mut Vm, o: ObjId, n: f64) -> Res<()> {
    if let Kind::Array { len, fixed: false } = vm.heap[o].kind {
        if len as f64 == n {
            return Ok(());
        }
    }
    vm.set(o, a::LENGTH, Value::Num(n))
}

impl Vm {
    fn has_own_species(&mut self, c: ObjId) -> bool {
        let Some(p) = self.slot(c, PropKey::Sym(SYM_SPECIES)) else { return false };
        // The accessor every program starts with; its getter returns `this`.
        matches!(self.accessor_parts(p.value), (Value::Obj(f), Value::Undefined) if matches!(self.heap[f].kind, Kind::Native(_)))
    }

    /// The element at an index that may be a hole.
    #[inline(always)]
    pub(crate) fn element(&mut self, o: ObjId, i: f64) -> Res<Option<Value>> {
        if i < u32::MAX as f64 {
            if let Some(v) = self.heap[o].list() {
                if let Some(v) = v.get(i as usize) {
                    if !v.is_empty() {
                        let v = v.solid();
                        self.keep(v);
                        return Ok(Some(v));
                    }
                }
            }
        }
        self.element_slow(o, i)
    }
    /// Looks for a number, object or the like in an array of plain elements.
    /// `None` if that takes more.
    fn search(&self, o: ObjId, from: f64, v: Value, nan: bool) -> Option<Option<usize>> {
        let obj = &self.heap[o];
        let Kind::Array { len, .. } = obj.kind else { return None };
        let l = obj.list()?;
        if l.len() != len as usize {
            return None;
        }
        let l = l.get(from as usize..)?;
        // Holes are looked up in prototypes.
        let mut whole = true;
        let found = match v {
            Value::Num(n) if n.is_nan() => l.iter().position(|x| {
                whole &= !x.is_empty();
                nan && matches!(*x, Value::Num(m) if m.is_nan())
            }),
            Value::Num(n) => l.iter().position(|x| {
                whole &= !x.is_empty();
                matches!(*x, Value::Num(m) if m == n)
            }),
            Value::Obj(p) => l.iter().position(|x| {
                whole &= !x.is_empty();
                matches!(*x, Value::Obj(q) if p == q)
            }),
            _ => return None,
        };
        whole.then_some(found.map(|i| i + from as usize))
    }
    /// The value of a plain element, read in a way that suits `call_by`.
    /// Empty if it takes more to know it.
    #[inline(always)]
    fn plain_element(&mut self, o: ObjId, i: f64) -> Value {
        let v = match self.heap.objs[o.i()].list().and_then(|l| l.get(i as usize)) {
            Some(v) if !v.is_empty() => v.solid(),
            _ => return Value::Empty,
        };
        self.keep(v);
        v
    }
    #[inline(never)]
    fn element_slow(&mut self, o: ObjId, i: f64) -> Res<Option<Value>> {
        let k = self.index_key(i);
        if !self.has_property(o, k)? {
            return Ok(None);
        }
        self.get(o, k).map(Some)
    }
    pub(crate) fn at_index(&mut self, o: ObjId, i: f64) -> Res {
        if i < u32::MAX as f64 {
            if let Some(v) = self.heap[o].list() {
                if let Some(&v) = v.get(i as usize) {
                    if !v.is_empty() {
                        self.keep(v);
                        return Ok(v);
                    }
                }
            }
        }
        let k = self.index_key(i);
        self.get(o, k)
    }
    fn set_index(&mut self, o: ObjId, i: f64, v: Value) -> Res<()> {
        let k = self.index_key(i);
        self.set(o, k, v)
    }
    fn create_index(&mut self, o: ObjId, i: f64, v: Value) -> Res<()> {
        // The next element of an array, which may have been made with a length.
        self.heap.touch(o);
        let obj = &mut self.heap.objs[o.i()];
        if let (Kind::Array { len, fixed: false }, Elems::Dense(e), true) = (&mut obj.kind, &mut obj.elems, obj.extensible && !obj.is_proto) {
            if e.len() as f64 == i && i <= *len as f64 && *len < u32::MAX - 1 {
                if e.is_empty() && *len <= 1 << 24 {
                    e.reserve_exact(*len as usize);
                }
                e.push(v);
                *len = (*len).max(e.len() as u32);
                self.heap.allocated += 16;
                return Ok(());
            }
        }
        let k = self.index_key(i);
        self.create(o, k, v)
    }
    fn delete_index(&mut self, o: ObjId, i: f64) -> Res<()> {
        let k = self.index_key(i);
        self.delete_or_throw(o, k)
    }

    /// The elements of an array that is changed directly: no holes, nothing
    /// frozen, and all elements present.
    pub(super) fn simple(&mut self, o: ObjId) -> Option<&mut Vec<Value>> {
        self.heap.touch(o);
        let obj = &mut self.heap.objs[o.i()];
        match (&obj.kind, &mut obj.elems) {
            (Kind::Array { len, fixed: false }, Elems::Dense(v)) if obj.extensible && *len as usize == v.len() => Some(v),
            _ => None,
        }
    }
    pub(super) fn sync_len(&mut self, o: ObjId) {
        self.heap.touch(o);
        let obj = &mut self.heap.objs[o.i()];
        if let (Kind::Array { len, .. }, Elems::Dense(v)) = (&mut obj.kind, &obj.elems) {
            *len = v.len() as u32;
        }
    }
}

// ---- construction -----------------------------------------------------

fn from(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let mut line = Line::default();
    let (items, f, t) = (arg(args, 0), arg(args, 1), arg(args, 2));
    if !f.is_undefined() {
        vm.callback(f)?;
    }
    let mut map = |vm: &mut Vm, v: Value, i: f64| {
        if f.is_undefined() {
            Ok(v)
        } else {
            vm.call_by(&mut line, f, t, [v, Value::Num(i)])
        }
    };
    if let Some(method) = vm.get_method(items, PropKey::Sym(SYM_ITERATOR))? {
        let o = construct_len(vm, this, None)?;
        let mut it = match items {
            Value::Obj(x) if vm.is_plain_array(x) => vm.iter_open(items)?,
            _ => vm.iter_from(items, method)?,
        };
        let mut i = 0.0;
        loop {
            let mark = vm.mark();
            let Some(v) = vm.iter_step(&mut it)? else { break };
            vm.keep(v);
            let r = map(vm, v, i).and_then(|v| vm.create_index(o, i, v));
            if let Err(e) = r {
                return Err(vm.iter_abort(&it, e));
            }
            vm.release(mark);
            i += 1.0;
        }
        set_len(vm, o, i)?;
        return Ok(Value::Obj(o));
    }
    let list = vm.to_object(items)?;
    let n = vm.length_of(list)?;
    let o = construct_len(vm, this, Some(n))?;
    let mut i = 0.0;
    while i < n {
        let v = vm.at_index(list, i)?;
        let v = map(vm, v, i)?;
        vm.create_index(o, i, v)?;
        i += 1.0;
    }
    set_len(vm, o, n)?;
    Ok(Value::Obj(o))
}

/// `Array.fromAsync`, written in JavaScript since it is mostly waiting.
fn from_async(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    const SOURCE: &str = "(async function fromAsync(isConstructor, define, C, items, f, t, Symbol, Array, Object, Math, TypeError) {
        'use strict';
        if (f !== undefined && typeof f !== 'function') throw new TypeError('The mapping function is not callable');
        let m = items[Symbol.asyncIterator];
        const isAsync = m !== undefined && m !== null;
        if (!isAsync) m = items[Symbol.iterator];
        const made = isConstructor(C);
        let i = 0;
        if (m !== undefined && m !== null) {
            const a = made ? new C() : [];
            for await (let v of { [isAsync ? Symbol.asyncIterator : Symbol.iterator]() { return m.call(items); } }) {
                if (f !== undefined) v = await f.call(t, v, i);
                define(a, i++, v);
            }
            a.length = i;
            return a;
        }
        const list = Object(items);
        const n = Math.min(Math.max(Math.trunc(+list.length) || 0, 0), 9007199254740991);
        const a = made ? new C(n) : new Array(n);
        for (; i < n; i++) {
            let v = await list[i];
            if (f !== undefined) v = await f.call(t, v, i);
            define(a, i, v);
        }
        a.length = n;
        return a;
    })";
    let f = vm.run_script(SOURCE, "native")?;
    let is_constructor = vm.new_native("", 1, |vm, _, args| Ok(vm.is_constructor(arg(args, 0)).into()));
    let define = vm.new_native("", 3, |vm, _, args| {
        let k = vm.to_key(arg(args, 1))?;
        if let Value::Obj(o) = arg(args, 0) {
            vm.create(o, k, arg(args, 2))?;
        }
        Ok(Value::Undefined)
    });
    // The names the script uses, as they were at the start.
    let mut all = vec![Value::Obj(is_constructor), Value::Obj(define), this, arg(args, 0), arg(args, 1), arg(args, 2)];
    let symbols = vm.new_object();
    vm.constant(symbols, "iterator", Value::Sym(SYM_ITERATOR), 0);
    vm.constant(symbols, "asyncIterator", Value::Sym(SYM_ASYNC_ITERATOR), 0);
    all.push(Value::Obj(symbols));
    for p in [P::Array, P::Object] {
        let p = vm.p(p);
        all.push(vm.slot(p, a::CONSTRUCTOR.into()).map_or(Value::Undefined, |p| p.value));
    }
    for name in ["Math", "TypeError"] {
        let k = vm.heap.key(name);
        let g = vm.global;
        all.push(vm.get(g, k)?);
    }
    vm.call(f, Value::Undefined, &all)
}

// ---- iteration --------------------------------------------------------

fn iterate(vm: &mut Vm, this: Value, kind: IterKind) -> Res {
    let o = vm.to_object(this)?;
    Ok(Value::Obj(vm.new_kind(P::ArrayIterator, Kind::ArrayIter { target: Some(o), next: 0, kind })))
}

fn iterator_next(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let v = iterator_step(vm, this)?;
    Ok(vm.iter_result(v.unwrap_or_default(), v.is_none()))
}
/// The next value of an array iterator, or nothing at its end.
pub(crate) fn iterator_step(vm: &mut Vm, this: Value) -> Res<Option<Value>> {
    let it = match this {
        Value::Obj(o) => match vm.heap[o].kind {
            Kind::ArrayIter { target, next, kind } => Some((o, target, next, kind)),
            _ => None,
        },
        _ => None,
    };
    let Some((it, target, i, kind)) = it else { return vm.incompatible("Array Iterator.prototype.next", this).map(Some) };
    let Some(o) = target else { return Ok(None) };
    let n = if let Kind::TypedArray(_) = vm.heap[o].kind {
        if let (IterKind::Values, Some(v)) = (kind, vm.typed_load(o, i)) {
            if let Kind::ArrayIter { next, .. } = &mut vm.heap[it].kind {
                *next += 1;
            }
            return Ok(Some(Value::Num(v)));
        }
        if vm.is_out_of_bounds(o) {
            return Err(vm.type_error("Cannot perform %ArrayIteratorPrototype%.next on a detached ArrayBuffer"));
        }
        vm.typed_len(o) as f64
    } else {
        vm.length_of(o)?
    };
    if i as f64 >= n {
        if let Kind::ArrayIter { target, .. } = &mut vm.heap[it].kind {
            *target = None;
        }
        return Ok(None);
    }
    if let Kind::ArrayIter { next, .. } = &mut vm.heap[it].kind {
        *next += 1;
    }
    let index = Value::Num(i as f64);
    let v = match kind {
        IterKind::Keys => index,
        IterKind::Values => vm.at_index(o, i as f64)?,
        IterKind::Entries => {
            let v = vm.at_index(o, i as f64)?;
            Value::Obj(vm.new_array(vec![index, v]))
        }
    };
    Ok(Some(v))
}

#[derive(Clone, Copy, PartialEq)]
enum Each {
    ForEach,
    Map,
    Filter,
    Some,
    Every,
}

/// An object as a value that lies in memory as one piece. If its parts were
/// written each time, reading them together would have to wait.
fn whole(o: ObjId) -> Value {
    std::hint::black_box(Value::Obj(o))
}

fn each(vm: &mut Vm, this: Value, args: &[Value], kind: Each) -> Res {
    let mut line = Line::default();
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    let f = vm.callback(arg(args, 0))?;
    let t = arg(args, 1);
    let out = match kind {
        Each::Map => Some(species(vm, o, n)?),
        Each::Filter => Some(species(vm, o, 0.0)?),
        _ => None,
    };
    let mut to = 0.0;
    let mut i = 0.0;
    let me = whole(o);
    while i < n {
        let mark = vm.mark();
        let v = match vm.plain_element(o, i) {
            Value::Empty => vm.element_slow(o, i)?.unwrap_or(Value::Empty),
            v => v,
        };
        if !v.is_empty() {
            let r = vm.call_by(&mut line, f, t, [v, Value::Num(i), me])?;
            match (kind, out) {
                (Each::Map, Some(a)) => vm.create_index(a, i, r)?,
                (Each::Filter, Some(a)) if vm.truthy(r) => {
                    vm.create_index(a, to, v)?;
                    to += 1.0;
                }
                (Each::Some, _) if vm.truthy(r) => return Ok(true.into()),
                (Each::Every, _) if !vm.truthy(r) => return Ok(false.into()),
                _ => {}
            }
        }
        vm.release(mark);
        i += 1.0;
    }
    Ok(match kind {
        Each::Some => false.into(),
        Each::Every => true.into(),
        _ => out.map_or(Value::Undefined, Value::Obj),
    })
}

fn find(vm: &mut Vm, this: Value, args: &[Value], index: bool, last: bool) -> Res {
    let mut line = Line::default();
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    let f = vm.callback(arg(args, 0))?;
    let (t, me) = (arg(args, 1), whole(o));
    let mut k = 0.0;
    while k < n {
        let i = if last { n - 1.0 - k } else { k };
        let mark = vm.mark();
        let v = match vm.plain_element(o, i) {
            Value::Empty => vm.at_index(o, i)?,
            v => v,
        };
        let r = vm.call_by(&mut line, f, t, [v, Value::Num(i), me])?;
        if vm.truthy(r) {
            return Ok(if index { Value::Num(i) } else { v });
        }
        vm.release(mark);
        k += 1.0;
    }
    Ok(if index { Value::Num(-1.0) } else { Value::Undefined })
}

fn reduce(vm: &mut Vm, this: Value, args: &[Value], right: bool) -> Res {
    let mut line = Line::default();
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    let f = vm.callback(arg(args, 0))?;
    let mut acc = args.get(1).copied();
    let me = whole(o);
    let mut k = 0.0;
    while k < n {
        let i = if right { n - 1.0 - k } else { k };
        let mark = vm.mark();
        let v = match vm.plain_element(o, i) {
            Value::Empty => vm.element_slow(o, i)?.unwrap_or(Value::Empty),
            v => v,
        };
        if !v.is_empty() {
            let r = match acc {
                Some(x) => vm.call_by(&mut line, f, Value::Undefined, [x, v, Value::Num(i), me])?,
                None => v,
            };
            acc = Some(r);
            vm.release(mark);
            vm.keep(r);
        }
        k += 1.0;
    }
    acc.ok_or_else(|| vm.type_error("Reduce of empty array with no initial value"))
}

// ---- searching --------------------------------------------------------

fn at(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    let i = vm.to_integer(arg(args, 0))?;
    let i = if i < 0.0 { n + i } else { i };
    if i < 0.0 || i >= n {
        return Ok(Value::Undefined);
    }
    vm.at_index(o, i)
}

fn includes(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    if n == 0.0 {
        return Ok(false.into());
    }
    let mut i = vm.relative(arg(args, 1), n, 0.0)?;
    if let Some(found) = vm.search(o, i, arg(args, 0), true) {
        return Ok(found.is_some().into());
    }
    while i < n {
        let mark = vm.mark();
        let v = vm.at_index(o, i)?;
        if vm.same_value_zero(v, arg(args, 0)) {
            return Ok(true.into());
        }
        vm.release(mark);
        i += 1.0;
    }
    Ok(false.into())
}

fn index_of(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    if n == 0.0 {
        return Ok(Value::Num(-1.0));
    }
    let mut i = vm.relative(arg(args, 1), n, 0.0)?;
    if let Some(found) = vm.search(o, i, arg(args, 0), false) {
        return Ok(Value::Num(found.map_or(-1.0, |i| i as f64)));
    }
    while i < n {
        let mark = vm.mark();
        if let Some(v) = vm.element(o, i)? {
            if vm.strict_eq(v, arg(args, 0)) {
                return Ok(Value::Num(i));
            }
        }
        vm.release(mark);
        i += 1.0;
    }
    Ok(Value::Num(-1.0))
}

fn last_index_of(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    if n == 0.0 {
        return Ok(Value::Num(-1.0));
    }
    let mut i = n - 1.0;
    if let Some(&v) = args.get(1) {
        let k = vm.to_integer(v)?;
        i = if k < 0.0 { n + k } else { k.min(n - 1.0) };
    }
    while i >= 0.0 {
        if let Some(v) = vm.element(o, i)? {
            if vm.strict_eq(v, arg(args, 0)) {
                return Ok(Value::Num(i));
            }
        }
        i -= 1.0;
    }
    Ok(Value::Num(-1.0))
}

// ---- changing ---------------------------------------------------------

fn too_long(vm: &mut Vm) -> Value {
    vm.type_error("Pushing elements past the maximum safe length")
}

fn push(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    if !vm.indexed_protos {
        if let Some(v) = vm.simple(o) {
            crate::object::make_room(v, v.len() + args.len());
            v.extend_from_slice(args);
            let n = v.len();
            vm.sync_len(o);
            vm.heap.allocated += args.len() * 16;
            return Ok(Value::Num(n as f64));
        }
    }
    let n = vm.length_of(o)?;
    if n + args.len() as f64 > MAX_SAFE {
        return Err(too_long(vm));
    }
    for (i, &v) in args.iter().enumerate() {
        vm.set_index(o, n + i as f64, v)?;
    }
    let n = n + args.len() as f64;
    vm.set(o, a::LENGTH, Value::Num(n))?;
    Ok(Value::Num(n))
}

fn pop(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    if let Some(v) = vm.simple(o) {
        if let Some(&x) = v.last().filter(|v| !v.is_empty()) {
            v.pop();
            vm.sync_len(o);
            return Ok(x);
        }
    }
    let n = vm.length_of(o)?;
    if n == 0.0 {
        vm.set(o, a::LENGTH, Value::Num(0.0))?;
        return Ok(Value::Undefined);
    }
    let v = vm.at_index(o, n - 1.0)?;
    vm.delete_index(o, n - 1.0)?;
    vm.set(o, a::LENGTH, Value::Num(n - 1.0))?;
    Ok(v)
}

fn shift(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    if !vm.indexed_protos {
        if let Some(v) = vm.simple(o) {
            if v.first().is_some_and(|v| !v.is_empty()) {
                let x = v.remove(0);
                vm.sync_len(o);
                return Ok(x);
            }
        }
    }
    let n = vm.length_of(o)?;
    if n == 0.0 {
        vm.set(o, a::LENGTH, Value::Num(0.0))?;
        return Ok(Value::Undefined);
    }
    let first = vm.at_index(o, 0.0)?;
    move_range(vm, o, 1.0, 0.0, n - 1.0)?;
    vm.delete_index(o, n - 1.0)?;
    vm.set(o, a::LENGTH, Value::Num(n - 1.0))?;
    Ok(first)
}

/// Moves `count` elements, with holes staying holes.
fn move_range(vm: &mut Vm, o: ObjId, from: f64, to: f64, count: f64) -> Res<()> {
    let mut k = 0.0;
    while k < count {
        let i = if from < to { count - 1.0 - k } else { k };
        let mark = vm.mark();
        match vm.element(o, from + i)? {
            Some(v) => vm.set_index(o, to + i, v)?,
            None => vm.delete_index(o, to + i)?,
        }
        vm.release(mark);
        k += 1.0;
    }
    Ok(())
}

fn unshift(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    if !vm.indexed_protos {
        if let Some(v) = vm.simple(o) {
            if v.iter().all(|v| !v.is_empty()) {
                v.splice(0..0, args.iter().copied());
                let n = v.len();
                vm.sync_len(o);
                return Ok(Value::Num(n as f64));
            }
        }
    }
    let n = vm.length_of(o)?;
    let c = args.len() as f64;
    if c > 0.0 {
        if n + c > MAX_SAFE {
            return Err(too_long(vm));
        }
        move_range(vm, o, 0.0, c, n)?;
        for (i, &v) in args.iter().enumerate() {
            vm.set_index(o, i as f64, v)?;
        }
    }
    vm.set(o, a::LENGTH, Value::Num(n + c))?;
    Ok(Value::Num(n + c))
}

fn splice(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    let start = vm.relative(arg(args, 0), n, 0.0)?;
    let items = args.get(2..).unwrap_or(&[]);
    let count = match args.len() {
        0 => 0.0,
        1 => n - start,
        _ => vm.to_integer(args[1])?.clamp(0.0, n - start),
    };
    let add = items.len() as f64;
    if n + add - count > MAX_SAFE {
        return Err(too_long(vm));
    }
    let out = species(vm, o, count)?;
    let simple = !vm.indexed_protos
        && vm.is_plain_array(o)
        && vm.simple(out).is_some_and(|v| v.is_empty()) == (count == 0.0)
        && vm.proto_of(out) == Some(vm.p(P::Array))
        && vm.simple(o).is_some_and(|v| v.len() as f64 == n && v.iter().all(|v| !v.is_empty()));
    if simple {
        let v = match vm.simple(o) {
            Some(v) => v.splice(start as usize..(start + count) as usize, items.iter().copied()).collect(),
            None => Vec::new(),
        };
        vm.sync_len(o);
        vm.heap[out].elems = Elems::Dense(v);
        vm.sync_len(out);
        return Ok(Value::Obj(out));
    }
    let mut i = 0.0;
    while i < count {
        if let Some(v) = vm.element(o, start + i)? {
            vm.create_index(out, i, v)?;
        }
        i += 1.0;
    }
    vm.set(out, a::LENGTH, Value::Num(count))?;
    if add != count {
        move_range(vm, o, start + count, start + add, n - start - count)?;
        let mut i = n;
        while i > n - count + add {
            vm.delete_index(o, i - 1.0)?;
            i -= 1.0;
        }
    }
    for (i, &v) in items.iter().enumerate() {
        vm.set_index(o, start + i as f64, v)?;
    }
    vm.set(o, a::LENGTH, Value::Num(n - count + add))?;
    Ok(Value::Obj(out))
}

fn reverse(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    if let Some(v) = vm.simple(o) {
        if v.iter().all(|v| !v.is_empty()) {
            v.reverse();
            return Ok(Value::Obj(o));
        }
    }
    let n = vm.length_of(o)?;
    let mut i = 0.0;
    while i < (n / 2.0).floor() {
        let j = n - 1.0 - i;
        let low = vm.element(o, i)?;
        let high = vm.element(o, j)?;
        match (low, high) {
            (Some(x), Some(y)) => {
                vm.set_index(o, i, y)?;
                vm.set_index(o, j, x)?;
            }
            (None, Some(y)) => {
                vm.set_index(o, i, y)?;
                vm.delete_index(o, j)?;
            }
            (Some(x), None) => {
                vm.delete_index(o, i)?;
                vm.set_index(o, j, x)?;
            }
            _ => {}
        }
        i += 1.0;
    }
    Ok(Value::Obj(o))
}

fn fill(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    let mut i = vm.relative(arg(args, 1), n, 0.0)?;
    let end = vm.relative(arg(args, 2), n, n)?;
    if let (Kind::Array { len, fixed: false }, Elems::Dense(v)) = (&vm.heap[o].kind, &vm.heap[o].elems) {
        // The common case: `new Array(n).fill(x)`.
        if v.is_empty() && i == 0.0 && end == *len as f64 && vm.heap[o].extensible && !vm.indexed_protos && end < 1e8 {
            vm.heap.allocated += end as usize * 16;
            vm.heap[o].elems = Elems::Dense(vec![arg(args, 0); end as usize]);
            return Ok(Value::Obj(o));
        }
    }
    while i < end {
        vm.set_index(o, i, arg(args, 0))?;
        i += 1.0;
    }
    Ok(Value::Obj(o))
}

fn copy_within(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    let to = vm.relative(arg(args, 0), n, 0.0)?;
    let from = vm.relative(arg(args, 1), n, 0.0)?;
    let end = vm.relative(arg(args, 2), n, n)?;
    let count = (end - from).min(n - to);
    move_range(vm, o, from, to, count.max(0.0))?;
    Ok(Value::Obj(o))
}

// ---- copying ----------------------------------------------------------

fn slice(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    let mut i = vm.relative(arg(args, 0), n, 0.0)?;
    let end = vm.relative(arg(args, 1), n, n)?;
    let count = (end - i).max(0.0);
    let out = species(vm, o, count)?;
    if vm.is_plain_array(o) && vm.is_plain_array(out) && !vm.indexed_protos {
        if let Some(v) = vm.heap[o].list() {
            let from = (i as usize).min(v.len());
            let items = v[from..(end as usize).clamp(from, v.len())].to_vec();
            vm.heap.allocated += items.len() * 16;
            vm.heap[out].elems = Elems::Dense(items);
            vm.heap[out].kind = Kind::Array { len: count as u32, fixed: false };
            return Ok(Value::Obj(out));
        }
    }
    let mut to = 0.0;
    while i < end {
        if let Some(v) = vm.element(o, i)? {
            vm.create_index(out, to, v)?;
        }
        (i, to) = (i + 1.0, to + 1.0);
    }
    vm.set(out, a::LENGTH, Value::Num(to))?;
    Ok(Value::Obj(out))
}

fn concat(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let out = species(vm, o, 0.0)?;
    let mut n = 0.0;
    for v in std::iter::once(Value::Obj(o)).chain(args.iter().copied()) {
        let spread = match v {
            Value::Obj(x) => match vm.get(x, PropKey::Sym(SYM_IS_CONCAT_SPREADABLE))? {
                Value::Undefined => vm.is_array(v)?,
                s => vm.truthy(s),
            },
            _ => false,
        };
        let Value::Obj(x) = v else {
            vm.create_index(out, n, v)?;
            n += 1.0;
            continue;
        };
        if !spread {
            vm.create_index(out, n, v)?;
            n += 1.0;
            continue;
        }
        let len = vm.length_of(x)?;
        if n + len > MAX_SAFE {
            return Err(too_long(vm));
        }
        if vm.is_plain_array(x) && !vm.indexed_protos && x != out {
            let items = vm.heap[x].list().filter(|v| v.len() as f64 == len).cloned();
            if let (Some(items), Some(to)) = (items, vm.simple(out)) {
                if to.len() as f64 == n {
                    vm.heap.allocated += items.len() * 16;
                    if let Some(to) = vm.simple(out) {
                        to.extend(items);
                    }
                    vm.sync_len(out);
                    n += len;
                    continue;
                }
            }
        }
        let mut i = 0.0;
        while i < len {
            if let Some(v) = vm.element(x, i)? {
                vm.create_index(out, n + i, v)?;
            }
            i += 1.0;
        }
        n += len;
    }
    vm.set(out, a::LENGTH, Value::Num(n))?;
    Ok(Value::Obj(out))
}

fn flatten(vm: &mut Vm, out: ObjId, from: ObjId, n: f64, to: &mut f64, depth: f64, f: Option<(Value, Value)>) -> Res<()> {
    vm.check_stack()?;
    let mut i = 0.0;
    while i < n {
        if let Some(mut v) = vm.element(from, i)? {
            if let Some((f, t)) = f {
                v = vm.call_with(f, t, [v, Value::Num(i), Value::Obj(from)])?;
            }
            if depth > 0.0 && vm.is_array(v)? {
                if let Value::Obj(x) = v {
                    let n = vm.length_of(x)?;
                    flatten(vm, out, x, n, to, depth - 1.0, None)?;
                }
            } else {
                vm.create_index(out, *to, v)?;
                *to += 1.0;
            }
        }
        i += 1.0;
    }
    Ok(())
}
fn flat(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    let depth = if arg(args, 0).is_undefined() { 1.0 } else { vm.to_integer(args[0])? };
    let out = species(vm, o, 0.0)?;
    flatten(vm, out, o, n, &mut 0.0, depth, None)?;
    Ok(Value::Obj(out))
}
fn flat_map(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    let f = vm.callback(arg(args, 0))?;
    let out = species(vm, o, 0.0)?;
    flatten(vm, out, o, n, &mut 0.0, 1.0, Some((f, arg(args, 1))))?;
    Ok(Value::Obj(out))
}

/// All elements, with holes as `undefined`.
fn values(vm: &mut Vm, o: ObjId) -> Res<Vec<Value>> {
    let n = vm.length_of(o)?;
    if n > u32::MAX as f64 {
        return Err(vm.range_error("Invalid array length"));
    }
    (0..n as u32).map(|i| vm.at_index(o, i as f64)).collect()
}
fn to_reversed(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    if n > u32::MAX as f64 {
        return Err(vm.range_error("Invalid array length"));
    }
    let v = (0..n as u32).rev().map(|i| vm.at_index(o, i as f64)).collect::<Res<_>>()?;
    Ok(Value::Obj(vm.new_array(v)))
}
fn to_spliced(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    let start = vm.relative(arg(args, 0), n, 0.0)?;
    let items = args.get(2..).unwrap_or(&[]);
    let count = match args.len() {
        0 => 0.0,
        1 => n - start,
        _ => vm.to_integer(args[1])?.clamp(0.0, n - start),
    };
    let len = n + items.len() as f64 - count;
    if len > MAX_SAFE {
        return Err(too_long(vm));
    }
    if len > u32::MAX as f64 {
        return Err(vm.range_error("Invalid array length"));
    }
    let mut out = Vec::with_capacity(len as usize);
    let mut i = 0.0;
    while i < n {
        if i == start {
            out.extend_from_slice(items);
            i += count;
            if i >= n {
                break;
            }
        }
        out.push(vm.at_index(o, i)?);
        i += 1.0;
    }
    if start >= n {
        out.extend_from_slice(items);
    }
    Ok(Value::Obj(vm.new_array(out)))
}
fn with(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    let i = vm.to_integer(arg(args, 0))?;
    let i = if i < 0.0 { n + i } else { i };
    if i < 0.0 || i >= n {
        return Err(vm.range_error("Invalid index"));
    }
    if n > u32::MAX as f64 {
        return Err(vm.range_error("Invalid array length"));
    }
    let mut v = Vec::with_capacity(n as usize);
    for k in 0..n as u32 {
        v.push(if k as f64 == i { arg(args, 1) } else { vm.at_index(o, k as f64)? });
    }
    Ok(Value::Obj(vm.new_array(v)))
}

// ---- sorting ----------------------------------------------------------

impl Vm {
    /// A stable sort whose comparison can fail.
    pub(crate) fn merge_sort<T: Copy>(&mut self, v: &mut Vec<T>, cmp: &mut impl FnMut(&mut Vm, T, T) -> Res<Ordering>) -> Res<()> {
        let n = v.len();
        // What is in order already stays, and short runs are made longer by
        // insertion.
        const RUN: usize = 12;
        let mut ends: Vec<usize> = Vec::new();
        let mut start = 0;
        while start < n {
            let mut end = start + 1;
            if end < n {
                let falls = cmp(self, v[start], v[end])? == Ordering::Greater;
                end += 1;
                while end < n && (cmp(self, v[end - 1], v[end])? == Ordering::Greater) == falls {
                    end += 1;
                }
                if falls {
                    v[start..end].reverse();
                }
            }
            for i in end..(start + RUN).min(n) {
                let x = v[i];
                let (mut a, mut b) = (start, i);
                while a < b {
                    let mid = (a + b) / 2;
                    if cmp(self, v[mid], x)? == Ordering::Greater {
                        b = mid;
                    } else {
                        a = mid + 1;
                    }
                }
                v.copy_within(a..i, a + 1);
                v[a] = x;
                end = i + 1;
            }
            ends.push(end);
            start = end;
        }
        while ends.len() > 1 {
            let mut out = Vec::with_capacity(n);
            let mut merged = Vec::with_capacity(ends.len() / 2 + 1);
            let mut start = 0;
            for pair in ends.chunks(2) {
                let (mid, end) = (pair[0], *pair.last().unwrap());
                let (mut i, mut j) = (start, mid);
                while i < mid && j < end {
                    if cmp(self, v[i], v[j])? == Ordering::Greater {
                        out.push(v[j]);
                        j += 1;
                    } else {
                        out.push(v[i]);
                        i += 1;
                    }
                }
                out.extend_from_slice(&v[i..mid]);
                out.extend_from_slice(&v[j..end]);
                merged.push(end);
                start = end;
            }
            *v = out;
            ends = merged;
        }
        Ok(())
    }

    /// Sorts as `Array.prototype.sort` does, with `undefined` at the end.
    fn sort_values(&mut self, v: Vec<Value>, f: Value) -> Res<Vec<Value>> {
        let mut line = Line::default();
        let total = v.len();
        let mut v: Vec<Value> = v.into_iter().filter(|v| !v.is_undefined()).collect();
        if f.is_undefined() {
            if v.iter().all(|v| matches!(v, Value::Str(_))) {
                let mut keyed: Vec<(Str, Value)> = v.iter().map(|&v| (self.text(v), v)).collect();
                keyed.sort_by(|x, y| x.0.cmp(&y.0));
                v = keyed.into_iter().map(|k| k.1).collect();
            } else {
                let mut keyed = Vec::with_capacity(v.len());
                for &x in &v {
                    keyed.push((self.to_str(x)?, x));
                }
                keyed.sort_by(|x, y| x.0.cmp(&y.0));
                v = keyed.into_iter().map(|k| k.1).collect();
            }
        } else {
            self.merge_sort(&mut v, &mut |vm, x, y| {
                let mark = vm.mark();
                let r = vm.call_by(&mut line, f, Value::Undefined, [x, y])?;
                let n = vm.to_number(r)?;
                vm.release(mark);
                Ok(if n > 0.0 {
                    Ordering::Greater
                } else if n < 0.0 {
                    Ordering::Less
                } else {
                    Ordering::Equal
                })
            })?;
        }
        v.resize(total, Value::Undefined);
        Ok(v)
    }
}

fn comparator(vm: &mut Vm, f: Value) -> Res<()> {
    if !f.is_undefined() && !vm.is_callable(f) {
        return Err(vm.type_error("The comparison function must be either a function or undefined"));
    }
    Ok(())
}

fn sort(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let f = arg(args, 0);
    comparator(vm, f)?;
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    if n <= 1.0 {
        return Ok(Value::Obj(o));
    }
    let mut v = Vec::new();
    let mut i = 0.0;
    while i < n {
        if let Some(x) = vm.element(o, i)? {
            v.push(x);
        }
        i += 1.0;
    }
    let v = vm.sort_values(v, f)?;
    let count = v.len();
    for (i, x) in v.into_iter().enumerate() {
        vm.set_index(o, i as f64, x)?;
    }
    let mut i = count as f64;
    while i < n {
        let k = vm.index_key(i);
        vm.delete_or_throw(o, k)?;
        i += 1.0;
    }
    Ok(Value::Obj(o))
}

fn to_sorted(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    comparator(vm, arg(args, 0))?;
    let o = vm.to_object(this)?;
    let v = values(vm, o)?;
    let v = vm.sort_values(v, arg(args, 0))?;
    Ok(Value::Obj(vm.new_array(v)))
}

// ---- text -------------------------------------------------------------

fn join(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    let sep = if arg(args, 0).is_undefined() { ",".into() } else { vm.to_str(args[0])? };
    join_with(vm, o, n, &sep, |vm, v| vm.to_str(v))
}
fn join_with(vm: &mut Vm, o: ObjId, n: f64, sep: &Str, f: impl Fn(&mut Vm, Value) -> Res<Str>) -> Res {
    vm.check_stack()?;
    // Arrays that contain themselves show up as nothing inside.
    if vm.joining.contains(&o) {
        return Ok(vm.atom_value(a::EMPTY));
    }
    if n * sep.len() as f64 > MAX_STRING as f64 {
        return Err(vm.range_error("Invalid string length"));
    }
    vm.joining.push(o);
    let mut parts = Vec::new();
    let mut i = 0.0;
    let mut r = Ok(());
    while i < n {
        let part = vm.at_index(o, i).and_then(|v| if v.is_nullish() { Ok(Str::empty()) } else { f(vm, v) });
        match part {
            Ok(s) => parts.push(s),
            Err(e) => {
                r = Err(e);
                break;
            }
        }
        i += 1.0;
    }
    vm.joining.pop();
    r?;
    vm.join(&parts, sep)
}

fn to_string(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let f = vm.get(o, a::JOIN)?;
    if vm.is_callable(f) {
        return vm.call(f, Value::Obj(o), &[]);
    }
    let f = Value::Obj(vm.p(P::ObjectToString));
    vm.call(f, Value::Obj(o), &[])
}

fn to_locale_string(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let o = vm.to_object(this)?;
    let n = vm.length_of(o)?;
    join_with(vm, o, n, &",".into(), |vm, v| {
        let k = vm.heap.key("toLocaleString");
        let s = vm.invoke(v, k, &[])?;
        vm.to_str(s)
    })
}
