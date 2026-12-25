//! Checks shaders by the rules of GLSL ES 1.00 and 3.00 and those that WebGL
//! adds, and writes them anew for the driver, so that no text of a page gets
//! there as it is.

mod builtin;
mod check;
mod link;
mod pre;
mod types;

pub use link::link;
pub use types::{Precision, Type, B};

/// Where something went wrong, what it was about, and why.
pub type Wrong = (u32, String, String);
pub type Res<T> = Result<T, Wrong>;
pub(crate) fn fail<T>(line: u32, what: &str, why: &str) -> Res<T> {
    Err((line, what.into(), why.into()))
}

/// The limits that shaders can see and have to keep to.
#[derive(Clone, Copy, Default, Debug)]
pub struct Limits {
    pub attributes: i32,
    pub vertex_uniforms: i32,
    pub varyings: i32,
    pub vertex_textures: i32,
    pub textures: i32,
    pub all_textures: i32,
    pub fragment_uniforms: i32,
    pub draw_buffers: i32,
    pub vertex_outputs: i32,
    pub fragment_inputs: i32,
    pub least_offset: i32,
    pub most_offset: i32,
    pub clip: i32,
    pub cull: i32,
    pub both: i32,
    pub dual: i32,
    pub samples: i32,
    pub views: i32,
}
pub struct Options<'a> {
    pub vertex: bool,
    /// Whether the context knows version 3.00.
    pub two: bool,
    /// The extensions that shaders of a version may switch on.
    pub extensions: &'a dyn Fn(bool) -> Vec<&'static str>,
    /// Whether an extension may be named in a shader of a version.
    pub allows: &'a dyn Fn(&str, bool) -> bool,
    pub limits: Limits,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Storage {
    /// An attribute, or what comes from the other shader.
    In,
    /// What goes to the other shader, or a colour.
    Out,
    Uniform,
}
/// Something that others can see.
#[derive(Clone, Debug)]
pub struct Outer {
    pub name: String,
    pub ty: Type,
    pub storage: Storage,
    pub used: bool,
    pub invariant: bool,
    pub flat: bool,
    pub centroid: bool,
    pub location: Option<u32>,
}
#[derive(Clone, Debug)]
pub struct Block {
    pub name: String,
    pub instance: Option<String>,
    pub array: Option<u32>,
    /// With whether the rows of matrices come first.
    pub fields: Vec<(String, Type, bool)>,
    pub layout: u8,
    pub used: bool,
}
/// A shader that is right as far as one can tell.
#[derive(Debug, Default)]
pub struct Shader {
    pub vertex: bool,
    pub three: bool,
    /// What the driver gets.
    pub text: String,
    pub outer: Vec<Outer>,
    pub blocks: Vec<Block>,
    /// The variables of the language that are used, and those that are invariant.
    pub own: Vec<&'static str>,
    pub invariant: Vec<String>,
    /// The places of the colours that come out, with their kinds of number.
    pub colours: Vec<(u32, B)>,
    /// Whether there are second colours to blend with.
    pub second: bool,
    pub views: Option<u32>,
}

/// Checks a shader. The error is a log.
pub fn translate(source: &str, o: &Options) -> Result<Shader, String> {
    let run = || check::check(pre::preprocess(source, o)?, o);
    run().map_err(|(line, what, why)| format!("ERROR: 0:{line}: '{what}' : {why}\n"))
}

/// Names of pages with two underscores in a row are written another way.
fn plain_name(name: &str) -> std::borrow::Cow<'_, str> {
    match name.strip_prefix("_u") {
        Some(n) if name.contains("__") => format!("_v{}", n.replace('_', "_0")).into(),
        _ => name.into(),
    }
}
/// The name that the driver has for something of a page's shader.
pub fn inner_name(name: &str) -> String {
    let one = |p: &str| if p.starts_with("gl_") || p.starts_with(|c: char| !(c.is_ascii_alphabetic() || c == '_')) { p.to_string() } else { plain_name(&format!("_u{p}")).into_owned() };
    name.split('.').map(one).collect::<Vec<_>>().join(".")
}
/// The other way round.
pub fn outer_name(name: &str) -> String {
    name.split('.').map(|p| p.strip_prefix("_v").map_or_else(|| p.strip_prefix("_u").unwrap_or(p).to_string(), |p| p.replace("_0", "_"))).collect::<Vec<_>>().join(".")
}

#[cfg(test)]
mod tests;
