//! `Map`, `Set` and their weak relatives.

use crate::atoms as a;
use crate::interp::Line;
use crate::heap::*;
use crate::interp::Iter;
use crate::vm::*;

impl Vm {
    /// What makes two values the same key in a `Map`.
    pub fn hash_key(&mut self, v: Value) -> HashKey {
        match v {
            Value::Num(n) => HashKey::Num(if n.is_nan() { f64::NAN } else { n + 0.0 }.to_bits()),
            Value::Str(s) => {
                let mut all = [0u8; 16];
                if let Some(b) = self.heap.narrow(s) {
                    if b.len() < 16 {
                        all[..b.len()].copy_from_slice(b);
                        all[15] = b.len() as u8;
                        return small(all);
                    }
                    return HashKey::Str(self.heap.str(s));
                }
                let t = self.heap.str(s);
                // Few units may be spelled in other ways.
                if t.len() < 16 && t.units().all(|u| u < 256) {
                    for (i, u) in t.units().enumerate() {
                        all[i] = u as u8;
                    }
                    all[15] = t.len() as u8;
                    return small(all);
                }
                HashKey::Str(t)
            }
            Value::Big(b) => HashKey::Big(self.heap.big(b)),
            Value::Undefined | Value::Empty => HashKey::Other(0, 0),
            Value::Null => HashKey::Other(0, 1),
            Value::Bool(b) => HashKey::Other(1, b as u32),
            Value::Sym(s) => HashKey::Other(2, s.0),
            Value::Obj(o) => HashKey::Other(3, o.0),
        }
    }

    pub(crate) fn map_data(&mut self, v: Value, set: bool) -> Option<&mut MapData> {
        match (&mut self.heap[v.as_obj()?].kind, set) {
            (Kind::Map(m), false) | (Kind::Set(m), true) => Some(m),
            _ => None,
        }
    }
}

fn small(b: [u8; 16]) -> HashKey {
    let half = |i: usize| u64::from_le_bytes(std::array::from_fn(|k| b[i + k]));
    HashKey::Small([half(0), half(8)])
}

pub fn install(vm: &mut Vm) {
    map(vm);
    set(vm);
    weak(vm);
}

fn data<'a>(vm: &'a mut Vm, this: Value, set: bool, name: &str) -> Res<&'a mut MapData> {
    if vm.map_data(this, set).is_none() {
        return vm.incompatible(&format!("{}.prototype.{name}", if set { "Set" } else { "Map" }), this);
    }
    Ok(vm.map_data(this, set).expect("checked above"))
}

/// Fills a new collection from the argument of its constructor.
fn fill(vm: &mut Vm, o: ObjId, items: Value, adder: &str, pairs: bool) -> Res<()> {
    if items.is_nullish() {
        return Ok(());
    }
    let k = vm.heap.key(adder);
    let f = vm.get(o, k)?;
    if !vm.is_callable(f) {
        let what = vm.describe(f);
        return Err(vm.type_error(format!("'{what}' returned for property '{adder}' of object is not a function")));
    }
    let mut it = vm.iter_open(items)?;
    loop {
        let mark = vm.mark();
        let Some(v) = vm.iter_step(&mut it)? else { return Ok(()) };
        vm.keep(v);
        let r = if pairs {
            vm.entry(v).and_then(|(k, v)| vm.call_with(f, Value::Obj(o), [k, v]))
        } else {
            vm.call_with(f, Value::Obj(o), [v])
        };
        if let Err(e) = r {
            return Err(vm.iter_abort(&it, e));
        }
        vm.release(mark);
    }
}

fn construct(vm: &mut Vm, name: &str, p: P, kind: Kind, args: &[Value], adder: &str, pairs: bool) -> Res {
    let Value::Obj(t) = vm.new_target else {
        return Err(vm.type_error(format!("Constructor {name} requires 'new'")));
    };
    let o = vm.create_from(t, p, kind)?;
    fill(vm, o, arg(args, 0), adder, pairs)?;
    Ok(Value::Obj(o))
}

fn map(vm: &mut Vm) {
    let p = vm.new_proto(P::Map, P::Object);
    let c = vm.class("Map", 0, |vm, _, args| construct(vm, "Map", P::Map, Kind::Map(Box::default()), args, "set", true), P::Map);
    vm.species(c);
    vm.method(c, "groupBy", 2, |vm, _, args| {
        let groups = vm.group(arg(args, 0), arg(args, 1), false)?;
        let mut m = MapData::default();
        for (k, items) in groups {
            let items = Value::Obj(vm.new_array(items));
            m.set(vm.hash_key(k), k, items);
        }
        Ok(Value::Obj(vm.new_kind(P::Map, Kind::Map(Box::new(m)))))
    });
    vm.method(p, "get", 1, |vm, this, args| {
        let h = vm.hash_key(arg(args, 0));
        Ok(data(vm, this, false, "get")?.get(&h).unwrap_or_default())
    });
    vm.method(p, "set", 2, |vm, this, args| {
        let h = vm.hash_key(arg(args, 0));
        let k = if let Value::Num(n) = arg(args, 0) { Value::Num(n + 0.0) } else { arg(args, 0) };
        data(vm, this, false, "set")?.set(h, k, arg(args, 1));
        vm.heap.allocated += 64;
        Ok(this)
    });
    vm.method(p, "has", 1, |vm, this, args| {
        let h = vm.hash_key(arg(args, 0));
        Ok(data(vm, this, false, "has")?.has(&h).into())
    });
    vm.method(p, "delete", 1, |vm, this, args| {
        let h = vm.hash_key(arg(args, 0));
        Ok(data(vm, this, false, "delete")?.delete(&h).into())
    });
    vm.method(p, "clear", 0, |vm, this, _| {
        data(vm, this, false, "clear")?.clear();
        Ok(Value::Undefined)
    });
    vm.method(p, "getOrInsert", 2, |vm, this, args| {
        let h = vm.hash_key(arg(args, 0));
        let k = if let Value::Num(n) = arg(args, 0) { Value::Num(n + 0.0) } else { arg(args, 0) };
        let d = data(vm, this, false, "getOrInsert")?;
        if let Some(v) = d.get(&h) {
            return Ok(v);
        }
        d.set(h, k, arg(args, 1));
        Ok(arg(args, 1))
    });
    vm.method(p, "getOrInsertComputed", 2, |vm, this, args| {
        let h = vm.hash_key(arg(args, 0));
        let k = if let Value::Num(n) = arg(args, 0) { Value::Num(n + 0.0) } else { arg(args, 0) };
        data(vm, this, false, "getOrInsertComputed")?;
        let f = vm.callback(arg(args, 1))?;
        if let Some(v) = data(vm, this, false, "getOrInsertComputed")?.get(&h) {
            return Ok(v);
        }
        let v = vm.call_with(f, Value::Undefined, [k])?;
        data(vm, this, false, "getOrInsertComputed")?.set(h, k, v);
        Ok(v)
    });
    vm.method(p, "forEach", 1, |vm, this, args| for_each(vm, this, args, false));
    vm.getter(p, "size", |vm, this, _| Ok(Value::Num(data(vm, this, false, "size")?.len() as f64)));
    vm.method(p, "keys", 0, |vm, this, _| iterate(vm, this, IterKind::Keys, false));
    vm.method(p, "values", 0, |vm, this, _| iterate(vm, this, IterKind::Values, false));
    let e = vm.method(p, "entries", 0, |vm, this, _| iterate(vm, this, IterKind::Entries, false));
    vm.put(p, PropKey::Sym(SYM_ITERATOR), Value::Obj(e), WC);
    vm.tag(p, "Map");

    let i = vm.new_proto(P::MapIterator, P::Iterator);
    let n = vm.method(i, "next", 0, |vm, this, _| next(vm, this, false));
    vm.set_intrinsic(P::MapIteratorNext, n);
    vm.tag(i, "Map Iterator");
}

fn for_each(vm: &mut Vm, this: Value, args: &[Value], set: bool) -> Res {
    let mut line = Line::default();
    let cursor = data(vm, this, set, "forEach")?.cursor();
    let f = vm.callback(arg(args, 0))?;
    loop {
        let i = cursor.get();
        let Some(m) = vm.map_data(this, set) else { break };
        let Some(e) = m.entries.get(i).copied() else { break };
        cursor.set(i + 1);
        if let Some((k, v)) = e {
            let mark = vm.mark();
            vm.call_by(&mut line, f, arg(args, 1), [if set { k } else { v }, k, this])?;
            vm.release(mark);
        }
    }
    Ok(Value::Undefined)
}

fn iterate(vm: &mut Vm, this: Value, kind: IterKind, is_set: bool) -> Res {
    let name = match kind {
        IterKind::Keys => "keys",
        IterKind::Values => "values",
        IterKind::Entries => "entries",
    };
    let cursor = data(vm, this, is_set, name)?.cursor();
    let p = if is_set { P::SetIterator } else { P::MapIterator };
    Ok(Value::Obj(vm.new_kind(p, Kind::MapIter { map: this.as_obj(), cursor, kind, is_set })))
}

fn next(vm: &mut Vm, this: Value, set: bool) -> Res {
    let v = iterator_step(vm, this, set)?;
    Ok(vm.iter_result(v.unwrap_or_default(), v.is_none()))
}
/// The next value of an iterator over a map or a set, or nothing at its end.
pub(crate) fn iterator_step(vm: &mut Vm, this: Value, set: bool) -> Res<Option<Value>> {
    let it = match this {
        Value::Obj(o) => match &vm.heap[o].kind {
            Kind::MapIter { map, cursor, kind, is_set } if *is_set == set => Some((o, *map, cursor.clone(), *kind)),
            _ => None,
        },
        _ => None,
    };
    let Some((it, map, cursor, kind)) = it else {
        return vm.incompatible(if set { "Set Iterator.prototype.next" } else { "Map Iterator.prototype.next" }, this).map(Some);
    };
    let Some(m) = map else { return Ok(None) };
    while let Some(e) = vm.map_data(Value::Obj(m), set).and_then(|m| m.entries.get(cursor.get()).copied()) {
        cursor.set(cursor.get() + 1);
        let Some((k, v)) = e else { continue };
        let v = if set { k } else { v };
        let r = match kind {
            IterKind::Keys => k,
            IterKind::Values => v,
            IterKind::Entries => {
                let list = vm.array_for(2);
                let o = &mut vm.heap.objs[list.i()];
                if let (Elems::Dense(l), Kind::Array { len, .. }) = (&mut o.elems, &mut o.kind) {
                    l.extend_from_slice(&[k, v]);
                    *len = 2;
                }
                vm.heap.allocated += 32;
                Value::Obj(list)
            }
        };
        return Ok(Some(r));
    }
    if let Kind::MapIter { map, .. } = &mut vm.heap[it].kind {
        *map = None;
    }
    Ok(None)
}

// ---- Set --------------------------------------------------------------

fn set(vm: &mut Vm) {
    let p = vm.new_proto(P::Set, P::Object);
    let c = vm.class("Set", 0, |vm, _, args| construct(vm, "Set", P::Set, Kind::Set(Box::default()), args, "add", false), P::Set);
    vm.species(c);
    vm.method(p, "add", 1, |vm, this, args| {
        let h = vm.hash_key(arg(args, 0));
        let k = if let Value::Num(n) = arg(args, 0) { Value::Num(n + 0.0) } else { arg(args, 0) };
        data(vm, this, true, "add")?.set(h, k, Value::Undefined);
        vm.heap.allocated += 64;
        Ok(this)
    });
    vm.method(p, "has", 1, |vm, this, args| {
        let h = vm.hash_key(arg(args, 0));
        Ok(data(vm, this, true, "has")?.has(&h).into())
    });
    vm.method(p, "delete", 1, |vm, this, args| {
        let h = vm.hash_key(arg(args, 0));
        Ok(data(vm, this, true, "delete")?.delete(&h).into())
    });
    vm.method(p, "clear", 0, |vm, this, _| {
        data(vm, this, true, "clear")?.clear();
        Ok(Value::Undefined)
    });
    vm.method(p, "forEach", 1, |vm, this, args| for_each(vm, this, args, true));
    vm.getter(p, "size", |vm, this, _| Ok(Value::Num(data(vm, this, true, "size")?.len() as f64)));
    let v = vm.method(p, "values", 0, |vm, this, _| iterate(vm, this, IterKind::Values, true));
    vm.constant(p, "keys", v, WC);
    vm.put(p, PropKey::Sym(SYM_ITERATOR), Value::Obj(v), WC);
    vm.method(p, "entries", 0, |vm, this, _| iterate(vm, this, IterKind::Entries, true));
    vm.tag(p, "Set");
    for (name, f) in [
        ("union", (|vm, this, args| combine(vm, this, args, Op::Union)) as Native),
        ("intersection", |vm, this, args| combine(vm, this, args, Op::Intersection)),
        ("difference", |vm, this, args| combine(vm, this, args, Op::Difference)),
        ("symmetricDifference", |vm, this, args| combine(vm, this, args, Op::Symmetric)),
        ("isSubsetOf", |vm, this, args| combine(vm, this, args, Op::Subset)),
        ("isSupersetOf", |vm, this, args| combine(vm, this, args, Op::Superset)),
        ("isDisjointFrom", |vm, this, args| combine(vm, this, args, Op::Disjoint)),
    ] {
        vm.method(p, name, 1, f);
    }

    let i = vm.new_proto(P::SetIterator, P::Iterator);
    let n = vm.method(i, "next", 0, |vm, this, _| next(vm, this, true));
    vm.set_intrinsic(P::SetIteratorNext, n);
    vm.tag(i, "Set Iterator");
}

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Union,
    Intersection,
    Difference,
    Symmetric,
    Subset,
    Superset,
    Disjoint,
}

/// GetSetRecord (§24.2.1.2): the object with its size, `has` and `keys`.
fn set_record(vm: &mut Vm, v: Value) -> Res<(Value, f64, Value, Value)> {
    if v.as_obj().is_none() {
        let what = vm.describe(v);
        return Err(vm.type_error(format!("{what} is not an object")));
    }
    let n = vm.get_v(v, a::SIZE)?;
    let n = vm.to_number(n)?;
    if n.is_nan() {
        return Err(vm.type_error("The 'size' property must be a number"));
    }
    let n = n.trunc();
    if n < 0.0 {
        return Err(vm.range_error(format!("'{n}' is an invalid size")));
    }
    let has = vm.get_v(v, a::HAS)?;
    let has = vm.callback(has)?;
    let keys = vm.get_v(v, a::KEYS)?;
    let keys = vm.callback(keys)?;
    Ok((v, n, has, keys))
}

fn combine(vm: &mut Vm, this: Value, args: &[Value], op: Op) -> Res {
    data(vm, this, true, "union")?;
    let (other, size, has, keys) = set_record(vm, arg(args, 0))?;
    let ours = |vm: &mut Vm| vm.map_data(this, true).map_or(0, |d| d.len()) as f64;
    let contains = |vm: &mut Vm, v: Value| {
        let r = vm.call(has, other, &[v])?;
        Ok::<bool, Value>(vm.truthy(r))
    };
    if op == Op::Subset && ours(vm) > size || op == Op::Superset && ours(vm) < size {
        return Ok(false.into());
    }
    // Starts with a copy of this set where the result is made from it.
    let mut out = MapData::default();
    if matches!(op, Op::Union | Op::Symmetric | Op::Difference) {
        let entries: Vec<Value> = vm.map_data(this, true).map_or(Vec::new(), |d| d.entries.iter().flatten().map(|e| e.0).collect());
        for k in entries {
            out.set(vm.hash_key(k), k, Value::Undefined);
        }
    }
    let by_ours = match op {
        Op::Subset => true,
        Op::Union | Op::Symmetric | Op::Superset => false,
        _ => ours(vm) <= size,
    };
    if by_ours {
        let Some(d) = vm.map_data(this, true) else { return Ok(Value::Undefined) };
        let cursor = d.cursor();
        while let Some(e) = vm.map_data(this, true).and_then(|d| d.entries.get(cursor.get()).copied()) {
            cursor.set(cursor.get() + 1);
            let Some((k, _)) = e else { continue };
            vm.keep(k);
            let hit = contains(vm, k)?;
            match op {
                Op::Subset if !hit => return Ok(false.into()),
                Op::Disjoint if hit => return Ok(false.into()),
                Op::Intersection if hit => out.set(vm.hash_key(k), k, Value::Undefined),
                Op::Difference if hit => {
                    out.delete(&vm.hash_key(k));
                }
                _ => {}
            }
        }
    } else {
        let iter = vm.call(keys, other, &[])?;
        if iter.as_obj().is_none() {
            let what = vm.describe(iter);
            return Err(vm.type_error(format!("{what} is not an object")));
        }
        let next = vm.get_v(iter, a::NEXT)?;
        let mut it = Iter { iter, next, index: Value::Undefined };
        while let Some(v) = vm.iter_step(&mut it)? {
            vm.keep(v);
            let v = if let Value::Num(n) = v { Value::Num(n + 0.0) } else { v };
            let h = vm.hash_key(v);
            let hit = vm.map_data(this, true).is_some_and(|d| d.has(&h));
            match op {
                Op::Union => {
                    if !out.has(&h) {
                        out.set(h, v, Value::Undefined);
                    }
                }
                Op::Intersection if hit => out.set(h, v, Value::Undefined),
                Op::Difference => {
                    out.delete(&h);
                }
                Op::Symmetric if hit => {
                    out.delete(&h);
                }
                Op::Symmetric => {
                    if !out.has(&h) {
                        out.set(h, v, Value::Undefined);
                    }
                }
                Op::Superset if !hit => {
                    vm.iter_close(&it)?;
                    return Ok(false.into());
                }
                Op::Disjoint if hit => {
                    vm.iter_close(&it)?;
                    return Ok(false.into());
                }
                _ => {}
            }
        }
    }
    if matches!(op, Op::Subset | Op::Superset | Op::Disjoint) {
        return Ok(true.into());
    }
    Ok(Value::Obj(vm.new_kind(P::Set, Kind::Set(Box::new(out)))))
}

// ---- weak collections -------------------------------------------------

/// The key under which weak collections know an object. Symbols, which are
/// never freed, have the top bit set.
fn weak_key(vm: &Vm, v: Value) -> Option<u32> {
    match v {
        Value::Obj(o) => Some(o.0),
        Value::Sym(s) if !vm.heap.syms[s.i()].registered => Some(s.0 | 1 << 31),
        _ => None,
    }
}

fn weak(vm: &mut Vm) {
    let p = vm.new_proto(P::WeakMap, P::Object);
    vm.class(
        "WeakMap",
        0,
        |vm, _, args| construct(vm, "WeakMap", P::WeakMap, Kind::WeakMap(Default::default()), args, "set", true),
        P::WeakMap,
    );
    macro_rules! table {
        ($vm:expr, $this:expr, $kind:ident, $name:expr) => {{
            let t = $this.as_obj().filter(|&o| matches!($vm.heap[o].kind, Kind::$kind(_)));
            let Some(t) = t else { return $vm.incompatible($name, $this) };
            t
        }};
    }
    fn map_entries(vm: &mut Vm, o: ObjId) -> &mut crate::string::FastMap<u32, Value> {
        match &mut vm.heap[o].kind {
            Kind::WeakMap(m) | Kind::WeakSet(m) => m,
            _ => unreachable!("checked by the caller"),
        }
    }
    vm.method(p, "get", 1, |vm, this, args| {
        let t = table!(vm, this, WeakMap, "WeakMap.prototype.get");
        let k = weak_key(vm, arg(args, 0));
        Ok(k.and_then(|k| map_entries(vm, t).get(&k).copied()).unwrap_or_default())
    });
    vm.method(p, "set", 2, |vm, this, args| {
        let t = table!(vm, this, WeakMap, "WeakMap.prototype.set");
        let Some(k) = weak_key(vm, arg(args, 0)) else {
            let what = vm.describe(arg(args, 0));
            return Err(vm.type_error(format!("Invalid value used as weak map key: {what}")));
        };
        map_entries(vm, t).insert(k, arg(args, 1));
        Ok(this)
    });
    vm.method(p, "has", 1, |vm, this, args| {
        let t = table!(vm, this, WeakMap, "WeakMap.prototype.has");
        let k = weak_key(vm, arg(args, 0));
        Ok(k.is_some_and(|k| map_entries(vm, t).contains_key(&k)).into())
    });
    vm.method(p, "delete", 1, |vm, this, args| {
        let t = table!(vm, this, WeakMap, "WeakMap.prototype.delete");
        let k = weak_key(vm, arg(args, 0));
        Ok(k.is_some_and(|k| map_entries(vm, t).remove(&k).is_some()).into())
    });
    vm.method(p, "getOrInsert", 2, |vm, this, args| {
        let t = table!(vm, this, WeakMap, "WeakMap.prototype.getOrInsert");
        let Some(k) = weak_key(vm, arg(args, 0)) else { return Err(vm.type_error("Invalid value used as weak map key")) };
        Ok(*map_entries(vm, t).entry(k).or_insert(arg(args, 1)))
    });
    vm.method(p, "getOrInsertComputed", 2, |vm, this, args| {
        let t = table!(vm, this, WeakMap, "WeakMap.prototype.getOrInsertComputed");
        let Some(k) = weak_key(vm, arg(args, 0)) else { return Err(vm.type_error("Invalid value used as weak map key")) };
        let f = vm.callback(arg(args, 1))?;
        if let Some(&v) = map_entries(vm, t).get(&k) {
            return Ok(v);
        }
        let v = vm.call_with(f, Value::Undefined, [arg(args, 0)])?;
        map_entries(vm, t).insert(k, v);
        Ok(v)
    });
    vm.tag(p, "WeakMap");

    let p = vm.new_proto(P::WeakSet, P::Object);
    vm.class(
        "WeakSet",
        0,
        |vm, _, args| construct(vm, "WeakSet", P::WeakSet, Kind::WeakSet(Default::default()), args, "add", false),
        P::WeakSet,
    );
    vm.method(p, "add", 1, |vm, this, args| {
        let t = table!(vm, this, WeakSet, "WeakSet.prototype.add");
        let Some(k) = weak_key(vm, arg(args, 0)) else {
            let what = vm.describe(arg(args, 0));
            return Err(vm.type_error(format!("Invalid value used in weak set: {what}")));
        };
        map_entries(vm, t).insert(k, Value::Undefined);
        Ok(this)
    });
    vm.method(p, "has", 1, |vm, this, args| {
        let t = table!(vm, this, WeakSet, "WeakSet.prototype.has");
        let k = weak_key(vm, arg(args, 0));
        Ok(k.is_some_and(|k| map_entries(vm, t).contains_key(&k)).into())
    });
    vm.method(p, "delete", 1, |vm, this, args| {
        let t = table!(vm, this, WeakSet, "WeakSet.prototype.delete");
        let k = weak_key(vm, arg(args, 0));
        Ok(k.is_some_and(|k| map_entries(vm, t).remove(&k).is_some()).into())
    });
    vm.tag(p, "WeakSet");

    let p = vm.new_proto(P::WeakRef, P::Object);
    vm.class(
        "WeakRef",
        1,
        |vm, _, args| {
            let Value::Obj(t) = vm.new_target else { return Err(vm.type_error("Constructor WeakRef requires 'new'")) };
            if weak_key(vm, arg(args, 0)).is_none() {
                return Err(vm.type_error("WeakRef: target must be an object"));
            }
            vm.create_from(t, P::WeakRef, Kind::WeakRef(Some(arg(args, 0)))).map(Value::Obj)
        },
        P::WeakRef,
    );
    vm.method(p, "deref", 0, |vm, this, _| {
        let t = table!(vm, this, WeakRef, "WeakRef.prototype.deref");
        match vm.heap[t].kind {
            Kind::WeakRef(v) => Ok(v.unwrap_or_default()),
            _ => Ok(Value::Undefined),
        }
    });
    vm.tag(p, "WeakRef");

    let p = vm.new_proto(P::FinalizationRegistry, P::Object);
    vm.class(
        "FinalizationRegistry",
        1,
        |vm, _, args| {
            let Value::Obj(t) = vm.new_target else {
                return Err(vm.type_error("Constructor FinalizationRegistry requires 'new'"));
            };
            if !vm.is_callable(arg(args, 0)) {
                return Err(vm.type_error("FinalizationRegistry: cleanup must be callable"));
            }
            let k = Kind::FinalizationRegistry { callback: arg(args, 0), cells: Default::default() };
            vm.create_from(t, P::FinalizationRegistry, k).map(Value::Obj)
        },
        P::FinalizationRegistry,
    );
    vm.method(p, "register", 2, |vm, this, args| {
        let is = matches!(this, Value::Obj(o) if matches!(vm.heap[o].kind, Kind::FinalizationRegistry { .. }));
        if !is {
            return vm.incompatible("FinalizationRegistry.prototype.register", this);
        }
        let (target, held, token) = (arg(args, 0), arg(args, 1), arg(args, 2));
        if weak_key(vm, target).is_none() {
            return Err(vm.type_error("FinalizationRegistry.prototype.register: invalid target"));
        }
        if vm.same_value(target, held) {
            return Err(vm.type_error("FinalizationRegistry.prototype.register: target and holdings must not be same"));
        }
        if weak_key(vm, token).is_none() && !token.is_undefined() {
            let what = vm.describe(token);
            return Err(vm.type_error(format!("Invalid unregisterToken ('{what}')")));
        }
        if let Value::Obj(o) = this {
            if let Kind::FinalizationRegistry { cells, .. } = &mut vm.heap[o].kind {
                cells.push((target, held, token));
            }
        }
        Ok(Value::Undefined)
    });
    vm.method(p, "unregister", 1, |vm, this, args| {
        let is = matches!(this, Value::Obj(o) if matches!(vm.heap[o].kind, Kind::FinalizationRegistry { .. }));
        if !is {
            return vm.incompatible("FinalizationRegistry.prototype.unregister", this);
        }
        let Some(k) = weak_key(vm, arg(args, 0)) else {
            let what = vm.describe(arg(args, 0));
            return Err(vm.type_error(format!("Invalid unregisterToken ('{what}')")));
        };
        let mut found = false;
        if let Value::Obj(o) = this {
            if let Kind::FinalizationRegistry { cells, .. } = &mut vm.heap[o].kind {
                let n = cells.len();
                cells.retain(|c| match c.2 {
                    Value::Obj(x) => x.0 != k,
                    Value::Sym(s) => s.0 | 1 << 31 != k,
                    _ => true,
                });
                found = cells.len() != n;
            }
        }
        Ok(found.into())
    });
    vm.tag(p, "FinalizationRegistry");
}
