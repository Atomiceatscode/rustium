//! Shaders, programs and their uniforms.

use super::*;

/// What is known about a program since it was linked.
#[derive(Default)]
pub(super) struct Linked {
    pub fine: bool,
    /// The place of each attribute, how many it takes, and whether it is made
    /// of floats (0), whole numbers (1) or those without a sign (2).
    pub attributes: Vec<(u32, u32, u8)>,
    /// Names without `[0]`, sizes and types.
    uniforms: Vec<(String, i32, u32)>,
    /// The types of samplers, and which units they read.
    pub samplers: RefCell<Vec<(u32, Vec<i32>)>>,
    sampler_at: Vec<(i32, usize, usize)>,
    /// The bindings and sizes of its blocks of uniforms.
    pub blocks: RefCell<Vec<(u32, u32)>>,
    /// The colours that come out, with their kinds of number.
    pub colours: Vec<(u32, B)>,
    /// Whether there are second colours to blend with.
    pub second: bool,
    /// Whether what transform feedback records goes to one buffer, and the
    /// bytes that each of its variables takes.
    pub recorded: (bool, Vec<u64>),
    /// Where the number of the drawing in a list goes, or -1.
    draw_id: i32,
}

/// Columns, rows and kind of number of a type: 0 for floats, 1 and 2 for
/// whole numbers, 3 for booleans, 4 for samplers.
fn shape(kind: u32) -> (usize, usize, u8) {
    match kind {
        0x1406 => (1, 1, 0),
        0x8B50..=0x8B52 => (1, (kind - 0x8B4E) as usize, 0),
        0x1404 => (1, 1, 1),
        0x8B53..=0x8B55 => (1, (kind - 0x8B51) as usize, 1),
        0x1405 => (1, 1, 2),
        0x8DC6..=0x8DC8 => (1, (kind - 0x8DC4) as usize, 2),
        0x8B56 => (1, 1, 3),
        0x8B57..=0x8B59 => (1, (kind - 0x8B55) as usize, 3),
        0x8B5A..=0x8B5C => ((kind - 0x8B58) as usize, (kind - 0x8B58) as usize, 0),
        0x8B65 => (2, 3, 0),
        0x8B66 => (2, 4, 0),
        0x8B67 => (3, 2, 0),
        0x8B68 => (3, 4, 0),
        0x8B69 => (4, 2, 0),
        0x8B6A => (4, 3, 0),
        _ => (1, 1, 4),
    }
}

/// The kind of numbers that the current value of an attribute has.
pub(super) fn attribute_sort(g: &Gl, i: u32) -> u8 {
    attribute_sort_of(&g.st.borrow(), i)
}
pub(super) fn attribute_sort_of(s: &State, i: u32) -> u8 {
    s.plain_array.part(0x1_0000 + i).map_or(0, |h| h.1.target.get() as u8)
}
fn set_attribute_sort(g: &Gl, i: u32, sort: u8) {
    // Kept with the plain vertex array, though it is the same for all.
    let o = new_obj(0, Thing::Buffer, 0, &g.gone);
    o.target.set(sort as u32);
    g.st.borrow().plain_array.set_part(0x1_0000 + i, Some((Value::Null, o)));
}

pub(super) fn set_draw_id(g: &Gl, i: i32) {
    let at = g.st.borrow().program.as_ref().map_or(-1, |p| p.1.linked().draw_id);
    if at >= 0 {
        g.g().Uniform1i(at, i);
    }
}

// ---- shaders -------------------------------------------------------------

/// The extensions of shaders, and those of WebGL that allow them.
const SHADER_EXTENSIONS: &[(&str, &str)] = &[
    ("GL_OES_standard_derivatives", "OES_standard_derivatives"),
    ("GL_EXT_frag_depth", "EXT_frag_depth"),
    ("GL_EXT_shader_texture_lod", "EXT_shader_texture_lod"),
    ("GL_EXT_draw_buffers", "WEBGL_draw_buffers"),
    ("GL_EXT_blend_func_extended", "WEBGL_blend_func_extended"),
    ("GL_ANGLE_multi_draw", "WEBGL_multi_draw"),
    ("GL_ANGLE_clip_cull_distance", "WEBGL_clip_cull_distance"),
    ("GL_OES_sample_variables", "OES_sample_variables"),
    ("GL_OES_shader_multisample_interpolation", "OES_shader_multisample_interpolation"),
    ("GL_EXT_conservative_depth", "EXT_conservative_depth"),
    ("GL_OVR_multiview2", "OVR_multiview2"),
];

/// The limits of the driver that shaders can see.
pub(super) fn limits(c: &Context, two: bool) -> glsl::Limits {
    let one = |what: u32| c.get_i(what)[0];
    let when = |x: &str, what: u32| if two && c.has(x) { one(what) } else { 0 };
    glsl::Limits {
        attributes: one(0x8869),
        vertex_uniforms: one(0x8DFB),
        varyings: one(0x8DFC),
        vertex_textures: one(0x8B4C),
        textures: one(0x8872),
        all_textures: one(0x8B4D),
        fragment_uniforms: one(0x8DFD),
        draw_buffers: one(0x8824),
        vertex_outputs: one(0x9122) / 4,
        fragment_inputs: one(0x9125) / 4,
        least_offset: one(0x8904),
        most_offset: one(0x8905),
        clip: when("EXT_clip_cull_distance", 0x0D32),
        cull: when("EXT_clip_cull_distance", 0x82F9),
        both: when("EXT_clip_cull_distance", 0x82FA),
        dual: if c.has("EXT_blend_func_extended") { one(0x88FC) } else { 0 },
        samples: one(0x8D57),
        views: when("GL_OVR_multiview2", 0x9631).max(when("OVR_multiview2", 0x9631)),
    }
}
/// Which extensions a version of the language can have at all.
fn in_version(name: &str, three: bool) -> bool {
    match name {
        "GL_OES_standard_derivatives" | "GL_EXT_frag_depth" | "GL_EXT_shader_texture_lod" | "GL_EXT_draw_buffers" => !three,
        "GL_EXT_blend_func_extended" | "GL_ANGLE_multi_draw" => true,
        _ => three,
    }
}

fn compile(g: &Gl, o: &Obj) {
    let on = |three: bool| -> Vec<&'static str> { SHADER_EXTENSIONS.iter().filter(|e| in_version(e.0, three) && g.on(e.1)).map(|e| e.0).collect() };
    let options = glsl::Options {
        vertex: o.target.get() == 0x8B31,
        two: g.two,
        extensions: &on,
        allows: &|name, three| on(three).contains(&name),
        limits: g.shader_limits,
    };
    let made = glsl::translate(&o.text.borrow(), &options);
    *o.log.borrow_mut() = made.as_ref().err().cloned();
    if let Ok(s) = &made {
        let c = g.g();
        c.shader_source(o.id(), &s.text);
        c.CompileShader(o.id());
    }
    *o.shader.borrow_mut() = made.ok().map(Rc::new);
}

// ---- programs ------------------------------------------------------------

fn link(g: &Gl, p: &Rc<Obj>) {
    let c = g.g();
    let shader = |kind: u32| p.part(kind).and_then(|h| h.1.shader.borrow().clone());
    let made = match (shader(0x8B31), shader(0x8B30)) {
        (Some(v), Some(f)) => glsl::link(&v, &f, &g.shader_limits, &p.places.borrow()).map(|_| (f.colours.clone(), f.second)),
        _ => Err("Both shaders have to be attached and compiled.".into()),
    };
    *p.linking.borrow_mut() = None;
    *p.log.borrow_mut() = made.as_ref().err().cloned();
    let (colours, second) = made.unwrap_or_default();
    *p.linked.borrow_mut() = Rc::new(Linked { colours, second, draw_id: -1, ..Linked::default() });
    if p.log.borrow().is_some() {
        return;
    }
    c.LinkProgram(p.id());
    *p.linking.borrow_mut() = Some((c, g.two));
}
/// Asks the driver about a program, which waits until it is linked.
pub(super) fn linked(c: &Context, two: bool, id: u32) -> Linked {
    let mut l = Linked { fine: c.program(id, 0x8B82) != 0, draw_id: -1, ..Linked::default() };
    if l.fine {
        for i in 0..c.program(id, 0x8B89).max(0) as u32 {
            let (name, size, kind) = c.active(0, id, i);
            let at = c.attribute(id, &name);
            let (columns, _, sort) = shape(kind);
            if at >= 0 {
                l.attributes.push((at as u32, columns as u32 * size.max(1) as u32, sort));
            }
        }
        let mut samplers = Vec::new();
        for i in 0..c.program(id, 0x8B86).max(0) as u32 {
            let (name, size, kind) = c.active(1, id, i);
            let base = name.strip_suffix("[0]").unwrap_or(&name).to_string();
            if base == "webgl_DrawID" {
                l.draw_id = c.uniform(id, &base);
            }
            if shape(kind).2 == 4 {
                for k in 0..size.max(1) {
                    let at = c.uniform(id, &if name.ends_with("[0]") { format!("{base}[{k}]") } else { name.clone() });
                    if at >= 0 {
                        l.sampler_at.push((at, samplers.len(), k as usize));
                    }
                }
                samplers.push((kind, vec![0; size.max(1) as usize]));
            }
            l.uniforms.push((outer_name(&base), size, kind));
        }
        l.samplers = RefCell::new(samplers);
        if two {
            let count = c.program(id, 0x8C83).max(0) as u32;
            let bytes = |i: u32| {
                let (_, size, kind) = c.active(2, id, i);
                let (columns, rows, _) = shape(kind);
                (columns * rows * 4) as u64 * size.max(1) as u64
            };
            l.recorded = (c.program(id, 0x8C7F) == 0x8C8C, (0..count).map(bytes).collect());
            let n = c.program(id, 0x8A36).max(0) as u32;
            l.blocks = RefCell::new((0..n).map(|i| (c.block_info(id, i, 0x8A3F) as u32, c.block_info(id, i, 0x8A40) as u32)).collect());
        }
    }
    l
}

/// Names that WebGL keeps for itself.
fn reserved(name: &str) -> bool {
    name.starts_with("webgl_") || name.starts_with("_webgl_") || name.starts_with("gl_")
}
fn name_arg(vm: &mut Vm, g: &Gl, a: &[Value], i: usize) -> R<String> {
    let t = text(vm, a, i)?;
    check(t.len() <= if g.two { 1024 } else { 256 }, BAD_VALUE)?;
    check(t.chars().all(|c| (c.is_ascii_graphic() || matches!(c, ' ' | '\t'..='\r')) && !matches!(c, '"' | '$' | '`' | '@' | '\\' | '\'')), BAD_VALUE)?;
    Ok(t)
}

fn uniform_location(vm: &mut Vm, g: &Gl, a: &[Value]) -> R<Value> {
    let (p, name) = (program(vm, g, a, 0)?, name_arg(vm, g, a, 1)?);
    let linked = p.linked();
    check(linked.fine, BAD_OPERATION)?;
    let far = name.rsplit_once('[').and_then(|(_, i)| i.strip_suffix(']')).is_some_and(|i| i.parse::<i32>().is_err());
    if reserved(&name) || far {
        return Ok(Value::Null);
    }
    let at = g.g().uniform(p.id(), &inner_name(&name));
    if at < 0 {
        return Ok(Value::Null);
    }
    // The last index may be left out or be any.
    let base = match name.rfind('[') {
        Some(i) if name.ends_with(']') => &name[..i],
        _ => &name,
    };
    let kind = linked.uniforms.iter().find(|u| u.0 == base || u.0 == name).map_or(FLOAT, |u| u.2);
    Ok(Value::Obj(platform_object(vm, 11, Rc::new(Location { program: p, linked, at, kind }))))
}
/// A location that values can be given to, or nothing for `null`.
fn location(vm: &mut Vm, g: &Gl, a: &[Value]) -> R<Option<Rc<Location>>> {
    let v = arg(a, 0);
    if v.is_nullish() {
        return Ok(None);
    }
    let Some(l) = host_object(vm, v).and_then(|h| h.get::<Location>()) else { return Err(wrong(vm, 0, "WebGLUniformLocation")) };
    check(l.program.owner == g.age.get(), BAD_OPERATION)?;
    let s = g.st.borrow();
    let current = is(&s.program, &l.program) && Rc::ptr_eq(&l.linked, &l.program.linked());
    check(current, BAD_OPERATION)?;
    Ok(Some(l))
}
/// Checks that a value of `n` numbers of a sort goes with a uniform.
fn matching(l: &Location, n: usize, sort: u8, count: usize) -> R {
    let (c, r, s) = shape(l.kind);
    let fine = c == 1 && r == n && (s == sort || s == 3 || s == 4 && sort == 1);
    check(fine, BAD_OPERATION)?;
    many(l, count)
}
/// Only arrays take more than one value.
fn many(l: &Location, count: usize) -> R {
    if count > 1 {
        let one = l.linked.uniforms.iter().all(|u| u.1 <= 1);
        check(!one, BAD_OPERATION)?;
    }
    Ok(())
}
fn set_ints(g: &Gl, l: &Location, n: usize, v: &[i32]) -> R {
    matching(l, n, 1, v.len() / n)?;
    if shape(l.kind).2 == 4 {
        let units = g.st.borrow().units.len() as i32;
        check(v.iter().all(|v| (0..units).contains(v)), BAD_VALUE)?;
        if let Some(&(_, s, k)) = l.linked.sampler_at.iter().find(|s| s.0 == l.at) {
            let mut all = l.linked.samplers.borrow_mut();
            all[s].1.iter_mut().skip(k).zip(v).for_each(|(to, v)| *to = *v);
        }
    }
    g.g().uniform_i(l.at, n, v);
    Ok(())
}
fn uniform_f(vm: &mut Vm, g: &Gl, a: &[Value], n: usize) -> R {
    let mut v = [0.0; 4];
    for (i, v) in v[..n].iter_mut().enumerate() {
        *v = fl(vm, a, i + 1)?;
    }
    let Some(l) = location(vm, g, a)? else { return Ok(()) };
    matching(&l, n, 0, 1)?;
    g.g().uniform_f(l.at, n, &v[..n]);
    Ok(())
}
fn uniform_i(vm: &mut Vm, g: &Gl, a: &[Value], n_: usize) -> R {
    let mut v = [0; 4];
    for (i, v) in v[..n_].iter_mut().enumerate() {
        *v = n(vm, a, i + 1)?;
    }
    let Some(l) = location(vm, g, a)? else { return Ok(()) };
    set_ints(g, &l, n_, &v[..n_])
}
fn uniform_u(vm: &mut Vm, g: &Gl, a: &[Value], n: usize) -> R {
    let mut v = [0; 4];
    for (i, v) in v[..n].iter_mut().enumerate() {
        *v = e(vm, a, i + 1)?;
    }
    let Some(l) = location(vm, g, a)? else { return Ok(()) };
    matching(&l, n, 2, 1)?;
    g.g().uniform_u(l.at, n, &v[..n]);
    Ok(())
}
/// Where a list of values begins, and how many it has if that is given.
fn range(vm: &mut Vm, g: &Gl, a: &[Value], i: usize) -> R<(usize, usize)> {
    if !g.two {
        return Ok((0, 0));
    }
    let (start, count) = (long(vm, a, i)?, e(vm, a, i + 1)? as usize);
    check(start >= 0, BAD_VALUE)?;
    Ok((start as usize, count))
}
fn uniform_fv(vm: &mut Vm, g: &Gl, a: &[Value], n: usize) -> R {
    let (start, count) = range(vm, g, a, 2)?;
    let v = floats(vm, arg(a, 1), start, count)?;
    let Some(l) = location(vm, g, a)? else { return Ok(()) };
    check(!v.is_empty() && v.len() % n == 0, BAD_VALUE)?;
    matching(&l, n, 0, v.len() / n)?;
    g.g().uniform_f(l.at, n, &v);
    Ok(())
}
fn uniform_iv(vm: &mut Vm, g: &Gl, a: &[Value], n: usize) -> R {
    let (start, count) = range(vm, g, a, 2)?;
    let v = ints(vm, arg(a, 1), start, count)?;
    let Some(l) = location(vm, g, a)? else { return Ok(()) };
    check(!v.is_empty() && v.len() % n == 0, BAD_VALUE)?;
    set_ints(g, &l, n, &v)
}
fn uniform_uv(vm: &mut Vm, g: &Gl, a: &[Value], n: usize) -> R {
    let (start, count) = range(vm, g, a, 2)?;
    let v = uints(vm, arg(a, 1), start, count)?;
    let Some(l) = location(vm, g, a)? else { return Ok(()) };
    check(!v.is_empty() && v.len() % n == 0, BAD_VALUE)?;
    matching(&l, n, 2, v.len() / n)?;
    g.g().uniform_u(l.at, n, &v);
    Ok(())
}
fn uniform_matrix(vm: &mut Vm, g: &Gl, a: &[Value], c: usize, r: usize) -> R {
    let turn = b(vm, a, 1) != 0;
    let (start, count) = range(vm, g, a, 3)?;
    let v = floats(vm, arg(a, 2), start, count)?;
    let Some(l) = location(vm, g, a)? else { return Ok(()) };
    check(g.two || !turn, BAD_VALUE)?;
    check(!v.is_empty() && v.len() % (c * r) == 0, BAD_VALUE)?;
    check(shape(l.kind) == (c, r, 0), BAD_OPERATION)?;
    many(&l, v.len() / (c * r))?;
    g.g().uniform_matrix(l.at, c, r, turn, &v);
    Ok(())
}
fn get_uniform(vm: &mut Vm, g: &Gl, a: &[Value]) -> R<Value> {
    let p = program(vm, g, a, 0)?;
    let v = arg(a, 1);
    let Some(l) = host_object(vm, v).and_then(|h| h.get::<Location>()) else { return Err(wrong(vm, 1, "WebGLUniformLocation")) };
    check(Rc::ptr_eq(&l.program, &p) && Rc::ptr_eq(&l.linked, &p.linked()), BAD_OPERATION)?;
    let (c, r, sort) = shape(l.kind);
    let (n, d) = (c * r, g.g());
    Ok(match sort {
        0 => {
            let v = d.get_uniform_f(p.id(), l.at);
            if n == 1 { Value::Num(v[0] as f64) } else { float_array(vm, &v[..n]) }
        }
        1 => {
            let v = d.get_uniform_i(p.id(), l.at);
            if n == 1 { v[0].out() } else { int_array(vm, &v[..n]) }
        }
        2 => {
            let v = d.get_uniform_u(p.id(), l.at);
            if n == 1 { v[0].out() } else { uint_array(vm, &v[..n]) }
        }
        3 => {
            let v = d.get_uniform_i(p.id(), l.at);
            if n == 1 { Value::Bool(v[0] != 0) } else { list(vm, v[..n].iter().map(|v| Value::Bool(*v != 0)).collect()) }
        }
        _ => d.get_uniform_i(p.id(), l.at)[0].out(),
    })
}
fn active(vm: &mut Vm, g: &Gl, a: &[Value], kind: u8) -> R<Value> {
    let (p, i) = (program(vm, g, a, 0)?, e(vm, a, 1)?);
    let c = g.g();
    let count = c.program(p.id(), [0x8B89, 0x8B86, 0x8C83][kind as usize]);
    check(i < count.max(0) as u32 && p.linked().fine, BAD_VALUE)?;
    let (name, size, ty) = c.active(kind, p.id(), i);
    let name = vm.new_str(outer_name(&name));
    vm.keep(name);
    Ok(list(vm, vec![name, size.out(), ty.out()]))
}

fn attribute_values(vm: &mut Vm, g: &Gl, i: u32, v: [f32; 4]) -> R {
    let _ = vm;
    check((i as i32) < g.limits[3] && i as i32 >= 0, BAD_VALUE)?;
    g.g().VertexAttrib4f(i, v[0], v[1], v[2], v[3]);
    set_attribute_sort(g, i, 0);
    Ok(())
}
fn attribute_f(vm: &mut Vm, g: &Gl, a: &[Value], n: usize) -> R {
    let i = e(vm, a, 0)?;
    let mut v = [0.0, 0.0, 0.0, 1.0];
    for (k, v) in v[..n].iter_mut().enumerate() {
        *v = fl(vm, a, k + 1)?;
    }
    attribute_values(vm, g, i, v)
}
fn attribute_fv(vm: &mut Vm, g: &Gl, a: &[Value], n: usize) -> R {
    let (i, l) = (e(vm, a, 0)?, floats(vm, arg(a, 1), 0, 0)?);
    check(l.len() >= n, BAD_VALUE)?;
    let mut v = [0.0, 0.0, 0.0, 1.0];
    v[..n].copy_from_slice(&l[..n]);
    attribute_values(vm, g, i, v)
}
fn attribute_whole(g: &Gl, i: u32, v: [i32; 4], signed: bool) -> R {
    check((i as i32) < g.limits[3] && i as i32 >= 0, BAD_VALUE)?;
    if signed {
        g.g().VertexAttribI4i(i, v[0], v[1], v[2], v[3]);
    } else {
        g.g().VertexAttribI4ui(i, v[0] as u32, v[1] as u32, v[2] as u32, v[3] as u32);
    }
    set_attribute_sort(g, i, if signed { 1 } else { 2 });
    Ok(())
}

pub(super) const ONE: &[M] = &[
    f!("shaderSource", 2, |vm, g, a| {
        let ((_, s), t) = (given(vm, g, a, 0, Thing::Shader)?, text(vm, a, 1)?);
        *s.text.borrow_mut() = t;
        Ok(())
    }),
    f!("getShaderSource", 1, Value::Null, |vm, g, a| {
        let (_, s) = given(vm, g, a, 0, Thing::Shader)?;
        let t = s.text.borrow().clone();
        Ok(vm.new_str(t))
    }),
    f!("compileShader", 1, |vm, g, a| {
        let (_, s) = given(vm, g, a, 0, Thing::Shader)?;
        compile(g, &s);
        Ok(())
    }),
    f!("getShaderParameter", 2, Value::Null, |vm, g, a| {
        let ((_, s), what) = (given(vm, g, a, 0, Thing::Shader)?, e(vm, a, 1)?);
        if what == 0x91B1 {
            check(g.on("KHR_parallel_shader_compile"), BAD_ENUM)?;
            let c = g.g();
            return Ok(Value::Bool(!c.has("KHR_parallel_shader_compile") || c.shader(s.id(), what) != 0));
        }
        let v = if what == 0x8B81 && s.shader.borrow().is_none() { 0 } else { g.g().shader(s.id(), what) };
        Ok(match what {
            0x8B80 => Value::Bool(s.marked.get()),
            0x8B81 => Value::Bool(v != 0),
            0x8B4F => s.target.get().out(),
            _ => {
                g.g().GetError();
                return Err(BAD_ENUM);
            },
        })
    }),
    f!("getShaderInfoLog", 1, Value::Null, |vm, g, a| {
        let (_, s) = given(vm, g, a, 0, Thing::Shader)?;
        let t = s.log.borrow().clone().unwrap_or_else(|| if s.shader.borrow().is_some() { g.g().shader_log(s.id()) } else { String::new() });
        Ok(vm.new_str(t))
    }),
    f!("getTranslatedShaderSource", 1, Value::Null, |vm, g, a| {
        let (_, s) = given(vm, g, a, 0, Thing::Shader)?;
        let t = s.shader.borrow().as_ref().map_or(String::new(), |s| s.text.clone());
        Ok(vm.new_str(t))
    }),
    f!("getShaderPrecisionFormat", 2, Value::Null, |vm, g, a| {
        let (kind, precision) = (e(vm, a, 0)?, e(vm, a, 1)?);
        check(matches!(kind, 0x8B30 | 0x8B31) && (0x8DF0..=0x8DF5).contains(&precision), BAD_ENUM)?;
        // All shaders use the best that there is.
        let v = g.g().precision(kind, if precision < 0x8DF3 { 0x8DF2 } else { 0x8DF5 });
        Ok(list(vm, v.iter().map(|v| v.out()).collect()))
    }),
    f!("attachShader", 2, |vm, g, a| {
        let (p, (v, s)) = (program(vm, g, a, 0)?, given(vm, g, a, 1, Thing::Shader)?);
        check(p.part(s.target.get()).is_none(), BAD_OPERATION)?;
        p.set_part(s.target.get(), Some((v, s.clone())));
        s.users.set(s.users.get() + 1);
        g.g().AttachShader(p.id(), s.id());
        Ok(())
    }),
    f!("detachShader", 2, |vm, g, a| {
        let (p, (_, s)) = (program(vm, g, a, 0)?, given(vm, g, a, 1, Thing::Shader)?);
        check(is(&p.part(s.target.get()), &s), BAD_OPERATION)?;
        g.g().DetachShader(p.id(), s.id());
        p.set_part(s.target.get(), None);
        let_go(&s);
        Ok(())
    }),
    f!("getAttachedShaders", 1, Value::Null, |vm, g, a| {
        let p = program(vm, g, a, 0)?;
        let l = p.parts.borrow().iter().map(|p| p.1 .0).collect();
        Ok(list(vm, l))
    }),
    f!("linkProgram", 1, |vm, g, a| {
        let p = program(vm, g, a, 0)?;
        {
            let s = g.st.borrow();
            check(!s.recorders.iter().any(|r| is(&r.feedback.borrow().program, &p)), BAD_OPERATION)?;
        }
        link(g, &p);
        Ok(())
    }),
    f!("validateProgram", 1, |vm, g, a| {
        let p = program(vm, g, a, 0)?;
        g.g().ValidateProgram(p.id());
        Ok(())
    }),
    f!("useProgram", 1, |vm, g, a| {
        let h = any_obj(vm, a, 0, Thing::Program)?;
        if let Some((_, p)) = &h {
            check(p.owner == g.age.get(), BAD_OPERATION)?;
            check(p.alive(), BAD_VALUE)?;
            check(p.linked().fine, BAD_OPERATION)?;
        }
        check(g.st.borrow().recording() != (true, false), BAD_OPERATION)?;
        g.g().UseProgram(id_of(&h));
        if let Some((_, p)) = &h {
            p.users.set(p.users.get() + 1);
        }
        let old = std::mem::replace(&mut g.st.borrow_mut().program, h);
        if let Some((_, p)) = old {
            let_go(&p);
            if !p.alive() {
                p.parts.borrow_mut().drain(..).for_each(|s| let_go(&s.1 .1));
            }
        }
        Ok(())
    }),
    f!("getProgramParameter", 2, Value::Null, |vm, g, a| {
        let (p, what) = (program(vm, g, a, 0)?, e(vm, a, 1)?);
        if what == 0x91B1 {
            check(g.on("KHR_parallel_shader_compile"), BAD_ENUM)?;
            let c = g.g();
            return Ok(Value::Bool(p.linking.borrow().is_none() || !c.has("KHR_parallel_shader_compile") || c.program(p.id(), what) != 0));
        }
        let fine = p.linked().fine;
        let v = if fine || what == 0x8B83 { g.g().program(p.id(), what) } else { 0 };
        Ok(match what {
            0x8B80 => Value::Bool(p.marked.get()),
            0x8B82 => Value::Bool(fine),
            0x8B83 => Value::Bool(v != 0),
            0x8B85 => (p.parts.borrow().len() as u32).out(),
            0x8B89 => v.out(),
            0x8B86 => (v - (p.linked().draw_id >= 0) as i32).out(),
            0x8C7F | 0x8C83 | 0x8A36 if g.two => v.out(),
            _ => {
                g.g().GetError();
                return Err(BAD_ENUM);
            },
        })
    }),
    f!("getProgramInfoLog", 1, Value::Null, |vm, g, a| {
        let p = program(vm, g, a, 0)?;
        p.linked();
        let t = p.log.borrow().clone().unwrap_or_else(|| g.g().program_log(p.id()));
        Ok(vm.new_str(t))
    }),
    f!("bindAttribLocation", 3, |vm, g, a| {
        let (p, i, name) = (program(vm, g, a, 0)?, e(vm, a, 1)?, name_arg(vm, g, a, 2)?);
        check(!reserved(&name), BAD_OPERATION)?;
        check((i as i32) < g.limits[3] && i as i32 >= 0, BAD_VALUE)?;
        g.g().bind_attribute(p.id(), i, &inner_name(&name));
        let mut l = p.places.borrow_mut();
        l.retain(|x| x.0 != name);
        l.push((name, i));
        Ok(())
    }),
    f!("getAttribLocation", 2, Value::Num(-1.0), |vm, g, a| {
        let (p, name) = (program(vm, g, a, 0)?, name_arg(vm, g, a, 1)?);
        check(p.linked().fine, BAD_OPERATION)?;
        Ok(if reserved(&name) { -1 } else { g.g().attribute(p.id(), &inner_name(&name)) })
    }),
    f!("getActiveAttrib", 2, Value::Null, |vm, g, a| active(vm, g, a, 0)),
    f!("getActiveUniform", 2, Value::Null, |vm, g, a| active(vm, g, a, 1)),
    f!("getUniformLocation", 2, Value::Null, |vm, g, a| uniform_location(vm, g, a)),
    f!("getUniform", 2, Value::Null, |vm, g, a| get_uniform(vm, g, a)),
    f!("uniform1f", 2, |vm, g, a| uniform_f(vm, g, a, 1)),
    f!("uniform2f", 3, |vm, g, a| uniform_f(vm, g, a, 2)),
    f!("uniform3f", 4, |vm, g, a| uniform_f(vm, g, a, 3)),
    f!("uniform4f", 5, |vm, g, a| uniform_f(vm, g, a, 4)),
    f!("uniform1i", 2, |vm, g, a| uniform_i(vm, g, a, 1)),
    f!("uniform2i", 3, |vm, g, a| uniform_i(vm, g, a, 2)),
    f!("uniform3i", 4, |vm, g, a| uniform_i(vm, g, a, 3)),
    f!("uniform4i", 5, |vm, g, a| uniform_i(vm, g, a, 4)),
    f!("uniform1fv", 2, |vm, g, a| uniform_fv(vm, g, a, 1)),
    f!("uniform2fv", 2, |vm, g, a| uniform_fv(vm, g, a, 2)),
    f!("uniform3fv", 2, |vm, g, a| uniform_fv(vm, g, a, 3)),
    f!("uniform4fv", 2, |vm, g, a| uniform_fv(vm, g, a, 4)),
    f!("uniform1iv", 2, |vm, g, a| uniform_iv(vm, g, a, 1)),
    f!("uniform2iv", 2, |vm, g, a| uniform_iv(vm, g, a, 2)),
    f!("uniform3iv", 2, |vm, g, a| uniform_iv(vm, g, a, 3)),
    f!("uniform4iv", 2, |vm, g, a| uniform_iv(vm, g, a, 4)),
    f!("uniformMatrix2fv", 3, |vm, g, a| uniform_matrix(vm, g, a, 2, 2)),
    f!("uniformMatrix3fv", 3, |vm, g, a| uniform_matrix(vm, g, a, 3, 3)),
    f!("uniformMatrix4fv", 3, |vm, g, a| uniform_matrix(vm, g, a, 4, 4)),
    f!("vertexAttrib1f", 2, |vm, g, a| attribute_f(vm, g, a, 1)),
    f!("vertexAttrib2f", 3, |vm, g, a| attribute_f(vm, g, a, 2)),
    f!("vertexAttrib3f", 4, |vm, g, a| attribute_f(vm, g, a, 3)),
    f!("vertexAttrib4f", 5, |vm, g, a| attribute_f(vm, g, a, 4)),
    f!("vertexAttrib1fv", 2, |vm, g, a| attribute_fv(vm, g, a, 1)),
    f!("vertexAttrib2fv", 2, |vm, g, a| attribute_fv(vm, g, a, 2)),
    f!("vertexAttrib3fv", 2, |vm, g, a| attribute_fv(vm, g, a, 3)),
    f!("vertexAttrib4fv", 2, |vm, g, a| attribute_fv(vm, g, a, 4)),
];

pub(super) const TWO: &[M] = &[
    f!("getFragDataLocation", 2, Value::Num(-1.0), |vm, g, a| {
        let (p, name) = (program(vm, g, a, 0)?, name_arg(vm, g, a, 1)?);
        check(p.linked().fine, BAD_OPERATION)?;
        Ok(if reserved(&name) { -1 } else { g.g().fragment_output(p.id(), &inner_name(&name)) })
    }),
    f!("uniform1ui", 2, |vm, g, a| uniform_u(vm, g, a, 1)),
    f!("uniform2ui", 3, |vm, g, a| uniform_u(vm, g, a, 2)),
    f!("uniform3ui", 4, |vm, g, a| uniform_u(vm, g, a, 3)),
    f!("uniform4ui", 5, |vm, g, a| uniform_u(vm, g, a, 4)),
    f!("uniform1uiv", 2, |vm, g, a| uniform_uv(vm, g, a, 1)),
    f!("uniform2uiv", 2, |vm, g, a| uniform_uv(vm, g, a, 2)),
    f!("uniform3uiv", 2, |vm, g, a| uniform_uv(vm, g, a, 3)),
    f!("uniform4uiv", 2, |vm, g, a| uniform_uv(vm, g, a, 4)),
    f!("uniformMatrix2x3fv", 3, |vm, g, a| uniform_matrix(vm, g, a, 2, 3)),
    f!("uniformMatrix3x2fv", 3, |vm, g, a| uniform_matrix(vm, g, a, 3, 2)),
    f!("uniformMatrix2x4fv", 3, |vm, g, a| uniform_matrix(vm, g, a, 2, 4)),
    f!("uniformMatrix4x2fv", 3, |vm, g, a| uniform_matrix(vm, g, a, 4, 2)),
    f!("uniformMatrix3x4fv", 3, |vm, g, a| uniform_matrix(vm, g, a, 3, 4)),
    f!("uniformMatrix4x3fv", 3, |vm, g, a| uniform_matrix(vm, g, a, 4, 3)),
    f!("vertexAttribI4i", 5, |vm, g, a| {
        let (i, v) = (e(vm, a, 0)?, [n(vm, a, 1)?, n(vm, a, 2)?, n(vm, a, 3)?, n(vm, a, 4)?]);
        attribute_whole(g, i, v, true)
    }),
    f!("vertexAttribI4ui", 5, |vm, g, a| {
        let (i, v) = (e(vm, a, 0)?, [n(vm, a, 1)?, n(vm, a, 2)?, n(vm, a, 3)?, n(vm, a, 4)?]);
        attribute_whole(g, i, v, false)
    }),
    f!("vertexAttribI4iv", 2, |vm, g, a| {
        let (i, l) = (e(vm, a, 0)?, ints(vm, arg(a, 1), 0, 0)?);
        check(l.len() >= 4, BAD_VALUE)?;
        attribute_whole(g, i, [l[0], l[1], l[2], l[3]], true)
    }),
    f!("vertexAttribI4uiv", 2, |vm, g, a| {
        let (i, l) = (e(vm, a, 0)?, uints(vm, arg(a, 1), 0, 0)?);
        check(l.len() >= 4, BAD_VALUE)?;
        attribute_whole(g, i, [l[0], l[1], l[2], l[3]].map(|v| v as i32), false)
    }),
    // ---- blocks of uniforms ----
    f!("getUniformIndices", 2, Value::Null, |vm, g, a| {
        let (p, l) = (program(vm, g, a, 0)?, texts(vm, arg(a, 1))?);
        check(p.linked().fine, BAD_OPERATION)?;
        let l = g.g().uniform_indices(p.id(), &l.iter().map(|n| inner_name(n)).collect::<Vec<_>>());
        Ok(list(vm, l.into_iter().map(|v| v.out()).collect()))
    }),
    f!("getActiveUniforms", 3, Value::Null, |vm, g, a| {
        let (p, l, what) = (program(vm, g, a, 0)?, uints(vm, arg(a, 1), 0, 0)?, e(vm, a, 2)?);
        check(matches!(what, 0x8A37 | 0x8A38 | 0x8A3A..=0x8A3E), BAD_ENUM)?;
        let count = g.g().program(p.id(), 0x8B86).max(0) as u32;
        check(l.iter().all(|i| *i < count), BAD_VALUE)?;
        let l = g.g().uniforms_info(p.id(), &l, what);
        let out = l.into_iter().map(|v| if what == 0x8A3E { Value::Bool(v != 0) } else { v.out() }).collect();
        Ok(list(vm, out))
    }),
    f!("getUniformBlockIndex", 2, Value::Num(u32::MAX as f64), |vm, g, a| {
        let (p, name) = (program(vm, g, a, 0)?, name_arg(vm, g, a, 1)?);
        check(p.linked().fine, BAD_OPERATION)?;
        Ok(g.g().uniform_block(p.id(), &inner_name(&name)))
    }),
    f!("getActiveUniformBlockParameter", 3, Value::Null, |vm, g, a| {
        let (p, i, what) = (program(vm, g, a, 0)?, e(vm, a, 1)?, e(vm, a, 2)?);
        check(p.linked().fine, BAD_OPERATION)?;
        check(i < p.linked().blocks.borrow().len() as u32, BAD_VALUE)?;
        let c = g.g();
        Ok(match what {
            0x8A3F | 0x8A40 | 0x8A42 => c.block_info(p.id(), i, what).out(),
            0x8A43 => {
                let l: Vec<u32> = c.block_uniforms(p.id(), i).into_iter().map(|v| v as u32).collect();
                uint_array(vm, &l)
            }
            0x8A44 | 0x8A46 => Value::Bool(c.block_info(p.id(), i, what) != 0),
            _ => return Err(BAD_ENUM),
        })
    }),
    f!("getActiveUniformBlockName", 2, Value::Null, |vm, g, a| {
        let (p, i) = (program(vm, g, a, 0)?, e(vm, a, 1)?);
        check(p.linked().fine, BAD_OPERATION)?;
        check(i < p.linked().blocks.borrow().len() as u32, BAD_VALUE)?;
        let t = outer_name(&g.g().block_name(p.id(), i));
        Ok(vm.new_str(t))
    }),
    f!("uniformBlockBinding", 3, |vm, g, a| {
        let (p, i, to) = (program(vm, g, a, 0)?, e(vm, a, 1)?, e(vm, a, 2)?);
        let linked = p.linked();
        check(i < linked.blocks.borrow().len() as u32 && to < g.st.borrow().uniform_buffers.len() as u32, BAD_VALUE)?;
        linked.blocks.borrow_mut()[i as usize].0 = to;
        g.g().UniformBlockBinding(p.id(), i, to);
        Ok(())
    }),
    // ---- transform feedback ----
    f!("transformFeedbackVaryings", 3, |vm, g, a| {
        let (p, l, mode) = (program(vm, g, a, 0)?, texts(vm, arg(a, 1))?, e(vm, a, 2)?);
        check(matches!(mode, 0x8C8C | 0x8C8D), BAD_ENUM)?;
        if mode == 0x8C8D {
            check(l.len() as i32 <= g.g().get_i(0x8C8B)[0], BAD_VALUE)?;
        }
        g.g().varyings(p.id(), &l.iter().map(|n| inner_name(n)).collect::<Vec<_>>(), mode);
        Ok(())
    }),
    f!("getTransformFeedbackVarying", 2, Value::Null, |vm, g, a| active(vm, g, a, 2)),
    f!("bindTransformFeedback", 2, |vm, g, a| {
        let (t, h) = (e(vm, a, 0)?, obj(vm, g, a, 1, Thing::TransformFeedback)?);
        check(t == 0x8E22, BAD_ENUM)?;
        check(g.st.borrow().recording() != (true, false), BAD_OPERATION)?;
        if let Some((_, o)) = &h {
            o.target.set(t);
        }
        g.g().BindTransformFeedback(t, id_of(&h));
        g.st.borrow_mut().feedback = h;
        Ok(())
    }),
    f!("beginTransformFeedback", 1, |vm, g, a| {
        let mode = e(vm, a, 0)?;
        check(matches!(mode, 0 | 1 | 4), BAD_ENUM)?;
        let mut s = g.st.borrow_mut();
        let f = s.feedback();
        check(!f.feedback.borrow().active, BAD_OPERATION)?;
        let Some(p) = s.program.clone() else { return Err(BAD_OPERATION) };
        let linked = p.1.linked();
        let (one, bytes) = &linked.recorded;
        check(!bytes.is_empty(), BAD_OPERATION)?;
        let strides = if *one { vec![bytes.iter().sum()] } else { bytes.clone() };
        // Every variable needs a buffer of its own, which must be large enough.
        let (mut room, mut used) = (u64::MAX, Vec::new());
        for (i, stride) in strides.iter().enumerate() {
            let Some((_, b)) = f.part(i as u32) else { return Err(BAD_OPERATION) };
            check(!used.iter().any(|u| Rc::ptr_eq(u, &b)), BAD_OPERATION)?;
            let (at, size) = f.feedback.borrow().ranges.iter().find(|r| r.0 == i as u32).map_or((0, 0), |r| (r.1, r.2));
            let rest = (b.size.get() as i64 - at).max(0);
            room = room.min(if size > 0 { size.min(rest) } else { rest } as u64 / stride);
            used.push(b);
        }
        let all = f.parts.borrow();
        let twice = all.iter().any(|x| all.iter().any(|y| x.0 != y.0 && Rc::ptr_eq(&x.1 .1, &y.1 .1) && used.iter().any(|u| Rc::ptr_eq(u, &x.1 .1))));
        drop(all);
        check(!twice, BAD_OPERATION)?;
        g.g().BeginTransformFeedback(mode);
        {
            let mut r = f.feedback.borrow_mut();
            (r.active, r.paused, r.mode, r.room, r.program, r.used) = (true, false, mode, room, Some(p), strides.len());
        }
        s.recorders.push(f);
        Ok(())
    }),
    f!("endTransformFeedback", 0, |_, g, _| {
        let mut s = g.st.borrow_mut();
        let f = s.feedback();
        check(f.feedback.borrow().active, BAD_OPERATION)?;
        s.recorders.retain(|r| !Rc::ptr_eq(r, &f));
        let mut r = f.feedback.borrow_mut();
        let c = g.g();
        if r.paused {
            // Drivers can keep the program for ever if another one is used.
            c.UseProgram(id_of(&r.program));
            c.ResumeTransformFeedback();
            c.EndTransformFeedback();
            c.UseProgram(id_of(&s.program));
        } else {
            c.EndTransformFeedback();
        }
        (r.active, r.paused, r.program) = (false, false, None);
        Ok(())
    }),
    f!("pauseTransformFeedback", 0, |_, g, _| {
        let s = g.st.borrow();
        check(s.recording() == (true, false), BAD_OPERATION)?;
        s.feedback().feedback.borrow_mut().paused = true;
        g.g().PauseTransformFeedback();
        Ok(())
    }),
    f!("resumeTransformFeedback", 0, |_, g, _| {
        let s = g.st.borrow();
        check(s.recording() == (true, true), BAD_OPERATION)?;
        let f = s.feedback();
        let mut r = f.feedback.borrow_mut();
        check(r.program.as_ref().is_some_and(|p| is(&s.program, &p.1)), BAD_OPERATION)?;
        g.g().ResumeTransformFeedback();
        r.paused = false;
        Ok(())
    }),
];
