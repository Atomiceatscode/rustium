//! Where the user has been, for `:visited`.

use rustium_url::Url;
use std::collections::HashSet;
use std::sync::Mutex;

static PLACES: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Notes that a page has been shown.
pub(crate) fn note(u: &Url) {
    if !matches!(u.scheme.as_str(), "http" | "https" | "file") {
        return;
    }
    if let Ok(mut p) = PLACES.lock() {
        p.get_or_insert_default().insert(u.to_string());
    }
}

pub(crate) fn has_been(u: &Url) -> bool {
    PLACES.lock().is_ok_and(|p| p.as_ref().is_some_and(|p| p.contains(&u.to_string())))
}
