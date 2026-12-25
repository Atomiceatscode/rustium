//! Compiles functions that run often to machine code.
//!
//! It works along with the interpreter: the code does the common cases of
//! simple instructions by itself, on the same registers in memory. For all else
//! it returns the number of the instruction, which the interpreter runs before
//! it comes back. So nothing here can fail, run scripts or collect garbage.
//!
//! What makes the code fast is that it finds out which registers hold numbers
//! throughout a loop. Those need no checks, and the most used ones are kept in
//! the processor's registers. Every place where the code can be entered first
//! checks what the code after it relies on.

#[cfg(target_arch = "x86_64")]
mod asm;
#[cfg(target_arch = "x86_64")]
mod flow;
#[cfg(target_arch = "x86_64")]
mod gen;
mod memory;

use crate::code::{Cache, Code};
use crate::heap::{Env, Object, Value};
use crate::vm::Vm;
use std::cell::Cell;
use std::rc::Rc;

/// What the code gets when it is entered.
#[repr(C)]
pub struct Entry {
    pub regs: *mut Value,
    pub vm: *mut Vm,
    pub env: *const Env,
    pub objs: *mut Object,
    pub caches: *const Cell<Cache>,
    pub envs: *const Env,
}

/// A function in machine code.
pub struct Compiled {
    /// Where the code for each instruction can be entered, or 0.
    entries: Vec<u32>,
    base: *const u8,
    _chunk: Rc<memory::Chunk>,
}

/// How often something runs before it is compiled. For tests, the environment
/// can give another number, or `off`.
fn hot() -> u32 {
    static HOT: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *HOT.get_or_init(|| match std::env::var("RUSTIUM_JIT") {
        Ok(v) => v.parse().unwrap_or(u32::MAX),
        Err(_) => 400,
    })
}

/// What a function knows about its compilation.
#[derive(Default)]
pub struct Heat {
    count: Cell<u32>,
    code: std::cell::OnceCell<Option<Box<Compiled>>>,
}

impl Compiled {
    /// Whether the code can go on at an instruction.
    #[inline(always)]
    pub fn has(&self, pc: usize) -> bool {
        self.entries[pc] != 0
    }

    /// Runs from an instruction on, which `has` said is there. Gives the number
    /// of the one to go on with.
    ///
    /// # Safety
    /// The pointers have to be those of a frame that runs this function.
    #[inline(always)]
    pub unsafe fn run(&self, pc: usize, e: &Entry) -> usize {
        // SAFETY: the code was made for this signature.
        unsafe {
            let f: extern "sysv64" fn(&Entry) -> u32 = std::mem::transmute(self.base.add(self.entries[pc] as usize));
            f(e) as usize
        }
    }
}

/// The code of a function, if it runs often enough.
#[inline]
pub fn warm<'a>(vm: &mut Vm, code: &'a Code, by: u32) -> Option<&'a Compiled> {
    if let Some(c) = code.heat.code.get() {
        return c.as_deref();
    }
    let n = code.heat.count.get().saturating_add(by);
    code.heat.count.set(n);
    if n < hot() || vm.stress {
        return None;
    }
    code.heat.code.get_or_init(|| compile(vm, code)).as_deref()
}

#[cfg(target_arch = "x86_64")]
fn compile(vm: &mut Vm, code: &Code) -> Option<Box<Compiled>> {
    if code.ops.len() > 30_000 {
        return None;
    }
    let (bytes, entries) = gen::generate(vm, code)?;
    let (base, chunk) = vm.machine_code.add(&bytes)?;
    Some(Box::new(Compiled { entries, base, _chunk: chunk }))
}
#[cfg(not(target_arch = "x86_64"))]
fn compile(_: &mut Vm, _: &Code) -> Option<Box<Compiled>> {
    None
}

pub use memory::Pool;
