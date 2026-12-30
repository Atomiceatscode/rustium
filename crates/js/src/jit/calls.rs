//! What machine code leaves to Rust without going back to the interpreter:
//! calls, returns, and instructions that take more than a few steps.
//!
//! All frames are on the stack of the `Vm`, so a call does not nest in machine
//! code: it changes the registers over to the new frame and jumps there.

use super::{warm, Entry, FAILED, RETURNED};
use crate::ast::FuncKind;
use crate::atoms as a;
use crate::code::*;
use crate::heap::*;
use crate::interp::{GETTER, OWN};
use crate::vm::*;
use std::cell::Cell;
use std::cmp::Ordering;

/// Leaves, with `Entry::next` for the interpreter.
const EXIT: usize = 0;
/// Goes on with the next instruction. Anything else is where to jump.
const DONE: usize = 1;

impl Entry {
    fn exit(&mut self, pc: usize) -> usize {
        self.next = pc as u32;
        EXIT
    }
    fn fail(&mut self, error: Value) -> usize {
        self.value = error;
        self.next = FAILED;
        EXIT
    }
    /// Notes where things are now that some may have been made.
    #[inline]
    pub fn refresh(&mut self, vm: &mut Vm, env: EnvId) {
        self.objs = vm.heap.objs.as_mut_ptr();
        self.envs = vm.heap.envs.as_ptr();
        self.env = self.envs.wrapping_add(env.i());
    }
    fn done(&mut self, vm: &mut Vm) -> usize {
        let env = vm.frames.last().map_or(NO_ENV, |f| f.env);
        self.refresh(vm, env);
        DONE
    }
    /// Goes on in the innermost frame, which is not the one from before.
    #[inline]
    fn arrive(&mut self, vm: &mut Vm) -> usize {
        self.moved = true;
        let Some(f) = vm.frames.last() else { return self.exit(0) };
        let (pc, base, env) = (f.pc, f.base, f.env);
        // SAFETY: the frame keeps its code.
        let code = unsafe { &*std::rc::Rc::as_ptr(&f.code) };
        self.code = code;
        self.base = base;
        self.regs = &mut vm.stack[base];
        self.caches = code.caches.as_ptr();
        self.refresh(vm, env);
        vm.top = base + code.nregs as usize;
        match warm(vm, code, 1) {
            Some(c) if c.has(pc) => c.inside(pc),
            _ => self.exit(pc),
        }
    }
}

/// Takes note of a call that could not be done in place.
pub extern "win64" fn refuse(e: &mut Entry, pc: u32) {
    // SAFETY: as below.
    unsafe { (*e.code).heat.mix(pc as usize) };
}

/// Runs a call, `new` or `return`.
pub extern "win64" fn call(e: &mut Entry, pc: u32) -> usize {
    // SAFETY: the interpreter made the entry for this very purpose, and uses
    // neither until the code returns.
    let (vm, code) = unsafe { (&mut *e.vm, &*e.code) };
    let pc = pc as usize;
    vm.pc = pc;
    let base = e.base;
    if let Op::Return { s } = code.ops[pc] {
        let v = vm.stack[base + s as usize].solid();
        match vm.frames.last() {
            Some(f) if f.plain && vm.bridge.as_ref().is_some_and(|b| b.landing == f.back) => {
                let (ret, tries) = (f.ret as usize, f.tries);
                vm.tries.truncate(tries);
                vm.frames.truncate(vm.frames.len() - 1);
                if let Some(f) = vm.frames.last() {
                    vm.stack[f.base + ret] = v;
                }
                e.next = super::LANDED;
                return EXIT;
            }
            Some(f) if f.plain => {
                let (ret, tries) = (f.ret as usize, f.tries);
                vm.tries.truncate(tries);
                // Unlike `pop` this moves nothing.
                vm.frames.truncate(vm.frames.len() - 1);
                if let Some(f) = vm.frames.last() {
                    vm.stack[f.base + ret] = v;
                }
            }
            Some(f) if f.entry && !f.construct && f.coroutine.is_none() && f.promise.is_none() => {
                vm.tries.truncate(f.tries);
                vm.frames.truncate(vm.frames.len() - 1);
                e.value = v;
                e.next = RETURNED;
                return EXIT;
            }
            _ => {
                if let Some(v) = vm.leave(v) {
                    e.value = v;
                    e.next = RETURNED;
                    return EXIT;
                }
            }
        }
        return e.arrive(vm);
    }
    if vm.heap.wants_collection() || vm.stress {
        return e.exit(pc);
    }
    vm.heap.temps.truncate(e.temps);
    match code.ops[pc] {
        Op::Call { d, f, n } => {
            let at = base + f as usize + 2;
            let Value::Obj(mut id) = vm.stack[at - 2] else { return e.exit(pc) };
            let mut n = n as usize;
            if let Kind::Bound { target, this, args } = &vm.heap.objs[id.i()].kind {
                let target = *target;
                if args.len() <= 16 && matches!(&vm.heap.objs[target.i()].kind, Kind::Closure(c) if c.realm == vm.realm) {
                    // The registers from here on are those of the callee.
                    for i in (at..at + n).rev() {
                        vm.stack[i + args.len()] = vm.stack[i];
                    }
                    vm.stack[at..at + args.len()].copy_from_slice(args);
                    (vm.stack[at - 2], vm.stack[at - 1]) = (Value::Obj(target), *this);
                    (id, n) = (target, n + args.len());
                }
            }
            (id, n) = vm.redirect(id, at, n);
            match &vm.heap.objs[id.i()].kind {
                Kind::Closure(c) if c.realm == vm.realm => match vm.enter(id, at, n, d, Value::Undefined, false) {
                    Ok(()) => e.arrive(vm),
                    Err(x) => e.fail(x),
                },
                Kind::Native(native) if vm.is_local(id, native, vm.stack[at - 1]) && n >= native.required as usize && (native.guard == 0 || vm.is_for(native.guard, vm.stack[at - 1])) => {
                    let native = native.f;
                    (vm.callee, vm.new_target) = (id, Value::Undefined);
                    // SAFETY: as in the interpreter, nothing writes to these
                    // registers before this frame goes on.
                    let args = unsafe { std::slice::from_raw_parts(e.regs.add(f as usize + 2), n) };
                    match native(vm, vm.stack[at - 1], args) {
                        Ok(v) => {
                            vm.stack[base + d as usize] = v;
                            e.done(vm)
                        }
                        Err(x) => e.fail(x),
                    }
                }
                _ => e.exit(pc),
            }
        }
        Op::CallSpread { d, f } => {
            let at = base + f as usize + 2;
            let (Value::Obj(id), Value::Obj(list)) = (vm.stack[at - 2], vm.stack[at]) else { return e.exit(pc) };
            if !vm.is_callable(Value::Obj(id)) {
                return e.exit(pc);
            }
            if vm.is_near(id) {
                if let Some(n) = vm.lay_out(list, at) {
                    return match vm.enter(id, at, n, d, Value::Undefined, false) {
                        Ok(()) => e.arrive(vm),
                        Err(x) => e.fail(x),
                    };
                }
            }
            let args = vm.array_items(Value::Obj(list));
            match vm.call(Value::Obj(id), vm.stack[at - 1], &args) {
                Ok(v) => {
                    vm.stack[base + d as usize] = v;
                    e.done(vm)
                }
                Err(x) => e.fail(x),
            }
        }
        Op::New { d, f, n } => {
            let at = base + f as usize + 2;
            let Value::Obj(id) = vm.stack[at - 2] else { return e.exit(pc) };
            if !vm.is_constructor(Value::Obj(id)) {
                return e.exit(pc);
            }
            match vm.enter_constructor(id, id, at, n as usize, d) {
                Ok(true) => e.arrive(vm),
                Ok(false) => {
                    // SAFETY: as for native functions above.
                    let args = unsafe { std::slice::from_raw_parts(e.regs.add(f as usize + 2), n as usize) };
                    match vm.construct(id, args, id) {
                        Ok(o) => {
                            vm.stack[base + d as usize] = Value::Obj(o);
                            e.done(vm)
                        }
                        Err(x) => e.fail(x),
                    }
                }
                Err(x) => e.fail(x),
            }
        }
        Op::Super { d, f, n } => {
            let at = base + f as usize + 2;
            let (Value::Obj(active), Value::Obj(target)) = (vm.stack[at - 2], vm.stack[at - 1]) else { return e.exit(pc) };
            let entered = vm.super_constructor(active).and_then(|parent| vm.enter_constructor(parent, target, at, n as usize, d));
            match entered {
                Ok(true) => e.arrive(vm),
                Ok(false) => e.exit(pc),
                Err(x) => e.fail(x),
            }
        }
        _ => e.exit(pc),
    }
}

/// Prepares `new` or `super()` with a constructor that has machine code: makes
/// the object and gives where to call it, or 0 if `call` has to do it.
pub extern "win64" fn make(e: &mut Entry, pc: u32) -> usize {
    // SAFETY: as above.
    let (vm, code) = unsafe { (&mut *e.vm, &*e.code) };
    if vm.heap.wants_collection() || vm.stress {
        return 0;
    }
    vm.pc = pc as usize;
    let (at, id, target) = match code.ops[pc as usize] {
        Op::New { f, .. } => {
            let at = e.base + f as usize + 2;
            let Value::Obj(id) = vm.stack[at - 2] else { return 0 };
            (at, id, id)
        }
        Op::Super { f, .. } => {
            let at = e.base + f as usize + 2;
            let (Value::Obj(active), Value::Obj(target)) = (vm.stack[at - 2], vm.stack[at - 1]) else { return 0 };
            let active = &vm.heap.objs[active.i()];
            let (Kind::Closure(_), Some(parent)) = (&active.kind, vm.heap.shapes.get(active.shape).proto) else { return 0 };
            (at, parent, target)
        }
        _ => return 0,
    };
    let Kind::Closure(c) = &vm.heap.objs[id.i()].kind else { return 0 };
    let Some(callee) = &c.code else { return 0 };
    let to = callee.heat.make();
    let frames = vm.frames.len();
    // What it needs is there, or it would have to give all this up again.
    if to == 0 || c.realm != vm.realm || c.is_default() || frames >= vm.frames.capacity() || frames >= MAX_FRAMES || at + callee.nregs as usize + 1024 >= STACK {
        return 0;
    }
    let this = if callee.kind == FuncKind::DerivedConstructor {
        Value::Empty
    } else {
        let t = &vm.heap.objs[target.i()];
        if !matches!(t.kind, Kind::Closure(_)) {
            return 0;
        }
        let Some((slot, attrs)) = vm.heap.shapes.find(t.shape, a::PROTOTYPE.into()) else { return 0 };
        let Value::Obj(proto) = t.slots[slot] else { return 0 };
        if attrs & ACCESSOR != 0 {
            return 0;
        }
        vm.heap.temps.truncate(e.temps);
        let shape = vm.shape_for(Some(proto));
        let o = vm.heap.new_obj(shape, Kind::Ordinary);
        e.objs = vm.heap.objs.as_mut_ptr();
        Value::Obj(o)
    };
    vm.stack[at - 2] = Value::Obj(id);
    vm.stack[at - 1] = this;
    e.value = Value::Obj(target);
    to
}

/// Whether `step` can run an instruction.
pub fn has_step(op: &Op) -> bool {
    use Op::*;
    matches!(
        op,
        AddAny { .. }
            | BinAny { .. }
            | JumpAny { .. }
            | Plus { .. }
            | SetName { .. }
            | LinkArguments { .. }
            | ForIn { .. }
            | ToKey { .. }
            | GetImport { .. }
            | AddField { .. }
            | SetProto { .. }
            | DefineMethod { .. }
            | DynFind { .. }
            | GetDyn { .. }
            | NewTarget { .. }
            | GetProp { .. }
            | SetProp { .. }
            | GetElem { .. }
            | SetElem { .. }
            | InitProp { .. }
            | IterNext { .. }
            | Unpack { .. }
            | ForInNext { .. }
            | Try { .. }
            | EndTry
            | Object { .. }
            | Array { .. }
            | ArrayOf { .. }
            | Push { .. }
            | Closure { .. }
            | PushEnv { .. }
            | PopEnv
            | CloneEnv
            | TypeOf { .. }
            | TypeIs { .. }
            | GetGlobal { .. }
            | GetGlobalOr { .. }
            | ToStr { .. }
            | ToPart { .. }
            | Join { .. }
            | InstanceOf { .. }
            | InitElem { .. }
            | SetGlobal { .. }
            | Regex { .. }
            | SetHome { .. }
            | Iter { is_async: false, full: false, .. }
            | IterClose { .. }
            | IterRest { .. }
            | CheckObjectCoercible { .. }
            | CheckUninit { .. }
            | CheckReturn { .. }
            | CopyProps { .. }
            | RestProps { .. }
            | SuperGet { .. }
            | GetPrivate { .. }
            | SetPrivate { .. }
            | HasPrivate { .. }
            | CallSpread { .. }
            | In { .. }
            | PushHole { .. }
            | Spread { .. }
            | InitFields { .. }
            | DeleteProp { .. }
            | DeleteElem { .. }
    )
}

/// The common instructions have a function of their own each, which does not
/// have to find out what to do. These are their numbers.
#[inline(always)]
fn kind(op: &Op) -> u8 {
    match op {
        Op::Closure { .. } => 1,
        Op::Push { .. } => 2,
        Op::Array { .. } => 3,
        Op::Object { .. } => 4,
        Op::Iter { .. } => 5,
        Op::IterNext { .. } => 6,
        Op::IterClose { .. } => 7,
        Op::PushEnv { .. } => 8,
        Op::PopEnv => 9,
        Op::CloneEnv => 10,
        Op::Try { .. } => 11,
        Op::EndTry => 12,
        Op::ToStr { .. } => 13,
        Op::GetProp { .. } => 14,
        Op::GetElem { .. } => 15,
        Op::SetProp { .. } => 16,
        Op::InitProp { .. } => 17,
        Op::SetElem { .. } => 18,
        Op::Add { .. } => 19,
        Op::TypeOf { .. } => 20,
        Op::Join { .. } => 21,
        Op::ToPart { .. } => 22,
        Op::Unpack { .. } => 23,
        Op::SetGlobal { .. } => 24,
        Op::GetGlobal { .. } => 25,
        Op::InstanceOf { .. } => 26,
        Op::GetPrivate { .. } => 27,
        Op::SetPrivate { .. } => 28,
        Op::In { .. } => 29,
        Op::CallSpread { .. } => 30,
        Op::InitFields { .. } => 31,
        Op::CheckReturn { .. } => 32,
        Op::CheckObjectCoercible { .. } => 33,
        Op::ArrayOf { .. } => 36,
        Op::DeleteProp { .. } => 34,
        Op::InitElem { .. } => 35,
        _ => 0,
    }
}
/// The function that runs an instruction.
pub fn step_of(op: &Op) -> usize {
    let f: extern "win64" fn(&mut Entry, u32) -> usize = match kind(op) {
        1 => step::<1>,
        2 => step::<2>,
        3 => step::<3>,
        4 => step::<4>,
        5 => step::<5>,
        6 => step::<6>,
        7 => step::<7>,
        8 => step::<8>,
        9 => step::<9>,
        10 => step::<10>,
        11 => step::<11>,
        12 => step::<12>,
        13 => step::<13>,
        14 => step::<14>,
        15 => step::<15>,
        16 => step::<16>,
        17 => step::<17>,
        18 => step::<18>,
        19 => step::<19>,
        20 => step::<20>,
        21 => step::<21>,
        22 => step::<22>,
        23 => step::<23>,
        24 => step::<24>,
        25 => step::<25>,
        26 => step::<26>,
        27 => step::<27>,
        28 => step::<28>,
        29 => step::<29>,
        30 => step::<30>,
        31 => step::<31>,
        32 => step::<32>,
        33 => step::<33>,
        34 => step::<34>,
        35 => step::<35>,
        36 => step::<36>,
        _ => step::<0>,
    };
    f as usize
}

/// Runs one instruction like the interpreter would. It is of the kind `K`
/// unless that is 0.
extern "win64" fn step<const K: u8>(e: &mut Entry, pc: u32) -> usize {
    // SAFETY: as above.
    let (vm, code) = unsafe { (&mut *e.vm, &*e.code) };
    let pc = pc as usize;
    vm.pc = pc;
    if vm.heap.wants_collection() || vm.stress {
        return e.exit(pc);
    }
    vm.heap.temps.truncate(e.temps);
    if (K == 0 || kind(&code.ops[pc]) == K) && matches!(code.ops[pc], Op::PushEnv { .. } | Op::PopEnv | Op::CloneEnv) {
        e.moved = true;
    }
    match one::<K>(vm, code, e.base, pc) {
        Ok(After::Next) => e.done(vm),
        Ok(After::Jump) => {
            e.taken = true;
            e.done(vm)
        }
        Ok(After::Leave) => e.exit(pc),
        Err(x) => e.fail(x),
    }
}

/// What to do after an instruction.
enum After {
    Next,
    Jump,
    /// It takes the interpreter to run it.
    Leave,
}

#[inline(always)]
fn one<const K: u8>(vm: &mut Vm, code: &Code, base: usize, pc: usize) -> Result<After, Value> {
    if K != 0 && kind(&code.ops[pc]) != K {
        // SAFETY: `step_of` chose by this instruction, and code never changes.
        unsafe { std::hint::unreachable_unchecked() };
    }
    let r = |vm: &Vm, r: Reg| vm.stack[base + r as usize].read();
    let env = vm.frames.last().map_or(NO_ENV, |f| f.env);
    let (d, v) = match code.ops[pc] {
        Op::Add { d, a, b } => (d, vm.add(r(vm, a), r(vm, b))?),
        Op::Sub { d, a, b }
        | Op::Mul { d, a, b }
        | Op::Div { d, a, b }
        | Op::Mod { d, a, b }
        | Op::Shl { d, a, b }
        | Op::Shr { d, a, b }
        | Op::UShr { d, a, b }
        | Op::And { d, a, b }
        | Op::Or { d, a, b }
        | Op::Xor { d, a, b } => (d, vm.arithmetic(code.ops[pc], r(vm, a), r(vm, b))?),
        Op::Lt { d, a, b } => (d, Value::Bool(vm.compare(r(vm, a), r(vm, b))?.is_some_and(Ordering::is_lt))),
        Op::Gt { d, a, b } => (d, Value::Bool(vm.compare(r(vm, a), r(vm, b))?.is_some_and(Ordering::is_gt))),
        Op::Le { d, a, b } => (d, Value::Bool(vm.compare(r(vm, a), r(vm, b))?.is_some_and(Ordering::is_le))),
        Op::Ge { d, a, b } => (d, Value::Bool(vm.compare(r(vm, a), r(vm, b))?.is_some_and(Ordering::is_ge))),
        Op::JLt { a, b, .. }
        | Op::JNotLt { a, b, .. }
        | Op::JLe { a, b, .. }
        | Op::JNotLe { a, b, .. }
        | Op::JGt { a, b, .. }
        | Op::JNotGt { a, b, .. }
        | Op::JGe { a, b, .. }
        | Op::JNotGe { a, b, .. } => {
            let how = vm.compare(r(vm, a), r(vm, b))?;
            let jumps = match code.ops[pc] {
                Op::JLt { .. } => how.is_some_and(Ordering::is_lt),
                Op::JNotLt { .. } => !how.is_some_and(Ordering::is_lt),
                Op::JLe { .. } => how.is_some_and(Ordering::is_le),
                Op::JNotLe { .. } => !how.is_some_and(Ordering::is_le),
                Op::JGt { .. } => how.is_some_and(Ordering::is_gt),
                Op::JNotGt { .. } => !how.is_some_and(Ordering::is_gt),
                Op::JGe { .. } => how.is_some_and(Ordering::is_ge),
                _ => !how.is_some_and(Ordering::is_ge),
            };
            return Ok(if jumps { After::Jump } else { After::Next });
        }
        Op::Plus { d, s } => (d, Value::Num(vm.to_number(r(vm, s))?)),
        Op::SetName { f, k, prefix } => {
            vm.set_function_name(r(vm, f), r(vm, k), prefix)?;
            return Ok(After::Next);
        }
        Op::LinkArguments { s } => {
            vm.link_arguments(r(vm, s), env);
            return Ok(After::Next);
        }
        Op::ForIn { d, s } => (d, vm.for_in(r(vm, s))?),
        Op::ToKey { d, s } => match r(vm, s) {
            v @ (Value::Str(_) | Value::Num(_) | Value::Sym(_)) => (d, v),
            v => {
                let k = vm.to_key(v)?;
                (d, vm.key_value(k))
            }
        },
        Op::GetImport { d, depth, i, .. } => {
            let e = vm.outer_env(env, depth);
            let mut v = vm.heap.envs[e.i()].vars[i as usize];
            if let Value::Obj(o) = v {
                if let Kind::Import { env, slot } = vm.heap[o].kind {
                    v = vm.heap.envs[env.i()].vars[slot as usize];
                }
            }
            if v.is_empty() {
                return Ok(After::Leave);
            }
            (d, v)
        }
        Op::AddField { o, k, s } => {
            let key = vm.to_key(r(vm, k))?;
            let key = if let Value::Sym(_) = r(vm, k) { r(vm, k) } else { vm.key_value(key) };
            let init = if s == NO_REG { None } else { r(vm, s).as_obj() };
            vm.add_field(r(vm, o), Field { key, init, kind: 3 });
            return Ok(After::Next);
        }
        Op::SetProto { o, s } => {
            if let (Value::Obj(o), p @ (Value::Obj(_) | Value::Null)) = (r(vm, o), r(vm, s)) {
                vm.set_proto(o, p.as_obj())?;
            }
            return Ok(After::Next);
        }
        Op::DefineMethod { o, k, s, kind } => {
            let key = vm.to_key(r(vm, k))?;
            let Value::Obj(o) = r(vm, o) else { return Ok(After::Next) };
            vm.define_method(o, key, r(vm, s), kind)?;
            return Ok(After::Next);
        }
        Op::DynFind { d, depth, name } => {
            let e = vm.outer_env(env, depth);
            (d, vm.dynamic_find(vm.heap.envs[e.i()].vars[0], name)?)
        }
        Op::GetDyn { d, o, name } => {
            let Value::Obj(o) = r(vm, o) else { return Ok(After::Leave) };
            if !vm.has_property(o, name.into())? {
                return Ok(After::Leave);
            }
            (d, vm.get(o, name)?)
        }
        Op::NewTarget { d } => (d, vm.frames.last().map_or(Value::Undefined, |f| f.new_target)),
        Op::GetProp { d, o, name, .. } if name == a::LENGTH && matches!(r(vm, o), Value::Str(_)) => {
            let Value::Str(s) = r(vm, o) else { return Ok(After::Leave) };
            (d, Value::Num(vm.heap.str_len(s) as f64))
        }
        Op::GetProp { d, o, c, name } if matches!(r(vm, o), Value::Str(_)) => {
            let (proto, cache) = (vm.p(P::String), code.caches.get(c as usize).map_or(Cache::default(), Cell::get));
            let holder = if cache.holder == OWN { proto.0 } else { cache.holder };
            let hit = cache.shape == vm.heap[proto].shape.0 && cache.epoch == vm.heap.epoch && cache.slot & GETTER == 0;
            let v = if hit { vm.heap.objs[holder as usize].slots[cache.slot as usize] } else { Value::Empty };
            (d, if v.is_empty() { vm.get_prop(code, r(vm, o), name, c)? } else { v })
        }
        Op::GetProp { d, o, c, name } => {
            // What is here in the cache was not found by machine code because
            // it is a getter.
            let v = r(vm, o);
            let cache = code.caches.get(c as usize).map_or(Cache::default(), Cell::get);
            let known = matches!(v, Value::Obj(o) if vm.heap.objs[o.i()].shape.0 == cache.shape) && cache.epoch == vm.heap.epoch;
            if known && cache.slot & GETTER != 0 && cache.holder != OWN {
                let found = vm.heap.objs[cache.holder as usize].slots[(cache.slot & !GETTER) as usize];
                let get = vm.accessor_parts(found).0;
                if !get.is_undefined() {
                    let v = vm.call(get, v, &[])?;
                    vm.stack[base + d as usize] = v;
                    return Ok(After::Next);
                }
            }
            (d, vm.get_prop(code, v, name, c)?)
        }
        Op::SetProp { o, s, c, name } => {
            vm.set_prop(code, r(vm, o), name, r(vm, s), c)?;
            return Ok(After::Next);
        }
        Op::GetElem { d, o, k } => {
            let (o, k) = (r(vm, o), r(vm, k));
            if let (Value::Str(s), Value::Num(n)) = (o, k) {
                let i = n as u32;
                if let (true, Some(u)) = (i as f64 == n, vm.heap.unit_at(s, i as usize)) {
                    let c = Value::Str(vm.heap.unit_str(u));
                    vm.stack[base + d as usize] = c;
                    return Ok(After::Next);
                }
            }
            (d, vm.get_elem(o, k)?)
        }
        Op::SetElem { o, k, s } => {
            let (o, k, v) = (r(vm, o), r(vm, k), r(vm, s));
            if !vm.append(o, k, v) {
                vm.set_elem_op(o, k, v, code.strict)?;
            }
            return Ok(After::Next);
        }
        Op::InitElem { o, k, s } => {
            let key = vm.to_key(r(vm, k))?;
            if let Value::Obj(o) = r(vm, o) {
                if matches!(vm.heap.objs[o.i()].kind, Kind::Ordinary) && vm.heap.objs[o.i()].extensible {
                    // Its properties are all like that, as it is being made.
                    vm.put(o, key, r(vm, s), WEC);
                } else {
                    vm.create(o, key, r(vm, s))?;
                }
            }
            return Ok(After::Next);
        }
        Op::InitProp { o, s, c, name } => {
            vm.init_prop(code, r(vm, o), name, r(vm, s), c)?;
            return Ok(After::Next);
        }
        Op::Unpack { s, d, n, .. } => {
            let s = r(vm, s);
            return Ok(if vm.unpack(s, base + d as usize, n) { After::Next } else { After::Jump });
        }
        Op::IterNext { it, d, .. } => {
            let mut i = crate::interp::Iter { iter: r(vm, it), next: r(vm, it + 1), index: r(vm, it + 2) };
            let next = vm.iter_step(&mut i);
            vm.stack[base + it as usize] = i.iter;
            vm.stack[base + it as usize + 2] = i.index;
            let v = next?;
            vm.stack[base + d as usize] = v.unwrap_or_default();
            return Ok(if v.is_some() { After::Next } else { After::Jump });
        }
        Op::ForInNext { it, d, .. } => match vm.for_in_next(r(vm, it))? {
            Some(v) => (d, v),
            None => return Ok(After::Jump),
        },
        Op::Try { d, to } => {
            vm.tries.push(TryEntry { to, d, env });
            return Ok(After::Next);
        }
        Op::EndTry => {
            vm.tries.pop();
            return Ok(After::Next);
        }
        Op::Object { d } => (d, Value::Obj(vm.new_object())),
        Op::Array { d, n } => (d, Value::Obj(vm.array_for(n as usize))),
        Op::ArrayOf { d, s, n } => (d, vm.array_of(base + s as usize, n as usize)),
        Op::Push { o, s } => {
            vm.push_elem(r(vm, o), r(vm, s));
            return Ok(After::Next);
        }
        Op::Closure { d, i } => {
            let (func, name) = &code.funcs[i as usize];
            let name = vm.atom_value(*name);
            (d, Value::Obj(vm.new_closure(func.clone(), code.unit.clone(), name, env)))
        }
        Op::SetHome { f, o } => {
            if let (Value::Obj(f), Value::Obj(o)) = (r(vm, f), r(vm, o)) {
                if let Kind::Closure(c) = &mut vm.heap[f].kind {
                    c.home = Some(o);
                }
            }
            return Ok(After::Next);
        }
        Op::PushEnv { .. } | Op::PopEnv | Op::CloneEnv => {
            let new = match code.ops[pc] {
                Op::PushEnv { n, undef } => vm.heap.blank_env(env, n as usize, undef as usize),
                Op::PopEnv => vm.heap.envs[env.i()].parent,
                _ => vm.heap.copy_env(env),
            };
            if let Some(f) = vm.frames.last_mut() {
                f.env = new;
            }
            return Ok(After::Next);
        }
        Op::TypeOf { d, s } => {
            let t = vm.type_name(r(vm, s));
            (d, vm.atom_value(t))
        }
        Op::TypeIs { d, s, t, not } => (d, Value::Bool(vm.is_type(r(vm, s), t) != not)),
        Op::GetGlobal { d, c, name } | Op::GetGlobalOr { d, c, name } => {
            let v = vm.get_global(code, name, c, matches!(code.ops[pc], Op::GetGlobalOr { .. }))?;
            if v.is_empty() {
                return Ok(After::Leave);
            }
            (d, v)
        }
        Op::ToPart { s, template } => (s, vm.to_part(r(vm, s), template)?),
        Op::Join { d, i, f } => (d, vm.join_parts(&code.joins[i as usize], base + f as usize)?),
        Op::ToStr { d, s } => (d, Value::Str(vm.to_string(r(vm, s))?)),
        Op::InstanceOf { d, a, b } => (d, Value::Bool(vm.instance_of(r(vm, a), r(vm, b))?)),
        Op::Iter { d, s, .. } => {
            let it = vm.iter_open_at(code, r(vm, s))?;
            let at = base + d as usize;
            (vm.stack[at], vm.stack[at + 1], vm.stack[at + 2]) = (it.iter, it.next, it.index);
            return Ok(After::Next);
        }
        Op::IterClose { it } => {
            let i = crate::interp::Iter { iter: r(vm, it), next: r(vm, it + 1), index: r(vm, it + 2) };
            vm.stack[base + it as usize] = Value::Undefined;
            let v = vm.iter_return(&i)?;
            if v.is_some_and(|v| v.as_obj().is_none()) {
                let what = vm.describe(v.unwrap_or_default());
                return Err(vm.type_error(format!("{what} is not an object")));
            }
            return Ok(After::Next);
        }
        Op::IterRest { it, d } => {
            let list = vm.new_array(Vec::new());
            vm.stack[base + d as usize] = Value::Obj(list);
            let mut i = crate::interp::Iter { iter: r(vm, it), next: r(vm, it + 1), index: r(vm, it + 2) };
            vm.stack[base + it as usize] = Value::Undefined;
            while let Some(v) = vm.iter_step(&mut i)? {
                vm.push_elem(Value::Obj(list), v);
            }
            return Ok(After::Next);
        }
        // What makes them throw is for the interpreter to tell.
        Op::CheckObjectCoercible { s, .. } => return Ok(if r(vm, s).is_nullish() { After::Leave } else { After::Next }),
        Op::CheckUninit { s } => return Ok(if r(vm, s).is_empty() { After::Next } else { After::Leave }),
        Op::CheckReturn { s, this } => match r(vm, s) {
            Value::Obj(_) => return Ok(After::Next),
            Value::Undefined if !r(vm, this).is_empty() => (s, r(vm, this)),
            _ => return Ok(After::Leave),
        },
        Op::CopyProps { o, s } => {
            if let Value::Obj(o) = r(vm, o) {
                vm.copy_props(o, r(vm, s), &[])?;
            }
            return Ok(After::Next);
        }
        Op::RestProps { d, s, k, n } => {
            let mut skip = Vec::with_capacity(n as usize);
            for i in 0..n {
                skip.push(vm.to_key(r(vm, k + i))?);
            }
            let o = vm.new_object();
            vm.copy_props(o, r(vm, s), &skip)?;
            (d, Value::Obj(o))
        }
        Op::SuperGet { d, k } => {
            let Some(h) = vm.home_proto(code)? else { return Ok(After::Leave) };
            let key = vm.to_key(r(vm, k))?;
            (d, vm.get_with(h, key, r(vm, k + 1))?)
        }
        Op::GetPrivate { d, o, k } => (d, vm.get_private(r(vm, o), r(vm, k))?),
        Op::SetPrivate { o, k, s } => {
            vm.set_private(r(vm, o), r(vm, k), r(vm, s))?;
            return Ok(After::Next);
        }
        Op::HasPrivate { d, o, k } => (d, Value::Bool(vm.has_private(r(vm, o), r(vm, k))?)),
        Op::CallSpread { d, f } => {
            if !vm.is_callable(r(vm, f)) {
                return Ok(After::Leave);
            }
            let args = vm.array_items(r(vm, f + 2));
            (d, vm.call(r(vm, f), r(vm, f + 1), &args)?)
        }
        Op::In { d, a, b } => {
            let Value::Obj(o) = r(vm, b) else { return Ok(After::Leave) };
            let k = vm.to_key(r(vm, a))?;
            (d, Value::Bool(vm.has_property(o, k)?))
        }
        Op::PushHole { o } => {
            vm.push_elem(r(vm, o), Value::Empty);
            return Ok(After::Next);
        }
        Op::Spread { o, s } => {
            let mut it = vm.iter_open(r(vm, s))?;
            while let Some(v) = vm.iter_step(&mut it)? {
                vm.push_elem(r(vm, o), v);
            }
            return Ok(After::Next);
        }
        Op::InitFields { f, o } => {
            if let Value::Obj(f) = r(vm, f) {
                vm.init_fields(f, r(vm, o))?;
            }
            return Ok(After::Next);
        }
        Op::DeleteProp { d, o, name } => {
            let o = vm.to_object(r(vm, o))?;
            (d, Value::Bool(vm.delete_op(o, name.into(), code.strict)?))
        }
        Op::DeleteElem { d, o, k } => {
            let o = vm.to_object(r(vm, o))?;
            let k = vm.to_key(r(vm, k))?;
            (d, Value::Bool(vm.delete_op(o, k, code.strict)?))
        }
        Op::Regex { d, i } => (d, vm.regex_literal(&code.regexes[i as usize])?),
        Op::SetGlobal { s, c, name } => {
            vm.put_global(code, c, name, r(vm, s))?;
            return Ok(After::Next);
        }
        _ => return Ok(After::Leave),
    };
    vm.stack[base + d as usize] = v;
    Ok(After::Next)
}

const _: () = assert!(std::mem::size_of::<Cell<Cache>>() == std::mem::size_of::<Cache>());
