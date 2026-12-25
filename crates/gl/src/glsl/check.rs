//! Reads the tokens of a shader, checks what they mean, and writes them for
//! the driver as it goes.

use super::builtin::{fold, functions, Functions};
use super::pre::{int_value, Text, Tok, K};
use super::types::{named, Precision, Struct, Type, B, SAMPLERS};
use super::{fail, Block, Options, Outer, Res, Shader, Storage};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const DEEP: u32 = 200;

/// An expression: its type and what is known about it.
#[derive(Clone)]
struct E {
    ty: Type,
    /// All numbers of its value.
    value: Option<Rc<Vec<f64>>>,
    constant: bool,
    /// Made of constants and the numbers of loops only.
    index: bool,
    /// Made of what variables outside of functions can begin with.
    early: bool,
    /// Why nothing can be put in it.
    stuck: Option<&'static str>,
    kind: Kind,
}
impl E {
    fn new(ty: Type) -> E {
        E { ty, value: None, constant: false, index: false, early: false, stuck: Some("l-value required"), kind: Kind::Local }
    }
    fn known(ty: Type, v: Vec<f64>) -> E {
        E { value: Some(Rc::new(v)), constant: true, index: true, early: true, ..E::new(ty) }
    }
    /// Something made of others.
    fn of(ty: Type, l: &[&E]) -> E {
        E { constant: l.iter().all(|e| e.constant), index: l.iter().all(|e| e.index), early: l.iter().all(|e| e.early), ..E::new(ty) }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Local,
    Global,
    Const,
    Uniform,
    Block,
    In,
    Out,
    /// One of the language that cannot be written.
    Fixed,
}
#[derive(Clone)]
struct Var {
    ty: Type,
    kind: Kind,
    value: Option<Rc<Vec<f64>>>,
    /// Its place in the lists of the shader.
    at: usize,
    looping: bool,
}
#[derive(Clone)]
enum Sym {
    Var(Var),
    Struct(Rc<Struct>),
}
struct Fun {
    gives: Type,
    /// What it takes, with 0 for what goes in, 1 for what comes out, and 2 for both.
    takes: Vec<(Type, u8)>,
    done: bool,
    line: u32,
    three_const: Vec<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Q {
    None,
    Const,
    Attribute,
    Varying,
    Uniform,
    In,
    Out,
}
#[derive(Clone)]
struct Quals {
    storage: Q,
    flat: bool,
    smooth: bool,
    centroid: bool,
    sample: bool,
    invariant: bool,
    precision: Precision,
    location: Option<u32>,
    index: Option<u32>,
    /// `std140` and its like, and whether rows come first.
    block: Option<u8>,
    rows_first: Option<bool>,
    views: Option<u32>,
    depth: Option<Rc<str>>,
    layout: bool,
    any: bool,
}

struct Check<'a> {
    o: &'a Options<'a>,
    three: bool,
    on: Vec<String>,
    t: Vec<Tok>,
    at: usize,
    out: String,
    line: u32,
    /// What has to run before `main`.
    early: String,
    scopes: Vec<HashMap<Rc<str>, Sym>>,
    functions: HashMap<Rc<str>, Vec<Fun>>,
    calls: Vec<((Rc<str>, usize), (Rc<str>, usize), u32)>,
    current: Option<(Rc<str>, usize)>,
    gives: Type,
    returned: bool,
    builtin: Functions,
    /// The precisions of floats and whole numbers, and those of samplers.
    precisions: Vec<(Precision, Precision, [Precision; 15])>,
    loops: u32,
    switches: u32,
    depth: u32,
    s: Shader,
    invariant_all: bool,
    unnamed: u32,
    ids: u32,
    /// Where the expression begins that a field is asked of.
    begun: usize,
    /// Sizes that built-in arrays were given or need at least.
    distances: [u32; 2],
    colours: Vec<(String, Type, Option<u32>, u32)>,
}

const WORDS_ONE: &str = " asm class union enum typedef template this packed goto switch default inline noinline volatile public static extern external interface flat long short double half fixed unsigned superp input output hvec2 hvec3 hvec4 dvec2 dvec3 dvec4 fvec2 fvec3 fvec4 sampler1D sampler3D sampler1DShadow sampler2DShadow sampler2DRect sampler3DRect sampler2DRectShadow sizeof cast namespace using ";
const WORDS_THREE: &str = " attribute varying coherent volatile restrict readonly writeonly resource atomic_uint noperspective patch sample subroutine common partition active asm class union enum typedef template this goto inline noinline public static extern external interface long short double half fixed unsigned superp input output hvec2 hvec3 hvec4 dvec2 dvec3 dvec4 fvec2 fvec3 fvec4 sampler3DRect filter image1D image2D image3D imageCube iimage1D iimage2D iimage3D iimageCube uimage1D uimage2D uimage3D uimageCube image1DArray image2DArray iimage1DArray iimage2DArray uimage1DArray uimage2DArray imageBuffer iimageBuffer uimageBuffer sampler1D sampler1DShadow sampler1DArray sampler1DArrayShadow isampler1D isampler1DArray usampler1D usampler1DArray sampler2DRect sampler2DRectShadow isampler2DRect usampler2DRect samplerBuffer isamplerBuffer usamplerBuffer sampler2DMS isampler2DMS usampler2DMS sampler2DMSArray isampler2DMSArray usampler2DMSArray sizeof cast namespace using dmat2 dmat3 dmat4 ";
const WORDS: &str = " const uniform break continue do for while if else in out inout true false lowp mediump highp precision invariant discard return struct void ";
const WORDS_NEW: &str = " layout centroid flat smooth case default switch ";

pub fn check(text: Text, o: &Options) -> Res<Shader> {
    let three = text.three;
    let last = text.tokens.last().map_or(1, |t| t.line);
    let mut t = text.tokens;
    t.push(Tok::new(K::End, "end of file", last));
    let mut samplers = [Precision::None; 15];
    (samplers[0], samplers[1]) = (Precision::Low, Precision::Low);
    let floats = if o.vertex { Precision::High } else { Precision::None };
    let ints = if o.vertex { Precision::High } else { Precision::Medium };
    let mut c = Check {
        o,
        three,
        on: text.on,
        t,
        at: 0,
        out: String::new(),
        line: 1,
        early: String::new(),
        scopes: vec![HashMap::new()],
        functions: HashMap::new(),
        calls: Vec::new(),
        current: None,
        gives: Type::void(),
        returned: false,
        builtin: functions(three, o.vertex),
        precisions: vec![(floats, ints, samplers)],
        loops: 0,
        switches: 0,
        depth: 0,
        s: Shader { vertex: o.vertex, three, ..Shader::default() },
        invariant_all: text.all_invariant,
        unnamed: 0,
        ids: 0,
        begun: 0,
        distances: [0; 2],
        colours: Vec::new(),
    };
    while c.peek().k != K::End {
        c.outside()?;
    }
    c.finish()
}

fn is_word(s: &str, all: &str) -> bool {
    all.contains(&format!(" {s} "))
}

impl Check<'_> {
    // ---- tokens ----
    fn peek(&self) -> &Tok {
        &self.t[self.at.min(self.t.len() - 1)]
    }
    fn ahead(&self, n: usize) -> &Tok {
        &self.t[(self.at + n).min(self.t.len() - 1)]
    }
    fn next(&mut self) -> Tok {
        let t = self.peek().clone();
        self.at += 1;
        self.line = t.line;
        t
    }
    fn is(&self, s: &str) -> bool {
        self.peek().is(s)
    }
    fn word(&self, s: &str) -> bool {
        self.peek().k == K::Id && &*self.peek().t == s
    }
    fn put(&mut self, s: &str) {
        self.out.push_str(s);
        self.out.push(' ');
    }
    /// Takes an operator if it comes next, and writes it.
    fn take(&mut self, s: &str) -> bool {
        let is = self.is(s);
        if is {
            self.next();
            self.put(s);
        }
        is
    }
    fn need(&mut self, s: &str) -> Res<()> {
        if self.take(s) { Ok(()) } else { self.unexpected(s) }
    }
    /// The same without writing.
    fn skip(&mut self, s: &str) -> bool {
        let is = self.is(s);
        if is {
            self.next();
        }
        is
    }
    fn need_skip(&mut self, s: &str) -> Res<()> {
        if self.skip(s) { Ok(()) } else { self.unexpected(s) }
    }
    fn unexpected<T>(&self, wanted: &str) -> Res<T> {
        let t = self.peek();
        let why = if wanted.is_empty() { "syntax error".to_string() } else { format!("syntax error, expected '{wanted}'") };
        fail(t.line, &t.t, &why)
    }
    fn wrong<T>(&self, what: &str, why: &str) -> Res<T> {
        fail(self.line, what, why)
    }
    fn on(&self, name: &str) -> bool {
        self.on.iter().any(|n| n == name)
    }
    fn deeper(&mut self) -> Res<()> {
        self.depth += 1;
        if self.depth > DEEP { self.wrong("", "expression or statement is too deep") } else { Ok(()) }
    }

    // ---- names ----
    /// A new name, which is not one of the language.
    fn name(&mut self) -> Res<Rc<str>> {
        if self.peek().k != K::Id {
            return self.unexpected("a name");
        }
        let t = self.next();
        self.allowed(&t.t)?;
        Ok(t.t)
    }
    fn is_reserved(&self, n: &str) -> bool {
        is_word(n, WORDS) || named(n, self.three).is_some() || if self.three { is_word(n, WORDS_NEW) || is_word(n, WORDS_THREE) } else { is_word(n, WORDS_ONE) || matches!(n, "attribute" | "varying") }
    }
    fn allowed(&self, n: &str) -> Res<()> {
        if self.is_reserved(n) {
            return self.wrong(n, "Illegal use of reserved word");
        }
        if n.starts_with("gl_") {
            return self.wrong(n, "identifiers starting with \"gl_\" are reserved");
        }
        if n.starts_with("webgl_") || n.starts_with("_webgl_") {
            return self.wrong(n, "identifiers starting with \"webgl_\" and \"_webgl_\" are reserved");
        }
        Ok(())
    }
    fn find(&self, n: &str) -> Option<&Sym> {
        self.scopes.iter().rev().find_map(|s| s.get(n))
    }
    fn declare(&mut self, n: &Rc<str>, s: Sym) -> Res<()> {
        let global = self.scopes.len() == 1;
        if global && (self.functions.contains_key(n) || self.three && self.builtin.contains_key(&**n)) {
            return self.wrong(n, "redefinition");
        }
        if self.scopes.last().expect("a scope").contains_key(n) {
            return self.wrong(n, "redefinition");
        }
        self.scopes.last_mut().expect("a scope").insert(n.clone(), s);
        Ok(())
    }
    fn open(&mut self) {
        self.scopes.push(HashMap::new());
        self.precisions.push(*self.precisions.last().expect("some"));
    }
    fn close(&mut self) {
        self.scopes.pop();
        self.precisions.pop();
    }

    // ---- types ----
    fn quals(&mut self, param: bool) -> Res<Quals> {
        let mut q = Quals {
            storage: Q::None, flat: false, smooth: false, centroid: false, sample: false, invariant: false, precision: Precision::None, location: None,
            index: None, block: None, rows_first: None, views: None, depth: None, layout: false, any: false,
        };
        loop {
            if self.peek().k != K::Id {
                return Ok(q);
            }
            let w = self.peek().t.clone();
            let storage = match &*w {
                "const" => Q::Const,
                "attribute" if !self.three => Q::Attribute,
                "varying" if !self.three => Q::Varying,
                "uniform" if !param => Q::Uniform,
                "in" if self.three || param => Q::In,
                "out" if self.three || param => Q::Out,
                _ => Q::None,
            };
            if storage != Q::None {
                self.next();
                if q.storage != Q::None && !(param && q.storage == Q::Const && storage == Q::In) {
                    return self.wrong(&w, "invalid qualifier combination");
                }
                (q.storage, q.any) = (if param && q.storage == Q::Const { Q::Const } else { storage }, true);
                continue;
            }
            let twice = match &*w {
                "lowp" | "mediump" | "highp" => {
                    let p = match &*w {
                        "lowp" => Precision::Low,
                        "mediump" => Precision::Medium,
                        _ => Precision::High,
                    };
                    std::mem::replace(&mut q.precision, p) != Precision::None
                }
                "invariant" if !param => std::mem::replace(&mut q.invariant, true),
                "flat" if self.three && !param => std::mem::replace(&mut q.flat, true) || q.smooth,
                "smooth" if self.three && !param => std::mem::replace(&mut q.smooth, true) || q.flat,
                "centroid" if self.three && !param => std::mem::replace(&mut q.centroid, true),
                "sample" if self.on("GL_OES_shader_multisample_interpolation") && !param => std::mem::replace(&mut q.sample, true),
                "layout" if self.three && !param => {
                    self.next();
                    self.layout(&mut q)?;
                    q.any = true;
                    continue;
                }
                _ => return Ok(q),
            };
            self.next();
            q.any = true;
            if twice {
                return self.wrong(&w, "duplicate qualifier");
            }
        }
    }
    fn layout(&mut self, q: &mut Quals) -> Res<()> {
        q.layout = true;
        self.need_skip("(")?;
        loop {
            if self.peek().k != K::Id {
                return self.unexpected("a layout qualifier");
            }
            let w = self.next();
            let number = |c: &mut Self| -> Res<u32> {
                c.need_skip("=")?;
                let t = c.next();
                match int_value(&t.t).filter(|v| matches!(t.k, K::Int | K::Uint) && *v < 1 << 31) {
                    Some(v) => Ok(v),
                    None => c.wrong(&t.t, "invalid number in layout"),
                }
            };
            match &*w.t {
                "location" => {
                    let v = number(self)?;
                    if q.location.is_some_and(|l| l != v) {
                        return self.wrong("location", "different locations in one layout");
                    }
                    q.location = Some(v);
                }
                "index" if self.on("GL_EXT_blend_func_extended") => q.index = Some(number(self)?),
                "num_views" if self.on("GL_OVR_multiview2") || self.on("GL_OVR_multiview") => q.views = Some(number(self)?),
                "shared" | "packed" => return self.wrong(&w.t, "Only std140 layout is allowed in WebGL"),
                "std140" => q.block = Some(2),
                "row_major" => q.rows_first = Some(true),
                "column_major" => q.rows_first = Some(false),
                "depth_any" | "depth_greater" | "depth_less" if self.on("GL_EXT_conservative_depth") => q.depth = Some(w.t.clone()),
                _ => return self.wrong(&w.t, "invalid layout qualifier"),
            }
            if !self.skip(",") {
                break;
            }
        }
        self.need_skip(")")
    }
    fn is_type(&self) -> bool {
        let t = self.peek();
        t.k == K::Id && (&*t.t == "struct" || named(&t.t, self.three).is_some() || matches!(self.find(&t.t), Some(Sym::Struct(_))))
    }
    /// The name of a type, without its size as an array.
    fn text_of(&self, t: &Type) -> String {
        match &t.parts {
            Some(p) if p.name.starts_with(' ') => format!("webgl_t{}", &p.name[1..]),
            Some(p) => format!("_u{}", p.name),
            None => Type { array: None, ..t.clone() }.name(),
        }
    }
    /// A type, with the size of an array if one is written there.
    fn type_name(&mut self) -> Res<Type> {
        let t = self.peek().clone();
        if t.k != K::Id {
            return self.unexpected("a type");
        }
        let mut ty = if &*t.t == "struct" {
            self.structure()?
        } else if let Some(ty) = named(&t.t, self.three) {
            self.next();
            ty
        } else {
            match self.find(&t.t) {
                Some(Sym::Struct(s)) => {
                    let ty = Type::structure(s.clone());
                    self.next();
                    ty
                }
                _ if self.is_reserved(&t.t) => return fail(t.line, &t.t, "Illegal use of reserved word"),
                Some(_) => return self.unexpected(""),
                None => return fail(t.line, &t.t, "undeclared identifier"),
            }
        };
        if self.three && self.is("[") {
            ty.array = Some(self.size(true)?);
        }
        Ok(ty)
    }
    /// The size in brackets, or zero for none.
    fn size(&mut self, empty: bool) -> Res<u32> {
        self.need_skip("[")?;
        if empty && self.three && self.skip("]") {
            return Ok(0);
        }
        let mark = self.out.len();
        let e = self.expression(1)?;
        self.out.truncate(mark);
        self.need_skip("]")?;
        if self.is("[") {
            return self.wrong("[", "arrays of arrays are not supported");
        }
        if !e.constant || !(e.ty.is(B::Int, 1) || e.ty.is(B::Uint, 1)) {
            return self.wrong("", "array size must be a constant integer expression");
        }
        match &e.value {
            Some(v) if v[0] <= 0.0 => self.wrong("", "array size must be greater than zero"),
            Some(v) if v[0] <= 65536.0 => Ok(v[0] as u32),
            _ => self.wrong("", "array size too large"),
        }
    }
    fn array_after(&mut self, mut ty: Type, empty: bool) -> Res<Type> {
        if self.is("[") {
            if ty.array.is_some() {
                return self.wrong("[", "arrays of arrays are not supported");
            }
            if ty.base == B::Void {
                return self.wrong("void", "cannot declare arrays of this type");
            }
            ty.array = Some(self.size(empty)?);
        }
        Ok(ty)
    }
    /// Gives a type its precision, and checks that it has one if it needs it.
    fn precise(&self, ty: &mut Type, said: Precision) -> Res<()> {
        let now = self.precisions.last().expect("some");
        let usual = match ty.base {
            B::Float => now.0,
            B::Int | B::Uint => now.1,
            B::Sampler(i) => now.2[i as usize],
            _ if said != Precision::None => return self.wrong(&ty.name(), "illegal type for precision qualifier"),
            _ => return Ok(()),
        };
        ty.precision = if said == Precision::None { usual } else { said };
        if ty.precision == Precision::None {
            return self.wrong(&ty.name(), "No precision specified");
        }
        Ok(())
    }
    fn structure(&mut self) -> Res<Type> {
        self.next();
        let name = if self.is("{") {
            self.unnamed += 1;
            format!(" {}", self.unnamed).into()
        } else {
            self.name()?
        };
        self.need_skip("{")?;
        let mut text = String::new();
        let mut fields: Vec<(String, Type)> = Vec::new();
        while !self.skip("}") {
            let q = self.quals(false)?;
            if q.storage != Q::None || q.invariant || q.flat || q.smooth || q.centroid || q.layout {
                return self.wrong("struct", "invalid qualifier on struct member");
            }
            if !self.three && self.word("struct") {
                return self.wrong("struct", "Embedded struct definitions are not allowed");
            }
            if self.word("struct") {
                return self.wrong("struct", "Embedded struct definitions are not allowed");
            }
            let mut base = self.type_name()?;
            if base.base == B::Void {
                return self.wrong("void", "illegal use of type 'void'");
            }
            self.precise(&mut base, q.precision)?;
            loop {
                let n = self.name()?;
                let ty = self.array_after(base.clone(), false)?;
                if ty.array == Some(0) {
                    return self.wrong(&n, "array size must be specified");
                }
                if fields.iter().any(|f| *f.0 == *n) {
                    return self.wrong(&n, "duplicate field name in structure");
                }
                text += &format!("{} _u{n}", self.text_of(&ty));
                if let Some(s) = ty.array {
                    text += &format!("[{s}]");
                }
                text += "; ";
                fields.push((n.to_string(), ty));
                if !self.skip(",") {
                    break;
                }
            }
            self.need_skip(";")?;
        }
        if fields.is_empty() {
            return self.wrong("}", "struct has no members");
        }
        let s = Rc::new(Struct { name: name.to_string(), fields });
        let ty = Type::structure(s.clone());
        if ty.depth() > 4 {
            return self.wrong(&name, "Struct nesting exceeds maximum allowed nesting level of 4");
        }
        self.out += &format!("struct {} {{ {text}}}; ", self.text_of(&ty));
        if !name.starts_with(' ') {
            self.declare(&name, Sym::Struct(s))?;
        }
        Ok(ty)
    }

    // ---- outside of functions ----
    fn outside(&mut self) -> Res<()> {
        self.out.push('\n');
        if self.is(";") {
            self.next();
            return Ok(());
        }
        if self.word("precision") {
            return self.precision();
        }
        let q = self.quals(false)?;
        if q.any && self.is(";") {
            self.next();
            return self.layout_alone(&q);
        }
        if q.any && self.peek().k == K::Id && !self.is_type() && (self.ahead(1).is(";") || self.ahead(1).is(",") || self.ahead(1).is("{")) {
            if self.ahead(1).is("{") {
                return self.block(q);
            }
            return self.again(&q);
        }
        let ty = self.type_name()?;
        if self.is(";") {
            self.next();
            // Qualifiers without a variable say nothing.
            if q.storage != Q::None && q.storage != Q::Const && ty.base != B::Struct {
                return Ok(());
            }
            return if ty.array == Some(0) { self.wrong("[]", "array size must be specified") } else { Ok(()) };
        }
        if self.ahead(1).is("(") {
            return self.function(q, ty);
        }
        self.variables(q, ty, true, None)?;
        self.need(";")
    }
    fn precision(&mut self) -> Res<()> {
        self.next();
        let p = match &*self.next().t {
            "lowp" => Precision::Low,
            "mediump" => Precision::Medium,
            "highp" => Precision::High,
            t => return self.wrong(&t.to_string(), "syntax error"),
        };
        let t = self.next();
        let now = self.precisions.last_mut().expect("some");
        match named(&t.t, self.three).filter(|_| t.k == K::Id).map(|t| (t.base, t.rows)) {
            Some((B::Float, 1)) => now.0 = p,
            Some((B::Int, 1)) => now.1 = p,
            Some((B::Sampler(i), _)) => now.2[i as usize] = p,
            _ => return self.wrong(&t.t, "illegal type argument for default precision qualifier"),
        }
        self.need_skip(";")
    }
    /// `layout(…) uniform;` and `layout(num_views = …) in;`
    fn layout_alone(&mut self, q: &Quals) -> Res<()> {
        match q.storage {
            Q::Uniform if q.layout && q.location.is_none() => {
                // Kept with the names, where it cannot clash.
                let old = self.block_usual();
                let new = (q.block.unwrap_or(old.0), q.rows_first.unwrap_or(old.1));
                self.set_block_usual(new);
                Ok(())
            }
            Q::In if q.views.is_some() && self.o.vertex => {
                let n = q.views.unwrap_or(1);
                if self.s.views.is_some_and(|v| v != n) || n == 0 || n as i32 > self.o.limits.views {
                    return self.wrong("num_views", "invalid number of views");
                }
                self.s.views = Some(n);
                Ok(())
            }
            _ => self.wrong(";", "invalid qualifiers without a declaration"),
        }
    }
    fn block_usual(&self) -> (u8, bool) {
        match self.scopes[0].get(" block") {
            Some(Sym::Var(v)) => (v.at as u8, v.looping),
            _ => (2, false),
        }
    }
    fn set_block_usual(&mut self, (at, looping): (u8, bool)) {
        self.scopes[0].insert(" block".into(), Sym::Var(Var { ty: Type::void(), kind: Kind::Fixed, value: None, at: at as usize, looping }));
    }
    /// `invariant a, b;`
    fn again(&mut self, q: &Quals) -> Res<()> {
        if !q.invariant || q.storage != Q::None || q.layout || q.precision != Precision::None || q.flat || q.smooth {
            return self.unexpected("a type");
        }
        loop {
            let n = self.next().t;
            let t = if n.starts_with("gl_") {
                let fine = match &*n {
                    "gl_Position" | "gl_PointSize" => self.o.vertex,
                    "gl_FragCoord" | "gl_PointCoord" => !self.o.vertex && !self.three,
                    "gl_FragColor" | "gl_FragData" => !self.o.vertex && !self.three,
                    "gl_FragDepth" => !self.o.vertex && self.three,
                    _ => false,
                };
                if !fine {
                    return self.wrong(&n, "Cannot be qualified as invariant");
                }
                n.to_string()
            } else {
                let Some(Sym::Var(v)) = self.scopes[0].get(&n) else { return self.wrong(&n, "undeclared identifier declared as invariant") };
                let fine = match v.kind {
                    Kind::Out => true,
                    Kind::In => !self.three && !self.o.vertex,
                    _ => false,
                };
                if !fine {
                    return self.wrong(&n, "Cannot be qualified as invariant");
                }
                let at = v.at;
                self.s.outer[at].invariant = true;
                format!("_u{n}")
            };
            // Drivers differ about what the language has in fragments.
            if self.o.vertex || !self.three && !n.starts_with("gl_") {
                self.out += &format!("invariant {t}; ");
            }
            self.s.invariant.push(n.to_string());
            if !self.skip(",") {
                break;
            }
        }
        self.need_skip(";")
    }
    fn block(&mut self, q: Quals) -> Res<()> {
        if !self.three || q.storage != Q::Uniform || q.precision != Precision::None || q.invariant || q.flat || q.smooth || q.centroid {
            return self.unexpected("a type");
        }
        if q.location.is_some() || q.views.is_some() {
            return self.wrong("location", "invalid layout qualifier for an interface block");
        }
        let name = self.name()?;
        self.need_skip("{")?;
        let usual = self.block_usual();
        let (layout, rows) = (q.block.unwrap_or(usual.0), q.rows_first.unwrap_or(usual.1));
        let mut text = format!("layout(std140, {}) uniform _u{name} {{ ", if rows { "row_major" } else { "column_major" });
        let mut fields: Vec<(String, Type, bool)> = Vec::new();
        while !self.skip("}") {
            let f = self.quals(false)?;
            if !matches!(f.storage, Q::None | Q::Uniform) || f.block.is_some() || f.location.is_some() || f.invariant || f.flat || f.smooth || f.centroid {
                return self.wrong(&name, "invalid qualifier on interface block member");
            }
            if self.word("struct") {
                return self.wrong("struct", "Embedded struct definitions are not allowed");
            }
            let mut base = self.type_name()?;
            if base.base == B::Void || base.has_sampler() {
                return self.wrong(&base.name(), "unsupported type in an interface block");
            }
            self.precise(&mut base, f.precision)?;
            let turned = f.rows_first.unwrap_or(rows);
            loop {
                let n = self.name()?;
                let ty = self.array_after(base.clone(), false)?;
                if ty.array == Some(0) {
                    return self.wrong(&n, "array size must be specified");
                }
                if fields.iter().any(|f| *f.0 == *n) {
                    return self.wrong(&n, "duplicate field name in interface block");
                }
                if ty.any(&|t| t.is_matrix()) {
                    text += if turned { "layout(row_major) " } else { "layout(column_major) " };
                }
                text += &format!("{} _u{n}{}; ", self.text_of(&ty), ty.array.map_or(String::new(), |s| format!("[{s}]")));
                fields.push((n.to_string(), ty, turned));
                if !self.skip(",") {
                    break;
                }
            }
            self.need_skip(";")?;
        }
        if fields.is_empty() {
            return self.wrong(&name, "interface block has no members");
        }
        text += "}";
        let at = self.s.blocks.len();
        let (mut instance, mut array) = (None, None);
        // The name is for itself, though it may not be used for anything else.
        self.declare(&name, Sym::Var(Var { ty: Type::void(), kind: Kind::Fixed, value: None, at, looping: false }))?;
        if self.peek().k == K::Id {
            let n = self.name()?;
            text += &format!(" _u{n}");
            if self.is("[") {
                let s = self.size(false)?;
                text += &format!("[{s}]");
                array = Some(s);
            }
            let s = Struct { name: name.to_string(), fields: fields.iter().map(|f| (f.0.clone(), f.1.clone())).collect() };
            let ty = Type { array, ..Type::structure(Rc::new(s)) };
            self.declare(&n, Sym::Var(Var { ty, kind: Kind::Block, value: None, at, looping: false }))?;
            instance = Some(n.to_string());
        } else {
            for f in &fields {
                self.declare(&f.0.as_str().into(), Sym::Var(Var { ty: f.1.clone(), kind: Kind::Block, value: None, at, looping: false }))?;
            }
        }
        self.need_skip(";")?;
        self.out += &text;
        self.out += "; ";
        self.s.blocks.push(Block { name: name.to_string(), instance, array, fields, layout, used: false });
        Ok(())
    }

    fn function(&mut self, q: Quals, mut gives: Type) -> Res<()> {
        if q.storage != Q::None || q.invariant || q.layout || q.flat || q.smooth || q.centroid {
            return self.wrong("", "no qualifiers allowed for function return");
        }
        if gives.array.is_some() && !self.three || gives.array == Some(0) {
            return self.wrong("[]", "cannot declare arrays as function return");
        }
        if gives.has_sampler() {
            return self.wrong(&gives.name(), "opaque types can't be returned from functions");
        }
        if gives.has_array() && !self.three && gives.base == B::Struct {
            return self.wrong(&gives.name(), "structures containing arrays can't be function return values");
        }
        if gives.base != B::Void || q.precision != Precision::None {
            self.precise(&mut gives, q.precision)?;
        }
        let name = self.name()?;
        let own = &*name == "main";
        self.need_skip("(")?;
        let mut text = format!("{}{} _u{name}(", self.text_of(&gives), gives.array.map_or(String::new(), |n| format!("[{n}]")));
        let mut takes: Vec<(Type, u8, bool, Option<Rc<str>>)> = Vec::new();
        if self.word("void") && self.ahead(1).is(")") {
            self.next();
        }
        while !self.is(")") {
            if !takes.is_empty() {
                self.need_skip(",")?;
                text += ", ";
            }
            let mut how = 0;
            let q = self.quals(true)?;
            let mut q = q;
            if self.word("inout") {
                if q.storage != Q::None {
                    return self.wrong("inout", "invalid qualifier combination");
                }
                self.next();
                how = 2;
                let more = self.quals(true)?;
                if more.storage != Q::None {
                    return self.wrong("inout", "invalid qualifier combination");
                }
                q.precision = q.precision.max(more.precision);
            }
            if q.storage == Q::Out {
                how = 1;
            }
            if self.word("struct") {
                return self.wrong("struct", "Function parameter type cannot be a structure definition");
            }
            let mut ty = self.type_name()?;
            let n = if self.peek().k == K::Id { Some(self.name()?) } else { None };
            ty = self.array_after(ty, false)?;
            if ty.base == B::Void {
                return self.wrong("void", "illegal use of type 'void'");
            }
            if ty.array == Some(0) {
                return self.wrong("[]", "array size must be specified");
            }
            if how > 0 && ty.has_sampler() {
                return self.wrong(&ty.name(), "opaque types cannot be output parameters");
            }
            self.precise(&mut ty, q.precision)?;
            text += ["", "out ", "inout "][how as usize];
            if q.storage == Q::Const {
                text += "const ";
            }
            text += &self.text_of(&ty);
            if let Some(n) = &n {
                text += &format!(" _u{n}");
            }
            if let Some(s) = ty.array {
                text += &format!("[{s}]");
            }
            takes.push((ty, how, q.storage == Q::Const, n));
        }
        self.next();
        text += ") ";
        if own && (!takes.is_empty() || gives.base != B::Void) {
            return self.wrong("main", if takes.is_empty() { "main function cannot return a value" } else { "function cannot take any parameter(s)" });
        }
        // Overloads differ in what they take.
        if matches!(self.scopes[0].get(&name), Some(_)) {
            return self.wrong(&name, "redefinition");
        }
        if let Some(b) = self.builtin.get(&*name) {
            let same = |f: &super::builtin::Function| f.takes.len() == takes.len() && f.takes.iter().zip(&takes).all(|(a, b)| a.0.same(&b.0));
            if self.three || b.iter().any(|f| f.needs.is_none() && same(f)) {
                return self.wrong(&name, "Name of a built-in function cannot be redeclared as function");
            }
        }
        let line = self.line;
        let all = self.functions.entry(name.clone()).or_default();
        let old = all.iter().position(|f| f.takes.len() == takes.len() && f.takes.iter().zip(&takes).all(|(a, b)| a.0.same(&b.0)));
        let defined = self.t[self.at].is("{");
        let at = match old {
            Some(i) => {
                let f = &mut all[i];
                if !f.gives.same(&gives) {
                    return self.wrong(&name, "overloaded functions must have the same return type");
                }
                if f.takes.iter().zip(&takes).any(|(a, b)| a.1 != b.1) || f.three_const.iter().zip(&takes).any(|(a, b)| *a != b.2) {
                    return self.wrong(&name, "overloaded functions must have the same parameter qualifiers");
                }
                if f.done && defined {
                    return self.wrong(&name, "function already has a body");
                }
                if !defined && self.three {
                    return self.wrong(&name, "redeclaration of a function");
                }
                f.done |= defined;
                i
            }
            None => {
                all.push(Fun { gives: gives.clone(), takes: takes.iter().map(|t| (t.0.clone(), t.1)).collect(), done: defined, line, three_const: takes.iter().map(|t| t.2).collect() });
                all.len() - 1
            }
        };
        self.out += &text;
        if !defined {
            return self.need(";");
        }
        self.current = Some((name.clone(), at));
        (self.gives, self.returned) = (gives.clone(), false);
        self.open();
        for (ty, _, fixed, n) in takes {
            if let Some(n) = n {
                let kind = if fixed { Kind::Fixed } else { Kind::Local };
                self.declare(&n, Sym::Var(Var { ty, kind, value: None, at: usize::MAX, looping: false }))?;
            }
        }
        self.compound(false)?;
        self.close();
        self.current = None;
        if gives.base != B::Void && !self.returned {
            return self.wrong(&name, "function does not return a value");
        }
        Ok(())
    }

    // ---- variables ----
    /// The variables after a type. `each` is told of those of a loop.
    fn variables(&mut self, q: Quals, base: Type, global: bool, mut each: Option<&mut Vec<(Rc<str>, bool)>>) -> Res<()> {
        if base.base == B::Void {
            return self.wrong("void", "illegal use of type 'void'");
        }
        // `float, a;` says nothing at first.
        while self.skip(",") {}
        let mut after = String::new();
        let mut first = true;
        loop {
            if self.peek().k != K::Id {
                return self.unexpected("a name");
            }
            let own = self.peek().t.clone();
            let is_own = global && own.starts_with("gl_") && q.any;
            let n = if is_own { self.next().t } else { self.name()? };
            let mut ty = self.array_after(base.clone(), true)?;
            if is_own {
                self.redeclare(&q, &n, &ty)?;
                if !self.skip(",") {
                    break;
                }
                continue;
            }
            self.precise(&mut ty, q.precision)?;
            // The value is read before the name is known.
            let mut value = None;
            if self.is("=") {
                self.next();
                let mark = self.out.len();
                let e = self.expression(1)?;
                value = Some((e, self.out.split_off(mark)));
            }
            if let Some((e, _)) = &value {
                if ty.array == Some(0) {
                    ty.array = e.ty.array;
                }
                if !self.three && (ty.has_array() || ty.base == B::Struct && ty.has_array()) {
                    return self.wrong(&n, "cannot initialize arrays or structures with arrays");
                }
                if ty.has_sampler() || !e.ty.same(&ty) {
                    return self.wrong("=", &format!("cannot convert from '{}' to '{}'", e.ty.name(), ty.name()));
                }
            }
            if ty.array == Some(0) {
                return self.wrong(&n, "implicitly sized arrays need to be initialized");
            }
            let kind = if global { self.global_kind(&q, &n, &ty)? } else { self.local_kind(&q)? };
            if ty.has_sampler() && kind != Kind::Uniform {
                return self.wrong(&n, "samplers must be uniform");
            }
            match (&value, kind) {
                (None, Kind::Const) => return self.wrong(&n, "variables with qualifier 'const' must be initialized"),
                (Some(_), Kind::Uniform | Kind::In | Kind::Out) => return self.wrong(&n, "cannot initialize this type of qualifier"),
                (Some((e, _)), Kind::Const) if !e.constant => return self.wrong("=", "assigning non-constant to 'const'"),
                (Some((e, _)), Kind::Global) if !e.constant && (self.three || !e.early) => return self.wrong("=", "global variable initializers must be constant expressions"),
                _ => {}
            }
            let mut at = usize::MAX;
            let mut text = String::new();
            if matches!(kind, Kind::Uniform | Kind::In | Kind::Out) {
                at = self.s.outer.len();
                let storage = match kind {
                    Kind::Uniform => Storage::Uniform,
                    Kind::In => Storage::In,
                    _ => Storage::Out,
                };
                let invariant = q.invariant || self.invariant_all && kind == Kind::Out && self.o.vertex;
                self.s.outer.push(Outer { name: n.to_string(), ty: ty.clone(), storage, used: false, invariant, flat: q.flat, centroid: q.centroid, location: q.location });
                if self.three && !self.o.vertex && kind == Kind::Out {
                    self.colours.push((n.to_string(), ty.clone(), q.location, q.index.unwrap_or(0)));
                }
                if let Some(l) = q.location {
                    text += &format!("layout(location = {l}{}) ", q.index.map_or(String::new(), |i| format!(", index = {i}")));
                }
                if q.invariant && (self.o.vertex || !self.three) {
                    text += "invariant ";
                }
                for (on, w) in [(q.flat, "flat "), (q.smooth, "smooth "), (q.centroid, "centroid "), (q.sample, "sample ")] {
                    text += if on { w } else { "" };
                }
            }
            text += match q.storage {
                Q::None => "",
                Q::Const => "const ",
                Q::Attribute => "attribute ",
                Q::Varying => "varying ",
                Q::Uniform => "uniform ",
                Q::In => "in ",
                Q::Out => "out ",
            };
            let of_type = self.text_of(&ty);
            let size = ty.array.map_or(String::new(), |s| format!("[{s}]"));
            // In a loop all are one statement, so the type comes once.
            if first || each.is_none() {
                if !first {
                    self.out += "; ";
                }
                self.out += &format!("{text}{of_type} ");
            } else {
                self.out += ", ";
            }
            self.out += &format!("_u{n}{size}");
            let mut known = None;
            match value {
                Some((e, t)) if kind == Kind::Global && !e.constant => self.early += &format!("_u{n} = {t}; "),
                Some((e, t)) => {
                    self.out += &format!(" = {t}");
                    if kind == Kind::Const {
                        known = e.value.clone();
                    }
                    if let Some(l) = &mut each {
                        l.push((n.clone(), e.constant));
                    }
                }
                None if matches!(kind, Kind::Local | Kind::Global) => {
                    // Everything begins as zero.
                    if let Some(z) = self.zero(&ty) {
                        self.out += &format!(" = {z}");
                    } else {
                        let z = self.zero_later(&format!("_u{n}"), &ty);
                        if kind == Kind::Global { self.early += &z } else { after += &z }
                    }
                    if let Some(l) = &mut each {
                        l.push((n.clone(), false));
                    }
                }
                None => {}
            }
            first = false;
            self.declare(&n, Sym::Var(Var { ty, kind, value: known, at, looping: false }))?;
            if !self.skip(",") {
                break;
            }
        }
        if !after.is_empty() {
            self.out += "; ";
            self.out += after.trim_end().trim_end_matches(';');
        }
        Ok(())
    }
    /// An expression for zero, where the language has one.
    fn zero(&self, ty: &Type) -> Option<String> {
        if ty.array.is_some() || ty.base == B::Struct {
            if !self.three || ty.any(&|t| t.parts.as_ref().is_some_and(|p| p.name.starts_with(' '))) || ty.any(&|t| t.array.is_some_and(|n| n > 32)) {
                return None;
            }
            let one = match &ty.parts {
                Some(p) => {
                    let l: Option<Vec<_>> = p.fields.iter().map(|f| self.zero(&f.1)).collect();
                    format!("{}({})", self.text_of(ty), l?.join(", "))
                }
                None => self.zero(&Type { array: None, ..ty.clone() })?,
            };
            return Some(match ty.array {
                Some(n) => format!("{}[{n}]({})", self.text_of(ty), vec![one; n as usize].join(", ")),
                None => one,
            });
        }
        Some(match (ty.base, ty.count()) {
            (B::Float, 1) => "0.0".into(),
            (B::Int, 1) => "0".into(),
            (B::Uint, 1) => "0u".into(),
            (B::Bool, 1) => "false".into(),
            (B::Bool, _) => format!("{}(false)", self.text_of(ty)),
            _ => format!("{}(0)", self.text_of(ty)),
        })
    }
    fn zero_later(&mut self, name: &str, ty: &Type) -> String {
        if let Some(z) = self.zero(ty) {
            return format!("{name} = {z}; ");
        }
        if let Some(n) = ty.array {
            let one = Type { array: None, ..ty.clone() };
            if n <= 8 {
                return (0..n).map(|i| self.zero_later(&format!("{name}[{i}]"), &one)).collect();
            }
            self.ids += 1;
            let i = format!("webgl_i{}", self.ids);
            let inside = self.zero_later(&format!("{name}[{i}]"), &one);
            return format!("for (int {i} = 0; {i} < {n}; ++{i}) {{ {inside}}} ");
        }
        let fields = ty.parts.as_ref().map(|p| p.fields.clone()).unwrap_or_default();
        fields.iter().map(|f| self.zero_later(&format!("{name}._u{}", f.0), &f.1)).collect()
    }
    fn local_kind(&self, q: &Quals) -> Res<Kind> {
        if q.invariant || q.layout || q.flat || q.smooth || q.centroid {
            return self.wrong("", "invalid qualifier for a local variable");
        }
        match q.storage {
            Q::None => Ok(Kind::Local),
            Q::Const => Ok(Kind::Const),
            _ => self.wrong("", "only allowed at global scope"),
        }
    }
    fn global_kind(&self, q: &Quals, n: &str, ty: &Type) -> Res<Kind> {
        let vertex = self.o.vertex;
        let whole = ty.any(&|t| matches!(t.base, B::Int | B::Uint));
        let bools = ty.any(&|t| t.base == B::Bool);
        if (q.block.is_some() || q.rows_first.is_some() || q.views.is_some() || q.depth.is_some()) && q.layout {
            return self.wrong(n, "invalid layout qualifier for this variable");
        }
        if q.invariant && !(matches!(q.storage, Q::Varying) || q.storage == Q::Out) {
            return self.wrong(n, "Cannot be qualified as invariant");
        }
        if q.location.is_some() && !(vertex && q.storage == Q::In || !vertex && q.storage == Q::Out) {
            return self.wrong("location", "location must only be specified for vertex inputs and fragment outputs");
        }
        let between = q.storage == Q::In && !vertex || q.storage == Q::Out && vertex;
        if (q.flat || q.smooth || q.centroid || q.sample) && !between {
            return self.wrong(n, "interpolation qualifiers are only for what goes between shaders");
        }
        match q.storage {
            Q::None => Ok(Kind::Global),
            Q::Const => Ok(Kind::Const),
            Q::Uniform => Ok(Kind::Uniform),
            Q::Attribute | Q::In if vertex => {
                if ty.array.is_some() || ty.base == B::Struct || bools || !self.three && whole {
                    return self.wrong(n, "cannot be an attribute of this type");
                }
                if q.location.is_some_and(|l| l + ty.slots() > self.o.limits.attributes as u32) {
                    return self.wrong("location", "location is too large");
                }
                Ok(Kind::In)
            }
            Q::Attribute => self.wrong("attribute", "supported in vertex shaders only"),
            Q::Varying => {
                if ty.base == B::Struct || ty.base != B::Float {
                    return self.wrong(n, "cannot be a varying of this type");
                }
                Ok(if vertex { Kind::Out } else { Kind::In })
            }
            Q::In | Q::Out if between => {
                let nested = ty.base == B::Struct && (ty.array.is_some() || ty.parts.as_ref().is_some_and(|p| p.fields.iter().any(|f| f.1.array.is_some() || f.1.base == B::Struct)));
                if bools || nested || ty.has_sampler() {
                    return self.wrong(n, "cannot go between shaders with this type");
                }
                if whole && !q.flat {
                    return self.wrong(n, "must use 'flat' interpolation here");
                }
                Ok(if vertex { Kind::Out } else { Kind::In })
            }
            _ => {
                if ty.is_matrix() || !matches!(ty.base, B::Float | B::Int | B::Uint) {
                    return self.wrong(n, "cannot be a fragment output of this type");
                }
                Ok(Kind::Out)
            }
        }
    }
    /// Arrays and depths of the language that are declared again.
    fn redeclare(&mut self, q: &Quals, n: &str, ty: &Type) -> Res<()> {
        if let Some(i) = ["gl_ClipDistance", "gl_CullDistance"].iter().position(|x| *x == n) {
            let max = [self.o.limits.clip, self.o.limits.cull][i].max(0) as u32;
            let fine = self.on("GL_ANGLE_clip_cull_distance") && ty.base == B::Float && ty.count() == 1 && q.storage == if self.o.vertex { Q::Out } else { Q::In };
            let Some(size) = ty.array.filter(|s| fine && *s > 0 && *s <= max) else { return self.wrong(n, "invalid redeclaration") };
            self.distances[i] = size;
            return Ok(());
        }
        if n == "gl_FragDepth" && self.three && !self.o.vertex && ty.is(B::Float, 1) && q.storage == Q::Out {
            if let Some(d) = &q.depth {
                self.out += &format!("layout({d}) out highp float gl_FragDepth; ");
            }
            return Ok(());
        }
        self.wrong(n, "identifiers starting with \"gl_\" are reserved")
    }

    // ---- statements ----
    fn compound(&mut self, scope: bool) -> Res<()> {
        self.deeper()?;
        self.need("{")?;
        if scope {
            self.open();
        }
        while !self.is("}") {
            if self.peek().k == K::End {
                return self.unexpected("}");
            }
            self.statement()?;
        }
        if scope {
            self.close();
        }
        self.depth -= 1;
        self.need("}")
    }
    /// A statement that has names of its own, always in brackets.
    fn alone(&mut self) -> Res<()> {
        if self.is("{") {
            return self.compound(true);
        }
        self.open();
        self.put("{");
        self.statement()?;
        self.put("}");
        self.close();
        Ok(())
    }
    fn starts_declaration(&self) -> bool {
        let t = self.peek();
        if t.k != K::Id {
            return false;
        }
        if matches!(&*t.t, "const" | "lowp" | "mediump" | "highp" | "invariant" | "uniform" | "attribute" | "varying" | "in" | "out") || self.three && matches!(&*t.t, "layout" | "flat" | "smooth" | "centroid") {
            return true;
        }
        self.is_type() && !self.ahead(1).is("(") && !(self.ahead(1).is("[") && self.is_constructor())
    }
    /// Whether `type[…](` comes.
    fn is_constructor(&self) -> bool {
        let (mut i, mut deep) = (1, 0);
        loop {
            let t = self.ahead(i);
            match &*t.t {
                _ if t.k == K::End => return false,
                "[" => deep += 1,
                "]" => deep -= 1,
                _ => {}
            }
            i += 1;
            if deep == 0 {
                return self.ahead(i).is("(");
            }
        }
    }
    fn declaration(&mut self, each: Option<&mut Vec<(Rc<str>, bool)>>) -> Res<()> {
        let q = self.quals(false)?;
        let own = self.word("struct");
        let ty = self.type_name()?;
        if self.is(";") {
            return if own || self.three || q.storage == Q::None { Ok(()) } else { self.unexpected("a name") };
        }
        if self.ahead(1).is("(") && self.peek().k == K::Id {
            return self.wrong(&self.ahead(0).t.clone(), "Local function prototype declarations are not allowed");
        }
        self.variables(q, ty, false, each)
    }
    fn condition(&mut self) -> Res<()> {
        let e = self.expression(0)?;
        if e.ty.is(B::Bool, 1) { Ok(()) } else { self.wrong("", "boolean expression expected") }
    }
    fn statement(&mut self) -> Res<()> {
        let t = self.peek().clone();
        if t.line != self.line {
            self.out.push('\n');
        }
        if t.is("{") {
            return self.compound(true);
        }
        if t.is(";") {
            self.next();
            self.put(";");
            return Ok(());
        }
        if t.k != K::Id {
            self.expression(0)?;
            return self.need(";");
        }
        match &*t.t {
            "precision" => return self.precision(),
            "if" => {
                self.deeper()?;
                self.next();
                self.put("if");
                self.need("(")?;
                self.condition()?;
                self.need(")")?;
                self.alone()?;
                // Long chains are not deep.
                if self.word("else") {
                    self.next();
                    self.put("else");
                    if self.word("if") {
                        self.depth -= 1;
                        return self.statement();
                    }
                    self.alone()?;
                }
                self.depth -= 1;
                return Ok(());
            }
            "while" | "do" | "for" => return self.repeat(),
            "switch" if self.three => return self.switch(),
            "case" | "default" if self.three => return self.wrong(&t.t, "case and default have to be right inside a switch"),
            "break" | "continue" => {
                self.next();
                if self.loops == 0 && !(&*t.t == "break" && self.switches > 0) {
                    return self.wrong(&t.t, "statement only allowed in loops");
                }
                self.put(&t.t);
            }
            "discard" => {
                self.next();
                if self.o.vertex {
                    return self.wrong("discard", "discard supported in fragment shaders only");
                }
                self.put("discard");
            }
            "return" => {
                self.next();
                self.put("return");
                self.returned = true;
                let gives = self.gives.clone();
                if self.is(";") {
                    if gives.base != B::Void {
                        return self.wrong("return", "non-void function must return a value");
                    }
                } else {
                    let e = self.expression(0)?;
                    if gives.base == B::Void {
                        return self.wrong("return", "void function cannot return a value");
                    }
                    if !e.ty.same(&gives) {
                        return self.wrong("return", "function return is not matching type");
                    }
                }
            }
            _ if self.starts_declaration() => self.declaration(None)?,
            _ => {
                self.expression(0)?;
            }
        }
        self.need(";")
    }
    fn switch(&mut self) -> Res<()> {
        self.deeper()?;
        self.next();
        self.put("switch");
        self.need("(")?;
        let e = self.expression(0)?;
        if !(e.ty.is(B::Int, 1) || e.ty.is(B::Uint, 1)) {
            return self.wrong("switch", "init-expression in a switch statement must be a scalar integer");
        }
        self.need(")")?;
        self.need("{")?;
        self.open();
        self.switches += 1;
        let mut seen: Vec<Option<i64>> = Vec::new();
        let (mut any, mut label) = (false, false);
        while !self.is("}") {
            let t = self.peek().clone();
            if self.word("case") || self.word("default") {
                self.next();
                self.put(&t.t);
                let value = if &*t.t == "case" {
                    let c = self.expression(1)?;
                    if !c.constant || !c.ty.same(&e.ty) {
                        return self.wrong("case", "case label must be a constant of the type of the switch");
                    }
                    c.value.map(|v| v[0] as i64)
                } else {
                    None
                };
                let known = value.is_some() || &*t.t == "default";
                if known && seen.contains(&value) {
                    return self.wrong(&t.t, "duplicate label");
                }
                if known {
                    seen.push(value);
                }
                self.need(":")?;
                (any, label) = (true, true);
                continue;
            }
            if t.k == K::End {
                return self.unexpected("}");
            }
            if !any {
                return self.wrong(&t.t, "statement before the first label");
            }
            label = false;
            self.statement()?;
        }
        if label {
            return self.wrong("}", "no statement between the last label and the end of the switch statement");
        }
        // Drivers want more than an empty statement after the last label.
        if any {
            self.put("break;");
        }
        self.switches -= 1;
        self.close();
        self.depth -= 1;
        self.need("}")
    }
    /// The body of a loop, always in brackets.
    fn body(&mut self, scope: bool) -> Res<()> {
        self.loops += 1;
        let outer = std::mem::take(&mut self.switches);
        if scope || !self.is("{") {
            self.alone()?;
        } else {
            self.compound(false)?;
        }
        self.switches = outer;
        self.loops -= 1;
        Ok(())
    }
    fn repeat(&mut self) -> Res<()> {
        self.deeper()?;
        let what = self.next().t;
        if &*what != "for" && !self.three {
            return self.wrong(&what, "This type of loop is not allowed");
        }
        self.put(&what);
        self.open();
        match &*what {
            "do" => {
                self.body(true)?;
                if !self.word("while") {
                    return self.unexpected("while");
                }
                self.next();
                self.put("while");
                self.need("(")?;
                self.condition()?;
                self.need(")")?;
                self.need(";")?;
            }
            "while" => {
                self.need("(")?;
                self.loop_condition()?;
                self.need(")")?;
                self.body(false)?;
            }
            _ => {
                self.need("(")?;
                let mut found = Vec::new();
                if !self.is(";") {
                    if self.starts_declaration() {
                        self.declaration(Some(&mut found))?;
                    } else {
                        if !self.three {
                            return self.wrong("for", "Invalid init declaration");
                        }
                        self.expression(0)?;
                    }
                }
                self.need(";")?;
                if self.three {
                    if !self.is(";") {
                        self.loop_condition()?;
                    }
                    self.need(";")?;
                    if !self.is(")") {
                        self.expression(0)?;
                    }
                } else {
                    self.simple_loop(&found)?;
                }
                self.need(")")?;
                self.body(false)?;
            }
        }
        self.close();
        self.depth -= 1;
        Ok(())
    }
    fn loop_condition(&mut self) -> Res<()> {
        if !self.starts_declaration() {
            return self.condition();
        }
        let mut found = Vec::new();
        self.declaration(Some(&mut found))?;
        let fine = found.len() == 1 && matches!(self.find(&found[0].0), Some(Sym::Var(v)) if v.ty.is(B::Bool, 1));
        if fine { Ok(()) } else { self.wrong("", "boolean expression expected") }
    }
    /// The rest of `for` as version 1.00 allows it (appendix A.4).
    fn simple_loop(&mut self, found: &[(Rc<str>, bool)]) -> Res<()> {
        let [(name, true)] = found else { return self.wrong("for", "Invalid init declaration") };
        match self.find(name) {
            Some(Sym::Var(v)) if v.kind == Kind::Local && (v.ty.is(B::Int, 1) || v.ty.is(B::Float, 1)) => {}
            _ => return self.wrong("for", "Invalid init declaration"),
        }
        let ty = match self.find(name) {
            Some(Sym::Var(v)) => v.ty.clone(),
            _ => Type::void(),
        };
        let brackets = {
            let mut n = 0;
            while self.take("(") {
                n += 1;
            }
            n
        };
        if !self.word(name) {
            return self.wrong("for", "Expected loop index");
        }
        self.next();
        self.put(&format!("_u{name}"));
        let Some(op) = ["<", ">", "<=", ">=", "==", "!="].into_iter().find(|o| self.is(o)) else { return self.wrong("for", "Invalid relational operator") };
        self.take(op);
        let e = self.expression(11)?;
        if !e.constant || !e.ty.same(&ty) {
            return self.wrong("for", "Loop index cannot be compared with non-constant expression");
        }
        for _ in 0..brackets {
            self.need(")")?;
        }
        if !self.is(";") {
            return self.wrong("for", "Invalid condition");
        }
        self.need(";")?;
        if self.take("++") || self.take("--") {
            if !self.word(name) {
                return self.wrong("for", "Expected loop index");
            }
            self.next();
            self.put(&format!("_u{name}"));
        } else {
            if !self.word(name) {
                return self.wrong("for", "Expected loop index");
            }
            self.next();
            self.put(&format!("_u{name}"));
            if self.take("+=") || self.take("-=") {
                let e = self.expression(1)?;
                if !e.constant || !e.ty.same(&ty) {
                    return self.wrong("for", "Loop index cannot be modified by non-constant expression");
                }
            } else if !(self.take("++") || self.take("--")) {
                return self.wrong("for", "Invalid operator");
            }
        }
        if !self.is(")") {
            return self.wrong("for", "Invalid loop expression");
        }
        if let Some(Sym::Var(v)) = self.scopes.iter_mut().rev().find_map(|s| s.get_mut(name)) {
            v.looping = true;
        }
        Ok(())
    }

    // ---- expressions ----
    fn level(&self) -> Option<(u8, Rc<str>)> {
        let t = self.peek();
        if t.k != K::P {
            return None;
        }
        let l = match &*t.t {
            "," => 0,
            "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "<<=" | ">>=" | "&=" | "^=" | "|=" => 1,
            "?" => 2,
            "||" => 3,
            "^^" => 4,
            "&&" => 5,
            "|" => 6,
            "^" => 7,
            "&" => 8,
            "==" | "!=" => 9,
            "<" | ">" | "<=" | ">=" => 10,
            "<<" | ">>" => 11,
            "+" | "-" => 12,
            "*" | "/" | "%" => 13,
            _ => return None,
        };
        Some((l, t.t.clone()))
    }
    /// An expression of operators that bind at least as strongly as `least`:
    /// 0 takes commas, 1 assignments, 2 choices.
    fn expression(&mut self, least: u8) -> Res<E> {
        self.deeper()?;
        let mut a = self.unary()?;
        while let Some((l, op)) = self.level() {
            if l < least {
                break;
            }
            let line = self.peek().line;
            self.next();
            self.put(&op);
            match l {
                0 => {
                    let b = self.expression(1)?;
                    let odd = |t: &Type| t.base == B::Void || t.has_array() && (t.array.is_some() || t.base == B::Struct);
                    if self.three && (odd(&a.ty) || odd(&b.ty)) {
                        return fail(line, ",", "sequence operator is not allowed for void, arrays, or structs containing arrays");
                    }
                    let mut r = E::of(b.ty.clone(), &[&a, &b]);
                    r.constant &= !self.three;
                    r.index &= !self.three;
                    r.value = b.value.filter(|_| r.constant);
                    a = r;
                }
                1 => {
                    let b = self.expression(1)?;
                    self.writable(&a, line, &op)?;
                    self.line = line;
                    let ty = if &*op == "=" {
                        if a.ty.has_sampler() || !self.three && a.ty.has_array() {
                            return fail(line, "=", "illegal assignment of arrays, samplers or structures with arrays");
                        }
                        b.ty.clone()
                    } else {
                        self.binary(&op[..op.len() - 1], &a, &b, line)?.ty
                    };
                    if !ty.same(&a.ty) {
                        return fail(line, &op, &format!("cannot convert from '{}' to '{}'", b.ty.name(), a.ty.name()));
                    }
                    a = E::new(a.ty);
                }
                2 => {
                    let b = self.expression(1)?;
                    self.need(":")?;
                    let c = self.expression(1)?;
                    if !a.ty.is(B::Bool, 1) {
                        return fail(line, "?:", "boolean expression expected");
                    }
                    if !b.ty.same(&c.ty) {
                        return fail(line, "?:", "mismatching ternary operator operand types");
                    }
                    if b.ty.base == B::Void || b.ty.has_sampler() || b.ty.has_array() || !self.three && b.ty.base == B::Struct {
                        return fail(line, "?:", "ternary operator is not allowed for this type");
                    }
                    let mut r = E::of(b.ty.clone(), &[&a, &b, &c]);
                    if r.constant {
                        r.value = a.value.as_ref().and_then(|v| if v[0] != 0.0 { b.value.clone() } else { c.value.clone() });
                    }
                    a = r;
                }
                _ => {
                    let b = self.expression(l + 1)?;
                    a = self.binary(&op, &a, &b, line)?;
                }
            }
        }
        self.depth -= 1;
        Ok(a)
    }
    fn writable(&self, e: &E, line: u32, op: &str) -> Res<()> {
        match e.stuck {
            Some(why) => fail(line, op, why),
            None => Ok(()),
        }
    }
    fn binary(&mut self, op: &str, a: &E, b: &E, line: u32) -> Res<E> {
        let bad = || fail(line, op, &format!("wrong operand types - no operation '{op}' exists that takes a left-hand operand of type '{}' and a right operand of type '{}'", a.ty.name(), b.ty.name()));
        let whole = |t: &Type| matches!(t.base, B::Int | B::Uint) && t.array.is_none();
        let (x, y) = (&a.ty, &b.ty);
        if matches!(op, "%" | "&" | "|" | "^" | "<<" | ">>") && !self.three {
            return fail(line, op, "operator is reserved in this version");
        }
        let ty = match op {
            "&&" | "||" | "^^" => {
                if !x.is(B::Bool, 1) || !y.is(B::Bool, 1) {
                    return bad();
                }
                x.clone()
            }
            "==" | "!=" => {
                if !x.same(y) || x.has_sampler() || x.base == B::Void || !self.three && x.has_array() {
                    return bad();
                }
                Type::vector(B::Bool, 1)
            }
            "<" | ">" | "<=" | ">=" => {
                if !x.same(y) || !x.is_scalar() || x.base == B::Bool {
                    return bad();
                }
                Type::vector(B::Bool, 1)
            }
            "<<" | ">>" => {
                if !whole(x) || !whole(y) || y.rows != 1 && y.rows != x.rows {
                    return bad();
                }
                x.clone()
            }
            _ => {
                if x.base != y.base || !x.is_number() || !y.is_number() || matches!(op, "%" | "&" | "|" | "^") && !whole(x) {
                    return bad();
                }
                let shape = |t: &Type| (t.columns, t.rows);
                if op == "*" && (x.is_matrix() || y.is_matrix()) && !x.is_scalar() && !y.is_scalar() {
                    // Rows with columns; a vector before a matrix is a row.
                    let (left, right) = (if x.is_matrix() { shape(x) } else { (x.rows, 1) }, shape(y));
                    if left.0 != right.1 {
                        return bad();
                    }
                    match (x.is_matrix(), y.is_matrix()) {
                        (true, true) => Type::matrix(right.0, left.1),
                        (true, false) => Type::vector(B::Float, left.1),
                        _ => Type::vector(B::Float, right.0),
                    }
                } else if x.is_scalar() {
                    Type { precision: Precision::None, ..y.clone() }
                } else if y.is_scalar() || shape(x) == shape(y) {
                    x.clone()
                } else {
                    return bad();
                }
            }
        };
        let mut r = E::of(ty, &[a, b]);
        if let (true, Some(v), Some(w)) = (r.constant, &a.value, &b.value) {
            r.value = self.fold(op, x, y, v, w).map(Rc::new);
        }
        Ok(r)
    }
    fn fold(&self, op: &str, x: &Type, y: &Type, v: &[f64], w: &[f64]) -> Option<Vec<f64>> {
        let b = |b: bool| Some(vec![b as u8 as f64]);
        match op {
            "&&" => return b(v[0] != 0.0 && w[0] != 0.0),
            "||" => return b(v[0] != 0.0 || w[0] != 0.0),
            "^^" => return b((v[0] != 0.0) != (w[0] != 0.0)),
            "==" => return b(v == w),
            "!=" => return b(v != w),
            "<" => return b(v[0] < w[0]),
            ">" => return b(v[0] > w[0]),
            "<=" => return b(v[0] <= w[0]),
            ">=" => return b(v[0] >= w[0]),
            "*" if (x.is_matrix() || y.is_matrix()) && !x.is_scalar() && !y.is_scalar() => {
                let (n, rows) = if x.is_matrix() { (x.columns as usize, x.rows as usize) } else { (x.rows as usize, 1) };
                let columns = if y.is_matrix() { y.columns as usize } else { 1 };
                return Some((0..columns * rows).map(|i| (0..n).map(|k| v[k * rows + i % rows] * w[i / rows * n + k]).sum()).collect());
            }
            _ => {}
        }
        let n = v.len().max(w.len());
        let one = |a: f64, b: f64| -> f64 {
            if x.base == B::Float {
                return match op {
                    "+" => a + b,
                    "-" => a - b,
                    "*" => a * b,
                    _ => a / b,
                };
            }
            let (p, q) = (a as i64, b as i64);
            let r = match op {
                "+" => p + q,
                "-" => p - q,
                "*" => p.wrapping_mul(q),
                "/" => p.checked_div(q).unwrap_or(i32::MAX as i64),
                "%" => p.checked_rem(q).unwrap_or(0),
                "&" => p & q,
                "|" => p | q,
                "^" => p ^ q,
                "<<" => p << (q & 31),
                _ => p >> (q & 31),
            };
            if x.base == B::Int { r as i32 as f64 } else { r as u32 as f64 }
        };
        Some((0..n).map(|i| one(v[if v.len() == 1 { 0 } else { i }], w[if w.len() == 1 { 0 } else { i }])).collect())
    }
    fn unary(&mut self) -> Res<E> {
        let t = self.peek().clone();
        if t.k == K::P && matches!(&*t.t, "+" | "-" | "!" | "~" | "++" | "--") {
            self.deeper()?;
            self.next();
            self.put(&t.t);
            let a = self.unary()?;
            self.depth -= 1;
            let fine = match &*t.t {
                "!" => a.ty.is(B::Bool, 1),
                "~" => self.three && matches!(a.ty.base, B::Int | B::Uint) && a.ty.is_number(),
                _ => a.ty.is_number(),
            };
            if !fine {
                return fail(t.line, &t.t, &format!("wrong operand type - no operation '{}' exists that takes an operand of type {}", t.t, a.ty.name()));
            }
            if matches!(&*t.t, "++" | "--") {
                self.writable(&a, t.line, &t.t)?;
                return Ok(E::new(a.ty));
            }
            let mut r = E::of(a.ty.clone(), &[&a]);
            if let (true, Some(v)) = (a.constant, &a.value) {
                let one = |v: f64| match (&*t.t, a.ty.base) {
                    ("+", _) => v,
                    ("-", B::Uint) => (v as u32).wrapping_neg() as f64,
                    ("-", B::Int) => (v as i32).wrapping_neg() as f64,
                    ("-", _) => -v,
                    ("!", _) => (v == 0.0) as u8 as f64,
                    (_, B::Uint) => !(v as u32) as f64,
                    _ => !(v as i32) as f64,
                };
                r.value = Some(Rc::new(v.iter().map(|v| one(*v)).collect()));
            }
            return Ok(r);
        }
        self.postfix()
    }
    fn postfix(&mut self) -> Res<E> {
        let begun = self.out.len();
        let mut e = self.primary()?;
        loop {
            // A block is only good for its parts.
            let block = |t: &Type| t.base == B::Struct && t.parts.as_ref().is_some_and(|p| self.s.blocks.iter().any(|b| b.name == p.name));
            if e.kind == Kind::Block && block(&e.ty) && !self.is(if e.ty.array.is_some() { "[" } else { "." }) && !self.is(".") {
                return self.unexpected("a part of the interface block");
            }
            let t = self.peek().clone();
            if self.is("[") {
                self.next();
                self.put("[");
                let i = self.expression(0)?;
                self.need("]")?;
                e = self.indexed(e, &i, t.line)?;
            } else if self.is(".") {
                self.next();
                self.begun = begun;
                e = self.field(e)?;
            } else if self.is("++") || self.is("--") {
                self.next();
                self.put(&t.t);
                if !e.ty.is_number() {
                    return fail(t.line, &t.t, "wrong operand type");
                }
                self.writable(&e, t.line, &t.t)?;
                e = E::new(e.ty);
            } else {
                return Ok(e);
            }
        }
    }
    fn indexed(&mut self, e: E, i: &E, line: u32) -> Res<E> {
        let ty = &e.ty;
        let (count, part) = if let Some(n) = ty.array {
            (n, Type { array: None, ..ty.clone() })
        } else if ty.is_matrix() {
            (ty.columns as u32, Type { columns: 1, ..ty.clone() })
        } else if ty.rows > 1 {
            (ty.rows as u32, Type { rows: 1, ..ty.clone() })
        } else {
            return fail(line, "[", "left of '[' is not of type array, matrix, or vector");
        };
        if !(i.ty.is(B::Int, 1) || i.ty.is(B::Uint, 1)) {
            return fail(line, "[", "integer expression required");
        }
        let at = i.value.as_ref().map(|v| v[0]);
        if at.is_some_and(|v| v < 0.0) {
            return fail(line, "[", "negative index");
        }
        if at.is_some_and(|v| v >= count as f64) {
            return fail(line, "[", "index out of range");
        }
        if !i.constant {
            let sampler = ty.has_sampler();
            if self.three && (sampler || e.kind == Kind::Block && ty.array.is_some() && ty.base == B::Struct && ty.parts.as_ref().is_some_and(|p| self.s.blocks.iter().any(|b| b.name == p.name))) {
                return fail(line, "[", "array index for samplers and interface blocks must be constant integral expressions");
            }
            if self.three && e.kind == Kind::Out && !self.o.vertex && ty.array.is_some() {
                return fail(line, "[", "array index for fragment outputs must be constant integral expressions");
            }
            if !self.three && !i.index && (sampler || !(self.o.vertex && e.kind == Kind::Uniform)) && (sampler || !self.o.vertex) {
                return fail(line, "[", "Index expression must be constant");
            }
        }
        let mut r = E::of(part, &[&e, i]);
        r.stuck = e.stuck;
        r.kind = e.kind;
        if let (Some(v), Some(k)) = (&e.value, at) {
            let mut flat = 0;
            count_numbers(&r.ty, &mut flat);
            r.value = v.get(k as usize * flat..(k as usize + 1) * flat).map(|v| Rc::new(v.to_vec()));
        }
        Ok(r)
    }
    fn field(&mut self, e: E) -> Res<E> {
        if self.peek().k != K::Id {
            return self.unexpected("a field");
        }
        let n = self.next();
        if e.ty.array.is_some() {
            if &*n.t != "length" || !self.three {
                return self.wrong(&n.t, "cannot apply dot operator to an array");
            }
            self.need_skip("(")?;
            self.need_skip(")")?;
            // Drivers forget what the expression does.
            if e.stuck.is_some() && e.kind == Kind::Local {
                self.out.insert_str(self.begun, "( ");
                self.put(&format!(", {} )", e.ty.array.unwrap_or(0)));
            } else {
                self.put(".length()");
            }
            return Ok(E::known(Type::vector(B::Int, 1), vec![e.ty.array.unwrap_or(0) as f64]));
        }
        if let Some(p) = &e.ty.parts {
            let Some(k) = p.fields.iter().position(|f| *f.0 == *n.t) else { return self.wrong(&n.t, "no such field in structure") };
            // Parts of the one built-in structure keep their names.
            let own = p.name.starts_with("gl_");
            self.put(&if own { format!(".{}", n.t) } else { format!("._u{}", n.t) });
            let mut r = E { ty: p.fields[k].1.clone(), value: None, ..e.clone() };
            if let Some(v) = &e.value {
                let (mut from, mut size) = (0, 0);
                p.fields[..k].iter().for_each(|f| count_numbers(&f.1, &mut from));
                count_numbers(&r.ty, &mut size);
                r.value = v.get(from..from + size).map(|v| Rc::new(v.to_vec()));
            }
            return Ok(r);
        }
        if e.ty.is_matrix() || e.ty.rows < 2 || !matches!(e.ty.base, B::Float | B::Int | B::Uint | B::Bool) {
            return self.wrong(&n.t, "field selection requires structure or vector on left hand side");
        }
        let mut at = Vec::new();
        let set = ["xyzw", "rgba", "stpq"].into_iter().find(|s| n.t.chars().all(|c| s.contains(c)));
        for c in n.t.chars() {
            let Some(i) = set.and_then(|s| s.find(c)).filter(|i| *i < e.ty.rows as usize) else { return self.wrong(&n.t, "illegal vector field selection") };
            at.push(i);
        }
        if at.len() > 4 {
            return self.wrong(&n.t, "illegal vector field selection");
        }
        self.put(&format!(".{}", n.t));
        let mut r = E { ty: Type { rows: at.len() as u8, ..e.ty.clone() }, value: None, ..e.clone() };
        if (1..at.len()).any(|i| at[..i].contains(&at[i])) {
            r.stuck = r.stuck.or(Some("l-value required (swizzle has a component twice)"));
        }
        r.value = e.value.as_ref().map(|v| Rc::new(at.iter().map(|i| v[*i]).collect()));
        Ok(r)
    }
    fn primary(&mut self) -> Res<E> {
        let t = self.peek().clone();
        match t.k {
            K::Int | K::Uint => {
                self.next();
                let kind = if t.k == K::Int { B::Int } else { B::Uint };
                if !self.three && t.k == K::Uint {
                    return self.wrong(&t.t, "syntax error");
                }
                let Some(v) = int_value(&t.t) else { return self.wrong(&t.t, "Integer overflow") };
                if !self.three && v > i32::MAX as u32 && !(t.t.starts_with("0x") || t.t.starts_with("0X")) && v != 1 << 31 {
                    return self.wrong(&t.t, "Integer overflow");
                }
                self.put(&if kind == B::Int { if v > i32::MAX as u32 { format!("0x{v:X}") } else { v.to_string() } } else { format!("{v}u") });
                Ok(E::known(Type::vector(kind, 1), vec![if kind == B::Int { v as i32 as f64 } else { v as f64 }]))
            }
            K::Float => {
                self.next();
                let plain = t.t.trim_end_matches(['f', 'F']);
                let suffix = t.t.len() - plain.len();
                let v = plain.parse::<f64>().ok().filter(|_| suffix == 0 || suffix == 1 && self.three);
                let Some(v) = v else { return self.wrong(&t.t, "syntax error") };
                // Numbers that are too large are infinite, which nobody can write.
                let v32 = v as f32;
                self.put(&if v32.is_finite() { format!("{:?}", v32) } else if self.three { "uintBitsToFloat(0x7F800000u)".into() } else { "3.4028235e38".into() });
                Ok(E::known(Type::vector(B::Float, 1), vec![v32 as f64]))
            }
            K::P if t.is("(") => {
                self.next();
                self.put("(");
                let e = self.expression(0)?;
                self.need(")")?;
                Ok(e)
            }
            K::Id => match &*t.t {
                "true" | "false" => {
                    self.next();
                    self.put(&t.t);
                    Ok(E::known(Type::vector(B::Bool, 1), vec![(&*t.t == "true") as u8 as f64]))
                }
                _ if self.is_type() => {
                    if &*t.t == "struct" {
                        return self.unexpected("");
                    }
                    let mut ty = self.type_name()?;
                    if ty.array == Some(0) {
                        ty.array = Some(u32::MAX);
                    }
                    self.construct(ty)
                }
                _ if self.ahead(1).is("(") => self.call(),
                _ => self.variable(),
            },
            _ => self.unexpected(""),
        }
    }
    fn variable(&mut self) -> Res<E> {
        let t = self.next();
        if t.t.starts_with("gl_") {
            return self.own(&t.t);
        }
        let Some(s) = self.find(&t.t) else {
            self.allowed(&t.t)?;
            return self.wrong(&t.t, "undeclared identifier");
        };
        let Sym::Var(v) = s.clone() else { return self.wrong(&t.t, "variable expected") };
        if v.ty.base == B::Void {
            return self.wrong(&t.t, "undeclared identifier");
        }
        self.put(&format!("_u{}", t.t));
        if v.at != usize::MAX {
            match v.kind {
                Kind::Uniform | Kind::In | Kind::Out => self.s.outer[v.at].used = true,
                Kind::Block => self.s.blocks[v.at].used = true,
                _ => {}
            }
        }
        let stuck = match v.kind {
            _ if v.looping => Some("Loop index cannot be statically assigned to within the body of the loop"),
            Kind::Local | Kind::Global | Kind::Out => None,
            Kind::Const | Kind::Fixed => Some("l-value required (can't modify a const)"),
            Kind::Uniform | Kind::Block => Some("l-value required (can't modify a uniform)"),
            Kind::In => Some("l-value required (can't modify an input)"),
        };
        let constant = v.kind == Kind::Const;
        let early = matches!(v.kind, Kind::Const | Kind::Uniform | Kind::Global);
        Ok(E { ty: v.ty, value: v.value, constant, index: constant || v.looping, early, stuck, kind: v.kind })
    }
    /// Variables of the language.
    fn own(&mut self, n: &str) -> Res<E> {
        let l = self.o.limits;
        let (one, three, vertex) = (!self.three, self.three, self.o.vertex);
        let buffers = self.on("GL_EXT_draw_buffers") || (self.o.extensions)(false).contains(&"GL_EXT_draw_buffers");
        let number = match n {
            "gl_MaxVertexAttribs" => l.attributes,
            "gl_MaxVertexUniformVectors" => l.vertex_uniforms,
            "gl_MaxVaryingVectors" if one => l.varyings,
            "gl_MaxVertexOutputVectors" if three => l.vertex_outputs,
            "gl_MaxFragmentInputVectors" if three => l.fragment_inputs,
            "gl_MaxVertexTextureImageUnits" => l.vertex_textures,
            "gl_MaxCombinedTextureImageUnits" => l.all_textures,
            "gl_MaxTextureImageUnits" => l.textures,
            "gl_MaxFragmentUniformVectors" => l.fragment_uniforms,
            "gl_MaxDrawBuffers" => if one && !buffers { 1 } else { l.draw_buffers },
            "gl_MinProgramTexelOffset" if three => l.least_offset,
            "gl_MaxProgramTexelOffset" if three => l.most_offset,
            "gl_MaxDualSourceDrawBuffersEXT" if self.on("GL_EXT_blend_func_extended") => l.dual,
            "gl_MaxClipDistances" if self.on("GL_ANGLE_clip_cull_distance") => l.clip,
            "gl_MaxCullDistances" if self.on("GL_ANGLE_clip_cull_distance") => l.cull,
            "gl_MaxCombinedClipAndCullDistances" if self.on("GL_ANGLE_clip_cull_distance") => l.both,
            "gl_MaxSamples" if self.on("GL_OES_sample_variables") => l.samples,
            _ => i32::MIN,
        };
        if number != i32::MIN {
            self.put(&format!("({number})"));
            return Ok(E::known(Type { precision: Precision::Medium, ..Type::vector(B::Int, 1) }, vec![number as f64]));
        }
        let f = |r: u8| Type { precision: Precision::High, ..Type::vector(B::Float, r) };
        let i = |b: B| Type { precision: Precision::High, ..Type::vector(b, 1) };
        let many = |t: Type, n: i32| Type { array: Some(n.max(1) as u32), ..t };
        let samples = self.on("GL_OES_sample_variables");
        let distances = self.on("GL_ANGLE_clip_cull_distance");
        // The name that is kept, the type, and whether it can be written.
        let (name, ty, out): (&'static str, Type, bool) = match n {
            "gl_Position" if vertex => ("gl_Position", f(4), true),
            "gl_PointSize" if vertex => ("gl_PointSize", f(1), true),
            "gl_VertexID" if vertex && three => ("gl_VertexID", i(B::Int), false),
            "gl_InstanceID" if vertex && three => ("gl_InstanceID", i(B::Int), false),
            "gl_DrawID" if vertex && self.on("GL_ANGLE_multi_draw") => ("gl_DrawID", i(B::Int), false),
            "gl_FragCoord" if !vertex => ("gl_FragCoord", f(4), false),
            "gl_FrontFacing" if !vertex => ("gl_FrontFacing", Type::vector(B::Bool, 1), false),
            "gl_PointCoord" if !vertex => ("gl_PointCoord", f(2), false),
            "gl_FragColor" if !vertex && one => ("gl_FragColor", f(4), true),
            "gl_FragData" if !vertex && one => ("gl_FragData", many(f(4), if buffers { l.draw_buffers } else { 1 }), true),
            "gl_SecondaryFragColorEXT" if !vertex && one && self.on("GL_EXT_blend_func_extended") => ("gl_SecondaryFragColorEXT", f(4), true),
            "gl_SecondaryFragDataEXT" if !vertex && one && self.on("GL_EXT_blend_func_extended") => ("gl_SecondaryFragDataEXT", many(f(4), l.dual), true),
            "gl_FragDepthEXT" if !vertex && one && self.on("GL_EXT_frag_depth") => ("gl_FragDepthEXT", f(1), true),
            "gl_FragDepth" if !vertex && three => ("gl_FragDepth", f(1), true),
            "gl_ViewID_OVR" if self.on("GL_OVR_multiview2") || self.on("GL_OVR_multiview") => ("gl_ViewID_OVR", i(B::Uint), false),
            "gl_SampleID" if !vertex && samples => ("gl_SampleID", i(B::Int), false),
            "gl_SamplePosition" if !vertex && samples => ("gl_SamplePosition", f(2), false),
            "gl_NumSamples" if !vertex && samples => ("gl_NumSamples", i(B::Int), false),
            "gl_SampleMaskIn" if !vertex && samples => ("gl_SampleMaskIn", many(i(B::Int), 1), false),
            "gl_SampleMask" if !vertex && samples => ("gl_SampleMask", many(i(B::Int), 1), true),
            "gl_ClipDistance" if distances => ("gl_ClipDistance", many(f(1), if self.distances[0] > 0 { self.distances[0] as i32 } else { l.clip }), vertex),
            "gl_CullDistance" if distances => ("gl_CullDistance", many(f(1), if self.distances[1] > 0 { self.distances[1] as i32 } else { l.cull }), vertex),
            "gl_DepthRange" => {
                let fields = ["near", "far", "diff"].map(|n| (n.to_string(), f(1))).to_vec();
                ("gl_DepthRange", Type::structure(Rc::new(Struct { name: "gl_DepthRangeParameters".into(), fields })), false)
            }
            _ => return self.wrong(n, "undeclared identifier"),
        };
        if !self.s.own.contains(&name) {
            self.s.own.push(name);
        }
        self.put(if name == "gl_DrawID" { "webgl_DrawID" } else { name });
        let mut e = E::new(ty);
        e.kind = if out { Kind::Out } else if name == "gl_DepthRange" { Kind::Uniform } else { Kind::In };
        e.early = name == "gl_DepthRange";
        e.stuck = if out { None } else { Some("l-value required (can't modify a built-in input)") };
        Ok(e)
    }
    /// What stands between the brackets of a call.
    fn arguments(&mut self) -> Res<Vec<E>> {
        self.need("(")?;
        let mut l = Vec::new();
        if self.word("void") && self.ahead(1).is(")") {
            self.next();
        }
        while !self.is(")") {
            if !l.is_empty() {
                self.need(",")?;
            }
            l.push(self.expression(1)?);
        }
        self.need(")")?;
        Ok(l)
    }
    fn construct(&mut self, mut ty: Type) -> Res<E> {
        if !self.is("(") {
            return self.unexpected("(");
        }
        let line = self.line;
        let name = self.text_of(&ty);
        // The size may only be known afterwards.
        let start = self.out.len();
        let args = self.arguments()?;
        let text = self.out.split_off(start);
        let bad = |why: &str| fail(line, "constructor", why);
        if args.is_empty() {
            return bad("constructor does not have any arguments");
        }
        if args.iter().any(|a| a.ty.has_sampler() || a.ty.base == B::Void) {
            return bad("cannot convert a sampler or void");
        }
        let refs: Vec<&E> = args.iter().collect();
        let all: Option<Vec<f64>> = args.iter().map(|a| a.value.as_ref().map(|v| v.to_vec())).collect::<Option<Vec<_>>>().map(|v| v.concat());
        if let Some(n) = ty.array {
            if n == u32::MAX {
                ty.array = Some(args.len() as u32);
            } else if n as usize != args.len() {
                return bad("array constructor needs one argument per array element");
            }
            let one = Type { array: None, ..ty.clone() };
            if args.iter().any(|a| !a.ty.same(&one)) {
                return bad("cannot convert between types in an array constructor");
            }
            self.out += &format!("{name}[{}]{text}", args.len());
            let mut e = E::of(ty, &refs);
            e.value = all.map(Rc::new);
            return Ok(e);
        }
        self.out += &format!("{name}{text}");
        if let Some(p) = &ty.parts {
            if p.fields.len() != args.len() {
                return bad("Number of constructor parameters does not match the number of structure fields");
            }
            if p.fields.iter().zip(&args).any(|(f, a)| !f.1.same(&a.ty)) {
                return bad("Structure constructor arguments do not match structure fields");
            }
            let mut e = E::of(ty, &refs);
            e.value = all.map(Rc::new);
            return Ok(e);
        }
        if !matches!(ty.base, B::Float | B::Int | B::Uint | B::Bool) {
            return bad("cannot construct this type");
        }
        if args.iter().any(|a| a.ty.array.is_some() || a.ty.base == B::Struct) {
            return bad("cannot convert an array or structure");
        }
        let need = ty.count();
        let has: usize = args.iter().map(|a| a.ty.count()).sum();
        let lone = args.len() == 1;
        if ty.is_matrix() {
            if args.iter().any(|a| a.ty.is_matrix()) {
                if !lone {
                    return bad("constructing matrix from matrix can only take one argument");
                }
            } else if !(lone && has == 1) && (has < need || has - args.last().map_or(0, |a| a.ty.count()) >= need) {
                return bad(if has < need { "not enough data provided for construction" } else { "too many arguments" });
            }
        } else if !(lone && has == 1) {
            if has < need {
                return bad("not enough data provided for construction");
            }
            if has - args.last().map_or(0, |a| a.ty.count()) >= need {
                return bad("too many arguments");
            }
        }
        let value = all.map(|v| {
            let v: Vec<f64> = if ty.is_matrix() && (has == 1 || args[0].ty.is_matrix()) {
                let (c, r) = if has == 1 { (0, 0) } else { (args[0].ty.columns as usize, args[0].ty.rows as usize) };
                let at = |x: usize, y: usize| if x < c && y < r { v[x * r + y] } else if x == y { if has == 1 { v[0] } else { 1.0 } } else { 0.0 };
                (0..need).map(|i| at(i / ty.rows as usize, i % ty.rows as usize)).collect()
            } else if has == 1 {
                vec![v[0]; need]
            } else {
                v[..need].to_vec()
            };
            let to = |v: f64| match ty.base {
                B::Bool => (v != 0.0) as u8 as f64,
                B::Int => if v >= 2147483648.0 { v as u32 as i32 as f64 } else { v.trunc() },
                B::Uint => if v < 0.0 { v as i32 as u32 as f64 } else { v.trunc() },
                _ => v as f32 as f64,
            };
            Rc::new(v.into_iter().map(to).collect())
        });
        let mut e = E::of(ty, &refs);
        e.value = value;
        Ok(e)
    }
    fn call(&mut self) -> Res<E> {
        let n = self.next();
        let (name, line) = (n.t.clone(), n.line);
        if !self.builtin.contains_key(&*name) {
            self.allowed(&name)?;
        }
        if let Some(Sym::Var(_)) = self.find(&name) {
            return self.wrong(&name, "function name expected");
        }
        let start = self.out.len();
        let args = self.arguments()?;
        let text = self.out.split_off(start);
        let given = || args.iter().map(|a| a.ty.name()).collect::<Vec<_>>().join(", ");
        if let Some(all) = self.functions.get(&name) {
            let fits = |f: &Fun| f.takes.len() == args.len() && f.takes.iter().zip(&args).all(|(t, a)| t.0.same(&a.ty));
            if let Some(i) = all.iter().position(fits) {
                let f = &all[i];
                for (t, a) in f.takes.iter().zip(&args) {
                    if let (true, Some(why)) = (t.1 > 0, a.stuck) {
                        return fail(line, &name, &format!("Constant value cannot be passed for 'out' or 'inout' parameters: {why}"));
                    }
                }
                let ty = f.gives.clone();
                self.out += &format!("_u{name}{text}");
                if let Some(c) = &self.current {
                    self.calls.push((c.clone(), (name, i), line));
                } else {
                    self.calls.push((("main".into(), 0), (name, i), line));
                }
                return Ok(E::new(ty));
            }
        }
        let Some(all) = self.builtin.get(&*name) else { return fail(line, &format!("{name}({})", given()), "no matching overloaded function found") };
        let Some(f) = all.iter().find(|f| f.takes.len() == args.len() && f.takes.iter().zip(&args).all(|(t, a)| t.0.same(&a.ty))) else {
            return fail(line, &format!("{name}({})", given()), "no matching overloaded function found");
        };
        if let Some(x) = f.needs {
            if !self.on(x) {
                return fail(line, &name, &format!("extension is disabled: {x}"));
            }
        }
        for (t, a) in f.takes.iter().zip(&args) {
            if let (true, Some(why)) = (t.1, a.stuck) {
                return fail(line, &name, why);
            }
        }
        if name.contains("Offset") && name.starts_with("te") {
            // Offsets are known, and near.
            let at = if name.starts_with("textureGrad") || name.starts_with("textureProjGrad") { 4 } else if name.contains("Lod") || name.starts_with("texelFetch") { 3 } else { 2 };
            let e = &args[at];
            if !e.constant {
                return fail(line, &name, "Texture offset must be a constant expression");
            }
            if let Some(v) = &e.value {
                if v.iter().any(|v| *v < self.o.limits.least_offset as f64 || *v > self.o.limits.most_offset as f64) {
                    return fail(line, &name, "Texture offset value out of valid range");
                }
            }
        }
        if name.starts_with("interpolateAt") && args[0].kind != Kind::In {
            return fail(line, &name, "first argument must be an interpolant");
        }
        let refs: Vec<&E> = args.iter().collect();
        let mut e = E::of(f.gives.clone(), &refs);
        if name.starts_with("te") || name.starts_with("dF") || &*name == "fwidth" {
            (e.constant, e.index, e.early) = (false, false, false);
        }
        if e.constant {
            let l: Option<Vec<Vec<f64>>> = args.iter().map(|a| a.value.as_ref().map(|v| v.to_vec())).collect();
            e.value = l.and_then(|l| fold(&name, &l)).map(Rc::new);
        }
        self.out += &format!("{name}{text}");
        Ok(e)
    }

    // ---- the end ----
    fn finish(mut self) -> Res<Shader> {
        if !self.functions.get("main").is_some_and(|f| f[0].done) {
            return fail(self.line, "main", "function not defined: missing main()");
        }
        self.recursion()?;
        let own = |n: &str| self.s.own.iter().any(|o| *o == n);
        if own("gl_FragColor") && own("gl_FragData") || own("gl_SecondaryFragColorEXT") && own("gl_SecondaryFragDataEXT") || own("gl_FragColor") && own("gl_SecondaryFragDataEXT") || own("gl_FragData") && own("gl_SecondaryFragColorEXT") {
            return fail(self.line, "gl_FragData", "cannot use both gl_FragData and gl_FragColor");
        }
        self.colours()?;
        let mut head = String::from(if self.three { "#version 300 es\n" } else { "#version 100\n" });
        const THEIRS: [(&str, &str); 9] = [
            ("GL_EXT_draw_buffers", "GL_NV_draw_buffers"), ("GL_ANGLE_clip_cull_distance", "GL_EXT_clip_cull_distance"), ("GL_ANGLE_multi_draw", ""),
            ("GL_OES_standard_derivatives", "GL_OES_standard_derivatives"), ("GL_EXT_frag_depth", "GL_EXT_frag_depth"), ("GL_EXT_shader_texture_lod", "GL_EXT_shader_texture_lod"),
            ("GL_OVR_multiview", "GL_OVR_multiview"), ("GL_OVR_multiview2", "GL_OVR_multiview2"), ("", ""),
        ];
        for x in &self.on {
            let name = THEIRS.iter().find(|t| t.0 == x).map_or(&**x, |t| t.1);
            if !name.is_empty() {
                head += &format!("#extension {name} : enable\n");
            }
        }
        if self.invariant_all && self.o.vertex {
            head += "#pragma STDGL invariant(all)\n";
        }
        head += "precision highp float; precision highp int;\n";
        for (n, new) in SAMPLERS {
            if self.three || !new {
                head += &format!("precision highp {n}; ");
            }
        }
        head += "\n";
        if let Some(v) = self.s.views {
            head += &format!("layout(num_views = {v}) in;\n");
        }
        for (i, n) in ["gl_ClipDistance", "gl_CullDistance"].iter().enumerate() {
            if self.distances[i] > 0 {
                head += &format!("{} highp float {n}[{}];\n", if self.o.vertex { "out" } else { "in" }, self.distances[i]);
            }
        }
        if self.s.own.contains(&"gl_DrawID") {
            head += "uniform highp int webgl_DrawID;\n";
        }
        if self.three && self.o.vertex {
            // Transform feedback may record what is never written.
            let outs: Vec<_> = self.s.outer.iter().filter(|o| o.storage == Storage::Out).map(|o| (o.name.clone(), o.ty.clone())).collect();
            for (n, ty) in outs {
                let zero = self.zero_later(&format!("_u{n}"), &ty);
                self.early.insert_str(0, &zero);
            }
        }
        let body = if self.out.contains("__") { without_doubles(&self.out) } else { self.out };
        self.early = if self.early.contains("__") { without_doubles(&self.early) } else { self.early };
        self.s.text = format!("{head}{}\nvoid main() {{ {}_umain(); }}\n", body, self.early);
        if std::env::var_os("RUSTIUM_GLSL").is_some() {
            eprintln!("{}", self.s.text);
        }
        Ok(self.s)
    }
    fn recursion(&self) -> Res<()> {
        type F = (Rc<str>, usize);
        for (_, to, line) in &self.calls {
            if !self.functions[&to.0][to.1].done {
                return fail(*line, &to.0, "Undefined function");
            }
        }
        let mut next: HashMap<&F, Vec<&F>> = HashMap::new();
        self.calls.iter().for_each(|(a, b, _)| next.entry(a).or_default().push(b));
        let mut fine: HashSet<&F> = HashSet::new();
        for start in next.keys() {
            // Depth first, with what is on the way.
            let mut way: Vec<(&F, usize)> = vec![(start, 0)];
            while let Some((f, i)) = way.last().copied() {
                let to = next.get(f).and_then(|l| l.get(i)).copied();
                let Some(to) = to.filter(|_| !fine.contains(f)) else {
                    fine.insert(f);
                    way.pop();
                    continue;
                };
                way.last_mut().expect("there is one").1 += 1;
                if way.iter().any(|w| w.0 == to) {
                    return fail(self.functions[&to.0][to.1].line, &to.0, "Recursive function call");
                }
                if way.len() > DEEP as usize {
                    return fail(self.functions[&to.0][to.1].line, &to.0, "Call stack is too deep");
                }
                way.push((to, 0));
            }
        }
        Ok(())
    }
    fn colours(&mut self) -> Res<()> {
        if self.o.vertex {
            return Ok(());
        }
        let max = self.o.limits.draw_buffers.max(1) as u32;
        if !self.three {
            let all = if self.on("GL_EXT_draw_buffers") { max } else { 1 };
            if self.s.own.iter().any(|o| matches!(*o, "gl_FragColor" | "gl_FragData")) {
                self.s.colours = (0..all).map(|i| (i, B::Float)).collect();
            }
            self.s.second = self.s.own.iter().any(|o| matches!(*o, "gl_SecondaryFragColorEXT" | "gl_SecondaryFragDataEXT"));
            return Ok(());
        }
        let mut taken: HashSet<(u32, u32)> = HashSet::new();
        for (n, ty, at, index) in &self.colours {
            if at.is_none() && self.colours.len() > 1 {
                return fail(self.line, n, "must explicitly specify all locations when using multiple fragment outputs");
            }
            let from = at.unwrap_or(0);
            let max = if *index > 0 { self.o.limits.dual.max(1) as u32 } else { max };
            for i in 0..ty.array.unwrap_or(1) {
                if from.saturating_add(i) >= max {
                    return fail(self.line, n, "output location must be < MAX_DRAW_BUFFERS");
                }
                if at.is_some() && !taken.insert((from + i, *index)) {
                    return fail(self.line, n, "conflicting output locations");
                }
                self.s.second |= *index > 0;
                if *index == 0 {
                    self.s.colours.push((from + i, ty.base));
                }
            }
        }
        Ok(())
    }
}

/// Drivers may not take names with two underscores in a row.
fn without_doubles(text: &str) -> String {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(word) {
        let end = rest[i..].find(|c| !word(c)).map_or(rest.len(), |n| i + n);
        out.push_str(&rest[..i]);
        out.push_str(&super::plain_name(&rest[i..end]));
        rest = &rest[end..];
    }
    out + rest
}

/// How many numbers a whole value has.
fn count_numbers(ty: &Type, n: &mut usize) {
    let mut one = 0;
    match &ty.parts {
        Some(p) => p.fields.iter().for_each(|f| count_numbers(&f.1, &mut one)),
        None => one = ty.count(),
    }
    *n += one * ty.array.unwrap_or(1) as usize;
}
