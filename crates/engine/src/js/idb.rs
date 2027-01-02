//! What the boot code needs for IndexedDB (`5-idb.js`).

use super::worker::{address, from_items, to_items};
use super::*;
use crate::idb::{self, Key, Range, Scan};
use crate::post::Item;

/// Something happened to a database that this page uses.
pub(crate) fn idb_news(vm: &mut Vm, items: Vec<Item>) {
    enter(vm);
    let mark = vm.mark();
    let list = from_items(vm, items);
    vm.keep(list);
    if let Err(e) = hosted(vm, "idbNews", &[list]) {
        report(vm, e);
    }
    vm.release(mark);
    checkpoint(vm);
    let (mut threw, mut kept) = (false, true);
    loop {
        let mark = vm.mark();
        let next = hosted(vm, "idbNext", &[Value::Bool(threw), Value::Bool(kept)]).and_then(|l| {
            vm.keep(l);
            if l.is_nullish() { Ok(Vec::new()) } else { vm.array_like(l) }
        });
        let next = match next {
            Ok(l) => l,
            Err(e) => {
                report(vm, e);
                Vec::new()
            }
        };
        let objects: Vec<ObjId> = next.iter().filter_map(|v| v.as_obj()).collect();
        let [e, route @ ..] = &objects[..] else {
            vm.release(mark);
            break;
        };
        let before = js(vm).thrown;
        kept = event::fire_along(vm, *e, route);
        threw = js(vm).thrown != before;
        checkpoint(vm);
        vm.release(mark);
    }
}

fn number(vm: &mut Vm, args: &[Value], i: usize) -> Res<u64> {
    Ok(vm.to_number(arg(args, i))? as u64)
}
fn key(vm: &mut Vm, v: Value) -> Key {
    match vm.text(v) {
        Str::Narrow(b) => b.to_vec(),
        Str::Wide(u) => u.iter().map(|&c| c as u8).collect(),
    }
}
fn key_arg(vm: &mut Vm, args: &[Value], i: usize) -> Option<Key> {
    matches!(arg(args, i), Value::Str(_)).then(|| key(vm, arg(args, i)))
}
fn new_key(vm: &mut Vm, k: Key) -> Value {
    vm.new_str(Str::Narrow(k[..].into()))
}
/// The four parts of a range, from argument `i`.
fn range(vm: &mut Vm, args: &[Value], i: usize) -> Range {
    let [low_open, high_open] = [2, 3].map(|n| vm.truthy(arg(args, i + n)));
    Range { low: key_arg(vm, args, i), high: key_arg(vm, args, i + 1), low_open, high_open }
}
/// Transaction, store and index.
fn place(vm: &mut Vm, args: &[Value]) -> Res<(u64, u32, Option<u32>)> {
    let index = number(vm, args, 2)? as u32;
    Ok((number(vm, args, 0)?, number(vm, args, 1)? as u32, (index != 0).then_some(index)))
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        // Asks to open or delete: name, version, whether to delete.
        M::Fn("idbOpen", 3, |vm, _, args| {
            js(vm).asked = true;
            let (owner, origin) = (address(vm), files::storage(vm));
            let name = key(vm, arg(args, 0));
            let version = match arg(args, 1) {
                Value::Num(n) => Some(n),
                _ => None,
            };
            let delete = vm.truthy(arg(args, 2));
            Ok(Value::Num(js(vm).idb.open(owner, origin, name, version, delete) as f64))
        }),
        M::Fn("idbHeard", 2, |vm, _, args| {
            idb::heard(number(vm, args, 0)?, number(vm, args, 1)?);
            Ok(Value::Undefined)
        }),
        M::Fn("idbServed", 1, |vm, _, args| {
            idb::served(number(vm, args, 0)?);
            Ok(Value::Undefined)
        }),
        M::Fn("idbClose", 1, |vm, _, args| {
            idb::close(number(vm, args, 0)?);
            Ok(Value::Undefined)
        }),
        // Makes a transaction: connection, stores, whether it writes.
        M::Fn("idbBegin", 3, |vm, _, args| {
            let (owner, connection) = (address(vm), number(vm, args, 0)?);
            let mut scope = Vec::new();
            for v in vm.array_like(arg(args, 1))? {
                scope.push(vm.to_uint32(v)?);
            }
            let write = vm.truthy(arg(args, 2));
            js(vm).idb_fresh = true;
            Ok(Value::Num(js(vm).idb.begin(owner, connection, scope, write) as f64))
        }),
        M::Fn("idbEnd", 2, |vm, _, args| {
            let good = vm.truthy(arg(args, 1));
            idb::end(number(vm, args, 0)?, good);
            Ok(Value::Undefined)
        }),
        // Gives the page a task for a transaction.
        M::Fn("idbTick", 1, |vm, _, args| {
            let id = number(vm, args, 0)?;
            let items = vec![Item::Latin(b"tick"[..].into()), Item::Num(id as f64)];
            address(vm).send(crate::fetcher::Kind::Idb, crate::fetcher::Payload::News(items));
            Ok(Value::Undefined)
        }),
        M::Fn("idbSchema", 2, |vm, _, args| {
            let items = to_items(vm, arg(args, 1))?;
            idb::set_schema(number(vm, args, 0)?, items);
            Ok(Value::Undefined)
        }),
        M::Fn("idbList", 0, |vm, _, _| {
            let mut out = Vec::new();
            let origin = files::storage(vm);
            for (name, version) in idb::list(&origin) {
                let n = new_key(vm, name);
                vm.keep(n);
                out.extend([n, Value::Num(version)]);
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        // Makes a store or drops it.
        M::Fn("idbStore", 3, |vm, _, args| {
            let (tx, store) = (number(vm, args, 0)?, number(vm, args, 1)? as u32);
            if vm.truthy(arg(args, 2)) { idb::new_store(tx, store) } else { idb::drop_store(tx, store) }
            Ok(Value::Undefined)
        }),
        // The same for an index, which may be unique.
        M::Fn("idbIndex", 5, |vm, _, args| {
            let (tx, store, index) = place(vm, args)?;
            let unique = vm.truthy(arg(args, 3));
            let index = index.unwrap_or(0);
            if vm.truthy(arg(args, 4)) { idb::new_index(tx, store, index, unique) } else { idb::drop_index(tx, store, index) }
            Ok(Value::Undefined)
        }),
        // Adds the keys of a record to a new index.
        M::Fn("idbIndexed", 5, |vm, _, args| {
            let (tx, store, index) = place(vm, args)?;
            let record = key(vm, arg(args, 3));
            let keys = vm.array_like(arg(args, 4))?.into_iter().map(|v| key(vm, v)).collect();
            Ok(Value::Bool(idb::index_record(tx, store, index.unwrap_or(0), &record, keys)))
        }),
        // Transaction, store, key, value, keys in indexes, only if new.
        M::Fn("idbPut", 6, |vm, _, args| {
            let (tx, store) = (number(vm, args, 0)?, number(vm, args, 1)? as u32);
            let at = key(vm, arg(args, 2));
            let value = to_items(vm, arg(args, 3))?;
            let mut entries = Vec::new();
            for pair in vm.array_like(arg(args, 4))?.chunks_exact(2) {
                let index = vm.to_uint32(pair[0])?;
                entries.push((index, key(vm, pair[1])));
            }
            let only_new = vm.truthy(arg(args, 5));
            // Null if there is no room for it.
            let size = value.iter().map(|i| if let Item::Bytes(b) = i { b.len() } else { 8 }).sum();
            if idb::storage_of(tx).is_some_and(|k| k.contains('\n') && crate::files::is_full(&k, size)) {
                return Ok(Value::Null);
            }
            Ok(Value::Bool(idb::put(tx, store, at, value, entries, only_new)))
        }),
        M::Fn("idbRemove", 6, |vm, _, args| {
            let (tx, store) = (number(vm, args, 0)?, number(vm, args, 1)? as u32);
            idb::remove(tx, store, range(vm, args, 2));
            Ok(Value::Undefined)
        }),
        // Reads and sets the key generator of a store.
        M::Fn("idbNumber", 3, |vm, _, args| {
            let (tx, store) = (number(vm, args, 0)?, number(vm, args, 1)? as u32);
            let new = match arg(args, 2) {
                Value::Num(n) => Some(n),
                _ => None,
            };
            Ok(Value::Num(idb::next_key(tx, store, new)))
        }),
        M::Fn("idbCount", 7, |vm, _, args| {
            let (tx, store, index) = place(vm, args)?;
            let range = range(vm, args, 3);
            Ok(Value::Num(idb::count(tx, store, index, range) as f64))
        }),
        // Transaction, store, index, range, backwards, unique, where to go
        // on, how many, whether with values. Gives key, key of the record and
        // value of each in turn.
        M::Fn("idbScan", 12, |vm, _, args| {
            let (tx, store, index) = place(vm, args)?;
            let range = range(vm, args, 3);
            let [reverse, unique, values] = [7, 8, 11].map(|i| vm.truthy(arg(args, i)));
            let from = match arg(args, 9) {
                v if v.is_nullish() => None,
                v => {
                    let l = vm.array_like(v)?;
                    Some((key(vm, arg(&l, 0)), key(vm, arg(&l, 1)), vm.truthy(arg(&l, 2))))
                }
            };
            let most = number(vm, args, 10)? as usize;
            let found = idb::scan(tx, store, index, &Scan { range, reverse, unique, from, most });
            let mut out = Vec::with_capacity(found.len() * 3);
            for (k, p, r) in found {
                for k in [k, p] {
                    let k = new_key(vm, k);
                    vm.keep(k);
                    out.push(k);
                }
                let v = if values { from_items(vm, r.value.to_vec()) } else { Value::Null };
                vm.keep(v);
                out.push(v);
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
    ];
    define(vm, o, "", NATIVES, None);
}
