//! Checks the code of functions, and turns it into instructions that work on
//! registers.
//!
//! Each value on WebAssembly's stack has a register of its own, after those
//! of the locals. What `local.get` and constants push stays where it is until
//! something needs it in its place.

pub mod more;

use super::decode::{Init, Limits, Module, Reader, Result};
use super::ops::*;
use super::types::*;
use std::rc::Rc;
use Val::*;

#[derive(Default)]
pub struct Code {
    pub ins: Vec<Ins>,
    /// Slots of the parameters, and of all locals.
    pub params: u32,
    pub locals: u32,
    pub results: u32,
    /// Slots of the whole frame.
    pub slots: u32,
    pub handlers: Vec<Handler>,
    /// How often it has run, about.
    pub heat: std::cell::Cell<u32>,
    pub machine: std::cell::OnceCell<Option<Box<super::machine::Machine>>>,
    /// Where its machine code starts, or 0.
    pub entry: std::cell::Cell<usize>,
}
/// Where exceptions from a part of the code go.
pub struct Handler {
    pub start: u32,
    pub end: u32,
    pub parent: Option<u32>,
    pub catches: Vec<Catch>,
}
pub struct Catch {
    /// For all if there is none.
    pub tag: Option<u32>,
    /// The exception itself comes after its values.
    pub with_ref: bool,
    /// A hidden slot for `rethrow`.
    pub keep: Option<u16>,
    pub target: u32,
    pub slot: u16,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Loc {
    /// In its own slot.
    Here,
    /// Still in that of a local.
    Local(u16),
    Const(u64),
}
#[derive(Clone, Copy, Debug)]
struct Entry {
    ty: Val,
    slot: usize,
    loc: Loc,
}

#[derive(Clone)]
enum BlockType {
    Nothing,
    One(Val),
    Func(Rc<FuncType>),
}
impl BlockType {
    fn params(&self) -> &[Val] {
        if let BlockType::Func(f) = self { &f.params } else { &[] }
    }
    fn results(&self) -> &[Val] {
        match self {
            BlockType::Nothing => &[],
            BlockType::One(v) => std::slice::from_ref(v),
            BlockType::Func(f) => &f.results,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Block {
    Body,
    Block,
    Loop,
    If,
    Else,
    Try,
    Catch,
    CatchAll,
}
/// A place that has to know where a label is.
#[derive(Clone, Copy)]
enum Hole {
    Low(usize),
    High(usize),
    Catch(usize, usize),
}
struct Control {
    kind: Block,
    ty: BlockType,
    /// Values below it, and the first slot after them.
    height: usize,
    slot: usize,
    /// The code is never reached. It might not have been from the start.
    dead: bool,
    born_dead: bool,
    /// After a jump, there is as much on the stack as anyone wants.
    endless: bool,
    holes: Vec<Hole>,
    start: usize,
    /// The jump to the part after `else`.
    otherwise: Option<Hole>,
    /// How many locals were known to have a value.
    known: usize,
    /// The handler around it, and the one that it has added.
    handler: Option<u32>,
    own: Option<u32>,
    keep: Option<u16>,
}
/// What a jump depends on.
#[derive(Clone, Copy)]
enum Test {
    True(usize),
    False(usize),
    Null(usize),
    NonNull(usize),
    Compare(Ins),
    /// The opposite of a comparison.
    Not(Ins),
}
impl Test {
    fn opposite(self) -> Test {
        match self {
            Test::True(r) => Test::False(r),
            Test::False(r) => Test::True(r),
            Test::Null(r) => Test::NonNull(r),
            Test::NonNull(r) => Test::Null(r),
            Test::Compare(i) => Test::Not(i),
            Test::Not(i) => Test::Compare(i),
        }
    }
}

struct Compiler<'a> {
    m: &'a Module,
    types: &'a Types,
    r: Reader<'a>,
    /// Only what a constant expression may have.
    constant: bool,
    emits: bool,
    locals: Vec<(Val, u16)>,
    /// Those without a default that have been set, and in what order.
    set: Vec<bool>,
    order: Vec<u32>,
    stack: Vec<Entry>,
    control: Vec<Control>,
    /// The first free slot, and the most that were in use.
    sp: usize,
    max: usize,
    code: Vec<Ins>,
    /// The last instruction only has an effect on the slot of the last value.
    fresh: bool,
    /// Something jumps to this instruction, or to one before.
    barrier: usize,
    handler: Option<u32>,
    handlers: Vec<Handler>,
    /// Handlers that lead out of the function: which, from what slot, how much.
    exits: Vec<(usize, usize, usize, usize)>,
}

/// Compiles or only checks a function that the module defines.
pub fn function(m: &Module, types: &Types, i: usize, emits: bool) -> Result<Code> {
    let f = types.func(m.funcs[m.outer[0] + i]).ok_or("not a function")?.clone();
    let r = Reader::new(&m.bytes, m.bodies[i].range.clone());
    let mut c = Compiler::new(m, types, r, emits);
    f.params.iter().for_each(|&p| c.add_local(p));
    let params = c.sp;
    c.set = vec![true; f.params.len()];
    for _ in 0..c.r.count(50_000)? {
        let n = c.r.u32()? as usize;
        let ty = m.reader().val(&mut c.r)?;
        if n + c.locals.len() > 50_000 {
            return Err("local count too large".into());
        }
        (0..n).for_each(|_| c.add_local(ty));
        c.set.resize(c.locals.len(), ty.has_default());
    }
    c.body(BlockType::Func(f), params)
}

/// Compiles the initial value of something.
pub fn constant(m: &Module, types: &Types, r: &mut Reader, ty: Val) -> Result<Init> {
    let mut c = Compiler::new(m, types, Reader::new(r.bytes, r.at..r.end), true);
    c.constant = true;
    let code = c.body(BlockType::One(ty), 0);
    r.at = c.r.at;
    let code = code?;
    if let [i, Ins { op: Op::Ret, .. }] = code.ins[..] {
        match i.op {
            Op::Const => return Ok(Init::Value(i.imm)),
            Op::RefFunc => return Ok(Init::Func(i.imm as u32)),
            _ => {}
        }
    }
    Ok(Init::Code(Box::new(code)))
}

fn name(v: Val) -> String {
    match v {
        Ref(n, h) => format!("(ref {}{h:?})", if n { "null " } else { "" }).to_lowercase(),
        v => format!("{v:?}").to_lowercase(),
    }
}

impl<'a> Compiler<'a> {
    fn new(m: &'a Module, types: &'a Types, r: Reader<'a>, emits: bool) -> Compiler<'a> {
        Compiler {
            m,
            types,
            r,
            constant: false,
            emits,
            locals: Vec::new(),
            set: Vec::new(),
            order: Vec::new(),
            stack: Vec::new(),
            control: Vec::new(),
            sp: 0,
            max: 0,
            code: Vec::new(),
            fresh: false,
            barrier: 0,
            handler: None,
            handlers: Vec::new(),
            exits: Vec::new(),
        }
    }
    fn add_local(&mut self, ty: Val) {
        self.locals.push((ty, self.sp as u16));
        self.sp += ty.slots();
    }

    fn body(&mut self, ty: BlockType, params: usize) -> Result<Code> {
        let results: usize = ty.results().iter().map(|v| v.slots()).sum();
        let locals = self.sp;
        self.max = locals.max(results);
        self.open(Block::Body, ty);
        // Its parameters are locals.
        self.stack.clear();
        self.sp = locals;
        while !self.control.is_empty() {
            self.instruction()?;
        }
        if !self.constant && !self.r.is_done() {
            return Err(format!("operators remaining after end of function at offset {}", self.r.at));
        }
        for (h, c, slot, n) in std::mem::take(&mut self.exits) {
            self.handlers[h].catches[c].target = self.code.len() as u32;
            self.code.push(Ins { op: Op::Ret, a: slot as u16, b: n as u16, c: 0, imm: 0 });
        }
        if self.max + 8 > u16::MAX as usize {
            return Err("function needs too many registers".into());
        }
        Ok(Code {
            ins: std::mem::take(&mut self.code),
            params: params as u32,
            locals: locals as u32,
            results: results as u32,
            slots: self.max as u32 + 2,
            handlers: std::mem::take(&mut self.handlers),
            ..Code::default()
        })
    }

    // ---- instructions -------------------------------------------------

    /// Whether nothing is to be emitted.
    fn is_quiet(&self) -> bool {
        !self.emits || self.control.last().is_some_and(|c| c.dead)
    }
    fn emit(&mut self, op: Op, a: usize, b: usize, c: usize, imm: u64) {
        self.fresh = false;
        if !self.is_quiet() {
            self.code.push(Ins { op, a: a as u16, b: b as u16, c: c as u16, imm });
        }
    }
    /// Emits an instruction whose result is a new value.
    fn define(&mut self, ty: Val, op: Op, b: usize, c: usize, imm: u64) {
        self.emit(op, self.sp, b, c, imm);
        self.push(ty);
        self.fresh = !self.is_quiet();
    }
    fn push(&mut self, ty: Val) {
        self.push_at(ty, Loc::Here);
    }
    fn push_at(&mut self, ty: Val, loc: Loc) {
        self.fresh = false;
        self.stack.push(Entry { ty, slot: self.sp, loc });
        self.sp += ty.slots();
        self.max = self.max.max(self.sp);
    }
    fn push_all(&mut self, l: &[Val]) {
        l.iter().for_each(|&v| self.push(v));
    }
    fn pop_any(&mut self) -> Result<Entry> {
        let Some(c) = self.control.last() else { return Err("no value".into()) };
        if self.stack.len() == c.height {
            if c.endless {
                return Ok(Entry { ty: Bot, slot: self.sp, loc: Loc::Here });
            }
            return Err(format!("not enough arguments on the stack at offset {}", self.r.at));
        }
        let e = self.stack.pop().ok_or("no value")?;
        self.sp = e.slot;
        Ok(e)
    }
    fn pop(&mut self, ty: Val) -> Result<Entry> {
        let e = self.pop_any()?;
        if !self.types.matches(e.ty, ty) {
            return Err(format!("expected type {}, found {} at offset {}", name(ty), name(e.ty), self.r.at));
        }
        Ok(e)
    }
    fn pop_ref(&mut self) -> Result<(Entry, Val)> {
        let e = self.pop_any()?;
        match e.ty {
            Ref(_, h) => Ok((e, Ref(false, h))),
            Bot => Ok((e, Ref(false, Heap::Never))),
            t => Err(format!("expected a reference, found {} at offset {}", name(t), self.r.at)),
        }
    }
    fn pop_all(&mut self, l: &[Val]) -> Result<()> {
        for &v in l.iter().rev() {
            self.pop(v)?;
        }
        Ok(())
    }
    /// Takes arguments that the instruction finds in their slots, one after
    /// another. Gives the first slot.
    fn pop_args(&mut self, l: &[Val]) -> Result<usize> {
        self.settle(l.len());
        self.pop_all(l)?;
        Ok(self.sp)
    }
    fn copy(&mut self, ty: Val, from: usize, to: usize) {
        if from != to {
            self.emit(if ty.slots() == 2 { Op::Mov2 } else { Op::Mov }, to, from, 0, 0);
        }
    }
    /// The slot that has a value now.
    fn reg(&mut self, e: &Entry) -> usize {
        match e.loc {
            Loc::Here => e.slot,
            Loc::Local(l) => l as usize,
            Loc::Const(k) => {
                self.emit(Op::Const, e.slot, 0, 0, k);
                e.slot
            }
        }
    }
    /// Puts a value in a slot.
    fn place(&mut self, e: &Entry, to: usize) {
        match e.loc {
            Loc::Here => self.copy(e.ty, e.slot, to),
            Loc::Local(l) => self.copy(e.ty, l as usize, to),
            Loc::Const(k) => self.emit(Op::Const, to, 0, 0, k),
        }
    }
    /// Brings the last values to their own slots.
    fn settle(&mut self, n: usize) {
        for i in self.stack.len().saturating_sub(n)..self.stack.len() {
            let e = self.stack[i];
            if e.loc != Loc::Here {
                self.place(&e, e.slot);
                self.stack[i].loc = Loc::Here;
            }
        }
    }
    /// Copies the values that are in a local, or in any, to their own slots.
    fn detach(&mut self, local: Option<u16>) {
        for i in 0..self.stack.len() {
            let e = self.stack[i];
            if matches!(e.loc, Loc::Local(l) if local.is_none_or(|x| x == l)) {
                self.place(&e, e.slot);
                self.stack[i].loc = Loc::Here;
            }
        }
    }

    // ---- blocks -------------------------------------------------------

    /// Begins a block whose parameters have been popped.
    fn open(&mut self, kind: Block, ty: BlockType) {
        let dead = self.control.last().is_some_and(|c| c.dead);
        self.control.push(Control {
            kind,
            ty: ty.clone(),
            height: self.stack.len(),
            slot: self.sp,
            dead,
            born_dead: dead,
            endless: false,
            holes: Vec::new(),
            start: self.code.len(),
            otherwise: None,
            known: self.order.len(),
            handler: self.handler,
            own: None,
            keep: None,
        });
        self.push_all(ty.params());
        self.mark();
    }
    /// Notes that something may jump to the next instruction.
    fn mark(&mut self) {
        self.fresh = false;
        self.barrier = self.code.len();
    }
    fn block_type(&mut self) -> Result<BlockType> {
        let b = self.r.peek()?;
        if b == 0x40 {
            self.r.byte()?;
            return Ok(BlockType::Nothing);
        }
        if b & 0xc0 == 0x40 {
            return Ok(BlockType::One(self.m.reader().val(&mut self.r)?));
        }
        let i = self.r.s33()?;
        let t = self.m.reader().index(i as u32)?;
        Ok(BlockType::Func(self.types.func(t).ok_or("block type is not a function type")?.clone()))
    }
    /// Takes the parameters of a block. Its code might run or not, or several
    /// times, so nothing may be left for it to do.
    fn enter(&mut self, ty: &BlockType) -> Result<()> {
        self.detach(None);
        self.pop_args(ty.params())?;
        Ok(())
    }
    fn label(&self, depth: u32) -> Result<usize> {
        let n = self.control.len();
        if (depth as usize) < n { Ok(n - 1 - depth as usize) } else { Err(format!("invalid branch depth: {depth}")) }
    }
    /// The types that a branch to a block takes.
    fn wanted(&self, at: usize) -> Vec<Val> {
        let c = &self.control[at];
        if c.kind == Block::Loop { c.ty.params().to_vec() } else { c.ty.results().to_vec() }
    }
    /// Checks the last values without taking them. They get the types that are
    /// asked for.
    fn check(&mut self, want: &[Val]) -> Result<()> {
        let from = self.stack.len();
        let mut found = Vec::with_capacity(want.len());
        for &v in want.iter().rev() {
            found.push(self.pop(v)?);
        }
        let real = from - self.stack.len();
        for (i, &v) in want.iter().enumerate() {
            if want.len() - i <= real {
                let e = found[want.len() - 1 - i];
                self.stack.push(Entry { ty: v, ..e });
                self.sp = e.slot + v.slots();
            } else {
                self.push(v);
            }
        }
        Ok(())
    }
    /// The last values.
    fn last(&self, n: usize) -> &[Entry] {
        &self.stack[self.stack.len().saturating_sub(n)..]
    }
    /// Copies the last values to where a label wants them. That is never above
    /// where they are.
    fn moves(&mut self, n: usize, mut to: usize) {
        for e in self.last(n).to_vec() {
            self.place(&e, to);
            to += e.ty.slots();
        }
    }
    fn in_place(&self, n: usize, mut to: usize) -> bool {
        self.last(n).iter().all(|e| {
            to += e.ty.slots();
            e.loc == Loc::Here && e.slot + e.ty.slots() == to
        })
    }
    fn fill(&mut self, hole: Hole, to: usize) {
        let from = |i: usize| (to as i64 - i as i64 - 1) as i32 as u32 as u64;
        match hole {
            Hole::Low(i) => self.code[i].imm = from(i),
            Hole::High(i) => self.code[i].imm = self.code[i].imm & 0xffff_ffff | from(i) << 32,
            Hole::Catch(h, c) => self.handlers[h].catches[c].target = to as u32,
        }
    }
    /// Lets the instruction that was just emitted jump to a block's label.
    fn aim(&mut self, at: usize, hole: Hole) {
        if self.is_quiet() {
            return;
        }
        if self.control[at].kind == Block::Loop {
            let to = self.control[at].start;
            self.fill(hole, to);
        } else {
            self.control[at].holes.push(hole);
        }
    }
    /// Lets it jump to the next instruction.
    fn land(&mut self, hole: Option<Hole>) {
        if let Some(h) = hole {
            let to = self.code.len();
            self.fill(h, to);
        }
        self.mark();
    }
    fn at_last(&self) -> usize {
        self.code.len().wrapping_sub(1)
    }
    /// Emits the end of a function whose results are the last values.
    fn leave(&mut self, n: usize) {
        if let [e] = *self.last(n) {
            if e.ty.slots() == 1 {
                let r = self.reg(&e);
                return self.emit(Op::Ret, r, 1, 0, 0);
            }
        }
        self.settle(n);
        let from = self.last(n).first().map_or(self.sp, |e| e.slot);
        self.emit(Op::Ret, from, self.sp - from, 0, 0);
    }
    /// Goes to a block's label for good.
    fn jump(&mut self, at: usize, n: usize) {
        if at == 0 {
            return self.leave(n);
        }
        let to = self.control[at].slot;
        self.moves(n, to);
        self.emit(Op::Br, 0, 0, 0, 0);
        self.aim(at, Hole::Low(self.at_last()));
    }
    /// Goes there if a condition holds.
    fn jump_if(&mut self, at: usize, n: usize, test: Test) {
        if at != 0 && self.in_place(n, self.control[at].slot) {
            let h = self.test(test);
            return self.aim(at, h);
        }
        let skip = self.test(test.opposite());
        // Both ways go on from here with the same values.
        let save = self.stack.clone();
        self.jump(at, n);
        self.stack = save;
        self.land(Some(skip).filter(|_| !self.is_quiet()));
    }
    /// Emits a jump for when a condition is met.
    fn test(&mut self, test: Test) -> Hole {
        let (op, b, c, imm) = match test {
            Test::True(r) => (Op::BrIf, r, 0, 0),
            Test::False(r) => (Op::BrIfNot, r, 0, 0),
            Test::Null(r) => (Op::BrNull, r, 0, 0),
            Test::NonNull(r) => (Op::BrNonNull, r, 0, 0),
            Test::Compare(i) | Test::Not(i) => {
                let op = i.op.branch().and_then(|o| if matches!(test, Test::Not(_)) { o.opposite() } else { Some(o) });
                (op.unwrap_or(Op::Unreachable), i.b as usize, i.c as usize, i.imm & 0xffff_ffff)
            }
        };
        self.emit(op, 0, b, c, imm);
        if op.has_const() { Hole::High(self.at_last()) } else { Hole::Low(self.at_last()) }
    }
    /// Takes a condition from the stack, and the comparison that made it.
    fn condition(&mut self) -> Result<Test> {
        let fresh = self.fresh;
        let e = self.pop(I32)?;
        if !fresh || e.loc != Loc::Here {
            return Ok(Test::True(self.reg(&e)));
        }
        let own = |i: &&Ins| i.a as usize == e.slot;
        let fits = |i: &Ins| i.op.branch().is_some() && (!i.op.has_const() || i.op.is_narrow() || i.imm as i32 as i64 as u64 == i.imm);
        let Some(&i) = self.code.last().filter(own) else { return Ok(Test::True(e.slot)) };
        if i.op == Op::RefIsNull {
            self.code.pop();
            return Ok(Test::Null(i.b as usize));
        }
        if !fits(&i) {
            return Ok(Test::True(e.slot));
        }
        self.code.pop();
        // `!(a < b)`
        if i.op == Op::Eq32I && i.imm == 0 && i.b as usize == e.slot && self.code.len() > self.barrier {
            if let Some(&o) = self.code.last().filter(own).filter(|o| fits(o)) {
                self.code.pop();
                return Ok(Test::Not(o));
            }
        }
        Ok(Test::Compare(i))
    }
    fn unreachable(&mut self) {
        if let Some(c) = self.control.last_mut() {
            (c.dead, c.endless) = (true, true);
            self.stack.truncate(c.height);
            self.sp = c.slot + c.keep.is_some() as usize;
        }
        self.fresh = false;
    }
    /// At the end of a block or of its first part, brings the results to their
    /// places.
    fn finish(&mut self) -> Result<()> {
        let at = self.control.len() - 1;
        let want = self.control[at].ty.results().to_vec();
        self.check(&want)?;
        let more = self.stack.len() - self.control[at].height - want.len();
        if more != 0 {
            return Err(format!("expected {} elements on the stack for fallthru, found {}", want.len(), want.len() + more));
        }
        if at == 0 {
            self.leave(want.len());
        } else {
            let to = self.control[at].slot;
            self.moves(want.len(), to);
        }
        Ok(())
    }
    fn close(&mut self) {
        let Some(c) = self.control.pop() else { return };
        for &h in &c.holes {
            self.fill(h, self.code.len());
        }
        self.stack.truncate(c.height);
        self.sp = c.slot;
        self.handler = c.handler;
        self.forget(c.known);
        self.push_all(c.ty.results());
        self.mark();
    }
    /// Locals that were set in a block may not have been.
    fn forget(&mut self, known: usize) {
        for i in self.order.drain(known..) {
            self.set[i as usize] = false;
        }
    }
    /// Starts the other part of a block, after a jump over it.
    fn part(&mut self, kind: Block) -> Result<()> {
        self.finish()?;
        self.emit(Op::Br, 0, 0, 0, 0);
        self.aim(self.control.len() - 1, Hole::Low(self.at_last()));
        let c = self.control.last_mut().ok_or("no block")?;
        (c.kind, c.dead, c.endless) = (kind, c.born_dead, false);
        self.stack.truncate(c.height);
        self.sp = c.slot + c.keep.is_some() as usize;
        let known = c.known;
        self.forget(known);
        self.mark();
        Ok(())
    }

    // ---- what instructions refer to -----------------------------------

    fn func_type(&self, i: u32) -> Result<(u32, Rc<FuncType>)> {
        let t = *self.m.funcs.get(i as usize).ok_or_else(|| format!("function index #{i} is out of bounds"))?;
        Ok((t, self.types.func(t).ok_or("not a function")?.clone()))
    }
    fn type_index(&mut self) -> Result<u32> {
        let i = self.r.u32()?;
        self.m.reader().index(i)
    }
    fn sig_index(&mut self) -> Result<(u32, Rc<FuncType>)> {
        let t = self.type_index()?;
        Ok((t, self.types.func(t).ok_or("not a function type")?.clone()))
    }
    fn table_index(&mut self) -> Result<(u32, Val, Val)> {
        let i = self.r.u32()?;
        let t = self.m.tables.get(i as usize).ok_or_else(|| format!("table index {i} is out of bounds"))?;
        Ok((i, t.ty, if t.limits.wide { I64 } else { I32 }))
    }
    fn memory(&self, i: u32) -> Result<(Limits, Val)> {
        let l = *self.m.memories.get(i as usize).ok_or_else(|| format!("memory index {i} exceeds number of declared memories"))?;
        Ok((l, if l.wide { I64 } else { I32 }))
    }
    fn memory_index(&mut self) -> Result<(u32, Val)> {
        let i = self.r.u32()?;
        Ok((i, self.memory(i)?.1))
    }
    fn tag_index(&mut self) -> Result<(u32, Rc<FuncType>)> {
        let i = self.r.u32()?;
        let t = *self.m.tags.get(i as usize).ok_or_else(|| format!("tag index {i} is out of bounds"))?;
        Ok((i, self.types.func(t).ok_or("not a tag")?.clone()))
    }
    fn elem_index(&mut self) -> Result<(u32, Val)> {
        let i = self.r.u32()?;
        Ok((i, self.m.elems.get(i as usize).ok_or_else(|| format!("invalid element segment index: {i}"))?.ty))
    }
    fn data_index(&mut self) -> Result<u32> {
        let i = self.r.u32()?;
        match self.m.data_count {
            Some(n) if i < n => Ok(i),
            Some(_) => Err(format!("invalid data segment index: {i}")),
            None => Err("data count section required".into()),
        }
    }
    /// Reads where in a memory an access is: the memory, its index type and the
    /// offset.
    fn memarg(&mut self, size: u32, exact: bool) -> Result<(u32, Val, u64)> {
        let mut align = self.r.u32()?;
        let mut m = 0;
        if (0x40..0x80).contains(&align) {
            align &= !0x40;
            m = self.r.u32()?;
        }
        if align > size || exact && align != size {
            return Err(format!("invalid alignment; expected maximum alignment is {size}, actual alignment is {align}"));
        }
        let (l, ty) = self.memory(m)?;
        let offset = if l.wide { self.r.u64()? } else { self.r.u32()? as u64 };
        Ok((m, ty, offset))
    }
    /// The slot with an address that has just been popped, and what to add.
    fn address(&mut self, e: &Entry, offset: u64) -> (usize, u64) {
        let r = self.reg(e);
        if e.ty == I64 && offset != 0 {
            self.emit(Op::AddOffset, e.slot, r, 0, offset);
            return (e.slot, 0);
        }
        (r, offset)
    }
    fn with_memory<T>(&mut self, m: u32, f: impl FnOnce(&mut Self) -> T) -> T {
        if m != 0 {
            self.emit(Op::UseMemory, 0, 0, 0, m as u64);
        }
        let out = f(self);
        if m != 0 {
            self.emit(Op::UseMemory, 0, 0, 0, 0);
        }
        out
    }
    fn load(&mut self, op: Op, c: usize, ty: Val, size: u32) -> Result<()> {
        let (m, at, offset) = self.memarg(size, false)?;
        let e = self.pop(at)?;
        self.with_memory(m, |s| {
            let (r, offset) = s.address(&e, offset);
            s.define(ty, op, r, c, offset);
        });
        Ok(())
    }
    fn store(&mut self, op: Op, ty: Val, size: u32) -> Result<()> {
        let (m, at, offset) = self.memarg(size, false)?;
        let v = self.pop(ty)?;
        let e = self.pop(at)?;
        self.with_memory(m, |s| {
            let v = s.reg(&v);
            let (r, offset) = s.address(&e, offset);
            s.emit(op, 0, r, v, offset);
        });
        Ok(())
    }

    fn unary(&mut self, from: Val, to: Val, op: Op, imm: u64) -> Result<()> {
        let e = self.pop(from)?;
        let r = self.reg(&e);
        self.define(to, op, r, 0, imm);
        Ok(())
    }
    fn binary(&mut self, ty: Val, to: Val, mut op: Op) -> Result<()> {
        let mut y = self.pop(ty)?;
        let mut x = self.pop(ty)?;
        if matches!(x.loc, Loc::Const(_)) && !matches!(y.loc, Loc::Const(_)) {
            if let Some(o) = op.swapped() {
                (x, y, op) = (y, x, o);
            }
        }
        if let (Some(i), Loc::Const(k)) = (op.with_const(), y.loc) {
            let r = self.reg(&x);
            self.define(to, i, r, 0, k);
            return Ok(());
        }
        let (a, b) = (self.reg(&x), self.reg(&y));
        self.define(to, op, a, b, 0);
        Ok(())
    }

    fn set_local(&mut self, i: u32, keep: bool) -> Result<()> {
        let &(ty, slot) = self.locals.get(i as usize).ok_or_else(|| format!("invalid local index: {i}"))?;
        let fresh = self.fresh;
        let e = self.pop(ty)?;
        let shared = self.stack.iter().any(|x| x.loc == Loc::Local(slot));
        if shared {
            self.detach(Some(slot));
        }
        match self.code.last_mut() {
            Some(l) if fresh && !shared && e.loc == Loc::Here && l.a as usize == e.slot => l.a = slot,
            _ => self.place(&Entry { ty: if e.ty == Bot { ty } else { e.ty }, ..e }, slot as usize),
        }
        self.fresh = false;
        if !std::mem::replace(&mut self.set[i as usize], true) {
            self.order.push(i);
        }
        if keep {
            self.push_at(ty, Loc::Local(slot));
        }
        Ok(())
    }
    fn call(&mut self, op: Op, f: &FuncType, callee: usize, imm: u64) -> Result<()> {
        let base = self.pop_args(&f.params)?;
        self.emit(op, base, callee, 0, imm);
        self.push_all(&f.results);
        Ok(())
    }
    fn tail_call(&mut self, op: Op, f: &FuncType, callee: usize, imm: u64) -> Result<()> {
        let want = self.control[0].ty.results();
        if want.len() != f.results.len() || !f.results.iter().zip(want).all(|(&a, &b)| self.types.matches(a, b)) {
            return Err("tail call type error".into());
        }
        let base = self.pop_args(&f.params)?;
        self.emit(op, base, callee, 0, imm);
        self.unreachable();
        Ok(())
    }

    fn instruction(&mut self) -> Result<()> {
        let at = self.r.at;
        let op = self.r.byte()?;
        if self.constant {
            let wide = if op >= 0xfb { (op as u32) << 8 | self.r.u32()?.min(255) } else { op as u32 };
            let fine = matches!(
                wide,
                0x0b | 0x23 | 0x41..=0x44 | 0x6a..=0x6c | 0x7c..=0x7e | 0xd0 | 0xd2 | 0xfb00 | 0xfb01 | 0xfb06..=0xfb08 | 0xfb1a..=0xfb1c | 0xfd0c
            );
            if !fine {
                return Err(format!("opcode 0x{wide:x} is not allowed in constant expressions"));
            }
            if wide > 255 {
                return self.prefixed(op, wide & 255, at);
            }
        }
        if let Some((from, to, o, two)) = numeric(op) {
            return if two { self.binary(from, to, o) } else { self.unary(from, to, o, 0) };
        }
        match op {
            0x00 => {
                self.emit(Op::Unreachable, 0, 0, 0, 0);
                self.unreachable();
            }
            0x01 => {}
            0x02 => {
                let ty = self.block_type()?;
                self.enter(&ty)?;
                self.open(Block::Block, ty);
            }
            0x03 => {
                let ty = self.block_type()?;
                self.enter(&ty)?;
                self.open(Block::Loop, ty);
                self.emit(Op::Tick, 0, 0, 0, 0);
            }
            0x04 => {
                let ty = self.block_type()?;
                let test = self.condition()?;
                self.enter(&ty)?;
                let quiet = self.is_quiet();
                let hole = self.test(test.opposite());
                self.open(Block::If, ty);
                if let Some(c) = self.control.last_mut().filter(|_| !quiet) {
                    c.otherwise = Some(hole);
                }
            }
            0x05 => {
                if self.control.last().is_none_or(|c| c.kind != Block::If) {
                    return Err("else does not match an if".into());
                }
                self.part(Block::Else)?;
                let c = self.control.last_mut().ok_or("no block")?;
                let (hole, ty) = (c.otherwise.take(), c.ty.clone());
                self.land(hole);
                self.push_all(ty.params());
            }
            0x06 => {
                let ty = self.block_type()?;
                self.enter(&ty)?;
                self.open_try(ty);
            }
            0x07 | 0x19 => {
                let c = self.control.last().ok_or("no block")?;
                if !matches!(c.kind, Block::Try | Block::Catch) {
                    return Err("catch does not match a try".into());
                }
                let (first, own, slot, keep) = (c.kind == Block::Try, c.own, c.slot, c.keep);
                self.handler = c.handler;
                self.part(if op == 0x07 { Block::Catch } else { Block::CatchAll })?;
                let target = self.code.len() as u32;
                let tag = if op == 0x07 { Some(self.tag_index()?) } else { None };
                if let Some(h) = own {
                    let h = &mut self.handlers[h as usize];
                    if first {
                        h.end = target;
                    }
                    h.catches.push(Catch { tag: tag.as_ref().map(|t| t.0), with_ref: false, keep, target, slot: slot as u16 + 1 });
                }
                if let Some(t) = tag {
                    self.push_all(&t.1.params);
                }
            }
            0x18 => {
                let depth = self.r.u32()? as usize;
                if self.control.last().is_none_or(|c| c.kind != Block::Try) {
                    return Err("delegate does not match a try".into());
                }
                self.finish()?;
                let at = self.control.len() - 1;
                if depth >= at {
                    return Err(format!("invalid branch depth: {depth}"));
                }
                if let Some(h) = self.control[at].own {
                    // Exceptions go to where those from that block would.
                    let to = &self.control[at - 1 - depth];
                    let parent = if matches!(to.kind, Block::Catch | Block::CatchAll) { to.handler } else { to.own.or(to.handler) };
                    let h = &mut self.handlers[h as usize];
                    (h.end, h.parent) = (self.code.len() as u32, parent);
                }
                self.close();
            }
            0x08 => {
                let (i, f) = self.tag_index()?;
                let base = self.pop_args(&f.params)?;
                self.emit(Op::Throw, base, 0, 0, i as u64);
                self.unreachable();
            }
            0x09 => {
                let depth = self.r.u32()?;
                let c = &self.control[self.label(depth)?];
                if !matches!(c.kind, Block::Catch | Block::CatchAll) {
                    return Err("rethrow not targeting catch or catch-all".into());
                }
                let keep = c.keep.unwrap_or(0) as usize;
                self.emit(Op::ThrowRef, 0, keep, 0, 0);
                self.unreachable();
            }
            0x0a => {
                let e = self.pop(EXNREF)?;
                let r = self.reg(&e);
                self.emit(Op::ThrowRef, 0, r, 0, 0);
                self.unreachable();
            }
            0x0b => {
                let c = self.control.last_mut().ok_or("no block")?;
                let hole = c.otherwise.take();
                if c.kind == Block::If {
                    let (a, b) = (c.ty.params(), c.ty.results());
                    if a.len() != b.len() || !a.iter().zip(b).all(|(&a, &b)| self.types.matches(a, b)) {
                        return Err("type error in fallthru of an if without else".into());
                    }
                }
                let own = c.own.filter(|_| !matches!(c.kind, Block::Catch | Block::CatchAll));
                self.finish()?;
                if let Some(h) = own {
                    self.handlers[h as usize].end = self.code.len() as u32;
                }
                if hole.is_some() {
                    self.land(hole);
                }
                if self.control.len() == 1 {
                    self.control.pop();
                } else {
                    self.close();
                }
            }
            0x0c => {
                let depth = self.r.u32()?;
                let at = self.label(depth)?;
                let want = self.wanted(at);
                self.check(&want)?;
                self.jump(at, want.len());
                self.unreachable();
            }
            0x0d => {
                let depth = self.r.u32()?;
                let at = self.label(depth)?;
                let want = self.wanted(at);
                let test = self.condition()?;
                self.check(&want)?;
                self.jump_if(at, want.len(), test);
            }
            0x0e => self.table_jump()?,
            0x0f => {
                let want = self.control[0].ty.results().to_vec();
                self.check(&want)?;
                self.leave(want.len());
                self.unreachable();
            }
            0x10 | 0x12 => {
                let i = self.r.u32()?;
                let (_, f) = self.func_type(i)?;
                let inner = (i as usize).checked_sub(self.m.outer[0]);
                match inner {
                    _ if op == 0x12 => self.tail_call(Op::TailCall, &f, 0, i as u64)?,
                    Some(i) => self.call(Op::Call, &f, 0, i as u64)?,
                    None => self.call(Op::CallOuter, &f, 0, i as u64)?,
                }
            }
            0x11 | 0x13 => {
                let (t, f) = self.sig_index()?;
                let (table, ty, at) = self.table_index()?;
                if !self.types.matches(ty, FUNCREF) {
                    return Err("call_indirect: immediate table is not of function type".into());
                }
                // It was above the arguments, so they won't get in its way.
                let e = self.pop(at)?;
                let r = self.reg(&e);
                let imm = t as u64 | (table as u64) << 32;
                if op == 0x11 { self.call(Op::CallTable, &f, r, imm)? } else { self.tail_call(Op::TailCallTable, &f, r, imm)? }
            }
            0x14 | 0x15 => {
                let (t, f) = self.sig_index()?;
                let e = self.pop(Ref(true, Heap::Def(t)))?;
                let r = self.reg(&e);
                if op == 0x14 { self.call(Op::CallRef, &f, r, 0)? } else { self.tail_call(Op::TailCallRef, &f, r, 0)? }
            }
            0x1a => drop(self.pop_any()?),
            0x1b | 0x1c => self.select(op == 0x1c)?,
            0x1f => self.try_table()?,
            0x20 => {
                let i = self.r.u32()?;
                let &(ty, slot) = self.locals.get(i as usize).ok_or_else(|| format!("invalid local index: {i}"))?;
                if !self.set[i as usize] {
                    return Err(format!("uninitialized non-defaultable local: {i}"));
                }
                self.push_at(ty, Loc::Local(slot));
            }
            0x21 | 0x22 => {
                let i = self.r.u32()?;
                self.set_local(i, op == 0x22)?;
            }
            0x23 => {
                let i = self.r.u32()?;
                let g = *self.m.globals.get(i as usize).ok_or_else(|| format!("Invalid global index: {i}"))?;
                if self.constant && g.mutable {
                    return Err("mutable globals cannot be used in constant expressions".into());
                }
                self.define(g.ty, if g.ty == V128 { Op::GlobalGet2 } else { Op::GlobalGet }, 0, 0, i as u64);
            }
            0x24 => {
                let i = self.r.u32()?;
                let g = *self.m.globals.get(i as usize).ok_or_else(|| format!("Invalid global index: {i}"))?;
                if !g.mutable {
                    return Err(format!("immutable global #{i} cannot be assigned"));
                }
                let e = self.pop(g.ty)?;
                let r = self.reg(&e);
                self.emit(if g.ty == V128 { Op::GlobalSet2 } else { Op::GlobalSet }, 0, r, 0, i as u64);
            }
            0x25 => {
                let (t, ty, at) = self.table_index()?;
                self.unary(at, ty, Op::TableGet, t as u64)?;
            }
            0x26 => {
                let (t, ty, at) = self.table_index()?;
                let (v, e) = (self.pop(ty)?, self.pop(at)?);
                let (r, v) = (self.reg(&e), self.reg(&v));
                self.emit(Op::TableSet, 0, r, v, t as u64);
            }
            0x28..=0x35 => {
                const L: [(Op, Val, u32); 14] = [
                    (Op::Load32, I32, 2),
                    (Op::Load64, I64, 3),
                    (Op::Load32, F32, 2),
                    (Op::Load64, F64, 3),
                    (Op::Load8S32, I32, 0),
                    (Op::Load8, I32, 0),
                    (Op::Load16S32, I32, 1),
                    (Op::Load16, I32, 1),
                    (Op::Load8S64, I64, 0),
                    (Op::Load8, I64, 0),
                    (Op::Load16S64, I64, 1),
                    (Op::Load16, I64, 1),
                    (Op::Load32S64, I64, 2),
                    (Op::Load32, I64, 2),
                ];
                let (o, ty, size) = L[op as usize - 0x28];
                self.load(o, 0, ty, size)?;
            }
            0x36..=0x3e => {
                const L: [(Op, Val, u32); 9] = [
                    (Op::Store32, I32, 2),
                    (Op::Store64, I64, 3),
                    (Op::Store32, F32, 2),
                    (Op::Store64, F64, 3),
                    (Op::Store8, I32, 0),
                    (Op::Store16, I32, 1),
                    (Op::Store8, I64, 0),
                    (Op::Store16, I64, 1),
                    (Op::Store32, I64, 2),
                ];
                let (o, ty, size) = L[op as usize - 0x36];
                self.store(o, ty, size)?;
            }
            0x3f => {
                let (m, at) = self.memory_index()?;
                self.define(at, Op::MemorySize, 0, 0, m as u64);
            }
            0x40 => {
                let (m, at) = self.memory_index()?;
                self.unary(at, at, Op::MemoryGrow, m as u64)?;
            }
            0x41 => {
                let v = self.r.s32()? as u32 as u64;
                self.push_at(I32, Loc::Const(v));
            }
            0x42 => {
                let v = self.r.s64()? as u64;
                self.push_at(I64, Loc::Const(v));
            }
            0x43 => {
                let v = u32::from_le_bytes(self.r.fixed()?) as u64;
                self.push_at(F32, Loc::Const(v));
            }
            0x44 => {
                let v = u64::from_le_bytes(self.r.fixed()?);
                self.push_at(F64, Loc::Const(v));
            }
            0x45 | 0x50 => {
                let (ty, o) = if op == 0x45 { (I32, Op::Eq32I) } else { (I64, Op::Eq64I) };
                self.unary(ty, I32, o, 0)?;
            }
            // Those that change nothing but the type.
            0xad | 0xbc..=0xbf => {
                let (from, to) = match op {
                    0xad => (I32, I64),
                    0xbc => (F32, I32),
                    0xbd => (F64, I64),
                    0xbe => (I32, F32),
                    _ => (I64, F64),
                };
                let e = self.pop(from)?;
                self.push_at(to, e.loc);
            }
            0xd0 => {
                let h = self.m.reader().heap(&mut self.r)?;
                self.push_at(Ref(true, h), Loc::Const(0));
            }
            0xd1 => {
                let (e, _) = self.pop_ref()?;
                let r = self.reg(&e);
                self.define(I32, Op::RefIsNull, r, 0, 0);
            }
            0xd2 => {
                let i = self.r.u32()?;
                let (t, _) = self.func_type(i)?;
                if self.constant {
                    self.m.declared.borrow_mut().insert(i);
                } else if !self.m.declared.borrow().contains(&i) {
                    return Err(format!("undeclared reference to function #{i}"));
                }
                self.define(Ref(false, Heap::Def(t)), Op::RefFunc, 0, 0, i as u64);
            }
            0xd3 => self.binary(Ref(true, Heap::Eq), I32, Op::RefEq)?,
            0xd4 => {
                let (e, ty) = self.pop_ref()?;
                let r = self.reg(&e);
                self.emit(Op::RefAsNonNull, 0, r, 0, 0);
                self.push_at(ty, e.loc);
            }
            0xd5 => {
                let depth = self.r.u32()?;
                let at = self.label(depth)?;
                let (e, ty) = self.pop_ref()?;
                let want = self.wanted(at);
                let r = self.reg(&e);
                self.check(&want)?;
                self.jump_if(at, want.len(), Test::Null(r));
                self.push_at(ty, e.loc);
            }
            0xd6 => {
                let depth = self.r.u32()?;
                let at = self.label(depth)?;
                let want = self.wanted(at);
                if want.is_empty() {
                    return Err("br_on_non_null target has no value".into());
                }
                let (e, ty) = self.pop_ref()?;
                let r = self.reg(&e);
                self.push_at(ty, e.loc);
                self.check(&want)?;
                self.jump_if(at, want.len(), Test::NonNull(r));
                self.pop_any()?;
            }
            0xfb..=0xfe => {
                let sub = self.r.u32()?;
                return self.prefixed(op, sub, at);
            }
            _ => return Err(format!("invalid opcode 0x{op:x} at offset {at}")),
        }
        Ok(())
    }

    fn select(&mut self, typed: bool) -> Result<()> {
        let mut ty = None;
        if typed {
            if self.r.u32()? != 1 {
                return Err("invalid number of types for select".into());
            }
            ty = Some(self.m.reader().val(&mut self.r)?);
        }
        let c = self.pop(I32)?;
        let (y, x) = match ty {
            Some(t) => (self.pop(t)?, self.pop(t)?),
            None => (self.pop_any()?, self.pop_any()?),
        };
        let ty = ty.unwrap_or(if x.ty == Bot { y.ty } else { x.ty });
        let same = |v: Val| v == Bot || v == ty;
        if !typed && (ty.is_ref() || !same(x.ty) || !same(y.ty)) {
            return Err("select without type is restricted to number and simd types".into());
        }
        let (x, y, c) = (self.reg(&x), self.reg(&y), self.reg(&c));
        self.define(ty, if ty == V128 { Op::Select2 } else { Op::Select }, x, y, c as u64);
        Ok(())
    }

    fn table_jump(&mut self) -> Result<()> {
        let n = self.r.count(65_520 * 16)?;
        let targets = (0..n + 1).map(|_| self.r.u32()).collect::<Result<Vec<_>>>()?;
        let e = self.pop(I32)?;
        let index = self.reg(&e);
        let arity = self.wanted(self.label(targets[n])?).len();
        let mut seen = std::collections::HashSet::new();
        for &d in targets.iter().filter(|&&d| seen.insert(d)) {
            let want = self.wanted(self.label(d)?);
            if want.len() != arity {
                return Err(format!("br_table: label arity inconsistent with previous {arity}"));
            }
            // The labels may differ in types, so the values keep theirs.
            let save = (self.stack.clone(), self.sp);
            self.check(&want)?;
            (self.stack, self.sp) = save;
        }
        if !self.is_quiet() {
            self.emit(Op::BrTable, 0, index, 0, n as u64 + 1);
            let first = self.code.len();
            for _ in 0..n + 1 {
                self.emit(Op::Br, 0, 0, 0, 0);
            }
            // Values have to be moved on some of the ways.
            let mut stubs = std::collections::HashMap::new();
            for (i, &d) in targets.iter().enumerate() {
                let at = self.label(d)?;
                if at != 0 && self.in_place(arity, self.control[at].slot) {
                    self.aim(at, Hole::Low(first + i));
                    continue;
                }
                let to = match stubs.get(&d) {
                    Some(&to) => to,
                    None => {
                        let to = self.code.len();
                        let save = self.stack.clone();
                        self.jump(at, arity);
                        self.stack = save;
                        stubs.insert(d, to);
                        to
                    }
                };
                self.fill(Hole::Low(first + i), to);
            }
        }
        self.unreachable();
        Ok(())
    }

    fn add_handler(&mut self) -> Option<u32> {
        if self.is_quiet() {
            return None;
        }
        self.handlers.push(Handler { start: self.code.len() as u32, end: u32::MAX, parent: self.handler, catches: Vec::new() });
        Some(self.handlers.len() as u32 - 1)
    }
    /// Begins a `try` of the old kind, with a slot for the exception below
    /// everything else.
    fn open_try(&mut self, ty: BlockType) {
        let (height, slot) = (self.stack.len(), self.sp);
        // The parameters move up, the last slot first.
        let n: usize = ty.params().iter().map(|p| p.slots()).sum();
        for s in (slot..slot + n).rev() {
            self.emit(Op::Mov, s + 1, s, 0, 0);
        }
        self.open(Block::Try, ty.clone());
        self.stack.truncate(height);
        self.sp = slot + 1;
        self.max = self.max.max(self.sp);
        self.push_all(ty.params());
        let own = self.add_handler();
        if let Some(c) = self.control.last_mut() {
            (c.own, c.keep) = (own, Some(slot as u16));
        }
        self.handler = own.or(self.handler);
    }
    fn try_table(&mut self) -> Result<()> {
        let ty = self.block_type()?;
        self.enter(&ty)?;
        let own = self.add_handler();
        for i in 0..self.r.count(10_000)? {
            let kind = self.r.byte()?;
            if kind > 3 {
                return Err(format!("invalid catch kind {kind}"));
            }
            let tag = if kind < 2 { Some(self.tag_index()?) } else { None };
            let depth = self.r.u32()?;
            let at = self.label(depth)?;
            let mut have = tag.as_ref().map_or(Vec::new(), |t| t.1.params.clone());
            if kind & 1 == 1 {
                have.push(Ref(false, Heap::Exn));
            }
            let want = self.wanted(at);
            if have.len() != want.len() || !have.iter().zip(&want).all(|(&a, &b)| self.types.matches(a, b)) {
                return Err("catch kind generates operands that do not match the target".into());
            }
            let Some(h) = own.map(|h| h as usize) else { continue };
            let slots: usize = want.iter().map(|v| v.slots()).sum();
            let slot = if at == 0 { self.sp } else { self.control[at].slot };
            self.max = self.max.max(slot + slots);
            self.handlers[h].catches.push(Catch { tag: tag.map(|t| t.0), with_ref: kind & 1 == 1, keep: None, target: 0, slot: slot as u16 });
            if at == 0 {
                self.exits.push((h, i, slot, slots));
            } else {
                self.aim(at, Hole::Catch(h, i));
            }
        }
        self.open(Block::Block, ty);
        if let Some(c) = self.control.last_mut() {
            c.own = own;
        }
        self.handler = own.or(self.handler);
        Ok(())
    }
}
