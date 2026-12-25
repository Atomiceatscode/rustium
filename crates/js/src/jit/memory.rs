//! Memory for machine code. It can be written or run, but never both.

use std::rc::Rc;

const SIZE: usize = 256 << 10;

/// Pages that are freed once no function is in them.
pub struct Chunk {
    base: *mut u8,
    size: usize,
}

/// The chunk that new functions go to.
#[derive(Default)]
pub struct Pool {
    chunk: Option<Rc<Chunk>>,
    used: usize,
}

impl Pool {
    /// Copies code to where it can run.
    pub fn add(&mut self, code: &[u8]) -> Option<(*const u8, Rc<Chunk>)> {
        let len = code.len().next_multiple_of(16);
        let chunk = match &self.chunk {
            Some(c) if self.used + len <= c.size => c.clone(),
            _ => {
                let size = len.next_multiple_of(SIZE);
                let base = system::allocate(size)?;
                self.used = 0;
                self.chunk.insert(Rc::new(Chunk { base, size })).clone()
            }
        };
        // SAFETY: the space was not given to anyone else. No code runs now, as
        // it never calls anything that could lead here.
        let at = unsafe {
            if !system::protect(chunk.base, chunk.size, false) {
                return None;
            }
            let at = chunk.base.add(self.used);
            std::ptr::copy_nonoverlapping(code.as_ptr(), at, code.len());
            if !system::protect(chunk.base, chunk.size, true) {
                return None;
            }
            at
        };
        self.used += len;
        Some((at, chunk))
    }
}

impl Drop for Chunk {
    fn drop(&mut self) {
        // SAFETY: nothing refers to it any more.
        unsafe { system::free(self.base, self.size) }
    }
}

#[cfg(windows)]
mod system {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn VirtualAlloc(at: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
        fn VirtualProtect(at: *mut c_void, size: usize, protect: u32, old: *mut u32) -> i32;
        fn VirtualFree(at: *mut c_void, size: usize, kind: u32) -> i32;
        fn FlushInstructionCache(process: *mut c_void, at: *const c_void, size: usize) -> i32;
        fn GetCurrentProcess() -> *mut c_void;
    }
    pub fn allocate(size: usize) -> Option<*mut u8> {
        // Reserves and commits pages to read and write.
        // SAFETY: the system chooses the place.
        let p = unsafe { VirtualAlloc(std::ptr::null_mut(), size, 0x3000, 4) };
        (!p.is_null()).then_some(p.cast())
    }
    pub unsafe fn protect(at: *mut u8, size: usize, run: bool) -> bool {
        let mut old = 0;
        // SAFETY: the caller has these pages.
        unsafe {
            let ok = VirtualProtect(at.cast(), size, if run { 0x20 } else { 4 }, &mut old) != 0;
            ok && (!run || FlushInstructionCache(GetCurrentProcess(), at.cast(), size) != 0)
        }
    }
    pub unsafe fn free(at: *mut u8, _: usize) {
        // SAFETY: the caller has these pages.
        unsafe { VirtualFree(at.cast(), 0, 0x8000) };
    }
}

#[cfg(unix)]
mod system {
    use std::ffi::c_void;
    unsafe extern "C" {
        fn mmap(at: *mut c_void, size: usize, protect: i32, flags: i32, file: i32, offset: i64) -> *mut c_void;
        fn mprotect(at: *mut c_void, size: usize, protect: i32) -> i32;
        fn munmap(at: *mut c_void, size: usize) -> i32;
    }
    const PRIVATE_ANONYMOUS: i32 = if cfg!(target_os = "linux") { 0x22 } else { 0x1002 };
    pub fn allocate(size: usize) -> Option<*mut u8> {
        // SAFETY: the system chooses the place.
        let p = unsafe { mmap(std::ptr::null_mut(), size, 3, PRIVATE_ANONYMOUS, -1, 0) };
        (p as isize != -1).then_some(p.cast())
    }
    pub unsafe fn protect(at: *mut u8, size: usize, run: bool) -> bool {
        // SAFETY: the caller has these pages.
        unsafe { mprotect(at.cast(), size, if run { 5 } else { 3 }) == 0 }
    }
    pub unsafe fn free(at: *mut u8, size: usize) {
        // SAFETY: the caller has these pages.
        unsafe { munmap(at.cast(), size) };
    }
}
