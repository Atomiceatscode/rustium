//! Modules (ECMA-262 §16.2).

use crate::ast::*;
use crate::atoms::{self as a, Atom};
use crate::code::{Op, Source, Unit};
use crate::compiler::Part;
use crate::heap::*;
use crate::lexer::SyntaxError;
use crate::object::Prop;
use crate::parser::{parse_program, pattern_names, Context};
use crate::scope::{analyze, ScopeKind};
use crate::string::Str;
use crate::vm::*;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Status {
    Unlinked,
    Linking,
    Linked,
    Evaluating,
    /// Waits for modules it imports, or its own `await`.
    EvaluatingAsync,
    Evaluated,
}

pub struct Module {
    pub url: String,
    pub(crate) realm: u32,
    /// `None` for modules that are not code, such as JSON.
    code: Option<(Rc<Func>, Rc<Unit>)>,
    env: EnvId,
    /// Specifiers in source order and the modules they led to.
    requests: Vec<(Request, Option<u32>, Phase)>,
    /// Request, imported name and local name.
    imports: Vec<(usize, Atom, Atom)>,
    /// Exported and local name.
    local_exports: Vec<(Atom, Atom)>,
    /// Exported name, request and imported name (`*` for the namespace).
    indirect_exports: Vec<(Atom, usize, Atom)>,
    star_exports: Vec<usize>,
    status: Status,
    error: Option<Value>,
    body: Option<ObjId>,
    namespace: Option<ObjId>,
    /// The namespace that runs the module when used.
    deferred: Option<ObjId>,
    meta: Option<ObjId>,
    index: u32,
    ancestor: u32,
    cycle_root: u32,
    /// How many imported modules are not done.
    pending: u32,
    has_await: bool,
    waiting: Vec<u32>,
    /// Order in which modules began to wait.
    async_order: u32,
    promise: Option<ObjId>,
}

impl Module {
    pub(crate) fn namespaces(&self) -> impl Iterator<Item = ObjId> {
        self.namespace.into_iter().chain(self.deferred)
    }
    /// The realm is gone.
    pub(crate) fn forget(&mut self) {
        *self = Module { realm: self.realm, ..Module::empty() };
    }
    pub(crate) fn roots(&self, out: &mut Vec<Value>, envs: &mut Vec<EnvId>) {
        envs.push(self.env);
        out.extend(self.error);
        out.extend(self.namespace.iter().chain(&self.deferred).chain(&self.body).chain(&self.meta).chain(&self.promise).map(|&o| Value::Obj(o)));
    }
}

impl Module {
    fn empty() -> Module {
        Module {
            url: String::new(),
            realm: 0,
            code: None,
            env: NO_ENV,
            requests: Vec::new(),
            imports: Vec::new(),
            local_exports: Vec::new(),
            indirect_exports: Vec::new(),
            star_exports: Vec::new(),
            status: Status::Unlinked,
            error: None,
            body: None,
            namespace: None,
            deferred: None,
            meta: None,
            index: 0,
            ancestor: 0,
            cycle_root: 0,
            pending: 0,
            has_await: false,
            waiting: Vec::new(),
            async_order: 0,
            promise: None,
        }
    }

    fn request(&mut self, name: Request) -> usize {
        self.phase_request(name, Phase::Evaluation)
    }
    fn phase_request(&mut self, name: Request, phase: Phase) -> usize {
        match self.requests.iter().position(|r| r.0 == name && r.2 == phase) {
            Some(i) => i,
            None => {
                self.requests.push((name, None, phase));
                self.requests.len() - 1
            }
        }
    }

    fn export(&mut self, e: &ExportDecl) {
        match e {
            ExportDecl::Names(names, None) => self.local_exports.extend(names.iter().map(|&(l, e)| (e, l))),
            ExportDecl::Names(names, Some(from)) => {
                let r = self.request(*from);
                self.indirect_exports.extend(names.iter().map(|&(i, e)| (e, r, i)));
            }
            ExportDecl::All(None, from) => {
                let r = self.request(*from);
                self.star_exports.push(r);
            }
            ExportDecl::All(Some(name), from) => {
                let r = self.request(*from);
                self.indirect_exports.push((*name, r, a::STAR));
            }
            ExportDecl::Decl(s) => {
                let mut names = Vec::new();
                match &**s {
                    Stmt::Var(_, list) => list.iter().for_each(|(p, _)| pattern_names(p, &mut names)),
                    Stmt::Func(f) => names.extend(f.name.map(|n| (n, 0))),
                    Stmt::Class(c) => names.extend(c.name.map(|n| (n, 0))),
                    _ => {}
                }
                self.local_exports.extend(names.iter().map(|n| (n.0, n.0)));
            }
            ExportDecl::Default(_) => self.local_exports.push((a::DEFAULT, a::STAR_DEFAULT)),
            ExportDecl::DefaultDecl(s) => {
                let name = match &**s {
                    Stmt::Func(f) => f.name,
                    Stmt::Class(c) => c.name,
                    _ => None,
                };
                self.local_exports.push((a::DEFAULT, name.unwrap_or(a::STAR_DEFAULT)));
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Binding {
    None,
    Ambiguous,
    Var(u32, Atom),
    Namespace(u32),
}

impl Vm {
    pub fn new_module(&mut self, source: Rc<Source>) -> Res<u32> {
        let cx = Context::default();
        let parsed = parse_program(source.text.clone(), &mut self.heap.atoms, cx, true, Vec::new());
        let func = parsed.and_then(|f| {
            let t = analyze(&f, ScopeKind::Module, None, &self.heap.atoms)?;
            Ok((f, t))
        });
        let (func, tree) = match func {
            Ok(x) => x,
            Err(e) => return Err(self.syntax_failure(e, &source)),
        };
        let id = self.modules.len() as u32;
        let mut m = Module { url: source.url.clone(), realm: self.realm, ..Module::empty() };
        for s in func.body.borrow().iter() {
            match s {
                Stmt::Import(d) => {
                    let r = m.phase_request(d.from, d.phase);
                    m.imports.extend(d.names.iter().map(|&(name, local)| (r, name, local)));
                }
                Stmt::Export(e) => m.export(e),
                _ => {}
            }
        }
        let mut seen = std::collections::HashSet::new();
        let names = m.local_exports.iter().map(|e| e.0).chain(m.indirect_exports.iter().map(|e| e.0));
        if let Some(n) = names.into_iter().find(|n| !seen.insert(*n)) {
            let n = self.heap.atoms.get(n).to_string();
            let e = SyntaxError { message: format!("Duplicate export of '{n}'"), pos: 0 };
            return Err(self.syntax_failure(e, &source));
        }
        // Exporting an imported name passes it on.
        let mut local = Vec::new();
        for (name, l) in std::mem::take(&mut m.local_exports) {
            match m.imports.iter().find(|i| i.2 == l) {
                Some(&(r, imported, _)) if imported != a::STAR => m.indirect_exports.push((name, r, imported)),
                _ => local.push((name, l)),
            }
        }
        m.local_exports = local;
        let scope = tree.scope(func.scope.get());
        if let Some(&(_, l)) = m.local_exports.iter().find(|(_, l)| scope.find(*l).is_none()) {
            let n = self.heap.atoms.get(l).to_string();
            let e = SyntaxError { message: format!("Export '{n}' is not defined in module"), pos: 0 };
            return Err(self.syntax_failure(e, &source));
        }
        let unit = Rc::new(Unit { tree: Rc::new(tree), source, module: Some(id) });
        m.code = Some((Rc::new(func), unit));
        self.modules.push(m);
        Ok(id)
    }

    /// A module with ready values, such as parsed JSON as `default`.
    pub fn new_value_module(&mut self, url: &str, exports: &[(&str, Value)]) -> u32 {
        let env = self.heap.new_env(NO_ENV, exports.iter().map(|e| e.1).collect());
        let mut m = Module { url: url.into(), realm: self.realm, env, status: Status::Evaluated, ..Module::empty() };
        for (name, _) in exports {
            let n = self.heap.atoms.intern(name);
            m.local_exports.push((n, n));
        }
        m.cycle_root = self.modules.len() as u32;
        self.modules.push(m);
        self.modules.len() as u32 - 1
    }

    /// The specifiers a module imports, and their `type` attributes.
    pub fn module_requests(&self, id: u32) -> Vec<(Str, Str)> {
        let text = |a| self.heap.atoms.get(a).clone();
        self.modules[id as usize].requests.iter().map(|r| (text(r.0 .0), text(r.0 .1))).collect()
    }
    pub fn resolve_request(&mut self, id: u32, request: usize, target: u32) {
        self.modules[id as usize].requests[request].1 = Some(target);
    }

    fn target(&self, id: u32, request: usize) -> u32 {
        // Unresolved requests make linking fail before this is used.
        self.modules[id as usize].requests[request].1.unwrap_or(id)
    }

    // ---- linking ------------------------------------------------------

    pub fn link_module(&mut self, id: u32) -> Res<()> {
        let mut stack = Vec::new();
        let mut index = 0;
        if let Err(e) = self.link(id, &mut stack, &mut index) {
            for m in stack {
                self.modules[m as usize].status = Status::Unlinked;
            }
            return Err(e);
        }
        Ok(())
    }

    fn link(&mut self, id: u32, stack: &mut Vec<u32>, index: &mut u32) -> Res<()> {
        self.check_stack()?;
        let m = &mut self.modules[id as usize];
        if m.status != Status::Unlinked {
            return Ok(());
        }
        self.create_variables(id);
        let m = &mut self.modules[id as usize];
        (m.status, m.index, m.ancestor) = (Status::Linking, *index, *index);
        *index += 1;
        stack.push(id);
        for r in 0..self.modules[id as usize].requests.len() {
            let Some(t) = self.modules[id as usize].requests[r].1 else {
                let s = self.heap.atoms.get(self.modules[id as usize].requests[r].0 .0).to_string();
                return Err(self.type_error(format!("Failed to resolve module specifier '{s}'")));
            };
            if self.modules[id as usize].requests[r].2 == Phase::Source {
                return Err(self.no_source(t));
            }
            self.link(t, stack, index)?;
            if self.modules[t as usize].status == Status::Linking {
                let other = self.modules[t as usize].ancestor;
                let m = &mut self.modules[id as usize];
                m.ancestor = m.ancestor.min(other);
            }
        }
        self.initialize(id)?;
        self.pop_cycle(id, stack, Status::Linked);
        Ok(())
    }
    fn pop_cycle(&mut self, id: u32, stack: &mut Vec<u32>, status: Status) {
        let m = &self.modules[id as usize];
        if m.index != m.ancestor {
            return;
        }
        while let Some(x) = stack.pop() {
            let m = &mut self.modules[x as usize];
            m.cycle_root = id;
            m.status = if status == Status::Evaluated && m.async_order != 0 { Status::EvaluatingAsync } else { status };
            if x == id {
                break;
            }
        }
    }

    fn create_variables(&mut self, id: u32) {
        let Some((func, unit)) = &self.modules[id as usize].code else { return };
        let scope = unit.tree.scope(func.scope.get());
        let mut vars = vec![Value::Empty; scope.env_size as usize];
        vars[..scope.env_undefined as usize].fill(Value::Undefined);
        self.modules[id as usize].env = self.heap.new_env(NO_ENV, vars);
    }

    /// Connects the imports of a module and creates its functions.
    fn initialize(&mut self, id: u32) -> Res<()> {
        let m = &self.modules[id as usize];
        let Some((func, unit)) = m.code.clone() else { return Ok(()) };
        for (name, r, imported) in m.indirect_exports.clone() {
            if !matches!(self.resolve_export(id, name, &mut Vec::new()), Binding::Var(..) | Binding::Namespace(_)) {
                return Err(self.no_export(id, r, imported, name));
            }
        }
        let scope = unit.tree.scope(func.scope.get());
        let env = self.modules[id as usize].env;
        for (r, imported, local) in self.modules[id as usize].imports.clone() {
            let t = self.target(id, r);
            let b = if imported == a::STAR { Binding::Namespace(t) } else { self.resolve_export(t, imported, &mut Vec::new()) };
            let v = match b {
                Binding::Namespace(m) if imported == a::STAR && self.modules[id as usize].requests[r].2 == Phase::Defer => {
                    Value::Obj(self.deferred_namespace(m)?)
                }
                Binding::Namespace(m) => Value::Obj(self.module_namespace(m)?),
                Binding::Var(m, name) => {
                    let (env, slot) = (self.modules[m as usize].env, self.variable(m, name));
                    Value::Obj(self.new_with(None, Kind::Import { env, slot }))
                }
                _ => return Err(self.no_export(id, r, imported, imported)),
            };
            if let Some(i) = scope.find(local) {
                self.heap.touch_env(env).vars[scope.vars[i].slot as usize] = v;
            }
        }
        // Function declarations exist before any module runs.
        let f = self.program_closure(func.clone(), unit.clone(), Part::ModuleSetup, env)?;
        self.call(Value::Obj(f), Value::Undefined, &[])?;
        let f = self.program_closure(func, unit, Part::ModuleBody, env)?;
        let m = &mut self.modules[id as usize];
        m.body = Some(f);
        m.has_await = matches!(&self.heap[f].kind, Kind::Closure(c)
            if c.code.as_ref().is_some_and(|c| c.ops.iter().any(|o| matches!(o, Op::Await { .. }))));
        Ok(())
    }
    fn no_export(&mut self, id: u32, r: usize, imported: Atom, _name: Atom) -> Value {
        let s = self.heap.atoms.get(self.modules[id as usize].requests[r].0 .0).to_string();
        let n = self.heap.atoms.get(imported).to_string();
        self.syntax_error(format!("The requested module '{s}' does not provide an export named '{n}'"))
    }

    /// The environment slot of a module's top-level variable.
    fn variable(&self, m: u32, local: Atom) -> u16 {
        let m = &self.modules[m as usize];
        match &m.code {
            Some((f, u)) => {
                let s = u.tree.scope(f.scope.get());
                s.find(local).map_or(u16::MAX, |i| s.vars[i].slot)
            }
            None => m.local_exports.iter().position(|e| e.1 == local).map_or(u16::MAX, |i| i as u16),
        }
    }

    fn resolve_export(&mut self, id: u32, name: Atom, seen: &mut Vec<(u32, Atom)>) -> Binding {
        if seen.contains(&(id, name)) {
            return Binding::None;
        }
        seen.push((id, name));
        let m = &self.modules[id as usize];
        if let Some(e) = m.local_exports.iter().find(|e| e.0 == name) {
            // `import * as x; export {x}` exports the namespace.
            if let Some(i) = m.imports.iter().find(|i| i.2 == e.1 && i.1 == a::STAR) {
                return Binding::Namespace(self.target(id, i.0));
            }
            return Binding::Var(id, e.1);
        }
        if let Some(&(_, r, imported)) = m.indirect_exports.iter().find(|e| e.0 == name) {
            let t = self.target(id, r);
            return if imported == a::STAR { Binding::Namespace(t) } else { self.resolve_export(t, imported, seen) };
        }
        if name == a::DEFAULT {
            return Binding::None;
        }
        let mut found = Binding::None;
        for r in m.star_exports.clone() {
            let t = self.target(id, r);
            match self.resolve_export(t, name, seen) {
                Binding::None => {}
                Binding::Ambiguous => return Binding::Ambiguous,
                b if found == Binding::None => found = b,
                b if b != found => return Binding::Ambiguous,
                _ => {}
            }
        }
        found
    }

    fn exported_names(&self, id: u32, seen: &mut Vec<u32>, out: &mut Vec<Atom>) {
        if seen.contains(&id) {
            return;
        }
        seen.push(id);
        let m = &self.modules[id as usize];
        out.extend(m.local_exports.iter().map(|e| e.0).chain(m.indirect_exports.iter().map(|e| e.0)));
        for &r in &m.star_exports {
            let mut more = Vec::new();
            self.exported_names(self.target(id, r), seen, &mut more);
            for n in more {
                if n != a::DEFAULT && !out.contains(&n) {
                    out.push(n);
                }
            }
        }
    }

    /// The object that `import * as` gives.
    pub fn module_namespace(&mut self, id: u32) -> Res<ObjId> {
        if let Some(n) = self.modules[id as usize].namespace {
            return Ok(n);
        }
        // Set first, since modules can refer to each other.
        let o = self.new_with(None, Kind::Module(Box::new(ModuleNs { deferred: false, module: id, exports: Vec::new() })));
        self.heap[o].extensible = false;
        self.modules[id as usize].namespace = Some(o);
        let mut names = Vec::new();
        self.exported_names(id, &mut Vec::new(), &mut names);
        names.sort_by(|x, y| self.heap.atoms.get(*x).cmp(self.heap.atoms.get(*y)));
        names.dedup();
        let mut exports = Vec::new();
        for n in names {
            let key = match self.heap.atoms.get(n).array_index() {
                Some(i) => PropKey::Index(i),
                None => PropKey::Str(n),
            };
            match self.resolve_export(id, n, &mut Vec::new()) {
                Binding::Var(m, name) => exports.push((key, Export::Var(m, name))),
                Binding::Namespace(m) => {
                    self.module_namespace(m)?;
                    exports.push((key, Export::Namespace(m)));
                }
                _ => {}
            }
        }
        if let Kind::Module(m) = &mut self.heap[o].kind {
            m.exports = exports;
        }
        Ok(o)
    }

    /// The object that `import defer * as` gives.
    pub fn deferred_namespace(&mut self, id: u32) -> Res<ObjId> {
        if let Some(n) = self.modules[id as usize].deferred {
            return Ok(n);
        }
        let n = self.module_namespace(id)?;
        let exports = match &self.heap[n].kind {
            Kind::Module(m) => m.exports.iter().filter(|e| e.0 != PropKey::Str(a::THEN)).copied().collect(),
            _ => Vec::new(),
        };
        let o = self.new_with(None, Kind::Module(Box::new(ModuleNs { deferred: true, module: id, exports })));
        self.heap[o].extensible = false;
        self.modules[id as usize].deferred = Some(o);
        Ok(o)
    }

    /// Runs the module of a deferred namespace, which is about to be used
    /// (EvaluateModuleSync).
    pub(crate) fn run_deferred(&mut self, o: ObjId) -> Res<()> {
        let id = match &self.heap[o].kind {
            Kind::Module(m) if m.deferred => m.module,
            _ => return Ok(()),
        };
        if !self.can_run_now(id, &mut Vec::new()) {
            return Err(self.type_error("The deferred module cannot be evaluated synchronously"));
        }
        let p = self.evaluate_module(id);
        let Some(Promise { state: PromiseState::Rejected, value, .. }) = self.promise(p) else { return Ok(()) };
        let e = *value;
        self.unhandled.retain(|&x| x != p);
        Err(e)
    }
    fn can_run_now(&self, id: u32, seen: &mut Vec<u32>) -> bool {
        let m = &self.modules[id as usize];
        if seen.contains(&id) || m.code.is_none() || m.status == Status::Evaluated {
            return true;
        }
        seen.push(id);
        m.status == Status::Linked && !m.has_await && (0..m.requests.len()).all(|r| self.can_run_now(self.target(id, r), seen))
    }
    /// The modules with `await` that a deferred module needs, which run early.
    fn eager_parts(&self, id: u32, seen: &mut Vec<u32>, out: &mut Vec<u32>) {
        let m = &self.modules[id as usize];
        if seen.contains(&id) || m.code.is_none() {
            return;
        }
        seen.push(id);
        if !matches!(m.status, Status::Linked) {
            return;
        }
        if m.has_await {
            if !out.contains(&id) {
                out.push(id);
            }
            return;
        }
        (0..m.requests.len()).for_each(|r| self.eager_parts(self.target(id, r), seen, out));
    }
    fn no_source(&mut self, id: u32) -> Value {
        let url = self.modules[id as usize].url.clone();
        self.syntax_error(format!("Source phase import object is not defined for module '{url}'"))
    }

    fn export_value(&self, e: Export) -> Value {
        match e {
            Export::Var(m, name) => {
                let (env, slot) = (self.modules[m as usize].env, self.variable(m, name));
                match self.heap.envs.get(env.i()) {
                    Some(e) if env != NO_ENV => e.vars.get(slot as usize).copied().unwrap_or(Value::Empty),
                    _ => Value::Empty,
                }
            }
            Export::Namespace(m) => self.modules[m as usize].namespace.map_or(Value::Undefined, Value::Obj),
        }
    }

    pub(crate) fn module_find(&self, o: ObjId, key: PropKey) -> Option<Export> {
        match &self.heap[o].kind {
            Kind::Module(m) => m.exports.iter().find(|e| e.0 == key).map(|e| e.1),
            _ => None,
        }
    }
    pub(crate) fn module_get_own(&mut self, o: ObjId, key: PropKey) -> Res<Option<Prop>> {
        if key == PropKey::Sym(SYM_TO_STRING_TAG) {
            let deferred = matches!(&self.heap[o].kind, Kind::Module(m) if m.deferred);
            return Ok(Some(Prop { value: self.new_str(if deferred { "Deferred Module" } else { "Module" }), attrs: 0 }));
        }
        if matches!(&self.heap[o].kind, Kind::Module(m) if m.deferred && !m.is_plain(key)) {
            self.run_deferred(o)?;
        }
        let Some(e) = self.module_find(o, key) else { return Ok(None) };
        let value = self.export_value(e);
        if value.is_empty() {
            let k = self.key_text(key);
            return Err(self.reference_error(format!("Cannot access '{k}' before initialization")));
        }
        Ok(Some(Prop { value, attrs: W | E }))
    }

    // ---- evaluation ---------------------------------------------------

    /// Runs a linked module and everything it imports. The promise settles
    /// when all is done.
    pub fn evaluate_module(&mut self, id: u32) -> ObjId {
        let mut id = id;
        if matches!(self.modules[id as usize].status, Status::Evaluated | Status::EvaluatingAsync) {
            id = self.modules[id as usize].cycle_root;
        }
        if let Some(p) = self.modules[id as usize].promise {
            return p;
        }
        let p = self.new_promise();
        self.modules[id as usize].promise = Some(p);
        let mut stack = Vec::new();
        let mut index = 0;
        match self.evaluate(id, &mut stack, &mut index) {
            Ok(()) => {
                let m = &self.modules[id as usize];
                match m.error {
                    Some(e) => self.reject_promise(p, e),
                    None if m.async_order == 0 || m.status == Status::Evaluated => self.resolve_promise(p, Value::Undefined),
                    None => {}
                }
            }
            Err(e) => {
                for m in stack {
                    let x = &mut self.modules[m as usize];
                    (x.status, x.error, x.cycle_root) = (Status::Evaluated, Some(e), m);
                }
                self.reject_promise(p, e);
            }
        }
        p
    }

    fn evaluate(&mut self, id: u32, stack: &mut Vec<u32>, index: &mut u32) -> Res<()> {
        self.check_stack()?;
        let m = &mut self.modules[id as usize];
        match m.status {
            Status::Evaluated | Status::EvaluatingAsync => return m.error.map_or(Ok(()), Err),
            Status::Evaluating => return Ok(()),
            _ => {}
        }
        (m.status, m.index, m.ancestor, m.pending) = (Status::Evaluating, *index, *index, 0);
        *index += 1;
        stack.push(id);
        let mut list = Vec::new();
        for r in 0..self.modules[id as usize].requests.len() {
            let t = self.target(id, r);
            if self.modules[id as usize].requests[r].2 == Phase::Defer {
                self.eager_parts(t, &mut Vec::new(), &mut list);
            } else if !list.contains(&t) {
                list.push(t);
            }
        }
        for mut t in list {
            self.evaluate(t, stack, index)?;
            if self.modules[t as usize].status == Status::Evaluating {
                let other = self.modules[t as usize].ancestor;
                let m = &mut self.modules[id as usize];
                m.ancestor = m.ancestor.min(other);
            } else {
                t = self.modules[t as usize].cycle_root;
                if let Some(e) = self.modules[t as usize].error {
                    return Err(e);
                }
            }
            if self.modules[t as usize].async_order != 0 && self.modules[t as usize].status != Status::Evaluated {
                self.modules[id as usize].pending += 1;
                self.modules[t as usize].waiting.push(id);
            }
        }
        let m = &self.modules[id as usize];
        let (pending, has_await) = (m.pending > 0, m.has_await);
        if pending || has_await {
            let n = self.modules.iter().map(|m| m.async_order).max().unwrap_or(0) + 1;
            self.modules[id as usize].async_order = n;
        }
        if !pending {
            self.execute(id)?;
        }
        self.pop_cycle(id, stack, Status::Evaluated);
        Ok(())
    }
    /// Runs the code of a module. It may stop at an `await`; how it ends is
    /// dealt with later then.
    fn execute(&mut self, id: u32) -> Res<()> {
        let m = &self.modules[id as usize];
        let (has_await, Some(f)) = (m.has_await, m.body) else { return Ok(()) };
        let Value::Obj(p) = self.call(Value::Obj(f), Value::Undefined, &[])? else { return Ok(()) };
        if !has_await {
            let Some(Promise { state: PromiseState::Rejected, value, .. }) = self.promise(p) else { return Ok(()) };
            let e = *value;
            self.unhandled.retain(|&x| x != p);
            return Err(e);
        }
        fn done(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
            if let Value::Num(id) = vm.captured(0) {
                vm.module_done(id as u32);
            }
            Ok(Value::Undefined)
        }
        fn failed(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
            if let Value::Num(id) = vm.captured(0) {
                vm.module_failed(id as u32, arg(args, 0));
            }
            Ok(Value::Undefined)
        }
        let data = vec![Value::Num(id as f64)];
        let fulfilled = Value::Obj(self.new_native_with("", 0, done, data.clone(), false));
        let rejected = Value::Obj(self.new_native_with("", 1, failed, data, false));
        let u = Value::Undefined;
        self.add_reaction(p, Reaction::Then { fulfilled, rejected, promise: u, resolve: u, reject: u });
        Ok(())
    }

    fn module_done(&mut self, id: u32) {
        let m = &mut self.modules[id as usize];
        if m.status == Status::Evaluated {
            return;
        }
        m.status = Status::Evaluated;
        if let Some(p) = m.promise {
            self.resolve_promise(p, Value::Undefined);
        }
        let mut ready = Vec::new();
        self.gather(id, &mut ready);
        ready.sort_by_key(|&m| self.modules[m as usize].async_order);
        for r in ready {
            if self.modules[r as usize].status == Status::Evaluated {
                continue;
            }
            if let Err(e) = self.execute(r) {
                self.module_failed(r, e);
            } else if !self.modules[r as usize].has_await {
                let m = &mut self.modules[r as usize];
                m.status = Status::Evaluated;
                if let Some(p) = m.promise {
                    self.resolve_promise(p, Value::Undefined);
                }
            }
        }
    }
    /// Finds modules that waited for this one only.
    fn gather(&mut self, id: u32, out: &mut Vec<u32>) {
        for w in std::mem::take(&mut self.modules[id as usize].waiting) {
            let root = self.modules[w as usize].cycle_root;
            if out.contains(&w) || self.modules[root as usize].error.is_some() {
                continue;
            }
            let m = &mut self.modules[w as usize];
            m.pending = m.pending.saturating_sub(1);
            if m.pending == 0 {
                out.push(w);
                if !m.has_await {
                    self.gather(w, out);
                }
            }
        }
    }
    fn module_failed(&mut self, id: u32, e: Value) {
        let m = &mut self.modules[id as usize];
        if m.status == Status::Evaluated {
            return;
        }
        (m.status, m.error) = (Status::Evaluated, Some(e));
        for w in std::mem::take(&mut m.waiting) {
            self.module_failed(w, e);
        }
        if let Some(p) = self.modules[id as usize].promise {
            self.reject_promise(p, e);
        }
    }

    // ---- run-time support ---------------------------------------------

    pub(crate) fn import_meta(&mut self, id: Option<u32>) -> Value {
        let Some(id) = id else { return Value::Undefined };
        if let Some(m) = self.modules[id as usize].meta {
            return Value::Obj(m);
        }
        let o = self.new_with(None, Kind::Ordinary);
        self.modules[id as usize].meta = Some(o);
        if let Some(f) = self.hooks.import_meta {
            f(self, id, o);
        }
        Value::Obj(o)
    }

    /// `import()`.
    pub(crate) fn dynamic_import(&mut self, from: Option<u32>, specifier: Value, options: Value, phase: Phase) -> Value {
        let p = self.new_promise();
        if phase != Phase::Evaluation {
            let key = self.phase_key();
            self.put(p, key, (phase == Phase::Defer).into(), 0);
        }
        let request = self.to_str(specifier).and_then(|s| Ok((s, self.import_type(options)?)));
        match (request, self.hooks.import) {
            (Err(e), _) => self.reject_promise(p, e),
            (Ok((s, ty)), Some(f)) => f(self, from, s, ty, p),
            (Ok(_), None) => {
                let e = self.type_error("Cannot import modules here");
                self.reject_promise(p, e);
            }
        }
        Value::Obj(p)
    }
    /// The `type` in the options of `import()`; empty if absent.
    fn import_type(&mut self, options: Value) -> Res<Str> {
        let mut ty = Str::empty();
        if options.is_undefined() {
            return Ok(ty);
        }
        let Value::Obj(o) = options else {
            return Err(self.type_error("The second argument of import() must be an object"));
        };
        let key = self.heap.key("with");
        let with = match self.get(o, key)? {
            Value::Undefined => return Ok(ty),
            Value::Obj(w) => w,
            _ => return Err(self.type_error("The 'with' option must be an object")),
        };
        let mut bad = None;
        for k in self.own_keys(with)? {
            if matches!(k, PropKey::Sym(_)) || !self.get_own(with, k)?.is_some_and(|p| p.attrs & E != 0) {
                continue;
            }
            let Value::Str(v) = self.get(with, k)? else {
                return Err(self.type_error("Import attribute value must be a string"));
            };
            let name = self.key_text(k);
            if name.to_string() == "type" {
                ty = self.heap.str(v).clone();
            } else {
                bad.get_or_insert(name);
            }
        }
        match bad {
            Some(n) => Err(self.type_error(format!("Invalid attribute key '{n}'."))),
            None => Ok(ty),
        }
    }
    /// A private name under which the promise of an `import()` for another phase
    /// says so. The embedder passes the promise on.
    fn phase_key(&mut self) -> PropKey {
        let s = match self.phase_name {
            Some(s) => s,
            None => *self.phase_name.insert(self.heap.new_symbol(None, true)),
        };
        PropKey::Sym(s)
    }

    /// Links and runs a module that `import()` asked for, in a later job, and
    /// settles the promise.
    pub fn finish_import(&mut self, id: u32, promise: ObjId) {
        fn start(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
            if let (Value::Num(id), Value::Obj(p)) = (vm.captured(0), vm.captured(1)) {
                let key = vm.phase_key();
                let phase = vm.slot(p, key).map(|p| matches!(p.value, Value::Bool(true)));
                if phase == Some(false) {
                    let e = vm.no_source(id as u32);
                    vm.reject_promise(p, e);
                    return Ok(Value::Undefined);
                }
                match vm.link_module(id as u32) {
                    Ok(()) if phase == Some(true) => {
                        let mut list = Vec::new();
                        vm.eager_parts(id as u32, &mut Vec::new(), &mut list);
                        vm.run_eager(id, list, p);
                    }
                    Ok(()) => vm.run_import(id as u32, p),
                    Err(e) => vm.reject_promise(p, e),
                }
            }
            Ok(Value::Undefined)
        }
        let f = self.new_native_with("", 0, start, vec![Value::Num(id as f64), Value::Obj(promise)], false);
        self.jobs.push_back(Job::Call(Value::Obj(f), Vec::new()));
    }

    /// Runs the parts of a deferred module that cannot wait and gives its
    /// namespace to the promise when they are done.
    fn run_eager(&mut self, id: f64, mut list: Vec<u32>, promise: ObjId) {
        fn number(v: Value) -> f64 {
            if let Value::Num(n) = v { n } else { 0.0 }
        }
        fn next(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
            let (Value::Obj(o), Value::Obj(p)) = (vm.captured(1), vm.captured(2)) else { return Ok(Value::Undefined) };
            let keys = vm.heap[o].elem_keys();
            let list = keys.into_iter().filter_map(|i| vm.heap[o].elem(i)).map(|p| number(p.value) as u32).collect();
            vm.run_eager(number(vm.captured(0)), list, p);
            Ok(Value::Undefined)
        }
        // Starts all of them; waiting for each in turn waits for all.
        list.iter().for_each(|&m| {
            self.evaluate_module(m);
        });
        let Some(first) = list.pop() else {
            match self.deferred_namespace(id as u32) {
                Ok(n) => self.resolve_promise(promise, Value::Obj(n)),
                Err(e) => self.reject_promise(promise, e),
            }
            return;
        };
        let p = self.evaluate_module(first);
        let rest = list.iter().map(|&m| Value::Num(m as f64)).collect();
        let rest = Value::Obj(self.new_array(rest));
        let fulfilled = Value::Obj(self.new_native_with("", 0, next, vec![Value::Num(id), rest, Value::Obj(promise)], false));
        let failed: Native = |vm, _, args| {
            if let Value::Obj(p) = vm.captured(0) {
                vm.reject_promise(p, arg(args, 0));
            }
            Ok(Value::Undefined)
        };
        let rejected = Value::Obj(self.new_native_with("", 1, failed, vec![Value::Obj(promise)], false));
        let u = Value::Undefined;
        self.add_reaction(p, Reaction::Then { fulfilled, rejected, promise: u, resolve: u, reject: u });
    }

    fn run_import(&mut self, id: u32, promise: ObjId) {
        fn done(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
            match vm.captured(0) {
                Value::Num(id) => vm.module_namespace(id as u32).map(Value::Obj),
                _ => Ok(Value::Undefined),
            }
        }
        let p = self.evaluate_module(id);
        let fulfilled = Value::Obj(self.new_native_with("", 0, done, vec![Value::Num(id as f64)], false));
        let promise = Value::Obj(promise);
        let r = Reaction::Then { fulfilled, rejected: Value::Undefined, promise, resolve: Value::Empty, reject: Value::Empty };
        self.add_reaction(p, r);
    }
}

impl ModuleNs {
    /// Whether looking up a key leaves a deferred module alone.
    pub fn is_plain(&self, key: PropKey) -> bool {
        matches!(key, PropKey::Sym(_)) || key == PropKey::Str(a::THEN)
    }
}
