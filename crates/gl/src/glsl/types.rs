//! The types of shaders.

use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum B {
    Void,
    Float,
    Int,
    Uint,
    Bool,
    /// One of `SAMPLERS`.
    Sampler(u8),
    Struct,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum Precision {
    #[default]
    None,
    Low,
    Medium,
    High,
}

/// The samplers, and which version has them.
pub const SAMPLERS: [(&str, bool); 15] = [
    ("sampler2D", false), ("samplerCube", false), ("sampler3D", true), ("sampler2DArray", true), ("sampler2DShadow", true), ("samplerCubeShadow", true),
    ("sampler2DArrayShadow", true), ("isampler2D", true), ("isampler3D", true), ("isamplerCube", true), ("isampler2DArray", true), ("usampler2D", true),
    ("usampler3D", true), ("usamplerCube", true), ("usampler2DArray", true),
];

#[derive(Debug)]
pub struct Struct {
    pub name: String,
    pub fields: Vec<(String, Type)>,
}

/// Vectors have one column.
#[derive(Clone, Debug)]
pub struct Type {
    pub base: B,
    pub columns: u8,
    pub rows: u8,
    pub parts: Option<Rc<Struct>>,
    /// The size of an array, which is zero while it is not known.
    pub array: Option<u32>,
    pub precision: Precision,
}
impl Type {
    pub fn vector(base: B, rows: u8) -> Type {
        Type { base, columns: 1, rows, parts: None, array: None, precision: Precision::None }
    }
    pub fn matrix(columns: u8, rows: u8) -> Type {
        Type { columns, ..Type::vector(B::Float, rows) }
    }
    pub fn sampler(i: u8) -> Type {
        Type::vector(B::Sampler(i), 1)
    }
    pub fn structure(s: Rc<Struct>) -> Type {
        Type { parts: Some(s), ..Type::vector(B::Struct, 1) }
    }
    pub fn void() -> Type {
        Type::vector(B::Void, 1)
    }

    /// Whether values of one can be used as the other.
    pub fn same(&self, o: &Type) -> bool {
        let parts = match (&self.parts, &o.parts) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        self.base == o.base && self.columns == o.columns && self.rows == o.rows && self.array == o.array && parts
    }
    /// The same for types of different shaders.
    pub fn alike(&self, o: &Type, exact: bool) -> bool {
        let parts = match (&self.parts, &o.parts) {
            (Some(a), Some(b)) => a.name == b.name && a.fields.len() == b.fields.len() && a.fields.iter().zip(&b.fields).all(|(a, b)| a.0 == b.0 && a.1.alike(&b.1, exact)),
            (None, None) => true,
            _ => false,
        };
        let precision = !exact || self.precision == o.precision || self.base == B::Struct || self.base == B::Bool;
        self.base == o.base && self.columns == o.columns && self.rows == o.rows && self.array == o.array && parts && precision
    }
    pub fn is(&self, base: B, rows: u8) -> bool {
        self.base == base && self.columns == 1 && self.rows == rows && self.array.is_none()
    }
    pub fn is_scalar(&self) -> bool {
        self.columns == 1 && self.rows == 1 && self.array.is_none() && matches!(self.base, B::Float | B::Int | B::Uint | B::Bool)
    }
    pub fn is_matrix(&self) -> bool {
        self.columns > 1
    }
    pub fn is_number(&self) -> bool {
        self.array.is_none() && matches!(self.base, B::Float | B::Int | B::Uint)
    }
    /// How many numbers it is made of, if it is made of numbers only.
    pub fn count(&self) -> usize {
        self.columns as usize * self.rows as usize
    }
    /// Whether something about it or one of its parts holds.
    pub fn any(&self, f: &dyn Fn(&Type) -> bool) -> bool {
        f(self) || self.parts.as_ref().is_some_and(|p| p.fields.iter().any(|x| x.1.any(f)))
    }
    pub fn has_sampler(&self) -> bool {
        self.any(&|t| matches!(t.base, B::Sampler(_)))
    }
    pub fn has_array(&self) -> bool {
        self.any(&|t| t.array.is_some())
    }
    pub fn depth(&self) -> usize {
        self.parts.as_ref().map_or(0, |p| 1 + p.fields.iter().map(|f| f.1.depth()).max().unwrap_or(0))
    }
    /// How many attributes or varyings it takes.
    pub fn slots(&self) -> u32 {
        let one = self.parts.as_ref().map_or(self.columns as u32, |p| p.fields.iter().map(|f| f.1.slots()).sum());
        one * self.array.unwrap_or(1)
    }
    /// The simple types that it is made of.
    pub fn flat(&self, out: &mut Vec<Type>) {
        let Some(p) = &self.parts else {
            out.push(self.clone());
            return;
        };
        for _ in 0..self.array.unwrap_or(1) {
            p.fields.iter().for_each(|f| f.1.flat(out));
        }
    }
    pub fn name(&self) -> String {
        let mut s = match self.base {
            B::Void => "void".to_string(),
            B::Struct => self.parts.as_ref().map_or(String::new(), |p| p.name.clone()),
            B::Sampler(i) => SAMPLERS[i as usize].0.into(),
            _ if self.columns > 1 && self.columns == self.rows => format!("mat{}", self.rows),
            _ if self.columns > 1 => format!("mat{}x{}", self.columns, self.rows),
            b => {
                let (one, many) = match b {
                    B::Float => ("float", "vec"),
                    B::Int => ("int", "ivec"),
                    B::Uint => ("uint", "uvec"),
                    _ => ("bool", "bvec"),
                };
                if self.rows == 1 { one.into() } else { format!("{many}{}", self.rows) }
            }
        };
        if let Some(n) = self.array {
            s += &format!("[{n}]");
        }
        s
    }
}

/// The type that a keyword stands for.
pub fn named(s: &str, three: bool) -> Option<Type> {
    let vector = |b: B, rest: &str| match rest {
        "2" | "3" | "4" => Some(Type::vector(b, rest.as_bytes()[0] - b'0')),
        _ => None,
    };
    match s {
        "void" => return Some(Type::void()),
        "float" => return Some(Type::vector(B::Float, 1)),
        "int" => return Some(Type::vector(B::Int, 1)),
        "uint" if three => return Some(Type::vector(B::Uint, 1)),
        "bool" => return Some(Type::vector(B::Bool, 1)),
        _ => {}
    }
    if let Some(i) = SAMPLERS.iter().position(|x| x.0 == s && (three || !x.1)) {
        return Some(Type::sampler(i as u8));
    }
    if let Some(r) = s.strip_prefix("vec") {
        return vector(B::Float, r);
    }
    if let Some(r) = s.strip_prefix("ivec") {
        return vector(B::Int, r);
    }
    if let Some(r) = s.strip_prefix("bvec") {
        return vector(B::Bool, r);
    }
    if let Some(r) = s.strip_prefix("uvec").filter(|_| three) {
        return vector(B::Uint, r);
    }
    let r = s.strip_prefix("mat")?.as_bytes();
    let side = |c: u8| (b'2'..=b'4').contains(&c).then(|| c - b'0');
    match r {
        [n] => side(*n).map(|n| Type::matrix(n, n)),
        [c, b'x', r] if three => Some(Type::matrix(side(*c)?, side(*r)?)),
        _ => None,
    }
}
