//! What the boot code needs for `CacheStorage` (`5-caches.js`).

use super::worker::{from_items, to_items};
use super::*;
use crate::caches::{self, Entry, Pairs, Query};

fn name(vm: &mut Vm, args: &[Value], i: usize) -> Vec<u16> {
    match vm.text(arg(args, i)) {
        Str::Narrow(b) => b.iter().map(|&c| c as u16).collect(),
        Str::Wide(u) => u.to_vec(),
    }
}
fn words(vm: &mut Vm, v: Value) -> Res<Vec<String>> {
    vm.array_like(v)?.into_iter().map(|v| vm.to_text(v)).collect()
}
fn pairs(vm: &mut Vm, v: Value) -> Res<Pairs> {
    Ok(words(vm, v)?.chunks_exact(2).map(|p| (p[0].clone(), p[1].clone())).collect())
}
fn id(vm: &mut Vm, args: &[Value]) -> Res<u64> {
    Ok(vm.to_number(arg(args, 0))? as u64)
}
/// From an address, headers and flags: 1 leaves out the query, 2 `Vary`.
fn query(vm: &mut Vm, args: &[Value]) -> Res<Option<Query>> {
    if arg(args, 1).is_nullish() {
        return Ok(None);
    }
    let (url, headers, flags) = (text(vm, args, 1)?, pairs(vm, arg(args, 2))?, vm.to_uint32(arg(args, 3))?);
    Ok(Some(Query { url, headers, ignore_search: flags & 1 != 0, ignore_vary: flags & 2 != 0 }))
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        // The number of a cache. The second argument says whether to make it.
        M::Fn("cacheOpen", 2, |vm, _, args| {
            let (name, make) = (name(vm, args, 0), vm.truthy(arg(args, 1)));
            Ok(caches::open(&files::storage(vm), &name, make).map_or(Value::Null, |n| Value::Num(n as f64)))
        }),
        M::Fn("cacheDelete", 1, |vm, _, args| {
            let name = name(vm, args, 0);
            Ok(Value::Bool(caches::delete(&files::storage(vm), &name)))
        }),
        M::Fn("cacheNames", 0, |vm, _, _| {
            let l = caches::names(&files::storage(vm)).into_iter().map(|n| if n.iter().all(|&c| c < 256) { crate::post::Item::Latin(n.iter().map(|&c| c as u8).collect()) } else { crate::post::Item::Text(n.into()) }).collect();
            Ok(from_items(vm, l))
        }),
        // `cachePut(cache, entries)`: address, headers, what it depends on,
        // request and response of each.
        M::Fn("cachePut", 2, |vm, _, args| {
            let mut new = Vec::new();
            for e in vm.array_like(arg(args, 1))? {
                let l = vm.array_like(e)?;
                let e = Entry { url: text(vm, &l, 0)?, headers: pairs(vm, arg(&l, 1))?, vary: words(vm, arg(&l, 2))?, request: to_items(vm, arg(&l, 3))?, response: to_items(vm, arg(&l, 4))? };
                new.push(e);
            }
            caches::put(id(vm, args)?, new);
            Ok(Value::Undefined)
        }),
        // `cacheFind(cache, address, headers, flags, requests, first)`
        M::Fn("cacheFind", 6, |vm, _, args| {
            let (id, q) = (id(vm, args)?, query(vm, args)?);
            let found = caches::find(id, q.as_ref(), vm.truthy(arg(args, 4)), vm.truthy(arg(args, 5)));
            let mark = vm.mark();
            let l: Vec<Value> = found.into_iter().map(|i| { let v = from_items(vm, i); vm.keep(v); v }).collect();
            let l = Value::Obj(vm.new_array(l));
            vm.release(mark);
            Ok(l)
        }),
        M::Fn("cacheRemove", 4, |vm, _, args| {
            let (id, q) = (id(vm, args)?, query(vm, args)?);
            Ok(Value::Bool(q.is_some_and(|q| caches::remove(id, &q))))
        }),
    ];
    define(vm, o, "", NATIVES, None);
}
