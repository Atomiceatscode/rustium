//! Files that pages and links give to the user.

use std::path::{Path, PathBuf};

/// Where downloads go: the user's folder for them, or else the current one.
pub fn folder() -> PathBuf {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let known = home.map(|h| Path::new(&h).join("Downloads")).filter(|d| d.is_dir());
    known.unwrap_or_else(|| PathBuf::from("."))
}

/// Turns what a server or page calls a file into a name that is safe here.
fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = last.chars().map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c }).collect();
    let clean = clean.trim().trim_matches('.').trim();
    let clean: String = clean.chars().take(120).collect();
    let stem = clean.split('.').next().unwrap_or("").to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    match clean.as_str() {
        "" => "download".into(),
        _ if device => format!("_{clean}"),
        _ => clean,
    }
}

/// Writes a file under a name that isn't taken, and returns where it is.
pub fn save(folder: &Path, name: &str, body: &[u8], from_web: bool) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let name = safe_name(name);
    let (stem, end) = match name.rfind('.').filter(|&i| i > 0) {
        Some(i) => name.split_at(i),
        None => (name.as_str(), ""),
    };
    for n in 0..1000 {
        let path = folder.join(if n == 0 { name.clone() } else { format!("{stem} ({n}){end}") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                f.write_all(body)?;
                if cfg!(windows) && from_web {
                    // Windows warns before it runs files with this mark.
                    let mut mark = path.clone().into_os_string();
                    mark.push(":Zone.Identifier");
                    let _ = std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
                }
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe() {
        assert_eq!(safe_name("../../evil.txt"), "evil.txt");
        assert_eq!(safe_name("C:\\a\\b?.pdf"), "b_.pdf");
        assert_eq!(safe_name("nul.txt"), "_nul.txt");
        assert_eq!(safe_name(" .. "), "download");
    }

    #[test]
    fn files_do_not_replace_others() {
        let dir = std::env::temp_dir().join(format!("rustium-downloads-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = save(&dir, "a.txt", b"1", false).unwrap();
        let b = save(&dir, "a.txt", b"2", false).unwrap();
        assert_eq!((std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap()), (b"1".to_vec(), b"2".to_vec()));
        assert!(b.ends_with("a (1).txt"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
