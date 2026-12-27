//! Built-in functions of WGSL on constants that the evaluator lacked.
//!
//! Part of Rustium, not of naga as published.

use alloc::{string::ToString, vec, vec::Vec};

use super::constant_evaluator::{ConstantEvaluator, ConstantEvaluatorError as Error};
use crate::{
    arena::{Arena, Handle, UniqueArena},
    Constant, Expression, Literal, MathFunction as Mf, Scalar, ScalarKind, Span, Type, TypeInner, VectorSize,
};

type Result<T> = core::result::Result<T, Error>;

fn size(n: usize) -> VectorSize {
    match n {
        2 => VectorSize::Bi,
        3 => VectorSize::Tri,
        _ => VectorSize::Quad,
    }
}

fn float(l: Literal) -> Result<f64> {
    Ok(match l {
        Literal::AbstractFloat(x) | Literal::F64(x) => x,
        Literal::F32(x) => x.into(),
        Literal::F16(x) => x.into(),
        _ => return Err(Error::InvalidMathArg),
    })
}
fn int(l: Literal) -> Result<i64> {
    Ok(match l {
        Literal::AbstractInt(x) | Literal::I64(x) => x,
        Literal::I32(x) => x.into(),
        Literal::U32(x) => x.into(),
        Literal::I16(x) => x.into(),
        Literal::U16(x) => x.into(),
        _ => return Err(Error::InvalidMathArg),
    })
}
/// A number of the same type as `like`, which has to be finite there.
fn same(like: Literal, x: f64, what: &str) -> Result<Literal> {
    let out = match like {
        Literal::AbstractFloat(_) => Literal::AbstractFloat(x),
        Literal::F64(_) => Literal::F64(x),
        Literal::F32(_) => Literal::F32(x as f32),
        Literal::F16(_) => Literal::F16(half::f16::from_f64(x)),
        _ => return Err(Error::InvalidMathArg),
    };
    if float(out)?.is_finite() {
        Ok(out)
    } else {
        Err(Error::Overflow(what.to_string()))
    }
}
/// Rounds half to even, as the packing functions ask for `floor(0.5 + x)`.
fn nearest(x: f64) -> i64 {
    libm::floor(x + 0.5) as i64
}

/// `(fraction, exponent)` with the fraction in `0.5..1`.
fn parts(x: f64) -> (f64, i32) {
    if x == 0.0 {
        (x, 0)
    } else {
        libm::frexp(x)
    }
}

/// The numbers in a constant scalar or vector, unless something about it is
/// not known yet.
pub fn known(expr: Handle<Expression>, all: &Arena<Expression>, constants: &Arena<Constant>, global: &Arena<Expression>, types: &UniqueArena<Type>) -> Option<Vec<f64>> {
    let again = |e| known(e, all, constants, global, types);
    match all[expr] {
        Expression::Literal(l) => float(l).or_else(|_| int(l).map(|i| i as f64)).ok().map(|x| vec![x]),
        Expression::Constant(c) => known(constants[c].init, global, constants, global, types),
        Expression::Splat { size, value } => Some(vec![*again(value)?.first()?; size as usize]),
        Expression::Compose { ref components, .. } => {
            let mut out = Vec::new();
            for &c in components {
                out.extend(again(c)?);
            }
            Some(out)
        }
        Expression::ZeroValue(ty) => match types[ty].inner {
            TypeInner::Scalar(_) => Some(vec![0.0]),
            TypeInner::Vector { size, .. } => Some(vec![0.0; size as usize]),
            _ => None,
        },
        _ => None,
    }
}

/// Finds arguments that are wrong whatever the others may be.
pub fn check_some(fun: Mf, args: [Option<Vec<f64>>; 3], width: u8, abstract_: bool) -> Result<()> {
    let wrong = |name: &str| Err(Error::InvalidMathArgValue(name.to_string()));
    let pairs = |a: &Option<Vec<f64>>, b: &Option<Vec<f64>>, bad: fn(f64, f64) -> bool| match (a, b) {
        (Some(a), Some(b)) => a.iter().zip(b).any(|(&a, &b)| bad(a, b)),
        _ => false,
    };
    match fun {
        Mf::Clamp if pairs(&args[1], &args[2], |low, high| low > high) => Err(Error::InvalidClamp),
        Mf::SmoothStep if pairs(&args[0], &args[1], |low, high| low == high) => wrong("smoothstep"),
        Mf::Ldexp => {
            let limit = match (abstract_, width) {
                (true, _) | (_, 8) => 1024.0,
                (_, 2) => 16.0,
                _ => 128.0,
            };
            match args[1] {
                Some(ref e) if e.iter().any(|&e| e > limit) => wrong("ldexp"),
                _ => Ok(()),
            }
        }
        _ => Ok(()),
    }
}

impl ConstantEvaluator<'_> {
    fn literals(&mut self, e: Handle<Expression>) -> Result<Vec<Literal>> {
        Ok(self.extract_vec(e, true)?.to_literal_vec().into_iter().collect())
    }
    fn floats(&mut self, e: Handle<Expression>) -> Result<Vec<f64>> {
        self.literals(e)?.into_iter().map(float).collect()
    }
    fn a_type(&mut self, inner: TypeInner) -> Handle<Type> {
        self.types.insert(Type { name: None, inner }, Span::UNDEFINED)
    }
    /// One number, or a vector.
    fn give(&mut self, all: Vec<Literal>, span: Span) -> Result<Handle<Expression>> {
        if let [one] = all[..] {
            return self.register_evaluated_expr(Expression::Literal(one), span);
        }
        let ty = self.a_type(TypeInner::Vector { size: size(all.len()), scalar: all[0].scalar() });
        let components = all.into_iter().map(|l| self.register_evaluated_expr(Expression::Literal(l), span)).collect::<Result<_>>()?;
        self.register_evaluated_expr(Expression::Compose { ty, components }, span)
    }
    /// The columns of a matrix.
    fn columns(&mut self, e: Handle<Expression>, span: Span) -> Result<Vec<Vec<Literal>>> {
        let e = self.eval_zero_value_and_splat(e, span)?;
        let Expression::Compose { ty, ref components } = self.expressions[e] else { return Err(Error::InvalidMathArg) };
        let TypeInner::Matrix { rows, .. } = self.types[ty].inner else { return Err(Error::InvalidMathArg) };
        let (components, rows) = (components.clone(), rows as usize);
        let mut flat = Vec::new();
        for c in components {
            flat.extend(self.literals(c)?);
        }
        Ok(flat.chunks(rows).map(<[_]>::to_vec).collect())
    }

    pub(super) fn more_math(&mut self, fun: Mf, args: [Option<Handle<Expression>>; 3], span: Span) -> Result<Handle<Expression>> {
        let arg = |i: usize| args[i].ok_or(Error::InvalidMathArg);
        let first = arg(0)?;
        match fun {
            Mf::Mix => {
                let (a, b, by) = (self.literals(first)?, self.floats(arg(1)?)?, self.floats(arg(2)?)?);
                let out = a.iter().enumerate().map(|(i, &l)| {
                    let (a, b, by) = (float(l)?, b[i], by[if by.len() == 1 { 0 } else { i }]);
                    let step = |x| same(l, x, "mix").and_then(float);
                    let (rest, second) = (step(1.0 - by)?, step(b * by)?);
                    same(l, step(a * rest)? + second, "mix")
                });
                let out = out.collect::<Result<_>>()?;
                self.give(out, span)
            }
            Mf::SmoothStep => {
                let (low, high, x) = (self.literals(first)?, self.floats(arg(1)?)?, self.floats(arg(2)?)?);
                let out = low.iter().enumerate().map(|(i, &l)| {
                    let (low, high, x) = (float(l)?, high[i], x[i]);
                    if low == high {
                        return Err(Error::InvalidMathArgValue("smoothstep".to_string()));
                    }
                    let step = |x| same(l, x, "smoothstep").and_then(float);
                    let t = step(step(x - low)? / step(high - low)?)?.clamp(0.0, 1.0);
                    same(l, t * t * (3.0 - 2.0 * t), "smoothstep")
                });
                let out = out.collect::<Result<_>>()?;
                self.give(out, span)
            }
            Mf::Ldexp => {
                let (x, by) = (self.literals(first)?, self.literals(arg(1)?)?);
                let by = by.into_iter().map(int).collect::<Result<Vec<_>>>()?;
                let of = x[0].scalar();
                check_some(fun, [None, Some(by.iter().map(|&b| b as f64).collect()), None], of.width, of.kind == ScalarKind::AbstractFloat)?;
                let out = x.iter().zip(by).map(|(&l, by)| {
                    let by = by.clamp(-5000, 5000) as i32;
                    let x = float(l)?;
                    // Rounds once, whatever the type.
                    let out = libm::ldexp(x, by);
                    same(l, out, "ldexp")
                });
                let out = out.collect::<Result<_>>()?;
                self.give(out, span)
            }
            Mf::QuantizeToF16 => {
                let x = self.literals(first)?;
                let out = x.into_iter().map(|l| {
                    let Literal::F32(x) = l else { return Err(Error::InvalidMathArg) };
                    if x.abs() > 65504.0 {
                        return Err(Error::Overflow("quantizeToF16".to_string()));
                    }
                    Ok(Literal::F32(half::f16::from_f32(x).to_f32()))
                });
                let out = out.collect::<Result<_>>()?;
                self.give(out, span)
            }
            Mf::Transpose => {
                let m = self.columns(first, span)?;
                let (columns, rows) = (size(m[0].len()), size(m.len()));
                let ty = self.a_type(TypeInner::Matrix { columns, rows, scalar: m[0][0].scalar() });
                let components = (0..m[0].len())
                    .map(|i| self.give(m.iter().map(|c| c[i]).collect(), span))
                    .collect::<Result<_>>()?;
                self.register_evaluated_expr(Expression::Compose { ty, components }, span)
            }
            Mf::Determinant => {
                let m = self.columns(first, span)?;
                let like = m[0][0];
                let m = m.into_iter().map(|c| c.into_iter().map(float).collect::<Result<Vec<_>>>()).collect::<Result<Vec<_>>>()?;
                fn determinant(m: &[Vec<f64>]) -> f64 {
                    if m.len() == 1 {
                        return m[0][0];
                    }
                    (0..m.len())
                        .map(|c| {
                            let rest: Vec<Vec<f64>> = m.iter().enumerate().filter(|&(i, _)| i != c).map(|(_, v)| v[1..].to_vec()).collect();
                            m[c][0] * determinant(&rest) * if c % 2 == 0 { 1.0 } else { -1.0 }
                        })
                        .sum()
                }
                let out = same(like, determinant(&m), "determinant")?;
                self.give(vec![out], span)
            }
            Mf::Outer => {
                let (a, b) = (self.literals(first)?, self.literals(arg(1)?)?);
                let ty = self.a_type(TypeInner::Matrix { columns: size(a.len()), rows: size(b.len()), scalar: a[0].scalar() });
                let mut components = Vec::new();
                for &x in &a {
                    let column = b.iter().map(|&y| same(x, float(x)? * float(y)?, "outer")).collect::<Result<_>>()?;
                    components.push(self.give(column, span)?);
                }
                self.register_evaluated_expr(Expression::Compose { ty, components }, span)
            }
            Mf::Pack4x8snorm | Mf::Pack4x8unorm | Mf::Pack2x16snorm | Mf::Pack2x16unorm | Mf::Pack2x16float => {
                let x = self.floats(first)?;
                let bits = 32 / x.len();
                let mut out = 0u32;
                for (i, x) in x.into_iter().enumerate() {
                    let part = match fun {
                        Mf::Pack4x8snorm => nearest(127.0 * x.clamp(-1.0, 1.0)),
                        Mf::Pack4x8unorm => nearest(255.0 * x.clamp(0.0, 1.0)),
                        Mf::Pack2x16snorm => nearest(32767.0 * x.clamp(-1.0, 1.0)),
                        Mf::Pack2x16unorm => nearest(65535.0 * x.clamp(0.0, 1.0)),
                        _ if x.abs() > 65504.0 => return Err(Error::Overflow("pack2x16float".to_string())),
                        _ => half::f16::from_f64(x).to_bits().into(),
                    };
                    out |= (part as u32 & (u32::MAX >> (32 - bits))) << (i * bits);
                }
                self.give(vec![Literal::U32(out)], span)
            }
            Mf::Pack4xI8 | Mf::Pack4xU8 | Mf::Pack4xI8Clamp | Mf::Pack4xU8Clamp => {
                let x = self.literals(first)?;
                let mut out = 0;
                for (i, x) in x.into_iter().enumerate() {
                    let x = match (fun, int(x)?) {
                        (Mf::Pack4xI8Clamp, x) => x.clamp(-128, 127),
                        (Mf::Pack4xU8Clamp, x) => x.clamp(0, 255),
                        (_, x) => x,
                    };
                    out |= (x as u32 & 255) << (i * 8);
                }
                self.give(vec![Literal::U32(out)], span)
            }
            Mf::Unpack4x8snorm
            | Mf::Unpack4x8unorm
            | Mf::Unpack2x16snorm
            | Mf::Unpack2x16unorm
            | Mf::Unpack2x16float
            | Mf::Unpack4xI8
            | Mf::Unpack4xU8 => {
                let [Literal::U32(x)] = self.literals(first)?[..] else { return Err(Error::InvalidMathArg) };
                let byte = |i: u32| (x >> (i * 8)) as u8;
                let half = |i: u32| (x >> (i * 16)) as u16;
                let out = match fun {
                    Mf::Unpack4x8snorm => (0..4).map(|i| Literal::F32((f64::from(byte(i) as i8) / 127.0).max(-1.0) as f32)).collect(),
                    Mf::Unpack4x8unorm => (0..4).map(|i| Literal::F32((f64::from(byte(i)) / 255.0) as f32)).collect(),
                    Mf::Unpack2x16snorm => (0..2).map(|i| Literal::F32((f64::from(half(i) as i16) / 32767.0).max(-1.0) as f32)).collect(),
                    Mf::Unpack2x16unorm => (0..2).map(|i| Literal::F32((f64::from(half(i)) / 65535.0) as f32)).collect(),
                    Mf::Unpack4xI8 => (0..4).map(|i| Literal::I32((byte(i) as i8).into())).collect(),
                    Mf::Unpack4xU8 => (0..4).map(|i| Literal::U32(byte(i).into())).collect(),
                    _ => {
                        let out: Vec<_> = (0..2).map(|i| half::f16::from_bits(half(i)).to_f32()).collect();
                        if out.iter().any(|x| !x.is_finite()) {
                            return Err(Error::Overflow("unpack2x16float".to_string()));
                        }
                        out.into_iter().map(Literal::F32).collect()
                    }
                };
                self.give(out, span)
            }
            Mf::Modf | Mf::Frexp => {
                let x = self.literals(first)?;
                let (scalar, n) = (x[0].scalar(), (x.len() > 1).then(|| size(x.len())));
                let ty = match fun {
                    Mf::Modf => crate::PredeclaredType::ModfResult { size: n, scalar },
                    _ => crate::PredeclaredType::FrexpResult { size: n, scalar },
                };
                let name = ty.struct_name();
                let ty = self.types.iter().find(|(_, t)| t.name.as_deref() == Some(&name)).ok_or(Error::InvalidMathArg)?.0;
                let (mut one, mut two) = (Vec::new(), Vec::new());
                for l in x {
                    let x = float(l)?;
                    if fun == Mf::Modf {
                        one.push(same(l, x - libm::trunc(x), "modf")?);
                        two.push(same(l, libm::trunc(x), "modf")?);
                    } else {
                        let (f, e) = parts(x);
                        one.push(same(l, f, "frexp")?);
                        two.push(if scalar.is_abstract() { Literal::AbstractInt(e.into()) } else { Literal::I32(e) });
                    }
                }
                let components = vec![self.give(one, span)?, self.give(two, span)?];
                self.register_evaluated_expr(Expression::Compose { ty, components }, span)
            }
            _ => Err(Error::NotImplemented(alloc::format!("{fun:?} built-in function"))),
        }
    }

    /// The same bits as another type.
    pub(super) fn bitcast(&mut self, expr: Handle<Expression>, ty: Handle<Type>, span: Span) -> Result<Handle<Expression>> {
        let scalar = match self.types[ty].inner {
            TypeInner::Scalar(s) | TypeInner::Vector { scalar: s, .. } => s,
            _ => return Err(Error::InvalidMathArg),
        };
        let mut bits: Vec<u16> = Vec::new();
        for l in self.literals(expr)? {
            let wide = match l {
                Literal::F32(x) => x.to_bits(),
                Literal::U32(x) => x,
                Literal::I32(x) => x as u32,
                Literal::AbstractInt(x) => i32::try_from(x).map(|x| x as u32).or_else(|_| u32::try_from(x)).map_err(|_| Error::Overflow("bitcast".to_string()))?,
                Literal::AbstractFloat(x) => (x as f32).to_bits(),
                Literal::F16(x) => {
                    bits.push(x.to_bits());
                    continue;
                }
                Literal::I16(x) => {
                    bits.push(x as u16);
                    continue;
                }
                Literal::U16(x) => {
                    bits.push(x);
                    continue;
                }
                _ => return Err(Error::InvalidMathArg),
            };
            bits.extend([wide as u16, (wide >> 16) as u16]);
        }
        let wide = |c: &[u16]| u32::from(c[0]) | c.get(1).map_or(0, |&h| u32::from(h) << 16);
        let out: Vec<Literal> = match scalar {
            Scalar::F32 => bits.chunks(2).map(|c| Literal::F32(f32::from_bits(wide(c)))).collect(),
            Scalar::I32 => bits.chunks(2).map(|c| Literal::I32(wide(c) as i32)).collect(),
            Scalar::U32 => bits.chunks(2).map(|c| Literal::U32(wide(c))).collect(),
            Scalar::F16 => bits.iter().map(|&b| Literal::F16(half::f16::from_bits(b))).collect(),
            Scalar { kind: ScalarKind::Sint, width: 2 } => bits.iter().map(|&b| Literal::I16(b as i16)).collect(),
            Scalar { kind: ScalarKind::Uint, width: 2 } => bits.iter().map(|&b| Literal::U16(b)).collect(),
            _ => return Err(Error::NotImplemented("bitcast to this type".to_string())),
        };
        if out.iter().any(|&l| float(l).is_ok_and(|x| !x.is_finite())) {
            return Err(Error::Overflow("bitcast".to_string()));
        }
        self.give(out, span)
    }
}
