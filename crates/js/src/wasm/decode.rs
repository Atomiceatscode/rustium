//! The binary format of modules.

use super::compile::{self, Code};
use super::types::*;
use std::cell::{OnceCell, RefCell};
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

pub type Result<T> = std::result::Result<T, String>;

pub struct Reader<'a> {
    pub bytes: &'a [u8],
    pub at: usize,
    pub end: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8], range: Range<usize>) -> Reader<'a> {
        Reader { bytes, at: range.start, end: range.end }
    }
    pub fn is_done(&self) -> bool {
        self.at >= self.end
    }
    fn short<T>(&self) -> Result<T> {
        Err(format!("unexpected end at offset {}", self.end))
    }
    pub fn peek(&self) -> Result<u8> {
        if self.at < self.end { Ok(self.bytes[self.at]) } else { self.short() }
    }
    #[inline]
    pub fn byte(&mut self) -> Result<u8> {
        if self.at >= self.end {
            return self.short();
        }
        self.at += 1;
        Ok(self.bytes[self.at - 1])
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.end - self.at {
            return self.short();
        }
        self.at += n;
        Ok(&self.bytes[self.at - n..self.at])
    }
    pub fn fixed<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }
    fn unsigned(&mut self, bits: u32) -> Result<u64> {
        let (mut v, mut shift) = (0u64, 0);
        loop {
            let b = self.byte()?;
            let left = bits - shift;
            if left < 7 && (b >> left != 0) {
                return Err(format!("invalid LEB128 number at offset {}", self.at - 1));
            }
            v |= (b as u64 & 0x7f) << shift;
            if b < 0x80 {
                return Ok(v);
            }
            shift += 7;
        }
    }
    fn signed(&mut self, bits: u32) -> Result<i64> {
        let (mut v, mut shift) = (0i64, 0);
        loop {
            let b = self.byte()?;
            let left = bits - shift;
            if left < 7 {
                // The bits that are too many must repeat the sign.
                let rest = ((b << 1) as i8) >> left;
                if b >= 0x80 || rest != 0 && rest != -1 {
                    return Err(format!("invalid LEB128 number at offset {}", self.at - 1));
                }
            }
            v |= (b as i64 & 0x7f) << shift;
            shift += 7;
            if b < 0x80 {
                return Ok(if shift < 64 { v << (64 - shift) >> (64 - shift) } else { v });
            }
        }
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(self.unsigned(32)? as u32)
    }
    pub fn u64(&mut self) -> Result<u64> {
        self.unsigned(64)
    }
    pub fn s32(&mut self) -> Result<i32> {
        Ok(self.signed(32)? as i32)
    }
    pub fn s33(&mut self) -> Result<i64> {
        self.signed(33)
    }
    pub fn s64(&mut self) -> Result<i64> {
        self.signed(64)
    }
    pub fn count(&mut self, max: usize) -> Result<usize> {
        let at = self.at;
        let n = self.u32()? as usize;
        if n > max { Err(format!("count of {n} at offset {at} exceeds the limit of {max}")) } else { Ok(n) }
    }
    pub fn flag(&mut self, what: &str) -> Result<bool> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            b => Err(format!("invalid {what} 0x{b:x} at offset {}", self.at - 1)),
        }
    }
    pub fn name(&mut self) -> Result<Rc<str>> {
        let (n, at) = (self.u32()? as usize, self.at);
        std::str::from_utf8(self.take(n)?).map(Rc::from).map_err(|_| format!("invalid UTF-8 string at offset {at}"))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Limits {
    pub min: u64,
    pub max: Option<u64>,
    pub shared: bool,
    pub wide: bool,
}
impl Limits {
    fn read(r: &mut Reader, memory: bool) -> Result<Limits> {
        let b = r.byte()?;
        if b > 7 || !memory && b & 2 != 0 {
            return Err(format!("invalid limits flags 0x{b:x} at offset {}", r.at - 1));
        }
        let (wide, shared) = (b & 4 != 0, b & 2 != 0);
        let one = |r: &mut Reader| if wide { r.u64() } else { r.u32().map(u64::from) };
        let min = one(r)?;
        let max = if b & 1 != 0 { Some(one(r)?) } else { None };
        if max.is_some_and(|m| m < min) {
            return Err("the maximum must not be below the minimum".into());
        }
        if shared && max.is_none() {
            return Err("shared memory must have a maximum defined".into());
        }
        Ok(Limits { min, max, shared, wide })
    }
    /// Whether something with these limits can stand for one with others.
    pub fn matches(&self, size: u64, wanted: &Limits) -> bool {
        self.wide == wanted.wide
            && self.shared == wanted.shared
            && size >= wanted.min
            && wanted.max.is_none_or(|w| self.max.is_some_and(|m| m <= w))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TableType {
    pub ty: Val,
    pub limits: Limits,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct GlobalType {
    pub ty: Val,
    pub mutable: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum External {
    Func(u32),
    Table(TableType),
    Memory(Limits),
    Global(GlobalType),
    Tag(u32),
}
impl External {
    pub fn name(&self) -> &'static str {
        match self {
            External::Func(_) => "function",
            External::Table(_) => "table",
            External::Memory(_) => "memory",
            External::Global(_) => "global",
            External::Tag(_) => "tag",
        }
    }
}

pub struct Import {
    pub module: Rc<str>,
    pub name: Rc<str>,
    pub kind: External,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Item {
    Func,
    Table,
    Memory,
    Global,
    Tag,
}
pub struct Export {
    pub name: Rc<str>,
    pub item: Item,
    pub index: u32,
}

/// An expression whose value is known when an instance is made.
pub enum Init {
    Value(u64),
    Func(u32),
    Code(Box<Code>),
}
pub enum Mode {
    Passive,
    Declared,
    Active(u32, Init),
}
pub struct Elem {
    pub ty: Val,
    pub items: Vec<Init>,
    pub mode: Mode,
}
pub struct Data {
    pub bytes: Range<usize>,
    pub mode: Mode,
}
pub struct Body {
    pub range: Range<usize>,
    pub code: OnceCell<Box<Code>>,
}

#[derive(Default)]
pub struct Module {
    pub bytes: Rc<[u8]>,
    /// The numbers of its types.
    pub types: Vec<u32>,
    pub imports: Vec<Import>,
    /// The types of all functions, those imported first. The same goes for
    /// the other lists.
    pub funcs: Vec<u32>,
    pub tables: Vec<TableType>,
    pub memories: Vec<Limits>,
    pub globals: Vec<GlobalType>,
    pub tags: Vec<u32>,
    /// How many of each are imported: functions, tables, memories, globals.
    pub outer: [usize; 4],
    pub table_inits: Vec<Option<Init>>,
    pub global_inits: Vec<Init>,
    pub exports: Vec<Export>,
    pub start: Option<u32>,
    pub elems: Vec<Elem>,
    pub datas: Vec<Data>,
    pub data_count: Option<u32>,
    pub bodies: Vec<Body>,
    pub customs: Vec<(Rc<str>, Range<usize>)>,
    /// Functions that code may make references to.
    pub declared: RefCell<HashSet<u32>>,
}

pub const PAGE: u64 = 65536;
pub const MAX_PAGES: u64 = 65536;
pub const MAX_PAGES_WIDE: u64 = 1 << 48;
pub const MAX_TABLE: u64 = 10_000_000;

impl Module {
    pub fn new(bytes: Rc<[u8]>, types: &mut Types) -> Result<Module> {
        let all = bytes.clone();
        let mut r = Reader::new(&all, 0..all.len());
        if r.take(4).ok() != Some(b"\0asm") {
            return Err("expected magic word 00 61 73 6d at offset 0".into());
        }
        if r.take(4).ok() != Some(&[1, 0, 0, 0]) {
            return Err("expected version 01 00 00 00 at offset 4".into());
        }
        let mut m = Module { bytes, ..Default::default() };
        let mut last = 0;
        let mut has_code = false;
        // The order of the sections, by their numbers.
        const ORDER: [u8; 14] = [0, 1, 2, 3, 4, 5, 7, 8, 9, 10, 12, 13, 11, 6];
        while !r.is_done() {
            let id = r.byte()?;
            let size = r.u32()? as usize;
            let start = r.at;
            r.take(size)?;
            let mut s = Reader::new(&all, start..start + size);
            if id == 0 {
                let name = s.name()?;
                m.customs.push((name, s.at..s.end));
                continue;
            }
            let Some(&place) = ORDER.get(id as usize) else { return Err(format!("unknown section code 0x{id:x}")) };
            if place <= last {
                return Err(format!("unexpected section 0x{id:x} at offset {start}"));
            }
            last = place;
            match id {
                1 => m.types = read_types(&mut s, types)?,
                2 => m.read_imports(&mut s, types)?,
                3 => {
                    for _ in 0..s.count(1_000_000)? {
                        let t = m.func_type(&mut s, types)?;
                        m.funcs.push(t);
                    }
                }
                4 => m.read_tables(&mut s, types)?,
                5 => {
                    for _ in 0..s.count(100_000)? {
                        let l = read_memory(&mut s)?;
                        m.memories.push(l);
                    }
                }
                6 => {
                    for _ in 0..s.count(1_000_000)? {
                        let g = m.global_type(&mut s)?;
                        let init = compile::constant(&m, types, &mut s, g.ty)?;
                        m.globals.push(g);
                        m.global_inits.push(init);
                    }
                }
                7 => m.read_exports(&mut s)?,
                8 => {
                    let i = s.u32()?;
                    let t = m.funcs.get(i as usize).and_then(|&t| types.func(t)).ok_or("start function out of bounds")?;
                    if !t.params.is_empty() || !t.results.is_empty() {
                        return Err("invalid start function: non-zero parameter or return count".into());
                    }
                    m.start = Some(i);
                }
                9 => m.read_elems(&mut s, types)?,
                10 => {
                    has_code = true;
                    let n = s.count(1_000_000)?;
                    if n != m.funcs.len() - m.outer[0] {
                        return Err(format!("function body count {n} mismatch ({} expected)", m.funcs.len() - m.outer[0]));
                    }
                    for _ in 0..n {
                        let size = s.count(7_654_321)?;
                        let at = s.at;
                        s.take(size)?;
                        m.bodies.push(Body { range: at..at + size, code: OnceCell::new() });
                    }
                }
                11 => m.read_data(&mut s, types)?,
                12 => m.data_count = Some(s.u32()?),
                _ => {
                    for _ in 0..s.count(1_000_000)? {
                        let t = m.tag_type(&mut s, types)?;
                        m.tags.push(t);
                    }
                }
            }
            if !s.is_done() {
                return Err(format!("section was shorter than expected size at offset {}", s.at));
            }
        }
        if !has_code && m.funcs.len() > m.outer[0] {
            return Err(format!("function count is {}, but code section is absent", m.funcs.len() - m.outer[0]));
        }
        if m.data_count.is_some_and(|n| n as usize != m.datas.len()) {
            return Err("data segments count does not match the data count section".into());
        }
        for i in 0..m.bodies.len() {
            compile::function(&m, types, i, false).map_err(|e| format!("Compiling function #{} failed: {e}", i + m.outer[0]))?;
        }
        Ok(m)
    }

    /// The compiled code of a function that the module defines.
    pub fn code(&self, types: &Types, i: usize) -> &Code {
        self.bodies[i].code.get_or_init(|| Box::new(compile::function(self, types, i, true).unwrap_or_default()))
    }

    pub fn reader(&self) -> TypeReader<'_> {
        TypeReader { known: &self.types, group: 0 }
    }
    fn func_type(&self, r: &mut Reader, types: &Types) -> Result<u32> {
        let i = r.u32()?;
        let t = self.reader().index(i)?;
        if types.func(t).is_none() {
            return Err(format!("type {i} is not a function type"));
        }
        Ok(t)
    }
    fn tag_type(&self, r: &mut Reader, types: &Types) -> Result<u32> {
        if r.byte()? != 0 {
            return Err(format!("invalid exception attribute at offset {}", r.at - 1));
        }
        let t = self.func_type(r, types)?;
        if types.func(t).is_some_and(|t| !t.results.is_empty()) {
            return Err("tag signature has non-void return".into());
        }
        Ok(t)
    }
    fn global_type(&self, r: &mut Reader) -> Result<GlobalType> {
        Ok(GlobalType { ty: self.reader().val(r)?, mutable: r.flag("mutability")? })
    }
    fn table_type(&self, r: &mut Reader) -> Result<TableType> {
        let ty = self.reader().reference(r)?;
        let limits = Limits::read(r, false)?;
        Ok(TableType { ty, limits })
    }
    fn read_imports(&mut self, r: &mut Reader, types: &Types) -> Result<()> {
        for _ in 0..r.count(1_000_000)? {
            let (module, name) = (r.name()?, r.name()?);
            let kind = match r.byte()? {
                0 => External::Func(self.func_type(r, types)?),
                1 => External::Table(self.table_type(r)?),
                2 => External::Memory(read_memory(r)?),
                3 => External::Global(self.global_type(r)?),
                4 => External::Tag(self.tag_type(r, types)?),
                b => return Err(format!("unknown import desc 0x{b:02x} at offset {}", r.at - 1)),
            };
            match kind {
                External::Func(t) => self.funcs.push(t),
                External::Table(t) => self.tables.push(t),
                External::Memory(l) => self.memories.push(l),
                External::Global(g) => self.globals.push(g),
                External::Tag(t) => self.tags.push(t),
            }
            self.imports.push(Import { module, name, kind });
        }
        self.outer = [self.funcs.len(), self.tables.len(), self.memories.len(), self.globals.len()];
        Ok(())
    }
    fn read_tables(&mut self, r: &mut Reader, types: &Types) -> Result<()> {
        for _ in 0..r.count(100_000)? {
            let init = r.peek()? == 0x40;
            if init {
                r.byte()?;
                if r.byte()? != 0 {
                    return Err(format!("invalid table definition at offset {}", r.at - 1));
                }
            }
            let t = self.table_type(r)?;
            let init = if init {
                Some(compile::constant(self, types, r, t.ty)?)
            } else if !t.ty.has_default() {
                return Err("a table of non-nullable references needs an initial value".into());
            } else {
                None
            };
            self.tables.push(t);
            self.table_inits.push(init);
        }
        Ok(())
    }
    fn read_exports(&mut self, r: &mut Reader) -> Result<()> {
        let mut names = HashSet::new();
        for _ in 0..r.count(1_000_000)? {
            let name = r.name()?;
            let (item, n) = match r.byte()? {
                0 => (Item::Func, self.funcs.len()),
                1 => (Item::Table, self.tables.len()),
                2 => (Item::Memory, self.memories.len()),
                3 => (Item::Global, self.globals.len()),
                4 => (Item::Tag, self.tags.len()),
                b => return Err(format!("invalid export kind 0x{b:02x} at offset {}", r.at - 1)),
            };
            let index = r.u32()?;
            if index as usize >= n {
                return Err(format!("export index {index} out of bounds ({n} entries)"));
            }
            if item == Item::Func {
                self.declared.borrow_mut().insert(index);
            }
            if !names.insert(name.clone()) {
                return Err(format!("Duplicate export name '{name}'"));
            }
            self.exports.push(Export { name, item, index });
        }
        Ok(())
    }
    fn table(&self, i: u32) -> Result<TableType> {
        self.tables.get(i as usize).copied().ok_or_else(|| format!("table index {i} out of bounds"))
    }
    fn read_elems(&mut self, r: &mut Reader, types: &Types) -> Result<()> {
        for _ in 0..r.count(10_000_000)? {
            let flags = r.u32()?;
            if flags > 7 {
                return Err(format!("illegal flag value {flags} for element segment"));
            }
            let (passive, explicit, exprs) = (flags & 1 != 0, flags & 2 != 0, flags & 4 != 0);
            let mut into = None;
            let mode = if passive {
                if explicit { Mode::Declared } else { Mode::Passive }
            } else {
                let i = if explicit { r.u32()? } else { 0 };
                let t = self.table(i)?;
                into = Some(t.ty);
                Mode::Active(i, compile::constant(self, types, r, if t.limits.wide { Val::I64 } else { Val::I32 })?)
            };
            let ty = if !passive && !explicit {
                if exprs { FUNCREF } else { Val::Ref(false, Heap::Func) }
            } else if exprs {
                self.reader().reference(r)?
            } else {
                if r.byte()? != 0 {
                    return Err(format!("illegal element kind at offset {}", r.at - 1));
                }
                Val::Ref(false, Heap::Func)
            };
            if into.is_some_and(|t| !types.matches(ty, t)) {
                return Err("element segment type does not match the type of its table".into());
            }
            let n = r.count(MAX_TABLE as usize)?;
            let mut items = Vec::new();
            for _ in 0..n {
                items.push(if exprs {
                    compile::constant(self, types, r, ty)?
                } else {
                    let i = r.u32()?;
                    if i as usize >= self.funcs.len() {
                        return Err(format!("function index {i} out of bounds"));
                    }
                    self.declared.borrow_mut().insert(i);
                    Init::Func(i)
                });
            }
            self.elems.push(Elem { ty, items, mode });
        }
        Ok(())
    }
    fn read_data(&mut self, r: &mut Reader, types: &Types) -> Result<()> {
        for _ in 0..r.count(100_000)? {
            let flags = r.u32()?;
            let mode = match flags {
                1 => Mode::Passive,
                0 | 2 => {
                    let i = if flags == 2 { r.u32()? } else { 0 };
                    let m = self.memories.get(i as usize).ok_or_else(|| format!("invalid memory index {i} for data segment"))?;
                    Mode::Active(i, compile::constant(self, types, r, if m.wide { Val::I64 } else { Val::I32 })?)
                }
                _ => return Err(format!("illegal flag value {flags} for data segment")),
            };
            let n = r.u32()? as usize;
            let at = r.at;
            r.take(n)?;
            self.datas.push(Data { bytes: at..at + n, mode });
        }
        Ok(())
    }
}

fn read_memory(r: &mut Reader) -> Result<Limits> {
    let l = Limits::read(r, true)?;
    let max = if l.wide { MAX_PAGES_WIDE } else { MAX_PAGES };
    if l.min > max || l.max.is_some_and(|m| m > max) {
        return Err(format!("memory size exceeds the limit of {max} pages"));
    }
    Ok(l)
}
