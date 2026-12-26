//! What the boot code needs for WebTransport (`carry.js`).

use super::window::{enter, url_arg};
use super::*;
use crate::policy::{Asker, Use};
use crate::fetcher::Payload;
use rustium_net::{CarrierDo, CarrierEvent, CarrierOptions};

fn words(vm: &mut Vm, v: Value) -> Res<Vec<String>> {
    vm.array_like(v)?.into_iter().map(|v| vm.to_text(v)).collect()
}
/// Opens a session: address, header fields, protocols, hashes of
/// certificates, the streams that it expects, and who hears of it.
fn open(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let url = url_arg(vm, args, 0)?;
    let headers = words(vm, arg(args, 1))?.chunks_exact(2).map(|h| (h[0].clone(), h[1].clone())).collect();
    let protocols = words(vm, arg(args, 2))?;
    let hashes = vm.array_like(arg(args, 3))?.into_iter().map(|h| vm.view_bytes(h).unwrap_or_default()).collect();
    let expects = (vm.to_uint32(arg(args, 4))?, vm.to_uint32(arg(args, 5))?);
    let ok = core(vm).may_use(Use::Connect, &url, &url, &Asker::default());
    let c = core(vm);
    c.js.next_id += 1;
    let id = c.js.next_id;
    c.js.fetches.insert(id, arg(args, 6));
    c.background += 1;
    let origin = c.origin_text().to_string();
    // Nobody listens at this address.
    let url = if ok { url } else { rustium_url::Url::parse("https://127.0.0.1:0").unwrap_or(url) };
    let carrier = c.env.fetcher.carry(c.load, id, url, CarrierOptions { origin, headers, protocols, hashes, expects });
    c.js.carriers.insert(id, (carrier, false));
    Ok(Value::Num(id as f64))
}
/// Hands an event of a session to the script: its name, then what goes with it.
pub(crate) fn event(vm: &mut Vm, id: u32, result: Result<Payload, String>) {
    use CarrierEvent::*;
    let Ok(Payload::Carrier(e)) = result else { return };
    let mark = vm.mark();
    let f = js(vm).fetches.get(&id).copied().unwrap_or(Value::Undefined);
    vm.keep(f);
    // Until then the page is still loading something.
    let first = js(vm).carriers.get_mut(&id).is_some_and(|c| !std::mem::replace(&mut c.1, true));
    if first {
        core(vm).background = core(vm).background.saturating_sub(1);
    }
    if matches!(e, Failed(_) | Closed(..) | Lost(_)) {
        js(vm).fetches.remove(&id);
        js(vm).carriers.remove(&id);
    }
    if f.is_undefined() {
        return;
    }
    enter(vm);
    let mut args = Vec::with_capacity(4);
    let mut put = |vm: &mut Vm, v: Value| {
        vm.keep(v);
        args.push(v);
    };
    let num = |n: u32| Value::Num(n as f64);
    let code = |c: Option<u32>| c.map_or(Value::Null, |c| Value::Num(c as f64));
    let name = match e {
        Ready { .. } => "ready",
        Failed(_) => "failed",
        Opened(_) => "opened",
        Refused(_) => "refused",
        Came(..) => "came",
        Data(..) => "data",
        Reset(..) => "reset",
        Stopped(..) => "stopped",
        Wrote(_) => "wrote",
        Done(_) => "done",
        Datagram(_) => "datagram",
        DatagramGone => "gone",
        Most(_) => "most",
        Draining => "draining",
        Closed(..) => "closed",
        Lost(_) => "lost",
        Keys(..) => "keys",
    };
    let name = vm.new_str(name);
    put(vm, name);
    match e {
        Ready { headers, protocol, most } => {
            let mut list = Vec::new();
            for s in headers.0.into_iter().flat_map(|(n, v)| [n, v]) {
                let s = vm.new_str(s);
                vm.keep(s);
                list.push(s);
            }
            let list = Value::Obj(vm.new_array(list));
            put(vm, list);
            let protocol = vm.new_str(protocol);
            put(vm, protocol);
            put(vm, Value::Num(most as f64));
        }
        Failed(s) | Lost(s) => {
            let s = vm.new_str(s);
            put(vm, s);
        }
        Opened(n) | Refused(n) | Wrote(n) | Done(n) => put(vm, num(n)),
        Came(n, both) => {
            put(vm, num(n));
            put(vm, Value::Bool(both));
        }
        Data(n, b, end) => {
            put(vm, num(n));
            let b = Value::Obj(vm.new_buffer(b));
            put(vm, b);
            put(vm, Value::Bool(end));
        }
        Reset(n, c) | Stopped(n, c) => {
            put(vm, num(n));
            put(vm, code(c));
        }
        Datagram(b) => {
            let b = Value::Obj(vm.new_buffer(b));
            put(vm, b);
        }
        Most(n) => put(vm, Value::Num(n as f64)),
        Closed(c, s) => {
            put(vm, num(c));
            let s = vm.new_str(s);
            put(vm, s);
        }
        Keys(n, b) => {
            put(vm, num(n));
            let b = match b {
                Some(b) => Value::Obj(vm.new_buffer(b)),
                None => Value::Null,
            };
            put(vm, b);
        }
        DatagramGone | Draining => {}
    }
    callback(vm, f, Value::Undefined, &args);
    vm.release(mark);
}
fn act(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let id = vm.to_uint32(arg(args, 0))?;
    let n = |vm: &mut Vm, i: usize| vm.to_uint32(arg(args, i));
    let bytes = |vm: &mut Vm, i: usize| vm.view_bytes(arg(args, i)).unwrap_or_default();
    let what = match text(vm, args, 1)?.as_str() {
        "open" => CarrierDo::Open(n(vm, 2)?, vm.truthy(arg(args, 3)), number(vm, args, 4)? as i64, vm.truthy(arg(args, 5))),
        "write" => CarrierDo::Write(n(vm, 2)?, bytes(vm, 3), vm.truthy(arg(args, 4))),
        "reset" => CarrierDo::Reset(n(vm, 2)?, n(vm, 3)?),
        "stop" => CarrierDo::Stop(n(vm, 2)?, n(vm, 3)?),
        "want" => CarrierDo::Want(n(vm, 2)?, n(vm, 3)? as usize),
        "order" => CarrierDo::Order(n(vm, 2)?, number(vm, args, 3)? as i64),
        "datagram" => {
            let age = if arg(args, 3).is_nullish() { None } else { Some(number(vm, args, 3)?) };
            CarrierDo::Datagram(bytes(vm, 2), age)
        }
        "keys" => CarrierDo::Keys(n(vm, 2)?, bytes(vm, 3), bytes(vm, 4), n(vm, 5)? as usize),
        "close" => {
            let what = CarrierDo::Close(n(vm, 2)?, text(vm, args, 3)?);
            if let Some((c, open)) = js(vm).carriers.remove(&id) {
                c.act(what);
                if !open {
                    core(vm).background = core(vm).background.saturating_sub(1);
                }
            }
            js(vm).fetches.remove(&id);
            return Ok(Value::Undefined);
        }
        _ => return Ok(Value::Undefined),
    };
    if let Some((c, _)) = js(vm).carriers.get(&id) {
        c.act(what);
    }
    Ok(Value::Undefined)
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[M::Fn("carrier", 7, open), M::Fn("carrierDo", 2, act)];
    define(vm, o, "", NATIVES, None);
}
