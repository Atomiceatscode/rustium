//! `Function` and the constructors of generators and async functions.

use crate::atoms as a;
use crate::heap::*;
use crate::object::Desc;
use crate::vm::*;

pub fn install(vm: &mut Vm) {
    let p = vm.p(P::Function);
    // The prototype is itself a function, which does nothing.
    vm.heap[p].kind = Kind::Native(Box::new(NativeFn { arith: 0, takes: 0, short: 0, realm: vm.realm, f: |_, _, _| Ok(Value::Undefined), constructor: false, guard: 0, required: 0, owner: "", data: vec![] }));
    let empty = vm.atom_value(a::EMPTY);
    vm.put(p, a::LENGTH.into(), Value::Num(0.0), C);
    vm.put(p, a::NAME.into(), empty, C);
    let ctor = vm.class("Function", 1, |vm, _, args| make(vm, args, "function", P::Function), P::Function);
    vm.method(p, "apply", 2, apply);
    vm.method(p, "bind", 1, bind);
    vm.method(p, "call", 1, call);
    vm.method(p, "toString", 0, to_string);
    let f = vm.symbol_method(p, SYM_HAS_INSTANCE, 1, |vm, this, args| Ok(vm.ordinary_instance_of(arg(args, 0), this)?.into()));
    vm.put(p, PropKey::Sym(SYM_HAS_INSTANCE), Value::Obj(f), 0);
    vm.set_intrinsic(P::FunctionHasInstance, f);

    let thrower = vm.new_native("", 0, |vm, this, _| {
        // Old code asks its own functions; there is nothing to tell.
        if matches!(this, Value::Obj(o) if matches!(&vm.heap[o].kind, Kind::Closure(c) if c.code.as_ref().is_some_and(|c| !c.strict))) {
            return Ok(Value::Null);
        }
        Err(vm.type_error("'caller', 'callee', and 'arguments' properties may not be accessed on strict mode functions or the arguments objects for calls to them"))
    });
    vm.put(thrower, a::LENGTH.into(), Value::Num(0.0), 0);
    vm.put(thrower, a::NAME.into(), empty, 0);
    vm.heap[thrower].extensible = false;
    vm.set_intrinsic(P::ThrowTypeError, thrower);
    if let Value::Obj(o) = vm.accessor(thrower.into(), thrower.into()) {
        vm.set_intrinsic(P::StrictCallee, o);
    }
    let t = vm.accessor(Value::Obj(thrower), Value::Obj(thrower));
    vm.put(p, a::CALLER.into(), t, C | ACCESSOR);
    vm.put(p, a::ARGUMENTS.into(), t, C | ACCESSOR);

    for (kind, name, prefix, f) in [
        (P::AsyncFunction, "AsyncFunction", 0, (|vm, _, args| make(vm, args, "async function", P::AsyncFunction)) as Native),
        (P::GeneratorFunction, "GeneratorFunction", 1, |vm, _, args| make(vm, args, "function*", P::GeneratorFunction)),
        (P::AsyncGeneratorFunction, "AsyncGeneratorFunction", 2, |vm, _, args| {
            make(vm, args, "async function*", P::AsyncGeneratorFunction)
        }),
    ] {
        let proto = vm.new_proto(kind, P::Function);
        let c = vm.new_native_with(name, 1, f, Vec::new(), true);
        vm.force_proto(c, Some(ctor));
        vm.put(c, a::PROTOTYPE.into(), Value::Obj(proto), 0);
        vm.put(proto, a::CONSTRUCTOR.into(), Value::Obj(c), C);
        vm.tag(proto, name);
        if prefix == 0 {
            let base = vm.shape_for(Some(proto));
            let s = vm.heap.shapes.with(base, a::LENGTH.into(), C);
            vm.fn_shapes[2] = vm.heap.shapes.with(s, a::NAME.into(), C);
        }
    }
}

fn call(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    vm.call(this, arg(args, 0), args.get(1..).unwrap_or(&[]))
}
fn apply(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    if !vm.is_callable(this) {
        let what = vm.describe(this);
        return Err(vm.type_error(format!("Function.prototype.apply was called on {what}, which is not a function")));
    }
    let list = if arg(args, 1).is_nullish() { Vec::new() } else { vm.array_like(args[1])? };
    vm.call(this, arg(args, 0), &list)
}

impl Vm {
    /// Whether this is a function of the running script's own realm.
    #[inline]
    pub(crate) fn is_near(&self, f: ObjId) -> bool {
        matches!(&self.heap.objs[f.i()].kind, Kind::Closure(c) if c.realm == self.realm)
    }
    /// Machine code is about to call `f` with `n` arguments that lie on the
    /// stack from `at` on, behind the function and `this`. If that is only
    /// `call` or `apply`, what they would call takes their place.
    #[inline]
    pub(crate) fn redirect(&mut self, f: ObjId, at: usize, n: usize) -> (ObjId, usize) {
        let Kind::Native(native) = &self.heap.objs[f.i()].kind else { return (f, n) };
        let (is_call, is_apply) = (native.f as usize == call as usize, native.f as usize == apply as usize);
        let Value::Obj(to) = self.stack[at - 1] else { return (f, n) };
        if !(is_call || is_apply) || native.realm != self.realm || !self.is_near(to) {
            return (f, n);
        }
        let this = if n > 0 { self.stack[at] } else { Value::Undefined };
        let count = if is_call {
            for i in 1..n {
                self.stack[at + i - 1] = self.stack[at + i];
            }
            n.saturating_sub(1)
        } else {
            match if n > 1 { self.stack[at + 1] } else { Value::Undefined } {
                Value::Undefined | Value::Null => 0,
                Value::Obj(list) => match self.lay_out(list, at) {
                    Some(n) => n,
                    None => return (f, n),
                },
                _ => return (f, n),
            }
        };
        (self.stack[at - 2], self.stack[at - 1]) = (Value::Obj(to), this);
        (to, count)
    }
    /// Puts what is in a list on the stack, if it is one of the usual kind.
    pub(crate) fn lay_out(&mut self, list: ObjId, at: usize) -> Option<usize> {
        let is_array = self.is_plain_array(list);
        let o = &self.heap.objs[list.i()];
        let all = match (&o.kind, &o.elems) {
            (Kind::Array { len, .. }, _) if is_array => match o.list() {
                Some(e) if e.len() == *len as usize => e,
                None if *len == 0 => return Some(0),
                _ => return None,
            },
            (Kind::Arguments { mapped, .. }, Elems::Dense(e)) if mapped.is_empty() && o.shape == self.arguments_shape.1 && matches!(o.slots[0], Value::Num(n) if n == e.len() as f64) => e,
            _ => return None,
        };
        if at + all.len() + 1024 > STACK || all.iter().any(|v| v.is_empty()) {
            return None;
        }
        for (to, v) in self.stack[at..at + all.len()].iter_mut().zip(all) {
            *to = *v;
        }
        Some(all.len())
    }
}

fn make(vm: &mut Vm, args: &[Value], prefix: &str, default: P) -> Res {
    let target = vm.new_target;
    if let Some(f) = vm.hooks.code {
        let mut texts = Vec::new();
        let mark = vm.mark();
        let mut plain = Vec::new();
        for &a in args {
            let own = match (a, vm.hooks.code_text) {
                (Value::Obj(_), Some(f)) => f(vm, a),
                _ => None,
            };
            let text = match own {
                Some(t) => t,
                None => vm.to_text(a)?,
            };
            let s = vm.new_str(text.as_str());
            vm.keep(s);
            plain.push(s);
            texts.push(text);
        }
        let body = texts.pop().unwrap_or_default();
        let text = format!("{prefix} anonymous({}\n) {{\n{body}\n}}", texts.join(","));
        f(vm, args, &text, false)?;
        let r = vm.new_function(&plain, prefix, target, default);
        vm.release(mark);
        return r;
    }
    vm.new_function(args, prefix, target, default)
}

fn bind(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let Value::Obj(target) = this else { return Err(vm.type_error("Bind must be called on a function")) };
    if !vm.is_callable(this) {
        return Err(vm.type_error("Bind must be called on a function"));
    }
    let proto = vm.get_proto(target)?;
    let first = args.get(1..).unwrap_or(&[]).to_vec();
    let mut length = 0.0;
    if vm.get_own(target, a::LENGTH.into())?.is_some() {
        if let Value::Num(n) = vm.get(target, a::LENGTH)? {
            length = if n.is_infinite() { n.max(0.0) } else { (vm.to_integer(Value::Num(n))? - first.len() as f64).max(0.0) };
        }
    }
    let name = vm.get(target, a::NAME)?;
    let name = vm.text(name);
    let f = vm.new_with(proto, Kind::Bound { target, this: arg(args, 0), args: Box::new(first) });
    vm.put(f, a::LENGTH.into(), Value::Num(length), C);
    let name = vm.new_str(format!("bound {name}"));
    vm.put(f, a::NAME.into(), name, C);
    Ok(Value::Obj(f))
}

fn to_string(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let Value::Obj(o) = this else {
        return Err(vm.type_error("Function.prototype.toString requires that 'this' be a Function"));
    };
    if let Kind::Closure(c) = &vm.heap[o].kind {
        if c.unit.source.is_internal() {
            let name = vm.function_name(o);
            return Ok(vm.new_str(format!("function {name}() {{ [native code] }}")));
        }
        let s = vm.describe_object(o);
        return Ok(vm.new_str(s));
    }
    if !vm.heap[o].is_callable() {
        return Err(vm.type_error("Function.prototype.toString requires that 'this' be a Function"));
    }
    let name = if let Kind::Native(_) = vm.heap[o].kind { vm.function_name(o).to_string() } else { String::new() };
    Ok(vm.new_str(format!("function {name}() {{ [native code] }}")))
}

impl Vm {
    /// The elements of an array-like object, as `apply` takes them.
    pub fn array_like(&mut self, v: Value) -> Res<Vec<Value>> {
        let Value::Obj(o) = v else {
            return Err(self.type_error("CreateListFromArrayLike called on non-object"));
        };
        if self.is_plain_array(o) {
            if let (Kind::Array { len, .. }, Some(e)) = (&self.heap[o].kind, self.heap[o].list()) {
                if e.len() == *len as usize && e.iter().all(|v| !v.is_empty()) {
                    return Ok(e.clone());
                }
            }
        }
        if let (Kind::Arguments { mapped, .. }, Elems::Dense(e)) = (&self.heap[o].kind, &self.heap[o].elems) {
            // As it was made, unless somebody has changed its length.
            if mapped.is_empty() && self.heap[o].shape == self.arguments_shape.1 && matches!(self.heap[o].slots[0], Value::Num(n) if n == e.len() as f64) && e.iter().all(|v| !v.is_empty()) {
                return Ok(e.clone());
            }
        }
        let n = self.length_of(o)?;
        if n > 1e7 {
            return Err(self.range_error("Invalid array length"));
        }
        (0..n as u32).map(|i| self.get(o, PropKey::Index(i))).collect()
    }

    /// Checks a callback argument.
    pub fn callback(&mut self, v: Value) -> Res {
        if self.is_callable(v) {
            return Ok(v);
        }
        let what = self.describe(v);
        Err(self.type_error(format!("{what} is not a function")))
    }

    /// Adds a non-enumerable accessor.
    pub fn define_getter_setter(&mut self, o: ObjId, name: &str, get: Native, set: Native) {
        let g = self.new_native(format!("get {name}").as_str(), 0, get);
        let s = self.new_native(format!("set {name}").as_str(), 1, set);
        let key = self.heap.key(name);
        let d = Desc { get: Some(Value::Obj(g)), set: Some(Value::Obj(s)), attrs: C, has: E | C, value: None };
        let _ = self.define(o, key, d);
    }
}
