//! Memory that several threads use at once, for `SharedArrayBuffer` and
//! shared memories of WebAssembly, and waiting for changes to it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::thread::Thread;

/// Memory that never moves. Its end can go up, but not down.
pub struct Block {
    start: *mut u8,
    len: AtomicUsize,
    max: usize,
    growing: Mutex<()>,
}
// SAFETY: the memory is only given away as raw bytes, whose readers live with
// what others write, as the memory model of ECMAScript wants.
unsafe impl Send for Block {}
unsafe impl Sync for Block {}

#[cfg(windows)]
pub(crate) mod sys {
    use std::ffi::c_void;
    extern "system" {
        fn VirtualAlloc(at: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
        fn VirtualFree(at: *mut c_void, size: usize, kind: u32) -> i32;
    }
    /// Sets addresses aside without using any memory.
    pub fn reserve(n: usize) -> *mut u8 {
        unsafe { VirtualAlloc(std::ptr::null_mut(), n, 0x2000, 1).cast() }
    }
    /// Puts zeroed memory behind a part of them.
    pub fn commit(at: *mut u8, n: usize) -> bool {
        n == 0 || unsafe { !VirtualAlloc(at.cast(), n, 0x1000, 4).is_null() }
    }
    pub fn free(at: *mut u8, _: usize) {
        unsafe { VirtualFree(at.cast(), 0, 0x8000) };
    }
}
#[cfg(not(windows))]
pub(crate) mod sys {
    use std::alloc::{alloc_zeroed, dealloc, Layout};
    fn layout(n: usize) -> Layout {
        Layout::from_size_align(n, 4096).unwrap_or(Layout::new::<u8>())
    }
    // Other systems give memory only once it is used.
    pub fn reserve(n: usize) -> *mut u8 {
        unsafe { alloc_zeroed(layout(n)) }
    }
    pub fn commit(_: *mut u8, _: usize) -> bool {
        true
    }
    pub fn free(at: *mut u8, n: usize) {
        unsafe { dealloc(at, layout(n)) }
    }
}

impl Block {
    pub fn new(len: usize, max: usize) -> Option<Arc<Block>> {
        let max = max.max(len).max(1);
        let start = sys::reserve(max);
        if start.is_null() {
            return None;
        }
        let b = Block { start, len: AtomicUsize::new(len), max, growing: Mutex::new(()) };
        sys::commit(start, len).then(|| Arc::new(b))
    }
    pub fn len(&self) -> usize {
        self.len.load(SeqCst)
    }
    pub fn max(&self) -> usize {
        self.max
    }
    /// Changes the length to what `f` makes of the old one, which is given.
    pub fn grow(&self, f: impl FnOnce(usize) -> Option<usize>) -> Option<usize> {
        let _one = self.growing.lock().unwrap_or_else(|e| e.into_inner());
        let old = self.len();
        let new = f(old).filter(|&n| n >= old && n <= self.max)?;
        // SAFETY: within what was reserved.
        if !sys::commit(unsafe { self.start.add(old) }, new - old) {
            return None;
        }
        self.len.store(new, SeqCst);
        Some(old)
    }
    /// The first bytes as a vector that must be forgotten, not dropped.
    pub(crate) fn view(&self, len: usize) -> Vec<u8> {
        debug_assert!(len <= self.len());
        // SAFETY: the bytes are there as long as the block, and `Buffer`,
        // the only one to hold this, forgets it and never lets it grow.
        unsafe { Vec::from_raw_parts(self.start, len, self.max) }
    }
}
impl Drop for Block {
    fn drop(&mut self) {
        sys::free(self.start, self.max);
    }
}
impl std::fmt::Debug for Block {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Block({})", self.len())
    }
}

/// Reads 1, 2, 4 or 8 bytes at once.
///
/// # Safety
/// `p` must be valid and a multiple of `n`.
pub(crate) unsafe fn load(p: *mut u8, n: usize) -> u64 {
    match n {
        1 => AtomicU8::from_ptr(p).load(SeqCst) as u64,
        2 => AtomicU16::from_ptr(p.cast()).load(SeqCst) as u64,
        4 => AtomicU32::from_ptr(p.cast()).load(SeqCst) as u64,
        _ => AtomicU64::from_ptr(p.cast()).load(SeqCst),
    }
}
/// Changes a number unless `f` gives nothing, and says what it was.
///
/// # Safety
/// `p` must be valid and a multiple of `n`.
pub(crate) unsafe fn update(p: *mut u8, n: usize, mut f: impl FnMut(u64) -> Option<u64>) -> u64 {
    macro_rules! with {
        ($a:ident, $t:ty) => {{
            let r = $a::from_ptr(p.cast()).try_update(SeqCst, SeqCst, |v| f(v as u64).map(|v| v as $t));
            r.unwrap_or_else(|v| v) as u64
        }};
    }
    match n {
        1 => with!(AtomicU8, u8),
        2 => with!(AtomicU16, u16),
        4 => with!(AtomicU32, u32),
        _ => with!(AtomicU64, u64),
    }
}

/// Tells a thread that one of its promises has to be looked at.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

const WAITING: u8 = 0;
const WOKEN: u8 = 1;
const LATE: u8 = 2;

pub(crate) struct Waiter {
    state: AtomicU8,
    /// The thread that sleeps, if one does.
    thread: Option<Thread>,
    wake: Option<Wake>,
    at: usize,
}
impl Waiter {
    /// Whether it was woken. Nothing if it goes on waiting.
    pub(crate) fn outcome(&self) -> Option<bool> {
        match self.state.load(SeqCst) {
            WAITING => None,
            s => Some(s == WOKEN),
        }
    }
    /// Ends the waiting, unless it has ended. True if it was woken before.
    pub(crate) fn give_up(self: &Arc<Self>) -> bool {
        let mut all = waiters();
        let woken = self.state.compare_exchange(WAITING, LATE, SeqCst, SeqCst).is_err_and(|s| s == WOKEN);
        if let Some(l) = all.get_mut(&self.at) {
            l.retain(|w| !Arc::ptr_eq(w, self));
            if l.is_empty() {
                all.remove(&self.at);
            }
        }
        woken
    }
}

/// Who waits, by address.
type Waiters = HashMap<usize, Vec<Arc<Waiter>>>;
fn waiters() -> MutexGuard<'static, Waiters> {
    static ALL: LazyLock<Mutex<Waiters>> = LazyLock::new(Default::default);
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Starts to wait at an address if `same` still holds. Nothing if it doesn't.
pub(crate) fn wait(p: *mut u8, wake: Option<Wake>, same: impl FnOnce() -> bool) -> Option<Arc<Waiter>> {
    let mut all = waiters();
    if !same() {
        return None;
    }
    let thread = wake.is_none().then(std::thread::current);
    let w = Arc::new(Waiter { state: AtomicU8::new(WAITING), thread, wake, at: p as usize });
    all.entry(p as usize).or_default().push(w.clone());
    Some(w)
}
/// Wakes the first `count` that wait at an address, and says how many.
pub(crate) fn notify(p: *mut u8, count: usize) -> usize {
    let mut all = waiters();
    let Some(l) = all.get_mut(&(p as usize)) else { return 0 };
    let woken: Vec<_> = l.drain(..count.min(l.len())).collect();
    if l.is_empty() {
        all.remove(&(p as usize));
    }
    for w in &woken {
        w.state.store(WOKEN, SeqCst);
        w.thread.iter().for_each(Thread::unpark);
        w.wake.iter().for_each(|f| f());
    }
    woken.len()
}
