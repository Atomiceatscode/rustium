//! What the boot code needs for streams: promises that scripts cannot
//! interfere with, and packing.

use super::*;
use rustium_net::coding::{Format, Packer, Unpacker};
use std::cell::RefCell;

enum Coder {
    Pack(Packer),
    Unpack(Unpacker),
}
struct Coding(RefCell<Coder>);
impl HostData for Coding {}

fn promise(vm: &mut Vm, v: Value) -> Res<ObjId> {
    match v {
        Value::Obj(o) if vm.promise(o).is_some() => Ok(o),
        _ => Err(vm.type_error("not a promise")),
    }
}

/// The object that all realms of the page share.
fn shared(vm: &mut Vm) -> ObjId {
    if let Some(o) = js(vm).shared {
        return o;
    }
    let known = vm.parked.iter().find_map(|r| r.host.as_ref()?.downcast_ref::<Core>()?.js.shared);
    let o = known.unwrap_or_else(|| vm.new_object());
    js(vm).shared = Some(o);
    o
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        M::Fn("shared", 0, |vm, _, _| Ok(Value::Obj(shared(vm)))),
        M::Fn("promiseNew", 0, |vm, _, _| Ok(Value::Obj(vm.new_promise()))),
        M::Fn("promiseResolve", 1, |vm, _, args| {
            let p = promise(vm, arg(args, 0))?;
            if vm.promise(p).is_some_and(|d| d.state == PromiseState::Pending) {
                vm.resolve_promise(p, arg(args, 1));
            }
            Ok(Value::Undefined)
        }),
        M::Fn("promiseReject", 1, |vm, _, args| {
            let p = promise(vm, arg(args, 0))?;
            vm.reject_promise(p, arg(args, 1));
            Ok(Value::Undefined)
        }),
        // Like `then`, whatever has been done to that.
        M::Fn("promiseThen", 1, |vm, _, args| {
            let (p, u) = (promise(vm, arg(args, 0))?, Value::Empty);
            let new = Value::Obj(vm.new_promise());
            vm.add_reaction(p, Reaction::Then { fulfilled: arg(args, 1), rejected: arg(args, 2), promise: new, resolve: u, reject: u });
            Ok(new)
        }),
        // The same without a new promise.
        M::Fn("promiseReact", 1, |vm, _, args| {
            let p = promise(vm, arg(args, 0))?;
            vm.when(p, arg(args, 1), arg(args, 2));
            Ok(Value::Undefined)
        }),
        // Says that nobody needs to know if a promise is rejected.
        M::Fn("promiseHandled", 1, |vm, _, args| {
            let p = promise(vm, arg(args, 0))?;
            vm.when(p, Value::Undefined, Value::Undefined);
            Ok(Value::Undefined)
        }),
        M::Fn("promisePending", 1, |vm, _, args| {
            let p = promise(vm, arg(args, 0))?;
            Ok(Value::Bool(vm.promise(p).is_some_and(|d| d.state == PromiseState::Pending)))
        }),
        // `newCoder(format, packs)`, for `code`.
        M::Fn("newCoder", 2, |vm, _, args| {
            let f = vm.to_text(arg(args, 0))?;
            let Some(f) = Format::named(&f) else { return Ok(Value::Null) };
            let c = if vm.truthy(arg(args, 1)) { Coder::Pack(Packer::new(f)) } else { Coder::Unpack(Unpacker::new(f, false)) };
            Ok(Value::Obj(new_object(vm, 0, 0, Some(Rc::new(Coding(RefCell::new(c)))))))
        }),
        // `code(coder, bytes)` gives buffers with the output that is ready,
        // and whether all is well. Without bytes it is the end.
        M::Fn("code", 2, |vm, _, args| {
            let Some(c) = host_object(vm, arg(args, 0)).and_then(|h| h.get::<Coding>()) else { return Err(vm.type_error("not a coder")) };
            let bytes = vm.view_bytes(arg(args, 1));
            let mut out = Vec::new();
            let ok = match (&mut *c.0.borrow_mut(), bytes) {
                (Coder::Pack(p), Some(b)) => {
                    out.push(p.push(&b));
                    true
                }
                (Coder::Pack(p), None) => {
                    out.push(p.finish());
                    true
                }
                (Coder::Unpack(p), Some(b)) => p.push(&b, &mut out).is_ok(),
                (Coder::Unpack(p), None) => p.is_done(),
            };
            let mark = vm.mark();
            let mut list = Vec::new();
            for b in out.into_iter().filter(|b| !b.is_empty()) {
                let b = Value::Obj(vm.new_buffer(b));
                vm.keep(b);
                list.push(b);
            }
            let list = Value::Obj(vm.new_array(list));
            vm.keep(list);
            let r = vm.new_array(vec![list, Value::Bool(ok)]);
            vm.release(mark);
            Ok(Value::Obj(r))
        }),
    ];
    define(vm, o, "", NATIVES, None);
}
