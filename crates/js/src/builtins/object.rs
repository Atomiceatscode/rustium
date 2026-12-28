//! `Object`, `Reflect` and `Proxy`.

use crate::atoms as a;
use crate::heap::*;
use crate::object::Desc;
use crate::vm::*;

pub fn install(vm: &mut Vm) {
    let p = vm.p(P::Object);
    let c = vm.class("Object", 1, object, P::Object);
    for (name, n, f) in [
        ("assign", 2, assign as Native),
        ("create", 2, create),
        ("defineProperties", 2, define_properties),
        ("defineProperty", 3, define_property),
        ("entries", 1, |vm, _, args| list(vm, arg(args, 0), IterKind::Entries)),
        ("freeze", 1, |vm, _, args| set_integrity(vm, arg(args, 0), true)),
        ("fromEntries", 1, from_entries),
        ("getOwnPropertyDescriptor", 2, own_descriptor),
        ("getOwnPropertyDescriptors", 1, own_descriptors),
        ("getOwnPropertyNames", 1, |vm, _, args| own_names(vm, arg(args, 0), false)),
        ("getOwnPropertySymbols", 1, |vm, _, args| own_names(vm, arg(args, 0), true)),
        ("getPrototypeOf", 1, get_prototype_of),
        ("groupBy", 2, group_by),
        ("hasOwn", 2, |vm, _, args| {
            let o = vm.to_object(arg(args, 0))?;
            let k = vm.to_key(arg(args, 1))?;
            Ok(vm.get_own(o, k)?.is_some().into())
        }),
        ("is", 2, |vm, _, args| Ok(vm.same_value(arg(args, 0), arg(args, 1)).into())),
        ("isExtensible", 1, |vm, _, args| match arg(args, 0) {
            Value::Obj(o) => Ok(vm.is_extensible(o)?.into()),
            _ => Ok(false.into()),
        }),
        ("isFrozen", 1, |vm, _, args| test_integrity(vm, arg(args, 0), true)),
        ("isSealed", 1, |vm, _, args| test_integrity(vm, arg(args, 0), false)),
        ("keys", 1, |vm, _, args| list(vm, arg(args, 0), IterKind::Keys)),
        ("preventExtensions", 1, |vm, _, args| {
            if let Value::Obj(o) = arg(args, 0) {
                if !vm.prevent_extensions(o)? {
                    return Err(vm.type_error("Cannot prevent extensions"));
                }
            }
            Ok(arg(args, 0))
        }),
        ("seal", 1, |vm, _, args| set_integrity(vm, arg(args, 0), false)),
        ("setPrototypeOf", 2, set_prototype_of),
        ("values", 1, |vm, _, args| list(vm, arg(args, 0), IterKind::Values)),
    ] {
        vm.method(c, name, n, f);
    }
    for (name, n, f) in [
        ("hasOwnProperty", 1, has_own as Native),
        ("isPrototypeOf", 1, is_prototype_of),
        ("propertyIsEnumerable", 1, is_enumerable),
        ("toLocaleString", 0, |vm, this, _| vm.invoke(this, a::TO_STRING, &[])),
        ("valueOf", 0, |vm, this, _| vm.to_object(this).map(Value::Obj)),
        ("__defineGetter__", 2, |vm, this, args| define_accessor(vm, this, args, false)),
        ("__defineSetter__", 2, |vm, this, args| define_accessor(vm, this, args, true)),
        ("__lookupGetter__", 1, |vm, this, args| lookup_accessor(vm, this, args, false)),
        ("__lookupSetter__", 1, |vm, this, args| lookup_accessor(vm, this, args, true)),
    ] {
        vm.method(p, name, n, f);
    }
    let f = vm.method(p, "toString", 0, to_string);
    vm.set_intrinsic(P::ObjectToString, f);
    let get = vm.new_native("get __proto__", 0, |vm, this, _| {
        let o = vm.to_object(this)?;
        Ok(vm.get_proto(o)?.into())
    });
    let set = vm.new_native("set __proto__", 1, |vm, this, args| {
        if this.is_nullish() {
            return Err(vm.type_error("Object.prototype.__proto__ called on null or undefined"));
        }
        if let (Value::Obj(o), v @ (Value::Obj(_) | Value::Null)) = (this, arg(args, 0)) {
            if !vm.set_proto(o, v.as_obj())? {
                return Err(proto_error(vm, o, v));
            }
        }
        Ok(Value::Undefined)
    });
    let v = vm.accessor(Value::Obj(get), Value::Obj(set));
    vm.put(p, a::PROTO.into(), v, C | ACCESSOR);
    reflect(vm);
    proxy(vm);
}

fn proto_error(vm: &mut Vm, o: ObjId, p: Value) -> Value {
    let what = vm.describe_object(o);
    if vm.heap[o].closed & LOCKED != 0 {
        return vm.type_error(format!("Immutable prototype object '{what}' cannot have their prototype set"));
    }
    if vm.heap[o].extensible && vm.immutable_proto != Some(o) {
        if p.as_obj().is_some() {
            return vm.type_error("Cyclic __proto__ value");
        }
    }
    if vm.immutable_proto == Some(o) {
        return vm.type_error("Immutable prototype object 'Object.prototype' cannot have their prototype set");
    }
    vm.type_error(format!("{what} is not extensible"))
}

fn object(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    if let Value::Obj(t) = vm.new_target {
        if t != vm.callee {
            return vm.create_from(t, P::Object, Kind::Ordinary).map(Value::Obj);
        }
    }
    match arg(args, 0) {
        Value::Undefined | Value::Null => Ok(Value::Obj(vm.new_object())),
        v => vm.to_object(v).map(Value::Obj),
    }
}

fn assign(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let to = vm.to_object(arg(args, 0))?;
    for &s in args.iter().skip(1) {
        if s.is_nullish() {
            continue;
        }
        let from = vm.to_object(s)?;
        if vm.take_all(to, from, true) || vm.assign_simply(to, from) {
            continue;
        }
        for k in vm.own_keys(from)? {
            if vm.get_own(from, k)?.is_some_and(|p| p.attrs & E != 0) {
                let v = vm.get(from, k)?;
                vm.set(to, k, v)?;
            }
        }
    }
    Ok(Value::Obj(to))
}

fn create(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let p = match arg(args, 0) {
        Value::Obj(p) => Some(p),
        Value::Null => None,
        v => {
            let what = vm.describe(v);
            return Err(vm.type_error(format!("Object prototype may only be an Object or null: {what}")));
        }
    };
    let o = vm.new_with(p, Kind::Ordinary);
    if !arg(args, 1).is_undefined() {
        define_all(vm, o, arg(args, 1))?;
    }
    Ok(Value::Obj(o))
}

fn define_all(vm: &mut Vm, o: ObjId, props: Value) -> Res<()> {
    let props = vm.to_object(props)?;
    let mut all = Vec::new();
    for k in vm.own_keys(props)? {
        if vm.get_own(props, k)?.is_some_and(|p| p.attrs & E != 0) {
            let v = vm.get(props, k)?;
            all.push((k, vm.to_descriptor(v)?));
        }
    }
    for (k, d) in all {
        vm.define_or_throw(o, k, d)?;
    }
    Ok(())
}

fn define_properties(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let Value::Obj(o) = arg(args, 0) else {
        return Err(vm.type_error("Object.defineProperties called on non-object"));
    };
    define_all(vm, o, arg(args, 1))?;
    Ok(Value::Obj(o))
}

fn define_property(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let Value::Obj(o) = arg(args, 0) else {
        return Err(vm.type_error("Object.defineProperty called on non-object"));
    };
    let k = vm.to_key(arg(args, 1))?;
    let d = vm.to_descriptor(arg(args, 2))?;
    vm.define_or_throw(o, k, d)?;
    Ok(Value::Obj(o))
}

impl Vm {
    /// Assigns the properties of one simple object to another, if nothing else
    /// can happen on the way.
    fn assign_simply(&mut self, to: ObjId, from: ObjId) -> bool {
        let target = &self.heap.objs[to.i()];
        if to == from || !matches!(target.kind, Kind::Ordinary) || !target.extensible || target.is_proto || !self.is_record(from) {
            return false;
        }
        let shape = self.heap.objs[from.i()].shape;
        let n = self.heap.shapes.get(shape).len as usize;
        for i in 0..n {
            let (k, _) = self.heap.shapes.key_at(shape, i);
            let simple = match self.heap.shapes.find(self.heap.objs[to.i()].shape, k) {
                Some((_, attrs)) => attrs & (W | ACCESSOR) == W,
                None => self.can_add(to, k),
            };
            if !simple {
                return false;
            }
        }
        for i in 0..n {
            let ((k, _), v) = (self.heap.shapes.key_at(shape, i), self.heap.objs[from.i()].slots[i]);
            match self.heap.shapes.find(self.heap.objs[to.i()].shape, k) {
                Some((slot, _)) => self.heap.touch(to).slots[slot] = v,
                None => self.put(to, k, v, WEC),
            }
        }
        true
    }

    /// The names of all properties of a simple object.
    fn record_keys(&mut self, o: ObjId) -> Vec<Value> {
        let shape = self.heap.objs[o.i()].shape;
        let n = self.heap.shapes.get(shape).len as usize;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let (k, _) = self.heap.shapes.key_at(shape, i);
            out.push(self.key_value(k));
        }
        out
    }

    /// Enumerable own string keys, values or both.
    pub fn enumerable_own(&mut self, o: ObjId, kind: IterKind) -> Res<Vec<Value>> {
        if self.is_record(o) {
            if matches!(kind, IterKind::Values) {
                return Ok(self.heap.objs[o.i()].slots.clone());
            }
            let mut out = self.record_keys(o);
            if matches!(kind, IterKind::Entries) {
                for (i, k) in out.iter_mut().enumerate() {
                    let v = self.heap.objs[o.i()].slots[i];
                    *k = Value::Obj(self.new_array(vec![*k, v]));
                }
            }
            return Ok(out);
        }
        if let Some(all) = self.plain_props(o) {
            let mut out = Vec::with_capacity(all.len());
            for (k, v) in all {
                out.push(match kind {
                    IterKind::Keys => self.key_value(k),
                    IterKind::Values => v,
                    IterKind::Entries => {
                        let k = self.key_value(k);
                        Value::Obj(self.new_array(vec![k, v]))
                    }
                });
            }
            return Ok(out);
        }
        let mut out = Vec::new();
        for k in self.own_keys(o)? {
            if matches!(k, PropKey::Sym(_)) {
                continue;
            }
            let Some(p) = self.get_own(o, k)? else { continue };
            if p.attrs & E == 0 {
                continue;
            }
            let v = match kind {
                IterKind::Keys => self.key_value(k),
                IterKind::Values => self.get(o, k)?,
                IterKind::Entries => {
                    let v = self.get(o, k)?;
                    let k = self.key_value(k);
                    Value::Obj(self.new_array(vec![k, v]))
                }
            };
            out.push(v);
        }
        Ok(out)
    }

    /// Reads the two elements of an entry such as `new Map` takes.
    pub fn entry(&mut self, v: Value) -> Res<(Value, Value)> {
        let Value::Obj(o) = v else {
            let what = self.describe(v);
            return Err(self.type_error(format!("Iterator value {what} is not an entry object")));
        };
        Ok((self.get(o, PropKey::Index(0))?, self.get(o, PropKey::Index(1))?))
    }
}

fn list(vm: &mut Vm, v: Value, kind: IterKind) -> Res {
    let o = vm.to_object(v)?;
    let l = vm.enumerable_own(o, kind)?;
    Ok(Value::Obj(vm.new_array(l)))
}

fn from_entries(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    if arg(args, 0).is_nullish() {
        let what = vm.describe(arg(args, 0));
        return Err(vm.type_error(format!("{what} is not iterable")));
    }
    let o = vm.new_object();
    let mut it = vm.iter_open(arg(args, 0))?;
    while let Some(v) = vm.iter_step(&mut it)? {
        let r = vm.entry(v).and_then(|(k, v)| {
            let k = vm.to_key(k)?;
            vm.create(o, k, v)
        });
        if let Err(e) = r {
            return Err(vm.iter_abort(&it, e));
        }
    }
    Ok(Value::Obj(o))
}

fn own_descriptor(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let o = vm.to_object(arg(args, 0))?;
    let k = vm.to_key(arg(args, 1))?;
    Ok(match vm.get_own(o, k)? {
        Some(p) => vm.from_prop(&p),
        None => Value::Undefined,
    })
}

fn own_descriptors(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let o = vm.to_object(arg(args, 0))?;
    let out = vm.new_object();
    for k in vm.own_keys(o)? {
        if let Some(p) = vm.get_own(o, k)? {
            let d = vm.from_prop(&p);
            vm.create(out, k, d)?;
        }
    }
    Ok(Value::Obj(out))
}

fn own_names(vm: &mut Vm, v: Value, symbols: bool) -> Res {
    let o = vm.to_object(v)?;
    if vm.is_record(o) {
        let list = if symbols { Vec::new() } else { vm.record_keys(o) };
        return Ok(Value::Obj(vm.new_array(list)));
    }
    let keys = vm.own_keys(o)?;
    let list = keys.into_iter().filter(|k| matches!(k, PropKey::Sym(_)) == symbols).map(|k| vm.key_value(k)).collect();
    Ok(Value::Obj(vm.new_array(list)))
}

fn get_prototype_of(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let o = vm.to_object(arg(args, 0))?;
    Ok(vm.get_proto(o)?.into())
}

fn set_prototype_of(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let (o, p) = (arg(args, 0), arg(args, 1));
    if o.is_nullish() {
        return Err(vm.type_error("Object.setPrototypeOf called on null or undefined"));
    }
    if p.as_obj().is_none() && !matches!(p, Value::Null) {
        let what = vm.describe(p);
        return Err(vm.type_error(format!("Object prototype may only be an Object or null: {what}")));
    }
    if let Value::Obj(x) = o {
        if !vm.set_proto(x, p.as_obj())? {
            return Err(proto_error(vm, x, p));
        }
    }
    Ok(o)
}

fn group_by(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let groups = vm.group(arg(args, 0), arg(args, 1), true)?;
    let o = vm.new_with(None, Kind::Ordinary);
    for (k, items) in groups {
        let k = vm.to_key(k)?;
        let items = Value::Obj(vm.new_array(items));
        vm.create(o, k, items)?;
    }
    Ok(Value::Obj(o))
}

impl Vm {
    /// GroupBy (§7.3.36), with groups in order of appearance.
    pub fn group(&mut self, items: Value, f: Value, as_keys: bool) -> Res<Vec<(Value, Vec<Value>)>> {
        if items.is_nullish() {
            let what = self.describe(items);
            return Err(self.type_error(format!("{what} is not iterable")));
        }
        if !self.is_callable(f) {
            let what = self.describe(f);
            return Err(self.type_error(format!("{what} is not a function")));
        }
        let mut out: Vec<(Value, Vec<Value>)> = Vec::new();
        let mut index = crate::string::FastMap::default();
        let mut it = self.iter_open(items)?;
        let mut n = 0.0;
        while let Some(v) = self.iter_step(&mut it)? {
            self.keep(v);
            let k = self.call_with(f, Value::Undefined, [v, Value::Num(n)]).and_then(|k| {
                if as_keys {
                    let k = self.to_key(k)?;
                    Ok(self.key_value(k))
                } else {
                    Ok(if let Value::Num(n) = k { Value::Num(n + 0.0) } else { k })
                }
            });
            let k = match k {
                Ok(k) => k,
                Err(e) => return Err(self.iter_abort(&it, e)),
            };
            self.keep(k);
            let i = *index.entry(self.hash_key(k)).or_insert(out.len());
            if i == out.len() {
                out.push((k, Vec::new()));
            }
            out[i].1.push(v);
            n += 1.0;
        }
        Ok(out)
    }
}

impl Vm {
    pub fn freeze(&mut self, o: ObjId) -> Res {
        set_integrity(self, Value::Obj(o), true)
    }
}

/// Whether an object keeps all its properties in its slots and elements.
fn is_common(vm: &Vm, o: ObjId) -> bool {
    matches!(vm.heap[o].kind, Kind::Ordinary | Kind::Array { .. } | Kind::Closure(_) | Kind::Native(_))
}

fn set_integrity(vm: &mut Vm, v: Value, freeze: bool) -> Res {
    let Value::Obj(o) = v else { return Ok(v) };
    let what = if freeze { "Cannot freeze" } else { "Cannot seal" };
    if let Kind::TypedArray(_) = vm.heap[o].kind {
        if freeze && vm.typed_len(o) > 0 && !vm.is_immutable(o) {
            return Err(vm.type_error("Cannot freeze array buffer views with elements"));
        }
    }
    if is_common(vm, o) && vm.heap[o].closed & LOCKED == 0 {
        vm.close(o, if freeze { Closing::Freeze } else { Closing::Seal });
        let obj = vm.heap.touch(o);
        match &mut obj.elems {
            Elems::Dense(v) if v.is_empty() => {}
            Elems::Dense(v) if freeze => obj.elems = Elems::Frozen(std::mem::take(v)),
            Elems::Frozen(_) => {}
            _ => {
                for e in obj.make_sparse().values_mut() {
                    e.1 &= if freeze && e.1 & ACCESSOR == 0 { !(W | C) } else { !C };
                }
            }
        }
        if let (Kind::Array { fixed, .. }, true) = (&mut obj.kind, freeze) {
            *fixed = true;
        }
        return Ok(v);
    }
    if !vm.prevent_extensions(o)? {
        return Err(vm.type_error(what));
    }
    for k in vm.own_keys(o)? {
        let mut has = C;
        if freeze {
            let Some(p) = vm.get_own(o, k)? else { continue };
            if !p.is_accessor() {
                has |= W;
            }
        }
        vm.define_or_throw(o, k, Desc { has, ..Desc::default() })?;
    }
    Ok(v)
}

fn test_integrity(vm: &mut Vm, v: Value, frozen: bool) -> Res {
    let Value::Obj(o) = v else { return Ok(true.into()) };
    if vm.is_extensible(o)? {
        return Ok(false.into());
    }
    if is_common(vm, o) {
        let obj = &vm.heap[o];
        let open = |attrs: Attrs| attrs & C != 0 || frozen && attrs & (ACCESSOR | W) == W;
        let elems = match &obj.elems {
            Elems::Dense(v) => v.iter().any(|v| !v.is_empty()),
            Elems::Frozen(_) => false,
            Elems::Sparse(m) => m.values().any(|e| open(e.1)),
        };
        let length = frozen && matches!(obj.kind, Kind::Array { fixed: false, .. });
        let private = |k| matches!(k, PropKey::Sym(s) if vm.heap.syms[s.i()].private);
        return Ok((!elems && !length && !vm.heap.shapes.any(obj.shape, |k, attrs| open(attrs) && !private(k))).into());
    }
    for k in vm.own_keys(o)? {
        if let Some(p) = vm.get_own(o, k)? {
            if p.attrs & C != 0 || frozen && !p.is_accessor() && p.attrs & W != 0 {
                return Ok(false.into());
            }
        }
    }
    Ok(true.into())
}

fn has_own(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let k = vm.to_key(arg(args, 0))?;
    let o = vm.to_object(this)?;
    Ok(vm.get_own(o, k)?.is_some().into())
}

fn is_prototype_of(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let Value::Obj(mut v) = arg(args, 0) else { return Ok(false.into()) };
    let o = vm.to_object(this)?;
    while let Some(p) = vm.get_proto(v)? {
        if p == o {
            return Ok(true.into());
        }
        v = p;
    }
    Ok(false.into())
}

fn is_enumerable(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let k = vm.to_key(arg(args, 0))?;
    let o = vm.to_object(this)?;
    Ok(vm.get_own(o, k)?.is_some_and(|p| p.attrs & E != 0).into())
}

fn to_string(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    if this.is_nullish() {
        let s = if matches!(this, Value::Null) { "[object Null]" } else { "[object Undefined]" };
        return Ok(vm.new_str(s));
    }
    let o = vm.to_object(this)?;
    let name = if vm.is_array(Value::Obj(o))? {
        "Array"
    } else {
        match &vm.heap[o].kind {
            Kind::Arguments { .. } => "Arguments",
            Kind::Error(_) => "Error",
            Kind::Boolean(_) => "Boolean",
            Kind::Number(_) => "Number",
            Kind::String(_) => "String",
            Kind::Date(_) => "Date",
            Kind::RegExp { .. } => "RegExp",
            _ if vm.heap[o].is_callable() => "Function",
            _ => "Object",
        }
    };
    let tag = vm.get(o, PropKey::Sym(SYM_TO_STRING_TAG))?;
    let common = match name {
        "Object" => a::OBJECT_TAG,
        "Array" => a::ARRAY_TAG,
        "Function" => a::FUNCTION_TAG,
        _ => a::EMPTY,
    };
    if common != a::EMPTY && !matches!(tag, Value::Str(_)) {
        return Ok(vm.atom_value(common));
    }
    if let Value::Str(s) = tag {
        let s = vm.heap.str(s);
        return Ok(vm.new_str(format!("[object {s}]")));
    }
    Ok(vm.new_str(format!("[object {name}]")))
}

fn define_accessor(vm: &mut Vm, this: Value, args: &[Value], setter: bool) -> Res {
    let o = vm.to_object(this)?;
    let f = arg(args, 1);
    if !vm.is_callable(f) {
        let name = if setter { "__defineSetter__" } else { "__defineGetter__" };
        return Err(vm.type_error(format!("Object.prototype.{name}: Expecting function")));
    }
    let k = vm.to_key(arg(args, 0))?;
    let (get, set) = if setter { (None, Some(f)) } else { (Some(f), None) };
    vm.define_or_throw(o, k, Desc { get, set, attrs: E | C, has: E | C, value: None })?;
    Ok(Value::Undefined)
}

fn lookup_accessor(vm: &mut Vm, this: Value, args: &[Value], setter: bool) -> Res {
    let mut o = Some(vm.to_object(this)?);
    let k = vm.to_key(arg(args, 0))?;
    while let Some(x) = o {
        if let Some(p) = vm.get_own(x, k)? {
            if !p.is_accessor() {
                return Ok(Value::Undefined);
            }
            let (get, set) = vm.accessor_parts(p.value);
            return Ok(if setter { set } else { get });
        }
        o = vm.get_proto(x)?;
    }
    Ok(Value::Undefined)
}

// ---- Reflect ----------------------------------------------------------

fn reflect(vm: &mut Vm) {
    let r = vm.new_object();
    fn target(vm: &mut Vm, args: &[Value], name: &str) -> Res<ObjId> {
        match arg(args, 0) {
            Value::Obj(o) => Ok(o),
            _ => Err(vm.type_error(format!("Reflect.{name} called on non-object"))),
        }
    }
    for (name, n, f) in [
        ("apply", 3, (|vm, _, args| {
            if !vm.is_callable(arg(args, 0)) {
                let what = vm.describe(arg(args, 0));
                return Err(vm.type_error(format!("Function.prototype.apply was called on {what}, which is not a function")));
            }
            let list = vm.array_like(arg(args, 2))?;
            vm.call(arg(args, 0), arg(args, 1), &list)
        }) as Native),
        ("construct", 2, |vm, _, args| {
            let nt = if args.len() > 2 { args[2] } else { arg(args, 0) };
            for f in [arg(args, 0), nt] {
                if !vm.is_constructor(f) {
                    let what = vm.describe(f);
                    return Err(vm.type_error(format!("{what} is not a constructor")));
                }
            }
            let list = vm.array_like(arg(args, 1))?;
            match (args[0], nt) {
                (Value::Obj(f), Value::Obj(nt)) => vm.construct(f, &list, nt).map(Value::Obj),
                _ => Ok(Value::Undefined),
            }
        }),
        ("defineProperty", 3, |vm, _, args| {
            let o = target(vm, args, "defineProperty")?;
            let k = vm.to_key(arg(args, 1))?;
            let d = vm.to_descriptor(arg(args, 2))?;
            Ok(vm.define(o, k, d)?.into())
        }),
        ("deleteProperty", 2, |vm, _, args| {
            let o = target(vm, args, "deleteProperty")?;
            let k = vm.to_key(arg(args, 1))?;
            Ok(vm.delete(o, k)?.into())
        }),
        ("get", 2, |vm, _, args| {
            let o = target(vm, args, "get")?;
            let k = vm.to_key(arg(args, 1))?;
            vm.get_with(o, k, if args.len() > 2 { args[2] } else { args[0] })
        }),
        ("getOwnPropertyDescriptor", 2, |vm, this, args| {
            target(vm, args, "getOwnPropertyDescriptor")?;
            own_descriptor(vm, this, args)
        }),
        ("getPrototypeOf", 1, |vm, _, args| {
            let o = target(vm, args, "getPrototypeOf")?;
            Ok(vm.get_proto(o)?.into())
        }),
        ("has", 2, |vm, _, args| {
            let o = target(vm, args, "has")?;
            let k = vm.to_key(arg(args, 1))?;
            Ok(vm.has_property(o, k)?.into())
        }),
        ("isExtensible", 1, |vm, _, args| {
            let o = target(vm, args, "isExtensible")?;
            Ok(vm.is_extensible(o)?.into())
        }),
        ("ownKeys", 1, |vm, _, args| {
            let o = target(vm, args, "ownKeys")?;
            let keys = vm.own_keys(o)?;
            let keys = keys.into_iter().map(|k| vm.key_value(k)).collect();
            Ok(Value::Obj(vm.new_array(keys)))
        }),
        ("preventExtensions", 1, |vm, _, args| {
            let o = target(vm, args, "preventExtensions")?;
            Ok(vm.prevent_extensions(o)?.into())
        }),
        ("set", 3, |vm, _, args| {
            let o = target(vm, args, "set")?;
            let k = vm.to_key(arg(args, 1))?;
            Ok(vm.set_with(o, k, arg(args, 2), if args.len() > 3 { args[3] } else { args[0] })?.into())
        }),
        ("setPrototypeOf", 2, |vm, _, args| {
            let o = target(vm, args, "setPrototypeOf")?;
            match arg(args, 1) {
                p @ (Value::Obj(_) | Value::Null) => Ok(vm.set_proto(o, p.as_obj())?.into()),
                v => {
                    let what = vm.describe(v);
                    Err(vm.type_error(format!("Object prototype may only be an Object or null: {what}")))
                }
            }
        }),
    ] {
        vm.method(r, name, n, f);
    }
    vm.tag(r, "Reflect");
    let g = vm.global;
    vm.constant(g, "Reflect", r, WC);
}

// ---- Proxy ------------------------------------------------------------

fn new_proxy(vm: &mut Vm, args: &[Value]) -> Res<ObjId> {
    let (Value::Obj(t), Value::Obj(h)) = (arg(args, 0), arg(args, 1)) else {
        return Err(vm.type_error("Cannot create proxy with a non-object as target or handler"));
    };
    let (callable, constructor) = (vm.heap[t].is_callable(), vm.is_constructor(args[0]));
    Ok(vm.new_with(None, Kind::Proxy { target: Some(t), handler: Some(h), callable, constructor }))
}

fn proxy(vm: &mut Vm) {
    let c = vm.new_native_with(
        "Proxy",
        2,
        |vm, _, args| {
            if vm.new_target.is_undefined() {
                return Err(vm.type_error("Constructor Proxy requires 'new'"));
            }
            new_proxy(vm, args).map(Value::Obj)
        },
        Vec::new(),
        true,
    );
    let g = vm.global;
    vm.constant(g, "Proxy", c, WC);
    vm.method(c, "revocable", 2, |vm, _, args| {
        let p = Value::Obj(new_proxy(vm, args)?);
        let revoke = vm.new_native_with(
            "",
            0,
            |vm, _, _| {
                if let Value::Obj(p) = vm.captured(0) {
                    if let Kind::Proxy { target, handler, .. } = &mut vm.heap[p].kind {
                        (*target, *handler) = (None, None);
                    }
                }
                let f = vm.callee;
                vm.set_captured(f, 0, Value::Undefined);
                Ok(Value::Undefined)
            },
            vec![p],
            false,
        );
        let o = vm.new_object();
        vm.put_data(o, a::PROXY, p);
        vm.put_data(o, a::REVOKE, revoke);
        Ok(Value::Obj(o))
    });
}
