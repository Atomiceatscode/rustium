//! Turns bytecode into machine code.
//!
//! While it runs, `rbx` points to the registers of the frame, `r12` to the
//! `Vm`, `r13` to the environment, `r14` to all objects, `r15` to the caches
//! and `rbp` to all environments. `xmm6` and up hold numbers; the registers
//! below are free to use.

use super::asm::*;
use super::flow::{self, Set};
use super::Entry;
use crate::atoms as a;
use crate::code::*;
use crate::heap::*;
use crate::interp::{ADD, LEXICAL, OWN};
use crate::vm::Vm;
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

const SHAPE: i32 = offset_of!(Object, shape) as i32;
const SLOTS: i32 = offset_of!(Object, slots) as i32;
/// The tag is before the vector.
const ELEMS: i32 = offset_of!(Object, elems) as i32 + 8;
const KIND: i32 = offset_of!(Object, kind) as i32;
const VARS: i32 = offset_of!(Env, vars) as i32;
const EPOCH: M = M(VM, (offset_of!(Vm, heap) + offset_of!(Heap, epoch)) as i32);
const ALLOCATED: M = M(VM, (offset_of!(Vm, heap) + offset_of!(Heap, allocated)) as i32);
const THRESHOLD: M = M(VM, (offset_of!(Vm, heap) + offset_of!(Heap, threshold)) as i32);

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
        ToNumeric { .. } | Neg { .. } | Plus { .. } | Not { .. } => true,
        Jump { .. } | Loop { .. } | JTrue { .. } | JFalse { .. } | JNullish { .. } | JNotNullish { .. } => true,
        JUndef { .. } | JNotUndef { .. } | JNotInt { .. } | JStrictEq { .. } | JStrictNe { .. } => true,
        JLt { .. } | JNotLt { .. } | JLe { .. } | JNotLe { .. } | JGt { .. } | JNotGt { .. } | JGe { .. } | JNotGe { .. } => true,
        GetGlobal { c, .. } | GetProp { c, .. } | SetProp { c, .. } | InitProp { c, .. } => *c != NO_CACHE,
        GetElem { .. } | SetElem { .. } => true,
        _ => false,
    }
}

/// The machine code of a function, and where each instruction can be entered.
pub fn generate(vm: &mut Vm, code: &Code) -> Option<(Vec<u8>, Vec<u32>)> {
    let ops = &code.ops[..];
    let known = flow::numbers(ops);
    let homes = flow::homes(ops, &known, 16 - HOMES as usize);
    let mut asm = Asm::default();
    // Nothing starts at 0, which stands for no code.
    asm.code.push(0xcc);
    let places = ops.iter().map(|_| asm.label()).collect();
    let leave = asm.label();
    let mut g = Gen { asm, code, places, homes, known: Set::default(), leave, slow: None, vec: vec_parts()? };

    let mut left = Vec::new();
    // Where the interpreter may come from elsewhere, or from the one before.
    let mut entered = vec![false; ops.len() + 1];
    entered[0] = true;
    for (pc, op) in ops.iter().enumerate() {
        g.known = known[pc];
        g.asm.bind(g.places[pc]);
        g.slow = None;
        if is_native(op) {
            g.op(vm, op);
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
    }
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
    for pc in 0..ops.len() {
        if run[pc] >= 3 && entered[pc] {
            entries[pc] = g.asm.code.len() as u32;
            g.enter(pc, &known[pc]);
        }
    }
    g.asm.finish();
    Some((g.asm.code, entries))
}

impl Gen<'_> {
    /// Leaves the current instruction to the interpreter.
    fn slow(&mut self) -> Label {
        let asm = &mut self.asm;
        *self.slow.get_or_insert_with(|| asm.label())
    }

    /// Starts at an instruction, unless what is known there is not so.
    fn enter(&mut self, pc: usize, known: &Set) {
        for r in [RBX, RBP, R12, R13, R14, R15] {
            self.asm.push(r);
        }
        self.asm.alu_int(MINUS, true, RSP, 56);
        self.asm.load(REGS, M(RDI, offset_of!(Entry, regs) as i32));
        let fail = self.asm.label();
        for r in known.iter() {
            self.asm.alu_mem_int(CMP, true, tag(r), NUM);
            self.asm.jcc(Cc::NE, fail);
            if let Some(x) = self.home(r) {
                self.asm.load_f64(x, payload(r));
            }
        }
        for (r, at) in [
            (VM, offset_of!(Entry, vm)),
            (ENV, offset_of!(Entry, env)),
            (OBJS, offset_of!(Entry, objs)),
            (CACHES, offset_of!(Entry, caches)),
            (ENVS, offset_of!(Entry, envs)),
        ] {
            self.asm.load(r, M(RDI, at as i32));
        }
        self.asm.jmp(self.places[pc]);
        self.asm.bind(fail);
        self.asm.int32(RAX, pc as u32);
        self.asm.jmp(self.leave);
    }

    fn home(&self, r: Reg) -> Option<X> {
        self.homes.iter().position(|&h| h == r).map(|i| i as X + HOMES)
    }

    /// A register that has to be a number, in `x` or where it is kept.
    fn num(&mut self, r: Reg, x: X) -> X {
        let home = self.home(r);
        if !self.known.has(r) {
            let slow = self.slow();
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
        let x = self.num(k, 1);
        let slow = self.slow();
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

    // ---- variables and properties --------------------------------------

    /// Where a variable is.
    fn variable(&mut self, depth: u16, i: u16) -> M {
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
        self.object(o);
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
    fn element(&mut self, o: Reg, k: Reg) -> Label {
        let slow = self.slow();
        let typed = self.asm.label();
        self.index(k);
        self.object(o);
        self.asm.alu_mem_int(CMP, true, M(RAX, ELEMS - 8), 0);
        self.asm.jcc(Cc::NE, slow);
        self.asm.alu_mem(CMP, true, RCX, M(RAX, ELEMS + self.vec.len));
        self.asm.jcc(Cc::AE, typed);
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

    // ---- instructions --------------------------------------------------

    fn op(&mut self, vm: &mut Vm, op: &Op) {
        match *op {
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
                let m = self.variable(depth, i);
                self.copy(tag(d), m);
            }
            Op::GetEnvChecked { d, depth, i, .. } => {
                let m = self.variable(depth, i);
                self.copy_full(d, m);
            }
            Op::SetEnv { s, depth, i } => {
                let m = self.variable(depth, i);
                self.copy(m, tag(s));
            }
            Op::GetGlobal { d, c, .. } => self.global(d, c),

            Op::Add { d, a, b } => self.arith(0x58, d, a, b),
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
                self.add_slot(c, s);
            }
            Op::GetElem { d, o, k } => {
                let slow = self.slow();
                let end = self.asm.label();
                let typed = self.element(o, k);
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
                let typed = self.element(o, k);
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
            _ => {
                let slow = self.slow();
                self.asm.jmp(slow);
            }
        }
    }
}
