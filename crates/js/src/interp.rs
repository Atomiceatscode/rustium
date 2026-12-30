//! The loop that executes bytecode.

use crate::ast::FuncKind;
use crate::atoms::{self as a, Atom};
use crate::code::*;
use crate::convert::{number_op, Hint};
use crate::heap::*;
use crate::jit;
use crate::number::to_int32;
use crate::object::{Desc, Prop};
use crate::regex::Regex;
use crate::vm::*;
use std::cell::Cell;
use std::cmp::Ordering;
use std::rc::Rc;

/// `Cache::holder` for properties of the receiver itself.
pub(crate) const OWN: u32 = u32::MAX;
/// The property gets added; `slot` holds the epoch and `epoch` the new shape.
pub(crate) const ADD: u32 = u32::MAX - 1;
/// A script-level lexical variable, whose number is in `slot`.
pub(crate) const LEXICAL: u32 = u32::MAX - 2;
/// Neither the receiver nor its prototypes have it, in `Heap::places` only.
const NOWHERE: u32 = u32::MAX - 3;
/// Added to `Cache::slot` for a property with a getter.
pub(crate) const GETTER: u32 = 1 << 31;

/// An iteration in progress. Plain arrays are walked by index.
#[derive(Clone, Copy, Debug)]
pub struct Iter {
    /// `undefined` once finished.
    pub iter: Value,
    /// `Empty` when walking an array.
    pub next: Value,
    pub index: Value,
}

/// How far machine code got with a function.
pub(crate) enum Ran {
    Not,
    /// It has returned.
    Through,
    Thrown,
    /// The rest is up to the interpreter.
    Partly,
}

/// What stays the same when native code calls a function again and again.
#[derive(Default)]
pub(crate) struct Line(Option<Ready>);
struct Ready {
    entry: jit::Entry,
    closure: *const Closure,
    /// Where on the stack the function goes.
    at: usize,
    bridge: *const jit::Bridge,
    back: u64,
    f: u32,
    depth: usize,
    /// The function, `new.target` and place of the one that calls.
    before: (ObjId, Value, usize),
}

impl Vm {
    /// Runs the innermost frame until it returns to native code. `error` is
    /// thrown first if given.
    pub(crate) fn run(&mut self, error: Option<Value>) -> Res {
        self.run_on(error, false)
    }
    /// The same, where `skip` tells that the next instruction is one that
    /// machine code has left to the interpreter.
    pub(crate) fn run_on(&mut self, error: Option<Value>, mut skip: bool) -> Res {
        let temps = self.mark();
        if let Some(e) = error {
            if let Some(r) = self.unwind(e) {
                return r;
            }
        }
        'frame: loop {
            let Some(frame) = self.frames.last() else { return Ok(Value::Undefined) };
            let code = frame.code.clone();
            let base = frame.base;
            let mut pc = frame.pc;
            let mut env = frame.env;
            self.top = base + code.nregs as usize;
            let regs = self.stack[base - 2..self.top].as_mut_ptr();
            let ops = &code.ops[..];
            let mut fast = jit::warm(self, &code, 1);

            // SAFETY: the compiler counts in `nregs` every register it uses,
            // so all of them lie inside the slice taken above, two registers
            // in. The stack is never reallocated.
            macro_rules! r {
                ($r:expr) => {
                    unsafe { Value::load(regs.add($r as usize + 2)) }
                };
            }
            macro_rules! set {
                ($r:expr, $v:expr) => {{
                    let v: Value = $v;
                    unsafe { *regs.add($r as usize + 2) = v }
                }};
            }
            macro_rules! set_env {
                ($e:expr) => {{
                    env = $e;
                    if let Some(f) = self.frames.last_mut() {
                        f.env = env;
                    }
                }};
            }
            /// A moment when nothing is in use that registers do not hold.
            macro_rules! safe_point {
                () => {
                    self.heap.temps.truncate(temps);
                    if self.heap.wants_collection() || self.stress {
                        self.collect_garbage();
                    }
                };
            }

            let error = 'run: loop {
                macro_rules! tri {
                    ($e:expr) => {
                        match $e {
                            Ok(v) => v,
                            Err(e) => break 'run e,
                        }
                    };
                }
                macro_rules! arith {
                    ($op:expr, $d:expr, $a:expr, $b:expr, |$x:ident, $y:ident| $e:expr) => {{
                        match (r!($a), r!($b)) {
                            (Value::Num($x), Value::Num($y)) => set!($d, Value::Num($e)),
                            (x, y) => {
                                code.heat.mix(self.pc);
                                set!($d, tri!(self.arithmetic($op, x, y)))
                            }
                        }
                    }};
                }
                macro_rules! int_op {
                    ($op:expr, $d:expr, $a:expr, $b:expr, |$x:ident, $y:ident| $e:expr) => {{
                        match (r!($a), r!($b)) {
                            (Value::Num($x), Value::Num($y)) => {
                                let ($x, $y) = (to_int32($x), to_int32($y));
                                set!($d, Value::Num($e as f64))
                            }
                            (x, y) => {
                                code.heat.mix(self.pc);
                                set!($d, tri!(self.arithmetic($op, x, y)))
                            }
                        }
                    }};
                }
                macro_rules! compare {
                    ($a:expr, $b:expr, $op:tt, $($ok:pat_param)|+) => {
                        match (r!($a), r!($b)) {
                            (Value::Num(x), Value::Num(y)) => x $op y,
                            (x, y) => {
                                code.heat.mix(self.pc);
                                matches!(tri!(self.compare(x, y)), $(Some($ok))|+)
                            }
                        }
                    };
                }
                macro_rules! same {
                    ($a:expr, $b:expr) => {
                        match (r!($a), r!($b)) {
                            (Value::Num(x), Value::Num(y)) => x == y,
                            (x, y) => self.strict_eq(x, y),
                        }
                    };
                }
                macro_rules! jump {
                    ($to:expr) => {
                        pc = $to as usize
                    };
                }

                if let Some(f) = fast.filter(|f| f.has(pc) && !std::mem::take(&mut skip)) {
                    let mut entry = jit::Entry {
                        // SAFETY: the registers start two in, as above.
                        regs: unsafe { regs.add(2) },
                        env: std::ptr::null(),
                        objs: std::ptr::null_mut(),
                        envs: std::ptr::null(),
                        caches: code.caches.as_ptr(),
                        code: &*code,
                        base,
                        temps,
                        next: 0,
                        moved: false,
                        taken: false,
                        value: Value::Undefined,
                        vm: self,
                    };
                    entry.refresh(self, env);
                    // SAFETY: all of this belongs to this frame, and what else
                    // moves gets noted there.
                    let next = unsafe { f.run(pc, &mut entry) };
                    match next {
                        jit::FAILED => break 'run entry.value,
                        jit::RETURNED => return Ok(entry.value),
                        _ => {}
                    }
                    if entry.moved {
                        if let Some(f) = self.frames.last_mut() {
                            f.pc = next as usize;
                        }
                        skip = true;
                        continue 'frame;
                    }
                    pc = next as usize;
                    // It may have been made again.
                    fast = jit::warm(self, &code, 0);
                }
                skip = false;
                let op = &ops[pc];
                self.pc = pc;
                pc += 1;
                match *op {
                    Op::Move { d, s } => set!(d, r!(s)),
                    Op::Undef { d } => set!(d, Value::Undefined),
                    Op::Null { d } => set!(d, Value::Null),
                    Op::Empty { d } => set!(d, Value::Empty),
                    Op::Bool { d, v } => set!(d, Value::Bool(v)),
                    Op::Int { d, v } => set!(d, Value::Num(v as f64)),
                    Op::Num { d, i } => set!(d, Value::Num(code.nums[i as usize])),
                    Op::Str { d, a } => set!(d, self.atom_value(a)),
                    Op::Big { d, i } => set!(d, self.heap.new_big(code.bigs[i as usize].clone())),
                    Op::This { d } => set!(d, self.stack[base - 1]),
                    Op::NewTarget { d } => set!(d, self.frames.last().map_or(Value::Undefined, |f| f.new_target)),
                    Op::Callee { d } => set!(d, self.stack[base - 2]),
                    Op::ImportMeta { d } => set!(d, self.import_meta(code.unit.module)),
                    Op::CheckInit { s, name } => {
                        if r!(s).is_empty() {
                            break 'run self.uninitialized(name);
                        }
                    }
                    Op::ThrowConst { name: _ } => break 'run self.type_error("Assignment to constant variable."),
                    Op::ThrowRef => break 'run self.reference_error("Unsupported reference to 'super'"),

                    // ---- variables ------------------------------------
                    Op::PushEnv { n, undef } => {
                        safe_point!();
                        set_env!(self.heap.blank_env(env, n as usize, undef as usize));
                    }
                    Op::PopEnv => set_env!(self.heap.envs[env.i()].parent),
                    Op::CloneEnv => {
                        safe_point!();
                        set_env!(self.heap.copy_env(env));
                    }
                    Op::GetEnv { d, depth, i } => {
                        let e = self.outer_env(env, depth);
                        set!(d, self.heap.envs[e.i()].vars[i as usize].read());
                    }
                    Op::SetEnv { s, depth, i } => {
                        let e = self.outer_env(env, depth);
                        {
                            let v = r!(s);
                            self.heap.touch_env(e).vars[i as usize] = v;
                        }
                    }
                    Op::GetEnvChecked { d, depth, i, name } => {
                        let e = self.outer_env(env, depth);
                        let v = self.heap.envs[e.i()].vars[i as usize].read();
                        if v.is_empty() {
                            break 'run self.uninitialized(name);
                        }
                        set!(d, v);
                    }
                    Op::GetImport { d, depth, i, name } => {
                        let e = self.outer_env(env, depth);
                        let mut v = self.heap.envs[e.i()].vars[i as usize];
                        if let Value::Obj(o) = v {
                            if let Kind::Import { env, slot } = self.heap[o].kind {
                                v = self.heap.envs[env.i()].vars[slot as usize];
                            }
                        }
                        if v.is_empty() {
                            break 'run self.uninitialized(name);
                        }
                        set!(d, v);
                    }
                    Op::GetGlobal { d, c, name } => {
                        let cache = code.caches.get(c as usize).map_or(Cache::default(), Cell::get);
                        let v = if cache.holder == LEXICAL && cache.shape != 0 {
                            self.lexicals[cache.slot as usize].0
                        } else if cache.shape != 0 && cache.epoch == self.heap.epoch {
                            self.heap[self.global].slots[cache.slot as usize]
                        } else {
                            tri!(self.get_global(&code, name, c, false))
                        };
                        if v.is_empty() {
                            break 'run self.uninitialized(name);
                        }
                        set!(d, v);
                    }
                    Op::GetGlobalOr { d, c, name } => {
                        let cache = code.caches.get(c as usize).map_or(Cache::default(), Cell::get);
                        let v = if cache.holder == LEXICAL && cache.shape != 0 {
                            self.lexicals[cache.slot as usize].0
                        } else {
                            tri!(self.get_global(&code, name, c, true))
                        };
                        if v.is_empty() {
                            break 'run self.uninitialized(name);
                        }
                        set!(d, v);
                    }
                    Op::SetGlobal { s, c, name } => tri!(self.put_global(&code, c, name, r!(s))),
                    Op::InitGlobal { s, name } => tri!(self.init_global(name, r!(s))),
                    Op::DeclareGlobals => tri!(self.declare_globals(&code)),
                    Op::CheckGlobalFuncs => tri!(self.check_functions(&code.globals.functions)),
                    Op::DefineGlobalFunc { s, name } => tri!(self.define_global_function(name, r!(s), false)),
                    Op::DeleteGlobal { d, name } => {
                        let ok = !self.lexical_index.contains_key(&name) && tri!(self.delete(self.global, name.into()));
                        set!(d, Value::Bool(ok));
                    }
                    Op::DeclareEvalVar { s, depth, name } => {
                        let f = if s == NO_REG { None } else { Some(r!(s)) };
                        tri!(self.declare_eval_var(env, depth, name, f));
                    }
                    Op::LinkArguments { s } => self.link_arguments(r!(s), env),
                    Op::DynFind { d, depth, name } => {
                        let e = self.outer_env(env, depth);
                        let v = tri!(self.dynamic_find(self.heap.envs[e.i()].vars[0], name));
                        set!(d, v);
                    }
                    Op::GetDyn { d, o, name } => {
                        let Value::Obj(o) = r!(o) else { continue };
                        if tri!(self.has_property(o, name.into())) {
                            set!(d, tri!(self.get(o, name)));
                        } else if code.strict {
                            break 'run self.not_defined(name);
                        } else {
                            set!(d, Value::Undefined);
                        }
                    }
                    Op::SetDyn { o, s, name } => {
                        let Value::Obj(o) = r!(o) else { continue };
                        if code.strict && !tri!(self.has_property(o, name.into())) {
                            break 'run self.not_defined(name);
                        }
                        let ok = tri!(self.set_with(o, name.into(), r!(s), Value::Obj(o)));
                        if !ok && code.strict {
                            break 'run self.assign_error(o, name.into());
                        }
                    }
                    Op::PushWith { s } => {
                        let o = tri!(self.to_object(r!(s)));
                        set_env!(self.heap.new_env(env, vec![Value::Obj(o)]));
                    }

                    // ---- operators ------------------------------------
                    Op::Add { d, a, b } | Op::AddAny { d, a, b } => match (r!(a), r!(b)) {
                        (Value::Num(x), Value::Num(y)) => set!(d, Value::Num(x + y)),
                        (x, y) => {
                            code.heat.mix(self.pc);
                            safe_point!();
                            set!(d, tri!(self.add(x, y)))
                        }
                    },
                    Op::BinAny { .. } | Op::JumpAny { .. } | Op::Quick { .. } => unreachable!("only machine code is made of these"),
                    Op::Sub { d, a, b } => arith!(*op, d, a, b, |x, y| x - y),
                    Op::Mul { d, a, b } => arith!(*op, d, a, b, |x, y| x * y),
                    Op::Div { d, a, b } => arith!(*op, d, a, b, |x, y| x / y),
                    Op::Mod { d, a, b } => arith!(*op, d, a, b, |x, y| crate::convert::remainder(x, y)),
                    Op::Exp { d, a, b } => arith!(*op, d, a, b, |x, y| number_op(*op, x, y)),
                    Op::Shl { d, a, b } => int_op!(*op, d, a, b, |x, y| x << (y & 31)),
                    Op::Shr { d, a, b } => int_op!(*op, d, a, b, |x, y| x >> (y & 31)),
                    Op::UShr { d, a, b } => int_op!(*op, d, a, b, |x, y| ((x as u32) >> (y & 31))),
                    Op::And { d, a, b } => int_op!(*op, d, a, b, |x, y| (x & y)),
                    Op::Or { d, a, b } => int_op!(*op, d, a, b, |x, y| (x | y)),
                    Op::Xor { d, a, b } => int_op!(*op, d, a, b, |x, y| (x ^ y)),
                    Op::Lt { d, a, b } => set!(d, Value::Bool(compare!(a, b, <, Ordering::Less))),
                    Op::Gt { d, a, b } => set!(d, Value::Bool(compare!(a, b, >, Ordering::Greater))),
                    Op::Le { d, a, b } => set!(d, Value::Bool(compare!(a, b, <=, Ordering::Less | Ordering::Equal))),
                    Op::Ge { d, a, b } => set!(d, Value::Bool(compare!(a, b, >=, Ordering::Greater | Ordering::Equal))),
                    Op::Eq { d, a, b } => {
                        let v = tri!(self.loose_eq(r!(a), r!(b)));
                        set!(d, Value::Bool(v))
                    }
                    Op::Ne { d, a, b } => {
                        let v = tri!(self.loose_eq(r!(a), r!(b)));
                        set!(d, Value::Bool(!v))
                    }
                    Op::StrictEq { d, a, b } => set!(d, Value::Bool(same!(a, b))),
                    Op::StrictNe { d, a, b } => set!(d, Value::Bool(!same!(a, b))),
                    Op::In { d, a, b } => {
                        let Value::Obj(o) = r!(b) else {
                            let (k, v) = (self.describe(r!(a)), self.describe(r!(b)));
                            break 'run self.type_error(format!("Cannot use 'in' operator to search for '{}' in {v}", k.trim_matches('"')));
                        };
                        let k = tri!(self.to_key(r!(a)));
                        set!(d, Value::Bool(tri!(self.has_property(o, k))));
                    }
                    Op::InstanceOf { d, a, b } => set!(d, Value::Bool(tri!(self.instance_of(r!(a), r!(b))))),
                    Op::AddInt { d, a, v } => match r!(a) {
                        Value::Num(x) => set!(d, Value::Num(x + v as f64)),
                        x => set!(d, tri!(self.add(x, Value::Num(v as f64)))),
                    },
                    Op::Inc { d, s } => match r!(s) {
                        Value::Num(x) => set!(d, Value::Num(x + 1.0)),
                        x => set!(d, tri!(self.step(x, 1))),
                    },
                    Op::Dec { d, s } => match r!(s) {
                        Value::Num(x) => set!(d, Value::Num(x - 1.0)),
                        x => set!(d, tri!(self.step(x, -1))),
                    },
                    Op::ToNumeric { d, s } => set!(d, tri!(self.to_numeric(r!(s)))),
                    Op::ToStr { d, s } => {
                        let v = tri!(self.to_string(r!(s)));
                        set!(d, Value::Str(v));
                    }
                    Op::ToPart { s, template } => {
                        let v = tri!(self.to_part(r!(s), template));
                        set!(s, v);
                    }
                    Op::Join { d, i, f } => {
                        let v = tri!(self.join_parts(&code.joins[i as usize], base + f as usize));
                        set!(d, v);
                    }
                    Op::ToKey { d, s } => match r!(s) {
                        v @ (Value::Str(_) | Value::Num(_) | Value::Sym(_)) => set!(d, v),
                        v => {
                            let k = tri!(self.to_key(v));
                            set!(d, self.key_value(k));
                        }
                    },
                    Op::Neg { d, s } => match r!(s) {
                        Value::Num(x) => set!(d, Value::Num(-x)),
                        v => set!(d, tri!(self.negate(v))),
                    },
                    Op::Plus { d, s } => set!(d, Value::Num(tri!(self.to_number(r!(s))))),
                    Op::Not { d, s } => set!(d, Value::Bool(!self.truthy(r!(s)))),
                    Op::BitNot { d, s } => set!(d, tri!(self.bit_not(r!(s)))),
                    Op::TypeOf { d, s } => {
                        let t = self.type_name(r!(s));
                        set!(d, self.atom_value(t));
                    }
                    Op::TypeIs { d, s, t, not } => set!(d, Value::Bool(self.is_type(r!(s), t) != not)),

                    // ---- jumps ----------------------------------------
                    Op::Jump { to } => jump!(to),
                    Op::Loop { to } => {
                        jump!(to);
                        safe_point!();
                        self.ticks -= 1;
                        if self.ticks == 0 {
                            self.ticks = TICKS;
                            if self.hooks.tick.is_some_and(|f| !f(self)) {
                                break 'run Value::Empty;
                            }
                        }
                        if fast.is_none() {
                            fast = jit::warm(self, &code, 1);
                        }
                    }
                    Op::JTrue { s, to } => {
                        if match r!(s) {
                            Value::Bool(b) => b,
                            v => self.truthy(v),
                        } {
                            jump!(to)
                        }
                    }
                    Op::JFalse { s, to } => {
                        if !match r!(s) {
                            Value::Bool(b) => b,
                            v => self.truthy(v),
                        } {
                            jump!(to)
                        }
                    }
                    Op::JNullish { s, to } => {
                        if r!(s).is_nullish() {
                            jump!(to)
                        }
                    }
                    Op::JNotNullish { s, to } => {
                        if !r!(s).is_nullish() {
                            jump!(to)
                        }
                    }
                    Op::JUndef { s, to } => {
                        if r!(s).is_undefined() {
                            jump!(to)
                        }
                    }
                    Op::JNotUndef { s, to } => {
                        if !r!(s).is_undefined() {
                            jump!(to)
                        }
                    }
                    Op::JNotInt { s, v, to } => {
                        if !matches!(r!(s), Value::Num(n) if n == v as f64) {
                            jump!(to)
                        }
                    }
                    Op::JLt { a, b, to } => {
                        if compare!(a, b, <, Ordering::Less) {
                            jump!(to)
                        }
                    }
                    Op::JNotLt { a, b, to } => {
                        if !compare!(a, b, <, Ordering::Less) {
                            jump!(to)
                        }
                    }
                    Op::JLe { a, b, to } => {
                        if compare!(a, b, <=, Ordering::Less | Ordering::Equal) {
                            jump!(to)
                        }
                    }
                    Op::JNotLe { a, b, to } => {
                        if !compare!(a, b, <=, Ordering::Less | Ordering::Equal) {
                            jump!(to)
                        }
                    }
                    Op::JGt { a, b, to } => {
                        if compare!(a, b, >, Ordering::Greater) {
                            jump!(to)
                        }
                    }
                    Op::JNotGt { a, b, to } => {
                        if !compare!(a, b, >, Ordering::Greater) {
                            jump!(to)
                        }
                    }
                    Op::JGe { a, b, to } => {
                        if compare!(a, b, >=, Ordering::Greater | Ordering::Equal) {
                            jump!(to)
                        }
                    }
                    Op::JNotGe { a, b, to } => {
                        if !compare!(a, b, >=, Ordering::Greater | Ordering::Equal) {
                            jump!(to)
                        }
                    }
                    Op::JStrictEq { a, b, to } => {
                        if same!(a, b) {
                            jump!(to)
                        }
                    }
                    Op::JStrictNe { a, b, to } => {
                        if !same!(a, b) {
                            jump!(to)
                        }
                    }

                    // ---- properties -----------------------------------
                    Op::GetProp { d, o, c, name } => {
                        let v = r!(o);
                        let start = match v {
                            Value::Obj(o) => o,
                            Value::Str(s) => {
                                if name == a::LENGTH {
                                    set!(d, Value::Num(self.heap.str_len(s) as f64));
                                    continue;
                                }
                                self.p(P::String)
                            }
                            Value::Num(_) => self.p(P::Number),
                            _ => {
                                set!(d, tri!(self.get_prop(&code, v, name, c)));
                                continue;
                            }
                        };
                        let obj = &self.heap.objs[start.i()];
                        if let Some(cache) = code.caches.get(c as usize).map(Cell::get) {
                            if cache.shape == obj.shape.0 {
                                let slot = (cache.slot & !GETTER) as usize;
                                let found = if cache.holder == OWN {
                                    obj.slots[slot].read()
                                } else if cache.epoch == self.heap.epoch {
                                    self.heap.objs[cache.holder as usize].slots[slot].read()
                                } else {
                                    Value::Empty
                                };
                                if !found.is_empty() {
                                    if cache.slot & GETTER != 0 {
                                        let get = self.accessor_parts(found).0;
                                        set!(d, tri!(self.call(get, v, &[])));
                                    } else {
                                        set!(d, found);
                                    }
                                    continue;
                                }
                            }
                        }
                        if let (Kind::Array { len, .. }, a::LENGTH) = (&obj.kind, name) {
                            set!(d, Value::Num(*len as f64));
                            continue;
                        }
                        set!(d, tri!(self.get_prop(&code, v, name, c)));
                    }
                    Op::SetProp { o, s, c, name } => {
                        let v = r!(s);
                        if let Value::Obj(id) = r!(o) {
                            self.heap.touch(id);
                            let obj = &mut self.heap.objs[id.i()];
                            if let Some(cache) = code.caches.get(c as usize).map(Cell::get) {
                                if cache.shape == obj.shape.0 {
                                    if cache.holder == OWN {
                                        obj.slots[cache.slot as usize] = v;
                                        continue;
                                    }
                                    if cache.holder == ADD && cache.slot == self.heap.epoch {
                                        obj.slots.push(v);
                                        obj.shape = ShapeId(cache.epoch);
                                        self.heap.allocated += 16;
                                        continue;
                                    }
                                }
                            }
                        }
                        tri!(self.set_prop(&code, r!(o), name, v, c));
                    }
                    Op::GetElem { d, o, k } => {
                        let key = r!(k);
                        if let (Value::Obj(id), Value::Num(n)) = (r!(o), key) {
                            let i = n as i64 as u32;
                            if i as f64 == n {
                                let obj = &self.heap.objs[id.i()];
                                if let Some(v) = obj.list() {
                                    if let Some(x) = v.get(i as usize).map(Value::read) {
                                        if !x.is_empty() {
                                            set!(d, x);
                                            continue;
                                        }
                                    }
                                }
                                if let Kind::TypedArray(_) = &obj.kind {
                                    set!(d, self.typed_get(id, i as usize).unwrap_or_default());
                                    continue;
                                }
                            }
                        }
                        if let (Value::Str(s), Value::Num(n)) = (r!(o), key) {
                            let i = n as u32;
                            if i as f64 == n {
                                if let Some(u) = self.heap.unit_at(s, i as usize) {
                                    set!(d, Value::Str(self.heap.unit_str(u)));
                                    continue;
                                }
                            }
                        }
                        set!(d, tri!(self.get_elem(r!(o), key)));
                    }
                    Op::SetElem { o, k, s } => {
                        let v = r!(s);
                        if let (Value::Obj(id), Value::Num(n)) = (r!(o), r!(k)) {
                            let i = n as u32;
                            if i as f64 == n {
                                self.heap.touch(id);
                                let obj = &mut self.heap.objs[id.i()];
                                if let Elems::Dense(e) = &mut obj.elems {
                                    if let Some(x) = e.get_mut(i as usize) {
                                        if !x.is_empty() {
                                            *x = v;
                                            continue;
                                        }
                                    } else if let Kind::Array { len, fixed: false } = &mut obj.kind {
                                        let plain = obj.extensible && !obj.is_proto && !self.indexed_protos;
                                        if plain && *len == i && e.len() == i as usize && i < u32::MAX - 1 {
                                            e.push(v);
                                            *len += 1;
                                            self.heap.allocated += 16;
                                            continue;
                                        }
                                    }
                                }
                                if let Value::Num(x) = v {
                                    if self.typed_store(id, i as usize, x) {
                                        continue;
                                    }
                                }
                            }
                        }
                        tri!(self.set_elem_op(r!(o), r!(k), v, code.strict));
                    }
                    Op::DeleteProp { d, o, name } => {
                        let o = tri!(self.to_object(r!(o)));
                        set!(d, Value::Bool(tri!(self.delete_op(o, name.into(), code.strict))));
                    }
                    Op::DeleteElem { d, o, k } => {
                        let o = tri!(self.to_object(r!(o)));
                        let k = tri!(self.to_key(r!(k)));
                        set!(d, Value::Bool(tri!(self.delete_op(o, k, code.strict))));
                    }
                    Op::SuperGet { d, k } => {
                        let home = tri!(self.home_proto(&code));
                        let key = tri!(self.to_key(r!(k)));
                        match home {
                            Some(h) => set!(d, tri!(self.get_with(h, key, r!(k + 1)))),
                            None => {
                                let k = self.key_text(key);
                                break 'run self.type_error(format!("Cannot read properties of null (reading '{k}')"));
                            }
                        }
                    }
                    Op::SuperSet { k, s } => {
                        let home = tri!(self.home_proto(&code));
                        let key = tri!(self.to_key(r!(k)));
                        let Some(h) = home else {
                            let k = self.key_text(key);
                            break 'run self.type_error(format!("Cannot set properties of null (setting '{k}')"));
                        };
                        let ok = tri!(self.set_with(h, key, r!(s), r!(k + 1)));
                        if !ok && code.strict {
                            break 'run self.assign_error(h, key);
                        }
                    }
                    Op::GetPrivate { d, o, k } => set!(d, tri!(self.get_private(r!(o), r!(k)))),
                    Op::SetPrivate { o, k, s } => tri!(self.set_private(r!(o), r!(k), r!(s))),
                    Op::HasPrivate { d, o, k } => set!(d, Value::Bool(tri!(self.has_private(r!(o), r!(k))))),
                    Op::DefinePrivate { o, k, s, method } => {
                        tri!(self.define_private(r!(o), r!(k), r!(s), if method { 0 } else { 3 }));
                    }
                    Op::DefinePrivateAccessor { o, k, s, setter } => {
                        tri!(self.define_private(r!(o), r!(k), r!(s), 1 + setter as u8));
                    }
                    Op::NewPrivate { d, name } => {
                        let text = self.heap.atoms.get(name).clone();
                        // Built-in classes take objects of other realms too, so
                        // all realms use the same names in them.
                        let at = (Rc::as_ptr(&code.unit) as usize, ops.len(), pc, name);
                        let known = self.private.get(&at).filter(|_| code.unit.source.is_internal()).copied();
                        let s = known.unwrap_or_else(|| self.heap.new_symbol(Some(text), true));
                        if known.is_none() && code.unit.source.is_internal() {
                            self.private.insert(at, s);
                        }
                        set!(d, Value::Sym(s));
                    }

                    // ---- literals -------------------------------------
                    Op::Object { d } => {
                        safe_point!();
                        set!(d, Value::Obj(self.new_object()));
                    }
                    Op::Array { d, n } => {
                        safe_point!();
                        set!(d, Value::Obj(self.array_for(n as usize)));
                    }
                    Op::ArrayOf { d, s, n } => {
                        safe_point!();
                        let at = base + s as usize;
                        let v = self.array_of(at, n as usize);
                        set!(d, v);
                    }
                    Op::Push { o, s } => self.push_elem(r!(o), r!(s)),
                    Op::PushHole { o } => self.push_elem(r!(o), Value::Empty),
                    Op::Spread { o, s } => {
                        let mut it = tri!(self.iter_open(r!(s)));
                        while let Some(v) = tri!(self.iter_step(&mut it)) {
                            self.push_elem(r!(o), v);
                        }
                    }
                    Op::InitProp { o, s, c, name } => {
                        tri!(self.init_prop(&code, r!(o), name, r!(s), c));
                    }
                    Op::InitElem { o, k, s } => {
                        let key = tri!(self.to_key(r!(k)));
                        if let Value::Obj(o) = r!(o) {
                            tri!(self.create(o, key, r!(s)));
                        }
                    }
                    Op::DefineMethod { o, k, s, kind } => {
                        let key = tri!(self.to_key(r!(k)));
                        let Value::Obj(o) = r!(o) else { continue };
                        tri!(self.define_method(o, key, r!(s), kind));
                    }
                    Op::SetProto { o, s } => {
                        if let (Value::Obj(o), p @ (Value::Obj(_) | Value::Null)) = (r!(o), r!(s)) {
                            tri!(self.set_proto(o, p.as_obj()));
                        }
                    }
                    Op::CopyProps { o, s } => {
                        if let Value::Obj(o) = r!(o) {
                            tri!(self.copy_props(o, r!(s), &[]));
                        }
                    }
                    Op::RestProps { d, s, k, n } => {
                        let mut skip = Vec::with_capacity(n as usize);
                        for i in 0..n {
                            skip.push(tri!(self.to_key(r!(k + i))));
                        }
                        let o = self.new_object();
                        tri!(self.copy_props(o, r!(s), &skip));
                        set!(d, Value::Obj(o));
                    }
                    Op::CheckObject { s } => {
                        if r!(s).as_obj().is_none() {
                            let what = self.describe(r!(s));
                            break 'run self.type_error(format!("Iterator result {what} is not an object"));
                        }
                    }
                    Op::CheckObjectCoercible { s, k } => {
                        let v = r!(s);
                        if v.is_nullish() {
                            let what = if matches!(v, Value::Null) { "null" } else { "undefined" };
                            break 'run if k == NO_REG {
                                self.type_error(format!("Cannot destructure '{what}' as it is {what}."))
                            } else {
                                let k = self.describe(r!(k));
                                let k = k.trim_matches('"');
                                self.type_error(format!("Cannot read properties of {what} (reading '{k}')"))
                            };
                        }
                    }
                    Op::CheckUninit { s } => {
                        if !r!(s).is_empty() {
                            break 'run self.reference_error("Super constructor may only be called once");
                        }
                    }
                    Op::Closure { d, i } => {
                        safe_point!();
                        let (func, name) = &code.funcs[i as usize];
                        let name = self.atom_value(*name);
                        let f = self.new_closure(func.clone(), code.unit.clone(), name, env);
                        set!(d, Value::Obj(f));
                    }
                    Op::SetName { f, k, prefix } => tri!(self.set_function_name(r!(f), r!(k), prefix)),
                    Op::SetHome { f, o } => {
                        if let (Value::Obj(f), Value::Obj(o)) = (r!(f), r!(o)) {
                            if let Kind::Closure(c) = &mut self.heap[f].kind {
                                c.home = Some(o);
                            }
                        }
                    }
                    Op::Class { d, s, i } => {
                        let parent = if s == NO_REG { None } else { Some(r!(s)) };
                        let (f, proto) = tri!(self.new_class(&code, i, parent, env));
                        set!(d, Value::Obj(f));
                        set!(d + 1, Value::Obj(proto));
                    }
                    Op::AddField { o, k, s } => {
                        let key = tri!(self.to_key(r!(k)));
                        let key = if let Value::Sym(_) = r!(k) { r!(k) } else { self.key_value(key) };
                        let init = if s == NO_REG { None } else { r!(s).as_obj() };
                        self.add_field(r!(o), Field { key, init, kind: 3 });
                    }
                    Op::AddPrivateMethod { o, k, s, kind } => {
                        self.add_field(r!(o), Field { key: r!(k), init: r!(s).as_obj(), kind });
                    }
                    Op::InitFields { f, o } => {
                        if let Value::Obj(f) = r!(f) {
                            tri!(self.init_fields(f, r!(o)));
                        }
                    }
                    Op::Regex { d, i } => {
                        let r = tri!(self.regex_literal(&code.regexes[i as usize]));
                        set!(d, r);
                    }
                    Op::Template { d, i } => set!(d, self.template_object(&code.templates[i as usize])),

                    // ---- calls ----------------------------------------
                    Op::Call { d, f, n } => {
                        safe_point!();
                        let Value::Obj(id) = r!(f) else { break 'run self.call_error(&code, r!(f)) };
                        let at = base + f as usize + 2;
                        match &self.heap.objs[id.i()].kind {
                            Kind::Closure(c) if c.realm == self.realm => {
                                tri!(self.enter(id, at, n as usize, d, Value::Undefined, false));
                                continue 'frame;
                            }
                            Kind::Native(native) if self.is_local(id, native, r!(f + 1)) => {
                                if native.guard != 0 && !self.is_for(native.guard, r!(f + 1)) {
                                    break 'run self.type_error("Illegal invocation");
                                }
                                if (n as usize) < native.required as usize {
                                    break 'run self.too_few_arguments(id, n as usize);
                                }
                                let native = native.f;
                                (self.callee, self.new_target) = (id, Value::Undefined);
                                // SAFETY: these are registers of this frame.
                                // Nothing writes to them before it goes on:
                                // functions called by the native one have
                                // their registers behind `self.top`.
                                let args = unsafe { std::slice::from_raw_parts(regs.add(f as usize + 4), n as usize) };
                                let v = tri!(native(self, r!(f + 1), args));
                                set!(d, v);
                            }
                            _ => {
                                let args = self.stack[at..at + n as usize].to_vec();
                                if !self.is_callable(r!(f)) {
                                    break 'run self.call_error(&code, r!(f));
                                }
                                let v = tri!(self.call(r!(f), r!(f + 1), &args));
                                set!(d, v);
                            }
                        }
                    }
                    Op::CallSpread { d, f } => {
                        safe_point!();
                        if !self.is_callable(r!(f)) {
                            break 'run self.call_error(&code, r!(f));
                        }
                        let args = self.array_items(r!(f + 2));
                        let v = tri!(self.call(r!(f), r!(f + 1), &args));
                        set!(d, v);
                    }
                    Op::New { d, f, n } => {
                        safe_point!();
                        if !self.is_constructor(r!(f)) {
                            break 'run self.new_error(&code, r!(f));
                        }
                        let Value::Obj(id) = r!(f) else { continue };
                        let at = base + f as usize + 2;
                        if tri!(self.enter_constructor(id, id, at, n as usize, d)) {
                            continue 'frame;
                        }
                        let args = self.stack[at..at + n as usize].to_vec();
                        let o = tri!(self.construct(id, &args, id));
                        set!(d, Value::Obj(o));
                    }
                    Op::NewSpread { d, f } => {
                        if !self.is_constructor(r!(f)) {
                            break 'run self.new_error(&code, r!(f));
                        }
                        let Value::Obj(id) = r!(f) else { continue };
                        let args = self.array_items(r!(f + 2));
                        let o = tri!(self.construct(id, &args, id));
                        set!(d, Value::Obj(o));
                    }
                    Op::Super { d, f, n } => {
                        safe_point!();
                        let (Value::Obj(active), Value::Obj(target)) = (r!(f), r!(f + 1)) else {
                            break 'run self.syntax_error("'super' keyword unexpected here");
                        };
                        let parent = tri!(self.super_constructor(active));
                        let at = base + f as usize + 2;
                        if tri!(self.enter_constructor(parent, target, at, n as usize, d)) {
                            continue 'frame;
                        }
                        let args = self.stack[at..at + n as usize].to_vec();
                        let o = tri!(self.construct(parent, &args, target));
                        set!(d, Value::Obj(o));
                    }
                    Op::SuperSpread { d, f } => {
                        let (Value::Obj(active), Value::Obj(target)) = (r!(f), r!(f + 1)) else {
                            break 'run self.syntax_error("'super' keyword unexpected here");
                        };
                        let parent = tri!(self.super_constructor(active));
                        let args = self.array_items(r!(f + 2));
                        let o = tri!(self.construct(parent, &args, target));
                        set!(d, Value::Obj(o));
                    }
                    Op::CallEval { d, f, n, scope } => {
                        let at = base + f as usize + 2;
                        let args = match n {
                            NO_REG => self.array_items(r!(f + 2)),
                            n => self.stack[at..at + n as usize].to_vec(),
                        };
                        let v = if matches!(r!(f), Value::Obj(o) if o == self.p(P::Eval)) {
                            tri!(self.eval(arg(&args, 0), Some((code.unit.clone(), scope, env))))
                        } else if self.is_callable(r!(f)) {
                            tri!(self.call(r!(f), r!(f + 1), &args))
                        } else {
                            break 'run self.call_error(&code, r!(f));
                        };
                        set!(d, v);
                    }
                    Op::Disposer { d } => {
                        safe_point!();
                        set!(d, Value::Obj(self.new_disposer()));
                    }
                    Op::Use { s, v, is_async } => {
                        if let Value::Obj(o) = r!(s) {
                            tri!(self.add_resource(o, r!(v), is_async));
                        }
                    }
                    Op::Dispose { s, k, d, to } => {
                        let Value::Obj(o) = r!(s) else { continue };
                        let mut e = matches!(r!(k), Value::Num(1.0)).then(|| r!(k + 1));
                        let next = tri!(self.dispose_step(o, &mut e));
                        if let Some(e) = e {
                            set!(k, Value::Num(1.0));
                            set!(k + 1, e);
                        }
                        match next {
                            Some(v) => set!(d, v),
                            None => jump!(to),
                        }
                    }
                    Op::Suppress { k, e } => {
                        let old = matches!(r!(k), Value::Num(1.0)).then(|| r!(k + 1));
                        let e = self.suppress(r!(e), old);
                        set!(k, Value::Num(1.0));
                        set!(k + 1, e);
                    }
                    Op::Import { d, s, options, phase } => {
                        let options = if options == NO_REG { Value::Undefined } else { r!(options) };
                        set!(d, self.dynamic_import(code.unit.module, r!(s), options, phase));
                    }
                    Op::CheckReturn { s, this } => {
                        let v = r!(s);
                        if v.is_undefined() {
                            if r!(this).is_empty() {
                                break 'run self.uninitialized(a::THIS);
                            }
                            set!(s, r!(this));
                        } else if v.as_obj().is_none() {
                            break 'run self.type_error("Derived constructors may only return object or undefined");
                        }
                    }

                    // ---- iteration ------------------------------------
                    Op::Iter { d, s, is_async, full } => {
                        let v = r!(s);
                        let it = if is_async {
                            tri!(self.iter_open_async(v))
                        } else if full && matches!(v, Value::Obj(o) if self.is_plain_array(o)) {
                            let f = Value::Obj(self.p(P::ArrayValues));
                            tri!(self.iter_from(v, f))
                        } else {
                            tri!(self.iter_open_at(&code, v))
                        };
                        set!(d, it.iter);
                        set!(d + 1, it.next);
                        set!(d + 2, it.index);
                    }
                    Op::IterNext { it, d, to } => {
                        let mut i = Iter { iter: r!(it), next: r!(it + 1), index: r!(it + 2) };
                        let r = self.iter_step(&mut i);
                        set!(it, i.iter);
                        set!(it + 2, i.index);
                        match tri!(r) {
                            Some(v) => set!(d, v),
                            None => {
                                set!(d, Value::Undefined);
                                jump!(to);
                            }
                        }
                    }
                    Op::Unpack { s, d, n, to } => {
                        let s = r!(s);
                        if !self.unpack(s, base + d as usize, n) {
                            jump!(to);
                        }
                    }
                    Op::IterCall { it, d } => set!(d, tri!(self.call(r!(it + 1), r!(it), &[]))),
                    Op::IterResult { it, d, to } => {
                        let o = r!(d);
                        // Errors here do not close the iterator.
                        let iter = r!(it);
                        set!(it, Value::Undefined);
                        let Value::Obj(o) = o else {
                            let what = self.describe(o);
                            break 'run self.type_error(format!("Iterator result {what} is not an object"));
                        };
                        let done = tri!(self.get(o, a::DONE));
                        if self.truthy(done) {
                            jump!(to);
                        } else {
                            set!(d, tri!(self.get(o, a::VALUE)));
                            set!(it, iter);
                        }
                    }
                    Op::IterClose { it } => {
                        let i = Iter { iter: r!(it), next: r!(it + 1), index: r!(it + 2) };
                        set!(it, Value::Undefined);
                        let r = tri!(self.iter_return(&i));
                        if r.is_some_and(|r| r.as_obj().is_none()) {
                            let what = self.describe(r.unwrap_or_default());
                            break 'run self.type_error(format!("{what} is not an object"));
                        }
                    }
                    Op::IterAbort { it } => {
                        let i = Iter { iter: r!(it), next: r!(it + 1), index: r!(it + 2) };
                        set!(it, Value::Undefined);
                        // Only a request to stop everything gets through.
                        if let Err(Value::Empty) = self.iter_return(&i) {
                            break 'run Value::Empty;
                        }
                    }
                    Op::IterReturn { it, d, silent } => {
                        let i = Iter { iter: r!(it), next: r!(it + 1), index: r!(it + 2) };
                        set!(it, Value::Undefined);
                        match self.iter_return(&i) {
                            Ok(r) => set!(d, r.unwrap_or_default()),
                            Err(e) if !silent || e.is_empty() => break 'run e,
                            Err(_) => set!(d, Value::Undefined),
                        }
                    }
                    Op::IterRest { it, d } => {
                        let list = self.new_array(Vec::new());
                        set!(d, Value::Obj(list));
                        let mut i = Iter { iter: r!(it), next: r!(it + 1), index: r!(it + 2) };
                        set!(it, Value::Undefined);
                        while let Some(v) = tri!(self.iter_step(&mut i)) {
                            self.push_elem(Value::Obj(list), v);
                        }
                    }
                    Op::ForIn { d, s } => set!(d, tri!(self.for_in(r!(s)))),
                    Op::ForInNext { it, d, to } => match tri!(self.for_in_next(r!(it))) {
                        Some(v) => set!(d, v),
                        None => jump!(to),
                    },

                    // ---- control --------------------------------------
                    Op::Try { d, to } => self.tries.push(TryEntry { to, d, env }),
                    Op::EndTry => drop(self.tries.pop()),
                    Op::Throw { s } => break 'run r!(s),
                    Op::ThrowType { message } => {
                        let m = self.heap.atoms.get(message).clone();
                        break 'run self.type_error(m);
                    }
                    Op::Return { s } => match self.leave(r!(s)) {
                        Some(v) => return Ok(v),
                        None => continue 'frame,
                    },
                    Op::StartGenerator => {
                        let (ret, entry) = self.frames.last().map_or((NO_REG, true), |f| (f.ret, f.entry));
                        let g = Value::Obj(self.suspend(pc, 0, Wait::Start));
                        if entry {
                            return Ok(g);
                        }
                        self.give(ret, g);
                        continue 'frame;
                    }
                    Op::Yield { d, s } => {
                        let v = r!(s);
                        let g = self.suspend(pc, d, Wait::Yield);
                        if code.is_async {
                            self.answer(g, Ok((v, false)));
                            return Ok(Value::Undefined);
                        }
                        return Ok(v);
                    }
                    Op::YieldRaw { d, s } => {
                        let v = r!(s);
                        let g = self.suspend(pc, d, Wait::Raw);
                        if code.is_async {
                            self.answer(g, Ok((v, false)));
                            return Ok(Value::Undefined);
                        }
                        return Ok(v);
                    }
                    Op::Await { d, s } => {
                        safe_point!();
                        let p = tri!(self.promise_for(r!(s)));
                        let f = self.frames.last();
                        let (ret, entry) = f.map_or((NO_REG, true), |f| (f.ret, f.entry));
                        let promise = f.and_then(|f| f.promise);
                        let c = self.suspend(pc, d, Wait::Await);
                        self.add_reaction(p, Reaction::Await(c));
                        // The first time, the caller gets the promise.
                        let v = promise.map_or(Value::Undefined, Value::Obj);
                        if entry {
                            return Ok(v);
                        }
                        self.give(ret, v);
                        continue 'frame;
                    }
                    Op::Delegate { it, r, d, is_async: _ } => {
                        let i = r!(it);
                        let sent = r!(r);
                        let mode = if let Value::Num(n) = r!(r + 1) { n as u8 } else { 0 };
                        let result = match mode {
                            0 => tri!(self.call(r!(it + 1), i, &[sent])),
                            1 => match tri!(self.get_method(i, a::THROW)) {
                                Some(f) => {
                                    // An error from the inner iterator is not
                                    // a request to return.
                                    set!(r + 1, Value::Num(0.0));
                                    tri!(self.call(f, i, &[sent]))
                                }
                                None => {
                                    let it = Iter { iter: i, next: r!(it + 1), index: Value::Undefined };
                                    tri!(self.iter_return(&it));
                                    break 'run self.type_error("The iterator does not provide a 'throw' method");
                                }
                            },
                            _ => match tri!(self.get_method(i, a::RETURN)) {
                                Some(f) => tri!(self.call(f, i, &[sent])),
                                None => {
                                    set!(r + 1, Value::Num(3.0));
                                    continue;
                                }
                            },
                        };
                        set!(d, result);
                    }
                    Op::Debugger => {}
                }
            };
            if let Some(r) = self.unwind(error) {
                return r;
            }
        }
    }

    // ---- frames -------------------------------------------------------

    /// Runs a function that has machine code and is simple to call, without
    /// what the interpreter needs. Its arguments are on the stack already.
    /// What it returned or threw goes to `out`.
    #[inline(always)]
    pub(crate) fn run_machine_code(&mut self, f: ObjId, base: usize, argc: usize, out: &mut Value) -> Ran {
        let Kind::Closure(c) = &self.heap.objs[f.i()].kind else { return Ran::Not };
        let Some(code) = c.code.as_ref() else { return Ran::Not };
        if code.heat.simple().is_none() {
            return Ran::Not;
        }
        let (n, env) = (code.nregs as usize, c.env);
        if base + n + 1024 > STACK || self.frames.len() >= MAX_FRAMES || self.stress {
            return Ran::Not;
        }
        // From inside of a script it goes the way that calls between scripts
        // do. The result replaces the function on the stack.
        let depth = self.frames.len();
        if let Some(ret) = self.frames.last().map(|f| base - 2 - f.base).filter(|&r| r < u16::MAX as usize) {
            if self.bridge.is_none() {
                self.bridge = jit::Bridge::new(&mut self.machine_code);
            }
            if let Some(bridge) = &self.bridge {
                let bridge: *const jit::Bridge = bridge;
                let (quick, back) = (code.heat.quick(), (self.pc as u64 + 1) & 0xffff_ffff | (ret as u64) << 32);
                let c: *const Closure = &**c;
                let mut entry = jit::Entry {
                    regs: &mut self.stack[base],
                    env: std::ptr::null(),
                    objs: self.heap.objs.as_mut_ptr(),
                    caches: std::ptr::null(),
                    envs: self.heap.envs.as_ptr(),
                    code: std::ptr::null(),
                    base,
                    temps: self.heap.temps.len(),
                    next: 0,
                    moved: false,
                    taken: false,
                    value: Value::Undefined,
                    vm: self,
                };
                // SAFETY: there is a frame, and the closure is on the stack.
                let next = unsafe { (*bridge).run(&mut entry, quick, back, argc as u32, &*c, f.0) };
                match next {
                    jit::LANDED => {
                        *out = self.stack[base - 2].solid();
                        return Ran::Through;
                    }
                    jit::REFUSED => {}
                    _ => {
                        *out = entry.value.read();
                        return self.off_bridge(depth, next);
                    }
                }
            }
        }
        let Kind::Closure(c) = &self.heap.objs[f.i()].kind else { return Ran::Not };
        let Some(code) = c.code.as_ref() else { return Ran::Not };
        let Some(machine) = code.heat.simple() else { return Ran::Not };
        if !code.strict && code.kind != FuncKind::Arrow {
            match self.stack[base - 1] {
                Value::Obj(_) | Value::Empty => {}
                Value::Undefined | Value::Null => self.stack[base - 1] = Value::Obj(self.global_this),
                _ => return Ran::Not,
            }
        }
        // The machine code has to stay until it has returned.
        let code = code.clone();
        let machine: *const jit::Compiled = machine;
        self.stack[base + argc.min(code.nparams as usize)..base + n].fill(Value::Undefined);
        let temps = self.mark();
        self.push_frame(Frame {
            code: code.clone(),
            pc: 0,
            base,
            env,
            func: f,
            new_target: Value::Undefined,
            tries: self.tries.len(),
            coroutine: None,
            promise: None,
            ret: NO_REG,
            entry: true,
            construct: false,
            plain: false,
            back: 0,
        });
        self.top = base + n;
        let mut entry = jit::Entry {
            regs: &mut self.stack[base],
            env: std::ptr::null(),
            objs: std::ptr::null_mut(),
            envs: std::ptr::null(),
            caches: code.caches.as_ptr(),
            code: &*code,
            base,
            temps,
            next: 0,
            moved: false,
            taken: false,
            value: Value::Undefined,
            vm: self,
        };
        entry.refresh(self, env);
        // SAFETY: `code` keeps the machine code, and this is its frame.
        let next = unsafe { (*machine).run(0, &mut entry) };
        *out = entry.value.read();
        match next {
            jit::RETURNED => Ran::Through,
            jit::FAILED => Ran::Thrown,
            _ => {
                if let Some(f) = self.frames.last_mut() {
                    f.pc = next as usize;
                }
                Ran::Partly
            }
        }
    }

    /// Takes over a function that a `Bridge` has called and that has not
    /// returned: now it is the interpreter that has to know where it ends.
    #[cold]
    fn off_bridge(&mut self, depth: usize, next: u32) -> Ran {
        if let Some(f) = self.frames.get_mut(depth) {
            (f.entry, f.plain, f.back) = (true, false, 0);
        }
        if next == jit::FAILED {
            return Ran::Thrown;
        }
        if let Some(f) = self.frames.last_mut() {
            f.pc = next as usize;
        }
        Ran::Partly
    }

    /// Calls back into a script, as [`Vm::call_with`] does, many times: `line`
    /// is for one function and one loop, and keeps what does not change.
    #[inline(always)]
    pub(crate) fn call_by<const N: usize>(&mut self, line: &mut Line, f: Value, this: Value, args: [Value; N]) -> Res {
        let Some(l) = &mut line.0 else { return self.call_first(line, f, this, args) };
        let at = l.at;
        // SAFETY: the caller holds the function, and with it the closure.
        let c = unsafe { &*l.closure };
        let quick = c.code.as_ref().map_or(0, |c| c.heat.quick());
        if quick == 0 || at != self.top {
            return self.call_with(f, this, args);
        }
        // SAFETY: `call_first` has seen that there is room.
        unsafe {
            let p = self.stack.0.as_ptr().add(at);
            p.write(f);
            p.add(1).write(this.read());
            for (i, v) in args.iter().enumerate() {
                p.add(2 + i).write(v.read());
            }
        }
        self.top = at + 2 + N;
        // Whoever returned has left those of the caller there.
        (l.entry.base, l.entry.regs) = (at + 2, self.stack.0.as_ptr().wrapping_add(at + 2));
        (l.entry.objs, l.entry.envs, l.entry.temps) = (self.heap.objs.as_mut_ptr(), self.heap.envs.as_ptr(), self.heap.temps.len());
        // SAFETY: there is a frame, and the closure is on the stack.
        let next = unsafe { (*l.bridge).run(&mut l.entry, quick, l.back, N as u32, c, l.f) };
        if next != jit::LANDED {
            let out = l.entry.value.read();
            let (depth, before) = (l.depth, l.before);
            return self.call_rest(at, depth, next, out, before, f, this, &args);
        }
        self.top = at;
        (self.callee, self.pc) = (l.before.0, l.before.2);
        self.new_target = l.before.1.read();
        let v = self.stack[at].solid();
        self.keep(v);
        Ok(v)
    }
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn call_rest(&mut self, at: usize, depth: usize, next: u32, out: Value, before: (ObjId, Value, usize), f: Value, this: Value, args: &[Value]) -> Res {
        if next == jit::REFUSED {
            self.top = at;
            (self.callee, self.new_target, self.pc) = before;
            return self.call(f, this, args);
        }
        let r = match self.off_bridge(depth, next) {
            Ran::Thrown => self.run(Some(out)),
            _ => self.run_on(None, true),
        };
        self.top = at;
        (self.callee, self.new_target, self.pc) = before;
        if let Ok(v) = r {
            self.keep(v);
        }
        r
    }
    #[inline(never)]
    fn call_first<const N: usize>(&mut self, line: &mut Line, f: Value, this: Value, args: [Value; N]) -> Res {
        let r = self.call_with(f, this, args)?;
        let Value::Obj(id) = f else { return Ok(r) };
        let Kind::Closure(c) = &self.heap.objs[id.i()].kind else { return Ok(r) };
        let base = self.top + 2;
        let (Some(bridge), Some(caller)) = (&self.bridge, self.frames.last()) else { return Ok(r) };
        if c.realm == self.realm && !self.sampling && !self.stress && base + N + 1024 <= STACK && base - 2 - caller.base < u16::MAX as usize {
            let entry = jit::Entry {
                regs: self.stack.0.as_ptr().wrapping_add(base),
                env: std::ptr::null(),
                objs: std::ptr::null_mut(),
                caches: std::ptr::null(),
                envs: std::ptr::null(),
                code: std::ptr::null(),
                base,
                temps: 0,
                next: 0,
                moved: false,
                taken: false,
                value: Value::Undefined,
                vm: self as *const Vm as *mut Vm,
            };
            line.0 = Some(Ready {
                entry,
                at: base - 2,
                closure: &**c,
                bridge,
                back: (self.pc as u64 + 1) & 0xffff_ffff | ((base - 2 - caller.base) as u64) << 32,
                f: id.0,
                depth: self.frames.len(),
                before: (self.callee, self.new_target, self.pc),
            });
        }
        Ok(r)
    }

    /// Returns from the innermost frame. Gives the value back if the caller
    /// is native code.
    pub(crate) fn leave(&mut self, v: Value) -> Option<Value> {
        let f = self.frames.last()?;
        let mut v = v;
        if f.construct && v.as_obj().is_none() {
            v = self.stack[f.base - 1];
        }
        let (coroutine, promise) = (f.coroutine, f.promise);
        if let Some(p) = promise {
            self.resolve_promise(p, v);
            v = Value::Obj(p);
        }
        let f = self.frames.pop()?;
        self.tries.truncate(f.tries);
        if let Some(c) = coroutine {
            self.finish(c);
            if f.code.is_async && f.code.is_generator {
                self.answer(c, Ok((v, true)));
            }
        }
        if f.entry {
            return Some(v);
        }
        self.give(f.ret, v);
        None
    }
    /// Stores a result for the innermost frame, which continues.
    fn give(&mut self, ret: Reg, v: Value) {
        if let Some(f) = self.frames.last() {
            self.stack[f.base + ret as usize] = v;
        }
    }

    /// Looks for a handler. If native code has to handle the error, or the
    /// frame that did was called by it, the result is what to return to it.
    fn unwind(&mut self, e: Value) -> Option<Res> {
        loop {
            let f = self.frames.last_mut()?;
            if self.tries.len() > f.tries && !e.is_empty() {
                let t = self.tries.pop()?;
                (f.pc, f.env) = (t.to as usize, t.env);
                self.stack[f.base + t.d as usize] = e;
                return None;
            }
            let f = self.frames.pop()?;
            self.tries.truncate(f.tries);
            let mut result = Err(e);
            if let Some(c) = f.coroutine {
                self.finish(c);
                if f.code.is_async && f.code.is_generator && !e.is_empty() {
                    self.answer(c, Err(e));
                    result = Ok(Value::Undefined);
                }
            }
            if let (Some(p), false) = (f.promise, e.is_empty()) {
                self.reject_promise(p, e);
                result = Ok(Value::Obj(p));
            }
            if f.entry {
                return Some(result);
            }
            self.pc = self.frames.last().map_or(0, |f| f.pc.saturating_sub(1));
            if let Ok(v) = result {
                self.give(f.ret, v);
                return None;
            }
        }
    }

    /// Starts a constructor written in JavaScript. False if it is not one or
    /// has no code of its own.
    pub(crate) fn enter_constructor(&mut self, f: ObjId, target: ObjId, at: usize, n: usize, ret: Reg) -> Res<bool> {
        let Kind::Closure(c) = &self.heap[f].kind else { return Ok(false) };
        if c.realm != self.realm {
            return Ok(false);
        }
        if c.is_default() {
            return Ok(false);
        }
        let this = if c.func.kind == FuncKind::DerivedConstructor {
            Value::Empty
        } else {
            Value::Obj(self.create_from(target, P::Object, Kind::Ordinary)?)
        };
        self.stack[at - 2] = Value::Obj(f);
        self.stack[at - 1] = this;
        self.enter(f, at, n, ret, Value::Obj(target), false)?;
        Ok(true)
    }

    #[inline(always)]
    pub(crate) fn outer_env(&self, mut e: EnvId, depth: u16) -> EnvId {
        for _ in 0..depth {
            e = self.heap.envs[e.i()].parent;
        }
        e
    }

    // ---- errors -------------------------------------------------------

    fn uninitialized(&mut self, name: Atom) -> Value {
        if name == a::THIS {
            return self.reference_error(
                "Must call super constructor in derived class before accessing 'this' or returning from derived constructor",
            );
        }
        let n = self.heap.atoms.get(name).to_string();
        self.reference_error(format!("Cannot access '{n}' before initialization"))
    }
    fn not_defined(&mut self, name: Atom) -> Value {
        let n = self.heap.atoms.get(name).to_string();
        self.reference_error(format!("{n} is not defined"))
    }

    /// The source text of the expression that ends before the current
    /// position, such as `a.b[0]` in `a.b[0](1)`.
    fn callee_text(&self, code: &Code, forward: bool) -> Option<String> {
        let pos = code.position(self.pc)? as usize;
        let text = &code.unit.source.text;
        let b = text.as_bytes();
        let id = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$' | b'#') || c >= 0x80;
        if forward {
            let rest = text.get(pos..)?.strip_prefix("new")?.trim_start();
            let end = rest.bytes().position(|c| !id(c) && c != b'.').unwrap_or(rest.len());
            return (end > 0).then(|| rest[..end].to_string());
        }
        let mut i = pos;
        let mut depth = 0;
        while i > 0 && pos - i < 200 {
            let c = b[i - 1];
            match c {
                b')' | b']' => depth += 1,
                b'(' | b'[' if depth > 0 => depth -= 1,
                _ if depth > 0 || id(c) || c == b'.' => {}
                b'?' if b.get(i) == Some(&b'.') => {}
                _ => break,
            }
            i -= 1;
        }
        let s = text.get(i..pos)?.trim();
        (!s.is_empty() && depth == 0).then(|| s.to_string())
    }
    fn call_error(&mut self, code: &Code, f: Value) -> Value {
        match self.callee_text(code, false) {
            Some(s) => self.type_error(format!("{s} is not a function")),
            None => {
                let s = self.describe(f);
                self.type_error(format!("{s} is not a function"))
            }
        }
    }
    fn new_error(&mut self, code: &Code, f: Value) -> Value {
        match self.callee_text(code, true) {
            Some(s) => self.type_error(format!("{s} is not a constructor")),
            None => {
                let s = self.describe(f);
                self.type_error(format!("{s} is not a constructor"))
            }
        }
    }

    // ---- global variables ---------------------------------------------

    pub(crate) fn get_global(&mut self, code: &Code, name: Atom, c: u16, or_undefined: bool) -> Res {
        let cache = code.caches.get(c as usize);
        if let Some(&i) = self.lexical_index.get(&name) {
            if let Some(c) = cache {
                c.set(Cache { shape: 1, holder: LEXICAL, slot: i, epoch: 0 });
            }
            return Ok(self.lexicals[i as usize].0);
        }
        if let Some(&(_, i)) = self.constants.iter().find(|c| c.0 == name) {
            if let Some(c) = cache {
                c.set(Cache { shape: 1, holder: LEXICAL, slot: i, epoch: 0 });
            }
            return Ok(self.lexicals[i as usize].0);
        }
        let g = self.global;
        let key = PropKey::Str(name);
        if let Some((slot, attrs)) = self.heap.shapes.find(self.heap[g].shape, key) {
            let v = self.heap[g].slots[slot];
            if attrs & ACCESSOR == 0 && !v.is_empty() {
                if let Some(c) = cache {
                    c.set(Cache { shape: 1, holder: OWN, slot: slot as u32, epoch: self.heap.epoch });
                }
                return Ok(v);
            }
            if attrs & ACCESSOR != 0 {
                return self.get_with(g, key, Value::Obj(self.global_this));
            }
        }
        if self.has_property(g, key)? {
            return self.get_with(g, key, Value::Obj(self.global_this));
        }
        if let Some(v) = self.hooks.global.and_then(|f| f(self, name)) {
            return Ok(v);
        }
        if or_undefined {
            return Ok(Value::Undefined);
        }
        Err(self.not_defined(name))
    }

    pub(crate) fn put_global(&mut self, code: &Code, c: u16, name: Atom, v: Value) -> Res<()> {
        if let (Some(slot), Some(c)) = (self.set_global(name, v, code.strict)?, code.caches.get(c as usize)) {
            c.set(Cache { shape: 1, holder: LEXICAL, slot, epoch: 0 });
        }
        Ok(())
    }
    /// Gives the number of the variable if it was made with `let`.
    pub(crate) fn set_global(&mut self, name: Atom, v: Value, strict: bool) -> Res<Option<u32>> {
        if let Some(&i) = self.lexical_index.get(&name) {
            let (old, constant) = self.lexicals[i as usize];
            if old.is_empty() {
                return Err(self.uninitialized(name));
            }
            if constant {
                return Err(self.type_error("Assignment to constant variable."));
            }
            self.lexicals[i as usize].0 = v;
            return Ok(Some(i));
        }
        let g = self.global;
        if let Some((slot, attrs)) = self.heap.shapes.find(self.heap[g].shape, name.into()) {
            if attrs & (W | ACCESSOR) == W && !self.heap[g].slots[slot].is_empty() {
                self.heap.touch(g);
                self.heap[g].slots[slot] = v;
                return Ok(None);
            }
        }
        if strict && !self.has_property(g, name.into())? {
            return Err(self.not_defined(name));
        }
        let ok = self.set_with(g, name.into(), v, Value::Obj(self.global_this))?;
        if !ok && strict {
            return Err(self.assign_error(g, name.into()));
        }
        Ok(None)
    }

    fn init_global(&mut self, name: Atom, v: Value) -> Res<()> {
        match self.lexical_index.get(&name) {
            Some(&i) => {
                self.lexicals[i as usize].0 = v;
                Ok(())
            }
            None => self.set_global(name, v, false).map(drop),
        }
    }

    /// GlobalDeclarationInstantiation (§16.1.7).
    fn declare_globals(&mut self, code: &Code) -> Res<()> {
        let g = self.global;
        let names = &code.globals;
        let taken = |vm: &mut Vm, n: Atom| {
            let n = vm.heap.atoms.get(n).to_string();
            Err(vm.syntax_error(format!("Identifier '{n}' has already been declared")))
        };
        for &(n, _) in &names.lexical {
            let own = self.get_own(g, n.into())?;
            // Variables made by `var` cannot be deleted.
            if self.lexical_index.contains_key(&n) || own.is_some_and(|p| p.attrs & C == 0) {
                return taken(self, n);
            }
        }
        for &n in names.vars.iter().chain(&names.functions) {
            if self.lexical_index.contains_key(&n) {
                return taken(self, n);
            }
        }
        self.check_functions(&names.functions)?;
        for &n in &names.vars {
            if self.get_own(g, n.into())?.is_none() {
                self.define_or_throw(g, n.into(), Desc::data(Value::Undefined, W | E))?;
            }
        }
        for &(n, constant) in &names.lexical {
            self.lexical_index.insert(n, self.lexicals.len() as u32);
            self.lexicals.push((Value::Empty, constant));
        }
        // Cached lookups may have found properties that are now hidden.
        self.heap.epoch += !names.lexical.is_empty() as u32;
        Ok(())
    }
    fn check_functions(&mut self, names: &[Atom]) -> Res<()> {
        for &n in names {
            if !self.can_declare_function(n)? {
                let n = self.heap.atoms.get(n).to_string();
                return Err(self.type_error(format!("Identifier '{n}' cannot be declared as a global function")));
            }
        }
        Ok(())
    }
    fn can_declare_function(&mut self, n: Atom) -> Res<bool> {
        let g = self.global;
        Ok(match self.get_own(g, n.into())? {
            None => self.is_extensible(g)?,
            Some(p) => p.attrs & C != 0 || !p.is_accessor() && p.attrs & (W | E) == W | E,
        })
    }
    fn define_global_function(&mut self, n: Atom, f: Value, deletable: bool) -> Res<()> {
        let g = self.global;
        let own = self.get_own(g, n.into())?;
        let d = if own.is_none_or(|p| p.attrs & C != 0) {
            Desc::data(f, W | E | if deletable { C } else { 0 })
        } else {
            Desc::value(f)
        };
        self.define_or_throw(g, n.into(), d)?;
        self.set(g, n, f)
    }

    fn declare_eval_var(&mut self, env: EnvId, depth: u16, name: Atom, f: Option<Value>) -> Res<()> {
        if depth == u16::MAX {
            let g = self.global;
            if let Some(f) = f {
                return self.define_global_function(name, f, true);
            }
            if self.get_own(g, name.into())?.is_none() {
                self.define_or_throw(g, name.into(), Desc::data(Value::Undefined, WEC))?;
            }
            return Ok(());
        }
        let e = self.outer_env(env, depth);
        let o = match self.heap.envs[e.i()].vars[0] {
            Value::Obj(o) => o,
            _ => {
                let o = self.new_with(None, Kind::Ordinary);
                self.heap.touch_env(e).vars[0] = Value::Obj(o);
                o
            }
        };
        match f {
            Some(f) => self.put(o, name.into(), f, WEC),
            None if self.slot(o, name.into()).is_none() => self.put(o, name.into(), Value::Undefined, WEC),
            None => {}
        }
        Ok(())
    }

    /// Whether a `with` object or the variables of `eval` code have a name.
    pub(crate) fn dynamic_find(&mut self, o: Value, name: Atom) -> Res {
        let Value::Obj(id) = o else { return Ok(Value::Undefined) };
        if !self.has_property(id, name.into())? {
            return Ok(Value::Undefined);
        }
        if self.proto_of(id).is_some() || matches!(self.heap[id].kind, Kind::Proxy { .. }) {
            if let Value::Obj(u) = self.get(id, PropKey::Sym(SYM_UNSCOPABLES))? {
                let hidden = self.get(u, name)?;
                if self.truthy(hidden) {
                    return Ok(Value::Undefined);
                }
            }
        }
        Ok(o)
    }

    // ---- property access ----------------------------------------------

    pub(crate) fn get_prop(&mut self, code: &Code, v: Value, name: Atom, c: u16) -> Res {
        self.get_named(v, name, code.caches.get(c as usize))
    }
    fn get_named(&mut self, v: Value, name: Atom, site: Option<&Cell<Cache>>) -> Res {
        let key = PropKey::Str(name);
        let start = match v {
            Value::Obj(o) => o,
            _ => match self.proto_of_primitive(v) {
                Some(p) => p,
                None => return self.get_v(v, key),
            },
        };
        let first = &self.heap.objs[start.i()];
        let shape = first.shape;
        let place = (shape.0.wrapping_mul(0x9E37_79B1) ^ name.0.wrapping_mul(0x85EB_CA77)) as usize >> 7 & 2047;
        let (known, cache) = self.heap.places[place];
        // Some have members that no shape knows of.
        let plain = name != a::LENGTH && !matches!(first.kind, Kind::Host(_) | Kind::Proxy { .. } | Kind::Module(_) | Kind::TypedArray(_));
        if known == name.0 && cache.shape == shape.0 && plain {
            let found = match cache.holder {
                OWN => first.slots[(cache.slot & !GETTER) as usize],
                _ if cache.epoch != self.heap.epoch => Value::Empty,
                NOWHERE => return Ok(Value::Undefined),
                h => self.heap.objs[h as usize].slots[(cache.slot & !GETTER) as usize],
            };
            if !found.is_empty() && cache.slot & GETTER == 0 {
                if let Some(site) = site {
                    site.set(cache);
                }
                return Ok(found);
            }
        }
        // A shape that belongs to one object changes without notice, unless
        // the object is a prototype.
        let stable = !self.heap.shapes.get(shape).unique;
        let mut cacheable = stable || first.is_proto;
        if !cacheable && (matches!(first.kind, Kind::Native(_)) || !matches!(v, Value::Obj(_))) {
            // Constructors of the platform hardly change, so they may be as
            // particular about it as prototypes, such as those of strings.
            self.heap[start].is_proto = true;
            cacheable = true;
        }
        let mut cur = start;
        loop {
            let obj = &self.heap.objs[cur.i()];
            match &obj.kind {
                Kind::Array { len, .. } if name == a::LENGTH => return Ok(Value::Num(*len as f64)),
                Kind::Proxy { .. } | Kind::Module(_) | Kind::Host(_) => return self.get_with(start, key, v),
                Kind::String(_) if name == a::LENGTH => return self.get_with(start, key, v),
                Kind::TypedArray(_) if self.numeric_key(key).is_some() => return Ok(Value::Undefined),
                _ => {}
            }
            if let Some((slot, attrs)) = self.heap.shapes.find(obj.shape, key) {
                let found = obj.slots[slot];
                if found.is_empty() {
                    return self.get_with(start, key, v);
                }
                let getter = (attrs & ACCESSOR != 0).then(|| self.accessor_parts(found).0);
                if cacheable && !matches!(getter, Some(Value::Undefined)) {
                    let holder = if cur == start && stable { OWN } else { cur.0 };
                    let slot = slot as u32 | if getter.is_some() { GETTER } else { 0 };
                    let cache = Cache { shape: shape.0, holder, slot, epoch: self.heap.epoch };
                    self.heap.places[place] = (name.0, cache);
                    if let Some(site) = site {
                        site.set(cache);
                    }
                }
                return match getter {
                    None => Ok(found),
                    Some(Value::Undefined) => Ok(Value::Undefined),
                    Some(f) => self.call(f, v, &[]),
                };
            }
            match self.heap.shapes.get(obj.shape).proto {
                Some(p) => cur = p,
                None => {
                    if cacheable {
                        self.heap.places[place] = (name.0, Cache { shape: shape.0, holder: NOWHERE, slot: 0, epoch: self.heap.epoch });
                    }
                    return Ok(Value::Undefined);
                }
            }
        }
    }

    /// Gives a new object a property.
    pub(crate) fn init_prop(&mut self, code: &Code, o: Value, name: Atom, v: Value, c: u16) -> Res<()> {
        let Value::Obj(id) = o else { return Ok(()) };
        self.heap.touch(id);
        let obj = &mut self.heap.objs[id.i()];
        let cache = code.caches.get(c as usize);
        if let Some(cache) = cache.map(Cell::get) {
            if cache.shape == obj.shape.0 {
                obj.slots.push(v);
                obj.shape = ShapeId(cache.epoch);
                self.heap.allocated += 16;
                return Ok(());
            }
        }
        let (old, n) = (obj.shape, obj.slots.len());
        if matches!(obj.kind, Kind::Ordinary) {
            self.heap.shapes.named = true;
            self.put(id, name.into(), v, WEC);
            self.heap.shapes.named = false;
        } else {
            self.create(id, name, v)?;
        }
        let obj = &self.heap.objs[id.i()];
        let fresh = obj.slots.len() == n + 1 && !obj.is_proto && !self.heap.shapes.get(old).unique;
        if let (Some(cache), true) = (cache, fresh && !self.heap.shapes.get(obj.shape).unique) {
            cache.set(Cache { shape: old.0, holder: ADD, slot: 0, epoch: obj.shape.0 });
        }
        Ok(())
    }

    pub(crate) fn set_prop(&mut self, code: &Code, o: Value, name: Atom, v: Value, c: u16) -> Res<()> {
        let key = PropKey::Str(name);
        let Value::Obj(id) = o else { return self.set_on_primitive(o, key, v, code.strict) };
        let numeric = matches!(self.heap[id].kind, Kind::TypedArray(_)) && self.numeric_key(key).is_some();
        self.heap.touch(id);
        let obj = &mut self.heap.objs[id.i()];
        let special = match &obj.kind {
            Kind::Array { .. } | Kind::String(_) => name == a::LENGTH,
            Kind::TypedArray(_) => numeric,
            Kind::Proxy { .. } | Kind::Module(_) | Kind::Host(_) => true,
            _ => false,
        };
        if !special {
            let old = obj.shape;
            let stable = !self.heap.shapes.get(old).unique;
            match self.heap.shapes.find(old, key) {
                Some((slot, attrs)) if attrs & (W | ACCESSOR) == W => {
                    obj.slots[slot] = v;
                    if let (Some(cache), true) = (code.caches.get(c as usize), stable) {
                        cache.set(Cache { shape: old.0, holder: OWN, slot: slot as u32, epoch: 0 });
                    }
                    return Ok(());
                }
                None if obj.extensible && self.can_add(id, key) => {
                    self.heap.shapes.named = c != NO_CACHE;
                    self.put(id, key, v, WEC);
                    self.heap.shapes.named = false;
                    let obj = &self.heap[id];
                    let new = obj.shape;
                    if let (Some(cache), true) = (code.caches.get(c as usize), stable && !obj.is_proto) {
                        if !self.heap.shapes.get(new).unique {
                            cache.set(Cache { shape: old.0, holder: ADD, slot: self.heap.epoch, epoch: new.0 });
                        }
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
        if !self.set_with(id, key, v, o)? && code.strict {
            return Err(self.assign_error(id, key));
        }
        Ok(())
    }
    /// Whether nothing on the prototype chain gets in the way of a new
    /// property.
    pub(crate) fn can_add(&self, o: ObjId, key: PropKey) -> bool {
        let mut p = self.proto_of(o);
        while let Some(x) = p {
            let obj = &self.heap.objs[x.i()];
            let odd = matches!(
                obj.kind,
                Kind::Proxy { .. } | Kind::Module(_) | Kind::Host(_) | Kind::TypedArray(_) | Kind::String(_) | Kind::Array { .. }
            );
            if odd && x != self.p(P::Array) || self.heap.shapes.find(obj.shape, key).is_some_and(|(_, a)| a & (W | ACCESSOR) != W) {
                return false;
            }
            p = self.heap.shapes.get(obj.shape).proto;
        }
        true
    }

    fn set_on_primitive(&mut self, o: Value, key: PropKey, v: Value, strict: bool) -> Res<()> {
        let Some(p) = self.proto_of_primitive(o) else {
            let what = if matches!(o, Value::Null) { "null" } else { "undefined" };
            let k = self.key_text(key);
            return Err(self.type_error(format!("Cannot set properties of {what} (setting '{k}')")));
        };
        let own = match (o, key) {
            (Value::Str(s), PropKey::Index(i)) => (i as usize) < self.heap.str_len(s),
            (Value::Str(_), PropKey::Str(a::LENGTH)) => true,
            _ => false,
        };
        if own || !self.set_with(p, key, v, o)? {
            if strict {
                let k = self.key_text(key);
                let (t, w) = (self.heap.atoms.get(self.type_name(o)).to_string(), self.describe(o));
                return Err(self.type_error(format!("Cannot create property '{k}' on {t} '{}'", w.trim_matches('"'))));
            }
        }
        Ok(())
    }

    pub(crate) fn get_elem(&mut self, o: Value, k: Value) -> Res {
        if let (Value::Obj(x), Value::Str(s)) = (o, k) {
            if matches!(self.heap.objs[x.i()].kind, Kind::Ordinary) {
                let key = self.heap.str_key(s);
                if let PropKey::Str(name) = key {
                    let obj = &self.heap.objs[x.i()];
                    if let Some((slot, attrs)) = self.heap.shapes.find(obj.shape, key) {
                        let v = obj.slots[slot];
                        if attrs & ACCESSOR == 0 && !v.is_empty() {
                            return Ok(v);
                        }
                    }
                    return self.get_named(o, name, None);
                }
            }
        }
        if o.is_nullish() {
            let what = if matches!(o, Value::Null) { "null" } else { "undefined" };
            let k = if k.as_obj().is_some() { "[object]".into() } else { self.describe(k) };
            return Err(self.type_error(format!("Cannot read properties of {what} (reading '{}')", k.trim_matches('"'))));
        }
        match self.to_key(k)? {
            PropKey::Str(name) if matches!(o, Value::Obj(_)) => self.get_named(o, name, None),
            key => self.get_v(o, key),
        }
    }
    pub(crate) fn set_elem_op(&mut self, o: Value, k: Value, v: Value, strict: bool) -> Res<()> {
        if o.is_nullish() {
            let what = if matches!(o, Value::Null) { "null" } else { "undefined" };
            let k = if k.as_obj().is_some() { "[object]".into() } else { self.describe(k) };
            return Err(self.type_error(format!("Cannot set properties of {what} (setting '{}')", k.trim_matches('"'))));
        }
        let key = self.to_key(k)?;
        let Value::Obj(id) = o else { return self.set_on_primitive(o, key, v, strict) };
        if self.adds_simply(id, key) {
            self.put(id, key, v, WEC);
            return Ok(());
        }
        if !self.set_with(id, key, v, o)? && strict {
            return Err(self.assign_error(id, key));
        }
        Ok(())
    }
    pub(crate) fn delete_op(&mut self, o: ObjId, k: PropKey, strict: bool) -> Res<bool> {
        if strict {
            return self.delete_or_throw(o, k).map(|_| true);
        }
        self.delete(o, k)
    }

    /// Whether an assignment does nothing but add a property.
    fn adds_simply(&self, o: ObjId, key: PropKey) -> bool {
        let obj = &self.heap.objs[o.i()];
        !matches!(key, PropKey::Index(_))
            && matches!(obj.kind, Kind::Ordinary)
            && obj.extensible
            && self.heap.shapes.find(obj.shape, key).is_none()
            && self.can_add(o, key)
    }

    /// The object that `super.x` is looked up on.
    pub(crate) fn home_proto(&mut self, code: &Code) -> Res<Option<ObjId>> {
        let mut f = self.frames.last().map(|f| f.func);
        if code.kind == FuncKind::Arrow || self.home_of(f).is_none() {
            f = self.enclosing_method(f);
        }
        match self.home_of(f) {
            Some(h) => self.get_proto(h),
            None => Err(self.syntax_error("'super' keyword unexpected here")),
        }
    }
    fn enclosing_method(&self, f: Option<ObjId>) -> Option<ObjId> {
        let Kind::Closure(c) = &self.heap[f?].kind else { return None };
        let tree = &c.unit.tree;
        let scope = tree.scope(c.func.scope.get()).parent;
        self.special_value(tree, scope, c.env, a::P_CALLEE)?.as_obj()
    }
    fn home_of(&self, f: Option<ObjId>) -> Option<ObjId> {
        match &self.heap[f?].kind {
            Kind::Closure(c) => c.home,
            _ => None,
        }
    }

    pub(crate) fn push_elem(&mut self, o: Value, v: Value) {
        let Value::Obj(o) = o else { return };
        self.heap.touch(o);
        let obj = &mut self.heap.objs[o.i()];
        if let (Kind::Array { len, .. }, Elems::Dense(e)) = (&mut obj.kind, &mut obj.elems) {
            crate::object::make_room(e, e.len() + 1);
            e.push(v);
            *len += 1;
            self.heap.allocated += 16;
        }
    }
    /// Adds an element right after the last one of an ordinary array. False if
    /// it takes more than that.
    pub(crate) fn append(&mut self, o: Value, k: Value, v: Value) -> bool {
        let (Value::Obj(o), Value::Num(k)) = (o, k) else { return false };
        self.heap.touch(o);
        let obj = &mut self.heap.objs[o.i()];
        let plain = obj.extensible && !obj.is_proto && !self.indexed_protos;
        if let (Kind::Array { len, fixed: false }, Elems::Dense(e), true) = (&mut obj.kind, &mut obj.elems, plain) {
            if *len as f64 == k && e.len() == *len as usize && *len < u32::MAX - 1 {
                crate::object::make_room(e, e.len() + 1);
                e.push(v);
                *len += 1;
                self.heap.allocated += 16;
                return true;
            }
        }
        false
    }
    /// The items of an array that a program cannot have seen yet.
    pub(crate) fn array_items(&self, a: Value) -> Vec<Value> {
        match a {
            Value::Obj(o) => match &self.heap[o].elems {
                Elems::Dense(v) => v.iter().map(|v| if v.is_empty() { Value::Undefined } else { *v }).collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// The enumerable properties of an ordinary object, if none has an
    /// accessor, a symbol or an index for a name.
    pub(crate) fn plain_props(&self, o: ObjId) -> Option<Vec<(PropKey, Value)>> {
        let obj = &self.heap.objs[o.i()];
        if !matches!((&obj.kind, &obj.elems), (Kind::Ordinary, Elems::Dense(e)) if e.is_empty()) {
            return None;
        }
        let keys = self.heap.shapes.plain_keys(obj.shape)?;
        let get = |(k, slot): (PropKey, usize)| Some((k, obj.slots[slot])).filter(|p| !p.1.is_empty());
        keys.into_iter().map(get).collect()
    }

    /// Whether an object is an ordinary one, and only has enumerable data
    /// named by strings.
    pub(crate) fn is_record(&self, o: ObjId) -> bool {
        let obj = &self.heap.objs[o.i()];
        matches!((&obj.kind, &obj.elems), (Kind::Ordinary, Elems::Dense(e)) if e.is_empty())
            && self.heap.shapes.is_plain(obj.shape)
            && obj.slots.iter().all(|v| !v.is_empty())
    }

    /// Adds all properties of one simple object to another, which has none of
    /// them yet, or assigns them. Does nothing if that isn't simple.
    pub(crate) fn take_all(&mut self, to: ObjId, from: ObjId, assign: bool) -> bool {
        let target = &self.heap.objs[to.i()];
        if to == from || !matches!(target.kind, Kind::Ordinary) || !target.extensible || target.is_proto || !self.is_record(from) {
            return false;
        }
        let (a, b) = (self.heap.objs[from.i()].shape, target.shape);
        if self.heap.shapes.get(a).len == 0 {
            return true;
        }
        let stable = !self.heap.shapes.get(a).unique && !self.heap.shapes.get(b).unique;
        let epoch = if assign { self.heap.epoch } else { 0 };
        let known = if stable { self.heap.shapes.find_joined(a, b, epoch) } else { None };
        let shape = match known {
            Some(s) => s,
            None => {
                let n = self.heap.shapes.get(a).len as usize;
                for i in 0..n {
                    let (k, _) = self.heap.shapes.key_at(a, i);
                    if self.heap.shapes.find(b, k).is_some() || assign && !self.can_add(to, k) {
                        return false;
                    }
                }
                let mut s = b;
                for i in 0..n {
                    let (k, _) = self.heap.shapes.key_at(a, i);
                    s = self.heap.shapes.with(s, k, WEC);
                }
                if stable && !self.heap.shapes.get(s).unique {
                    self.heap.shapes.note_joined(a, b, epoch, s);
                }
                s
            }
        };
        let new = std::mem::take(&mut self.heap.objs[from.i()].slots);
        let target = self.heap.touch(to);
        target.shape = shape;
        target.slots.extend_from_slice(&new);
        self.heap.allocated += new.len() * 16;
        self.heap.objs[from.i()].slots = new;
        true
    }

    /// Copies enumerable own properties, as `...` does.
    pub fn copy_props(&mut self, to: ObjId, from: Value, skip: &[PropKey]) -> Res<()> {
        if from.is_nullish() {
            return Ok(());
        }
        let from = self.to_object(from)?;
        let target = &self.heap.objs[to.i()];
        if matches!(target.kind, Kind::Ordinary) && target.extensible && !target.is_proto {
            if skip.is_empty() && self.take_all(to, from, false) {
                return Ok(());
            }
            if let Some(all) = self.plain_props(from) {
                for (k, v) in all {
                    if !skip.contains(&k) {
                        self.put(to, k, v, WEC);
                    }
                }
                return Ok(());
            }
        }
        for k in self.own_keys(from)? {
            if skip.contains(&k) {
                continue;
            }
            if let Some(p) = self.get_own(from, k)? {
                if p.attrs & E != 0 {
                    let v = self.get(from, k)?;
                    self.create(to, k, v)?;
                }
            }
        }
        Ok(())
    }

    // ---- functions and classes ----------------------------------------

    pub(crate) fn set_function_name(&mut self, f: Value, k: Value, prefix: u8) -> Res<()> {
        let Value::Obj(f) = f else { return Ok(()) };
        let mut name = match k {
            Value::Obj(g) if prefix == 3 => self.slot(g, a::NAME.into()).map_or(Value::Undefined, |p| p.value),
            Value::Sym(s) => match self.heap.syms[s.i()].description.clone() {
                Some(d) if self.heap.syms[s.i()].private => self.new_str(d),
                Some(d) => self.new_str(format!("[{d}]")),
                None => self.atom_value(a::EMPTY),
            },
            k => Value::Str(self.to_string(k)?),
        };
        if prefix == 1 || prefix == 2 {
            let n = self.text(name);
            name = self.new_str(format!("{} {n}", if prefix == 1 { "get" } else { "set" }));
        }
        if let Kind::Closure(c) = &self.heap[f].kind {
            // A class can have a static member called `name`.
            let own = self.heap.shapes.find(self.heap[f].shape, a::NAME.into());
            if c.class.is_some() && !matches!(own, Some((1, C)) if matches!(self.heap[f].slots[1], Value::Str(s) if self.heap.str_len(s) == 0)) {
                return Ok(());
            }
        }
        self.put(f, a::NAME.into(), name, C);
        Ok(())
    }

    fn new_class(&mut self, code: &Rc<Code>, i: u32, parent: Option<Value>, env: EnvId) -> Res<(ObjId, ObjId)> {
        let info = &code.classes[i as usize];
        let function = self.p(P::Function);
        let (proto_parent, parent_class) = match parent {
            None => (Some(self.p(P::Object)), function),
            Some(Value::Null) => (None, function),
            Some(p) => {
                if !self.is_constructor(p) {
                    let what = self.describe(p);
                    return Err(self.type_error(format!("Class extends value {what} is not a constructor or null")));
                }
                let Value::Obj(p) = p else { return Err(Value::Undefined) };
                match self.get(p, a::PROTOTYPE)? {
                    Value::Obj(x) => (Some(x), p),
                    Value::Null => (None, p),
                    v => {
                        let what = self.describe(v);
                        return Err(self.type_error(format!("Class extends value does not have valid prototype property {what}")));
                    }
                }
            }
        };
        let proto = self.new_prototype(proto_parent);
        let func = info.constructor.clone().unwrap_or_else(|| self.empty_func.clone());
        let c = Closure {
            realm: self.realm,
            unit: code.unit.clone(),
            code: func.code.get().cloned(),
            env,
            home: Some(proto),
            class: Some(Box::new(ClassPart {
                fields: Vec::new(),
                range: (info.start, info.end),
                default_constructor: info.constructor.is_none(),
                derived: parent.is_some(),
            })),
            func,
        };
        let length = c.func.length() as f64;
        let f = self.new_with(Some(parent_class), Kind::Closure(Box::new(c)));
        let name = self.atom_value(info.name);
        self.put(f, a::LENGTH.into(), Value::Num(length), C);
        self.put(f, a::NAME.into(), name, C);
        self.put(f, a::PROTOTYPE.into(), Value::Obj(proto), 0);
        self.put(proto, a::CONSTRUCTOR.into(), Value::Obj(f), WC);
        Ok((f, proto))
    }

    pub(crate) fn add_field(&mut self, class: Value, field: Field) {
        if let Value::Obj(c) = class {
            if let Kind::Closure(c) = &mut self.heap[c].kind {
                if let Some(c) = &mut c.class {
                    c.fields.push(field);
                }
            }
        }
    }

    fn template_object(&mut self, t: &TemplateParts) -> Value {
        if let Some(o) = t.object.get() {
            return Value::Obj(ObjId(o));
        }
        let mut lists = Vec::new();
        for raw in [true, false] {
            let n = t.raw.len();
            let items = (0..n).map(|i| {
                let a = if raw { Some(t.raw[i]) } else { t.cooked[i] };
                a.map_or(Value::Undefined, |a| self.atom_value(a))
            });
            let items: Vec<Value> = items.collect();
            let o = self.new_array(Vec::new());
            for (i, v) in items.into_iter().enumerate() {
                self.put(o, PropKey::Index(i as u32), v, E);
            }
            if let Some(&raw) = lists.first() {
                self.put(o, a::RAW.into(), Value::Obj(raw), 0);
            }
            if let Kind::Array { fixed, .. } = &mut self.heap[o].kind {
                *fixed = true;
            }
            self.heap[o].extensible = false;
            lists.push(o);
        }
        let o = lists[1];
        self.permanent.push(Value::Obj(o));
        t.object.set(Some(o.0));
        Value::Obj(o)
    }

    pub(crate) fn regex_literal(&mut self, r: &RegexSource) -> Res {
        let (source, flags) = (self.atom_value(r.body), self.atom_value(r.flags));
        let regex = match r.compiled.get() {
            Some(r) => r.clone(),
            None => {
                let (b, f) = (self.heap.atoms.get(r.body).clone(), self.heap.atoms.get(r.flags).clone());
                match Regex::new(&b, &f) {
                    Ok(x) => r.compiled.get_or_init(|| Rc::new(x)).clone(),
                    Err(e) => return Err(self.syntax_error(e)),
                }
            }
        };
        let (Value::Str(source), Value::Str(flags)) = (source, flags) else { return Ok(Value::Undefined) };
        let o = self.new_kind(P::RegExp, Kind::RegExp { source, flags, regex });
        self.put(o, a::LAST_INDEX.into(), Value::Num(0.0), W);
        Ok(Value::Obj(o))
    }

    // ---- iteration ----------------------------------------------------

    /// Whether iterating over a value is walking an array, because nobody has
    /// changed how arrays are iterated.
    pub(crate) fn is_plain_array(&self, o: ObjId) -> bool {
        let obj = &self.heap.objs[o.i()];
        let shape = self.heap.shapes.get(obj.shape);
        if !matches!(obj.kind, Kind::Array { .. }) || shape.proto != Some(self.p(P::Array)) {
            return false;
        }
        let key = PropKey::Sym(SYM_ITERATOR);
        let (array, iterator) = (self.p(P::Array), self.p(P::ArrayIterator));
        if shape.len != 0 && self.heap.shapes.find(obj.shape, key).is_some() {
            return false;
        }
        // Where the two methods are only changes with the prototypes.
        let mut at = self.iteration.get();
        if (at.0, at.1) != (self.heap.epoch, array) {
            let slot = |o: ObjId, k: PropKey| self.heap.shapes.find(self.heap[o].shape, k).map(|(s, _)| s);
            let (Some(x), Some(y)) = (slot(array, key), slot(iterator, a::NEXT.into())) else { return false };
            at = (self.heap.epoch, array, x, y);
            self.iteration.set(at);
        }
        let is = |o: ObjId, slot: usize, f: P| matches!(self.heap.objs[o.i()].slots.get(slot), Some(Value::Obj(x)) if *x == self.p(f));
        is(array, at.2, P::ArrayValues) && is(iterator, at.3, P::ArrayIteratorNext)
    }

    /// Puts the first elements of an array onto the stack, unless it takes more
    /// to know them.
    pub(crate) fn unpack(&mut self, v: Value, to: usize, n: u8) -> bool {
        let Value::Obj(o) = v else { return false };
        if !self.is_plain_array(o) {
            return false;
        }
        let Kind::Array { len, .. } = self.heap.objs[o.i()].kind else { return false };
        let Some(l) = self.heap.objs[o.i()].list() else { return false };
        let n = n as usize;
        if l.len() != len as usize || l.iter().take(n).any(|v| v.is_empty()) {
            return false;
        }
        for i in 0..n {
            self.stack[to + i] = l.get(i).map_or(Value::Undefined, |v| v.solid());
        }
        true
    }

    pub fn iter_open(&mut self, v: Value) -> Res<Iter> {
        if let Value::Obj(o) = v {
            if self.is_plain_array(o) {
                return Ok(Iter { iter: v, next: Value::Empty, index: Value::Num(0.0) });
            }
        }
        let f = self.get_method(v, PropKey::Sym(SYM_ITERATOR))?;
        let Some(f) = f else {
            let what = self.describe(v);
            return Err(self.type_error(format!("{what} is not iterable")));
        };
        self.iter_from(v, f)
    }
    /// The same with a message that quotes the program.
    pub(crate) fn iter_open_at(&mut self, code: &Code, v: Value) -> Res<Iter> {
        if v.is_nullish() {
            let what = if matches!(v, Value::Null) { "null" } else { "undefined" };
            let _ = code;
            return Err(self.type_error(format!("{what} is not iterable")));
        }
        self.iter_open(v)
    }
    /// Starts an iteration with a known `Symbol.iterator` method.
    pub fn iter_from(&mut self, v: Value, method: Value) -> Res<Iter> {
        let iter = self.call(method, v, &[])?;
        let Value::Obj(o) = iter else {
            let what = self.describe(iter);
            return Err(self.type_error(format!("Result of the Symbol.iterator method is not an object: {what}")));
        };
        let next = self.get(o, a::NEXT)?;
        Ok(Iter { iter, next, index: Value::Undefined })
    }
    fn iter_open_async(&mut self, v: Value) -> Res<Iter> {
        if let Some(f) = self.get_method(v, PropKey::Sym(SYM_ASYNC_ITERATOR))? {
            return self.iter_from(v, f);
        }
        let Some(f) = self.get_method(v, PropKey::Sym(SYM_ITERATOR))? else {
            let what = self.describe(v);
            return Err(self.type_error(format!("{what} is not async iterable")));
        };
        let it = self.iter_from(v, f)?;
        let o = self.new_kind(P::AsyncFromSyncIterator, Kind::AsyncFromSync { iter: it.iter, next: it.next });
        let next = self.get(o, a::NEXT)?;
        Ok(Iter { iter: Value::Obj(o), next, index: Value::Undefined })
    }

    /// The next value. Finished iterations, also by an error, need no closing.
    pub fn iter_step(&mut self, it: &mut Iter) -> Res<Option<Value>> {
        let Value::Obj(o) = it.iter else { return Ok(None) };
        if let (Value::Empty, Value::Num(n)) = (it.next, it.index) {
            let obj = &self.heap.objs[o.i()];
            let Kind::Array { len, .. } = obj.kind else { return Ok(None) };
            if n >= len as f64 {
                it.iter = Value::Undefined;
                return Ok(None);
            }
            it.index = Value::Num(n + 1.0);
            return match obj.elem(n as u32) {
                Some(Prop { value, attrs }) if attrs & ACCESSOR == 0 => Ok(Some(value)),
                _ => match self.get(o, PropKey::Index(n as u32)) {
                    Ok(v) => Ok(Some(v)),
                    Err(e) => {
                        it.iter = Value::Undefined;
                        Err(e)
                    }
                },
            };
        }
        let iter = std::mem::replace(&mut it.iter, Value::Undefined);
        if let Value::Obj(f) = it.next {
            // The usual iterators need not wrap their values either.
            let v = if f == self.p(P::ArrayIteratorNext) {
                Some(crate::builtins::array::iterator_step(self, iter)?)
            } else if f == self.p(P::MapIteratorNext) {
                Some(crate::builtins::collections::iterator_step(self, iter, false)?)
            } else if f == self.p(P::SetIteratorNext) {
                Some(crate::builtins::collections::iterator_step(self, iter, true)?)
            } else {
                None
            };
            if let Some(v) = v {
                if v.is_some() {
                    it.iter = iter;
                }
                return Ok(v);
            }
            // Generators need not wrap their values.
            if f == self.p(P::GeneratorNext) {
                if let Some(c) = self.coroutine(o) {
                    if matches!(c.state, GenState::Start | GenState::Suspended) && !c.is_async_generator && c.wait != Wait::Raw {
                        let v = self.resume(o, Resume::Next, Value::Undefined)?;
                        let c = self.coroutine(o).map(|c| (c.state, c.wait));
                        match c {
                            Some((GenState::Suspended, Wait::Raw)) => return self.iter_unpack(it, iter, v),
                            Some((GenState::Suspended, _)) => {
                                it.iter = iter;
                                return Ok(Some(v));
                            }
                            _ => return Ok(None),
                        }
                    }
                }
            }
        }
        let r = self.call(it.next, iter, &[])?;
        self.iter_unpack(it, iter, r)
    }
    fn iter_unpack(&mut self, it: &mut Iter, iter: Value, r: Value) -> Res<Option<Value>> {
        let Value::Obj(r) = r else {
            let what = self.describe(r);
            return Err(self.type_error(format!("Iterator result {what} is not an object")));
        };
        let done = self.get(r, a::DONE)?;
        if self.truthy(done) {
            return Ok(None);
        }
        let v = self.get(r, a::VALUE)?;
        it.iter = iter;
        Ok(Some(v))
    }

    /// Calls the `return` method, if the iteration is not finished.
    pub fn iter_return(&mut self, it: &Iter) -> Res<Option<Value>> {
        if it.iter.is_undefined() || it.next.is_empty() {
            return Ok(None);
        }
        match self.get_method(it.iter, a::RETURN)? {
            Some(f) => self.call(f, it.iter, &[]).map(Some),
            None => Ok(None),
        }
    }
    /// Ends an iteration because of an error, which is passed on.
    pub fn iter_abort(&mut self, it: &Iter, e: Value) -> Value {
        self.keep(e);
        match self.iter_return(it) {
            Err(Value::Empty) => Value::Empty,
            _ => e,
        }
    }
    /// Ends an iteration before its end.
    pub fn iter_close(&mut self, it: &Iter) -> Res<()> {
        match self.iter_return(it)? {
            Some(v) if v.as_obj().is_none() => {
                let what = self.describe(v);
                Err(self.type_error(format!("{what} is not an object")))
            }
            _ => Ok(()),
        }
    }
    /// Collects everything an iterable yields.
    pub fn iter_collect(&mut self, v: Value) -> Res<Vec<Value>> {
        let mut it = self.iter_open(v)?;
        let mut out = Vec::new();
        while let Some(v) = self.iter_step(&mut it)? {
            self.keep(v);
            out.push(v);
        }
        Ok(out)
    }

    /// Ties the elements of `arguments` to the parameters in an environment.
    pub(crate) fn link_arguments(&mut self, arguments: Value, env: EnvId) {
        let Value::Obj(o) = arguments else { return };
        self.heap.touch(o);
        let obj = &mut self.heap.objs[o.i()];
        if let (Kind::Arguments { env: e, mapped }, Elems::Dense(v)) = (&mut obj.kind, &mut obj.elems) {
            *e = env;
            // Reading a hole leads to the parameter.
            for (v, m) in v.iter_mut().zip(mapped) {
                if m.is_some() {
                    *v = Value::Empty;
                }
            }
        }
    }

    /// Adds a method (0), getter (1) or setter (2) of a class or literal. 4 more
    /// means it is enumerable.
    pub(crate) fn define_method(&mut self, o: ObjId, key: PropKey, f: Value, kind: u8) -> Res<()> {
        let attrs = C | if kind & 4 != 0 { E } else { 0 };
        let obj = &self.heap[o];
        let is_new = matches!(obj.kind, Kind::Ordinary | Kind::Closure(_)) && obj.extensible && !matches!(key, PropKey::Index(_)) && self.heap.shapes.find(obj.shape, key).is_none();
        if is_new {
            match kind & 3 {
                0 => self.put(o, key, f, attrs | W),
                k => {
                    let both = if k == 1 { self.accessor(f, Value::Undefined) } else { self.accessor(Value::Undefined, f) };
                    self.put(o, key, both, attrs | ACCESSOR);
                }
            }
            return Ok(());
        }
        let d = match kind & 3 {
            0 => Desc::data(f, attrs | W),
            1 => Desc { get: Some(f), attrs, has: E | C, ..Desc::default() },
            _ => Desc { set: Some(f), attrs, has: E | C, ..Desc::default() },
        };
        self.define_or_throw(o, key, d)
    }

    /// Starts a `for`-`in` loop.
    pub(crate) fn for_in(&mut self, v: Value) -> Res {
        let object = if v.is_nullish() { None } else { Some(self.to_object(v)?) };
        let alone = object.filter(|&o| self.lists_alone(o));
        let keys = match object {
            Some(o) if alone.is_some() => self.listed(o),
            Some(o) => self.for_in_keys(o)?,
            None => Vec::new(),
        };
        let shape = alone.map(|o| self.heap[o].shape);
        let k = Kind::ForIn { object, keys: Box::new(keys), next: 0, seen: Box::new((Default::default(), shape)) };
        Ok(Value::Obj(self.new_with(None, k)))
    }

    fn for_in_keys(&mut self, o: ObjId) -> Res<Vec<PropKey>> {
        let mut keys = self.own_keys(o)?;
        keys.retain(|k| !matches!(k, PropKey::Sym(_)));
        Ok(keys)
    }
    /// Whether `for`-`in` finds nothing but what an object has itself, and that
    /// in its usual place.
    fn lists_alone(&self, o: ObjId) -> bool {
        let usual = |o: ObjId| matches!(self.heap[o].kind, Kind::Ordinary | Kind::Array { .. } | Kind::Closure(_) | Kind::Native(_) | Kind::Error(_));
        let mut at = self.heap.shapes.get(self.heap[o].shape).proto;
        while let Some(p) = at {
            let obj = &self.heap[p];
            let names = self.heap.shapes.any(obj.shape, |k, attrs| attrs & E != 0 && matches!(k, PropKey::Str(_)));
            if !usual(p) || names || !obj.elem_keys().is_empty() {
                return false;
            }
            at = self.heap.shapes.get(obj.shape).proto;
        }
        usual(o)
    }
    /// The names of such an object that can be listed.
    fn listed(&self, o: ObjId) -> Vec<PropKey> {
        let obj = &self.heap[o];
        let mut out: Vec<PropKey> = obj.elem_keys().into_iter().filter(|&i| obj.elem(i).is_some_and(|p| p.attrs & E != 0)).map(PropKey::Index).collect();
        self.heap.shapes.each(obj.shape, |k, attrs| {
            if attrs & E != 0 && matches!(k, PropKey::Str(_)) {
                out.push(k);
            }
        });
        out
    }
    pub(crate) fn for_in_next(&mut self, it: Value) -> Res<Option<Value>> {
        let Value::Obj(it) = it else { return Ok(None) };
        loop {
            let Kind::ForIn { object, keys, next, seen } = &mut self.heap[it].kind else { return Ok(None) };
            let Some(o) = *object else { return Ok(None) };
            if let Some(shape) = seen.1 {
                let Some(&k) = keys.get(*next) else {
                    *object = None;
                    return Ok(None);
                };
                *next += 1;
                let there = match k {
                    PropKey::Index(i) => self.heap[o].elem(i).is_some(),
                    _ => self.heap[o].shape == shape || self.get_own(o, k)?.is_some_and(|p| p.attrs & E != 0),
                };
                if there {
                    return Ok(Some(self.key_value(k)));
                }
                continue;
            }
            if let Some(&k) = keys.get(*next) {
                *next += 1;
                if seen.0.contains_key(&k) {
                    continue;
                }
                let Some(p) = self.get_own(o, k)? else { continue };
                if let Kind::ForIn { seen, .. } = &mut self.heap[it].kind {
                    seen.0.insert(k, ());
                }
                if p.attrs & E == 0 {
                    continue;
                }
                return Ok(Some(self.key_value(k)));
            }
            let p = self.get_proto(o)?;
            let new = match p {
                Some(p) => self.for_in_keys(p)?,
                None => Vec::new(),
            };
            if let Kind::ForIn { object, keys, next, .. } = &mut self.heap[it].kind {
                (*object, **keys, *next) = (p, new, 0);
            }
        }
    }

    /// `ToPrimitive` for natives that sort things out themselves.
    pub fn default_primitive(&mut self, v: Value) -> Res {
        self.to_primitive(v, Hint::Default)
    }
}
