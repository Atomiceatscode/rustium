//! The directory in which the browser keeps what has to be there the next time.

use crate::Options;
use std::fs::{File, OpenOptions};
use std::path::PathBuf;

pub struct Profile {
    pub dir: PathBuf,
    /// Keeps other browsers from it while it is open.
    _lock: File,
}

/// Opens it, unless nothing is to be kept. A second browser that wants the
/// same one gets nothing either: the two would destroy each other's files.
pub fn open(o: &Options) -> Option<Profile> {
    if o.incognito {
        return None;
    }
    let dir = o.profile.clone().or_else(|| Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Rustium").join("User Data")))?;
    let lock = std::fs::create_dir_all(&dir).and_then(|_| alone(OpenOptions::new().write(true).create(true).truncate(false)).open(dir.join("Lock")));
    match lock {
        Ok(f) => Some(Profile { dir, _lock: f }),
        Err(e) => {
            eprintln!("rustium: nothing is kept after this: {}: {e}", dir.display());
            None
        }
    }
}
#[cfg(windows)]
fn alone(o: &mut OpenOptions) -> &mut OpenOptions {
    std::os::windows::fs::OpenOptionsExt::share_mode(o, 0)
}
#[cfg(not(windows))]
fn alone(o: &mut OpenOptions) -> &mut OpenOptions {
    o
}
