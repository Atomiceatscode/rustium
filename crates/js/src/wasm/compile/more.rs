//! Instructions with a prefix: structs and arrays, bulk operations, vectors
//! and atomics.

use super::*;

/// How a field or an element is kept: its size, and what fills the rest of the
/// register.
pub const S8: u16 = 0;
pub const U8: u16 = 1;
pub const S16: u16 = 2;
pub const U16: u16 = 3;
pub const W32: u16 = 4;
pub const W64: u16 = 5;
pub const W128: u16 = 6;

pub fn mode(s: Store, signed: bool) -> u16 {
    match s {
        Store::I8 => S8 + !signed as u16,
        Store::I16 => S16 + !signed as u16,
        _ if s.size() == 4 => W32,
        _ if s.size() == 16 => W128,
        _ => W64,
    }
}
/// A type to test for, as a number.
fn heap_code(h: Heap) -> u64 {
    match h {
        Heap::Def(i) => 1 << 32 | i as u64,
        h => ABSTRACT.iter().position(|&x| x == h).unwrap_or(0) as u64,
    }
}
pub const ABSTRACT: [Heap; 12] = [
    Heap::Any,
    Heap::Eq,
    Heap::I31,
    Heap::Struct,
    Heap::Array,
    Heap::None,
    Heap::Func,
    Heap::NoFunc,
    Heap::Extern,
    Heap::NoExtern,
    Heap::Exn,
    Heap::NoExn,
];
/// Packs a type, a mode and the number of a segment or a count.
fn pack(ty: u32, mode: u16, n: u32) -> u64 {
    ty as u64 | (mode as u64) << 32 | (n as u64) << 40
}

impl Compiler<'_> {
    pub(super) fn prefixed(&mut self, op: u8, sub: u32, at: usize) -> Result<()> {
        let bad = || Err(format!("invalid opcode 0x{op:x}{sub:02x} at offset {at}"));
        let fine = match op {
            0xfb => self.managed(sub)?,
            0xfc => self.bulk(sub)?,
            0xfd => self.vector(sub)?,
            _ => self.atomic(sub)?,
        };
        if fine { Ok(()) } else { bad() }
    }

    fn struct_index(&mut self) -> Result<(u32, Rc<[Field]>)> {
        let t = self.type_index()?;
        Ok((t, self.types.fields(t).ok_or("not a struct type")?.clone()))
    }
    fn array_index(&mut self) -> Result<(u32, Field)> {
        let t = self.type_index()?;
        Ok((t, self.types.array(t).ok_or("not an array type")?))
    }
    /// A field of a struct: its type, its description and its slot.
    fn field(&mut self) -> Result<(u32, Field, usize)> {
        let (t, l) = self.struct_index()?;
        let i = self.r.u32()? as usize;
        let f = *l.get(i).ok_or_else(|| format!("invalid field index: {i}"))?;
        Ok((t, f, l[..i].iter().map(|f| f.ty.unpacked().slots()).sum()))
    }
    fn target_type(&mut self) -> Result<(Heap, u64)> {
        let h = self.m.reader().heap(&mut self.r)?;
        Ok((h, heap_code(h)))
    }
    /// Checks that a segment with references fits an array.
    fn segment_fits(&mut self, f: Field) -> Result<u32> {
        let (i, ty) = self.elem_index()?;
        match f.ty {
            Store::Val(v) if self.types.matches(ty, v) => Ok(i),
            _ => Err("element segment does not match the type of the array".into()),
        }
    }
    fn data_fits(&mut self, f: Field) -> Result<u32> {
        if matches!(f.ty, Store::Val(Ref(..))) {
            return Err("arrays of references cannot be filled with data".into());
        }
        self.data_index()
    }

    fn managed(&mut self, sub: u32) -> Result<bool> {
        let arr = |t: u32| Ref(true, Heap::Def(t));
        match sub {
            0x00 | 0x01 => {
                let (t, l) = self.struct_index()?;
                let args: Vec<Val> = l.iter().map(|f| f.ty.unpacked()).collect();
                let slots = args.iter().map(|v| v.slots()).sum();
                if sub == 0 {
                    let base = self.pop_args(&args)?;
                    self.define(Ref(false, Heap::Def(t)), Op::StructNew, base, slots, t as u64);
                } else if args.iter().any(|v| !v.has_default()) {
                    return Err("struct.new_default: a field has no default value".into());
                } else {
                    self.define(Ref(false, Heap::Def(t)), Op::StructDefault, 0, slots, t as u64);
                }
            }
            0x02..=0x04 => {
                let (t, f, slot) = self.field()?;
                if matches!(f.ty, Store::I8 | Store::I16) != (sub != 2) {
                    return Err("only packed fields have a sign".into());
                }
                let e = self.pop(arr(t))?;
                let r = self.reg(&e);
                self.define(f.ty.unpacked(), Op::StructGet, r, mode(f.ty, sub == 3) as usize, slot as u64);
            }
            0x05 => {
                let (t, f, slot) = self.field()?;
                if !f.mutable {
                    return Err("struct.set: the field is immutable".into());
                }
                let (v, e) = (self.pop(f.ty.unpacked())?, self.pop(arr(t))?);
                let (r, v) = (self.reg(&e), self.reg(&v));
                self.emit(Op::StructSet, mode(f.ty, false) as usize, r, v, slot as u64);
            }
            0x06 | 0x07 => {
                let (t, f) = self.array_index()?;
                let n = self.pop(I32)?;
                let imm = pack(t, mode(f.ty, false), 0);
                if sub == 7 {
                    if !f.ty.unpacked().has_default() {
                        return Err("array.new_default: the elements have no default value".into());
                    }
                    let n = self.reg(&n);
                    self.define(Ref(false, Heap::Def(t)), Op::ArrayDefault, n, 0, imm);
                } else {
                    let v = self.pop(f.ty.unpacked())?;
                    let (v, n) = (self.reg(&v), self.reg(&n));
                    self.define(Ref(false, Heap::Def(t)), Op::ArrayNew, v, n, imm);
                }
            }
            0x08 => {
                let (t, f) = self.array_index()?;
                let n = self.r.count(10_000)?;
                let base = self.pop_args(&vec![f.ty.unpacked(); n])?;
                self.define(Ref(false, Heap::Def(t)), Op::ArrayFixed, base, 0, pack(t, mode(f.ty, false), n as u32));
            }
            0x09 | 0x0a => {
                let (t, f) = self.array_index()?;
                let i = if sub == 9 { self.data_fits(f)? } else { self.segment_fits(f)? };
                let base = self.pop_args(&[I32, I32])?;
                let op = if sub == 9 { Op::ArrayData } else { Op::ArrayElem };
                self.define(Ref(false, Heap::Def(t)), op, base, 0, pack(t, mode(f.ty, false), i));
            }
            0x0b..=0x0d => {
                let (t, f) = self.array_index()?;
                if matches!(f.ty, Store::I8 | Store::I16) != (sub != 0x0b) {
                    return Err("only packed elements have a sign".into());
                }
                let (i, e) = (self.pop(I32)?, self.pop(arr(t))?);
                let (r, i) = (self.reg(&e), self.reg(&i));
                self.define(f.ty.unpacked(), Op::ArrayGet, r, i, mode(f.ty, sub == 0x0c) as u64);
            }
            0x0e => {
                let (t, f) = self.array_index()?;
                self.mutable(f)?;
                let (v, i, e) = (self.pop(f.ty.unpacked())?, self.pop(I32)?, self.pop(arr(t))?);
                let (r, i, v) = (self.reg(&e), self.reg(&i), self.reg(&v));
                self.emit(Op::ArraySet, r, i, v, mode(f.ty, false) as u64);
            }
            0x0f => self.unary(Ref(true, Heap::Array), I32, Op::ArrayLen, 0)?,
            0x10 => {
                let (t, f) = self.array_index()?;
                self.mutable(f)?;
                let base = self.pop_args(&[arr(t), I32, f.ty.unpacked(), I32])?;
                self.emit(Op::ArrayFill, base, 0, 0, mode(f.ty, false) as u64);
            }
            0x11 => {
                let ((t, f), (u, g)) = (self.array_index()?, self.array_index()?);
                self.mutable(f)?;
                let same = match (g.ty, f.ty) {
                    (Store::Val(a), Store::Val(b)) => self.types.matches(a, b),
                    (a, b) => a == b,
                };
                if !same {
                    return Err("array.copy: the types of the elements do not match".into());
                }
                let base = self.pop_args(&[arr(t), I32, arr(u), I32, I32])?;
                self.emit(Op::ArrayCopy, base, 0, 0, mode(f.ty, false) as u64);
            }
            0x12 | 0x13 => {
                let (t, f) = self.array_index()?;
                self.mutable(f)?;
                let i = if sub == 0x12 { self.data_fits(f)? } else { self.segment_fits(f)? };
                let base = self.pop_args(&[arr(t), I32, I32, I32])?;
                self.emit(if sub == 0x12 { Op::ArrayInitData } else { Op::ArrayInitElem }, base, 0, 0, pack(0, mode(f.ty, false), i));
            }
            0x14..=0x17 => {
                let (h, code) = self.target_type()?;
                let e = self.pop(Ref(true, self.types.top(h)))?;
                let r = self.reg(&e);
                let null = (sub & 1) as usize;
                if sub < 0x16 {
                    self.define(I32, Op::RefTest, r, null, code);
                } else {
                    self.define(Ref(null == 1, h), Op::RefCast, r, null, code);
                }
            }
            0x18 | 0x19 => {
                let flags = self.r.byte()?;
                if flags > 3 {
                    return Err(format!("invalid br_on_cast flags {flags}"));
                }
                let depth = self.r.u32()?;
                let at = self.label(depth)?;
                let (from, _) = self.target_type()?;
                let (to, code) = self.target_type()?;
                let (from, null) = (Ref(flags & 1 != 0, from), flags & 2 != 0);
                let to = Ref(null, to);
                if !self.types.matches(to, from) {
                    return Err("br_on_cast: the types do not match".into());
                }
                let Ref(n, h) = from else { return Ok(false) };
                let rest = Ref(n && !null, h);
                let want = self.wanted(at);
                if want.is_empty() {
                    return Err("br_on_cast target has no value".into());
                }
                let e = self.pop(from)?;
                let r = self.reg(&e);
                let found = e.slot + 1;
                self.max = self.max.max(found + 1);
                self.emit(Op::RefTest, found, r, null as usize, code);
                let (taken, other, test) = if sub == 0x18 { (to, rest, Test::True(found)) } else { (rest, to, Test::False(found)) };
                self.push_at(taken, e.loc);
                self.check(&want)?;
                self.jump_if(at, want.len(), test);
                self.pop_any()?;
                self.push_at(other, e.loc);
            }
            0x1a | 0x1b => {
                let (from, to) = if sub == 0x1a { (Heap::Extern, Heap::Any) } else { (Heap::Any, Heap::Extern) };
                let (e, ty) = self.pop_ref()?;
                if !self.types.matches(e.ty, Ref(true, from)) {
                    return Err("the reference is of the wrong kind".into());
                }
                let r = self.reg(&e);
                let null = matches!(e.ty, Ref(true, _));
                let op = if sub == 0x1a { Op::AnyFromExtern } else { Op::ExternFromAny };
                self.define(if ty == Ref(false, Heap::Never) { Ref(false, to) } else { Ref(null, to) }, op, r, 0, 0);
            }
            0x1c => self.unary(I32, Ref(false, Heap::I31), Op::I31New, 0)?,
            0x1d | 0x1e => self.unary(Ref(true, Heap::I31), I32, if sub == 0x1d { Op::I31GetS } else { Op::I31GetU }, 0)?,
            _ => return Ok(false),
        }
        Ok(true)
    }
    fn mutable(&self, f: Field) -> Result<()> {
        if f.mutable { Ok(()) } else { Err("the array is immutable".into()) }
    }

    fn bulk(&mut self, sub: u32) -> Result<bool> {
        let least = |a: Val, b: Val| if a == I64 && b == I64 { I64 } else { I32 };
        match sub {
            0..=7 => {
                let (from, to, op) = [
                    (F32, I32, Op::SatF32S32),
                    (F32, I32, Op::SatF32U32),
                    (F64, I32, Op::SatF64S32),
                    (F64, I32, Op::SatF64U32),
                    (F32, I64, Op::SatF32S64),
                    (F32, I64, Op::SatF32U64),
                    (F64, I64, Op::SatF64S64),
                    (F64, I64, Op::SatF64U64),
                ][sub as usize];
                self.unary(from, to, op, 0)?;
            }
            8 => {
                let i = self.data_index()?;
                let (m, at) = self.memory_index()?;
                let base = self.pop_args(&[at, I32, I32])?;
                self.emit(Op::MemoryInit, base, 0, 0, i as u64 | (m as u64) << 32);
            }
            9 => {
                let i = self.data_index()?;
                self.emit(Op::DataDrop, 0, 0, 0, i as u64);
            }
            10 => {
                let ((to, a), (from, b)) = (self.memory_index()?, self.memory_index()?);
                let base = self.pop_args(&[a, b, least(a, b)])?;
                self.emit(Op::MemoryCopy, base, 0, 0, to as u64 | (from as u64) << 32);
            }
            11 => {
                let (m, at) = self.memory_index()?;
                let base = self.pop_args(&[at, I32, at])?;
                self.emit(Op::MemoryFill, base, 0, 0, m as u64);
            }
            12 => {
                let (i, from) = self.elem_index()?;
                let (t, ty, at) = self.table_index()?;
                if !self.types.matches(from, ty) {
                    return Err("table.init: the types do not match".into());
                }
                let base = self.pop_args(&[at, I32, I32])?;
                self.emit(Op::TableInit, base, 0, 0, i as u64 | (t as u64) << 32);
            }
            13 => {
                let (i, _) = self.elem_index()?;
                self.emit(Op::ElemDrop, 0, 0, 0, i as u64);
            }
            14 => {
                let ((to, x, a), (from, y, b)) = (self.table_index()?, self.table_index()?);
                if !self.types.matches(y, x) {
                    return Err("table.copy: the types do not match".into());
                }
                let base = self.pop_args(&[a, b, least(a, b)])?;
                self.emit(Op::TableCopy, base, 0, 0, to as u64 | (from as u64) << 32);
            }
            15 => {
                let (t, ty, at) = self.table_index()?;
                let (n, v) = (self.pop(at)?, self.pop(ty)?);
                let (v, n) = (self.reg(&v), self.reg(&n));
                self.define(at, Op::TableGrow, v, n, t as u64);
            }
            16 => {
                let (t, _, at) = self.table_index()?;
                self.define(at, Op::TableSize, 0, 0, t as u64);
            }
            17 => {
                let (t, ty, at) = self.table_index()?;
                let base = self.pop_args(&[at, ty, at])?;
                self.emit(Op::TableFill, base, 0, 0, t as u64);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn lane(&mut self, n: u8) -> Result<u64> {
        let l = self.r.byte()?;
        if l < n { Ok(l as u64) } else { Err(format!("invalid lane index {l}")) }
    }
    fn vector(&mut self, sub: u32) -> Result<bool> {
        let s = sub as usize;
        const LANES: [(Val, u8); 6] = [(I32, 16), (I32, 8), (I32, 4), (I64, 2), (F32, 4), (F64, 2)];
        match sub {
            0x00 => self.load(Op::Load128, 0, V128, 4)?,
            0x01..=0x06 => self.load(Op::VectorLoad, s, V128, 3)?,
            0x07..=0x0a => self.load(Op::VectorLoad, s, V128, sub - 7)?,
            0x5c | 0x5d => self.load(Op::VectorLoad, s, V128, sub - 0x5a)?,
            0x0b => self.store(Op::Store128, V128, 4)?,
            0x0c => {
                let v = u128::from_le_bytes(self.r.fixed()?);
                let to = self.sp;
                self.emit(Op::Const, to, 0, 0, v as u64);
                self.emit(Op::Const, to + 1, 0, 0, (v >> 64) as u64);
                self.push(V128);
            }
            0x0d => {
                let l: [u8; 16] = self.r.fixed()?;
                if l.iter().any(|&l| l >= 32) {
                    return Err("invalid shuffle mask".into());
                }
                let l = u128::from_le_bytes(l);
                let (y, x) = (self.pop(V128)?, self.pop(V128)?);
                let (x, y) = (self.reg(&x), self.reg(&y));
                self.emit(Op::Shuffle, 0, x, y, l as u64);
                // The second half says where the result goes.
                self.define(V128, Op::Unreachable, 0, 0, (l >> 64) as u64);
            }
            0x0f..=0x14 => {
                let e = self.pop(LANES[s - 0x0f].0)?;
                let r = self.reg(&e);
                self.define(V128, Op::Splat, r, s, 0);
            }
            0x15..=0x22 => {
                // What lanes, and whether to replace one.
                let (k, replaces) = [
                    (0, false),
                    (0, false),
                    (0, true),
                    (1, false),
                    (1, false),
                    (1, true),
                    (2, false),
                    (2, true),
                    (3, false),
                    (3, true),
                    (4, false),
                    (4, true),
                    (5, false),
                    (5, true),
                ][s - 0x15];
                let (ty, n) = LANES[k];
                let lane = self.lane(n)?;
                if replaces {
                    let (v, e) = (self.pop(ty)?, self.pop(V128)?);
                    let (r, v) = (self.reg(&e), self.reg(&v));
                    self.define(V128, Op::Replace, r, v, sub as u64 | lane << 16);
                } else {
                    let e = self.pop(V128)?;
                    let r = self.reg(&e);
                    self.define(ty, Op::Extract, r, s, lane);
                }
            }
            0x54..=0x5b => {
                let size = (sub - 0x54) % 4;
                let (m, at, offset) = self.memarg(size, false)?;
                let lane = self.lane(16 >> size)?;
                let (v, e) = (self.pop(V128)?, self.pop(at)?);
                self.with_memory(m, |c| {
                    let v = c.reg(&v);
                    let (r, offset) = c.address(&e, offset);
                    let imm = offset | lane << 32 | (size as u64) << 40;
                    if sub < 0x58 { c.define(V128, Op::LoadLane, r, v, imm) } else { c.emit(Op::StoreLane, 0, r, v, imm) }
                });
            }
            0x53 | 0x63 | 0x64 | 0x83 | 0x84 | 0xa3 | 0xa4 | 0xc3 | 0xc4 => {
                let e = self.pop(V128)?;
                let r = self.reg(&e);
                self.define(I32, Op::VectorTest, r, s, 0);
            }
            0x6b..=0x6d | 0x8b..=0x8d | 0xab..=0xad | 0xcb..=0xcd => {
                let (n, e) = (self.pop(I32)?, self.pop(V128)?);
                let (r, n) = (self.reg(&e), self.reg(&n));
                self.define(V128, Op::VectorShift, r, n, sub as u64);
            }
            0x4d
            | 0x5e..=0x62
            | 0x67..=0x6a
            | 0x74
            | 0x75
            | 0x7a
            | 0x7c..=0x81
            | 0x87..=0x8a
            | 0x94
            | 0xa0
            | 0xa1
            | 0xa7..=0xaa
            | 0xc0
            | 0xc1
            | 0xc7..=0xca
            | 0xe0
            | 0xe1
            | 0xe3
            | 0xec
            | 0xed
            | 0xef
            | 0xf8..=0xff
            | 0x101..=0x104 => self.unary(V128, V128, Op::Vector, sub as u64)?,
            0x0e
            | 0x23..=0x4c
            | 0x4e..=0x51
            | 0x65
            | 0x66
            | 0x6e..=0x73
            | 0x76..=0x79
            | 0x7b
            | 0x82
            | 0x85
            | 0x86
            | 0x8e..=0x93
            | 0x95..=0x99
            | 0x9b..=0x9f
            | 0xae
            | 0xb1
            | 0xb5..=0xba
            | 0xbc..=0xbf
            | 0xce
            | 0xd1
            | 0xd5..=0xdf
            | 0xe4..=0xeb
            | 0xf0..=0xf7
            | 0x100
            | 0x10d..=0x112 => {
                let (y, x) = (self.pop(V128)?, self.pop(V128)?);
                let (x, y) = (self.reg(&x), self.reg(&y));
                self.define(V128, Op::Vector, x, y, sub as u64);
            }
            0x52 | 0x105..=0x10c | 0x113 => {
                let (z, y, x) = (self.pop(V128)?, self.pop(V128)?, self.pop(V128)?);
                let (x, y, z) = (self.reg(&x), self.reg(&y), self.reg(&z));
                self.define(V128, Op::Vector, x, y, sub as u64 | (z as u64) << 16);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn atomic(&mut self, sub: u32) -> Result<bool> {
        const KINDS: [(Val, u32); 7] = [(I32, 2), (I64, 3), (I32, 0), (I32, 1), (I64, 0), (I64, 1), (I64, 2)];
        let (args, out, size): (Vec<Val>, Option<Val>, u32) = match sub {
            0 => (vec![I32], Some(I32), 2),
            1 => (vec![I32, I64], Some(I32), 2),
            2 => (vec![I64, I64], Some(I32), 3),
            3 => {
                if self.r.byte()? != 0 {
                    return Err("invalid atomic operand".into());
                }
                return Ok(true);
            }
            0x10..=0x4e => {
                let (ty, size) = KINDS[(sub as usize - 0x10) % 7];
                match (sub - 0x10) / 7 {
                    0 => (vec![], Some(ty), size),
                    1 => (vec![ty], None, size),
                    8 => (vec![ty, ty], Some(ty), size),
                    _ => (vec![ty], Some(ty), size),
                }
            }
            _ => return Ok(false),
        };
        let (m, at, offset) = self.memarg(size, true)?;
        let mut l = Vec::new();
        for &v in args.iter().rev() {
            l.push(self.pop(v)?);
        }
        let e = self.pop(at)?;
        self.with_memory(m, |c| {
            let l: Vec<usize> = l.iter().rev().map(|e| c.reg(e)).collect();
            let r = c.reg(&e);
            c.emit(Op::AtomicAddress, e.slot, r, size as usize, offset);
            let (x, y) = (l.first().copied().unwrap_or(0), l.get(1).copied().unwrap_or(0));
            let op = match sub {
                0 => Op::Notify,
                1 | 2 => Op::Wait,
                _ => Op::Atomic,
            };
            let imm = sub as u64 | (y as u64) << 16;
            match out {
                Some(ty) => c.define(ty, op, e.slot, x, imm),
                None => c.emit(op, 0, e.slot, x, imm),
            }
        });
        Ok(true)
    }
}
