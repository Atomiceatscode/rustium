//! What machine code leaves to Rust without going back to the interpreter:
//! calls, returns, and instructions that take more than a few steps.
//!
//! All frames are on the stack of the `Vm`, so a call does not nest in machine
//! code: it changes the registers over to the new frame and jumps there.

use super::{warm, Entry, FAILED, RETURNED};
use crate::atoms as a;
use crate::code::*;
use crate::heap::*;
use crate::interp::{GETTER, OWN};
use crate::vm::*;
use std::cell::Cell;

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

/// Runs a call, `new` or `return`.
pub extern "win64" fn call(e: &mut Entry, pc: u32) -> usize {
    // SAFETY: the interpreter made the entry for this very purpose, and uses
    // neither until the code returns.
    let (vm, code) = unsafe { (&mut *e.vm, &*e.code) };
    let pc = pc as usize;
    vm.pc = pc;
    let base = e.base;
    if let Op::Return { s } = code.ops[pc] {
        let v = vm.stack[base + s as usize].read();
        match vm.frames.last() {
            Some(f) if f.plain => {
                let (ret, tries) = (f.ret as usize, f.tries);
                vm.tries.truncate(tries);
                // Unlike `pop` this moves nothing.
                vm.frames.truncate(vm.frames.len() - 1);
                if let Some(f) = vm.frames.last() {
                    vm.stack[f.base + ret] = v;
                }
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
            let Value::Obj(id) = vm.stack[at - 2] else { return e.exit(pc) };
            match &vm.heap.objs[id.i()].kind {
                Kind::Closure(c) if c.realm == vm.realm => match vm.enter(id, at, n as usize, d, Value::Undefined, false) {
                    Ok(()) => e.arrive(vm),
                    Err(x) => e.fail(x),
                },
                Kind::Native(native) if vm.parked.is_empty() && n as usize >= native.required as usize && (native.guard == 0 || vm.is_for(native.guard, vm.stack[at - 1])) => {
                    let native = native.f;
                    (vm.callee, vm.new_target) = (id, Value::Undefined);
                    // SAFETY: as in the interpreter, nothing writes to these
                    // registers before this frame goes on.
                    let args = unsafe { std::slice::from_raw_parts(e.regs.add(f as usize + 2), n as usize) };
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
        Op::New { d, f, n } => {
            let at = base + f as usize + 2;
            let Value::Obj(id) = vm.stack[at - 2] else { return e.exit(pc) };
            if !vm.is_constructor(Value::Obj(id)) {
                return e.exit(pc);
            }
            match vm.enter_constructor(id, id, at, n as usize, d) {
                Ok(true) => e.arrive(vm),
                Ok(false) => e.exit(pc),
                Err(x) => e.fail(x),
            }
        }
        _ => e.exit(pc),
    }
}

/// Whether `step` can run an instruction.
pub fn has_step(op: &Op) -> bool {
    use Op::*;
    matches!(
        op,
        AddAny { .. }
            | GetProp { .. }
            | SetProp { .. }
            | GetElem { .. }
            | SetElem { .. }
            | InitProp { .. }
            | IterNext { .. }
            | ForInNext { .. }
            | Try { .. }
            | EndTry
            | Object { .. }
            | Array { .. }
            | Push { .. }
            | Closure { .. }
            | PushEnv { .. }
            | PopEnv
            | CloneEnv
            | TypeOf { .. }
            | ToStr { .. }
            | InstanceOf { .. }
            | InitElem { .. }
            | SetGlobal { .. }
            | Regex { .. }
            | SetHome { .. }
    )
}

/// Runs one instruction like the interpreter would.
pub extern "win64" fn step(e: &mut Entry, pc: u32) -> usize {
    // SAFETY: as above.
    let (vm, code) = unsafe { (&mut *e.vm, &*e.code) };
    let pc = pc as usize;
    vm.pc = pc;
    if vm.heap.wants_collection() || vm.stress {
        return e.exit(pc);
    }
    vm.heap.temps.truncate(e.temps);
    if matches!(code.ops[pc], Op::PushEnv { .. } | Op::PopEnv | Op::CloneEnv) {
        e.moved = true;
    }
    match one(vm, code, e.base, pc) {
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

fn one(vm: &mut Vm, code: &Code, base: usize, pc: usize) -> Result<After, Value> {
    let r = |vm: &Vm, r: Reg| vm.stack[base + r as usize].read();
    let env = vm.frames.last().map_or(NO_ENV, |f| f.env);
    let (d, v) = match code.ops[pc] {
        Op::Add { d, a, b } => (d, vm.add(r(vm, a), r(vm, b))?),
        Op::GetProp { d, o, name, .. } if name == a::LENGTH && matches!(r(vm, o), Value::Str(_)) => {
            let Value::Str(s) = r(vm, o) else { return Ok(After::Leave) };
            (d, Value::Num(vm.heap.str_len(s) as f64))
        }
        Op::GetProp { d, o, c, name } if matches!(r(vm, o), Value::Str(_)) => {
            let (proto, cache) = (vm.p(P::String), code.caches.get(c as usize).map_or(Cache::default(), Cell::get));
            let hit = cache.shape == vm.heap[proto].shape.0 && cache.epoch == vm.heap.epoch && cache.slot & GETTER == 0;
            let v = if hit && cache.holder != OWN { vm.heap.objs[cache.holder as usize].slots[cache.slot as usize] } else { Value::Empty };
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
                vm.create(o, key, r(vm, s))?;
            }
            return Ok(After::Next);
        }
        Op::InitProp { o, s, c, name } => {
            vm.init_prop(code, r(vm, o), name, r(vm, s), c)?;
            return Ok(After::Next);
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
        Op::Array { d, n } => (d, Value::Obj(vm.new_array(Vec::with_capacity(n as usize)))),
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
        Op::ToStr { d, s } => (d, Value::Str(vm.to_string(r(vm, s))?)),
        Op::InstanceOf { d, a, b } => (d, Value::Bool(vm.instance_of(r(vm, a), r(vm, b))?)),
        Op::Regex { d, i } => (d, vm.regex_literal(&code.regexes[i as usize])?),
        Op::SetGlobal { s, name } => {
            vm.set_global(name, r(vm, s), code.strict)?;
            return Ok(After::Next);
        }
        _ => return Ok(After::Leave),
    };
    vm.stack[base + d as usize] = v;
    Ok(After::Next)
}

const _: () = assert!(std::mem::size_of::<Cell<Cache>>() == std::mem::size_of::<Cache>());
