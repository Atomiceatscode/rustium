//! The databases of IndexedDB. Pages and workers of an origin share them, so
//! they are kept in one place for the whole program, and in logs for the next
//! time (`saved.rs`).
//!
//! What names, key paths and values mean is up to the boot code. Here a key
//! is a string of bytes that sorts like the key does, none of which is the
//! beginning of another, and a value is a list of items (`post::Item`). This
//! file keeps the records, decides when connections and transactions may
//! begin, and takes back what an aborted transaction has done.

use crate::fetcher::{Kind, Payload};
use crate::post::{Address, Item};
use crate::saved::{is_kept, Log};
use rustium_gate::{choices, pack, packs};
use rustium_gate::keep;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use rustium_dom::quick::{HashMap, HashSet};
use std::ops::Bound;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

pub(crate) type Key = Vec<u8>;
/// Origin and name.
type Name = (String, Key);

#[derive(Default)]
struct Shared {
    dbs: HashMap<Name, Db>,
    /// The database that a connection, transaction or request belongs to.
    homes: HashMap<u64, Name>,
    last: u64,
    /// The origins whose databases from earlier are there.
    awake: HashSet<String>,
}

#[derive(Default)]
struct Db {
    /// Zero if it does not exist.
    version: f64,
    /// What the boot code knows of the stores.
    schema: Arc<Vec<Item>>,
    stores: HashMap<u32, Store>,
    connections: Vec<Connection>,
    /// Requests to open or delete it, which are served in turn.
    requests: VecDeque<Request>,
    /// Live transactions, in the order in which they were made.
    transactions: Vec<Transaction>,
    log: Option<Log>,
}

/// What the log of a database consists of. Each of its parts is a list of
/// these that has to be done as a whole.
enum Change {
    /// The version, the schema, and for each store its number, the next number
    /// of its key generator, and its indexes. All records are gone.
    Shape(f64, Arc<Vec<Item>>, Vec<(u32, f64, Vec<(u32, bool)>)>),
    Put(u32, Key, Arc<Record>),
    Remove(u32, Key),
    Next(u32, f64),
}
choices!(Change { Shape(v, i, s), Put(s, k, r), Remove(s, k), Next(s, n) });
packs!(Record { value, entries });
fn log_name(origin: &str, name: &Key) -> String {
    let hex: String = name.iter().map(|b| format!("{b:02x}")).collect();
    format!("idb\t{origin}\t{hex}")
}

#[derive(Clone, Default)]
struct Store {
    /// The next number of the key generator.
    next: f64,
    records: BTreeMap<Key, Arc<Record>>,
    indexes: HashMap<u32, Index>,
}
#[derive(Clone, Default)]
struct Index {
    unique: bool,
    /// Pairs of the key in the index and the key of the record.
    entries: BTreeSet<(Key, Key)>,
}
#[derive(Clone)]
pub(crate) struct Record {
    pub value: Arc<Vec<Item>>,
    /// Its keys in the indexes.
    entries: Vec<(u32, Key)>,
}

struct Connection {
    id: u64,
    client: u64,
    owner: Address,
    closing: bool,
}
struct Request {
    id: u64,
    client: u64,
    owner: Address,
    /// Nothing to take what is there.
    version: Option<f64>,
    delete: bool,
    /// Whether other connections were asked to close, which of them have not
    /// heard of it yet, and whether the request knows that it has to wait.
    asked: bool,
    unheard: HashSet<u64>,
    blocked: bool,
    /// Whether it is being served.
    running: bool,
}
struct Transaction {
    id: u64,
    client: u64,
    connection: u64,
    owner: Address,
    scope: Vec<u32>,
    write: bool,
    started: bool,
    undo: Vec<Undo>,
    /// How everything was, for one that changes the version.
    before: Option<Box<(f64, Arc<Vec<Item>>, HashMap<u32, Store>)>>,
}
enum Undo {
    Record(u32, Key, Option<Arc<Record>>),
    Next(u32, f64),
}

/// News for the boot code, told once the lock is free.
type News = Vec<(Address, Vec<Item>)>;

fn shared() -> MutexGuard<'static, Shared> {
    static SHARED: LazyLock<Mutex<Shared>> = LazyLock::new(Default::default);
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}
fn tell(news: News) {
    for (to, items) in news {
        to.send(Kind::Idb, Payload::News(items));
    }
}
fn word(s: &str) -> Item {
    Item::Latin(s.as_bytes().into())
}
fn num(n: impl Into<f64>) -> Item {
    Item::Num(n.into())
}
fn id(n: u64) -> Item {
    Item::Num(n as f64)
}

impl Shared {
    fn fresh(&mut self) -> u64 {
        self.last += 1;
        self.last
    }
    /// Finds the databases that an origin has stored earlier.
    fn wake(&mut self, origin: &str) {
        if !self.awake.insert(origin.to_string()) || !is_kept(origin) {
            return;
        }
        for full in keep::list(&format!("idb\t{origin}\t")) {
            let hex = full.rsplit('\t').next().unwrap_or("");
            let name: Key = (0..hex.len() / 2).filter_map(|i| u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()).collect();
            let Some((log, all)) = Log::open::<Vec<Change>>(full.clone()) else { return };
            let mut db = Db::default();
            all.into_iter().flatten().for_each(|c| db.apply(c));
            if db.version > 0.0 {
                db.log = Some(log);
                self.dbs.insert((origin.to_string(), name), db);
            }
        }
    }
    fn db_of(&mut self, id: u64) -> Option<&mut Db> {
        self.dbs.get_mut(self.homes.get(&id)?)
    }

    /// Serves the requests to open or delete a database that are next.
    fn pump(&mut self, name: &Name, news: &mut News) {
        loop {
            let new = self.last + 1;
            let Some(db) = self.dbs.get_mut(name) else { return };
            let Some(r) = db.requests.front_mut().filter(|r| !r.running) else { break };
            let wanted = r.version.unwrap_or(db.version.max(1.0));
            if !r.delete && wanted <= db.version {
                let owner = r.owner.clone();
                let mut items = vec![word("opened"), id(r.id)];
                if wanted < db.version {
                    items = vec![word("refused"), id(r.id), num(db.version)];
                    db.requests.pop_front();
                } else {
                    r.running = true;
                    items.extend([id(new), num(db.version)]);
                    items.extend(db.schema.iter().cloned());
                    db.connections.push(Connection { id: new, client: r.client, owner: owner.clone(), closing: false });
                    self.last = new;
                    self.homes.insert(new, name.clone());
                }
                news.push((owner, items));
                continue;
            }
            // All others have to be gone.
            let target = if r.delete { Item::Null } else { num(wanted) };
            if !r.asked {
                r.asked = true;
                for c in db.connections.iter().filter(|c| !c.closing) {
                    r.unheard.insert(c.id);
                    news.push((c.owner.clone(), vec![word("versionchange"), id(c.id), num(db.version), target.clone(), id(r.id)]));
                }
            }
            if !r.unheard.is_empty() {
                break;
            }
            if !db.connections.is_empty() {
                if !r.blocked && db.connections.iter().any(|c| !c.closing) {
                    r.blocked = true;
                    news.push((r.owner.clone(), vec![word("blocked"), id(r.id), num(db.version), target]));
                }
                break;
            }
            r.running = true;
            if r.delete {
                news.push((r.owner.clone(), vec![word("deleted"), id(r.id), num(db.version)]));
                (db.version, db.schema) = (0.0, Arc::default());
                db.stores.clear();
                if let Some(l) = db.log.take() {
                    l.remove();
                }
                continue;
            }
            let (connection, transaction) = (new, new + 1);
            self.last = transaction;
            let mut items = vec![word("upgrade"), id(r.id), id(connection), id(transaction), num(db.version), num(wanted)];
            items.extend(db.schema.iter().cloned());
            news.push((r.owner.clone(), items));
            db.connections.push(Connection { id: connection, client: r.client, owner: r.owner.clone(), closing: false });
            db.transactions.push(Transaction {
                id: transaction,
                client: r.client,
                connection,
                owner: r.owner.clone(),
                scope: Vec::new(),
                write: true,
                started: true,
                undo: Vec::new(),
                before: Some(Box::new((db.version, db.schema.clone(), db.stores.clone()))),
            });
            db.version = wanted;
            for i in [connection, transaction] {
                self.homes.insert(i, name.clone());
            }
            break;
        }
        let gone = |db: &Db| db.version == 0.0 && db.connections.is_empty() && db.requests.is_empty();
        if self.dbs.get(name).is_some_and(gone) {
            self.dbs.remove(name);
        }
    }
}

impl Db {
    fn apply(&mut self, c: Change) {
        match c {
            Change::Shape(version, schema, stores) => {
                let index = |(i, unique)| (i, Index { unique, entries: BTreeSet::new() });
                let store = |(n, next, indexes): (u32, f64, Vec<(u32, bool)>)| (n, Store { next, records: BTreeMap::new(), indexes: indexes.into_iter().map(index).collect() });
                (self.version, self.schema, self.stores) = (version, schema, stores.into_iter().map(store).collect());
            }
            Change::Put(s, k, r) => drop(self.stores.get_mut(&s).map(|s| s.set(&k, Some(r)))),
            Change::Remove(s, k) => drop(self.stores.get_mut(&s).map(|s| s.set(&k, None))),
            Change::Next(s, n) => {
                if let Some(s) = self.stores.get_mut(&s) {
                    s.next = n;
                }
            }
        }
    }
    /// All that there is, as parts for a log.
    fn whole(&self) -> Vec<Vec<u8>> {
        let store = |(n, s): (&u32, &Store)| (*n, s.next, s.indexes.iter().map(|(i, x)| (*i, x.unique)).collect());
        let shape = Change::Shape(self.version, self.schema.clone(), self.stores.iter().map(store).collect());
        let mut all = vec![pack(&vec![shape])];
        for (n, s) in &self.stores {
            all.extend(s.records.iter().map(|(k, r)| pack(&vec![Change::Put(*n, k.clone(), r.clone())])));
        }
        all
    }
    /// Writes down what a transaction has changed.
    fn note(&mut self, t: &Transaction, name: &Name) {
        if !is_kept(&name.0) {
            return;
        }
        let mut log = self.log.take();
        if t.before.is_some() {
            log = Log::new(log_name(&name.0, &name.1));
            if let Some(l) = &mut log {
                l.renew(self.whole());
            }
        } else if let Some(l) = log.as_mut().filter(|_| !t.undo.is_empty()) {
            let mut seen = HashSet::default();
            let mut all = Vec::new();
            for u in &t.undo {
                match u {
                    Undo::Record(s, k, _) if seen.insert((*s, Some(k))) => {
                        let now = self.stores.get(s).and_then(|x| x.records.get(k));
                        all.push(now.map_or_else(|| Change::Remove(*s, k.clone()), |r| Change::Put(*s, k.clone(), r.clone())));
                    }
                    Undo::Next(s, _) if seen.insert((*s, None)) => all.extend(self.stores.get(s).map(|x| Change::Next(*s, x.next))),
                    _ => {}
                }
            }
            l.add(&all, || self.whole());
        }
        self.log = log;
    }

    /// Starts the transactions that nothing stands in the way of any more.
    fn schedule(&mut self, news: &mut News) {
        for i in 0..self.transactions.len() {
            let (before, rest) = self.transactions.split_at_mut(i);
            let t = &mut rest[0];
            let clash = |o: &Transaction| (o.write || t.write) && (o.before.is_some() || o.scope.iter().any(|s| t.scope.contains(s)));
            if !t.started && !before.iter().any(clash) {
                t.started = true;
                news.push((t.owner.clone(), vec![word("start"), id(t.id)]));
            }
        }
    }

    /// Lets connections go that were closed and have nothing left to do.
    fn sweep(&mut self) {
        let Db { connections, transactions, requests, .. } = self;
        connections.retain(|c| !c.closing || transactions.iter().any(|t| t.connection == c.id));
        for r in requests {
            r.unheard.retain(|u| connections.iter().any(|c| c.id == *u && !c.closing));
        }
    }

    /// Ends a transaction and takes back what it did if it was not good.
    fn end(&mut self, tx: u64, good: bool, name: &Name) {
        let Some(i) = self.transactions.iter().position(|t| t.id == tx) else { return };
        let t = self.transactions.remove(i);
        if good {
            return self.note(&t, name);
        }
        if let Some(b) = t.before {
            (self.version, self.schema, self.stores) = *b;
            return;
        }
        for u in t.undo.into_iter().rev() {
            match u {
                Undo::Record(store, key, old) => {
                    if let Some(s) = self.stores.get_mut(&store) {
                        s.set(&key, old);
                    }
                }
                Undo::Next(store, n) => {
                    if let Some(s) = self.stores.get_mut(&store) {
                        s.next = n;
                    }
                }
            }
        }
    }
}

impl Store {
    /// Puts a record in the place of another one, also in the indexes.
    fn set(&mut self, key: &Key, new: Option<Arc<Record>>) -> Option<Arc<Record>> {
        let old = match &new {
            Some(r) => self.records.insert(key.clone(), r.clone()),
            None => self.records.remove(key),
        };
        for (i, k) in old.iter().flat_map(|r| &r.entries) {
            if let Some(ix) = self.indexes.get_mut(i) {
                ix.entries.remove(&(k.clone(), key.clone()));
            }
        }
        for (i, k) in new.iter().flat_map(|r| &r.entries) {
            if let Some(ix) = self.indexes.get_mut(i) {
                ix.entries.insert((k.clone(), key.clone()));
            }
        }
        old
    }
    /// Whether another record already has a key that has to be unique.
    fn is_taken(&self, index: u32, k: &Key, own: &Key) -> bool {
        self.indexes.get(&index).filter(|i| i.unique).is_some_and(|i| {
            i.entries.range((k.clone(), Vec::new())..(after(k), Vec::new())).any(|e| e.1 != *own)
        })
    }
}

/// Something behind every pair with this key and before any larger key.
fn after(k: &Key) -> Key {
    let mut k = k.clone();
    k.push(0xff);
    k
}

/// A part of all keys. Bounds that are missing do not limit it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Range {
    pub low: Option<Key>,
    pub high: Option<Key>,
    pub low_open: bool,
    pub high_open: bool,
}

/// What to look for in a store or index.
#[derive(Clone, Debug, Default)]
pub(crate) struct Scan {
    pub range: Range,
    pub reverse: bool,
    /// Only the first record for each key of an index.
    pub unique: bool,
    /// A place to go on from, by key and key of the record, and whether what
    /// is there counts.
    pub from: Option<(Key, Key, bool)>,
    pub most: usize,
}

/// The key, the key of the record, and the record.
pub(crate) type Found = (Key, Key, Arc<Record>);

impl Store {
    fn scan(&self, index: Option<u32>, s: &Scan) -> Vec<Found> {
        let Some(ix) = index else { return self.scan_records(s) };
        let Some(ix) = self.indexes.get(&ix) else { return Vec::new() };
        let mut low = Bound::Unbounded;
        if let Some(k) = &s.range.low {
            low = Bound::Included((if s.range.low_open { after(k) } else { k.clone() }, Vec::new()));
        }
        let mut high = Bound::Unbounded;
        if let Some(k) = &s.range.high {
            high = Bound::Excluded((if s.range.high_open { k.clone() } else { after(k) }, Vec::new()));
        }
        if let Some((k, p, at)) = &s.from {
            let whole = s.unique && !at;
            if s.reverse {
                let place = if whole { Bound::Excluded((k.clone(), Vec::new())) } else if *at { Bound::Included((k.clone(), p.clone())) } else { Bound::Excluded((k.clone(), p.clone())) };
                high = tighter(high, place, true);
            } else {
                let place = if whole { Bound::Included((after(k), Vec::new())) } else if *at { Bound::Included((k.clone(), p.clone())) } else { Bound::Excluded((k.clone(), p.clone())) };
                low = tighter(low, place, false);
            }
        }
        if is_empty(&low, &high) {
            return Vec::new();
        }
        let mut out: Vec<Found> = Vec::new();
        let all = ix.entries.range((low, high));
        let all: Box<dyn Iterator<Item = &(Key, Key)>> = if s.reverse { Box::new(all.rev()) } else { Box::new(all) };
        for (k, p) in all {
            let Some(r) = self.records.get(p) else { continue };
            if s.unique && out.last().is_some_and(|o| o.0 == *k) {
                // Backwards, the first record comes last.
                if s.reverse {
                    out.pop();
                } else {
                    continue;
                }
            } else if out.len() >= s.most {
                break;
            }
            out.push((k.clone(), p.clone(), r.clone()));
        }
        out
    }

    fn scan_records(&self, s: &Scan) -> Vec<Found> {
        let bound = |k: &Option<Key>, open: bool| match k {
            None => Bound::Unbounded,
            Some(k) if open => Bound::Excluded(k.clone()),
            Some(k) => Bound::Included(k.clone()),
        };
        let mut low = bound(&s.range.low, s.range.low_open);
        let mut high = bound(&s.range.high, s.range.high_open);
        if let Some((k, _, at)) = &s.from {
            let place = if *at { Bound::Included(k.clone()) } else { Bound::Excluded(k.clone()) };
            if s.reverse { high = tighter(high, place, true) } else { low = tighter(low, place, false) }
        }
        if is_empty(&low, &high) {
            return Vec::new();
        }
        let all = self.records.range((low, high));
        let found = |(k, r): (&Key, &Arc<Record>)| (k.clone(), k.clone(), r.clone());
        if s.reverse { all.rev().take(s.most).map(found).collect() } else { all.take(s.most).map(found).collect() }
    }
}

/// The narrower of two bounds at the same end.
fn tighter<T: Ord>(a: Bound<T>, b: Bound<T>, high: bool) -> Bound<T> {
    let (x, y) = match (&a, &b) {
        (Bound::Unbounded, _) => return b,
        (_, Bound::Unbounded) => return a,
        (Bound::Included(x) | Bound::Excluded(x), Bound::Included(y) | Bound::Excluded(y)) => (x, y),
    };
    let order = if high { y.cmp(x) } else { x.cmp(y) };
    match order {
        std::cmp::Ordering::Less => b,
        std::cmp::Ordering::Greater => a,
        std::cmp::Ordering::Equal => if matches!(a, Bound::Excluded(_)) { a } else { b },
    }
}
/// Whether nothing can be between two bounds, for which `range` would panic.
fn is_empty<T: Ord>(low: &Bound<T>, high: &Bound<T>) -> bool {
    match (low, high) {
        (Bound::Included(a), Bound::Included(b)) => a > b,
        (Bound::Included(a) | Bound::Excluded(a), Bound::Included(b) | Bound::Excluded(b)) => a >= b,
        _ => false,
    }
}

// ---- what clients do ----------------------------------------------------

/// Stands for a page or worker. What it has open ends with it.
pub(crate) struct Client(u64);
impl Default for Client {
    fn default() -> Self {
        Client(0)
    }
}
impl Client {
    fn id(&mut self) -> u64 {
        if self.0 == 0 {
            self.0 = shared().fresh();
        }
        self.0
    }

    /// Asks to open a database, or to delete it. Gives the number of the
    /// request.
    pub fn open(&mut self, owner: Address, origin: String, name: Key, version: Option<f64>, delete: bool) -> u64 {
        let client = self.id();
        let mut s = shared();
        s.wake(&origin);
        let id = s.fresh();
        let name = (origin, name);
        s.homes.insert(id, name.clone());
        let r = Request { id, client, owner, version, delete, asked: false, unheard: HashSet::default(), blocked: false, running: false };
        s.dbs.entry(name.clone()).or_default().requests.push_back(r);
        let mut news = News::new();
        s.pump(&name, &mut news);
        drop(s);
        tell(news);
        id
    }

    /// Makes a transaction for some stores.
    pub fn begin(&mut self, owner: Address, connection: u64, scope: Vec<u32>, write: bool) -> u64 {
        let client = self.id();
        let mut s = shared();
        let id = s.fresh();
        let Some(name) = s.homes.get(&connection).cloned() else { return 0 };
        s.homes.insert(id, name.clone());
        let mut news = News::new();
        if let Some(db) = s.dbs.get_mut(&name) {
            db.transactions.push(Transaction { id, client, connection, owner, scope, write, started: false, undo: Vec::new(), before: None });
            db.schedule(&mut news);
        }
        drop(s);
        tell(news);
        id
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        if self.0 == 0 {
            return;
        }
        let me = self.0;
        let mut s = shared();
        let mut news = News::new();
        let names: Vec<Name> = s.dbs.keys().cloned().collect();
        for n in names {
            let Some(db) = s.dbs.get_mut(&n) else { continue };
            let mine: Vec<u64> = db.transactions.iter().filter(|t| t.client == me).map(|t| t.id).collect();
            let any = !mine.is_empty() || db.connections.iter().any(|c| c.client == me) || db.requests.iter().any(|r| r.client == me);
            if !any {
                continue;
            }
            mine.into_iter().for_each(|t| db.end(t, false, &n));
            db.connections.iter_mut().filter(|c| c.client == me).for_each(|c| c.closing = true);
            db.requests.retain(|r| r.client != me);
            db.sweep();
            db.schedule(&mut news);
            s.pump(&n, &mut news);
        }
        drop(s);
        tell(news);
    }
}

/// Deletes all databases of a storage, whoever uses them.
pub(crate) fn clear(origin: &str) {
    let mut s = shared();
    s.wake(origin);
    let mut news = News::new();
    let names: Vec<Name> = s.dbs.keys().filter(|n| n.0 == origin).cloned().collect();
    for n in names {
        let Some(db) = s.dbs.get_mut(&n) else { continue };
        for t in db.transactions.iter().map(|t| t.id).collect::<Vec<_>>() {
            db.end(t, false, &n);
        }
        news.extend(db.connections.drain(..).map(|c| (c.owner, vec![word("lost"), id(c.id)])));
        (db.version, db.schema) = (0.0, Arc::default());
        db.stores.clear();
        if let Some(l) = db.log.take() {
            l.remove();
        }
        db.requests.retain(|r| !r.running);
        db.requests.iter_mut().for_each(|r| r.unheard.clear());
        s.pump(&n, &mut news);
    }
    drop(s);
    tell(news);
}

fn change<T: Default>(id: u64, f: impl FnOnce(&mut Db) -> T) -> T {
    let mut s = shared();
    let Some(name) = s.homes.get(&id).cloned() else { return T::default() };
    let mut news = News::new();
    let r = match s.dbs.get_mut(&name) {
        Some(db) => {
            let r = f(db);
            db.sweep();
            db.schedule(&mut news);
            r
        }
        None => T::default(),
    };
    s.pump(&name, &mut news);
    drop(s);
    tell(news);
    r
}

/// A connection has heard that somebody wants it to close.
pub(crate) fn heard(request: u64, connection: u64) {
    change(request, |db| {
        if let Some(r) = db.requests.iter_mut().find(|r| r.id == request) {
            r.unheard.remove(&connection);
        }
    });
}
/// The page is done with a request to open or delete.
pub(crate) fn served(request: u64) {
    change(request, |db| db.requests.retain(|r| r.id != request));
    shared().homes.remove(&request);
}
/// Closes a connection once its transactions are over.
pub(crate) fn close(connection: u64) {
    change(connection, |db| {
        if let Some(c) = db.connections.iter_mut().find(|c| c.id == connection) {
            c.closing = true;
        }
    });
}
pub(crate) fn end(tx: u64, good: bool) {
    let Some(name) = shared().homes.get(&tx).cloned() else { return };
    change(tx, |db| db.end(tx, good, &name));
    shared().homes.remove(&tx);
}
/// Names and versions of the databases of an origin.
pub(crate) fn list(origin: &str) -> Vec<(Key, f64)> {
    let mut s = shared();
    s.wake(origin);
    let mut l: Vec<(Key, f64)> = s
        .dbs
        .iter()
        .filter(|(n, d)| n.0 == origin && d.version > 0.0)
        .map(|(n, d)| {
            // A new version counts only once its transaction is through.
            let old = d.transactions.iter().find_map(|t| t.before.as_ref()).map(|b| b.0);
            (n.1.clone(), old.unwrap_or(d.version))
        })
        .filter(|d| d.1 > 0.0)
        .collect();
    l.sort_by(|a, b| a.0.cmp(&b.0));
    l
}
/// Keeps what the boot code knows of the stores.
pub(crate) fn set_schema(tx: u64, schema: Vec<Item>) {
    if let Some(db) = shared().db_of(tx) {
        db.schema = Arc::new(schema);
    }
}

/// Does something with a store of a live transaction. Changes of records are
/// noted so that they can be taken back.
fn with<T>(tx: u64, store: u32, f: impl FnOnce(&mut Store, &mut Vec<Undo>) -> T) -> Option<T> {
    let mut s = shared();
    let db = s.db_of(tx)?;
    let t = db.transactions.iter_mut().find(|t| t.id == tx)?;
    let r = f(db.stores.get_mut(&store)?, &mut t.undo);
    if t.before.is_some() {
        t.undo.clear();
    }
    Some(r)
}

pub(crate) fn new_store(tx: u64, store: u32) {
    if let Some(db) = shared().db_of(tx) {
        db.stores.insert(store, Store { next: 1.0, ..Store::default() });
    }
}
pub(crate) fn drop_store(tx: u64, store: u32) {
    if let Some(db) = shared().db_of(tx) {
        db.stores.remove(&store);
    }
}
pub(crate) fn new_index(tx: u64, store: u32, index: u32, unique: bool) {
    with(tx, store, |s, _| s.indexes.insert(index, Index { unique, entries: BTreeSet::new() }));
}
pub(crate) fn drop_index(tx: u64, store: u32, index: u32) {
    with(tx, store, |s, _| {
        s.indexes.remove(&index);
        for r in s.records.values_mut().filter(|r| r.entries.iter().any(|e| e.0 == index)) {
            Arc::make_mut(r).entries.retain(|e| e.0 != index);
        }
    });
}
/// Adds keys of a record that is there to a new index. Returns false if one
/// is taken.
pub(crate) fn index_record(tx: u64, store: u32, index: u32, key: &Key, keys: Vec<Key>) -> bool {
    with(tx, store, |s, _| {
        if keys.iter().any(|k| s.is_taken(index, k, key)) {
            return false;
        }
        let Some(mut r) = s.records.get(key).cloned() else { return true };
        Arc::make_mut(&mut r).entries.extend(keys.into_iter().map(|k| (index, k)));
        s.set(key, Some(r));
        true
    })
    .unwrap_or(true)
}

/// Stores a record. Returns false if its key, or one for an index, is taken.
/// The origin or bucket that a transaction works for.
pub(crate) fn storage_of(tx: u64) -> Option<String> {
    shared().homes.get(&tx).map(|n| n.0.clone())
}
pub(crate) fn put(tx: u64, store: u32, key: Key, value: Vec<Item>, entries: Vec<(u32, Key)>, only_new: bool) -> bool {
    with(tx, store, |s, undo| {
        if only_new && s.records.contains_key(&key) || entries.iter().any(|(i, k)| s.is_taken(*i, k, &key)) {
            return false;
        }
        let old = s.set(&key, Some(Arc::new(Record { value: Arc::new(value), entries })));
        undo.push(Undo::Record(store, key, old));
        true
    })
    .unwrap_or(false)
}
pub(crate) fn remove(tx: u64, store: u32, range: Range) {
    with(tx, store, |s, undo| {
        let all = Scan { range, most: usize::MAX, ..Scan::default() };
        for (key, ..) in s.scan_records(&all) {
            let old = s.set(&key, None);
            undo.push(Undo::Record(store, key, old));
        }
    });
}
pub(crate) fn scan(tx: u64, store: u32, index: Option<u32>, s: &Scan) -> Vec<Found> {
    with(tx, store, |store, _| store.scan(index, s)).unwrap_or_default()
}
pub(crate) fn count(tx: u64, store: u32, index: Option<u32>, range: Range) -> usize {
    with(tx, store, |s, _| match index {
        None if range.low.is_none() && range.high.is_none() => s.records.len(),
        _ => s.scan(index, &Scan { range, most: usize::MAX, ..Scan::default() }).len(),
    })
    .unwrap_or(0)
}
/// The next number of the key generator, which is set if there is a new one.
pub(crate) fn next_key(tx: u64, store: u32, new: Option<f64>) -> f64 {
    with(tx, store, |s, undo| {
        let old = s.next;
        if let Some(n) = new {
            undo.push(Undo::Next(store, old));
            s.next = n;
        }
        old
    })
    .unwrap_or(1.0)
}

/// About how many bytes the databases of an origin take.
pub(crate) fn used(origin: &str) -> usize {
    fn item(i: &Item) -> usize {
        match i {
            Item::Latin(s) => s.len() + 4,
            Item::Text(s) => s.len() * 2 + 4,
            Item::Bytes(b) => b.len() + 4,
            _ => 8,
        }
    }
    let mut s = shared();
    s.wake(origin);
    let own = s.dbs.iter().filter(|(n, d)| n.0 == origin && d.version > 0.0);
    own.map(|(_, d)| {
        let records = d.stores.values().flat_map(|s| s.records.values());
        1024 + records.map(|r| 32 + r.value.iter().map(item).sum::<usize>()).sum::<usize>()
    }).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetcher::{LoadId, Reply};
    use std::sync::mpsc::{channel, Receiver};

    fn page() -> (Address, Receiver<Reply>) {
        let (tx, rx) = channel();
        (Address { deliver: Arc::new(move |r| drop(tx.send(r))), load: LoadId(1) }, rx)
    }
    /// The kinds of news that came, and the numbers after them.
    fn news(rx: &Receiver<Reply>) -> Vec<(String, Vec<f64>)> {
        let read = |r: Reply| {
            let Ok(Payload::News(l)) = r.result else { panic!("other news") };
            let Item::Latin(w) = &l[0] else { panic!("no word") };
            let n = l[1..].iter().filter_map(|i| if let Item::Num(n) = i { Some(*n) } else { None }).collect();
            (String::from_utf8_lossy(w).into_owned(), n)
        };
        rx.try_iter().map(read).collect()
    }
    fn open(c: &mut Client, to: &Address, rx: &Receiver<Reply>, name: &str) -> (u64, u64) {
        let r = c.open(to.clone(), "test".into(), name.into(), None, false);
        let l = news(rx);
        assert_eq!(l[0].0, "upgrade");
        let (conn, tx) = (l[0].1[1] as u64, l[0].1[2] as u64);
        new_store(tx, 1);
        new_store(tx, 2);
        new_index(tx, 1, 5, true);
        end(tx, true);
        served(r);
        (conn, tx)
    }

    #[test]
    fn transactions_wait_for_each_other() {
        let ((to, rx), mut c) = (page(), Client::default());
        let (conn, _) = open(&mut c, &to, &rx, "a");
        let started = || news(&rx).into_iter().filter(|n| n.0 == "start").map(|n| n.1[0] as u64).collect::<Vec<_>>();
        let a = c.begin(to.clone(), conn, vec![1], true);
        let b = c.begin(to.clone(), conn, vec![1, 2], false);
        let d = c.begin(to.clone(), conn, vec![2], false);
        assert_eq!(started(), [a, d]);
        end(a, true);
        assert_eq!(started(), [b]);
        end(b, true);
        end(d, true);
    }

    #[test]
    fn aborting_restores_records_and_indexes() {
        let ((to, rx), mut c) = (page(), Client::default());
        let (conn, _) = open(&mut c, &to, &rx, "b");
        let one = |k: u8, i: u8| (vec![k], vec![Item::Num(k as f64)], vec![(5, vec![i])]);
        let t = c.begin(to.clone(), conn, vec![1], true);
        for (k, v, e) in [one(1, 9), one(2, 8)] {
            assert!(put(t, 1, k, v, e, true));
        }
        let (k, v, e) = one(3, 8);
        assert!(!put(t, 1, k, v, e, false), "the index is unique");
        end(t, true);
        let all = Scan { most: 10, ..Scan::default() };
        let t = c.begin(to.clone(), conn, vec![1], true);
        remove(t, 1, Range::default());
        assert!(scan(t, 1, Some(5), &all).is_empty());
        next_key(t, 1, Some(7.0));
        end(t, false);
        let t = c.begin(to, conn, vec![1], false);
        let keys: Vec<u8> = scan(t, 1, Some(5), &all).into_iter().map(|f| f.1[0]).collect();
        assert_eq!(keys, [2, 1]);
        assert_eq!(next_key(t, 1, None), 1.0);
        end(t, true);
    }

    #[test]
    fn a_new_version_waits_for_old_connections() {
        let ((to, rx), mut c, mut d) = (page(), Client::default(), Client::default());
        let (conn, _) = open(&mut c, &to, &rx, "c");
        let r = d.open(to.clone(), "test".into(), b"c".to_vec(), Some(2.0), false);
        assert_eq!(news(&rx)[0].0, "versionchange");
        heard(r, conn);
        assert_eq!(news(&rx)[0].0, "blocked");
        drop(c);
        assert_eq!(news(&rx)[0].0, "upgrade");
        // An upgrade that is cut off leaves the old version.
        drop(d);
        assert_eq!(list("test").into_iter().find(|l| l.0 == b"c").unwrap().1, 1.0);
    }

    #[test]
    fn directions_of_an_index() {
        let ((to, rx), mut c) = (page(), Client::default());
        let (conn, _) = open(&mut c, &to, &rx, "d");
        let t = c.begin(to, conn, vec![2], true);
        new_index(t, 2, 6, false);
        for (k, i) in [(1, 1), (2, 1), (3, 2), (4, 2)] {
            put(t, 2, vec![k], Vec::new(), vec![(6, vec![i])], true);
        }
        let run = |reverse, unique, from| {
            let s = Scan { reverse, unique, from, most: 10, ..Scan::default() };
            scan(t, 2, Some(6), &s).into_iter().map(|f| f.1[0]).collect::<Vec<_>>()
        };
        assert_eq!(run(false, false, None), [1, 2, 3, 4]);
        assert_eq!(run(true, false, None), [4, 3, 2, 1]);
        assert_eq!(run(false, true, None), [1, 3]);
        assert_eq!(run(true, true, None), [3, 1]);
        assert_eq!(run(false, false, Some((vec![1], vec![1], false))), [2, 3, 4]);
        assert_eq!(run(true, true, Some((vec![2], vec![3], false))), [1]);
        end(t, true);
    }
}
