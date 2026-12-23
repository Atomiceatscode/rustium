//! `Error` and its relatives.

use crate::atoms as a;
use crate::heap::*;
use crate::string::Str;
use crate::vm::*;
use std::rc::Rc;

pub fn install(vm: &mut Vm) {
    let mut base = None;
    for (p, name, f) in [
        (P::Error, "Error", (|vm, _, args| error(vm, args, P::Error)) as Native),
        (P::TypeError, "TypeError", |vm, _, args| error(vm, args, P::TypeError)),
        (P::RangeError, "RangeError", |vm, _, args| error(vm, args, P::RangeError)),
        (P::SyntaxError, "SyntaxError", |vm, _, args| error(vm, args, P::SyntaxError)),
        (P::ReferenceError, "ReferenceError", |vm, _, args| error(vm, args, P::ReferenceError)),
        (P::EvalError, "EvalError", |vm, _, args| error(vm, args, P::EvalError)),
        (P::UriError, "URIError", |vm, _, args| error(vm, args, P::UriError)),
        (P::AggregateError, "AggregateError", aggregate),
        (P::SuppressedError, "SuppressedError", suppressed),
    ] {
        let proto = vm.new_proto(p, if p == P::Error { P::Object } else { P::Error });
        let length = match p {
            P::AggregateError => 2,
            P::SuppressedError => 3,
            _ => 1,
        };
        let c = vm.class(name, length, f, p);
        let n = vm.new_str(name);
        let empty = vm.atom_value(a::EMPTY);
        vm.put(proto, a::NAME.into(), n, WC);
        vm.put(proto, a::MESSAGE.into(), empty, WC);
        match base {
            Some(b) => vm.force_proto(c, Some(b)),
            None => base = Some(c),
        }
    }
    let p = vm.p(P::Error);
    vm.method(p, "toString", 0, to_string);
    // Errors have a property of their own as well, like in V8.
    let get = vm.new_native("get stack", 0, |vm, this, _| {
        let Value::Obj(o) = this else { return vm.incompatible("get Error.prototype.stack", this) };
        let Kind::Error(t) = &vm.heap[o].kind else { return Ok(Value::Undefined) };
        let s = match t.clone() {
            Some(t) => vm.format_trace(&t),
            None => String::new(),
        };
        Ok(vm.new_str(s))
    });
    let set = vm.new_native("set stack", 1, |vm, this, args| {
        let Value::Obj(o) = this else { return vm.incompatible("set Error.prototype.stack", this) };
        let v = arg(args, 0);
        if !matches!(v, Value::Str(_)) {
            return Err(vm.type_error("The stack of an error must be a string"));
        }
        if o == vm.p(P::Error) {
            return Err(vm.type_error("Cannot assign to read only property 'stack' of object"));
        }
        if vm.get_own(o, a::STACK.into())?.is_none() {
            vm.create(o, a::STACK, v)?;
        } else {
            vm.set(o, a::STACK, v)?;
        }
        Ok(Value::Undefined)
    });
    let both = vm.accessor(Value::Obj(get), Value::Obj(set));
    vm.put(p, a::STACK.into(), both, C | ACCESSOR);
    if let Some(c) = base {
        vm.constant(c, "stackTraceLimit", Value::Num(10.0), WEC);
        vm.method(c, "captureStackTrace", 2, |vm, _, args| {
            let Value::Obj(o) = arg(args, 0) else {
                let what = vm.describe(arg(args, 0));
                return Err(vm.type_error(format!("Invalid object passed to captureStackTrace: {what}")));
            };
            let header = to_string(vm, Value::Obj(o), &[]).map(|v| vm.text(v)).unwrap_or(Str::empty());
            let mut t = vm.trace(header);
            // Leaves out the given function and what it called.
            if let Value::Obj(f) = arg(args, 1) {
                let depth = vm.frames.iter().rposition(|x| x.func == f).map_or(0, |i| vm.frames.len() - i);
                t.frames.drain(..depth.min(t.frames.len()));
            }
            let s = vm.format_trace(&t);
            let s = vm.new_str(s);
            vm.put(o, a::STACK.into(), s, WC);
            Ok(Value::Undefined)
        });
        vm.method(c, "isError", 1, |vm, _, args| {
            Ok(matches!(arg(args, 0), Value::Obj(o) if matches!(vm.heap[o].kind, Kind::Error(_))).into())
        });
    }
}

fn create(vm: &mut Vm, message: Value, default: P) -> Res<ObjId> {
    let target = if vm.new_target.is_undefined() { Value::Obj(vm.callee) } else { vm.new_target };
    let proto = vm.proto_from(target, default)?;
    let m = if message.is_undefined() { None } else { Some(vm.to_str(message)?) };
    let empty = m.as_ref().is_some_and(Str::is_empty);
    let o = vm.error_object(proto, m);
    if let Kind::Error(Some(t)) = &vm.heap[o].kind {
        // V8 names errors after their class, as far as that has a name.
        let _ = Rc::strong_count(t);
    }
    if empty {
        let e = vm.atom_value(a::EMPTY);
        vm.put(o, a::MESSAGE.into(), e, WC);
    }
    Ok(o)
}

fn options(vm: &mut Vm, o: ObjId, v: Value) -> Res<()> {
    if let Value::Obj(x) = v {
        if vm.has_property(x, a::CAUSE.into())? {
            let c = vm.get(x, a::CAUSE)?;
            vm.put(o, a::CAUSE.into(), c, WC);
        }
    }
    Ok(())
}

pub(crate) fn error(vm: &mut Vm, args: &[Value], p: P) -> Res {
    let o = create(vm, arg(args, 0), p)?;
    options(vm, o, arg(args, 1))?;
    Ok(Value::Obj(o))
}

fn aggregate(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let o = create(vm, arg(args, 1), P::AggregateError)?;
    options(vm, o, arg(args, 2))?;
    let list = vm.iter_collect(arg(args, 0))?;
    let list = Value::Obj(vm.new_array(list));
    vm.put(o, a::ERRORS.into(), list, WC);
    Ok(Value::Obj(o))
}

fn suppressed(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let o = create(vm, arg(args, 2), P::SuppressedError)?;
    vm.put(o, a::ERROR.into(), arg(args, 0), WC);
    vm.put(o, a::SUPPRESSED.into(), arg(args, 1), WC);
    Ok(Value::Obj(o))
}

fn to_string(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let Value::Obj(o) = this else {
        return vm.incompatible("Error.prototype.toString", this);
    };
    let name = match vm.get(o, a::NAME)? {
        Value::Undefined => "Error".into(),
        v => vm.to_str(v)?,
    };
    let message = match vm.get(o, a::MESSAGE)? {
        Value::Undefined => Str::empty(),
        v => vm.to_str(v)?,
    };
    if name.is_empty() {
        return Ok(vm.new_str(message));
    }
    if message.is_empty() {
        return Ok(vm.new_str(name));
    }
    vm.join(&[name, message], &": ".into())
}
