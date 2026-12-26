//! The part of the cache that is on the disk. Each body has a file whose name
//! is a number. What the cache knows of them is in a log, `Index`, which only
//! grows until the next start. A thread of its own does the writing.

use crate::cache::Entry;
use rustium_gate::keep::{frame, parts, sum, MARK};
use rustium_gate::{pack, unpack, Pack};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The key of an entry in the cache, see `cache::key`.
pub type Key = (bool, String, String);

/// Something that happened to a file.
enum Change {
    Put(u64, Key, Box<Entry>),
    Gone(u64),
    /// These were used, the last one most recently.
    Used(Vec<u64>),
}
impl Pack for Change {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            Change::Put(n, key, e) => {
                (0u8, *n, key.clone(), e.body.size).put(out);
                e.put(out);
            }
            Change::Gone(n) => (1u8, *n).put(out),
            Change::Used(l) => (2u8, l.clone()).put(out),
        }
    }
    fn get(from: &mut &[u8]) -> Option<Change> {
        Some(match u8::get(from)? {
            0 => {
                let (n, key, size) = Pack::get(from)?;
                let mut e = Entry::get(from)?;
                let mut body = Body::default();
                body.size = size;
                e.body = Arc::new(body);
                Change::Put(n, key, Box::new(e))
            }
            1 => Change::Gone(Pack::get(from)?),
            2 => Change::Used(Pack::get(from)?),
            _ => return None,
        })
    }
}

/// The body of a stored response, which can be in the memory, on the disk,
/// or both.
#[derive(Debug, Default)]
pub struct Body {
    data: Mutex<Option<Arc<Vec<u8>>>>,
    pub size: usize,
    /// Its file, once it has one.
    place: Option<(PathBuf, u64)>,
    written: Arc<AtomicBool>,
    /// The size of all that are in the memory.
    all: Arc<AtomicUsize>,
}
impl Body {
    pub fn new(data: Vec<u8>, disk: Option<&Disk>, all: &Arc<AtomicUsize>) -> Arc<Body> {
        all.fetch_add(data.len(), Ordering::Relaxed);
        let place = disk.map(|d| {
            let n = d.next.fetch_add(1, Ordering::Relaxed);
            (file(&d.dir, n as u64), n as u64)
        });
        Arc::new(Body { size: data.len(), data: Mutex::new(Some(Arc::new(data))), place, written: Arc::default(), all: all.clone() })
    }
    pub fn number(&self) -> Option<u64> {
        Some(self.place.as_ref()?.1)
    }
    pub fn is_loaded(&self) -> bool {
        crate::lock(&self.data).is_some()
    }
    /// The bytes, from the disk if need be. The file may be damaged or gone.
    pub fn get(&self) -> Option<Arc<Vec<u8>>> {
        let mut data = crate::lock(&self.data);
        if data.is_none() {
            let mut b = fs::read(&self.place.as_ref()?.0).ok()?;
            let check = b.split_off(b.len().checked_sub(8)?);
            if b.len() != self.size || check != sum(&b).to_le_bytes() {
                return None;
            }
            self.all.fetch_add(b.len(), Ordering::Relaxed);
            *data = Some(Arc::new(b));
        }
        data.clone()
    }
    /// Forgets the bytes if they are on the disk as well.
    pub fn unload(&self) -> bool {
        if !self.written.load(Ordering::Acquire) {
            return false;
        }
        if let Some(d) = crate::lock(&self.data).take() {
            self.all.fetch_sub(d.len(), Ordering::Relaxed);
        }
        true
    }
}
impl Drop for Body {
    fn drop(&mut self) {
        if let Some(d) = self.data.get_mut().unwrap_or_else(|e| e.into_inner()) {
            self.all.fetch_sub(d.len(), Ordering::Relaxed);
        }
    }
}
fn file(dir: &Path, n: u64) -> PathBuf {
    dir.join(format!("{n:x}"))
}

enum Job {
    /// A change, and the bytes that belong to it.
    Do(Change, Option<Arc<Body>>),
    /// Says when all before is done.
    Tell(Sender<()>),
}

/// The files and who writes them.
pub struct Disk {
    dir: PathBuf,
    next: AtomicUsize,
    jobs: Sender<Job>,
    used: Vec<u64>,
}
impl Disk {
    /// Takes over a directory, and gives what is there, the oldest first.
    pub fn open(dir: &Path, all: &Arc<AtomicUsize>) -> io::Result<(Disk, Vec<(Key, Entry)>)> {
        fs::create_dir_all(dir)?;
        let index = dir.join("Index");
        let mut found: HashMap<u64, (usize, Key, Entry)> = HashMap::new();
        let old = fs::read(&index).unwrap_or_default();
        let mut clock = 0;
        for c in parts(&old).into_iter().flat_map(|p| p.0).filter_map(|b| unpack::<Change>(&b)) {
            clock += 1;
            match c {
                Change::Put(n, key, e) => drop(found.insert(n, (clock, key, *e))),
                Change::Gone(n) => drop(found.remove(&n)),
                Change::Used(l) => {
                    for n in l {
                        clock += 1;
                        if let Some(f) = found.get_mut(&n) {
                            f.0 = clock;
                        }
                    }
                }
            }
        }
        // Files that nobody knows are left over from an end at a bad time.
        let mut next = 1;
        let mut there = HashMap::new();
        for f in fs::read_dir(dir)?.flatten() {
            let n = f.file_name().to_str().and_then(|n| u64::from_str_radix(n, 16).ok());
            next = next.max(n.unwrap_or(0) + 1);
            let size = f.metadata().map_or(0, |m| m.len());
            if n.and_then(|n| found.get(&n)).is_some_and(|f| f.2.body.size as u64 + 8 == size) {
                there.insert(n.unwrap_or(0), ());
            } else if f.file_name() != "Index" {
                let _ = fs::remove_file(f.path());
            }
        }
        let mut list: Vec<(u64, (usize, Key, Entry))> = found.into_iter().filter(|f| there.contains_key(&f.0)).collect();
        list.sort_by_key(|f| f.1 .0);
        let mut out = MARK.to_vec();
        let mut entries = Vec::new();
        for (n, (_, key, mut e)) in list {
            e.body = Arc::new(Body { data: Mutex::default(), size: e.body.size, place: Some((file(dir, n), n)), written: Arc::new(true.into()), all: all.clone() });
            let c = Change::Put(n, key, Box::new(e));
            frame(&pack(&c), &mut out);
            if let Change::Put(_, key, e) = c {
                entries.push((key, *e));
            }
        }
        rustium_gate::keep::replace(&index, &out)?;
        let log = OpenOptions::new().append(true).open(&index)?;
        let (jobs, rx) = channel();
        let own = dir.to_path_buf();
        std::thread::Builder::new().name("cache".into()).stack_size(256 << 10).spawn(move || work(&own, log, rx))?;
        Ok((Disk { dir: dir.to_path_buf(), next: AtomicUsize::new(next as usize), jobs, used: Vec::new() }, entries))
    }
    /// Writes an entry, with its body unless that is there already.
    pub fn put(&self, key: &Key, e: &Entry) {
        if let Some(n) = e.body.number() {
            let body = (!e.body.written.load(Ordering::Acquire)).then(|| e.body.clone());
            let _ = self.jobs.send(Job::Do(Change::Put(n, key.clone(), Box::new(e.clone())), body));
        }
    }
    pub fn remove(&self, n: u64) {
        let _ = self.jobs.send(Job::Do(Change::Gone(n), None));
    }
    pub fn used(&mut self, n: u64) {
        if self.used.last() != Some(&n) {
            self.used.push(n);
        }
    }
    /// Tells the log what was used. Gives something that waits until all is
    /// written.
    pub fn flush(&mut self) -> Receiver<()> {
        if !self.used.is_empty() {
            let _ = self.jobs.send(Job::Do(Change::Used(std::mem::take(&mut self.used)), None));
        }
        let (tx, rx) = channel();
        let _ = self.jobs.send(Job::Tell(tx));
        rx
    }
}

fn work(dir: &Path, mut log: File, jobs: Receiver<Job>) {
    // Changes that come one after the other are written together.
    let mut out = Vec::new();
    loop {
        let job = match jobs.recv_timeout(Duration::from_millis(if out.is_empty() { 1 << 30 } else { 200 })) {
            Ok(j) => Some(j),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            Err(_) => return drop(log.write_all(&out)),
        };
        if let Some(Job::Do(change, body)) = &job {
            if let Some((b, data)) = body.as_ref().filter(|b| !b.written.load(Ordering::Acquire)).and_then(|b| Some((b, b.get()?))) {
                let Some((path, _)) = &b.place else { continue };
                let whole = File::create(path).and_then(|mut f| {
                    f.write_all(&data)?;
                    f.write_all(&sum(&data).to_le_bytes())
                });
                if whole.is_err() {
                    let _ = fs::remove_file(path);
                    continue;
                }
                b.written.store(true, Ordering::Release);
            }
            if let Change::Gone(n) = change {
                let _ = fs::remove_file(file(dir, *n));
            }
            frame(&pack(change), &mut out);
        }
        if out.len() > 1 << 16 || !matches!(job, Some(Job::Do(..))) {
            let _ = log.write_all(&out);
            out.clear();
        }
        if let Some(Job::Tell(tx)) = job {
            let _ = tx.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::cache::{key, Cache, CacheMode, Found};
    use crate::Headers;
    use rustium_url::Url;
    use std::time::SystemTime;

    #[test]
    fn stays_from_one_start_to_the_next() {
        let dir = std::env::temp_dir().join(format!("rustium-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let u = |n: usize| Url::parse(&format!("https://a.com/{n}")).unwrap();
        let now = SystemTime::now();
        let headers = Headers(vec![("Cache-Control".into(), "max-age=60".into()), ("ETag".into(), "x".into())]);
        let get = |c: &mut Cache, n: usize| match c.find(&key(&u(n), false, ""), &[], CacheMode::Default, now) {
            Found::Fresh(e) => e.body.get().map(|b| b.to_vec()),
            _ => None,
        };
        let files = || std::fs::read_dir(&dir).unwrap().count() - 1;
        let begin = || {
            let mut c = Cache::default();
            c.open(&dir);
            c
        };
        let mut c = begin();
        for n in 0..5 {
            c.store(key(&u(n), false, ""), &[], 200, &headers, format!("body {n}").as_bytes(), now, now);
        }
        c.store(key(&u(1), false, ""), &[], 200, &headers, b"other", now, now);
        c.forget(&u(2), "");
        // Only the headers are new here.
        let Found::Fresh(e) = c.find(&key(&u(3), false, ""), &[], CacheMode::Default, now) else { panic!() };
        c.refresh(key(&u(3), false, ""), &[], &e, &Headers(vec![("X".into(), "y".into())]), now, now);
        c.flush().unwrap().recv().unwrap();
        assert_eq!(files(), 4);
        drop(c);
        // A file that is damaged, and one that nobody knows.
        let mut c = begin();
        assert_eq!([0, 1, 2, 3].map(|n| get(&mut c, n)), [Some(b"body 0".to_vec()), Some(b"other".to_vec()), None, Some(b"body 3".to_vec())]);
        let Found::Fresh(e) = c.find(&key(&u(3), false, ""), &[], CacheMode::Default, now) else { panic!() };
        assert_eq!(e.headers.get("x"), Some("y"));
        let Found::Fresh(e) = c.find(&key(&u(4), false, ""), &[], CacheMode::Default, now) else { panic!() };
        std::fs::write(dir.join(format!("{:x}", e.body.number().unwrap())), b"body 5--------").unwrap();
        std::fs::write(dir.join("ff"), b"").unwrap();
        assert_eq!(get(&mut c, 4), None);
        c.flush().unwrap().recv().unwrap();
        drop(c);
        let c = begin();
        assert_eq!(files(), 4);
        drop(c);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
