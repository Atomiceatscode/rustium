//! Finds which scope declares each name and which variables closures capture.
//!
//! Variables that only their own function uses live in registers. Captured
//! ones live in environments, heap objects that functions keep alive.

use crate::ast::*;
use crate::atoms::{self as a, Atom, Atoms};
use crate::lexer::{LexResult, SyntaxError};
use crate::parser::pattern_names;
use crate::string::FastMap;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bind {
    Var,
    Param,
    /// A function declared at the top level of a function body.
    Function,
    Let,
    Const,
    Class,
    /// A function declared in a block.
    BlockFunction,
    /// The same if it is asynchronous or a generator, which has no leniency.
    BlockGenerator,
    CatchParam,
    /// The name of a function expression, inside it.
    SelfName,
    Arguments,
    Import,
    /// `this`, `new.target` and the like, when arrow functions need them.
    Special,
    Private,
}

impl Bind {
    /// Reading the variable before its declaration has run is an error.
    pub fn has_dead_zone(self) -> bool {
        matches!(self, Bind::Let | Bind::Const | Bind::Class)
    }
    fn is_lexical(self) -> bool {
        self.has_dead_zone() || matches!(self, Bind::BlockFunction | Bind::BlockGenerator)
    }
}

#[derive(Debug)]
pub struct Var {
    pub name: Atom,
    pub kind: Bind,
    /// Lives in the scope's environment, at `slot`.
    pub captured: bool,
    pub slot: u16,
    /// Used before its declaration, textually.
    pub early: bool,
}

impl Var {
    /// Whether there is a time when using the variable is an error. That can
    /// happen to parameters while default values are computed.
    pub fn has_dead_zone(&self) -> bool {
        self.kind.has_dead_zone() || self.kind == Bind::Param && self.early
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScopeKind {
    /// Top-level code of a script or indirect `eval`: names become globals.
    Global,
    Module,
    /// Code of a direct or strict `eval`.
    Eval,
    Function,
    Arrow,
    /// A function body whose parameters have their own scope.
    Body,
    Block,
    Switch,
    Catch,
    Class,
    With,
}

#[derive(Debug)]
pub struct Scope {
    pub parent: ScopeId,
    pub kind: ScopeKind,
    pub strict: bool,
    pub vars: Vec<Var>,
    /// Where they are, if there are many.
    index: Option<Box<FastMap<Atom, u32>>>,
    /// A direct `eval` inside can see every variable.
    pub has_eval: bool,
    /// Slot 0 of the environment holds an object that is searched first: that
    /// of `with`, or one for variables that sloppy `eval` code declares.
    pub dynamic: bool,
    /// Sloppy functions connect `arguments` with the parameters.
    pub mapped_arguments: bool,
    /// The body of the function has a scope of its own.
    pub separate_body: bool,
    pub env_size: u16,
    /// How many of the first slots start as `undefined`, not uninitialised.
    pub env_undefined: u16,
    simple_catch: bool,
    /// `this` is used directly, not only by arrow functions.
    pub uses_this: bool,
}

impl Scope {
    fn new(parent: ScopeId, kind: ScopeKind, strict: bool) -> Scope {
        Scope {
            parent,
            kind,
            strict,
            vars: Vec::new(),
            index: None,
            has_eval: false,
            dynamic: false,
            mapped_arguments: false,
            separate_body: false,
            env_size: 0,
            env_undefined: 0,
            simple_catch: false,
            uses_this: false,
        }
    }
    pub fn find(&self, name: Atom) -> Option<usize> {
        match &self.index {
            Some(m) => m.get(&name).map(|&i| i as usize),
            None => self.vars.iter().position(|v| v.name == name),
        }
    }
    fn is_var_scope(&self) -> bool {
        use ScopeKind::*;
        matches!(self.kind, Global | Module | Eval | Function | Arrow | Body)
    }
    pub fn is_function(&self) -> bool {
        matches!(self.kind, ScopeKind::Function | ScopeKind::Arrow)
    }
}

pub struct ScopeTree {
    pub scopes: Vec<Scope>,
    /// The scope around `eval` code.
    pub outer: Option<(Rc<ScopeTree>, ScopeId)>,
    /// Where functions start whose block-level name is also a variable
    /// outside the block.
    pub hoisted_functions: std::collections::HashSet<u32>,
    /// The bodies of functions, in the order in which they start.
    pub bodies: Vec<Known>,
}

/// What there is to know about the body of a function to pass over it when
/// the code around it is parsed again.
#[derive(Clone, Copy)]
pub struct Known {
    /// Behind the opening brace.
    pub start: u32,
    /// Behind the closing one.
    pub end: u32,
    /// How many scopes are inside.
    scopes: u32,
    pub strict: bool,
}
/// Finds a body by its start.
pub fn known_body(list: &[Known], start: u32) -> Option<Known> {
    list.binary_search_by_key(&start, |k| k.start).ok().map(|i| list[i])
}

impl ScopeTree {
    pub fn scope(&self, id: ScopeId) -> &Scope {
        &self.scopes[id as usize]
    }

    /// Names of the private members visible in a scope.
    pub fn private_names(&self, mut id: ScopeId) -> Vec<Atom> {
        let mut out = Vec::new();
        while id != NO_SCOPE {
            let s = self.scope(id);
            out.extend(s.vars.iter().filter(|v| v.kind == Bind::Private).map(|v| v.name));
            id = s.parent;
        }
        if let Some((t, s)) = &self.outer {
            out.extend(t.private_names(*s));
        }
        out
    }
}

/// What is only noted about a scope while the program is analysed.
#[derive(Default)]
struct Work {
    /// Names used here or in closed inner scopes; true if by a closure.
    refs: FastMap<Atom, bool>,
    /// `var` names declared in inner blocks, which pass through this scope.
    hoisted: Vec<Atom>,
    /// Functions in blocks that sloppy mode may also expose as variables.
    block_functions: Vec<(Rc<Func>, ScopeId)>,
}

struct Analyzer<'a> {
    work: Vec<Work>,
    /// Not empty if this only numbers scopes.
    known: &'a [Known],
    tree: ScopeTree,
    cur: ScopeId,
    atoms: &'a Atoms,
    error: Option<SyntaxError>,
    /// The number of the first scope.
    first: ScopeId,
}

/// Analyses a whole program. `kind` tells what the program is.
pub fn analyze(
    program: &Func,
    kind: ScopeKind,
    outer: Option<(Rc<ScopeTree>, ScopeId)>,
    atoms: &Atoms,
) -> LexResult<ScopeTree> {
    let tree = ScopeTree { scopes: Vec::new(), outer, hoisted_functions: Default::default(), bodies: Vec::new() };
    let mut an = Analyzer { work: Vec::new(), known: &[], tree, cur: NO_SCOPE, atoms, error: None, first: 0 };
    let s = an.open(kind, program.strict);
    program.scope.set(s);
    program.body_scope.set(s);
    an.statements(&program.body.borrow());
    an.close_function_body();
    if an.tree.outer.is_none() {
        an.program_specials();
    }
    an.close();
    an.tree.bodies.sort_unstable_by_key(|k| k.start);
    an.tree.bodies.shrink_to_fit();
    for s in &mut an.tree.scopes {
        s.vars.shrink_to_fit();
    }
    an.tree.scopes.shrink_to_fit();
    match an.error {
        Some(e) => Err(e),
        None => Ok(an.tree),
    }
}

/// Numbers the scopes in a body that was parsed again as they were before.
pub fn number_scopes(f: &Func, body: &[Stmt], atoms: &Atoms, known: &[Known]) {
    let tree = ScopeTree { scopes: Vec::new(), outer: None, hoisted_functions: Default::default(), bodies: Vec::new() };
    let mut an = Analyzer { work: Vec::new(), known, tree, cur: NO_SCOPE, atoms, error: None, first: f.body_scope.get() };
    an.open(ScopeKind::Function, f.strict);
    an.statements(body);
}

impl Analyzer<'_> {
    fn opened(&mut self, kind: ScopeKind, strict: bool) -> ScopeId {
        self.open(kind, strict) + self.first
    }
    fn scope(&mut self) -> &mut Scope {
        &mut self.tree.scopes[self.cur as usize]
    }

    fn open(&mut self, kind: ScopeKind, strict: bool) -> ScopeId {
        let id = self.tree.scopes.len() as ScopeId;
        self.tree.scopes.push(Scope::new(self.cur, kind, strict));
        self.work.push(Work::default());
        self.cur = id;
        id
    }

    fn strict(&mut self) -> bool {
        self.scope().strict
    }

    fn fail(&mut self, name: Atom, pos: u32) {
        let message = format!("Identifier '{}' has already been declared", self.atoms.get(name));
        self.error.get_or_insert(SyntaxError { message, pos });
    }

    fn add(&mut self, id: ScopeId, name: Atom, kind: Bind) -> &mut Var {
        let s = &mut self.tree.scopes[id as usize];
        let i = s.find(name).unwrap_or_else(|| {
            let early = self.work[id as usize].refs.contains_key(&name) || s.kind == ScopeKind::Switch;
            s.vars.push(Var { name, kind, captured: false, slot: 0, early });
            let n = s.vars.len();
            match &mut s.index {
                Some(m) => drop(m.insert(name, n as u32 - 1)),
                // Looking through a few is as fast as a table.
                None if n > 8 => s.index = Some(Box::new(s.vars.iter().enumerate().map(|(i, v)| (v.name, i as u32)).collect())),
                None => {}
            }
            n - 1
        });
        &mut s.vars[i]
    }

    fn declare(&mut self, name: Atom, kind: Bind, pos: u32) {
        if matches!(kind, Bind::Var | Bind::Function) {
            return self.declare_var(name, kind, pos);
        }
        let cur = self.cur;
        let hoisted = self.work[cur as usize].hoisted.contains(&name);
        let s = self.scope();
        let sloppy_twins = |k: Bind| k == Bind::BlockFunction && kind == Bind::BlockFunction && !s.strict;
        let clash = match s.find(name).map(|i| s.vars[i].kind) {
            Some(Bind::SelfName | Bind::Arguments | Bind::Special) | None => hoisted,
            Some(Bind::Param) if kind == Bind::Param => false,
            Some(k) => !sloppy_twins(k),
        };
        // The body of a function or catch clause cannot redeclare parameters.
        let parent = s.parent;
        let kind_here = s.kind;
        let above = parent != NO_SCOPE && kind.is_lexical() && {
            let p = &self.tree.scopes[parent as usize];
            let guards = kind_here == ScopeKind::Body || (p.kind == ScopeKind::Catch && kind_here == ScopeKind::Block);
            guards && p.find(name).is_some_and(|i| matches!(p.vars[i].kind, Bind::Param | Bind::CatchParam))
        };
        if clash || above {
            return self.fail(name, pos);
        }
        self.add(cur, name, kind);
    }

    fn declare_var(&mut self, name: Atom, kind: Bind, pos: u32) {
        let mut id = self.cur;
        loop {
            let s = &mut self.tree.scopes[id as usize];
            let found = s.find(name).map(|i| s.vars[i].kind);
            if s.is_var_scope() {
                match found {
                    Some(k) if k.is_lexical() || k == Bind::Import => return self.fail(name, pos),
                    // Functions at the top of a module are like `let`.
                    Some(k) if s.kind == ScopeKind::Module && (k == Bind::Function || kind == Bind::Function) => {
                        return self.fail(name, pos)
                    }
                    Some(Bind::Var | Bind::Param) if kind == Bind::Function => {
                        // The function replaces the variable's initial value.
                        let i = s.find(name).unwrap_or(0);
                        if s.vars[i].kind == Bind::Var {
                            s.vars[i].kind = Bind::Function;
                        }
                    }
                    Some(_) => {}
                    None => drop(self.add(id, name, kind)),
                }
                return;
            }
            let blocked = match found {
                Some(Bind::CatchParam) => !s.simple_catch,
                Some(k) => k.is_lexical(),
                None => false,
            };
            if blocked {
                return self.fail(name, pos);
            }
            let passed = &mut self.work[id as usize].hoisted;
            if !passed.contains(&name) {
                passed.push(name);
            }
            id = s.parent;
        }
    }

    fn refer(&mut self, name: Atom) {
        self.work[self.cur as usize].refs.entry(name).or_insert(false);
    }

    fn assign_slots(&mut self, id: ScopeId) {
        let s = &mut self.tree.scopes[id as usize];
        let mut n = s.dynamic as u16;
        for dead in [false, true] {
            for v in s.vars.iter_mut().filter(|v| v.captured && v.has_dead_zone() == dead) {
                v.slot = n;
                n += 1;
            }
            if !dead {
                s.env_undefined = n;
            }
        }
        s.env_size = n;
    }

    /// Resolves the names used in the current scope and leaves it.
    fn close(&mut self) {
        let id = self.cur;
        let Work { refs, hoisted, .. } = &mut self.work[id as usize];
        let refs = std::mem::take(refs);
        *hoisted = Vec::new();
        let s = &mut self.tree.scopes[id as usize];
        s.uses_this = refs.contains_key(&a::THIS);
        let crosses = s.is_function();
        let parent = s.parent;
        for (name, by_closure) in refs {
            let s = &mut self.tree.scopes[id as usize];
            if let Some(i) = s.find(name) {
                s.vars[i].captured |= by_closure;
            } else if parent != NO_SCOPE {
                let up = self.work[parent as usize].refs.entry(name).or_insert(false);
                *up |= by_closure || crosses;
            }
        }
        let s = &mut self.tree.scopes[id as usize];
        if s.has_eval {
            s.vars.iter_mut().for_each(|v| v.captured = true);
        }
        if s.mapped_arguments {
            s.vars.iter_mut().filter(|v| v.kind == Bind::Param).for_each(|v| v.captured = true);
        }
        if s.kind == ScopeKind::Module {
            // Other modules can use every top-level variable.
            s.vars.iter_mut().for_each(|v| v.captured = true);
        }
        if s.kind == ScopeKind::Global {
            // Only the special variables live in the program's own scope.
            s.vars.iter_mut().for_each(|v| v.captured &= v.kind == Bind::Special);
        }
        self.assign_slots(id);
        self.cur = parent;
    }

    /// Runs when everything in the variable scope of a function was seen.
    fn close_function_body(&mut self) {
        // Sloppy mode exposes functions in blocks as variables, unless that
        // would clash with a declaration in between.
        for (f, block) in std::mem::take(&mut self.work[self.cur as usize].block_functions) {
            let Some(name) = f.name else { continue };
            let home = self.cur;
            let mut id = self.tree.scope(block).parent;
            let mut clear = true;
            while id != home {
                let s = self.tree.scope(id);
                let blocked = s.find(name).is_some_and(|i| s.vars[i].kind.is_lexical() || (s.vars[i].kind == Bind::CatchParam && !s.simple_catch));
                clear &= !blocked;
                id = s.parent;
            }
            let s = self.tree.scope(home);
            let own = s.find(name).map(|i| s.vars[i].kind);
            clear &= !own.is_some_and(|k| k.is_lexical() || k == Bind::Param || k == Bind::Import);
            if s.kind == ScopeKind::Body {
                let p = self.tree.scope(s.parent);
                clear &= !p.find(name).is_some_and(|i| p.vars[i].kind == Bind::Param);
            }
            if clear {
                if own.is_none() {
                    self.add(home, name, Bind::Var);
                }
                self.tree.hoisted_functions.insert(f.start);
            }
        }
    }

    // ---- functions ----------------------------------------------------

    fn function(&mut self, f: &Func) {
        let arrow = f.kind == FuncKind::Arrow;
        let id = self.open(if arrow { ScopeKind::Arrow } else { ScopeKind::Function }, f.strict);
        f.scope.set(id + self.first);
        let mut names = Vec::new();
        f.params.iter().for_each(|p| pattern_names(&p.pat, &mut names));
        f.rest.iter().for_each(|p| pattern_names(p, &mut names));
        for (n, pos) in names {
            self.declare(n, Bind::Param, pos);
        }
        let separate = f.has_param_exprs();
        let pats: Vec<&Pat> = f.params.iter().map(|p| &p.pat).chain(&f.rest).collect();
        for (i, &p) in pats.iter().enumerate() {
            if let Some(e) = f.params.get(i) {
                self.opt(&e.init);
            }
            self.pattern(p, true);
            if !separate {
                continue;
            }
            // Names that are used although they have no value yet.
            let mut names = Vec::new();
            pats[i..].iter().for_each(|p| pattern_names(p, &mut names));
            for (n, _) in names {
                let used = self.scope().has_eval || self.work[self.cur as usize].refs.contains_key(&n);
                let s = self.scope();
                if let Some(v) = s.find(n).filter(|_| used) {
                    s.vars[v].early = true;
                }
            }
        }
        self.scope().separate_body = separate;
        let body = if separate { self.open(ScopeKind::Body, f.strict) } else { id };
        f.body_scope.set(body + self.first);
        let before = self.tree.scopes.len();
        match known_body(self.known, f.body_at).filter(|_| f.dropped.get()) {
            Some(k) => self.first += k.scopes,
            None => self.statements(&f.body.borrow()),
        }
        // Short ones are as quick to parse as to look up.
        if f.body_at != 0 && f.end - f.body_at > 24 && self.known.is_empty() {
            let scopes = (self.tree.scopes.len() - before) as u32;
            self.tree.bodies.push(Known { start: f.body_at, end: f.end, scopes, strict: f.strict });
        }
        self.close_function_body();
        if separate {
            self.close();
        }
        if !arrow {
            self.specials(f);
        }
        if f.self_name {
            let name = f.name.unwrap_or(a::EMPTY);
            let used = self.work[id as usize].refs.contains_key(&name);
            let s = self.scope();
            if s.find(name).is_none() && (used || s.has_eval) {
                self.add(id, name, Bind::SelfName);
            }
        }
        self.close();
        // Most functions of a page are never called. The others are parsed
        // again then, which takes less than going through so much memory.
        if !f.eager {
            f.drop_body();
        }
    }

    /// Adds the variables that stand for `this`, `arguments` and so on, where
    /// something inside the function needs them.
    fn specials(&mut self, f: &Func) {
        let id = self.cur;
        let has_eval = self.scope().has_eval;
        let derived = f.kind == FuncKind::DerivedConstructor;
        for name in [a::THIS, a::P_NEW_TARGET, a::P_CALLEE] {
            let used = self.work[id as usize].refs.get(&name).copied();
            let needed = used == Some(true) || has_eval || (derived && name == a::THIS);
            if needed {
                let kind = if derived && name == a::THIS { Bind::Let } else { Bind::Special };
                let v = self.add(id, name, kind);
                v.early = true;
            }
        }
        let used = self.work[id as usize].refs.contains_key(&a::ARGUMENTS) || has_eval;
        let s = self.scope();
        // A body scope of its own can declare the name instead.
        let existing = s.find(a::ARGUMENTS);
        let free = existing.is_none_or(|i| s.vars[i].kind == Bind::Var);
        if used && f.kind != FuncKind::ClassInit && free {
            s.mapped_arguments = !f.strict && f.is_simple();
            self.add(id, a::ARGUMENTS, Bind::Arguments).kind = Bind::Arguments;
        }
    }

    fn program_specials(&mut self) {
        let id = self.cur;
        for name in [a::THIS, a::P_NEW_TARGET, a::P_CALLEE] {
            if self.scope().has_eval || self.work[id as usize].refs.get(&name) == Some(&true) {
                self.add(id, name, Bind::Special);
            }
        }
    }

    // ---- statements ---------------------------------------------------

    fn statements(&mut self, list: &[Stmt]) {
        list.iter().for_each(|s| self.stmt(s));
    }

    fn block(&mut self, b: &Block) {
        let strict = self.strict();
        b.scope.set(self.opened(ScopeKind::Block, strict));
        self.statements(&b.stmts);
        self.close();
    }

    fn names(&mut self, p: &Pat, kind: Bind) {
        let mut names = Vec::new();
        pattern_names(p, &mut names);
        for (n, pos) in names {
            self.declare(n, kind, pos);
        }
    }

    fn declarations(&mut self, kind: VarKind, list: &[(Pat, Option<Expr>)]) {
        for (p, init) in list {
            // Uses in the initialiser come before the declaration.
            self.opt(init);
            self.pattern(p, true);
            self.names(p, bind_of(kind));
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        let strict = self.strict();
        match s {
            Stmt::Empty | Stmt::Break(_) | Stmt::Continue(_) | Stmt::Debugger => {}
            Stmt::Expr(e) | Stmt::Throw(e, _) => self.expr(e),
            Stmt::Var(kind, list) => self.declarations(*kind, list),
            Stmt::Func(f) => {
                let name = f.name.unwrap_or(a::EMPTY);
                if self.scope().is_var_scope() {
                    self.declare(name, Bind::Function, f.start);
                } else {
                    let plain = !f.is_async && !f.is_generator;
                    self.declare(name, if plain { Bind::BlockFunction } else { Bind::BlockGenerator }, f.start);
                    if !strict && plain {
                        let block = self.cur;
                        let mut id = block;
                        while !self.tree.scope(id).is_var_scope() {
                            id = self.tree.scope(id).parent;
                        }
                        self.work[id as usize].block_functions.push((f.clone(), block));
                    }
                }
                self.function(f);
            }
            Stmt::Class(c) => {
                self.class(c);
                self.declare(c.name.unwrap_or(a::EMPTY), Bind::Class, c.start);
            }
            Stmt::Return(e) => self.opt(e),
            Stmt::If(t, y, n) => {
                self.expr(t);
                self.stmt(y);
                n.iter().for_each(|n| self.stmt(n));
            }
            Stmt::For(f) => {
                let ForLoop { init, test, update, body, scope } = &**f;
                scope.set(self.opened(ScopeKind::Block, strict));
                match init {
                    ForInit::None => {}
                    ForInit::Expr(e) => self.expr(e),
                    ForInit::Var(k, list) => self.declarations(*k, list),
                }
                self.opt(test);
                self.opt(update);
                self.stmt(body);
                self.close();
            }
            Stmt::ForEach(f) => {
                f.head_scope.set(self.opened(ScopeKind::Block, strict));
                self.expr(&f.object);
                if let ForHead::Var(k @ (VarKind::Let | VarKind::Const | VarKind::Using | VarKind::AwaitUsing), p, _) = &f.head {
                    // The names exist but cannot be used yet.
                    self.names(p, bind_of(*k));
                }
                self.close();
                f.scope.set(self.opened(ScopeKind::Block, strict));
                match &f.head {
                    ForHead::Var(k, p, init) => {
                        self.opt(init);
                        self.names(p, bind_of(*k));
                        self.pattern(p, true);
                    }
                    ForHead::Pat(p) => self.pattern(p, false),
                }
                self.stmt(&f.body);
                self.close();
            }
            Stmt::While(t, b) | Stmt::DoWhile(b, t) => {
                self.expr(t);
                self.stmt(b);
            }
            Stmt::Try(t) => {
                let Try { block, param, handler, param_scope, finalizer } = &**t;
                self.block(block);
                if let Some(h) = handler {
                    param_scope.set(self.opened(ScopeKind::Catch, strict));
                    if let Some(p) = param {
                        self.scope().simple_catch = matches!(p, Pat::Ident(..));
                        self.names(p, Bind::CatchParam);
                        self.pattern(p, true);
                    }
                    self.block(h);
                    self.close();
                }
                finalizer.iter().for_each(|f| self.block(f));
            }
            Stmt::Switch(s) => {
                let Switch { on, cases, scope } = &**s;
                self.expr(on);
                scope.set(self.opened(ScopeKind::Switch, strict));
                for (test, body) in cases {
                    self.opt(test);
                    self.statements(body);
                }
                self.close();
            }
            Stmt::Labeled(_, b) => self.stmt(b),
            Stmt::Block(b) => self.block(b),
            Stmt::With(e, b, scope) => {
                self.expr(e);
                let id = self.open(ScopeKind::With, strict);
                scope.set(id + self.first);
                self.scope().dynamic = true;
                self.stmt(b);
                self.close();
            }
            Stmt::Import(d) => {
                for &(_, local) in &d.names {
                    self.declare(local, Bind::Import, 0);
                }
            }
            Stmt::Export(d) => match &**d {
                ExportDecl::Decl(s) | ExportDecl::DefaultDecl(s) => self.stmt(s),
                ExportDecl::Default(e) => {
                    self.expr(e);
                    self.declare(a::STAR_DEFAULT, Bind::Const, 0);
                }
                ExportDecl::Names(names, None) => names.iter().for_each(|n| self.refer(n.0)),
                _ => {}
            },
        }
    }

    // ---- expressions --------------------------------------------------

    fn opt(&mut self, e: &Option<Expr>) {
        if let Some(e) = e {
            self.expr(e);
        }
    }

    /// Visits what a pattern uses. A declaration does not use its own names.
    fn pattern(&mut self, p: &Pat, declares: bool) {
        match p {
            Pat::Ident(n, _) if !declares => self.refer(*n),
            Pat::Ident(..) => {}
            Pat::Expr(e) => self.expr(e),
            Pat::Array(items, rest) => {
                items.iter().flatten().for_each(|e| self.elem(e, declares));
                rest.iter().for_each(|r| self.pattern(r, declares));
            }
            Pat::Object(props, rest) => {
                for (k, e) in props {
                    self.prop_name(k);
                    self.elem(e, declares);
                }
                rest.iter().for_each(|r| self.pattern(r, declares));
            }
        }
    }

    fn elem(&mut self, e: &Elem, declares: bool) {
        self.opt(&e.init);
        self.pattern(&e.pat, declares);
    }

    fn prop_name(&mut self, k: &PropName) {
        if let PropName::Computed(e) = k {
            self.expr(e);
        }
    }

    fn eval_call(&mut self) {
        // Sloppy code may also add variables to the function around it.
        let sloppy = !self.strict();
        let mut id = self.cur;
        let mut found = false;
        while id != NO_SCOPE {
            let s = &mut self.tree.scopes[id as usize];
            s.has_eval = true;
            if sloppy && !found && s.is_var_scope() {
                found = true;
                s.dynamic |= !matches!(s.kind, ScopeKind::Global | ScopeKind::Module | ScopeKind::Eval);
            }
            id = s.parent;
        }
    }

    fn class(&mut self, c: &Class) {
        c.scope.set(self.opened(ScopeKind::Class, true));
        let id = self.cur;
        self.opt(&c.parent);
        for m in &c.members {
            if let PropName::Private(n) = m.name {
                self.add(id, n, Bind::Private);
            }
        }
        for m in &c.members {
            self.prop_name(&m.name);
            match &m.kind {
                MemberKind::Method(f) | MemberKind::Getter(f) | MemberKind::Setter(f) | MemberKind::Block(f) => self.function(f),
                MemberKind::Field(f) | MemberKind::Accessor(f) => f.iter().for_each(|f| self.function(f)),
            }
        }
        c.constructor.iter().for_each(|f| self.function(f));
        if let Some(n) = c.name {
            self.add(id, n, Bind::Class).early = true;
        }
        self.close();
    }

    fn list(&mut self, l: &[Expr]) {
        l.iter().for_each(|e| self.expr(e));
    }

    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::Num(_) | Expr::Str(_) | Expr::BigInt(_) | Expr::Regex(..) | Expr::Bool(_) | Expr::Null | Expr::ImportMeta => {}
            Expr::This(_) => self.refer(a::THIS),
            Expr::NewTarget => self.refer(a::P_NEW_TARGET),
            Expr::Ident(n, _) => self.refer(*n),
            Expr::Template(t) => self.list(&t.1),
            Expr::TaggedTemplate(t) => {
                self.expr(&t.tag);
                self.list(&t.args);
            }
            Expr::Array(l) => l.iter().flatten().for_each(|e| self.expr(e)),
            Expr::Object(props) => {
                for p in props {
                    match p {
                        Prop::Init(k, e) => {
                            self.prop_name(k);
                            self.expr(e);
                        }
                        Prop::Shorthand(n, ..) => self.refer(*n),
                        Prop::Proto(e) | Prop::Spread(e) => self.expr(e),
                        Prop::Method(k, f) | Prop::Getter(k, f) | Prop::Setter(k, f) => {
                            self.prop_name(k);
                            self.function(f);
                        }
                    }
                }
            }
            Expr::Func(f) => self.function(f),
            Expr::Class(c) => self.class(c),
            Expr::Unary(_, e) | Expr::Chain(e) | Expr::Spread(e) | Expr::Await(e) | Expr::Paren(e) => self.expr(e),
            Expr::Update { target, .. } => self.expr(target),
            Expr::Binary(_, p, _) => {
                self.expr(&p.0);
                self.expr(&p.1);
            }
            Expr::Logical(_, p) => {
                self.expr(&p.0);
                self.expr(&p.1);
            }
            Expr::Assign(_, p, _) => {
                self.pattern(&p.0, false);
                self.expr(&p.1);
            }
            Expr::Cond(p) => {
                self.expr(&p.0);
                self.expr(&p.1);
                self.expr(&p.2);
            }
            Expr::Call { callee, args, optional, .. } => {
                if matches!(**callee, Expr::Ident(a::EVAL, _)) && !optional {
                    self.eval_call();
                }
                self.expr(callee);
                self.list(args);
            }
            Expr::New { callee, args, .. } => {
                self.expr(callee);
                self.list(args);
            }
            Expr::Member { obj, .. } => self.expr(obj),
            Expr::Index { obj, key, .. } => {
                self.expr(obj);
                self.expr(key);
            }
            Expr::Private { obj, name, .. } => {
                self.expr(obj);
                self.refer(*name);
            }
            Expr::PrivateIn(n, e, _) => {
                self.refer(*n);
                self.expr(e);
            }
            Expr::SuperMember(..) => [a::THIS, a::P_CALLEE].iter().for_each(|n| self.refer(*n)),
            Expr::SuperIndex(k, _) => {
                [a::THIS, a::P_CALLEE].iter().for_each(|n| self.refer(*n));
                self.expr(k);
            }
            Expr::SuperCall(args, _) => {
                [a::THIS, a::P_NEW_TARGET, a::P_CALLEE].iter().for_each(|n| self.refer(*n));
                self.list(args);
            }
            Expr::Seq(l) => self.list(l),
            Expr::Yield { arg, .. } => arg.iter().for_each(|e| self.expr(e)),
            Expr::Import(p, _) => {
                self.expr(&p.0);
                self.opt(&p.1);
            }
        }
    }
}

fn bind_of(k: VarKind) -> Bind {
    match k {
        VarKind::Var => Bind::Var,
        VarKind::Let => Bind::Let,
        VarKind::Const | VarKind::Using | VarKind::AwaitUsing => Bind::Const,
    }
}
