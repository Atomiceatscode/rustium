//! What the boot code needs for service workers (`6-service.js`).

use super::window::url_arg;
use super::worker::{address, from_items, to_items};
use super::*;
use crate::policy::Use;
use crate::post::Item;
use crate::service::{self, Answer, Asked, Source};

/// Something has happened that this page or worker is to hear of.
pub(crate) fn service_news(vm: &mut Vm, items: Vec<Item>) {
    enter(vm);
    let mark = vm.mark();
    let list = from_items(vm, items);
    vm.keep(list);
    match hosted(vm, "service", &[list]) {
        // An event that a service worker is to get.
        Ok(Value::Obj(e)) => {
            vm.keep(Value::Obj(e));
            event::fire(vm, Target::Window, e);
            checkpoint(vm);
            if let Err(e) = hosted(vm, "serviceFired", &[]) {
                report(vm, e);
            }
        }
        Ok(_) => {}
        Err(e) => report(vm, e),
    }
    checkpoint(vm);
    vm.release(mark);
}

fn number(vm: &mut Vm, args: &[Value], i: usize) -> Res<u64> {
    Ok(vm.to_number(arg(args, i))? as u64)
}
fn asked(vm: &mut Vm, args: &[Value]) -> Res<Asked> {
    Ok(Asked { number: vm.to_number(arg(args, 0))?, to: address(vm) })
}
/// The number of the service worker that asks.
fn me(vm: &mut Vm) -> u64 {
    service::here(vm).unwrap_or(0)
}
fn lists(vm: &mut Vm, all: Vec<Vec<Item>>) -> Value {
    let mark = vm.mark();
    let l: Vec<Value> = all.into_iter().map(|i| { let v = from_items(vm, i); vm.keep(v); v }).collect();
    let l = Value::Obj(vm.new_array(l));
    vm.release(mark);
    l
}
fn body_and_request(vm: &mut Vm, args: &[Value], i: usize) -> Res<(Item, Vec<Item>)> {
    let mut l = to_items(vm, arg(args, i))?;
    // The referrer is what would be sent.
    let core = core(vm);
    service::fill_referrer(&mut l, &core.source_url(), core.referral());
    let body = vm.view_bytes(arg(args, i + 1)).map_or(Item::Null, Item::Bytes);
    Ok((body, l))
}
fn as_answer(vm: &mut Vm, a: Answer) -> Value {
    let l = match a {
        Answer::Pass => return Value::Null,
        Answer::Fail => vec![],
        Answer::Give(l) => l,
    };
    from_items(vm, l)
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        // `serviceRegister(number, script, scope, module, updateViaCache)`
        M::Fn("serviceRegister", 5, |vm, _, args| {
            let asked = asked(vm, args)?;
            let (url, scope) = (url_arg(vm, args, 1)?, text(vm, args, 2)?);
            let (module, via_cache) = (vm.truthy(arg(args, 3)), text(vm, args, 4)?);
            let owner = asked.to.clone();
            let core = core(vm);
            if !core.may_use(Use::Worker, &url, &url, &Default::default()) {
                return Ok(Value::Bool(false));
            }
            let from = Source { origin: core.storage_place(), url, module, fetcher: core.env.fetcher.clone(), referrer: core.source_url(), owner };
            service::register(from, scope, via_cache, asked);
            Ok(Value::Bool(true))
        }),
        // The registration for an address, or all.
        M::Fn("serviceFind", 2, |vm, _, args| {
            let asked = asked(vm, args)?;
            let url = if arg(args, 1).is_nullish() { None } else { Some(text(vm, args, 1)?) };
            service::find(&core(vm).storage_place(), url.as_deref(), &asked);
            Ok(Value::Undefined)
        }),
        M::Fn("serviceReady", 1, |vm, _, args| {
            let n = vm.to_number(arg(args, 0))?;
            service::ready(core(vm).load, n);
            Ok(Value::Undefined)
        }),
        M::Fn("serviceUpdate", 2, |vm, _, args| {
            let asked = asked(vm, args)?;
            service::refresh(number(vm, args, 1)?, Some(asked));
            Ok(Value::Undefined)
        }),
        M::Fn("serviceUnregister", 2, |vm, _, args| {
            let asked = asked(vm, args)?;
            service::unregister(number(vm, args, 1)?, asked);
            Ok(Value::Undefined)
        }),
        // `servicePreload(number, registration, on, header)`; nothing changes
        // what is undefined, and a null asks for both.
        M::Fn("servicePreload", 4, |vm, _, args| {
            let asked = asked(vm, args)?;
            let id = number(vm, args, 1)?;
            let on = match arg(args, 2) {
                Value::Bool(b) => Some(b),
                _ => None,
            };
            let header = if let Value::Str(_) = arg(args, 3) { Some(text(vm, args, 3)?) } else { None };
            service::preload(id, (!matches!(arg(args, 2), Value::Null)).then_some((on, header)), &asked);
            Ok(Value::Undefined)
        }),
        M::Fn("serviceController", 0, |vm, _, _| {
            let l = service::controller(core(vm).load);
            Ok(from_items(vm, l))
        }),
        M::Fn("isSeated", 0, |vm, _, _| Ok(Value::Bool(core(vm).seat.is_some()))),
        M::Fn("focusWindow", 0, |vm, _, _| {
            frames::focus_window(vm);
            Ok(Value::Undefined)
        }),
        M::Fn("servicePost", 2, |vm, _, args| {
            let to = number(vm, args, 0)?;
            let l = to_items(vm, arg(args, 1))?;
            let from = service::here(vm).map_or(Ok(core(vm).load), Err);
            service::post(to, from, l);
            Ok(Value::Undefined)
        }),
        // Whether requests go to a service worker.
        M::Fn("serviceWatches", 0, |vm, _, _| Ok(Value::Bool(service::watches(core(vm).load).is_some()))),
        // `serviceAsk(number, request, body)`: gives false if the network is
        // to be asked. The answer comes later.
        M::Fn("serviceAsk", 3, |vm, _, args| {
            let to = asked(vm, args)?;
            let (body, request) = body_and_request(vm, args, 1)?;
            let load = core(vm).load;
            let Some(w) = service::watches(load) else { return Ok(Value::Bool(false)) };
            service::ask(w, load, body, request, Box::new(move |a| {
                let mut l = vec![Item::Latin((*b"done").into()), Item::Num(to.number), Item::Latin((*b"answer").into())];
                match a {
                    Answer::Pass => l.push(Item::Null),
                    Answer::Fail => {}
                    Answer::Give(items) => l.extend(items),
                }
                to.to.send(crate::fetcher::Kind::Service, crate::fetcher::Payload::News(l));
            }));
            Ok(Value::Bool(true))
        }),
        // The same, but waits. Gives null for the network, nothing if the
        // request fails.
        M::Fn("serviceAskNow", 2, |vm, _, args| {
            let (body, request) = body_and_request(vm, args, 0)?;
            let load = core(vm).load;
            let Some(w) = service::watches(load) else { return Ok(Value::Null) };
            let (tx, rx) = std::sync::mpsc::channel();
            service::ask(w, load, body, request, Box::new(move |a| drop(tx.send(a))));
            let a = rx.recv().unwrap_or(Answer::Fail);
            let v = as_answer(vm, a);
            enter(vm);
            Ok(v)
        }),
        // `serviceKept(registration, name, text)`: what it has under a name,
        // or null; a text takes its place.
        M::Fn("serviceKept", 2, |vm, _, args| {
            let (id, name) = (number(vm, args, 0)?, text(vm, args, 1)?);
            let new = if arg(args, 2).is_nullish() { None } else { Some(text(vm, args, 2)?) };
            service::note(id, &name, new).map_or(Ok(Value::Null), |t| string(vm, t.as_str()))
        }),
        // `serviceEvent(registration, kind, text)`
        M::Fn("serviceEvent", 3, |vm, _, args| {
            let id = number(vm, args, 0)?;
            let about = args[1..3].iter().map(|v| to_items(vm, *v)).collect::<Res<Vec<_>>>()?;
            service::notify(id, about.concat());
            Ok(Value::Undefined)
        }),
        // `serviceCookies(registration, [name, address, ...])`
        M::Fn("serviceCookies", 2, |vm, _, args| {
            let id = number(vm, args, 0)?;
            let l = vm.array_like(arg(args, 1))?;
            let mut list = Vec::new();
            for c in l.chunks_exact(2) {
                let name = if c[0].is_nullish() { None } else { Some(text(vm, c, 0)?) };
                list.push((name, url_arg(vm, c, 1)?));
            }
            service::hear_cookies(id, &core(vm).env.fetcher.client, list);
            Ok(Value::Undefined)
        }),
        // ---- in a service worker ----
        M::Fn("serviceSelf", 0, |vm, _, _| {
            let l = service::own(me(vm));
            Ok(from_items(vm, l))
        }),
        // `serviceAnswer(event, response)`: null for the network, or nothing.
        M::Fn("serviceAnswer", 2, |vm, _, args| {
            let e = number(vm, args, 0)?;
            let a = match arg(args, 1) {
                Value::Null => Answer::Pass,
                Value::Undefined => Answer::Fail,
                v => Answer::Give(to_items(vm, v)?),
            };
            service::answered(e, a);
            Ok(Value::Undefined)
        }),
        M::Fn("serviceDone", 2, |vm, _, args| {
            service::done(number(vm, args, 0)?, vm.truthy(arg(args, 1)));
            Ok(Value::Undefined)
        }),
        M::Fn("serviceSkip", 0, |vm, _, _| {
            service::skip_waiting(me(vm));
            Ok(Value::Undefined)
        }),
        M::Fn("serviceClaim", 0, |vm, _, _| Ok(Value::Bool(service::claim(me(vm))))),
        M::Fn("serviceClients", 2, |vm, _, args| {
            let (all, kind) = (vm.truthy(arg(args, 0)), text(vm, args, 1)?);
            let l = service::clients(me(vm), all, &kind);
            Ok(lists(vm, l))
        }),
        M::Fn("serviceClient", 1, |vm, _, args| {
            let id = text(vm, args, 0)?;
            let c = service::client(me(vm), &id);
            Ok(c.map_or(Value::Null, |c| from_items(vm, c)))
        }),
        // Has a client go to another address.
        M::Fn("serviceNavigate", 3, |vm, _, args| {
            let asked = asked(vm, args)?;
            let (id, url) = (text(vm, args, 1)?, text(vm, args, 2)?);
            service::navigate(&id, &url, asked);
            Ok(Value::Undefined)
        }),
        M::Fn("serviceGo", 1, |vm, _, args| {
            let url = url_arg(vm, args, 0)?;
            frames::send_on(vm, url);
            Ok(Value::Undefined)
        }),
        // `serviceSay(client, message)`
        M::Fn("serviceSay", 2, |vm, _, args| {
            let id = text(vm, args, 0)?;
            let l = to_items(vm, arg(args, 1))?;
            service::say(me(vm), &id, l);
            Ok(Value::Undefined)
        }),
    ];
    define(vm, o, "", NATIVES, None);
}
