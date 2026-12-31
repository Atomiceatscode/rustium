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
pub(crate) mod asm;
mod calls;
#[cfg(target_arch = "x86_64")]
mod flow;
#[cfg(target_arch = "x86_64")]
mod inline;
#[cfg(target_arch = "x86_64")]
mod gen;
mod memory;

use crate::code::{Cache, Code, Op};
use crate::heap::{Env, Object, Value};
use crate::vm::Vm;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ptr::NonNull;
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

/// A function that was called by way of a `Bridge` has returned.
pub const LANDED: u32 = u32::MAX - 2;
/// It has to be called in another way.
pub const REFUSED: u32 = u32::MAX - 3;

/// What native code calls quick functions with, from inside of a script.
#[derive(Clone)]
pub struct Bridge {
    base: *const u8,
    /// Where functions return to that were called with it.
    pub landing: usize,
    _chunk: Rc<memory::Chunk>,
}
impl Bridge {
    #[cfg(target_arch = "x86_64")]
    pub fn new(pool: &mut Pool) -> Option<Bridge> {
        let (bytes, at) = gen::bridge()?;
        let (base, chunk) = pool.add(&bytes)?;
        Some(Bridge { base, landing: base as usize + at, _chunk: chunk })
    }
    #[cfg(not(target_arch = "x86_64"))]
    pub fn new(_: &mut Pool) -> Option<Bridge> {
        None
    }
    /// Calls the function at `quick`. `back` has the next instruction of the
    /// innermost frame, and the register of it that gets the result in the
    /// upper half.
    ///
    /// # Safety
    /// There has to be a frame, and `e` must be for the new one.
    #[inline(always)]
    pub unsafe fn run(&self, e: &mut Entry, quick: usize, back: u64, n: u32, c: &crate::heap::Closure, f: u32) -> u32 {
        // SAFETY: the code was made for this signature.
        unsafe {
            let go: extern "sysv64" fn(&mut Entry, usize, u64, u32, *const crate::heap::Closure, u32) -> u32 = std::mem::transmute(self.base);
            go(e, quick, back, n, c, f)
        }
    }
}

/// A function in machine code.
pub struct Compiled {
    /// Where the code for each instruction can be entered, or 0.
    entries: Vec<u32>,
    base: *const u8,
    /// How far into an entry the part is that all frames share.
    inside: usize,
    _inlined: Vec<std::rc::Weak<Code>>,
    _chunk: Rc<memory::Chunk>,
}

/// How often something runs before it is compiled. For tests, the environment
/// can give another number, or `off`.
pub(crate) fn hot() -> u32 {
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
    /// The code to use, once there is some.
    code: Cell<Option<NonNull<Compiled>>>,
    /// All that was made, as older code may still be running.
    made: RefCell<Vec<Box<Compiled>>>,
    /// It can't be compiled.
    never: Cell<bool>,
    /// The operators that had to do with something else than numbers.
    mixed: RefCell<HashSet<u32>>,
    /// How often that happened where the code expects numbers.
    wrong: Cell<u32>,
    /// Where machine code can call the function, or 0.
    quick: Cell<usize>,
    /// The same for `new`.
    make: Cell<usize>,
}

/// Where `quick` is in it.
const QUICK: usize = std::mem::offset_of!(Heat, quick);

impl Heat {
    #[inline(always)]
    fn make(&self) -> usize {
        self.make.get()
    }
    /// Where a `Bridge` finds the function, or 0.
    #[inline(always)]
    pub fn quick(&self) -> usize {
        self.quick.get()
    }
    /// The machine code of a function that other machine code can call.
    #[inline]
    pub fn simple(&self) -> Option<&Compiled> {
        let c = self.get()?;
        (self.quick.get() != 0 && c.has(0)).then_some(c)
    }

    #[inline(always)]
    fn get(&self) -> Option<&Compiled> {
        // SAFETY: it is in `made`, from which nothing is ever removed.
        self.code.get().map(|c| unsafe { c.as_ref() })
    }

    /// Takes note of an operator that is not used on numbers.
    pub fn mix(&self, pc: usize) {
        if self.never.get() {
            return;
        }
        self.mixed.borrow_mut().insert(pc as u32);
        if self.code.get().is_some() {
            // The code was made too early to know this. It is worth making
            // again, though not all the time.
            let n = self.wrong.get() + 1;
            self.wrong.set(n);
            let made = self.made.borrow().len() as u32;
            if made < 5 && n > 20 << (2 * made) {
                self.wrong.set(0);
                self.quick.set(0);
                self.make.set(0);
                self.code.set(None);
            }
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
    if let Some(c) = code.heat.get() {
        return Some(c);
    }
    let n = code.heat.count.get().saturating_add(by);
    code.heat.count.set(n);
    if n < hot() || vm.stress || code.heat.never.get() {
        return None;
    }
    let Some(c) = compile(vm, code) else {
        code.heat.never.set(true);
        return None;
    };
    code.heat.code.set(Some(NonNull::from(&*c)));
    code.heat.made.borrow_mut().push(c);
    code.heat.get()
}

#[cfg(target_arch = "x86_64")]
fn compile(vm: &mut Vm, code: &Code) -> Option<Box<Compiled>> {
    if code.ops.len() > 30_000 {
        return None;
    }
    let mixed = code.heat.mixed.borrow().clone();
    let any = |(pc, op): (usize, &Op)| match *op {
        Op::Add { d, a, b } if mixed.contains(&(pc as u32)) => Op::AddAny { d, a, b },
        Op::Sub { d, .. }
        | Op::Mul { d, .. }
        | Op::Div { d, .. }
        | Op::Mod { d, .. }
        | Op::Shl { d, .. }
        | Op::Shr { d, .. }
        | Op::UShr { d, .. }
        | Op::And { d, .. }
        | Op::Or { d, .. }
        | Op::Xor { d, .. }
        | Op::Lt { d, .. }
        | Op::Gt { d, .. }
        | Op::Le { d, .. }
        | Op::Ge { d, .. }
            if mixed.contains(&(pc as u32)) =>
        {
            Op::BinAny { d }
        }
        Op::JLt { to, .. }
        | Op::JNotLt { to, .. }
        | Op::JLe { to, .. }
        | Op::JNotLe { to, .. }
        | Op::JGt { to, .. }
        | Op::JNotGt { to, .. }
        | Op::JGe { to, .. }
        | Op::JNotGe { to, .. }
            if mixed.contains(&(pc as u32)) =>
        {
            Op::JumpAny { to }
        }
        op => op,
    };
    let mut ops: Vec<Op> = code.ops.iter().enumerate().map(any).collect();
    let plans = inline::plans(vm, code, &mixed);
    for (&pc, plan) in &plans {
        if let Op::Call { d, f, n } = ops[pc] {
            ops[pc] = Op::Quick { d, f, n, num: inline::is_number(plan) };
        }
    }
    let gen::Output { bytes, entries, inside, quick, make } = gen::generate(vm, code, &ops, &plans)?;
    let (base, chunk) = vm.machine_code.add(&bytes)?;
    code.heat.quick.set(quick.map_or(0, |q| base as usize + q));
    code.heat.make.set(make.map_or(0, |q| base as usize + q));
    Some(Box::new(Compiled { entries, base, inside, _chunk: chunk, _inlined: inline::held(&plans) }))
}
#[cfg(not(target_arch = "x86_64"))]
fn compile(_: &mut Vm, _: &Code) -> Option<Box<Compiled>> {
    None
}

pub use memory::{Chunk, Pool};
