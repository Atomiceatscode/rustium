//! Locks with names that all pages and workers of an origin share, and other
//! things that the smaller interfaces in `boot/platform.js` need.

use super::*;
use std::collections::VecDeque;
use crate::fetcher::LoadId;
use std::sync::{Arc, Mutex, MutexGuard};

/// Somebody who wants or has a lock.
struct Entry {
    id: u32,
    /// The document or worker.
    owner: LoadId,
    name: String,
    exclusive: bool,
    tell: Box<dyn Fn() + Send>,
}
#[derive(Default)]
struct Origin {
    held: Vec<Entry>,
    waiting: VecDeque<Entry>,
}
static ALL: Mutex<Option<HashMap<String, Origin>>> = Mutex::new(None);
/// What has become of requests that nobody asked about yet, by owner and
/// number.
static NEWS: Mutex<Option<HashMap<(LoadId, u32), &'static str>>> = Mutex::new(None);

fn all() -> MutexGuard<'static, Option<HashMap<String, Origin>>> {
    let mut a = ALL.lock().unwrap_or_else(|e| e.into_inner());
    a.get_or_insert_default();
    a
}
fn say(e: &Entry, what: &'static str) {
    NEWS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert((e.owner, e.id), what);
    (e.tell)();
}

impl Origin {
    fn is_free(&self, name: &str, exclusive: bool) -> bool {
        !self.held.iter().any(|h| h.name == name && (exclusive || h.exclusive))
    }
    /// Gives locks to those whose turn it is.
    fn serve(&mut self) {
        let mut blocked: Vec<String> = Vec::new();
        let mut i = 0;
        while let Some(w) = self.waiting.get(i) {
            if !blocked.contains(&w.name) && self.is_free(&w.name, w.exclusive) {
                if let Some(w) = self.waiting.remove(i) {
                    say(&w, "held");
                    self.held.push(w);
                }
            } else {
                blocked.push(w.name.clone());
                i += 1;
            }
        }
    }
}

/// Gives back all that a document or worker has once that is gone.
#[derive(Default)]
pub(crate) struct Mine(Option<(String, LoadId)>);
impl Drop for Mine {
    fn drop(&mut self) {
        let Some((origin, owner)) = self.0.take() else { return };
        if let Some(o) = all().as_mut().and_then(|a| a.get_mut(&origin)) {
            o.held.retain(|e| e.owner != owner);
            o.waiting.retain(|e| e.owner != owner);
            o.serve();
        }
        if let Some(n) = NEWS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            n.retain(|k, _| k.0 != owner);
        }
    }
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        // `lockAsk(number, name, exclusive, only if free, steal)`. The answer
        // is news.
        M::Fn("lockAsk", 5, |vm, _, args| {
            let (id, name) = (vm.to_uint32(arg(args, 0))?, text(vm, args, 1)?);
            let [exclusive, some, steal] = [2, 3, 4].map(|i| vm.truthy(arg(args, i)));
            let core = core(vm);
            let owner = core.load;
            core.locks.0 = Some((core.storage_place(), owner));
            let e = Entry { id, owner, name, exclusive, tell: Box::new(capture::teller(core, id)) };
            let mut a = all();
            let o = a.get_or_insert_default().entry(core.storage_place()).or_default();
            if steal {
                let (gone, rest) = std::mem::take(&mut o.held).into_iter().partition(|h| h.name == e.name);
                o.held = rest;
                let gone: Vec<Entry> = gone;
                gone.iter().for_each(|g| say(g, "stolen"));
                o.waiting.push_front(e);
            } else if some && (!o.is_free(&e.name, exclusive) || o.waiting.iter().any(|w| w.name == e.name)) {
                say(&e, "busy");
            } else {
                o.waiting.push_back(e);
            }
            o.serve();
            Ok(Value::Undefined)
        }),
        M::Fn("lockState", 1, |vm, _, args| {
            let key = (core(vm).load, vm.to_uint32(arg(args, 0))?);
            let s = NEWS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().remove(&key);
            s.map_or(Ok(Value::Undefined), |s| string(vm, s))
        }),
        // Gives a lock back, or asks no longer for it.
        M::Fn("lockDrop", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let core = core(vm);
            if let Some(o) = all().as_mut().and_then(|a| a.get_mut(&core.storage_place())) {
                o.held.retain(|e| (e.owner, e.id) != (core.load, id));
                o.waiting.retain(|e| (e.owner, e.id) != (core.load, id));
                o.serve();
            }
            Ok(Value::Undefined)
        }),
        // Whether it is held, name, whether it is exclusive, and the client of
        // each lock and request.
        M::Fn("lockQuery", 0, |vm, _, _| {
            let origin = core(vm).storage_place();
            let mut l = Vec::new();
            if let Some(o) = all().as_ref().and_then(|a| a.get(&origin)) {
                l.extend(o.held.iter().map(|e| (true, e.name.clone(), e.exclusive, e.owner)));
                l.extend(o.waiting.iter().map(|e| (false, e.name.clone(), e.exclusive, e.owner)));
            }
            let mut out = Vec::new();
            for (held, name, exclusive, owner) in l {
                let (name, owner) = (vm.new_str(name), vm.new_str(frames::uuid_of(owner.0)));
                vm.keep(name);
                vm.keep(owner);
                out.extend([Value::Bool(held), name, Value::Bool(exclusive), owner]);
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        // How much room there is, and how much the origin uses for databases,
        // caches and registrations.
        M::Fn("storageUse", 0, |vm, _, _| {
            let key = files::storage(vm);
            let l = [1e12, crate::idb::used(&key) as f64, crate::caches::used(&key) as f64, 0.0, crate::files::used(&key) as f64].map(Value::Num).to_vec();
            Ok(Value::Obj(vm.new_array(l)))
        }),
        // Names and values of the cookies that scripts may see.
        M::Fn("cookieList", 0, |vm, _, _| {
            let core = core(vm);
            let l = core.env.fetcher.client.cookie_list(core.first_url(), &core.around);
            let mut out = Vec::new();
            for s in l.into_iter().flat_map(|(a, b)| [a, b]) {
                let s = vm.new_str(s);
                vm.keep(s);
                out.push(s);
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        // Whether the jar took it.
        M::Fn("writeCookie", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            let core = core(vm);
            Ok(Value::Bool(core.env.fetcher.client.set_script_cookie(core.first_url(), &core.around, &s)))
        }),
        M::Fn("firstPath", 0, |vm, _, _| {
            let s = core(vm).first_url().pathname().to_string();
            string(vm, s)
        }),
        M::Fn("mayOwnCookies", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            Ok(Value::Bool(!rustium_net::is_public_suffix(&s)))
        }),
        // Has a sink called when cookies change, and tells which did: their
        // names, and values or null.
        M::Fn("cookieWatch", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let core = core(vm);
            let (list, tell) = (core.cookie_news.clone(), capture::teller(core, id));
            let gone = Arc::downgrade(&list);
            core.env.fetcher.client.watch_cookies(core.first_url().clone(), &core.around, Box::new(move |name, value| {
                let Some(list) = gone.upgrade() else { return false };
                list.lock().unwrap_or_else(|e| e.into_inner()).push((name.to_string(), value.map(str::to_string)));
                tell();
                true
            }));
            Ok(Value::Undefined)
        }),
        M::Fn("cookieNews", 0, |vm, _, _| {
            let l = std::mem::take(&mut *core(vm).cookie_news.lock().unwrap_or_else(|e| e.into_inner()));
            let mut out = Vec::new();
            for s in l.into_iter().flat_map(|(a, b)| [Some(a), b]) {
                let s = s.map_or(Value::Null, |s| vm.new_str(s));
                vm.keep(s);
                out.push(s);
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
    ];
    define(vm, o, "natives", NATIVES, None);
}
