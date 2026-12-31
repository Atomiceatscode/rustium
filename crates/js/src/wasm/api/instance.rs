//! Instances, and the functions of `WebAssembly` that make them.

use crate::shared::Block;
use super::super::exec::init_table;
use super::*;

impl Vm {
    pub(super) fn new_wasm_memory(&mut self, l: Limits, what: &str, target: Option<ObjId>) -> Res<ObjId> {
        let size = (l.min * PAGE) as usize;
        let b = if l.shared {
            let most = (l.max.unwrap_or(MAX_PAGES).min(MAX_PAGES) * PAGE) as usize;
            Block::new(size, most).map(|b| Buffer::shared(b, size, None))
        } else {
            zeroed(size).map(|b| Buffer::new(b, None))
        };
        let Some(mut b) = b else {
            return Err(error(self, P::RangeError, what, "could not allocate memory"));
        };
        b.pinned = true;
        self.heap.allocated += size;
        let p = self.p(if l.shared { P::SharedArrayBuffer } else { P::ArrayBuffer });
        let buffer = self.new_with(Some(p), Kind::Buffer(Box::new(b)));
        if l.shared {
            self.prevent_extensions(buffer)?;
        }
        let e = Entity::Memory(Memory { buffer, limits: l });
        match target {
            Some(t) => self.create_from(t, P::WasmMemory, Kind::Wasm(Box::new(e))),
            None => Ok(self.new_entity(P::WasmMemory, e)),
        }
    }

    /// Looks up what a module imports, and puts it into an instance.
    fn read_imports(&mut self, inst: &Instance, e: &ModuleExtra, from: Value, what: &str) -> Res<()> {
        let m = inst.module.clone();
        if from.is_undefined() && m.imports.iter().any(|i| builtin(e, i).is_none() && !is_constant(e, i)) {
            return Err(error(self, P::TypeError, what, "Imports argument must be present and must be an object"));
        }
        let mut found = Vec::new();
        for (n, i) in m.imports.iter().enumerate() {
            let Value::Obj(from) = from else { break };
            if builtin(e, i).is_some() || is_constant(e, i) {
                found.push(Value::Undefined);
                continue;
            }
            let k = self.heap.key(&i.module);
            let Value::Obj(o) = self.get(from, k)? else {
                let text = format!("Import #{n} \"{}\": module is not an object or function", i.module);
                return Err(error(self, P::TypeError, what, text));
            };
            let k = self.heap.key(&i.name);
            let v = self.get(o, k)?;
            self.keep(v);
            found.push(v);
        }
        found.resize(m.imports.len(), Value::Undefined);
        for (n, (i, v)) in m.imports.iter().zip(found).enumerate() {
            if let Err(why) = self.wasm_link(inst, e, i, v) {
                let text = format!("Import #{n} \"{}\" \"{}\": {why}", i.module, i.name);
                return Err(error(self, P::LinkError, what, text));
            }
        }
        Ok(())
    }
    /// Adds what was found for an import.
    fn wasm_link(&mut self, inst: &Instance, e: &ModuleExtra, i: &Import, v: Value) -> std::result::Result<(), &'static str> {
        let object = v.as_obj();
        let entity = object.and_then(|o| self.entity(o));
        let types = &self.wasm.types;
        match i.kind {
            External::Func(t) => {
                let index = inst.imported.replace(inst.imported.get() + 1);
                let f = match (builtin(e, i), self.exported(v)) {
                    (None, Some(f)) => {
                        let fits = matches!(self.entity(f), Some(Entity::Func(func)) if types.def_matches(func.ty, t));
                        if !fits {
                            return Err("imported function does not match the expected type");
                        }
                        f
                    }
                    (b, _) => {
                        let waits = match entity {
                            Some(Entity::Suspending(f)) if b.is_none() => Some(*f),
                            _ => None,
                        };
                        if b.is_none() && waits.is_none() && !self.is_callable(v) {
                            return Err("function import requires a callable");
                        }
                        let target = match waits {
                            Some(f) => Target::Suspending(f),
                            None => b.map_or(Target::Host(v), Target::Native),
                        };
                        self.new_hidden(Entity::Func(Func { ty: t, target, object: None, realm: self.realm, index }))
                    }
                };
                inst.funcs.borrow_mut()[index as usize] = Some(f);
            }
            External::Table(want) => {
                let (Some(o), Some(Entity::Table(t))) = (object, entity) else {
                    return Err("table import requires a WebAssembly.Table");
                };
                let same = types.matches(t.ty.ty, want.ty) && types.matches(want.ty, t.ty.ty);
                if !same || !t.ty.limits.matches(t.items.borrow().len() as u64, &want.limits) {
                    return Err("table import is not compatible with the declared type");
                }
                inst.tables.borrow_mut().push((o, t.clone()));
            }
            External::Memory(want) => {
                let (Some(o), Some(&Entity::Memory(Memory { limits, .. }))) = (object, entity) else {
                    return Err("memory import must be a WebAssembly.Memory object");
                };
                let pages = self.memory_bytes(o).map_or(0, |b| b.len() as u64 / PAGE);
                if !limits.matches(pages, &want) {
                    return Err("memory import is not compatible with the declared limits");
                }
                inst.memories.borrow_mut().push(o);
            }
            External::Global(want) => {
                if let (Some(o), Some(Entity::Global(g))) = (object, entity) {
                    let fits =
                        g.ty.mutable == want.mutable && types.matches(g.ty.ty, want.ty) && (!want.mutable || types.matches(want.ty, g.ty.ty));
                    if !fits {
                        return Err("imported global does not match the expected type or mutability");
                    }
                    inst.globals.borrow_mut().push((o, g.clone()));
                    return Ok(());
                }
                let v = if is_constant(e, i) {
                    let s = self.new_str(&*i.name);
                    encode(s)
                } else {
                    if want.mutable {
                        return Err("imported mutable global must be a WebAssembly.Global object");
                    }
                    let (fits, why) = match want.ty {
                        Val::I64 => (matches!(v, Value::Big(_)), "global import must be a BigInt"),
                        Val::I32 | Val::F32 | Val::F64 => {
                            (matches!(v, Value::Num(_)), "global import must be a number, valid Wasm reference, or WebAssembly.Global object")
                        }
                        _ => (want.ty != Val::V128, "imported global has the wrong type"),
                    };
                    if !fits {
                        return Err(why);
                    }
                    self.from_script(want.ty, v).map_err(|_| why)?
                };
                self.add_global(inst, want, [v, 0]);
            }
            External::Tag(want) => {
                let (Some(o), Some(Entity::Tag(t))) = (object, entity) else {
                    return Err("tag import requires a WebAssembly.Tag");
                };
                if t.ty != want {
                    return Err("imported tag does not match the expected type");
                }
                inst.tags.borrow_mut().push((o, t.clone()));
            }
        }
        Ok(())
    }
    fn add_global(&mut self, inst: &Instance, ty: GlobalType, v: [u64; 2]) {
        let g = Rc::new(Global { ty, value: v.map(Cell::new) });
        let o = self.new_entity(P::WasmGlobal, Entity::Global(g.clone()));
        inst.globals.borrow_mut().push((o, g));
    }

    /// Makes an instance of a module.
    fn instantiate(&mut self, m: Rc<Module>, e: &ModuleExtra, imports: Value, target: Option<ObjId>, what: &str) -> Res<ObjId> {
        let o = match target {
            Some(t) => self.create_from(t, P::WasmInstance, Kind::Ordinary)?,
            None => self.new_kind(P::WasmInstance, Kind::Ordinary),
        };
        let inst = Rc::new(Instance {
            module: m.clone(),
            object: Cell::new(o),
            realm: self.realm,
            imported: Cell::new(0),
            cells: Default::default(),
            funcs: RefCell::new(vec![None; m.funcs.len()]),
            tables: RefCell::default(),
            memories: RefCell::default(),
            globals: RefCell::default(),
            tags: RefCell::default(),
            elems: RefCell::default(),
            datas: RefCell::new(vec![true; m.datas.len()]),
            exports: Cell::new(None),
        });
        self.heap[o].kind = Kind::Wasm(Box::new(Entity::Instance(inst.clone())));
        self.read_imports(&inst, e, imports, what)?;
        let imported = inst.tags.borrow().len();
        for &t in &m.tags[imported..] {
            let tag = Rc::new(Tag { ty: t });
            let o = self.new_entity(P::WasmTag, Entity::Tag(tag.clone()));
            inst.tags.borrow_mut().push((o, tag));
        }
        for &l in &m.memories[m.outer[2]..] {
            if l.min > MAX_PAGES {
                return Err(error(self, P::RangeError, what, "Out of memory: Cannot allocate Wasm memory for new instance"));
            }
            let o = self.new_wasm_memory(l, what, None)?;
            inst.memories.borrow_mut().push(o);
        }
        for (g, init) in m.globals[m.outer[3]..].iter().zip(&m.global_inits) {
            let v = self.wasm_init(&inst, init)?;
            self.add_global(&inst, *g, v);
        }
        for (&ty, init) in m.tables[m.outer[1]..].iter().zip(&m.table_inits) {
            if ty.limits.min > MAX_TABLE {
                return Err(error(self, P::RangeError, what, "Out of memory: Cannot allocate Wasm table for new instance"));
            }
            let v = match init {
                Some(i) => self.wasm_init(&inst, i)?[0],
                None => 0,
            };
            self.heap.allocated += ty.limits.min as usize * 8;
            let t = Rc::new(Table { ty, items: RefCell::new(vec![v; ty.limits.min as usize]) });
            let o = self.new_entity(P::WasmTable, Entity::Table(t.clone()));
            inst.tables.borrow_mut().push((o, t));
        }
        for s in &m.elems {
            let mut l = Vec::with_capacity(s.items.len());
            for i in &s.items {
                let v = self.wasm_init(&inst, i)?[0];
                if let Some(v) = suspect(v) {
                    self.keep(v);
                }
                l.push(v);
            }
            inst.elems.borrow_mut().push(l);
        }
        self.make_exports(&inst)?;
        for (i, s) in m.elems.iter().enumerate() {
            if let Mode::Active(t, at) = &s.mode {
                let at = self.wasm_init(&inst, at)?[0];
                if let Err(why) = init_table(&inst, *t as usize, i, at, 0, s.items.len() as u64) {
                    return Err(error(self, P::RuntimeError, what, why));
                }
            }
            if !matches!(s.mode, Mode::Passive) {
                inst.elems.borrow_mut()[i] = Vec::new();
            }
        }
        for (i, s) in m.datas.iter().enumerate() {
            if let Mode::Active(t, at) = &s.mode {
                let at = self.wasm_init(&inst, at)?[0];
                let o = inst.memories.borrow()[*t as usize];
                if self.init_memory(&inst, o, i, at, 0, s.bytes.len() as u64).is_err() {
                    return Err(error(self, P::RuntimeError, what, format!("data segment {i} is out of bounds")));
                }
                inst.datas.borrow_mut()[i] = false;
            }
        }
        if let Some(i) = m.start {
            let f = self.func_ref(&inst, i as usize);
            self.wasm_call(f, &[], 0)?;
        }
        Ok(o)
    }
    fn make_exports(&mut self, inst: &Rc<Instance>) -> Res<()> {
        let o = self.new_with(None, Kind::Ordinary);
        for x in &inst.module.exports {
            let i = x.index as usize;
            let v = match x.item {
                Item::Func => {
                    let f = self.func_ref(inst, i);
                    self.function_object(f)
                }
                Item::Table => inst.tables.borrow()[i].0,
                Item::Memory => inst.memories.borrow()[i],
                Item::Global => inst.globals.borrow()[i].0,
                Item::Tag => inst.tags.borrow()[i].0,
            };
            self.constant(o, &x.name, v, E);
        }
        self.prevent_extensions(o)?;
        inst.exports.set(Some(o));
        Ok(())
    }
}

pub(super) fn new_instance(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    const NAME: &str = "WebAssembly.Instance()";
    let t = need_new(vm, NAME)?;
    let (m, e) = module_arg(vm, arg(args, 0), NAME)?;
    let imports = arg(args, 1);
    if !imports.is_undefined() && !matches!(imports, Value::Obj(_)) {
        return Err(error(vm, P::TypeError, NAME, "Argument 1 must be an object"));
    }
    Ok(Value::Obj(vm.instantiate(m, &e, imports, Some(t), NAME)?))
}

/// Settles a promise with a result.
fn settle(vm: &mut Vm, p: ObjId, r: Res) {
    match r {
        Ok(v) => vm.resolve_promise(p, v),
        Err(e) => vm.reject_promise(p, e),
    }
}

/// Makes an instance for a promise. It has the promise, the module and the
/// imports.
fn finish(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
    const NAME: &str = "WebAssembly.instantiate()";
    let [p, module, imports] = std::array::from_fn(|i| vm.captured(i));
    let Value::Obj(p) = p else { return Ok(Value::Undefined) };
    let (m, e) = module_arg(vm, module, NAME)?;
    let r = vm.instantiate(m, &e, imports, None, NAME).map(|i| {
        let o = vm.new_object();
        vm.constant(o, "module", module, WEC);
        vm.constant(o, "instance", i, WEC);
        Value::Obj(o)
    });
    settle(vm, p, r);
    Ok(Value::Undefined)
}

pub(super) fn methods(vm: &mut Vm, w: ObjId) {
    method(vm, w, "compile", 1, |vm, _, args| {
        const NAME: &str = "WebAssembly.compile()";
        let p = vm.new_promise();
        let r = source(vm, arg(args, 0), NAME).and_then(|b| compile(vm, b, arg(args, 1), NAME));
        settle(vm, p, r);
        Ok(Value::Obj(p))
    });
    method(vm, w, "validate", 1, |vm, _, args| {
        const NAME: &str = "WebAssembly.validate()";
        let bytes = source(vm, arg(args, 0), NAME)?;
        let e = extra(vm, arg(args, 1), NAME)?;
        Ok(check(vm, bytes, &e).is_ok().into())
    });
    method(vm, w, "instantiate", 1, |vm, _, args| {
        const NAME: &str = "WebAssembly.instantiate()";
        let p = vm.new_promise();
        let (first, imports) = (arg(args, 0), arg(args, 1));
        let is_module = matches!(first.as_obj().and_then(|o| vm.entity(o)), Some(Entity::Module(..)));
        let module = if !imports.is_undefined() && !matches!(imports, Value::Obj(_)) {
            Err(error(vm, P::TypeError, NAME, "Argument 1 must be an object"))
        } else if is_module {
            Ok(first)
        } else {
            source(vm, first, NAME).and_then(|b| compile(vm, b, arg(args, 2), NAME))
        };
        match module {
            Ok(m) if is_module => {
                // It sees the imports at once.
                let (m, e) = module_arg(vm, m, NAME)?;
                let r = vm.instantiate(m, &e, imports, None, NAME).map(Value::Obj);
                settle(vm, p, r);
            }
            Ok(m) => {
                let f = vm.new_native_with("", 0, finish, vec![Value::Obj(p), m, imports], false);
                vm.jobs.push_back(Job::Call(Value::Obj(f), Vec::new()));
            }
            Err(e) => vm.reject_promise(p, e),
        }
        Ok(Value::Obj(p))
    });
}
