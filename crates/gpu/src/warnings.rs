//! What the shader compiler warns about. It only tells the log, so this is one.
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Once};
use wgpu_core::pipeline::ShaderModule;

thread_local!(static HEARD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) });
/// The warnings about shaders, by where they are in memory.
static KEPT: Mutex<Option<HashMap<usize, Vec<String>>>> = Mutex::new(None);

struct Ear;

impl log::Log for Ear {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() == log::Level::Warn && m.target().starts_with("naga")
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            HEARD.with(|h| h.borrow_mut().push(r.args().to_string()));
        }
    }
    fn flush(&self) {}
}

/// Forgets what was heard before, and hears what comes on this thread.
pub fn listen() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if log::set_logger(&Ear).is_ok() {
            log::set_max_level(log::LevelFilter::Warn);
        }
    });
    HEARD.with(|h| h.borrow_mut().clear());
}

/// Notes that what was heard is about this shader.
pub fn keep(s: &Arc<ShaderModule>) {
    let heard = HEARD.with(|h| std::mem::take(&mut *h.borrow_mut()));
    let mut kept = KEPT.lock().unwrap();
    let kept = kept.get_or_insert_with(HashMap::new);
    let at = Arc::as_ptr(s) as usize;
    if heard.is_empty() {
        kept.remove(&at);
    } else {
        kept.insert(at, heard);
    }
}

pub fn of(s: &Arc<ShaderModule>) -> Vec<String> {
    KEPT.lock().unwrap().as_ref().and_then(|k| k.get(&(Arc::as_ptr(s) as usize)).cloned()).unwrap_or_default()
}
