//! The functions of `wasm:js-string`.

use super::exec::Stop;
use super::*;
use crate::string::{Str, StrBuf};

#[derive(Clone, Copy, PartialEq)]
pub enum Builtin {
    Cast,
    Test,
    FromCharCodeArray,
    IntoCharCodeArray,
    FromCharCode,
    FromCodePoint,
    CharCodeAt,
    CodePointAt,
    Length,
    Concat,
    Substring,
    Equals,
    Compare,
}
use Builtin::*;

pub fn find(name: &str) -> Option<Builtin> {
    Some(match name {
        "cast" => Cast,
        "test" => Test,
        "fromCharCodeArray" => FromCharCodeArray,
        "intoCharCodeArray" => IntoCharCodeArray,
        "fromCharCode" => FromCharCode,
        "fromCodePoint" => FromCodePoint,
        "charCodeAt" => CharCodeAt,
        "codePointAt" => CodePointAt,
        "length" => Length,
        "concat" => Concat,
        "substring" => Substring,
        "equals" => Equals,
        "compare" => Compare,
        _ => return None,
    })
}

/// The number of its type.
pub fn type_of(b: Builtin, types: &mut Types) -> u32 {
    const S: Val = EXTERNREF;
    const OUT: Val = Val::Ref(false, Heap::Extern);
    const I: Val = Val::I32;
    let units = Val::Ref(true, Heap::Def(types.of_array(Field { ty: Store::I16, mutable: true })));
    let (params, result) = match b {
        Cast => (vec![S], OUT),
        Test | Length => (vec![S], I),
        FromCharCodeArray => (vec![units, I, I], OUT),
        IntoCharCodeArray => (vec![S, units, I], I),
        FromCharCode | FromCodePoint => (vec![I], OUT),
        CharCodeAt | CodePointAt => (vec![S, I], I),
        Concat => (vec![S, S], OUT),
        Substring => (vec![S, I, I], OUT),
        Equals | Compare => (vec![S, S], I),
    };
    types.of_func(FuncType { params, results: vec![result] })
}

/// Runs one with its arguments, which make room for the result.
pub fn run(vm: &mut Vm, b: Builtin, l: &mut [u64]) -> Result<(), Stop> {
    let text = |vm: &mut Vm, v: u64| match decode_ref(v) {
        Value::Str(s) => Ok(vm.heap.str(s)),
        _ => Err(vm.wasm_trap("illegal cast")),
    };
    let new = |vm: &mut Vm, s: Str| {
        let mark = vm.mark();
        let v = encode(vm.new_str(s));
        vm.release(mark);
        v
    };
    let units = |vm: &mut Vm, v: u64| match as_obj(v) {
        Some(o) if matches!(vm.entity(o), Some(Entity::Array(_))) => Ok(o),
        _ => Err(vm.wasm_trap("dereferencing a null pointer")),
    };
    const OUT: &str = "array element access out of bounds";
    l[0] = match b {
        Cast => {
            text(vm, l[0])?;
            l[0]
        }
        Test => matches!(decode_ref(l[0]), Value::Str(_)) as u64,
        FromCharCodeArray => {
            let o = units(vm, l[0])?;
            let (from, to) = (l[1] as u32 as usize, l[2] as u32 as usize);
            let s = match vm.entity(o) {
                Some(Entity::Array(a)) if from <= to => a.bytes.get(from * 2..to * 2).map(|b| {
                    let l: Vec<u16> = b.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
                    Str::from_units(&l)
                }),
                _ => None,
            };
            match s {
                Some(s) => new(vm, s),
                None => return Err(vm.wasm_trap(OUT)),
            }
        }
        IntoCharCodeArray => {
            let s = text(vm, l[0])?;
            let o = units(vm, l[1])?;
            let at = l[2] as u32 as usize * 2;
            let n = s.len();
            if let Kind::Wasm(e) = &mut vm.heap[o].kind {
                if let Entity::Array(a) = &mut **e {
                    if let Some(to) = a.bytes.get_mut(at..at + n * 2) {
                        to.chunks_exact_mut(2).zip(s.to_units()).for_each(|(b, u)| b.copy_from_slice(&u.to_le_bytes()));
                        l[0] = n as u64;
                        return Ok(());
                    }
                }
            }
            return Err(vm.wasm_trap(OUT));
        }
        FromCharCode => new(vm, Str::from_units(&[l[0] as u16])),
        FromCodePoint => {
            let c = l[0] as u32;
            if c > 0x10ffff {
                return Err(vm.wasm_trap("Invalid code point"));
            }
            let mut b = StrBuf::new();
            b.push_code_point(c);
            new(vm, b.finish())
        }
        CharCodeAt | CodePointAt => {
            let (s, i) = (text(vm, l[0])?, l[1] as u32 as usize);
            if i >= s.len() {
                return Err(vm.wasm_trap("string offset is out of bounds"));
            }
            if b == CharCodeAt { s.at(i) as u64 } else { s.code_point(i).0 as u64 }
        }
        Length => text(vm, l[0])?.len() as u64,
        Concat => {
            text(vm, l[0])?;
            text(vm, l[1])?;
            let (Value::Str(a), Value::Str(b)) = (decode_ref(l[0]), decode_ref(l[1])) else { return Ok(()) };
            match vm.concat(a, b) {
                Ok(v) => encode(v),
                Err(e) => return Err(Stop::Throw(e)),
            }
        }
        Substring => {
            let s = text(vm, l[0])?;
            let (from, to) = (l[1] as u32 as usize, (l[2] as u32 as usize).min(s.len()));
            let s = if from >= to { Str::empty() } else { s.slice(from, to) };
            new(vm, s)
        }
        Equals => {
            for &v in &l[..2] {
                if v != 0 {
                    text(vm, v)?;
                }
            }
            if l[0] == 0 || l[1] == 0 { (l[0] == l[1]) as u64 } else { (text(vm, l[0])? == text(vm, l[1])?) as u64 }
        }
        Compare => {
            let (a, b) = (text(vm, l[0])?, text(vm, l[1])?);
            a.to_units().cmp(&b.to_units()) as i32 as u32 as u64
        }
    };
    Ok(())
}
