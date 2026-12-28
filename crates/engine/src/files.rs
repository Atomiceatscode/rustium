//! Files that pages can work with: private ones of an origin or one of its
//! buckets, which live in memory and in logs for the next time (`saved.rs`),
//! and real ones that the user has picked. All pages and workers share them, so
//! they are kept in one place.

use crate::fetcher::LoadId;
use crate::saved::{is_kept, Log};
use rustium_gate::{choices, disk, keep, pack, packs};
use std::collections::BTreeMap;
use rustium_dom::quick::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// The name of a `DOMException`, or `TypeError`.
pub(crate) type Wrong = &'static str;
pub(crate) type Path = Vec<String>;

enum Node {
    File { bytes: Arc<Vec<u8>>, time: f64 },
    Dir(BTreeMap<String, Node>),
}
enum Place {
    Own(Node),
    /// A file or directory of the computer, and whether it may be changed.
    Real(PathBuf, bool),
}
struct Root {
    /// The storage that it belongs to; empty for real ones.
    key: String,
    place: Place,
    quota: Option<usize>,
    log: Option<Log>,
}
/// Changes of private files as they are stored.
enum Change {
    Dir(Path),
    /// The bytes of a new or changed file, and when that was.
    File(Path, Arc<Vec<u8>>, f64),
    Part(Path, usize, Vec<u8>, f64),
    Cut(Path, usize, f64),
    Remove(Path),
    Rename(Path, Path),
}
choices!(Change { Dir(p), File(p, b, t), Part(p, a, b, t), Cut(p, n, t), Remove(p), Rename(p, q) });
/// Somebody who uses a file so that others cannot do certain things to it.
struct Lock {
    id: u32,
    owner: LoadId,
    root: u32,
    path: Path,
    mode: String,
}
pub(crate) struct Record {
    pub kind: &'static str,
    /// Where it is seen from what is watched.
    pub path: Path,
    pub from: Option<Path>,
    /// Whether it is a directory; nothing if it is gone.
    pub dir: Option<bool>,
}
struct Watch {
    id: u32,
    owner: LoadId,
    root: u32,
    path: Path,
    deep: bool,
    news: Vec<Record>,
    tell: Box<dyn Fn() + Send>,
}
#[derive(Default)]
struct All {
    roots: Vec<Root>,
    locks: Vec<Lock>,
    watches: Vec<Watch>,
    last: u32,
}

fn all() -> MutexGuard<'static, All> {
    static ALL: LazyLock<Mutex<All>> = LazyLock::new(Default::default);
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}
fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}
fn io(e: std::io::Error) -> Wrong {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => "NotFoundError",
        PermissionDenied => "NoModificationAllowedError",
        DirectoryNotEmpty => "InvalidModificationError",
        AlreadyExists => "InvalidModificationError",
        NotADirectory | IsADirectory => "TypeMismatchError",
        _ => "InvalidStateError",
    }
}

impl Node {
    fn find(&self, path: &[String]) -> Option<&Node> {
        path.iter().try_fold(self, |n, p| if let Node::Dir(d) = n { d.get(p) } else { None })
    }
    fn find_mut(&mut self, path: &[String]) -> Option<&mut Node> {
        path.iter().try_fold(self, |n, p| if let Node::Dir(d) = n { d.get_mut(p) } else { None })
    }
    fn apply(&mut self, c: Change) -> Option<()> {
        match c {
            Change::Dir(p) => self.insert(&p, Node::Dir(BTreeMap::new()))?,
            Change::File(p, bytes, time) => self.insert(&p, Node::File { bytes, time })?,
            Change::Part(p, at, new, now) => {
                let Node::File { bytes, time } = self.find_mut(&p)? else { return None };
                let b = Arc::make_mut(bytes);
                b.resize(b.len().max(at + new.len()), 0);
                b[at..at + new.len()].copy_from_slice(&new);
                *time = now;
            }
            Change::Cut(p, n, now) => {
                let Node::File { bytes, time } = self.find_mut(&p)? else { return None };
                Arc::make_mut(bytes).resize(n, 0);
                *time = now;
            }
            Change::Remove(p) => drop(self.take(&p)?),
            Change::Rename(p, q) => {
                let n = self.take(&p)?;
                self.insert(&q, n)?;
            }
        }
        Some(())
    }
    fn insert(&mut self, path: &[String], new: Node) -> Option<()> {
        let (name, up) = path.split_last()?;
        let Node::Dir(d) = self.find_mut(up)? else { return None };
        d.insert(name.clone(), new);
        Some(())
    }
    /// Takes something out. The first directory leaves an empty one.
    fn take(&mut self, path: &[String]) -> Option<Node> {
        let Some((name, up)) = path.split_last() else { return Some(std::mem::replace(self, Node::Dir(BTreeMap::new()))) };
        let Node::Dir(d) = self.find_mut(up)? else { return None };
        d.remove(name)
    }
    /// All that is below, as parts for a log.
    fn whole(&self, at: &mut Path, out: &mut Vec<Vec<u8>>) {
        match self {
            Node::File { bytes, time } => out.push(pack(&Change::File(at.clone(), bytes.clone(), *time))),
            Node::Dir(d) => {
                if !at.is_empty() {
                    out.push(pack(&Change::Dir(at.clone())));
                }
                for (k, n) in d {
                    at.push(k.clone());
                    n.whole(at, out);
                    at.pop();
                }
            }
        }
    }
    fn size(&self) -> usize {
        match self {
            Node::File { bytes, .. } => bytes.len(),
            Node::Dir(d) => d.iter().map(|(k, n)| 64 + k.len() + n.size()).sum(),
        }
    }
}
fn real(base: &std::path::Path, path: &[String]) -> PathBuf {
    path.iter().fold(base.to_path_buf(), |b, p| b.join(p))
}
/// The directory that has something, and its name there.
fn parent(path: &[String]) -> Result<(&[String], &String), Wrong> {
    path.split_last().map(|(n, d)| (d, n)).ok_or("InvalidModificationError")
}
fn is_shared(mode: &str) -> bool {
    matches!(mode, "siloed" | "read-only" | "readwrite-unsafe")
}

impl Root {
    /// Writes a change down that was made already.
    fn note(&mut self, c: impl FnOnce() -> Change) {
        let (Some(l), Place::Own(n)) = (&mut self.log, &self.place) else { return };
        l.add(&c(), || {
            let mut all = Vec::new();
            n.whole(&mut Vec::new(), &mut all);
            all
        });
    }
}

impl All {
    fn root(&mut self, i: u32) -> Result<&mut Root, Wrong> {
        self.roots.get_mut(i as usize).ok_or("NotFoundError")
    }
    /// 1 for a file, 2 for a directory.
    fn kind(&self, root: u32, path: &[String]) -> u32 {
        match self.roots.get(root as usize).map(|r| &r.place) {
            Some(Place::Own(n)) => match n.find(path) {
                Some(Node::File { .. }) => 1,
                Some(Node::Dir(_)) => 2,
                None => 0,
            },
            Some(Place::Real(b, _)) => disk::state(&real(b, path)).map_or(0, |m| if m.0 { 2 } else { 1 }),
            None => 0,
        }
    }
    fn is_free(&self, root: u32, path: &[String], mode: &str) -> bool {
        !self.locks.iter().any(|l| {
            let same = l.path == path;
            l.root == root && (l.path.starts_with(path) || path.starts_with(&l.path)) && !(same && l.mode == mode && is_shared(mode))
        })
    }
    /// Tells those who watch what has happened to something.
    fn say(&mut self, root: u32, path: &[String], kind: &'static str) {
        let dir = (kind != "disappeared").then(|| self.kind(root, path) == 2);
        for w in self.watches.iter_mut().filter(|w| w.root == root) {
            if let Some(rest) = w.sees(path) {
                w.news.push(Record { kind, path: rest, from: None, dir });
                (w.tell)();
            }
        }
    }
    fn say_moved(&mut self, a: (u32, &[String]), b: (u32, &[String])) {
        let dir = Some(self.kind(b.0, b.1) == 2);
        for w in &mut self.watches {
            let (from, to) = (if w.root == a.0 { w.sees(a.1) } else { None }, if w.root == b.0 { w.sees(b.1) } else { None });
            let r = match (from, to) {
                (Some(f), Some(t)) => Record { kind: "moved", path: t, from: Some(f), dir },
                (None, Some(t)) => Record { kind: "appeared", path: t, from: None, dir },
                (Some(f), None) => Record { kind: "disappeared", path: f, from: None, dir: None },
                (None, None) => continue,
            };
            w.news.push(r);
            (w.tell)();
        }
    }
    /// Whether a storage has room for so many bytes more.
    fn has_room(&self, root: u32, more: usize) -> bool {
        let Some(r) = self.roots.get(root as usize) else { return false };
        let Some(q) = r.quota else { return true };
        let used = if let Place::Own(n) = &r.place { n.size() } else { 0 };
        used + more + crate::idb::used(&r.key) + crate::caches::used(&r.key) <= q
    }
}
impl Watch {
    fn sees(&self, path: &[String]) -> Option<Path> {
        let rest = path.strip_prefix(&self.path[..])?;
        (self.deep || rest.len() <= 1).then(|| rest.to_vec())
    }
}

/// Lets go of all that a document or worker has once that is gone.
#[derive(Default)]
pub(crate) struct Mine(Option<LoadId>);
impl Mine {
    pub fn set(&mut self, owner: LoadId) {
        self.0 = Some(owner);
    }
}
impl Drop for Mine {
    fn drop(&mut self) {
        if let Some(o) = self.0 {
            let mut a = all();
            a.locks.retain(|l| l.owner != o);
            a.watches.retain(|w| w.owner != o);
        }
    }
}

/// The private files of a storage, made when they are first asked for.
pub(crate) fn root_of(key: &str) -> u32 {
    let quota = bucket_quota(key);
    let mut a = all();
    if let Some(i) = a.roots.iter().position(|r| r.key == key) {
        return i as u32;
    }
    let mut n = Node::Dir(BTreeMap::new());
    let log = Log::open::<Change>(format!("files\t{key}")).map(|(l, all)| {
        for c in all {
            let _ = n.apply(c);
        }
        l
    });
    a.roots.push(Root { key: key.into(), place: Place::Own(n), quota, log });
    a.roots.len() as u32 - 1
}
/// Lets pages use something of the computer.
pub(crate) fn adopt(path: PathBuf, write: bool) -> u32 {
    let mut a = all();
    a.roots.push(Root { key: String::new(), place: Place::Real(path, write), quota: None, log: None });
    a.roots.len() as u32 - 1
}
pub(crate) fn is_real(root: u32) -> bool {
    matches!(all().roots.get(root as usize), Some(Root { place: Place::Real(..), .. }))
}
/// Whether a page may change what is there. The second argument allows it.
pub(crate) fn may_write(root: u32, allow: bool) -> bool {
    match all().root(root).map(|r| &mut r.place) {
        Ok(Place::Real(_, w)) => {
            *w |= allow;
            *w
        }
        _ => true,
    }
}
/// The whole path of something of the computer, to compare it.
pub(crate) fn full(root: u32, path: &[String]) -> Option<String> {
    match &all().roots.get(root as usize)?.place {
        Place::Real(b, _) => Some(real(b, path).to_string_lossy().replace('/', "\\")),
        Place::Own(_) => None,
    }
}
pub(crate) fn kind(root: u32, path: &[String]) -> u32 {
    all().kind(root, path)
}
/// Finds a file or directory, or makes it if asked to.
pub(crate) fn open(root: u32, path: &[String], dir: bool, make: bool) -> Result<(), Wrong> {
    let mut a = all();
    match (a.kind(root, path), dir) {
        (1, false) | (2, true) => return Ok(()),
        (0, _) => {}
        _ => return Err("TypeMismatchError"),
    }
    let (up, name) = parent(path)?;
    if !make || a.kind(root, up) != 2 {
        return Err("NotFoundError");
    }
    match &mut a.root(root)?.place {
        Place::Own(n) => {
            let Some(Node::Dir(d)) = n.find_mut(up) else { return Err("NotFoundError") };
            let time = now();
            d.insert(name.clone(), if dir { Node::Dir(BTreeMap::new()) } else { Node::File { bytes: Arc::default(), time } });
            a.root(root)?.note(|| if dir { Change::Dir(path.to_vec()) } else { Change::File(path.to_vec(), Arc::default(), time) });
        }
        Place::Real(b, w) => {
            if !*w {
                return Err("NotAllowedError");
            }
            let p = real(b, path);
            if dir { disk::create_dir(&p) } else { disk::create(&p) }.map_err(io)?;
        }
    }
    a.say(root, path, "appeared");
    Ok(())
}
/// Names, and whether they are directories.
pub(crate) fn list(root: u32, path: &[String]) -> Result<Vec<(String, bool)>, Wrong> {
    match &all().root(root)?.place {
        Place::Own(n) => match n.find(path) {
            Some(Node::Dir(d)) => Ok(d.iter().map(|(k, n)| (k.clone(), matches!(n, Node::Dir(_)))).collect()),
            _ => Err("NotFoundError"),
        },
        Place::Real(b, _) => {
            disk::list(&real(b, path)).map_err(io)
        }
    }
}
/// What is in a file, and when it was changed.
pub(crate) fn read(root: u32, path: &[String]) -> Result<(Arc<Vec<u8>>, f64), Wrong> {
    match &all().root(root)?.place {
        Place::Own(n) => match n.find(path) {
            Some(Node::File { bytes, time }) => Ok((bytes.clone(), *time)),
            Some(_) => Err("TypeMismatchError"),
            None => Err("NotFoundError"),
        },
        Place::Real(b, _) => {
            let p = real(b, path);
            let time = disk::state(&p).map_err(io)?.1;
            let time = time.duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64);
            Ok((Arc::new(disk::read(&p).map_err(io)?), time))
        }
    }
}
pub(crate) fn write(root: u32, path: &[String], new: Vec<u8>) -> Result<(), Wrong> {
    let mut a = all();
    let room = a.has_room(root, new.len());
    match &mut a.root(root)?.place {
        Place::Own(n) => {
            let Some(Node::File { bytes, time }) = n.find_mut(path) else { return Err("NotFoundError") };
            if !room {
                return Err("QuotaExceededError");
            }
            (*bytes, *time) = (Arc::new(new), now());
            let (b, t) = (bytes.clone(), *time);
            a.root(root)?.note(|| Change::File(path.to_vec(), b, t));
        }
        Place::Real(b, w) => {
            if !*w {
                return Err("NotAllowedError");
            }
            disk::write(&real(b, path), new).map_err(io)?;
        }
    }
    a.say(root, path, "modified");
    Ok(())
}
pub(crate) fn remove(root: u32, path: &[String], deep: bool) -> Result<(), Wrong> {
    let mut a = all();
    let kind = a.kind(root, path);
    if kind == 0 {
        return Err("NotFoundError");
    }
    match &mut a.root(root)?.place {
        Place::Own(n) => {
            // The first directory is only emptied.
            let Ok((up, name)) = parent(path) else {
                *n = Node::Dir(BTreeMap::new());
                a.root(root)?.note(|| Change::Remove(Vec::new()));
                return Ok(());
            };
            let Some(Node::Dir(d)) = n.find_mut(up) else { return Err("NotFoundError") };
            if !deep && matches!(d.get(name), Some(Node::Dir(d)) if !d.is_empty()) {
                return Err("InvalidModificationError");
            }
            d.remove(name);
            a.root(root)?.note(|| Change::Remove(path.to_vec()));
        }
        Place::Real(b, w) => {
            if !*w {
                return Err("NotAllowedError");
            }
            let p = real(b, path);
            if kind == 1 {
                disk::remove_file(&p)
            } else if deep {
                disk::remove_all(&p)
            } else {
                disk::remove_dir(&p)
            }
            .map_err(io)?;
        }
    }
    a.say(root, path, "disappeared");
    Ok(())
}
/// Moves something to another place under the same root.
pub(crate) fn rename(from: (u32, &[String]), to: (u32, &[String])) -> Result<(), Wrong> {
    let mut a = all();
    let kind = a.kind(from.0, from.1);
    if kind == 0 {
        return Err("NotFoundError");
    }
    if from == to {
        return Ok(());
    }
    if from.0 == to.0 && to.1.starts_with(from.1) {
        return Err("InvalidModificationError");
    }
    let (up, name) = parent(to.1)?;
    if a.kind(to.0, up) != 2 {
        return Err("NotFoundError");
    }
    if kind == 2 && a.kind(to.0, to.1) != 0 || a.kind(to.0, to.1) == 2 {
        return Err("InvalidModificationError");
    }
    let [x, y] = [from.0, to.0].map(|r| if let Some(Place::Real(b, w)) = a.roots.get(r as usize).map(|r| &r.place) { Some((b.clone(), *w)) } else { None });
    match (x, y) {
        (Some((x, true)), Some((y, true))) => disk::rename(&real(&x, from.1), &real(&y, to.1)).map_err(io)?,
        (None, None) => {
            let Place::Own(n) = &mut a.root(from.0)?.place else { return Err("NotFoundError") };
            let (old_up, old) = parent(from.1)?;
            let Some(Node::Dir(d)) = n.find_mut(old_up) else { return Err("NotFoundError") };
            let moved = d.remove(old).ok_or("NotFoundError")?;
            let Place::Own(n) = &mut a.root(to.0)?.place else { return Err("NotFoundError") };
            let Some(Node::Dir(d)) = n.find_mut(up) else { return Err("NotFoundError") };
            d.insert(name.clone(), moved);
            if from.0 == to.0 {
                a.root(from.0)?.note(|| Change::Rename(from.1.to_vec(), to.1.to_vec()));
            } else {
                a.root(from.0)?.note(|| Change::Remove(from.1.to_vec()));
                let r = a.root(to.0)?;
                if let (Some(l), Place::Own(n)) = (&mut r.log, &r.place) {
                    let mut all = Vec::new();
                    n.whole(&mut Vec::new(), &mut all);
                    l.renew(all);
                }
            }
        }
        (Some(_), Some(_)) => return Err("NotAllowedError"),
        _ => return Err("InvalidModificationError"),
    }
    a.say_moved(from, to);
    Ok(())
}

/// Keeps others from some uses of a file. Gives 0 if one of them is there.
pub(crate) fn lock(owner: LoadId, root: u32, path: Path, mode: String) -> u32 {
    let mut a = all();
    if !a.is_free(root, &path, &mode) {
        return 0;
    }
    a.last += 1;
    let id = a.last;
    a.locks.push(Lock { id, owner, root, path, mode });
    id
}
pub(crate) fn unlock(id: u32) {
    all().locks.retain(|l| l.id != id);
}
/// Has a function called when something happens to a file or directory.
pub(crate) fn watch(id: u32, owner: LoadId, root: u32, path: Path, deep: bool, tell: Box<dyn Fn() + Send>) {
    all().watches.push(Watch { id, owner, root, path, deep, news: Vec::new(), tell });
}
pub(crate) fn unwatch(owner: LoadId, id: u32) {
    all().watches.retain(|w| (w.owner, w.id) != (owner, id));
}
pub(crate) fn news(owner: LoadId, id: u32) -> Vec<Record> {
    all().watches.iter_mut().find(|w| (w.owner, w.id) == (owner, id)).map(|w| std::mem::take(&mut w.news)).unwrap_or_default()
}

/// Works on the bytes of a private file at once.
fn at_once(root: u32, path: &[String], grown: impl FnOnce(usize) -> usize, f: impl FnOnce(&mut Vec<u8>), note: impl FnOnce(Path, f64) -> Change) -> Result<(), Wrong> {
    let mut a = all();
    let old = match &a.root(root)?.place {
        Place::Own(n) => match n.find(path) {
            Some(Node::File { bytes, .. }) => bytes.len(),
            _ => return Err("NotFoundError"),
        },
        Place::Real(..) => return Err("InvalidStateError"),
    };
    let new = grown(old);
    if new > old && !a.has_room(root, new - old) {
        return Err("QuotaExceededError");
    }
    let Place::Own(n) = &mut a.root(root)?.place else { return Err("NotFoundError") };
    let Some(Node::File { bytes, time }) = n.find_mut(path) else { return Err("NotFoundError") };
    *time = now();
    f(Arc::make_mut(bytes));
    let t = *time;
    a.root(root)?.note(|| note(path.to_vec(), t));
    a.say(root, path, "modified");
    Ok(())
}
pub(crate) fn write_at(root: u32, path: &[String], at: usize, new: &[u8]) -> Result<(), Wrong> {
    at_once(root, path, |old| old.max(at + new.len()), |b| {
        if b.len() < at + new.len() {
            b.resize(at + new.len(), 0);
        }
        b[at..at + new.len()].copy_from_slice(new);
    }, |p, t| Change::Part(p, at, new.to_vec(), t))
}
pub(crate) fn cut(root: u32, path: &[String], size: usize) -> Result<(), Wrong> {
    at_once(root, path, |_| size, |b| b.resize(size, 0), |p, t| Change::Cut(p, size, t))
}

// ---- buckets ---------------------------------------------------------------

/// A part of the storage of an origin with its own rules.
#[derive(Clone)]
pub(crate) struct Bucket {
    pub id: u32,
    pub quota: Option<f64>,
    pub persisted: bool,
    pub expires: Option<f64>,
}
packs!(Bucket { id, quota, persisted, expires });
static BUCKETS: LazyLock<Mutex<(HashMap<String, BTreeMap<String, Bucket>>, u32)>> = LazyLock::new(Default::default);

/// Works on the buckets of an origin, without those whose time is up.
fn with_buckets<R>(origin: &str, f: impl FnOnce(&mut BTreeMap<String, Bucket>, &mut u32) -> R) -> R {
    let mut b = BUCKETS.lock().unwrap_or_else(|e| e.into_inner());
    let (map, last) = &mut *b;
    let before = map.get(origin).map(pack_buckets);
    let l = map.entry(origin.to_string()).or_insert_with(|| {
        let all = is_kept(origin).then(|| keep::read(&format!("buckets\t{origin}"))).flatten();
        let (n, all) = all.and_then(|l| rustium_gate::unpack::<(u32, Vec<(String, Bucket)>)>(l.first()?)).unwrap_or_default();
        *last = n.max(*last);
        all.into_iter().collect()
    });
    let time = now();
    let old: Vec<String> = l.iter().filter(|b| b.1.expires.is_some_and(|e| e <= time)).map(|b| b.0.clone()).collect();
    let old: Vec<u32> = old.iter().filter_map(|n| l.remove(n)).map(|b| b.id).collect();
    let r = f(l, last);
    if is_kept(origin) && before.unwrap_or_default() != pack_buckets(l) && (*last > 0 || !l.is_empty()) {
        let all: Vec<(String, Bucket)> = l.iter().map(|(n, b)| (n.clone(), b.clone())).collect();
        keep::write(&format!("buckets\t{origin}"), vec![pack(&(*last, all))], true);
    }
    drop(b);
    for id in old {
        clear(&bucket_key(origin, id));
    }
    r
}
fn pack_buckets(l: &BTreeMap<String, Bucket>) -> Vec<u8> {
    pack(&l.iter().map(|(n, b)| (n.clone(), b.clone())).collect::<Vec<_>>())
}
/// The name of the storage of a bucket; 0 is the usual one.
pub(crate) fn bucket_key(origin: &str, id: u32) -> String {
    if id == 0 { origin.to_string() } else { format!("{origin}\n{id}") }
}
fn bucket_quota(key: &str) -> Option<usize> {
    let (origin, id) = key.split_once('\n')?;
    let b = BUCKETS.lock().unwrap_or_else(|e| e.into_inner());
    b.0.get(origin)?.values().find(|b| b.id.to_string() == id)?.quota.map(|q| q as usize)
}
/// Whether so many bytes more do not fit into a storage.
pub(crate) fn is_full(key: &str, more: usize) -> bool {
    bucket_quota(key).is_some_and(|q| used(key) + crate::idb::used(key) + crate::caches::used(key) + more > q)
}
fn clear(key: &str) {
    crate::caches::clear(key);
    crate::idb::clear(key);
    if let Some(r) = all().roots.iter_mut().find(|r| r.key == key) {
        r.place = Place::Own(Node::Dir(BTreeMap::new()));
        r.key.push_str(" gone");
        r.log = None;
    }
    if keep::is_on() {
        keep::remove(&format!("files\t{key}"));
        keep::list(&format!("idb\t{key}\t")).iter().for_each(|n| keep::remove(n));
    }
}
pub(crate) fn open_bucket(origin: &str, name: &str, new: Bucket) -> Bucket {
    with_buckets(origin, |l, last| {
        l.entry(name.to_string()).or_insert_with(|| {
            *last += 1;
            Bucket { id: *last, ..new }
        }).clone()
    })
}
pub(crate) fn bucket_names(origin: &str) -> Vec<String> {
    with_buckets(origin, |l, _| l.keys().cloned().collect())
}
/// Empties all that an origin has, and forgets its buckets.
pub(crate) fn clear_all(origin: &str) {
    let ids: Vec<u32> = with_buckets(origin, |l, _| std::mem::take(l).into_values().map(|b| b.id).collect());
    ids.into_iter().chain([0]).for_each(|id| clear(&bucket_key(origin, id)));
}
pub(crate) fn delete_bucket(origin: &str, name: &str) {
    if let Some(b) = with_buckets(origin, |l, _| l.remove(name)) {
        clear(&bucket_key(origin, b.id));
    }
}
/// A bucket that is still there, after a change.
pub(crate) fn bucket(origin: &str, id: u32, change: impl FnOnce(&mut Bucket)) -> Option<Bucket> {
    with_buckets(origin, |l, _| {
        let b = l.values_mut().find(|b| b.id == id)?;
        change(b);
        Some(b.clone())
    })
}
/// How many bytes the private files of a storage take.
pub(crate) fn used(key: &str) -> usize {
    if keep::is_on() {
        root_of(key);
    }
    all().roots.iter().find(|r| r.key == key).map_or(0, |r| if let Place::Own(n) = &r.place { n.size() } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(s: &str) -> Path {
        s.split('/').filter(|p| !p.is_empty()).map(String::from).collect()
    }

    #[test]
    fn files_can_be_made_moved_and_removed() {
        let r = root_of("test:files");
        assert_eq!(open(r, &path("a/b"), false, true), Err("NotFoundError"));
        open(r, &path("a"), true, true).unwrap();
        open(r, &path("a/b"), false, true).unwrap();
        assert_eq!(open(r, &path("a"), false, true), Err("TypeMismatchError"));
        write(r, &path("a/b"), b"hello".to_vec()).unwrap();
        write_at(r, &path("a/b"), 7, b"!").unwrap();
        assert_eq!(**read(r, &path("a/b")).unwrap().0, *b"hello\0\0!");
        assert_eq!(remove(r, &path("a"), false), Err("InvalidModificationError"));
        assert_eq!(rename((r, &path("a")), (r, &path("a/c"))), Err("InvalidModificationError"));
        rename((r, &path("a/b")), (r, &path("c"))).unwrap();
        assert_eq!(list(r, &[]).unwrap(), [("a".to_string(), true), ("c".to_string(), false)]);
        remove(r, &path("a"), false).unwrap();
        assert_eq!(kind(r, &path("a")), 0);
    }

    #[test]
    fn locks_keep_others_out() {
        let (r, me) = (root_of("test:locks"), LoadId(1));
        let a = lock(me, r, path("d/f"), "siloed".into());
        assert!(a != 0 && lock(me, r, path("d/f"), "siloed".into()) != 0);
        assert_eq!(lock(me, r, path("d/f"), "exclusive".into()), 0);
        assert_eq!(lock(me, r, path("d"), "whole".into()), 0);
        assert!(lock(me, r, path("e"), "whole".into()) != 0);
    }
}
