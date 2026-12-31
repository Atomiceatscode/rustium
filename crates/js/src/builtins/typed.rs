//! Binary data: `ArrayBuffer`, typed arrays, `DataView` and `Atomics`.

use crate::shared::{self, Block};
use std::sync::Arc;
use std::time::{Duration, Instant};
use crate::atoms as a;
use crate::bigint::BigInt;
use crate::interp::Line;
use crate::heap::*;
use crate::number;
use crate::string::Str;
use crate::vm::*;
use std::cmp::Ordering;
use std::rc::Rc;
use ElemType::*;

const TYPES: [(ElemType, &str, P); 12] = [
    (I8, "Int8", P::Int8Array),
    (U8, "Uint8", P::Uint8Array),
    (U8Clamped, "Uint8Clamped", P::Uint8ClampedArray),
    (I16, "Int16", P::Int16Array),
    (U16, "Uint16", P::Uint16Array),
    (I32, "Int32", P::Int32Array),
    (U32, "Uint32", P::Uint32Array),
    (F16, "Float16", P::Float16Array),
    (F32, "Float32", P::Float32Array),
    (F64, "Float64", P::Float64Array),
    (I64, "BigInt64", P::BigInt64Array),
    (U64, "BigUint64", P::BigUint64Array),
];
/// Longer buffers fail to allocate.
const MAX_BYTES: f64 = 4294967296.0;

impl ElemType {
    pub fn size(self) -> usize {
        match self {
            I8 | U8 | U8Clamped => 1,
            I16 | U16 | F16 => 2,
            I32 | U32 | F32 => 4,
            F64 | I64 | U64 => 8,
        }
    }
    pub fn is_big(self) -> bool {
        matches!(self, I64 | U64)
    }
    fn index(self) -> usize {
        TYPES.iter().position(|t| t.0 == self).unwrap_or(0)
    }
    fn name(self) -> String {
        format!("{}Array", TYPES[self.index()].1)
    }
}

pub fn f16_to_f64(h: u16) -> f64 {
    let (sign, e, m) = (if h >> 15 == 1 { -1.0 } else { 1.0 }, (h >> 10 & 31) as i32, (h & 1023) as f64);
    sign * match e {
        0 => m * 2f64.powi(-24),
        31 if m == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1024.0 + m) * 2f64.powi(e - 25),
    }
}
pub fn f64_to_f16(n: f64) -> u16 {
    let sign = if n.is_sign_negative() { 0x8000 } else { 0 };
    let a = n.abs();
    if n.is_nan() {
        return 0x7e00;
    }
    if a >= 65520.0 {
        return sign | 0x7c00;
    }
    if a < 2f64.powi(-14) {
        // Subnormal. A carry gives the smallest normal number.
        return sign | (a * 2f64.powi(24)).round_ties_even() as u16;
    }
    let e = ((a.to_bits() >> 52) as i32) - 1023;
    let m = (a * 2f64.powi(10 - e)).round_ties_even() as u32;
    sign | (((e + 14) as u32) * 1024 + m) as u16
}

type Raw = [u8; 8];

impl Vm {
    fn from_raw(&mut self, ty: ElemType, r: Raw) -> Value {
        let n = match ty {
            I8 => r[0] as i8 as f64,
            U8 | U8Clamped => r[0] as f64,
            I16 => i16::from_le_bytes([r[0], r[1]]) as f64,
            U16 => u16::from_le_bytes([r[0], r[1]]) as f64,
            F16 => f16_to_f64(u16::from_le_bytes([r[0], r[1]])),
            I32 => i32::from_le_bytes([r[0], r[1], r[2], r[3]]) as f64,
            U32 => u32::from_le_bytes([r[0], r[1], r[2], r[3]]) as f64,
            F32 => f32::from_le_bytes([r[0], r[1], r[2], r[3]]) as f64,
            F64 => f64::from_le_bytes(r),
            I64 => return self.heap.new_big(Rc::new(BigInt::from_i64(i64::from_le_bytes(r)))),
            U64 => return self.heap.new_big(Rc::new(BigInt::from_u64(u64::from_le_bytes(r)))),
        };
        Value::Num(n)
    }

    /// Converts a value to the bytes of an element, in little-endian order.
    fn to_raw(&mut self, ty: ElemType, v: Value) -> Res<Raw> {
        if ty.is_big() {
            return Ok(self.to_bigint(v)?.low_u64().to_le_bytes());
        }
        let n = if let Value::Num(n) = v { n } else { self.to_number(v)? };
        Ok(number_to_raw(ty, n))
    }

    fn buffer(&self, o: ObjId) -> Option<&Buffer> {
        match &self.heap[o].kind {
            Kind::Buffer(b) => Some(b),
            _ => None,
        }
    }
    fn buffer_mut(&mut self, o: ObjId) -> Option<&mut Buffer> {
        match &mut self.heap[o].kind {
            Kind::Buffer(b) => Some(b),
            _ => None,
        }
    }
    /// The bytes of an `ArrayBuffer`, unless detached.
    pub fn bytes(&self, o: ObjId) -> Option<&Vec<u8>> {
        self.buffer(o)?.bytes()
    }
    pub fn bytes_mut(&mut self, o: ObjId) -> Option<&mut Vec<u8>> {
        self.buffer_mut(o).filter(|b| !b.fixed)?.bytes_mut()
    }
    /// Whether an array or `DataView` shows a buffer that never changes.
    pub(crate) fn is_immutable(&self, o: ObjId) -> bool {
        self.view(o).and_then(|t| self.buffer(t.buffer)).is_some_and(|b| b.fixed)
    }
    fn check_writable(&mut self, o: ObjId) -> Res<()> {
        if self.is_immutable(o) {
            return Err(self.type_error("Cannot write to an immutable ArrayBuffer"));
        }
        Ok(())
    }
    pub(crate) fn is_resizable(&self, buffer: ObjId) -> bool {
        self.buffer(buffer).is_some_and(|b| b.max.is_some())
    }

    fn view(&self, o: ObjId) -> Option<&TypedArray> {
        match &self.heap[o].kind {
            Kind::TypedArray(t) | Kind::DataView(t) => Some(t),
            _ => None,
        }
    }
    /// The number of elements of a typed array or `DataView`, or nothing if its
    /// buffer has become too short.
    fn view_len(&self, o: ObjId) -> Option<usize> {
        let t = self.view(o)?;
        let total = self.bytes(t.buffer)?.len();
        match t.len {
            Some(n) => (t.offset + n * t.ty.size() <= total).then_some(n),
            None => (t.offset <= total).then(|| (total - t.offset) / t.ty.size()),
        }
    }
    pub(crate) fn typed_len(&self, o: ObjId) -> usize {
        self.view_len(o).unwrap_or(0)
    }
    pub fn is_out_of_bounds(&self, o: ObjId) -> bool {
        self.view_len(o).is_none()
    }
    /// Whether an index that is any number refers to an element.
    pub(crate) fn typed_has(&self, o: ObjId, i: f64) -> bool {
        i.trunc() == i && !(i == 0.0 && i.is_sign_negative()) && i >= 0.0 && i < self.typed_len(o) as f64
    }
    /// The buffer's bytes, the type and the place of an element, if the array
    /// has a fixed length and its buffer too.
    #[inline(always)]
    fn typed_place(&self, o: ObjId, i: usize) -> Option<(ObjId, ElemType, usize)> {
        let Kind::TypedArray(t) = &self.heap[o].kind else { return None };
        (i < t.len?).then(|| (t.buffer, t.ty, t.offset + i * t.ty.size()))
    }
    /// Stores a number in the usual case. False if it takes more than that.
    #[inline]
    pub(crate) fn typed_store(&mut self, o: ObjId, i: usize, v: f64) -> bool {
        let Some((buffer, ty, at)) = self.typed_place(o, i) else { return false };
        let Kind::Buffer(b) = &mut self.heap[buffer].kind else { return false };
        let (None, false, Some(data)) = (b.max, b.fixed, &mut b.data) else { return false };
        let int = crate::number::to_int32;
        macro_rules! put {
            ($v:expr) => {{
                let raw = $v.to_le_bytes();
                match data.get_mut(at..at + raw.len()) {
                    Some(to) => to.copy_from_slice(&raw),
                    None => return false,
                }
            }};
        }
        match ty {
            I8 | U8 => put!(int(v) as u8),
            I16 | U16 => put!(int(v) as u16),
            I32 | U32 => put!(int(v)),
            F32 => put!(v as f32),
            F64 => put!(v),
            _ => return false,
        }
        true
    }
    pub(crate) fn typed_load(&self, o: ObjId, i: usize) -> Option<f64> {
        let (buffer, ty, at) = self.typed_place(o, i)?;
        let Kind::Buffer(b) = &self.heap[buffer].kind else { return None };
        let (None, Some(data)) = (b.max, &b.data) else { return None };
        macro_rules! get {
            ($t:ty) => {
                <$t>::from_le_bytes(data.get(at..at + size_of::<$t>())?.try_into().ok()?) as f64
            };
        }
        Some(match ty {
            U8 | U8Clamped => *data.get(at)? as f64,
            I8 => get!(i8),
            I16 => get!(i16),
            U16 => get!(u16),
            I32 => get!(i32),
            U32 => get!(u32),
            F32 => get!(f32),
            F64 => get!(f64),
            _ => return None,
        })
    }
    pub(crate) fn typed_get(&mut self, o: ObjId, i: usize) -> Option<Value> {
        if let Some(n) = self.typed_load(o, i) {
            return Some(Value::Num(n));
        }
        if i >= self.typed_len(o) {
            return None;
        }
        let t = self.view(o)?;
        let (ty, size) = (t.ty, t.ty.size());
        let at = t.offset + i * size;
        let data = self.bytes(t.buffer)?;
        if size == 1 {
            let b = data[at];
            return Some(Value::Num(if ty == I8 { b as i8 as f64 } else { b as f64 }));
        }
        let mut raw = [0; 8];
        raw[..size].copy_from_slice(&data[at..at + size]);
        Some(self.from_raw(ty, raw))
    }
    /// Stores an element, or does nothing if there is no such index.
    pub(crate) fn typed_set(&mut self, o: ObjId, i: f64, v: Value) -> Res<()> {
        let Some(ty) = self.view(o).map(|t| t.ty) else { return Ok(()) };
        let raw = self.to_raw(ty, v)?;
        if self.typed_has(o, i) {
            self.store(o, i as usize, raw);
        }
        Ok(())
    }
    fn store(&mut self, o: ObjId, i: usize, raw: Raw) {
        let Some(t) = self.view(o) else { return };
        let (size, buffer) = (t.ty.size(), t.buffer);
        let at = t.offset + i * size;
        if let Some(data) = self.bytes_mut(buffer) {
            if let Some(to) = data.get_mut(at..at + size) {
                to.copy_from_slice(&raw[..size]);
            }
        }
    }

    pub fn new_buffer(&mut self, data: Vec<u8>) -> ObjId {
        self.heap.allocated += data.len();
        self.new_kind(P::ArrayBuffer, Kind::Buffer(Box::new(Buffer::new(data, None))))
    }
    /// A buffer over memory that other threads may have too. Without `max` it
    /// stays as long as it is.
    pub fn new_shared_buffer(&mut self, block: Arc<Block>, len: usize, max: Option<usize>, pinned: bool) -> ObjId {
        let mut b = Buffer::shared(block, len, max);
        b.pinned = pinned;
        let o = self.new_kind(P::SharedArrayBuffer, Kind::Buffer(Box::new(b)));
        self.heap[o].extensible = !pinned;
        o
    }
    /// The shared memory of a buffer, its length and maximum, and whether it
    /// belongs to WebAssembly.
    pub fn shared_block(&self, v: Value) -> Option<(Arc<Block>, usize, Option<usize>, bool)> {
        let b = self.buffer(v.as_obj()?)?;
        Some((b.block.clone()?, b.bytes()?.len(), b.max, b.pinned))
    }
    /// Settles the promises of `Atomics.waitAsync` that are done, and says
    /// when to look again.
    pub fn settle_waits(&mut self) -> Option<Instant> {
        let mut next = None;
        let now = Instant::now();
        for w in std::mem::take(&mut self.waits) {
            let done = w.waiter.outcome().or_else(|| w.until.is_some_and(|t| t <= now).then(|| w.waiter.give_up()));
            let Some(woken) = done else {
                next = next.into_iter().chain(w.until).min();
                self.waits.push(w);
                continue;
            };
            let before = self.switch(w.realm);
            let v = self.new_str(if woken { "ok" } else { "timed-out" });
            self.resolve_promise(w.promise, v);
            self.switch(before);
        }
        next
    }
    /// When the first `Atomics.waitAsync` gives up.
    pub fn next_wait(&self) -> Option<Instant> {
        self.waits.iter().filter_map(|w| w.until).min()
    }
    /// Whether some `Atomics.waitAsync` goes on.
    pub fn is_waiting(&self) -> bool {
        !self.waits.is_empty()
    }
    /// Waits until another thread wakes this one. Nothing if the program was
    /// told to stop meanwhile, or else whether it was woken.
    pub(crate) fn sleep(&mut self, w: &Arc<shared::Waiter>, until: Option<Instant>) -> Option<bool> {
        loop {
            if let Some(woken) = w.outcome() {
                return Some(woken);
            }
            let left = until.map_or(Duration::MAX, |t| t.saturating_duration_since(Instant::now()));
            if left.is_zero() {
                return Some(w.give_up());
            }
            std::thread::park_timeout(left.min(Duration::from_millis(20)));
            if self.hooks.tick.is_some_and(|f| !f(self)) {
                w.give_up();
                return None;
            }
        }
    }
    /// A typed array over a whole buffer.
    pub fn new_typed_array(&mut self, ty: ElemType, buffer: ObjId) -> ObjId {
        let len = self.bytes(buffer).map_or(0, Vec::len) / ty.size();
        let t = TypedArray { ty, buffer, offset: 0, len: Some(len) };
        self.new_kind(TYPES[ty.index()].2, Kind::TypedArray(Box::new(t)))
    }
    /// The bytes a buffer or view shows, for functions that take either.
    pub fn view_bytes(&self, v: Value) -> Option<Vec<u8>> {
        let o = v.as_obj()?;
        if let Some(b) = self.buffer(o) {
            return Some(b.bytes().cloned().unwrap_or_default());
        }
        let t = self.view(o)?;
        let n = self.typed_len(o) * t.ty.size();
        Some(self.bytes(t.buffer).map_or(Vec::new(), |b| b[t.offset..t.offset + n].to_vec()))
    }
    /// Says whether scripts may move the bytes of a buffer elsewhere.
    pub fn pin_buffer(&mut self, v: Value, pinned: bool) {
        if let Some(b) = v.as_obj().and_then(|o| self.buffer_mut(o)) {
            b.pinned = pinned;
        }
    }
    /// The buffer behind a view, and the range of bytes it covers.
    pub fn view_range(&self, v: Value) -> Option<(ObjId, std::ops::Range<usize>)> {
        let o = v.as_obj()?;
        if let Some(b) = self.buffer(o) {
            return Some((o, 0..b.bytes().map_or(0, Vec::len)));
        }
        let t = self.view(o)?;
        let n = self.typed_len(o) * t.ty.size();
        Some((t.buffer, t.offset..t.offset + n))
    }
    pub fn elem_type(&self, o: ObjId) -> Option<ElemType> {
        match &self.heap[o].kind {
            Kind::TypedArray(t) => Some(t.ty),
            _ => None,
        }
    }

    fn allocate(&mut self, n: f64) -> Res<Vec<u8>> {
        if n > MAX_BYTES {
            return Err(self.range_error("Array buffer allocation failed"));
        }
        let mut v = Vec::new();
        if v.try_reserve_exact(n as usize).is_err() {
            return Err(self.range_error("Array buffer allocation failed"));
        }
        v.resize(n as usize, 0);
        self.heap.allocated += n as usize;
        Ok(v)
    }
}

fn number_to_raw(ty: ElemType, n: f64) -> Raw {
    let mut out = [0; 8];
    match ty {
        U8Clamped => out[0] = n.clamp(0.0, 255.0).round_ties_even() as u8,
        I8 | U8 | I16 | U16 | I32 | U32 => out[..4].copy_from_slice(&number::to_int32(n).to_le_bytes()),
        F16 => out[..2].copy_from_slice(&f64_to_f16(n).to_le_bytes()),
        F32 => out[..4].copy_from_slice(&(n as f32).to_le_bytes()),
        _ => out = n.to_le_bytes(),
    }
    out
}

pub fn install(vm: &mut Vm) {
    buffers(vm);
    arrays(vm);
    data_view(vm);
    atomics(vm);
}

// ---- ArrayBuffer ------------------------------------------------------

fn new_buffer(vm: &mut Vm, args: &[Value], shared: bool) -> Res {
    let name = if shared { "SharedArrayBuffer" } else { "ArrayBuffer" };
    let Value::Obj(t) = vm.new_target else { return Err(vm.type_error(format!("Constructor {name} requires 'new'"))) };
    let n = vm.to_integer(arg(args, 0))?;
    if !(0.0..=crate::convert::MAX_SAFE).contains(&n) {
        return Err(vm.range_error("Array buffer allocation failed"));
    }
    let mut max = None;
    if let Value::Obj(o) = arg(args, 1) {
        let k = vm.heap.key("maxByteLength");
        let m = vm.get(o, k)?;
        if !m.is_undefined() {
            let m = vm.to_integer(m)?;
            if !(0.0..=crate::convert::MAX_SAFE).contains(&m) || n > m {
                return Err(vm.range_error(format!("Invalid array buffer max length")));
            }
            max = Some(m);
        }
    }
    let p = vm.proto_from(Value::Obj(t), if shared { P::SharedArrayBuffer } else { P::ArrayBuffer })?;
    if max.is_some_and(|m| m > MAX_BYTES) {
        return Err(vm.range_error("Array buffer allocation failed"));
    }
    let max = max.map(|m| m as usize);
    let b = if shared {
        let block = Some(n).filter(|&n| n <= MAX_BYTES).and_then(|n| Block::new(n as usize, max.unwrap_or(0)));
        let Some(block) = block else { return Err(vm.range_error("Array buffer allocation failed")) };
        vm.heap.allocated += n as usize;
        Buffer::shared(block, n as usize, max)
    } else {
        Buffer::new(vm.allocate(n)?, max)
    };
    Ok(Value::Obj(vm.new_with(Some(p), Kind::Buffer(Box::new(b)))))
}

fn this_buffer(vm: &mut Vm, this: Value, shared: bool, name: &str) -> Res<ObjId> {
    if let Value::Obj(o) = this {
        if vm.buffer(o).is_some_and(|b| b.shared == shared) {
            return Ok(o);
        }
    }
    let class = if shared { "SharedArrayBuffer" } else { "ArrayBuffer" };
    vm.incompatible(&format!("{class}.prototype.{name}"), this)
}
fn detached<T>(vm: &mut Vm, name: &str) -> Res<T> {
    Err(vm.type_error(format!("Cannot perform {name} on a detached ArrayBuffer")))
}

fn slice_buffer(vm: &mut Vm, this: Value, args: &[Value], shared: bool) -> Res {
    let class = if shared { "SharedArrayBuffer" } else { "ArrayBuffer" };
    let name = format!("{class}.prototype.slice");
    let o = this_buffer(vm, this, shared, "slice")?;
    let Some(n) = vm.bytes(o).map(Vec::len) else { return detached(vm, &name) };
    let from = vm.relative(arg(args, 0), n as f64, 0.0)?;
    let to = vm.relative(arg(args, 1), n as f64, n as f64)?;
    let len = (to - from).max(0.0);
    let default = vm.p(if shared { P::SharedArrayBuffer } else { P::ArrayBuffer });
    let default = vm.slot(default, a::CONSTRUCTOR.into()).and_then(|p| p.value.as_obj());
    let ctor = if shared { default.unwrap_or(o) } else { vm.p(P::ArrayBufferCtor) };
    let c = vm.species_constructor(o, ctor)?;
    let new = vm.construct(c, &[Value::Num(len)], c)?;
    if !vm.buffer(new).is_some_and(|b| b.shared == shared) {
        return vm.incompatible(&name, Value::Obj(new));
    }
    if new == o {
        return Err(vm.type_error("ArrayBuffer subclass returned this from species constructor"));
    }
    let Some(size) = vm.bytes(new).map(Vec::len) else { return detached(vm, &name) };
    if (size as f64) < len {
        return Err(vm.type_error("Species constructor returned a too small ArrayBuffer"));
    }
    if vm.buffer(new).is_some_and(|b| b.fixed) {
        return Err(vm.type_error("Species constructor returned an immutable ArrayBuffer"));
    }
    let Some(data) = vm.bytes(o) else { return detached(vm, &name) };
    // The buffer may have shrunk meanwhile.
    let from = (from as usize).min(data.len());
    let part = data[from..(from + len as usize).min(data.len())].to_vec();
    if let Some(d) = vm.bytes_mut(new) {
        d[..part.len()].copy_from_slice(&part);
    }
    Ok(Value::Obj(new))
}

fn resize(vm: &mut Vm, this: Value, args: &[Value], shared: bool) -> Res {
    let name = if shared { "grow" } else { "resize" };
    let o = this_buffer(vm, this, shared, name)?;
    let Some(max) = vm.buffer(o).and_then(|b| b.max) else {
        return vm.incompatible(&format!("{}ArrayBuffer.prototype.{name}", if shared { "Shared" } else { "" }), this);
    };
    let n = vm.to_index(arg(args, 0))?;
    let Some(old) = vm.bytes(o).map(Vec::len) else { return detached(vm, "ArrayBuffer.prototype.resize") };
    if n > max as f64 || shared && n < old as f64 {
        return Err(vm.range_error(format!("ArrayBuffer.prototype.{name}: Invalid length parameter")));
    }
    if vm.buffer(o).is_some_and(|b| b.pinned) && (n < old as f64 || n % 65536.0 != 0.0) {
        return Err(vm.range_error(format!("ArrayBuffer.prototype.{name}: The memory can only grow by whole pages")));
    }
    vm.heap.allocated += (n as usize).saturating_sub(old);
    if let Some(b) = vm.buffer(o).and_then(|b| b.block.clone()) {
        if b.grow(|old| (n as usize >= old).then_some(n as usize)).is_none() {
            return Err(vm.range_error(format!("SharedArrayBuffer.prototype.{name}: Invalid length parameter")));
        }
        return Ok(Value::Undefined);
    }
    if let Some(d) = vm.bytes_mut(o) {
        d.resize(n as usize, 0);
    }
    Ok(Value::Undefined)
}

fn transfer(vm: &mut Vm, this: Value, args: &[Value], fixed: bool, immutable: bool) -> Res {
    let o = this_buffer(vm, this, false, "transfer")?;
    let n = if arg(args, 0).is_undefined() { None } else { Some(vm.to_index(args[0])?) };
    let Some(old) = vm.bytes(o).map(Vec::len) else { return detached(vm, "ArrayBuffer.prototype.transfer") };
    if vm.buffer(o).is_some_and(|b| b.fixed) {
        return Err(vm.type_error("Cannot transfer an immutable ArrayBuffer"));
    }
    if vm.buffer(o).is_some_and(|b| b.pinned) {
        return Err(vm.type_error("Cannot perform ArrayBuffer.prototype.transfer on a WebAssembly memory"));
    }
    let n = n.unwrap_or(old as f64);
    let max = vm.buffer(o).and_then(|b| b.max).filter(|_| !fixed);
    if n > MAX_BYTES || max.is_some_and(|m| n > m as f64) {
        return Err(vm.range_error("Array buffer allocation failed"));
    }
    let mut data = vm.buffer_mut(o).and_then(|b| b.data.take()).unwrap_or_default();
    data.resize(n as usize, 0);
    let mut b = Buffer::new(data, max);
    b.fixed = immutable;
    Ok(Value::Obj(vm.new_kind(P::ArrayBuffer, Kind::Buffer(Box::new(b)))))
}

fn buffers(vm: &mut Vm) {
    let p = vm.new_proto(P::ArrayBuffer, P::Object);
    let c = vm.class("ArrayBuffer", 1, |vm, _, args| new_buffer(vm, args, false), P::ArrayBuffer);
    vm.set_intrinsic(P::ArrayBufferCtor, c);
    vm.method(c, "isView", 1, |vm, _, args| {
        Ok(matches!(arg(args, 0), Value::Obj(o) if vm.view(o).is_some()).into())
    });
    vm.species(c);
    vm.getter(p, "byteLength", |vm, this, _| {
        let o = this_buffer(vm, this, false, "byteLength")?;
        Ok(Value::Num(vm.bytes(o).map_or(0, Vec::len) as f64))
    });
    vm.getter(p, "maxByteLength", |vm, this, _| {
        let o = this_buffer(vm, this, false, "maxByteLength")?;
        let Some(n) = vm.bytes(o).map(Vec::len) else { return Ok(Value::Num(0.0)) };
        Ok(Value::Num(vm.buffer(o).and_then(|b| b.max).unwrap_or(n) as f64))
    });
    vm.getter(p, "resizable", |vm, this, _| {
        let o = this_buffer(vm, this, false, "resizable")?;
        Ok(vm.is_resizable(o).into())
    });
    vm.getter(p, "detached", |vm, this, _| {
        let o = this_buffer(vm, this, false, "detached")?;
        Ok(vm.bytes(o).is_none().into())
    });
    vm.method(p, "slice", 2, |vm, this, args| slice_buffer(vm, this, args, false));
    vm.method(p, "resize", 1, |vm, this, args| resize(vm, this, args, false));
    vm.method(p, "transfer", 0, |vm, this, args| transfer(vm, this, args, false, false));
    vm.method(p, "transferToFixedLength", 0, |vm, this, args| transfer(vm, this, args, true, false));
    vm.method(p, "transferToImmutable", 0, |vm, this, args| transfer(vm, this, args, true, true));
    vm.method(p, "sliceToImmutable", 2, |vm, this, args| {
        let o = this_buffer(vm, this, false, "sliceToImmutable")?;
        let Some(n) = vm.bytes(o).map(|b| b.len() as f64) else { return detached(vm, "sliceToImmutable") };
        let from = vm.relative(arg(args, 0), n, 0.0)?;
        let to = vm.relative(arg(args, 1), n, n)?;
        let Some(data) = vm.bytes(o) else { return detached(vm, "sliceToImmutable") };
        if (data.len() as f64) < to {
            return Err(vm.range_error("The ArrayBuffer became too short"));
        }
        let data = data[from as usize..to.max(from) as usize].to_vec();
        let new = vm.new_buffer(data);
        if let Some(b) = vm.buffer_mut(new) {
            b.fixed = true;
        }
        Ok(Value::Obj(new))
    });
    vm.getter(p, "immutable", |vm, this, _| {
        let o = this_buffer(vm, this, false, "immutable")?;
        Ok(vm.buffer(o).is_some_and(|b| b.fixed).into())
    });
    vm.tag(p, "ArrayBuffer");

    let p = vm.new_proto(P::SharedArrayBuffer, P::Object);
    let c = vm.class("SharedArrayBuffer", 1, |vm, _, args| new_buffer(vm, args, true), P::SharedArrayBuffer);
    vm.species(c);
    vm.getter(p, "byteLength", |vm, this, _| {
        let o = this_buffer(vm, this, true, "byteLength")?;
        Ok(Value::Num(vm.bytes(o).map_or(0, Vec::len) as f64))
    });
    vm.getter(p, "maxByteLength", |vm, this, _| {
        let o = this_buffer(vm, this, true, "maxByteLength")?;
        let n = vm.bytes(o).map_or(0, Vec::len);
        Ok(Value::Num(vm.buffer(o).and_then(|b| b.max).unwrap_or(n) as f64))
    });
    vm.getter(p, "growable", |vm, this, _| {
        let o = this_buffer(vm, this, true, "growable")?;
        Ok(vm.is_resizable(o).into())
    });
    vm.method(p, "slice", 2, |vm, this, args| slice_buffer(vm, this, args, true));
    vm.method(p, "grow", 1, |vm, this, args| resize(vm, this, args, true));
    vm.tag(p, "SharedArrayBuffer");
}

// ---- construction of typed arrays -------------------------------------

/// The constructor of a kind of typed array.
fn ctor_of(vm: &Vm, ty: ElemType) -> ObjId {
    vm.typed_ctors[ty.index()]
}

fn construct(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let Value::Num(i) = vm.captured(0) else { return Ok(Value::Undefined) };
    let (ty, _, proto) = TYPES[i as usize];
    let target = vm.new_target;
    if target.is_undefined() {
        return Err(vm.type_error(format!("Constructor {} requires 'new'", ty.name())));
    }
    let size = ty.size();
    let make = |vm: &mut Vm, p: ObjId, buffer: ObjId, offset: usize, len: Option<usize>| {
        let t = TypedArray { ty, buffer, offset, len };
        Ok(Value::Obj(vm.new_with(Some(p), Kind::TypedArray(Box::new(t)))))
    };
    let Value::Obj(source) = arg(args, 0) else {
        let n = vm.to_integer(arg(args, 0))?;
        if !(0.0..=crate::convert::MAX_SAFE).contains(&n) {
            return Err(vm.range_error(format!("Invalid typed array length: {}", number::to_string(n))));
        }
        let p = vm.proto_from(target, proto)?;
        let b = allocate_elements(vm, ty, n)?;
        return make(vm, p, b, 0, Some(n as usize));
    };
    let p = vm.proto_from(target, proto)?;
    vm.keep(Value::Obj(p));
    if vm.buffer(source).is_some() {
        let offset = vm.to_index(arg(args, 1))?;
        if offset % size as f64 != 0.0 {
            return Err(vm.range_error(format!("start offset of {} should be a multiple of {size}", ty.name())));
        }
        let len = if arg(args, 2).is_undefined() { None } else { Some(vm.to_index(args[2])?) };
        let Some(total) = vm.bytes(source).map(|b| b.len() as f64) else { return detached(vm, "Construct") };
        let len = match len {
            Some(n) => {
                if offset + n * size as f64 > total {
                    return Err(vm.range_error(format!("Invalid typed array length: {}", number::to_string(n))));
                }
                Some(n as usize)
            }
            None if vm.is_resizable(source) => {
                if offset > total {
                    return Err(vm.range_error(format!("Start offset {offset} is outside the bounds of the buffer")));
                }
                None
            }
            None => {
                if total % size as f64 != 0.0 {
                    return Err(vm.range_error(format!("byte length of {} should be a multiple of {size}", ty.name())));
                }
                if offset > total {
                    return Err(vm.range_error(format!("Start offset {offset} is outside the bounds of the buffer")));
                }
                Some((total - offset) as usize / size)
            }
        };
        return make(vm, p, source, offset as usize, len);
    }
    if let Some(from) = vm.elem_type(source) {
        let Some(n) = vm.view_len(source) else { return detached(vm, "Construct") };
        let b = allocate_elements(vm, ty, n as f64)?;
        if from.is_big() != ty.is_big() {
            return Err(vm.type_error("Cannot mix BigInt and other types, use explicit conversions"));
        }
        let new = make(vm, p, b, 0, Some(n))?;
        if let Value::Obj(o) = new {
            copy(vm, source, 0, o, 0, n)?;
        }
        return Ok(new);
    }
    let items = match vm.get_method(args[0], PropKey::Sym(SYM_ITERATOR))? {
        Some(m) => {
            if vm.is_plain_array(source) {
                vm.iter_collect(args[0])?
            } else {
                let mut it = vm.iter_from(args[0], m)?;
                let mut out = Vec::new();
                while let Some(v) = vm.iter_step(&mut it)? {
                    vm.keep(v);
                    out.push(v);
                }
                out
            }
        }
        None => {
            // An array-like object is read while it is copied.
            let n = vm.length_of(source)?;
            let b = allocate_elements(vm, ty, n)?;
            let new = make(vm, p, b, 0, Some(n as usize))?;
            if let Value::Obj(o) = new {
                for i in 0..n as usize {
                    let v = vm.at_index(source, i as f64)?;
                    vm.typed_set(o, i as f64, v)?;
                }
            }
            return Ok(new);
        }
    };
    let b = allocate_elements(vm, ty, items.len() as f64)?;
    let new = make(vm, p, b, 0, Some(items.len()))?;
    if let Value::Obj(o) = new {
        for (i, v) in items.into_iter().enumerate() {
            vm.typed_set(o, i as f64, v)?;
        }
    }
    Ok(new)
}

fn allocate_elements(vm: &mut Vm, ty: ElemType, n: f64) -> Res<ObjId> {
    if n * ty.size() as f64 > MAX_BYTES {
        return Err(vm.range_error(format!("Invalid typed array length: {}", number::to_string(n))));
    }
    let data = vm.allocate(n * ty.size() as f64)?;
    Ok(vm.new_kind(P::ArrayBuffer, Kind::Buffer(Box::new(Buffer::new(data, None)))))
}

/// Copies elements between typed arrays of the same content type.
fn copy(vm: &mut Vm, from: ObjId, start: usize, to: ObjId, at: usize, n: usize) -> Res<()> {
    let (Some(x), Some(y)) = (vm.elem_type(from), vm.elem_type(to)) else { return Ok(()) };
    if x == y {
        let size = x.size();
        if start >= vm.typed_len(from) {
            return Ok(());
        }
        let n = n.min(vm.typed_len(from).saturating_sub(start)).min(vm.typed_len(to).saturating_sub(at)) * size;
        let (Some(a), Some(b)) = (vm.view(from), vm.view(to)) else { return Ok(()) };
        let (fb, fo, tb, to) = (a.buffer, a.offset + start * size, b.buffer, b.offset + at * size);
        if fb == tb {
            if let Some(d) = vm.bytes_mut(fb) {
                d.copy_within(fo..fo + n, to);
            }
            return Ok(());
        }
        let part = vm.bytes(fb).map_or(Vec::new(), |d| d[fo..fo + n].to_vec());
        if let Some(d) = vm.bytes_mut(tb) {
            d[to..to + part.len()].copy_from_slice(&part);
        }
        return Ok(());
    }
    // Reading everything first allows for overlapping ranges.
    let mark = vm.mark();
    let mut raws = Vec::with_capacity(n);
    for i in 0..n {
        let v = vm.typed_get(from, start + i).unwrap_or_default();
        raws.push(vm.to_raw(y, v)?);
        vm.release(mark);
    }
    let room = vm.typed_len(to);
    for (i, raw) in raws.into_iter().enumerate() {
        if at + i < room {
            vm.store(to, at + i, raw);
        }
    }
    Ok(())
}

/// The typed array a method is called on, with its length.
fn validate(vm: &mut Vm, this: Value, name: &str) -> Res<(ObjId, usize)> {
    let Value::Obj(o) = this else { return Err(vm.type_error("this is not a typed array.")) };
    if vm.elem_type(o).is_none() {
        return Err(vm.type_error("this is not a typed array."));
    }
    match vm.view_len(o) {
        Some(n) => Ok((o, n)),
        None => detached(vm, &format!("%TypedArray%.prototype.{name}")),
    }
}

/// TypedArrayCreateFromCtor (§23.2.4.2).
fn create(vm: &mut Vm, c: ObjId, args: &[Value], name: &str) -> Res<ObjId> {
    let o = vm.construct(c, args, c)?;
    let (o, n) = validate(vm, Value::Obj(o), name)?;
    if let [Value::Num(want)] = args {
        vm.check_writable(o)?;
        if (n as f64) < *want {
            return Err(vm.type_error("Derived TypedArray constructor created an array which was too small"));
        }
    }
    Ok(o)
}
fn create_species(vm: &mut Vm, like: ObjId, args: &[Value], name: &str) -> Res<ObjId> {
    let ty = vm.elem_type(like).unwrap_or(U8);
    let default = ctor_of(vm, ty);
    let c = vm.species_constructor(like, default)?;
    let o = create(vm, c, args, name)?;
    if vm.elem_type(o).is_some_and(|t| t.is_big() != ty.is_big()) {
        return Err(vm.type_error("Content type of source and derived typed arrays differ"));
    }
    Ok(o)
}
/// A new array of the same type, whatever its species.
fn create_same(vm: &mut Vm, like: ObjId, n: usize) -> Res<ObjId> {
    let ty = vm.elem_type(like).unwrap_or(U8);
    let buffer = allocate_elements(vm, ty, n as f64)?;
    Ok(vm.new_typed_array(ty, buffer))
}

fn arrays(vm: &mut Vm) {
    let p = vm.new_proto(P::TypedArray, P::Object);
    let c = vm.new_native_with(
        "TypedArray",
        0,
        |vm, _, _| Err(vm.type_error("Abstract class TypedArray not directly constructable")),
        Vec::new(),
        true,
    );
    vm.link_class(c, p);
    vm.set_intrinsic(P::TypedArrayCtor, c);
    vm.species(c);
    vm.method(c, "from", 1, from);
    vm.method(c, "of", 0, |vm, this, args| {
        if !vm.is_constructor(this) {
            let what = vm.describe(this);
            return Err(vm.type_error(format!("{what} is not a constructor")));
        }
        let Value::Obj(c) = this else { return Ok(Value::Undefined) };
        let o = create(vm, c, &[Value::Num(args.len() as f64)], "of")?;
        for (i, &v) in args.iter().enumerate() {
            vm.set(o, PropKey::Index(i as u32), v)?;
        }
        Ok(Value::Obj(o))
    });
    vm.getter(p, "buffer", |vm, this, _| match this {
        Value::Obj(o) if vm.elem_type(o).is_some() => Ok(vm.view(o).map_or(Value::Undefined, |t| Value::Obj(t.buffer))),
        _ => vm.incompatible("get TypedArray.prototype.buffer", this),
    });
    vm.getter(p, "byteLength", |vm, this, _| match this {
        Value::Obj(o) if vm.elem_type(o).is_some() => {
            let size = vm.elem_type(o).map_or(1, ElemType::size);
            Ok(Value::Num((vm.typed_len(o) * size) as f64))
        }
        _ => vm.incompatible("get TypedArray.prototype.byteLength", this),
    });
    vm.getter(p, "byteOffset", |vm, this, _| match this {
        Value::Obj(o) if vm.elem_type(o).is_some() => {
            Ok(Value::Num(if vm.is_out_of_bounds(o) { 0 } else { vm.view(o).map_or(0, |t| t.offset) } as f64))
        }
        _ => vm.incompatible("get TypedArray.prototype.byteOffset", this),
    });
    vm.getter(p, "length", |vm, this, _| match this {
        Value::Obj(o) if vm.elem_type(o).is_some() => Ok(Value::Num(vm.typed_len(o) as f64)),
        _ => vm.incompatible("get TypedArray.prototype.length", this),
    });
    vm.getter_at(p, PropKey::Sym(SYM_TO_STRING_TAG), "[Symbol.toStringTag]", |vm, this, _| {
        let ty = this.as_obj().and_then(|o| vm.elem_type(o));
        Ok(ty.map_or(Value::Undefined, |t| vm.new_str(t.name())))
    });
    for (name, n, f) in [
        ("at", 1, at as Native),
        ("copyWithin", 2, copy_within),
        ("every", 1, |vm, this, args| each(vm, this, args, Each::Every)),
        ("some", 1, |vm, this, args| each(vm, this, args, Each::Some)),
        ("forEach", 1, |vm, this, args| each(vm, this, args, Each::ForEach)),
        ("map", 1, |vm, this, args| each(vm, this, args, Each::Map)),
        ("filter", 1, |vm, this, args| each(vm, this, args, Each::Filter)),
        ("find", 1, |vm, this, args| find(vm, this, args, false, false)),
        ("findIndex", 1, |vm, this, args| find(vm, this, args, true, false)),
        ("findLast", 1, |vm, this, args| find(vm, this, args, false, true)),
        ("findLastIndex", 1, |vm, this, args| find(vm, this, args, true, true)),
        ("reduce", 1, |vm, this, args| reduce(vm, this, args, false)),
        ("reduceRight", 1, |vm, this, args| reduce(vm, this, args, true)),
        ("fill", 1, fill),
        ("includes", 1, |vm, this, args| index_of(vm, this, args, Search::Includes)),
        ("indexOf", 1, |vm, this, args| index_of(vm, this, args, Search::First)),
        ("lastIndexOf", 1, |vm, this, args| index_of(vm, this, args, Search::Last)),
        ("join", 1, join),
        ("reverse", 0, |vm, this, _| {
            let (o, n) = validate(vm, this, "reverse")?;
            vm.check_writable(o)?;
            reverse(vm, o, n);
            Ok(this)
        }),
        ("toReversed", 0, |vm, this, _| {
            let (o, n) = validate(vm, this, "toReversed")?;
            let new = create_same(vm, o, n)?;
            copy(vm, o, 0, new, 0, n)?;
            reverse(vm, new, n);
            Ok(Value::Obj(new))
        }),
        ("set", 1, set),
        ("slice", 2, slice),
        ("sort", 1, |vm, this, args| {
            check_comparator(vm, args)?;
            let (o, n) = validate(vm, this, "sort")?;
            vm.check_writable(o)?;
            sort(vm, o, o, n, arg(args, 0))?;
            Ok(this)
        }),
        ("toSorted", 1, |vm, this, args| {
            check_comparator(vm, args)?;
            let (o, n) = validate(vm, this, "toSorted")?;
            let new = create_same(vm, o, n)?;
            sort(vm, o, new, n, arg(args, 0))?;
            Ok(Value::Obj(new))
        }),
        ("subarray", 2, subarray),
        ("with", 2, with),
        ("toLocaleString", 0, to_locale_string),
        ("keys", 0, |vm, this, _| iterate(vm, this, "keys", IterKind::Keys)),
        ("entries", 0, |vm, this, _| iterate(vm, this, "entries", IterKind::Entries)),
    ] {
        vm.method(p, name, n, f);
    }
    let values = vm.method(p, "values", 0, |vm, this, _| iterate(vm, this, "values", IterKind::Values));
    vm.put(p, PropKey::Sym(SYM_ITERATOR), Value::Obj(values), WC);
    let array = vm.p(P::Array);
    if let Some(f) = vm.slot(array, a::TO_STRING.into()) {
        vm.put(p, a::TO_STRING.into(), f.value, WC);
    }

    let g = vm.global;
    for (i, (ty, _, proto)) in TYPES.into_iter().enumerate() {
        let p = vm.new_proto(proto, P::TypedArray);
        let f = vm.new_native_with(ty.name().as_str(), 3, construct, vec![Value::Num(i as f64)], true);
        vm.force_proto(f, Some(c));
        vm.link_class(f, p);
        for o in [f, p] {
            vm.constant(o, "BYTES_PER_ELEMENT", ty.size() as f64, 0);
        }
        vm.constant(g, &ty.name(), f, WC);
        vm.permanent.push(Value::Obj(f));
        vm.typed_ctors.push(f);
        if ty == U8 {
            text_forms(vm, f, p);
        }
    }
}

fn from(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let mut line = Line::default();
    if !vm.is_constructor(this) {
        let what = vm.describe(this);
        return Err(vm.type_error(format!("{what} is not a constructor")));
    }
    let Value::Obj(c) = this else { return Ok(Value::Undefined) };
    let (items, f, t) = (arg(args, 0), arg(args, 1), arg(args, 2));
    if !f.is_undefined() {
        vm.callback(f)?;
    }
    let method = vm.get_method(items, PropKey::Sym(SYM_ITERATOR))?;
    let (list, n) = match method {
        Some(m) => {
            let mut it = vm.iter_from(items, m)?;
            let mut out = Vec::new();
            while let Some(v) = vm.iter_step(&mut it)? {
                vm.keep(v);
                out.push(v);
            }
            let n = out.len();
            (Err(out), n)
        }
        None => {
            let o = vm.to_object(items)?;
            let n = vm.length_of(o)?;
            (Ok(o), n as usize)
        }
    };
    let o = create(vm, c, &[Value::Num(n as f64)], "from")?;
    for i in 0..n {
        let mark = vm.mark();
        let mut v = match &list {
            Ok(o) => vm.at_index(*o, i as f64)?,
            Err(l) => l[i],
        };
        if !f.is_undefined() {
            v = vm.call_by(&mut line, f, t, [v, Value::Num(i as f64)])?;
        }
        vm.set(o, PropKey::Index(i as u32), v)?;
        vm.release(mark);
    }
    Ok(Value::Obj(o))
}

// ---- methods ----------------------------------------------------------

fn iterate(vm: &mut Vm, this: Value, name: &str, kind: IterKind) -> Res {
    let (o, _) = validate(vm, this, name)?;
    Ok(Value::Obj(vm.new_kind(P::ArrayIterator, Kind::ArrayIter { target: Some(o), next: 0, kind })))
}

fn at(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let (o, n) = validate(vm, this, "at")?;
    let i = vm.to_integer(arg(args, 0))?;
    let i = if i < 0.0 { i + n as f64 } else { i };
    Ok(if i < 0.0 || i >= n as f64 { Value::Undefined } else { vm.typed_get(o, i as usize).unwrap_or_default() })
}

fn copy_within(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let (o, n) = validate(vm, this, "copyWithin")?;
    vm.check_writable(o)?;
    let len = n as f64;
    let to = vm.relative(arg(args, 0), len, 0.0)?;
    let from = vm.relative(arg(args, 1), len, 0.0)?;
    let end = vm.relative(arg(args, 2), len, len)?;
    let count = (end - from).min(len - to);
    if count > 0.0 {
        let (_, now) = validate(vm, this, "copyWithin")?;
        let count = (count as usize).min(now.saturating_sub(from as usize)).min(now.saturating_sub(to as usize));
        copy(vm, o, from as usize, o, to as usize, count)?;
    }
    Ok(this)
}

#[derive(Clone, Copy, PartialEq)]
enum Each {
    ForEach,
    Map,
    Filter,
    Some,
    Every,
}

fn each(vm: &mut Vm, this: Value, args: &[Value], kind: Each) -> Res {
    let mut line = Line::default();
    let name = ["forEach", "map", "filter", "some", "every"][kind as usize];
    let (o, n) = validate(vm, this, name)?;
    let f = vm.callback(arg(args, 0))?;
    let out = if kind == Each::Map { Some(create_species(vm, o, &[Value::Num(n as f64)], name)?) } else { None };
    let mut kept = Vec::new();
    for i in 0..n {
        let mark = vm.mark();
        let v = vm.typed_get(o, i).unwrap_or_default();
        vm.keep(v);
        let r = vm.call_by(&mut line, f, arg(args, 1), [v, Value::Num(i as f64), this])?;
        match kind {
            Each::Map => {
                if let Some(a) = out {
                    vm.set(a, PropKey::Index(i as u32), r)?;
                }
            }
            Each::Filter if vm.truthy(r) => kept.push(v),
            Each::Some if vm.truthy(r) => return Ok(true.into()),
            Each::Every if !vm.truthy(r) => return Ok(false.into()),
            _ => {}
        }
        vm.release(mark);
        if kind == Each::Filter {
            if let Some(&v) = kept.last() {
                vm.keep(v);
            }
        }
    }
    Ok(match kind {
        Each::Some => false.into(),
        Each::Every => true.into(),
        Each::ForEach => Value::Undefined,
        Each::Map => out.map_or(Value::Undefined, Value::Obj),
        Each::Filter => {
            let new = create_species(vm, o, &[Value::Num(kept.len() as f64)], name)?;
            for (i, v) in kept.into_iter().enumerate() {
                vm.set(new, PropKey::Index(i as u32), v)?;
            }
            Value::Obj(new)
        }
    })
}

fn find(vm: &mut Vm, this: Value, args: &[Value], index: bool, last: bool) -> Res {
    let mut line = Line::default();
    let (o, n) = validate(vm, this, "find")?;
    let f = vm.callback(arg(args, 0))?;
    for k in 0..n {
        let i = if last { n - 1 - k } else { k };
        let mark = vm.mark();
        let v = vm.typed_get(o, i).unwrap_or_default();
        vm.keep(v);
        let r = vm.call_by(&mut line, f, arg(args, 1), [v, Value::Num(i as f64), this])?;
        if vm.truthy(r) {
            return Ok(if index { Value::Num(i as f64) } else { v });
        }
        vm.release(mark);
    }
    Ok(if index { Value::Num(-1.0) } else { Value::Undefined })
}

fn reduce(vm: &mut Vm, this: Value, args: &[Value], right: bool) -> Res {
    let mut line = Line::default();
    let (o, n) = validate(vm, this, "reduce")?;
    let f = vm.callback(arg(args, 0))?;
    let mut k = 0;
    let at = |k: usize| if right { n - 1 - k } else { k };
    let mut acc = match args.get(1) {
        Some(&v) => v,
        None if n == 0 => return Err(vm.type_error("Reduce of empty array with no initial value")),
        None => {
            k = 1;
            vm.typed_get(o, at(0)).unwrap_or_default()
        }
    };
    while k < n {
        let mark = vm.mark();
        vm.keep(acc);
        let v = vm.typed_get(o, at(k)).unwrap_or_default();
        acc = vm.call_by(&mut line, f, Value::Undefined, [acc, v, Value::Num(at(k) as f64), this])?;
        vm.release(mark);
        vm.keep(acc);
        k += 1;
    }
    Ok(acc)
}

fn fill(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let (o, n) = validate(vm, this, "fill")?;
    vm.check_writable(o)?;
    let ty = vm.elem_type(o).unwrap_or(U8);
    let raw = vm.to_raw(ty, arg(args, 0))?;
    let from = vm.relative(arg(args, 1), n as f64, 0.0)? as usize;
    let to = vm.relative(arg(args, 2), n as f64, n as f64)? as usize;
    let (_, now) = validate(vm, this, "fill")?;
    let to = to.min(now);
    if from < to {
        if let Some((size, buffer, offset)) = vm.view(o).map(|t| (t.ty.size(), t.buffer, t.offset)) {
            if let Some(d) = vm.bytes_mut(buffer).and_then(|d| d.get_mut(offset + from * size..offset + to * size)) {
                if raw[..size].iter().all(|b| *b == raw[0]) {
                    d.fill(raw[0]);
                } else {
                    d.chunks_exact_mut(size).for_each(|c| c.copy_from_slice(&raw[..size]));
                }
            }
        }
    }
    Ok(this)
}

#[derive(Clone, Copy, PartialEq)]
enum Search {
    Includes,
    First,
    Last,
}

fn index_of(vm: &mut Vm, this: Value, args: &[Value], kind: Search) -> Res {
    let (o, n) = validate(vm, this, ["includes", "indexOf", "lastIndexOf"][kind as usize])?;
    let miss = if kind == Search::Includes { false.into() } else { Value::Num(-1.0) };
    if n == 0 {
        return Ok(miss);
    }
    let what = arg(args, 0);
    let len = n as f64;
    let mark = vm.mark();
    if kind == Search::Last {
        let from = if args.len() > 1 { vm.to_integer(args[1])? } else { len - 1.0 };
        let mut i = if from < 0.0 { len + from } else { from.min(len - 1.0) };
        while i >= 0.0 {
            if vm.typed_get(o, i as usize).is_some_and(|v| vm.strict_eq(v, what)) {
                return Ok(Value::Num(i));
            }
            vm.release(mark);
            i -= 1.0;
        }
        return Ok(miss);
    }
    let from = vm.relative(arg(args, 1), len, 0.0)? as usize;
    for i in from..n {
        let v = vm.typed_get(o, i);
        let hit = match kind {
            Search::Includes => {
                let v = v.unwrap_or_default();
                vm.same_value_zero(v, what)
            }
            _ => v.is_some_and(|v| vm.strict_eq(v, what)),
        };
        if hit {
            return Ok(if kind == Search::Includes { true.into() } else { Value::Num(i as f64) });
        }
        vm.release(mark);
    }
    Ok(miss)
}

fn join(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let (o, n) = validate(vm, this, "join")?;
    let sep: Str = if arg(args, 0).is_undefined() { ",".into() } else { vm.to_str(args[0])? };
    let mut parts = Vec::with_capacity(n);
    for i in 0..n {
        parts.push(match vm.typed_get(o, i) {
            Some(v) => vm.to_str(v)?,
            None => Str::empty(),
        });
    }
    vm.join(&parts, &sep)
}

fn to_locale_string(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let (o, n) = validate(vm, this, "toLocaleString")?;
    let k = vm.heap.key("toLocaleString");
    let mut parts = Vec::with_capacity(n);
    for i in 0..n {
        parts.push(match vm.typed_get(o, i) {
            Some(v) => {
                let s = vm.invoke(v, k, args)?;
                vm.to_str(s)?
            }
            None => Str::empty(),
        });
    }
    vm.join(&parts, &",".into())
}

fn reverse(vm: &mut Vm, o: ObjId, n: usize) {
    let Some(t) = vm.view(o) else { return };
    let (size, at, buffer) = (t.ty.size(), t.offset, t.buffer);
    if let Some(d) = vm.bytes_mut(buffer) {
        let part = &mut d[at..at + n * size];
        part.reverse();
        part.chunks_exact_mut(size).for_each(<[u8]>::reverse);
    }
}

fn set(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let Value::Obj(o) = this else { return Err(vm.type_error("this is not a typed array.")) };
    let Some(ty) = vm.elem_type(o) else { return Err(vm.type_error("this is not a typed array.")) };
    vm.check_writable(o)?;
    let at = vm.to_integer(arg(args, 1))?;
    if at < 0.0 {
        return Err(vm.range_error("offset is out of bounds"));
    }
    if let Value::Obj(source) = arg(args, 0) {
        if let Some(from) = vm.elem_type(source) {
            let Some(room) = vm.view_len(o) else { return detached(vm, "%TypedArray%.prototype.set") };
            let Some(n) = vm.view_len(source) else { return detached(vm, "%TypedArray%.prototype.set") };
            if from.is_big() != ty.is_big() {
                return Err(vm.type_error("Cannot mix BigInt and other types, use explicit conversions"));
            }
            if at + n as f64 > room as f64 {
                return Err(vm.range_error("offset is out of bounds"));
            }
            copy(vm, source, 0, o, at as usize, n)?;
            return Ok(Value::Undefined);
        }
    }
    let Some(room) = vm.view_len(o) else { return detached(vm, "%TypedArray%.prototype.set") };
    let source = vm.to_object(arg(args, 0))?;
    let n = vm.length_of(source)?;
    if at + n > room as f64 {
        return Err(vm.range_error("offset is out of bounds"));
    }
    for i in 0..n as usize {
        let mark = vm.mark();
        let v = vm.at_index(source, i as f64)?;
        vm.typed_set(o, at + i as f64, v)?;
        vm.release(mark);
    }
    Ok(Value::Undefined)
}

fn slice(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let (o, n) = validate(vm, this, "slice")?;
    let from = vm.relative(arg(args, 0), n as f64, 0.0)?;
    let to = vm.relative(arg(args, 1), n as f64, n as f64)?;
    let count = (to - from).max(0.0);
    let new = create_species(vm, o, &[Value::Num(count)], "slice")?;
    if count > 0.0 {
        let (_, now) = validate(vm, this, "slice")?;
        let from = from as usize;
        let count = (to as usize).min(now).saturating_sub(from);
        let same = |vm: &Vm| Some(vm.view(o)?.buffer == vm.view(new)?.buffer);
        if vm.elem_type(o) == vm.elem_type(new) && same(vm) != Some(true) {
            copy(vm, o, from, new, 0, count)?;
        } else {
            for i in 0..count {
                let v = vm.typed_get(o, from + i).unwrap_or_default();
                vm.set(new, PropKey::Index(i as u32), v)?;
            }
        }
    }
    Ok(Value::Obj(new))
}

fn subarray(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let Value::Obj(o) = this else { return vm.incompatible("%TypedArray%.prototype.subarray", this) };
    let Some(ty) = vm.elem_type(o) else { return vm.incompatible("%TypedArray%.prototype.subarray", this) };
    let n = vm.typed_len(o) as f64;
    let from = vm.relative(arg(args, 0), n, 0.0)?;
    let Some(t) = vm.view(o) else { return Ok(Value::Undefined) };
    let (buffer, offset, tracking) = (t.buffer, t.offset, t.len.is_none());
    let start = Value::Num(offset as f64 + from * ty.size() as f64);
    let mut list = vec![Value::Obj(buffer), start];
    if !tracking || !arg(args, 1).is_undefined() {
        let to = vm.relative(arg(args, 1), n, n)?;
        list.push(Value::Num((to - from).max(0.0)));
    }
    create_species(vm, o, &list, "subarray").map(Value::Obj)
}

fn with(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let (o, n) = validate(vm, this, "with")?;
    let i = vm.to_integer(arg(args, 0))?;
    let i = if i < 0.0 { i + n as f64 } else { i };
    let ty = vm.elem_type(o).unwrap_or(U8);
    let raw = vm.to_raw(ty, arg(args, 1))?;
    if !vm.typed_has(o, i) {
        return Err(vm.range_error("Invalid typed array index"));
    }
    let new = create_same(vm, o, n)?;
    copy(vm, o, 0, new, 0, n)?;
    // The array may have become shorter meanwhile.
    for k in vm.typed_len(o)..n {
        let none = vm.to_raw(ty, Value::Undefined)?;
        vm.store(new, k, none);
    }
    vm.store(new, i as usize, raw);
    Ok(Value::Obj(new))
}

fn check_comparator(vm: &mut Vm, args: &[Value]) -> Res<()> {
    let f = arg(args, 0);
    if !f.is_undefined() && !vm.is_callable(f) {
        return Err(vm.type_error("The comparison function must be either a function or undefined"));
    }
    Ok(())
}

fn sort(vm: &mut Vm, from: ObjId, to: ObjId, n: usize, f: Value) -> Res<()> {
    let mut line = Line::default();
    let ty = vm.elem_type(from).unwrap_or(U8);
    let mut items: Vec<Value> = (0..n).map(|i| vm.typed_get(from, i).unwrap_or_default()).collect();
    if !f.is_undefined() {
        vm.merge_sort(&mut items, &mut |vm, x, y| {
            let mark = vm.mark();
            let r = vm.call_by(&mut line, f, Value::Undefined, [x, y])?;
            let r = vm.to_number(r)?;
            vm.release(mark);
            Ok(r.partial_cmp(&0.0).unwrap_or(Ordering::Equal))
        })?;
    } else if ty.is_big() {
        let mut big: Vec<_> = items
            .iter()
            .map(|&v| match v {
                Value::Big(b) => (vm.heap.big(b), v),
                _ => (Rc::default(), v),
            })
            .collect();
        big.sort_by(|x, y| x.0.cmp(&y.0));
        items = big.into_iter().map(|b| b.1).collect();
    } else {
        // Not-a-number goes last, whatever its sign.
        items.sort_by(|x, y| match (x, y) {
            (Value::Num(x), Value::Num(y)) => x.is_nan().cmp(&y.is_nan()).then(x.total_cmp(y)),
            _ => Ordering::Equal,
        });
    }
    for (i, v) in items.into_iter().enumerate() {
        vm.typed_set(to, i as f64, v)?;
    }
    Ok(())
}

// ---- base64 and hexadecimal text --------------------------------------

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn this_u8(vm: &mut Vm, this: Value, name: &str) -> Res<ObjId> {
    match this {
        Value::Obj(o) if vm.elem_type(o) == Some(U8) => Ok(o),
        _ => vm.incompatible(&format!("Uint8Array.prototype.{name}"), this),
    }
}

/// The `alphabet` and `lastChunkHandling` options.
fn base64_options(vm: &mut Vm, v: Value) -> Res<(bool, u8)> {
    if v.is_undefined() {
        return Ok((false, 0));
    }
    let Value::Obj(o) = v else { return Err(vm.type_error("options is not an object")) };
    let url = alphabet(vm, o)?;
    let k = vm.heap.key("lastChunkHandling");
    let last = match vm.get(o, k)? {
        Value::Undefined => 0,
        v @ Value::Str(_) => match vm.text(v).to_string().as_str() {
            "loose" => 0,
            "strict" => 1,
            "stop-before-partial" => 2,
            _ => return Err(vm.type_error("Invalid lastChunkHandling option")),
        },
        _ => return Err(vm.type_error("Invalid lastChunkHandling option")),
    };
    Ok((url, last))
}
fn alphabet(vm: &mut Vm, o: ObjId) -> Res<bool> {
    let k = vm.heap.key("alphabet");
    match vm.get(o, k)? {
        Value::Undefined => Ok(false),
        v @ Value::Str(_) if vm.text(v).is("base64") => Ok(false),
        v @ Value::Str(_) if vm.text(v).is("base64url") => Ok(true),
        _ => Err(vm.type_error("Invalid alphabet option")),
    }
}

/// Decodes until `room` bytes are full. Returns how much was read, the bytes,
/// and whether an error stopped it.
fn from_base64(s: &Str, url: bool, last: u8, room: usize) -> (usize, Vec<u8>, bool) {
    let (mut out, mut read, mut i) = (Vec::new(), 0, 0);
    if room == 0 {
        return (0, out, false);
    }
    let (mut chunk, mut n) = (0u32, 0);
    let blank = |u: u16| matches!(u, 9 | 10 | 12 | 13 | 32);
    loop {
        while i < s.len() && blank(s.at(i)) {
            i += 1;
        }
        if i == s.len() {
            if n > 0 {
                if last == 2 {
                    return (read, out, false);
                }
                if last == 1 || n == 1 {
                    return (read, out, true);
                }
                push_partial(&mut out, chunk, n);
            }
            return (s.len(), out, false);
        }
        let u = s.at(i);
        i += 1;
        if u == b'=' as u16 {
            if n < 2 {
                return (read, out, true);
            }
            while i < s.len() && blank(s.at(i)) {
                i += 1;
            }
            if n == 2 {
                if i == s.len() {
                    return if last == 2 { (read, out, false) } else { (read, out, true) };
                }
                if s.at(i) != b'=' as u16 {
                    return (read, out, true);
                }
                i += 1;
                while i < s.len() && blank(s.at(i)) {
                    i += 1;
                }
            }
            if i < s.len() {
                return (read, out, true);
            }
            let spare = if n == 2 { chunk & 15 } else { chunk & 3 };
            if last == 1 && spare != 0 {
                return (read, out, true);
            }
            push_partial(&mut out, chunk, n);
            return (s.len(), out, false);
        }
        let digit = match (u as u8, url) {
            (b'-', true) => 62,
            (b'_', true) => 63,
            (b'+' | b'/', true) => 64,
            (b, _) if u < 128 => BASE64.iter().position(|&x| x == b).unwrap_or(64),
            _ => 64,
        };
        if digit == 64 {
            return (read, out, true);
        }
        let left = room - out.len();
        if left == 1 && n == 2 || left == 2 && n == 3 {
            // The next bytes would not fit.
            return (read, out, false);
        }
        chunk = chunk << 6 | digit as u32;
        n += 1;
        if n == 4 {
            out.extend_from_slice(&chunk.to_be_bytes()[1..]);
            (chunk, n, read) = (0, 0, i);
            if out.len() == room {
                return (read, out, false);
            }
        }
    }
}
fn push_partial(out: &mut Vec<u8>, chunk: u32, n: u32) {
    let b = (chunk << (6 * (4 - n))).to_be_bytes();
    out.extend_from_slice(&b[1..n as usize]);
}

fn from_hex(s: &Str, room: usize) -> (usize, Vec<u8>, bool) {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < s.len() && out.len() < room {
        let digit = |i: usize| char::from_u32(s.at(i) as u32).and_then(|c| c.to_digit(16));
        let (Some(a), Some(b)) = (digit(i), digit(i + 1)) else { return (i, out, true) };
        out.push((a * 16 + b) as u8);
        i += 2;
    }
    (i, out, false)
}

fn text_forms(vm: &mut Vm, c: ObjId, p: ObjId) {
    fn string(vm: &mut Vm, v: Value) -> Res<Str> {
        if !matches!(v, Value::Str(_)) {
            return Err(vm.type_error("Input is not a string"));
        }
        Ok(vm.text(v))
    }
    vm.method(c, "fromBase64", 1, |vm, _, args| {
        let s = string(vm, arg(args, 0))?;
        let (url, last) = base64_options(vm, arg(args, 1))?;
        let (_, data, bad) = from_base64(&s, url, last, usize::MAX);
        if bad {
            return Err(vm.syntax_error("The string to be decoded is not correctly encoded."));
        }
        let b = vm.new_buffer(data);
        Ok(Value::Obj(vm.new_typed_array(U8, b)))
    });
    vm.method(c, "fromHex", 1, |vm, _, args| {
        let s = string(vm, arg(args, 0))?;
        let (_, data, bad) = from_hex(&s, usize::MAX);
        if bad || s.len() % 2 == 1 {
            return Err(vm.syntax_error("Input string must contain hex characters in even length"));
        }
        let b = vm.new_buffer(data);
        Ok(Value::Obj(vm.new_typed_array(U8, b)))
    });
    fn store(vm: &mut Vm, o: ObjId, (read, data, bad): (usize, Vec<u8>, bool)) -> Res {
        for (i, b) in data.iter().enumerate() {
            vm.store(o, i, [*b, 0, 0, 0, 0, 0, 0, 0]);
        }
        if bad {
            return Err(vm.syntax_error("The string to be decoded is not correctly encoded."));
        }
        let r = vm.new_object();
        vm.constant(r, "read", read as f64, WEC);
        vm.constant(r, "written", data.len() as f64, WEC);
        Ok(Value::Obj(r))
    }
    vm.method(p, "setFromBase64", 1, |vm, this, args| {
        let o = this_u8(vm, this, "setFromBase64")?;
        vm.check_writable(o)?;
        let s = string(vm, arg(args, 0))?;
        let (url, last) = base64_options(vm, arg(args, 1))?;
        let Some(n) = vm.view_len(o) else { return detached(vm, "Uint8Array.prototype.setFromBase64") };
        store(vm, o, from_base64(&s, url, last, n))
    });
    vm.method(p, "setFromHex", 1, |vm, this, args| {
        let o = this_u8(vm, this, "setFromHex")?;
        vm.check_writable(o)?;
        let s = string(vm, arg(args, 0))?;
        let Some(n) = vm.view_len(o) else { return detached(vm, "Uint8Array.prototype.setFromHex") };
        if s.len() % 2 == 1 {
            return Err(vm.syntax_error("Input string must contain hex characters in even length"));
        }
        store(vm, o, from_hex(&s, n))
    });
    vm.method(p, "toBase64", 0, |vm, this, args| {
        let o = this_u8(vm, this, "toBase64")?;
        let (mut url, mut bare) = (false, false);
        if let Value::Obj(x) = arg(args, 0) {
            url = alphabet(vm, x)?;
            let k = vm.heap.key("omitPadding");
            let v = vm.get(x, k)?;
            bare = vm.truthy(v);
        } else if !arg(args, 0).is_undefined() {
            return Err(vm.type_error("options is not an object"));
        }
        if vm.is_out_of_bounds(o) {
            return detached(vm, "Uint8Array.prototype.toBase64");
        }
        let data = vm.view_bytes(this).unwrap_or_default();
        let mut out = String::with_capacity(data.len() * 4 / 3 + 4);
        for c in data.chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            for i in 0..=c.len() {
                out.push(match (BASE64[(n >> (18 - 6 * i) & 63) as usize], url) {
                    (b'+', true) => '-',
                    (b'/', true) => '_',
                    (b, _) => b as char,
                });
            }
            if !bare {
                out.extend(std::iter::repeat_n('=', 3 - c.len()));
            }
        }
        Ok(vm.new_str(out))
    });
    vm.method(p, "toHex", 0, |vm, this, _| {
        let o = this_u8(vm, this, "toHex")?;
        if vm.is_out_of_bounds(o) {
            return detached(vm, "Uint8Array.prototype.toHex");
        }
        let data = vm.view_bytes(this).unwrap_or_default();
        let out: String = data.iter().map(|b| format!("{b:02x}")).collect();
        Ok(vm.new_str(out))
    });
}

// ---- DataView ---------------------------------------------------------

fn data_view(vm: &mut Vm) {
    let p = vm.new_proto(P::DataView, P::Object);
    vm.class(
        "DataView",
        1,
        |vm, _, args| {
            let Value::Obj(target) = vm.new_target else {
                return Err(vm.type_error("Constructor DataView requires 'new'"));
            };
            let Some(buffer) = arg(args, 0).as_obj().filter(|&o| vm.buffer(o).is_some()) else {
                return Err(vm.type_error("First argument to DataView constructor must be an ArrayBuffer"));
            };
            let offset = vm.to_index(arg(args, 1))?;
            let outside = |vm: &mut Vm| vm.range_error(format!("Start offset {offset} is outside the bounds of the buffer"));
            let Some(total) = vm.bytes(buffer).map(|b| b.len() as f64) else { return detached(vm, "DataView") };
            if offset > total {
                return Err(outside(vm));
            }
            let len = if !arg(args, 2).is_undefined() {
                let n = vm.to_index(args[2])?;
                if offset + n > total {
                    return Err(vm.range_error(format!("Invalid DataView length {}", number::to_string(n))));
                }
                Some(n)
            } else if vm.is_resizable(buffer) {
                None
            } else {
                Some(total - offset)
            };
            let p = vm.proto_from(Value::Obj(target), P::DataView)?;
            // The buffer may have changed while the prototype was read.
            let Some(total) = vm.bytes(buffer).map(|b| b.len() as f64) else { return detached(vm, "DataView") };
            if offset + len.unwrap_or(0.0) > total {
                return Err(outside(vm));
            }
            let t = TypedArray { ty: U8, buffer, offset: offset as usize, len: len.map(|n| n as usize) };
            Ok(Value::Obj(vm.new_with(Some(p), Kind::DataView(Box::new(t)))))
        },
        P::DataView,
    );
    fn this_view(vm: &mut Vm, this: Value, name: &str) -> Res<ObjId> {
        match this {
            Value::Obj(o) if matches!(vm.heap[o].kind, Kind::DataView(_)) => Ok(o),
            _ => vm.incompatible(&format!("DataView.prototype.{name}"), this),
        }
    }
    fn length(vm: &mut Vm, o: ObjId, name: &str) -> Res<usize> {
        match vm.view_len(o) {
            Some(n) => Ok(n),
            None => detached(vm, &format!("DataView.prototype.{name}")),
        }
    }
    vm.getter(p, "buffer", |vm, this, _| {
        let o = this_view(vm, this, "buffer")?;
        Ok(vm.view(o).map_or(Value::Undefined, |t| Value::Obj(t.buffer)))
    });
    vm.getter(p, "byteLength", |vm, this, _| {
        let o = this_view(vm, this, "byteLength")?;
        Ok(Value::Num(vm.typed_len(o) as f64))
    });
    vm.getter(p, "byteOffset", |vm, this, _| {
        let o = this_view(vm, this, "byteOffset")?;
        let gone = vm.is_out_of_bounds(o);
        Ok(Value::Num(vm.view(o).filter(|_| !gone).map_or(0, |t| t.offset) as f64))
    });
    fn get(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
        let Value::Num(i) = vm.captured(0) else { return Ok(Value::Undefined) };
        let (ty, name, _) = TYPES[i as usize];
        let name = format!("get{name}");
        let o = this_view(vm, this, &name)?;
        let at = index(vm, arg(args, 0))?;
        let little = vm.truthy(arg(args, 1));
        let n = length(vm, o, &name)?;
        let size = ty.size();
        if at + size as f64 > n as f64 {
            return Err(vm.range_error("Offset is outside the bounds of the DataView"));
        }
        let mut raw = [0; 8];
        if let Some(t) = vm.view(o) {
            let at = t.offset + at as usize;
            if let Some(d) = vm.bytes(t.buffer) {
                raw[..size].copy_from_slice(&d[at..at + size]);
            }
        }
        if !little {
            raw[..size].reverse();
        }
        Ok(vm.from_raw(ty, raw))
    }
    fn index(vm: &mut Vm, v: Value) -> Res<f64> {
        let n = vm.to_integer(v)?;
        if !(0.0..=crate::convert::MAX_SAFE).contains(&n) {
            return Err(vm.range_error("Offset is outside the bounds of the DataView"));
        }
        Ok(n)
    }
    fn set(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
        let Value::Num(i) = vm.captured(0) else { return Ok(Value::Undefined) };
        let (ty, name, _) = TYPES[i as usize];
        let name = format!("set{name}");
        let o = this_view(vm, this, &name)?;
        vm.check_writable(o)?;
        let at = index(vm, arg(args, 0))?;
        let mut raw = vm.to_raw(ty, arg(args, 1))?;
        let little = vm.truthy(arg(args, 2));
        let n = length(vm, o, &name)?;
        let size = ty.size();
        if at + size as f64 > n as f64 {
            return Err(vm.range_error("Offset is outside the bounds of the DataView"));
        }
        if !little {
            raw[..size].reverse();
        }
        if let Some((buffer, start)) = vm.view(o).map(|t| (t.buffer, t.offset)) {
            let at = start + at as usize;
            if let Some(d) = vm.bytes_mut(buffer) {
                d[at..at + size].copy_from_slice(&raw[..size]);
            }
        }
        Ok(Value::Undefined)
    }
    for (i, (ty, name, _)) in TYPES.into_iter().enumerate() {
        if ty == U8Clamped {
            continue;
        }
        for (verb, n, f) in [("get", 1, get as Native), ("set", 2, set)] {
            let name = format!("{verb}{name}");
            let f = vm.new_native_with(name.as_str(), n, f, vec![Value::Num(i as f64)], false);
            vm.constant(p, &name, f, WC);
        }
    }
    vm.tag(p, "DataView");
}

// ---- Atomics ----------------------------------------------------------

fn atomics(vm: &mut Vm) {
    let o = vm.new_object();
    fn target(vm: &mut Vm, args: &[Value], waitable: bool) -> Res<(ObjId, usize, ElemType)> {
        let (x, n) = validate_atomic(vm, arg(args, 0), waitable)?;
        let i = vm.to_integer(arg(args, 1))?;
        if !(0.0..n as f64).contains(&i) {
            return Err(vm.range_error("Invalid atomic access index"));
        }
        Ok((x, i as usize, vm.elem_type(x).unwrap_or(U8)))
    }
    fn target_mut(vm: &mut Vm, args: &[Value]) -> Res<(ObjId, usize, ElemType)> {
        if let Value::Obj(o) = arg(args, 0) {
            vm.check_writable(o)?;
        }
        target(vm, args, false)
    }
    fn validate_atomic(vm: &mut Vm, v: Value, waitable: bool) -> Res<(ObjId, usize)> {
        let ty = v.as_obj().and_then(|o| vm.elem_type(o));
        let fine = match ty {
            Some(I32 | I64) => true,
            Some(I8 | U8 | I16 | U16 | U32 | U64) => !waitable,
            _ => false,
        };
        if !fine {
            let what = vm.describe(v);
            let kind = if waitable { "an int32 or BigInt64" } else { "an integer" };
            return Err(vm.type_error(format!("{what} is not {kind} typed array.")));
        }
        validate(vm, v, "Atomics")
    }
    /// Converting the arguments may have changed the buffer.
    fn again(vm: &mut Vm, o: ObjId, i: usize, name: &str) -> Res<()> {
        if vm.is_out_of_bounds(o) {
            return detached(vm, name);
        }
        if i >= vm.typed_len(o) {
            return Err(vm.range_error("Invalid atomic access index"));
        }
        Ok(())
    }
    fn modify(vm: &mut Vm, args: &[Value], f: fn(u64, u64) -> u64) -> Res {
        let (o, i, ty) = target_mut(vm, args)?;
        let v = operand(vm, ty, arg(args, 2))?;
        again(vm, o, i, "Atomics operation")?;
        let Some(p) = place(vm, o, i, ty) else { return Ok(Value::Undefined) };
        let v = u64::from_le_bytes(v);
        // SAFETY: `place` has just checked it.
        let old = unsafe { shared::update(p, ty.size(), |old| Some(f(old, v))) };
        Ok(vm.from_raw(ty, old.to_le_bytes()))
    }
    /// Where an element is. Nothing if it is gone.
    fn place(vm: &mut Vm, o: ObjId, i: usize, ty: ElemType) -> Option<*mut u8> {
        if i >= vm.typed_len(o) {
            return None;
        }
        let t = vm.view(o)?;
        let (buffer, at) = (t.buffer, t.offset + i * ty.size());
        // Reading is fine for those that never change.
        let b = vm.buffer_mut(buffer)?.bytes_mut()?;
        let p = b.get_mut(at..at + ty.size())?.as_mut_ptr();
        (p as usize % ty.size() == 0).then_some(p)
    }
    fn operand(vm: &mut Vm, ty: ElemType, v: Value) -> Res<Raw> {
        if ty.is_big() {
            return vm.to_raw(ty, v);
        }
        let n = vm.to_integer(v)?;
        Ok(number_to_raw(ty, n))
    }
    for (name, f) in [
        ("add", (|vm, _, args| modify(vm, args, u64::wrapping_add)) as Native),
        ("and", |vm, _, args| modify(vm, args, |a, b| a & b)),
        ("exchange", |vm, _, args| modify(vm, args, |_, b| b)),
        ("or", |vm, _, args| modify(vm, args, |a, b| a | b)),
        ("sub", |vm, _, args| modify(vm, args, u64::wrapping_sub)),
        ("xor", |vm, _, args| modify(vm, args, |a, b| a ^ b)),
    ] {
        vm.method(o, name, 3, f);
    }
    vm.method(o, "load", 2, |vm, _, args| {
        let (o, i, ty) = target(vm, args, false)?;
        again(vm, o, i, "Atomics.load")?;
        let Some(p) = place(vm, o, i, ty) else { return Ok(vm.typed_get(o, i).unwrap_or_default()) };
        // SAFETY: `place` has just checked it.
        let v = unsafe { shared::load(p, ty.size()) };
        Ok(vm.from_raw(ty, v.to_le_bytes()))
    });
    vm.method(o, "store", 3, |vm, _, args| {
        let (o, i, ty) = target_mut(vm, args)?;
        let v = if ty.is_big() {
            let b = vm.to_bigint(arg(args, 2))?;
            vm.heap.new_big(b)
        } else {
            Value::Num(vm.to_integer(arg(args, 2))? + 0.0)
        };
        again(vm, o, i, "Atomics.store")?;
        let raw = vm.to_raw(ty, v)?;
        if let Some(p) = place(vm, o, i, ty) {
            // SAFETY: `place` has just checked it.
            unsafe { shared::update(p, ty.size(), |_| Some(u64::from_le_bytes(raw))) };
        }
        Ok(v)
    });
    vm.method(o, "compareExchange", 4, |vm, _, args| {
        let (o, i, ty) = target_mut(vm, args)?;
        let expected = operand(vm, ty, arg(args, 2))?;
        let new = operand(vm, ty, arg(args, 3))?;
        again(vm, o, i, "Atomics.compareExchange")?;
        let Some(p) = place(vm, o, i, ty) else { return Ok(Value::Undefined) };
        let mut want = [0; 8];
        want[..ty.size()].copy_from_slice(&expected[..ty.size()]);
        let (want, new) = (u64::from_le_bytes(want), u64::from_le_bytes(new));
        // SAFETY: `place` has just checked it.
        let old = unsafe { shared::update(p, ty.size(), |old| (old == want).then_some(new)) };
        Ok(vm.from_raw(ty, old.to_le_bytes()))
    });
    vm.method(o, "isLockFree", 1, |vm, _, args| {
        let n = vm.to_integer(arg(args, 0))?;
        Ok(matches!(n as i64, 1 | 2 | 4 | 8).into())
    });
    vm.method(o, "notify", 3, |vm, _, args| {
        let (o, i, ty) = target(vm, args, true)?;
        let n = if arg(args, 2).is_undefined() { f64::INFINITY } else { vm.to_integer(args[2])?.max(0.0) };
        let is_shared = vm.view(o).is_some_and(|t| vm.buffer(t.buffer).is_some_and(|b| b.shared));
        let Some(p) = place(vm, o, i, ty).filter(|_| is_shared) else { return Ok(Value::Num(0.0)) };
        Ok(Value::Num(shared::notify(p, n as usize) as f64))
    });
    fn wait(vm: &mut Vm, args: &[Value], is_async: bool) -> Res {
        let (o, _) = validate_atomic(vm, arg(args, 0), true)?;
        if !vm.view(o).is_some_and(|t| vm.buffer(t.buffer).is_some_and(|b| b.shared)) {
            let what = vm.describe(arg(args, 0));
            return Err(vm.type_error(format!("{what} is not a shared typed array.")));
        }
        let (o, i, ty) = target(vm, args, true)?;
        let v = vm.to_raw(ty, arg(args, 2))?;
        let timeout = vm.to_number(arg(args, 3))?;
        if !is_async && !vm.can_block {
            return Err(vm.type_error("Atomics.wait cannot be called in this context"));
        }
        let Some(p) = place(vm, o, i, ty) else { return Ok(Value::Undefined) };
        let block = vm.view(o).and_then(|t| vm.buffer(t.buffer)?.block.clone());
        let mut want = [0; 8];
        want[..ty.size()].copy_from_slice(&v[..ty.size()]);
        // SAFETY: `place` has just checked it.
        let same = || unsafe { shared::load(p, ty.size()) } == u64::from_le_bytes(want);
        // A time that is no number or out of reach means forever.
        let until = Duration::try_from_secs_f64(timeout / 1000.0).ok().and_then(|d| Instant::now().checked_add(d));
        if !is_async {
            let text = match shared::wait(p, None, same) {
                None => "not-equal",
                Some(w) => match vm.sleep(&w, if timeout <= 0.0 { Some(Instant::now()) } else { until }) {
                    Some(true) => "ok",
                    Some(false) => "timed-out",
                    None => return Err(Value::Empty),
                },
            };
            return Ok(vm.new_str(text));
        }
        let r = vm.new_object();
        let wake = vm.wake.clone().unwrap_or_else(|| Arc::new(|| {}));
        let (waits, value) = if timeout <= 0.0 {
            (false, vm.new_str(if same() { "timed-out" } else { "not-equal" }))
        } else if let Some(waiter) = shared::wait(p, Some(wake), same) {
            let promise = vm.new_promise();
            vm.waits.push(crate::vm::AsyncWait { waiter, promise, until, realm: vm.realm, _block: block });
            (true, Value::Obj(promise))
        } else {
            (false, vm.new_str("not-equal"))
        };
        vm.constant(r, "async", waits, WEC);
        vm.put_data(r, a::VALUE, value);
        Ok(Value::Obj(r))
    }
    vm.method(o, "wait", 4, |vm, _, args| wait(vm, args, false));
    vm.method(o, "waitAsync", 4, |vm, _, args| wait(vm, args, true));
    vm.method(o, "pause", 0, |vm, _, args| {
        if !matches!(arg(args, 0), Value::Undefined) && !matches!(arg(args, 0), Value::Num(n) if n.trunc() == n) {
            return Err(vm.type_error("Atomics.pause: argument must be an integer"));
        }
        Ok(Value::Undefined)
    });
    vm.tag(o, "Atomics");
    let g = vm.global;
    vm.constant(g, "Atomics", o, WC);
}
