//! Values, the objects they refer to, and the garbage collector.
//!
//! Everything lives in arenas and is addressed by index, so a stale reference
//! could at worst name the wrong object. The collector marks from the roots
//! and sweeps. It only runs between instructions, when all values in use are
//! in registers, in other objects, or in the list of temporary roots.

use crate::roomy::Roomy;
use crate::shared::Block;
use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::Arc;
use crate::ast::Func;
use crate::atoms::{Atom, Atoms};
use crate::bigint::BigInt;
use crate::builtins::{Disposer, IntlObject, Temporal};
use crate::code::{Code, Unit};
use crate::regex::Regex;
use crate::string::{FastMap, Str, StrBuf};
use crate::vm::Vm;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::{Rc, Weak};

macro_rules! ids {
    ($($name:ident),*) => { $(
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
        pub struct $name(pub u32);
        impl $name {
            #[inline(always)]
            pub fn i(self) -> usize {
                self.0 as usize
            }
        }
    )* };
}
ids!(ObjId, StrId, SymId, BigId, EnvId, ShapeId);

/// The end of a chain of environments.
pub const NO_ENV: EnvId = EnvId(u32::MAX);
/// The parent of environments that are not in use.
const FREE_ENV: EnvId = EnvId(u32::MAX - 1);

#[derive(Clone, Copy, Debug)]
/// The tag takes a whole word, so that it is written and read in one piece:
/// processors stall on a load that covers several recent stores.
#[repr(u64)]
pub enum Value {
    /// Not a JavaScript value: a hole in an array, a variable that is not
    /// initialised, or a property that is created on first use.
    Empty,
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(StrId),
    Sym(SymId),
    Big(BigId),
    Obj(ObjId),
}

impl Value {
    /// Copies a value as two words, for the same reason.
    ///
    /// # Safety
    /// `p` must be valid for reads.
    #[inline(always)]
    pub(crate) unsafe fn load(p: *const Value) -> Value {
        type Word = std::mem::MaybeUninit<u64>;
        let p = p as *const Word;
        // SAFETY: a value has the size and alignment of two words. The reads
        // are volatile only to keep the compiler from joining them.
        unsafe { std::mem::transmute::<[Word; 2], Value>([p.read_volatile(), p.add(1).read_volatile()]) }
    }
    /// The same from a reference.
    #[inline(always)]
    pub(crate) fn read(&self) -> Value {
        // SAFETY: references are valid.
        unsafe { Value::load(self) }
    }
    /// Copies a value so that it can be stored in one piece: what copies it
    /// again soon will read it as one.
    #[inline(always)]
    pub(crate) fn solid(&self) -> Value {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: a value has the size and alignment of two words.
        unsafe {
            let p = self as *const Value as *const i64;
            std::mem::transmute(std::arch::x86_64::_mm_set_epi64x(p.add(1).read_volatile(), p.read_volatile()))
        }
        #[cfg(not(target_arch = "x86_64"))]
        *self
    }
    pub fn is_undefined(self) -> bool {
        matches!(self, Value::Undefined)
    }
    pub fn is_nullish(self) -> bool {
        matches!(self, Value::Undefined | Value::Null)
    }
    pub fn is_empty(self) -> bool {
        matches!(self, Value::Empty)
    }
    pub fn as_obj(self) -> Option<ObjId> {
        match self {
            Value::Obj(o) => Some(o),
            _ => None,
        }
    }
}
impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::Bool(b)
    }
}
impl From<f64> for Value {
    fn from(n: f64) -> Value {
        Value::Num(n)
    }
}
impl From<ObjId> for Value {
    fn from(o: ObjId) -> Value {
        Value::Obj(o)
    }
}
impl From<Option<ObjId>> for Value {
    fn from(o: Option<ObjId>) -> Value {
        o.map_or(Value::Null, Value::Obj)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PropKey {
    Str(Atom),
    Index(u32),
    Sym(SymId),
}
impl From<Atom> for PropKey {
    /// The atom must not be an array index.
    fn from(a: Atom) -> PropKey {
        PropKey::Str(a)
    }
}

/// Attributes of a property.
pub type Attrs = u8;
pub const W: Attrs = 1;
pub const E: Attrs = 2;
pub const C: Attrs = 4;
/// The value is an object of kind [`Kind::Accessor`].
pub const ACCESSOR: Attrs = 8;
pub const WEC: Attrs = W | E | C;
/// Attributes of built-in methods.
pub const WC: Attrs = W | C;

// ---- shapes -----------------------------------------------------------

#[derive(Default, Clone)]
struct Table {
    keys: Vec<(PropKey, Attrs)>,
    index: Option<FastMap<PropKey, u32>>,
}

const TOMB: PropKey = PropKey::Index(u32::MAX);

impl Table {
    fn find(&self, key: PropKey, len: usize) -> Option<usize> {
        if let Some(m) = &self.index {
            return m.get(&key).map(|&i| i as usize).filter(|&i| i < len);
        }
        self.keys[..len].iter().position(|k| k.0 == key)
    }
    fn push(&mut self, key: PropKey, attrs: Attrs) {
        self.keys.push((key, attrs));
        let n = self.keys.len();
        match &mut self.index {
            Some(m) => drop(m.insert(key, n as u32 - 1)),
            None if n > 8 => {
                let all = self.keys.iter().enumerate().filter(|(_, k)| k.0 != TOMB);
                self.index = Some(all.map(|(i, k)| (k.0, i as u32)).collect());
            }
            None => {}
        }
    }
}

/// The layout of objects: their prototype, and which slot holds which
/// property. Objects that are built the same way share their shapes.
pub struct Shape {
    pub proto: Option<ObjId>,
    /// Shared along a line of descent, where each shape uses the first `len`
    /// entries.
    table: Rc<RefCell<Table>>,
    pub len: u32,
    transitions: Next,
    /// Belongs to one object and changes with it.
    pub unique: bool,
    /// Whether all properties are enumerable data named by strings, once
    /// someone has asked.
    plain: Cell<Option<bool>>,
}

/// What `Object.freeze` and its relatives do to objects.
#[derive(Clone, Copy, PartialEq)]
pub enum Closing {
    Extensions,
    Seal,
    Freeze,
}

/// The shapes that one leads to, by the property that gets added.
#[derive(Default)]
struct Next {
    list: Vec<(PropKey, Attrs, ShapeId)>,
    /// The same, once there are many.
    index: Option<Box<FastMap<(PropKey, Attrs), ShapeId>>>,
}

impl Next {
    fn find(&self, key: PropKey, attrs: Attrs) -> Option<ShapeId> {
        match &self.index {
            Some(m) => m.get(&(key, attrs)).copied(),
            None => self.list.iter().find(|t| t.0 == key && t.1 == attrs).map(|t| t.2),
        }
    }
    fn push(&mut self, key: PropKey, attrs: Attrs, to: ShapeId) {
        self.list.push((key, attrs, to));
        match &mut self.index {
            Some(m) => drop(m.insert((key, attrs), to)),
            None if self.list.len() > 8 => self.index = Some(Box::new(self.list.iter().map(|t| ((t.0, t.1), t.2)).collect())),
            None => {}
        }
    }
}

/// Where a shape that several objects may have keeps a property.
#[derive(Clone, Copy)]
struct Found {
    shape: ShapeId,
    key: PropKey,
    /// `u32::MAX` if there is none.
    slot: u32,
    attrs: Attrs,
}
const FOUND: usize = 2048;

/// Shapes by number, without those that are gone.
#[derive(Default)]
struct ShapeList(Vec<Option<Box<Shape>>>);

impl std::ops::Index<usize> for ShapeList {
    type Output = Shape;
    #[inline]
    fn index(&self, i: usize) -> &Shape {
        self.0[i].as_ref().expect("shapes in use stay")
    }
}
impl std::ops::IndexMut<usize> for ShapeList {
    #[inline]
    fn index_mut(&mut self, i: usize) -> &mut Shape {
        self.0[i].as_mut().expect("shapes in use stay")
    }
}

#[derive(Default)]
pub struct Shapes {
    list: ShapeList,
    roots: FastMap<Option<ObjId>, ShapeId>,
    /// Those that were asked for last, until the next collection.
    near: Vec<(u32, ShapeId)>,
    /// The property that is being added has its name from the text of a
    /// script. There are only so many of those, so they always share shapes.
    pub(crate) named: bool,
    /// Shapes that objects got from all properties of another: the shapes of
    /// both, the epoch if it matters, and the result.
    joined: Vec<(ShapeId, ShapeId, u32, ShapeId)>,
    /// Shapes that are kept because something outside the heap has them.
    pub(crate) pinned: Vec<ShapeId>,
    /// The properties that were looked for last. Shared shapes never change,
    /// and their numbers aren't used again.
    found: Vec<Cell<Found>>,
}

const JOINED: usize = 512;
const NEAR: usize = 256;
fn joined_place(from: ShapeId, to: ShapeId) -> usize {
    (from.0.wrapping_mul(31) ^ to.0) as usize % JOINED
}

impl Shapes {
    /// Empties shapes that no object can get anymore. Their numbers aren't
    /// used again, as caches may still have them.
    fn sweep(&mut self, used: impl Iterator<Item = ShapeId>) {
        let mut live = vec![false; self.list.0.len()];
        let mut todo: Vec<ShapeId> = Vec::new();
        for s in used.chain(self.roots.values().copied()).chain(self.pinned.iter().copied()).chain([ShapeId(1)]) {
            if s.0 != 0 && live.get_mut(s.i()).is_some_and(|l| !std::mem::replace(l, true)) {
                todo.push(s);
            }
        }
        while let Some(s) = todo.pop() {
            for t in &self.list[s.i()].transitions.list {
                if !std::mem::replace(&mut live[t.2.i()], true) {
                    todo.push(t.2);
                }
            }
        }
        for (s, live) in self.list.0.iter_mut().zip(live) {
            if !live {
                *s = None;
            }
        }
        self.joined.clear();
    }

    /// Whether objects of this shape have only enumerable data named by
    /// strings, one in each slot.
    pub fn is_plain(&self, id: ShapeId) -> bool {
        let s = &self.list[id.i()];
        if let (false, Some(p)) = (s.unique, s.plain.get()) {
            return p;
        }
        let one = |k: &(PropKey, Attrs)| matches!(k.0, PropKey::Str(_)) && k.1 & (E | ACCESSOR) == E;
        let plain = s.table.borrow().keys[..s.len as usize].iter().all(one);
        s.plain.set(Some(plain));
        plain
    }
    pub fn any(&self, id: ShapeId, one: impl Fn(PropKey, Attrs) -> bool) -> bool {
        let s = &self.list[id.i()];
        let t = s.table.borrow();
        t.keys[..s.len as usize].iter().any(|&(k, attrs)| k != TOMB && one(k, attrs))
    }
    pub fn each(&self, id: ShapeId, mut one: impl FnMut(PropKey, Attrs)) {
        let s = &self.list[id.i()];
        let t = s.table.borrow();
        t.keys[..s.len as usize].iter().filter(|k| k.0 != TOMB).for_each(|&(k, attrs)| one(k, attrs));
    }
    /// The name of a property by its slot.
    pub fn key_at(&self, id: ShapeId, slot: usize) -> (PropKey, Attrs) {
        self.list[id.i()].table.borrow().keys[slot]
    }
    pub fn find_joined(&self, from: ShapeId, to: ShapeId, epoch: u32) -> Option<ShapeId> {
        self.joined.get(joined_place(from, to)).filter(|j| (j.0, j.1, j.2) == (from, to, epoch)).map(|j| j.3)
    }
    pub fn note_joined(&mut self, from: ShapeId, to: ShapeId, epoch: u32, new: ShapeId) {
        if self.joined.is_empty() {
            self.joined.resize(JOINED, (ShapeId(0), ShapeId(0), 0, ShapeId(0)));
        }
        self.joined[joined_place(from, to)] = (from, to, epoch, new);
    }

    /// The shape of an object that can't be extended anymore. Objects with the
    /// same shape get the same one.
    pub fn close(&mut self, id: ShapeId, how: Closing, is_private: impl Fn(PropKey) -> bool) -> ShapeId {
        let mark = (TOMB, how as Attrs);
        let s = &self.list[id.i()];
        if let Some(t) = s.transitions.find(mark.0, mark.1) {
            return t;
        }
        let mut table = copy_table(&s.table.borrow(), s.len);
        for (k, attrs) in table.keys.iter_mut().filter(|k| k.0 != TOMB && !is_private(k.0)) {
            let _ = k;
            match how {
                Closing::Extensions => {}
                Closing::Freeze if *attrs & ACCESSOR == 0 => *attrs &= !(W | C),
                _ => *attrs &= !C,
            }
        }
        let (proto, len, unique) = (s.proto, s.len, s.unique);
        let new = self.add(Shape { proto, table: Rc::new(RefCell::new(table)), len, transitions: Next::default(), unique, plain: Cell::default() });
        let old = &mut self.list[id.i()];
        if unique {
            // The old one is not needed any more.
            (old.table, old.len) = (Rc::default(), 0);
        } else {
            old.transitions.push(mark.0, mark.1, new);
        }
        new
    }
    pub fn get(&self, id: ShapeId) -> &Shape {
        &self.list[id.i()]
    }
    fn add(&mut self, s: Shape) -> ShapeId {
        if self.list.0.is_empty() {
            // Shape 0 marks unused caches.
            self.found = vec![Cell::new(Found { shape: ShapeId(0), key: TOMB, slot: 0, attrs: 0 }); FOUND];
            self.list.0.push(None);
        }
        self.list.0.push(Some(Box::new(s)));
        ShapeId(self.list.0.len() as u32 - 1)
    }

    /// The shape of empty objects with this prototype.
    pub fn root(&mut self, proto: Option<ObjId>) -> ShapeId {
        let Some(p) = proto else { return self.root_of(proto) };
        if let Some(&(q, s)) = self.near.get(p.i() % NEAR) {
            if q == p.0 {
                return s;
            }
        }
        let s = self.root_of(proto);
        self.near.resize(NEAR, (u32::MAX, ShapeId(0)));
        self.near[p.i() % NEAR] = (p.0, s);
        s
    }
    fn root_of(&mut self, proto: Option<ObjId>) -> ShapeId {
        if let Some(&s) = self.roots.get(&proto) {
            return s;
        }
        let s = self.add(Shape { proto, table: Rc::default(), len: 0, transitions: Next::default(), unique: false, plain: Cell::default() });
        self.roots.insert(proto, s);
        s
    }

    #[inline]
    pub fn find(&self, id: ShapeId, key: PropKey) -> Option<(usize, Attrs)> {
        let word = match key {
            PropKey::Str(a) => a.0,
            PropKey::Sym(s) => !s.0,
            PropKey::Index(i) => i,
        };
        let place = self.found.get((id.0.wrapping_mul(0x9e37_79b1) >> 16 ^ word) as usize % FOUND);
        if let Some(f) = place.map(Cell::get) {
            if f.shape == id && f.key == key {
                return if f.slot == u32::MAX { None } else { Some((f.slot as usize, f.attrs)) };
            }
        }
        let s = &self.list[id.i()];
        if s.len == 0 {
            return None;
        }
        let t = s.table.borrow();
        let r = t.find(key, s.len as usize).map(|i| (i, t.keys[i].1));
        if let (Some(c), false) = (place, s.unique) {
            let (slot, attrs) = r.map_or((u32::MAX, 0), |r| (r.0 as u32, r.1));
            c.set(Found { shape: id, key, slot, attrs });
        }
        r
    }

    /// The names of strings that enumerable properties without accessors have,
    /// with their slots. Nothing if some are of another kind.
    pub fn plain_keys(&self, id: ShapeId) -> Option<Vec<(PropKey, usize)>> {
        let s = &self.list[id.i()];
        let t = s.table.borrow();
        let mut out = Vec::with_capacity(s.len as usize);
        for (i, &(k, attrs)) in t.keys[..s.len as usize].iter().enumerate() {
            match k {
                TOMB => {}
                PropKey::Str(_) if attrs & ACCESSOR == 0 => {
                    if attrs & E != 0 {
                        out.push((k, i));
                    }
                }
                _ => return None,
            }
        }
        Some(out)
    }

    pub fn keys(&self, id: ShapeId) -> Vec<(PropKey, Attrs)> {
        let s = &self.list[id.i()];
        s.table.borrow().keys[..s.len as usize].iter().filter(|k| k.0 != TOMB).copied().collect()
    }

    /// The shape after adding a property, whose slot is the old length.
    pub fn with(&mut self, id: ShapeId, key: PropKey, attrs: Attrs) -> ShapeId {
        let s = &mut self.list[id.i()];
        if s.unique {
            s.table.borrow_mut().push(key, attrs);
            s.len += 1;
            return id;
        }
        if let Some(t) = s.transitions.find(key, attrs) {
            return t;
        }
        let shared = s.table.borrow().keys.len() == s.len as usize;
        let table = if shared { s.table.clone() } else { Rc::new(RefCell::new(copy_table(&s.table.borrow(), s.len))) };
        table.borrow_mut().push(key, attrs);
        let (proto, len) = (s.proto, s.len + 1);
        // Objects used as dictionaries should not leave a trail of shapes.
        // Many kinds of objects begin with an empty one, though.
        let most = if len < 4 { 2048 } else { 64 };
        if (s.transitions.list.len() > most && !self.named) || len > 512 {
            let table = Rc::new(RefCell::new(copy_table(&table.borrow(), len)));
            return self.add(Shape { proto, table, len, transitions: Next::default(), unique: true, plain: Cell::default() });
        }
        let new = self.add(Shape { proto, table, len, transitions: Next::default(), unique: false, plain: Cell::default() });
        self.list[id.i()].transitions.push(key, attrs, new);
        new
    }

    /// A new shape for one object alone, with the same properties.
    pub fn detach(&mut self, id: ShapeId, proto: Option<ObjId>) -> ShapeId {
        let s = &self.list[id.i()];
        let table = Rc::new(RefCell::new(copy_table(&s.table.borrow(), s.len)));
        let len = s.len;
        if s.unique {
            // The old one is not needed any more.
            let old = &mut self.list[id.i()];
            (old.table, old.len) = (Rc::default(), 0);
        }
        self.add(Shape { proto, table, len, transitions: Next::default(), unique: true, plain: Cell::default() })
    }

    pub fn set_attrs(&mut self, id: ShapeId, slot: usize, attrs: Attrs) {
        self.list[id.i()].table.borrow_mut().keys[slot].1 = attrs;
    }
    /// Forgets a property. If many slots are unused now, the result lists those
    /// that remain, renumbered in that order.
    pub fn remove(&mut self, id: ShapeId, key: PropKey, slot: usize) -> Option<Vec<usize>> {
        let s = &mut self.list[id.i()];
        let mut t = s.table.borrow_mut();
        t.keys[slot].0 = TOMB;
        if let Some(m) = &mut t.index {
            m.remove(&key);
        }
        let n = t.keys.len();
        if n < 16 || t.index.as_ref().map_or(n, |m| m.len()) * 2 > n {
            return None;
        }
        let keep: Vec<usize> = (0..n).filter(|&i| t.keys[i].0 != TOMB).collect();
        let mut new = Table::default();
        keep.iter().for_each(|&i| new.push(t.keys[i].0, t.keys[i].1));
        *t = new;
        s.len = keep.len() as u32;
        Some(keep)
    }
}

fn copy_table(t: &Table, len: u32) -> Table {
    let mut out = Table::default();
    for &(k, a) in &t.keys[..len as usize] {
        if k == TOMB {
            // Slots keep their numbers.
            out.keys.push((k, a));
        } else {
            out.push(k, a);
        }
    }
    out
}

// ---- objects ----------------------------------------------------------

/// The tag is a word of its own, for machine code.
#[repr(u64)]
pub enum Elems {
    /// Plain data properties. Holes are `Empty`.
    Dense(Vec<Value>),
    /// Like dense ones, but they can't be changed or removed.
    Frozen(Vec<Value>),
    Sparse(Box<BTreeMap<u32, (Value, Attrs)>>),
}

pub struct Object {
    pub shape: ShapeId,
    pub extensible: bool,
    /// Its flags are `LOCKED`, `KEPT` and `SEALED`.
    pub closed: u8,
    /// Has outlived a collection and not changed since. Whoever changes such
    /// an object has to `touch` it.
    pub(crate) old: bool,
    /// Some object has this one as its prototype.
    pub is_proto: bool,
    pub slots: Vec<Value>,
    pub elems: Elems,
    pub kind: Kind,
}

const _: () = assert!(size_of::<Object>() <= 104);
/// The prototype of an object stays, and it stays extensible.
pub const LOCKED: u8 = 1;
/// The prototype of an object never changes.
pub const KEPT: u8 = 4;
/// Classes cannot add private members to an object.
pub const SEALED: u8 = 2;

pub type Native = fn(&mut Vm, Value, &[Value]) -> Result<Value, Value>;
pub type Arith = extern "win64" fn(f64, f64) -> f64;

pub struct NativeFn {
    /// For functions that make a number out of numbers and touch nothing
    /// else: an `Arith`, and how many it takes. Machine code calls that.
    pub arith: usize,
    pub takes: u8,
    /// The address of a `Short` form of it, or 0.
    pub short: usize,
    pub realm: u32,
    pub f: Native,
    pub constructor: bool,
    /// How many arguments it insists on.
    pub required: u8,
    /// The interface it belongs to, for error messages.
    pub owner: &'static str,
    /// The class that `this` has to be of, or 0.
    pub guard: u32,
    /// Values the function carries, read with `Vm::captured`.
    pub data: Vec<Value>,
}

pub struct Field {
    pub key: Value,
    /// Function that computes the value.
    pub init: Option<ObjId>,
    /// 0 for a private method, 1 for a getter, 2 for a setter, 3 for a field.
    pub kind: u8,
}

pub struct Closure {
    /// The realm it was made in.
    pub realm: u32,
    pub func: Rc<Func>,
    pub unit: Rc<Unit>,
    pub code: Option<Rc<Code>>,
    pub env: EnvId,
    pub home: Option<ObjId>,
    /// What only classes have. Most functions are not, and there are many.
    pub class: Option<Box<ClassPart>>,
}
/// What the constructor of a class knows of it.
pub struct ClassPart {
    pub fields: Vec<Field>,
    /// Where the class is in the source.
    pub range: (u32, u32),
    /// A class constructor that was not written out.
    pub default_constructor: bool,
    /// The class has an `extends` clause.
    pub derived: bool,
}
impl Closure {
    /// Whether this is a class constructor that was not written out.
    pub fn is_default(&self) -> bool {
        self.class.as_ref().is_some_and(|c| c.default_constructor)
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum HashKey {
    Num(u64),
    /// A string of up to 15 narrow units, with its length at the end.
    Small([u64; 2]),
    Str(Str),
    Big(Rc<BigInt>),
    Other(u8, u32),
}

/// The entries of a `Map` or `Set` in insertion order.
#[derive(Default)]
pub struct MapData {
    pub entries: Vec<Option<(Value, Value)>>,
    /// Where the entries of keys are, by their hash: a part of the hash and one
    /// more than the position. Its length is a power of two.
    cells: Vec<(u32, u32)>,
    /// What strings and big numbers are compared by, as long as there are any.
    names: Vec<HashKey>,
    /// How many entries there are, and how many cells have been in use.
    count: usize,
    used: usize,
    /// Positions of running iterators, corrected when entries move.
    pub cursors: Vec<Weak<Cell<usize>>>,
}
/// The place of an entry that is gone.
const GONE: u32 = u32::MAX;

fn hash_of(k: &HashKey) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = crate::string::FastHasher::default();
    match k {
        HashKey::Num(n) => h.write_u64(*n),
        HashKey::Other(_, i) => h.write_u32(!*i),
        k => k.hash(&mut h),
    }
    h.finish()
}

impl MapData {
    pub fn cursor(&mut self) -> Rc<Cell<usize>> {
        self.cursors.retain(|c| c.strong_count() > 0);
        let c = Rc::new(Cell::new(0));
        self.cursors.push(Rc::downgrade(&c));
        c
    }
    pub fn len(&self) -> usize {
        self.count
    }
    pub fn has(&self, key: &HashKey) -> bool {
        self.find(key, hash_of(key)).is_some()
    }
    /// The cell and the entry of a key.
    #[inline]
    fn find(&self, key: &HashKey, hash: u64) -> Option<(usize, usize)> {
        if self.cells.is_empty() {
            return None;
        }
        let (mask, tag) = (self.cells.len() - 1, (hash >> 32) as u32);
        let mut c = hash as usize & mask;
        loop {
            let (t, i) = self.cells[c];
            if i == 0 {
                return None;
            }
            if t == tag && i != GONE {
                let i = i as usize - 1;
                let same = match (key, self.entries[i]) {
                    (_, None) => false,
                    (HashKey::Num(n), Some((Value::Num(m), _))) => *n == m.to_bits() || m.is_nan() && f64::from_bits(*n).is_nan(),
                    (HashKey::Num(_), _) => false,
                    (HashKey::Other(kind, n), Some((v, _))) => match v {
                        Value::Obj(o) => (*kind, *n) == (3, o.0),
                        Value::Sym(s) => (*kind, *n) == (2, s.0),
                        Value::Bool(b) => (*kind, *n) == (1, b as u32),
                        Value::Null => (*kind, *n) == (0, 1),
                        Value::Undefined | Value::Empty => (*kind, *n) == (0, 0),
                        _ => false,
                    },
                    (key, _) => self.names.get(i) == Some(key),
                };
                if same {
                    return Some((c, i));
                }
            }
            c = (c + 1) & mask;
        }
    }
    pub fn set(&mut self, key: HashKey, k: Value, v: Value) {
        let hash = hash_of(&key);
        let k = if let Value::Num(n) = k { Value::Num(n + 0.0) } else { k };
        if let Some((_, i)) = self.find(&key, hash) {
            if let Some(x) = &mut self.entries[i] {
                x.1 = v;
            }
            return;
        }
        if (self.used + 1) * 3 > self.cells.len() * 2 {
            self.widen();
        }
        self.settle(hash, self.entries.len());
        if matches!(key, HashKey::Num(_) | HashKey::Other(..)) {
            if !self.names.is_empty() {
                self.names.push(HashKey::Other(0, 0));
            }
        } else {
            self.names.resize(self.entries.len(), HashKey::Other(0, 0));
            self.names.push(key);
        }
        self.entries.push(Some((k, v)));
        self.count += 1;
        self.used += 1;
    }
    /// Notes the place of an entry in the first free cell.
    fn settle(&mut self, hash: u64, at: usize) {
        let mask = self.cells.len() - 1;
        let mut c = hash as usize & mask;
        while self.cells[c].1 != 0 {
            c = (c + 1) & mask;
        }
        self.cells[c] = ((hash >> 32) as u32, at as u32 + 1);
    }
    /// Makes cells for twice the entries, without those that are gone.
    fn widen(&mut self) {
        let n = ((self.count + 1) * 3).next_power_of_two().max(8);
        self.cells.clear();
        self.cells.resize(n, (0, 0));
        self.used = self.count;
        for i in 0..self.entries.len() {
            let Some((k, _)) = self.entries[i] else { continue };
            let key = match k {
                Value::Num(n) => HashKey::Num(n.to_bits()),
                Value::Str(_) | Value::Big(_) => self.names[i].clone(),
                Value::Obj(o) => HashKey::Other(3, o.0),
                Value::Sym(s) => HashKey::Other(2, s.0),
                Value::Bool(b) => HashKey::Other(1, b as u32),
                Value::Null => HashKey::Other(0, 1),
                Value::Undefined | Value::Empty => HashKey::Other(0, 0),
            };
            // All of these are one key.
            let key = if matches!(k, Value::Num(n) if n.is_nan()) { HashKey::Num(f64::NAN.to_bits()) } else { key };
            self.settle(hash_of(&key), i);
        }
    }
    pub fn get(&self, key: &HashKey) -> Option<Value> {
        let (_, i) = self.find(key, hash_of(key))?;
        self.entries[i].map(|e| e.1)
    }
    pub fn delete(&mut self, key: &HashKey) -> bool {
        let Some((c, i)) = self.find(key, hash_of(key)) else { return false };
        self.cells[c].1 = GONE;
        self.entries[i] = None;
        if let Some(n) = self.names.get_mut(i) {
            *n = HashKey::Other(0, 0);
        }
        self.count -= 1;
        if self.entries.len() > 32 && self.count * 2 < self.entries.len() {
            self.compact();
        }
        true
    }
    pub fn clear(&mut self) {
        self.entries.clear();
        self.cells.clear();
        self.names.clear();
        (self.count, self.used) = (0, 0);
        self.cursors.iter().filter_map(Weak::upgrade).for_each(|c| c.set(0));
    }
    fn compact(&mut self) {
        let mut moved = Vec::with_capacity(self.entries.len() + 1);
        let mut n = 0;
        for e in &self.entries {
            moved.push(n);
            n += e.is_some() as usize;
        }
        moved.push(n);
        for c in self.cursors.iter().filter_map(Weak::upgrade) {
            c.set(moved[c.get().min(moved.len() - 1)]);
        }
        if !self.names.is_empty() {
            let mut i = 0;
            let entries = &self.entries;
            self.names.retain(|_| {
                i += 1;
                entries[i - 1].is_some()
            });
        }
        self.entries.retain(Option::is_some);
        self.widen();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PromiseState {
    Pending,
    Fulfilled,
    Rejected,
}

/// What happens when a promise settles.
#[derive(Clone, Copy)]
pub enum Reaction {
    /// Handlers and the promise (with its functions) they settle.
    Then { fulfilled: Value, rejected: Value, promise: Value, resolve: Value, reject: Value },
    /// Continues an async function.
    Await(ObjId),
    /// Settles a promise of our own kind the same way.
    Forward(ObjId),
}

pub struct Promise {
    pub state: PromiseState,
    pub value: Value,
    pub reactions: Vec<Reaction>,
    pub handled: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GenState {
    Start,
    Suspended,
    Running,
    Done,
    /// An async generator waiting for the value of a final `return`.
    Finishing,
}

/// A paused function: a generator or the rest of an async function.
pub struct Coroutine {
    pub state: GenState,
    pub code: Option<Rc<Code>>,
    pub pc: usize,
    /// Callee, `this`, arguments and all other registers.
    pub regs: Vec<Value>,
    pub env: EnvId,
    pub func: ObjId,
    pub new_target: Value,
    pub tries: Vec<TryEntry>,
    /// Register that receives what the function is resumed with.
    pub dst: u16,
    /// Settled by the return value of an async function.
    pub promise: Option<ObjId>,
    /// Unanswered calls of an async generator: how to resume, value, promise.
    pub queue: VecDeque<(Resume, Value, ObjId)>,
    pub is_async_generator: bool,
    pub wait: Wait,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Resume {
    Next = 0,
    Throw = 1,
    Return = 2,
}

#[derive(Clone, Copy, Debug)]
pub struct TryEntry {
    pub to: u32,
    pub d: u16,
    pub env: EnvId,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ElemType {
    I8,
    U8,
    U8Clamped,
    I16,
    U16,
    I32,
    U32,
    F16,
    F32,
    F64,
    I64,
    U64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IterKind {
    Keys,
    Values,
    Entries,
}

pub struct Buffer {
    /// `None` once detached.
    pub data: Option<Vec<u8>>,
    pub max: Option<usize>,
    pub shared: bool,
    /// Never changes and cannot be detached.
    pub fixed: bool,
    /// Belongs to a memory of WebAssembly, so nothing else may detach it.
    pub pinned: bool,
    /// Where `data` really is if other threads may use it too.
    pub block: Option<Arc<Block>>,
    /// The same again, for buffers that others can make longer meanwhile.
    pub(crate) growing: UnsafeCell<Vec<u8>>,
}
impl Buffer {
    pub fn new(data: Vec<u8>, max: Option<usize>) -> Buffer {
        Buffer { data: Some(data), max, shared: false, fixed: false, pinned: false, block: None, growing: UnsafeCell::default() }
    }
    /// The first `len` bytes of shared memory, or with `max` all it has.
    pub fn shared(block: Arc<Block>, len: usize, max: Option<usize>) -> Buffer {
        let growing = UnsafeCell::new(if max.is_some() { block.view(len) } else { Vec::new() });
        Buffer { data: Some(block.view(len)), max, shared: true, fixed: false, pinned: false, block: Some(block), growing }
    }
    /// The bytes, unless detached.
    #[inline]
    pub fn bytes(&self) -> Option<&Vec<u8>> {
        if let (Some(b), Some(_)) = (&self.block, self.max) {
            // SAFETY: only this thread uses the vector, whose length is just
            // brought up to date; it never moves or gets shorter.
            return Some(unsafe {
                let v = self.growing.get();
                (*v).set_len(b.len());
                &*v
            });
        }
        self.data.as_ref()
    }
    #[inline]
    pub fn bytes_mut(&mut self) -> Option<&mut Vec<u8>> {
        if let (Some(b), Some(_), Some(v)) = (&self.block, self.max, &mut self.data) {
            // SAFETY: the block has that many bytes, and they were zeroed.
            unsafe { v.set_len(b.len()) };
        }
        self.data.as_mut()
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        if self.block.is_some() {
            // The memory belongs to the block.
            std::mem::forget(self.data.take());
            std::mem::forget(std::mem::take(self.growing.get_mut()));
        }
    }
}

pub struct TypedArray {
    pub ty: ElemType,
    pub buffer: ObjId,
    pub offset: usize,
    /// `None` follows the length of a resizable buffer.
    pub len: Option<usize>,
}

pub struct ModuleNs {
    /// Reading a property runs the module first.
    pub deferred: bool,
    pub module: u32,
    /// Exported names in order.
    pub exports: Vec<(PropKey, Export)>,
}

/// What an exported name stands for.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Export {
    /// A variable of a module.
    Var(u32, Atom),
    Namespace(u32),
}

/// Why a coroutine is not running, which decides how it is resumed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wait {
    /// Its body has not begun.
    Start,
    Await,
    Yield,
    /// Inside `yield*`, which handles all ways to resume.
    Raw,
}

/// Where an iterator helper such as `map` or `take` stands.
pub struct Helper {
    pub kind: u8,
    pub iter: Value,
    pub next: Value,
    pub func: Value,
    pub count: f64,
    pub inner: Option<(Value, Value)>,
    pub state: GenState,
}

/// What the embedder keeps in an object.
pub trait HostData: std::any::Any {
    /// Calls `f` with each value the object keeps alive.
    fn trace(&self, _f: &mut dyn FnMut(Value)) {}
    /// Calls `f` with the number of each thing of the embedder that it needs
    /// (see [`Kin`]).
    fn needs(&self, _f: &mut dyn FnMut(u32)) {}
}

/// Objects that stand for things of the embedder which belong together, such
/// as the nodes of a tree: as long as one of them is in use, all have to stay.
#[derive(Default)]
pub struct Kin {
    pub groups: Vec<KinGroup>,
    /// The group of each thing, by number, or `u32::MAX`.
    pub group_of: Vec<u32>,
}
#[derive(Default)]
pub struct KinGroup {
    pub members: Vec<ObjId>,
    /// Groups that stay along with this one.
    pub leads: Vec<u32>,
    pub kept: bool,
}

/// An object of the embedder: a type, and an identity or data that only the
/// embedder understands.
#[derive(Clone, Default)]
pub struct HostObject {
    pub class: u32,
    pub id: u64,
    pub data: Option<Rc<dyn HostData>>,
}

impl HostObject {
    /// The data, if it is of this type.
    pub fn get<T: HostData>(&self) -> Option<Rc<T>> {
        let any: Rc<dyn std::any::Any> = self.data.clone()?;
        any.downcast().ok()
    }
}

/// Where an error was created.
pub struct Trace {
    /// The first line of `stack`.
    pub header: Str,
    /// Functions with their names and source positions, innermost first.
    pub frames: Vec<(Rc<Code>, u32, Str)>,
}

/// The tags of the kinds that machine code looks at.
pub const ORDINARY_KIND: i32 = 0;
pub const ARRAY_KIND: i32 = 1;
pub const TYPED_KIND: i32 = 2;
pub const CLOSURE_KIND: i32 = 3;
pub const NATIVE_KIND: i32 = 4;

/// The tag comes first, and the length of an array right after it.
#[repr(u32)]
/// What is large is boxed, so that all objects stay small.
pub enum Kind {
    Ordinary,
    Array { len: u32, fixed: bool },
    TypedArray(Box<TypedArray>),
    Closure(Box<Closure>),
    Native(Box<NativeFn>),
    Bound { target: ObjId, this: Value, args: Box<Vec<Value>> },
    Error(Option<Rc<Trace>>),
    Boolean(bool),
    Number(f64),
    String(StrId),
    Symbol(SymId),
    BigInt(BigId),
    Date(f64),
    RegExp { source: StrId, flags: StrId, regex: Rc<Regex> },
    Map(Box<MapData>),
    Set(Box<MapData>),
    WeakMap(FastMap<u32, Value>),
    WeakSet(FastMap<u32, Value>),
    WeakRef(Option<Value>),
    FinalizationRegistry { callback: Value, cells: Box<Vec<(Value, Value, Value)>> },
    /// Position over a map: `None` once finished.
    MapIter { map: Option<ObjId>, cursor: Rc<Cell<usize>>, kind: IterKind, is_set: bool },
    ArrayIter { target: Option<ObjId>, next: usize, kind: IterKind },
    StringIter { s: StrId, next: usize },
    RegExpIter { regex: ObjId, s: StrId, global: bool, unicode: bool, done: bool },
    Helper(Box<Helper>),
    /// An iterator made by `Iterator.from` around a foreign one.
    WrapIter { iter: Value, next: Value },
    /// A sync iterator used in an async loop.
    AsyncFromSync { iter: Value, next: Value },
    ForIn { object: Option<ObjId>, keys: Box<Vec<PropKey>>, next: usize, seen: Box<(FastMap<PropKey, ()>, Option<ShapeId>)> },
    Promise(Box<Promise>),
    Proxy { target: Option<ObjId>, handler: Option<ObjId>, callable: bool, constructor: bool },
    Coroutine(Box<Coroutine>),
    Buffer(Box<Buffer>),
    DataView(Box<TypedArray>),
    /// `arguments`, with the environment slots its elements are linked to.
    Arguments { env: EnvId, mapped: Vec<Option<u16>> },
    Module(Box<ModuleNs>),
    Accessor { get: Value, set: Value },
    /// Refers to a variable of another module.
    Import { env: EnvId, slot: u16 },
    /// Made by `JSON.rawJSON`.
    RawJson,
    Intl(Box<IntlObject>),
    Temporal(Box<Temporal>),
    /// Resources of a block or of a `DisposableStack`.
    Disposer(Box<Disposer>),
    /// An object of the embedder with properties like any other.
    Platform(HostObject),
    /// An object of the embedder whose properties its hooks can provide.
    Host(HostObject),
    /// Something of WebAssembly.
    Wasm(Box<crate::wasm::Entity>),
    /// `document.all` in all its glory: falsy and `undefined` to `typeof`.
    Free,
}

/// How many characters fit into the place of a string itself.
const SHORT: usize = 15;

enum StrData {
    Flat(Str),
    /// A few Latin-1 characters, which take no memory of their own until
    /// somebody asks for them as a `Str`.
    Short(u8, [u8; SHORT]),
    /// A concatenation that nobody has looked at yet.
    Rope(StrId, StrId, u32),
    Free,
}

pub struct StrCell {
    data: StrData,
    /// How long it is, for machine code.
    pub(crate) len: u32,
    atom: Option<Atom>,
}

pub struct Symbol {
    pub description: Option<Str>,
    /// The key of a symbol made by `Symbol.for`.
    pub registered: bool,
    pub private: bool,
}

pub struct Env {
    pub parent: EnvId,
    /// As for objects.
    pub(crate) old: bool,
    pub vars: Vec<Value>,
}

#[derive(Default)]
/// What a realm that is no longer in use keeps alive, if something else still
/// refers to it.
pub struct Retired {
    pub realm: u32,
    /// Objects that need the whole realm.
    pub probes: Vec<ObjId>,
    pub roots: Vec<Value>,
    pub envs: Vec<EnvId>,
}

/// Places for new things, the last first. Those given out since the last
/// collection stay behind the others until the next one.
#[derive(Default)]
struct Places {
    ids: Vec<u32>,
    left: usize,
    /// How long the list itself was after the last collection.
    end: usize,
}

/// Has the processor fetch what is at a place while other things are done.
#[inline(always)]
fn fetch<T>(p: *const T) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: this reads nothing, wherever it points to.
    unsafe {
        use std::arch::x86_64::{_mm_prefetch, _MM_HINT_T0};
        _mm_prefetch::<_MM_HINT_T0>(p.cast());
        _mm_prefetch::<_MM_HINT_T0>(p.cast::<i8>().wrapping_add(size_of::<T>() - 1));
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = p;
}
/// Leaves those numbers in the list that `keep` says so of. It looks at the
/// places they stand for, which are at `from`.
fn sift<T>(ids: &mut Vec<u32>, from: *const T, mut keep: impl FnMut(u32) -> bool) {
    let mut to = 0;
    for i in 0..ids.len() {
        if let Some(&soon) = ids.get(i + 8) {
            fetch(from.wrapping_add(soon as usize));
        }
        let id = ids[i];
        if keep(id) {
            ids[to] = id;
            to += 1;
        }
    }
    ids.truncate(to);
}

impl Places {
    /// What will be given out soon.
    #[inline(always)]
    fn soon(&self) -> Option<u32> {
        self.ids.get(self.left.wrapping_sub(10)).copied()
    }
    #[inline(always)]
    fn pop(&mut self) -> Option<u32> {
        self.left = self.left.checked_sub(1)?;
        Some(self.ids[self.left])
    }
    /// Everything made since the last collection, in a list with `len` places.
    fn young(&mut self, len: usize) -> Vec<u32> {
        let mut out: Vec<u32> = (self.end as u32..len as u32).rev().collect();
        out.extend(self.ids.drain(self.left..));
        self.end = len;
        out
    }
    /// Gives places back, of which the last is used first.
    fn free(&mut self, ids: impl Iterator<Item = u32>) {
        self.ids.extend(ids);
        self.left = self.ids.len();
    }
}

/// What a collection has found. In between it tells what is old.
#[derive(Default, Clone)]
struct Marks {
    /// Realms that functions belong to, by number. Empty if no one asks.
    realms: Vec<bool>,
    objs: Vec<bool>,
    strs: Vec<bool>,
    envs: Vec<bool>,
    bigs: Vec<bool>,
    /// The object that is being looked at, and which one led to each.
    /// Only for finding mistakes.
    now: u32,
    from: Vec<u32>,
    /// Weak collections and references that were looked at.
    weak: Vec<ObjId>,
    /// Objects that can change without notice.
    restless: Vec<ObjId>,
    /// Strings that were found and may consist of others.
    strings: Vec<StrId>,
    /// What objects of the embedder need. Only noted if there are `kin`.
    needs: Option<Vec<u32>>,
}

pub struct Heap {
    /// Set for a collection of everything that is to find out which are in
    /// use. The embedder must not give their members as roots.
    pub kin: Option<Kin>,
    pub objs: Roomy<Object>,
    free_objs: Places,
    pub(crate) strs: Roomy<StrCell>,
    free_strs: Places,
    pub envs: Roomy<Env>,
    free_envs: Places,
    pub syms: Vec<Symbol>,
    bigs: Vec<Option<Rc<BigInt>>>,
    free_bigs: Places,
    /// How much is allocated between two collections.
    nursery: usize,
    /// The memory of functions that are gone, for the next ones.
    spare: Vec<Box<MaybeUninit<Closure>>>,
    pub shapes: Shapes,
    pub atoms: Atoms,
    /// Strings of atoms, made when first needed.
    atom_strs: Vec<Option<StrId>>,
    /// Strings of one character.
    chars: Vec<StrId>,
    /// Values that native code is working with.
    pub temps: Vec<Value>,
    /// Changes whenever a prototype gains or loses a property.
    pub epoch: u32,
    /// Where properties were found last, by shape and name, for places in
    /// programs that see many shapes or names.
    pub(crate) places: Box<[(u32, crate::code::Cache); 2048]>,
    /// Rough number of bytes allocated since the last collection.
    pub allocated: usize,
    pub threshold: usize,
    marks: Marks,
    /// Old objects and environments that have changed since.
    touched: Vec<ObjId>,
    touched_envs: Vec<EnvId>,
    /// Bytes in use after the last full collection, that have become old
    /// since, and that were allocated since.
    settled: usize,
    grown: usize,
    passed: usize,
    /// The next collection looks at everything.
    full: bool,
    /// Whether the collector notes how it came to each object.
    watched: bool,
}

impl Heap {
    /// What takes how much memory, for those who look into that.
    pub fn stats(&self) -> String {
        let live: Vec<&Object> = self.objs.iter().filter(|o| !matches!(o.kind, Kind::Free)).collect();
        let slots: usize = live.iter().map(|o| o.slots.capacity()).sum();
        let count = |f: &dyn Fn(&Kind) -> bool| live.iter().filter(|o| f(&o.kind)).count();
        let shapes: Vec<&Shape> = self.shapes.list.0.iter().flatten().map(|s| &**s).collect();
        let mut tables: FastMap<usize, (usize, usize)> = Default::default();
        for s in &shapes {
            let t = s.table.borrow();
            tables.insert(Rc::as_ptr(&s.table) as *const u8 as usize, (t.keys.capacity(), t.index.as_ref().map_or(0, |i| i.capacity())));
        }
        let vars: usize = self.envs.iter().map(|e| e.vars.capacity()).sum();
        let mb = |n: usize| n as f64 / 1048576.0;
        let mut names: FastMap<String, usize> = Default::default();
        for o in &live {
            let name = match &o.kind {
                Kind::Ordinary => format!("ordinary of {} slots", o.slots.len().min(12)),
                Kind::Array { .. } => "array".into(),
                k => format!("kind {}", unsafe { *(k as *const Kind as *const u8) }),
            };
            *names.entry(name).or_default() += 1;
        }
        eprintln!("{names:?}");
        format!(
            "objects {} live {} of {} bytes = {:.1} MB; slots {:.1} MB; closures {} ({:.1} MB) natives {} ({:.1} MB) accessors {} ordinary {}; shapes {} ({:.1} MB, transitions {:.1} MB) unique {} tables {} ({:.1} MB); envs {} vars {:.1} MB; strings {} atoms {}",
            self.objs.capacity(), live.len(), size_of::<Object>(), mb(self.objs.capacity() * size_of::<Object>()), mb(slots * 16),
            count(&|k| matches!(k, Kind::Closure(_))), mb(count(&|k| matches!(k, Kind::Closure(_))) * size_of::<Closure>()),
            count(&|k| matches!(k, Kind::Native(_))), mb(count(&|k| matches!(k, Kind::Native(_))) * size_of::<NativeFn>()),
            count(&|k| matches!(k, Kind::Accessor { .. })), count(&|k| matches!(k, Kind::Ordinary)),
            shapes.len(), mb(shapes.len() * size_of::<Shape>()), mb(shapes.iter().map(|s| s.transitions.list.capacity() * 16).sum()), shapes.iter().filter(|s| s.unique).count(),
            tables.len(), mb(tables.values().map(|t| t.0 * 12 + t.1 * 18).sum()), self.envs.len(), mb(vars * 16), self.strs.len(), self.atom_strs.len(),
        )
    }
}

impl Default for Heap {
    fn default() -> Self {
        let mut h = Heap {
            kin: None,
            objs: Roomy::default(),
            free_objs: Places::default(),
            strs: Roomy::default(),
            free_strs: Places::default(),
            envs: Roomy::default(),
            free_envs: Places::default(),
            syms: Vec::new(),
            bigs: Vec::new(),
            free_bigs: Places::default(),
            nursery: NURSERY,
            spare: Vec::new(),
            shapes: Shapes::default(),
            atoms: Atoms::default(),
            atom_strs: Vec::new(),
            chars: Vec::new(),
            temps: Vec::new(),
            epoch: 1,
            places: Box::new([(0, Default::default()); 2048]),
            watched: ["RUSTIUM_STRESS", "RUSTIUM_WATCH"].iter().any(|n| std::env::var_os(n).is_some()),
            allocated: 0,
            threshold: 24 << 20,
            marks: Marks::default(),
            touched: Vec::new(),
            touched_envs: Vec::new(),
            settled: 0,
            grown: 0,
            passed: 0,
            full: false,
        };
        h.chars = (0..=255u8).map(|c| h.new_str(Str::Narrow(Rc::from([c])))).collect();
        h
    }
}

impl std::ops::Index<ObjId> for Heap {
    type Output = Object;
    #[inline(always)]
    fn index(&self, id: ObjId) -> &Object {
        &self.objs[id.i()]
    }
}
impl std::ops::IndexMut<ObjId> for Heap {
    #[inline(always)]
    fn index_mut(&mut self, id: ObjId) -> &mut Object {
        self.touch(id)
    }
}

impl Heap {
    /// Gives access to an object that is about to change.
    #[inline(always)]
    pub fn touch(&mut self, id: ObjId) -> &mut Object {
        if self.objs[id.i()].old {
            self.note(id);
        }
        &mut self.objs[id.i()]
    }
    #[cold]
    fn note(&mut self, id: ObjId) {
        self.objs[id.i()].old = false;
        self.touched.push(id);
    }
    /// Gives access to an environment that is about to change.
    #[inline(always)]
    pub fn touch_env(&mut self, id: EnvId) -> &mut Env {
        let e = &mut self.envs[id.i()];
        if e.old {
            e.old = false;
            self.touched_envs.push(id);
        }
        e
    }

    // ---- allocation ---------------------------------------------------

    pub fn new_function(&mut self, shape: ShapeId, c: Closure) -> ObjId {
        let c = match self.spare.pop() {
            Some(room) => Box::write(room, c),
            None => Box::new(c),
        };
        self.new_obj(shape, Kind::Closure(c))
    }
    pub fn new_obj(&mut self, shape: ShapeId, kind: Kind) -> ObjId {
        self.allocated += 160;
        let id = match self.free_objs.pop() {
            Some(i) => {
                if let Some(i) = self.free_objs.soon() {
                    fetch(self.objs.as_ptr().wrapping_add(i as usize));
                }
                // The other fields were reset when it was freed.
                let o = &mut self.objs[i as usize];
                (o.shape, o.kind) = (shape, kind);
                ObjId(i)
            }
            None => {
                self.objs.push(Object {
                    shape,
                    extensible: true,
                    closed: 0,
                    old: false,
                    is_proto: false,
                    slots: Vec::new(),
                    elems: Elems::Dense(Vec::new()),
                    kind,
                });
                ObjId(self.objs.len() as u32 - 1)
            }
        };
        self.temps.push(Value::Obj(id));
        id
    }

    fn new_cell(&mut self, data: StrData) -> StrId {
        let len = match &data {
            StrData::Flat(s) => s.len() as u32,
            StrData::Short(n, _) => *n as u32,
            StrData::Rope(_, _, n) => *n,
            StrData::Free => 0,
        };
        let c = StrCell { data, len, atom: None };
        let id = match self.free_strs.pop() {
            Some(i) => {
                if let Some(i) = self.free_strs.soon() {
                    fetch(self.strs.as_ptr().wrapping_add(i as usize));
                }
                self.strs[i as usize] = c;
                StrId(i)
            }
            None => {
                self.strs.push(c);
                StrId(self.strs.len() as u32 - 1)
            }
        };
        self.temps.push(Value::Str(id));
        id
    }

    pub fn new_str(&mut self, s: Str) -> StrId {
        if s.len() == 1 && s.at(0) < 256 && self.chars.len() == 256 {
            return self.chars[s.at(0) as usize];
        }
        self.allocated += 48 + s.len() * if matches!(s, Str::Wide(_)) { 2 } else { 1 };
        self.new_cell(StrData::Flat(s))
    }

    /// The string of some Latin-1 characters.
    pub fn new_narrow(&mut self, s: &[u8]) -> StrId {
        if let (&[c], 256) = (s, self.chars.len()) {
            return self.chars[c as usize];
        }
        if s.len() == 1 || s.len() > SHORT {
            return self.new_str(Str::Narrow(Rc::from(s)));
        }
        let mut all = [0; SHORT];
        all[..s.len()].copy_from_slice(s);
        self.allocated += 48;
        self.new_cell(StrData::Short(s.len() as u8, all))
    }
    /// The characters of a string that is flat and only has Latin-1 ones.
    #[inline]
    pub fn narrow(&self, id: StrId) -> Option<&[u8]> {
        match &self.strs[id.i()].data {
            StrData::Short(n, s) => s.get(..*n as usize),
            StrData::Flat(Str::Narrow(s)) => Some(s),
            _ => None,
        }
    }

    pub fn new_env(&mut self, parent: EnvId, vars: Vec<Value>) -> EnvId {
        self.allocated += 48 + vars.len() * 16;
        let e = Env { parent, old: false, vars };
        match self.free_envs.pop() {
            Some(i) => {
                self.envs[i as usize] = e;
                EnvId(i)
            }
            None => {
                self.envs.push(e);
                EnvId(self.envs.len() as u32 - 1)
            }
        }
    }

    /// Another environment with the same variables.
    pub fn copy_env(&mut self, env: EnvId) -> EnvId {
        let e = &self.envs[env.i()];
        let (parent, n) = (e.parent, e.vars.len());
        let new = self.blank_env(parent, n, 0);
        for i in 0..n {
            self.envs[new.i()].vars[i] = self.envs[env.i()].vars[i];
        }
        new
    }

    /// An environment with the first `undef` of `n` variables undefined and
    /// the others not initialised.
    pub fn blank_env(&mut self, parent: EnvId, n: usize, undef: usize) -> EnvId {
        let Some(i) = self.free_envs.pop() else {
            let mut vars = vec![Value::Empty; n];
            vars[..undef].fill(Value::Undefined);
            return self.new_env(parent, vars);
        };
        self.allocated += 48 + n * 16;
        let e = &mut self.envs[i as usize];
        e.parent = parent;
        e.vars.clear();
        e.vars.resize(undef, Value::Undefined);
        e.vars.resize(n, Value::Empty);
        EnvId(i)
    }

    pub fn new_big(&mut self, b: Rc<BigInt>) -> Value {
        self.allocated += 48 + b.bits() / 8;
        let id = match self.free_bigs.pop() {
            Some(i) => {
                self.bigs[i as usize] = Some(b);
                i
            }
            None => {
                self.bigs.push(Some(b));
                self.bigs.len() as u32 - 1
            }
        };
        self.temps.push(Value::Big(BigId(id)));
        Value::Big(BigId(id))
    }
    pub fn big(&self, id: BigId) -> Rc<BigInt> {
        self.bigs[id.i()].clone().unwrap_or_default()
    }

    pub fn new_symbol(&mut self, description: Option<Str>, private: bool) -> SymId {
        self.syms.push(Symbol { description, registered: false, private });
        SymId(self.syms.len() as u32 - 1)
    }

    // ---- strings ------------------------------------------------------

    pub fn str_len(&self, id: StrId) -> usize {
        self.strs[id.i()].len as usize
    }

    /// The contents of a string, flattening it if needed.
    pub fn str(&mut self, id: StrId) -> Str {
        if let StrData::Flat(s) = &self.strs[id.i()].data {
            return s.clone();
        }
        if let StrData::Short(n, s) = &self.strs[id.i()].data {
            let s = Str::Narrow(Rc::from(&s[..*n as usize]));
            self.strs[id.i()].data = StrData::Flat(s.clone());
            return s;
        }
        let mut buf = StrBuf::new();
        let mut todo = vec![id];
        while let Some(i) = todo.pop() {
            match &self.strs[i.i()].data {
                StrData::Flat(s) => buf.push_js(s),
                StrData::Short(n, s) => buf.push_narrow(&s[..*n as usize]),
                StrData::Rope(a, b, _) => todo.extend([*b, *a]),
                StrData::Free => {}
            }
        }
        let s = buf.finish();
        self.allocated += s.len();
        self.strs[id.i()].data = StrData::Flat(s.clone());
        s
    }

    /// The code unit at `i` of a string.
    #[inline]
    pub fn unit_at(&mut self, id: StrId, i: usize) -> Option<u16> {
        match &self.strs[id.i()].data {
            StrData::Flat(s) => return (i < s.len()).then(|| s.at(i)),
            StrData::Short(n, s) => return (i < *n as usize).then(|| s[i] as u16),
            _ => {}
        }
        let s = self.str(id);
        (i < s.len()).then(|| s.at(i))
    }
    /// The string of one code unit.
    pub fn unit_str(&mut self, u: u16) -> StrId {
        match self.chars.get(u as usize) {
            Some(&s) => s,
            None => self.new_str(Str::from_units(&[u])),
        }
    }

    pub fn concat(&mut self, a: StrId, b: StrId) -> Option<StrId> {
        let (n, m) = (self.str_len(a), self.str_len(b));
        if n == 0 {
            return Some(b);
        }
        if m == 0 {
            return Some(a);
        }
        if n + m > MAX_STRING {
            return None;
        }
        if n + m < 24 {
            if let (Some(x), Some(y)) = (self.narrow(a), self.narrow(b)) {
                let mut all = [0u8; 24];
                all[..n].copy_from_slice(x);
                all[n..n + m].copy_from_slice(y);
                return Some(self.new_narrow(&all[..n + m]));
            }
            let (x, y) = (self.str(a), self.str(b));
            let mut buf = StrBuf::new();
            buf.push_js(&x);
            buf.push_js(&y);
            return Some(self.new_str(buf.finish()));
        }
        self.allocated += 48;
        Some(self.new_cell(StrData::Rope(a, b, (n + m) as u32)))
    }

    /// The string of an atom, which is never collected.
    pub fn atom_str(&mut self, a: Atom) -> StrId {
        let i = a.0 as usize;
        if i >= self.atom_strs.len() {
            self.atom_strs.resize(self.atoms.len(), None);
        }
        if let Some(s) = self.atom_strs[i] {
            return s;
        }
        let s = self.atoms.get(a).clone();
        let id = self.new_str(s);
        self.strs[id.i()].atom = Some(a);
        self.atom_strs[i] = Some(id);
        id
    }

    pub fn str_atom(&mut self, id: StrId) -> Atom {
        if let Some(a) = self.strs[id.i()].atom {
            return a;
        }
        let a = match &self.strs[id.i()].data {
            StrData::Short(n, s) => self.atoms.add_narrow(&s[..*n as usize]),
            _ => {
                let s = self.str(id);
                self.atoms.add(s)
            }
        };
        self.strs[id.i()].atom = Some(a);
        a
    }

    /// The property key for a string.
    pub fn str_key(&mut self, id: StrId) -> PropKey {
        if let Some(s) = self.narrow(id) {
            return match crate::string::array_index(s) {
                Some(i) => PropKey::Index(i),
                None => PropKey::Str(self.str_atom(id)),
            };
        }
        let s = self.str(id);
        match s.array_index() {
            Some(i) => PropKey::Index(i),
            None => PropKey::Str(self.str_atom(id)),
        }
    }

    /// The property key for a name given in Rust.
    pub fn key(&mut self, s: &str) -> PropKey {
        let s: Str = s.into();
        match s.array_index() {
            Some(i) => PropKey::Index(i),
            None => PropKey::Str(self.atoms.add(s)),
        }
    }

    // ---- collection ---------------------------------------------------

    /// Has the garbage collected at the next moment when that is safe.
    pub fn ask_for_collection(&mut self) {
        self.allocated = self.allocated.max(self.threshold + 1);
        self.full = true;
    }
    /// Has everything looked at if enough has been made since the last time.
    pub fn rest(&mut self) -> bool {
        let due = self.grown + self.allocated > (self.settled / 4).max(4 << 20);
        if due {
            self.ask_for_collection();
        }
        due
    }
    /// The same if there is about half as much again as after the last time.
    pub fn ask_if_grown(&mut self) {
        if self.grown + self.allocated > self.settled.max(48 << 20) / 2 {
            self.ask_for_collection();
        }
    }
    pub fn wants_collection(&self) -> bool {
        self.allocated > self.threshold
    }
    /// Whether the next collection has to look at everything, rather than at
    /// what is new. Most things are of no use soon after they were made, and
    /// what has lasted for a while tends to last.
    pub(crate) fn wants_all(&self) -> bool {
        let room = self.settled.clamp(48 << 20, 256 << 20);
        self.full || self.grown > room || self.passed + self.allocated > room * 16
    }

    /// Frees what cannot be reached from the roots: everything, or only what
    /// was made since the last collection. Returns the
    /// callbacks and held values of finalised objects.
    /// Leaves in `retired` only the realms that are gone.
    pub fn collect(
        &mut self,
        all: bool,
        roots: impl Iterator<Item = Value>,
        envs: impl Iterator<Item = EnvId>,
        retired: &mut Vec<Retired>,
    ) -> Vec<(Value, Value)> {
        let (begun, before) = (std::time::Instant::now(), self.grown);
        let mut m = std::mem::take(&mut self.marks);
        if all {
            [&mut m.objs, &mut m.strs, &mut m.envs, &mut m.bigs].into_iter().for_each(Vec::clear);
            m.restless.clear();
        }
        m.realms = vec![false; retired.iter().map(|r| r.realm as usize + 1).max().unwrap_or(0)];
        m.objs.resize(self.objs.len(), false);
        m.strs.resize(self.strs.len(), false);
        m.envs.resize(self.envs.len(), false);
        m.bigs.resize(self.bigs.len(), false);
        m.now = u32::MAX;
        if self.watched {
            m.from = vec![u32::MAX; self.objs.len()];
        }
        let mut kin = self.kin.take();
        m.needs = kin.is_some().then(Vec::new);
        let mut gray = Vec::new();
        let touched = std::mem::take(&mut self.touched);
        let touched_envs = std::mem::take(&mut self.touched_envs);
        if !all {
            // What is old and may refer to something new.
            gray.append(&mut m.restless);
            gray.extend(&touched);
            for e in &touched_envs {
                self.envs[e.i()].vars.iter().for_each(|&v| self.mark(v, &mut m, &mut gray));
            }
        }
        for v in roots.chain(self.temps.iter().copied()) {
            self.mark(v, &mut m, &mut gray);
        }
        for e in envs {
            self.mark_env(e, &mut m, &mut gray);
        }
        for s in self.chars.iter().chain(self.atom_strs.iter().flatten()) {
            m.strs[s.i()] = true;
        }
        self.trace(&mut m, &mut gray);
        loop {
            self.revive(retired, &mut m, &mut gray);
            self.weak_maps(&mut m, &mut gray);
            let kept = self.keep_kin(&mut kin, &mut m, &mut gray);
            if !self.revive(retired, &mut m, &mut gray) && !kept {
                break;
            }
        }
        let finalized = self.weak_references(&mut m, &mut gray);
        while self.keep_kin(&mut kin, &mut m, &mut gray) {}
        self.revive(retired, &mut m, &mut gray);
        while self.keep_kin(&mut kin, &mut m, &mut gray) {}
        self.kin = kin;
        m.needs = None;
        self.trace_strings(&mut m);
        for o in touched {
            self.objs[o.i()].old = m.objs[o.i()];
        }
        for e in touched_envs {
            self.envs[e.i()].old = m.envs[e.i()];
        }
        if all {
            self.sweep(&m);
        } else {
            if self.watched {
                self.check_young(&m);
            }
            self.sweep_young(&m);
        }
        for o in &m.restless {
            self.objs[o.i()].old = false;
        }
        m.weak.clear();
        self.marks = m;
        self.allocated = 0;
        // Where much is looked at each time, that should not be done so often.
        if !all {
            let few = self.grown - before < self.nursery / 4;
            self.nursery = match begun.elapsed().as_micros() {
                2000.. if few => (self.nursery * 2).min(NURSERY * 8),
                1000.. if few => self.nursery,
                _ => (self.nursery / 2).max(NURSERY),
            };
        }
        self.threshold = self.nursery;
        finalized
    }

    /// Marks the parts of strings that were put together.
    fn trace_strings(&self, m: &mut Marks) {
        let mut todo = std::mem::take(&mut m.strings);
        let mut parts: Vec<StrId> = Vec::new();
        while !todo.is_empty() {
            for i in 0..todo.len() {
                if let Some(s) = todo.get(i + 12) {
                    fetch(self.strs.as_ptr().wrapping_add(s.i()));
                }
                let StrData::Rope(a, b, _) = self.strs[todo[i].i()].data else { continue };
                parts.extend([a, b].into_iter().filter(|s| !std::mem::replace(&mut m.strs[s.i()], true)));
            }
            todo.clear();
            std::mem::swap(&mut todo, &mut parts);
        }
        m.strings = todo;
    }

    /// Marks what retired realms need that turned out to be in use.
    fn revive(&self, retired: &mut Vec<Retired>, m: &mut Marks, gray: &mut Vec<ObjId>) -> bool {
        let mut any = false;
        while let Some(i) = retired.iter().position(|r| m.realms[r.realm as usize] || r.probes.iter().any(|o| m.objs[o.i()])) {
            let r = retired.swap_remove(i);
            any = true;
            r.roots.into_iter().for_each(|v| self.mark(v, m, gray));
            r.envs.into_iter().for_each(|e| self.mark_env(e, m, gray));
            self.trace(m, gray);
        }
        any
    }

    /// Whether a value that might be anything refers to something.
    pub fn is_live(&self, v: Value) -> bool {
        match v {
            Value::Obj(o) => self.objs.get(o.i()).is_some_and(|o| !matches!(o.kind, Kind::Free)),
            Value::Str(s) => self.strs.get(s.i()).is_some_and(|s| !matches!(s.data, StrData::Free)),
            Value::Big(b) => self.bigs.get(b.i()).is_some_and(|b| b.is_some()),
            _ => false,
        }
    }
    fn mark(&self, v: Value, m: &mut Marks, gray: &mut Vec<ObjId>) {
        match v {
            Value::Obj(o) => {
                if !std::mem::replace(&mut m.objs[o.i()], true) {
                    if let Some(f) = m.from.get_mut(o.i()) {
                        *f = m.now;
                    }
                    gray.push(o);
                }
            }
            Value::Str(s) => {
                if !std::mem::replace(&mut m.strs[s.i()], true) {
                    m.strings.push(s);
                }
            }
            Value::Big(b) => m.bigs[b.i()] = true,
            _ => {}
        }
    }

    fn mark_env(&self, mut e: EnvId, m: &mut Marks, gray: &mut Vec<ObjId>) {
        while e != NO_ENV && !std::mem::replace(&mut m.envs[e.i()], true) {
            let env = &self.envs[e.i()];
            for &v in &env.vars {
                self.mark(v, m, gray);
            }
            e = env.parent;
        }
    }

    /// Tells of roots that are gone, in the same search.
    pub(crate) fn check(&self, roots: &[Value], of: &str) {
        if !self.watched {
            return;
        }
        for (i, v) in roots.iter().enumerate() {
            if matches!(v, Value::Obj(o) if o.0 != u32::MAX && self.objs[o.i()].shape.0 == 0) {
                eprintln!("rustium: {of} {i} of {} is gone", roots.len());
            }
        }
    }
    /// Tells of new things that only old ones refer to which nobody has
    /// touched, for finding places that change objects in secret.
    fn check_young(&self, found: &Marks) {
        let mut m = found.clone();
        let mut gray: Vec<ObjId> = (0..self.objs.len()).filter(|&i| found.objs[i]).map(|i| ObjId(i as u32)).collect();
        for (i, e) in self.envs.iter().enumerate().filter(|(i, _)| found.envs[*i]) {
            e.vars.iter().for_each(|&v| self.mark(v, &mut m, &mut gray));
            if e.parent != NO_ENV && !found.envs[e.parent.i()] {
                eprintln!("rustium: the parent of environment {i} was missed");
            }
        }
        self.trace(&mut m, &mut gray);
        for i in (0..self.objs.len()).filter(|&i| m.objs[i] && !found.objs[i]).take(3) {
            eprintln!("rustium: missed: {}", self.way_to(ObjId(i as u32), &m.from));
        }
        let n = |a: &[bool], b: &[bool]| a.iter().zip(b).filter(|(a, b)| a != b).count();
        let (strs, envs, bigs) = (n(&m.strs, &found.strs), n(&m.envs, &found.envs), n(&m.bigs, &found.bigs));
        if strs + envs + bigs > 0 {
            eprintln!("rustium: missed {strs} strings, {envs} environments, {bigs} numbers");
        }
    }

    /// How something that is gone was still found, for finding what the
    /// collector was not told of.
    fn way_to(&self, id: ObjId, from: &[u32]) -> String {
        let mut out = String::from("an object is gone that was in use");
        let mut at = id.0;
        for _ in 0..12 {
            let Some(&up) = from.get(at as usize) else { break };
            if up == u32::MAX {
                out += ", held by itself";
                break;
            }
            let o = &self.objs[up as usize];
            let mut names = Vec::new();
            let mut own = String::new();
            for (k, _) in self.shapes.keys(o.shape) {
                let text = if let PropKey::Str(a) = k { self.atoms.get(a).to_string() } else { "-".into() };
                let slot = self.shapes.find(o.shape, k).and_then(|(i, _)| o.slots.get(i));
                if matches!(slot, Some(Value::Obj(v)) if v.0 == at) {
                    own = text.clone();
                }
                names.push(text);
            }
            let kind = match &o.kind {
                Kind::Ordinary => "an object",
                Kind::Array { .. } => "an array",
                Kind::Closure(_) => "a closure",
                Kind::Native(_) => "a native",
                Kind::Accessor { .. } => "an accessor",
                Kind::Platform(_) | Kind::Host(_) => "an interface object",
                Kind::Map(_) | Kind::WeakMap(_) | Kind::Set(_) => "a map",
                Kind::Promise(_) | Kind::Coroutine(_) => "a promise",
                _ => "something",
            };
            names.truncate(8);
            out += &format!("
  in {own:?} of {} with {}", kind, names.join(" "));
            at = up;
        }
        out
    }

    fn trace(&self, m: &mut Marks, gray: &mut Vec<ObjId>) {
        // Most of the time would go into waiting for the memory. So what is
        // to come is asked for some steps ahead: first an object, and then
        // what belongs to it.
        const AHEAD: usize = 8;
        let mut ring = [ObjId(u32::MAX); AHEAD];
        let (mut at, mut held) = (0, 0);
        loop {
            let next = gray.pop();
            if let Some(n) = next {
                let p = self.objs.as_ptr().wrapping_add(n.i());
                fetch(p);
                held += 1;
            } else if held == 0 {
                break;
            }
            let id = std::mem::replace(&mut ring[at % AHEAD], next.unwrap_or(ObjId(u32::MAX)));
            at += 1;
            if let Some(o) = self.objs.get(ring[(at + AHEAD / 2) % AHEAD].i()) {
                fetch(o.slots.as_ptr());
                if let Elems::Dense(l) = &o.elems {
                    fetch(l.as_ptr());
                }
            }
            if id.0 == u32::MAX {
                continue;
            }
            held -= 1;
            let o = &self.objs[id.i()];
            m.now = id.0;
            if o.shape.0 == 0 {
                if self.watched {
                    eprintln!("rustium: {}", self.way_to(id, &m.from));
                }
                continue;
            }
            if let Some(p) = self.shapes.get(o.shape).proto {
                self.mark(Value::Obj(p), m, gray);
            }
            for &v in &o.slots {
                self.mark(v, m, gray);
            }
            match &o.elems {
                Elems::Dense(l) | Elems::Frozen(l) => l.iter().for_each(|&v| self.mark(v, m, gray)),
                Elems::Sparse(l) => l.values().for_each(|v| self.mark(v.0, m, gray)),
            }
            self.trace_kind(id, &o.kind, m, gray);
        }
    }

    fn trace_kind(&self, id: ObjId, k: &Kind, m: &mut Marks, gray: &mut Vec<ObjId>) {
        // Allocates nothing for the common kinds with a single environment.
        let mut envs: Vec<EnvId> = Vec::new();
        let mut first = NO_ENV;
        let realm = match k {
            Kind::Closure(f) => Some(f.realm),
            Kind::Native(f) => Some(f.realm),
            Kind::Wasm(e) => e.realm(),
            _ => None,
        };
        if let Some(r) = realm.and_then(|r| m.realms.get_mut(r as usize)) {
            *r = true;
        }
        let mut one = |v: Value| self.mark(v, m, gray);
        match k {
            Kind::Closure(c) => {
                one(c.home.into());
                for f in c.class.iter().flat_map(|c| &c.fields) {
                    one(f.init.into());
                    one(f.key);
                }
                first = c.env;
            }
            Kind::Native(n) => n.data.iter().for_each(|&v| one(v)),
            Kind::Bound { target, this, args } => {
                one(Value::Obj(*target));
                one(*this);
                args.iter().for_each(|&v| one(v));
            }
            Kind::String(s) | Kind::StringIter { s, .. } => one(Value::Str(*s)),
            Kind::BigInt(b) => one(Value::Big(*b)),
            Kind::RegExp { source, flags, .. } => {
                one(Value::Str(*source));
                one(Value::Str(*flags));
            }
            Kind::Map(d) | Kind::Set(d) => {
                for e in d.entries.iter().flatten() {
                    one(e.0);
                    one(e.1);
                }
            }
            Kind::MapIter { map: o, .. } | Kind::ArrayIter { target: o, .. } | Kind::ForIn { object: o, .. } => one((*o).into()),
            Kind::RegExpIter { regex, s, .. } => {
                one(Value::Obj(*regex));
                one(Value::Str(*s));
            }
            Kind::Helper(h) => {
                [h.iter, h.next, h.func].into_iter().for_each(&mut one);
                if let Some((a, b)) = h.inner {
                    one(a);
                    one(b);
                }
            }
            Kind::WrapIter { iter, next } | Kind::AsyncFromSync { iter, next } => {
                one(*iter);
                one(*next);
            }
            Kind::Promise(p) => {
                one(p.value);
                for r in &p.reactions {
                    self.each_in_reaction(r, &mut one);
                }
            }
            Kind::Proxy { target, handler, .. } => {
                one((*target).into());
                one((*handler).into());
            }
            Kind::Coroutine(c) => {
                c.regs.iter().filter(|&&v| self.is_live(v)).for_each(|&v| one(v));
                one(Value::Obj(c.func));
                one(c.new_target);
                if let Some(p) = c.promise {
                    one(Value::Obj(p));
                }
                for (_, v, p) in &c.queue {
                    one(*v);
                    one(Value::Obj(*p));
                }
                envs.push(c.env);
                envs.extend(c.tries.iter().map(|t| t.env));
            }
            Kind::Wasm(e) => {
                e.trace(self, &mut one);
                m.restless.push(id);
            }
            Kind::Intl(i) => one(i.bound),
            Kind::Disposer(d) => {
                d.error.iter().for_each(|&v| one(v));
                for r in &d.list {
                    [r.this, r.method].into_iter().chain(r.arg).for_each(&mut one);
                }
            }
            Kind::Platform(HostObject { data: Some(d), .. }) | Kind::Host(HostObject { data: Some(d), .. }) => {
                d.trace(&mut one);
                m.restless.push(id);
                if let Some(l) = &mut m.needs {
                    d.needs(&mut |n| l.push(n));
                }
            }
            Kind::WeakMap(_) | Kind::WeakSet(_) | Kind::WeakRef(_) => m.weak.push(id),
            Kind::TypedArray(t) | Kind::DataView(t) => one(Value::Obj(t.buffer)),
            Kind::Arguments { env, .. } | Kind::Import { env, .. } => first = *env,
            Kind::Accessor { get, set } => {
                one(*get);
                one(*set);
            }
            // The callback stays; held values too, but not the targets.
            Kind::FinalizationRegistry { callback, cells } => {
                one(*callback);
                cells.iter().for_each(|c| one(c.1));
                m.weak.push(id);
            }
            _ => {}
        }
        self.mark_env(first, m, gray);
        for e in envs {
            self.mark_env(e, m, gray);
        }
    }

    pub fn each_in_reaction(&self, r: &Reaction, one: &mut impl FnMut(Value)) {
        match r {
            Reaction::Then { fulfilled, rejected, promise, resolve, reject } => {
                [*fulfilled, *rejected, *promise, *resolve, *reject].into_iter().for_each(one)
            }
            Reaction::Await(o) | Reaction::Forward(o) => one(Value::Obj(*o)),
        }
    }

    /// Values of weak maps live as long as their keys do.
    /// Marks the members of the groups that turned out to be in use. Returns
    /// whether there were any.
    fn keep_kin(&self, kin: &mut Option<Kin>, m: &mut Marks, gray: &mut Vec<ObjId>) -> bool {
        let Some(kin) = kin else { return false };
        for n in m.needs.as_mut().map(std::mem::take).unwrap_or_default() {
            if let Some(g) = kin.group_of.get(n as usize).and_then(|&g| kin.groups.get_mut(g as usize)) {
                g.kept = true;
            }
        }
        let mut todo = Vec::new();
        for (i, g) in kin.groups.iter().enumerate() {
            // The members of those that are done are gone from the list.
            if (g.kept && !(g.members.is_empty() && g.leads.is_empty())) || g.members.iter().any(|o| m.objs[o.i()]) {
                todo.push(i);
            }
        }
        if todo.is_empty() {
            return false;
        }
        while let Some(i) = todo.pop() {
            let g = &mut kin.groups[i];
            g.kept = true;
            for o in std::mem::take(&mut g.members) {
                self.mark(Value::Obj(o), m, gray);
            }
            for l in std::mem::take(&mut g.leads) {
                if !kin.groups[l as usize].kept {
                    todo.push(l as usize);
                }
            }
        }
        self.trace(m, gray);
        true
    }

    fn weak_maps(&mut self, m: &mut Marks, gray: &mut Vec<ObjId>) {
        loop {
            let mut changed = false;
            // This may lead to further ones.
            for i in 0..m.weak.len() {
                let Kind::WeakMap(w) = &self.objs[m.weak[i].i()].kind else { continue };
                for (&k, &v) in w {
                    // Symbols are kept forever; their keys have the top bit.
                    if k >> 31 == 1 || m.objs[k as usize] {
                        self.mark(v, m, gray);
                    }
                }
            }
            if !gray.is_empty() {
                self.trace(m, gray);
                changed = true;
            }
            if !changed {
                return;
            }
        }
    }

    fn weak_references(&mut self, m: &mut Marks, gray: &mut Vec<ObjId>) -> Vec<(Value, Value)> {
        let mut out = Vec::new();
        let dead = |v: Value, m: &Marks| matches!(v, Value::Obj(o) if !m.objs[o.i()]);
        for i in std::mem::take(&mut m.weak) {
            match &mut self.objs[i.i()].kind {
                Kind::WeakMap(w) | Kind::WeakSet(w) => w.retain(|&k, _| k >> 31 == 1 || m.objs[k as usize]),
                Kind::WeakRef(t) => {
                    if t.is_some_and(|v| dead(v, m)) {
                        *t = None;
                    }
                }
                Kind::FinalizationRegistry { callback, cells } => {
                    let callback = *callback;
                    cells.retain_mut(|c| {
                        if dead(c.2, m) {
                            c.2 = Value::Undefined;
                        }
                        let gone = dead(c.0, m);
                        if gone {
                            out.push((callback, c.1));
                        }
                        !gone
                    });
                }
                _ => {}
            }
        }
        for &(a, b) in &out {
            self.mark(a, m, gray);
            self.mark(b, m, gray);
        }
        self.trace(m, gray);
        out
    }

    /// Empties the place of an object.
    fn drop_obj(&mut self, i: usize) {
        let o = &mut self.objs[i];
        if let Kind::Closure(c) = std::mem::replace(&mut o.kind, Kind::Free) {
            if self.spare.len() < 8192 {
                let c = Box::into_raw(c);
                // SAFETY: what is in the box is dropped, and then the box is
                // only used as one without anything in it.
                self.spare.push(unsafe {
                    std::ptr::drop_in_place(c);
                    Box::from_raw(c.cast())
                });
            }
        }
        // Small buffers serve the next object, which saves a trip to the
        // system's allocator.
        if o.slots.capacity() <= 8 {
            o.slots.clear();
        } else {
            o.slots = Vec::new();
        }
        match &mut o.elems {
            Elems::Dense(v) if v.capacity() <= 8 => v.clear(),
            e => *e = Elems::Dense(Vec::new()),
        }
        (o.shape, o.extensible, o.closed, o.old, o.is_proto) = (ShapeId(0), true, 0, false, false);
    }
    fn drop_env(&mut self, i: usize) {
        let e = &mut self.envs[i];
        if e.vars.capacity() > 8 {
            e.vars = Vec::new();
        }
        (e.parent, e.old) = (FREE_ENV, false);
    }
    /// Gives back a buffer for elements that an earlier object left behind.
    fn tidy(o: &mut Object) {
        if matches!(&o.elems, Elems::Dense(v) if v.is_empty() && v.capacity() > 0) {
            o.elems = Elems::Dense(Vec::new());
        }
    }
    /// About how many bytes something takes.
    fn weigh_obj(o: &Object) -> usize {
        let elems = match &o.elems {
            Elems::Dense(v) | Elems::Frozen(v) => v.capacity() * 16,
            Elems::Sparse(v) => v.len() * 48,
        };
        let bytes = if let Kind::Buffer(b) = &o.kind { b.bytes().map_or(0, Vec::len) } else { 0 };
        160 + o.slots.capacity() * 16 + elems + bytes
    }
    fn weigh_str(s: &StrCell) -> usize {
        48 + if let StrData::Flat(f) = &s.data { f.len() } else { 0 }
    }

    fn sweep(&mut self, m: &Marks) {
        let mut live = 0;
        // What was given out since the last time is among all the others.
        self.free_objs.young(self.objs.len());
        self.free_strs.young(self.strs.len());
        self.free_envs.young(self.envs.len());
        self.free_bigs.young(self.bigs.len());
        let mut dead = Vec::new();
        let mut shapes = vec![false; self.shapes.list.0.len()];
        for i in (0..self.objs.len()).rev() {
            let o = &mut self.objs[i];
            if m.objs[i] {
                o.old = true;
                shapes[o.shape.i()] = true;
                Self::tidy(o);
                live += Self::weigh_obj(o);
            } else if !matches!(o.kind, Kind::Free) {
                self.drop_obj(i);
                dead.push(i as u32);
            }
        }
        self.free_objs.free(dead.drain(..));
        for (i, s) in self.strs.iter_mut().enumerate().rev() {
            if m.strs[i] {
                live += Self::weigh_str(s);
            } else if !matches!(s.data, StrData::Free) {
                (s.data, s.atom) = (StrData::Free, None);
                dead.push(i as u32);
            }
        }
        self.free_strs.free(dead.drain(..));
        for i in (0..self.envs.len()).rev() {
            let e = &mut self.envs[i];
            if m.envs[i] {
                e.old = true;
                live += 48 + e.vars.len() * 16;
            } else if e.parent != FREE_ENV {
                self.drop_env(i);
                dead.push(i as u32);
            }
        }
        self.free_envs.free(dead.drain(..));
        for (i, b) in self.bigs.iter_mut().enumerate() {
            if !m.bigs[i] && b.take().is_some() {
                dead.push(i as u32);
            }
        }
        self.free_bigs.free(dead.drain(..));
        // An object index can be used again, so its shape must not survive.
        self.shapes.roots.retain(|p, _| p.is_none_or(|p| m.objs[p.i()]));
        self.shapes.near.clear();
        self.shapes.sweep(shapes.iter().enumerate().filter(|s| *s.1).map(|s| ShapeId(s.0 as u32)));
        (self.settled, self.grown, self.passed, self.full) = (live, 0, 0, false);
    }

    /// Frees what is new and wasn't found. The rest is old from now on.
    fn sweep_young(&mut self, m: &Marks) {
        let mut kept = 0;
        let mut ids = self.free_objs.young(self.objs.len());
        sift(&mut ids, self.objs.as_ptr(), |i| {
            let i = i as usize;
            if m.objs[i] {
                let o = &mut self.objs[i];
                o.old = true;
                Self::tidy(o);
                kept += Self::weigh_obj(o);
            } else {
                self.drop_obj(i);
            }
            !m.objs[i]
        });
        self.free_objs.free(ids.into_iter());
        let mut ids = self.free_strs.young(self.strs.len());
        sift(&mut ids, self.strs.as_ptr(), |i| {
            let s = &mut self.strs[i as usize];
            if m.strs[i as usize] {
                kept += Self::weigh_str(s);
                return false;
            }
            (s.data, s.atom) = (StrData::Free, None);
            true
        });
        self.free_strs.free(ids.into_iter());
        let mut ids = self.free_envs.young(self.envs.len());
        sift(&mut ids, self.envs.as_ptr(), |i| {
            let i = i as usize;
            if m.envs[i] {
                let e = &mut self.envs[i];
                e.old = true;
                kept += 48 + e.vars.len() * 16;
            } else {
                self.drop_env(i);
            }
            !m.envs[i]
        });
        self.free_envs.free(ids.into_iter());
        let mut ids = self.free_bigs.young(self.bigs.len());
        ids.retain(|&i| !m.bigs[i as usize]);
        ids.iter().for_each(|&i| self.bigs[i as usize] = None);
        self.free_bigs.free(ids.into_iter());
        self.shapes.roots.retain(|p, _| p.is_none_or(|p| m.objs[p.i()]));
        self.shapes.near.clear();
        self.grown += kept;
        self.passed += self.allocated;
    }
}

/// The least that is allocated between two collections. About what fits in the
/// processor's cache, so that places are used again while they are there.
const NURSERY: usize = 4 << 20;

pub const MAX_STRING: usize = (1 << 29) - 24;
