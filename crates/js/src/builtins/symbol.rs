//! `Symbol` and `Boolean`.

use crate::atoms as a;
use crate::heap::*;
use crate::vm::*;

pub fn install(vm: &mut Vm) {
    let p = vm.new_proto(P::Symbol, P::Object);
    let c = vm.class("Symbol", 0, symbol, P::Symbol);
    vm.set_intrinsic(P::SymbolCtor, c);
    for (s, name) in SYMBOLS {
        vm.constant(c, name, Value::Sym(*s), 0);
    }
    vm.method(c, "for", 1, |vm, _, args| {
        let k = vm.to_str(arg(args, 0))?;
        if let Some(&s) = vm.symbol_registry.get(&k) {
            return Ok(Value::Sym(s));
        }
        let s = vm.heap.new_symbol(Some(k.clone()), false);
        vm.heap.syms[s.i()].registered = true;
        vm.symbol_registry.insert(k, s);
        Ok(Value::Sym(s))
    });
    vm.method(c, "keyFor", 1, |vm, _, args| match arg(args, 0) {
        Value::Sym(s) => {
            let x = &vm.heap.syms[s.i()];
            match (x.registered, x.description.clone()) {
                (true, Some(d)) => Ok(vm.new_str(d)),
                _ => Ok(Value::Undefined),
            }
        }
        v => {
            let what = vm.describe(v);
            Err(vm.type_error(format!("{what} is not a symbol")))
        }
    });
    vm.method(p, "toString", 0, |vm, this, _| {
        let s = this_symbol(vm, this)?;
        let t = vm.key_text(PropKey::Sym(s));
        Ok(vm.new_str(t))
    });
    vm.method(p, "valueOf", 0, |vm, this, _| this_symbol(vm, this).map(Value::Sym));
    vm.getter(p, "description", |vm, this, _| {
        let s = this_symbol(vm, this)?;
        Ok(match vm.heap.syms[s.i()].description.clone() {
            Some(d) => vm.new_str(d),
            None => Value::Undefined,
        })
    });
    let f = vm.symbol_method(p, SYM_TO_PRIMITIVE, 1, |vm, this, _| this_symbol(vm, this).map(Value::Sym));
    vm.put(p, PropKey::Sym(SYM_TO_PRIMITIVE), Value::Obj(f), C);
    vm.tag(p, "Symbol");

    let p = vm.new_proto(P::Boolean, P::Object);
    vm.heap[p].kind = Kind::Boolean(false);
    vm.class(
        "Boolean",
        1,
        |vm, _, args| {
            let b = vm.truthy(arg(args, 0));
            match vm.new_target {
                Value::Obj(t) => vm.create_from(t, P::Boolean, Kind::Boolean(b)).map(Value::Obj),
                _ => Ok(b.into()),
            }
        },
        P::Boolean,
    );
    vm.method(p, "toString", 0, |vm, this, _| {
        let b = this_bool(vm, this, "toString")?;
        Ok(vm.atom_value(if b { a::TRUE } else { a::FALSE }))
    });
    vm.method(p, "valueOf", 0, |vm, this, _| Ok(this_bool(vm, this, "valueOf")?.into()));
}

fn symbol(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    if !vm.new_target.is_undefined() {
        return Err(vm.type_error("Symbol is not a constructor"));
    }
    let d = match arg(args, 0) {
        Value::Undefined => None,
        v => Some(vm.to_str(v)?),
    };
    Ok(Value::Sym(vm.heap.new_symbol(d, false)))
}

fn this_symbol(vm: &mut Vm, this: Value) -> Res<SymId> {
    match this {
        Value::Sym(s) => return Ok(s),
        Value::Obj(o) => {
            if let Kind::Symbol(s) = vm.heap[o].kind {
                return Ok(s);
            }
        }
        _ => {}
    }
    vm.incompatible("Symbol.prototype.valueOf", this)
}

fn this_bool(vm: &mut Vm, this: Value, name: &str) -> Res<bool> {
    match this {
        Value::Bool(b) => return Ok(b),
        Value::Obj(o) => {
            if let Kind::Boolean(b) = vm.heap[o].kind {
                return Ok(b);
            }
        }
        _ => {}
    }
    vm.incompatible(&format!("Boolean.prototype.{name}"), this)
}
