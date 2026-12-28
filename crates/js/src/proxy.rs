//! Proxies (ECMA-262 §10.5).

use crate::atoms::{self as a, Atom};
use crate::heap::*;
use crate::object::{Desc, Prop};
use crate::vm::*;

impl Vm {
    /// Target, handler and the trap if the handler has it.
    fn trap(&mut self, o: ObjId, name: Atom) -> Res<(ObjId, Value, Option<Value>)> {
        self.check_stack()?;
        let Kind::Proxy { target, handler, .. } = self.heap[o].kind else { return Err(Value::Undefined) };
        let (Some(t), Some(h)) = (target, handler) else {
            let n = self.heap.atoms.get(name).to_string();
            return Err(self.type_error(format!("Cannot perform '{n}' on a proxy that has been revoked")));
        };
        let h = Value::Obj(h);
        self.keep(Value::Obj(t));
        self.keep(h);
        let f = self.get_method(h, name)?;
        Ok((t, h, f))
    }

    fn broken<T>(&mut self, name: Atom, why: impl std::fmt::Display) -> Res<T> {
        let n = self.heap.atoms.get(name).to_string();
        Err(self.type_error(format!("'{n}' on proxy: {why}")))
    }

    pub(crate) fn proxy_get_proto(&mut self, o: ObjId) -> Res<Option<ObjId>> {
        let (t, h, f) = self.trap(o, a::GET_PROTOTYPE_OF)?;
        let Some(f) = f else { return self.get_proto(t) };
        let r = match self.call(f, h, &[Value::Obj(t)])? {
            Value::Obj(p) => Some(p),
            Value::Null => None,
            _ => return self.broken(a::GET_PROTOTYPE_OF, "trap returned neither object nor null"),
        };
        if !self.is_extensible(t)? && self.get_proto(t)? != r {
            return self.broken(a::GET_PROTOTYPE_OF, "proxy target is non-extensible but the trap did not return its actual prototype");
        }
        Ok(r)
    }

    pub(crate) fn proxy_set_proto(&mut self, o: ObjId, p: Option<ObjId>) -> Res<bool> {
        let (t, h, f) = self.trap(o, a::SET_PROTOTYPE_OF)?;
        let Some(f) = f else { return self.set_proto(t, p) };
        let r = self.call(f, h, &[Value::Obj(t), p.into()])?;
        if !self.truthy(r) {
            return Ok(false);
        }
        if !self.is_extensible(t)? && self.get_proto(t)? != p {
            return self.broken(a::SET_PROTOTYPE_OF, "trap returned truish for setting a new prototype on the non-extensible proxy target");
        }
        Ok(true)
    }

    pub(crate) fn proxy_is_extensible(&mut self, o: ObjId) -> Res<bool> {
        let (t, h, f) = self.trap(o, a::IS_EXTENSIBLE)?;
        let Some(f) = f else { return self.is_extensible(t) };
        let r = self.call(f, h, &[Value::Obj(t)])?;
        let r = self.truthy(r);
        if r != self.is_extensible(t)? {
            return self.broken(a::IS_EXTENSIBLE, format!("trap result does not reflect extensibility of proxy target (which is '{}')", !r));
        }
        Ok(r)
    }

    pub(crate) fn proxy_prevent_extensions(&mut self, o: ObjId) -> Res<bool> {
        let (t, h, f) = self.trap(o, a::PREVENT_EXTENSIONS)?;
        let Some(f) = f else { return self.prevent_extensions(t) };
        let r = self.call(f, h, &[Value::Obj(t)])?;
        let r = self.truthy(r);
        if r && self.is_extensible(t)? {
            return self.broken(a::PREVENT_EXTENSIONS, "trap returned truish but the proxy target is extensible");
        }
        Ok(r)
    }

    pub(crate) fn proxy_get_own(&mut self, o: ObjId, key: PropKey) -> Res<Option<Prop>> {
        let name = a::GET_OWN_PROPERTY_DESCRIPTOR;
        let (t, h, f) = self.trap(o, name)?;
        let Some(f) = f else { return self.get_own(t, key) };
        let k = self.key_value(key);
        let r = self.call(f, h, &[Value::Obj(t), k])?;
        let own = self.get_own(t, key)?;
        let text = self.key_text(key);
        let Value::Obj(_) = r else {
            if !r.is_undefined() {
                return self.broken(name, format!("trap returned neither object nor undefined for property '{text}'"));
            }
            let Some(p) = own else { return Ok(None) };
            if p.attrs & C == 0 {
                return self.broken(name, format!("trap returned undefined for property '{text}' which is non-configurable in the proxy target"));
            }
            if !self.is_extensible(t)? {
                return self.broken(name, format!("trap returned undefined for property '{text}' which exists in the non-extensible proxy target"));
            }
            return Ok(None);
        };
        let extensible = self.is_extensible(t)?;
        let d = self.to_descriptor(r)?;
        // Missing parts get their default values.
        let full = Desc {
            value: if d.is_accessor() { None } else { Some(d.value.unwrap_or_default()) },
            get: if d.is_accessor() { Some(d.get.unwrap_or_default()) } else { None },
            set: if d.is_accessor() { Some(d.set.unwrap_or_default()) } else { None },
            attrs: d.attrs & d.has,
            has: if d.is_accessor() { E | C } else { WEC },
        };
        if self.merge_desc(own, &full, extensible).is_none() {
            return self.broken(name, format!("trap returned descriptor for property '{text}' that is incompatible with the existing property in the proxy target"));
        }
        if full.attrs & C == 0 {
            let real = own.is_some_and(|p| p.attrs & C == 0);
            let writable = full.has & W != 0 && full.attrs & W == 0 && own.is_some_and(|p| p.attrs & W != 0);
            if !real || writable {
                return self.broken(name, format!("trap reported non-configurability for property '{text}' which is either non-existent or configurable in the proxy target"));
            }
        }
        if let (Some(get), Some(set)) = (full.get, full.set) {
            let value = self.accessor(get, set);
            return Ok(Some(Prop { value, attrs: full.attrs & (E | C) | ACCESSOR }));
        }
        Ok(Some(Prop { value: full.value.unwrap_or_default(), attrs: full.attrs }))
    }

    pub(crate) fn proxy_define(&mut self, o: ObjId, key: PropKey, d: Desc) -> Res<bool> {
        let name = a::DEFINE_PROPERTY;
        let (t, h, f) = self.trap(o, name)?;
        let Some(f) = f else { return self.define(t, key, d) };
        let (k, dv) = (self.key_value(key), self.from_descriptor(&d));
        let r = self.call(f, h, &[Value::Obj(t), k, dv])?;
        if !self.truthy(r) {
            return Ok(false);
        }
        let own = self.get_own(t, key)?;
        let extensible = self.is_extensible(t)?;
        let text = self.key_text(key);
        let fixed = d.has & C != 0 && d.attrs & C == 0;
        match own {
            None if !extensible => self.broken(name, format!("trap returned truish for adding property '{text}'  to the non-extensible proxy target")),
            None if fixed => self.broken(name, format!("trap returned truish for defining non-configurable property '{text}' which is either non-existent or configurable in the proxy target")),
            None => Ok(true),
            Some(p) => {
                if self.merge_desc(own, &d, extensible).is_none() {
                    return self.broken(name, format!("trap returned truish for adding property '{text}'  that is incompatible with the existing property in the proxy target"));
                }
                let narrowed = p.attrs & (C | W | ACCESSOR) == W && d.has & W != 0 && d.attrs & W == 0;
                if fixed && p.attrs & C != 0 || narrowed {
                    return self.broken(name, format!("trap returned truish for defining non-configurable property '{text}' which is either non-existent or configurable in the proxy target"));
                }
                Ok(true)
            }
        }
    }

    pub(crate) fn proxy_has(&mut self, o: ObjId, key: PropKey) -> Res<bool> {
        let (t, h, f) = self.trap(o, a::HAS)?;
        let Some(f) = f else { return self.has_property(t, key) };
        let k = self.key_value(key);
        let r = self.call(f, h, &[Value::Obj(t), k])?;
        if self.truthy(r) {
            return Ok(true);
        }
        if let Some(p) = self.get_own(t, key)? {
            let text = self.key_text(key);
            if p.attrs & C == 0 {
                return self.broken(a::HAS, format!("trap returned falsish for property '{text}' which exists in the proxy target as non-configurable"));
            }
            if !self.is_extensible(t)? {
                return self.broken(a::HAS, format!("trap returned falsish for property '{text}' but the proxy target is not extensible"));
            }
        }
        Ok(false)
    }

    pub(crate) fn proxy_get(&mut self, o: ObjId, key: PropKey, receiver: Value) -> Res {
        let (t, h, f) = self.trap(o, a::GET)?;
        let Some(f) = f else { return self.get_with(t, key, receiver) };
        let k = self.key_value(key);
        let r = self.call(f, h, &[Value::Obj(t), k, receiver])?;
        if let Some(p) = self.get_own(t, key)? {
            if p.attrs & C == 0 {
                let text = self.key_text(key);
                if p.attrs & (W | ACCESSOR) == 0 && !self.same_value(r, p.value) {
                    return self.broken(a::GET, format!("property '{text}' is a read-only and non-configurable data property on the proxy target but the proxy did not return its actual value"));
                }
                if p.is_accessor() && self.accessor_parts(p.value).0.is_undefined() && !r.is_undefined() {
                    return self.broken(a::GET, format!("property '{text}' is a non-configurable accessor property on the proxy target and does not have a getter function, but the trap did not return 'undefined'"));
                }
            }
        }
        Ok(r)
    }

    pub(crate) fn proxy_set(&mut self, o: ObjId, key: PropKey, v: Value, receiver: Value) -> Res<bool> {
        let (t, h, f) = self.trap(o, a::SET)?;
        let Some(f) = f else { return self.set_with(t, key, v, receiver) };
        let k = self.key_value(key);
        let r = self.call(f, h, &[Value::Obj(t), k, v, receiver])?;
        if !self.truthy(r) {
            return Ok(false);
        }
        if let Some(p) = self.get_own(t, key)? {
            if p.attrs & C == 0 {
                let text = self.key_text(key);
                if p.attrs & (W | ACCESSOR) == 0 && !self.same_value(v, p.value) {
                    return self.broken(a::SET, format!("trap returned truish for property '{text}' which exists in the proxy target as a non-configurable and non-writable data property with a different value"));
                }
                if p.is_accessor() && self.accessor_parts(p.value).1.is_undefined() {
                    return self.broken(a::SET, format!("trap returned truish for property '{text}' which exists in the proxy target as a non-configurable and non-writable accessor property without a setter"));
                }
            }
        }
        Ok(true)
    }

    pub(crate) fn proxy_delete(&mut self, o: ObjId, key: PropKey) -> Res<bool> {
        let (t, h, f) = self.trap(o, a::DELETE_PROPERTY)?;
        let Some(f) = f else { return self.delete(t, key) };
        let k = self.key_value(key);
        let r = self.call(f, h, &[Value::Obj(t), k])?;
        if !self.truthy(r) {
            return Ok(false);
        }
        if let Some(p) = self.get_own(t, key)? {
            let text = self.key_text(key);
            if p.attrs & C == 0 {
                return self.broken(a::DELETE_PROPERTY, format!("trap returned truish for property '{text}' which is non-configurable in the proxy target"));
            }
            if !self.is_extensible(t)? {
                return self.broken(a::DELETE_PROPERTY, format!("trap returned truish for property '{text}' but the proxy target is non-extensible"));
            }
        }
        Ok(true)
    }

    pub(crate) fn proxy_own_keys(&mut self, o: ObjId) -> Res<Vec<PropKey>> {
        let (t, h, f) = self.trap(o, a::OWN_KEYS)?;
        let Some(f) = f else { return self.own_keys(t) };
        let r = self.call(f, h, &[Value::Obj(t)])?;
        let Value::Obj(list) = r else {
            return Err(self.type_error("CreateListFromArrayLike called on non-object"));
        };
        let n = self.length_of(list)?;
        let mut keys = Vec::new();
        for i in 0..n as u32 {
            let v = self.get(list, PropKey::Index(i))?;
            if !matches!(v, Value::Str(_) | Value::Sym(_)) {
                let what = self.describe(v);
                return Err(self.type_error(format!("{what} is not a valid property name")));
            }
            let k = self.to_key(v)?;
            if keys.contains(&k) {
                return self.broken(a::OWN_KEYS, "trap returned duplicate entries");
            }
            keys.push(k);
        }
        let extensible = self.is_extensible(t)?;
        let mut left = keys.clone();
        for k in self.own_keys(t)? {
            let fixed = self.get_own(t, k)?.is_some_and(|p| p.attrs & C == 0);
            match left.iter().position(|&x| x == k) {
                Some(i) => drop(left.swap_remove(i)),
                None if fixed || !extensible => {
                    let text = self.key_text(k);
                    return self.broken(a::OWN_KEYS, format!("trap result did not include '{text}'"));
                }
                None => {}
            }
        }
        if !extensible && !left.is_empty() {
            return self.broken(a::OWN_KEYS, "trap returned extra keys but proxy target is non-extensible");
        }
        Ok(keys)
    }

    pub(crate) fn proxy_call(&mut self, o: ObjId, this: Value, args: &[Value]) -> Res {
        let (t, h, f) = self.trap(o, a::APPLY)?;
        let Some(f) = f else { return self.call(Value::Obj(t), this, args) };
        let list = Value::Obj(self.new_array(args.to_vec()));
        self.call(f, h, &[Value::Obj(t), this, list])
    }

    pub(crate) fn proxy_construct(&mut self, o: ObjId, args: &[Value], new_target: ObjId) -> Res {
        let (t, h, f) = self.trap(o, a::CONSTRUCT)?;
        let Some(f) = f else { return self.construct(t, args, new_target).map(Value::Obj) };
        let list = Value::Obj(self.new_array(args.to_vec()));
        let r = self.call(f, h, &[Value::Obj(t), list, Value::Obj(new_target)])?;
        if r.as_obj().is_none() {
            return Err(self.type_error("proxy [[Construct]] must return an object"));
        }
        Ok(r)
    }

    // ---- descriptors as objects ---------------------------------------

    /// A property if there is one.
    fn field(&mut self, o: ObjId, name: Atom) -> Res<Option<Value>> {
        match self.lookup(o, name.into())? {
            Ok(None) => return Ok(None),
            Ok(Some((_, p))) if !p.is_accessor() => return Ok(Some(p.value)),
            _ => {}
        }
        if self.has_property(o, name.into())? { self.get(o, name).map(Some) } else { Ok(None) }
    }

    pub fn to_descriptor(&mut self, v: Value) -> Res<Desc> {
        let Value::Obj(o) = v else {
            let what = self.describe(v);
            return Err(self.type_error(format!("Property description must be an object: {what}")));
        };
        let mut d = Desc::default();
        for (name, bit) in [(a::ENUMERABLE, E), (a::CONFIGURABLE, C)] {
            if let Some(v) = self.field(o, name)? {
                d.has |= bit;
                d.attrs |= if self.truthy(v) { bit } else { 0 };
            }
        }
        d.value = self.field(o, a::VALUE)?;
        if let Some(v) = self.field(o, a::WRITABLE)? {
            d.has |= W;
            d.attrs |= if self.truthy(v) { W } else { 0 };
        }
        for (name, setter) in [(a::GET, false), (a::SET, true)] {
            if let Some(f) = self.field(o, name)? {
                if !f.is_undefined() && !self.is_callable(f) {
                    let (w, what) = (if setter { "Setter" } else { "Getter" }, self.describe(f));
                    return Err(self.type_error(format!("{w} must be a function: {what}")));
                }
                *if setter { &mut d.set } else { &mut d.get } = Some(f);
            }
        }
        if d.is_accessor() && (d.value.is_some() || d.has & W != 0) {
            return Err(self.type_error("Invalid property descriptor. Cannot both specify accessors and a value or writable attribute"));
        }
        Ok(d)
    }

    pub fn from_descriptor(&mut self, d: &Desc) -> Value {
        let o = self.new_object();
        if let Some(v) = d.value {
            self.put_data(o, a::VALUE, v);
        }
        if d.has & W != 0 {
            self.put_data(o, a::WRITABLE, d.attrs & W != 0);
        }
        if let Some(v) = d.get {
            self.put_data(o, a::GET, v);
        }
        if let Some(v) = d.set {
            self.put_data(o, a::SET, v);
        }
        if d.has & E != 0 {
            self.put_data(o, a::ENUMERABLE, d.attrs & E != 0);
        }
        if d.has & C != 0 {
            self.put_data(o, a::CONFIGURABLE, d.attrs & C != 0);
        }
        Value::Obj(o)
    }
    pub fn from_prop(&mut self, p: &Prop) -> Value {
        let d = if p.is_accessor() {
            let (get, set) = self.accessor_parts(p.value);
            Desc { get: Some(get), set: Some(set), attrs: p.attrs, has: E | C, ..Desc::default() }
        } else {
            Desc::data(p.value, p.attrs)
        };
        self.from_descriptor(&d)
    }

    pub fn length_of(&mut self, o: ObjId) -> Res<f64> {
        if let Kind::Array { len, .. } = self.heap[o].kind {
            return Ok(len as f64);
        }
        let n = self.get(o, a::LENGTH)?;
        self.to_length(n)
    }
}
