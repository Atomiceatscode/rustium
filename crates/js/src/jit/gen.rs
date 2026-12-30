//! Turns bytecode into machine code.
//!
//! While it runs, `rbx` points to the registers of the frame, `r12` to the
//! `Vm`, `r13` to the environment, `r14` to all objects, `r15` to the caches
//! and `rbp` to all environments. `xmm6` and up hold numbers; the registers
//! below are free to use.

use super::asm::*;
use super::calls::{self, has_step};
use super::flow::{self, Set};
use super::inline::{Plan, Script};
use super::Entry;
use crate::atoms as a;
use crate::code::*;
use crate::heap::*;
use crate::interp::{ADD, LEXICAL, OWN};
use crate::ast::FuncKind;
use crate::vm::{Frame, Vm, MAX_FRAMES, STACK};
use std::collections::HashMap;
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
/// Where the environment is while a call is done in place.
const OUTER: M = M(RSP, 32);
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
    /// Where other machine code can call the function, and use it with `new`.
    pub quick: Option<usize>,
    pub make: Option<usize>,
}

/// What is known of the integer that a register of the frame holds.
#[derive(Clone, Copy)]
struct Int {
    r: Reg,
    /// Where it is. With `whole` this has 64 bits, otherwise only the lower 32
    /// count, which are those that operations on bits take.
    at: R,
    /// Whether the number is this integer (or -0 for 0), and its bounds.
    whole: bool,
    /// It could be something else if the interpreter made the number, as the
    /// function that was to be called may have been another one.
    unsure: bool,
    low: i64,
    high: i64,
}
/// Stands for no register, as all is known.
const NOWHERE: R = 0xff;
/// The registers for integers. Rust's functions leave the last two alone.
const INTS: [R; 4] = [R10, R11, RSI, RDI];
const MOST: i64 = 1 << 53;
const I32: (i64, i64) = (i32::MIN as i64, i32::MAX as i64);

impl Int {
    fn fixed(r: Reg, v: i64) -> Int {
        Int { r, at: NOWHERE, whole: true, unsure: false, low: v, high: v }
    }
    /// The number if it is always the same.
    fn value(&self) -> Option<i64> {
        (self.at == NOWHERE).then_some(self.low)
    }
    /// The bounds of the lower 32 bits as a signed integer.
    fn bounds(&self) -> (i64, i64) {
        match self.value() {
            Some(v) => (v as i32 as i64, v as i32 as i64),
            None if self.whole && self.low >= I32.0 && self.high <= I32.1 => (self.low, self.high),
            None => I32,
        }
    }
}

/// A number that may not fit 64 bits: from where to where, and the registers
/// that it is in and goes to.
struct Wide {
    from: Label,
    back: Label,
    x: X,
    to: R,
}

/// Where the parts of what typed arrays need are.
#[derive(Clone, Copy)]
struct Bytes {
    /// The tag and the value of an `Option<usize>`.
    some: i32,
    value: i32,
    /// The parts of an `Option<Vec<u8>>`.
    vec: VecParts,
}
const BUFFER_KIND: i32 = 31;

fn bytes_parts() -> Option<Bytes> {
    static PARTS: std::sync::OnceLock<Option<Bytes>> = std::sync::OnceLock::new();
    *PARTS.get_or_init(|| {
        let some = [Some(9usize), Some(9)];
        let mut v: Vec<u8> = Vec::with_capacity(77);
        v.extend([0; 5]);
        let (ptr, cap) = (v.as_ptr() as usize, v.capacity());
        let v = Some(v);
        let kind = Kind::Buffer(Box::new(Buffer::new(Vec::new(), None)));
        let Kind::Buffer(b) = &kind else { return None };
        let b = &raw const **b as usize;
        if size_of::<Option<usize>>() != 16 || size_of::<Option<Vec<u8>>>() != 24 {
            return None;
        }
        // SAFETY: all of these are words without padding, as far as they are
        // looked at.
        unsafe {
            let some: [usize; 4] = std::mem::transmute(some);
            let at = some.iter().position(|&w| w == 9)?;
            let words: [usize; 3] = std::ptr::read((&raw const v).cast());
            let find = |x: usize| words.iter().position(|&w| w == x).map(|i| i as i32 * 8);
            let vec = VecParts { ptr: find(ptr)?, cap: find(cap)?, len: find(5)? };
            let none: Option<Vec<u8>> = None;
            let empty = std::ptr::read((&raw const none).cast::<u8>().add(vec.cap as usize).cast::<isize>());
            let k = (&raw const kind).cast::<u8>();
            let fits = at < 2 && some[1 - at] as u32 == 1 && empty < 0 && k.cast::<i32>().read() == BUFFER_KIND && k.add(8).cast::<usize>().read() == b;
            fits.then_some(Bytes { some: 8 - at as i32 * 8, value: at as i32 * 8, vec })
        }
    })
}

extern "win64" fn to_int32(v: f64) -> i32 {
    crate::number::to_int32(v)
}

struct Gen<'a> {
    ops: &'a [Op],
    /// Where to go if a call can't be done in place, while that is written,
    /// and all of these.
    refuse: Option<Label>,
    refused: Vec<(Label, usize)>,
    /// Where numbers are not as they should be, and the instruction to go on
    /// with in the interpreter.
    unfit: Vec<(Label, usize)>,
    plans: &'a HashMap<usize, Plan>,
    /// Whether anything known for the current instruction is unsure.
    unsure: bool,
    /// See `flow::small`, for the current instruction, and `flow::joins`.
    small: Set,
    joins: Vec<bool>,
    /// The integers at hand, the ones used last at the end.
    ints: Vec<Int>,
    /// The one that the current instruction writes.
    result: Option<Int>,
    wides: Vec<Wide>,
    bytes: Bytes,
    /// Code that several instructions use: `to_int32`, and loading and storing
    /// elements of typed arrays.
    parts: [Option<Label>; 3],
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
        Quick { .. } | TypeIs { .. } | ToNumeric { .. } | Neg { .. } | Plus { .. } | Not { .. } => true,
        Jump { .. } | Loop { .. } | JTrue { .. } | JFalse { .. } | JNullish { .. } | JNotNullish { .. } => true,
        JUndef { .. } | JNotUndef { .. } | JNotInt { .. } | JStrictEq { .. } | JStrictNe { .. } => true,
        JLt { .. } | JNotLt { .. } | JLe { .. } | JNotLe { .. } | JGt { .. } | JNotGt { .. } | JGe { .. } | JNotGe { .. } => true,
        GetGlobal { c, .. } | GetGlobalOr { c, .. } | GetProp { c, .. } | SetProp { c, .. } | InitProp { c, .. } => *c != NO_CACHE,
        Call { .. } | New { .. } | Super { .. } | Return { .. } => true,
        _ => has_step(op),
    }
}

/// Whether a function can be used with `new`, if it is no generator or such.
fn constructs(code: &Code) -> bool {
    matches!(code.kind, FuncKind::Normal | FuncKind::Constructor | FuncKind::DerivedConstructor)
}
/// Added to the register for the result, for `called`.
const MAKES: u64 = 1 << 16;

/// The machine code of a function.
/// `ops` are the instructions of `code`, some in the way they should be done.
pub fn generate(vm: &mut Vm, code: &Code, ops: &[Op], plans: &HashMap<usize, Plan>) -> Option<Output> {
    if !as_expected() {
        return None;
    }
    let known = flow::numbers(ops);
    let small = flow::small(ops);
    let joins = flow::joins(ops);
    let homes = flow::homes(ops, &known, 16 - HOMES as usize);
    let mut asm = Asm::default();
    // Nothing starts at 0, which stands for no code.
    asm.code.push(0xcc);
    let places = ops.iter().map(|_| asm.label()).collect();
    let (leave, handoff) = (asm.label(), asm.label());
    let known_now = Set::default();
    let vec = vec_parts()?;
    let bytes = bytes_parts()?;
    let mut held: Vec<Vec<Int>> = Vec::with_capacity(ops.len());
    let (ints, result, wides, parts) = (Vec::new(), None, Vec::new(), [None; 3]);
    let mut g = Gen { ops, refuse: None, refused: Vec::new(), unfit: Vec::new(), plans, unsure: false, small: known_now, joins, ints, result, wides, bytes, parts, asm, code, places, homes, known: known_now, leave, slow: None, other: None, steps: false, after: known_now, handoff, vec };

    let (mut left, mut others) = (Vec::new(), Vec::new());
    // Where the interpreter may come from elsewhere, or from the one before.
    let mut entered = vec![false; ops.len() + 1];
    entered[0] = true;
    for (pc, op) in ops.iter().enumerate() {
        g.known = known[pc];
        g.small = small[pc];
        g.unsure = false;
        if g.joins[pc] {
            g.ints.clear();
        }
        held.push(g.ints.clone());
        g.asm.bind(g.places[pc]);
        let calls = matches!(op, Op::Call { .. } | Op::CallSpread { .. } | Op::New { .. } | Op::Super { .. } | Op::Return { .. });
        g.steps = has_step(op) || calls;
        g.after = known.get(pc + 1).copied().unwrap_or_default();
        if calls {
            g.ints.clear();
        }
        if is_native(op) {
            g.op(vm, pc, op);
        } else {
            let l = g.slow();
            g.asm.jmp(l);
        }
        let next = g.after;
        flow::forget(op, |r| g.ints.retain(|i| i.r != r));
        g.ints.extend(g.result.take());
        g.ints.retain(|i| next.has(i.r));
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
        if g.steps || matches!(op, Op::Quick { .. } | Op::Call { .. } | Op::CallSpread { .. } | Op::New { .. } | Op::Super { .. }) {
            entered[pc + 1] = true;
        }
        others.extend(g.other.take().map(|l| (pc, l, if calls { CALL() } else { calls::step_of(&code.ops[pc]) })));
    }
    for (pc, l, f) in others {
        g.asm.bind(l);
        g.help(pc, f);
        // The number is only in memory now.
        if let Op::Plus { d, .. } = ops[pc] {
            if let Some(h) = g.home(d) {
                g.asm.load_f64(h, payload(d));
            }
        }
        if flow::target(&ops[pc]).1 {
            if let Some(ints) = held.get(pc + 1) {
                g.regain(ints, pc + 1);
            }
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
        let back = pc > 0 && matches!(ops[pc - 1], Op::Call { .. } | Op::CallSpread { .. } | Op::New { .. } | Op::Super { .. });
        if run[pc] >= if back || pc == 0 { 1 } else { 3 } && entered[pc] {
            entries[pc] = g.asm.code.len() as u32;
            inside = g.enter(pc, &known[pc], &held[pc]);
        }
    }
    let simple = code.rest.is_none() && code.arguments.is_none() && !code.is_async && !code.is_generator;
    let normal = !matches!(code.kind, FuncKind::Constructor | FuncKind::DerivedConstructor);
    let called = (simple && code.nregs < 200).then(|| {
        let at = g.asm.code.len();
        g.called(vm.stack.0.as_ptr() as usize);
        at
    });
    let (quick, make) = (called.filter(|_| normal), called.filter(|_| constructs(code)));
    g.shared();
    g.asm.finish();
    Some(Output { bytes: g.asm.code, entries, inside, quick, make })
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
        if let Some(l) = self.refuse {
            return l;
        }
        if !self.steps {
            return self.exit();
        }
        let asm = &mut self.asm;
        *self.other.get_or_insert_with(|| asm.label())
    }
    /// Leaves it to the interpreter. This has to be so if what is known after
    /// it depends on taking the fast way.
    fn exit(&mut self) -> Label {
        if let Some(l) = self.refuse {
            return l;
        }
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
    fn enter(&mut self, pc: usize, known: &Set, ints: &[Int]) -> usize {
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
        self.regain(ints, pc);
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
        self.ints.retain(|i| !matches!(i.at, R10 | R11));
    }

    // ---- integers ------------------------------------------------------

    /// Puts integers where they are expected to be.
    fn regain(&mut self, ints: &[Int], pc: usize) {
        let mut done = 0u16;
        for i in ints {
            if i.at != NOWHERE && done >> i.at & 1 == 0 {
                done |= 1 << i.at;
                self.asm.load_f64(1, payload(i.r));
                self.convert(1, i.at, i.whole && !i.unsure);
                if i.whole && i.unsure {
                    let unfit = self.asm.label();
                    self.unfit.push((unfit, pc));
                    self.asm.from_int(true, 0, i.at);
                    self.asm.ucomisd(0, 1);
                    self.asm.jcc(Cc::NE, unfit);
                    self.asm.jcc(Cc::P, unfit);
                    self.asm.mov(RAX, i.at);
                    self.asm.int64(RCX, i.low as u64);
                    self.asm.alu(MINUS, true, RAX, RCX);
                    self.asm.int64(RCX, (i.high - i.low) as u64);
                    self.asm.alu(CMP, true, RAX, RCX);
                    self.asm.jcc(Cc::A, unfit);
                    if i.low >= 0 {
                        // Not even -0.
                        self.asm.bits_to(RAX, 1);
                        self.asm.test(true, RAX, RAX);
                        self.asm.jcc(Cc::S, unfit);
                    }
                }
            }
        }
    }
    fn convert(&mut self, x: X, to: R, whole: bool) {
        self.asm.to_int(to, x);
        if !whole {
            // The one that stands for all that do not fit is the least.
            let (from, back) = (self.asm.label(), self.asm.label());
            self.asm.alu_int(CMP, true, to, 1);
            self.asm.jcc(Cc::O, from);
            self.asm.bind(back);
            self.wides.push(Wide { from, back, x, to });
        }
    }
    /// A register for an integer, but not the one used last.
    fn room(&mut self) -> R {
        if let Some(&at) = INTS.iter().find(|&&at| self.ints.iter().all(|i| i.at != at)) {
            return at;
        }
        let held = || self.ints.iter().filter(|i| i.at != NOWHERE);
        let last = held().last().map_or(NOWHERE, |i| i.at);
        let at = held().find(|i| i.at != last).map_or(R10, |i| i.at);
        self.ints.retain(|i| i.at != at);
        at
    }
    fn held(&mut self, r: Reg) -> Option<Int> {
        let i = self.ints.iter().position(|i| i.r == r)?;
        let int = self.ints.remove(i);
        self.unsure |= int.unsure;
        self.ints.push(int);
        Some(int)
    }
    /// The integer in a register that has to be a number.
    fn int(&mut self, r: Reg) -> Int {
        if let Some(i) = self.held(r) {
            return i;
        }
        let x = self.num(r, 1);
        let (at, whole) = (self.room(), self.small.has(r));
        self.convert(x, at, whole);
        let int = Int { r, at, whole, unsure: false, low: I32.0, high: I32.1 };
        self.ints.push(int);
        int
    }
    /// The integer in a register if there is nothing to check for that.
    fn whole(&mut self, r: Reg) -> Option<Int> {
        if self.known.has(r) && self.small.has(r) {
            return Some(self.int(r));
        }
        self.held(r).filter(|i| i.whole)
    }
    fn put(&mut self, to: R, i: Int) {
        match i.value() {
            Some(v) => self.asm.int64(to, v as u64),
            None => self.asm.mov(to, i.at),
        }
    }
    /// Says that `d` is the integer in `rax`.
    fn made(&mut self, d: Reg, (low, high): (i64, i64)) {
        let at = self.room();
        self.asm.mov(at, RAX);
        self.result = Some(Int { r: d, at, whole: true, unsure: self.unsure, low, high });
    }
    /// Keeps the result of arithmetic with integers, too, if that is of use.
    fn track(&mut self, op: u8, d: Reg, a: Reg, b: Result<Reg, i64>, pc: usize) {
        if !flow::wanted(self.ops, &self.joins, pc, d, 3) {
            return;
        }
        let Some(x) = self.whole(a) else { return };
        let y = match b {
            Ok(b) => match self.whole(b) {
                Some(y) => y,
                None => return,
            },
            Err(v) => Int::fixed(0, v),
        };
        let all = [(x.low, y.low), (x.low, y.high), (x.high, y.low), (x.high, y.high)].map(|(x, y)| match op {
            0x58 => x as i128 + y as i128,
            0x5c => x as i128 - y as i128,
            _ => x as i128 * y as i128,
        });
        let (low, high) = (all.into_iter().min().unwrap_or(0), all.into_iter().max().unwrap_or(0));
        if low < -MOST as i128 || high > MOST as i128 {
            return;
        }
        let (low, high) = (low as i64, high as i64);
        if low == high {
            if low == 0 && op == 0x59 || self.unsure {
                return;
            }
            self.result = Some(Int::fixed(d, low));
            return;
        }
        self.put(RAX, x);
        self.put(RCX, y);
        match op {
            0x58 => self.asm.alu(PLUS, true, RAX, RCX),
            0x5c => self.asm.alu(MINUS, true, RAX, RCX),
            _ => self.asm.mul(RAX, RCX),
        }
        self.made(d, (low, high));
    }

    /// Writes the code that instructions share.
    fn shared(&mut self) {
        for (l, pc) in std::mem::take(&mut self.unfit) {
            self.asm.bind(l);
            self.asm.int32(RAX, pc as u32);
            self.asm.jmp(self.leave);
        }
        for (l, pc) in std::mem::take(&mut self.refused) {
            self.asm.bind(l);
            self.asm.load(RCX, ENTRY);
            self.asm.int32(RDX, pc as u32);
            self.call(calls::refuse as *const () as usize);
            self.asm.int32(RAX, pc as u32);
            self.asm.jmp(self.leave);
        }
        for w in std::mem::take(&mut self.wides) {
            let part = self.part(0);
            self.asm.bind(w.from);
            self.asm.store_f64(LOCAL, w.x);
            self.asm.call(part);
            self.asm.signed32(w.to, RAX);
            self.asm.load_f64(w.x, LOCAL);
            self.asm.jmp(w.back);
        }
        if let Some(l) = self.parts[0] {
            self.asm.bind(l);
            self.asm.alu_int(MINUS, true, RSP, 88);
            let saved = [RCX, RDX, R8, R9, R10, R11];
            for (i, r) in saved.into_iter().enumerate() {
                self.asm.store(M(RSP, 32 + i as i32 * 8), r);
            }
            self.asm.load_f64(0, M(RSP, LOCAL.1 + 96));
            self.call(to_int32 as *const () as usize);
            for (i, r) in saved.into_iter().enumerate() {
                self.asm.load(r, M(RSP, 32 + i as i32 * 8));
            }
            self.asm.alu_int(PLUS, true, RSP, 88);
            self.asm.ret();
        }
        for write in [false, true] {
            if let Some(l) = self.parts[1 + write as usize] {
                self.asm.bind(l);
                self.typed_part(write);
            }
        }
    }
    fn part(&mut self, i: usize) -> Label {
        let asm = &mut self.asm;
        *self.parts[i].get_or_insert_with(|| asm.label())
    }

    /// Loads the element `rcx` of the typed array at `rax`, whose number is in
    /// `rdx`, to `xmm0`, or stores `xmm3` there. Gives whether it did in `eax`.
    fn typed_part(&mut self, write: bool) {
        use crate::heap::ElemType::*;
        let fail = self.asm.label();
        let (b, at) = (self.bytes, |x: usize| x as i32);
        self.asm.mov(R8, RCX);
        self.asm.load(R9, M(RAX, KIND + 8));
        let len = at(offset_of!(TypedArray, len));
        self.asm.alu_mem_int(CMP, false, M(R9, len + b.some), 1);
        self.asm.jcc(Cc::NE, fail);
        self.asm.alu_mem(CMP, true, R8, M(R9, len + b.value));
        self.asm.jcc(Cc::AE, fail);
        self.asm.load32(RAX, M(R9, at(offset_of!(TypedArray, buffer))));
        self.object_at(RAX);
        self.asm.alu_mem_int(CMP, false, M(RAX, KIND), BUFFER_KIND);
        self.asm.jcc(Cc::NE, fail);
        self.asm.load(RAX, M(RAX, KIND + 8));
        self.asm.alu_mem_int(CMP, false, M(RAX, at(offset_of!(Buffer, max)) + b.some), 0);
        self.asm.jcc(Cc::NE, fail);
        if write {
            self.asm.is_zero8(M(RAX, at(offset_of!(Buffer, fixed))));
            self.asm.jcc(Cc::NE, fail);
        }
        let data = at(offset_of!(Buffer, data));
        // A detached one has no capacity that a vector could have.
        self.asm.alu_mem_int(CMP, true, M(RAX, data + b.vec.cap), 0);
        self.asm.jcc(Cc::S, fail);
        let types = [U8, F32, I32, U16, F64, U32, I16, I8, U8Clamped];
        let types = if write { &types[..8] } else { &types[..] };
        self.asm.load8(RCX, M(R9, at(offset_of!(TypedArray, ty))));
        let places: Vec<Label> = types.iter().map(|_| self.asm.label()).collect();
        for (&ty, &l) in types.iter().zip(&places) {
            self.asm.alu_int(CMP, false, RCX, ty as i32);
            self.asm.jcc(Cc::E, l);
        }
        self.asm.jmp(fail);
        for (&ty, l) in types.iter().zip(places) {
            self.asm.bind(l);
            let size = ty.size() as i32;
            if size > 1 {
                self.asm.shift_int(LEFT, true, R8, size.trailing_zeros() as u8);
            }
            self.asm.alu_mem(PLUS, true, R8, M(R9, at(offset_of!(TypedArray, offset))));
            self.asm.lea(RCX, M(R8, size));
            self.asm.alu_mem(CMP, true, RCX, M(RAX, data + b.vec.len));
            self.asm.jcc(Cc::A, fail);
            self.asm.alu_mem(PLUS, true, R8, M(RAX, data + b.vec.ptr));
            let m = M(R8, 0);
            if write {
                if !matches!(ty, F32 | F64) {
                    self.asm.to_int(R9, 3);
                    self.asm.alu_int(CMP, true, R9, 1);
                    self.asm.jcc(Cc::O, fail);
                }
                match ty {
                    F64 => self.asm.store_f64(m, 3),
                    F32 => self.asm.store_f32(m, 3),
                    I32 | U32 => self.asm.store32(m, R9),
                    I16 | U16 => self.asm.store16(m, R9),
                    _ => self.asm.store_low8(m, R9),
                }
            } else {
                match ty {
                    F64 => self.asm.load_f64(0, m),
                    F32 => self.asm.load_f32(0, m),
                    I32 | U32 => self.asm.load32(RCX, m),
                    I16 => self.asm.load_signed16(RCX, m),
                    U16 => self.asm.load16(RCX, m),
                    I8 => self.asm.load_signed8(RCX, m),
                    _ => self.asm.load8(RCX, m),
                }
                if !matches!(ty, F32 | F64) {
                    self.asm.from_int(ty == U32, 0, RCX);
                }
            }
            self.asm.int32(RAX, 1);
            self.asm.ret();
        }
        // All else takes longer. The arguments are in `rdx`, and in memory.
        self.asm.bind(fail);
        self.asm.alu_int(MINUS, true, RSP, 56);
        self.asm.store(M(RSP, 40), R10);
        self.asm.store(M(RSP, 48), R11);
        self.asm.mov(RCX, VM);
        self.asm.load(R8, M(RSP, LOCAL.1 + 64));
        if !write {
            self.asm.lea(R9, M(RSP, 32));
        }
        self.call(if write { typed_store as *const () as usize } else { typed_load as *const () as usize });
        if !write {
            self.asm.load_f64(0, M(RSP, 32));
        }
        self.asm.load(R10, M(RSP, 40));
        self.asm.load(R11, M(RSP, 48));
        self.asm.alu_int(PLUS, true, RSP, 56);
        self.asm.ret();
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
    fn plus(&mut self, pc: usize, d: Reg, s: Reg, by: i64) {
        self.track(0x58, d, s, Err(by), pc);
        let x = self.num(s, 1);
        self.load_const(0, by as f64);
        self.asm.sse(0x58, 0, x);
        self.set_num(d, 0);
    }
    fn arith(&mut self, pc: usize, op: u8, d: Reg, a: Reg, b: Reg) {
        if op != 0x5e {
            self.track(op, d, a, Ok(b), pc);
        }
        let x = self.num(a, 1);
        let y = self.num(b, 2);
        self.asm.movaps(0, x);
        self.asm.sse(op, 0, y);
        self.set_num(d, 0);
    }
    /// An operation on bits, by its number in `Asm::alu`.
    fn bits(&mut self, op: u8, d: Reg, a: Reg, b: Reg) {
        let (mut x, mut y) = (self.int(a), self.int(b));
        if x.value().is_some() {
            std::mem::swap(&mut x, &mut y);
        }
        let ((l, h), (m, i)) = (x.bounds(), y.bounds());
        let bounds = match op {
            AND if l >= 0 && m >= 0 => (0, h.min(i)),
            AND if l >= 0 => (0, h),
            AND if m >= 0 => (0, i),
            OR | XOR if l >= 0 && m >= 0 => (0, (h.max(i) as u64 + 1).next_power_of_two() as i64 - 1),
            _ => I32,
        };
        self.put(RAX, x);
        match y.value() {
            Some(v) => self.asm.alu_int(op, false, RAX, v as i32),
            None => self.asm.alu(op, false, RAX, y.at),
        }
        self.bits_made(d, bounds);
    }
    /// The result of an operation on bits is in `eax`.
    fn bits_made(&mut self, d: Reg, bounds: (i64, i64)) {
        self.asm.signed32(RAX, RAX);
        self.asm.from_int(false, 0, RAX);
        self.set_num(d, 0);
        self.made(d, bounds);
    }
    fn shift(&mut self, op: u8, d: Reg, a: Reg, b: Reg) {
        let (x, y) = (self.int(a), self.int(b));
        let (l, h) = x.bounds();
        let by = y.value().map(|v| v as u8 & 31);
        self.put(RAX, x);
        match by {
            Some(0) => {}
            Some(by) => self.asm.shift_int(op, false, RAX, by),
            None => {
                self.put(RCX, y);
                self.asm.shift(op, RAX);
            }
        }
        let by = by.map(|by| by as i64);
        if op != RIGHT {
            let bounds = match by {
                Some(by) if op == SIGNED => (l >> by, h >> by),
                Some(by) if l << by >= I32.0 && h << by <= I32.1 => (l << by, h << by),
                _ => I32,
            };
            return self.bits_made(d, bounds);
        }
        // A shift by nothing may leave the upper half as it was.
        self.asm.mov32(RAX, RAX);
        self.asm.from_int(true, 0, RAX);
        self.set_num(d, 0);
        let bounds = match by {
            Some(by) if l >= 0 => (l >> by, h >> by),
            Some(by) => (0, u32::MAX as i64 >> by),
            None => (0, u32::MAX as i64),
        };
        self.made(d, bounds);
    }
    /// The remainder of integers, the first of which is not negative.
    fn remainder(&mut self, d: Reg, a: Reg, b: Reg) {
        if let (Some(i), Some(j)) = (self.whole(a), self.whole(b)) {
            // What is not below 0 is not -0 either.
            if i.low >= 0 && i.high <= u32::MAX as i64 && j.low > 0 && j.high <= u32::MAX as i64 {
                self.put(RAX, i);
                match j.value() {
                    Some(v) if v & (v - 1) == 0 => self.asm.alu_int(AND, false, RAX, (v - 1) as i32),
                    _ => {
                        self.put(RCX, j);
                        self.asm.int32(RDX, 0);
                        self.asm.div32(RCX);
                        self.asm.mov32(RAX, RDX);
                    }
                }
                self.asm.from_int(true, 0, RAX);
                self.set_num(d, 0);
                return self.made(d, (0, i.high.min(j.high - 1)));
            }
        }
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
            let i = self.int(k);
            self.put(RCX, i);
            if !i.whole {
                let x = self.num(k, 1);
                self.asm.from_int(true, 0, RCX);
                self.asm.ucomisd(0, x);
                self.asm.jcc(Cc::NE, slow);
                self.asm.jcc(Cc::P, slow);
            }
            if !i.whole || i.low < 0 || i.high > I32.1 {
                self.asm.mov(RAX, RCX);
                self.asm.shift_int(RIGHT, true, RAX, 31);
                self.asm.jcc(Cc::NE, slow);
            }
            return;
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

    /// Does the work of a call in place.
    fn quick(&mut self, vm: &mut Vm, pc: usize, d: Reg, f: Reg) {
        let refuse = self.asm.label();
        self.refused.push((refuse, pc));
        self.refuse = Some(refuse);
        let plans = self.plans;
        match plans.get(&pc) {
            Some(Plan::Native(to)) => self.native(d, f, *to),
            Some(Plan::Script(s)) => self.script(vm, s, d, f),
            None => self.asm.jmp(refuse),
        }
        if let Some(i) = &mut self.result {
            i.unsure = true;
        }
        // Nothing would check these when coming from the interpreter.
        self.result = self.result.filter(|i| i.at != NOWHERE);
        self.refuse = None;
    }
    /// The object that a call is for, as a pointer in `rax`.
    fn callee(&mut self, f: Reg, kind: i32) {
        let refuse = self.exit();
        self.object(f);
        self.asm.alu_mem_int(CMP, false, M(RAX, KIND), kind);
        self.asm.jcc(Cc::NE, refuse);
        self.asm.load(RAX, M(RAX, KIND + 8));
    }
    /// Calls the function at `to`, which makes a number of numbers.
    fn native(&mut self, d: Reg, f: Reg, to: usize) {
        let refuse = self.exit();
        self.callee(f, NATIVE_KIND);
        self.asm.int64(RCX, to as u64);
        self.asm.alu_mem(CMP, true, RCX, M(RAX, offset_of!(NativeFn, arith) as i32));
        self.asm.jcc(Cc::NE, refuse);
        let (a, b) = (f + 2, f + 3);
        let which = crate::builtins::arith_of(to);
        let how = match which.0 {
            "imul" => {
                let (mut x, mut y) = (self.int(a), self.int(b));
                if x.value().is_some() {
                    std::mem::swap(&mut x, &mut y);
                }
                self.put(RAX, x);
                match y.value() {
                    Some(v) => self.asm.mul_int(RAX, RAX, v as i32),
                    None => self.asm.mul(RAX, y.at),
                }
                return self.bits_made(d, I32);
            }
            "floor" => 1,
            "ceil" => 2,
            "trunc" => 3,
            "sqrt" => {
                let x = self.num(a, 1);
                self.asm.sse(0x51, 0, x);
                return self.set_num(d, 0);
            }
            _ => 0,
        };
        let x = self.num(a, 0);
        if how != 0 {
            self.asm.round(0, x, how);
            return self.set_num(d, 0);
        }
        self.asm.movaps(0, x);
        if which.1 == 2 {
            let y = self.num(b, 1);
            self.asm.movaps(1, y);
        }
        self.call(to);
        self.set_num(d, 0);
    }
    fn script(&mut self, vm: &mut Vm, s: &Script, d: Reg, f: Reg) {
        let refuse = self.exit();
        self.callee(f, CLOSURE_KIND);
        self.asm.load32(RCX, vm_at(offset_of!(Vm, realm)));
        self.asm.alu_mem(CMP, false, RCX, M(RAX, offset_of!(Closure, realm) as i32));
        self.asm.jcc(Cc::NE, refuse);
        self.asm.int64(RCX, Rc::as_ptr(&s.code) as u64 - RC as u64);
        self.asm.alu_mem(CMP, true, RCX, M(RAX, offset_of!(Closure, code) as i32));
        self.asm.jcc(Cc::NE, refuse);
        if s.this {
            self.asm.alu_mem_int(CMP, true, tag(f + 1), OBJ);
            self.asm.jcc(Cc::NE, refuse);
        }
        let cached = s.ops.iter().any(|op| matches!(op, Op::GetProp { .. } | Op::GetGlobal { .. }));
        let scoped = s.ops.iter().any(|op| matches!(op, Op::GetEnv { .. } | Op::GetEnvChecked { .. }));
        if scoped {
            self.asm.store(OUTER, ENV);
            self.asm.load32(ENV, M(RAX, offset_of!(Closure, env) as i32));
            self.asm.mul_int(ENV, ENV, size_of::<Env>() as i32);
            self.asm.alu(PLUS, true, ENV, ENVS);
        }
        if cached {
            self.asm.int64(CACHES, s.code.caches.as_ptr() as u64);
        }
        let none = vec![false; s.ops.len() + 1];
        // SAFETY: the plan keeps the code and its instructions for as long as
        // this takes, and what was there before gets put back.
        let (code, ops) = unsafe { (&*Rc::as_ptr(&s.code), std::slice::from_raw_parts(s.ops.as_ptr(), s.ops.len())) };
        let (code, ops) = (std::mem::replace(&mut self.code, code), std::mem::replace(&mut self.ops, ops));
        let joins = std::mem::replace(&mut self.joins, none);
        for (i, op) in s.ops.iter().enumerate() {
            let after = flow::after(op, self.known);
            self.unsure = false;
            match (*op, s.natives.get(&i)) {
                (Op::Quick { d, f, .. }, Some(&to)) => {
                    self.native(d, f, to);
                }
                _ => self.op(vm, i, op),
            }
            flow::forget(op, |r| self.ints.retain(|i| i.r != r));
            self.ints.extend(self.result.take());
            self.ints.retain(|i| after.has(i.r));
            self.known = after;
            self.small = flow::small_after(op, self.small);
        }
        (self.code, self.ops, self.joins) = (code, ops, joins);
        self.op(vm, 0, &Op::Move { d, s: s.result });
        if cached {
            self.asm.int64(CACHES, self.code.caches.as_ptr() as u64);
        }
        if scoped {
            self.asm.load(ENV, OUTER);
        }
    }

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
        let other = self.asm.label();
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
        self.asm.bind(other);
        self.asm.alu_mem_int(CMP, false, M(RAX, KIND), NATIVE_KIND);
        self.asm.jcc(Cc::NE, slow);
        self.asm.load(RCX, M(RAX, KIND + 8));
        // Many have a short form.
        let long = if matches!(n, 1 | 2) { self.asm.label() } else { slow };
        self.asm.load(RAX, M(RCX, offset_of!(NativeFn, short) as i32));
        self.asm.test(true, RAX, RAX);
        self.asm.jcc(Cc::E, long);
        self.asm.mov(RCX, VM);
        self.asm.lea(RDX, tag(f + 1));
        self.asm.int32(R8, n as u32);
        self.asm.lea(R9, tag(d));
        self.asm.call_reg(RAX);
        self.asm.test(false, RAX, RAX);
        self.asm.jcc(Cc::E, slow);
        if matches!(n, 1 | 2) {
            // Functions like `Math.floor` take numbers and touch nothing.
            self.asm.jmp(back);
            self.asm.bind(long);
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

    /// Makes an object with a constructor that has machine code, too.
    fn new_op(&mut self, pc: usize, d: Reg, f: Reg, n: u16) {
        let slow = self.slow();
        let back = self.asm.label();
        self.asm.load(RCX, ENTRY);
        self.asm.int32(RDX, pc as u32);
        self.call(calls::make as *const () as usize);
        self.asm.test(true, RAX, RAX);
        self.asm.jcc(Cc::E, slow);
        self.asm.mov(R9, RAX);
        self.asm.load(RCX, ENTRY);
        self.asm.load(OBJS, M(RCX, offset_of!(Entry, objs) as i32));
        self.asm.load32(RDI, payload(f));
        self.asm.mov(RAX, RDI);
        self.object_at(RAX);
        self.asm.load(RAX, M(RAX, KIND + 8));
        self.asm.load(R8, M(RAX, offset_of!(Closure, code) as i32));
        self.asm.int32(RCX, n as u32);
        self.asm.lea(RDX, tag(f + 2));
        self.asm.address(RSI, back);
        self.asm.address(R10, slow);
        self.asm.int64(R11, (pc as u64 + 1) | (d as u64 | MAKES) << 32);
        self.asm.jmp_reg(R9);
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
        if constructs(code) {
            let fine = self.asm.label();
            self.asm.alu_int(CMP, false, R11, MAKES as i32);
            self.asm.jcc(Cc::B, fine);
            self.asm.store8(at(offset_of!(Frame, construct)), 1);
            self.asm.store8(at(offset_of!(Frame, plain)), 0);
            self.asm.load(R10, ENTRY);
            self.asm.load(RSI, M(R10, offset_of!(Entry, value) as i32));
            self.asm.load(RDI, M(R10, offset_of!(Entry, value) as i32 + 8));
            self.asm.store(at(offset_of!(Frame, new_target)), RSI);
            self.asm.store(at(offset_of!(Frame, new_target) + 8), RDI);
            self.asm.bind(fine);
        }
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
        if constructs(self.code) {
            // `new` gives the new object unless this is one.
            let fine = self.asm.label();
            self.asm.is_zero8(last(offset_of!(Frame, construct)));
            self.asm.jcc(Cc::E, fine);
            self.asm.alu_int(CMP, true, RCX, OBJ);
            self.asm.jcc(Cc::E, fine);
            self.asm.load(RCX, M(REGS, -16));
            self.asm.load(RDX, M(REGS, -8));
            self.asm.bind(fine);
        }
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
    /// Goes on with typed arrays, in the part of the code for them.
    fn typed(&mut self, o: Reg, write: bool) {
        let slow = self.slow();
        self.asm.alu_mem_int(CMP, false, M(RAX, KIND), TYPED_KIND);
        self.asm.jcc(Cc::NE, slow);
        self.asm.load32(RDX, payload(o));
        self.asm.store(LOCAL, RCX);
        let part = self.part(1 + write as usize);
        self.asm.call(part);
        self.asm.test(false, RAX, RAX);
        self.asm.jcc(Cc::E, slow);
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
            Op::SetGlobal { s, c, .. } if c != NO_CACHE => {
                // The place of a variable made with `let` that isn't constant
                // and has a value already.
                let slow = self.slow();
                self.asm.alu_mem_int(CMP, false, cache(c, C_SHAPE), 0);
                self.asm.jcc(Cc::E, slow);
                self.asm.load32(RDX, cache(c, C_SLOT));
                self.asm.mul_int(RDX, RDX, size_of::<(Value, bool)>() as i32);
                self.asm.alu_mem(PLUS, true, RDX, M(VM, offset_of!(Vm, lexicals) as i32 + self.vec.ptr));
                self.copy(M(RDX, offset_of!((Value, bool), 0) as i32), tag(s));
            }
            Op::New { d, f, n } | Op::Super { d, f, n } => self.new_op(pc, d, f, n),
            Op::InitFields { f, .. } => {
                // Most classes have none.
                let (slow, none) = (self.slow(), self.asm.label());
                self.asm.alu_mem_int(CMP, true, tag(f), OBJ);
                self.asm.jcc(Cc::NE, slow);
                self.asm.load32(RAX, payload(f));
                self.object_at(RAX);
                self.asm.alu_mem_int(CMP, false, M(RAX, KIND), CLOSURE_KIND);
                self.asm.jcc(Cc::NE, slow);
                self.asm.load(RAX, M(RAX, KIND + 8));
                self.asm.load(RAX, M(RAX, offset_of!(Closure, class) as i32));
                self.asm.test(true, RAX, RAX);
                self.asm.jcc(Cc::E, none);
                self.asm.alu_mem_int(CMP, true, M(RAX, offset_of!(ClassPart, fields) as i32 + self.vec.len), 0);
                self.asm.jcc(Cc::NE, slow);
                self.asm.bind(none);
            }
            Op::Call { d, f, n } => self.call_op(pc, d, f, n),
            Op::Quick { d, f, .. } => self.quick(vm, pc, d, f),
            Op::Return { s } => self.return_op(vm.stack.0.as_ptr() as usize, s),
            Op::Move { d, s } => {
                self.result = self.held(s).map(|i| Int { r: d, ..i });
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
            Op::Int { d, v } => {
                self.constant(d, v as f64);
                self.result = Some(Int::fixed(d, v as i64));
            }
            Op::Num { d, i } => {
                let v = self.code.nums[i as usize];
                self.constant(d, v);
                if v == v.trunc() && (v != 0.0 || v.is_sign_positive()) && v.abs() <= MOST as f64 {
                    self.result = Some(Int::fixed(d, v as i64));
                }
            }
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

            Op::Add { d, a, b } => self.arith(pc, 0x58, d, a, b),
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
            Op::Sub { d, a, b } => self.arith(pc, 0x5c, d, a, b),
            Op::Mul { d, a, b } => self.arith(pc, 0x59, d, a, b),
            Op::Div { d, a, b } => self.arith(pc, 0x5e, d, a, b),
            Op::Mod { d, a, b } => self.remainder(d, a, b),
            Op::Shl { d, a, b } => self.shift(LEFT, d, a, b),
            Op::Shr { d, a, b } => self.shift(SIGNED, d, a, b),
            Op::UShr { d, a, b } => self.shift(RIGHT, d, a, b),
            Op::And { d, a, b } => self.bits(AND, d, a, b),
            Op::Or { d, a, b } => self.bits(OR, d, a, b),
            Op::Xor { d, a, b } => self.bits(XOR, d, a, b),
            Op::BitNot { d, s } => {
                let i = self.int(s);
                self.put(RAX, i);
                self.asm.alu_int(XOR, false, RAX, -1);
                self.bits_made(d, I32);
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
            Op::AddInt { d, a, v } => self.plus(pc, d, a, v as i64),
            Op::Inc { d, s } => self.plus(pc, d, s, 1),
            Op::Dec { d, s } => self.plus(pc, d, s, -1),
            Op::Plus { d, s } if !self.known.has(s) => {
                let slow = self.slow();
                self.asm.alu_mem_int(CMP, true, tag(s), NUM);
                self.asm.jcc(Cc::NE, slow);
                self.asm.load_f64(0, payload(s));
                self.set_num(d, 0);
            }
            Op::ToNumeric { d, s } | Op::Plus { d, s } => {
                self.result = self.held(s).map(|i| Int { r: d, ..i });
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
            Op::ToPart { s, .. } => {
                if !self.known.has(s) {
                    let slow = self.slow();
                    let end = self.asm.label();
                    self.asm.load(RAX, tag(s));
                    self.asm.alu_int(CMP, false, RAX, STR);
                    self.asm.jcc(Cc::E, end);
                    self.asm.alu_int(CMP, false, RAX, NUM);
                    self.asm.jcc(Cc::NE, slow);
                    self.asm.bind(end);
                }
            }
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
                let end = self.asm.label();
                let typed = self.element(o, k, false);
                self.copy_full(d, M(RDX, 0));
                self.asm.jmp(end);
                self.asm.bind(typed);
                self.typed(o, false);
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
                self.asm.load_f64(3, payload(s));
                self.typed(o, true);
                self.asm.bind(end);
            }
            Op::IterNext { to, .. } | Op::Unpack { to, .. } | Op::ForInNext { to, .. } | Op::JumpAny { to } => {
                let end = self.asm.label();
                if let Op::IterNext { it, d, .. } = *op {
                    self.next_of_array(it, d, end);
                }
                self.asm.load(RAX, ENTRY);
                let taken = offset_of!(Entry, taken) as i32;
                self.asm.store8(M(RAX, taken), 0);
                self.help(pc, calls::step_of(&self.code.ops[pc]));
                self.asm.load8(RAX, M(RCX, taken));
                self.asm.test(false, RAX, RAX);
                self.asm.jcc(Cc::NE, self.places[to as usize]);
                self.asm.bind(end);
            }
            _ if self.steps => self.help(pc, calls::step_of(&self.code.ops[pc])),
            _ => {
                let slow = self.slow();
                self.asm.jmp(slow);
            }
        }
    }
}
