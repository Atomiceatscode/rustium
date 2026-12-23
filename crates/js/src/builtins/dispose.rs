//! Explicit resource management: `using`, `DisposableStack` and
//! `AsyncDisposableStack` (ECMA-262 §7.5 and §27.4).

use crate::atoms as a;
use crate::heap::*;
use crate::vm::*;

#[derive(Clone, Copy)]
pub struct Resource {
    pub this: Value,
    /// `undefined` for `await using x = null`, which only waits.
    pub method: Value,
    pub arg: Option<Value>,
    pub how: How,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum How {
    Sync,
    Async,
    /// A sync method in an async setting, whose result is ignored.
    Wrapped,
}

/// What a block or a stack object has to clean up.
#[derive(Default)]
pub struct Disposer {
    pub list: Vec<Resource>,
    /// Set for `AsyncDisposableStack`.
    pub is_async: bool,
    pub disposed: bool,
    /// Whether an `await` is due, and whether there has been one.
    needs: bool,
    has: bool,
    pub error: Option<Value>,
}

pub fn install(vm: &mut Vm) {
    let p = vm.new_proto(P::DisposableStack, P::Object);
    vm.class("DisposableStack", 0, |vm, _, _| create(vm, "DisposableStack", P::DisposableStack), P::DisposableStack);
    vm.tag(p, "DisposableStack");
    let f = vm.method(p, "dispose", 0, |vm, this, _| {
        let o = disposer(vm, this, false, "dispose")?;
        if std::mem::replace(&mut state(vm, o).disposed, true) {
            return Ok(Value::Undefined);
        }
        let mut error = None;
        while vm.dispose_step(o, &mut error)?.is_some() {}
        error.map_or(Ok(Value::Undefined), Err)
    });
    vm.put(p, PropKey::Sym(SYM_DISPOSE), Value::Obj(f), WC);
    vm.getter(p, "disposed", |vm, this, _| Ok(disposer(vm, this, false, "disposed").map(|o| state(vm, o).disposed)?.into()));
    vm.method(p, "use", 1, |vm, this, args| add(vm, this, args, false, "use"));
    vm.method(p, "adopt", 2, |vm, this, args| add(vm, this, args, false, "adopt"));
    vm.method(p, "defer", 1, |vm, this, args| add(vm, this, args, false, "defer"));
    vm.method(p, "move", 0, |vm, this, _| transfer(vm, this, false));

    let p = vm.new_proto(P::AsyncDisposableStack, P::Object);
    let c: Native = |vm, _, _| create(vm, "AsyncDisposableStack", P::AsyncDisposableStack);
    vm.class("AsyncDisposableStack", 0, c, P::AsyncDisposableStack);
    vm.tag(p, "AsyncDisposableStack");
    let f = vm.method(p, "disposeAsync", 0, |vm, this, _| {
        let p = vm.new_promise();
        match disposer(vm, this, true, "disposeAsync") {
            Err(e) => vm.reject_promise(p, e),
            Ok(o) if std::mem::replace(&mut state(vm, o).disposed, true) => vm.resolve_promise(p, Value::Undefined),
            Ok(o) => proceed(vm, o, p)?,
        }
        Ok(Value::Obj(p))
    });
    vm.put(p, PropKey::Sym(SYM_ASYNC_DISPOSE), Value::Obj(f), WC);
    vm.getter(p, "disposed", |vm, this, _| Ok(disposer(vm, this, true, "disposed").map(|o| state(vm, o).disposed)?.into()));
    vm.method(p, "use", 1, |vm, this, args| add(vm, this, args, true, "use"));
    vm.method(p, "adopt", 2, |vm, this, args| add(vm, this, args, true, "adopt"));
    vm.method(p, "defer", 1, |vm, this, args| add(vm, this, args, true, "defer"));
    vm.method(p, "move", 0, |vm, this, _| transfer(vm, this, true));

    let p = vm.p(P::Iterator);
    vm.symbol_method(p, SYM_DISPOSE, 0, |vm, this, _| {
        if let Some(f) = vm.get_method(this, a::RETURN)? {
            vm.call(f, this, &[])?;
        }
        Ok(Value::Undefined)
    });
    let p = vm.p(P::AsyncIterator);
    vm.symbol_method(p, SYM_ASYNC_DISPOSE, 0, async_iterator_dispose);
}

fn async_iterator_dispose(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let p = vm.new_promise();
    let r = match vm.get_method(this, a::RETURN) {
        Ok(None) => {
            vm.resolve_promise(p, Value::Undefined);
            return Ok(Value::Obj(p));
        }
        Ok(Some(f)) => vm.call(f, this, &[Value::Undefined]).and_then(|r| vm.promise_for(r)),
        Err(e) => Err(e),
    };
    match r {
        Ok(inner) => {
            let f = vm.new_native("", 1, |_, _, _| Ok(Value::Undefined));
            let (promise, resolve, reject) = (Value::Obj(p), Value::Empty, Value::Empty);
            let r = Reaction::Then { fulfilled: Value::Obj(f), rejected: Value::Undefined, promise, resolve, reject };
            vm.add_reaction(inner, r);
        }
        Err(e) => vm.reject_promise(p, e),
    }
    Ok(Value::Obj(p))
}

fn create(vm: &mut Vm, name: &str, p: P) -> Res {
    let t = vm.need_new(name)?;
    let d = Disposer { is_async: p == P::AsyncDisposableStack, ..Disposer::default() };
    vm.create_from(t, p, Kind::Disposer(Box::new(d))).map(Value::Obj)
}

fn state(vm: &mut Vm, o: ObjId) -> &mut Disposer {
    match &mut vm.heap[o].kind {
        Kind::Disposer(d) => d,
        _ => unreachable!("checked by the caller"),
    }
}

fn disposer(vm: &mut Vm, this: Value, is_async: bool, name: &str) -> Res<ObjId> {
    match this {
        Value::Obj(o) if matches!(&vm.heap[o].kind, Kind::Disposer(d) if d.is_async == is_async) => Ok(o),
        _ => {
            let class = if is_async { "AsyncDisposableStack" } else { "DisposableStack" };
            vm.incompatible(&format!("{class}.prototype.{name}"), this)
        }
    }
}

fn open(vm: &mut Vm, this: Value, is_async: bool, name: &str) -> Res<ObjId> {
    let o = disposer(vm, this, is_async, name)?;
    if state(vm, o).disposed {
        return Err(vm.reference_error("Cannot add values to a disposed stack!"));
    }
    Ok(o)
}

fn add(vm: &mut Vm, this: Value, args: &[Value], is_async: bool, name: &str) -> Res {
    let o = open(vm, this, is_async, name)?;
    let v = arg(args, 0);
    if name == "use" {
        vm.add_resource(o, v, is_async)?;
        return Ok(v);
    }
    let adopt = name == "adopt";
    let method = arg(args, adopt as usize);
    if !vm.is_callable(method) {
        let what = vm.describe(method);
        return Err(vm.type_error(format!("{what} is not a function")));
    }
    let how = if is_async { How::Async } else { How::Sync };
    state(vm, o).list.push(Resource { this: Value::Undefined, method, arg: adopt.then_some(v), how });
    Ok(if adopt { v } else { Value::Undefined })
}

fn transfer(vm: &mut Vm, this: Value, is_async: bool) -> Res {
    let o = open(vm, this, is_async, "move")?;
    let d = state(vm, o);
    d.disposed = true;
    let new = Disposer { list: std::mem::take(&mut d.list), is_async, ..Disposer::default() };
    let p = if is_async { P::AsyncDisposableStack } else { P::DisposableStack };
    Ok(Value::Obj(vm.new_kind(p, Kind::Disposer(Box::new(new)))))
}

/// Disposes until something has to be waited for, or to the end.
fn proceed(vm: &mut Vm, o: ObjId, promise: ObjId) -> Res<()> {
    fn go_on(vm: &mut Vm) -> Res {
        if let (Value::Obj(o), Value::Obj(p)) = (vm.captured(0), vm.captured(1)) {
            proceed(vm, o, p)?;
        }
        Ok(Value::Undefined)
    }
    loop {
        let mut error = state(vm, o).error;
        let v = vm.dispose_step(o, &mut error)?;
        state(vm, o).error = error;
        let Some(v) = v else {
            match error {
                Some(e) => vm.reject_promise(promise, e),
                None => vm.resolve_promise(promise, Value::Undefined),
            }
            return Ok(());
        };
        match vm.promise_for(v) {
            Ok(p) => {
                let data = vec![Value::Obj(o), Value::Obj(promise)];
                let fulfilled = Value::Obj(vm.new_native_with("", 1, |vm, _, _| go_on(vm), data.clone(), false));
                let failed: Native = |vm, _, args| {
                    if let Value::Obj(o) = vm.captured(0) {
                        let old = state(vm, o).error;
                        let e = vm.suppress(arg(args, 0), old);
                        state(vm, o).error = Some(e);
                    }
                    go_on(vm)
                };
                let rejected = Value::Obj(vm.new_native_with("", 1, failed, data, false));
                let u = Value::Undefined;
                vm.add_reaction(p, Reaction::Then { fulfilled, rejected, promise: u, resolve: u, reject: u });
                return Ok(());
            }
            Err(e) => {
                let old = state(vm, o).error;
                let e = vm.suppress(e, old);
                state(vm, o).error = Some(e);
            }
        }
    }
}

impl Vm {
    pub(crate) fn new_disposer(&mut self) -> ObjId {
        self.new_with(None, Kind::Disposer(Box::default()))
    }

    /// AddDisposableResource (§7.5.4).
    pub(crate) fn add_resource(&mut self, o: ObjId, v: Value, is_async: bool) -> Res<()> {
        if v.is_nullish() {
            if is_async {
                let u = Value::Undefined;
                state(self, o).list.push(Resource { this: u, method: u, arg: None, how: How::Async });
            }
            return Ok(());
        }
        if v.as_obj().is_none() {
            let what = self.describe(v);
            return Err(self.type_error(format!("{what} is not an object, so it cannot be disposed of")));
        }
        let mut how = How::Sync;
        let mut method = None;
        if is_async {
            how = How::Async;
            method = self.get_method(v, PropKey::Sym(SYM_ASYNC_DISPOSE))?;
        }
        if method.is_none() {
            method = self.get_method(v, PropKey::Sym(SYM_DISPOSE))?;
            how = if is_async { How::Wrapped } else { How::Sync };
        }
        let Some(method) = method else {
            let name = if is_async { "Symbol.asyncDispose" } else { "Symbol.dispose" };
            return Err(self.type_error(format!("Property [{name}] is not a function.")));
        };
        state(self, o).list.push(Resource { this: v, method, arg: None, how });
        Ok(())
    }

    /// The error to go on with after another one.
    pub(crate) fn suppress(&mut self, e: Value, earlier: Option<Value>) -> Value {
        let Some(old) = earlier else { return e };
        let p = self.p(P::SuppressedError);
        let o = self.error_object(p, None);
        self.put(o, a::ERROR.into(), e, WC);
        self.put(o, a::SUPPRESSED.into(), old, WC);
        Value::Obj(o)
    }

    /// Disposes of resources, last first, until a value has to be awaited
    /// (which is returned) or none are left (§7.5.8).
    pub(crate) fn dispose_step(&mut self, o: ObjId, error: &mut Option<Value>) -> Res<Option<Value>> {
        loop {
            let d = state(self, o);
            let next = d.list.last().copied();
            if d.needs && !d.has && next.is_none_or(|r| r.how == How::Sync) {
                d.needs = false;
                return Ok(Some(Value::Undefined));
            }
            let Some(r) = next else { return Ok(None) };
            d.list.pop();
            if r.method.is_undefined() {
                d.needs = true;
                continue;
            }
            self.keep(r.this);
            let result = match r.arg {
                Some(v) => self.call(r.method, r.this, &[v]),
                None => self.call(r.method, r.this, &[]),
            };
            match (result, r.how) {
                (Err(Value::Empty), _) => return Err(Value::Empty),
                (Ok(_), How::Sync) => {}
                (Err(e), How::Sync | How::Async) => {
                    let e = self.suppress(e, *error);
                    self.keep(e);
                    *error = Some(e);
                }
                (Ok(v), how) => {
                    state(self, o).has = true;
                    return Ok(Some(if how == How::Async { v } else { Value::Undefined }));
                }
                (Err(e), How::Wrapped) => {
                    state(self, o).has = true;
                    let p = self.new_promise();
                    self.reject_promise(p, e);
                    return Ok(Some(Value::Obj(p)));
                }
            }
        }
    }
}
