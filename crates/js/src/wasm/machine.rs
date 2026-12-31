//! Machine code for functions that run often.
//!
//! It is made from the instructions of the interpreter, and can take the place
//! of the interpreter wherever a loop starts, a function is entered or an
//! instruction was left to the interpreter. The frames are the same for both,
//! so nothing of the code is on the stack of the processor, and it can stop
//! anywhere. It does so for whatever it does not know how to do, and for
//! everything that may fail: the interpreter then runs that instruction again.
//!
//! The registers of a function that are used most are in the processor's while
//! its code runs. At every place where the code can be entered they are loaded
//! as far as they are still needed.

mod vector;

use super::compile::Code;
use super::decode::Module;
use super::exec::Frame;
use super::ops::*;
use super::types::Types;
use super::{as_obj, Entity, Func, Instance, Target};
use crate::jit::asm::*;
use crate::jit::{Chunk, Pool};
use crate::vm::Vm;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::mem::offset_of;
use std::rc::Rc;

/// What the code and the interpreter tell each other.
#[repr(C)]
pub struct Context {
    pub fp: *mut u64,
    pub mem: *mut u8,
    pub size: u64,
    pub ticks: u32,
    /// Where the next frame goes, and where there are none or no more.
    pub top: *mut Frame,
    pub bottom: *mut Frame,
    pub end: *mut Frame,
    /// Where registers end.
    pub limit: usize,
    pub globals: *const *const Cell<u64>,
    /// The first table.
    pub table: *const u64,
    pub entries: usize,
    /// The function that has stopped.
    pub code: *const Code,
    pub inst: *const Instance,
    pub vm: *mut Vm,
}

pub struct Machine {
    base: *const u8,
    /// The instructions that it stops at, by the number it gives.
    exits: Vec<u32>,
    /// Where it can be entered before an instruction.
    lands: Vec<(u32, u32)>,
    _chunk: Rc<Chunk>,
}
impl Machine {
    pub fn land(&self, pc: usize) -> Option<*const u8> {
        let i = self.lands.binary_search_by_key(&(pc as u32), |l| l.0).ok()?;
        // SAFETY: it is inside of the code.
        Some(unsafe { self.base.add(self.lands[i].1 as usize) })
    }
    pub fn exit(&self, i: u32) -> usize {
        self.exits[i as usize] as usize
    }
}

/// A function that was called through a table.
#[derive(Clone, Copy)]
#[repr(C)]
struct Known {
    value: u64,
    ty: u64,
    /// The instance whose code calls it, and that has it.
    inst: *const Instance,
    code: *const Code,
}
const NOBODY: Known = Known { value: u64::MAX, ty: 0, inst: std::ptr::null(), code: std::ptr::null() };
const CALLS: usize = 1024;

/// How the engine gets into machine code.
#[derive(Default)]
pub struct Bridge {
    pool: Pool,
    /// By their numbers.
    calls: Vec<Cell<Known>>,
    fresh: Cell<bool>,
    base: Option<(*const u8, Rc<Chunk>)>,
}
impl Bridge {
    pub fn forget_calls(&self) {
        if !self.fresh.replace(true) {
            self.calls.iter().for_each(|c| c.set(NOBODY));
        }
    }
    /// Runs code from a place on. Gives the number of the exit.
    ///
    /// # Safety
    /// The context has to be for the function that the place belongs to.
    pub unsafe fn run(&self, cx: &mut Context, at: *const u8) -> u32 {
        let Some((base, _)) = &self.base else { unreachable!("there is no code without it") };
        // SAFETY: the code was made for this signature.
        unsafe {
            let go: extern "sysv64" fn(&mut Context, *const u8) -> u32 = std::mem::transmute(*base);
            go(cx, at)
        }
    }
}

const FP: R = R15;
const MEM: R = R14;
const SIZE: R = R13;
const CX: R = R12;
const SAVED: [R; 6] = [RBX, RBP, R12, R13, R14, R15];
/// Registers that can stand for one of a function.
const GENERAL: [R; 8] = [RBX, RSI, RDI, RBP, R8, R9, R10, R11];
const FLOAT: std::ops::Range<X> = 2..16;

fn cx(at: usize) -> M {
    M(CX, at as i32)
}
const FRAME: i32 = size_of::<Frame>() as i32;

/// The compiled function if the machine code of another can call it, or null.
extern "sysv64" fn of_table(cx: &Context, at: u64, imm: u64) -> *const Code {
    let find = || {
        // SAFETY: the interpreter that has called the code has them.
        let (inst, vm) = unsafe { (&*cx.inst, &*cx.vm) };
        let v = inst.tables.borrow().get((imm >> 32) as usize)?.1.items.borrow().get(at as usize).copied()?;
        let Some(Entity::Func(Func { ty, target: Target::Own(other, n), .. })) = vm.entity(as_obj(v)?) else { return None };
        if *ty != imm as u32 && !vm.wasm.types.def_matches(*ty, imm as u32) || !std::ptr::eq(Rc::as_ptr(other), cx.inst) {
            return None;
        }
        let code = &**inst.module.bodies[*n as usize].code.get()? as *const Code;
        vm.wasm.bridge.fresh.set(false);
        vm.wasm.bridge.calls[v as usize % CALLS].set(Known { value: v, ty: imm, inst: cx.inst, code });
        Some(code)
    };
    find().unwrap_or(std::ptr::null())
}

/// Compiles a function that the module defines.
pub fn compile(bridge: &mut Bridge, m: &Module, types: &Types, code: &Code) -> Option<Box<Machine>> {
    if bridge.base.is_none() {
        let mut a = Asm::default();
        SAVED.iter().for_each(|&r| a.push(r));
        a.alu_int(5, true, RSP, 8);
        a.mov(CX, RDI);
        a.load(FP, cx(offset_of!(Context, fp)));
        a.load(MEM, cx(offset_of!(Context, mem)));
        a.load(SIZE, cx(offset_of!(Context, size)));
        a.jmp_reg(RSI);
        bridge.base = Some(bridge.pool.add(&a.code)?);
        bridge.calls = vec![Cell::new(NOBODY); CALLS];
    }
    let g = Gen::new(m, types, code, bridge.calls.as_ptr() as u64)?;
    let (bytes, entry, exits, lands) = g.generate();
    let (base, chunk) = bridge.pool.add(&bytes)?;
    code.entry.set(base as usize + entry);
    Some(Box::new(Machine { base, exits, lands, _chunk: chunk }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Loc {
    Memory,
    G(R),
    X(X),
    /// Together with the next one, as a vector.
    V(X),
    /// The upper half of one.
    Upper(X),
}

/// What an instruction does with a register.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    General,
    Float,
    Either,
    Wide,
    /// It is only put somewhere else in memory.
    Part,
    Defines(Kind),
    /// Everything from here on is something else afterwards.
    Clobbers,
    /// Nobody knows what it needs.
    All,
}
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    General,
    Float,
    Either,
    Wide,
}

/// The conditions of the comparisons, in the order of the instructions.
const CONDITIONS: [Cc; 10] = [Cc::E, Cc::NE, Cc::L, Cc::B, Cc::G, Cc::A, Cc::LE, Cc::BE, Cc::GE, Cc::AE];

/// A family of instructions for integers: which one, whether for 64 bits,
/// whether with a constant.
#[derive(Clone, Copy)]
enum Whole {
    /// From `Add` to `Rotr`.
    Binary(u16, bool, bool),
    /// The last one is whether it jumps.
    Compare(Cc, bool, bool, bool),
}
fn whole(op: Op) -> Option<Whole> {
    let op = op as u16;
    let within = |first: Op, n: u16| op.checked_sub(first as u16).filter(|k| *k < n);
    for (add, eq, wide) in [(Op::Add32, Op::Eq32, false), (Op::Add64, Op::Eq64, true)] {
        if let Some(k) = within(add, 22) {
            return Some(Whole::Binary(k % 11, wide, k >= 11));
        }
        if let Some(k) = within(eq, 40) {
            return Some(Whole::Compare(CONDITIONS[k as usize % 10], wide, k / 10 % 2 == 1, k >= 20));
        }
    }
    None
}
/// The same for numbers: which one from `FAdd` to `FSqrt`, and whether it is
/// for 64 bits.
fn number(op: Op) -> Option<(u16, bool)> {
    let op = op as u16;
    [(Op::FAdd32, false), (Op::FAdd64, true)].into_iter().find_map(|(first, wide)| op.checked_sub(first as u16).filter(|k| *k < 20).map(|k| (k, wide)))
}

fn length(i: &Ins) -> usize {
    if matches!(i.op, Op::Shuffle | Op::Const2) { 2 } else { 1 }
}

struct Exit {
    pc: u32,
    /// Its registers are in memory already.
    flushed: bool,
    tick: bool,
    label: Label,
}

struct Gen<'a> {
    a: Asm,
    m: &'a Module,
    types: &'a Types,
    code: &'a Code,
    loc: Vec<Loc>,
    /// Those that are not in memory, by the bits that stand for them.
    kept: Vec<(usize, Loc)>,
    bits: Vec<u8>,
    /// Which of them are needed from an instruction on.
    live: Vec<u32>,
    labels: Vec<Option<Label>>,
    lands: BTreeMap<u32, Label>,
    exits: Vec<Exit>,
    /// Registers with an address, and how far memory goes on after it.
    known: Vec<(u16, u64)>,
    /// Addresses can have 64 bits.
    wide: bool,
    /// Vectors that follow the code.
    constants: Vec<(Label, u128)>,
    /// Where the functions of tables are remembered.
    calls: u64,
}

type Output = (Vec<u8>, usize, Vec<u32>, Vec<(u32, u32)>);

impl<'a> Gen<'a> {
    fn new(m: &'a Module, types: &'a Types, code: &'a Code, calls: u64) -> Option<Gen<'a>> {
        let n = code.ins.len();
        if n > 300_000 || code.locals - code.params > 400 {
            return None;
        }
        let mut g = Gen {
            a: Asm::default(),
            m,
            types,
            code,
            loc: vec![Loc::Memory; code.slots as usize + 2],
            kept: Vec::new(),
            bits: vec![u8::MAX; code.slots as usize + 2],
            live: Vec::new(),
            labels: vec![None; n + 1],
            lands: BTreeMap::new(),
            exits: Vec::new(),
            known: Vec::new(),
            wide: m.memories.iter().any(|m| m.wide),
            constants: Vec::new(),
            calls,
        };
        let weights = g.weights();
        let (mut all, mut outside) = (0.0, 0.0);
        g.each(|_, pc, i| {
            all += weights[pc];
            if !is_native(i.op) && !matches!(i.op, Op::CallOuter | Op::Unreachable | Op::Throw | Op::MemoryFill | Op::MemoryCopy | Op::MemoryGrow) {
                outside += weights[pc];
            }
        });
        if outside * 25.0 > all {
            return None;
        }
        g.allocate(&weights);
        g.find_live();
        Some(g)
    }

    fn each(&self, mut f: impl FnMut(&Self, usize, &Ins)) {
        let mut pc = 0;
        while let Some(i) = self.code.ins.get(pc) {
            f(self, pc, i);
            pc += length(i);
        }
    }

    /// How often each instruction probably runs.
    fn weights(&self) -> Vec<f32> {
        let n = self.code.ins.len();
        let mut loops: BTreeMap<usize, usize> = BTreeMap::new();
        self.each(|g, pc, i| {
            g.targets(pc, i, &mut |to| {
                if to <= pc {
                    let end = loops.entry(to).or_insert(pc);
                    *end = pc.max(*end);
                }
            })
        });
        let mut depth = vec![0i32; n + 1];
        for (from, to) in loops {
            depth[from] += 1;
            depth[to + 1] -= 1;
        }
        let mut now = 0;
        (0..n)
            .map(|i| {
                now += depth[i];
                8f32.powi(now.min(6))
            })
            .collect()
    }

    /// Where an instruction can lead other than to the next one.
    fn targets(&self, pc: usize, i: &Ins, f: &mut dyn FnMut(usize)) {
        let to = |by: i32| (pc as i64 + 1 + by as i64) as usize;
        match i.op {
            Op::Br | Op::BrIf | Op::BrIfNot | Op::BrNull | Op::BrNonNull => f(to(i.imm as i32)),
            Op::BrTable => (0..i.imm as usize).for_each(|k| f(pc + 1 + k)),
            op => match whole(op) {
                Some(Whole::Compare(_, _, true, true)) => f(to((i.imm >> 32) as i32)),
                Some(Whole::Compare(_, _, false, true)) => f(to(i.imm as i32)),
                _ => {}
            },
        }
    }
    fn goes_on(&self, i: &Ins) -> bool {
        !matches!(i.op, Op::Br | Op::BrTable | Op::Ret | Op::Unreachable | Op::Throw | Op::ThrowRef | Op::TailCall | Op::TailCallRef | Op::TailCallTable)
    }

    fn slots(&self, ty: u32) -> usize {
        self.types.func(ty).map_or(0, |t| t.params.iter().map(|v| v.slots()).sum())
    }

    /// Tells what an instruction does with which registers.
    fn uses(&self, pc: usize, i: &Ins, f: &mut dyn FnMut(usize, Use)) {
        use Use::*;
        let (a, b, c) = (i.a as usize, i.b as usize, i.c as usize);
        if let Some(w) = whole(i.op) {
            let (constant, jumps) = match w {
                Whole::Binary(_, _, k) => (k, false),
                Whole::Compare(_, _, k, j) => (k, j),
            };
            f(b, General);
            if !constant {
                f(c, General);
            }
            if !jumps {
                f(a, Defines(Kind::General));
            }
            return;
        }
        if let Some((k, _)) = number(i.op) {
            f(b, Float);
            if k <= 12 {
                f(c, Float);
            }
            return f(a, Defines(if (7..=12).contains(&k) { Kind::General } else { Kind::Float }));
        }
        match i.op {
            Op::Br | Op::Tick | Op::Unreachable => {}
            Op::BrIf | Op::BrIfNot | Op::BrNull | Op::BrNonNull | Op::BrTable | Op::RefAsNonNull => f(b, General),
            Op::Ret => (0..b).for_each(|k| f(a + k, Part)),
            Op::DivS32 | Op::DivU32 | Op::RemS32 | Op::RemU32 | Op::DivS64 | Op::DivU64 | Op::RemS64 | Op::RemU64 | Op::RefEq => {
                f(b, General);
                f(c, General);
                f(a, Defines(Kind::General));
            }
            Op::Clz32 | Op::Ctz32 | Op::Popcnt32 | Op::Clz64 | Op::Ctz64 | Op::Popcnt64 | Op::Wrap | Op::Extend32 | Op::Extend8To32
            | Op::Extend16To32 | Op::Extend8To64 | Op::Extend16To64 | Op::RefIsNull | Op::Load8 | Op::Load8S32 | Op::Load8S64
            | Op::Load16 | Op::Load16S32 | Op::Load16S64 | Op::Load32S64 => {
                f(b, General);
                f(a, Defines(Kind::General));
            }
            Op::Load32 | Op::Load64 => {
                f(b, General);
                f(a, Defines(Kind::Either));
            }
            Op::Store8 | Op::Store16 => {
                f(b, General);
                f(c, General);
            }
            Op::Store32 | Op::Store64 => {
                f(b, General);
                f(c, Either);
            }
            Op::TruncF32S32 | Op::TruncF32U32 | Op::TruncF64S32 | Op::TruncF64U32 | Op::TruncF32S64 | Op::TruncF32U64 | Op::TruncF64S64
            | Op::TruncF64U64 | Op::SatF32S32 | Op::SatF32U32 | Op::SatF64S32 | Op::SatF64U32 | Op::SatF32S64 | Op::SatF32U64
            | Op::SatF64S64 | Op::SatF64U64 => {
                f(b, Float);
                f(a, Defines(Kind::General));
            }
            Op::F32FromS32 | Op::F32FromU32 | Op::F32FromS64 | Op::F32FromU64 | Op::F64FromS32 | Op::F64FromU32 | Op::F64FromS64
            | Op::F64FromU64 => {
                f(b, General);
                f(a, Defines(Kind::Float));
            }
            Op::Demote | Op::Promote => {
                f(b, Float);
                f(a, Defines(Kind::Float));
            }
            Op::Const | Op::GlobalGet => f(a, Defines(Kind::Either)),
            Op::MemorySize if self.knows_size(i) => f(a, Defines(Kind::General)),
            Op::GlobalSet => f(b, Either),
            Op::Mov => {
                f(b, Either);
                f(a, Defines(Kind::Either));
            }
            Op::Select => {
                f(b, Either);
                f(c, Either);
                f(i.imm as usize, General);
                f(a, Defines(Kind::Either));
            }
            Op::Call | Op::CallOuter | Op::CallTable => {
                let ty = match i.op {
                    Op::Call => self.m.funcs[self.m.outer[0] + i.imm as usize],
                    Op::CallOuter => self.m.funcs[i.imm as usize],
                    _ => i.imm as u32,
                };
                if i.op == Op::CallTable {
                    f(b, General);
                }
                (0..self.slots(ty)).for_each(|k| f(a + k, Part));
                f(a, Clobbers);
            }
            Op::Vector => {
                f(b, Wide);
                let sub = i.imm as u16;
                if !vector::is_unary(sub) {
                    f(c, Wide);
                }
                if matches!(sub, 0x52 | 0x105..=0x10c | 0x113) {
                    f((i.imm >> 16) as usize, Wide);
                }
                f(a, Defines(Kind::Wide));
            }
            Op::Shuffle => {
                f(b, Wide);
                f(c, Wide);
                f(self.code.ins[pc + 1].a as usize, Defines(Kind::Wide));
            }
            Op::Const2 => f(self.code.ins[pc + 1].a as usize, Defines(Kind::Wide)),
            Op::Mov2 => {
                f(b, Wide);
                f(a, Defines(Kind::Wide));
            }
            Op::Select2 => {
                f(b, Wide);
                f(c, Wide);
                f(i.imm as usize, General);
                f(a, Defines(Kind::Wide));
            }
            Op::GlobalGet2 => f(a, Defines(Kind::Wide)),
            Op::GlobalSet2 => f(b, Wide),
            Op::VectorShift => {
                f(b, Wide);
                f(c, General);
                f(a, Defines(Kind::Wide));
            }
            Op::Splat => {
                f(b, if matches!(c, 0x13 | 0x14) { Float } else { General });
                f(a, Defines(Kind::Wide));
            }
            Op::VectorTest => {
                f(b, Wide);
                f(a, Defines(Kind::General));
            }
            Op::Extract => {
                f(b, Wide);
                f(a, Defines(if matches!(c, 0x1f | 0x21) { Kind::Float } else { Kind::General }));
            }
            Op::Replace => {
                f(b, Wide);
                f(c, if matches!(i.imm as u16, 0x20 | 0x22) { Float } else { General });
                f(a, Defines(Kind::Wide));
            }
            Op::VectorLoad | Op::Load128 => {
                f(b, General);
                f(a, Defines(Kind::Wide));
            }
            Op::Store128 | Op::StoreLane => {
                f(b, General);
                f(c, Wide);
            }
            Op::LoadLane => {
                f(b, General);
                f(c, Wide);
                f(a, Defines(Kind::Wide));
            }
            _ => f(0, All),
        }
    }
    /// Whether the size of memory is at hand.
    fn knows_size(&self, i: &Ins) -> bool {
        i.imm == 0 && matches!(&self.m.memories[..], [m] if !m.shared)
    }

    /// Chooses which registers are kept in those of the processor.
    fn allocate(&mut self, weights: &[f32]) {
        let n = self.loc.len();
        let (mut general, mut float, mut either, mut wide) = (vec![0f32; n], vec![0f32; n], vec![0f32; n], vec![0f32; n]);
        self.each(|g, pc, i| {
            let w = weights[pc];
            g.uses(pc, i, &mut |s, u| match u {
                Use::General | Use::Defines(Kind::General) => general[s] += w,
                Use::Float | Use::Defines(Kind::Float) => float[s] += w,
                Use::Either | Use::Defines(Kind::Either) => either[s] += w,
                Use::Wide | Use::Defines(Kind::Wide) => wide[s] += w,
                Use::Part | Use::Clobbers | Use::All => {}
            });
        });
        // What is only moved about goes where the others are.
        for _ in 0..2 {
            self.each(|_, pc, i| {
                if i.op == Op::Mov {
                    let (a, b) = (i.a as usize, i.b as usize);
                    for (to, from) in [(a, b), (b, a)] {
                        if general[to] == 0.0 && float[to] == 0.0 && float[from] > general[from] {
                            float[to] += weights[pc] * 0.01;
                        }
                    }
                }
            });
        }
        let vectors = wide.iter().any(|&w| w > 0.0);
        let single = |s: usize| general[s] + float[s] + either[s];
        let mut order: Vec<(f32, usize)> = (0..n)
            .filter(|&s| {
                // Registers of vectors must not be something else as well.
                let before = s > 0 && wide[s - 1] > 0.0;
                !before && (wide[s] == 0.0 || s + 1 < n && wide[s + 1] == 0.0 && single(s + 1) == 0.0)
            })
            .map(|s| (single(s) + wide[s] * 1.5, s))
            .filter(|x| x.0 >= 2.0)
            .collect();
        order.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)));
        let (mut g, mut x) = (GENERAL.into_iter(), FLOAT);
        if vectors {
            x.next();
        }
        for (_, s) in order {
            let loc = if wide[s] > 0.0 {
                x.next().map(Loc::V)
            } else if float[s] > general[s] { x.next().map(Loc::X) } else { g.next().map(Loc::G) };
            if let Some(l) = loc {
                self.loc[s] = l;
                self.bits[s] = self.kept.len() as u8;
                if let Loc::V(x) = l {
                    self.loc[s + 1] = Loc::Upper(x);
                    self.bits[s + 1] = self.bits[s];
                }
                self.kept.push((s, l));
            }
        }
    }
    fn bit(&self, s: usize) -> u32 {
        match self.bits.get(s) {
            Some(&b) if b != u8::MAX => 1 << b,
            _ => 0,
        }
    }

    fn find_live(&mut self) {
        let n = self.code.ins.len();
        let (mut needs, mut gives) = (vec![0u32; n], vec![0u32; n]);
        self.each(|g, pc, i| {
            g.uses(pc, i, &mut |s, u| match u {
                Use::Defines(_) => gives[pc] |= g.bit(s),
                Use::Clobbers => gives[pc] |= g.kept.iter().enumerate().filter(|(_, k)| k.0 >= s).fold(0, |m, (i, _)| m | 1 << i),
                Use::All => needs[pc] = u32::MAX,
                _ => needs[pc] |= g.bit(s),
            })
        });
        let every = ((1u64 << self.kept.len()) - 1) as u32;
        let mut live = vec![0u32; n + 1];
        loop {
            let mut changed = false;
            for pc in (0..n).rev() {
                let i = &self.code.ins[pc];
                // The second half of an instruction is never reached.
                let mut out = if self.goes_on(i) { live[(pc + length(i)).min(n)] } else { 0 };
                self.targets(pc, i, &mut |to| out |= live[to]);
                let mut now = out & !gives[pc] | needs[pc] & every;
                for h in self.code.handlers.iter().filter(|h| h.start as usize <= pc && pc < h.end as usize) {
                    h.catches.iter().for_each(|c| now |= live[c.target as usize]);
                }
                if now != live[pc] {
                    live[pc] = now;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        self.live = live;
    }

    // ---- registers -------------------------------------------------------

    fn mem(&self, s: usize) -> M {
        M(FP, s as i32 * 8)
    }
    /// A register as it is, or loaded to another one.
    fn g(&mut self, s: u16, or: R) -> R {
        match self.loc[s as usize] {
            Loc::G(r) => return r,
            Loc::X(x) | Loc::V(x) => self.a.bits_to(or, x),
            _ => self.a.load(or, self.mem(s as usize)),
        }
        or
    }
    fn g_to(&mut self, s: u16, to: R) {
        let r = self.g(s, to);
        self.a.mov(to, r);
    }
    /// Where a result for a register can go at once.
    fn into_g(&self, s: u16, or: R) -> R {
        if let Loc::G(r) = self.loc[s as usize] { r } else { or }
    }
    fn set_g(&mut self, s: u16, r: R) {
        match self.loc[s as usize] {
            Loc::G(d) => self.a.mov(d, r),
            Loc::X(x) | Loc::V(x) => self.a.bits_from(x, r),
            _ => self.a.store(self.mem(s as usize), r),
        }
        self.changed(s);
    }
    fn x(&mut self, s: u16, or: X) -> X {
        match self.loc[s as usize] {
            Loc::X(x) | Loc::V(x) => return x,
            Loc::G(r) => self.a.bits_from(or, r),
            _ => self.a.load_f64(or, self.mem(s as usize)),
        }
        or
    }
    fn x_to(&mut self, s: u16, to: X) {
        let x = self.x(s, to);
        self.a.movaps(to, x);
    }
    fn into_x(&self, s: u16, or: X) -> X {
        if let Loc::X(x) | Loc::V(x) = self.loc[s as usize] { x } else { or }
    }
    fn set_x(&mut self, s: u16, x: X) {
        match self.loc[s as usize] {
            Loc::X(d) | Loc::V(d) => self.a.movaps(d, x),
            Loc::G(r) => self.a.bits_to(r, x),
            _ => self.a.store_f64(self.mem(s as usize), x),
        }
        self.changed(s);
    }
    fn changed(&mut self, s: u16) {
        self.known.retain(|k| k.0 != s);
    }
    fn save(&mut self, which: u32) {
        for i in 0..self.kept.len() {
            if which & 1 << i != 0 {
                let (s, l) = self.kept[i];
                let m = self.mem(s);
                match l {
                    Loc::G(r) => self.a.store(m, r),
                    Loc::X(x) => self.a.store_f64(m, x),
                    Loc::V(x) => self.a.store_wide(m, x),
                    _ => {}
                }
            }
        }
    }
    fn restore(&mut self, which: u32) {
        for i in 0..self.kept.len() {
            if which & 1 << i != 0 {
                let (s, l) = self.kept[i];
                let m = self.mem(s);
                match l {
                    Loc::G(r) => self.a.load(r, m),
                    Loc::X(x) => self.a.load_f64(x, m),
                    Loc::V(x) => self.a.load_wide(x, m),
                    _ => {}
                }
            }
        }
    }

    // ---- places ----------------------------------------------------------

    fn label(&mut self, pc: usize) -> Label {
        match self.labels[pc] {
            Some(l) => l,
            None => *self.labels[pc].insert(self.a.label()),
        }
    }
    fn land(&mut self, pc: usize) -> Label {
        self.label(pc);
        match self.lands.get(&(pc as u32)) {
            Some(&l) => l,
            None => {
                let l = self.a.label();
                self.lands.insert(pc as u32, l);
                l
            }
        }
    }
    /// Where to go for the interpreter to do an instruction.
    fn exit(&mut self, pc: usize, flushed: bool) -> Label {
        if let Some(e) = self.exits.last().filter(|e| e.pc == pc as u32 && e.flushed == flushed) {
            return e.label;
        }
        let label = self.a.label();
        self.exits.push(Exit { pc: pc as u32, flushed, tick: self.code.ins[pc].op == Op::Tick, label });
        label
    }

    fn generate(mut self) -> Output {
        let code = self.code;
        // Every place that something leads to.
        self.land(0);
        let mut places = Vec::new();
        self.each(|g, pc, i| {
            g.targets(pc, i, &mut |to| places.push((to, false)));
            let next = pc + length(i);
            if next < code.ins.len() && (matches!(i.op, Op::Call | Op::CallTable | Op::Tick) || !is_native(i.op) || i.op == Op::MemorySize) {
                places.push((next, true));
            }
        });
        places.extend(code.handlers.iter().flat_map(|h| &h.catches).map(|c| (c.target as usize, true)));
        for (pc, lands) in places {
            self.label(pc);
            if lands {
                self.land(pc);
            }
        }
        let mut pc = 0;
        while pc < code.ins.len() {
            if let Some(l) = self.labels[pc] {
                self.a.bind(l);
                self.known.clear();
            }
            let i = code.ins[pc];
            pc = self.one(pc, &i);
        }
        // Where the interpreter comes in.
        let entry = self.a.label();
        self.a.bind(entry);
        let live = self.live[0];
        let (params, locals) = (code.params as usize, code.locals as usize);
        let ours = |g: &Self, from: usize, to: usize| (from..to).fold(0, |m, s| m | g.bit(s));
        let given = live & ours(&self, 0, params);
        // Others have some value or other that nobody looks at.
        self.restore(live & !ours(&self, params, locals));
        debug_assert_eq!(given & !live, 0);
        let mut empty = false;
        for s in params..locals {
            match self.loc[s] {
                Loc::G(r) if live & self.bit(s) != 0 => self.a.int32(r, 0),
                Loc::X(x) | Loc::V(x) if live & self.bit(s) != 0 => self.a.xorps(x, x),
                Loc::Memory => {
                    if !std::mem::replace(&mut empty, true) {
                        self.a.int32(RAX, 0);
                    }
                    self.a.store(self.mem(s), RAX);
                }
                _ => {}
            }
        }
        let first = self.label(0);
        self.a.jmp(first);
        for (pc, l) in std::mem::take(&mut self.lands) {
            self.a.bind(l);
            self.restore(self.live[pc as usize]);
            let to = self.label(pc as usize);
            self.a.jmp(to);
            self.lands.insert(pc, l);
        }
        // Where it stops.
        let (all, end) = (self.a.label(), self.a.label());
        let exits = std::mem::take(&mut self.exits);
        for (i, e) in exits.iter().enumerate() {
            self.a.bind(e.label);
            if e.tick {
                self.a.alu_mem_int(0, false, cx(offset_of!(Context, ticks)), 1);
            }
            self.a.int32(RAX, i as u32);
            self.a.jmp(if e.flushed { end } else { all });
        }
        self.a.bind(all);
        self.save(u32::MAX);
        self.a.bind(end);
        self.a.store(cx(offset_of!(Context, fp)), FP);
        self.a.int64(RDX, code as *const Code as u64);
        self.a.store(cx(offset_of!(Context, code)), RDX);
        self.a.alu_int(0, true, RSP, 8);
        SAVED.iter().rev().for_each(|&r| self.a.pop(r));
        self.a.ret();
        for (l, v) in std::mem::take(&mut self.constants) {
            self.a.bind(l);
            self.a.code.extend(v.to_le_bytes());
        }
        self.a.finish();
        let lands = self.lands.iter().map(|(&pc, &l)| (pc, self.a.place(l) as u32)).collect();
        (self.a.code.clone(), self.a.place(entry), exits.iter().map(|e| e.pc).collect(), lands)
    }

    // ---- instructions ----------------------------------------------------

    /// Writes one instruction, or two that go together, and says which is next.
    fn one(&mut self, pc: usize, i: &Ins) -> usize {
        let next = pc + 1;
        let (a, b, c) = (i.a, i.b, i.c);
        let goal = |by: i32| (pc as i64 + 1 + by as i64) as usize;
        if let Some(w) = whole(i.op) {
            match w {
                Whole::Binary(k, wide, constant) => self.binary(k, wide, constant, i),
                Whole::Compare(cc, wide, constant, false) => {
                    self.compare(b, if constant { Err(i.imm) } else { Ok(c) }, wide);
                    self.set_flag(cc, a);
                }
                Whole::Compare(cc, wide, constant, true) => {
                    let with = if constant { Err(i.imm as i32 as i64 as u64) } else { Ok(c) };
                    self.compare(b, with, wide);
                    let to = self.label(goal(if constant { (i.imm >> 32) as i32 } else { i.imm as i32 }));
                    self.a.jcc(cc, to);
                }
            }
            return next;
        }
        if let Some((k, wide)) = number(i.op) {
            return self.float(k, wide, pc, i);
        }
        match i.op {
            Op::Tick => {
                let out = self.exit(pc, false);
                self.a.alu_mem_int(5, false, cx(offset_of!(Context, ticks)), 1);
                self.a.jcc(Cc::E, out);
            }
            Op::Br => {
                let to = goal(i.imm as i32);
                if to != next {
                    let to = self.label(to);
                    self.a.jmp(to);
                }
            }
            Op::BrIf | Op::BrIfNot | Op::BrNull | Op::BrNonNull => {
                self.compare(b, Err(0), matches!(i.op, Op::BrNull | Op::BrNonNull));
                let to = self.label(goal(i.imm as i32));
                self.a.jcc(if matches!(i.op, Op::BrIf | Op::BrNonNull) { Cc::NE } else { Cc::E }, to);
            }
            Op::BrTable => {
                self.g_to(b, RAX);
                let last = i.imm as u32 - 1;
                self.a.int32(RCX, last);
                self.a.alu(7, false, RAX, RCX);
                // The smaller one of both.
                self.a.any(0, false, &[0x0f, 0x47], RAX, RCX);
                let table = self.a.label();
                self.a.address(RCX, table);
                self.a.any(0, false, &[0x8b], RAX, RAX);
                self.a.shift_int(4, true, RAX, 2);
                self.a.alu(0, true, RAX, RCX);
                self.a.any_mem(0, true, &[0x63], RAX, M(RAX, 0));
                self.a.alu(0, true, RAX, RCX);
                self.a.jmp_reg(RAX);
                self.a.bind(table);
                for k in 0..i.imm as usize {
                    let to = self.label(next + k);
                    self.a.distance(to, table);
                }
            }
            Op::Ret => self.ret(pc, i),
            Op::Call | Op::CallTable => self.call(pc, i),
            Op::Const => match self.loc[a as usize] {
                Loc::X(x) | Loc::V(x) if i.imm == 0 => {
                    self.a.xorps(x, x);
                    self.changed(a);
                }
                Loc::Memory if i32::try_from(i.imm).is_ok() => {
                    self.a.store_int(self.mem(a as usize), i.imm as i32);
                    self.changed(a);
                }
                _ => {
                    let d = self.into_g(a, RAX);
                    self.a.int64(d, i.imm);
                    self.set_g(a, d);
                }
            },
            Op::Mov => self.copy(b, a),
            Op::Select => {
                // Moves leave the flags alone.
                self.compare(i.imm as u16, Err(0), false);
                if let (Loc::X(_) | Loc::V(_), Loc::X(_) | Loc::V(_) | Loc::Memory) = (self.loc[a as usize], self.loc[b as usize]) {
                    self.x_to(b, 0);
                    let done = self.a.label();
                    self.a.jcc(Cc::NE, done);
                    self.x_to(c, 0);
                    self.a.bind(done);
                    self.set_x(a, 0);
                } else {
                    self.g_to(c, RAX);
                    let b = self.g(b, RDX);
                    self.a.any(0, true, &[0x0f, 0x45], RAX, b);
                    self.set_g(a, RAX);
                }
            }
            Op::GlobalGet | Op::GlobalSet | Op::GlobalGet2 | Op::GlobalSet2 => {
                self.a.load(RAX, cx(offset_of!(Context, globals)));
                self.a.load(RAX, M(RAX, i.imm as i32 * 8));
                let place = M(RAX, 0);
                if matches!(i.op, Op::GlobalGet2 | Op::GlobalSet2) {
                    self.global_wide(i);
                } else if i.op == Op::GlobalSet {
                    match self.loc[b as usize] {
                        Loc::X(x) | Loc::V(x) => self.a.store_f64(place, x),
                        _ => {
                            let r = self.g(b, RCX);
                            self.a.store(place, r);
                        }
                    }
                } else if let Loc::X(x) | Loc::V(x) = self.loc[a as usize] {
                    self.a.load_f64(x, place);
                    self.changed(a);
                } else {
                    let d = self.into_g(a, RAX);
                    self.a.load(d, place);
                    self.set_g(a, d);
                }
            }
            Op::MemorySize if self.knows_size(i) => {
                let d = self.into_g(a, RAX);
                self.a.mov(d, SIZE);
                self.a.shift_int(5, true, d, 16);
                self.set_g(a, d);
            }
            Op::AddOffset => {
                let out = self.exit(pc, false);
                self.g_to(b, RAX);
                self.a.int64(RCX, i.imm);
                self.a.alu(0, true, RAX, RCX);
                self.a.jcc(Cc::B, out);
                self.set_g(a, RAX);
            }
            Op::Load8 => self.load(pc, i, 1, false, &[0x0f, 0xb6]),
            Op::Load8S32 => self.load(pc, i, 1, false, &[0x0f, 0xbe]),
            Op::Load8S64 => self.load(pc, i, 1, true, &[0x0f, 0xbe]),
            Op::Load16 => self.load(pc, i, 2, false, &[0x0f, 0xb7]),
            Op::Load16S32 => self.load(pc, i, 2, false, &[0x0f, 0xbf]),
            Op::Load16S64 => self.load(pc, i, 2, true, &[0x0f, 0xbf]),
            Op::Load32 => self.load(pc, i, 4, false, &[0x8b]),
            Op::Load32S64 => self.load(pc, i, 4, true, &[0x63]),
            Op::Load64 => self.load(pc, i, 8, true, &[0x8b]),
            Op::Store8 => self.store(pc, i, 1),
            Op::Store16 => self.store(pc, i, 2),
            Op::Store32 => self.store(pc, i, 4),
            Op::Store64 => self.store(pc, i, 8),
            Op::DivS32 => self.divide(pc, i, false, true, false),
            Op::DivU32 => self.divide(pc, i, false, false, false),
            Op::RemS32 => self.divide(pc, i, false, true, true),
            Op::RemU32 => self.divide(pc, i, false, false, true),
            Op::DivS64 => self.divide(pc, i, true, true, false),
            Op::DivU64 => self.divide(pc, i, true, false, false),
            Op::RemS64 => self.divide(pc, i, true, true, true),
            Op::RemU64 => self.divide(pc, i, true, false, true),
            Op::Clz32 | Op::Clz64 | Op::Ctz32 | Op::Ctz64 => {
                let wide = matches!(i.op, Op::Clz64 | Op::Ctz64);
                let first = matches!(i.op, Op::Clz32 | Op::Clz64);
                let bits = if wide { 64 } else { 32 };
                let r = self.g(b, RAX);
                self.a.int32(RCX, if first { bits * 2 - 1 } else { bits });
                self.a.any(0, wide, &[0x0f, if first { 0xbd } else { 0xbc }], RAX, r);
                self.a.any(0, wide, &[0x0f, 0x44], RAX, RCX);
                if first {
                    self.a.alu_int(6, false, RAX, bits as i32 - 1);
                }
                self.set_g(a, RAX);
            }
            Op::Popcnt32 | Op::Popcnt64 => {
                let r = self.g(b, RAX);
                self.a.any(0xf3, i.op == Op::Popcnt64, &[0x0f, 0xb8], RAX, r);
                self.set_g(a, RAX);
            }
            Op::Wrap => {
                let (r, d) = (self.g(b, RAX), self.into_g(a, RAX));
                self.a.mov32(d, r);
                self.set_g(a, d);
            }
            Op::Extend32 => {
                let (r, d) = (self.g(b, RAX), self.into_g(a, RAX));
                self.a.signed32(d, r);
                self.set_g(a, d);
            }
            Op::Extend8To32 | Op::Extend16To32 | Op::Extend8To64 | Op::Extend16To64 => {
                let (r, d) = (self.g(b, RAX), self.into_g(a, RAX));
                let low = matches!(i.op, Op::Extend8To32 | Op::Extend8To64);
                self.a.any_low(matches!(i.op, Op::Extend8To64 | Op::Extend16To64), &[0x0f, if low { 0xbe } else { 0xbf }], d, r);
                self.set_g(a, d);
            }
            Op::RefIsNull => {
                self.compare(b, Err(0), true);
                self.set_flag(Cc::E, a);
            }
            Op::RefEq => {
                self.compare(b, Ok(c), true);
                self.set_flag(Cc::E, a);
            }
            Op::RefAsNonNull => {
                let out = self.exit(pc, false);
                self.compare(b, Err(0), true);
                self.a.jcc(Cc::E, out);
            }
            Op::TruncF32S32 | Op::SatF32S32 => self.to_whole(pc, i, false, false, true),
            Op::TruncF64S32 | Op::SatF64S32 => self.to_whole(pc, i, true, false, true),
            Op::TruncF32U32 | Op::SatF32U32 => self.to_whole(pc, i, false, false, false),
            Op::TruncF64U32 | Op::SatF64U32 => self.to_whole(pc, i, true, false, false),
            Op::TruncF32S64 | Op::SatF32S64 => self.to_whole(pc, i, false, true, true),
            Op::TruncF64S64 | Op::SatF64S64 => self.to_whole(pc, i, true, true, true),
            Op::TruncF32U64 | Op::SatF32U64 => self.to_whole(pc, i, false, true, false),
            Op::TruncF64U64 | Op::SatF64U64 => self.to_whole(pc, i, true, true, false),
            Op::F32FromS32 => self.from_whole(i, false, false, true),
            Op::F32FromU32 => self.from_whole(i, false, false, false),
            Op::F32FromS64 => self.from_whole(i, false, true, true),
            Op::F32FromU64 => self.from_whole(i, false, true, false),
            Op::F64FromS32 => self.from_whole(i, true, false, true),
            Op::F64FromU32 => self.from_whole(i, true, false, false),
            Op::F64FromS64 => self.from_whole(i, true, true, true),
            Op::F64FromU64 => self.from_whole(i, true, true, false),
            Op::Demote | Op::Promote => {
                let x = self.x(b, 1);
                self.a.xorps(0, 0);
                self.a.any(if i.op == Op::Demote { 0xf2 } else { 0xf3 }, false, &[0x0f, 0x5a], 0, x);
                self.set_x(a, 0);
            }
            Op::Const2 | Op::Shuffle => {
                let last = self.code.ins[pc + 1];
                let v = i.imm as u128 | (last.imm as u128) << 64;
                if i.op == Op::Const2 { self.constant_wide(last.a, v) } else { self.shuffle(last.a, b, c, v) }
                return pc + 2;
            }
            Op::Mov2 => self.copy_wide(b, a),
            Op::Select2 => self.select_wide(i),
            Op::Vector => self.vector(i),
            Op::VectorShift => self.vector_shift(i),
            Op::Splat => self.splat(i),
            Op::VectorTest => self.vector_test(i),
            Op::Extract => self.extract(i),
            Op::Replace => self.replace(i),
            Op::VectorLoad => self.vector_load(pc, i),
            Op::Load128 => self.load_wide(pc, i),
            Op::Store128 => self.store_wide(pc, i),
            Op::LoadLane | Op::StoreLane => self.lane_in_memory(pc, i),
            _ => {
                let out = self.exit(pc, false);
                self.a.jmp(out);
                return pc + length(i);
            }
        }
        next
    }

    fn copy(&mut self, from: u16, to: u16) {
        if from == to {
            return;
        }
        match (self.loc[from as usize], self.loc[to as usize]) {
            (_, Loc::X(d) | Loc::V(d)) => {
                self.x_to(from, d);
                self.changed(to);
            }
            (Loc::X(x) | Loc::V(x), _) => self.set_x(to, x),
            _ => {
                let d = self.into_g(to, RAX);
                self.g_to(from, d);
                self.set_g(to, d);
            }
        }
    }

    /// Compares a register with another or a constant.
    fn compare(&mut self, b: u16, with: Result<u16, u64>, wide: bool) {
        let here = self.loc[b as usize] == Loc::Memory;
        match with {
            Ok(c) => {
                let b = self.g(b, RAX);
                self.operate(7, wide, b, c);
            }
            Err(k) => {
                let small = if wide { i32::try_from(k as i64).ok() } else { Some(k as i32) };
                match small {
                    Some(k) if here => self.a.alu_mem_int(7, wide, self.mem(b as usize), k),
                    Some(k) => {
                        let b = self.g(b, RAX);
                        if k == 0 { self.a.test(wide, b, b) } else { self.a.alu_int(7, wide, b, k) }
                    }
                    None => {
                        let b = self.g(b, RAX);
                        self.a.int64(RCX, k);
                        self.a.alu(7, true, b, RCX);
                    }
                }
            }
        }
    }
    /// A result of 0 or 1. The flags stay as they are.
    fn set_flag(&mut self, cc: Cc, a: u16) {
        let d = self.into_g(a, RAX);
        self.a.set(cc, d);
        self.set_g(a, d);
    }
    /// `add` and the like, with a register that can be in memory.
    fn operate(&mut self, op: u8, wide: bool, d: R, c: u16) {
        if self.loc[c as usize] == Loc::Memory {
            self.a.alu_mem(op, wide, d, self.mem(c as usize));
        } else {
            let c = self.g(c, RCX);
            self.a.alu(op, wide, d, c);
        }
    }

    fn binary(&mut self, k: u16, wide: bool, constant: bool, i: &Ins) {
        let (a, b, c) = (i.a, i.b, i.c);
        let mut d = self.into_g(a, RAX);
        // Shifts and turns.
        if k >= 6 {
            let op = [4, 7, 5, 0, 1][k as usize - 6];
            if constant {
                self.g_to(b, d);
                self.a.shift_int(op, wide, d, i.imm as u8 & if wide { 63 } else { 31 });
                // The upper half has to be clear even if nothing was done.
            } else {
                let by = self.g(c, RCX);
                self.a.mov32(RCX, by);
                self.g_to(b, d);
                self.a.any(0, wide, &[0xd3], op, d);
            }
            return self.set_g(a, d);
        }
        if constant {
            let small = if wide { i32::try_from(i.imm as i64).ok() } else { Some(i.imm as i32) };
            let sum = [0u16, 1].contains(&k);
            match (small, self.loc[b as usize]) {
                (Some(v), Loc::G(r)) if sum && r != d && v != i32::MIN => {
                    let v = if k == 0 { v } else { -v };
                    self.a.any_mem(0, wide, &[0x8d], d, M(r, v));
                }
                (Some(v), _) => {
                    if k == 2 {
                        let r = self.g(b, d);
                        self.a.any(0, wide, &[0x69], d, r);
                        self.a.code.extend(v.to_le_bytes());
                    } else {
                        self.g_to(b, d);
                        self.a.alu_int([0, 5, 0, 4, 1, 6][k as usize], wide, d, v);
                    }
                }
                (None, _) => {
                    self.g_to(b, d);
                    self.a.int64(RCX, i.imm);
                    if k == 2 {
                        self.a.any(0, true, &[0x0f, 0xaf], d, RCX);
                    } else {
                        self.a.alu([0, 5, 0, 4, 1, 6][k as usize], true, d, RCX);
                    }
                }
            }
            return self.set_g(a, d);
        }
        let mut other = c;
        if self.loc[c as usize] == Loc::G(d) && b != c {
            if k == 1 {
                d = RAX;
                self.g_to(b, d);
            } else {
                other = b;
            }
        } else {
            self.g_to(b, d);
        }
        if k == 2 {
            if self.loc[other as usize] == Loc::Memory {
                self.a.any_mem(0, wide, &[0x0f, 0xaf], d, self.mem(other as usize));
            } else {
                let r = self.g(other, RCX);
                self.a.any(0, wide, &[0x0f, 0xaf], d, r);
            }
        } else {
            self.operate([0, 5, 0, 4, 1, 6][k as usize], wide, d, other);
        }
        self.set_g(a, d);
    }

    fn divide(&mut self, pc: usize, i: &Ins, wide: bool, signed: bool, rest: bool) {
        let out = self.exit(pc, false);
        let by = self.g(i.c, RCX);
        self.a.test(wide, by, by);
        self.a.jcc(Cc::E, out);
        if signed {
            // This might not fit, and the processor would fail.
            self.a.alu_int(7, wide, by, -1);
            self.a.jcc(Cc::E, out);
        }
        self.g_to(i.b, RAX);
        if signed {
            self.a.any_sign(wide);
        } else {
            self.a.int32(RDX, 0);
        }
        self.a.any(0, wide, &[0xf7], if signed { 7 } else { 6 }, by);
        self.set_g(i.a, if rest { RDX } else { RAX });
    }

    /// Checks an address. Gives the register and the distance to it.
    fn address(&mut self, pc: usize, b: u16, offset: u64, n: u64) -> (R, i32) {
        let out = self.exit(pc, false);
        let mut index = self.g(b, RAX);
        let far = offset.saturating_add(n);
        if self.wide || far > i32::MAX as u64 {
            self.a.int64(RCX, offset);
            self.a.mov(RAX, index);
            index = RAX;
            self.a.alu(0, true, RAX, RCX);
            self.a.jcc(Cc::B, out);
            self.a.mov(RCX, RAX);
            self.a.alu_int(0, true, RCX, n as i32);
            self.a.jcc(Cc::B, out);
            self.a.alu(7, true, RCX, SIZE);
            self.a.jcc(Cc::A, out);
            return (index, 0);
        }
        match self.known.iter_mut().find(|k| k.0 == b) {
            Some(k) if k.1 >= far => return (index, offset as i32),
            Some(k) => k.1 = far,
            None => self.known.push((b, far)),
        }
        self.a.lea(RCX, M(index, far as i32));
        self.a.alu(7, true, RCX, SIZE);
        self.a.jcc(Cc::A, out);
        (index, offset as i32)
    }
    fn load(&mut self, pc: usize, i: &Ins, n: u64, wide: bool, op: &[u8]) {
        let (index, by) = self.address(pc, i.b, i.imm, n);
        if let (Loc::X(x) | Loc::V(x), 4 | 8, true) = (self.loc[i.a as usize], n, op == [0x8b]) {
            self.a.any_at(if n == 4 { 0xf3 } else { 0xf2 }, false, &[0x0f, 0x10], x, MEM, index, by);
            return self.changed(i.a);
        }
        let d = self.into_g(i.a, RAX);
        self.a.any_at(0, wide, op, d, MEM, index, by);
        self.set_g(i.a, d);
    }
    fn store(&mut self, pc: usize, i: &Ins, n: u64) {
        let (index, by) = self.address(pc, i.b, i.imm, n);
        if let (Loc::X(x) | Loc::V(x), 4 | 8) = (self.loc[i.c as usize], n) {
            return self.a.any_at(if n == 4 { 0xf3 } else { 0xf2 }, false, &[0x0f, 0x11], x, MEM, index, by);
        }
        let r = self.g(i.c, RCX);
        match n {
            1 => self.a.any_at(0, false, &[0x88], r, MEM, index, by),
            2 => self.a.any_at(0x66, false, &[0x89], r, MEM, index, by),
            _ => self.a.any_at(0, n == 8, &[0x89], r, MEM, index, by),
        }
    }

    /// Cuts off the fraction. What does not fit is left to the interpreter.
    fn to_whole(&mut self, pc: usize, i: &Ins, double: bool, wide: bool, signed: bool) {
        let out = self.exit(pc, false);
        let x = self.x(i.b, 0);
        self.a.any(if double { 0xf2 } else { 0xf3 }, wide || !signed, &[0x0f, 0x2c], RAX, x);
        if signed {
            // The least number stands for all that do not fit.
            self.a.alu_int(7, wide, RAX, 1);
            self.a.jcc(Cc::O, out);
        } else if wide {
            self.a.test(true, RAX, RAX);
            self.a.jcc(Cc::S, out);
        } else {
            self.a.any(0, false, &[0x8b], RCX, RAX);
            self.a.alu(7, true, RCX, RAX);
            self.a.jcc(Cc::NE, out);
        }
        self.set_g(i.a, RAX);
    }
    fn from_whole(&mut self, i: &Ins, double: bool, wide: bool, signed: bool) {
        let prefix = if double { 0xf2 } else { 0xf3 };
        let mut r = self.g(i.b, RAX);
        self.a.xorps(0, 0);
        if wide && !signed {
            let (large, done) = (self.a.label(), self.a.label());
            self.a.test(true, r, r);
            self.a.jcc(Cc::S, large);
            self.a.any(prefix, true, &[0x0f, 0x2a], 0, r);
            self.a.jmp(done);
            self.a.bind(large);
            // Half of it, where the lowest bit says whether any is lost.
            self.a.mov(RCX, r);
            self.a.mov(RAX, r);
            r = RAX;
            self.a.alu_int(4, false, RCX, 1);
            self.a.shift_int(5, true, r, 1);
            self.a.alu(1, true, r, RCX);
            self.a.any(prefix, true, &[0x0f, 0x2a], 0, r);
            self.a.any(prefix, false, &[0x0f, 0x58], 0, 0);
            self.a.bind(done);
        } else {
            self.a.any(prefix, wide || !signed, &[0x0f, 0x2a], 0, r);
        }
        self.set_x(i.a, 0);
    }

    fn float(&mut self, k: u16, double: bool, pc: usize, i: &Ins) -> usize {
        let (a, b, c) = (i.a, i.b, i.c);
        let prefix = if double { 0xf2 } else { 0xf3 };
        let next = pc + 1;
        match k {
            // Add, subtract, multiply, divide.
            0..=3 => {
                let op = [0x58, 0x5c, 0x59, 0x5e][k as usize];
                let mut d = self.into_x(a, 0);
                if self.loc[c as usize] == Loc::X(d) && b != c {
                    d = 0;
                }
                self.x_to(b, d);
                if self.loc[c as usize] == Loc::Memory {
                    self.a.any_mem(prefix, false, &[0x0f, op], d, self.mem(c as usize));
                } else {
                    let c = self.x(c, 1);
                    self.a.any(prefix, false, &[0x0f, op], d, c);
                }
                self.set_x(a, d);
            }
            // The smaller and the larger one.
            4 | 5 => {
                self.x_to(b, 0);
                let c = self.x(c, 1);
                let (bad, same, done) = (self.a.label(), self.a.label(), self.a.label());
                self.a.any(if double { 0x66 } else { 0 }, false, &[0x0f, 0x2e], 0, c);
                self.a.jcc(Cc::P, bad);
                self.a.jcc(Cc::E, same);
                self.a.any(prefix, false, &[0x0f, if k == 4 { 0x5d } else { 0x5f }], 0, c);
                self.a.jmp(done);
                self.a.bind(same);
                // Zeros can have different signs.
                self.a.any(0, false, &[0x0f, if k == 4 { 0x56 } else { 0x54 }], 0, c);
                self.a.jmp(done);
                self.a.bind(bad);
                self.a.any(prefix, false, &[0x0f, 0x58], 0, c);
                self.a.bind(done);
                self.set_x(a, 0);
            }
            // Copies a sign.
            6 => {
                let (b, c) = (self.x(b, 0), self.x(c, 1));
                self.a.bits_to(RAX, b);
                self.a.bits_to(RCX, c);
                let top = if double { 63 } else { 31 };
                // The highest bit is moved in from the other one.
                self.a.any(0, double, &[0xd1], 4, RAX);
                self.a.any(0, double, &[0x0f, 0xba], 4, RCX);
                self.a.tail(top);
                self.a.any(0, double, &[0xd1], 3, RAX);
                self.set_g(a, RAX);
            }
            7..=12 => {
                // In some of them the operands change places, so that the flags
                // are right for what is not a number.
                let (p, q) = if matches!(k, 9 | 11) { (c, b) } else { (b, c) };
                let p = self.x(p, 0);
                let q = self.x(q, 1);
                self.a.any(if double { 0x66 } else { 0 }, false, &[0x0f, 0x2e], p, q);
                let then = self.code.ins.get(next).filter(|n| matches!(n.op, Op::BrIf | Op::BrIfNot) && n.b == a && self.labels[next].is_none()).copied();
                let dead = |g: &Self, n: &Ins| {
                    let mut out = g.live[next + 1];
                    g.targets(next, n, &mut |to| out |= g.live[to]);
                    g.bit(a as usize) != 0 && out & g.bit(a as usize) == 0
                };
                let whole = k <= 8;
                if let Some(n) = then.filter(|n| !whole || dead(self, n)) {
                    let to = (next as i64 + 1 + n.imm as i32 as i64) as usize;
                    let to = self.label(to);
                    let when = n.op == Op::BrIf;
                    if whole {
                        if (k == 7) == when {
                            // Equal, and both are numbers.
                            let over = self.a.label();
                            self.a.jcc(Cc::P, over);
                            self.a.jcc(Cc::E, to);
                            self.a.bind(over);
                        } else {
                            self.a.jcc(Cc::P, to);
                            self.a.jcc(Cc::NE, to);
                        }
                    } else {
                        let (yes, no) = if k >= 11 { (Cc::AE, Cc::B) } else { (Cc::A, Cc::BE) };
                        if !dead(self, &n) {
                            self.set_flag(yes, a);
                        }
                        self.a.jcc(if when { yes } else { no }, to);
                    }
                    return next + 1;
                }
                if whole {
                    let same = k == 7;
                    self.a.set(if same { Cc::NP } else { Cc::P }, RCX);
                    self.a.set(if same { Cc::E } else { Cc::NE }, RAX);
                    self.a.alu(if same { 4 } else { 1 }, false, RAX, RCX);
                    self.set_g(a, RAX);
                } else {
                    self.set_flag(if k >= 11 { Cc::AE } else { Cc::A }, a);
                }
            }
            // Without a sign, or with the other one.
            13 | 14 => {
                self.x_to(b, 0);
                self.a.any(0x66, false, &[0x0f, 0x76], 1, 1);
                let shift = |g: &mut Self, left: bool, by: u8| {
                    g.a.any(0x66, false, &[0x0f, 0x73], if left { 6 } else { 2 }, 1);
                    g.a.tail(by);
                };
                if k == 13 {
                    shift(self, false, if double { 1 } else { 33 });
                } else {
                    shift(self, true, 63);
                    if !double {
                        shift(self, false, 32);
                    }
                }
                self.a.any(0, false, &[0x0f, if k == 13 { 0x54 } else { 0x57 }], 0, 1);
                self.set_x(a, 0);
            }
            15..=18 => {
                let how = [2, 1, 3, 0][k as usize - 15];
                self.x_to(b, 0);
                self.a.any(0x66, false, &[0x0f, 0x3a, if double { 0x0b } else { 0x0a }], 0, 0);
                self.a.tail(8 | how);
                self.set_x(a, 0);
            }
            _ => {
                self.x_to(b, 0);
                self.a.any(prefix, false, &[0x0f, 0x51], 0, 0);
                self.set_x(a, 0);
            }
        }
        next
    }

    fn call(&mut self, pc: usize, i: &Ins) {
        self.save(self.live[pc]);
        let out = self.exit(pc, true);
        let back = self.land(pc + 1);
        let start = i.a as i32 * 8;
        let known = if i.op == Op::Call { self.m.bodies[i.imm as usize].code.get() } else { None };
        if i.op == Op::CallTable {
            let (slow, go) = (self.a.label(), self.a.label());
            // The first table is at hand.
            if i.imm >> 32 == 0 {
                self.g_to(i.b, RAX);
                self.a.alu_mem(7, true, RAX, cx(offset_of!(Context, entries)));
                self.a.jcc(Cc::AE, out);
                self.a.shift_int(4, true, RAX, 3);
                self.a.alu_mem(0, true, RAX, cx(offset_of!(Context, table)));
                self.a.load(RDX, M(RAX, 0));
                self.a.mov32(RCX, RDX);
                self.a.alu_int(4, false, RCX, CALLS as i32 - 1);
                self.a.shift_int(4, true, RCX, size_of::<Known>().ilog2() as u8);
                self.a.int64(RAX, self.calls);
                self.a.alu(0, true, RAX, RCX);
                self.a.alu_mem(7, true, RDX, M(RAX, offset_of!(Known, value) as i32));
                self.a.jcc(Cc::NE, slow);
                self.a.alu_mem_int(7, false, M(RAX, offset_of!(Known, ty) as i32), i.imm as i32);
                self.a.jcc(Cc::NE, slow);
                self.a.load(RDX, cx(offset_of!(Context, inst)));
                self.a.alu_mem(7, true, RDX, M(RAX, offset_of!(Known, inst) as i32));
                self.a.load(RAX, M(RAX, offset_of!(Known, code) as i32));
                self.a.jcc(Cc::E, go);
            }
            self.a.bind(slow);
            self.g_to(i.b, RAX);
            self.a.int64(RDX, i.imm);
            self.a.mov(RSI, RAX);
            self.a.mov(RDI, CX);
            self.a.int64(RAX, of_table as *const () as u64);
            self.a.call_reg(RAX);
            self.a.test(true, RAX, RAX);
            self.a.jcc(Cc::E, out);
            self.a.bind(go);
        } else if let Some(c) = known {
            self.a.int64(RAX, &**c as *const Code as u64);
        } else {
            // It can be compiled later on.
            self.a.int64(RAX, &raw const self.m.bodies[i.imm as usize].code as u64);
            self.a.load(RAX, M(RAX, 0));
            self.a.test(true, RAX, RAX);
            self.a.jcc(Cc::E, out);
        }
        self.a.load(RDX, M(RAX, offset_of!(Code, entry) as i32));
        self.a.test(true, RDX, RDX);
        self.a.jcc(Cc::E, out);
        match known {
            Some(c) => self.a.lea(RCX, M(FP, start + c.slots as i32 * 8)),
            None => {
                self.a.load32(RCX, M(RAX, offset_of!(Code, slots) as i32));
                self.a.shift_int(4, true, RCX, 3);
                self.a.alu(0, true, RCX, FP);
                self.a.alu_int(0, true, RCX, start);
            }
        }
        self.a.alu_mem(7, true, RCX, cx(offset_of!(Context, limit)));
        self.a.jcc(Cc::A, out);
        self.a.load(RCX, cx(offset_of!(Context, top)));
        self.a.alu_mem(7, true, RCX, cx(offset_of!(Context, end)));
        self.a.jcc(Cc::AE, out);
        // SAFETY: there is an instruction after it.
        let next = unsafe { self.code.ins.as_ptr().add(pc + 1) };
        self.a.int64(RAX, next as u64);
        self.a.store(M(RCX, offset_of!(Frame, pc) as i32), RAX);
        self.a.int64(RAX, self.code as *const Code as u64);
        self.a.store(M(RCX, offset_of!(Frame, code) as i32), RAX);
        self.a.address(RAX, back);
        self.a.store(M(RCX, offset_of!(Frame, back) as i32), RAX);
        self.a.store(M(RCX, offset_of!(Frame, fp) as i32), FP);
        self.a.store_int(M(RCX, offset_of!(Frame, inst) as i32), 0);
        self.a.alu_int(0, true, RCX, FRAME);
        self.a.store(cx(offset_of!(Context, top)), RCX);
        if start != 0 {
            self.a.alu_int(0, true, FP, start);
        }
        self.a.jmp_reg(RDX);
        self.known.clear();
    }

    fn ret(&mut self, pc: usize, i: &Ins) {
        let out = self.exit(pc, false);
        self.a.load(RCX, cx(offset_of!(Context, top)));
        self.a.alu_mem(7, true, RCX, cx(offset_of!(Context, bottom)));
        self.a.jcc(Cc::E, out);
        self.a.load(RDX, M(RCX, offset_of!(Frame, back) as i32 - FRAME));
        self.a.test(true, RDX, RDX);
        self.a.jcc(Cc::E, out);
        self.a.alu_mem_int(7, true, M(RCX, offset_of!(Frame, inst) as i32 - FRAME), 0);
        self.a.jcc(Cc::NE, out);
        for k in 0..i.b {
            let (from, to) = (i.a + k, self.mem(k as usize));
            match self.loc[from as usize] {
                Loc::X(x) | Loc::V(x) => self.a.store_f64(to, x),
                Loc::Upper(x) => self.a.any_mem(0, false, &[0x0f, 0x17], x, to),
                Loc::G(r) => self.a.store(to, r),
                Loc::Memory if i.a != 0 => {
                    let r = self.g(from, RAX);
                    self.a.store(to, r);
                }
                Loc::Memory => {}
            }
        }
        self.a.alu_int(5, true, RCX, FRAME);
        self.a.store(cx(offset_of!(Context, top)), RCX);
        self.a.load(FP, M(RCX, offset_of!(Frame, fp) as i32));
        self.a.jmp_reg(RDX);
    }
}

/// Whether there is machine code for an instruction, at least for the usual case.
fn is_native(op: Op) -> bool {
    whole(op).is_some()
        || number(op).is_some()
        || matches!(
            op,
            Op::Tick | Op::Br | Op::BrIf | Op::BrIfNot | Op::BrNull | Op::BrNonNull | Op::BrTable | Op::Ret | Op::Call | Op::CallTable
                | Op::Const | Op::Mov | Op::Select | Op::GlobalGet | Op::GlobalSet | Op::MemorySize | Op::AddOffset | Op::Load8
                | Op::Load8S32 | Op::Load8S64 | Op::Load16 | Op::Load16S32 | Op::Load16S64 | Op::Load32 | Op::Load32S64 | Op::Load64
                | Op::Store8 | Op::Store16 | Op::Store32 | Op::Store64 | Op::DivS32 | Op::DivU32 | Op::RemS32 | Op::RemU32
                | Op::DivS64 | Op::DivU64 | Op::RemS64 | Op::RemU64 | Op::Clz32 | Op::Clz64 | Op::Ctz32 | Op::Ctz64 | Op::Popcnt32
                | Op::Popcnt64 | Op::Wrap | Op::Extend32 | Op::Extend8To32 | Op::Extend16To32 | Op::Extend8To64 | Op::Extend16To64
                | Op::RefIsNull | Op::RefEq | Op::RefAsNonNull | Op::TruncF32S32 | Op::TruncF32U32 | Op::TruncF64S32
                | Op::TruncF64U32 | Op::TruncF32S64 | Op::TruncF32U64 | Op::TruncF64S64 | Op::TruncF64U64 | Op::SatF32S32
                | Op::SatF32U32 | Op::SatF64S32 | Op::SatF64U32 | Op::SatF32S64 | Op::SatF32U64 | Op::SatF64S64 | Op::SatF64U64
                | Op::F32FromS32 | Op::F32FromU32 | Op::F32FromS64 | Op::F32FromU64 | Op::F64FromS32 | Op::F64FromU32
                | Op::F64FromS64 | Op::F64FromU64 | Op::Demote | Op::Promote | Op::Const2 | Op::Mov2 | Op::Select2 | Op::GlobalGet2
                | Op::GlobalSet2 | Op::Vector | Op::Shuffle | Op::VectorShift | Op::Splat | Op::VectorTest | Op::Extract | Op::Replace
                | Op::VectorLoad | Op::Load128 | Op::Store128 | Op::LoadLane | Op::StoreLane
        )
}
