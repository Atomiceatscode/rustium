//! The functions, variables and constants that shaders have from the start
//! (GLSL ES 1.00 §7 and §8, GLSL ES 3.00 §7 and §8).

use super::types::{Type, B, SAMPLERS};
use std::collections::HashMap;

/// A function: what it gives, what it takes, and whether that is written to.
pub struct Function {
    pub gives: Type,
    pub takes: Vec<(Type, bool)>,
    /// The extension that has to be switched on.
    pub needs: Option<&'static str>,
}

// Letters stand for types: `f i u b` for scalars, `v2 i2 u2 b2` and so on for
// vectors, `G I U B` for a scalar or vector of any size, `V W X Y` for vectors,
// `M` for matrices, `S2 S3 SC SA` for samplers of any kind of number with `T`
// for what they give, and `s2 sc sa` for those of shadows. `>` stands before
// what is written to, and `?f` after the rest is a bias, for fragments only.
const BOTH: &str = "
G radians(G) G degrees(G) G sin(G) G cos(G) G tan(G) G asin(G) G acos(G) G atan(G,G) G atan(G) G pow(G,G) G exp(G) G log(G) G exp2(G) G log2(G)
G sqrt(G) G inversesqrt(G) G abs(G) G sign(G) G floor(G) G ceil(G) G fract(G) G mod(G,f) G mod(G,G) G min(G,f) G min(G,G) G max(G,f) G max(G,G)
G clamp(G,G,G) G clamp(G,f,f) G mix(G,G,G) G mix(G,G,f) G step(G,G) G step(f,G) G smoothstep(G,G,G) G smoothstep(f,f,G)
f length(G) f distance(G,G) f dot(G,G) v3 cross(v3,v3) G normalize(G) G faceforward(G,G,G) G reflect(G,G) G refract(G,G,f) M matrixCompMult(M,M)
Y lessThan(V,V) Y lessThan(W,W) Y lessThanEqual(V,V) Y lessThanEqual(W,W) Y greaterThan(V,V) Y greaterThan(W,W) Y greaterThanEqual(V,V)
Y greaterThanEqual(W,W) Y equal(V,V) Y equal(W,W) Y equal(Y,Y) Y notEqual(V,V) Y notEqual(W,W) Y notEqual(Y,Y) b any(Y) b all(Y) Y not(Y)";
const ONE: &str = "
v4 texture2D(sampler2D,v2,?f) v4 texture2DProj(sampler2D,v3,?f) v4 texture2DProj(sampler2D,v4,?f) v4 textureCube(samplerCube,v3,?f)";
const ONE_VERTEX: &str = "v4 texture2DLod(sampler2D,v2,f) v4 texture2DProjLod(sampler2D,v3,f) v4 texture2DProjLod(sampler2D,v4,f) v4 textureCubeLod(samplerCube,v3,f)";
const LOD: &str = "
v4 texture2DLodEXT(sampler2D,v2,f) v4 texture2DProjLodEXT(sampler2D,v3,f) v4 texture2DProjLodEXT(sampler2D,v4,f) v4 textureCubeLodEXT(samplerCube,v3,f)
v4 texture2DGradEXT(sampler2D,v2,v2,v2) v4 texture2DProjGradEXT(sampler2D,v3,v2,v2) v4 texture2DProjGradEXT(sampler2D,v4,v2,v2)
v4 textureCubeGradEXT(samplerCube,v3,v3,v3)";
const DERIVATIVES: &str = "G dFdx(G) G dFdy(G) G fwidth(G)";
const INTERPOLATION: &str = "G interpolateAtCentroid(G) G interpolateAtSample(G,i) G interpolateAtOffset(G,v2)";
const THREE: &str = "
G sinh(G) G cosh(G) G tanh(G) G asinh(G) G acosh(G) G atanh(G) I abs(I) I sign(I) G trunc(G) G round(G) G roundEven(G) G modf(G,>G)
I min(I,I) I min(I,i) U min(U,U) U min(U,u) I max(I,I) I max(I,i) U max(U,U) U max(U,u) I clamp(I,I,I) I clamp(I,i,i) U clamp(U,U,U) U clamp(U,u,u)
G mix(G,G,B) B isnan(G) B isinf(G) I floatBitsToInt(G) U floatBitsToUint(G) G intBitsToFloat(I) G uintBitsToFloat(U)
u packSnorm2x16(v2) v2 unpackSnorm2x16(u) u packUnorm2x16(v2) v2 unpackUnorm2x16(u) u packHalf2x16(v2) v2 unpackHalf2x16(u)
f determinant(m22) f determinant(m33) f determinant(m44) m22 inverse(m22) m33 inverse(m33) m44 inverse(m44)
m22 transpose(m22) m33 transpose(m33) m44 transpose(m44) m23 transpose(m32) m32 transpose(m23) m24 transpose(m42) m42 transpose(m24)
m34 transpose(m43) m43 transpose(m34) m22 outerProduct(v2,v2) m33 outerProduct(v3,v3) m44 outerProduct(v4,v4) m23 outerProduct(v3,v2)
m32 outerProduct(v2,v3) m24 outerProduct(v4,v2) m42 outerProduct(v2,v4) m34 outerProduct(v4,v3) m43 outerProduct(v3,v4)
Y lessThan(X,X) Y lessThanEqual(X,X) Y greaterThan(X,X) Y greaterThanEqual(X,X) Y equal(X,X) Y notEqual(X,X)
i2 textureSize(S2,i) i3 textureSize(S3,i) i2 textureSize(SC,i) i3 textureSize(SA,i) i2 textureSize(s2,i) i2 textureSize(sc,i) i3 textureSize(sa,i)
T texture(S2,v2,?f) T texture(S3,v3,?f) T texture(SC,v3,?f) T texture(SA,v3,?f) f texture(s2,v3,?f) f texture(sc,v4,?f) f texture(sa,v4)
T textureProj(S2,v3,?f) T textureProj(S2,v4,?f) T textureProj(S3,v4,?f) f textureProj(s2,v4,?f)
T textureLod(S2,v2,f) T textureLod(S3,v3,f) T textureLod(SC,v3,f) T textureLod(SA,v3,f) f textureLod(s2,v3,f)
T textureOffset(S2,v2,i2,?f) T textureOffset(S3,v3,i3,?f) T textureOffset(SA,v3,i2,?f) f textureOffset(s2,v3,i2,?f)
T texelFetch(S2,i2,i) T texelFetch(S3,i3,i) T texelFetch(SA,i3,i) T texelFetchOffset(S2,i2,i,i2) T texelFetchOffset(S3,i3,i,i3) T texelFetchOffset(SA,i3,i,i2)
T textureProjOffset(S2,v3,i2,?f) T textureProjOffset(S2,v4,i2,?f) T textureProjOffset(S3,v4,i3,?f) f textureProjOffset(s2,v4,i2,?f)
T textureLodOffset(S2,v2,f,i2) T textureLodOffset(S3,v3,f,i3) T textureLodOffset(SA,v3,f,i2) f textureLodOffset(s2,v3,f,i2)
T textureProjLod(S2,v3,f) T textureProjLod(S2,v4,f) T textureProjLod(S3,v4,f) f textureProjLod(s2,v4,f)
T textureProjLodOffset(S2,v3,f,i2) T textureProjLodOffset(S2,v4,f,i2) T textureProjLodOffset(S3,v4,f,i3) f textureProjLodOffset(s2,v4,f,i2)
T textureGrad(S2,v2,v2,v2) T textureGrad(S3,v3,v3,v3) T textureGrad(SC,v3,v3,v3) T textureGrad(SA,v3,v2,v2)
f textureGrad(s2,v3,v2,v2) f textureGrad(sc,v4,v3,v3) f textureGrad(sa,v4,v2,v2)
T textureGradOffset(S2,v2,v2,v2,i2) T textureGradOffset(S3,v3,v3,v3,i3) T textureGradOffset(SA,v3,v2,v2,i2) f textureGradOffset(s2,v3,v2,v2,i2)
f textureGradOffset(sa,v4,v2,v2,i2) T textureProjGrad(S2,v3,v2,v2) T textureProjGrad(S2,v4,v2,v2) T textureProjGrad(S3,v4,v3,v3) f textureProjGrad(s2,v4,v2,v2)
T textureProjGradOffset(S2,v3,v2,v2,i2) T textureProjGradOffset(S2,v4,v2,v2,i2) T textureProjGradOffset(S3,v4,v3,v3,i3) f textureProjGradOffset(s2,v4,v2,v2,i2)";

/// The type for a letter, with `n` numbers where the size is open and the
/// kind of number `g` where that is.
fn letter(s: &str, n: u8, g: usize) -> Option<Type> {
    let number = |i: usize| s.as_bytes()[i] - b'0';
    let deep = |name: &str| Type::sampler(SAMPLERS.iter().position(|x| x.0 == name).expect("a sampler") as u8);
    Some(match s {
        "f" => Type::vector(B::Float, 1),
        "i" => Type::vector(B::Int, 1),
        "u" => Type::vector(B::Uint, 1),
        "b" => Type::vector(B::Bool, 1),
        "G" => Type::vector(B::Float, n),
        "I" => Type::vector(B::Int, n),
        "U" => Type::vector(B::Uint, n),
        "B" => Type::vector(B::Bool, n),
        "V" | "W" | "X" | "Y" if n < 2 => return None,
        "V" => Type::vector(B::Float, n),
        "W" => Type::vector(B::Int, n),
        "X" => Type::vector(B::Uint, n),
        "Y" => Type::vector(B::Bool, n),
        "T" => Type::vector([B::Float, B::Int, B::Uint][g], 4),
        "M" => {
            // Square ones first, for they are all that version 1.00 has.
            let (c, r) = *[(2, 2), (3, 3), (4, 4), (2, 3), (2, 4), (3, 2), (3, 4), (4, 2), (4, 3)].get(n as usize - 1)?;
            Type::matrix(c, r)
        }
        "S2" | "S3" | "SC" | "SA" => {
            let kind = match s {
                "S2" => "sampler2D",
                "S3" => "sampler3D",
                "SC" => "samplerCube",
                _ => "sampler2DArray",
            };
            deep(&format!("{}{kind}", ["", "i", "u"][g]))
        }
        "s2" => deep("sampler2DShadow"),
        "sc" => deep("samplerCubeShadow"),
        "sa" => deep("sampler2DArrayShadow"),
        _ if s.starts_with("sampler") => deep(s),
        _ if s.starts_with('m') => Type::matrix(number(1), number(2)),
        _ if s.starts_with('v') => Type::vector(B::Float, number(1)),
        _ if s.starts_with('i') => Type::vector(B::Int, number(1)),
        _ if s.starts_with('u') => Type::vector(B::Uint, number(1)),
        _ => Type::vector(B::Bool, number(1)),
    })
}

pub type Functions = HashMap<&'static str, Vec<Function>>;

fn add(all: &mut Functions, list: &'static str, vertex: bool, three: bool, needs: Option<&'static str>) {
    let list = list.trim();
    for f in list.split(')').map(str::trim).filter(|f| !f.is_empty()) {
        let (gives, rest) = f.split_once(' ').expect("a type and a name");
        let (name, args) = rest.split_once('(').expect("arguments");
        let args: Vec<&str> = args.split(',').collect();
        let any = |c: &[&str]| args.iter().any(|a| c.contains(&a.trim_start_matches('>')));
        let sizes = if any(&["M"]) { if three { 9 } else { 3 } } else if any(&["G", "I", "U", "B", "V", "W", "X", "Y"]) { 4 } else { 1 };
        let kinds = if any(&["S2", "S3", "SC", "SA"]) { 3 } else { 1 };
        for (n, g) in (1..=sizes).flat_map(|n| (0..kinds).map(move |g| (n, g))) {
            for bias in [false, true] {
                let has = args.last().is_some_and(|a| a.starts_with('?'));
                if bias && (!has || vertex) {
                    continue;
                }
                let part = if has && !bias { &args[..args.len() - 1] } else { &args[..] };
                let takes: Option<Vec<_>> = part.iter().map(|a| Some((letter(a.trim_start_matches(['>', '?']), n, g)?, a.starts_with('>')))).collect();
                let (Some(takes), Some(gives)) = (takes, letter(gives, n, g)) else { continue };
                all.entry(name).or_default().push(Function { gives, takes, needs });
            }
        }
    }
}

/// All functions of a version and kind of shader.
pub fn functions(three: bool, vertex: bool) -> Functions {
    let mut all = HashMap::new();
    add(&mut all, BOTH, vertex, three, None);
    if three {
        add(&mut all, THREE, vertex, true, None);
        if !vertex {
            add(&mut all, DERIVATIVES, false, true, None);
            add(&mut all, INTERPOLATION, false, true, Some("GL_OES_shader_multisample_interpolation"));
        }
        return all;
    }
    add(&mut all, ONE, vertex, false, None);
    if vertex {
        add(&mut all, ONE_VERTEX, true, false, None);
    } else {
        add(&mut all, DERIVATIVES, false, false, Some("GL_OES_standard_derivatives"));
        add(&mut all, LOD, false, false, Some("GL_EXT_shader_texture_lod"));
    }
    all
}

/// Works out some functions whose arguments are known, as sizes of arrays
/// can come from them.
pub fn fold(name: &str, a: &[Vec<f64>]) -> Option<Vec<f64>> {
    let at = |i: usize, k: usize| if a[i].len() == 1 { a[i][0] } else { a[i][k] };
    let n = a.iter().map(Vec::len).max()?;
    if a.iter().any(|v| v.len() != 1 && v.len() != n) {
        return None;
    }
    let each = |f: &dyn Fn(usize) -> f64| Some((0..n).map(f).collect());
    match (name, a.len()) {
        ("abs", 1) => each(&|k| at(0, k).abs()),
        ("sign", 1) => each(&|k| if at(0, k) == 0.0 { 0.0 } else { at(0, k).signum() }),
        ("floor", 1) => each(&|k| at(0, k).floor()),
        ("ceil", 1) => each(&|k| at(0, k).ceil()),
        ("trunc", 1) => each(&|k| at(0, k).trunc()),
        ("fract", 1) => each(&|k| at(0, k) - at(0, k).floor()),
        ("sqrt", 1) => each(&|k| at(0, k).sqrt()),
        ("exp2", 1) => each(&|k| at(0, k).exp2()),
        ("log2", 1) => each(&|k| at(0, k).log2()),
        ("sin", 1) => each(&|k| at(0, k).sin()),
        ("cos", 1) => each(&|k| at(0, k).cos()),
        ("radians", 1) => each(&|k| at(0, k).to_radians()),
        ("degrees", 1) => each(&|k| at(0, k).to_degrees()),
        ("min", 2) => each(&|k| at(0, k).min(at(1, k))),
        ("max", 2) => each(&|k| at(0, k).max(at(1, k))),
        ("pow", 2) => each(&|k| at(0, k).powf(at(1, k))),
        ("mod", 2) => each(&|k| at(0, k) - at(1, k) * (at(0, k) / at(1, k)).floor()),
        ("step", 2) => each(&|k| (at(1, k) >= at(0, k)) as u8 as f64),
        ("clamp", 3) => each(&|k| at(0, k).max(at(1, k)).min(at(2, k))),
        ("mix", 3) => each(&|k| at(0, k) * (1.0 - at(2, k)) + at(1, k) * at(2, k)),
        ("dot", 2) => Some(vec![(0..n).map(|k| at(0, k) * at(1, k)).sum()]),
        ("length", 1) => Some(vec![a[0].iter().map(|v| v * v).sum::<f64>().sqrt()]),
        _ => None,
    }
}
