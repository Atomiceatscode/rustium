//! Turns syntax trees into bytecode, one function at a time.

use crate::ast::*;
use crate::atoms::{self as a, Atom, Atoms};
use crate::bigint::BigInt;
use crate::code::*;
use crate::scope::*;
use std::cell::{Cell, OnceCell};
use std::rc::Rc;

/// Which part of a program to compile.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    /// An ordinary function.
    Function,
    /// A script or `eval` code, which yields the value of its last statement.
    Program,
    /// The hoisted functions of a module, set up before any module runs.
    ModuleSetup,
    ModuleBody,
}

/// A scope that code is currently inside of.
struct Open {
    id: ScopeId,
    /// For each variable of the scope, unless it is captured.
    regs: Vec<Reg>,
    /// Declarations that have run, so that uses need no check.
    ready: Vec<bool>,
}

/// Something that `break`, `continue` or `return` can leave.
enum Ctl {
    /// A loop, or with `is_loop` false, a `switch` or labelled statement.
    Target { labels: Vec<Atom>, is_loop: bool, plain: bool, breaks: Vec<usize>, continues: Vec<usize>, envs: u32 },
    /// A `for`-`of` loop, protected by a handler.
    Iter { it: Reg, is_async: bool, envs: u32 },
    Finally { kind: Reg, value: Reg, exits: Vec<Exit>, jumps: Vec<usize>, envs: u32 },
    Handler { envs: u32 },
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Exit {
    /// The index of the target in `ctl`.
    Break(usize),
    Continue(usize),
    Return,
}

#[derive(Clone, Copy, Debug)]
enum Place {
    Reg { r: Reg, check: bool },
    Env { depth: u16, slot: u16, check: bool },
    Import { depth: u16, slot: u16 },
    Global,
}

struct Found {
    /// Environments with run-time names that come before the place.
    dynamic: Vec<u16>,
    place: Place,
    kind: Option<Bind>,
    /// A class name seen from inside the class.
    fixed: bool,
}

/// An assignment target whose parts have been evaluated.
enum Target<'a> {
    Var(Atom, Option<Reg>, u32),
    /// A variable being initialised by its declaration.
    Init(Atom, VarKind),
    Member(Reg, Atom, u32),
    Index(Reg, Reg, u32),
    Private(Reg, Reg, u32),
    Super(Reg, u32),
    Pattern(&'a Pat),
    /// `f() = 1` fails after evaluating the call.
    Invalid,
}

pub struct Compiler<'a> {
    atoms: &'a mut Atoms,
    unit: Rc<Unit>,
    code: Code,
    scope: ScopeId,
    open: Vec<Open>,
    ctl: Vec<Ctl>,
    /// Environments pushed since the function began.
    envs: u32,
    next: Reg,
    this_reg: Option<Reg>,
    /// Receives statement values in scripts and `eval` code.
    completion: Option<Reg>,
    /// Jumps taken when `?.` finds nothing.
    chain: Vec<Vec<usize>>,
    part: Part,
    labels: Vec<Atom>,
    /// The resources of the innermost block with `using`.
    using: Option<Reg>,
    too_big: bool,
}

/// Compiles a function whose scopes were analysed as part of `unit`.
pub fn compile(f: &Func, unit: &Rc<Unit>, atoms: &mut Atoms, part: Part) -> Result<Code, String> {
    let code = Code {
        ops: Vec::new(),
        nums: Vec::new(),
        bigs: Vec::new(),
        funcs: Vec::new(),
        classes: Vec::new(),
        templates: Vec::new(),
        joins: Vec::new(),
        regexes: Vec::new(),
        caches: Vec::new(),
        positions: Vec::new(),
        globals: Globals::default(),
        nregs: 0,
        nparams: f.params.len() as u16,
        strict: f.strict,
        is_async: f.is_async && part != Part::ModuleSetup,
        is_generator: f.is_generator,
        kind: f.kind,
        rest: None,
        arguments: None,
        mapped: None,
        unit: unit.clone(),
        heat: Default::default(),
    };
    let mut c = Compiler {
        atoms,
        unit: unit.clone(),
        code,
        scope: NO_SCOPE,
        open: Vec::new(),
        ctl: Vec::new(),
        envs: 0,
        next: f.params.len() as u16,
        this_reg: None,
        completion: None,
        chain: Vec::new(),
        part,
        labels: Vec::new(),
        using: None,
        too_big: false,
    };
    c.code.nregs = c.next;
    c.function(f);
    if c.too_big {
        return Err("Function is too large".into());
    }
    let k = &mut c.code;
    k.ops.shrink_to_fit();
    k.nums.shrink_to_fit();
    k.funcs.shrink_to_fit();
    k.caches.shrink_to_fit();
    k.positions.shrink_to_fit();
    k.regexes.shrink_to_fit();
    Ok(c.code)
}

fn is_anonymous(e: &Expr) -> bool {
    match e {
        Expr::Func(f) => f.name.is_none(),
        Expr::Class(c) => c.name.is_none(),
        Expr::Paren(e) => is_anonymous(e),
        _ => false,
    }
}

/// Whether evaluating the expression might assign to a local variable.
fn may_assign(e: &Expr) -> bool {
    match e {
        Expr::Assign(..) | Expr::Update { .. } | Expr::Yield { .. } => true,
        Expr::Num(_) | Expr::Str(_) | Expr::BigInt(_) | Expr::Regex(..) | Expr::Bool(_) | Expr::Null | Expr::This(_)
        | Expr::Ident(..) | Expr::Func(_) | Expr::NewTarget | Expr::ImportMeta | Expr::SuperMember(..) => false,
        Expr::Template(t) => t.1.iter().any(may_assign),
        Expr::Seq(l) => l.iter().any(may_assign),
        Expr::Array(l) => l.iter().flatten().any(may_assign),
        Expr::Unary(_, e) | Expr::Chain(e) | Expr::Spread(e) | Expr::Await(e) | Expr::Paren(e) | Expr::PrivateIn(_, e, _)
        | Expr::SuperIndex(e, _) => may_assign(e),
        Expr::Binary(_, p, _) => may_assign(&p.0) || may_assign(&p.1),
        Expr::Logical(_, p) => may_assign(&p.0) || may_assign(&p.1),
        Expr::Cond(p) => may_assign(&p.0) || may_assign(&p.1) || may_assign(&p.2),
        Expr::Call { callee, args, .. } | Expr::New { callee, args, .. } => may_assign(callee) || args.iter().any(may_assign),
        Expr::Member { obj, .. } | Expr::Private { obj, .. } => may_assign(obj),
        Expr::Index { obj, key, .. } => may_assign(obj) || may_assign(key),
        Expr::Object(_) | Expr::Class(_) | Expr::TaggedTemplate(_) | Expr::SuperCall(..) | Expr::Import(..) => true,
    }
}

/// Whether the value can be built directly in a variable that the expression
/// itself may use: nothing is written before everything has been read.
fn writes_last(e: &Expr) -> bool {
    match e {
        Expr::Num(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Null | Expr::Ident(..) | Expr::Func(_) | Expr::Binary(..)
        | Expr::Unary(..) | Expr::This(_) | Expr::BigInt(_) => true,
        Expr::Call { args, .. } | Expr::New { args, .. } => !args.iter().any(|a| matches!(a, Expr::Spread(_))),
        Expr::Member { .. } | Expr::Index { .. } => true,
        Expr::Paren(e) => writes_last(e),
        _ => false,
    }
}

impl<'a> Compiler<'a> {
    // ---- emitting -----------------------------------------------------

    fn emit(&mut self, op: Op) -> usize {
        self.code.ops.push(op);
        self.code.ops.len() - 1
    }
    fn at(&mut self, pos: u32) {
        let pc = self.code.ops.len() as u32;
        match self.code.positions.last_mut() {
            Some(l) if l.0 == pc => l.1 = pos,
            Some(l) if l.1 == pos => {}
            _ => self.code.positions.push((pc, pos)),
        }
    }
    fn here(&self) -> u32 {
        self.code.ops.len() as u32
    }
    /// Makes a forward jump land here.
    fn patch(&mut self, at: usize) {
        let to = self.here();
        self.patch_to(at, to);
    }
    fn patch_to(&mut self, at: usize, target: u32) {
        use Op::*;
        match &mut self.code.ops[at] {
            Jump { to } | Loop { to } | JTrue { to, .. } | JFalse { to, .. } | JNullish { to, .. } | JNotNullish { to, .. }
            | JUndef { to, .. } | JNotUndef { to, .. } | JNotInt { to, .. } | JLt { to, .. } | JNotLt { to, .. }
            | JLe { to, .. } | JNotLe { to, .. } | JGt { to, .. } | JNotGt { to, .. } | JGe { to, .. } | JNotGe { to, .. }
            | JStrictEq { to, .. } | JStrictNe { to, .. } | IterNext { to, .. } | Unpack { to, .. } | IterResult { to, .. }
            | ForInNext { to, .. } | Try { to, .. } | Dispose { to, .. } => *to = target,
            op => debug_assert!(false, "not a jump: {op:?}"),
        }
    }
    fn patch_all(&mut self, list: Vec<usize>) {
        list.into_iter().for_each(|j| self.patch(j));
    }
    fn jump(&mut self) -> usize {
        self.emit(Op::Jump { to: 0 })
    }

    fn temps(&mut self, n: u16) -> Reg {
        let r = self.next;
        match self.next.checked_add(n).filter(|&e| e < NO_REG - 64) {
            Some(e) => self.next = e,
            None => self.too_big = true,
        }
        self.code.nregs = self.code.nregs.max(self.next);
        r
    }
    fn temp(&mut self) -> Reg {
        self.temps(1)
    }

    fn cache(&mut self) -> u16 {
        if self.code.caches.len() >= NO_CACHE as usize {
            return NO_CACHE;
        }
        self.code.caches.push(Cell::default());
        self.code.caches.len() as u16 - 1
    }

    fn num(&mut self, d: Reg, n: f64) {
        if n as i32 as f64 == n && !(n == 0.0 && n.is_sign_negative()) {
            self.emit(Op::Int { d, v: n as i32 });
        } else {
            self.code.nums.push(n);
            let i = self.code.nums.len() as u32 - 1;
            self.emit(Op::Num { d, i });
        }
    }
    fn mov(&mut self, d: Reg, s: Reg) {
        if d != s {
            self.emit(Op::Move { d, s });
        }
    }
    fn index_name(&mut self, n: f64) -> Atom {
        self.atoms.intern(&crate::number::to_string(n))
    }

    // ---- scopes and variables -----------------------------------------

    fn open_scope(&mut self, id: ScopeId) {
        let tree = self.unit.tree.clone();
        let s = tree.scope(id);
        let mut regs = Vec::with_capacity(s.vars.len());
        for v in &s.vars {
            let global = s.kind == ScopeKind::Global || (s.kind == ScopeKind::Eval && !s.strict && !v.kind.has_dead_zone());
            if v.captured || (global && v.kind != Bind::Special) {
                regs.push(NO_REG);
                continue;
            }
            let r = self.temp();
            regs.push(r);
            if v.has_dead_zone() && v.early {
                self.emit(Op::Empty { d: r });
            }
        }
        if s.env_size > 0 && s.kind != ScopeKind::With && s.kind != ScopeKind::Module {
            self.emit(Op::PushEnv { n: s.env_size, undef: s.env_undefined });
            self.envs += 1;
        }
        self.open.push(Open { id, regs, ready: vec![false; s.vars.len()] });
        self.scope = id;
    }

    fn close_scope(&mut self) {
        let Some(o) = self.open.pop() else { return };
        let s = self.unit.tree.scope(o.id);
        self.scope = s.parent;
        if s.env_size > 0 {
            self.emit(Op::PopEnv);
            self.envs -= 1;
        }
    }

    fn find(&self, name: Atom) -> Found {
        let mut tree = self.unit.tree.clone();
        let mut id = self.scope;
        let mut depth = 0;
        let mut dynamic = Vec::new();
        loop {
            while id != NO_SCOPE {
                let s = tree.scope(id);
                let here = std::ptr::eq(&*tree, &*self.unit.tree);
                let v = s.find(name).filter(|&i| {
                    let v = &s.vars[i];
                    match s.kind {
                        ScopeKind::Global => v.kind == Bind::Special,
                        ScopeKind::Eval if !s.strict => v.captured && v.kind == Bind::Special || v.kind.has_dead_zone(),
                        _ => true,
                    }
                });
                if let Some(i) = v {
                    let v = &s.vars[i];
                    let open = if here { self.open.iter().rfind(|o| o.id == id) } else { None };
                    let ready = open.is_some_and(|o| o.ready[i]) && s.kind != ScopeKind::Switch;
                    let check = v.has_dead_zone() && !ready;
                    let place = if v.captured {
                        match v.kind {
                            Bind::Import => Place::Import { depth, slot: v.slot },
                            _ => Place::Env { depth, slot: v.slot, check },
                        }
                    } else {
                        Place::Reg { r: open.map_or(0, |o| o.regs[i]), check: check && v.early }
                    };
                    let fixed = s.kind == ScopeKind::Class && v.kind == Bind::Class;
                    return Found { dynamic, place, kind: Some(v.kind), fixed };
                }
                if s.dynamic {
                    dynamic.push(depth);
                }
                depth += (s.env_size > 0) as u16;
                id = s.parent;
            }
            let Some((t, i)) = tree.outer.clone() else { break };
            (tree, id) = (t, i);
        }
        Found { dynamic, place: Place::Global, kind: None, fixed: false }
    }

    /// Reads a variable from where it is known to be.
    fn load_place(&mut self, place: Place, name: Atom, d: Reg, or_undefined: bool) {
        match place {
            Place::Reg { r, check } => {
                if check {
                    self.emit(Op::CheckInit { s: r, name });
                }
                self.mov(d, r);
            }
            Place::Env { depth, slot: i, check: false } => drop(self.emit(Op::GetEnv { d, depth, i })),
            Place::Env { depth, slot: i, check: true } => drop(self.emit(Op::GetEnvChecked { d, depth, i, name })),
            Place::Import { depth, slot: i } => drop(self.emit(Op::GetImport { d, depth, i, name })),
            Place::Global if or_undefined => {
                let c = self.cache();
                self.emit(Op::GetGlobalOr { d, c, name });
            }
            Place::Global => {
                let c = self.cache();
                self.emit(Op::GetGlobal { d, c, name });
            }
        }
    }

    /// Reads a variable. `this` receives the object of a `with` statement.
    fn load(&mut self, name: Atom, d: Reg, or_undefined: bool, this: Option<Reg>) {
        let f = self.find(name);
        if let Some(t) = this {
            self.emit(Op::Undef { d: t });
        }
        let mut done = Vec::new();
        let mark = self.next;
        for depth in f.dynamic {
            let o = this.unwrap_or_else(|| self.temp());
            self.emit(Op::DynFind { d: o, depth, name });
            let skip = self.emit(Op::JUndef { s: o, to: 0 });
            self.emit(Op::GetDyn { d, o, name });
            if this.is_some() && !self.is_with(depth) {
                self.emit(Op::Undef { d: o });
            }
            done.push(self.jump());
            self.patch(skip);
        }
        self.next = mark;
        self.load_place(f.place, name, d, or_undefined);
        self.patch_all(done);
    }

    /// Whether the environment `depth` out belongs to a `with` statement.
    fn is_with(&self, depth: u16) -> bool {
        let mut tree = self.unit.tree.clone();
        let mut id = self.scope;
        let mut left = depth;
        loop {
            while id != NO_SCOPE {
                let s = tree.scope(id);
                if s.env_size > 0 {
                    if left == 0 {
                        return s.kind == ScopeKind::With;
                    }
                    left -= 1;
                }
                id = s.parent;
            }
            let Some((t, i)) = tree.outer.clone() else { return false };
            (tree, id) = (t, i);
        }
    }

    /// Finds at run time which object holds a variable, if any object does.
    fn find_dynamic(&mut self, name: Atom) -> Option<Reg> {
        let f = self.find(name);
        if f.dynamic.is_empty() {
            return None;
        }
        let o = self.temp();
        let mut done = Vec::new();
        for depth in f.dynamic {
            self.emit(Op::DynFind { d: o, depth, name });
            done.push(self.emit(Op::JNotUndef { s: o, to: 0 }));
        }
        self.patch_all(done);
        Some(o)
    }

    fn store(&mut self, name: Atom, s: Reg, dynamic: Option<Reg>, pos: u32) {
        let mut done = None;
        if let Some(o) = dynamic {
            let skip = self.emit(Op::JUndef { s: o, to: 0 });
            self.at(pos);
            self.emit(Op::SetDyn { o, s, name });
            done = Some(self.jump());
            self.patch(skip);
        }
        let f = self.find(name);
        self.at(pos);
        let constant = matches!(f.kind, Some(Bind::Const | Bind::Import)) || f.fixed;
        match f.place {
            Place::Reg { r, check } => {
                if check {
                    self.emit(Op::CheckInit { s: r, name });
                }
                if constant || (f.kind == Some(Bind::SelfName) && self.code.strict) {
                    self.emit(Op::ThrowConst { name });
                } else if f.kind != Some(Bind::SelfName) {
                    self.mov(r, s);
                }
            }
            Place::Env { depth, slot: i, check } => {
                if check {
                    let t = self.temp();
                    self.emit(Op::GetEnvChecked { d: t, depth, i, name });
                    self.next = t;
                }
                if constant || (f.kind == Some(Bind::SelfName) && self.code.strict) {
                    self.emit(Op::ThrowConst { name });
                } else if f.kind != Some(Bind::SelfName) {
                    self.emit(Op::SetEnv { s, depth, i });
                }
            }
            Place::Import { .. } => drop(self.emit(Op::ThrowConst { name })),
            Place::Global => drop(self.set_global(s, name)),
        }
        if let Some(j) = done {
            self.patch(j);
        }
    }

    /// Gives a declared variable its first value.
    fn init(&mut self, name: Atom, s: Reg) {
        // `var` in a block belongs to a scope further out.
        let f = self.find(name);
        match f.place {
            Place::Reg { r, .. } => self.mov(r, s),
            Place::Env { depth, slot: i, .. } => drop(self.emit(Op::SetEnv { s, depth, i })),
            Place::Import { .. } => {}
            Place::Global => drop(self.emit(Op::InitGlobal { s, name })),
        }
        self.mark_ready(name);
    }

    fn set_global(&mut self, s: Reg, name: Atom) -> usize {
        let c = self.cache();
        self.emit(Op::SetGlobal { s, c, name })
    }
    fn mark_ready(&mut self, name: Atom) {
        let tree = self.unit.tree.clone();
        if let Some(o) = self.open.last_mut() {
            if let Some(i) = tree.scope(o.id).find(name) {
                o.ready[i] = true;
            }
        }
    }

    /// The register of an initialised local variable.
    fn local(&self, name: Atom) -> Option<Reg> {
        let f = self.find(name);
        match f.place {
            Place::Reg { r, check: false } if f.dynamic.is_empty() => Some(r),
            _ => None,
        }
    }

    // ---- functions ----------------------------------------------------

    fn function(&mut self, f: &Func) {
        let tree = self.unit.tree.clone();
        let id = f.scope.get();
        let program = self.part != Part::Function;
        // Simple parameters are used right where the caller put them.
        let simple: Vec<Option<Atom>> = f
            .params
            .iter()
            .map(|p| match p.pat {
                Pat::Ident(n, _) => Some(n),
                _ => None,
            })
            .collect();
        self.open_scope(id);
        let s = tree.scope(id);
        if let Some(o) = self.open.last_mut() {
            for (i, n) in simple.iter().enumerate() {
                if let Some(v) = n.and_then(|n| s.find(n)).filter(|&v| !s.vars[v].captured && !s.vars[v].early) {
                    o.regs[v] = i as Reg;
                }
            }
        }
        if s.vars.iter().any(|v| v.kind == Bind::Arguments) {
            let r = self.temp();
            self.code.arguments = Some(r);
            self.init(a::ARGUMENTS, r);
            if s.mapped_arguments {
                let slot = |n: &Option<Atom>| n.and_then(|n| s.find(n)).map_or(u16::MAX, |i| s.vars[i].slot);
                let mut slots: Vec<u16> = simple.iter().map(slot).collect();
                // Of parameters with the same name only the last is linked.
                for i in 0..slots.len() {
                    if slots[i + 1..].contains(&slots[i]) {
                        slots[i] = u16::MAX;
                    }
                }
                self.code.mapped = Some(slots);
                self.emit(Op::LinkArguments { s: r });
            }
        }
        // The caller fills this register before anything runs.
        let rest = f.rest.as_ref().map(|_| self.temp());
        for (name, special) in [(a::THIS, 0), (a::P_NEW_TARGET, 1), (a::P_CALLEE, 2)] {
            if !s.find(name).is_some_and(|i| s.vars[i].kind == Bind::Special) {
                continue;
            }
            let t = self.temp();
            self.emit(match special {
                0 => Op::This { d: t },
                1 => Op::NewTarget { d: t },
                _ => Op::Callee { d: t },
            });
            self.init(name, t);
            self.next = t;
        }
        if let Some(n) = f.name.filter(|&n| s.find(n).is_some_and(|i| s.vars[i].kind == Bind::SelfName)) {
            let t = self.temp();
            self.emit(Op::Callee { d: t });
            self.init(n, t);
            self.next = t;
        }
        let borrowed = s.kind == ScopeKind::Eval && tree.outer.is_some();
        if f.kind != FuncKind::Arrow && f.kind != FuncKind::DerivedConstructor && s.uses_this && !borrowed {
            let r = self.temp();
            self.emit(Op::This { d: r });
            self.this_reg = Some(r);
        }
        self.params(f, &simple, rest);
        let body = f.body_scope.get();
        if body != id {
            self.open_scope(body);
            // Variables start with the value of the parameter they hide.
            for v in &tree.scope(body).vars {
                let hides = s.find(v.name).is_some() && !v.kind.has_dead_zone();
                if hides {
                    let t = self.temp();
                    self.scope = id;
                    let place = self.outer_place(v.name, body);
                    self.load_place(place, v.name, t, false);
                    self.scope = body;
                    self.init(v.name, t);
                    self.next = t;
                }
            }
        }
        if program {
            let r = self.temp();
            self.completion = Some(r);
            self.program_start(tree.scope(id));
        }
        self.hoist(&f.body.borrow());
        if self.part == Part::ModuleSetup {
            self.finish_return(None);
            return;
        }
        if matches!(f.kind, FuncKind::Constructor) {
            let t = self.temps(2);
            self.emit(Op::Callee { d: t });
            self.emit(Op::This { d: t + 1 });
            self.emit(Op::InitFields { f: t, o: t + 1 });
            self.next = t;
        }
        if f.is_generator {
            self.emit(Op::StartGenerator);
        }
        self.with_resources(&f.body.borrow());
        let value = self.completion;
        self.finish_return(value);
    }

    /// Where a parameter lives, seen from the body scope.
    fn outer_place(&self, name: Atom, body: ScopeId) -> Place {
        let f = self.find(name);
        let shift = (self.unit.tree.scope(body).env_size > 0) as u16;
        match f.place {
            Place::Env { depth, slot, .. } => Place::Env { depth: depth + shift, slot, check: false },
            p => p,
        }
    }

    fn finish_return(&mut self, value: Option<Reg>) {
        let s = match value {
            Some(r) => r,
            None => {
                let t = self.temp();
                self.emit(Op::Undef { d: t });
                t
            }
        };
        self.emit_return(s);
    }

    fn emit_return(&mut self, s: Reg) {
        if self.code.kind == FuncKind::DerivedConstructor {
            let t = self.temp();
            self.load_this_unchecked(t);
            self.emit(Op::CheckReturn { s, this: t });
        }
        self.emit(Op::Return { s });
    }

    /// `this` of a derived constructor, which may not be initialised.
    fn load_this_unchecked(&mut self, d: Reg) {
        match self.find(a::THIS).place {
            Place::Reg { r, .. } => self.mov(d, r),
            Place::Env { depth, slot: i, .. } => drop(self.emit(Op::GetEnv { d, depth, i })),
            _ => drop(self.emit(Op::This { d })),
        }
    }

    fn params(&mut self, f: &Func, simple: &[Option<Atom>], rest: Option<Reg>) {
        for (i, p) in f.params.iter().enumerate() {
            let r = i as Reg;
            if let Some(init) = &p.init {
                let skip = self.emit(Op::JNotUndef { s: r, to: 0 });
                self.named(init, simple[i], r);
                self.patch(skip);
            }
            match &p.pat {
                // Of parameters with the same name the last one counts.
                Pat::Ident(n, _) if simple[i + 1..].contains(&Some(*n)) => {}
                Pat::Ident(n, _) => self.init(*n, r),
                pat => {
                    let mark = self.next;
                    self.assign_pattern(pat, r, Some(VarKind::Let));
                    self.next = mark;
                }
            }
        }
        if let (Some(p), Some(r)) = (&f.rest, rest) {
            self.code.rest = Some(r);
            self.assign_to(p, r, Some(VarKind::Let));
        }
    }

    /// Declares what a script or `eval` code adds to its surroundings.
    fn program_start(&mut self, s: &Scope) {
        if s.kind == ScopeKind::Global {
            for v in &s.vars {
                match v.kind {
                    Bind::Function => self.code.globals.functions.push(v.name),
                    Bind::Var => self.code.globals.vars.push(v.name),
                    Bind::Let | Bind::Class => self.code.globals.lexical.push((v.name, false)),
                    Bind::Const => self.code.globals.lexical.push((v.name, true)),
                    _ => {}
                }
            }
            self.emit(Op::DeclareGlobals);
        } else if s.kind == ScopeKind::Eval && !s.strict {
            let depth = self.eval_target();
            if depth == u16::MAX {
                self.code.globals.functions.extend(s.vars.iter().filter(|v| v.kind == Bind::Function).map(|v| v.name));
                self.emit(Op::CheckGlobalFuncs);
            }
            for v in s.vars.iter().filter(|v| v.kind == Bind::Var) {
                self.emit(Op::DeclareEvalVar { s: NO_REG, depth, name: v.name });
            }
        }
    }

    /// The environment that receives variables of sloppy `eval` code, or
    /// `u16::MAX` for the global object.
    fn eval_target(&self) -> u16 {
        let mut tree = self.unit.tree.clone();
        let mut id = self.scope;
        let mut depth = 0;
        loop {
            while id != NO_SCOPE {
                let s = tree.scope(id);
                if s.dynamic && s.kind != ScopeKind::With {
                    return depth;
                }
                depth += (s.env_size > 0) as u16;
                id = s.parent;
            }
            let Some((t, i)) = tree.outer.clone() else { return u16::MAX };
            (tree, id) = (t, i);
        }
    }

    /// The slot of a variable of the function around sloppy `eval` code.
    fn eval_twin(&self, name: Atom) -> Option<u16> {
        let mut tree = self.unit.tree.clone();
        let mut id = self.scope;
        loop {
            while id != NO_SCOPE {
                let s = tree.scope(id);
                if s.dynamic && s.kind != ScopeKind::With {
                    return s.find(name).map(|i| &s.vars[i]).filter(|v| v.captured).map(|v| v.slot);
                }
                id = s.parent;
            }
            let (t, i) = tree.outer.clone()?;
            (tree, id) = (t, i);
        }
    }

    /// Creates the functions declared directly in a list of statements.
    fn hoist(&mut self, list: &[Stmt]) {
        if self.part == Part::ModuleBody && self.open.len() == 1 {
            return;
        }
        for s in list {
            let mut s = s;
            while let Stmt::Labeled(_, inner) = s {
                s = inner;
            }
            if let Stmt::Export(e) = s {
                if let ExportDecl::Decl(inner) | ExportDecl::DefaultDecl(inner) = &**e {
                    s = inner;
                }
            }
            let Stmt::Func(f) = s else { continue };
            let name = f.name.unwrap_or(a::EMPTY);
            let t = self.temp();
            self.closure(f, name, t);
            let here = self.unit.tree.scope(self.scope);
            if here.kind == ScopeKind::Global {
                self.emit(Op::DefineGlobalFunc { s: t, name });
            } else if here.kind == ScopeKind::Eval && !here.strict {
                let depth = self.eval_target();
                // The function replaces a variable that exists already.
                match self.eval_twin(name) {
                    Some(i) => self.emit(Op::SetEnv { s: t, depth, i }),
                    None => self.emit(Op::DeclareEvalVar { s: t, depth, name }),
                };
            } else {
                self.init(name, t);
            }
            self.next = t;
        }
    }

    fn closure(&mut self, f: &Rc<Func>, name: Atom, d: Reg) {
        let name = if name == a::STAR_DEFAULT { a::DEFAULT } else { name };
        self.code.funcs.push((f.clone(), name));
        let i = self.code.funcs.len() as u32 - 1;
        self.emit(Op::Closure { d, i });
    }

    // ---- statements ---------------------------------------------------

    fn statements(&mut self, list: &[Stmt]) {
        list.iter().for_each(|s| self.stmt(s));
    }

    /// The same for a whole block, whose `using` declarations end with it.
    fn with_resources(&mut self, list: &[Stmt]) {
        let kinds = list.iter().filter_map(|s| match s {
            Stmt::Var(k @ (VarKind::Using | VarKind::AwaitUsing), _) => Some(*k),
            _ => None,
        });
        let strongest = kinds.fold(None, |a, k| if a == Some(VarKind::AwaitUsing) { a } else { Some(k) });
        match strongest {
            Some(k) => self.disposing(k == VarKind::AwaitUsing, |c| c.statements(list)),
            None => self.statements(list),
        }
    }

    /// Compiles code so that resources it declares are disposed of on all ways
    /// out. This works like `finally`.
    fn disposing(&mut self, is_async: bool, body: impl FnOnce(&mut Self)) {
        let s = self.temp();
        self.emit(Op::Disposer { d: s });
        let kind = self.temps(2);
        let value = kind + 1;
        let at = self.emit(Op::Try { d: value, to: 0 });
        self.ctl.push(Ctl::Finally { kind, value, exits: vec![], jumps: vec![], envs: self.envs });
        self.ctl.push(Ctl::Handler { envs: self.envs });
        let outer = self.using.replace(s);
        body(self);
        self.using = outer;
        let exits = self.end_protected(kind, at);
        let d = self.temp();
        let start = self.here();
        let done = self.emit(Op::Dispose { s, k: kind, d, to: 0 });
        if is_async {
            let failed = self.emit(Op::Try { d, to: 0 });
            self.emit(Op::Await { d, s: d });
            self.emit(Op::EndTry);
            self.emit(Op::Loop { to: start });
            self.patch(failed);
            self.emit(Op::Suppress { k: kind, e: d });
        }
        self.emit(Op::Loop { to: start });
        self.patch(done);
        self.go_on(kind, exits);
    }

    fn block(&mut self, b: &Block) {
        let mark = self.next;
        self.open_scope(b.scope.get());
        self.hoist(&b.stmts);
        self.with_resources(&b.stmts);
        self.close_scope();
        self.next = mark;
    }

    fn clear_completion(&mut self) {
        if let Some(d) = self.completion {
            self.emit(Op::Undef { d });
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        let mark = self.next;
        let labels = std::mem::take(&mut self.labels);
        match s {
            Stmt::Empty => {}
            Stmt::Debugger => drop(self.emit(Op::Debugger)),
            Stmt::Expr(e) => match self.completion {
                Some(d) => {
                    let r = self.expr(e);
                    self.mov(d, r);
                }
                None => self.effect(e),
            },
            Stmt::Var(kind, list) => self.declarations(*kind, list),
            Stmt::Func(f) => {
                // The function exists already. Sloppy mode now also assigns it
                // to the variable outside the block.
                let name = f.name.unwrap_or(a::EMPTY);
                if self.unit.tree.hoisted_functions.contains(&f.start) {
                    let t = self.temp();
                    self.load(name, t, false, None);
                    self.store_outside(name, t);
                }
            }
            Stmt::Class(c) => {
                let t = self.temps(2);
                self.class(c, c.name, t);
                self.init(c.name.unwrap_or(a::EMPTY), t);
            }
            Stmt::Return(e) => {
                let r = match e {
                    Some(e) if self.code.kind == FuncKind::ClassInit && is_anonymous(e) => {
                        // A function in a field is named after the field.
                        let t = self.expr_temp(e);
                        let k = self.temp();
                        self.emit(Op::Callee { d: k });
                        self.emit(Op::SetName { f: t, k, prefix: 3 });
                        t
                    }
                    Some(e) => self.expr(e),
                    None => {
                        let t = self.temp();
                        self.emit(Op::Undef { d: t });
                        t
                    }
                };
                if self.code.is_async && self.code.is_generator && e.is_some() {
                    let t = self.temp();
                    self.emit(Op::Await { d: t, s: r });
                    self.exit(Exit::Return, t);
                } else {
                    self.exit(Exit::Return, r);
                }
            }
            Stmt::If(t, yes, no) => {
                self.clear_completion();
                let mut to_no = Vec::new();
                self.cond(t, false, &mut to_no);
                self.next = mark;
                self.stmt(yes);
                if let Some(no) = no {
                    let done = self.jump();
                    self.patch_all(to_no);
                    self.stmt(no);
                    self.patch(done);
                } else {
                    self.patch_all(to_no);
                }
            }
            Stmt::While(t, body) => {
                self.clear_completion();
                let start = self.here();
                let mut out = Vec::new();
                self.cond(t, false, &mut out);
                self.next = mark;
                self.enter_loop(labels);
                self.stmt(body);
                let (breaks, continues) = self.leave_target();
                continues.into_iter().for_each(|c| self.patch_to(c, start));
                self.emit(Op::Loop { to: start });
                self.patch_all(out);
                self.patch_all(breaks);
            }
            Stmt::DoWhile(body, t) => {
                self.clear_completion();
                let start = self.here();
                self.enter_loop(labels);
                self.stmt(body);
                let (breaks, continues) = self.leave_target();
                self.patch_all(continues);
                let mut out = Vec::new();
                self.cond(t, false, &mut out);
                self.emit(Op::Loop { to: start });
                self.patch_all(out);
                self.patch_all(breaks);
            }
            Stmt::For(f) => self.for_loop(&f.init, &f.test, &f.update, &f.body, f.scope.get(), labels),
            Stmt::ForEach(f) => self.for_each(f, labels),
            Stmt::Break(label) | Stmt::Continue(label) => {
                let is_break = matches!(s, Stmt::Break(_));
                let found = self.ctl.iter().rposition(|c| match c {
                    Ctl::Target { labels, is_loop, plain, .. } => match label {
                        Some(l) => labels.contains(l),
                        None => *is_loop || (is_break && *plain),
                    },
                    _ => false,
                });
                if let Some(i) = found {
                    self.exit(if is_break { Exit::Break(i) } else { Exit::Continue(i) }, 0);
                }
            }
            Stmt::Throw(e, pos) => {
                let r = self.expr(e);
                self.at(*pos);
                self.emit(Op::Throw { s: r });
            }
            Stmt::Try(t) => {
                let Try { block, param, handler, param_scope, finalizer } = &**t;
                self.clear_completion();
                match finalizer {
                    None => self.try_catch(block, param, handler, param_scope.get()),
                    Some(f) => self.try_finally(block, param, handler, param_scope.get(), f),
                }
            }
            Stmt::Switch(s) => self.switch(&s.on, &s.cases, s.scope.get(), labels),
            Stmt::Labeled(l, body) => {
                let mut labels = labels;
                labels.push(*l);
                let mut inner = &**body;
                while let Stmt::Labeled(_, b) = inner {
                    inner = b;
                }
                if matches!(inner, Stmt::For(_) | Stmt::ForEach(_) | Stmt::While(..) | Stmt::DoWhile(..)) {
                    self.labels = labels;
                    self.stmt(body);
                } else {
                    let envs = self.envs;
                    self.ctl.push(Ctl::Target { labels, is_loop: false, plain: false, breaks: vec![], continues: vec![], envs });
                    self.stmt(body);
                    let (breaks, _) = self.leave_target();
                    self.patch_all(breaks);
                }
            }
            Stmt::Block(b) => self.block(b),
            Stmt::With(e, body, scope) => {
                self.clear_completion();
                let r = self.expr(e);
                self.emit(Op::PushWith { s: r });
                self.envs += 1;
                self.open_scope(scope.get());
                self.stmt(body);
                self.close_scope();
            }
            Stmt::Import(_) => {}
            Stmt::Export(d) => match &**d {
                ExportDecl::Decl(s) | ExportDecl::DefaultDecl(s) => self.stmt(s),
                ExportDecl::Default(e) => {
                    let t = self.temp();
                    self.named(e, Some(a::DEFAULT), t);
                    self.init(a::STAR_DEFAULT, t);
                }
                _ => {}
            },
        }
        self.next = mark;
    }

    /// Assigns to the variable of this name outside the current block.
    fn store_outside(&mut self, name: Atom, s: Reg) {
        let tree = self.unit.tree.clone();
        let here = self.scope;
        let mut id = here;
        let mut shift = 0;
        loop {
            let sc = tree.scope(id);
            let is_block = matches!(sc.kind, ScopeKind::Block | ScopeKind::Switch | ScopeKind::Catch | ScopeKind::With | ScopeKind::Class);
            if !is_block {
                break;
            }
            shift += (sc.env_size > 0) as u16;
            id = sc.parent;
        }
        self.scope = id;
        let f = self.find(name);
        self.scope = here;
        match f.place {
            Place::Reg { r, .. } => self.mov(r, s),
            Place::Env { depth, slot: i, .. } => drop(self.emit(Op::SetEnv { s, depth: depth + shift, i })),
            Place::Import { .. } => {}
            Place::Global => {
                if let Some(&depth) = f.dynamic.first() {
                    let o = self.temp();
                    self.emit(Op::DynFind { d: o, depth: depth + shift, name });
                    let skip = self.emit(Op::JUndef { s: o, to: 0 });
                    self.emit(Op::SetDyn { o, s, name });
                    let done = self.jump();
                    self.patch(skip);
                    self.set_global(s, name);
                    self.patch(done);
                } else {
                    self.set_global(s, name);
                }
            }
        }
    }

    fn declarations(&mut self, kind: VarKind, list: &[(Pat, Option<Expr>)]) {
        for (p, init) in list {
            let mark = self.next;
            match (p, init) {
                (Pat::Ident(n, pos), Some(e)) => {
                    if kind != VarKind::Var {
                        // Build the value in the variable itself if possible.
                        let f = self.find(*n);
                        if let Place::Reg { r, check: false } = f.place {
                            self.named(e, Some(*n), r);
                            self.register(kind, r);
                            self.mark_ready(*n);
                            continue;
                        }
                        let t = self.temp();
                        self.named(e, Some(*n), t);
                        self.register(kind, t);
                        self.init(*n, t);
                    } else {
                        let o = self.find_dynamic(*n);
                        let place = if o.is_none() { self.local(*n) } else { None };
                        match place {
                            Some(r) if writes_last(e) => self.named(e, Some(*n), r),
                            _ => {
                                let t = self.temp();
                                self.named(e, Some(*n), t);
                                self.store(*n, t, o, *pos);
                            }
                        }
                    }
                }
                (Pat::Ident(n, _), None) => {
                    if kind == VarKind::Let {
                        let t = self.temp();
                        self.emit(Op::Undef { d: t });
                        self.init(*n, t);
                    }
                }
                (p, Some(e)) => {
                    let r = self.expr_temp(e);
                    self.assign_pattern(p, r, Some(kind));
                }
                (_, None) => {}
            }
            self.next = mark;
        }
    }

    /// Remembers the value of a `using` declaration for its disposal.
    fn register(&mut self, kind: VarKind, v: Reg) {
        if let (VarKind::Using | VarKind::AwaitUsing, Some(s)) = (kind, self.using) {
            self.emit(Op::Use { s, v, is_async: kind == VarKind::AwaitUsing });
        }
    }

    fn enter_loop(&mut self, labels: Vec<Atom>) {
        let envs = self.envs;
        self.ctl.push(Ctl::Target { labels, is_loop: true, plain: true, breaks: vec![], continues: vec![], envs });
    }
    fn leave_target(&mut self) -> (Vec<usize>, Vec<usize>) {
        match self.ctl.pop() {
            Some(Ctl::Target { breaks, continues, .. }) => (breaks, continues),
            _ => (vec![], vec![]),
        }
    }

    fn for_loop(&mut self, init: &ForInit, test: &Option<Expr>, update: &Option<Expr>, body: &Stmt, scope: ScopeId, labels: Vec<Atom>) {
        self.open_scope(scope);
        if let ForInit::Var(k @ (VarKind::Using | VarKind::AwaitUsing), _) = init {
            self.disposing(*k == VarKind::AwaitUsing, |c| c.for_parts(init, test, update, body, scope, labels));
        } else {
            self.for_parts(init, test, update, body, scope, labels);
        }
        self.close_scope();
    }
    fn for_parts(&mut self, init: &ForInit, test: &Option<Expr>, update: &Option<Expr>, body: &Stmt, scope: ScopeId, labels: Vec<Atom>) {
        match init {
            ForInit::None => {}
            ForInit::Expr(e) => self.effect(e),
            ForInit::Var(k, list) => self.declarations(*k, list),
        }
        self.clear_completion();
        // Closures see a separate copy of the variables for each iteration.
        let copies = self.unit.tree.scope(scope).env_size > 0 && matches!(init, ForInit::Var(VarKind::Let, _));
        if copies {
            self.emit(Op::CloneEnv);
        }
        let mark = self.next;
        let start = self.here();
        let mut out = Vec::new();
        if let Some(t) = test {
            self.cond(t, false, &mut out);
        }
        self.next = mark;
        self.enter_loop(labels);
        self.stmt(body);
        let (breaks, continues) = self.leave_target();
        self.patch_all(continues);
        if copies {
            self.emit(Op::CloneEnv);
        }
        if let Some(u) = update {
            self.effect(u);
        }
        self.next = mark;
        self.emit(Op::Loop { to: start });
        self.patch_all(out);
        self.patch_all(breaks);
    }

    fn for_each(&mut self, f: &ForEach, labels: Vec<Atom>) {
        if let ForHead::Var(VarKind::Var, Pat::Ident(n, pos), Some(init)) = &f.head {
            let t = self.temp();
            self.named(init, Some(*n), t);
            self.store(*n, t, None, *pos);
        }
        let it = self.temps(3);
        let object = {
            let mark = self.next;
            self.open_scope(f.head_scope.get());
            let r = self.expr(&f.object);
            let t = if r < mark { r } else { mark };
            if r != t {
                self.mov(t, r);
            }
            self.close_scope();
            self.next = mark + 1;
            t
        };
        self.clear_completion();
        if f.of {
            self.emit(Op::Iter { d: it, s: object, is_async: f.is_await, full: false });
        } else {
            self.emit(Op::ForIn { d: it, s: object });
        }
        let value = self.temp();
        self.enter_loop(labels);
        let start = self.here();
        let done = if !f.of {
            self.emit(Op::ForInNext { it, d: value, to: 0 })
        } else if f.is_await {
            self.emit(Op::IterCall { it, d: value });
            self.emit(Op::Await { d: value, s: value });
            self.emit(Op::IterResult { it, d: value, to: 0 })
        } else {
            self.emit(Op::IterNext { it, d: value, to: 0 })
        };
        let error = self.temp();
        let mut handler = None;
        if f.of {
            handler = Some(self.emit(Op::Try { d: error, to: 0 }));
            self.ctl.push(Ctl::Iter { it, is_async: f.is_await, envs: self.envs });
        }
        let mark = self.next;
        self.open_scope(f.scope.get());
        match &f.head {
            ForHead::Var(k @ (VarKind::Using | VarKind::AwaitUsing), p, _) => {
                self.disposing(*k == VarKind::AwaitUsing, |c| {
                    c.register(*k, value);
                    c.assign_to(p, value, Some(*k));
                    c.stmt(&f.body);
                });
            }
            ForHead::Var(k, p, _) => {
                self.assign_to(p, value, Some(*k));
                self.stmt(&f.body);
            }
            ForHead::Pat(p) => {
                self.assign_to(p, value, None);
                self.stmt(&f.body);
            }
        }
        self.close_scope();
        self.next = mark;
        if f.of {
            self.emit(Op::EndTry);
            self.ctl.pop();
        }
        let (breaks, continues) = self.leave_target();
        continues.into_iter().for_each(|c| self.patch_to(c, start));
        self.emit(Op::Loop { to: start });
        if let Some(h) = handler {
            self.patch(h);
            if f.is_await {
                let t = self.temp();
                self.emit(Op::IterReturn { it, d: t, silent: true });
                let skip = self.emit(Op::JUndef { s: t, to: 0 });
                // A failure here must not hide the first one.
                let hidden = self.temp();
                let guard = self.emit(Op::Try { d: hidden, to: 0 });
                self.emit(Op::Await { d: t, s: t });
                self.emit(Op::EndTry);
                self.patch(guard);
                self.patch(skip);
            } else {
                self.emit(Op::IterAbort { it });
            }
            self.emit(Op::Throw { s: error });
        }
        self.patch(done);
        self.patch_all(breaks);
    }

    fn switch(&mut self, on: &Expr, cases: &[(Option<Expr>, Vec<Stmt>)], scope: ScopeId, labels: Vec<Atom>) {
        self.clear_completion();
        let value = self.expr_temp(on);
        self.open_scope(scope);
        for (_, body) in cases {
            self.hoist(body);
        }
        let envs = self.envs;
        let mut entries = Vec::new();
        for (test, _) in cases {
            let Some(t) = test else {
                entries.push(0);
                continue;
            };
            let mark = self.next;
            let r = self.expr(t);
            entries.push(self.emit(Op::JStrictEq { a: value, b: r, to: 0 }));
            self.next = mark;
        }
        let otherwise = self.jump();
        self.ctl.push(Ctl::Target { labels, is_loop: false, plain: true, breaks: vec![], continues: vec![], envs });
        let mut has_default = false;
        for ((test, body), entry) in cases.iter().zip(entries) {
            if test.is_some() {
                self.patch(entry);
            } else {
                has_default = true;
                self.patch(otherwise);
            }
            self.statements(body);
        }
        if !has_default {
            self.patch(otherwise);
        }
        let (breaks, _) = self.leave_target();
        self.patch_all(breaks);
        self.close_scope();
    }

    fn try_catch(&mut self, block: &Block, param: &Option<Pat>, handler: &Option<Block>, scope: ScopeId) {
        let error = self.temp();
        let at = self.emit(Op::Try { d: error, to: 0 });
        self.ctl.push(Ctl::Handler { envs: self.envs });
        self.block(block);
        self.ctl.pop();
        self.emit(Op::EndTry);
        let done = self.jump();
        self.patch(at);
        if let Some(h) = handler {
            self.clear_completion();
            self.open_scope(scope);
            if let Some(p) = param {
                self.assign_to(p, error, Some(VarKind::Let));
            }
            self.block(h);
            self.close_scope();
        }
        self.patch(done);
    }

    /// All ways out of the block pass through the `finally` code with a number
    /// that says where to go afterwards: 0 to fall through, 1 to throw.
    fn try_finally(&mut self, block: &Block, param: &Option<Pat>, handler: &Option<Block>, scope: ScopeId, finalizer: &Block) {
        let kind = self.temps(2);
        let value = kind + 1;
        let at = self.emit(Op::Try { d: value, to: 0 });
        self.ctl.push(Ctl::Finally { kind, value, exits: vec![], jumps: vec![], envs: self.envs });
        self.ctl.push(Ctl::Handler { envs: self.envs });
        if handler.is_some() {
            self.try_catch(block, param, handler, scope);
        } else {
            self.block(block);
        }
        let exits = self.end_protected(kind, at);
        // The value of the block survives the `finally` code.
        let outer = self.completion;
        if outer.is_some() {
            self.completion = Some(self.temp());
        }
        self.block(finalizer);
        self.completion = outer;
        self.go_on(kind, exits);
    }

    /// Ends the part of a `try` statement before the `finally` code. Gives the
    /// ways to go on after that.
    fn end_protected(&mut self, kind: Reg, at: usize) -> Vec<Exit> {
        self.ctl.pop();
        self.emit(Op::EndTry);
        self.emit(Op::Int { d: kind, v: 0 });
        let normal = self.jump();
        self.patch(at);
        self.emit(Op::Int { d: kind, v: 1 });
        let Some(Ctl::Finally { exits, jumps, .. }) = self.ctl.pop() else { return vec![] };
        self.patch(normal);
        self.patch_all(jumps);
        exits
    }
    /// Goes on after `finally` code the way `kind` says.
    fn go_on(&mut self, kind: Reg, exits: Vec<Exit>) {
        let value = kind + 1;
        let next = self.emit(Op::JNotInt { s: kind, v: 1, to: 0 });
        self.emit(Op::Throw { s: value });
        self.patch(next);
        for (i, e) in exits.into_iter().enumerate() {
            let next = self.emit(Op::JNotInt { s: kind, v: i as u16 + 2, to: 0 });
            self.exit(e, value);
            self.patch(next);
        }
    }

    /// Leaves for a target or the caller, cleaning up on the way.
    fn exit(&mut self, e: Exit, value: Reg) {
        let envs = self.envs;
        let mut i = self.ctl.len();
        while i > 0 {
            i -= 1;
            let level = match &self.ctl[i] {
                Ctl::Target { envs, .. } => *envs,
                Ctl::Iter { envs, .. } | Ctl::Finally { envs, .. } | Ctl::Handler { envs } => *envs,
            };
            let is_target = e == Exit::Break(i) || e == Exit::Continue(i);
            if is_target || !matches!(self.ctl[i], Ctl::Target { .. }) {
                while self.envs > level {
                    self.emit(Op::PopEnv);
                    self.envs -= 1;
                }
            }
            if is_target {
                let j = self.jump();
                if let Ctl::Target { breaks, continues, .. } = &mut self.ctl[i] {
                    if matches!(e, Exit::Break(_)) { breaks } else { continues }.push(j);
                }
                self.envs = envs;
                return;
            }
            match &self.ctl[i] {
                Ctl::Target { .. } => {}
                Ctl::Handler { .. } => drop(self.emit(Op::EndTry)),
                &Ctl::Iter { it, is_async, .. } => {
                    self.emit(Op::EndTry);
                    if i > 0 && e == Exit::Continue(i - 1) {
                        // The next iteration uses the iterator again.
                    } else if is_async {
                        let t = self.temp();
                        self.emit(Op::IterReturn { it, d: t, silent: false });
                        let skip = self.emit(Op::JUndef { s: t, to: 0 });
                        self.emit(Op::Await { d: t, s: t });
                        self.emit(Op::CheckObject { s: t });
                        self.patch(skip);
                    } else {
                        self.emit(Op::IterClose { it });
                    }
                }
                &Ctl::Finally { kind, value: slot, .. } => {
                    if e == Exit::Return {
                        self.mov(slot, value);
                    }
                    let Ctl::Finally { exits, .. } = &mut self.ctl[i] else { return };
                    let n = exits.iter().position(|x| *x == e).unwrap_or(exits.len());
                    if n == exits.len() {
                        exits.push(e);
                    }
                    self.emit(Op::Int { d: kind, v: n as i32 + 2 });
                    let j = self.jump();
                    if let Ctl::Finally { jumps, .. } = &mut self.ctl[i] {
                        jumps.push(j);
                    }
                    self.envs = envs;
                    return;
                }
            }
        }
        self.emit_return(value);
        self.envs = envs;
    }

    // ---- conditions ---------------------------------------------------

    /// Jumps if the truth of the expression is `sense`, else falls through.
    fn cond(&mut self, e: &Expr, sense: bool, out: &mut Vec<usize>) {
        let mark = self.next;
        match e {
            Expr::Paren(e) => self.cond(e, sense, out),
            Expr::Unary(UnaryOp::Not, e) => self.cond(e, !sense, out),
            Expr::Bool(b) => {
                if *b == sense {
                    out.push(self.jump());
                }
            }
            Expr::Logical(op @ (LogicalOp::And | LogicalOp::Or), p) => {
                // The value that decides the result without the right side.
                let short = *op == LogicalOp::Or;
                if short == sense {
                    self.cond(&p.0, sense, out);
                    self.cond(&p.1, sense, out);
                } else {
                    let mut skip = Vec::new();
                    self.cond(&p.0, short, &mut skip);
                    self.cond(&p.1, sense, out);
                    self.patch_all(skip);
                }
            }
            Expr::Binary(op, p, pos) => {
                use BinOp::*;
                if !matches!(op, Lt | Gt | Le | Ge | StrictEq | StrictNe) || type_test(*op, &p.0, &p.1).is_some() {
                    let s = self.expr(e);
                    out.push(self.emit(if sense { Op::JTrue { s, to: 0 } } else { Op::JFalse { s, to: 0 } }));
                    self.next = mark;
                    return;
                }
                let (a, b) = self.operands(&p.0, &p.1);
                self.at(*pos);
                let to = 0;
                out.push(self.emit(match (op, sense) {
                    (Lt, true) => Op::JLt { a, b, to },
                    (Lt, false) => Op::JNotLt { a, b, to },
                    (Le, true) => Op::JLe { a, b, to },
                    (Le, false) => Op::JNotLe { a, b, to },
                    (Gt, true) => Op::JGt { a, b, to },
                    (Gt, false) => Op::JNotGt { a, b, to },
                    (Ge, true) => Op::JGe { a, b, to },
                    (Ge, false) => Op::JNotGe { a, b, to },
                    (StrictEq, true) | (StrictNe, false) => Op::JStrictEq { a, b, to },
                    _ => Op::JStrictNe { a, b, to },
                }));
            }
            e => {
                let s = self.expr(e);
                out.push(self.emit(if sense { Op::JTrue { s, to: 0 } } else { Op::JFalse { s, to: 0 } }));
            }
        }
        self.next = mark;
    }

    // ---- expressions --------------------------------------------------

    /// Evaluates into any register, which may be that of a variable.
    fn expr(&mut self, e: &Expr) -> Reg {
        match e {
            Expr::Ident(n, _) => {
                if let Some(r) = self.local(*n) {
                    return r;
                }
            }
            Expr::Paren(e) => return self.expr(e),
            Expr::This(_) if self.this_reg.is_some() => return self.this_reg.unwrap_or(0),
            _ => {}
        }
        self.expr_temp(e)
    }

    fn expr_temp(&mut self, e: &Expr) -> Reg {
        let t = self.temp();
        self.expr_to(e, t);
        self.next = t + 1;
        t
    }

    /// Two operands. The first must survive assignments in the second.
    fn operands(&mut self, x: &Expr, y: &Expr) -> (Reg, Reg) {
        let mut a = self.expr(x);
        if matches!(x, Expr::Ident(..) | Expr::Paren(_)) && may_assign(y) {
            let t = self.temp();
            self.mov(t, a);
            a = t;
        }
        let b = self.expr(y);
        (a, b)
    }

    /// Evaluates for side effects only.
    fn effect(&mut self, e: &Expr) {
        let mark = self.next;
        match e {
            Expr::Update { dec, target, pos, .. } => {
                if let Expr::Ident(n, _) = &**target {
                    let f = self.find(*n);
                    if let (Some(r), Some(Bind::Var | Bind::Let | Bind::Param | Bind::CatchParam)) = (self.local(*n), f.kind) {
                        self.at(*pos);
                        self.emit(if *dec { Op::Dec { d: r, s: r } } else { Op::Inc { d: r, s: r } });
                        return;
                    }
                }
                self.expr(e);
            }
            Expr::Seq(l) => l.iter().for_each(|e| self.effect(e)),
            Expr::Paren(e) => self.effect(e),
            Expr::Logical(op @ (LogicalOp::And | LogicalOp::Or), p) => {
                let mut skip = Vec::new();
                self.cond(&p.0, *op == LogicalOp::Or, &mut skip);
                self.effect(&p.1);
                self.patch_all(skip);
            }
            Expr::Cond(p) => {
                let mut no = Vec::new();
                self.cond(&p.0, false, &mut no);
                self.effect(&p.1);
                let done = self.jump();
                self.patch_all(no);
                self.effect(&p.2);
                self.patch(done);
            }
            e => drop(self.expr(e)),
        }
        self.next = mark;
    }

    /// Evaluates, naming an anonymous function after what it is assigned to.
    fn named(&mut self, e: &Expr, name: Option<Atom>, d: Reg) {
        let (mut inner, Some(name)) = (e, name) else { return self.expr_to(e, d) };
        if !is_anonymous(e) {
            return self.expr_to(e, d);
        }
        while let Expr::Paren(p) = inner {
            inner = p;
        }
        match inner {
            Expr::Func(f) => self.closure(f, name, d),
            Expr::Class(c) => self.class_to(c, Some(name), d),
            _ => {}
        }
    }

    /// The same for a name that is only known at run time, in register `k`.
    fn named_by_key(&mut self, e: &Expr, k: Reg, d: Reg) {
        self.expr_to(e, d);
        if is_anonymous(e) {
            self.emit(Op::SetName { f: d, k, prefix: 0 });
        }
    }

    fn class_to(&mut self, c: &Class, name: Option<Atom>, d: Reg) {
        let mark = self.next;
        let t = self.temps(2);
        self.class(c, name, t);
        self.mov(d, t);
        self.next = mark;
    }

    fn this(&mut self, d: Reg) {
        if let Some(r) = self.this_reg {
            return self.mov(d, r);
        }
        let f = self.find(a::THIS);
        match f.place {
            Place::Global => drop(self.emit(Op::This { d })),
            p => self.load_place(p, a::THIS, d, false),
        }
    }

    fn special(&mut self, name: Atom, d: Reg) {
        let own = !matches!(self.code.kind, FuncKind::Arrow) && self.part == Part::Function;
        let f = self.find(name);
        match f.place {
            p if !matches!(p, Place::Global) && !own => self.load_place(p, name, d, false),
            _ => drop(self.emit(if name == a::P_NEW_TARGET { Op::NewTarget { d } } else { Op::Callee { d } })),
        }
    }

    fn expr_to(&mut self, e: &Expr, d: Reg) {
        let mark = self.next;
        self.expr_inner(e, d);
        self.next = mark;
    }

    fn expr_inner(&mut self, e: &Expr, d: Reg) {
        match e {
            Expr::Num(n) => self.num(d, *n),
            Expr::Str(a) => drop(self.emit(Op::Str { d, a: *a })),
            Expr::BigInt(a) => {
                let b = BigInt::parse_literal(&self.atoms.get(*a).to_string()).unwrap_or_default();
                self.code.bigs.push(Rc::new(b));
                let i = self.code.bigs.len() as u32 - 1;
                self.emit(Op::Big { d, i });
            }
            Expr::Regex(body, flags) => {
                self.code.regexes.push(RegexSource { body: *body, flags: *flags, compiled: OnceCell::new() });
                let i = self.code.regexes.len() as u32 - 1;
                self.emit(Op::Regex { d, i });
            }
            Expr::Bool(v) => drop(self.emit(Op::Bool { d, v: *v })),
            Expr::Null => drop(self.emit(Op::Null { d })),
            Expr::This(pos) => {
                self.at(*pos);
                self.this(d);
            }
            Expr::Ident(n, pos) => {
                self.at(*pos);
                if *n == a::UNDEFINED && matches!(self.find(*n), Found { place: Place::Global, dynamic, .. } if dynamic.is_empty()) {
                    self.emit(Op::Undef { d });
                    return;
                }
                self.load(*n, d, false, None);
            }
            Expr::Template(t) => self.template(&t.0, &t.1, d),
            Expr::TaggedTemplate(t) => {
                let Tagged { tag, cooked, raw, args, pos } = &**t;
                let f = self.temps(2 + 1 + args.len() as u16);
                self.callee(tag, f);
                self.code.templates.push(TemplateParts { cooked: cooked.clone(), raw: raw.clone(), object: Cell::new(None) });
                let i = self.code.templates.len() as u32 - 1;
                self.emit(Op::Template { d: f + 2, i });
                for (i, x) in args.iter().enumerate() {
                    self.expr_to(x, f + 3 + i as u16);
                }
                self.at(*pos);
                self.emit(Op::Call { d, f, n: 1 + args.len() as u16 });
            }
            Expr::Array(items) => {
                let t = self.temp();
                self.array(items, t);
                self.mov(d, t);
            }
            Expr::Object(props) => {
                let t = self.temp();
                self.object(props, t);
                self.mov(d, t);
            }
            Expr::Func(f) => self.closure(f, f.name.unwrap_or(a::EMPTY), d),
            Expr::Class(c) => self.class_to(c, c.name, d),
            Expr::Unary(op, x) => self.unary(*op, x, d),
            Expr::Update { dec, prefix, target, pos } => self.update(*dec, *prefix, target, *pos, d),
            Expr::Binary(op, p, pos) => self.binary(*op, &p.0, &p.1, *pos, d),
            Expr::Logical(op, p) => {
                // The result may not be written while the right side can
                // still read the variable, so go through a temporary.
                let t = self.temp();
                self.expr_to(&p.0, t);
                let skip = self.emit(match op {
                    LogicalOp::And => Op::JFalse { s: t, to: 0 },
                    LogicalOp::Or => Op::JTrue { s: t, to: 0 },
                    LogicalOp::Nullish => Op::JNotNullish { s: t, to: 0 },
                });
                self.expr_to(&p.1, t);
                self.patch(skip);
                self.mov(d, t);
            }
            Expr::Assign(op, p, pos) => {
                let r = self.assign(*op, &p.0, &p.1, *pos);
                self.mov(d, r);
            }
            Expr::Cond(p) => {
                let mut no = Vec::new();
                self.cond(&p.0, false, &mut no);
                self.expr_to(&p.1, d);
                let done = self.jump();
                self.patch_all(no);
                self.expr_to(&p.2, d);
                self.patch(done);
            }
            Expr::Call { callee, args, optional, pos } => self.call(callee, args, *optional, *pos, d),
            Expr::New { callee, args, pos } => {
                let spread = args.iter().any(|x| matches!(x, Expr::Spread(_)));
                let f = self.temps(2 + if spread { 1 } else { args.len() as u16 });
                self.expr_to(callee, f);
                self.args(args, spread, f + 2);
                self.at(*pos);
                self.emit(if spread { Op::NewSpread { d, f } } else { Op::New { d, f, n: args.len() as u16 } });
            }
            Expr::Member { obj, name, optional, pos } => {
                let o = self.expr(obj);
                self.optional(*optional, o);
                self.at(*pos);
                let c = self.cache();
                self.emit(Op::GetProp { d, o, c, name: *name });
            }
            Expr::Index { obj, key, optional, pos } => {
                let mut o = self.expr(obj);
                if matches!(**obj, Expr::Ident(..) | Expr::Paren(_)) && may_assign(key) {
                    let t = self.temp();
                    self.mov(t, o);
                    o = t;
                }
                self.optional(*optional, o);
                let k = self.expr(key);
                self.at(*pos);
                self.emit(Op::GetElem { d, o, k });
            }
            Expr::Private { obj, name, optional, pos } => {
                let o = self.expr(obj);
                self.optional(*optional, o);
                let k = self.temp();
                self.load(*name, k, false, None);
                self.at(*pos);
                self.emit(Op::GetPrivate { d, o, k });
            }
            Expr::PrivateIn(name, obj, pos) => {
                let o = self.expr(obj);
                let k = self.temp();
                self.load(*name, k, false, None);
                self.at(*pos);
                self.emit(Op::HasPrivate { d, o, k });
            }
            Expr::SuperMember(name, pos) => {
                let k = self.temps(2);
                self.this(k + 1);
                self.emit(Op::Str { d: k, a: *name });
                self.at(*pos);
                self.emit(Op::SuperGet { d, k });
            }
            Expr::SuperIndex(key, pos) => {
                let k = self.temps(2);
                self.this(k + 1);
                self.expr_to(key, k);
                self.at(*pos);
                self.emit(Op::SuperGet { d, k });
            }
            Expr::SuperCall(args, pos) => self.super_call(args, *pos, d),
            Expr::Chain(x) => {
                let t = self.temp();
                self.chain.push(Vec::new());
                self.expr_to(x, t);
                let done = self.jump();
                let exits = self.chain.pop().unwrap_or_default();
                self.patch_all(exits);
                self.emit(Op::Undef { d: t });
                self.patch(done);
                self.mov(d, t);
            }
            Expr::Seq(l) => {
                let Some((last, first)) = l.split_last() else { return };
                first.iter().for_each(|e| self.effect(e));
                self.expr_to(last, d);
            }
            Expr::Spread(x) => self.expr_to(x, d),
            Expr::Yield { arg, delegate } => self.yield_expr(arg.as_deref(), *delegate, d),
            Expr::Await(x) => {
                let s = self.expr(x);
                self.emit(Op::Await { d, s });
            }
            Expr::NewTarget => self.special(a::P_NEW_TARGET, d),
            Expr::ImportMeta => drop(self.emit(Op::ImportMeta { d })),
            Expr::Import(p, phase) => {
                let s = self.expr_temp(&p.0);
                let options = p.1.as_ref().map_or(NO_REG, |o| self.expr_temp(o));
                self.emit(Op::Import { d, s, options, phase: *phase });
            }
            Expr::Paren(e) => self.expr_inner(e, d),
        }
    }

    fn optional(&mut self, optional: bool, o: Reg) {
        if optional {
            let j = self.emit(Op::JNullish { s: o, to: 0 });
            if let Some(c) = self.chain.last_mut() {
                c.push(j);
            }
        }
    }

    fn template(&mut self, texts: &[Atom], exprs: &[Expr], d: Reg) {
        if exprs.len() < 40 && texts.len() == exprs.len() + 1 {
            let f = self.temps(exprs.len() as u16);
            for (e, r) in exprs.iter().zip(f..) {
                self.expr_to(e, r);
                self.part(e, r, true);
            }
            return self.join(texts.into(), f, d);
        }
        let t = self.temps(2);
        self.emit(Op::Str { d: t, a: texts[0] });
        for (i, e) in exprs.iter().enumerate() {
            self.expr_to(e, t + 1);
            if !matches!(e, Expr::Str(_)) {
                self.emit(Op::ToStr { d: t + 1, s: t + 1 });
            }
            if i == 0 && texts[0] == a::EMPTY {
                self.mov(t, t + 1);
            } else {
                self.emit(Op::Add { d: t, a: t, b: t + 1 });
            }
            let text = texts.get(i + 1).copied().unwrap_or(a::EMPTY);
            if text != a::EMPTY {
                self.emit(Op::Str { d: t + 1, a: text });
                self.emit(Op::Add { d: t, a: t, b: t + 1 });
            }
        }
        self.mov(d, t);
    }

    /// Makes what came from an expression ready for `join`.
    fn part(&mut self, e: &Expr, s: Reg, template: bool) {
        if !matches!(e, Expr::Str(_) | Expr::Num(_) | Expr::Template(_)) {
            self.emit(Op::ToPart { s, template });
        }
    }
    fn join(&mut self, texts: Box<[Atom]>, f: Reg, d: Reg) {
        self.code.joins.push(texts);
        let i = self.code.joins.len() as u32 - 1;
        self.emit(Op::Join { d, i, f });
    }
    /// `"a" + b + "c"` and the like, where it is plain to see that strings are
    /// put together, is done in one go.
    fn sum(&mut self, x: &Expr, y: &Expr, pos: u32, d: Reg) -> bool {
        let mut parts = vec![(y, pos)];
        let mut first = x;
        while let Expr::Binary(BinOp::Add, p, pos) = first {
            parts.push((&p.1, *pos));
            first = &p.0;
        }
        parts.push((first, pos));
        parts.reverse();
        // What comes before the first text may be numbers that are added.
        let Some(at) = parts.iter().position(|p| matches!(p.0, Expr::Str(_))) else { return false };
        let mut parts = &parts[..];
        if at > 1 {
            first = x;
            for _ in at..parts.len() - 1 {
                let Expr::Binary(_, p, _) = first else { return false };
                first = &p.0;
            }
            parts = &parts[at - 1..];
        }
        if parts.len() < 3 || parts.len() > 40 {
            return false;
        }
        let mut texts = vec![a::EMPTY];
        let values = |parts: &[(&Expr, u32)]| {
            let mut last = false;
            let mut is_value = |e: &Expr| {
                last = matches!(e, Expr::Str(_)) && !last;
                !last
            };
            parts.iter().filter(|p| is_value(p.0)).count() as u16
        };
        let f = self.temps(values(parts));
        let mut r = f;
        let mut fresh = true;
        for (i, &(e, pos)) in parts.iter().enumerate() {
            let e = if i == 0 && at > 1 { first } else { e };
            match e {
                Expr::Str(s) if fresh => {
                    texts.pop();
                    texts.push(*s);
                    fresh = false;
                }
                _ => {
                    self.expr_to(e, r);
                    self.at(if i == 0 { parts[1].1 } else { pos });
                    self.part(e, r, false);
                    r += 1;
                    texts.push(a::EMPTY);
                    fresh = true;
                }
            }
        }
        self.at(pos);
        self.join(texts.into(), f, d);
        true
    }

    fn array(&mut self, items: &[Option<Expr>], t: Reg) {
        if (1..=16).contains(&items.len()) && !items.iter().any(|x| matches!(x, None | Some(Expr::Spread(_)))) {
            let mark = self.next;
            let s = self.temps(items.len() as u16);
            for (i, x) in items.iter().flatten().enumerate() {
                self.expr_to(x, s + i as u16);
            }
            self.emit(Op::ArrayOf { d: t, s, n: items.len() as u16 });
            self.next = mark;
            return;
        }
        self.emit(Op::Array { d: t, n: items.len() as u32 });
        for x in items {
            let mark = self.next;
            match x {
                None => drop(self.emit(Op::PushHole { o: t })),
                Some(Expr::Spread(x)) => {
                    let s = self.expr(x);
                    self.emit(Op::Spread { o: t, s });
                }
                Some(x) => {
                    let s = self.expr(x);
                    self.emit(Op::Push { o: t, s });
                }
            }
            self.next = mark;
        }
    }

    /// Evaluates a property name into a register.
    fn key(&mut self, k: &PropName, d: Reg) {
        match k {
            PropName::Static(n) => drop(self.emit(Op::Str { d, a: *n })),
            PropName::Num(n) => {
                let a = self.index_name(*n);
                self.emit(Op::Str { d, a });
            }
            PropName::Computed(e) => {
                self.expr_to(e, d);
                self.emit(Op::ToKey { d, s: d });
            }
            PropName::Private(n) => self.load(*n, d, false, None),
        }
    }

    /// The name, unless it is computed or an array index.
    fn static_name(&self, k: &PropName) -> Option<Atom> {
        match k {
            PropName::Static(n) if self.atoms.get(*n).array_index().is_none() => Some(*n),
            _ => None,
        }
    }

    fn object(&mut self, props: &[Prop], o: Reg) {
        self.emit(Op::Object { d: o });
        for p in props {
            let mark = self.next;
            match p {
                Prop::Init(k, e) => {
                    if let Some(name) = self.static_name(k) {
                        let s = if is_anonymous(e) {
                            let t = self.temp();
                            self.named(e, Some(name), t);
                            t
                        } else {
                            self.expr(e)
                        };
                        let c = self.cache();
                        self.emit(Op::InitProp { o, s, c, name });
                    } else {
                        let t = self.temps(2);
                        self.key(k, t);
                        self.named_by_key(e, t, t + 1);
                        self.emit(Op::InitElem { o, k: t, s: t + 1 });
                    }
                }
                Prop::Shorthand(n, pos, _) => {
                    let s = self.expr(&Expr::Ident(*n, *pos));
                    let c = self.cache();
                    self.emit(Op::InitProp { o, s, c, name: *n });
                }
                Prop::Proto(e) => {
                    let s = self.expr(e);
                    self.emit(Op::SetProto { o, s });
                }
                Prop::Spread(e) => {
                    let s = self.expr(e);
                    self.emit(Op::CopyProps { o, s });
                }
                Prop::Method(k, f) => self.method(o, k, f, 4),
                Prop::Getter(k, f) => self.method(o, k, f, 5),
                Prop::Setter(k, f) => self.method(o, k, f, 6),
            }
            self.next = mark;
        }
    }

    /// Defines a method or accessor on `o`; see [`Op::DefineMethod`].
    fn method(&mut self, o: Reg, k: &PropName, f: &Rc<Func>, kind: u8) {
        let t = self.temps(2);
        self.key(k, t);
        self.closure(f, a::EMPTY, t + 1);
        self.emit(Op::SetHome { f: t + 1, o });
        self.emit(Op::SetName { f: t + 1, k: t, prefix: kind & 3 });
        self.emit(Op::DefineMethod { o, k: t, s: t + 1, kind });
    }

    /// Creates a class. `d` receives the constructor, `d + 1` the prototype.
    fn class(&mut self, c: &Class, name: Option<Atom>, d: Reg) {
        let mark = self.next;
        let strict = std::mem::replace(&mut self.code.strict, true);
        self.open_scope(c.scope.get());
        let tree = self.unit.tree.clone();
        for v in tree.scope(c.scope.get()).vars.iter().filter(|v| v.kind == Bind::Private) {
            let t = self.temp();
            self.emit(Op::NewPrivate { d: t, name: v.name });
            self.init(v.name, t);
            self.next = t;
        }
        let parent = match &c.parent {
            Some(e) => self.expr_temp(e),
            None => NO_REG,
        };
        let label = name.map_or(a::EMPTY, |n| if n == a::STAR_DEFAULT { a::DEFAULT } else { n });
        self.code.classes.push(ClassInfo { name: label, constructor: c.constructor.clone(), start: c.start, end: c.end });
        let i = self.code.classes.len() as u32 - 1;
        self.at(c.start);
        self.emit(Op::Class { d, s: parent, i });
        // Static fields and blocks run once the class is complete.
        let mut later = Vec::new();
        for m in &c.members {
            let o = if m.is_static { d } else { d + 1 };
            let private = matches!(m.name, PropName::Private(_));
            let (f, kind) = match &m.kind {
                MemberKind::Method(f) => (f, 0),
                MemberKind::Getter(f) => (f, 1),
                MemberKind::Setter(f) => (f, 2),
                MemberKind::Block(f) => {
                    let t = self.temps(2);
                    self.closure(f, a::EMPTY, t + 1);
                    self.emit(Op::SetHome { f: t + 1, o: d });
                    later.push((NO_REG, Some(t + 1), private));
                    continue;
                }
                MemberKind::Field(init) | MemberKind::Accessor(init) => {
                    let t = self.temps(2);
                    self.key(&m.name, t);
                    let mut value = None;
                    if let Some(f) = init {
                        self.closure(f, a::EMPTY, t + 1);
                        self.emit(Op::SetHome { f: t + 1, o });
                        if matches!(&f.body.borrow()[..], [Stmt::Return(Some(e))] if is_anonymous(e)) {
                            // It passes its name on to the function it returns.
                            self.emit(Op::SetName { f: t + 1, k: t, prefix: 0 });
                        }
                        value = Some(t + 1);
                    }
                    if m.is_static {
                        later.push((t, value, private));
                    } else {
                        self.emit(Op::AddField { o: d, k: t, s: value.unwrap_or(NO_REG) });
                        self.next = t;
                    }
                    continue;
                }
            };
            if private {
                let t = self.temps(2);
                self.key(&m.name, t);
                self.closure(f, a::EMPTY, t + 1);
                self.emit(Op::SetHome { f: t + 1, o });
                self.emit(Op::SetName { f: t + 1, k: t, prefix: kind });
                if !m.is_static {
                    self.emit(Op::AddPrivateMethod { o: d, k: t, s: t + 1, kind });
                } else if kind == 0 {
                    self.emit(Op::DefinePrivate { o, k: t, s: t + 1, method: true });
                } else {
                    self.emit(Op::DefinePrivateAccessor { o, k: t, s: t + 1, setter: kind == 2 });
                }
                self.next = t;
            } else {
                let t = self.next;
                self.method(o, &m.name, f, kind);
                self.next = t;
            }
        }
        if let Some(n) = c.name {
            self.init(n, d);
        }
        for (k, init, private) in later {
            let f = self.temps(3);
            match init {
                Some(i) => {
                    self.mov(f, i);
                    self.mov(f + 1, d);
                    self.emit(Op::Call { d: f + 2, f, n: 0 });
                }
                None => drop(self.emit(Op::Undef { d: f + 2 })),
            }
            if k != NO_REG && private {
                self.emit(Op::DefinePrivate { o: d, k, s: f + 2, method: false });
            } else if k != NO_REG {
                self.emit(Op::InitElem { o: d, k, s: f + 2 });
            }
            self.next = f;
        }
        self.close_scope();
        self.code.strict = strict;
        self.next = mark;
    }

    fn unary(&mut self, op: UnaryOp, x: &Expr, d: Reg) {
        let mut inner = x;
        while let Expr::Paren(p) = inner {
            inner = p;
        }
        match (op, inner) {
            (UnaryOp::TypeOf, Expr::Ident(n, pos)) => {
                self.at(*pos);
                let t = self.temp();
                self.load(*n, t, true, None);
                self.emit(Op::TypeOf { d, s: t });
            }
            (UnaryOp::Void, _) => {
                self.effect(x);
                self.emit(Op::Undef { d });
            }
            (UnaryOp::Delete, _) => self.delete(inner, d),
            _ => {
                let s = self.expr(x);
                self.emit(match op {
                    UnaryOp::Neg => Op::Neg { d, s },
                    UnaryOp::Plus => Op::Plus { d, s },
                    UnaryOp::Not => Op::Not { d, s },
                    UnaryOp::BitNot => Op::BitNot { d, s },
                    _ => Op::TypeOf { d, s },
                });
            }
        }
    }

    fn delete(&mut self, x: &Expr, d: Reg) {
        match x {
            Expr::Member { obj, name, optional, pos } => {
                let o = self.expr(obj);
                self.optional(*optional, o);
                self.at(*pos);
                self.emit(Op::DeleteProp { d, o, name: *name });
            }
            Expr::Index { obj, key, optional, pos } => {
                let o = self.expr_temp(obj);
                self.optional(*optional, o);
                let k = self.expr(key);
                self.at(*pos);
                self.emit(Op::DeleteElem { d, o, k });
            }
            Expr::Chain(inner) => {
                let t = self.temp();
                self.chain.push(Vec::new());
                self.delete(inner, t);
                let done = self.jump();
                let exits = self.chain.pop().unwrap_or_default();
                self.patch_all(exits);
                self.emit(Op::Bool { d: t, v: true });
                self.patch(done);
                self.mov(d, t);
            }
            Expr::SuperMember(..) | Expr::SuperIndex(..) => {
                self.this(d);
                if let Expr::SuperIndex(k, _) = x {
                    self.effect(k);
                }
                self.emit(Op::ThrowRef);
            }
            Expr::Ident(n, _) => {
                let f = self.find(*n);
                let mut done = Vec::new();
                for depth in f.dynamic {
                    let o = self.temp();
                    self.emit(Op::DynFind { d: o, depth, name: *n });
                    let skip = self.emit(Op::JUndef { s: o, to: 0 });
                    self.emit(Op::DeleteProp { d, o, name: *n });
                    done.push(self.jump());
                    self.patch(skip);
                }
                match f.place {
                    Place::Global => drop(self.emit(Op::DeleteGlobal { d, name: *n })),
                    _ => drop(self.emit(Op::Bool { d, v: false })),
                }
                self.patch_all(done);
            }
            _ => {
                self.effect(x);
                self.emit(Op::Bool { d, v: true });
            }
        }
    }

    fn binary_reg(&mut self, op: BinOp, d: Reg, x: &Expr, y: &Expr, pos: u32) {
        let mark = self.next;
        self.binary(op, x, y, pos, d);
        self.next = mark;
    }

    fn binary(&mut self, op: BinOp, x: &Expr, y: &Expr, pos: u32, d: Reg) {
        use BinOp::*;
        if op == Add && self.sum(x, y, pos, d) {
            return;
        }
        // Adding or subtracting a small whole number.
        if let (Add | Sub, Expr::Num(n)) = (op, y) {
            let v = *n as i32;
            if v as f64 == *n && v != 0 && v != i32::MIN {
                let s = self.expr(x);
                self.at(pos);
                if op == Add {
                    self.emit(Op::AddInt { d, a: s, v });
                } else {
                    // `"5" - 1` is a number, unlike `"5" + 1`.
                    let t = self.temp();
                    self.emit(Op::Int { d: t, v });
                    self.emit(Op::Sub { d, a: s, b: t });
                }
                return;
            }
        }
        if let Some((of, t, not)) = type_test(op, x, y) {
            let s = if let Expr::Ident(n, pos) = of {
                self.at(*pos);
                let s = self.temp();
                self.load(*n, s, true, None);
                s
            } else {
                self.expr(of)
            };
            self.emit(Op::TypeIs { d, s, t, not });
            return;
        }
        let (a, b) = self.operands(x, y);
        self.at(pos);
        self.emit(binary_op(op, d, a, b));
    }

    fn update(&mut self, dec: bool, prefix: bool, target: &Expr, pos: u32, d: Reg) {
        let t = self.reference(target);
        let old = self.temp();
        self.read(&t, old);
        self.at(pos);
        let step = |d, s| if dec { Op::Dec { d, s } } else { Op::Inc { d, s } };
        if prefix {
            self.emit(step(old, old));
            self.write(&t, old);
            self.mov(d, old);
        } else {
            self.emit(Op::ToNumeric { d: old, s: old });
            let new = self.temp();
            self.emit(step(new, old));
            self.write(&t, new);
            self.mov(d, old);
        }
    }

    // ---- assignment ---------------------------------------------------

    /// Evaluates the parts of a simple target.
    fn reference(&mut self, e: &Expr) -> Target<'a> {
        match e {
            Expr::Paren(e) => self.reference(e),
            Expr::Ident(n, pos) => {
                let o = self.find_dynamic(*n);
                Target::Var(*n, o, *pos)
            }
            Expr::Member { obj, name, pos, .. } => {
                let o = self.stable(obj);
                Target::Member(o, *name, *pos)
            }
            Expr::Index { obj, key, pos, .. } => {
                let o = self.stable(obj);
                let k = self.expr_temp(key);
                Target::Index(o, k, *pos)
            }
            Expr::Private { obj, name, pos, .. } => {
                let o = self.stable(obj);
                let k = self.temp();
                self.load(*name, k, false, None);
                Target::Private(o, k, *pos)
            }
            Expr::SuperMember(name, pos) => {
                let k = self.temps(2);
                self.this(k + 1);
                self.emit(Op::Str { d: k, a: *name });
                Target::Super(k, *pos)
            }
            Expr::SuperIndex(key, pos) => {
                let k = self.temps(2);
                self.this(k + 1);
                self.expr_to(key, k);
                Target::Super(k, *pos)
            }
            e => {
                self.effect(e);
                self.emit(Op::ThrowRef);
                Target::Invalid
            }
        }
    }

    /// Evaluates something that later assignments must not change.
    fn stable(&mut self, e: &Expr) -> Reg {
        match e {
            Expr::Ident(n, _) => {
                // Constants cannot change.
                let f = self.find(*n);
                match (f.kind, self.local(*n)) {
                    (Some(Bind::Const | Bind::SelfName), Some(r)) => r,
                    _ => self.expr_temp(e),
                }
            }
            Expr::This(_) => self.expr(e),
            e => self.expr_temp(e),
        }
    }

    fn read(&mut self, t: &Target, d: Reg) {
        match *t {
            Target::Var(n, o, pos) => {
                self.at(pos);
                let mut done = None;
                if let Some(o) = o {
                    let skip = self.emit(Op::JUndef { s: o, to: 0 });
                    self.emit(Op::GetDyn { d, o, name: n });
                    done = Some(self.jump());
                    self.patch(skip);
                }
                let place = self.find(n).place;
                self.load_place(place, n, d, false);
                if let Some(j) = done {
                    self.patch(j);
                }
            }
            Target::Member(o, name, pos) => {
                self.at(pos);
                let c = self.cache();
                self.emit(Op::GetProp { d, o, c, name });
            }
            Target::Index(o, k, pos) => {
                self.at(pos);
                // The key is converted once for reading and writing.
                self.emit(Op::CheckObjectCoercible { s: o, k });
                self.emit(Op::ToKey { d: k, s: k });
                self.emit(Op::GetElem { d, o, k });
            }
            Target::Private(o, k, pos) => {
                self.at(pos);
                self.emit(Op::GetPrivate { d, o, k });
            }
            Target::Super(k, pos) => {
                self.at(pos);
                self.emit(Op::ToKey { d: k, s: k });
                self.emit(Op::SuperGet { d, k });
            }
            Target::Init(..) | Target::Pattern(_) | Target::Invalid => {}
        }
    }

    fn write(&mut self, t: &Target, s: Reg) {
        match *t {
            Target::Var(n, o, pos) => self.store(n, s, o, pos),
            Target::Init(n, kind) => {
                if kind == VarKind::Var {
                    let o = self.find_dynamic(n);
                    self.store(n, s, o, 0);
                } else {
                    self.init(n, s);
                }
            }
            Target::Member(o, name, pos) => {
                self.at(pos);
                let c = self.cache();
                self.emit(Op::SetProp { o, s, c, name });
            }
            Target::Index(o, k, pos) => {
                self.at(pos);
                self.emit(Op::SetElem { o, k, s });
            }
            Target::Private(o, k, pos) => {
                self.at(pos);
                self.emit(Op::SetPrivate { o, k, s });
            }
            Target::Super(k, pos) => {
                self.at(pos);
                self.emit(Op::SuperSet { k, s });
            }
            Target::Pattern(p) => self.assign_pattern(p, s, None),
            Target::Invalid => {}
        }
    }

    /// Returns the register that holds the assigned value.
    fn assign(&mut self, op: AssignOp, target: &Pat, value: &Expr, pos: u32) -> Reg {
        let simple = match target {
            Pat::Ident(n, at) => Expr::Ident(*n, *at),
            Pat::Expr(e) => {
                let t = self.reference(e);
                return self.assign_ref(op, t, None, value, pos);
            }
            p => {
                let s = self.expr_temp(value);
                self.assign_pattern(p, s, None);
                return s;
            }
        };
        let Expr::Ident(name, at) = simple else { return 0 };
        if op == AssignOp::Plain {
            // Straight into the variable's register where that is safe.
            let f = self.find(name);
            if let (Some(r), Some(Bind::Var | Bind::Let | Bind::Param | Bind::CatchParam)) = (self.local(name), f.kind) {
                if writes_last(value) {
                    self.named(value, Some(name), r);
                    return r;
                }
            }
        }
        if let AssignOp::Bin(op) = op {
            let kind = self.find(name).kind;
            if let (Some(r), Some(Bind::Var | Bind::Let | Bind::Param | Bind::CatchParam)) = (self.local(name), kind) {
                if !may_assign(value) {
                    let left = Expr::Ident(name, at);
                    self.binary_reg(op, r, &left, value, pos);
                    return r;
                }
            }
        }
        let o = self.find_dynamic(name);
        self.assign_ref(op, Target::Var(name, o, at), Some(name), value, pos)
    }

    fn assign_ref(&mut self, op: AssignOp, t: Target, name: Option<Atom>, value: &Expr, pos: u32) -> Reg {
        let r = self.temp();
        match op {
            AssignOp::Plain => {
                self.named(value, name, r);
                self.write(&t, r);
            }
            AssignOp::Bin(op) => {
                self.read(&t, r);
                let mark = self.next;
                if let (BinOp::Add, Expr::Num(n)) = (op, value) {
                    if *n as i32 as f64 == *n && *n != 0.0 {
                        self.at(pos);
                        self.emit(Op::AddInt { d: r, a: r, v: *n as i32 });
                        self.write(&t, r);
                        return r;
                    }
                }
                let b = self.expr(value);
                self.at(pos);
                self.emit(binary_op(op, r, r, b));
                self.next = mark;
                self.write(&t, r);
            }
            AssignOp::Logical(op) => {
                self.read(&t, r);
                let skip = self.emit(match op {
                    LogicalOp::And => Op::JFalse { s: r, to: 0 },
                    LogicalOp::Or => Op::JTrue { s: r, to: 0 },
                    LogicalOp::Nullish => Op::JNotNullish { s: r, to: 0 },
                });
                self.named(value, name, r);
                self.write(&t, r);
                self.patch(skip);
            }
        }
        r
    }

    /// Assigns to a pattern, or initialises variables if `kind` is given.
    fn assign_to(&mut self, p: &Pat, s: Reg, kind: Option<VarKind>) {
        let mark = self.next;
        let t = self.target(p, kind);
        match t {
            Target::Pattern(p) => self.assign_pattern(p, s, kind),
            t => self.write(&t, s),
        }
        self.next = mark;
    }

    /// Evaluates what comes before the value in assignment order.
    fn target<'p>(&mut self, p: &'p Pat, kind: Option<VarKind>) -> Target<'p> {
        match (p, kind) {
            (Pat::Ident(n, _), Some(k)) => Target::Init(*n, k),
            (Pat::Ident(n, pos), None) => {
                let o = self.find_dynamic(*n);
                Target::Var(*n, o, *pos)
            }
            (Pat::Expr(e), _) => match self.reference(e) {
                Target::Var(n, o, p) => Target::Var(n, o, p),
                Target::Member(o, n, p) => Target::Member(o, n, p),
                Target::Index(o, k, p) => Target::Index(o, k, p),
                Target::Private(o, k, p) => Target::Private(o, k, p),
                Target::Super(k, p) => Target::Super(k, p),
                _ => Target::Invalid,
            },
            (p, _) => Target::Pattern(p),
        }
    }

    /// Replaces `undefined` by the default and assigns.
    fn finish_elem(&mut self, e: &Elem, t: Target, v: Reg, kind: Option<VarKind>) {
        if let Some(init) = &e.init {
            let skip = self.emit(Op::JNotUndef { s: v, to: 0 });
            let name = match e.pat {
                Pat::Ident(n, _) => Some(n),
                _ => None,
            };
            self.named(init, name, v);
            self.patch(skip);
        }
        match t {
            Target::Pattern(p) => self.assign_pattern(p, v, kind),
            t => self.write(&t, v),
        }
    }

    /// Whether assigning the elements of an array one after the other cannot
    /// change it, so that they can be read all at once.
    fn is_simple(&self, items: &[Option<Elem>], kind: Option<VarKind>) -> bool {
        let plain = |e: &Elem| {
            let init = e.init.as_ref().is_none_or(|i| matches!(i, Expr::Num(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Null));
            let place = |n: Atom| {
                let f = self.find(n);
                f.dynamic.is_empty() && !matches!(f.place, Place::Global)
            };
            init && match e.pat {
                Pat::Ident(n, _) => matches!(kind, Some(VarKind::Let | VarKind::Const)) || place(n),
                _ => false,
            }
        };
        let Some((last, first)) = items.split_last() else { return false };
        // Nothing is read after the last one.
        let end = |e: &Elem| match &e.pat {
            Pat::Object(l, None) if e.init.is_none() => l.iter().all(|(k, e)| self.static_name(k).is_some() && plain(e)),
            _ => plain(e),
        };
        first.iter().flatten().all(plain) && last.as_ref().is_none_or(end)
    }

    fn assign_pattern(&mut self, p: &Pat, s: Reg, kind: Option<VarKind>) {
        let mark = self.next;
        match p {
            Pat::Object(props, rest) => {
                self.emit(Op::CheckObjectCoercible { s, k: NO_REG });
                // Keys are kept for the rest element to leave out.
                let keys = if rest.is_some() { self.temps(props.len() as u16) } else { 0 };
                for (i, (k, e)) in props.iter().enumerate() {
                    let inner = self.next;
                    let name = self.static_name(k);
                    let key = if rest.is_some() { keys + i as u16 } else { self.temp() };
                    if name.is_none() || rest.is_some() {
                        self.key(k, key);
                    }
                    let t = self.target(&e.pat, kind);
                    let v = self.temp();
                    match name {
                        Some(name) => {
                            let c = self.cache();
                            self.emit(Op::GetProp { d: v, o: s, c, name });
                        }
                        None => drop(self.emit(Op::GetElem { d: v, o: s, k: key })),
                    }
                    self.finish_elem(e, t, v, kind);
                    self.next = inner;
                }
                if let Some(r) = rest {
                    let t = self.target(r, kind);
                    let v = self.temp();
                    self.emit(Op::RestProps { d: v, s, k: keys, n: props.len() as u16 });
                    self.write(&t, v);
                }
            }
            Pat::Array(items, rest) => {
                let mut quick = None;
                if rest.is_none() && (1..=8).contains(&items.len()) && self.is_simple(items, kind) {
                    let v = self.temps(items.len() as u16);
                    let slow = self.emit(Op::Unpack { s, d: v, n: items.len() as u8, to: 0 });
                    for (i, e) in items.iter().enumerate() {
                        let Some(e) = e else { continue };
                        let inner = self.next;
                        let t = self.target(&e.pat, kind);
                        self.finish_elem(e, t, v + i as u16, kind);
                        self.next = inner;
                    }
                    quick = Some(self.jump());
                    self.patch(slow);
                }
                let it = self.temps(3);
                self.emit(Op::Iter { d: it, s, is_async: false, full: false });
                let error = self.temp();
                let handler = self.emit(Op::Try { d: error, to: 0 });
                self.ctl.push(Ctl::Iter { it, is_async: false, envs: self.envs });
                for e in items {
                    let inner = self.next;
                    let Some(e) = e else {
                        let v = self.temp();
                        let done = self.emit(Op::IterNext { it, d: v, to: 0 });
                        self.patch(done);
                        self.next = inner;
                        continue;
                    };
                    let t = self.target(&e.pat, kind);
                    let v = self.temp();
                    // A finished iterator gives `undefined` from then on.
                    let done = self.emit(Op::IterNext { it, d: v, to: 0 });
                    self.patch(done);
                    self.finish_elem(e, t, v, kind);
                    self.next = inner;
                }
                if let Some(r) = rest {
                    let t = self.target(r, kind);
                    let v = self.temp();
                    self.emit(Op::IterRest { it, d: v });
                    match t {
                        Target::Pattern(p) => self.assign_pattern(p, v, kind),
                        t => self.write(&t, v),
                    }
                }
                self.ctl.pop();
                self.emit(Op::EndTry);
                self.emit(Op::IterClose { it });
                let done = self.jump();
                self.patch(handler);
                self.emit(Op::IterAbort { it });
                self.emit(Op::Throw { s: error });
                self.patch(done);
                if let Some(j) = quick {
                    self.patch(j);
                }
            }
            p => self.assign_to(p, s, kind),
        }
        self.next = mark;
    }

    // ---- calls --------------------------------------------------------

    /// Puts a function into `f` and its `this` value into `f + 1`.
    fn callee(&mut self, e: &Expr, f: Reg) {
        match e {
            Expr::Paren(x) if matches!(**x, Expr::Member { .. } | Expr::Index { .. } | Expr::Private { .. } | Expr::Chain(_)) => {
                self.callee(x, f);
            }
            Expr::Member { obj, name, optional, pos } => {
                self.expr_to(obj, f + 1);
                self.optional(*optional, f + 1);
                self.at(*pos);
                let c = self.cache();
                self.emit(Op::GetProp { d: f, o: f + 1, c, name: *name });
            }
            Expr::Index { obj, key, optional, pos } => {
                self.expr_to(obj, f + 1);
                self.optional(*optional, f + 1);
                let mark = self.next;
                let k = self.expr(key);
                self.at(*pos);
                self.emit(Op::GetElem { d: f, o: f + 1, k });
                self.next = mark;
            }
            Expr::Private { obj, name, optional, pos } => {
                self.expr_to(obj, f + 1);
                self.optional(*optional, f + 1);
                let k = self.temp();
                self.load(*name, k, false, None);
                self.at(*pos);
                self.emit(Op::GetPrivate { d: f, o: f + 1, k });
                self.next = k;
            }
            Expr::SuperMember(..) | Expr::SuperIndex(..) => {
                self.expr_to(e, f);
                self.this(f + 1);
            }
            Expr::Ident(n, pos) => {
                self.at(*pos);
                self.load(*n, f, false, Some(f + 1));
            }
            Expr::Chain(x) => {
                self.chain.push(Vec::new());
                self.callee(x, f);
                let done = self.jump();
                let exits = self.chain.pop().unwrap_or_default();
                self.patch_all(exits);
                self.emit(Op::Undef { d: f });
                self.emit(Op::Undef { d: f + 1 });
                self.patch(done);
            }
            e => {
                self.expr_to(e, f);
                self.emit(Op::Undef { d: f + 1 });
            }
        }
    }

    /// Arguments in registers from `t`, or in one array if any is spread.
    fn args(&mut self, args: &[Expr], spread: bool, t: Reg) {
        if spread {
            self.emit(Op::Array { d: t, n: args.len() as u32 });
            for x in args {
                let mark = self.next;
                if let Expr::Spread(x) = x {
                    let s = self.expr(x);
                    self.emit(Op::Spread { o: t, s });
                } else {
                    let s = self.expr(x);
                    self.emit(Op::Push { o: t, s });
                }
                self.next = mark;
            }
        } else {
            for (i, x) in args.iter().enumerate() {
                self.expr_to(x, t + i as u16);
            }
        }
    }

    fn call(&mut self, callee: &Expr, args: &[Expr], optional: bool, pos: u32, d: Reg) {
        let spread = args.iter().any(|x| matches!(x, Expr::Spread(_)));
        let n = args.len() as u16;
        let f = self.temps(2 + if spread { 1 } else { n });
        self.callee(callee, f);
        self.optional(optional, f);
        self.args(args, spread, f + 2);
        self.at(pos);
        if matches!(callee, Expr::Ident(a::EVAL, _)) && !optional {
            let scope = self.scope;
            let n = if spread { NO_REG } else { n };
            self.emit(Op::CallEval { d, f, n, scope });
        } else {
            self.emit(if spread { Op::CallSpread { d, f } } else { Op::Call { d, f, n } });
        }
    }

    fn super_call(&mut self, args: &[Expr], pos: u32, d: Reg) {
        let spread = args.iter().any(|x| matches!(x, Expr::Spread(_)));
        let n = args.len() as u16;
        let f = self.temps(2 + if spread { 1 } else { n });
        self.special(a::P_CALLEE, f);
        self.special(a::P_NEW_TARGET, f + 1);
        self.args(args, spread, f + 2);
        self.at(pos);
        let r = self.temp();
        self.emit(if spread { Op::SuperSpread { d: r, f } } else { Op::Super { d: r, f, n } });
        // `this` can only be set once.
        let old = self.temp();
        self.load_this_unchecked(old);
        self.emit(Op::CheckUninit { s: old });
        match self.find(a::THIS).place {
            Place::Reg { r: t, .. } => self.mov(t, r),
            Place::Env { depth, slot: i, .. } => drop(self.emit(Op::SetEnv { s: r, depth, i })),
            _ => {}
        }
        self.special(a::P_CALLEE, f);
        self.emit(Op::InitFields { f, o: r });
        self.mov(d, r);
    }

    // ---- generators ---------------------------------------------------

    fn yield_expr(&mut self, arg: Option<&Expr>, delegate: bool, d: Reg) {
        let is_async = self.code.is_async;
        if !delegate {
            let s = match arg {
                Some(e) => self.expr(e),
                None => {
                    let t = self.temp();
                    self.emit(Op::Undef { d: t });
                    t
                }
            };
            let r = self.temps(2);
            if is_async {
                self.emit(Op::Await { d: r, s });
                self.emit(Op::Yield { d: r, s: r });
            } else {
                self.emit(Op::Yield { d: r, s });
            }
            self.return_if_asked(r);
            self.mov(d, r);
            return;
        }
        let it = self.temps(3);
        let Some(arg) = arg else { return };
        let s = self.expr(arg);
        self.emit(Op::Iter { d: it, s, is_async, full: true });
        let r = self.temps(2);
        let result = self.temp();
        self.emit(Op::Undef { d: r });
        self.emit(Op::Int { d: r + 1, v: 0 });
        let start = self.here();
        self.emit(Op::Delegate { it, r, d: result, is_async });
        // Mode 3: the inner iterator has no `return` method.
        let forwarded = self.emit(Op::JNotInt { s: r + 1, v: 3, to: 0 });
        if is_async {
            self.emit(Op::Await { d: r, s: r });
        }
        self.exit(Exit::Return, r);
        self.patch(forwarded);
        if is_async {
            self.emit(Op::Await { d: result, s: result });
        }
        self.emit(Op::CheckObject { s: result });
        let value = self.temp();
        let done = self.temp();
        let c = self.cache();
        self.emit(Op::GetProp { d: done, o: result, c, name: a::DONE });
        let finished = self.emit(Op::JTrue { s: done, to: 0 });
        if is_async {
            let c = self.cache();
            self.emit(Op::GetProp { d: value, o: result, c, name: a::VALUE });
            self.emit(Op::YieldRaw { d: r, s: value });
        } else {
            self.emit(Op::YieldRaw { d: r, s: result });
        }
        self.emit(Op::Loop { to: start });
        self.patch(finished);
        let c = self.cache();
        self.emit(Op::GetProp { d: value, o: result, c, name: a::VALUE });
        let normal = self.emit(Op::JNotInt { s: r + 1, v: 2, to: 0 });
        self.exit(Exit::Return, value);
        self.patch(normal);
        self.mov(d, value);
    }

    /// After a `yield`, acts on a call of the generator's `return` method.
    fn return_if_asked(&mut self, r: Reg) {
        let go_on = self.emit(Op::JNotInt { s: r + 1, v: 2, to: 0 });
        if self.code.is_async {
            self.emit(Op::Await { d: r, s: r });
        }
        self.exit(Exit::Return, r);
        self.patch(go_on);
    }
}

/// What `typeof x == "name"` and the like look at, the type, and whether it has
/// to be another one.
fn type_test<'a>(op: BinOp, x: &'a Expr, y: &'a Expr) -> Option<(&'a Expr, Type, bool)> {
    let not = match op {
        BinOp::Eq | BinOp::StrictEq => false,
        BinOp::Ne | BinOp::StrictNe => true,
        _ => return None,
    };
    let bare = |mut e: &'a Expr| {
        while let Expr::Paren(p) = e {
            e = p;
        }
        e
    };
    match (bare(x), bare(y)) {
        (Expr::Unary(UnaryOp::TypeOf, e), Expr::Str(s)) | (Expr::Str(s), Expr::Unary(UnaryOp::TypeOf, e)) => Some((bare(e), Type::named(*s)?, not)),
        _ => None,
    }
}

fn binary_op(op: BinOp, d: Reg, a: Reg, b: Reg) -> Op {
    match op {
        BinOp::Add => Op::Add { d, a, b },
        BinOp::Sub => Op::Sub { d, a, b },
        BinOp::Mul => Op::Mul { d, a, b },
        BinOp::Div => Op::Div { d, a, b },
        BinOp::Mod => Op::Mod { d, a, b },
        BinOp::Exp => Op::Exp { d, a, b },
        BinOp::Shl => Op::Shl { d, a, b },
        BinOp::Shr => Op::Shr { d, a, b },
        BinOp::UShr => Op::UShr { d, a, b },
        BinOp::And => Op::And { d, a, b },
        BinOp::Or => Op::Or { d, a, b },
        BinOp::Xor => Op::Xor { d, a, b },
        BinOp::Lt => Op::Lt { d, a, b },
        BinOp::Gt => Op::Gt { d, a, b },
        BinOp::Le => Op::Le { d, a, b },
        BinOp::Ge => Op::Ge { d, a, b },
        BinOp::Eq => Op::Eq { d, a, b },
        BinOp::Ne => Op::Ne { d, a, b },
        BinOp::StrictEq => Op::StrictEq { d, a, b },
        BinOp::StrictNe => Op::StrictNe { d, a, b },
        BinOp::In => Op::In { d, a, b },
        BinOp::InstanceOf => Op::InstanceOf { d, a, b },
    }
}
