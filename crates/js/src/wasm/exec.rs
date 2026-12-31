//! Runs compiled functions.
//!
//! Registers are 64 bits wide. A function's frame starts with its parameters,
//! which its caller has put there, and that is where the results go.

use crate::shared;
use std::time::{Duration, Instant};
use super::compile::more::*;
use super::compile::Code;
use super::ops::*;
use super::*;

/// Why code cannot go on.
pub enum Stop {
    /// Handlers don't see it.
    Trap(Value),
    Throw(Value),
    /// It waits for a promise.
    Pause(Box<Paused>, ObjId),
}

/// Code that will go on later.
pub struct Paused {
    pub registers: Vec<u64>,
    /// The places in frames are relative to the first register.
    frames: Vec<Frame>,
    top: Frame,
    /// Where the result goes, and of what type it is.
    at: usize,
    ty: Rc<FuncType>,
    tail: bool,
}
impl Paused {
    pub fn instances(&self) -> impl Iterator<Item = ObjId> + '_ {
        self.frames.iter().chain([&self.top]).filter_map(|f| Some(f.inst.as_ref()?.object.get()))
    }
}
impl Stop {
    pub fn value(self) -> Value {
        match self {
            Stop::Trap(v) | Stop::Throw(v) => v,
            Stop::Pause(..) => Value::Undefined,
        }
    }
}
type Run<T> = Result<T, Stop>;

#[repr(C)]
pub struct Frame {
    pub pc: *const Ins,
    pub fp: *mut u64,
    pub code: *const Code,
    /// If another instance was called: the one to go back to.
    pub inst: Option<Rc<Instance>>,
    /// Where machine code goes on, if that has called.
    pub back: *const u8,
}

/// How deep functions may call each other.
const DEEPEST: usize = 60_000;

/// What the loop leaves to others.
enum Event {
    Done,
    Stop(Stop),
    /// Calls a function with its first register, perhaps in place of this one.
    Call(ObjId, *mut u64, bool),
}

impl Vm {
    pub fn wasm_trap(&mut self, m: &str) -> Stop {
        Stop::Trap(self.make_error(P::RuntimeError, m))
    }

    /// Where the frame of the next function starts.
    fn free_registers(&mut self) -> *mut u64 {
        self.wasm.ready();
        // SAFETY: `top` is never above the end.
        unsafe { self.wasm.stack.as_mut_ptr().add(self.wasm.top) }
    }

    /// Calls a function with arguments as they are in registers.
    pub(super) fn wasm_call(&mut self, f: ObjId, args: &[u64], results: usize) -> Res<Vec<u64>> {
        self.wasm_start(f, args, results, false).map_err(Stop::value)
    }
    /// Goes on with the result of a promise.
    pub(super) fn wasm_resume(&mut self, p: Paused, v: Res, results: usize) -> Run<Vec<u64>> {
        let base = self.free_registers();
        if self.wasm.top + p.registers.len() + 8 > STACK {
            return Err(Stop::Throw(self.stack_overflow()));
        }
        // SAFETY: there is room.
        unsafe { std::ptr::copy_nonoverlapping(p.registers.as_ptr(), base, p.registers.len()) };
        let Some(inst) = p.top.inst.clone() else { return Ok(Vec::new()) };
        let code = p.top.code;
        self.run_wasm(inst, code, base, true, Some((p, v)))?;
        // SAFETY: as above.
        Ok(unsafe { std::slice::from_raw_parts(base, results) }.to_vec())
    }
    pub(super) fn wasm_start(&mut self, f: ObjId, args: &[u64], results: usize, waits: bool) -> Run<Vec<u64>> {
        self.check_stack().map_err(Stop::Throw)?;
        let base = self.free_registers();
        let need = args.len().max(results);
        if self.wasm.top + need + 8 > STACK {
            return Err(Stop::Throw(self.stack_overflow()));
        }
        // SAFETY: there is room, and all registers have a value.
        unsafe { std::ptr::copy_nonoverlapping(args.as_ptr(), base, args.len()) };
        let r = match self.entity(f) {
            Some(Entity::Func(Func { target: Target::Own(i, n), .. })) => {
                let (i, n) = (i.clone(), *n as usize);
                let code: *const Code = i.module.code(&self.wasm.types, n);
                self.run_wasm(i, code, base, waits, None)
            }
            _ => self.call_outer(f, base),
        };
        match r {
            // SAFETY: as above.
            Ok(()) => Ok(unsafe { std::slice::from_raw_parts(base, results) }.to_vec()),
            Err(s) => Err(s),
        }
    }

    /// Calls a function whose arguments and result are numbers.
    pub(super) fn wasm_quick(&mut self, f: ObjId, args: &[u64]) -> Res<u64> {
        let Some(Entity::Func(Func { target: Target::Own(i, n), .. })) = self.entity(f) else {
            return self.wasm_call(f, args, 1).map(|l| l[0]);
        };
        let (i, n) = (i.clone(), *n as usize);
        self.check_stack()?;
        let base = self.free_registers();
        if self.wasm.top + args.len() + 8 > STACK {
            return Err(self.stack_overflow());
        }
        // SAFETY: there is room, and all registers have a value.
        unsafe { std::ptr::copy_nonoverlapping(args.as_ptr(), base, args.len()) };
        let code: *const Code = i.module.code(&self.wasm.types, n);
        self.run_wasm(i, code, base, false, None).map_err(Stop::value)?;
        // SAFETY: as above.
        Ok(unsafe { *base })
    }

    /// The value of an expression, for a new instance.
    pub(super) fn wasm_init(&mut self, inst: &Rc<Instance>, init: &Init) -> Res<[u64; 2]> {
        match init {
            Init::Value(v) => Ok([*v, 0]),
            Init::Func(i) => Ok([from_obj(self.func_ref(inst, *i as usize)), 0]),
            Init::Code(c) => {
                let base = self.free_registers();
                if self.wasm.top + c.slots as usize + 8 > STACK {
                    return Err(self.stack_overflow());
                }
                self.run_wasm(inst.clone(), &**c, base, false, None).map_err(Stop::value)?;
                // SAFETY: that much room there was.
                Ok(unsafe { [*base, *base.add(1)] })
            }
        }
    }

    /// Calls a function that no module defines.
    fn call_outer(&mut self, f: ObjId, at: *mut u64) -> Run<()> {
        let Some(Entity::Func(func)) = self.entity(f) else { return Err(self.wasm_trap("not a function")) };
        let ty = self.wasm.types.func(func.ty).cloned().unwrap_or_default();
        let count = |l: &[Val]| l.iter().map(|v| v.slots()).sum::<usize>();
        let (n, m) = (count(&ty.params), count(&ty.results));
        let v = match func.target {
            Target::Host(v) => v,
            Target::Suspending(_) => return Err(Stop::Throw(self.make_error(P::SuspendError, "trying to suspend JS frames"))),
            Target::Native(b) => {
                // SAFETY: arguments and results are in the frame of the caller.
                let slots = unsafe { std::slice::from_raw_parts_mut(at, n.max(m)) };
                return strings::run(self, b, slots);
            }
            Target::Own(..) => return Err(self.wasm_trap("not a function of others")),
        };
        // What it calls has registers of its own.
        let before = self.wasm.top;
        // SAFETY: both are in the same allocation.
        let end = unsafe { at.offset_from(self.wasm.stack.as_ptr()) } as usize + n.max(m);
        if end + 8 > STACK {
            return Err(Stop::Throw(self.stack_overflow()));
        }
        self.wasm.top = before.max(end);
        let mark = self.mark();
        let r = if ty.is_plain() {
            self.call_plain(v, &ty, at).map(|()| Vec::new())
        } else {
            // SAFETY: the arguments are below `top`.
            let args = unsafe { std::slice::from_raw_parts(at, n) }.to_vec();
            self.call_script(v, &ty, &args)
        };
        self.wasm.top = before;
        self.release(mark);
        let r = r.map_err(|e| {
            self.keep(e);
            Stop::Throw(e)
        })?;
        for (i, v) in r.into_iter().enumerate() {
            // SAFETY: the results have that much room.
            unsafe { *at.add(i) = v };
        }
        Ok(())
    }
    /// The same if arguments and result are numbers.
    fn call_plain(&mut self, f: Value, ty: &FuncType, at: *mut u64) -> Res<()> {
        self.check_stack()?;
        let mut list = [Value::Undefined; PLAIN];
        for (i, &p) in ty.params.iter().enumerate() {
            // SAFETY: the arguments are there.
            list[i] = self.to_script(p, unsafe { *at.add(i) })?;
        }
        let v = self.call(f, Value::Undefined, &list[..ty.params.len()])?;
        if let Some(&t) = ty.results.first() {
            let v = self.from_script(t, v)?;
            // SAFETY: there is room for the result.
            unsafe { *at = v };
        }
        Ok(())
    }
    fn call_script(&mut self, f: Value, ty: &FuncType, args: &[u64]) -> Res<Vec<u64>> {
        let v = self.ask_script(f, ty, args)?;
        self.from_result(ty, v)
    }
    fn ask_script(&mut self, f: Value, ty: &FuncType, args: &[u64]) -> Res {
        self.check_stack()?;
        let mut list = Vec::with_capacity(ty.params.len());
        let mut i = 0;
        for &p in &ty.params {
            list.push(self.to_script(p, args[i])?);
            i += p.slots();
        }
        if ty.results.iter().any(|&v| v == Val::V128 || matches!(v, Val::Ref(_, h) if self.wasm.types.top(h) == Heap::Exn)) {
            return Err(self.type_error("type incompatibility when transforming from/to JS"));
        }
        self.call(f, Value::Undefined, &list)
    }
    fn from_result(&mut self, ty: &FuncType, v: Value) -> Res<Vec<u64>> {
        match ty.results[..] {
            [] => Ok(Vec::new()),
            [t] => Ok(vec![self.from_script(t, v)?]),
            _ => {
                let Value::Obj(_) = v else { return Err(self.type_error("multi-return value must be iterable")) };
                let l = self.iter_collect(v)?;
                if l.len() != ty.results.len() {
                    return Err(self.type_error("multi-return length mismatch"));
                }
                l.into_iter().zip(&ty.results).map(|(v, &t)| self.from_script(t, v)).collect()
            }
        }
    }

    /// Runs a function of an instance whose arguments are in its frame.
    fn run_wasm(&mut self, inst: Rc<Instance>, code: *const Code, fp: *mut u64, waits: bool, paused: Option<(Paused, Res)>) -> Run<()> {
        let (top, active) = (self.wasm.top, self.wasm.active.len());
        self.wasm.active.push(inst.object.get());
        let mut frames = std::mem::take(&mut self.wasm.spare);
        frames.reserve(32);
        let r = self.run_frames(inst, code, fp, waits, paused, &mut frames);
        frames.clear();
        self.wasm.spare = frames;
        self.wasm.top = top;
        self.wasm.active.truncate(active);
        r
    }

    #[allow(unused_unsafe, reason = "macros are used within each other")]
    fn run_frames(
        &mut self,
        mut inst: Rc<Instance>,
        mut code: *const Code,
        mut fp: *mut u64,
        waits: bool,
        paused: Option<(Paused, Res)>,
        frames: &mut Vec<Frame>,
    ) -> Run<()> {
        let start: *mut u64 = self.wasm.stack.as_mut_ptr();
        let hot = crate::jit::hot();
        // SAFETY: the end of the allocation.
        let limit = unsafe { start.add(STACK) } as usize - 64;
        let mut mem: *mut u8;
        let mut size: u64;
        let mut ticks: u32 = TICKS;
        // The code of a module lives as long as `inst`, and what `frames`
        // has. Instructions, registers and constants were checked by the
        // compiler; frames are checked against `limit`.
        let mut pc: *const Ins;
        // Whether machine code might go on from here.
        let mut again = false;

        macro_rules! ptr {
            ($r:expr) => {
                unsafe { fp.add($r as usize) }
            };
        }
        macro_rules! r {
            ($r:expr) => {
                unsafe { *fp.add($r as usize) }
            };
        }
        macro_rules! w {
            ($r:expr, $v:expr) => {{
                let v: u64 = $v;
                unsafe { *fp.add($r as usize) = v }
            }};
        }
        macro_rules! wide {
            ($r:expr) => {
                r!($r) as u128 | (r!($r as usize + 1) as u128) << 64
            };
        }
        macro_rules! put_wide {
            ($r:expr, $v:expr) => {{
                let v: u128 = $v;
                w!($r, v as u64);
                w!($r as usize + 1, (v >> 64) as u64);
            }};
        }
        macro_rules! memory {
            ($i:expr) => {{
                let o = inst.memories.borrow().get($i as usize).copied();
                match o.and_then(|o| self.memory_bytes(o)) {
                    Some(b) => (mem, size) = (b.as_mut_ptr(), b.len() as u64),
                    None => (mem, size) = (std::ptr::null_mut(), 0),
                }
            }};
        }
        // Tells the rest of the engine which registers are in use.
        macro_rules! sync {
            () => {
                self.wasm.top = unsafe { fp.offset_from(start) as usize + (*code).slots as usize }
            };
        }
        // Counts how often the code runs, and compiles it in the end. Tells
        // whether there is machine code.
        macro_rules! warm {
            () => {{
                let c = unsafe { &*code };
                if c.entry.get() != 0 {
                    true
                } else {
                    c.heat.set(c.heat.get().saturating_add(1));
                    if c.heat.get() >= hot && c.machine.get().is_none() {
                        let made = machine::compile(&mut self.wasm.bridge, &inst.module, &self.wasm.types, c);
                        c.machine.get_or_init(|| made).is_some()
                    } else {
                        false
                    }
                }
            }};
        }
        // Prepares the frame of a function.
        macro_rules! enter {
            () => {{
                let c = unsafe { &*code };
                pc = c.ins.as_ptr();
                if fp as usize + c.slots as usize * 8 > limit || frames.len() > DEEPEST {
                    false
                } else {
                    for i in c.params..c.locals {
                        w!(i, 0);
                    }
                    again = warm!();
                    true
                }
            }};
        }
        macro_rules! overflow {
            () => {
                Event::Stop(Stop::Throw(self.stack_overflow()))
            };
        }

        memory!(0);
        let base = fp;
        let mut event = None;
        // The result of a call outside, and whether it was the last.
        let mut after: Option<(Run<()>, bool)> = None;
        match paused {
            None => {
                if !enter!() {
                    event = Some(overflow!());
                }
            }
            Some((p, v)) => {
                // SAFETY: the registers have been copied to `base`.
                let place = |f: *mut u64| unsafe { base.add(f as usize) };
                *frames = p.frames;
                for f in frames.iter_mut() {
                    f.fp = place(f.fp);
                    if let Some(i) = &f.inst {
                        self.wasm.active.push(i.object.get());
                    }
                }
                (pc, fp) = (p.top.pc, place(p.top.fp));
                sync!();
                let r = v.and_then(|v| self.from_result(&p.ty, v)).map_err(Stop::Throw);
                let at = unsafe { base.add(p.at) };
                let r = r.map(|l| l.into_iter().enumerate().for_each(|(i, v)| unsafe { *at.add(i) = v }));
                after = Some((r, p.tail));
            }
        }
        loop {
            if let Some((r, last)) = after.take() {
                memory!(0);
                if let Err(s) = r {
                    event = Some(Event::Stop(s));
                } else if last {
                    // This function is done as well.
                    match frames.pop() {
                        None => return Ok(()),
                        Some(f) => {
                            (pc, fp, code) = (f.pc, f.fp, f.code);
                            again = true;
                            if let Some(old) = f.inst {
                                inst = old;
                                self.wasm.active.pop();
                                memory!(0);
                            }
                        }
                    }
                }
            }
            let e = match event.take() {
                Some(e) => e,
                None => 'run: loop {
                    if std::mem::take(&mut again) {
                        let c = unsafe { &*code };
                        let made = c.machine.get().and_then(|m| m.as_ref());
                        let at = made.and_then(|m| m.land(unsafe { pc.offset_from(c.ins.as_ptr()) } as usize));
                        if let Some(at) = at {
                            let globals = {
                                let (all, mut cells) = (inst.globals.borrow(), inst.cells.borrow_mut());
                                // While it is made, an instance gets one after the other.
                                let known = cells.len();
                                cells.extend(all[known..].iter().map(|g| &raw const g.1.value[0]));
                                cells.as_ptr()
                            };
                            let (table, entries) = inst.tables.borrow().first().map_or((std::ptr::null(), 0), |t| {
                                let l = t.1.items.borrow();
                                (l.as_ptr(), l.len())
                            });
                            let bottom = frames.as_mut_ptr();
                            // SAFETY: the code only writes frames where there is room.
                            let (top, end) = unsafe { (bottom.add(frames.len()), bottom.add(frames.capacity().min(DEEPEST))) };
                            let mut cx = machine::Context {
                                fp,
                                mem,
                                size,
                                ticks,
                                top,
                                bottom,
                                end,
                                limit,
                                globals,
                                table,
                                entries,
                                code,
                                inst: Rc::as_ptr(&inst),
                                vm: self,
                            };
                            // SAFETY: the code belongs to these registers.
                            let exit = unsafe { self.wasm.bridge.run(&mut cx, at) };
                            (fp, code, ticks) = (cx.fp, cx.code, cx.ticks);
                            // SAFETY: that many are there now. Those that it
                            // has taken away had nothing to drop.
                            unsafe { frames.set_len(cx.top.offset_from(bottom) as usize) };
                            let c = unsafe { &*code };
                            let made = c.machine.get().and_then(|m| m.as_ref()).expect("it has just run");
                            pc = unsafe { c.ins.as_ptr().add(made.exit(exit)) };
                            again = true;
                        }
                    }
                    let i = unsafe { &*pc };
                    pc = unsafe { pc.add(1) };

                    macro_rules! trap {
                        ($m:expr) => {
                            break 'run Event::Stop(self.wasm_trap($m))
                        };
                    }
                    macro_rules! ok {
                        ($r:expr) => {
                            match $r {
                                Ok(v) => v,
                                Err(m) => trap!(m),
                            }
                        };
                    }
                    macro_rules! jump {
                        ($by:expr) => {
                            pc = unsafe { pc.offset($by as i32 as isize) }
                        };
                    }
                    macro_rules! op32 {
                        (|$x:ident, $y:ident| $e:expr) => {{
                            let ($x, $y) = (r!(i.b) as u32, r!(i.c) as u32);
                            let v: u32 = $e;
                            w!(i.a, v as u64);
                        }};
                    }
                    macro_rules! op32i {
                        (|$x:ident, $y:ident| $e:expr) => {{
                            let ($x, $y) = (r!(i.b) as u32, i.imm as u32);
                            let v: u32 = $e;
                            w!(i.a, v as u64);
                        }};
                    }
                    macro_rules! op64 {
                        (|$x:ident, $y:ident| $e:expr) => {{
                            let ($x, $y) = (r!(i.b), r!(i.c));
                            w!(i.a, $e);
                        }};
                    }
                    macro_rules! op64i {
                        (|$x:ident, $y:ident| $e:expr) => {{
                            let ($x, $y) = (r!(i.b), i.imm);
                            w!(i.a, $e);
                        }};
                    }
                    macro_rules! test {
                        ($t:ty, $o:tt) => {
                            w!(i.a, ((r!(i.b) as $t) $o (r!(i.c) as $t)) as u64)
                        };
                    }
                    macro_rules! testi {
                        ($t:ty, $o:tt) => {
                            w!(i.a, ((r!(i.b) as $t) $o (i.imm as $t)) as u64)
                        };
                    }
                    macro_rules! br {
                        ($t:ty, $o:tt) => {
                            if (r!(i.b) as $t) $o (r!(i.c) as $t) {
                                jump!(i.imm)
                            }
                        };
                    }
                    macro_rules! bri {
                        ($t:ty, $o:tt) => {
                            if (r!(i.b) as $t) $o (i.imm as i32 as $t) {
                                jump!(i.imm >> 32)
                            }
                        };
                    }
                    macro_rules! f32 {
                        ($r:expr) => {
                            f32::from_bits(r!($r) as u32)
                        };
                    }
                    macro_rules! f64 {
                        ($r:expr) => {
                            f64::from_bits(r!($r))
                        };
                    }
                    macro_rules! wf32 {
                        ($v:expr) => {{
                            let v: f32 = $v;
                            w!(i.a, v.to_bits() as u64)
                        }};
                    }
                    macro_rules! wf64 {
                        ($v:expr) => {{
                            let v: f64 = $v;
                            w!(i.a, v.to_bits())
                        }};
                    }
                    macro_rules! ftest {
                        ($f:ident, $o:tt) => {
                            w!(i.a, ($f!(i.b) $o $f!(i.c)) as u64)
                        };
                    }
                    // The place in memory for so many bytes.
                    // Whether another thread has made the memory long enough.
                    macro_rules! grown {
                        ($end:expr) => {{
                            if matches!(&inst.module.memories[..], [m] if m.shared) {
                                memory!(0);
                            }
                            $end <= size
                        }};
                    }
                    macro_rules! at {
                        ($n:expr) => {
                            at!($n, i.imm)
                        };
                        ($n:expr, $offset:expr) => {{
                            // Addresses of 64 bits have had their offset added.
                            let a = r!(i.b).checked_add($offset).and_then(|a| Some((a, a.checked_add($n)?)));
                            match a {
                                Some((a, end)) if end <= size => unsafe { mem.add(a as usize) },
                                Some((a, end)) if grown!(end) => unsafe { mem.add(a as usize) },
                                _ => trap!("memory access out of bounds"),
                            }
                        }};
                    }
                    macro_rules! load {
                        ($t:ty, |$v:ident| $e:expr) => {{
                            let p = at!(size_of::<$t>() as u64) as *const $t;
                            let $v = unsafe { p.read_unaligned() };
                            w!(i.a, $e);
                        }};
                    }
                    macro_rules! store {
                        ($t:ty) => {{
                            let p = at!(size_of::<$t>() as u64) as *mut $t;
                            unsafe { p.write_unaligned(r!(i.c) as $t) };
                        }};
                    }
                    macro_rules! trunc {
                        ($f:ident, $low:expr, $high:expr, |$v:ident| $e:expr) => {{
                            let $v = $f!(i.b);
                            // Also false for what is not a number.
                            if $v > $low && $v < $high {
                                w!(i.a, $e);
                            } else {
                                trap!("float unrepresentable in integer range");
                            }
                        }};
                    }
                    macro_rules! table {
                        ($i:expr) => {
                            inst.tables.borrow()[$i as u32 as usize].1.clone()
                        };
                    }
                    // Lets the collector run if there is reason to.
                    macro_rules! safe_point {
                        () => {
                            if self.heap.wants_collection() {
                                sync!();
                                self.collect_garbage();
                            }
                        };
                    }
                    macro_rules! new {
                        ($e:expr) => {{
                            let e = $e;
                            let m = self.mark();
                            let o = self.new_hidden(e);
                            w!(i.a, from_obj(o));
                            self.release(m);
                            safe_point!();
                        }};
                    }
                    macro_rules! array {
                        ($v:expr) => {
                            match as_obj($v).map(|o| &mut self.heap[o].kind) {
                                Some(Kind::Wasm(e)) => match &mut **e {
                                    Entity::Array(a) => a,
                                    _ => trap!("dereferencing a null pointer"),
                                },
                                _ => trap!("dereferencing a null pointer"),
                            }
                        };
                    }
                    macro_rules! fields {
                        ($v:expr) => {
                            match as_obj($v).map(|o| &mut self.heap[o].kind) {
                                Some(Kind::Wasm(e)) => match &mut **e {
                                    Entity::Struct { slots, .. } => slots,
                                    _ => trap!("dereferencing a null pointer"),
                                },
                                _ => trap!("dereferencing a null pointer"),
                            }
                        };
                    }

                    match i.op {
                        Op::Unreachable => trap!("unreachable"),
                        Op::Tick => {
                            ticks -= 1;
                            if ticks == 0 {
                                ticks = TICKS;
                                sync!();
                                if self.hooks.tick.is_some_and(|f| !f(self)) {
                                    break 'run Event::Stop(Stop::Trap(Value::Empty));
                                }
                            }
                            again = warm!();
                        }
                        Op::Br => jump!(i.imm),
                        Op::BrIf => {
                            if r!(i.b) as u32 != 0 {
                                jump!(i.imm)
                            }
                        }
                        Op::BrIfNot => {
                            if r!(i.b) as u32 == 0 {
                                jump!(i.imm)
                            }
                        }
                        Op::BrNull => {
                            if r!(i.b) == 0 {
                                jump!(i.imm)
                            }
                        }
                        Op::BrNonNull => {
                            if r!(i.b) != 0 {
                                jump!(i.imm)
                            }
                        }
                        Op::BrTable => {
                            let n = (r!(i.b) as u32 as u64).min(i.imm - 1);
                            pc = unsafe { pc.add(n as usize) };
                        }
                        Op::Ret => {
                            if i.b == 1 {
                                w!(0, r!(i.a));
                            } else if i.a != 0 {
                                unsafe { std::ptr::copy(ptr!(i.a), fp, i.b as usize) };
                            }
                            match frames.pop() {
                                None => break 'run Event::Done,
                                Some(f) => {
                                    (pc, fp, code) = (f.pc, f.fp, f.code);
                            again = true;
                                    if let Some(old) = f.inst {
                                        inst = old;
                                        self.wasm.active.pop();
                                        memory!(0);
                                    }
                                }
                            }
                        }
                        Op::Call => {
                            frames.push(Frame { pc, fp, code, inst: None, back: std::ptr::null() });
                            code = inst.module.code(&self.wasm.types, i.imm as usize);
                            fp = ptr!(i.a);
                            if !enter!() {
                                break 'run overflow!();
                            }
                        }
                        Op::CallOuter => {
                            let Some(f) = inst.funcs.borrow()[i.imm as usize] else { trap!("not a function") };
                            break 'run Event::Call(f, ptr!(i.a), false);
                        }
                        Op::TailCall => {
                            if let Some(n) = (i.imm as usize).checked_sub(inst.module.outer[0]) {
                                let next: *const Code = inst.module.code(&self.wasm.types, n);
                                unsafe { std::ptr::copy(ptr!(i.a), fp, (*next).params as usize) };
                                code = next;
                                if !enter!() {
                                    break 'run overflow!();
                                }
                                ticks -= 1;
                                if ticks == 0 {
                                    ticks = TICKS;
                                    sync!();
                                    if self.hooks.tick.is_some_and(|f| !f(self)) {
                                        break 'run Event::Stop(Stop::Trap(Value::Empty));
                                    }
                                }
                            } else {
                                let Some(f) = inst.funcs.borrow()[i.imm as usize] else { trap!("not a function") };
                                break 'run Event::Call(f, ptr!(i.a), true);
                            }
                        }
                        Op::CallTable | Op::TailCallTable => {
                            let tables = inst.tables.borrow();
                            let v = tables[(i.imm >> 32) as usize].1.items.borrow().get(r!(i.b) as usize).copied();
                            let Some(v) = v else { trap!("table index is out of bounds") };
                            let want = i.imm as u32;
                            let Some(f) = as_obj(v) else { trap!("null function or function signature mismatch") };
                            let Some(Entity::Func(func)) = self.entity(f) else { trap!("null function or function signature mismatch") };
                            if func.ty != want && !self.wasm.types.def_matches(func.ty, want) {
                                trap!("null function or function signature mismatch");
                            }
                            if let (Target::Own(other, n), Op::CallTable) = (&func.target, i.op) {
                                if Rc::ptr_eq(other, &inst) {
                                    frames.push(Frame { pc, fp, code, inst: None, back: std::ptr::null() });
                                    code = inst.module.code(&self.wasm.types, *n as usize);
                                    fp = ptr!(i.a);
                                    if !enter!() {
                                        break 'run overflow!();
                                    }
                                    continue;
                                }
                            }
                            break 'run Event::Call(f, ptr!(i.a), i.op == Op::TailCallTable);
                        }
                        Op::CallRef | Op::TailCallRef => {
                            let Some(f) = as_obj(r!(i.b)) else { trap!("dereferencing a null pointer") };
                            break 'run Event::Call(f, ptr!(i.a), i.op == Op::TailCallRef);
                        }
                        Op::Throw => {
                            let tag = inst.tags.borrow()[i.imm as usize].1.clone();
                            let n = self.wasm.types.func(tag.ty).map_or(0, |t| t.params.iter().map(|v| v.slots()).sum());
                            let values = unsafe { std::slice::from_raw_parts(ptr!(i.a), n) }.to_vec();
                            sync!();
                            if self.wasm.js_tag.as_ref().is_some_and(|t| Rc::ptr_eq(t, &tag)) {
                                break 'run Event::Stop(Stop::Throw(decode_ref(values[0])));
                            }
                            let o = self.new_exception(tag, values);
                            break 'run Event::Stop(Stop::Throw(Value::Obj(o)));
                        }
                        Op::ThrowRef => match r!(i.b) {
                            0 => trap!("rethrowing null value"),
                            NULL => break 'run Event::Stop(Stop::Throw(Value::Null)),
                            v => break 'run Event::Stop(Stop::Throw(decode_ref(v))),
                        },

                        Op::Const => w!(i.a, i.imm),
                        Op::Const2 => {
                            let last = unsafe { &*pc };
                            pc = unsafe { pc.add(1) };
                            put_wide!(last.a, i.imm as u128 | (last.imm as u128) << 64);
                        }
                        Op::Mov => w!(i.a, r!(i.b)),
                        Op::Mov2 => put_wide!(i.a, wide!(i.b)),
                        Op::Select => {
                            let from = if r!(i.imm) as u32 != 0 { i.b } else { i.c };
                            w!(i.a, r!(from));
                        }
                        Op::Select2 => {
                            let from = if r!(i.imm) as u32 != 0 { i.b } else { i.c };
                            put_wide!(i.a, wide!(from));
                        }
                        Op::GlobalGet => w!(i.a, inst.globals.borrow()[i.imm as usize].1.value[0].get()),
                        Op::GlobalGet2 => {
                            let l = inst.globals.borrow();
                            let g = &l[i.imm as usize].1.value;
                            w!(i.a, g[0].get());
                            w!(i.a as usize + 1, g[1].get());
                        }
                        Op::GlobalSet => inst.globals.borrow()[i.imm as usize].1.value[0].set(r!(i.b)),
                        Op::GlobalSet2 => {
                            let l = inst.globals.borrow();
                            let g = &l[i.imm as usize].1.value;
                            g[0].set(r!(i.b));
                            g[1].set(r!(i.b as usize + 1));
                        }

                        Op::UseMemory => memory!(i.imm),
                        Op::AddOffset => match r!(i.b).checked_add(i.imm) {
                            Some(v) => w!(i.a, v),
                            None => trap!("memory access out of bounds"),
                        },
                        Op::Load8 => load!(u8, |v| v as u64),
                        Op::Load8S32 => load!(i8, |v| v as i32 as u32 as u64),
                        Op::Load8S64 => load!(i8, |v| v as i64 as u64),
                        Op::Load16 => load!(u16, |v| v as u64),
                        Op::Load16S32 => load!(i16, |v| v as i32 as u32 as u64),
                        Op::Load16S64 => load!(i16, |v| v as i64 as u64),
                        Op::Load32 => load!(u32, |v| v as u64),
                        Op::Load32S64 => load!(i32, |v| v as i64 as u64),
                        Op::Load64 => load!(u64, |v| v),
                        Op::Store8 => store!(u8),
                        Op::Store16 => store!(u16),
                        Op::Store32 => store!(u32),
                        Op::Store64 => store!(u64),
                        Op::MemorySize => {
                            let o = inst.memories.borrow()[i.imm as usize];
                            let n = self.memory_bytes(o).map_or(0, |b| b.len() as u64 / PAGE);
                            w!(i.a, n);
                        }
                        Op::MemoryGrow => {
                            let o = inst.memories.borrow()[i.imm as usize];
                            let mark = self.mark();
                            let wide = inst.module.memories[i.imm as usize].wide;
                            let v = self.grow_memory(o, r!(i.b)).unwrap_or(if wide { u64::MAX } else { u32::MAX as u64 });
                            w!(i.a, v);
                            self.release(mark);
                            safe_point!();
                            memory!(0);
                        }
                        Op::MemoryFill => {
                            let (at, v, n) = (r!(i.a), r!(i.a as usize + 1), r!(i.a as usize + 2));
                            let o = inst.memories.borrow()[i.imm as usize];
                            let b = self.memory_bytes(o).and_then(|b| b.get_mut(range(at, n)?));
                            match b {
                                Some(b) => b.fill(v as u8),
                                None => trap!("memory access out of bounds"),
                            }
                        }
                        Op::MemoryCopy => {
                            let (to, from, n) = (r!(i.a), r!(i.a as usize + 1), r!(i.a as usize + 2));
                            let (x, y) = (i.imm as u32 as usize, (i.imm >> 32) as usize);
                            let (a, b) = {
                                let l = inst.memories.borrow();
                                (l[x], l[y])
                            };
                            let from = self.memory_bytes(b).and_then(|m| m.get(range(from, n)?)).map(|m| m.as_ptr());
                            let to = self.memory_bytes(a).and_then(|m| m.get_mut(range(to, n)?)).map(|m| m.as_mut_ptr());
                            match (from, to) {
                                // SAFETY: both were checked, and nothing has moved.
                                (Some(f), Some(t)) => unsafe { std::ptr::copy(f, t, n as usize) },
                                _ => trap!("memory access out of bounds"),
                            }
                        }
                        Op::MemoryInit => {
                            let (at, from, n) = (r!(i.a), r!(i.a as usize + 1), r!(i.a as usize + 2));
                            let o = inst.memories.borrow()[(i.imm >> 32) as usize];
                            ok!(self.init_memory(&inst, o, i.imm as u32 as usize, at, from, n));
                        }
                        Op::DataDrop => inst.datas.borrow_mut()[i.imm as usize] = false,

                        Op::TableGet => {
                            let v = inst.tables.borrow()[i.imm as usize].1.items.borrow().get(r!(i.b) as usize).copied();
                            match v {
                                Some(v) => w!(i.a, v),
                                None => trap!("table index is out of bounds"),
                            }
                        }
                        Op::TableSet => {
                            let t = table!(i.imm);
                            let mut l = t.items.borrow_mut();
                            match l.get_mut(r!(i.b) as usize) {
                                Some(v) => *v = r!(i.c),
                                None => trap!("table index is out of bounds"),
                            }
                        }
                        Op::TableSize => w!(i.a, table!(i.imm).items.borrow().len() as u64),
                        Op::TableGrow => {
                            let t = table!(i.imm);
                            let none = if t.ty.limits.wide { u64::MAX } else { u32::MAX as u64 };
                            w!(i.a, t.grow(r!(i.c), r!(i.b)).unwrap_or(none));
                        }
                        Op::TableFill => {
                            let (at, v, n) = (r!(i.a), r!(i.a as usize + 1), r!(i.a as usize + 2));
                            let t = table!(i.imm);
                            let mut l = t.items.borrow_mut();
                            match range(at, n).and_then(|r| l.get_mut(r)) {
                                Some(l) => l.fill(v),
                                None => trap!("table index is out of bounds"),
                            }
                        }
                        Op::TableCopy => {
                            let (to, from, n) = (r!(i.a), r!(i.a as usize + 1), r!(i.a as usize + 2));
                            let (a, b) = (table!(i.imm), table!(i.imm >> 32));
                            let l = range(from, n).and_then(|r| b.items.borrow().get(r).map(|l| l.to_vec()));
                            let mut a = a.items.borrow_mut();
                            match (l, range(to, n).and_then(|r| a.get_mut(r))) {
                                (Some(l), Some(t)) => t.copy_from_slice(&l),
                                _ => trap!("table index is out of bounds"),
                            }
                        }
                        Op::TableInit => {
                            let (at, from, n) = (r!(i.a), r!(i.a as usize + 1), r!(i.a as usize + 2));
                            ok!(init_table(&inst, (i.imm >> 32) as usize, i.imm as u32 as usize, at, from, n));
                        }
                        Op::ElemDrop => inst.elems.borrow_mut()[i.imm as usize] = Vec::new(),
                        Op::RefFunc => {
                            let mark = self.mark();
                            let o = self.func_ref(&inst, i.imm as usize);
                            w!(i.a, from_obj(o));
                            self.release(mark);
                        }
                        Op::RefIsNull => w!(i.a, (r!(i.b) == 0) as u64),
                        Op::RefEq => w!(i.a, (r!(i.b) == r!(i.c)) as u64),
                        Op::RefAsNonNull => {
                            if r!(i.b) == 0 {
                                trap!("dereferencing a null pointer");
                            }
                        }
                        Op::RefTest => w!(i.a, self.ref_has_code(r!(i.b), i.c != 0, i.imm) as u64),
                        Op::RefCast => {
                            let v = r!(i.b);
                            if !self.ref_has_code(v, i.c != 0, i.imm) {
                                trap!("illegal cast");
                            }
                            w!(i.a, v);
                        }
                        Op::AnyFromExtern => w!(i.a, internal(r!(i.b))),
                        Op::ExternFromAny => w!(i.a, external(r!(i.b))),
                        Op::I31New => w!(i.a, from_i31(r!(i.b) as u32)),
                        Op::I31GetS | Op::I31GetU => {
                            let v = r!(i.b);
                            if v == 0 {
                                trap!("dereferencing a null pointer");
                            }
                            w!(i.a, if i.op == Op::I31GetS { i31(v) as u32 as u64 } else { v & 0x7fff_ffff });
                        }

                        Op::StructNew => {
                            let slots: Box<[u64]> = unsafe { std::slice::from_raw_parts(ptr!(i.b), i.c as usize) }.into();
                            new!(Entity::Struct { ty: i.imm as u32, slots });
                        }
                        Op::StructDefault => new!(Entity::Struct { ty: i.imm as u32, slots: vec![0; i.c as usize].into() }),
                        Op::StructGet => {
                            let l = fields!(r!(i.b));
                            let v = l[i.imm as usize];
                            if i.c == W128 {
                                let high = l[i.imm as usize + 1];
                                w!(i.a as usize + 1, high);
                            }
                            w!(i.a, unpack(i.c, v));
                        }
                        Op::StructSet => {
                            let l = fields!(r!(i.b));
                            l[i.imm as usize] = r!(i.c);
                            if i.a == W128 {
                                l[i.imm as usize + 1] = r!(i.c as usize + 1);
                            }
                        }
                        Op::ArrayNew | Op::ArrayDefault => {
                            let (ty, mode) = (i.imm as u32, (i.imm >> 32) as u8 as u16);
                            let n = if i.op == Op::ArrayNew { r!(i.c) } else { r!(i.b) } as u32 as usize;
                            if n > MOST / size_of_mode(mode) {
                                trap!("requested new array is too large");
                            }
                            let mut a = self.new_array_of(ty, mode, n);
                            if i.op == Op::ArrayNew {
                                let v = if mode == W128 { wide!(i.b) } else { r!(i.b) as u128 };
                                fill(&mut a.bytes, a.size, v);
                            }
                            new!(Entity::Array(a));
                        }
                        Op::ArrayFixed => {
                            let (ty, mode, n) = (i.imm as u32, (i.imm >> 32) as u8 as u16, (i.imm >> 40) as usize);
                            let mut a = self.new_array_of(ty, mode, n);
                            let step = 1 + (mode == W128) as usize;
                            for k in 0..n {
                                let from = i.b as usize + k * step;
                                let v = if mode == W128 { wide!(from) } else { r!(from) as u128 };
                                a.bytes[k * a.size..][..a.size].copy_from_slice(&v.to_le_bytes()[..a.size]);
                            }
                            new!(Entity::Array(a));
                        }
                        Op::ArrayData | Op::ArrayElem => {
                            let (ty, mode, seg) = (i.imm as u32, (i.imm >> 32) as u8 as u16, (i.imm >> 40) as usize);
                            let (from, n) = (r!(i.b), r!(i.b as usize + 1));
                            if n as usize > MOST / size_of_mode(mode) {
                                trap!("requested new array is too large");
                            }
                            let one = size_of_mode(mode);
                            let bytes = ok!(segment(&inst, i.op == Op::ArrayData, seg, from, n, one));
                            let refs = self.wasm.types.array(ty).is_some_and(|f| f.ty.unpacked().is_ref());
                            new!(Entity::Array(Array { ty, size: one, refs, bytes }));
                        }
                        Op::ArrayGet => {
                            let at = r!(i.c) as u32 as usize;
                            let a = array!(r!(i.b));
                            let Some(b) = a.bytes.get(at * a.size..(at + 1) * a.size) else { trap!("array element access out of bounds") };
                            let mut v = [0; 16];
                            v[..b.len()].copy_from_slice(b);
                            let v = u128::from_le_bytes(v);
                            if i.imm as u16 == W128 {
                                put_wide!(i.a, v);
                            } else {
                                w!(i.a, unpack(i.imm as u16, v as u64));
                            }
                        }
                        Op::ArraySet => {
                            let at = r!(i.b) as u32 as usize;
                            let v = if i.imm as u16 == W128 { wide!(i.c) } else { r!(i.c) as u128 };
                            let a = array!(r!(i.a));
                            let n = a.size;
                            let Some(b) = a.bytes.get_mut(at * n..(at + 1) * n) else { trap!("array element access out of bounds") };
                            b.copy_from_slice(&v.to_le_bytes()[..n]);
                        }
                        Op::ArrayLen => {
                            let n = array!(r!(i.b)).len();
                            w!(i.a, n as u64);
                        }
                        Op::ArrayFill => {
                            let base = i.a as usize;
                            let wide = i.imm as u16 == W128;
                            let v = if wide { wide!(base + 2) } else { r!(base + 2) as u128 };
                            let (at, n) = (r!(base + 1), r!(base + 3 + wide as usize));
                            let a = array!(r!(base));
                            let s = a.size as u64;
                            match range(at * s, n * s).and_then(|r| a.bytes.get_mut(r)) {
                                Some(b) => fill(b, s as usize, v),
                                None => trap!("array element access out of bounds"),
                            }
                        }
                        Op::ArrayCopy => {
                            let base = i.a as usize;
                            let (at, from, n) = (r!(base + 1), r!(base + 3), r!(base + 4));
                            // Both have to be there.
                            array!(r!(base));
                            let b = array!(r!(base + 2));
                            let s = b.size as u64;
                            let Some(l) = range(from * s, n * s).and_then(|r| b.bytes.get(r)).map(|b| b.to_vec()) else {
                                trap!("array element access out of bounds")
                            };
                            let a = array!(r!(base));
                            match range(at * s, n * s).and_then(|r| a.bytes.get_mut(r)) {
                                Some(b) => b.copy_from_slice(&l),
                                None => trap!("array element access out of bounds"),
                            }
                        }
                        Op::ArrayInitData | Op::ArrayInitElem => {
                            let (base, seg) = (i.a as usize, (i.imm >> 40) as usize);
                            let (at, from, n) = (r!(base + 1), r!(base + 2), r!(base + 3));
                            let a = array!(r!(base));
                            let s = a.size as u64;
                            let Some(to) = range(at * s, n * s).and_then(|r| a.bytes.get_mut(r)) else {
                                trap!("array element access out of bounds")
                            };
                            to.copy_from_slice(&ok!(segment(&inst, i.op == Op::ArrayInitData, seg, from, n, s as usize)));
                        }

                        Op::Add32 => op32!(|x, y| x.wrapping_add(y)),
                        Op::Sub32 => op32!(|x, y| x.wrapping_sub(y)),
                        Op::Mul32 => op32!(|x, y| x.wrapping_mul(y)),
                        Op::And32 => op32!(|x, y| x & y),
                        Op::Or32 => op32!(|x, y| x | y),
                        Op::Xor32 => op32!(|x, y| x ^ y),
                        Op::Shl32 => op32!(|x, y| x.wrapping_shl(y)),
                        Op::ShrS32 => op32!(|x, y| (x as i32).wrapping_shr(y) as u32),
                        Op::ShrU32 => op32!(|x, y| x.wrapping_shr(y)),
                        Op::Rotl32 => op32!(|x, y| x.rotate_left(y & 31)),
                        Op::Rotr32 => op32!(|x, y| x.rotate_right(y & 31)),
                        Op::Add32I => op32i!(|x, y| x.wrapping_add(y)),
                        Op::Sub32I => op32i!(|x, y| x.wrapping_sub(y)),
                        Op::Mul32I => op32i!(|x, y| x.wrapping_mul(y)),
                        Op::And32I => op32i!(|x, y| x & y),
                        Op::Or32I => op32i!(|x, y| x | y),
                        Op::Xor32I => op32i!(|x, y| x ^ y),
                        Op::Shl32I => op32i!(|x, y| x.wrapping_shl(y)),
                        Op::ShrS32I => op32i!(|x, y| (x as i32).wrapping_shr(y) as u32),
                        Op::ShrU32I => op32i!(|x, y| x.wrapping_shr(y)),
                        Op::Rotl32I => op32i!(|x, y| x.rotate_left(y & 31)),
                        Op::Rotr32I => op32i!(|x, y| x.rotate_right(y & 31)),
                        Op::DivS32 => {
                            let (x, y) = (r!(i.b) as i32, r!(i.c) as i32);
                            if y == 0 {
                                trap!("divide by zero");
                            }
                            match x.checked_div(y) {
                                Some(v) => w!(i.a, v as u32 as u64),
                                None => trap!("divide result unrepresentable"),
                            }
                        }
                        Op::DivU32 => match (r!(i.b) as u32).checked_div(r!(i.c) as u32) {
                            Some(v) => w!(i.a, v as u64),
                            None => trap!("divide by zero"),
                        },
                        Op::RemS32 => {
                            let (x, y) = (r!(i.b) as i32, r!(i.c) as i32);
                            if y == 0 {
                                trap!("remainder by zero");
                            }
                            w!(i.a, x.wrapping_rem(y) as u32 as u64);
                        }
                        Op::RemU32 => match (r!(i.b) as u32).checked_rem(r!(i.c) as u32) {
                            Some(v) => w!(i.a, v as u64),
                            None => trap!("remainder by zero"),
                        },
                        Op::Clz32 => w!(i.a, (r!(i.b) as u32).leading_zeros() as u64),
                        Op::Ctz32 => w!(i.a, (r!(i.b) as u32).trailing_zeros() as u64),
                        Op::Popcnt32 => w!(i.a, (r!(i.b) as u32).count_ones() as u64),
                        Op::Eq32 => test!(u32, ==),
                        Op::Ne32 => test!(u32, !=),
                        Op::LtS32 => test!(i32, <),
                        Op::LtU32 => test!(u32, <),
                        Op::GtS32 => test!(i32, >),
                        Op::GtU32 => test!(u32, >),
                        Op::LeS32 => test!(i32, <=),
                        Op::LeU32 => test!(u32, <=),
                        Op::GeS32 => test!(i32, >=),
                        Op::GeU32 => test!(u32, >=),
                        Op::Eq32I => testi!(u32, ==),
                        Op::Ne32I => testi!(u32, !=),
                        Op::LtS32I => testi!(i32, <),
                        Op::LtU32I => testi!(u32, <),
                        Op::GtS32I => testi!(i32, >),
                        Op::GtU32I => testi!(u32, >),
                        Op::LeS32I => testi!(i32, <=),
                        Op::LeU32I => testi!(u32, <=),
                        Op::GeS32I => testi!(i32, >=),
                        Op::GeU32I => testi!(u32, >=),
                        Op::BrEq32 => br!(u32, ==),
                        Op::BrNe32 => br!(u32, !=),
                        Op::BrLtS32 => br!(i32, <),
                        Op::BrLtU32 => br!(u32, <),
                        Op::BrGtS32 => br!(i32, >),
                        Op::BrGtU32 => br!(u32, >),
                        Op::BrLeS32 => br!(i32, <=),
                        Op::BrLeU32 => br!(u32, <=),
                        Op::BrGeS32 => br!(i32, >=),
                        Op::BrGeU32 => br!(u32, >=),
                        Op::BrEq32I => bri!(u32, ==),
                        Op::BrNe32I => bri!(u32, !=),
                        Op::BrLtS32I => bri!(i32, <),
                        Op::BrLtU32I => bri!(u32, <),
                        Op::BrGtS32I => bri!(i32, >),
                        Op::BrGtU32I => bri!(u32, >),
                        Op::BrLeS32I => bri!(i32, <=),
                        Op::BrLeU32I => bri!(u32, <=),
                        Op::BrGeS32I => bri!(i32, >=),
                        Op::BrGeU32I => bri!(u32, >=),

                        Op::Add64 => op64!(|x, y| x.wrapping_add(y)),
                        Op::Sub64 => op64!(|x, y| x.wrapping_sub(y)),
                        Op::Mul64 => op64!(|x, y| x.wrapping_mul(y)),
                        Op::And64 => op64!(|x, y| x & y),
                        Op::Or64 => op64!(|x, y| x | y),
                        Op::Xor64 => op64!(|x, y| x ^ y),
                        Op::Shl64 => op64!(|x, y| x.wrapping_shl(y as u32)),
                        Op::ShrS64 => op64!(|x, y| (x as i64).wrapping_shr(y as u32) as u64),
                        Op::ShrU64 => op64!(|x, y| x.wrapping_shr(y as u32)),
                        Op::Rotl64 => op64!(|x, y| x.rotate_left(y as u32 & 63)),
                        Op::Rotr64 => op64!(|x, y| x.rotate_right(y as u32 & 63)),
                        Op::Add64I => op64i!(|x, y| x.wrapping_add(y)),
                        Op::Sub64I => op64i!(|x, y| x.wrapping_sub(y)),
                        Op::Mul64I => op64i!(|x, y| x.wrapping_mul(y)),
                        Op::And64I => op64i!(|x, y| x & y),
                        Op::Or64I => op64i!(|x, y| x | y),
                        Op::Xor64I => op64i!(|x, y| x ^ y),
                        Op::Shl64I => op64i!(|x, y| x.wrapping_shl(y as u32)),
                        Op::ShrS64I => op64i!(|x, y| (x as i64).wrapping_shr(y as u32) as u64),
                        Op::ShrU64I => op64i!(|x, y| x.wrapping_shr(y as u32)),
                        Op::Rotl64I => op64i!(|x, y| x.rotate_left(y as u32 & 63)),
                        Op::Rotr64I => op64i!(|x, y| x.rotate_right(y as u32 & 63)),
                        Op::DivS64 => {
                            let (x, y) = (r!(i.b) as i64, r!(i.c) as i64);
                            if y == 0 {
                                trap!("divide by zero");
                            }
                            match x.checked_div(y) {
                                Some(v) => w!(i.a, v as u64),
                                None => trap!("divide result unrepresentable"),
                            }
                        }
                        Op::DivU64 => match r!(i.b).checked_div(r!(i.c)) {
                            Some(v) => w!(i.a, v),
                            None => trap!("divide by zero"),
                        },
                        Op::RemS64 => {
                            let (x, y) = (r!(i.b) as i64, r!(i.c) as i64);
                            if y == 0 {
                                trap!("remainder by zero");
                            }
                            w!(i.a, x.wrapping_rem(y) as u64);
                        }
                        Op::RemU64 => match r!(i.b).checked_rem(r!(i.c)) {
                            Some(v) => w!(i.a, v),
                            None => trap!("remainder by zero"),
                        },
                        Op::Clz64 => w!(i.a, r!(i.b).leading_zeros() as u64),
                        Op::Ctz64 => w!(i.a, r!(i.b).trailing_zeros() as u64),
                        Op::Popcnt64 => w!(i.a, r!(i.b).count_ones() as u64),
                        Op::Eq64 => test!(u64, ==),
                        Op::Ne64 => test!(u64, !=),
                        Op::LtS64 => test!(i64, <),
                        Op::LtU64 => test!(u64, <),
                        Op::GtS64 => test!(i64, >),
                        Op::GtU64 => test!(u64, >),
                        Op::LeS64 => test!(i64, <=),
                        Op::LeU64 => test!(u64, <=),
                        Op::GeS64 => test!(i64, >=),
                        Op::GeU64 => test!(u64, >=),
                        Op::Eq64I => testi!(u64, ==),
                        Op::Ne64I => testi!(u64, !=),
                        Op::LtS64I => testi!(i64, <),
                        Op::LtU64I => testi!(u64, <),
                        Op::GtS64I => testi!(i64, >),
                        Op::GtU64I => testi!(u64, >),
                        Op::LeS64I => testi!(i64, <=),
                        Op::LeU64I => testi!(u64, <=),
                        Op::GeS64I => testi!(i64, >=),
                        Op::GeU64I => testi!(u64, >=),
                        Op::BrEq64 => br!(u64, ==),
                        Op::BrNe64 => br!(u64, !=),
                        Op::BrLtS64 => br!(i64, <),
                        Op::BrLtU64 => br!(u64, <),
                        Op::BrGtS64 => br!(i64, >),
                        Op::BrGtU64 => br!(u64, >),
                        Op::BrLeS64 => br!(i64, <=),
                        Op::BrLeU64 => br!(u64, <=),
                        Op::BrGeS64 => br!(i64, >=),
                        Op::BrGeU64 => br!(u64, >=),
                        Op::BrEq64I => bri!(u64, ==),
                        Op::BrNe64I => bri!(u64, !=),
                        Op::BrLtS64I => bri!(i64, <),
                        Op::BrLtU64I => bri!(u64, <),
                        Op::BrGtS64I => bri!(i64, >),
                        Op::BrGtU64I => bri!(u64, >),
                        Op::BrLeS64I => bri!(i64, <=),
                        Op::BrLeU64I => bri!(u64, <=),
                        Op::BrGeS64I => bri!(i64, >=),
                        Op::BrGeU64I => bri!(u64, >=),

                        Op::FAdd32 => wf32!(f32!(i.b) + f32!(i.c)),
                        Op::FSub32 => wf32!(f32!(i.b) - f32!(i.c)),
                        Op::FMul32 => wf32!(f32!(i.b) * f32!(i.c)),
                        Op::FDiv32 => wf32!(f32!(i.b) / f32!(i.c)),
                        Op::FMin32 => wf32!(simd::min32(f32!(i.b), f32!(i.c))),
                        Op::FMax32 => wf32!(simd::max32(f32!(i.b), f32!(i.c))),
                        Op::FCopySign32 => w!(i.a, r!(i.b) & 0x7fff_ffff | r!(i.c) & 0x8000_0000),
                        Op::FEq32 => ftest!(f32, ==),
                        Op::FNe32 => ftest!(f32, !=),
                        Op::FLt32 => ftest!(f32, <),
                        Op::FGt32 => ftest!(f32, >),
                        Op::FLe32 => ftest!(f32, <=),
                        Op::FGe32 => ftest!(f32, >=),
                        Op::FAbs32 => w!(i.a, r!(i.b) & 0x7fff_ffff),
                        Op::FNeg32 => w!(i.a, r!(i.b) ^ 0x8000_0000),
                        Op::FCeil32 => wf32!(simd::round32(f32!(i.b), f32::ceil)),
                        Op::FFloor32 => wf32!(simd::round32(f32!(i.b), f32::floor)),
                        Op::FTrunc32 => wf32!(simd::round32(f32!(i.b), f32::trunc)),
                        Op::FNearest32 => wf32!(simd::round32(f32!(i.b), f32::round_ties_even)),
                        Op::FSqrt32 => wf32!(f32!(i.b).sqrt()),
                        Op::FAdd64 => wf64!(f64!(i.b) + f64!(i.c)),
                        Op::FSub64 => wf64!(f64!(i.b) - f64!(i.c)),
                        Op::FMul64 => wf64!(f64!(i.b) * f64!(i.c)),
                        Op::FDiv64 => wf64!(f64!(i.b) / f64!(i.c)),
                        Op::FMin64 => wf64!(simd::min64(f64!(i.b), f64!(i.c))),
                        Op::FMax64 => wf64!(simd::max64(f64!(i.b), f64!(i.c))),
                        Op::FCopySign64 => w!(i.a, r!(i.b) & !(1 << 63) | r!(i.c) & 1 << 63),
                        Op::FEq64 => ftest!(f64, ==),
                        Op::FNe64 => ftest!(f64, !=),
                        Op::FLt64 => ftest!(f64, <),
                        Op::FGt64 => ftest!(f64, >),
                        Op::FLe64 => ftest!(f64, <=),
                        Op::FGe64 => ftest!(f64, >=),
                        Op::FAbs64 => w!(i.a, r!(i.b) & !(1 << 63)),
                        Op::FNeg64 => w!(i.a, r!(i.b) ^ 1 << 63),
                        Op::FCeil64 => wf64!(simd::round64(f64!(i.b), f64::ceil)),
                        Op::FFloor64 => wf64!(simd::round64(f64!(i.b), f64::floor)),
                        Op::FTrunc64 => wf64!(simd::round64(f64!(i.b), f64::trunc)),
                        Op::FNearest64 => wf64!(simd::round64(f64!(i.b), f64::round_ties_even)),
                        Op::FSqrt64 => wf64!(f64!(i.b).sqrt()),

                        Op::Wrap => w!(i.a, r!(i.b) as u32 as u64),
                        Op::TruncF32S32 => trunc!(f32, -2147483904.0, 2147483648.0, |v| v as i32 as u32 as u64),
                        Op::TruncF32U32 => trunc!(f32, -1.0, 4294967296.0, |v| v as u32 as u64),
                        Op::TruncF64S32 => trunc!(f64, -2147483649.0, 2147483648.0, |v| v as i32 as u32 as u64),
                        Op::TruncF64U32 => trunc!(f64, -1.0, 4294967296.0, |v| v as u32 as u64),
                        Op::Extend32 => w!(i.a, r!(i.b) as i32 as i64 as u64),
                        Op::TruncF32S64 => trunc!(f32, -9223373136366403584.0, 9223372036854775808.0, |v| v as i64 as u64),
                        Op::TruncF32U64 => trunc!(f32, -1.0, 18446744073709551616.0, |v| v as u64),
                        Op::TruncF64S64 => trunc!(f64, -9223372036854777856.0, 9223372036854775808.0, |v| v as i64 as u64),
                        Op::TruncF64U64 => trunc!(f64, -1.0, 18446744073709551616.0, |v| v as u64),
                        Op::SatF32S32 => w!(i.a, f32!(i.b) as i32 as u32 as u64),
                        Op::SatF32U32 => w!(i.a, f32!(i.b) as u32 as u64),
                        Op::SatF64S32 => w!(i.a, f64!(i.b) as i32 as u32 as u64),
                        Op::SatF64U32 => w!(i.a, f64!(i.b) as u32 as u64),
                        Op::SatF32S64 => w!(i.a, f32!(i.b) as i64 as u64),
                        Op::SatF32U64 => w!(i.a, f32!(i.b) as u64),
                        Op::SatF64S64 => w!(i.a, f64!(i.b) as i64 as u64),
                        Op::SatF64U64 => w!(i.a, f64!(i.b) as u64),
                        Op::F32FromS32 => wf32!(r!(i.b) as i32 as f32),
                        Op::F32FromU32 => wf32!(r!(i.b) as u32 as f32),
                        Op::F32FromS64 => wf32!(r!(i.b) as i64 as f32),
                        Op::F32FromU64 => wf32!(r!(i.b) as f32),
                        Op::Demote => wf32!(f64!(i.b) as f32),
                        Op::F64FromS32 => wf64!(r!(i.b) as i32 as f64),
                        Op::F64FromU32 => wf64!(r!(i.b) as u32 as f64),
                        Op::F64FromS64 => wf64!(r!(i.b) as i64 as f64),
                        Op::F64FromU64 => wf64!(r!(i.b) as f64),
                        Op::Promote => wf64!(f32!(i.b) as f64),
                        Op::Extend8To32 => w!(i.a, r!(i.b) as i8 as i32 as u32 as u64),
                        Op::Extend16To32 => w!(i.a, r!(i.b) as i16 as i32 as u32 as u64),
                        Op::Extend8To64 => w!(i.a, r!(i.b) as i8 as i64 as u64),
                        Op::Extend16To64 => w!(i.a, r!(i.b) as i16 as i64 as u64),

                        Op::Vector => {
                            let sub = i.imm as u16 as u32;
                            let third = (i.imm >> 16) as usize;
                            let c = if third != 0 { wide!(third) } else { wide!(0) };
                            put_wide!(i.a, simd::run(sub, wide!(i.b), wide!(i.c), c));
                        }
                        Op::Shuffle => {
                            let last = unsafe { &*pc };
                            pc = unsafe { pc.add(1) };
                            let lanes = i.imm as u128 | (last.imm as u128) << 64;
                            put_wide!(last.a, simd::shuffle(wide!(i.b), wide!(i.c), lanes));
                        }
                        Op::VectorShift => put_wide!(i.a, simd::shift(i.imm as u32, wide!(i.b), r!(i.c) as u32)),
                        Op::Splat => put_wide!(i.a, simd::splat(i.c as u32, r!(i.b))),
                        Op::VectorTest => w!(i.a, simd::test(i.c as u32, wide!(i.b)) as u64),
                        Op::Extract => w!(i.a, simd::extract(i.c as u32, wide!(i.b), i.imm as usize)),
                        Op::Replace => put_wide!(i.a, simd::replace(i.imm as u16 as u32, wide!(i.b), (i.imm >> 16) as usize, r!(i.c))),
                        Op::VectorLoad => {
                            let n = simd::load_size(i.c as u32);
                            let p = at!(n as u64);
                            let v = unsafe { read(p, n) };
                            put_wide!(i.a, simd::load(i.c as u32, v));
                        }
                        Op::Load128 => {
                            let p = at!(16) as *const u128;
                            put_wide!(i.a, unsafe { p.read_unaligned() });
                        }
                        Op::Store128 => {
                            let p = at!(16) as *mut u128;
                            unsafe { p.write_unaligned(wide!(i.c)) };
                        }
                        Op::LoadLane | Op::StoreLane => {
                            let (lane, log) = ((i.imm >> 32) as u8 as usize, i.imm >> 40);
                            let n = 1 << log;
                            let p = at!(n as u64, i.imm & 0xffff_ffff);
                            let v = wide!(i.c);
                            let shift = lane * n * 8;
                            if i.op == Op::LoadLane {
                                let mask = (1u128 << (n * 8)) - 1;
                                let one = unsafe { read(p, n) } as u128;
                                put_wide!(i.a, v & !(mask << shift) | one << shift);
                            } else {
                                unsafe { write(p, n, (v >> shift) as u64) };
                            }
                        }
                        Op::AtomicAddress => {
                            let n = 1u64 << i.c;
                            let p = r!(i.b).checked_add(i.imm);
                            let Some(a) = p.filter(|a| a.checked_add(n).is_some_and(|e| e <= size || grown!(e))) else {
                                trap!("memory access out of bounds")
                            };
                            if a % n != 0 {
                                trap!("operation does not support unaligned accesses");
                            }
                            w!(i.a, a);
                        }
                        Op::Atomic => {
                            let sub = i.imm as u16 as usize - 0x10;
                            let n = [4, 8, 1, 2, 1, 2, 4][sub % 7];
                            let p = at!(n as u64, 0);
                            let x = r!(i.c);
                            // SAFETY: `at` has checked it, and `AtomicAddress`
                            // that it is a multiple of the size.
                            let old = unsafe { shared::update(p, n, |old| match sub / 7 {
                                0 => None,
                                1 => Some(x),
                                2 => Some(old.wrapping_add(x)),
                                3 => Some(old.wrapping_sub(x)),
                                4 => Some(old & x),
                                5 => Some(old | x),
                                6 => Some(old ^ x),
                                7 => Some(x),
                                _ => Some(r!(i.imm >> 16)).filter(|_| x == old),
                            }) };
                            if sub / 7 != 1 {
                                w!(i.a, old);
                            }
                        }
                        Op::Notify => {
                            let p = at!(4, 0);
                            let shared = inst.module.memories.first().is_some_and(|m| m.shared);
                            w!(i.a, if shared { shared::notify(p, r!(i.c) as u32 as usize) as u64 } else { 0 });
                        }
                        Op::Wait => {
                            let n = if i.imm as u16 == 1 { 4 } else { 8 };
                            let p = at!(n as u64, 0);
                            let timeout = r!(i.imm >> 16) as i64;
                            let want = r!(i.c);
                            let shared = inst.module.memories.first().is_some_and(|m| m.shared);
                            if !shared || !self.can_block {
                                trap!("Atomics.wait cannot be called in this context");
                            }
                            let until = u64::try_from(timeout).ok().and_then(|t| Instant::now().checked_add(Duration::from_nanos(t)));
                            // SAFETY: as above.
                            match shared::wait(p, None, || unsafe { shared::load(p, n) } == want) {
                                None => w!(i.a, 1),
                                Some(waiter) => match self.sleep(&waiter, until) {
                                    Some(woken) => w!(i.a, if woken { 0 } else { 2 }),
                                    None => break 'run Event::Stop(Stop::Trap(Value::Empty)),
                                },
                            }
                        }
                    }
                },
            };
            match e {
                Event::Done => return Ok(()),
                Event::Call(f, at, tail) => {
                    let Some(Entity::Func(func)) = self.entity(f) else {
                        event = Some(Event::Stop(self.wasm_trap("not a function")));
                        continue;
                    };
                    if let Target::Own(other, n) = &func.target {
                        let (other, n) = (other.clone(), *n as usize);
                        let next: *const Code = other.module.code(&self.wasm.types, n);
                        let same = Rc::ptr_eq(&other, &inst);
                        let object = other.object.get();
                        let old = std::mem::replace(&mut inst, other);
                        if tail {
                            // SAFETY: the arguments are in this frame.
                            unsafe { std::ptr::copy(at, fp, (*next).params as usize) };
                            let restored = frames.last().is_none_or(|f| f.inst.is_some());
                            if !same && restored {
                                self.wasm.active.pop();
                            }
                            if !same {
                                self.wasm.active.push(object);
                                if let Some(f) = frames.last_mut() {
                                    f.inst.get_or_insert(old);
                                }
                            }
                        } else {
                            if !same {
                                self.wasm.active.push(object);
                            }
                            frames.push(Frame { pc, fp, code, inst: Some(old).filter(|_| !same), back: std::ptr::null() });
                            fp = at;
                        }
                        code = next;
                        if !same {
                            memory!(0);
                        }
                        if !enter!() {
                            event = Some(overflow!());
                        }
                        continue;
                    }
                    let waiting = if let Target::Suspending(v) = func.target { Some((v, func.ty)) } else { None };
                    let mut to = at;
                    if tail {
                        let n = self.wasm.types.func(func.ty).map_or(0, |t| t.params.iter().map(|v| v.slots()).sum());
                        // SAFETY: as above.
                        unsafe { std::ptr::copy(at, fp, n) };
                        to = fp;
                    }
                    sync!();
                    let Some((v, ty)) = waiting.filter(|_| waits) else {
                        after = Some((self.call_outer(f, to), tail));
                        continue;
                    };
                    let ty = self.wasm.types.func(ty).cloned().unwrap_or_default();
                    let n = ty.params.iter().chain(&ty.results).map(|v| v.slots()).sum::<usize>();
                    // SAFETY: all of these are places among the registers.
                    let (at, end) = unsafe { (to.offset_from(base) as usize, start.add(self.wasm.top).offset_from(base) as usize) };
                    let args = unsafe { std::slice::from_raw_parts(to, n) }.to_vec();
                    let promise = match self.ask_script(v, &ty, &args).and_then(|v| self.promise_for(v)) {
                        Ok(p) => p,
                        Err(e) => {
                            self.keep(e);
                            after = Some((Err(Stop::Throw(e)), tail));
                            continue;
                        }
                    };
                    let place = |f: *mut u64| unsafe { f.offset_from(base) } as usize as *mut u64;
                    frames.iter_mut().for_each(|f| f.fp = place(f.fp));
                    let registers = unsafe { std::slice::from_raw_parts(base, end.max(at + n)) }.to_vec();
                    let top = Frame { pc, fp: place(fp), code, inst: Some(inst), back: std::ptr::null() };
                    return Err(Stop::Pause(Box::new(Paused { registers, frames: std::mem::take(frames), top, at, ty, tail }), promise));
                }
                Event::Stop(Stop::Throw(v)) if !v.is_empty() => {
                    self.keep(v);
                    loop {
                        // SAFETY: `pc` is right after the instruction, or at
                        // the start if there was no room for the frame.
                        let at = unsafe { pc.offset_from((*code).ins.as_ptr()) as u32 };
                        let c = unsafe { &*code };
                        if let Some((to, k)) = self.find_handler(&inst, c, at.wrapping_sub(1), v) {
                            let k = &c.handlers[to].catches[k];
                            let mut slot = k.slot as usize;
                            if let Some(t) = k.tag {
                                let js = self.wasm.js_tag.as_ref().is_some_and(|x| Rc::ptr_eq(x, &inst.tags.borrow()[t as usize].1));
                                if js {
                                    w!(slot, encode(v));
                                    slot += 1;
                                } else if let Value::Obj(o) = v {
                                    if let Some(Entity::Exn { values, .. }) = self.entity(o) {
                                        for &x in values {
                                            w!(slot, x);
                                            slot += 1;
                                        }
                                    }
                                }
                            }
                            let own = if matches!(v, Value::Null) { NULL } else { encode(v) };
                            if k.with_ref {
                                w!(slot, own);
                            }
                            if let Some(s) = k.keep {
                                w!(s, own);
                            }
                            // SAFETY: targets are instructions of the same code.
                            pc = unsafe { c.ins.as_ptr().add(k.target as usize) };
                            memory!(0);
                            break;
                        }
                        match frames.pop() {
                            None => return Err(Stop::Throw(v)),
                            Some(f) => {
                                (pc, fp, code) = (f.pc, f.fp, f.code);
                            again = true;
                                if let Some(old) = f.inst {
                                    inst = old;
                                    self.wasm.active.pop();
                                }
                            }
                        }
                    }
                }
                Event::Stop(s) => return Err(s),
            }
        }
    }

    /// The handler and its part for an exception at an instruction.
    fn find_handler(&self, inst: &Instance, code: &Code, at: u32, v: Value) -> Option<(usize, usize)> {
        let mut next = code.handlers.iter().rposition(|h| h.start <= at && at < h.end);
        if next.is_none() {
            return None;
        }
        let tag = match v {
            Value::Obj(o) => match self.entity(o) {
                Some(Entity::Exn { tag, .. }) => Some(tag),
                _ => self.wasm.js_tag.as_ref(),
            },
            _ => self.wasm.js_tag.as_ref(),
        };
        let tags = inst.tags.borrow();
        while let Some(h) = next {
            let fits = |t: u32| tag.is_some_and(|x| Rc::ptr_eq(x, &tags[t as usize].1));
            if let Some(k) = code.handlers[h].catches.iter().position(|k| k.tag.is_none_or(fits)) {
                return Some((h, k));
            }
            next = code.handlers[h].parent.map(|p| p as usize);
        }
        None
    }

    pub(super) fn new_exception(&mut self, tag: Rc<Tag>, values: Vec<u64>) -> ObjId {
        self.new_entity(P::WasmException, Entity::Exn { tag, values, stack: Value::Undefined })
    }

    fn new_array_of(&self, ty: u32, mode: u16, n: usize) -> Array {
        let size = size_of_mode(mode);
        let refs = self.wasm.types.array(ty).is_some_and(|f| f.ty.unpacked().is_ref());
        Array { ty, size, refs, bytes: vec![0; n * size] }
    }

    /// Copies a part of a segment to a memory.
    pub(super) fn init_memory(&mut self, inst: &Instance, o: ObjId, seg: usize, at: u64, from: u64, n: u64) -> Result<(), &'static str> {
        const OUT: &str = "memory access out of bounds";
        let (from, to) = (from as u32 as u64, range(at, n).ok_or(OUT)?);
        let all = if inst.datas.borrow()[seg] { inst.module.datas[seg].bytes.clone() } else { 0..0 };
        let l = inst.module.bytes[all].get(range(from, n).ok_or(OUT)?).ok_or(OUT)?;
        self.memory_bytes(o).and_then(|b| b.get_mut(to)).ok_or(OUT)?.copy_from_slice(l);
        Ok(())
    }
}

/// The exception `null`, which is not the same as none.
const NULL: u64 = BOOL | 2;
/// The most bytes that an array may have.
const MOST: usize = 1 << 30;

pub(super) fn init_table(inst: &Instance, t: usize, seg: usize, at: u64, from: u64, n: u64) -> Result<(), &'static str> {
    const OUT: &str = "table index is out of bounds";
    let elems = inst.elems.borrow();
    let l = elems[seg].get(range(from, n).ok_or(OUT)?).ok_or("element segment out of bounds")?;
    let tables = inst.tables.borrow();
    let mut items = tables[t].1.items.borrow_mut();
    items.get_mut(range(at, n).ok_or(OUT)?).ok_or(OUT)?.copy_from_slice(l);
    Ok(())
}
/// The bytes for elements of an array from a segment.
fn segment(inst: &Instance, data: bool, seg: usize, from: u64, n: u64, size: usize) -> Result<Vec<u8>, &'static str> {
    if data {
        const OUT: &str = "data segment out of bounds";
        let all = if inst.datas.borrow()[seg] { inst.module.datas[seg].bytes.clone() } else { 0..0 };
        let r = range(from, n * size as u64).ok_or(OUT)?;
        return inst.module.bytes[all].get(r).map(|b| b.to_vec()).ok_or(OUT);
    }
    const OUT: &str = "element segment out of bounds";
    let l = inst.elems.borrow();
    let l = l[seg].get(range(from, n).ok_or(OUT)?).ok_or(OUT)?;
    Ok(l.iter().flat_map(|v| v.to_le_bytes()).collect())
}
fn range(at: u64, n: u64) -> Option<std::ops::Range<usize>> {
    Some(at as usize..at.checked_add(n)? as usize)
}

fn size_of_mode(mode: u16) -> usize {
    match mode {
        S8 | U8 => 1,
        S16 | U16 => 2,
        W32 => 4,
        W128 => 16,
        _ => 8,
    }
}
/// What a register gets from a field.
fn unpack(mode: u16, v: u64) -> u64 {
    match mode {
        S8 => v as i8 as i32 as u32 as u64,
        U8 => v as u8 as u64,
        S16 => v as i16 as i32 as u32 as u64,
        U16 => v as u16 as u64,
        W32 => v as u32 as u64,
        _ => v,
    }
}
fn fill(b: &mut [u8], size: usize, v: u128) {
    let one = &v.to_le_bytes()[..size];
    if one.iter().all(|&x| x == one[0]) {
        b.fill(one[0]);
    } else {
        b.chunks_exact_mut(size).for_each(|b| b.copy_from_slice(one));
    }
}

/// Reads up to 8 bytes that were checked.
unsafe fn read(p: *const u8, n: usize) -> u64 {
    unsafe {
        match n {
            1 => p.read() as u64,
            2 => (p as *const u16).read_unaligned() as u64,
            4 => (p as *const u32).read_unaligned() as u64,
            _ => (p as *const u64).read_unaligned(),
        }
    }
}
unsafe fn write(p: *mut u8, n: usize, v: u64) {
    unsafe {
        match n {
            1 => p.write(v as u8),
            2 => (p as *mut u16).write_unaligned(v as u16),
            4 => (p as *mut u32).write_unaligned(v as u32),
            _ => (p as *mut u64).write_unaligned(v),
        }
    }
}
