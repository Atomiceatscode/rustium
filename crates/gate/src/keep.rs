//! What sites store on the computer: logs, each of which has a name and is a
//! list of parts that can grow. What they mean is up to who writes them. A
//! process that may do nothing by itself gets the logs of its own site from
//! the one that started it, and cannot say which site that is.

use crate::{gate, pack, unpack};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// All that a site stores may not take more than this.
const MOST: u64 = 4 << 30;
/// The beginning of files that are lists of parts.
pub const MARK: &[u8; 8] = b"rustium1";

/// The logs in a directory. Nothing is stored without one.
#[derive(Default)]
pub struct Keeper(Mutex<Option<Logs>>);
struct Logs {
    dir: PathBuf,
    /// The path and size of each log, and the file once it was written to.
    all: HashMap<String, Log>,
}
struct Log {
    path: PathBuf,
    size: u64,
    file: Option<File>,
    /// Something could not be written, so that what follows makes no sense.
    broken: bool,
}

/// A number for some bytes that others hardly have (FNV-1a).
pub fn sum(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3))
}
/// A name for files and directories that stands for any text.
pub fn short(name: &str) -> String {
    let back: Vec<u8> = name.bytes().rev().collect();
    format!("{:016x}{:016x}", sum(name.as_bytes()), sum(&back))
}
pub fn frame(part: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&(part.len() as u32).to_le_bytes());
    out.extend_from_slice(&(sum(part) as u32).to_le_bytes());
    out.extend_from_slice(part);
}
/// Splits a file into its parts, up to the first that is not whole. Also
/// gives how long the good ones are.
pub fn parts(b: &[u8]) -> Option<(Vec<Vec<u8>>, usize)> {
    let mut rest = b.strip_prefix(MARK)?;
    let mut all = Vec::new();
    while let Some((head, more)) = rest.split_first_chunk::<8>() {
        let [a, b, c, d, check @ ..] = *head;
        let n = u32::from_le_bytes([a, b, c, d]) as usize;
        let Some(part) = more.get(..n).filter(|p| sum(p) as u32 == u32::from_le_bytes(check)) else { break };
        all.push(part.to_vec());
        rest = &more[n..];
    }
    Some((all, b.len() - rest.len()))
}
/// The name of the log in a file, which is its first part.
fn name_in(p: &Path) -> Option<String> {
    use io::Read;
    let mut b = Vec::new();
    File::open(p).ok()?.take(1 << 14).read_to_end(&mut b).ok()?;
    String::from_utf8(parts(&b)?.0.into_iter().next()?).ok()
}
/// Puts new contents in the place of a file, or leaves it as it was.
pub fn replace(p: &Path, new: &[u8]) -> io::Result<()> {
    let near = p.with_extension("new");
    fs::write(&near, new)?;
    fs::rename(&near, p)
}

impl Keeper {
    fn lock(&self) -> MutexGuard<'_, Option<Logs>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Uses a directory from now on, which is made if it is not there.
    pub fn open(&self, dir: &Path) {
        let mut all = HashMap::new();
        if fs::create_dir_all(dir).is_err() {
            return;
        }
        for f in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = f.path();
            match name_in(&path).filter(|n| path.file_name().is_some_and(|f| *f == *short(n))) {
                Some(n) => drop(all.insert(n, Log { size: f.metadata().map_or(0, |m| m.len()), path, file: None, broken: false })),
                // Left over from a write that was cut off.
                None => drop(fs::remove_file(&path)),
            }
        }
        *self.lock() = Some(Logs { dir: dir.to_path_buf(), all });
    }
    fn read(&self, name: &str) -> Option<Vec<Vec<u8>>> {
        let mut l = self.lock();
        let log = l.as_mut()?.all.get_mut(name)?;
        let b = fs::read(&log.path).ok()?;
        let (mut all, good) = parts(&b)?;
        if good < b.len() {
            let f = OpenOptions::new().write(true).open(&log.path);
            let _ = f.and_then(|f| f.set_len(good as u64));
            log.size = good as u64;
        }
        (!all.is_empty()).then(|| all.split_off(1))
    }
    /// Puts parts at the end of a log, or in the place of all that it has.
    fn write(&self, name: &str, new: &[Vec<u8>], whole: bool) {
        let mut l = self.lock();
        let Some(l) = l.as_mut().filter(|_| name.len() < 1 << 13) else { return };
        let used: u64 = l.all.values().map(|l| l.size).sum();
        let path = l.dir.join(short(name));
        let log = l.all.entry(name.to_string()).or_insert(Log { path, size: 0, file: None, broken: false });
        let whole = whole || log.size == 0;
        if log.broken && !whole {
            return;
        }
        let mut b = Vec::new();
        if whole {
            b.extend_from_slice(MARK);
            frame(name.as_bytes(), &mut b);
        }
        new.iter().for_each(|p| frame(p, &mut b));
        let old = if whole { log.size } else { 0 };
        let r = if used - old + b.len() as u64 > MOST {
            Err(io::ErrorKind::StorageFull.into())
        } else if whole {
            log.file = None;
            replace(&log.path, &b)
        } else {
            if log.file.is_none() {
                log.file = OpenOptions::new().append(true).open(&log.path).ok();
            }
            log.file.as_mut().map_or(Err(io::ErrorKind::NotFound.into()), |f| f.write_all(&b))
        };
        log.broken = r.is_err();
        if r.is_ok() {
            log.size = b.len() as u64 + if whole { 0 } else { log.size };
        }
    }
    fn remove(&self, name: &str) {
        if let Some(log) = self.lock().as_mut().and_then(|l| l.all.remove(name)) {
            drop(log.file);
            let _ = fs::remove_file(log.path);
        }
    }
    fn list(&self, start: &str) -> Vec<String> {
        let l = self.lock();
        let mut l: Vec<String> = l.iter().flat_map(|l| l.all.keys()).filter(|n| n.starts_with(start)).cloned().collect();
        l.sort_unstable();
        l
    }

    /// Does what a message says whose topic begins with `keep `.
    pub fn handle(&self, topic: &str, body: &[u8]) -> Option<Vec<u8>> {
        match topic {
            "keep on" => return Some(pack(&self.lock().is_some())),
            "keep read" => return Some(pack(&self.read(&unpack::<String>(body)?))),
            "keep list" => return Some(pack(&self.list(&unpack::<String>(body)?))),
            "keep remove" => self.remove(&unpack::<String>(body)?),
            "keep write" => {
                let (name, new, whole) = unpack::<(String, Vec<Vec<u8>>, bool)>(body)?;
                self.write(&name, &new, whole);
            }
            _ => {}
        }
        None
    }
}

/// For pages that run in this process.
pub fn own() -> &'static Keeper {
    static OWN: OnceLock<Keeper> = OnceLock::new();
    OWN.get_or_init(Keeper::default)
}
/// Whether anything is stored. A process knows that once it has a site.
pub fn is_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    match gate() {
        Some(g) => *ON.get_or_init(|| g.ask("keep on", &()).unwrap_or(false)),
        None => own().lock().is_some(),
    }
}
/// The parts of a log, if there is one.
pub fn read(name: &str) -> Option<Vec<Vec<u8>>> {
    match gate() {
        Some(g) => g.ask::<Option<_>>("keep read", &name.to_string())?,
        None => own().read(name),
    }
}
/// The names of the logs that begin so.
pub fn list(start: &str) -> Vec<String> {
    match gate() {
        Some(g) => g.ask("keep list", &start.to_string()).unwrap_or_default(),
        None => own().list(start),
    }
}
pub fn write(name: &str, new: Vec<Vec<u8>>, whole: bool) {
    match gate() {
        Some(g) => g.tell("keep write", &(name.to_string(), new, whole)),
        None => own().write(name, &new, whole),
    }
}
pub fn remove(name: &str) {
    match gate() {
        Some(g) => g.tell("keep remove", &name.to_string()),
        None => own().remove(name),
    }
}

/// Has Windows encrypt something so that only this user can read it, or
/// makes it readable again.
#[cfg(windows)]
pub fn seal(b: &[u8], open: bool) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
    let from = CRYPT_INTEGER_BLOB { cbData: b.len().try_into().ok()?, pbData: b.as_ptr().cast_mut() };
    let mut to = CRYPT_INTEGER_BLOB::default();
    // SAFETY: the first blob is only read and lives until the call is over.
    // The other one gets memory that is ours to free.
    unsafe {
        if open {
            CryptUnprotectData(&from, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut to).ok()?;
        } else {
            CryptProtectData(&from, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut to).ok()?;
        }
        let out = std::slice::from_raw_parts(to.pbData, to.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(to.pbData.cast())));
        Some(out)
    }
}
/// There is nothing for this elsewhere yet.
#[cfg(not(windows))]
pub fn seal(_: &[u8], _: bool) -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_outlive_those_who_write_them() {
        let dir = std::env::temp_dir().join(format!("rustium-keep-{}", std::process::id()));
        let start = || {
            let k = Keeper::default();
            k.open(&dir);
            k
        };
        let p = |l: &[&str]| l.iter().map(|s| s.as_bytes().to_vec()).collect::<Vec<_>>();
        let k = Keeper::default();
        k.write("a", &p(&["lost"]), false);
        assert_eq!(k.read("a"), None);
        let k = start();
        assert_eq!(k.read("a"), None);
        k.write("a", &p(&["one"]), false);
        k.write("a", &p(&["two", ""]), false);
        k.write("b c", &p(&["x"]), true);
        assert_eq!(k.read("a"), Some(p(&["one", "two", ""])));
        drop(k);
        let k = start();
        assert_eq!(k.list(""), ["a", "b c"]);
        assert_eq!(k.list("b"), ["b c"]);
        assert_eq!(k.read("a"), Some(p(&["one", "two", ""])));
        k.write("a", &p(&["new"]), true);
        k.write("a", &p(&["more"]), false);
        k.remove("b c");
        // A part that was not written to its end is dropped.
        let path = dir.join(short("a"));
        let whole = fs::read(&path).unwrap();
        drop(k);
        fs::write(&path, &whole[..whole.len() - 1]).unwrap();
        fs::write(dir.join("junk"), "x").unwrap();
        let k = start();
        assert_eq!(k.list(""), ["a"]);
        assert_eq!(k.read("a"), Some(p(&["new"])));
        k.write("a", &p(&["again"]), false);
        assert_eq!(k.read("a"), Some(p(&["new", "again"])));
        assert!(!dir.join("junk").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn sealed() {
        let s = seal(b"secret", false).unwrap();
        assert!(!s.windows(6).any(|w| w == b"secret"));
        assert_eq!(seal(&s, true).unwrap(), b"secret");
        assert_eq!(seal(b"junk", true), None);
    }
}
