//! What the boot code needs for messages, `blob:` URLs and workers.

use crate::policy::Use;
use super::window::url_arg;
use super::*;
use crate::core::Cors;
use crate::fetcher::Payload;
use crate::post::{self, Address, Item, Packet};
use crate::worker::{self, WorkerEvent};
use event::report_as;
use rustium_url::Url;

pub(super) fn address(vm: &mut Vm) -> Address {
    let core = core(vm);
    Address { deliver: core.env.fetcher.deliver(), load: core.load }
}

/// Values that are primitive or buffers, in a form that can go anywhere.
pub(crate) fn to_items(vm: &mut Vm, list: Value) -> Res<Vec<Item>> {
    let list = vm.array_like(list)?;
    let mut out = Vec::with_capacity(list.len());
    for v in list {
        out.push(match v {
            Value::Null => Item::Null,
            Value::Bool(b) => Item::Bool(b),
            Value::Num(n) => Item::Num(n),
            Value::Str(_) => match vm.text(v) {
                Str::Narrow(b) => Item::Latin((&*b).into()),
                Str::Wide(u) => Item::Text((&*u).into()),
            },
            Value::Big(b) => Item::Big((*vm.heap.big(b)).clone()),
            Value::Obj(_) if vm.shared_block(v).is_some() => match vm.shared_block(v) {
                Some((b, len, max, pinned)) => Item::Shared(post::Shared(b, len, max, pinned)),
                None => Item::Null,
            },
            Value::Obj(_) => Item::Bytes(vm.view_bytes(v).unwrap_or_default()),
            _ => Item::Undefined,
        });
    }
    Ok(out)
}
pub(crate) fn from_items(vm: &mut Vm, items: Vec<Item>) -> Value {
    let mark = vm.mark();
    let mut list = Vec::with_capacity(items.len());
    for i in items {
        let v = match i {
            Item::Undefined => Value::Undefined,
            Item::Null => Value::Null,
            Item::Bool(b) => Value::Bool(b),
            Item::Num(n) => Value::Num(n),
            Item::Latin(b) => vm.new_str(Str::Narrow((*b).into())),
            Item::Text(u) => vm.new_str(Str::Wide((*u).into())),
            Item::Big(b) => vm.heap.new_big(Rc::new(b)),
            Item::Bytes(b) => Value::Obj(vm.new_buffer(b)),
            Item::Shared(s) => Value::Obj(vm.new_shared_buffer(s.0, s.1, s.2, s.3)),
        };
        vm.keep(v);
        list.push(v);
    }
    let l = Value::Obj(vm.new_array(list));
    vm.release(mark);
    l
}

/// Takes a message from a port of this page and gives it to the script.
pub(crate) fn mail(vm: &mut Vm, id: u64) {
    let load = core(vm).load;
    let Some(p) = post::take(id, load) else { return };
    enter(vm);
    let mark = vm.mark();
    let mut args = vec![Value::Num(id as f64)];
    match p {
        Packet::Message(items) => args.push(from_items(vm, items)),
        Packet::Closed => {
            js(vm).ports.0.remove(&id);
        }
    }
    args.iter().for_each(|&a| vm.keep(a));
    if let Err(e) = hosted(vm, "mail", &args) {
        report(vm, e);
    }
    checkpoint(vm);
    vm.release(mark);
}

/// Something happened to a worker that this page has made.
pub(crate) fn worker_event(vm: &mut Vm, id: u32, result: Result<Payload, String>) {
    let Ok(Payload::Worker(e)) = result else { return };
    let mark = vm.mark();
    let args = match e {
        WorkerEvent::Log(level, text) => return core(vm).log(level, &text),
        WorkerEvent::Started => {
            core(vm).background = core(vm).background.saturating_sub(1);
            return;
        }
        WorkerEvent::Unwelcome(url) => {
            let told = [core(vm).rules.watch, core(vm).rules.embed].map(|e| e != rustium_net::Embed::Any);
            return super::window::unwelcome(vm, "worker initialization", &url, "worker", told);
        }
        WorkerEvent::Failed(why) => {
            core(vm).background = core(vm).background.saturating_sub(1);
            vec![vm.new_str(why)]
        }
        WorkerEvent::Error { message, file, line, column } => {
            vec![Value::Null, vm.new_str(message), vm.new_str(file), Value::Num(line), Value::Num(column)]
        }
    };
    if let Some(&f) = js(vm).fetches.get(&id) {
        enter(vm);
        vm.keep(f);
        args.iter().for_each(|&a| vm.keep(a));
        callback(vm, f, Value::Undefined, &args);
    }
    vm.release(mark);
}

/// `newWorker(url, name, module, shared, credentials, callback)` gives the
/// number of the worker and of the port to it. The callback gets the reason
/// why it could not be loaded, or null and the parts of an error.
fn new_worker(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let url = url_arg(vm, args, 0)?;
    let name = text(vm, args, 1)?;
    let [module, shared] = [2, 3].map(|i| vm.truthy(arg(args, i)));
    let cors = match text(vm, args, 4)?.as_str() {
        "omit" => Cors::Omit,
        "include" => Cors::Include,
        _ => Cors::SameOrigin,
    };
    let core_ = core(vm);
    let allowed = core_.may_use(Use::Worker, &url, &url, &Default::default());
    let guard = core_.guard(Use::Worker, &url, &Default::default());
    let mut rules = core_.rules.clone();
    rules.insecure = !shared && !core_.is_secure();
    rules.cluster = (!shared).then(|| frames::cluster(core_));
    let owner = address(vm);
    let (here, there) = post::pair();
    post::assign(here, Some(owner.clone()));
    let core_ = core(vm);
    core_.js.ports.0.insert(here);
    core_.js.next_id += 1;
    let id = core_.js.next_id;
    core_.background += 1;
    core_.js.fetches.insert(id, arg(args, 5));
    let origin = if url.scheme == "data" { core_.env.opaque_origin() } else { core_.origin.clone() };
    let referrer = core_.source_url();
    let deliver = owner.deliver.clone();
    let fetcher = core_.env.fetcher.sharing(move |r| deliver(r));
    let place = core_.place();
    let start = worker::Start { url, name, module, shared, port: there, origin, referrer, cors, owner: (owner.clone(), id), fetcher, rules, guard, place };
    match if allowed { worker::start(start) } else { Err("a policy forbids it".into()) } {
        Ok(h) => drop(core_.js.workers.insert(id, h)),
        Err(e) => owner.send(crate::fetcher::Kind::Worker(id), Payload::Worker(WorkerEvent::Failed(e))),
    }
    Ok(Value::Obj(vm.new_array(vec![Value::Num(id as f64), Value::Num(here as f64)])))
}

fn number(vm: &mut Vm, args: &[Value]) -> Res<u64> {
    Ok(vm.to_number(arg(args, 0))? as u64)
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        // Two connected ports.
        M::Fn("ports", 0, |vm, _, _| {
            let owner = address(vm);
            let (a, b) = post::pair();
            for id in [a, b] {
                post::assign(id, Some(owner.clone()));
                js(vm).ports.0.insert(id);
            }
            Ok(Value::Obj(vm.new_array(vec![Value::Num(a as f64), Value::Num(b as f64)])))
        }),
        M::Fn("channel", 1, |vm, _, args| {
            let name = text(vm, args, 0)?;
            let (origin, owner) = (core(vm).storage_place(), address(vm));
            let id = post::join(origin, name, owner);
            js(vm).ports.0.insert(id);
            Ok(Value::Num(id as f64))
        }),
        M::Fn("portPost", 2, |vm, _, args| {
            let id = number(vm, args)?;
            let items = to_items(vm, arg(args, 1))?;
            post::send(id, items);
            Ok(Value::Undefined)
        }),
        M::Fn("portOpen", 1, |vm, _, args| {
            post::open(number(vm, args)?);
            Ok(Value::Undefined)
        }),
        // Takes a port that came with a message.
        M::Fn("portTake", 1, |vm, _, args| {
            let (id, owner) = (number(vm, args)?, address(vm));
            post::assign(id, Some(owner));
            js(vm).ports.0.insert(id);
            Ok(Value::Undefined)
        }),
        // Gives a port away with a message.
        M::Fn("portGive", 1, |vm, _, args| {
            let id = number(vm, args)?;
            post::assign(id, None);
            js(vm).ports.0.remove(&id);
            Ok(Value::Undefined)
        }),
        M::Fn("portClose", 1, |vm, _, args| {
            let id = number(vm, args)?;
            js(vm).ports.0.remove(&id);
            post::close(id);
            Ok(Value::Undefined)
        }),
        M::Fn("putBlob", 3, |vm, _, args| {
            let (url, mime) = (text(vm, args, 0)?, text(vm, args, 2)?);
            let bytes = vm.view_bytes(arg(args, 1)).unwrap_or_default();
            rustium_net::blobs::put(&url, bytes, mime);
            js(vm).blobs.0.insert(url);
            Ok(Value::Undefined)
        }),
        M::Fn("dropBlob", 1, |vm, _, args| {
            let url = text(vm, args, 0)?;
            // Only pages of the same origin can take it back.
            if Url::parse(&url).is_ok_and(|u| u.origin() == core(vm).origin || js(vm).blobs.0.contains(&url)) {
                js(vm).blobs.0.remove(&url);
                rustium_net::blobs::remove(&url);
            }
            Ok(Value::Undefined)
        }),
        // Whether there is a blob at an address.
        M::Fn("hasBlob", 1, |vm, _, args| {
            let url = text(vm, args, 0)?;
            Ok(Value::Bool(rustium_net::blobs::get(&url).is_some()))
        }),
        M::Fn("newWorker", 6, new_worker),
        M::Fn("stopWorker", 1, |vm, _, args| {
            let id = number(vm, args)? as u32;
            js(vm).workers.remove(&id);
            js(vm).fetches.remove(&id);
            Ok(Value::Undefined)
        }),
        // A message event: kind, data, origin, source, ports.
        M::Fn("message", 5, |vm, _, args| {
            let kind = text(vm, args, 0)?;
            let ports = arg(args, 4);
            if let Some(o) = ports.as_obj() {
                vm.freeze(o)?;
            }
            let id = vm.new_str("");
            let fields = [("data", arg(args, 1)), ("origin", arg(args, 2)), ("source", arg(args, 3)), ("ports", ports), ("lastEventId", id)];
            Ok(Value::Obj(new_event(vm, c::MESSAGE_EVENT, &kind, false, false, &fields)))
        }),
        // An error in a worker that the page did not handle there.
        M::Fn("reportAs", 4, |vm, _, args| {
            let (message, file) = (text(vm, args, 0)?, text(vm, args, 1)?);
            let (line, column) = (vm.to_number(arg(args, 2))?, vm.to_number(arg(args, 3))?);
            let place = if file.is_empty() { message.clone() } else { format!("{message}\n    at {file}:{line}:{column}") };
            report_as(vm, &message, &place, &file, line, column, Value::Null);
            Ok(Value::Undefined)
        }),
        // ---- in a worker ----
        // Leaves the given names on the global object and sets its prototype.
        M::Fn("reduce", 2, |vm, _, args| {
            let names = vm.array_like(arg(args, 0))?;
            let mut keep = rustium_dom::quick::HashSet::default();
            for n in names {
                keep.insert(vm.to_text(n)?);
            }
            let global = vm.global;
            vm.drop_constants();
            for k in vm.own_keys(global)? {
                let name = vm.key_text(k).to_string();
                if !keep.contains(&name) {
                    vm.put(global, k, Value::Undefined, C);
                    vm.delete(global, k)?;
                }
            }
            if let Some(p) = arg(args, 1).as_obj() {
                vm.force_proto(global, Some(p));
            }
            Ok(Value::Undefined)
        }),
        M::Fn("closeWorker", 0, |vm, _, _| {
            worker::close(vm);
            Ok(Value::Undefined)
        }),
        M::Fn("runScript", 2, |vm, _, args| {
            let (code, url) = (text(vm, args, 0)?, text(vm, args, 1)?);
            vm.run_script(&code, &url)
        }),
        M::Fn("isJavaScript", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            Ok(Value::Bool(script::is_javascript(&rustium_net::mime_essence(&s))))
        }),
    ];
    define(vm, o, "", NATIVES, None);
}
