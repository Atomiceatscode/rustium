//! Finds calls of small functions whose work machine code can do in place.
//!
//! Such a function only computes something: nobody can tell whether it ran. So
//! if anything comes up that its machine code does not expect, the interpreter
//! just makes the call from the start, and needs no frame for the function
//! before that. What a call will call is a guess from what is there when the
//! code is made. The code checks it each time.

use super::flow::{self, Set};
use crate::ast::FuncKind;
use crate::atoms::Atom;
use crate::code::*;
use crate::heap::*;
use crate::interp::{GETTER, LEXICAL, OWN};
use crate::vm::Vm;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

/// What to do in place of a call.
pub enum Plan {
    /// A function that makes a number of numbers, by its address.
    Native(usize),
    Script(Script),
}
/// The work of a function written in JavaScript.
pub struct Script {
    pub code: Rc<Code>,
    /// Its instructions up to `return`, for the registers of the caller.
    pub ops: Vec<Op>,
    /// The functions of its own calls.
    pub natives: HashMap<usize, usize>,
    /// The register that is returned.
    pub result: Reg,
    /// Whether it looks at `this`, which has to be an object then.
    pub this: bool,
}

/// The most instructions worth having in several places.
const LONGEST: usize = 40;

/// The calls of `code` that are to be done in place, and what they do.
pub fn plans(vm: &Vm, code: &Code, mixed: &HashSet<u32>) -> HashMap<usize, Plan> {
    let mut plans = HashMap::new();
    let Some(frame) = vm.frames.last().filter(|f| std::ptr::eq(Rc::as_ptr(&f.code), code)) else { return plans };
    for (pc, op) in code.ops.iter().enumerate() {
        let Op::Call { f, n, .. } = *op else { continue };
        if mixed.contains(&(pc as u32)) {
            continue;
        }
        let Some(Value::Obj(o)) = guess(vm, code, pc, f, frame.env, Some(frame.base)) else { continue };
        let plan = match &vm.heap[o].kind {
            Kind::Native(_) => native(vm, o, n).map(Plan::Native),
            Kind::Closure(c) if c.realm == vm.realm => script(vm, c, f, n).map(Plan::Script),
            _ => None,
        };
        plans.extend(plan.map(|p| (pc, p)));
    }
    plans
}

/// Whether the function always gives a number.
pub fn is_number(plan: &Plan) -> bool {
    match plan {
        Plan::Native(_) => true,
        Plan::Script(s) => s.ops.iter().fold(Set::default(), |known, op| flow::after(op, known)).has(s.result),
    }
}

fn native(vm: &Vm, o: ObjId, n: u16) -> Option<usize> {
    match &vm.heap[o].kind {
        Kind::Native(f) if f.arith != 0 && f.takes as u16 == n => Some(f.arith),
        _ => None,
    }
}

/// What a register probably holds before an instruction. `base` is where those
/// of the function are on the stack if it is running.
fn guess(vm: &Vm, code: &Code, pc: usize, r: Reg, env: EnvId, base: Option<usize>) -> Option<Value> {
    let writes = |op: &Op| {
        let mut found = false;
        flow::forget(op, |d| found |= d == r);
        found
    };
    let now = || base.map(|b| vm.stack[b + r as usize].read());
    // Otherwise it is an argument.
    let Some(at) = code.ops[..pc].iter().rposition(writes) else { return now() };
    let property = |c: u16, o: Option<ObjId>, name: Atom| {
        let cache = code.caches.get(c as usize)?.get();
        if cache.slot & GETTER != 0 || cache.shape == 0 {
            return None;
        }
        if cache.holder != OWN {
            return vm.heap.objs.get(cache.holder as usize)?.slots.get(cache.slot as usize).copied();
        }
        let o = vm.heap.objs.get(o?.i())?;
        let (slot, _) = vm.heap.shapes.find(o.shape, name.into())?;
        o.slots.get(slot).copied()
    };
    match code.ops[at] {
        Op::Move { s, .. } => guess(vm, code, at, s, env, base),
        Op::GetEnv { depth, i, .. } | Op::GetEnvChecked { depth, i, .. } => {
            let mut e = env;
            for _ in 0..depth {
                e = vm.heap.envs.get(e.i())?.parent;
            }
            vm.heap.envs.get(e.i())?.vars.get(i as usize).copied()
        }
        Op::GetGlobal { c, name, .. } => {
            let cache = code.caches.get(c as usize)?.get();
            if cache.holder == LEXICAL && cache.shape != 0 {
                return vm.lexicals.get(cache.slot as usize).map(|v| v.0);
            }
            let global = vm.heap.objs.get(vm.global.i())?;
            let (slot, _) = vm.heap.shapes.find(global.shape, name.into())?;
            global.slots.get(slot).copied()
        }
        Op::GetProp { o, c, name, .. } => {
            let o = guess(vm, code, at, o, env, base).and_then(|v| v.as_obj());
            property(c, o, name)
        }
        Op::Closure { .. } => now(),
        _ => None,
    }
}

fn script(vm: &Vm, c: &Closure, f: Reg, n: u16) -> Option<Script> {
    let code = c.code.as_ref()?;
    let end = code.ops.iter().take(LONGEST).position(|op| matches!(op, Op::Return { .. }))?;
    let simple = code.rest.is_none() && code.arguments.is_none() && !code.is_async && !code.is_generator;
    let normal = !matches!(code.kind, FuncKind::Constructor | FuncKind::DerivedConstructor);
    if !simple || !normal || c.class.is_some() || code.nregs > 64 || !code.heat.mixed.borrow().is_empty() {
        return None;
    }
    let base = f + 2;
    let mut plan = Script { code: code.clone(), ops: Vec::with_capacity(end), natives: HashMap::new(), result: 0, this: false };
    // Registers start out undefined, but nobody does that here.
    let mut written: HashSet<Reg> = (0..n.min(code.nparams)).collect();
    for r in n..code.nparams {
        plan.ops.push(Op::Undef { d: base + r });
        written.insert(r);
    }
    for (pc, op) in code.ops[..end].iter().enumerate() {
        let read = |r: Reg| written.contains(&r).then_some(base + r);
        // The arguments have to stay for the interpreter.
        let write = |r: Reg| (r >= n).then_some(base + r);
        macro_rules! same {
            ($($op:ident $d:ident $($s:ident)*;)*) => {
                match *op {
                    $(Op::$op { $d, $($s,)* } => Op::$op { $d: write($d)?, $($s: read($s)?,)* },)*
                    Op::Undef { d } => Op::Undef { d: write(d)? },
                    Op::Null { d } => Op::Null { d: write(d)? },
                    Op::Bool { d, v } => Op::Bool { d: write(d)?, v },
                    Op::Int { d, v } => Op::Int { d: write(d)?, v },
                    Op::Num { d, i } => Op::Num { d: write(d)?, i },
                    Op::Str { d, a } => Op::Str { d: write(d)?, a },
                    Op::GetEnv { d, depth, i } => Op::GetEnv { d: write(d)?, depth, i },
                    Op::GetEnvChecked { d, depth, i, name } => Op::GetEnvChecked { d: write(d)?, depth, i, name },
                    Op::GetGlobal { d, c, name } if c != NO_CACHE => Op::GetGlobal { d: write(d)?, c, name },
                    Op::GetProp { d, o, c, name } if c != NO_CACHE => Op::GetProp { d: write(d)?, o: read(o)?, c, name },
                    Op::AddInt { d, a, v } => Op::AddInt { d: write(d)?, a: read(a)?, v },
                    Op::TypeIs { d, s, t, not } => Op::TypeIs { d: write(d)?, s: read(s)?, t, not },
                    Op::This { d } if code.kind != FuncKind::Arrow => {
                        plan.this = true;
                        Op::Move { d: write(d)?, s: f + 1 }
                    }
                    Op::Call { d, f, n } => {
                        let Value::Obj(o) = guess(vm, code, pc, f, c.env, None)? else { return None };
                        plan.natives.insert(plan.ops.len(), native(vm, o, n)?);
                        read(f)?;
                        for i in 0..n {
                            read(f + 2 + i)?;
                        }
                        Op::Quick { d: write(d)?, f: base + f, n, num: true }
                    }
                    _ => return None,
                }
            };
        }
        let op = same! {
            Move d s; Add d a b; Sub d a b; Mul d a b; Div d a b; Mod d a b; Shl d a b; Shr d a b; UShr d a b;
            And d a b; Or d a b; Xor d a b; Lt d a b; Gt d a b; Le d a b; Ge d a b; StrictEq d a b; StrictNe d a b;
            GetElem d o k; Inc d s; Dec d s; ToNumeric d s; Neg d s; Not d s; BitNot d s;
        };
        flow::forget(&code.ops[pc], |r| {
            written.insert(r);
        });
        plan.ops.push(op);
    }
    let Op::Return { s } = code.ops[end] else { return None };
    plan.result = written.contains(&s).then_some(base + s)?;
    Some(plan)
}

/// Keeps the addresses of the functions from being used again, by which the
/// machine code knows them.
pub fn held(plans: &HashMap<usize, Plan>) -> Vec<Weak<Code>> {
    let code = |p: &Plan| match p {
        Plan::Script(s) => Some(Rc::downgrade(&s.code)),
        Plan::Native(_) => None,
    };
    plans.values().filter_map(code).collect()
}
