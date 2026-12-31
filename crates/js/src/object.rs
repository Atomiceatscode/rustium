//! The internal methods of objects (ECMA-262 §10).

use crate::atoms as a;
use crate::heap::*;
use crate::string::FastMap;
use crate::vm::{Res, Vm, P};
use std::collections::BTreeMap;

/// A property as found on an object. For accessors, `value` refers to the
/// pair of functions.
#[derive(Clone, Copy, Debug)]
pub struct Prop {
    pub value: Value,
    pub attrs: Attrs,
}

impl Prop {
    pub fn is_accessor(&self) -> bool {
        self.attrs & ACCESSOR != 0
    }
}

/// A property descriptor, of which parts may be missing.
#[derive(Clone, Copy, Debug, Default)]
pub struct Desc {
    pub value: Option<Value>,
    pub get: Option<Value>,
    pub set: Option<Value>,
    pub attrs: Attrs,
    /// Which attributes are given.
    pub has: Attrs,
}

impl Desc {
    pub fn data(value: Value, attrs: Attrs) -> Desc {
        Desc { value: Some(value), attrs, has: WEC, ..Desc::default() }
    }
    pub fn value(value: Value) -> Desc {
        Desc { value: Some(value), ..Desc::default() }
    }
    pub fn is_accessor(&self) -> bool {
        self.get.is_some() || self.set.is_some()
    }
    pub fn is_data(&self) -> bool {
        self.value.is_some() || self.has & W != 0
    }
}

const MAX_GAP: usize = 4096;

impl Object {
    #[inline]
    pub fn elem(&self, i: u32) -> Option<Prop> {
        match &self.elems {
            Elems::Dense(v) => match v.get(i as usize) {
                None | Some(Value::Empty) => None,
                Some(&value) => Some(Prop { value, attrs: WEC }),
            },
            Elems::Frozen(v) => v.get(i as usize).filter(|v| !v.is_empty()).map(|&value| Prop { value, attrs: E }),
            Elems::Sparse(m) => m.get(&i).map(|&(value, attrs)| Prop { value, attrs }),
        }
    }

    /// The elements if they are simple data. Holes are `Empty`.
    #[inline]
    pub fn list(&self) -> Option<&Vec<Value>> {
        match &self.elems {
            Elems::Dense(v) | Elems::Frozen(v) => Some(v),
            Elems::Sparse(_) => None,
        }
    }

    /// Stores elements individually, which allows for attributes.
    pub fn make_sparse(&mut self) -> &mut BTreeMap<u32, (Value, Attrs)> {
        let attrs = if matches!(self.elems, Elems::Frozen(_)) { E } else { WEC };
        if let Some(v) = self.list() {
            let all = v.iter().enumerate().filter(|(_, v)| !v.is_empty());
            let map = all.map(|(i, &v)| (i as u32, (v, attrs))).collect();
            self.elems = Elems::Sparse(Box::new(map));
        }
        match &mut self.elems {
            Elems::Sparse(m) => m,
            _ => unreachable!(),
        }
    }

    pub fn set_elem(&mut self, i: u32, value: Value, attrs: Attrs) {
        if let (Elems::Dense(v), WEC) = (&mut self.elems, attrs) {
            let at = i as usize;
            if at < v.len() {
                v[at] = value;
                return;
            }
            // Arrays made with a length are likely to be filled.
            let room = match self.kind {
                Kind::Array { len, .. } if len <= 1 << 24 => len as usize,
                _ => 0,
            };
            if at <= v.len() + v.len() / 4 + MAX_GAP || at < room {
                make_room(v, at + 1);
                v.resize(at, Value::Empty);
                v.push(value);
                if let Kind::Array { len, .. } = &mut self.kind {
                    *len = (*len).max(i + 1);
                }
                return;
            }
        }
        if let Kind::Array { len, .. } = &mut self.kind {
            *len = (*len).max(i + 1);
        }
        self.make_sparse().insert(i, (value, attrs));
    }

    pub fn remove_elem(&mut self, i: u32) {
        match &mut self.elems {
            Elems::Dense(v) => {
                if i as usize + 1 == v.len() {
                    v.pop();
                } else if let Some(x) = v.get_mut(i as usize) {
                    *x = Value::Empty;
                }
            }
            _ => drop(self.make_sparse().remove(&i)),
        }
    }

    pub fn elem_keys(&self) -> Vec<u32> {
        match &self.elems {
            Elems::Dense(v) | Elems::Frozen(v) => (0..v.len() as u32).filter(|&i| !v[i as usize].is_empty()).collect(),
            Elems::Sparse(m) => m.keys().copied().collect(),
        }
    }

    pub fn is_callable(&self) -> bool {
        match &self.kind {
            Kind::Closure(_) | Kind::Native(_) | Kind::Bound { .. } => true,
            Kind::Proxy { callable, .. } => *callable,
            _ => false,
        }
    }
}

/// Makes room for elements up to `len`. Scripts that fill one long array often
/// fill many, so once there was one, others grow in larger steps: moving them
/// costs more than memory that nothing has touched.
#[inline]
pub(crate) fn make_room(v: &mut Vec<Value>, len: usize) {
    if len > v.capacity() && v.capacity() >= 4096 {
        more_room(v, len);
    }
}
#[cold]
fn more_room(v: &mut Vec<Value>, len: usize) {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    static LONGEST: AtomicUsize = AtomicUsize::new(0);
    let double = v.capacity() * 2;
    let room = if LONGEST.load(Relaxed) >= double * 2 { double * 2 } else { double };
    if room >= len {
        v.reserve_exact(room - v.len());
        LONGEST.fetch_max(room, Relaxed);
    }
}

impl Vm {
    // ---- creation -----------------------------------------------------

    /// The shape of empty objects with this prototype.
    pub fn shape_for(&mut self, proto: Option<ObjId>) -> ShapeId {
        if let Some(p) = proto {
            let p = &mut self.heap[p];
            if !p.is_proto {
                p.is_proto = true;
                if !matches!(&p.elems, Elems::Dense(v) if v.is_empty()) {
                    self.indexed_protos = true;
                }
            }
        }
        self.heap.shapes.root(proto)
    }
    pub fn new_with(&mut self, proto: Option<ObjId>, kind: Kind) -> ObjId {
        let s = self.shape_for(proto);
        self.heap.new_obj(s, kind)
    }
    /// An object that many others will have as their prototype. Its shape is
    /// its own, as no other object will ever look like it.
    pub fn new_prototype(&mut self, proto: Option<ObjId>) -> ObjId {
        let shared = self.shape_for(proto);
        let own = self.heap.shapes.detach(shared, proto);
        self.heap.new_obj(own, Kind::Ordinary)
    }
    pub fn new_kind(&mut self, proto: P, kind: Kind) -> ObjId {
        let p = self.p(proto);
        self.new_with(Some(p), kind)
    }
    pub fn new_object(&mut self) -> ObjId {
        let s = self.object_shape;
        self.heap.new_obj(s, Kind::Ordinary)
    }
    pub fn new_array(&mut self, items: Vec<Value>) -> ObjId {
        let s = self.array_shape;
        self.heap.allocated += items.len() * 16;
        let o = self.heap.new_obj(s, Kind::Array { len: items.len() as u32, fixed: false });
        self.heap[o].elems = Elems::Dense(items);
        o
    }

    /// An array of some values on the stack.
    pub(crate) fn array_of(&mut self, at: usize, n: usize) -> Value {
        self.heap.allocated += n * 16;
        let o = self.heap.new_obj(self.array_shape, Kind::Array { len: n as u32, fixed: false });
        let l = &self.stack[at..at + n];
        match &mut self.heap.objs[o.i()].elems {
            Elems::Dense(v) if v.is_empty() => v.extend(l.iter().map(Value::solid)),
            e => *e = Elems::Dense(l.to_vec()),
        }
        Value::Obj(o)
    }

    /// A deep copy of a value that is made of nothing but simple values,
    /// ordinary objects of this realm and arrays, as `structuredClone` makes it.
    pub fn copy_plain(&mut self, v: Value) -> Option<Value> {
        self.copy_plain_part(v, &mut FastMap::default(), 0)
    }
    fn copy_plain_part(&mut self, v: Value, seen: &mut FastMap<ObjId, ObjId>, depth: usize) -> Option<Value> {
        let o = match v {
            Value::Obj(o) => o,
            Value::Sym(_) => return None,
            v => return Some(v),
        };
        if let Some(&c) = seen.get(&o) {
            return Some(Value::Obj(c));
        }
        let shape = self.heap[o].shape;
        let is_array = match self.heap[o].kind {
            Kind::Ordinary => false,
            Kind::Array { .. } if shape == self.array_shape => true,
            _ => return None,
        };
        let shapes = &self.heap.shapes;
        let wrong = |k: PropKey, a: Attrs| !matches!(k, PropKey::Str(_)) || a != W | E | C;
        let same = |a: ShapeId, b: ShapeId| shapes.get(a).proto == shapes.get(b).proto;
        if depth > 200 || !is_array && (shapes.get(shape).unique || !same(shape, self.object_shape) || shapes.any(shape, wrong)) {
            return None;
        }
        let (n, m) = (self.heap[o].slots.len(), match &self.heap[o].elems {
            Elems::Dense(l) | Elems::Frozen(l) => l.len(),
            Elems::Sparse(_) => return None,
        });
        let copy = match self.heap[o].kind {
            Kind::Array { len, .. } => {
                let c = self.array_for(m);
                self.heap[c].kind = Kind::Array { len, fixed: false };
                c
            }
            _ => self.heap.new_obj(shape, Kind::Ordinary),
        };
        seen.insert(o, copy);
        self.heap.allocated += (n + m) * 16;
        let mut l = Vec::with_capacity(m);
        for i in 0..m {
            let (Elems::Dense(e) | Elems::Frozen(e)) = &self.heap[o].elems else { return None };
            let v = e[i];
            l.push(self.copy_plain_part(v, seen, depth + 1)?);
        }
        if m > 0 {
            self.heap[copy].elems = Elems::Dense(l);
        }
        // Arrays may have their length in a slot, which `new_obj` sees to.
        if !is_array {
            let mut l = Vec::with_capacity(n);
            for i in 0..n {
                let v = self.heap[o].slots[i];
                l.push(self.copy_plain_part(v, seen, depth + 1)?);
            }
            self.heap[copy].slots = l;
        }
        Some(Value::Obj(copy))
    }

    /// An empty array with room for some elements.
    pub fn array_for(&mut self, n: usize) -> ObjId {
        let o = self.heap.new_obj(self.array_shape, Kind::Array { len: 0, fixed: false });
        if let Elems::Dense(v) = &mut self.heap.objs[o.i()].elems {
            v.reserve(n);
        }
        o
    }

    pub fn accessor(&mut self, get: Value, set: Value) -> Value {
        Value::Obj(self.heap.new_obj(ShapeId(1), Kind::Accessor { get, set }))
    }
    pub fn accessor_parts(&self, v: Value) -> (Value, Value) {
        match v {
            Value::Obj(o) => match self.heap[o].kind {
                Kind::Accessor { get, set } => (get, set),
                _ => (Value::Undefined, Value::Undefined),
            },
            _ => (Value::Undefined, Value::Undefined),
        }
    }

    // ---- raw access ---------------------------------------------------

    /// Creates or replaces an own property without any checks.
    pub fn put(&mut self, o: ObjId, key: PropKey, value: Value, attrs: Attrs) {
        let heap = &mut self.heap;
        heap.touch(o);
        let obj = &mut heap.objs[o.i()];
        if let PropKey::Index(i) = key {
            if obj.is_proto {
                self.indexed_protos = true;
            }
            heap.allocated += 16;
            obj.set_elem(i, value, attrs);
            return;
        }
        match heap.shapes.find(obj.shape, key) {
            Some((slot, old)) => {
                if old != attrs {
                    if !heap.shapes.get(obj.shape).unique {
                        let proto = heap.shapes.get(obj.shape).proto;
                        obj.shape = heap.shapes.detach(obj.shape, proto);
                    }
                    heap.shapes.set_attrs(obj.shape, slot, attrs);
                    heap.epoch += obj.is_proto as u32;
                }
                obj.slots[slot] = value;
            }
            None => {
                obj.shape = heap.shapes.with(obj.shape, key, attrs);
                obj.slots.push(value);
                heap.allocated += 16;
                heap.epoch += obj.is_proto as u32;
            }
        }
    }
    /// An ordinary data property, as if assigned.
    pub fn put_data(&mut self, o: ObjId, key: impl Into<PropKey>, value: impl Into<Value>) {
        self.put(o, key.into(), value.into(), WEC);
    }

    /// An own named property, without looking at what kind of object it is.
    pub fn slot(&mut self, o: ObjId, key: PropKey) -> Option<Prop> {
        let obj = &self.heap.objs[o.i()];
        let (slot, attrs) = self.heap.shapes.find(obj.shape, key)?;
        let mut value = obj.slots[slot];
        if value.is_empty() {
            value = self.materialize(o, key);
            // Creating it might have changed the object.
            if let Some((slot, _)) = self.heap.shapes.find(self.heap[o].shape, key) {
                self.heap[o].slots[slot] = value;
            }
        }
        Some(Prop { value, attrs })
    }

    /// Creates properties that most programs never look at.
    fn materialize(&mut self, o: ObjId, key: PropKey) -> Value {
        match &self.heap[o].kind {
            Kind::Closure(c) => {
                let (generator, is_async) = (c.func.is_generator, c.func.is_async);
                if generator {
                    let proto = self.p(if is_async { P::AsyncGenerator } else { P::Generator });
                    return self.new_with(Some(proto), Kind::Ordinary).into();
                }
                let proto = self.new_object();
                self.put(proto, a::CONSTRUCTOR.into(), Value::Obj(o), WC);
                proto.into()
            }
            Kind::Error(Some(t)) => {
                let t = t.clone();
                let s = self.format_trace(&t);
                self.new_str(s)
            }
            _ => self.hooks.materialize.map_or(Value::Undefined, |f| f(self, o, key)),
        }
    }

    // ---- own properties -----------------------------------------------

    pub fn get_own(&mut self, o: ObjId, key: PropKey) -> Res<Option<Prop>> {
        let obj = &self.heap.objs[o.i()];
        if let PropKey::Index(i) = key {
            match &obj.kind {
                Kind::Proxy { .. } => return self.proxy_get_own(o, key),
                Kind::TypedArray(_) => {
                    let attrs = if self.is_immutable(o) { E } else { WEC };
                    return Ok(self.typed_get(o, i as usize).map(|value| Prop { value, attrs }));
                }
                Kind::String(s) => {
                    let s = *s;
                    if (i as usize) < self.heap.str_len(s) {
                        let c = self.heap.str(s).slice(i as usize, i as usize + 1);
                        return Ok(Some(Prop { value: self.new_str(c), attrs: E }));
                    }
                }
                Kind::Arguments { env, mapped } => {
                    if let Some(Some(slot)) = mapped.get(i as usize) {
                        let value = self.heap.envs[env.i()].vars[*slot as usize];
                        let attrs = obj.elem(i).map_or(WEC, |p| p.attrs);
                        return Ok(Some(Prop { value, attrs }));
                    }
                }
                Kind::Module(_) => return self.module_get_own(o, key),
                Kind::Host(_) => {
                    if let Some(p) = self.host_get_own(o, key)? {
                        return Ok(Some(p));
                    }
                }
                _ => {}
            }
            return Ok(self.heap[o].elem(i));
        }
        match &obj.kind {
            Kind::Array { len, fixed } if key == PropKey::Str(a::LENGTH) => {
                return Ok(Some(Prop { value: Value::Num(*len as f64), attrs: if *fixed { 0 } else { W } }));
            }
            Kind::String(s) if key == PropKey::Str(a::LENGTH) => {
                return Ok(Some(Prop { value: Value::Num(self.heap.str_len(*s) as f64), attrs: 0 }));
            }
            Kind::Proxy { .. } => return self.proxy_get_own(o, key),
            Kind::Module(_) => return self.module_get_own(o, key),
            Kind::TypedArray(_) => {
                if self.numeric_key(key).is_some() {
                    return Ok(None);
                }
            }
            Kind::Host(_) => {
                if let Some(p) = self.host_get_own(o, key)? {
                    return Ok(Some(p));
                }
            }
            _ => {}
        }
        Ok(self.slot(o, key))
    }

    /// Whether a string key is the text of a number that is not an array
    /// index, such as "-0" or "1.5", which typed arrays treat specially.
    pub fn numeric_key(&self, key: PropKey) -> Option<f64> {
        let PropKey::Str(k) = key else { return None };
        let s = self.heap.atoms.get(k);
        if s.is_empty() || !matches!(s.at(0), 0x2d | 0x30..=0x39 | 0x49 | 0x4e) {
            return None;
        }
        if s.is("-0") {
            return Some(-0.0);
        }
        let n = crate::number::from_str(s);
        s.is(&crate::number::to_string(n)).then_some(n)
    }

    /// Own property keys in order, without private names.
    pub fn own_keys(&mut self, o: ObjId) -> Res<Vec<PropKey>> {
        if matches!(&self.heap[o].kind, Kind::Module(m) if m.deferred) {
            self.run_deferred(o)?;
        }
        let obj = &self.heap.objs[o.i()];
        let mut out: Vec<PropKey> = Vec::new();
        match &obj.kind {
            Kind::Proxy { .. } => return self.proxy_own_keys(o),
            Kind::Module(m) => {
                out.extend(m.exports.iter().map(|e| e.0));
                out.push(PropKey::Sym(crate::vm::SYM_TO_STRING_TAG));
                return Ok(out);
            }
            Kind::String(s) => out.extend((0..self.heap.str_len(*s) as u32).map(PropKey::Index)),
            Kind::TypedArray(_) => out.extend((0..self.typed_len(o) as u32).map(PropKey::Index)),
            Kind::Arguments { mapped, .. } => {
                let more = (0..mapped.len() as u32).filter(|&i| mapped[i as usize].is_some() && obj.elem(i).is_none());
                out.extend(more.map(PropKey::Index));
            }
            Kind::Host(_) => out = self.host_own_keys(o)?,
            _ => {}
        }
        let obj = &self.heap.objs[o.i()];
        if self.is_foreign(o) {
            return Ok(out);
        }
        let mixed = !out.is_empty();
        out.extend(obj.elem_keys().into_iter().map(PropKey::Index));
        if mixed && matches!(obj.kind, Kind::Arguments { .. }) {
            out.sort_by_key(|k| if let PropKey::Index(i) = k { *i } else { u32::MAX });
        }
        if matches!(obj.kind, Kind::Array { .. } | Kind::String(_)) {
            out.push(a::LENGTH.into());
        }
        let keys = self.heap.shapes.keys(obj.shape);
        out.extend(keys.iter().map(|k| k.0).filter(|k| matches!(k, PropKey::Str(_))));
        let syms = &self.heap.syms;
        out.extend(keys.iter().map(|k| k.0).filter(|k| matches!(k, PropKey::Sym(s) if !syms[s.i()].private)));
        Ok(out)
    }

    /// Defines a property as far as the current one allows it.
    pub fn define(&mut self, o: ObjId, key: PropKey, d: Desc) -> Res<bool> {
        match &self.heap[o].kind {
            Kind::Proxy { .. } => return self.proxy_define(o, key, d),
            Kind::Array { len, fixed } => {
                if key == PropKey::Str(a::LENGTH) {
                    return self.define_array_length(o, d);
                }
                if matches!(key, PropKey::Index(i) if i >= *len && *fixed) {
                    return Ok(false);
                }
            }
            Kind::TypedArray(_) => {
                if let PropKey::Index(i) = key {
                    let wrong = d.is_accessor() || d.has & !d.attrs & WEC != 0 && !self.is_immutable(o);
                    if wrong || i as usize >= self.typed_len(o) {
                        return Ok(false);
                    }
                    if self.is_immutable(o) {
                        let cur = self.get_own(o, key)?;
                        return Ok(self.merge_desc(cur, &d, false).is_some());
                    }
                    if let Some(v) = d.value {
                        self.typed_set(o, i as f64, v)?;
                    }
                    return Ok(true);
                }
                if self.numeric_key(key).is_some() {
                    return Ok(false);
                }
            }
            Kind::Host(_) => {
                if let Some(r) = self.host_define(o, key, &d)? {
                    return Ok(r);
                }
            }
            Kind::Module(_) => {
                let Some(cur) = self.get_own(o, key)? else { return Ok(false) };
                let fine = d.has & C & (d.attrs ^ cur.attrs) == 0
                    && d.has & E & (d.attrs ^ cur.attrs) == 0
                    && d.has & W & (d.attrs ^ cur.attrs) == 0
                    && !d.is_accessor()
                    && d.value.is_none_or(|v| self.same_value(v, cur.value));
                return Ok(fine);
            }
            _ => {}
        }
        let cur = self.get_own(o, key)?;
        let extensible = self.heap[o].extensible;
        let Some((value, attrs)) = self.merge_desc(cur, &d, extensible) else { return Ok(false) };
        if let (PropKey::Index(i), Kind::Arguments { env, mapped }) = (key, &mut self.heap[o].kind) {
            if let Some(Some(slot)) = mapped.get(i as usize).copied() {
                let env = *env;
                let unlink = d.is_accessor() || d.has & W != 0 && d.attrs & W == 0;
                if unlink {
                    mapped[i as usize] = None;
                }
                if let Some(v) = d.value {
                    self.heap.touch_env(env).vars[slot as usize] = v;
                }
                if !unlink {
                    // Its value stays in the environment.
                    if attrs != WEC {
                        self.heap[o].make_sparse().insert(i, (Value::Undefined, attrs));
                    }
                    return Ok(true);
                }
            }
        }
        self.put(o, key, value, attrs);
        Ok(true)
    }

    /// What a property becomes when the descriptor is applied to it, if that
    /// is allowed (§10.1.6.3).
    pub fn merge_desc(&mut self, cur: Option<Prop>, d: &Desc, extensible: bool) -> Option<(Value, Attrs)> {
        let Some(cur) = cur else {
            if !extensible {
                return None;
            }
            let attrs = d.attrs & d.has;
            if d.is_accessor() {
                let v = self.accessor(d.get.unwrap_or(Value::Undefined), d.set.unwrap_or(Value::Undefined));
                return Some((v, attrs & (E | C) | ACCESSOR));
            }
            return Some((d.value.unwrap_or(Value::Undefined), attrs));
        };
        let mut attrs = cur.attrs & !d.has | d.attrs & d.has;
        if cur.attrs & C == 0 {
            if d.has & C != 0 && d.attrs & C != 0 || (attrs ^ cur.attrs) & E != 0 {
                return None;
            }
            if d.is_accessor() && !cur.is_accessor() || d.is_data() && cur.is_accessor() {
                return None;
            }
            if cur.is_accessor() {
                let (get, set) = self.accessor_parts(cur.value);
                if d.get.is_some_and(|g| !self.same_value(g, get)) || d.set.is_some_and(|s| !self.same_value(s, set)) {
                    return None;
                }
            } else if cur.attrs & W == 0 {
                if attrs & W != 0 || d.value.is_some_and(|v| !self.same_value(v, cur.value)) {
                    return None;
                }
            }
        }
        if d.is_accessor() {
            let (get, set) = if cur.is_accessor() { self.accessor_parts(cur.value) } else { Default::default() };
            let v = self.accessor(d.get.unwrap_or(get), d.set.unwrap_or(set));
            return Some((v, attrs & (E | C) | ACCESSOR));
        }
        if cur.is_accessor() {
            if !d.is_data() {
                return Some((cur.value, attrs & (E | C) | ACCESSOR));
            }
            attrs = attrs & (E | C) | d.attrs & d.has & W;
            return Some((d.value.unwrap_or(Value::Undefined), attrs));
        }
        Some((d.value.unwrap_or(cur.value), attrs))
    }

    fn define_array_length(&mut self, o: ObjId, d: Desc) -> Res<bool> {
        let new = match d.value {
            Some(v) => {
                let n = self.to_uint32(v)?;
                if n as f64 != self.to_number(v)? {
                    return Err(self.range_error("Invalid array length"));
                }
                Some(n)
            }
            None => None,
        };
        let Kind::Array { len, fixed } = self.heap[o].kind else { return Ok(false) };
        if d.is_accessor() || d.has & d.attrs & (E | C) != 0 || fixed && d.has & d.attrs & W != 0 {
            return Ok(false);
        }
        if fixed && new.is_some_and(|n| n != len) {
            return Ok(false);
        }
        let done = new.is_none_or(|n| self.set_array_length(o, n));
        if d.has & W != 0 && d.attrs & W == 0 {
            if let Kind::Array { fixed, .. } = &mut self.heap[o].kind {
                *fixed = true;
            }
        }
        Ok(done)
    }

    /// Changes the length of a real array. Fails if an element in the way
    /// cannot be deleted.
    pub fn set_array_length(&mut self, o: ObjId, mut n: u32) -> bool {
        let obj = &mut self.heap[o];
        let mut done = true;
        match &mut obj.elems {
            Elems::Dense(v) => v.truncate(n as usize),
            Elems::Frozen(v) => {
                let used = v.iter().rposition(|v| !v.is_empty()).map_or(0, |i| i as u32 + 1);
                (n, done) = (n.max(used), n >= used);
            }
            Elems::Sparse(m) => {
                if let Some((&i, _)) = m.iter().rev().take_while(|(&i, _)| i >= n).find(|(_, e)| e.1 & C == 0) {
                    (n, done) = (i + 1, false);
                }
                m.split_off(&n);
            }
        }
        if let Kind::Array { len, .. } = &mut obj.kind {
            *len = n;
        }
        done
    }

    pub fn delete(&mut self, o: ObjId, key: PropKey) -> Res<bool> {
        match &self.heap[o].kind {
            Kind::Proxy { .. } => return self.proxy_delete(o, key),
            Kind::Module(m) if m.deferred && !m.is_plain(key) => {
                self.run_deferred(o)?;
                return Ok(self.module_find(o, key).is_none());
            }
            Kind::Module(_) if self.module_find(o, key).is_some() => return Ok(false),
            Kind::Module(_) | Kind::TypedArray(_) | Kind::String(_) | Kind::Array { .. } => {
                let own = self.get_own(o, key)?;
                if matches!(self.heap[o].kind, Kind::Module(_) | Kind::TypedArray(_)) && matches!(key, PropKey::Index(_)) {
                    return Ok(own.is_none());
                }
                if own.is_some_and(|p| p.attrs & C == 0) {
                    return Ok(false);
                }
            }
            Kind::Host(_) => {
                if let Some(r) = self.host_delete(o, key)? {
                    return Ok(r);
                }
            }
            _ => {}
        }
        let heap = &mut self.heap;
        heap.touch(o);
        let obj = &mut heap.objs[o.i()];
        if let PropKey::Index(i) = key {
            let own = obj.elem(i);
            if own.is_some_and(|p| p.attrs & C == 0) {
                return Ok(false);
            }
            if let Kind::Arguments { mapped, .. } = &mut obj.kind {
                if let Some(m) = mapped.get_mut(i as usize) {
                    *m = None;
                }
            }
            obj.remove_elem(i);
            return Ok(true);
        }
        let Some((slot, attrs)) = heap.shapes.find(obj.shape, key) else { return Ok(true) };
        if attrs & C == 0 {
            return Ok(false);
        }
        if !heap.shapes.get(obj.shape).unique {
            let proto = heap.shapes.get(obj.shape).proto;
            obj.shape = heap.shapes.detach(obj.shape, proto);
        }
        obj.slots[slot] = Value::Undefined;
        if let Some(keep) = heap.shapes.remove(obj.shape, key, slot) {
            obj.slots = keep.into_iter().map(|i| obj.slots[i]).collect();
        }
        heap.epoch += obj.is_proto as u32;
        Ok(true)
    }

    // ---- prototypes ---------------------------------------------------

    #[inline]
    pub fn proto_of(&self, o: ObjId) -> Option<ObjId> {
        self.heap.shapes.get(self.heap[o].shape).proto
    }
    pub fn get_proto(&mut self, o: ObjId) -> Res<Option<ObjId>> {
        if matches!(self.heap[o].kind, Kind::Proxy { .. }) {
            return self.proxy_get_proto(o);
        }
        if self.is_foreign(o) {
            return Ok(None);
        }
        Ok(self.proto_of(o))
    }
    fn is_foreign(&self, o: ObjId) -> bool {
        self.heap[o].closed & LOCKED != 0 && matches!(self.heap[o].kind, Kind::Host(_)) && self.hooks.foreign.is_some_and(|f| f(self, o))
    }

    pub fn set_proto(&mut self, o: ObjId, proto: Option<ObjId>) -> Res<bool> {
        if matches!(self.heap[o].kind, Kind::Proxy { .. }) {
            return self.proxy_set_proto(o, proto);
        }
        if self.get_proto(o)? == proto {
            return Ok(true);
        }
        if !self.heap[o].extensible || self.heap[o].closed & (LOCKED | KEPT) != 0 || self.immutable_proto == Some(o) || matches!(self.heap[o].kind, Kind::Module(_)) {
            return Ok(false);
        }
        let mut p = proto;
        while let Some(x) = p {
            if x == o {
                return Ok(false);
            }
            if matches!(self.heap[x].kind, Kind::Proxy { .. }) {
                break;
            }
            p = self.proto_of(x);
        }
        self.force_proto(o, proto);
        Ok(true)
    }
    pub fn force_proto(&mut self, o: ObjId, proto: Option<ObjId>) {
        // Rebuild the shape under the new prototype, so that classes of
        // objects that are set up this way still share theirs.
        let old = self.heap[o].shape;
        let mut shape = self.shape_for(proto);
        if self.heap.shapes.get(old).unique {
            shape = self.heap.shapes.detach(old, proto);
        } else {
            for (k, attrs) in self.heap.shapes.keys(old) {
                shape = self.heap.shapes.with(shape, k, attrs);
            }
        }
        self.heap[o].shape = shape;
        self.heap.epoch += self.heap[o].is_proto as u32;
    }

    pub fn is_extensible(&mut self, o: ObjId) -> Res<bool> {
        if matches!(self.heap[o].kind, Kind::Proxy { .. }) {
            return self.proxy_is_extensible(o);
        }
        Ok(self.heap[o].extensible)
    }
    pub fn prevent_extensions(&mut self, o: ObjId) -> Res<bool> {
        match &self.heap[o].kind {
            Kind::Proxy { .. } => return self.proxy_prevent_extensions(o),
            _ if self.heap[o].closed & LOCKED != 0 => return Ok(false),
            Kind::TypedArray(t) if t.len.is_none() || self.is_resizable(t.buffer) => return Ok(false),
            _ => {}
        }
        if self.heap[o].extensible {
            // Cached additions must not apply to it.
            self.close(o, Closing::Extensions);
        }
        Ok(true)
    }

    /// Gives an object the shape of one that is closed. Its elements aren't
    /// looked at.
    pub(crate) fn close(&mut self, o: ObjId, how: Closing) {
        let heap = &mut self.heap;
        let (syms, obj) = (&heap.syms, &mut heap.objs[o.i()]);
        let is_private = |k| matches!(k, PropKey::Sym(s) if syms[s.i()].private);
        obj.shape = heap.shapes.close(obj.shape, how, is_private);
        obj.extensible = false;
        heap.epoch += obj.is_proto as u32;
    }

    // ---- lookup along the prototype chain -----------------------------

    /// Finds a property on an object or its prototypes. Proxies on the way
    /// have to be handled by the caller, who gets them as the error.
    pub(crate) fn lookup(&mut self, o: ObjId, key: PropKey) -> Res<Result<Option<(ObjId, Prop)>, ObjId>> {
        let mut cur = o;
        loop {
            let obj = &self.heap.objs[cur.i()];
            let own = match (&obj.kind, key) {
                (Kind::Proxy { .. }, _) => return Ok(Err(cur)),
                (Kind::Ordinary | Kind::Closure(_) | Kind::Native(_) | Kind::Error(_), _) | (Kind::Array { .. }, PropKey::Index(_)) => {
                    match key {
                        PropKey::Index(i) => obj.elem(i),
                        _ => self.slot(cur, key),
                    }
                }
                _ => self.get_own(cur, key)?,
            };
            if let Some(p) = own {
                return Ok(Ok(Some((cur, p))));
            }
            if let Kind::TypedArray(_) = self.heap[cur].kind {
                if matches!(key, PropKey::Index(_)) || self.numeric_key(key).is_some() {
                    return Ok(Ok(None));
                }
            }
            match self.proto_of(cur) {
                Some(p) => cur = p,
                None => return Ok(Ok(None)),
            }
        }
    }

    pub fn get(&mut self, o: ObjId, key: impl Into<PropKey>) -> Res {
        self.get_with(o, key.into(), Value::Obj(o))
    }
    pub fn get_with(&mut self, o: ObjId, key: PropKey, receiver: Value) -> Res {
        let v = match self.lookup(o, key)? {
            Ok(None) => return Ok(Value::Undefined),
            Ok(Some((_, p))) if !p.is_accessor() => p.value,
            Ok(Some((_, p))) => match self.accessor_parts(p.value).0 {
                Value::Undefined => {
                    // Those of other origins do not even tell that.
                    let denied = self.hooks.denied.filter(|_| self.is_foreign(o));
                    return denied.map_or(Ok(Value::Undefined), |f| Err(f(self)));
                }
                f => self.call(f, receiver, &[])?,
            },
            Err(proxy) => self.proxy_get(proxy, key, receiver)?,
        };
        self.keep(v);
        Ok(v)
    }

    /// Like [`Vm::get`] for any value, which may be a primitive.
    pub fn get_v(&mut self, v: Value, key: impl Into<PropKey>) -> Res {
        let key = key.into();
        match v {
            Value::Obj(o) => self.get_with(o, key, v),
            Value::Str(s) => {
                match key {
                    PropKey::Str(a::LENGTH) => return Ok(Value::Num(self.heap.str_len(s) as f64)),
                    PropKey::Index(i) if (i as usize) < self.heap.str_len(s) => {
                        if let Some(u) = self.heap.unit_at(s, i as usize) {
                            return Ok(Value::Str(self.heap.unit_str(u)));
                        }
                    }
                    _ => {}
                }
                let p = self.p(P::String);
                self.get_with(p, key, v)
            }
            _ => match self.proto_of_primitive(v) {
                Some(p) => self.get_with(p, key, v),
                None => {
                    let what = if matches!(v, Value::Null) { "null" } else { "undefined" };
                    let k = self.key_text(key);
                    Err(self.type_error(format!("Cannot read properties of {what} (reading '{k}')")))
                }
            },
        }
    }
    pub fn proto_of_primitive(&self, v: Value) -> Option<ObjId> {
        Some(self.p(match v {
            Value::Str(_) => P::String,
            Value::Num(_) => P::Number,
            Value::Bool(_) => P::Boolean,
            Value::Sym(_) => P::Symbol,
            Value::Big(_) => P::BigInt,
            _ => return None,
        }))
    }

    /// A property that should be a function, or is `undefined` or `null`.
    pub fn get_method(&mut self, v: Value, key: impl Into<PropKey>) -> Res<Option<Value>> {
        let key = key.into();
        let f = self.get_v(v, key)?;
        if f.is_nullish() {
            return Ok(None);
        }
        if !self.is_callable(f) {
            let what = self.describe(f);
            return Err(self.type_error(format!("{what} is not a function")));
        }
        Ok(Some(f))
    }

    pub fn has_property(&mut self, o: ObjId, key: PropKey) -> Res<bool> {
        if let Kind::Module(m) = &self.heap[o].kind {
            if m.deferred && !m.is_plain(key) {
                self.run_deferred(o)?;
            }
            // Unlike reading, this works before the variable has a value.
            return Ok(self.module_find(o, key).is_some() || key == PropKey::Sym(crate::vm::SYM_TO_STRING_TAG));
        }
        match self.lookup(o, key)? {
            Ok(p) => Ok(p.is_some()),
            Err(proxy) => self.proxy_has(proxy, key),
        }
    }

    /// Assigns. The result tells whether that was allowed.
    pub fn set_with(&mut self, o: ObjId, key: PropKey, v: Value, receiver: Value) -> Res<bool> {
        if receiver_is(receiver, o) {
            if let Some(done) = self.set_simple(o, key, v) {
                return Ok(done);
            }
        }
        // Typed arrays do not pass on assignments to indices.
        let mut cur = o;
        loop {
            match &self.heap[cur].kind {
                Kind::Proxy { .. } => return self.proxy_set(cur, key, v, receiver),
                Kind::TypedArray(_) => {
                    let index = match key {
                        PropKey::Index(i) => Some(i as f64),
                        _ => self.numeric_key(key),
                    };
                    if let Some(i) = index {
                        if self.is_immutable(cur) {
                            return Ok(false);
                        }
                        if receiver_is(receiver, cur) {
                            self.typed_set(cur, i, v)?;
                            return Ok(true);
                        }
                        if !self.typed_has(cur, i) {
                            return Ok(true);
                        }
                    }
                }
                Kind::Module(_) => return Ok(false),
                Kind::Host(_) if receiver_is(receiver, cur) => {
                    if let Some(r) = self.host_set(cur, key, v)? {
                        return Ok(r);
                    }
                }
                _ => {}
            }
            if let Some(p) = self.get_own(cur, key)? {
                if p.is_accessor() {
                    let f = self.accessor_parts(p.value).1;
                    if f.is_undefined() {
                        return Ok(false);
                    }
                    self.call(f, receiver, &[v])?;
                    return Ok(true);
                }
                if p.attrs & W == 0 {
                    return Ok(false);
                }
                break;
            }
            match self.proto_of(cur) {
                Some(p) => cur = p,
                None => break,
            }
        }
        let Value::Obj(r) = receiver else { return Ok(false) };
        match self.get_own(r, key)? {
            Some(p) => {
                if p.is_accessor() || p.attrs & W == 0 {
                    return Ok(false);
                }
                self.define(r, key, Desc::value(v))
            }
            None => self.define(r, key, Desc::data(v, WEC)),
        }
    }

    /// Changes an own data property of an ordinary object.
    fn set_simple(&mut self, o: ObjId, key: PropKey, v: Value) -> Option<bool> {
        let heap = &mut self.heap;
        heap.touch(o);
        let obj = &mut heap.objs[o.i()];
        match (&mut obj.kind, key) {
            (Kind::Ordinary | Kind::Array { .. } | Kind::Closure(_), PropKey::Index(i)) => {
                if let Elems::Dense(d) = &mut obj.elems {
                    match d.get_mut(i as usize) {
                        Some(x) if !x.is_empty() => {
                            *x = v;
                            return Some(true);
                        }
                        _ => {}
                    }
                }
                let fixed = matches!(obj.kind, Kind::Array { len, fixed: true } if i >= len);
                if !self.indexed_protos && obj.extensible && !fixed && matches!(obj.elems, Elems::Dense(_)) {
                    heap.allocated += 16;
                    obj.set_elem(i, v, WEC);
                    return Some(true);
                }
                None
            }
            (Kind::Array { .. }, PropKey::Str(a::LENGTH)) | (_, PropKey::Index(_)) => None,
            (Kind::Proxy { .. } | Kind::Module(_) | Kind::TypedArray(_) | Kind::String(_) | Kind::Host(_), _) => None,
            _ => {
                let (slot, attrs) = heap.shapes.find(obj.shape, key)?;
                if attrs & (W | ACCESSOR) != W {
                    return None;
                }
                obj.slots[slot] = v;
                Some(true)
            }
        }
    }

    /// Assigns as strict code does, failing if that is not allowed.
    pub fn set(&mut self, o: ObjId, key: impl Into<PropKey>, v: Value) -> Res<()> {
        let key = key.into();
        if self.set_with(o, key, v, Value::Obj(o))? {
            return Ok(());
        }
        Err(self.assign_error(o, key))
    }

    /// The error for an assignment that was refused.
    pub fn assign_error(&mut self, o: ObjId, key: PropKey) -> Value {
        let k = self.key_text(key);
        let what = self.describe_object(o);
        let own = self.lookup(o, key).ok().and_then(Result::ok).flatten();
        let m = match own {
            Some((_, p)) if p.is_accessor() => format!("Cannot set property {k} of {what} which has only a getter"),
            Some(_) => {
                let kind = if self.heap[o].is_callable() { "function" } else { "object" };
                format!("Cannot assign to read only property '{k}' of {kind} '{what}'")
            }
            None => format!("Cannot add property {k}, object is not extensible"),
        };
        self.type_error(m)
    }

    /// CreateDataPropertyOrThrow.
    pub fn create(&mut self, o: ObjId, key: impl Into<PropKey>, v: Value) -> Res<()> {
        self.define_or_throw(o, key.into(), Desc::data(v, WEC))
    }
    pub fn define_or_throw(&mut self, o: ObjId, key: PropKey, d: Desc) -> Res<()> {
        if self.define(o, key, d)? {
            return Ok(());
        }
        let k = self.key_text(key);
        let exists = self.get_own(o, key)?.is_some();
        Err(self.type_error(if exists {
            format!("Cannot redefine property: {k}")
        } else {
            format!("Cannot define property {k}, object is not extensible")
        }))
    }
    pub fn delete_or_throw(&mut self, o: ObjId, key: PropKey) -> Res<()> {
        if self.delete(o, key)? {
            return Ok(());
        }
        let (k, what) = (self.key_text(key), self.describe_object(o));
        Err(self.type_error(format!("Cannot delete property '{k}' of {what}")))
    }

    // ---- private members ----------------------------------------------

    fn private(&mut self, o: Value, k: Value) -> Option<(ObjId, PropKey, Option<Prop>)> {
        let (Value::Obj(o), Value::Sym(s)) = (o, k) else { return None };
        let key = PropKey::Sym(s);
        Some((o, key, self.slot(o, key)))
    }
    fn private_name(&self, k: Value) -> String {
        match k {
            Value::Sym(s) => self.heap.syms[s.i()].description.as_ref().map_or(String::new(), |d| d.to_string()),
            _ => String::new(),
        }
    }
    pub fn has_private(&mut self, o: Value, k: Value) -> Res<bool> {
        match self.private(o, k) {
            Some((_, _, p)) => Ok(p.is_some()),
            None => Err(self.type_error("Cannot use 'in' operator to search for a private field in a value that is not an object")),
        }
    }
    pub fn get_private(&mut self, o: Value, k: Value) -> Res {
        match self.private(o, k) {
            Some((_, _, Some(p))) if !p.is_accessor() => Ok(p.value),
            Some((_, _, Some(p))) => match self.accessor_parts(p.value).0 {
                Value::Undefined => {
                    let n = self.private_name(k);
                    Err(self.type_error(format!("'{n}' was defined without a getter")))
                }
                f => self.call(f, o, &[]),
            },
            _ => {
                let n = self.private_name(k);
                Err(self.type_error(format!("Cannot read private member {n} from an object whose class did not declare it")))
            }
        }
    }
    pub fn set_private(&mut self, o: Value, k: Value, v: Value) -> Res<()> {
        if let (Value::Obj(o), Value::Sym(s)) = (o, k) {
            let shape = self.heap.objs[o.i()].shape;
            if let Some((slot, attrs)) = self.heap.shapes.find(shape, PropKey::Sym(s)) {
                if attrs & W != 0 && attrs & ACCESSOR == 0 {
                    self.heap.touch(o);
                    self.heap.objs[o.i()].slots[slot] = v;
                    return Ok(());
                }
            }
        }
        let n = self.private_name(k);
        match self.private(o, k) {
            Some((_, _, Some(p))) if p.is_accessor() => match self.accessor_parts(p.value).1 {
                Value::Undefined => Err(self.type_error(format!("'{n}' was defined without a setter"))),
                f => self.call(f, o, &[v]).map(drop),
            },
            Some((o, key, Some(p))) => {
                if p.attrs & W == 0 {
                    return Err(self.type_error(format!("Private method '{n}' is not writable")));
                }
                self.put(o, key, v, p.attrs);
                Ok(())
            }
            _ => Err(self.type_error(format!("Cannot write private member {n} to an object whose class did not declare it"))),
        }
    }
    /// Adds a private field (3), method (0), getter (1) or setter (2).
    pub fn define_private(&mut self, o: Value, k: Value, v: Value, kind: u8) -> Res<()> {
        if let (3, Value::Obj(o), Value::Sym(s)) = (kind, o, k) {
            let obj = &self.heap.objs[o.i()];
            if obj.extensible && obj.closed == 0 && self.heap.shapes.find(obj.shape, PropKey::Sym(s)).is_none() {
                self.put(o, PropKey::Sym(s), v, W);
                return Ok(());
            }
        }
        let n = self.private_name(k);
        let Some((o, key, own)) = self.private(o, k) else {
            return Err(self.type_error(format!("Cannot define private member {n} on a value that is not an object")));
        };
        let twice = match own {
            Some(p) if kind == 1 || kind == 2 => {
                let (g, s) = self.accessor_parts(p.value);
                !p.is_accessor() || !if kind == 1 { g } else { s }.is_undefined()
            }
            p => p.is_some(),
        };
        if twice {
            return Err(self.type_error(format!("Cannot initialize {n} twice on the same object")));
        }
        if !self.heap[o].extensible || self.heap[o].closed & SEALED != 0 || self.heap[o].closed & LOCKED != 0 && matches!(self.heap[o].kind, Kind::Host(_)) {
            return Err(self.type_error(format!("Cannot define property {n}, object is not extensible")));
        }
        let (v, attrs) = match kind {
            0 => (v, 0),
            3 => (v, W),
            _ => {
                let (g, s) = own.map_or_else(Default::default, |p| self.accessor_parts(p.value));
                let v = if kind == 1 { self.accessor(v, s) } else { self.accessor(g, v) };
                (v, ACCESSOR)
            }
        };
        self.put(o, key, v, attrs);
        Ok(())
    }
}

fn receiver_is(v: Value, o: ObjId) -> bool {
    matches!(v, Value::Obj(r) if r == o)
}

impl Default for Value {
    fn default() -> Value {
        Value::Undefined
    }
}
