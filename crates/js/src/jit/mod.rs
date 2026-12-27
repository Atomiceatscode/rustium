//! Compiles functions that run often to machine code.
//!
//! It works along with the interpreter: the code does the common cases of
//! simple instructions by itself, on the same registers in memory. Others it
//! leaves to functions in `calls`, and for what those do not do either it
//! returns the number of the instruction, which the interpreter runs before it
//! comes back. Garbage is only collected there.
//!
//! What makes the code fast is that it finds out which registers hold numbers
//! throughout a loop. Those need no checks, and the most used ones are kept in
//! the processor's registers. Every place where the code can be entered first
//! checks what the code after it relies on.

#[cfg(target_arch = "x86_64")]
mod asm;
mod calls;
#[cfg(target_arch = "x86_64")]
mod flow;
#[cfg(target_arch = "x86_64")]
mod gen;
mod memory;

use crate::code::{Cache, Code, Op};
use crate::heap::{Env, Object, Value};
use crate::vm::Vm;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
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
    pub code: *const Code,
    /// The first register, by its place on the stack.
    pub base: usize,
    /// How many values native code held on to when the interpreter started.
    pub temps: usize,
    /// The instruction to go on with, or `FAILED` or `RETURNED`.
    pub next: u32,
    /// Another frame is the innermost one, or its environment has changed.
    pub moved: bool,
    /// Whether the instruction that just ran jumps.
    pub taken: bool,
    /// What was thrown or returned.
    pub value: Value,
}

/// Stands for an instruction when something was thrown.
pub const FAILED: u32 = u32::MAX;
/// The same when the function was called from native code and returned.
pub const RETURNED: u32 = u32::MAX - 1;

/// A function in machine code.
pub struct Compiled {
    /// Where the code for each instruction can be entered, or 0.
    entries: Vec<u32>,
    base: *const u8,
    /// How far into an entry the part is that all frames share.
    inside: usize,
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
    /// The additions that were not of numbers.
    mixed: RefCell<HashSet<u32>>,
    /// Where machine code can call the function, or 0.
    quick: Cell<usize>,
}

/// Where `quick` is in it.
const QUICK: usize = std::mem::offset_of!(Heat, quick);

impl Heat {
    /// The machine code of a function that other machine code can call.
    #[inline]
    pub fn simple(&self) -> Option<&Compiled> {
        let c = self.code.get()?.as_deref()?;
        (self.quick.get() != 0 && c.has(0)).then_some(c)
    }

    /// Takes note of an addition that is not of numbers.
    #[inline]
    pub fn mix(&self, pc: usize) {
        if self.code.get().is_none() {
            self.mixed.borrow_mut().insert(pc as u32);
        }
    }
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
    pub unsafe fn run(&self, pc: usize, e: &mut Entry) -> u32 {
        // SAFETY: the code was made for this signature.
        unsafe {
            let f: extern "sysv64" fn(&mut Entry) -> u32 = std::mem::transmute(self.base.add(self.entries[pc] as usize));
            f(e)
        }
    }

    /// Where other machine code goes on at an instruction.
    fn inside(&self, pc: usize) -> usize {
        self.base as usize + self.entries[pc] as usize + self.inside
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
    let mixed = code.heat.mixed.take();
    let any = |(pc, op): (usize, &Op)| match *op {
        Op::Add { d, a, b } if mixed.contains(&(pc as u32)) => Op::AddAny { d, a, b },
        op => op,
    };
    let ops: Vec<Op> = code.ops.iter().enumerate().map(any).collect();
    let gen::Output { bytes, entries, inside, quick } = gen::generate(vm, code, &ops)?;
    let (base, chunk) = vm.machine_code.add(&bytes)?;
    code.heat.quick.set(quick.map_or(0, |q| base as usize + q));
    Some(Box::new(Compiled { entries, base, inside, _chunk: chunk }))
}
#[cfg(not(target_arch = "x86_64"))]
fn compile(_: &mut Vm, _: &Code) -> Option<Box<Compiled>> {
    None
}

pub use memory::Pool;
