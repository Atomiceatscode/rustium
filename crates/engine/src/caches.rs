//! What `CacheStorage` keeps (Service Workers §5). Pages and workers in
//! different threads share it, so it is in one place for the whole program,
//! and in logs for the next time (`saved.rs`). The boot code (`5-caches.js`) knows what requests
//! and responses look like; here they are only found again.

use crate::post::Item;
use crate::saved::Log;
use rustium_gate::{choices, pack, packs};
use rustium_dom::quick::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};

/// Names and values of headers. The names are in lower case.
pub(crate) type Pairs = Vec<(String, String)>;

pub(crate) struct Entry {
    /// Without its fragment.
    pub url: String,
    pub headers: Pairs,
    /// The request headers that the response depends on.
    pub vary: Vec<String>,
    pub request: Vec<Item>,
    pub response: Vec<Item>,
}

/// What entries are looked for by.
pub(crate) struct Query {
    pub url: String,
    pub headers: Pairs,
    pub ignore_search: bool,
    pub ignore_vary: bool,
}

#[derive(Default)]
struct All {
    /// The caches of an origin in the order that they were made in.
    names: HashMap<String, Vec<(Vec<u16>, u64)>>,
    caches: HashMap<u64, Cache>,
    last: u64,
}
#[derive(Default)]
struct Cache {
    entries: Vec<Entry>,
    log: Option<Log>,
    /// What tells its log from others of the origin.
    key: u64,
}
/// Changes of a cache as they are stored.
enum Change {
    /// An entry that no other matches.
    Add(Entry),
    Put(Entry),
    Remove(Query),
}
packs! {
    Entry { url, headers, vary, request, response }
    Query { url, headers, ignore_search, ignore_vary }
}
choices!(Change { Add(e), Put(e), Remove(q) });

impl Cache {
    fn apply(&mut self, c: Change) {
        match c {
            Change::Add(e) => self.entries.push(e),
            Change::Put(e) => {
                let q = Query { url: e.url.clone(), headers: e.headers.clone(), ignore_search: false, ignore_vary: false };
                self.entries.retain(|x| !q.finds(x));
                self.entries.push(e);
            }
            Change::Remove(q) => self.entries.retain(|e| !q.finds(e)),
        }
    }
    fn note(&mut self, c: Change) {
        let Some(mut l) = self.log.take() else { return self.apply(c) };
        // It is packed before it is done, as that needs it.
        let b = pack(&c);
        self.apply(c);
        l.add(&Raw(b), || self.entries.iter().map(|e| [vec![0], pack(e)].concat()).collect());
        self.log = Some(l);
    }
}
/// Something that is packed already.
struct Raw(Vec<u8>);
impl rustium_gate::Pack for Raw {
    fn put(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0);
    }
    fn get(from: &mut &[u8]) -> Option<Raw> {
        Some(Raw(std::mem::take(from).to_vec()))
    }
}

impl All {
    /// Finds what an origin has stored earlier.
    fn wake(&mut self, origin: &str) {
        if self.names.contains_key(origin) {
            return;
        }
        let mut names = Vec::new();
        for (name, key) in Log::open::<Vec<(Vec<u16>, u64)>>(format!("caches\t{origin}")).and_then(|l| l.1.into_iter().last()).unwrap_or_default() {
            let Some((log, all)) = Log::open::<Change>(format!("cache\t{origin}\t{key}")) else { continue };
            let mut c = Cache { key, ..Cache::default() };
            all.into_iter().for_each(|x| c.apply(x));
            c.log = Some(log);
            self.last += 1;
            self.caches.insert(self.last, c);
            names.push((name, self.last));
        }
        self.names.insert(origin.to_string(), names);
    }
    fn write_names(&self, origin: &str) {
        let Some(mut l) = Log::new(format!("caches\t{origin}")) else { return };
        let all: Vec<(Vec<u16>, u64)> = self.names.get(origin).into_iter().flatten().filter_map(|(n, id)| Some((n.clone(), self.caches.get(id)?.key))).collect();
        l.renew(vec![pack(&all)]);
    }
    /// Those who still use a cache without a name do so in memory.
    fn forget(&mut self, id: u64) {
        if let Some(l) = self.caches.get_mut(&id).and_then(|c| c.log.take()) {
            l.remove();
        }
    }
}

fn all() -> MutexGuard<'static, All> {
    static ALL: LazyLock<Mutex<All>> = LazyLock::new(Default::default);
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

fn value(l: &Pairs, name: &str) -> Option<String> {
    let l: Vec<&str> = l.iter().filter(|h| h.0 == name).map(|h| h.1.as_str()).collect();
    (!l.is_empty()).then(|| l.join(", "))
}

impl Query {
    fn finds(&self, e: &Entry) -> bool {
        let part = |u: &str| if self.ignore_search { u.split('?').next().unwrap_or(u).to_string() } else { u.to_string() };
        part(&self.url) == part(&e.url) && (self.ignore_vary || e.vary.iter().all(|n| n != "*" && value(&self.headers, n) == value(&e.headers, n)))
    }
}

/// The number of the cache with a name, if there is one or it is to be made.
pub(crate) fn open(origin: &str, name: &[u16], make: bool) -> Option<u64> {
    let mut a = all();
    a.wake(origin);
    if let Some(c) = a.names.get(origin).and_then(|l| l.iter().find(|c| c.0 == name)) {
        return Some(c.1);
    }
    if !make {
        return None;
    }
    a.last += 1;
    let id = a.last;
    let key = a.names[origin].iter().filter_map(|c| Some(a.caches.get(&c.1)?.key)).max().unwrap_or(0) + 1;
    a.names.entry(origin.to_string()).or_default().push((name.to_vec(), id));
    let mut log = Log::new(format!("cache\t{origin}\t{key}"));
    if let Some(l) = &mut log {
        l.renew(Vec::new());
    }
    a.caches.insert(id, Cache { key, log, ..Cache::default() });
    a.write_names(origin);
    Some(id)
}
/// Takes the name away. Those who have the cache can go on with it.
pub(crate) fn delete(origin: &str, name: &[u16]) -> bool {
    let mut a = all();
    a.wake(origin);
    let Some(l) = a.names.get_mut(origin) else { return false };
    let Some(i) = l.iter().position(|c| c.0 == name) else { return false };
    let id = l.remove(i).1;
    a.write_names(origin);
    a.forget(id);
    true
}
pub(crate) fn names(origin: &str) -> Vec<Vec<u16>> {
    let mut a = all();
    a.wake(origin);
    a.names.get(origin).map(|l| l.iter().map(|c| c.0.clone()).collect()).unwrap_or_default()
}

/// Adds entries in place of those that they match.
pub(crate) fn put(id: u64, new: Vec<Entry>) {
    let mut a = all();
    let c = a.caches.entry(id).or_default();
    new.into_iter().for_each(|e| c.note(Change::Put(e)));
}
/// About how many bytes the caches of an origin take.
pub(crate) fn used(origin: &str) -> usize {
    fn item(i: &Item) -> usize {
        match i {
            Item::Latin(s) => s.len(),
            Item::Text(s) => s.len() * 2,
            Item::Bytes(b) => b.len(),
            _ => 8,
        }
    }
    let mut a = all();
    a.wake(origin);
    let l = a.names.get(origin).into_iter().flatten().filter_map(|c| Some((&c.0, &a.caches.get(&c.1)?.entries)));
    l.map(|(n, l)| 256 + n.len() + l.iter().flat_map(|e| e.request.iter().chain(&e.response)).map(item).sum::<usize>()).sum()
}
pub(crate) fn clear(origin: &str) {
    let mut a = all();
    a.wake(origin);
    for (_, id) in a.names.insert(origin.to_string(), Vec::new()).unwrap_or_default() {
        a.forget(id);
    }
    a.write_names(origin);
}
/// The responses or requests that match, or all of them.
pub(crate) fn find(id: u64, q: Option<&Query>, requests: bool, first: bool) -> Vec<Vec<Item>> {
    let a = all();
    let l = a.caches.get(&id).into_iter().flat_map(|c| &c.entries).filter(|e| q.is_none_or(|q| q.finds(e)));
    l.take(if first { 1 } else { usize::MAX }).map(|e| if requests { e.request.clone() } else { e.response.clone() }).collect()
}
pub(crate) fn remove(id: u64, q: Query) -> bool {
    let mut a = all();
    let Some(c) = a.caches.get_mut(&id).filter(|c| c.entries.iter().any(|e| q.finds(e))) else { return false };
    c.note(Change::Remove(q));
    true
}
