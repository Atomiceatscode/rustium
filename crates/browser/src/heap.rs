//! What memory is used for, in builds with the `heap` feature: of about every
//! 32 KiB that are asked for, the place that asks is noted for as long as the
//! block lives. With `RUSTIUM_HEAP` set to the start of a file name, what was
//! there at the fullest moment and what is there now are written every second.

use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;

const EACH: u64 = 32 << 10;
const DEPTH: usize = 60;
/// How many noted blocks have an address that falls on each place.
static MARKS: [AtomicU8; 1 << 20] = [const { AtomicU8::new(0) }; 1 << 20];
static COUNT: AtomicU64 = AtomicU64::new(0);
/// Bytes in all blocks, with what the allocator rounds them up by.
static ALL: AtomicUsize = AtomicUsize::new(0);
static LIVE: AtomicUsize = AtomicUsize::new(0);
static ON: AtomicBool = AtomicBool::new(false);
#[derive(Clone)]
struct Noted {
    size: u64,
    stack: [usize; DEPTH],
}
static NOTED: Mutex<Option<HashMap<usize, Box<Noted>>>> = Mutex::new(None);

extern "system" {
    fn RtlCaptureStackBackTrace(skip: u32, count: u32, to: *mut usize, hash: *mut u32) -> u16;
    fn GetModuleHandleW(name: *const u16) -> usize;
}
extern "C" {
    fn mi_usable_size(block: *const u8) -> usize;
}
std::thread_local!(static BUSY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

fn mark(p: usize) -> &'static AtomicU8 {
    &MARKS[(p >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 44]
}

/// Whether this thread is inside this module; what the module itself allocates is not counted.
fn inside(f: impl FnOnce()) {
    if !BUSY.try_with(|b| b.replace(true)).unwrap_or(true) {
        f();
        BUSY.with(|b| b.set(false));
    }
}

pub fn taken(p: *mut u8, size: usize) {
    // SAFETY: the allocator has just made it, or it is null.
    ALL.fetch_add(unsafe { mi_usable_size(p) }, Relaxed);
    if !ON.load(Relaxed) || p.is_null() {
        return;
    }
    let before = COUNT.fetch_add(size as u64, Relaxed);
    if before / EACH == (before + size as u64) / EACH {
        return;
    }
    inside(|| {
        let mut n = Box::new(Noted { size: (size as u64).max(EACH), stack: [0; DEPTH] });
        // SAFETY: there is room for as many addresses.
        unsafe { RtlCaptureStackBackTrace(1, DEPTH as u32, n.stack.as_mut_ptr(), std::ptr::null_mut()) };
        LIVE.fetch_add(n.size as usize, Relaxed);
        mark(p as usize).fetch_add(1, Relaxed);
        NOTED.lock().unwrap().get_or_insert_default().insert(p as usize, n);
    });
}

pub fn given(p: *mut u8) {
    // SAFETY: as above.
    ALL.fetch_sub(unsafe { mi_usable_size(p) }, Relaxed);
    if mark(p as usize).load(Relaxed) == 0 {
        return;
    }
    inside(|| {
        if let Some(n) = NOTED.lock().unwrap().as_mut().and_then(|m| m.remove(&(p as usize))) {
            mark(p as usize).fetch_sub(1, Relaxed);
            LIVE.fetch_sub(n.size as usize, Relaxed);
        }
    });
}

fn write(path: &str, all: &[Noted]) {
    // SAFETY: asks for this program itself.
    let base = unsafe { GetModuleHandleW(std::ptr::null()) };
    let mut s = String::new();
    for n in all {
        s += &n.size.to_string();
        for a in n.stack.iter().take_while(|a| **a != 0) {
            s += &format!(" {:x}", a.wrapping_sub(base));
        }
        s.push('\n');
    }
    let _ = std::fs::File::create(path).and_then(|mut f| f.write_all(s.as_bytes()));
}

pub fn start() {
    let Ok(path) = std::env::var("RUSTIUM_HEAP") else { return };
    ON.store(true, Relaxed);
    std::thread::spawn(move || {
        BUSY.with(|b| b.set(true));
        let id = std::process::id();
        let (mut most, mut tick) = (0, 0);
        let all = || NOTED.lock().unwrap().iter().flat_map(|m| m.values().map(|n| (**n).clone())).collect::<Vec<_>>();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(50));
            tick += 1;
            let live = LIVE.load(Relaxed);
            if live > most + most / 20 {
                most = live;
                write(&format!("{path}-{id}-most.txt"), &all());
            }
            if tick % 20 == 0 {
                let _ = std::fs::write(format!("{path}-{id}-all.txt"), format!("{:.1} MB in blocks\n", ALL.load(Relaxed) as f64 / 1048576.0));
                write(&format!("{path}-{id}-now.txt"), &all());
            }
        }
    });
}
