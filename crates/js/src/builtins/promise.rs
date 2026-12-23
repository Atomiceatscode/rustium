//! `Promise`.

use crate::atoms as a;
use crate::heap::*;
use crate::interp::Iter;
use crate::vm::*;

/// A promise with the functions that settle it (§27.2.1.1).
#[derive(Clone, Copy)]
pub struct Capability {
    pub promise: Value,
    pub resolve: Value,
    pub reject: Value,
}

pub fn install(vm: &mut Vm) {
    let p = vm.new_proto(P::Promise, P::Object);
    let c = vm.class("Promise", 1, promise, P::Promise);
    vm.set_intrinsic(P::PromiseCtor, c);
    vm.species(c);
    vm.method(c, "all", 1, |vm, this, args| combinator(vm, this, args, Mode::All));
    vm.method(c, "allSettled", 1, |vm, this, args| combinator(vm, this, args, Mode::AllSettled));
    vm.method(c, "allKeyed", 1, |vm, this, args| combinator(vm, this, args, Mode::AllKeyed));
    vm.method(c, "allSettledKeyed", 1, |vm, this, args| combinator(vm, this, args, Mode::AllSettledKeyed));
    vm.method(c, "any", 1, |vm, this, args| combinator(vm, this, args, Mode::Any));
    vm.method(c, "race", 1, |vm, this, args| combinator(vm, this, args, Mode::Race));
    vm.method(c, "reject", 1, |vm, this, args| {
        let c = vm.new_capability(this)?;
        vm.call(c.reject, Value::Undefined, &[arg(args, 0)])?;
        Ok(c.promise)
    });
    let r = vm.method(c, "resolve", 1, |vm, this, args| {
        if this.as_obj().is_none() {
            return Err(vm.type_error("PromiseResolve called on non-object"));
        }
        vm.resolve_with(this, arg(args, 0))
    });
    vm.set_intrinsic(P::PromiseResolve, r);
    vm.method(c, "try", 1, |vm, this, args| {
        if this.as_obj().is_none() {
            return Err(vm.type_error("Promise.try called on non-object"));
        }
        match vm.call(arg(args, 0), Value::Undefined, args.get(1..).unwrap_or(&[])) {
            Ok(v) => vm.resolve_with(this, v),
            Err(Value::Empty) => Err(Value::Empty),
            Err(e) => {
                let c = vm.new_capability(this)?;
                vm.call(c.reject, Value::Undefined, &[e])?;
                Ok(c.promise)
            }
        }
    });
    vm.method(c, "withResolvers", 0, |vm, this, _| {
        let c = vm.new_capability(this)?;
        let o = vm.new_object();
        vm.put_data(o, a::PROMISE, c.promise);
        vm.put_data(o, a::RESOLVE, c.resolve);
        vm.put_data(o, a::REJECT, c.reject);
        Ok(Value::Obj(o))
    });

    let then = vm.method(p, "then", 2, then);
    vm.set_intrinsic(P::PromiseThen, then);
    vm.method(p, "catch", 1, |vm, this, args| vm.invoke(this, a::THEN, &[Value::Undefined, arg(args, 0)]));
    vm.method(p, "finally", 1, finally);
    vm.tag(p, "Promise");

    let g = vm.global;
    vm.method(g, "queueMicrotask", 1, |vm, _, args| {
        let f = vm.callback(arg(args, 0))?;
        vm.jobs.push_back(Job::Call(f, Vec::new()));
        Ok(Value::Undefined)
    });
}

fn promise(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let Value::Obj(t) = vm.new_target else {
        return Err(vm.type_error("Promise constructor cannot be invoked without 'new'"));
    };
    let f = arg(args, 0);
    if !vm.is_callable(f) {
        let what = vm.describe(f);
        return Err(vm.type_error(format!("Promise resolver {what} is not a function")));
    }
    let data = Promise { state: PromiseState::Pending, value: Value::Undefined, reactions: Vec::new(), handled: false };
    let p = vm.create_from(t, P::Promise, Kind::Promise(Box::new(data)))?;
    let (resolve, reject) = vm.resolving_functions(p);
    if let Err(e) = vm.call(f, Value::Undefined, &[resolve, reject]) {
        if e.is_empty() {
            return Err(e);
        }
        vm.call(reject, Value::Undefined, &[e])?;
    }
    Ok(Value::Obj(p))
}

impl Vm {
    pub fn new_capability(&mut self, c: Value) -> Res<Capability> {
        let Value::Obj(ctor) = c else { return Err(self.type_error("Promise resolve or reject function is not callable")) };
        if !self.is_constructor(c) {
            let what = self.describe(c);
            return Err(self.type_error(format!("{what} is not a constructor")));
        }
        if ctor == self.p(P::PromiseCtor) {
            let p = self.new_promise();
            let (resolve, reject) = self.resolving_functions(p);
            return Ok(Capability { promise: Value::Obj(p), resolve, reject });
        }
        fn executor(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
            if !vm.captured(0).is_undefined() || !vm.captured(1).is_undefined() {
                return Err(vm.type_error("Promise executor has already been invoked with non-undefined arguments"));
            }
            let f = vm.callee;
            vm.set_captured(f, 0, arg(args, 0));
            vm.set_captured(f, 1, arg(args, 1));
            Ok(Value::Undefined)
        }
        let f = self.new_native_with("", 2, executor, vec![Value::Undefined; 2], false);
        let p = self.construct(ctor, &[Value::Obj(f)], ctor)?;
        let (resolve, reject) = (self.captured_by(f, 0), self.captured_by(f, 1));
        if !self.is_callable(resolve) || !self.is_callable(reject) {
            return Err(self.type_error("Promise resolve or reject function is not callable"));
        }
        self.keep(resolve);
        self.keep(reject);
        Ok(Capability { promise: Value::Obj(p), resolve, reject })
    }

    /// PromiseResolve (§27.2.4.7.1).
    pub fn resolve_with(&mut self, c: Value, v: Value) -> Res {
        if let Value::Obj(o) = v {
            if self.promise(o).is_some() {
                let x = self.get(o, a::CONSTRUCTOR)?;
                if self.same_value(x, c) {
                    return Ok(v);
                }
            }
        }
        if matches!(c, Value::Obj(c) if c == self.p(P::PromiseCtor)) {
            let p = self.new_promise();
            self.resolve_promise(p, v);
            return Ok(Value::Obj(p));
        }
        let cap = self.new_capability(c)?;
        self.call(cap.resolve, Value::Undefined, &[v])?;
        Ok(cap.promise)
    }

    /// `then` for native code: the callbacks get the value.
    pub fn when(&mut self, p: ObjId, fulfilled: Value, rejected: Value) {
        let u = Value::Undefined;
        self.add_reaction(p, Reaction::Then { fulfilled, rejected, promise: u, resolve: u, reject: u });
    }
}

fn then(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let p = match this {
        Value::Obj(o) if vm.promise(o).is_some() => o,
        _ => return vm.incompatible("Promise.prototype.then", this),
    };
    let default = vm.p(P::PromiseCtor);
    let c = vm.species_constructor(p, default)?;
    let (fulfilled, rejected) = (arg(args, 0), arg(args, 1));
    let (promise, resolve, reject) = if c == default {
        // Nobody else can see the functions that settle this one.
        (Value::Obj(vm.new_promise()), Value::Empty, Value::Empty)
    } else {
        let c = vm.new_capability(Value::Obj(c))?;
        (c.promise, c.resolve, c.reject)
    };
    vm.add_reaction(p, Reaction::Then { fulfilled, rejected, promise, resolve, reject });
    Ok(promise)
}

fn finally(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let Value::Obj(p) = this else { return vm.incompatible("Promise.prototype.finally", this) };
    let default = vm.p(P::PromiseCtor);
    let c = Value::Obj(vm.species_constructor(p, default)?);
    let f = arg(args, 0);
    let (mut x, mut y) = (f, f);
    if vm.is_callable(f) {
        fn after(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
            let (f, c, rethrow) = (vm.captured(0), vm.captured(1), vm.captured(2));
            let r = vm.call(f, Value::Undefined, &[])?;
            let p = vm.resolve_with(c, r)?;
            let value: Native = if matches!(rethrow, Value::Bool(true)) { |vm, _, _| Err(vm.captured(0)) } else { |vm, _, _| Ok(vm.captured(0)) };
            let g = vm.new_native_with("", 0, value, vec![arg(args, 0)], false);
            vm.invoke(p, a::THEN, &[Value::Obj(g)])
        }
        x = Value::Obj(vm.new_native_with("", 1, after, vec![f, c, false.into()], false));
        y = Value::Obj(vm.new_native_with("", 1, after, vec![f, c, true.into()], false));
    }
    vm.invoke(this, a::THEN, &[x, y])
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    All,
    AllSettled,
    AllKeyed,
    AllSettledKeyed,
    Any,
    Race,
}

fn combinator(vm: &mut Vm, this: Value, args: &[Value], mode: Mode) -> Res {
    let cap = vm.new_capability(this)?;
    match combine(vm, this, arg(args, 0), mode, cap) {
        Ok(()) => {}
        Err(Value::Empty) => return Err(Value::Empty),
        Err(e) => drop(vm.call(cap.reject, Value::Undefined, &[e])?),
    }
    Ok(cap.promise)
}

fn combine(vm: &mut Vm, c: Value, items: Value, mode: Mode, cap: Capability) -> Res<()> {
    let resolve = vm.get_v(c, a::RESOLVE)?;
    let resolve = vm.callback(resolve)?;
    let keyed = matches!(mode, Mode::AllKeyed | Mode::AllSettledKeyed);
    let mut it = Iter { iter: Value::Undefined, next: Value::Undefined, index: Value::Undefined };
    let mut entries = Vec::new().into_iter();
    let mut names = Value::Undefined;
    if !keyed {
        it = vm.iter_open(items)?;
    } else if let Value::Obj(o) = items {
        entries = vm.own_keys(o)?.into_iter();
        names = Value::Obj(vm.new_array(Vec::new()));
    } else {
        let what = vm.describe(items);
        return Err(vm.type_error(format!("{what} is not an object")));
    }
    let values = Value::Obj(vm.new_array(Vec::new()));
    // How many are left, counting the loop itself.
    let left = Value::Obj(vm.new_with(None, Kind::Number(1.0)));
    let mut i = 0.0;
    loop {
        let v = if let (Value::Obj(o), true) = (items, keyed) {
            let Some(k) = entries.next() else { break };
            if !vm.get_own(o, k)?.is_some_and(|p| p.attrs & E != 0) {
                continue;
            }
            let v = vm.get(o, k)?;
            let k = vm.key_value(k);
            vm.push_elem(names, k);
            v
        } else {
            let Some(v) = vm.iter_step(&mut it)? else { break };
            v
        };
        vm.keep(v);
        let mut one = || {
            let p = vm.call(resolve, c, &[v])?;
            if mode == Mode::Race {
                return vm.invoke(p, a::THEN, &[cap.resolve, cap.reject]).map(drop);
            }
            vm.push_elem(values, Value::Undefined);
            let called = Value::Obj(vm.new_with(None, Kind::Boolean(false)));
            let settle = if mode == Mode::Any { cap.reject } else { cap.resolve };
            let mut make = |how: f64| {
                Value::Obj(vm.new_native_with("", 1, element, vec![values, Value::Num(i), left, called, settle, Value::Num(how), names], false))
            };
            let (x, y) = match mode {
                Mode::All | Mode::AllKeyed => (make(0.0), cap.reject),
                Mode::Any => (cap.resolve, make(3.0)),
                _ => (make(1.0), make(2.0)),
            };
            count(vm, left, 1.0);
            vm.invoke(p, a::THEN, &[x, y]).map(drop)
        };
        if let Err(e) = one() {
            return Err(vm.iter_abort(&it, e));
        }
        i += 1.0;
    }
    if mode != Mode::Race && count(vm, left, -1.0) == 0.0 {
        finish(vm, values, if mode == Mode::Any { cap.reject } else { cap.resolve }, mode == Mode::Any, names)?;
    }
    Ok(())
}

fn count(vm: &mut Vm, counter: Value, by: f64) -> f64 {
    match counter {
        Value::Obj(o) => match &mut vm.heap[o].kind {
            Kind::Number(n) => {
                *n += by;
                *n
            }
            _ => 0.0,
        },
        _ => 0.0,
    }
}

fn finish(vm: &mut Vm, values: Value, settle: Value, any: bool, names: Value) -> Res<()> {
    let mut v = values;
    if let (Value::Obj(names), Value::Obj(values)) = (names, values) {
        let o = vm.new_with(None, Kind::Ordinary);
        for i in vm.heap[names].elem_keys() {
            if let (Some(k), Some(x)) = (vm.heap[names].elem(i), vm.heap[values].elem(i)) {
                let k = vm.to_key(k.value)?;
                vm.put(o, k, x.value, WEC);
            }
        }
        v = Value::Obj(o);
    }
    if any {
        let e = vm.make_error(P::AggregateError, "All promises were rejected");
        if let Value::Obj(e) = e {
            vm.put(e, a::ERRORS.into(), values, WC);
        }
        v = e;
    }
    vm.call(settle, Value::Undefined, &[v]).map(drop)
}

/// Stores the result of one promise. The last one settles the whole.
fn element(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let [values, i, left, called, settle, how, names] = std::array::from_fn(|i| vm.captured(i));
    let (Value::Obj(list), Value::Num(i), Value::Obj(flag), Value::Num(how)) = (values, i, called, how) else {
        return Ok(Value::Undefined);
    };
    match &mut vm.heap[flag].kind {
        Kind::Boolean(b) if !*b => *b = true,
        _ => return Ok(Value::Undefined),
    }
    let mut v = arg(args, 0);
    if how == 1.0 || how == 2.0 {
        let o = vm.new_object();
        let status = vm.new_str(if how == 1.0 { "fulfilled" } else { "rejected" });
        vm.put_data(o, a::STATUS, status);
        vm.put_data(o, if how == 1.0 { a::VALUE } else { a::REASON }, v);
        v = Value::Obj(o);
    }
    vm.put(list, PropKey::Index(i as u32), v, WEC);
    if count(vm, left, -1.0) == 0.0 {
        finish(vm, values, settle, how == 3.0, names)?;
    }
    Ok(Value::Undefined)
}
