//! Types of WebAssembly, and which of them are the same or a part of others.

use super::decode::{Reader, Result};
use std::collections::HashMap;
use std::rc::Rc;

/// What a reference may point to. Defined types have the number that all
/// modules use for them.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Heap {
    Any,
    Eq,
    I31,
    Struct,
    Array,
    None,
    Func,
    NoFunc,
    Extern,
    NoExtern,
    Exn,
    NoExn,
    /// Part of all others, in code that is never reached.
    Never,
    Def(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Val {
    I32,
    I64,
    F32,
    F64,
    V128,
    Ref(bool, Heap),
    /// Whatever is needed, in code that is never reached.
    Bot,
}
use Val::*;

pub const FUNCREF: Val = Ref(true, Heap::Func);
pub const EXTERNREF: Val = Ref(true, Heap::Extern);
pub const EXNREF: Val = Ref(true, Heap::Exn);

impl Val {
    pub fn is_ref(self) -> bool {
        matches!(self, Ref(..))
    }
    pub fn is_num(self) -> bool {
        matches!(self, I32 | I64 | F32 | F64)
    }
    pub fn has_default(self) -> bool {
        !matches!(self, Ref(false, _))
    }
    /// How many 64-bit slots a value takes.
    pub fn slots(self) -> usize {
        1 + (self == V128) as usize
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Store {
    I8,
    I16,
    Val(Val),
}
impl Store {
    pub fn unpacked(self) -> Val {
        match self {
            Store::Val(v) => v,
            _ => I32,
        }
    }
    pub fn size(self) -> usize {
        match self {
            Store::I8 => 1,
            Store::I16 => 2,
            Store::Val(I32 | F32) => 4,
            Store::Val(V128) => 16,
            _ => 8,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Field {
    pub ty: Store,
    pub mutable: bool,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct FuncType {
    pub params: Vec<Val>,
    pub results: Vec<Val>,
}
/// How many parameters a plain function has at most.
pub const PLAIN: usize = 8;
impl FuncType {
    /// Whether it only has to do with numbers, and gives no more than one.
    pub fn is_plain(&self) -> bool {
        let number = |v: &Val| matches!(v, Val::I32 | Val::I64 | Val::F32 | Val::F64);
        self.params.len() <= PLAIN && self.results.len() <= 1 && self.params.iter().chain(&self.results).all(number)
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Comp {
    Func(Rc<FuncType>),
    Struct(Rc<[Field]>),
    Array(Field),
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Def {
    pub last: bool,
    pub parent: Option<u32>,
    pub comp: Comp,
    /// Its ancestors, the oldest first, and itself.
    pub line: Vec<u32>,
}

/// All types that modules have defined so far.
#[derive(Default)]
pub struct Types {
    pub defs: Vec<Def>,
    groups: HashMap<Vec<Def>, u32>,
}

/// Marks references within a group while it is compared with others.
const INNER: u32 = 1 << 31;

impl Types {
    /// The number of a group's first type.
    fn intern(&mut self, group: Vec<Def>) -> u32 {
        if let Some(&n) = self.groups.get(&group) {
            return n;
        }
        let first = self.defs.len() as u32;
        let at = |i: u32| if i & INNER != 0 { first + (i & !INNER) } else { i };
        let val = |v: Val| if let Ref(n, Heap::Def(i)) = v { Ref(n, Heap::Def(at(i))) } else { v };
        let field = |f: &Field| Field { ty: if let Store::Val(v) = f.ty { Store::Val(val(v)) } else { f.ty }, mutable: f.mutable };
        for (i, d) in group.iter().enumerate() {
            let parent = d.parent.map(at);
            let mut line = parent.map_or(Vec::new(), |p| self.defs[p as usize].line.clone());
            line.push(first + i as u32);
            let comp = match &d.comp {
                Comp::Func(f) => Comp::Func(Rc::new(FuncType {
                    params: f.params.iter().map(|&v| val(v)).collect(),
                    results: f.results.iter().map(|&v| val(v)).collect(),
                })),
                Comp::Struct(f) => Comp::Struct(f.iter().map(field).collect()),
                Comp::Array(f) => Comp::Array(field(f)),
            };
            self.defs.push(Def { last: d.last, parent, comp, line });
        }
        self.groups.insert(group, first);
        first
    }
    /// The number of a function type that stands alone.
    pub fn of_func(&mut self, f: FuncType) -> u32 {
        self.intern(vec![Def { last: true, parent: None, comp: Comp::Func(Rc::new(f)), line: Vec::new() }])
    }
    pub fn of_array(&mut self, f: Field) -> u32 {
        self.intern(vec![Def { last: true, parent: None, comp: Comp::Array(f), line: Vec::new() }])
    }
    pub fn func(&self, i: u32) -> Option<&Rc<FuncType>> {
        match &self.defs.get(i as usize)?.comp {
            Comp::Func(f) => Some(f),
            _ => None,
        }
    }
    pub fn fields(&self, i: u32) -> Option<&Rc<[Field]>> {
        match &self.defs.get(i as usize)?.comp {
            Comp::Struct(f) => Some(f),
            _ => None,
        }
    }
    pub fn array(&self, i: u32) -> Option<Field> {
        match &self.defs.get(i as usize)?.comp {
            Comp::Array(f) => Some(*f),
            _ => None,
        }
    }

    pub fn def_matches(&self, a: u32, b: u32) -> bool {
        a == b || self.defs[a as usize].line.get(self.defs[b as usize].line.len() - 1) == Some(&b)
    }
    /// The abstract type right above a defined one.
    fn above(&self, i: u32) -> Heap {
        match self.defs[i as usize].comp {
            Comp::Func(_) => Heap::Func,
            Comp::Struct(_) => Heap::Struct,
            Comp::Array(_) => Heap::Array,
        }
    }
    pub fn heap_matches(&self, a: Heap, b: Heap) -> bool {
        use Heap::*;
        if a == b {
            return true;
        }
        match (a, b) {
            (Never, _) => true,
            (Def(a), Def(b)) => self.def_matches(a, b),
            (Def(a), b) => self.heap_matches(self.above(a), b),
            (None, Def(b)) => self.above(b) != Func,
            (NoFunc, Def(b)) => self.above(b) == Func,
            (None, Any | Eq | I31 | Struct | Array) => true,
            (I31 | Struct | Array, Any | Eq) | (Eq, Any) => true,
            (NoFunc, Func) | (NoExtern, Extern) | (NoExn, Exn) => true,
            _ => false,
        }
    }
    pub fn matches(&self, a: Val, b: Val) -> bool {
        match (a, b) {
            (Bot, _) => true,
            (Ref(n, a), Ref(m, b)) => (!n || m) && self.heap_matches(a, b),
            _ => a == b,
        }
    }
    /// The type at the root of the tree that a type is in.
    pub fn top(&self, h: Heap) -> Heap {
        match h {
            Heap::Any | Heap::Eq | Heap::I31 | Heap::Struct | Heap::Array | Heap::None => Heap::Any,
            Heap::Func | Heap::NoFunc => Heap::Func,
            Heap::Extern | Heap::NoExtern => Heap::Extern,
            Heap::Exn | Heap::NoExn => Heap::Exn,
            Heap::Never => Heap::Never,
            Heap::Def(i) => self.top(self.above(i)),
        }
    }
    fn field_matches(&self, a: Field, b: Field) -> bool {
        if a.mutable != b.mutable {
            return false;
        }
        match (a.ty, b.ty) {
            (Store::Val(x), Store::Val(y)) => self.matches(x, y) && (!a.mutable || self.matches(y, x)),
            (x, y) => x == y,
        }
    }
    fn comp_matches(&self, a: &Comp, b: &Comp) -> bool {
        match (a, b) {
            (Comp::Func(a), Comp::Func(b)) => {
                a.params.len() == b.params.len()
                    && a.results.len() == b.results.len()
                    && a.params.iter().zip(&b.params).all(|(&a, &b)| self.matches(b, a))
                    && a.results.iter().zip(&b.results).all(|(&a, &b)| self.matches(a, b))
            }
            (Comp::Struct(a), Comp::Struct(b)) => a.len() >= b.len() && a.iter().zip(b.iter()).all(|(&a, &b)| self.field_matches(a, b)),
            (Comp::Array(a), Comp::Array(b)) => self.field_matches(*a, *b),
            _ => false,
        }
    }
}

/// Reads types, whose indices are those of a module.
pub struct TypeReader<'a> {
    /// The numbers of the module's types so far.
    pub known: &'a [u32],
    /// How many types the group that is being read has.
    pub group: u32,
}

impl TypeReader<'_> {
    pub fn index(&self, i: u32) -> Result<u32> {
        let n = self.known.len() as u32;
        if i < n {
            Ok(self.known[i as usize])
        } else if i - n < self.group {
            Ok(INNER | (i - n))
        } else {
            Err(format!("type index {i} out of bounds ({n} types)"))
        }
    }
    fn short(b: u8) -> Option<Heap> {
        Some(match b {
            0x74 => Heap::NoExn,
            0x73 => Heap::NoFunc,
            0x72 => Heap::NoExtern,
            0x71 => Heap::None,
            0x70 => Heap::Func,
            0x6f => Heap::Extern,
            0x6e => Heap::Any,
            0x6d => Heap::Eq,
            0x6c => Heap::I31,
            0x6b => Heap::Struct,
            0x6a => Heap::Array,
            0x69 => Heap::Exn,
            _ => return None,
        })
    }
    pub fn heap(&self, r: &mut Reader) -> Result<Heap> {
        if let Some(h) = Self::short(r.peek()?) {
            r.byte()?;
            return Ok(h);
        }
        let i = r.s33()?;
        if i < 0 {
            return Err(format!("invalid heap type at offset {}", r.at));
        }
        Ok(Heap::Def(self.index(i as u32)?))
    }
    pub fn val(&self, r: &mut Reader) -> Result<Val> {
        let b = r.byte()?;
        Ok(match b {
            0x7f => I32,
            0x7e => I64,
            0x7d => F32,
            0x7c => F64,
            0x7b => V128,
            0x64 => Ref(false, self.heap(r)?),
            0x63 => Ref(true, self.heap(r)?),
            _ => Ref(true, Self::short(b).ok_or_else(|| format!("invalid value type 0x{b:x} at offset {}", r.at - 1))?),
        })
    }
    pub fn reference(&self, r: &mut Reader) -> Result<Val> {
        let at = r.at;
        let v = self.val(r)?;
        if v.is_ref() { Ok(v) } else { Err(format!("expected a reference type at offset {at}")) }
    }
    fn field(&self, r: &mut Reader) -> Result<Field> {
        let ty = match r.peek()? {
            0x78 => Store::I8,
            0x77 => Store::I16,
            _ => Store::Val(self.val(r)?),
        };
        if !matches!(ty, Store::Val(_)) {
            r.byte()?;
        }
        Ok(Field { ty, mutable: r.flag("mutability")? })
    }
    fn vals(&self, r: &mut Reader) -> Result<Vec<Val>> {
        let n = r.count(1000)?;
        (0..n).map(|_| self.val(r)).collect()
    }
    fn def(&self, r: &mut Reader) -> Result<Def> {
        let b = r.byte()?;
        let (last, parent, b) = match b {
            0x50 | 0x4f => {
                let n = r.count(1)?;
                let parent = if n > 0 { Some(self.index(r.u32()?)?) } else { None };
                (b == 0x4f, parent, r.byte()?)
            }
            _ => (true, None, b),
        };
        let comp = match b {
            0x60 => {
                let params = self.vals(r)?;
                Comp::Func(Rc::new(FuncType { params, results: self.vals(r)? }))
            }
            0x5f => {
                let n = r.count(10_000)?;
                Comp::Struct((0..n).map(|_| self.field(r)).collect::<Result<Vec<_>>>()?.into())
            }
            0x5e => Comp::Array(self.field(r)?),
            _ => return Err(format!("unknown type form 0x{b:x} at offset {}", r.at - 1)),
        };
        Ok(Def { last, parent, comp, line: Vec::new() })
    }
}

/// Reads the type section.
pub fn read_types(r: &mut Reader, types: &mut Types) -> Result<Vec<u32>> {
    let mut known: Vec<u32> = Vec::new();
    for _ in 0..r.count(1_000_000)? {
        let n = if r.peek()? == 0x4e {
            r.byte()?;
            r.count(1_000_000)? as u32
        } else {
            1
        };
        if known.len() + n as usize > 1_000_000 {
            return Err("too many types".into());
        }
        let t = TypeReader { known: &known, group: n };
        let mut group = Vec::new();
        for i in 0..n {
            let d = t.def(r)?;
            if d.parent.is_some_and(|p| p & INNER != 0 && p & !INNER >= i) {
                return Err("a supertype has to come first".into());
            }
            group.push(d);
        }
        let first = types.intern(group);
        for i in first..first + n {
            let d = &types.defs[i as usize];
            if let Some(p) = d.parent.map(|p| &types.defs[p as usize]) {
                if p.last || !types.comp_matches(&d.comp, &p.comp) {
                    return Err(format!("type {} does not match its supertype", known.len() as u32 + i - first));
                }
                if d.line.len() > 64 {
                    return Err("subtyping depth is greater than allowed".into());
                }
            }
        }
        known.extend(first..first + n);
    }
    Ok(known)
}
