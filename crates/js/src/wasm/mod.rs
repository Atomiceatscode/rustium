//! WebAssembly, written from its specification.
//!
//! Modules are checked when they are made. Functions are compiled to
//! instructions for registers when they are first called.

mod api;
mod compile;
mod decode;
mod exec;
mod machine;
mod ops;
mod simd;
mod strings;
mod types;

pub(crate) use api::install;
pub use api::{compile as compile_module, memory_over, module_bytes, module_from, shared_memory};

use crate::heap::{BigId, Buffer, Kind, ObjId, ShapeId, StrId, SymId, Native, Value, ACCESSOR, C, E, WC, WEC};
use crate::vm::*;
use compile::more::ABSTRACT;
use decode::{External, GlobalType, Import, Init, Item, Limits, Mode, Module, TableType, MAX_PAGES, MAX_PAGES_WIDE, MAX_TABLE, PAGE};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use types::*;

/// What the virtual machine keeps for WebAssembly.
#[derive(Default)]
pub struct State {
    types: Types,
    /// The registers of all functions that are running. Never reallocated.
    stack: Box<[u64]>,
    top: usize,
    /// Instances whose functions are running.
    active: Vec<ObjId>,
    /// Marks exceptions that JavaScript has thrown.
    js_tag: Option<Rc<Tag>>,
    bridge: machine::Bridge,
    /// Room for frames, to be used again.
    spare: Vec<exec::Frame>,
}

/// How many registers all functions share.
const STACK: usize = 1 << 20;

impl State {
    /// Everything that running code might refer to. That includes numbers that
    /// only look like a reference.
    pub(crate) fn roots(&self, heap: &crate::heap::Heap, out: &mut Vec<Value>) {
        out.extend(self.active.iter().map(|&o| Value::Obj(o)));
        out.extend(self.stack[..self.top.min(self.stack.len())].iter().filter_map(|&v| suspect(v)).filter(|&v| heap.is_live(v)));
    }
    /// Functions may be gone, and others may have their numbers.
    pub(crate) fn forget_calls(&self) {
        self.bridge.forget_calls();
    }
    /// Makes sure that there are registers.
    fn ready(&mut self) {
        if self.stack.is_empty() {
            self.stack = vec![0; STACK].into_boxed_slice();
        }
    }
}

/// Things that belong to the heap, most of which scripts can see.
pub enum Entity {
    Module(Rc<Module>, ModuleExtra),
    Instance(Rc<Instance>),
    /// A function that references point to. Scripts see another object.
    Func(Func),
    Memory(Memory),
    Table(Rc<Table>),
    Global(Rc<Global>),
    Tag(Rc<Tag>),
    Struct { ty: u32, slots: Box<[u64]> },
    Array(Array),
    Exn { tag: Rc<Tag>, values: Vec<u64>, stack: Value },
    /// A function whose promises make its callers wait.
    Suspending(Value),
    /// What waits for a promise, and the promise and type of the result.
    Paused { state: Option<Box<exec::Paused>>, promise: ObjId, ty: Rc<FuncType> },
}

/// What a module was compiled with.
#[derive(Default, Clone)]
pub struct ModuleExtra {
    /// Groups of functions that the engine provides.
    pub builtins: Vec<Rc<str>>,
    /// The module name whose imports are strings.
    pub constants: Option<Rc<str>>,
}

pub struct Instance {
    module: Rc<Module>,
    /// The object that stands for it.
    object: Cell<ObjId>,
    realm: u32,
    /// The functions that something has asked for.
    funcs: RefCell<Vec<Option<ObjId>>>,
    tables: RefCell<Vec<(ObjId, Rc<Table>)>>,
    memories: RefCell<Vec<ObjId>>,
    globals: RefCell<Vec<(ObjId, Rc<Global>)>>,
    tags: RefCell<Vec<(ObjId, Rc<Tag>)>>,
    /// Segments until they are dropped.
    elems: RefCell<Vec<Vec<u64>>>,
    datas: RefCell<Vec<bool>>,
    /// The object with what it exports.
    exports: Cell<Option<ObjId>>,
    /// How many functions it has imported so far.
    imported: Cell<u32>,
    /// Where the values of globals are, for machine code.
    cells: RefCell<Vec<*const Cell<u64>>>,
}

pub enum Target {
    /// One that a module defines, by its number among those.
    Own(Rc<Instance>, u32),
    Host(Value),
    /// One whose promise the caller waits for.
    Suspending(Value),
    /// One of the engine that gets its registers.
    Native(strings::Builtin),
}
pub struct Func {
    ty: u32,
    target: Target,
    /// What scripts see.
    object: Option<ObjId>,
    realm: u32,
    /// Its number, which is also its name.
    index: u32,
}

pub struct Memory {
    /// The current buffer.
    buffer: ObjId,
    limits: Limits,
}

pub struct Table {
    ty: TableType,
    items: RefCell<Vec<u64>>,
}
impl Table {
    fn most(&self) -> u64 {
        self.ty.limits.max.unwrap_or(MAX_TABLE).min(MAX_TABLE)
    }
    /// Adds elements. Gives the old size.
    fn grow(&self, n: u64, v: u64) -> Option<u64> {
        let mut l = self.items.borrow_mut();
        let old = l.len() as u64;
        if n > self.most().saturating_sub(old) {
            return None;
        }
        l.resize((old + n) as usize, v);
        Some(old)
    }
}

pub struct Global {
    ty: GlobalType,
    value: [Cell<u64>; 2],
}
pub struct Tag {
    ty: u32,
}

pub struct Array {
    ty: u32,
    /// How many bytes each element takes.
    size: usize,
    refs: bool,
    bytes: Vec<u8>,
}
impl Array {
    fn len(&self) -> usize {
        self.bytes.len() / self.size
    }
}

impl Entity {
    /// The realm it needs.
    pub(crate) fn realm(&self) -> Option<u32> {
        match self {
            Entity::Instance(i) => Some(i.realm),
            Entity::Func(f) => Some(f.realm),
            _ => None,
        }
    }
    pub(crate) fn trace(&self, heap: &crate::heap::Heap, one: &mut dyn FnMut(Value)) {
        let mut slot = |v: u64| {
            if let Some(v) = suspect(v).filter(|&v| heap.is_live(v)) {
                one(v)
            }
        };
        match self {
            Entity::Module(..) | Entity::Tag(_) => {}
            Entity::Instance(i) => {
                i.elems.borrow().iter().flatten().for_each(|&v| slot(v));
                let mut obj = |o: ObjId| one(Value::Obj(o));
                i.funcs.borrow().iter().flatten().for_each(|&o| obj(o));
                i.tables.borrow().iter().for_each(|t| obj(t.0));
                i.memories.borrow().iter().for_each(|&o| obj(o));
                i.globals.borrow().iter().for_each(|g| obj(g.0));
                i.tags.borrow().iter().for_each(|t| obj(t.0));
                i.exports.get().into_iter().for_each(obj);
            }
            Entity::Func(f) => {
                match &f.target {
                    Target::Own(i, _) => one(Value::Obj(i.object.get())),
                    Target::Host(v) | Target::Suspending(v) => one(*v),
                    Target::Native(_) => {}
                }
                one(f.object.into());
            }
            Entity::Memory(m) => one(Value::Obj(m.buffer)),
            Entity::Table(t) => t.items.borrow().iter().for_each(|&v| slot(v)),
            Entity::Global(g) => slot(g.value[0].get()),
            Entity::Struct { slots, .. } => slots.iter().for_each(|&v| slot(v)),
            Entity::Array(a) if a.refs => a.bytes.chunks_exact(8).for_each(|b| slot(u64::from_le_bytes(b.try_into().unwrap_or_default()))),
            Entity::Array(_) => {}
            Entity::Exn { values, stack, .. } => {
                values.iter().for_each(|&v| slot(v));
                one(*stack);
            }
            Entity::Suspending(f) => one(*f),
            Entity::Paused { state, promise, .. } => {
                if let Some(s) = state {
                    s.registers.iter().for_each(|&v| slot(v));
                    s.instances().for_each(|o| one(Value::Obj(o)));
                }
                one(Value::Obj(*promise));
            }
        }
    }
}

// ---- references as numbers ----------------------------------------------

/// Null is zero. Otherwise the top 16 bits tell what the rest is, and from 8
/// on they are those of a number.
const OBJ: u64 = 1 << 48;
const STR: u64 = 2 << 48;
const BIG: u64 = 3 << 48;
const SYM: u64 = 4 << 48;
const BOOL: u64 = 5 << 48;
const UNDEFINED: u64 = 6 << 48;
const I31: u64 = 7 << 48;
const NUMBER: u64 = 8 << 48;

/// What a register would refer to if it had a reference.
fn suspect(v: u64) -> Option<Value> {
    let i = v as u32;
    match v & !0xffff_ffff {
        OBJ => Some(Value::Obj(ObjId(i))),
        STR => Some(Value::Str(StrId(i))),
        BIG => Some(Value::Big(BigId(i))),
        _ => None,
    }
}
fn from_obj(o: ObjId) -> u64 {
    OBJ | o.0 as u64
}
fn as_obj(v: u64) -> Option<ObjId> {
    if v >> 48 == 1 { Some(ObjId(v as u32)) } else { None }
}
fn from_i31(v: u32) -> u64 {
    I31 | (v & 0x7fff_ffff) as u64
}
fn i31(v: u64) -> i32 {
    (v as u32 as i32) << 1 >> 1
}
fn from_number(n: f64) -> u64 {
    let bits = if n.is_nan() { 0x7ff8 << 48 } else { n.to_bits() };
    bits + NUMBER
}
/// A value of a script as a reference from outside.
fn encode(v: Value) -> u64 {
    match v {
        Value::Null => 0,
        Value::Obj(o) => from_obj(o),
        Value::Str(s) => STR | s.0 as u64,
        Value::Big(b) => BIG | b.0 as u64,
        Value::Sym(s) => SYM | s.0 as u64,
        Value::Bool(b) => BOOL | b as u64,
        Value::Num(n) => from_number(n),
        _ => UNDEFINED,
    }
}
fn decode_ref(v: u64) -> Value {
    if v == 0 {
        return Value::Null;
    }
    let i = v as u32;
    match v & (0xffff << 48) {
        OBJ => Value::Obj(ObjId(i)),
        STR => Value::Str(StrId(i)),
        BIG => Value::Big(BigId(i)),
        SYM => Value::Sym(SymId(i)),
        BOOL => Value::Bool(i != 0),
        UNDEFINED => Value::Undefined,
        I31 => Value::Num(i31(v) as f64),
        _ => Value::Num(f64::from_bits(v.wrapping_sub(NUMBER))),
    }
}
/// Turns a reference from outside into one that code can look at.
fn internal(v: u64) -> u64 {
    if v < NUMBER {
        return v;
    }
    let n = f64::from_bits(v - NUMBER);
    let i = n as i32;
    if i as f64 == n && (n != 0.0 || n.is_sign_positive()) && (-(1 << 30)..1 << 30).contains(&i) { from_i31(i as u32) } else { v }
}
fn external(v: u64) -> u64 {
    if v & (0xffff << 48) == I31 { from_number(i31(v) as f64) } else { v }
}

/// Memory full of zeros, if there is enough.
fn zeroed(n: usize) -> Option<Vec<u8>> {
    if n == 0 {
        return Some(Vec::new());
    }
    let layout = std::alloc::Layout::from_size_align(n, 1).ok()?;
    // SAFETY: the size is not zero. A vector of bytes has the same layout.
    unsafe {
        let p = std::alloc::alloc_zeroed(layout);
        if p.is_null() { None } else { Some(Vec::from_raw_parts(p, n, n)) }
    }
}

impl Vm {
    fn entity(&self, o: ObjId) -> Option<&Entity> {
        match &self.heap[o].kind {
            Kind::Wasm(e) => Some(e),
            _ => None,
        }
    }
    fn new_entity(&mut self, p: P, e: Entity) -> ObjId {
        self.new_kind(p, Kind::Wasm(Box::new(e)))
    }
    /// Creates an object that only code looks into.
    fn new_hidden(&mut self, e: Entity) -> ObjId {
        let size = match &e {
            Entity::Struct { slots, .. } => slots.len() * 8,
            Entity::Array(a) => a.bytes.len(),
            _ => 0,
        };
        self.heap.allocated += size;
        let o = self.heap.new_obj(ShapeId(1), Kind::Wasm(Box::new(e)));
        self.heap[o].extensible = false;
        o
    }

    /// Whether a reference that is not null is to something of a type.
    fn ref_is(&self, v: u64, h: Heap) -> bool {
        let entity = || as_obj(v).and_then(|o| self.entity(o));
        match h {
            Heap::Any | Heap::Extern | Heap::Exn | Heap::Func => true,
            Heap::Eq => v >> 48 == I31 >> 48 || matches!(entity(), Some(Entity::Struct { .. } | Entity::Array(_))),
            Heap::I31 => v >> 48 == I31 >> 48,
            Heap::Struct => matches!(entity(), Some(Entity::Struct { .. })),
            Heap::Array => matches!(entity(), Some(Entity::Array(_))),
            Heap::None | Heap::NoFunc | Heap::NoExtern | Heap::NoExn | Heap::Never => false,
            Heap::Def(t) => match entity() {
                Some(Entity::Struct { ty, .. } | Entity::Array(Array { ty, .. }) | Entity::Func(Func { ty, .. })) => self.wasm.types.def_matches(*ty, t),
                _ => false,
            },
        }
    }
    fn ref_has_code(&self, v: u64, null: bool, code: u64) -> bool {
        if v == 0 {
            return null;
        }
        let h = if code >> 32 != 0 { Heap::Def(code as u32) } else { ABSTRACT[code as usize] };
        self.ref_is(v, h)
    }

    /// The reference to a function by its number.
    fn func_ref(&mut self, inst: &Rc<Instance>, i: usize) -> ObjId {
        if let Some(o) = inst.funcs.borrow()[i] {
            return o;
        }
        let m = &inst.module;
        let target = Target::Own(inst.clone(), (i - m.outer[0]) as u32);
        let o = self.new_hidden(Entity::Func(Func { ty: m.funcs[i], target, object: None, realm: inst.realm, index: i as u32 }));
        inst.funcs.borrow_mut()[i] = Some(o);
        o
    }

    /// The bytes of a memory.
    fn memory_bytes(&mut self, o: ObjId) -> Option<&mut Vec<u8>> {
        let Some(&Entity::Memory(Memory { mut buffer, .. })) = self.entity(o) else { return None };
        if let Kind::Buffer(b) = &self.heap[buffer].kind {
            // Another thread may have added to it.
            if let Some(block) = b.block.as_ref().filter(|s| b.max.is_none() && b.data.as_ref().is_some_and(|d| d.len() < s.len())) {
                let block = block.clone();
                self.renew_shared(o, block, None);
                let Some(Entity::Memory(m)) = self.entity(o) else { return None };
                buffer = m.buffer;
            }
        }
        match &mut self.heap[buffer].kind {
            Kind::Buffer(b) => b.bytes_mut(),
            _ => None,
        }
    }
    /// Adds pages to a memory. Gives how many there were.
    fn grow_memory(&mut self, o: ObjId, n: u64) -> Option<u64> {
        let Some(&Entity::Memory(Memory { buffer, limits })) = self.entity(o) else { return None };
        let most = limits.max.unwrap_or(MAX_PAGES).min(MAX_PAGES);
        if let Some((block, _, max, _)) = self.shared_block(Value::Obj(buffer)) {
            let old = block.grow(|old| (n <= most.saturating_sub(old as u64 / PAGE)).then(|| old + (n * PAGE) as usize))?;
            self.heap.allocated += (n * PAGE) as usize;
            if max.is_none() {
                self.renew_shared(o, block, None);
            }
            return Some(old as u64 / PAGE);
        }
        let old = self.memory_bytes(o)?.len();
        let pages = old as u64 / PAGE;
        if n > most.saturating_sub(pages) {
            return None;
        }
        let bytes = if n == 0 {
            None
        } else {
            let mut new = zeroed(((pages + n) * PAGE) as usize)?;
            new[..old].copy_from_slice(self.memory_bytes(o)?);
            Some(new)
        };
        self.heap.allocated += (n * PAGE) as usize;
        let max = if let Kind::Buffer(b) = &mut self.heap[buffer].kind { b.max } else { None };
        match bytes {
            // A resizable buffer stays the same.
            _ if max.is_some() => {
                if let (Some(to), Some(l)) = (self.memory_bytes(o), bytes) {
                    *to = l;
                }
            }
            Some(l) => self.renew_buffer(o, l, None),
            None => {
                let l = std::mem::take(self.memory_bytes(o)?);
                self.renew_buffer(o, l, None);
            }
        }
        Some(pages)
    }
    /// Gives a memory another buffer. The old one is detached.
    fn renew_buffer(&mut self, o: ObjId, data: Vec<u8>, max: Option<usize>) {
        let Some(&Entity::Memory(Memory { buffer, .. })) = self.entity(o) else { return };
        if let Kind::Buffer(b) = &mut self.heap[buffer].kind {
            b.data = None;
        }
        let mut b = Buffer::new(data, max);
        b.pinned = true;
        self.replace_buffer(o, buffer, b);
    }
    /// Gives a memory another buffer over all that it shares. The old one
    /// goes on as it was.
    fn renew_shared(&mut self, o: ObjId, block: std::sync::Arc<crate::shared::Block>, max: Option<usize>) {
        let Some(&Entity::Memory(Memory { buffer, .. })) = self.entity(o) else { return };
        let len = block.len();
        let mut b = Buffer::shared(block, len, max);
        b.pinned = true;
        self.replace_buffer(o, buffer, b);
    }
    fn replace_buffer(&mut self, o: ObjId, old: ObjId, b: Buffer) {
        let proto = self.proto_of(old);
        let shared = b.shared;
        let new = self.new_with(proto, Kind::Buffer(Box::new(b)));
        self.heap[new].extensible = !shared;
        if let Kind::Wasm(e) = &mut self.heap[o].kind {
            if let Entity::Memory(m) = &mut **e {
                m.buffer = new;
            }
        }
    }
}
