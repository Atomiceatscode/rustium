//! `Number`, `BigInt` and `Math`.

use crate::bigint::BigInt;
use crate::convert::{power, Hint, MAX_SAFE};
use crate::heap::*;
use crate::number;
use crate::vm::*;
use std::rc::Rc;

pub fn install(vm: &mut Vm) {
    let p = vm.new_proto(P::Number, P::Object);
    vm.heap[p].kind = Kind::Number(0.0);
    let c = vm.class("Number", 1, number, P::Number);
    for (name, v) in [
        ("EPSILON", f64::EPSILON),
        ("MAX_SAFE_INTEGER", MAX_SAFE),
        ("MAX_VALUE", f64::MAX),
        ("MIN_SAFE_INTEGER", -MAX_SAFE),
        ("MIN_VALUE", 5e-324),
        ("NaN", f64::NAN),
        ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
        ("POSITIVE_INFINITY", f64::INFINITY),
    ] {
        vm.constant(c, name, v, 0);
    }
    fn test(args: &[Value], f: fn(f64) -> bool) -> Res {
        Ok(matches!(arg(args, 0), Value::Num(n) if f(n)).into())
    }
    vm.method(c, "isFinite", 1, |_, _, args| test(args, f64::is_finite));
    vm.method(c, "isInteger", 1, |_, _, args| test(args, |n| n.is_finite() && n.trunc() == n));
    vm.method(c, "isNaN", 1, |_, _, args| test(args, f64::is_nan));
    vm.method(c, "isSafeInteger", 1, |_, _, args| test(args, |n| n.trunc() == n && n.abs() <= MAX_SAFE));
    vm.method(p, "toExponential", 1, |vm, this, args| {
        let n = this_number(vm, this, "toExponential")?;
        let d = vm.to_integer(arg(args, 0))?;
        if !n.is_finite() {
            return Ok(vm.new_str(number::to_string(n)));
        }
        digits(vm, d, 0.0, "toExponential")?;
        let places = if arg(args, 0).is_undefined() { None } else { Some(d as usize) };
        Ok(vm.new_str(number::to_exponential(n, places)))
    });
    vm.method(p, "toFixed", 1, |vm, this, args| {
        let n = this_number(vm, this, "toFixed")?;
        let d = vm.to_integer(arg(args, 0))?;
        digits(vm, d, 0.0, "toFixed")?;
        if !n.is_finite() || n.abs() >= 1e21 {
            return Ok(vm.new_str(number::to_string(n)));
        }
        Ok(vm.new_str(number::to_fixed(n, d as usize)))
    });
    vm.method(p, "toPrecision", 1, |vm, this, args| {
        let n = this_number(vm, this, "toPrecision")?;
        if arg(args, 0).is_undefined() {
            return Ok(vm.new_str(number::to_string(n)));
        }
        let d = vm.to_integer(args[0])?;
        if !n.is_finite() {
            return Ok(vm.new_str(number::to_string(n)));
        }
        digits(vm, d, 1.0, "toPrecision")?;
        Ok(vm.new_str(number::to_precision(n, d as usize)))
    });
    vm.method(p, "toString", 1, |vm, this, args| {
        let n = this_number(vm, this, "toString")?;
        let radix = radix(vm, arg(args, 0))?;
        if radix == 10 {
            return vm.to_string(Value::Num(n)).map(Value::Str);
        }
        Ok(vm.new_str(number::to_radix(n, radix)))
    });
    vm.method(p, "valueOf", 0, |vm, this, _| this_number(vm, this, "valueOf").map(Value::Num));

    bigint(vm);
    math(vm);
}

fn number(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let mut n = 0.0;
    if let Some(&v) = args.first() {
        n = match vm.to_numeric(v)? {
            Value::Big(b) => vm.heap.big(b).to_f64(),
            Value::Num(n) => n,
            _ => f64::NAN,
        };
    }
    match vm.new_target {
        Value::Obj(t) => vm.create_from(t, P::Number, Kind::Number(n)).map(Value::Obj),
        _ => Ok(Value::Num(n)),
    }
}

fn this_number(vm: &mut Vm, this: Value, name: &str) -> Res<f64> {
    match this {
        Value::Num(n) => return Ok(n),
        Value::Obj(o) => {
            if let Kind::Number(n) = vm.heap[o].kind {
                return Ok(n);
            }
        }
        _ => {}
    }
    Err(vm.type_error(format!("Number.prototype.{name} requires that 'this' be a Number")))
}

fn digits(vm: &mut Vm, d: f64, min: f64, name: &str) -> Res<()> {
    if (min..=100.0).contains(&d) {
        return Ok(());
    }
    let what = if name == "toPrecision" { "argument must be between 1 and 100" } else { "digits argument must be between 0 and 100" };
    Err(vm.range_error(format!("{name}() {what}")))
}
fn radix(vm: &mut Vm, v: Value) -> Res<u32> {
    if v.is_undefined() {
        return Ok(10);
    }
    let r = vm.to_integer(v)?;
    if !(2.0..=36.0).contains(&r) {
        return Err(vm.range_error("toString() radix must be between 2 and 36"));
    }
    Ok(r as u32)
}

// ---- BigInt -----------------------------------------------------------

impl Vm {
    /// ToBigInt (§7.1.13).
    pub fn to_bigint(&mut self, v: Value) -> Res<Rc<BigInt>> {
        let p = self.to_primitive(v, Hint::Number)?;
        Ok(match p {
            Value::Big(b) => self.heap.big(b),
            Value::Bool(b) => Rc::new(BigInt::from_u64(b as u64)),
            Value::Str(s) => {
                let t = self.heap.str(s).to_string();
                match BigInt::parse(&t) {
                    Some(b) => Rc::new(b),
                    None => return Err(self.syntax_error(format!("Cannot convert {t} to a BigInt"))),
                }
            }
            _ => {
                let what = self.describe(p);
                return Err(self.type_error(format!("Cannot convert {what} to a BigInt")));
            }
        })
    }
}

fn bigint(vm: &mut Vm) {
    let p = vm.new_proto(P::BigInt, P::Object);
    let c = vm.class(
        "BigInt",
        1,
        |vm, _, args| {
            if !vm.new_target.is_undefined() {
                return Err(vm.type_error("BigInt is not a constructor"));
            }
            let v = vm.to_primitive(arg(args, 0), Hint::Number)?;
            if let Value::Num(n) = v {
                return match BigInt::from_f64(n) {
                    Some(b) => Ok(vm.heap.new_big(Rc::new(b))),
                    None => {
                        let n = number::to_string(n);
                        Err(vm.range_error(format!("The number {n} cannot be converted to a BigInt because it is not an integer")))
                    }
                };
            }
            let b = vm.to_bigint(v)?;
            Ok(vm.heap.new_big(b))
        },
        P::BigInt,
    );
    fn wrap(vm: &mut Vm, args: &[Value], signed: bool) -> Res {
        let bits = vm.to_index(arg(args, 0))?;
        let b = vm.to_bigint(arg(args, 1))?;
        if bits > (1u64 << 30) as f64 {
            if signed || !b.is_negative() {
                return Ok(vm.heap.new_big(b));
            }
            return Err(vm.range_error("Maximum BigInt size exceeded"));
        }
        let r = b.wrap(bits as usize, signed);
        Ok(vm.heap.new_big(Rc::new(r)))
    }
    vm.method(c, "asIntN", 2, |vm, _, args| wrap(vm, args, true));
    vm.method(c, "asUintN", 2, |vm, _, args| wrap(vm, args, false));
    fn this_big(vm: &mut Vm, this: Value, name: &str) -> Res<Rc<BigInt>> {
        match this {
            Value::Big(b) => return Ok(vm.heap.big(b)),
            Value::Obj(o) => {
                if let Kind::BigInt(b) = vm.heap[o].kind {
                    return Ok(vm.heap.big(b));
                }
            }
            _ => {}
        }
        Err(vm.type_error(format!("BigInt.prototype.{name} requires that 'this' be a BigInt")))
    }
    vm.method(p, "toString", 0, |vm, this, args| {
        let b = this_big(vm, this, "toString")?;
        let r = radix(vm, arg(args, 0))?;
        Ok(vm.new_str(b.to_string_radix(r)))
    });
    vm.method(p, "valueOf", 0, |vm, this, _| {
        let b = this_big(vm, this, "valueOf")?;
        Ok(vm.heap.new_big(b))
    });
    vm.tag(p, "BigInt");
}

// ---- Math -------------------------------------------------------------

/// The functions that make numbers of numbers, by address: what they are
/// called and how many they take.
static ARITH: std::sync::RwLock<std::collections::BTreeMap<usize, (&'static str, u8)>> = std::sync::RwLock::new(std::collections::BTreeMap::new());

fn named(f: Arith, name: &'static str, takes: u8) {
    if let Ok(mut all) = ARITH.write() {
        all.entry(f as usize).or_insert((name, takes));
    }
}
pub fn arith_of(f: usize) -> (&'static str, u8) {
    ARITH.read().ok().and_then(|all| all.get(&f).copied()).unwrap_or(("", 2))
}

fn math(vm: &mut Vm) {
    let m = vm.new_object();
    use std::f64::consts::*;
    for (name, v) in [
        ("E", E),
        ("LN10", LN_10),
        ("LN2", LN_2),
        ("LOG10E", LOG10_E),
        ("LOG2E", LOG2_E),
        ("PI", PI),
        ("SQRT1_2", FRAC_1_SQRT_2),
        ("SQRT2", SQRT_2),
    ] {
        vm.constant(m, name, v, 0);
    }
    macro_rules! unary {
        ($($name:literal $f:expr;)*) => { $({
            extern "win64" fn quick(x: f64, _: f64) -> f64 {
                let f: fn(f64) -> f64 = $f;
                f(x)
            }
            let f = vm.method(m, $name, 1, |vm, _, args| {
                let f: fn(f64) -> f64 = $f;
                match arg(args, 0) {
                    Value::Num(n) => Ok(Value::Num(f(n))),
                    v => vm.to_number(v).map(|n| Value::Num(f(n))),
                }
            });
            named(quick, $name, 1);
            vm.as_arith(f, 1, quick);
        })* };
    }
    unary! {
        "abs" f64::abs; "acos" f64::acos; "acosh" f64::acosh; "asin" f64::asin;
        "asinh" |x| if x == 0.0 { x } else { x.asinh() };
        "atan" f64::atan;
        "atanh" |x| if x == 0.0 { x } else { x.atanh() };
        "cbrt" f64::cbrt; "ceil" f64::ceil;
        "clz32" |x| (number::to_int32(x) as u32).leading_zeros() as f64;
        "cos" f64::cos; "cosh" f64::cosh; "exp" f64::exp; "expm1" f64::exp_m1; "floor" f64::floor;
        "fround" |x| x as f32 as f64;
        "f16round" |x| super::typed::f16_to_f64(super::typed::f64_to_f16(x));
        "log" f64::ln; "log10" f64::log10; "log1p" f64::ln_1p; "log2" f64::log2;
        "round" |x| if x.fract() == -0.5 || (-0.5..0.0).contains(&x) { x.ceil() } else { x.round() };
        "sign" |x| if x > 0.0 { 1.0 } else if x < 0.0 { -1.0 } else { x };
        "sin" f64::sin; "sinh" f64::sinh; "sqrt" f64::sqrt; "tan" f64::tan; "tanh" f64::tanh; "trunc" f64::trunc;
    }
    vm.method(m, "atan2", 2, |vm, _, args| Ok(Value::Num(vm.to_number(arg(args, 0))?.atan2(vm.to_number(arg(args, 1))?))));
    let pow = vm.method(m, "pow", 2, |vm, _, args| Ok(Value::Num(power(vm.to_number(arg(args, 0))?, vm.to_number(arg(args, 1))?))));
    extern "win64" fn quick_pow(a: f64, b: f64) -> f64 {
        power(a, b)
    }
    named(quick_pow, "pow", 2);
    vm.as_arith(pow, 2, quick_pow);
    let imul = vm.method(m, "imul", 2, |vm, _, args| {
        Ok(Value::Num(vm.to_int32(arg(args, 0))?.wrapping_mul(vm.to_int32(arg(args, 1))?) as f64))
    });
    extern "win64" fn quick_imul(a: f64, b: f64) -> f64 {
        number::to_int32(a).wrapping_mul(number::to_int32(b)) as f64
    }
    named(quick_imul, "imul", 2);
    vm.as_arith(imul, 2, quick_imul);
    extern "win64" fn quick_max(a: f64, b: f64) -> f64 {
        // Something added to NaN is NaN, and the zeros make a positive one.
        if a > b { a } else if b > a { b } else if a == b { if a == 0.0 { a + b } else { a } } else { f64::NAN }
    }
    extern "win64" fn quick_min(a: f64, b: f64) -> f64 {
        if a < b { a } else if b < a { b } else if a == b { if a == 0.0 && b.is_sign_negative() { b } else { a } } else { f64::NAN }
    }
    let max = vm.method(m, "max", 2, |vm, _, args| extreme(vm, args, f64::NEG_INFINITY, |a, b| b > a || a == 0.0 && b == 0.0 && a.is_sign_negative()));
    let min = vm.method(m, "min", 2, |vm, _, args| extreme(vm, args, f64::INFINITY, |a, b| b < a || a == 0.0 && b == 0.0 && b.is_sign_negative()));
    named(quick_max, "max", 2);
    named(quick_min, "min", 2);
    vm.as_arith(max, 2, quick_max);
    vm.as_arith(min, 2, quick_min);
    vm.method(m, "hypot", 2, |vm, _, args| {
        let list = args.iter().map(|&v| vm.to_number(v)).collect::<Res<Vec<_>>>()?;
        if list.iter().any(|n| n.is_infinite()) {
            return Ok(Value::Num(f64::INFINITY));
        }
        // Scaling avoids overflow, and summing with correction rounding.
        let max = list.iter().fold(0.0f64, |m, n| if n.is_nan() { *n } else { m.max(n.abs()) });
        if max == 0.0 || list.iter().any(|n| n.is_nan()) {
            return Ok(Value::Num(if max == 0.0 && !list.iter().any(|n| n.is_nan()) { 0.0 } else { f64::NAN }));
        }
        let (mut sum, mut rest) = (0.0, 0.0);
        for n in list {
            let q = (n / max) * (n / max) - rest;
            let t = sum + q;
            rest = (t - sum) - q;
            sum = t;
        }
        Ok(Value::Num(sum.sqrt() * max))
    });
    vm.method(m, "random", 0, |vm, _, _| {
        // xorshift128+
        let [mut x, y] = vm.random;
        x ^= x << 23;
        x ^= x >> 17;
        x ^= y ^ (y >> 26);
        vm.random = [y, x];
        Ok(Value::Num((x.wrapping_add(y) >> 11) as f64 / (1u64 << 53) as f64))
    });
    vm.method(m, "sumPrecise", 1, sum_precise);
    vm.tag(m, "Math");
    let g = vm.global;
    vm.constant(g, "Math", m, WC);
}

fn extreme(vm: &mut Vm, args: &[Value], start: f64, better: fn(f64, f64) -> bool) -> Res {
    let mut best = start;
    for &v in args {
        let n = if let Value::Num(n) = v { n } else { vm.to_number(v)? };
        if n.is_nan() || !best.is_nan() && better(best, n) {
            best = n;
        }
    }
    Ok(Value::Num(best))
}

/// Adds numbers exactly, as a big integer scaled by the smallest double.
fn sum_precise(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let mut it = vm.iter_open(arg(args, 0))?;
    let mut sum = BigInt::default();
    let (mut special, mut all_minus_zero) = (0.0f64, true);
    while let Some(v) = vm.iter_step(&mut it)? {
        let Value::Num(n) = v else {
            let what = vm.describe(v);
            let e = vm.type_error(format!("{what} is not a number"));
            return Err(vm.iter_abort(&it, e));
        };
        if !n.is_finite() {
            special += n;
        } else if !(n == 0.0 && n.is_sign_negative()) {
            all_minus_zero = false;
            let bits = n.to_bits();
            let e = (bits >> 52 & 0x7ff) as i64;
            let m = (bits & ((1 << 52) - 1)) | if e > 0 { 1 << 52 } else { 0 };
            let x = BigInt::from_u64(m).shift(&BigInt::from_i64((e - 1).max(0)), true).unwrap_or_default();
            sum = if n < 0.0 { sum.sub(&x) } else { sum.add(&x) };
        }
    }
    if special != 0.0 {
        return Ok(Value::Num(special));
    }
    if all_minus_zero {
        return Ok(Value::Num(-0.0));
    }
    // Keep 64 significant bits plus a sticky one, so that rounding happens
    // once.
    let excess = sum.bits() as i64 - 64;
    if excess <= 0 {
        return Ok(Value::Num(scale(sum.to_f64(), -1074)));
    }
    let shift = BigInt::from_i64(excess);
    let magnitude = if sum.is_negative() { sum.neg() } else { sum.clone() };
    let top = magnitude.shift(&shift, false).unwrap_or_default();
    let exact = top.shift(&shift, true).unwrap_or_default() == magnitude;
    let mut bits = top.low_u64();
    bits |= !exact as u64;
    let n = scale(bits as f64, (excess - 1074) as i32);
    Ok(Value::Num(if sum.is_negative() { -n } else { n }))
}
/// `n * 2^e` in steps that do not overflow or vanish too early.
fn scale(mut n: f64, mut e: i32) -> f64 {
    while e < -1000 {
        n *= 2f64.powi(-1000);
        e += 1000;
    }
    while e > 1000 {
        n *= 2f64.powi(1000);
        e -= 1000;
    }
    n * 2f64.powi(e)
}
