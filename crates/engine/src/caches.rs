//! What `CacheStorage` keeps (Service Workers §5). Pages and workers in
//! different threads share it, so it is in one place for the whole program,
//! for as long as it runs. The boot code (`5-caches.js`) knows what requests
//! and responses look like; here they are only found again.

use crate::post::Item;
use std::collections::HashMap;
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
    caches: HashMap<u64, Vec<Entry>>,
    last: u64,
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
    if let Some(c) = a.names.get(origin).and_then(|l| l.iter().find(|c| c.0 == name)) {
        return Some(c.1);
    }
    if !make {
        return None;
    }
    a.last += 1;
    let id = a.last;
    a.names.entry(origin.to_string()).or_default().push((name.to_vec(), id));
    a.caches.insert(id, Vec::new());
    Some(id)
}
/// Takes the name away. Those who have the cache can go on with it.
pub(crate) fn delete(origin: &str, name: &[u16]) -> bool {
    let mut a = all();
    let Some(l) = a.names.get_mut(origin) else { return false };
    let n = l.len();
    l.retain(|c| c.0 != name);
    l.len() != n
}
pub(crate) fn names(origin: &str) -> Vec<Vec<u16>> {
    all().names.get(origin).map(|l| l.iter().map(|c| c.0.clone()).collect()).unwrap_or_default()
}

/// Adds entries in place of those that they match.
pub(crate) fn put(id: u64, new: Vec<Entry>) {
    let mut a = all();
    let l = a.caches.entry(id).or_default();
    for e in new {
        let q = Query { url: e.url.clone(), headers: e.headers.clone(), ignore_search: false, ignore_vary: false };
        l.retain(|x| !q.finds(x));
        l.push(e);
    }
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
    let a = all();
    let l = a.names.get(origin).into_iter().flatten().filter_map(|c| Some((&c.0, a.caches.get(&c.1)?)));
    l.map(|(n, l)| 256 + n.len() + l.iter().flat_map(|e| e.request.iter().chain(&e.response)).map(item).sum::<usize>()).sum()
}
pub(crate) fn clear(origin: &str) {
    all().names.remove(origin);
}
/// The responses or requests that match, or all of them.
pub(crate) fn find(id: u64, q: Option<&Query>, requests: bool, first: bool) -> Vec<Vec<Item>> {
    let a = all();
    let l = a.caches.get(&id).into_iter().flatten().filter(|e| q.is_none_or(|q| q.finds(e)));
    l.take(if first { 1 } else { usize::MAX }).map(|e| if requests { e.request.clone() } else { e.response.clone() }).collect()
}
pub(crate) fn remove(id: u64, q: &Query) -> bool {
    let mut a = all();
    let Some(l) = a.caches.get_mut(&id) else { return false };
    let n = l.len();
    l.retain(|e| !q.finds(e));
    l.len() != n
}
