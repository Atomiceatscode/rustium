//! `WebAssembly`, as scripts see it.

mod instance;

use super::exec::Stop;
use super::*;
use crate::bigint::BigInt;
use crate::heap::Reaction;

const WEBASSEMBLY: &str = "WebAssembly";

pub(crate) fn install(vm: &mut Vm) {
    let w = vm.new_object();
    vm.tag(w, WEBASSEMBLY);
    let g = vm.global;
    vm.constant(g, WEBASSEMBLY, w, WC);
    if vm.wasm.js_tag.is_none() {
        let ty = vm.wasm.types.of_func(FuncType { params: vec![EXTERNREF], results: Vec::new() });
        vm.wasm.js_tag = Some(Rc::new(Tag { ty }));
    }
    errors(vm, w);
    instance::methods(vm, w);
    for (p, name, length, f) in [
        (P::WasmModule, "Module", 1, new_module as Native),
        (P::WasmInstance, "Instance", 1, instance::new_instance),
        (P::WasmTable, "Table", 1, new_table),
        (P::WasmMemory, "Memory", 1, new_memory),
        (P::WasmGlobal, "Global", 1, new_global),
        (P::WasmTag, "Tag", 1, new_tag),
        (P::WasmException, "Exception", 2, new_exception),
        (P::WasmSuspending, "Suspending", 1, new_suspending),
    ] {
        let proto = vm.new_proto(p, P::Object);
        let c = vm.new_native_with(name, length, f, Vec::new(), true);
        vm.link_class(c, proto);
        vm.constant(w, name, c, WC);
        vm.tag(proto, &format!("WebAssembly.{name}"));
        members(vm, p, c, proto);
    }
    method(vm, w, "promising", 1, promising);
    if let Some(tag) = vm.wasm.js_tag.clone() {
        let o = vm.new_entity(P::WasmTag, Entity::Tag(tag));
        vm.set_intrinsic(P::WasmJsTag, o);
        let get = vm.new_native("get JSTag", 0, |vm, _, _| Ok(Value::Obj(vm.p(P::WasmJsTag))));
        attribute(vm, w, "JSTag", get, None);
    }
}

fn errors(vm: &mut Vm, w: ObjId) {
    use crate::builtins::new_error;
    for (p, name, f) in [
        (P::CompileError, "CompileError", (|vm, _, args| new_error(vm, args, P::CompileError)) as Native),
        (P::LinkError, "LinkError", |vm, _, args| new_error(vm, args, P::LinkError)),
        (P::RuntimeError, "RuntimeError", |vm, _, args| new_error(vm, args, P::RuntimeError)),
        (P::SuspendError, "SuspendError", |vm, _, args| new_error(vm, args, P::SuspendError)),
    ] {
        let proto = vm.new_proto(p, P::Error);
        let c = vm.new_native_with(name, 1, f, Vec::new(), true);
        vm.link_class(c, proto);
        vm.constant(w, name, c, WC);
        let key = vm.heap.key("constructor");
        let error = vm.p(P::Error);
        let base = vm.slot(error, key).and_then(|p| p.value.as_obj());
        vm.force_proto(c, base);
        let (n, empty) = (vm.new_str(name), vm.new_str(""));
        vm.constant(proto, "name", n, WC);
        vm.constant(proto, "message", empty, WC);
    }
}

fn attribute(vm: &mut Vm, o: ObjId, name: &str, get: ObjId, set: Option<Native>) {
    let set = set.map_or(Value::Undefined, |f| Value::Obj(vm.new_native(format!("set {name}").as_str(), 1, f)));
    let v = vm.accessor(Value::Obj(get), set);
    let key = vm.heap.key(name);
    vm.put(o, key, v, C | E | ACCESSOR);
}
fn getter(vm: &mut Vm, o: ObjId, name: &str, f: Native) {
    let get = vm.new_native(format!("get {name}").as_str(), 0, f);
    attribute(vm, o, name, get, None);
}
fn method(vm: &mut Vm, o: ObjId, name: &str, length: u32, f: Native) {
    let m = vm.new_native(name, length, f);
    vm.constant(o, name, m, WEC);
}

/// The entity that a method was called on.
macro_rules! this {
    ($vm:expr, $this:expr, $kind:ident, $method:expr) => {
        match $this.as_obj().and_then(|o| $vm.entity(o)) {
            Some(Entity::$kind(x)) => x.clone(),
            _ => return Err($vm.type_error(format!("WebAssembly.{}: Receiver is not a WebAssembly.{}", $method, stringify!($kind)))),
        }
    };
}
fn this_memory(vm: &mut Vm, this: Value, name: &str) -> Res<(ObjId, ObjId, Limits)> {
    if let Some(o) = this.as_obj() {
        vm.memory_bytes(o);
    }
    match this.as_obj().map(|o| (o, vm.entity(o))) {
        Some((o, Some(Entity::Memory(m)))) => Ok((o, m.buffer, m.limits)),
        _ => Err(vm.type_error(format!("WebAssembly.Memory.{name}: Receiver is not a WebAssembly.Memory"))),
    }
}

// ---- modules ------------------------------------------------------------

fn error(vm: &mut Vm, p: P, what: &str, m: impl std::fmt::Display) -> Value {
    vm.make_error(p, format!("{what}: {m}").as_str())
}
fn source(vm: &mut Vm, v: Value, what: &str) -> Res<Vec<u8>> {
    match vm.view_bytes(v) {
        Some(b) => Ok(b),
        None => Err(error(vm, P::TypeError, what, "Argument 0 must be a buffer source")),
    }
}
/// Reads the options for compiling.
fn extra(vm: &mut Vm, v: Value, what: &str) -> Res<ModuleExtra> {
    let mut e = ModuleExtra::default();
    let o = match v {
        Value::Undefined | Value::Null => return Ok(e),
        Value::Obj(o) => o,
        _ => return Err(error(vm, P::TypeError, what, "Argument 1 must be an object")),
    };
    let k = vm.heap.key("builtins");
    let l = vm.get(o, k)?;
    if !l.is_undefined() {
        if !matches!(l, Value::Obj(_)) {
            return Err(error(vm, P::TypeError, what, "builtins must be a sequence"));
        }
        for v in vm.iter_collect(l)? {
            e.builtins.push(vm.to_text(v)?.into());
        }
    }
    let k = vm.heap.key("importedStringConstants");
    let s = vm.get(o, k)?;
    if !s.is_nullish() {
        e.constants = Some(vm.to_text(s)?.into());
    }
    Ok(e)
}
/// The function that the engine provides for an import.
fn builtin(e: &ModuleExtra, i: &Import) -> Option<strings::Builtin> {
    let group = i.module.strip_prefix("wasm:")?;
    if group == "js-string" && e.builtins.iter().any(|b| &**b == group) { strings::find(&i.name) } else { None }
}
fn is_constant(e: &ModuleExtra, i: &Import) -> bool {
    e.constants.as_ref().is_some_and(|c| *c == i.module)
}

/// Checks a module and gives it, or what is wrong.
fn check(vm: &mut Vm, bytes: Vec<u8>, e: &ModuleExtra) -> std::result::Result<Module, String> {
    if bytes.is_empty() {
        return Err("BufferSource argument is empty".into());
    }
    let types = &mut vm.wasm.types;
    let m = Module::new(bytes.into(), types)?;
    if (0..e.builtins.len()).any(|i| e.builtins[..i].contains(&e.builtins[i])) {
        return Err("duplicate builtins".into());
    }
    for i in &m.imports {
        if let (Some(b), External::Func(t)) = (builtin(e, i), i.kind) {
            if strings::type_of(b, types) != t {
                return Err(format!("Imported builtin function \"{}\" \"{}\" has incorrect signature", i.module, i.name));
            }
        } else if is_constant(e, i) {
            let fine = matches!(i.kind, External::Global(g) if !g.mutable && (g.ty == EXTERNREF || g.ty == Val::Ref(false, Heap::Extern)));
            if !fine {
                return Err(format!("String constant import \"{}\" \"{}\" must be an immutable global of type externref", i.module, i.name));
            }
        }
    }
    Ok(m)
}
fn make_module(vm: &mut Vm, bytes: Vec<u8>, e: ModuleExtra, what: &str) -> Res<Entity> {
    if let Some(why) = vm.hooks.wasm.and_then(|f| f(vm)) {
        return Err(error(vm, P::CompileError, what, why));
    }
    vm.heap.allocated += bytes.len();
    match check(vm, bytes, &e) {
        Ok(m) => Ok(Entity::Module(Rc::new(m), e)),
        Err(m) => Err(error(vm, P::CompileError, what, m)),
    }
}
/// Compiles a module, also for functions that get theirs from the network.
pub fn compile(vm: &mut Vm, bytes: Vec<u8>, options: Value, what: &str) -> Res {
    let e = extra(vm, options, what)?;
    let m = make_module(vm, bytes, e, what)?;
    Ok(Value::Obj(vm.new_entity(P::WasmModule, m)))
}
/// What to send to others for a module.
pub fn module_bytes(vm: &Vm, v: Value) -> Option<Rc<[u8]>> {
    match vm.entity(v.as_obj()?) {
        Some(Entity::Module(m, _)) => Some(m.bytes.clone()),
        _ => None,
    }
}
pub fn module_from(vm: &mut Vm, bytes: Vec<u8>) -> Res {
    compile(vm, bytes, Value::Undefined, "WebAssembly.Module()")
}

fn new_module(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    const NAME: &str = "WebAssembly.Module()";
    let t = need_new(vm, NAME)?;
    let bytes = source(vm, arg(args, 0), NAME)?;
    let e = extra(vm, arg(args, 1), NAME)?;
    let m = make_module(vm, bytes, e, NAME)?;
    Ok(Value::Obj(vm.create_from(t, P::WasmModule, Kind::Wasm(Box::new(m)))?))
}
fn need_new(vm: &mut Vm, name: &str) -> Res<ObjId> {
    match vm.new_target {
        Value::Obj(t) => Ok(t),
        _ => Err(error(vm, P::TypeError, name, format!("{} must be invoked with 'new'", name.trim_end_matches("()")))),
    }
}
fn module_arg(vm: &mut Vm, v: Value, what: &str) -> Res<(Rc<Module>, ModuleExtra)> {
    match v.as_obj().and_then(|o| vm.entity(o)) {
        Some(Entity::Module(m, e)) => Ok((m.clone(), e.clone())),
        _ => Err(error(vm, P::TypeError, what, "Argument 0 must be a WebAssembly.Module")),
    }
}
fn record(vm: &mut Vm, l: &[(&str, &str)]) -> Value {
    let o = vm.new_object();
    for (k, v) in l {
        let v = vm.new_str(*v);
        vm.constant(o, k, v, WEC);
    }
    Value::Obj(o)
}

// ---- values -------------------------------------------------------------

/// Reads a whole number like Web IDL does with `[EnforceRange]`.
fn enforce(vm: &mut Vm, v: Value, wide: bool, what: &str) -> Res<u64> {
    if wide {
        let b = vm.to_bigint(v)?;
        if b.is_negative() || b.bits() > 64 {
            return Err(vm.type_error(format!("{what} must be in the range of an unsigned 64-bit number")));
        }
        return Ok(b.low_u64());
    }
    let n = vm.to_number(v)?;
    if !n.is_finite() || !(0.0..=u32::MAX as f64).contains(&n.trunc()) {
        return Err(vm.type_error(format!("{what} must be convertible to a valid number")));
    }
    Ok(n as u64)
}
fn count(vm: &mut Vm, n: u64, wide: bool) -> Value {
    if wide { vm.heap.new_big(Rc::new(BigInt::from_u64(n))) } else { Value::Num(n as f64) }
}
/// Reads the limits in a descriptor, which count pages or elements.
fn limits(vm: &mut Vm, o: ObjId, memory: bool, what: &str) -> Res<Limits> {
    let read = |vm: &mut Vm, k: &str| {
        let k = vm.heap.key(k);
        vm.get(o, k)
    };
    let mut wide = false;
    let a = read(vm, "address")?;
    if !a.is_undefined() {
        wide = match &*vm.to_text(a)? {
            "i32" => false,
            "i64" => true,
            _ => return Err(error(vm, P::TypeError, what, "Unknown address type; pass 'i32' or 'i64'")),
        };
    }
    let mut numbers = [None; 3];
    for (i, k) in ["initial", "maximum", "minimum"].into_iter().enumerate() {
        let v = read(vm, k)?;
        if !v.is_undefined() {
            numbers[i] = Some(enforce(vm, v, wide, &format!("{what}: Property '{k}'"))?);
        }
    }
    let shared = if memory { read(vm, "shared")? } else { Value::Undefined };
    let shared = vm.truthy(shared);
    let [initial, max, minimum] = numbers;
    let min = match (initial, minimum) {
        (Some(_), Some(_)) => return Err(error(vm, P::TypeError, what, "The properties 'initial' and 'minimum' are not allowed at the same time")),
        (None, None) => return Err(error(vm, P::TypeError, what, "Property 'initial' is required")),
        (a, b) => a.or(b).unwrap_or(0),
    };
    if max.is_some_and(|m| m < min) {
        return Err(error(vm, P::RangeError, what, "Property 'maximum': value is below the lower bound"));
    }
    if shared && max.is_none() {
        return Err(error(vm, P::TypeError, what, "If shared is true, maximum property should be specified."));
    }
    let (most, highest) = match (memory, wide) {
        (true, false) => (MAX_PAGES, MAX_PAGES),
        (true, true) => (MAX_PAGES, MAX_PAGES_WIDE),
        _ => (MAX_TABLE, u64::MAX),
    };
    if min > most || max.is_some_and(|m| m > highest) {
        return Err(error(vm, P::RangeError, what, "value is above the upper bound"));
    }
    Ok(Limits { min, max, shared, wide })
}

fn named_type(s: &str, numbers: bool) -> Option<Val> {
    Some(match s {
        "i32" if numbers => Val::I32,
        "i64" if numbers => Val::I64,
        "f32" if numbers => Val::F32,
        "f64" if numbers => Val::F64,
        "v128" if numbers => Val::V128,
        "externref" => EXTERNREF,
        "anyfunc" | "funcref" => FUNCREF,
        "exnref" => EXNREF,
        "anyref" => Val::Ref(true, Heap::Any),
        "eqref" => Val::Ref(true, Heap::Eq),
        "i31ref" => Val::Ref(true, Heap::I31),
        "structref" => Val::Ref(true, Heap::Struct),
        "arrayref" => Val::Ref(true, Heap::Array),
        _ => return None,
    })
}

impl Vm {
    fn mismatch<T>(&mut self) -> Res<T> {
        Err(self.type_error("type incompatibility when transforming from/to JS"))
    }
    /// The value of a register for scripts.
    pub(super) fn to_script(&mut self, ty: Val, v: u64) -> Res {
        Ok(match ty {
            Val::I32 => Value::Num(v as i32 as f64),
            Val::I64 => self.heap.new_big(Rc::new(BigInt::from_i64(v as i64))),
            Val::F32 => Value::Num(f32::from_bits(v as u32) as f64),
            Val::F64 => Value::Num(f64::from_bits(v)),
            Val::V128 | Val::Bot => return self.mismatch(),
            Val::Ref(_, h) => match self.wasm.types.top(h) {
                Heap::Exn => return self.mismatch(),
                Heap::Func => match as_obj(v) {
                    Some(o) => Value::Obj(self.function_object(o)),
                    None => Value::Null,
                },
                _ => decode_ref(v),
            },
        })
    }
    /// What a register gets for a value of a script.
    pub(super) fn from_script(&mut self, ty: Val, v: Value) -> Res<u64> {
        let (null, h) = match ty {
            Val::I32 => return Ok(self.to_int32(v)? as u32 as u64),
            Val::I64 => return Ok(self.to_bigint(v)?.low_u64()),
            Val::F32 => return Ok((self.to_number(v)? as f32).to_bits() as u64),
            Val::F64 => return Ok(self.to_number(v)?.to_bits()),
            Val::V128 | Val::Bot => return self.mismatch(),
            Val::Ref(n, h) => (n, h),
        };
        let top = self.wasm.types.top(h);
        if top == Heap::Exn {
            return self.mismatch();
        }
        if matches!(v, Value::Null) {
            return if null { Ok(0) } else { self.mismatch() };
        }
        let v = match top {
            Heap::Extern => encode(v),
            Heap::Func => match self.exported(v) {
                Some(f) => from_obj(f),
                None => return self.mismatch(),
            },
            _ => internal(encode(v)),
        };
        if self.ref_is(v, h) { Ok(v) } else { self.mismatch() }
    }
    /// The function behind one that scripts have.
    fn exported(&self, v: Value) -> Option<ObjId> {
        match &self.heap[v.as_obj()?].kind {
            Kind::Native(n) if n.f as usize == call_exported as Native as usize => n.data.first()?.as_obj(),
            _ => None,
        }
    }
    /// What scripts get for a function.
    fn function_object(&mut self, f: ObjId) -> ObjId {
        let Some(Entity::Func(func)) = self.entity(f) else { return f };
        if let Some(o) = func.object {
            return o;
        }
        let (realm, index) = (func.realm, func.index);
        let length = self.wasm.types.func(func.ty).map_or(0, |t| t.params.len());
        let before = self.switch(realm);
        let o = self.new_native_with(index.to_string().as_str(), length as u32, call_exported, vec![Value::Obj(f)], false);
        self.switch(before);
        if let Kind::Wasm(e) = &mut self.heap[f].kind {
            if let Entity::Func(func) = &mut **e {
                func.object = Some(o);
            }
        }
        o
    }
    fn default_of(&self, ty: Val) -> u64 {
        if ty == EXTERNREF { UNDEFINED } else { 0 }
    }
}

/// Calls a function of a module.
fn call_exported(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let Value::Obj(f) = vm.captured(0) else { return Ok(Value::Undefined) };
    let ty = match vm.entity(f) {
        Some(Entity::Func(func)) => vm.wasm.types.func(func.ty).cloned(),
        _ => None,
    };
    let Some(ty) = ty else { return Ok(Value::Undefined) };
    if ty.is_plain() {
        let mut l = [0; PLAIN];
        for (i, &p) in ty.params.iter().enumerate() {
            l[i] = vm.from_script(p, arg(args, i))?;
        }
        let v = vm.wasm_quick(f, &l[..ty.params.len()])?;
        return ty.results.first().map_or(Ok(Value::Undefined), |&t| vm.to_script(t, v));
    }
    let mark = vm.mark();
    let l = arguments(vm, &ty, args)?;
    let out = vm.wasm_call(f, &l, ty.results.len())?;
    vm.release(mark);
    results(vm, &ty, &out)
}
/// Converts the arguments for a function.
fn arguments(vm: &mut Vm, ty: &FuncType, args: &[Value]) -> Res<Vec<u64>> {
    let hidden = |v: &Val| *v == Val::V128 || matches!(v, Val::Ref(_, h) if vm.wasm.types.top(*h) == Heap::Exn);
    if ty.params.iter().chain(&ty.results).any(hidden) {
        return vm.mismatch();
    }
    let mut l = Vec::with_capacity(ty.params.len());
    for (i, &p) in ty.params.iter().enumerate() {
        let v = vm.from_script(p, arg(args, i))?;
        // It may have come from a conversion.
        if let Some(v) = suspect(v).filter(|_| p.is_ref()) {
            vm.keep(v);
        }
        l.push(v);
    }
    Ok(l)
}
fn results(vm: &mut Vm, ty: &FuncType, out: &[u64]) -> Res {
    match ty.results[..] {
        [] => Ok(Value::Undefined),
        [t] => vm.to_script(t, out[0]),
        _ => {
            let mut l = Vec::new();
            for (&v, &t) in out.iter().zip(&ty.results) {
                l.push(vm.to_script(t, v)?);
            }
            Ok(Value::Obj(vm.new_array(l)))
        }
    }
}

// ---- the other classes --------------------------------------------------

fn members(vm: &mut Vm, p: P, c: ObjId, o: ObjId) {
    match p {
        P::WasmModule => {
            method(vm, c, "exports", 1, |vm, _, args| {
                let (m, _) = module_arg(vm, arg(args, 0), "WebAssembly.Module.exports()")?;
                let l = m.exports.iter().map(|x| {
                    let kind = ["function", "table", "memory", "global", "tag"][x.item as usize];
                    record(vm, &[("name", &x.name), ("kind", kind)])
                });
                let l = l.collect();
                Ok(Value::Obj(vm.new_array(l)))
            });
            method(vm, c, "imports", 1, |vm, _, args| {
                let (m, e) = module_arg(vm, arg(args, 0), "WebAssembly.Module.imports()")?;
                let l = m.imports.iter().filter(|i| builtin(&e, i).is_none() && !is_constant(&e, i));
                let l = l.map(|i| record(vm, &[("module", &i.module), ("name", &i.name), ("kind", i.kind.name())])).collect();
                Ok(Value::Obj(vm.new_array(l)))
            });
            method(vm, c, "customSections", 2, |vm, _, args| {
                const NAME: &str = "WebAssembly.Module.customSections()";
                let (m, _) = module_arg(vm, arg(args, 0), NAME)?;
                if arg(args, 1).is_undefined() {
                    return Err(error(vm, P::TypeError, NAME, "Argument 1 is required"));
                }
                let name = vm.to_text(args[1])?;
                let l: Vec<Vec<u8>> = m.customs.iter().filter(|c| *c.0 == *name).map(|c| m.bytes[c.1.clone()].to_vec()).collect();
                let l = l.into_iter().map(|b| Value::Obj(vm.new_buffer(b))).collect();
                Ok(Value::Obj(vm.new_array(l)))
            });
        }
        P::WasmInstance => getter(vm, o, "exports", |vm, this, _| {
            let i = this!(vm, this, Instance, "Instance.exports");
            Ok(i.exports.get().into())
        }),
        P::WasmTable => table_members(vm, o),
        P::WasmMemory => {
            method(vm, o, "grow", 1, |vm, this, args| {
                const NAME: &str = "WebAssembly.Memory.grow()";
                let (o, _, l) = this_memory(vm, this, "grow()")?;
                let n = enforce(vm, arg(args, 0), l.wide, NAME)?;
                match vm.grow_memory(o, n) {
                    Some(old) => Ok(count(vm, old, l.wide)),
                    None => Err(error(vm, P::RangeError, NAME, "Maximum memory size exceeded")),
                }
            });
            for (name, resizable) in [("toFixedLengthBuffer", false), ("toResizableBuffer", true)] {
                let f = vm.new_native_with(name, 0, to_buffer, vec![Value::Bool(resizable)], false);
                vm.constant(o, name, f, WEC);
            }
            getter(vm, o, "buffer", |vm, this, _| Ok(Value::Obj(this_memory(vm, this, "buffer")?.1)));
        }
        P::WasmGlobal => {
            fn read(vm: &mut Vm, this: Value, name: &str) -> Res {
                let g = this!(vm, this, Global, name);
                vm.to_script(g.ty.ty, g.value[0].get())
            }
            fn write(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
                let g = this!(vm, this, Global, "Global.value");
                if !g.ty.mutable {
                    return Err(vm.type_error("set WebAssembly.Global.value: Can't set the value of an immutable global."));
                }
                let v = vm.from_script(g.ty.ty, arg(args, 0))?;
                g.value[0].set(v);
                Ok(Value::Undefined)
            }
            method(vm, o, "valueOf", 0, |vm, this, _| read(vm, this, "Global.valueOf()"));
            let get = vm.new_native("get value", 0, |vm, this, _| read(vm, this, "Global.value"));
            attribute(vm, o, "value", get, Some(write));
        }
        P::WasmException => {
            getter(vm, o, "stack", |vm, this, _| {
                this_exception(vm, this, "stack")?;
                match this.as_obj().and_then(|o| vm.entity(o)) {
                    Some(Entity::Exn { stack, .. }) => Ok(*stack),
                    _ => Ok(Value::Undefined),
                }
            });
            method(vm, o, "is", 1, |vm, this, args| {
                let (tag, _) = this_exception(vm, this, "is()")?;
                let t = tag_arg(vm, arg(args, 0), "WebAssembly.Exception.is()")?;
                Ok(Rc::ptr_eq(&tag, &t).into())
            });
            method(vm, o, "getArg", 2, |vm, this, args| {
                const NAME: &str = "WebAssembly.Exception.getArg()";
                let (tag, values) = this_exception(vm, this, "getArg()")?;
                let t = tag_arg(vm, arg(args, 0), NAME)?;
                let i = enforce(vm, arg(args, 1), false, NAME)? as usize;
                if !Rc::ptr_eq(&tag, &t) {
                    return Err(error(vm, P::TypeError, NAME, "First argument does not match the exception tag"));
                }
                let Some(f) = vm.wasm.types.func(tag.ty).cloned() else { return Ok(Value::Undefined) };
                let Some(&ty) = f.params.get(i) else {
                    return Err(error(vm, P::RangeError, NAME, "Index must be convertible to a valid number"));
                };
                let at: usize = f.params[..i].iter().map(|v| v.slots()).sum();
                vm.to_script(ty, values[at])
            });
        }
        _ => {}
    }
}

fn table_members(vm: &mut Vm, o: ObjId) {
    /// The value to put into a table, which may be left out.
    fn value(vm: &mut Vm, t: &Table, args: &[Value]) -> Res<u64> {
        match args.get(1) {
            Some(&v) => vm.from_script(t.ty.ty, v),
            None if t.ty.ty.has_default() => Ok(vm.default_of(t.ty.ty)),
            None => vm.mismatch(),
        }
    }
    getter(vm, o, "length", |vm, this, _| {
        let t = this!(vm, this, Table, "Table.length");
        let n = t.items.borrow().len() as u64;
        Ok(count(vm, n, t.ty.limits.wide))
    });
    method(vm, o, "grow", 1, |vm, this, args| {
        const NAME: &str = "WebAssembly.Table.grow()";
        let t = this!(vm, this, Table, "Table.grow()");
        let n = enforce(vm, arg(args, 0), t.ty.limits.wide, NAME)?;
        let v = value(vm, &t, args)?;
        match t.grow(n, v) {
            Some(old) => Ok(count(vm, old, t.ty.limits.wide)),
            None => Err(error(vm, P::RangeError, NAME, format!("failed to grow table by {n}"))),
        }
    });
    method(vm, o, "get", 1, |vm, this, args| {
        const NAME: &str = "WebAssembly.Table.get()";
        let t = this!(vm, this, Table, "Table.get()");
        let i = enforce(vm, arg(args, 0), t.ty.limits.wide, NAME)?;
        let v = t.items.borrow().get(i as usize).copied();
        match v {
            Some(v) => vm.to_script(t.ty.ty, v),
            None => Err(error(vm, P::RangeError, NAME, format!("invalid address {i} in table"))),
        }
    });
    method(vm, o, "set", 1, |vm, this, args| {
        const NAME: &str = "WebAssembly.Table.set()";
        let t = this!(vm, this, Table, "Table.set()");
        let i = enforce(vm, arg(args, 0), t.ty.limits.wide, NAME)?;
        if i as usize >= t.items.borrow().len() {
            return Err(error(vm, P::RangeError, NAME, format!("invalid address {i} in table")));
        }
        let v = value(vm, &t, args)?;
        if let Some(x) = t.items.borrow_mut().get_mut(i as usize) {
            *x = v;
        }
        Ok(Value::Undefined)
    });
}

fn to_buffer(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let resizable = matches!(vm.captured(0), Value::Bool(true));
    let (o, buffer, l) = this_memory(vm, this, if resizable { "toResizableBuffer()" } else { "toFixedLengthBuffer()" })?;
    let now = matches!(&vm.heap[buffer].kind, Kind::Buffer(b) if b.max.is_some());
    if now == resizable {
        return Ok(Value::Obj(buffer));
    }
    let max = if !resizable {
        None
    } else if let Some(m) = l.max {
        Some((m.min(MAX_PAGES) * PAGE) as usize)
    } else {
        return Err(vm.type_error("WebAssembly.Memory.toResizableBuffer(): Memory must have a maximum"));
    };
    if let Some((block, ..)) = vm.shared_block(Value::Obj(buffer)) {
        vm.renew_shared(o, block, max);
        return Ok(Value::Obj(this_memory(vm, this, "buffer")?.1));
    }
    let data = match vm.memory_bytes(o) {
        Some(b) => std::mem::take(b),
        None => Vec::new(),
    };
    vm.renew_buffer(o, data, max);
    Ok(Value::Obj(this_memory(vm, this, "buffer")?.1))
}

fn descriptor(vm: &mut Vm, v: Value, what: &str) -> Res<ObjId> {
    match v {
        Value::Obj(o) => Ok(o),
        _ => Err(error(vm, P::TypeError, what, "Argument 0 must be an object")),
    }
}
fn type_member(vm: &mut Vm, o: ObjId, k: &str, numbers: bool, what: &str) -> Res<Val> {
    let key = vm.heap.key(k);
    let v = vm.get(o, key)?;
    let s = if v.is_undefined() { String::new() } else { vm.to_text(v)? };
    match named_type(&s, numbers) {
        Some(t) => Ok(t),
        None => Err(error(vm, P::TypeError, what, format!("Descriptor property '{k}' must be a WebAssembly type"))),
    }
}

fn new_memory(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    const NAME: &str = "WebAssembly.Memory()";
    let t = need_new(vm, NAME)?;
    let o = descriptor(vm, arg(args, 0), NAME)?;
    let l = limits(vm, o, true, NAME)?;
    Ok(Value::Obj(vm.new_wasm_memory(l, NAME, Some(t))?))
}
/// The shared memory of a `WebAssembly.Memory`, and how many pages it may have.
pub fn shared_memory(vm: &mut Vm, v: Value) -> Option<(Value, u64)> {
    vm.memory_bytes(v.as_obj()?)?;
    let Some(Entity::Memory(m)) = vm.entity(v.as_obj()?) else { return None };
    m.limits.shared.then(|| (Value::Obj(m.buffer), m.limits.max.unwrap_or(MAX_PAGES)))
}
/// A `WebAssembly.Memory` over memory that is shared already.
pub fn memory_over(vm: &mut Vm, buffer: Value, max: u64) -> Option<ObjId> {
    let (block, ..) = vm.shared_block(buffer)?;
    let limits = Limits { min: 0, max: Some(max), shared: true, wide: false };
    let e = Entity::Memory(Memory { buffer: buffer.as_obj()?, limits });
    let o = vm.new_entity(P::WasmMemory, e);
    vm.renew_shared(o, block, None);
    Some(o)
}
fn new_table(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    const NAME: &str = "WebAssembly.Table()";
    let t = need_new(vm, NAME)?;
    let o = descriptor(vm, arg(args, 0), NAME)?;
    let ty = type_member(vm, o, "element", false, NAME)?;
    let l = limits(vm, o, false, NAME)?;
    let v = if arg(args, 1).is_undefined() { vm.default_of(ty) } else { vm.from_script(ty, args[1])? };
    vm.heap.allocated += l.min as usize * 8;
    let table = Rc::new(Table { ty: TableType { ty, limits: l }, items: RefCell::new(vec![v; l.min as usize]) });
    Ok(Value::Obj(vm.create_from(t, P::WasmTable, Kind::Wasm(Box::new(Entity::Table(table))))?))
}
fn new_global(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    const NAME: &str = "WebAssembly.Global()";
    let t = need_new(vm, NAME)?;
    let o = descriptor(vm, arg(args, 0), NAME)?;
    let k = vm.heap.key("mutable");
    let mutable = vm.get(o, k)?;
    let mutable = vm.truthy(mutable);
    let ty = type_member(vm, o, "value", true, NAME)?;
    let v = arg(args, 1);
    let v = if v.is_undefined() && ty != Val::V128 { vm.default_of(ty) } else { vm.from_script(ty, v)? };
    let g = Rc::new(Global { ty: GlobalType { ty, mutable }, value: [Cell::new(v), Cell::new(0)] });
    Ok(Value::Obj(vm.create_from(t, P::WasmGlobal, Kind::Wasm(Box::new(Entity::Global(g))))?))
}

fn tag_arg(vm: &mut Vm, v: Value, what: &str) -> Res<Rc<Tag>> {
    match v.as_obj().and_then(|o| vm.entity(o)) {
        Some(Entity::Tag(t)) => Ok(t.clone()),
        _ => Err(error(vm, P::TypeError, what, "Argument 0 must be a WebAssembly tag")),
    }
}
fn this_exception(vm: &mut Vm, this: Value, name: &str) -> Res<(Rc<Tag>, Vec<u64>)> {
    match this.as_obj().and_then(|o| vm.entity(o)) {
        Some(Entity::Exn { tag, values, .. }) => Ok((tag.clone(), values.clone())),
        _ => Err(vm.type_error(format!("WebAssembly.Exception.{name}: Receiver is not a WebAssembly.Exception"))),
    }
}
fn new_tag(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    const NAME: &str = "WebAssembly.Tag()";
    let t = need_new(vm, NAME)?;
    let Value::Obj(o) = arg(args, 0) else { return Err(error(vm, P::TypeError, NAME, "Argument 0 must be a tag type")) };
    let k = vm.heap.key("parameters");
    let l = vm.get(o, k)?;
    if !matches!(l, Value::Obj(_)) {
        return Err(error(vm, P::TypeError, NAME, "Argument 0 must be a tag type with 'parameters'"));
    }
    let mut params = Vec::new();
    for v in vm.iter_collect(l)? {
        let s = vm.to_text(v)?;
        match named_type(&s, true) {
            Some(t) => params.push(t),
            None => return Err(error(vm, P::TypeError, NAME, "Argument 0 parameters must be WebAssembly types")),
        }
    }
    let ty = vm.wasm.types.of_func(FuncType { params, results: Vec::new() });
    Ok(Value::Obj(vm.create_from(t, P::WasmTag, Kind::Wasm(Box::new(Entity::Tag(Rc::new(Tag { ty })))))?))
}
fn new_exception(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    const NAME: &str = "WebAssembly.Exception()";
    let t = need_new(vm, NAME)?;
    let tag = tag_arg(vm, arg(args, 0), NAME)?;
    if vm.wasm.js_tag.as_ref().is_some_and(|x| Rc::ptr_eq(x, &tag)) {
        return Err(error(vm, P::TypeError, NAME, "Argument 0 cannot be WebAssembly.JSTag"));
    }
    if !matches!(arg(args, 1), Value::Obj(_)) {
        return Err(error(vm, P::TypeError, NAME, "Exception values argument has no length"));
    }
    let l = vm.iter_collect(args[1])?;
    let Some(f) = vm.wasm.types.func(tag.ty).cloned() else { return Ok(Value::Undefined) };
    if l.len() != f.params.len() {
        return Err(error(vm, P::TypeError, NAME, "Number of exception values does not match signature length"));
    }
    let mut values = Vec::new();
    for (v, &p) in l.into_iter().zip(&f.params) {
        values.push(vm.from_script(p, v)?);
    }
    let mut stack = false;
    match arg(args, 2) {
        Value::Obj(o) => {
            let k = vm.heap.key("traceStack");
            let v = vm.get(o, k)?;
            stack = vm.truthy(v);
        }
        v if v.is_nullish() => {}
        _ => return Err(error(vm, P::TypeError, NAME, "Argument 2 is not an object")),
    }
    let o = vm.create_from(t, P::WasmException, Kind::Wasm(Box::new(Entity::Exn { tag, values, stack: Value::Undefined })))?;
    let s = if stack {
        let t = vm.trace("Error".into());
        let s = vm.format_trace(&t);
        vm.new_str(s)
    } else {
        Value::Undefined
    };
    if let Kind::Wasm(e) = &mut vm.heap[o].kind {
        if let Entity::Exn { stack, .. } = &mut **e {
            *stack = s;
        }
    }
    Ok(Value::Obj(o))
}

// ---- waiting for promises -----------------------------------------------

/// Marks a function whose promises make its callers wait.
fn new_suspending(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    const NAME: &str = "WebAssembly.Suspending()";
    let t = need_new(vm, NAME)?;
    let f = arg(args, 0);
    if !vm.is_callable(f) {
        return Err(error(vm, P::TypeError, NAME, "Argument 0 must be a function"));
    }
    Ok(Value::Obj(vm.create_from(t, P::WasmSuspending, Kind::Wasm(Box::new(Entity::Suspending(f))))?))
}
/// Makes a function that gives a promise for the result of one of a module.
fn promising(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    const NAME: &str = "WebAssembly.promising()";
    let f = arg(args, 0);
    if !vm.is_callable(f) {
        return Err(error(vm, P::TypeError, NAME, "Argument 0 must be a function"));
    }
    let Some(f) = vm.exported(f) else {
        return Err(error(vm, P::TypeError, NAME, "Argument 0 must be a WebAssembly exported function"));
    };
    let Some(Entity::Func(Func { ty, .. })) = vm.entity(f) else { return Ok(Value::Undefined) };
    let n = vm.wasm.types.func(*ty).map_or(0, |t| t.params.len());
    let call: Native = |vm, _, args| {
        let Value::Obj(f) = vm.captured(0) else { return Ok(Value::Undefined) };
        let p = vm.new_promise();
        let ty = match vm.entity(f) {
            Some(Entity::Func(func)) => vm.wasm.types.func(func.ty).cloned().unwrap_or_default(),
            _ => Rc::default(),
        };
        match arguments(vm, &ty, args) {
            Ok(l) => {
                let r = vm.wasm_start(f, &l, ty.results.len(), true);
                go_on(vm, p, &ty, r)?;
            }
            Err(e) => vm.reject_promise(p, e),
        }
        Ok(Value::Obj(p))
    };
    Ok(Value::Obj(vm.new_native_with("", n as u32, call, vec![Value::Obj(f)], false)))
}
/// Settles the promise for a call, or waits for another one.
fn go_on(vm: &mut Vm, p: ObjId, ty: &Rc<FuncType>, r: Result<Vec<u64>, Stop>) -> Res<()> {
    let r = match r {
        Ok(l) => results(vm, ty, &l),
        Err(Stop::Pause(state, promise)) => {
            let state = vm.new_hidden(Entity::Paused { state: Some(state), promise: p, ty: ty.clone() });
            let on = [Value::Bool(true), Value::Bool(false)].map(|ok| Value::Obj(vm.new_native_with("", 1, resume, vec![Value::Obj(state), ok], false)));
            let none = Value::Undefined;
            vm.add_reaction(promise, Reaction::Then { fulfilled: on[0], rejected: on[1], promise: none, resolve: none, reject: none });
            return Ok(());
        }
        Err(Stop::Trap(Value::Empty) | Stop::Throw(Value::Empty)) => return Err(Value::Empty),
        Err(s) => Err(s.value()),
    };
    match r {
        Ok(v) => vm.resolve_promise(p, v),
        Err(e) => vm.reject_promise(p, e),
    }
    Ok(())
}
fn resume(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let (Value::Obj(o), ok) = (vm.captured(0), vm.captured(1)) else { return Ok(Value::Undefined) };
    let Kind::Wasm(e) = &mut vm.heap[o].kind else { return Ok(Value::Undefined) };
    let Entity::Paused { state, promise, ty } = &mut **e else { return Ok(Value::Undefined) };
    let (Some(state), p, ty) = (state.take(), *promise, ty.clone()) else { return Ok(Value::Undefined) };
    let v = if matches!(ok, Value::Bool(true)) { Ok(arg(args, 0)) } else { Err(arg(args, 0)) };
    let r = vm.wasm_resume(*state, v, ty.results.len());
    go_on(vm, p, &ty, r)?;
    Ok(Value::Undefined)
}
