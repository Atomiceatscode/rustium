//! Turns bytecode into machine code.
//!
//! While it runs, `rbx` points to the registers of the frame, `r12` to the
//! `Vm`, `r13` to the environment, `r14` to all objects, `r15` to the caches
//! and `rbp` to all environments. `xmm6` and up hold numbers; the registers
//! below are free to use.

use super::asm::*;
use super::calls::{self, has_step};
use super::flow::{self, Set};
use super::Entry;
use crate::atoms as a;
use crate::code::*;
use crate::heap::*;
use crate::interp::{ADD, LEXICAL, OWN};
use crate::ast::FuncKind;
use crate::vm::{Frame, Vm, MAX_FRAMES, STACK};
use std::rc::Rc;
use std::mem::{offset_of, size_of};

const UNDEFINED: i32 = 1;
const NULL: i32 = 2;
const BOOL: i32 = 3;
const NUM: i32 = 4;
const STR: i32 = 5;
const OBJ: i32 = 8;

const REGS: R = RBX;
const VM: R = R12;
const ENV: R = R13;
const OBJS: R = R14;
const CACHES: R = R15;
const ENVS: R = RBP;
/// The first of the registers for numbers that calls leave alone.
const HOMES: X = 6;
/// Space on the stack for one number.
const LOCAL: M = M(RSP, 40);
/// Where the pointer to the `Entry` is kept.
const ENTRY: M = M(RSP, 48);

const SHAPE: i32 = offset_of!(Object, shape) as i32;
const SLOTS: i32 = offset_of!(Object, slots) as i32;
/// The tag is before the vector.
const ELEMS: i32 = offset_of!(Object, elems) as i32 + 8;
const OLD: i32 = offset_of!(Object, old) as i32;
const KIND: i32 = offset_of!(Object, kind) as i32;
const VARS: i32 = offset_of!(Env, vars) as i32;
const EPOCH: M = M(VM, (offset_of!(Vm, heap) + offset_of!(Heap, epoch)) as i32);
const ALLOCATED: M = M(VM, (offset_of!(Vm, heap) + offset_of!(Heap, allocated)) as i32);
const THRESHOLD: M = M(VM, (offset_of!(Vm, heap) + offset_of!(Heap, threshold)) as i32);

/// Memory of the `Vm`, and of the innermost frame, whose end is in `r9`.
const fn vm_at(at: usize) -> M {
    M(VM, at as i32)
}
const FRAME: i32 = size_of::<Frame>() as i32;
/// What the pointer in an `Rc` leads to begins with two counts.
const RC: i32 = 16;

// The numbers of instructions in `Asm::alu`.
const PLUS: u8 = 0;
const OR: u8 = 1;
const AND: u8 = 4;
const MINUS: u8 = 5;
const XOR: u8 = 6;
const CMP: u8 = 7;
// And those in `Asm::shift`.
const LEFT: u8 = 4;
const RIGHT: u8 = 5;
const SIGNED: u8 = 7;

/// The functions that help, by address.
const CALL: fn() -> usize = || calls::call as *const () as usize;
const STEP: fn() -> usize = || calls::step as *const () as usize;

/// Where the parts of a `Vec` are, which only a look at one can tell.
#[derive(Clone, Copy)]
struct VecParts {
    ptr: i32,
    cap: i32,
    len: i32,
}

fn vec_parts() -> Option<VecParts> {
    let mut v: Vec<Value> = Vec::with_capacity(7);
    v.extend([Value::Null; 3]);
    if size_of::<Vec<Value>>() != 24 || v.capacity() != 7 {
        return None;
    }
    // SAFETY: a vector is three words, none of which is padding.
    let words: [usize; 3] = unsafe { std::ptr::read((&raw const v).cast()) };
    let find = |x: usize| words.iter().position(|&w| w == x).map(|i| i as i32 * 8);
    Some(VecParts { ptr: find(v.as_ptr() as usize)?, cap: find(7)?, len: find(3)? })
}

// ---- what is not worth writing in machine code --------------------------

extern "win64" fn truthy(vm: &Vm, v: &Value) -> u32 {
    vm.truthy(*v) as u32
}
/// 0 or 1, or 2 if this needs the interpreter.
extern "win64" fn loosely_equal(vm: &mut Vm, x: &Value, y: &Value) -> u32 {
    use Value::*;
    let like = vm.undefined_like;
    match (*x, *y) {
        (Undefined | Null, Undefined | Null) => 1,
        (Undefined | Null, Obj(o)) | (Obj(o), Undefined | Null) => (like == Some(o)) as u32,
        (Undefined | Null, _) | (_, Undefined | Null) => 0,
        (Obj(_), Obj(_)) | (Str(_), Str(_)) | (Bool(_), Bool(_)) | (Num(_), Num(_)) => vm.strict_eq(*x, *y) as u32,
        _ => 2,
    }
}
extern "win64" fn strictly_equal(vm: &mut Vm, x: &Value, y: &Value) -> u32 {
    vm.strict_eq(*x, *y) as u32
}
extern "win64" fn typed_load(vm: &Vm, o: u32, i: usize, out: &mut f64) -> u32 {
    match vm.typed_load(ObjId(o), i) {
        Some(v) => {
            *out = v;
            1
        }
        None => 0,
    }
}
extern "win64" fn typed_store(vm: &mut Vm, o: u32, i: usize, v: f64) -> u32 {
    vm.typed_store(ObjId(o), i, v) as u32
}

/// Whether this is how the standard library arranges things.
fn as_expected() -> bool {
    let rc = Rc::new(7usize);
    let _more = [rc.clone(), rc.clone()];
    // SAFETY: only reads what is allocated, and `None` leaves no part unset
    // that gets read.
    unsafe {
        let p: *const usize = std::ptr::read((&raw const rc).cast());
        let mut none = [u32::MAX; 2];
        (&raw mut none).cast::<Option<ObjId>>().write(None);
        let some: [u32; 2] = std::mem::transmute(Some(ObjId(9)));
        *p == 3 && *p.add(2) == 7 && size_of::<Option<ObjId>>() == 8 && none[0] == 0 && some == [1, 9] && !std::mem::needs_drop::<TryEntry>()
    }
}

pub struct Output {
    pub bytes: Vec<u8>,
    /// Where each instruction can be entered, or 0.
    pub entries: Vec<u32>,
    /// See `Compiled::inside`.
    pub inside: usize,
    /// Where other machine code can call the function.
    pub quick: Option<usize>,
}

struct Gen<'a> {
    asm: Asm,
    code: &'a Code,
    /// Where instructions start.
    places: Vec<Label>,
    /// Which register of the processor keeps which one of the frame.
    homes: Vec<Reg>,
    /// The registers that are numbers at the moment.
    known: Set,
    /// Leaves with the number in `eax`.
    leave: Label,
    /// Where the current instruction is left to the interpreter.
    slow: Option<Label>,
    /// Where it is left to `calls::step`.
    other: Option<Label>,
    /// Whether it can be.
    steps: bool,
    /// What is known after the current instruction.
    after: Set,
    /// Sees to what a call gave back, unless that was to go on.
    handoff: Label,
    vec: VecParts,
}

fn tag(r: Reg) -> M {
    M(REGS, r as i32 * 16)
}
fn payload(r: Reg) -> M {
    M(REGS, r as i32 * 16 + 8)
}
fn cache(c: u16, field: usize) -> M {
    M(CACHES, c as i32 * size_of::<Cache>() as i32 + field as i32)
}
const C_SHAPE: usize = offset_of!(Cache, shape);
const C_HOLDER: usize = offset_of!(Cache, holder);
const C_SLOT: usize = offset_of!(Cache, slot);
const C_EPOCH: usize = offset_of!(Cache, epoch);

/// Whether there is code for an instruction.
fn is_native(op: &Op) -> bool {
    use Op::*;
    match op {
        Move { .. } | Undef { .. } | Null { .. } | Empty { .. } | Bool { .. } | Int { .. } | Num { .. } | Str { .. } => true,
        This { .. } | Callee { .. } | CheckInit { .. } | GetEnv { .. } | SetEnv { .. } | GetEnvChecked { .. } => true,
        Add { .. } | Sub { .. } | Mul { .. } | Div { .. } | Mod { .. } | AddInt { .. } | Inc { .. } | Dec { .. } => true,
        Shl { .. } | Shr { .. } | UShr { .. } | And { .. } | Or { .. } | Xor { .. } | BitNot { .. } => true,
        Lt { .. } | Gt { .. } | Le { .. } | Ge { .. } | Eq { .. } | Ne { .. } | StrictEq { .. } | StrictNe { .. } => true,
        TypeIs { .. } | ToNumeric { .. } | Neg { .. } | Plus { .. } | Not { .. } => true,
        Jump { .. } | Loop { .. } | JTrue { .. } | JFalse { .. } | JNullish { .. } | JNotNullish { .. } => true,
        JUndef { .. } | JNotUndef { .. } | JNotInt { .. } | JStrictEq { .. } | JStrictNe { .. } => true,
        JLt { .. } | JNotLt { .. } | JLe { .. } | JNotLe { .. } | JGt { .. } | JNotGt { .. } | JGe { .. } | JNotGe { .. } => true,
        GetGlobal { c, .. } | GetGlobalOr { c, .. } | GetProp { c, .. } | SetProp { c, .. } | InitProp { c, .. } => *c != NO_CACHE,
        Call { .. } | New { .. } | Super { .. } | Return { .. } => true,
        _ => has_step(op),
    }
}

/// The machine code of a function.
/// `ops` are the instructions of `code`, some in the way they should be done.
pub fn generate(vm: &mut Vm, code: &Code, ops: &[Op]) -> Option<Output> {
    if !as_expected() {
        return None;
    }
    let known = flow::numbers(ops);
    let homes = flow::homes(ops, &known, 16 - HOMES as usize);
    let mut asm = Asm::default();
    // Nothing starts at 0, which stands for no code.
    asm.code.push(0xcc);
    let places = ops.iter().map(|_| asm.label()).collect();
    let (leave, handoff) = (asm.label(), asm.label());
    let known_now = Set::default();
    let vec = vec_parts()?;
    let mut g = Gen { asm, code, places, homes, known: known_now, leave, slow: None, other: None, steps: false, after: known_now, handoff, vec };

    let (mut left, mut others) = (Vec::new(), Vec::new());
    // Where the interpreter may come from elsewhere, or from the one before.
    let mut entered = vec![false; ops.len() + 1];
    entered[0] = true;
    for (pc, op) in ops.iter().enumerate() {
        g.known = known[pc];
        g.asm.bind(g.places[pc]);
        let calls = matches!(op, Op::Call { .. } | Op::New { .. } | Op::Super { .. } | Op::Return { .. });
        g.steps = has_step(op) || calls;
        g.after = known.get(pc + 1).copied().unwrap_or_default();
        if is_native(op) {
            g.op(vm, pc, op);
        } else {
            let l = g.slow();
            g.asm.jmp(l);
        }
        if let Op::Try { to, .. } = op {
            entered[*to as usize] = true;
        }
        if let Some(l) = g.slow.take() {
            entered[pc + 1] = true;
            if let Some(to) = flow::target(op).0 {
                entered[to as usize] = true;
            }
            left.push((pc, l));
        }
        if g.steps || matches!(op, Op::Call { .. } | Op::New { .. } | Op::Super { .. }) {
            entered[pc + 1] = true;
        }
        others.extend(g.other.take().map(|l| (pc, l, if calls { CALL } else { STEP })));
    }
    for (pc, l, f) in others {
        g.asm.bind(l);
        g.help(pc, f());
        // The number is only in memory now.
        if let Op::Plus { d, .. } = ops[pc] {
            if let Some(h) = g.home(d) {
                g.asm.load_f64(h, payload(d));
            }
        }
        if flow::target(&ops[pc]).1 {
            g.asm.jmp(g.places[pc + 1]);
        }
    }
    g.asm.bind(handoff);
    let go = g.asm.label();
    g.asm.load(RDI, ENTRY);
    g.asm.test(true, RAX, RAX);
    g.asm.jcc(Cc::NE, go);
    g.asm.load32(RAX, M(RDI, offset_of!(Entry, next) as i32));
    g.asm.jmp(leave);
    g.asm.bind(go);
    g.asm.jmp_reg(RAX);
    // The way back to the interpreter.
    for (pc, l) in left {
        g.asm.bind(l);
        g.asm.int32(RAX, pc as u32);
        g.asm.jmp(leave);
    }
    g.asm.bind(leave);
    g.asm.alu_int(PLUS, true, RSP, 56);
    for r in [R15, R14, R13, R12, RBP, RBX] {
        g.asm.pop(r);
    }
    g.asm.ret();

    // Going in and out takes some time, so it has to be worth it.
    let mut run = vec![0u32; ops.len() + 1];
    for (pc, op) in ops.iter().enumerate().rev() {
        if is_native(op) {
            let (to, next) = flow::target(op);
            run[pc] = 1 + if next { run[pc + 1] } else { 0 } + if to.is_some() { 3 } else { 0 };
        }
    }
    let mut entries = vec![0; ops.len()];
    let mut inside = 0;
    for pc in 0..ops.len() {
        // Calls return right to machine code, which costs less.
        let back = pc > 0 && matches!(ops[pc - 1], Op::Call { .. } | Op::New { .. } | Op::Super { .. });
        if run[pc] >= if back || pc == 0 { 1 } else { 3 } && entered[pc] {
            entries[pc] = g.asm.code.len() as u32;
            inside = g.enter(pc, &known[pc]);
        }
    }
    let simple = code.rest.is_none() && code.arguments.is_none() && !code.is_async && !code.is_generator;
    let normal = !matches!(code.kind, FuncKind::Constructor | FuncKind::DerivedConstructor);
    let quick = (simple && normal && code.nregs < 200).then(|| {
        let at = g.asm.code.len();
        g.called(vm.stack.0.as_ptr() as usize);
        at
    });
    g.asm.finish();
    Some(Output { bytes: g.asm.code, entries, inside, quick })
}

/// Code that calls the machine code of a function as other machine code would,
/// for native code. Gives where in it the function returns to, too.
pub fn bridge() -> Option<(Vec<u8>, usize)> {
    if !as_expected() {
        return None;
    }
    let mut a = Asm::default();
    let (back, bail, leave) = (a.label(), a.label(), a.label());
    for r in [RBX, RBP, R12, R13, R14, R15] {
        a.push(r);
    }
    a.alu_int(MINUS, true, RSP, 56);
    a.store(ENTRY, RDI);
    // See `Bridge` for what it is given.
    a.load(VM, M(RDI, offset_of!(Entry, vm) as i32));
    a.load(ENV, M(RDI, offset_of!(Entry, env) as i32));
    a.load(OBJS, M(RDI, offset_of!(Entry, objs) as i32));
    a.load(ENVS, M(RDI, offset_of!(Entry, envs) as i32));
    a.mov(R11, RDX);
    a.load(RDX, M(RDI, offset_of!(Entry, regs) as i32));
    a.mov(RAX, R8);
    a.mov32(RDI, R9);
    a.mov(R9, RSI);
    a.load(R8, M(RAX, offset_of!(Closure, code) as i32));
    a.address(RSI, back);
    a.address(R10, bail);
    a.jmp_reg(R9);
    a.bind(back);
    let at = a.code.len();
    a.int32(RAX, super::LANDED);
    a.jmp(leave);
    a.bind(bail);
    a.int32(RAX, super::REFUSED);
    a.bind(leave);
    a.alu_int(PLUS, true, RSP, 56);
    for r in [R15, R14, R13, R12, RBP, RBX] {
        a.pop(r);
    }
    a.ret();
    a.finish();
    Some((a.code, at))
}

impl Gen<'_> {
    /// Leaves the current instruction to someone else.
    fn slow(&mut self) -> Label {
        if !self.steps {
            return self.exit();
        }
        let asm = &mut self.asm;
        *self.other.get_or_insert_with(|| asm.label())
    }
    /// Leaves it to the interpreter. This has to be so if what is known after
    /// it depends on taking the fast way.
    fn exit(&mut self) -> Label {
        let asm = &mut self.asm;
        *self.slow.get_or_insert_with(|| asm.label())
    }

    /// Calls one of the functions in `calls` for an instruction.
    fn help(&mut self, pc: usize, f: usize) {
        self.asm.load(RCX, ENTRY);
        self.asm.int32(RDX, pc as u32);
        self.call(f);
        self.asm.alu_int(CMP, true, RAX, 1);
        self.asm.jcc(Cc::NE, self.handoff);
        // There may be new objects, for which the others had to move.
        self.asm.load(RCX, ENTRY);
        self.places_of(RCX);
    }
    fn places_of(&mut self, entry: R) {
        self.asm.load(ENV, M(entry, offset_of!(Entry, env) as i32));
        self.asm.load(OBJS, M(entry, offset_of!(Entry, objs) as i32));
        self.asm.load(ENVS, M(entry, offset_of!(Entry, envs) as i32));
    }

    /// Starts at an instruction, unless what is known there is not so. Gives
    /// the length of the part that is only for coming from the interpreter.
    fn enter(&mut self, pc: usize, known: &Set) -> usize {
        let start = self.asm.code.len();
        for r in [RBX, RBP, R12, R13, R14, R15] {
            self.asm.push(r);
        }
        self.asm.alu_int(MINUS, true, RSP, 56);
        self.asm.store(ENTRY, RDI);
        let inside = self.asm.code.len() - start;
        self.asm.load(REGS, M(RDI, offset_of!(Entry, regs) as i32));
        let fail = self.asm.label();
        for r in known.iter() {
            self.asm.alu_mem_int(CMP, true, tag(r), NUM);
            self.asm.jcc(Cc::NE, fail);
            if let Some(x) = self.home(r) {
                self.asm.load_f64(x, payload(r));
            }
        }
        self.asm.load(VM, M(RDI, offset_of!(Entry, vm) as i32));
        self.asm.load(CACHES, M(RDI, offset_of!(Entry, caches) as i32));
        self.places_of(RDI);
        self.asm.jmp(self.places[pc]);
        self.asm.bind(fail);
        self.asm.int32(RAX, pc as u32);
        self.asm.jmp(self.leave);
        inside
    }

    fn home(&self, r: Reg) -> Option<X> {
        self.homes.iter().position(|&h| h == r).map(|i| i as X + HOMES)
    }

    /// A register that has to be a number, in `x` or where it is kept.
    fn num(&mut self, r: Reg, x: X) -> X {
        let home = self.home(r);
        if !self.known.has(r) {
            let slow = self.exit();
            self.asm.alu_mem_int(CMP, true, tag(r), NUM);
            self.asm.jcc(Cc::NE, slow);
            self.known.set(r, true);
            if let Some(h) = home {
                self.asm.load_f64(h, payload(r));
            }
        }
        home.unwrap_or_else(|| {
            self.asm.load_f64(x, payload(r));
            x
        })
    }
    /// Memory always has the number, too, so leaving takes nothing.
    fn set_num(&mut self, d: Reg, x: X) {
        if !self.known.has(d) {
            self.asm.store_int(tag(d), NUM);
        }
        self.asm.store_f64(payload(d), x);
        if let Some(h) = self.home(d) {
            self.asm.movaps(h, x);
        }
    }
    fn set_bool(&mut self, d: Reg, r: R) {
        self.asm.store_int(tag(d), BOOL);
        self.asm.store(payload(d), r);
    }
    /// Copies a value in two parts, as it was written.
    fn copy(&mut self, d: M, s: M) {
        self.asm.load(RAX, s);
        self.asm.load(RCX, M(s.0, s.1 + 8));
        self.asm.store(d, RAX);
        self.asm.store(M(d.0, d.1 + 8), RCX);
    }
    /// Copies a value to a register unless it is the empty one.
    fn copy_full(&mut self, d: Reg, s: M) {
        let slow = self.slow();
        self.asm.load(RAX, s);
        self.asm.test(true, RAX, RAX);
        self.asm.jcc(Cc::E, slow);
        self.asm.load(RCX, M(s.0, s.1 + 8));
        self.asm.store(tag(d), RAX);
        self.asm.store(payload(d), RCX);
    }

    /// Makes a pointer to an object of its number.
    fn object_at(&mut self, r: R) {
        self.asm.mul_int(r, r, size_of::<Object>() as i32);
        self.asm.alu(PLUS, true, r, OBJS);
    }
    /// The object in a register, as a pointer in `rax`.
    fn object(&mut self, r: Reg) {
        let slow = self.slow();
        self.asm.alu_mem_int(CMP, true, tag(r), OBJ);
        self.asm.jcc(Cc::NE, slow);
        self.asm.load32(RAX, payload(r));
        self.object_at(RAX);
    }
    /// Turns an index of the vector at `m` into a pointer.
    fn place(&mut self, i: R, m: M) {
        self.asm.shift_int(LEFT, true, i, 4);
        self.asm.alu_mem(PLUS, true, i, M(m.0, m.1 + self.vec.ptr));
    }
    fn call(&mut self, f: usize) {
        self.asm.int64(RAX, f as u64);
        self.asm.call_reg(RAX);
    }

    // ---- numbers -------------------------------------------------------

    fn load_const(&mut self, x: X, v: f64) {
        match v.to_bits() {
            0 => self.asm.xorps(x, x),
            b => {
                self.asm.int64(RAX, b);
                self.asm.bits_from(x, RAX);
            }
        }
    }
    fn constant(&mut self, d: Reg, v: f64) {
        self.load_const(0, v);
        self.set_num(d, 0);
    }
    fn plus(&mut self, d: Reg, s: Reg, by: f64) {
        let x = self.num(s, 1);
        self.load_const(0, by);
        self.asm.sse(0x58, 0, x);
        self.set_num(d, 0);
    }
    fn arith(&mut self, op: u8, d: Reg, a: Reg, b: Reg) {
        let x = self.num(a, 1);
        let y = self.num(b, 2);
        self.asm.movaps(0, x);
        self.asm.sse(op, 0, y);
        self.set_num(d, 0);
    }
    /// A number as an integer, of which the lower 32 bits count.
    fn int(&mut self, r: Reg, to: R) {
        let x = self.num(r, 1);
        let slow = self.slow();
        self.asm.to_int(to, x);
        // This one stands for all that do not fit.
        self.asm.int64(R9, 1 << 63);
        self.asm.alu(CMP, true, to, R9);
        self.asm.jcc(Cc::E, slow);
    }
    /// An operation on `eax` and `ecx`.
    fn bits(&mut self, d: Reg, a: Reg, b: Reg, f: impl FnOnce(&mut Asm)) {
        self.int(a, RAX);
        self.int(b, RCX);
        f(&mut self.asm);
        self.asm.from_int(false, 0, RAX);
        self.set_num(d, 0);
    }
    /// The remainder of integers, the first of which is not negative.
    fn remainder(&mut self, d: Reg, a: Reg, b: Reg) {
        let x = self.num(a, 1);
        let y = self.num(b, 2);
        let slow = self.slow();
        for (x, to) in [(x, RAX), (y, RCX)] {
            self.asm.to_int32(to, x);
            self.asm.from_int(false, 0, to);
            self.asm.ucomisd(0, x);
            self.asm.jcc(Cc::NE, slow);
            self.asm.jcc(Cc::P, slow);
        }
        // This includes -0.
        self.asm.bits_to(RDX, x);
        self.asm.test(true, RDX, RDX);
        self.asm.jcc(Cc::S, slow);
        self.asm.test(false, RCX, RCX);
        self.asm.jcc(Cc::E, slow);
        self.asm.jcc(Cc::S, slow);
        self.asm.int32(RDX, 0);
        self.asm.div32(RCX);
        self.asm.from_int(false, 0, RDX);
        self.set_num(d, 0);
    }
    /// An index in `rcx`.
    fn index(&mut self, k: Reg) {
        let slow = self.slow();
        let x = if self.known.has(k) {
            self.num(k, 1)
        } else {
            // Names are as usual here, so it doesn't count as a number later.
            self.asm.alu_mem_int(CMP, true, tag(k), NUM);
            self.asm.jcc(Cc::NE, slow);
            self.asm.load_f64(1, payload(k));
            1
        };
        self.asm.to_int(RCX, x);
        self.asm.from_int(true, 0, RCX);
        self.asm.ucomisd(0, x);
        self.asm.jcc(Cc::NE, slow);
        self.asm.jcc(Cc::P, slow);
        // Negative and large ones are names.
        self.asm.mov(RAX, RCX);
        self.asm.shift_int(RIGHT, true, RAX, 31);
        self.asm.jcc(Cc::NE, slow);
    }

    // ---- comparisons ---------------------------------------------------

    /// Compares two numbers by `<`, `<=`, `>` or `>=` (0 to 3). The condition
    /// is false for NaN.
    fn compare(&mut self, kind: u8, a: Reg, b: Reg) -> Cc {
        let x = self.num(a, 1);
        let y = self.num(b, 2);
        if kind < 2 {
            self.asm.ucomisd(y, x);
        } else {
            self.asm.ucomisd(x, y);
        }
        if kind % 2 == 0 {
            Cc::A
        } else {
            Cc::AE
        }
    }
    fn compare_set(&mut self, kind: u8, d: Reg, a: Reg, b: Reg) {
        let cc = self.compare(kind, a, b);
        self.asm.set(cc, RAX);
        self.set_bool(d, RAX);
    }
    fn compare_jump(&mut self, kind: u8, a: Reg, b: Reg, to: u32, on: bool) {
        let cc = match (self.compare(kind, a, b), on) {
            (Cc::A, false) => Cc::BE,
            (_, false) => Cc::B,
            (cc, true) => cc,
        };
        self.asm.jcc(cc, self.places[to as usize]);
    }

    fn compare_values(&mut self, a: Reg, b: Reg, f: usize) {
        self.asm.mov(RCX, VM);
        self.asm.lea(RDX, tag(a));
        self.asm.lea(R8, tag(b));
        self.call(f);
    }
    /// Goes to one of two places by `eax`.
    fn decide(&mut self, yes: Label, no: Label) {
        self.asm.test(false, RAX, RAX);
        self.asm.jcc(Cc::NE, yes);
        self.asm.jmp(no);
    }

    /// Goes to one of two places by whether registers are strictly equal.
    fn same(&mut self, a: Reg, b: Reg, yes: Label, no: Label) {
        match (self.known.has(a), self.known.has(b)) {
            (true, true) => {}
            (true, false) | (false, true) => {
                let other = if self.known.has(a) { b } else { a };
                self.asm.alu_mem_int(CMP, true, tag(other), NUM);
                self.asm.jcc(Cc::NE, no);
            }
            (false, false) => {
                let (number, small, more) = (self.asm.label(), self.asm.label(), self.asm.label());
                self.asm.load(RAX, tag(a));
                self.asm.alu_mem(CMP, true, RAX, tag(b));
                self.asm.jcc(Cc::NE, no);
                self.asm.alu_int(CMP, false, RAX, NUM);
                self.asm.jcc(Cc::E, number);
                self.asm.jcc(Cc::B, small);
                self.asm.alu_int(CMP, false, RAX, OBJ);
                self.asm.jcc(Cc::NE, more);
                self.asm.load32(RCX, payload(a));
                self.asm.alu_mem(CMP, false, RCX, payload(b));
                self.asm.jcc(Cc::E, yes);
                self.asm.jmp(no);
                // Strings and the like.
                self.asm.bind(more);
                self.compare_values(a, b, strictly_equal as *const () as usize);
                self.decide(yes, no);
                // Of these only booleans have a value.
                self.asm.bind(small);
                self.asm.alu_int(CMP, false, RAX, BOOL);
                self.asm.jcc(Cc::NE, yes);
                self.asm.load8(RCX, payload(a));
                self.asm.load8(RDX, payload(b));
                self.asm.alu(CMP, false, RCX, RDX);
                self.asm.jcc(Cc::E, yes);
                self.asm.jmp(no);
                self.asm.bind(number);
            }
        }
        self.asm.load_f64(1, payload(a));
        self.asm.load_f64(2, payload(b));
        self.asm.ucomisd(1, 2);
        self.asm.jcc(Cc::P, no);
        self.asm.jcc(Cc::E, yes);
        self.asm.jmp(no);
    }

    /// Goes to one of two places by what `typeof` gives.
    fn type_is(&mut self, s: Reg, t: Type, yes: Label, no: Label) {
        if self.known.has(s) {
            return self.asm.jmp(if t == Type::Number { yes } else { no });
        }
        let wanted = match t {
            Type::Undefined => UNDEFINED,
            Type::Boolean => BOOL,
            Type::Number => NUM,
            Type::String => STR,
            Type::Symbol => 6,
            Type::BigInt => 7,
            Type::Object => NULL,
            Type::Function => OBJ,
        };
        self.asm.load(RAX, tag(s));
        self.asm.alu_int(CMP, false, RAX, wanted);
        if !matches!(t, Type::Undefined | Type::Object | Type::Function) {
            self.asm.jcc(Cc::E, yes);
            return self.asm.jmp(no);
        }
        if t != Type::Function {
            self.asm.jcc(Cc::E, yes);
            self.asm.alu_int(CMP, false, RAX, OBJ);
        }
        self.asm.jcc(Cc::NE, no);
        // Some objects say they are something else.
        let slow = self.slow();
        self.asm.load32(RAX, payload(s));
        self.object_at(RAX);
        let common = if t == Type::Object { yes } else { no };
        for (kind, to) in [(CLOSURE_KIND, if t == Type::Function { yes } else { no }), (ORDINARY_KIND, common), (ARRAY_KIND, common)] {
            self.asm.alu_mem_int(CMP, false, M(RAX, KIND), kind);
            self.asm.jcc(Cc::E, to);
        }
        self.asm.jmp(slow);
    }

    /// Goes to one of two places by whether a register counts as true.
    fn truth(&mut self, s: Reg, yes: Label, no: Label) {
        if self.known.has(s) {
            let x = self.num(s, 1);
            self.asm.xorps(0, 0);
            // NaN looks equal to zero here, and counts as false as well.
            self.asm.ucomisd(x, 0);
            self.asm.jcc(Cc::NE, yes);
            return self.asm.jmp(no);
        }
        let other = self.asm.label();
        self.asm.load(RAX, tag(s));
        self.asm.alu_int(CMP, false, RAX, BOOL);
        self.asm.jcc(Cc::B, no);
        self.asm.jcc(Cc::NE, other);
        self.asm.load8(RAX, payload(s));
        self.decide(yes, no);
        self.asm.bind(other);
        self.asm.mov(RCX, VM);
        self.asm.lea(RDX, tag(s));
        self.call(truthy as *const () as usize);
        self.decide(yes, no);
    }

    /// Writes a boolean for what goes to one of two places.
    fn choose(&mut self, d: Reg, flip: bool, f: impl FnOnce(&mut Self, Label, Label)) {
        let (yes, no, end) = (self.asm.label(), self.asm.label(), self.asm.label());
        f(self, yes, no);
        self.asm.bind(yes);
        self.asm.int32(RAX, !flip as u32);
        self.asm.jmp(end);
        self.asm.bind(no);
        self.asm.int32(RAX, flip as u32);
        self.asm.bind(end);
        self.set_bool(d, RAX);
    }
    /// Jumps if what goes to one of two places comes out as `on`.
    fn branch(&mut self, to: u32, on: bool, f: impl FnOnce(&mut Self, Label, Label)) {
        let (to, next) = (self.places[to as usize], self.asm.label());
        if on {
            f(self, to, next);
        } else {
            f(self, next, to);
        }
        self.asm.bind(next);
    }

    // ---- calls ---------------------------------------------------------

    /// Calls a function that has machine code, too, with nothing else to do.
    fn call_op(&mut self, pc: usize, d: Reg, f: Reg, n: u16) {
        let slow = self.slow();
        let back = self.asm.label();
        self.asm.alu_mem_int(CMP, true, tag(f), OBJ);
        self.asm.jcc(Cc::NE, slow);
        self.asm.load32(RDI, payload(f));
        self.asm.mov(RAX, RDI);
        self.object_at(RAX);
        self.asm.alu_mem_int(CMP, false, M(RAX, KIND), CLOSURE_KIND);
        let other = if matches!(n, 1 | 2) { self.asm.label() } else { slow };
        self.asm.jcc(Cc::NE, other);
        self.asm.load(RAX, M(RAX, KIND + 8));
        self.asm.load32(RCX, vm_at(offset_of!(Vm, realm)));
        self.asm.alu_mem(CMP, false, RCX, M(RAX, offset_of!(Closure, realm) as i32));
        self.asm.jcc(Cc::NE, slow);
        self.asm.load(R8, M(RAX, offset_of!(Closure, code) as i32));
        self.asm.test(true, R8, R8);
        self.asm.jcc(Cc::E, slow);
        self.asm.load(R9, M(R8, RC + (offset_of!(Code, heat) + super::QUICK) as i32));
        self.asm.test(true, R9, R9);
        self.asm.jcc(Cc::E, slow);
        self.asm.int32(RCX, n as u32);
        self.asm.lea(RDX, tag(f + 2));
        self.asm.address(RSI, back);
        self.asm.address(R10, slow);
        self.asm.int64(R11, (pc as u64 + 1) | (d as u64) << 32);
        self.asm.jmp_reg(R9);
        if matches!(n, 1 | 2) {
            // Functions like `Math.floor` take numbers and touch nothing.
            self.asm.bind(other);
            self.asm.alu_mem_int(CMP, false, M(RAX, KIND), NATIVE_KIND);
            self.asm.jcc(Cc::NE, slow);
            self.asm.load(RCX, M(RAX, KIND + 8));
            self.asm.load8(RAX, M(RCX, offset_of!(NativeFn, takes) as i32));
            self.asm.alu_int(CMP, false, RAX, n as i32);
            self.asm.jcc(Cc::NE, slow);
            for r in f + 2..f + 2 + n {
                self.asm.alu_mem_int(CMP, true, tag(r), NUM);
                self.asm.jcc(Cc::NE, slow);
                self.asm.load_f64((r - f - 2) as X, payload(r));
            }
            self.asm.load(RAX, M(RCX, offset_of!(NativeFn, arith) as i32));
            self.asm.call_reg(RAX);
            self.asm.store_int(tag(d), NUM);
            self.asm.store_f64(payload(d), 0);
        }
        // The registers up to here are as they were, but for the result.
        self.asm.bind(back);
        for r in self.after.iter() {
            if let Some(x) = self.home(r) {
                self.asm.load_f64(x, payload(r));
            }
        }
    }

    /// Where `call_op` of other functions goes. It has these in registers:
    /// `rax` the closure, `rdi` its object, `r8` its code, `ecx` the number of
    /// arguments, `rdx` where they are, `rsi` where to go on afterwards, `r11`
    /// the next instruction and the register for the result, and `r10` where
    /// to go if this does not work.
    fn called(&mut self, stack: usize) {
        let code = self.code;
        let n = code.nregs as i32;
        let bail = self.asm.label();
        let frames = offset_of!(Vm, frames);
        let len = vm_at(frames + self.vec.len as usize);
        self.asm.int64(R9, (stack + (STACK - 1024 - n as usize) * 16) as u64);
        self.asm.alu(CMP, true, RDX, R9);
        self.asm.jcc(Cc::A, bail);
        self.asm.load(R9, len);
        self.asm.alu_mem(CMP, true, R9, vm_at(frames + self.vec.cap as usize));
        self.asm.jcc(Cc::AE, bail);
        self.asm.alu_int(CMP, true, R9, MAX_FRAMES as i32);
        self.asm.jcc(Cc::AE, bail);
        if !code.strict && code.kind != FuncKind::Arrow {
            let fine = self.asm.label();
            self.asm.alu_mem_int(CMP, true, M(RDX, -16), OBJ);
            self.asm.jcc(Cc::E, fine);
            self.asm.alu_mem_int(CMP, true, M(RDX, -16), UNDEFINED);
            self.asm.jcc(Cc::NE, bail);
            self.asm.load32(REGS, vm_at(offset_of!(Vm, global_this)));
            self.asm.store_int(M(RDX, -16), OBJ);
            self.asm.store(M(RDX, -8), REGS);
            self.asm.bind(fine);
        }
        // From here on it works.
        self.asm.mul_int(R9, R9, FRAME);
        self.asm.alu_mem(PLUS, true, R9, vm_at(frames + self.vec.ptr as usize));
        self.asm.alu_mem_int(PLUS, true, len, 1);
        self.asm.mov32(R10, R11);
        self.asm.store(M(R9, offset_of!(Frame, pc) as i32 - FRAME), R10);
        self.asm.shift_int(RIGHT, true, R11, 32);
        let at = |f: usize| M(R9, f as i32);
        self.asm.store16(at(offset_of!(Frame, ret)), R11);
        self.asm.alu_mem_int(PLUS, true, M(R8, 0), 1);
        self.asm.store(at(offset_of!(Frame, code)), R8);
        self.asm.store_int(at(offset_of!(Frame, pc)), 0);
        self.asm.store32(at(offset_of!(Frame, func)), RDI);
        self.asm.store_int(at(offset_of!(Frame, new_target)), UNDEFINED);
        self.asm.load(R10, vm_at(offset_of!(Vm, tries) + self.vec.len as usize));
        self.asm.store(at(offset_of!(Frame, tries)), R10);
        self.asm.store_int(at(offset_of!(Frame, coroutine)), 0);
        self.asm.store_int(at(offset_of!(Frame, promise)), 0);
        self.asm.store8(at(offset_of!(Frame, entry)), 0);
        self.asm.store8(at(offset_of!(Frame, construct)), 0);
        self.asm.store8(at(offset_of!(Frame, plain)), 1);
        self.asm.store(at(offset_of!(Frame, back)), RSI);
        self.asm.load32(ENV, M(RAX, offset_of!(Closure, env) as i32));
        self.asm.store32(at(offset_of!(Frame, env)), ENV);
        self.asm.mov(REGS, RDX);
        self.asm.int64(R10, stack as u64);
        self.asm.alu(MINUS, true, RDX, R10);
        self.asm.shift_int(RIGHT, true, RDX, 4);
        self.asm.store(at(offset_of!(Frame, base)), RDX);
        self.arrive(RDX);
        self.asm.alu_int(PLUS, true, RDX, n);
        self.asm.store(vm_at(offset_of!(Vm, top)), RDX);

        // Everything but arguments starts out undefined.
        for r in 0..code.nparams.min(code.nregs) {
            let given = self.asm.label();
            self.asm.alu_int(CMP, false, RCX, r as i32);
            self.asm.jcc(Cc::A, given);
            self.asm.store_int(tag(r), UNDEFINED);
            self.asm.bind(given);
        }
        for r in code.nparams..code.nregs {
            self.asm.store_int(tag(r), UNDEFINED);
        }
        self.asm.jmp(self.places[0]);
        self.asm.bind(bail);
        self.asm.jmp_reg(R10);
    }
    /// Changes over to a frame: `r8` has its code, `r13` the number of its
    /// environment and `base` where its registers are on the stack.
    fn arrive(&mut self, base: R) {
        self.asm.mul_int(ENV, ENV, size_of::<Env>() as i32);
        self.asm.alu(PLUS, true, ENV, ENVS);
        self.asm.load(CACHES, M(R8, RC + offset_of!(Code, caches) as i32 + self.vec.ptr));
        self.asm.load(R10, ENTRY);
        self.asm.lea(RAX, M(R8, RC));
        self.asm.store(M(R10, offset_of!(Entry, code) as i32), RAX);
        self.asm.store(M(R10, offset_of!(Entry, base) as i32), base);
        self.asm.store(M(R10, offset_of!(Entry, regs) as i32), REGS);
        self.asm.store8(M(R10, offset_of!(Entry, moved) as i32), 1);
    }

    /// Returns to machine code, if that is what called.
    fn return_op(&mut self, stack: usize, s: Reg) {
        let slow = self.slow();
        let frames = offset_of!(Vm, frames);
        let len = vm_at(frames + self.vec.len as usize);
        self.asm.load(R9, len);
        self.asm.mul_int(R9, R9, FRAME);
        self.asm.alu_mem(PLUS, true, R9, vm_at(frames + self.vec.ptr as usize));
        let last = |f: usize| M(R9, f as i32 - FRAME);
        let caller = |f: usize| M(R9, f as i32 - 2 * FRAME);
        self.asm.load(RSI, last(offset_of!(Frame, back)));
        self.asm.test(true, RSI, RSI);
        self.asm.jcc(Cc::E, slow);
        // The closure has the code as well, so it is not for us to free.
        self.asm.load(R8, last(offset_of!(Frame, code)));
        self.asm.alu_mem_int(CMP, true, M(R8, 0), 1);
        self.asm.jcc(Cc::E, slow);
        self.asm.alu_mem_int(MINUS, true, M(R8, 0), 1);
        self.asm.alu_mem_int(MINUS, true, len, 1);
        self.asm.load(RAX, last(offset_of!(Frame, tries)));
        self.asm.store(vm_at(offset_of!(Vm, tries) + self.vec.len as usize), RAX);
        self.asm.load(RCX, tag(s));
        self.asm.load(RDX, payload(s));
        self.asm.load(RDI, caller(offset_of!(Frame, base)));
        self.asm.mov(REGS, RDI);
        self.asm.shift_int(LEFT, true, REGS, 4);
        self.asm.int64(RAX, stack as u64);
        self.asm.alu(PLUS, true, REGS, RAX);
        self.asm.load16(RAX, last(offset_of!(Frame, ret)));
        self.asm.shift_int(LEFT, true, RAX, 4);
        self.asm.alu(PLUS, true, RAX, REGS);
        self.asm.store(M(RAX, 0), RCX);
        self.asm.store(M(RAX, 8), RDX);
        self.asm.load(R8, caller(offset_of!(Frame, code)));
        self.asm.load32(ENV, caller(offset_of!(Frame, env)));
        self.arrive(RDI);
        self.asm.load16(RAX, M(R8, RC + offset_of!(Code, nregs) as i32));
        self.asm.alu(PLUS, true, RAX, RDI);
        self.asm.store(vm_at(offset_of!(Vm, top)), RAX);
        self.asm.jmp_reg(RSI);
    }

    // ---- variables and properties --------------------------------------

    /// Goes on only if the collector looks at something anyway, by its flag
    /// that says whether it is old.
    fn fresh(&mut self, old: M) {
        let slow = self.slow();
        self.asm.is_zero8(old);
        self.asm.jcc(Cc::NE, slow);
    }

    /// Where a variable is.
    fn variable(&mut self, depth: u16, i: u16, write: bool) -> M {
        let slow = self.slow();
        let mut env = ENV;
        for _ in 0..depth {
            self.asm.load32(RDX, M(env, offset_of!(Env, parent) as i32));
            self.asm.mul_int(RDX, RDX, size_of::<Env>() as i32);
            self.asm.alu(PLUS, true, RDX, ENVS);
            env = RDX;
        }
        self.asm.alu_mem_int(CMP, true, M(env, VARS + self.vec.len), i as i32);
        self.asm.jcc(Cc::BE, slow);
        if write {
            self.fresh(M(env, offset_of!(Env, old) as i32));
        }
        self.asm.load(RDX, M(env, VARS + self.vec.ptr));
        M(RDX, i as i32 * 16)
    }

    fn global(&mut self, d: Reg, c: u16) {
        let slow = self.slow();
        let (object, found) = (self.asm.label(), self.asm.label());
        self.asm.alu_mem_int(CMP, false, cache(c, C_SHAPE), 0);
        self.asm.jcc(Cc::E, slow);
        self.asm.load32(RDX, cache(c, C_SLOT));
        self.asm.alu_mem_int(CMP, false, cache(c, C_HOLDER), LEXICAL as i32);
        self.asm.jcc(Cc::NE, object);
        self.asm.mul_int(RDX, RDX, size_of::<(Value, bool)>() as i32);
        self.asm.alu_mem(PLUS, true, RDX, M(VM, offset_of!(Vm, lexicals) as i32 + self.vec.ptr));
        self.asm.alu_int(PLUS, true, RDX, offset_of!((Value, bool), 0) as i32);
        self.asm.jmp(found);
        self.asm.bind(object);
        self.asm.load32(RCX, cache(c, C_EPOCH));
        self.asm.alu_mem(CMP, false, RCX, EPOCH);
        self.asm.jcc(Cc::NE, slow);
        self.asm.load32(RAX, M(VM, offset_of!(Vm, global) as i32));
        self.object_at(RAX);
        self.place(RDX, M(RAX, SLOTS));
        self.asm.bind(found);
        self.copy_full(d, M(RDX, 0));
    }

    fn get_prop(&mut self, d: Reg, o: Reg, c: u16, length: bool) {
        let slow = self.slow();
        let (own, end) = (self.asm.label(), self.asm.label());
        let miss = if length { self.asm.label() } else { slow };
        let object = self.asm.label();
        self.asm.load32(RAX, payload(o));
        self.asm.alu_mem_int(CMP, true, tag(o), OBJ);
        self.asm.jcc(Cc::E, object);
        self.asm.alu_mem_int(CMP, true, tag(o), STR);
        self.asm.jcc(Cc::NE, slow);
        if length {
            self.asm.mul_int(RAX, RAX, size_of::<StrCell>() as i32);
            self.asm.alu_mem(PLUS, true, RAX, M(VM, (offset_of!(Vm, heap) + offset_of!(Heap, strs)) as i32 + self.vec.ptr));
            self.asm.load32(RAX, M(RAX, offset_of!(StrCell, len) as i32));
            self.asm.from_int(true, 0, RAX);
            self.asm.store_int(tag(d), NUM);
            self.asm.store_f64(payload(d), 0);
            self.asm.jmp(end);
        } else {
            // The methods of strings are those of their prototype.
            self.asm.load(RAX, M(VM, offset_of!(Vm, intrinsics) as i32 + self.vec.ptr));
            self.asm.load32(RAX, M(RAX, crate::vm::P::String as i32 * 4));
        }
        self.asm.bind(object);
        self.object_at(RAX);
        self.asm.load32(RCX, M(RAX, SHAPE));
        self.asm.alu_mem(CMP, false, RCX, cache(c, C_SHAPE));
        self.asm.jcc(Cc::NE, miss);
        self.asm.load32(RDX, cache(c, C_HOLDER));
        self.asm.alu_int(CMP, false, RDX, OWN as i32);
        self.asm.jcc(Cc::E, own);
        // It is on a prototype, if none has changed.
        self.asm.load32(RCX, cache(c, C_EPOCH));
        self.asm.alu_mem(CMP, false, RCX, EPOCH);
        self.asm.jcc(Cc::NE, slow);
        self.asm.mov32(RAX, RDX);
        self.object_at(RAX);
        self.asm.bind(own);
        self.asm.load32(RDX, cache(c, C_SLOT));
        // The highest bit marks getters.
        self.asm.test(false, RDX, RDX);
        self.asm.jcc(Cc::S, slow);
        self.place(RDX, M(RAX, SLOTS));
        self.copy_full(d, M(RDX, 0));
        if length {
            self.asm.jmp(end);
            self.asm.bind(miss);
            self.asm.alu_mem_int(CMP, false, M(RAX, KIND), ARRAY_KIND);
            self.asm.jcc(Cc::NE, slow);
            self.asm.load32(RAX, M(RAX, KIND + 4));
            self.asm.from_int(true, 0, RAX);
            self.asm.store_int(tag(d), NUM);
            self.asm.store_f64(payload(d), 0);
        }
        self.asm.bind(end);
    }

    fn set_prop(&mut self, o: Reg, s: Reg, c: u16) {
        let slow = self.slow();
        let (add, end) = (self.asm.label(), self.asm.label());
        self.object(o);
        self.asm.load32(RCX, M(RAX, SHAPE));
        self.asm.alu_mem(CMP, false, RCX, cache(c, C_SHAPE));
        self.asm.jcc(Cc::NE, slow);
        self.fresh(M(RAX, OLD));
        self.asm.load32(RDX, cache(c, C_SLOT));
        self.asm.alu_mem_int(CMP, false, cache(c, C_HOLDER), OWN as i32);
        self.asm.jcc(Cc::NE, add);
        self.place(RDX, M(RAX, SLOTS));
        self.copy(M(RDX, 0), tag(s));
        self.asm.jmp(end);
        self.asm.bind(add);
        self.asm.alu_mem_int(CMP, false, cache(c, C_HOLDER), ADD as i32);
        self.asm.jcc(Cc::NE, slow);
        self.asm.alu_mem(CMP, false, RDX, EPOCH);
        self.asm.jcc(Cc::NE, slow);
        self.add_slot(c, s);
        self.asm.bind(end);
    }
    /// Adds the property that a cache tells of to the object at `rax`, unless
    /// there is no room for it.
    fn add_slot(&mut self, c: u16, s: Reg) {
        let slow = self.slow();
        let len = M(RAX, SLOTS + self.vec.len);
        self.asm.load(RDX, len);
        self.asm.alu_mem(CMP, true, RDX, M(RAX, SLOTS + self.vec.cap));
        self.asm.jcc(Cc::AE, slow);
        self.asm.alu_mem_int(PLUS, true, len, 1);
        self.place(RDX, M(RAX, SLOTS));
        self.asm.load32(RCX, cache(c, C_EPOCH));
        self.asm.store32(M(RAX, SHAPE), RCX);
        self.asm.alu_mem_int(PLUS, true, ALLOCATED, 16);
        self.copy(M(RDX, 0), tag(s));
    }

    /// Finds the element `k` of `o`: a pointer in `rcx`, or for typed arrays
    /// the index there, at the label given back.
    fn element(&mut self, o: Reg, k: Reg, write: bool) -> Label {
        let slow = self.slow();
        let typed = self.asm.label();
        self.index(k);
        self.object(o);
        // Frozen ones come second.
        self.asm.alu_mem_int(CMP, true, M(RAX, ELEMS - 8), !write as i32);
        self.asm.jcc(Cc::A, slow);
        self.asm.alu_mem(CMP, true, RCX, M(RAX, ELEMS + self.vec.len));
        self.asm.jcc(Cc::AE, typed);
        if write {
            self.fresh(M(RAX, OLD));
        }
        self.place(RCX, M(RAX, ELEMS));
        self.asm.mov(RDX, RCX);
        typed
    }
    /// Goes on with typed arrays, with the first arguments of a call.
    fn typed(&mut self, o: Reg) {
        let slow = self.slow();
        self.asm.alu_mem_int(CMP, false, M(RAX, KIND), TYPED_KIND);
        self.asm.jcc(Cc::NE, slow);
        self.asm.mov(R8, RCX);
        self.asm.mov(RCX, VM);
        self.asm.load32(RDX, payload(o));
    }

    /// The next element of an array that is walked by index, after which it
    /// goes on at `end`. Whatever else there may be comes after this.
    fn next_of_array(&mut self, it: Reg, d: Reg, end: Label) {
        let other = self.asm.label();
        self.asm.alu_mem_int(CMP, true, tag(it + 1), 0);
        self.asm.jcc(Cc::NE, other);
        self.asm.alu_mem_int(CMP, true, tag(it), OBJ);
        self.asm.jcc(Cc::NE, other);
        self.asm.load32(RAX, payload(it));
        self.object_at(RAX);
        self.asm.alu_mem_int(CMP, false, M(RAX, KIND), ARRAY_KIND);
        self.asm.jcc(Cc::NE, other);
        self.asm.alu_mem_int(CMP, true, M(RAX, ELEMS - 8), 0);
        self.asm.jcc(Cc::NE, other);
        self.asm.load_f64(1, payload(it + 2));
        self.asm.to_int(RCX, 1);
        self.asm.alu_mem(CMP, true, RCX, M(RAX, ELEMS + self.vec.len));
        self.asm.jcc(Cc::AE, other);
        self.place(RCX, M(RAX, ELEMS));
        self.asm.load(RDX, M(RCX, 0));
        self.asm.test(true, RDX, RDX);
        self.asm.jcc(Cc::E, other);
        self.asm.load(R8, M(RCX, 8));
        self.asm.store(tag(d), RDX);
        self.asm.store(payload(d), R8);
        self.load_const(0, 1.0);
        self.asm.sse(0x58, 0, 1);
        self.asm.store_f64(payload(it + 2), 0);
        self.asm.jmp(end);
        self.asm.bind(other);
    }

    // ---- instructions --------------------------------------------------

    fn op(&mut self, vm: &mut Vm, pc: usize, op: &Op) {
        match *op {
            Op::New { .. } | Op::Super { .. } => self.help(pc, CALL()),
            Op::Call { d, f, n } => self.call_op(pc, d, f, n),
            Op::Return { s } => self.return_op(vm.stack.0.as_ptr() as usize, s),
            Op::Move { d, s } => {
                if self.known.has(s) {
                    let x = self.num(s, 0);
                    self.set_num(d, x);
                } else {
                    self.copy(tag(d), tag(s));
                }
            }
            Op::Undef { d } => self.asm.store_int(tag(d), UNDEFINED),
            Op::Null { d } => self.asm.store_int(tag(d), NULL),
            Op::Empty { d } => self.asm.store_int(tag(d), 0),
            Op::Bool { d, v } => {
                self.asm.store_int(tag(d), BOOL);
                self.asm.store_int(payload(d), v as i32);
            }
            Op::Int { d, v } => self.constant(d, v as f64),
            Op::Num { d, i } => self.constant(d, self.code.nums[i as usize]),
            Op::Str { d, a } => match vm.atom_value(a) {
                Value::Str(s) => {
                    self.asm.store_int(tag(d), STR);
                    self.asm.int32(RAX, s.0);
                    self.asm.store(payload(d), RAX);
                }
                _ => {
                    let slow = self.slow();
                    self.asm.jmp(slow);
                }
            },
            Op::This { d } => self.copy(tag(d), M(REGS, -16)),
            Op::Callee { d } => self.copy(tag(d), M(REGS, -32)),
            Op::CheckInit { s, .. } => {
                if !self.known.has(s) {
                    let slow = self.slow();
                    self.asm.alu_mem_int(CMP, true, tag(s), 0);
                    self.asm.jcc(Cc::E, slow);
                }
            }
            Op::GetEnv { d, depth, i } => {
                let m = self.variable(depth, i, false);
                self.copy(tag(d), m);
            }
            Op::GetEnvChecked { d, depth, i, .. } => {
                let m = self.variable(depth, i, false);
                self.copy_full(d, m);
            }
            Op::SetEnv { s, depth, i } => {
                let m = self.variable(depth, i, true);
                self.copy(m, tag(s));
            }
            Op::GetGlobal { d, c, .. } | Op::GetGlobalOr { d, c, .. } => self.global(d, c),

            Op::Add { d, a, b } => self.arith(0x58, d, a, b),
            Op::AddAny { d, a, b } => {
                let slow = self.slow();
                for r in [a, b] {
                    if !self.known.has(r) {
                        self.asm.alu_mem_int(CMP, true, tag(r), NUM);
                        self.asm.jcc(Cc::NE, slow);
                    }
                }
                self.asm.load_f64(0, payload(a));
                self.asm.load_f64(1, payload(b));
                self.asm.sse(0x58, 0, 1);
                self.asm.store_int(tag(d), NUM);
                self.asm.store_f64(payload(d), 0);
            }
            Op::Sub { d, a, b } => self.arith(0x5c, d, a, b),
            Op::Mul { d, a, b } => self.arith(0x59, d, a, b),
            Op::Div { d, a, b } => self.arith(0x5e, d, a, b),
            Op::Mod { d, a, b } => self.remainder(d, a, b),
            Op::Shl { d, a, b } => self.bits(d, a, b, |c| c.shift(LEFT, RAX)),
            Op::Shr { d, a, b } => self.bits(d, a, b, |c| c.shift(SIGNED, RAX)),
            Op::UShr { d, a, b } => {
                self.int(a, RAX);
                self.int(b, RCX);
                self.asm.shift(RIGHT, RAX);
                // A shift by nothing leaves the upper half as it was.
                self.asm.mov32(RAX, RAX);
                self.asm.from_int(true, 0, RAX);
                self.set_num(d, 0);
            }
            Op::And { d, a, b } => self.bits(d, a, b, |c| c.alu(AND, false, RAX, RCX)),
            Op::Or { d, a, b } => self.bits(d, a, b, |c| c.alu(OR, false, RAX, RCX)),
            Op::Xor { d, a, b } => self.bits(d, a, b, |c| c.alu(XOR, false, RAX, RCX)),
            Op::BitNot { d, s } => {
                self.int(s, RAX);
                self.asm.alu_int(XOR, false, RAX, -1);
                self.asm.from_int(false, 0, RAX);
                self.set_num(d, 0);
            }
            Op::Lt { d, a, b } => self.compare_set(0, d, a, b),
            Op::Le { d, a, b } => self.compare_set(1, d, a, b),
            Op::Gt { d, a, b } => self.compare_set(2, d, a, b),
            Op::Ge { d, a, b } => self.compare_set(3, d, a, b),
            Op::StrictEq { d, a, b } => self.choose(d, false, |g, yes, no| g.same(a, b, yes, no)),
            Op::StrictNe { d, a, b } => self.choose(d, true, |g, yes, no| g.same(a, b, yes, no)),
            Op::Eq { d, a, b } | Op::Ne { d, a, b } => {
                let flip = matches!(op, Op::Ne { .. });
                if self.known.has(a) && self.known.has(b) {
                    return self.choose(d, flip, |g, yes, no| g.same(a, b, yes, no));
                }
                let slow = self.slow();
                self.compare_values(a, b, loosely_equal as *const () as usize);
                self.asm.alu_int(CMP, false, RAX, 2);
                self.asm.jcc(Cc::E, slow);
                if flip {
                    self.asm.alu_int(XOR, false, RAX, 1);
                }
                self.set_bool(d, RAX);
            }
            Op::AddInt { d, a, v } => self.plus(d, a, v as f64),
            Op::Inc { d, s } => self.plus(d, s, 1.0),
            Op::Dec { d, s } => self.plus(d, s, -1.0),
            Op::Plus { d, s } if !self.known.has(s) => {
                let slow = self.slow();
                self.asm.alu_mem_int(CMP, true, tag(s), NUM);
                self.asm.jcc(Cc::NE, slow);
                self.asm.load_f64(0, payload(s));
                self.set_num(d, 0);
            }
            Op::ToNumeric { d, s } | Op::Plus { d, s } => {
                let x = self.num(s, 0);
                self.set_num(d, x);
            }
            Op::Neg { d, s } => {
                let x = self.num(s, 1);
                self.load_const(0, -0.0);
                self.asm.xorps(0, x);
                self.set_num(d, 0);
            }
            Op::TypeIs { d, s, t, not } => self.choose(d, not, |g, yes, no| g.type_is(s, t, yes, no)),
            Op::Not { d, s } => self.choose(d, true, |g, yes, no| g.truth(s, yes, no)),

            Op::Jump { to } => self.asm.jmp(self.places[to as usize]),
            Op::Loop { to } => {
                // The interpreter sees to scripts that take long, and to
                // collecting garbage.
                let slow = self.slow();
                let ticks = M(VM, offset_of!(Vm, ticks) as i32);
                self.asm.load(RCX, ALLOCATED);
                self.asm.alu_mem(CMP, true, RCX, THRESHOLD);
                self.asm.jcc(Cc::A, slow);
                self.asm.load32(RAX, ticks);
                self.asm.alu_int(MINUS, false, RAX, 1);
                self.asm.jcc(Cc::E, slow);
                self.asm.store32(ticks, RAX);
                self.asm.jmp(self.places[to as usize]);
            }
            Op::JTrue { s, to } => self.branch(to, true, |g, yes, no| g.truth(s, yes, no)),
            Op::JFalse { s, to } => self.branch(to, false, |g, yes, no| g.truth(s, yes, no)),
            Op::JNullish { s, to } | Op::JNotNullish { s, to } => {
                let cc = if matches!(op, Op::JNullish { .. }) { Cc::BE } else { Cc::A };
                self.asm.load(RAX, tag(s));
                self.asm.alu_int(MINUS, false, RAX, UNDEFINED);
                self.asm.alu_int(CMP, false, RAX, NULL - UNDEFINED);
                self.asm.jcc(cc, self.places[to as usize]);
            }
            Op::JUndef { s, to } | Op::JNotUndef { s, to } => {
                let cc = if matches!(op, Op::JUndef { .. }) { Cc::E } else { Cc::NE };
                self.asm.alu_mem_int(CMP, true, tag(s), UNDEFINED);
                self.asm.jcc(cc, self.places[to as usize]);
            }
            Op::JNotInt { s, v, to } => {
                let to = self.places[to as usize];
                self.asm.alu_mem_int(CMP, true, tag(s), NUM);
                self.asm.jcc(Cc::NE, to);
                self.load_const(0, v as f64);
                self.asm.load_f64(1, payload(s));
                self.asm.ucomisd(0, 1);
                self.asm.jcc(Cc::NE, to);
                self.asm.jcc(Cc::P, to);
            }
            Op::JLt { a, b, to } => self.compare_jump(0, a, b, to, true),
            Op::JNotLt { a, b, to } => self.compare_jump(0, a, b, to, false),
            Op::JLe { a, b, to } => self.compare_jump(1, a, b, to, true),
            Op::JNotLe { a, b, to } => self.compare_jump(1, a, b, to, false),
            Op::JGt { a, b, to } => self.compare_jump(2, a, b, to, true),
            Op::JNotGt { a, b, to } => self.compare_jump(2, a, b, to, false),
            Op::JGe { a, b, to } => self.compare_jump(3, a, b, to, true),
            Op::JNotGe { a, b, to } => self.compare_jump(3, a, b, to, false),
            Op::JStrictEq { a, b, to } => self.branch(to, true, |g, yes, no| g.same(a, b, yes, no)),
            Op::JStrictNe { a, b, to } => self.branch(to, false, |g, yes, no| g.same(a, b, yes, no)),

            Op::GetProp { d, o, c, name } => self.get_prop(d, o, c, name == a::LENGTH),
            Op::SetProp { o, s, c, .. } => self.set_prop(o, s, c),
            Op::InitProp { o, s, c, .. } => {
                let slow = self.slow();
                self.object(o);
                self.asm.load32(RCX, M(RAX, SHAPE));
                self.asm.alu_mem(CMP, false, RCX, cache(c, C_SHAPE));
                self.asm.jcc(Cc::NE, slow);
                self.fresh(M(RAX, OLD));
                self.add_slot(c, s);
            }
            Op::GetElem { d, o, k } => {
                let slow = self.slow();
                let end = self.asm.label();
                let typed = self.element(o, k, false);
                self.copy_full(d, M(RDX, 0));
                self.asm.jmp(end);
                self.asm.bind(typed);
                self.typed(o);
                self.asm.lea(R9, LOCAL);
                self.call(typed_load as *const () as usize);
                self.asm.test(false, RAX, RAX);
                self.asm.jcc(Cc::E, slow);
                self.asm.load_f64(0, LOCAL);
                self.asm.store_int(tag(d), NUM);
                self.asm.store_f64(payload(d), 0);
                self.asm.bind(end);
            }
            Op::SetElem { o, k, s } => {
                let slow = self.slow();
                let end = self.asm.label();
                let typed = self.element(o, k, true);
                self.asm.alu_mem_int(CMP, true, M(RDX, 0), 0);
                self.asm.jcc(Cc::E, slow);
                self.copy(M(RDX, 0), tag(s));
                self.asm.jmp(end);
                self.asm.bind(typed);
                self.asm.alu_mem_int(CMP, true, tag(s), NUM);
                self.asm.jcc(Cc::NE, slow);
                self.typed(o);
                self.asm.load_f64(3, payload(s));
                self.call(typed_store as *const () as usize);
                self.asm.test(false, RAX, RAX);
                self.asm.jcc(Cc::E, slow);
                self.asm.bind(end);
            }
            Op::IterNext { to, .. } | Op::ForInNext { to, .. } | Op::JumpAny { to } => {
                let end = self.asm.label();
                if let Op::IterNext { it, d, .. } = *op {
                    self.next_of_array(it, d, end);
                }
                self.asm.load(RAX, ENTRY);
                let taken = offset_of!(Entry, taken) as i32;
                self.asm.store8(M(RAX, taken), 0);
                self.help(pc, STEP());
                self.asm.load8(RAX, M(RCX, taken));
                self.asm.test(false, RAX, RAX);
                self.asm.jcc(Cc::NE, self.places[to as usize]);
                self.asm.bind(end);
            }
            _ if self.steps => self.help(pc, STEP()),
            _ => {
                let slow = self.slow();
                self.asm.jmp(slow);
            }
        }
    }
}
