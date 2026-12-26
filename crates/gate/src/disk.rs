//! Files that the user has let pages use. Where a process has none by itself,
//! the one that started it reads and writes them for it, and checks that they
//! are among those.

use crate::{gate, pack, unpack, Gate, Pack};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::SystemTime;

/// Whether it is a directory, and when it was changed.
pub type State = (bool, SystemTime);

const KINDS: [io::ErrorKind; 10] = [
    io::ErrorKind::Other, io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied, io::ErrorKind::DirectoryNotEmpty, io::ErrorKind::AlreadyExists,
    io::ErrorKind::NotADirectory, io::ErrorKind::IsADirectory, io::ErrorKind::InvalidInput, io::ErrorKind::StorageFull, io::ErrorKind::InvalidFilename,
];
impl Pack for io::Error {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(KINDS.iter().position(|k| *k == self.kind()).unwrap_or(0) as u8);
    }
    fn get(from: &mut &[u8]) -> Option<io::Error> {
        Some((*KINDS.get(u8::get(from)? as usize)?).into())
    }
}

fn allowed() -> MutexGuard<'static, Vec<PathBuf>> {
    static ALL: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}
/// Lets the other process use a file, or all that is in a directory.
pub fn allow(p: &Path) {
    allowed().push(p.to_path_buf());
}
fn may(p: &Path) -> io::Result<()> {
    let plain = p.is_absolute() && !p.components().any(|c| matches!(c, Component::ParentDir));
    // A colon after the drive would name a hidden part of a file.
    let plain = plain && !p.components().any(|c| matches!(c, Component::Normal(n) if n.to_string_lossy().contains(':')));
    if plain && allowed().iter().any(|a| p.starts_with(a)) { Ok(()) } else { Err(io::ErrorKind::PermissionDenied.into()) }
}

macro_rules! disk {
    ($($(#[$doc:meta])* $name:ident($p:ident: &Path $(, $arg:ident: $ty:ty as $own:ty)?) -> $r:ty = $topic:literal $do:expr;)*) => {
        $($(#[$doc])* pub fn $name($p: &Path $(, $arg: $ty)?) -> io::Result<$r> {
            match gate() {
                Some(g) => g.ask($topic, &($p.to_path_buf(), $(<$own>::from($arg))?)).unwrap_or(Err(io::ErrorKind::PermissionDenied.into())),
                None => $do,
            }
        })*
        /// Does what a message says whose topic begins with `disk `.
        pub fn handle(_: &Gate, topic: &str, body: &[u8]) -> Option<Vec<u8>> {
            match topic {
                $($topic => {
                    let (p, $($arg)?) = unpack::<(PathBuf, $($own)?)>(body)?;
                    let $p = p.as_path();
                    Some(pack(&may($p).and_then(|_| $do)))
                })*
                "disk fonts" => Some(pack(&read_fonts())),
                _ => None,
            }
        }
    };
}
disk! {
    state(p: &Path) -> State = "disk state" fs::metadata(p).and_then(|m| Ok((m.is_dir(), m.modified()?)));
    create_dir(p: &Path) -> () = "disk create dir" fs::create_dir(p);
    create(p: &Path) -> () = "disk create" fs::OpenOptions::new().write(true).create_new(true).open(p).map(drop);
    /// The names in a directory, and whether they are directories.
    list(p: &Path) -> Vec<(String, bool)> = "disk list" Ok(fs::read_dir(p)?.flatten().filter_map(|e| Some((e.file_name().into_string().ok()?, e.file_type().ok()?.is_dir()))).collect::<Vec<_>>());
    read(p: &Path) -> Vec<u8> = "disk read" fs::read(p);
    write(p: &Path, new: Vec<u8> as Vec<u8>) -> () = "disk write" fs::write(p, new);
    remove_file(p: &Path) -> () = "disk remove file" fs::remove_file(p);
    remove_dir(p: &Path) -> () = "disk remove dir" fs::remove_dir(p);
    remove_all(p: &Path) -> () = "disk remove all" fs::remove_dir_all(p);
    rename(p: &Path, to: &Path as PathBuf) -> () = "disk rename" may_too(&to).and_then(|_| fs::rename(p, to));
}
/// The fonts that only this user has installed, where the process cannot see
/// them by itself.
pub fn fonts() -> &'static [Arc<Vec<u8>>] {
    static ALL: OnceLock<Vec<Arc<Vec<u8>>>> = OnceLock::new();
    ALL.get_or_init(|| gate().and_then(|g| g.ask("disk fonts", &())).unwrap_or_default())
}
fn read_fonts() -> Vec<Vec<u8>> {
    let Some(home) = std::env::var_os("LOCALAPPDATA") else { return Vec::new() };
    let Ok(dir) = fs::read_dir(Path::new(&home).join("Microsoft\\Windows\\Fonts")) else { return Vec::new() };
    let is_font = |p: &PathBuf| p.extension().is_some_and(|e| ["ttf", "otf", "ttc", "otc"].iter().any(|k| e.eq_ignore_ascii_case(k)));
    dir.flatten().map(|e| e.path()).filter(is_font).filter_map(|p| fs::read(p).ok()).collect()
}
/// The second path of two, which only matters on the other side of a gate.
fn may_too(p: &(impl AsRef<Path> + ?Sized)) -> io::Result<()> {
    if allowed().is_empty() { Ok(()) } else { may(p.as_ref()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_was_picked() {
        let dir = std::env::temp_dir().join(format!("rustium-gate-{}", std::process::id()));
        fs::create_dir_all(dir.join("in")).unwrap();
        allow(&dir.join("in"));
        assert!(may(&dir.join("in/a/b")).is_ok());
        for bad in ["out", "in/../out", "in/a:b", "inn"] {
            assert!(may(&dir.join(bad)).is_err(), "{bad}");
        }
        assert!(may(Path::new("in/a")).is_err());
        let ask = |topic: &str, p: &str| {
            let g = Gate::new(io::empty(), io::sink(), |_, _, _| None, || {});
            unpack::<io::Result<()>>(&handle(&g, topic, &pack(&(dir.join(p),))).unwrap()).unwrap().map_err(|e| e.kind())
        };
        assert_eq!(ask("disk create", "in/x"), Ok(()));
        assert_eq!(ask("disk create", "in/x"), Err(io::ErrorKind::AlreadyExists));
        assert_eq!(ask("disk create", "x"), Err(io::ErrorKind::PermissionDenied));
        fs::remove_dir_all(&dir).unwrap();
    }
}
