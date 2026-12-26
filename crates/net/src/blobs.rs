//! What `blob:` URLs stand for (File API §8). There is one store for the
//! whole program, so that images, workers and scripts all find them.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

#[derive(Clone)]
pub struct Blob {
    pub bytes: Arc<Vec<u8>>,
    pub mime: String,
}

fn store() -> MutexGuard<'static, HashMap<String, Blob>> {
    static STORE: LazyLock<Mutex<HashMap<String, Blob>>> = LazyLock::new(Default::default);
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn put(url: &str, bytes: Vec<u8>, mime: String) {
    store().insert(url.to_string(), Blob { bytes: Arc::new(bytes), mime });
}
pub fn remove(url: &str) {
    store().remove(url);
}
/// Finds the blob of a URL, whose fragment does not matter.
pub fn get(url: &str) -> Option<Blob> {
    store().get(url.split('#').next()?).cloned()
}

/// The part of `len` bytes that a `Range` header asks for.
pub fn range(header: &str, len: usize) -> Option<std::ops::Range<usize>> {
    let space = [' ', '\t'];
    let (a, b) = header.strip_prefix("bytes")?.trim_start_matches(space).strip_prefix('=')?.split_once('-')?;
    let number = |s: &str| match s.trim_matches(space) {
        "" => Some(None),
        s if s.bytes().all(|b| b.is_ascii_digit()) => s.parse::<usize>().ok().map(Some),
        _ => None,
    };
    let r = match (number(a)?, number(b)?) {
        (None, None) => return None,
        (None, Some(n)) => len.saturating_sub(n)..len,
        (Some(a), None) => a..len,
        (Some(a), Some(b)) if a <= b => a..len.min(b.saturating_add(1)),
        _ => return None,
    };
    (r.start < r.end).then_some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(range("bytes=0-4", 10), Some(0..5));
        assert_eq!(range("bytes=8-", 10), Some(8..10));
        assert_eq!(range("bytes=-3", 10), Some(7..10));
        assert_eq!(range("bytes=2-100", 10), Some(2..10));
        assert_eq!(range("bytes=10-", 10), None);
        assert_eq!(range("bytes=5-2", 10), None);
        assert_eq!(range("lines=1-2", 10), None);
    }

    #[test]
    fn finds_blobs() {
        put("blob:x/1", vec![1, 2], "a/b".into());
        assert_eq!(get("blob:x/1#top").map(|b| b.mime), Some("a/b".into()));
        remove("blob:x/1");
        assert!(get("blob:x/1").is_none());
    }
}
