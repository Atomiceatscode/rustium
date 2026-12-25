//! Settings, what they are at the moment, queries, samplers and fences.

use super::*;

/// The extensions that a context can have: those of the driver that WebGL has
/// rules for.
pub(super) fn extensions(g: &Gl) -> Vec<&'static str> {
    // The name, the versions that have it, and what the driver must have.
    const ALL: &[(&str, u8, &str)] = &[
        ("ANGLE_instanced_arrays", 1, ""),
        ("EXT_blend_minmax", 1, ""),
        ("EXT_clip_control", 3, "EXT_clip_control"),
        ("EXT_color_buffer_float", 2, "EXT_color_buffer_float"),
        ("EXT_color_buffer_half_float", 3, "EXT_color_buffer_half_float"),
        ("EXT_conservative_depth", 2, "EXT_conservative_depth"),
        ("EXT_depth_clamp", 3, "EXT_depth_clamp"),
        ("EXT_disjoint_timer_query", 1, "EXT_disjoint_timer_query"),
        ("EXT_disjoint_timer_query_webgl2", 2, "EXT_disjoint_timer_query"),
        ("EXT_float_blend", 3, "EXT_float_blend"),
        ("EXT_frag_depth", 1, "EXT_frag_depth"),
        ("EXT_polygon_offset_clamp", 3, "EXT_polygon_offset_clamp"),
        ("EXT_render_snorm", 2, "EXT_render_snorm"),
        ("EXT_sRGB", 1, ""),
        ("EXT_shader_texture_lod", 1, "EXT_shader_texture_lod"),
        ("EXT_texture_compression_bptc", 3, "EXT_texture_compression_bptc"),
        ("EXT_texture_compression_rgtc", 3, "EXT_texture_compression_rgtc"),
        ("EXT_texture_filter_anisotropic", 3, "EXT_texture_filter_anisotropic"),
        ("EXT_texture_mirror_clamp_to_edge", 3, "EXT_texture_mirror_clamp_to_edge"),
        ("EXT_texture_norm16", 2, "EXT_texture_norm16"),
        ("KHR_parallel_shader_compile", 3, "KHR_parallel_shader_compile"),
        ("NV_shader_noperspective_interpolation", 2, "no"),
        ("OES_draw_buffers_indexed", 2, ""),
        ("OES_element_index_uint", 1, ""),
        ("OES_fbo_render_mipmap", 1, ""),
        ("OES_sample_variables", 2, "OES_sample_variables"),
        ("OES_shader_multisample_interpolation", 2, "OES_shader_multisample_interpolation"),
        ("OES_standard_derivatives", 1, "OES_standard_derivatives"),
        ("OES_texture_float", 1, "OES_texture_float"),
        ("OES_texture_float_linear", 3, "OES_texture_float_linear"),
        ("OES_texture_half_float", 1, "OES_texture_half_float"),
        ("OES_texture_half_float_linear", 1, "OES_texture_half_float_linear"),
        ("OES_vertex_array_object", 1, ""),
        ("OVR_multiview2", 2, "OVR_multiview2"),
        ("WEBGL_blend_func_extended", 3, "EXT_blend_func_extended"),
        ("WEBGL_clip_cull_distance", 2, "EXT_clip_cull_distance"),
        ("WEBGL_color_buffer_float", 1, "EXT_color_buffer_float"),
        ("WEBGL_compressed_texture_s3tc", 3, "EXT_texture_compression_s3tc"),
        ("WEBGL_compressed_texture_s3tc_srgb", 3, "NV_texture_compression_s3tc"),
        ("WEBGL_debug_renderer_info", 3, ""),
        ("WEBGL_debug_shaders", 3, ""),
        ("WEBGL_depth_texture", 1, ""),
        ("WEBGL_draw_buffers", 1, ""),
        ("WEBGL_draw_instanced_base_vertex_base_instance", 0, "EXT_base_instance"),
        ("WEBGL_lose_context", 3, ""),
        ("WEBGL_multi_draw", 3, ""),
        ("WEBGL_multi_draw_instanced_base_vertex_base_instance", 0, "EXT_base_instance"),
        ("WEBGL_polygon_mode", 3, "NV_polygon_mode"),
        ("WEBGL_provoking_vertex", 2, "no"),
        ("WEBGL_stencil_texturing", 2, ""),
    ];
    let (c, bit) = (g.g(), if g.two { 2 } else { 1 });
    ALL.iter().filter(|e| e.1 & bit != 0 && (e.2.is_empty() || c.has(e.2))).map(|e| e.0).collect()
}

fn capability(g: &Gl, cap: u32) -> R {
    let fine = match cap {
        0x0BE2 | 0x0B44 | 0x0B71 | 0x0BD0 | 0x8037 | 0x809E | 0x80A0 | 0x0C11 | 0x0B90 => true,
        0x8C89 => g.two,
        0x864F => g.on("EXT_depth_clamp"),
        0x2A02 => g.on("WEBGL_polygon_mode"),
        0x3000..=0x3007 => g.on("WEBGL_clip_cull_distance"),
        _ => false,
    };
    check(fine, BAD_ENUM)
}
fn equation(g: &Gl, mode: u32) -> R {
    check(matches!(mode, 0x8006 | 0x800A | 0x800B) || matches!(mode, 0x8007 | 0x8008) && g.two_or("EXT_blend_minmax"), BAD_ENUM)
}
fn factors(g: &Gl, s: [u32; 2], d: [u32; 2]) -> R {
    let dual = g.on("WEBGL_blend_func_extended");
    let fine = |f: u32| matches!(f, 0 | 1 | 0x0300..=0x0307 | 0x8001..=0x8004) || dual && matches!(f, 0x88F9 | 0x8589 | 0x88FA | 0x88FB);
    check(s.iter().all(|f| fine(*f) || *f == 0x0308), BAD_ENUM)?;
    check(d.iter().all(|f| fine(*f) || *f == 0x0308 && (g.two || dual)), BAD_ENUM)?;
    // Constant colour and constant alpha cannot be told apart everywhere.
    let (color, alpha) = (|f: u32| matches!(f, 0x8001 | 0x8002), |f: u32| matches!(f, 0x8003 | 0x8004));
    check(!(color(s[0]) && alpha(d[0]) || alpha(s[0]) && color(d[0])), BAD_OPERATION)
}
fn face(f: u32) -> R {
    check(matches!(f, 0x0404 | 0x0405 | 0x0408), BAD_ENUM)
}
fn sides(f: u32) -> std::ops::Range<usize> {
    match f {
        0x0404 => 0..1,
        0x0405 => 1..2,
        _ => 0..2,
    }
}
fn stencil_func(g: &Gl, f: u32, func: u32, r: i32, mask: u32) -> R {
    face(f)?;
    check((0x0200..=0x0207).contains(&func), BAD_ENUM)?;
    g.g().StencilFuncSeparate(f, func, r, mask);
    let r = r.clamp(0, 255);
    g.st.borrow_mut().stencil[sides(f)].iter_mut().for_each(|s| (s.0, s.1) = (r, mask & 255));
    Ok(())
}
fn stencil_mask(g: &Gl, f: u32, mask: u32) -> R {
    face(f)?;
    g.g().StencilMaskSeparate(f, mask);
    g.st.borrow_mut().stencil[sides(f)].iter_mut().for_each(|s| s.2 = mask & 255);
    Ok(())
}

fn pixel_store(vm: &mut Vm, g: &Gl, name: u32, v: Value) -> R {
    let n = vm.to_int32(v)?;
    let mut s = g.st.borrow_mut();
    match name {
        0x9240 => s.flip = n != 0,
        0x9241 => s.premultiply = n != 0,
        0x9243 => {
            check(matches!(n, 0 | 0x9244), BAD_VALUE)?;
            s.color_space = n as u32;
        }
        0x0CF5 | 0x0D05 => {
            check(matches!(n, 1 | 2 | 4 | 8), BAD_VALUE)?;
            if name == 0x0CF5 { s.unpack.align = n } else { s.pack.align = n }
            g.g().PixelStorei(name, n);
        }
        0x0CF2 | 0x806E | 0x0CF4 | 0x0CF3 | 0x806D | 0x0D02 | 0x0D04 | 0x0D03 if g.two => {
            check(n >= 0, BAD_VALUE)?;
            match name {
                0x0CF2 => s.unpack.row = n,
                0x806E => s.unpack.rows = n,
                0x0CF4 => s.unpack.skip[0] = n,
                0x0CF3 => s.unpack.skip[1] = n,
                0x806D => s.unpack.skip[2] = n,
                0x0D02 => s.pack.row = n,
                0x0D04 => s.pack.skip[0] = n,
                _ => s.pack.skip[1] = n,
            }
            g.g().PixelStorei(name, n);
        }
        _ => return Err(BAD_ENUM),
    }
    Ok(())
}

fn get_parameter(vm: &mut Vm, g: &Gl, name: u32) -> R<Value> {
    let c = g.g();
    let s = g.st.borrow();
    let buffer = |t: u32| value_of(&s.buffer(t));
    let texture = |i: usize| value_of(&s.units[s.active][i]);
    let ratio = g.on("EXT_texture_filter_anisotropic");
    Ok(match name {
        // ---- both versions ----
        0x0BE2 | 0x0B44 | 0x0B71 | 0x0BD0 | 0x8037 | 0x809E | 0x80A0 | 0x0C11 | 0x0B90 => Value::Bool(c.IsEnabled(name) != 0),
        0x0B72 | 0x80AB => Value::Bool(c.get_b(name)[0]),
        0x0C23 => {
            list(vm, c.color_mask(0).iter().map(|v| Value::Bool(*v != 0)).collect())
        }
        0x9240 => Value::Bool(s.flip),
        0x9241 => Value::Bool(s.premultiply),
        0x9243 => s.color_space.out(),
        0x8894 => buffer(ARRAY),
        0x8895 => buffer(ELEMENTS),
        0x8B8D => value_of(&s.program),
        0x8CA6 => value_of(&s.draw),
        0x8CA7 => value_of(&s.renderbuffer),
        0x8069 => texture(0),
        0x8514 => texture(1),
        0x84E0 => (0x84C0 + s.active as u32).out(),
        0x0B73 | 0x8005 | 0x0C22 | 0x846D | 0x846E | 0x0B70 => {
            let v = if name == 0x8005 { g.st.borrow().blend } else { c.get_f(name) };
            let n = match name {
                0x8005 | 0x0C22 => 4,
                0x0B73 => 1,
                _ => 2,
            };
            if n == 1 { Value::Num(v[0] as f64) } else { float_array(vm, &v[..n]) }
        }
        0x0B21 | 0x8038 | 0x2A00 | 0x80AA => Value::Num(c.get_f(name)[0] as f64),
        0x0D3A | 0x0C10 | 0x0BA2 => {
            let v = c.get_i(name);
            int_array(vm, if name == 0x0D3A { &v[..2] } else { &v })
        }
        // The masks of the stencil test have no sign.
        0x0B93 | 0x0B98 | 0x8CA4 | 0x8CA5 => (c.get_i(name)[0] as u32).out(),
        0x0B97 | 0x8CA3 => {
            let v = c.get_i(name)[0];
            v.out()
        }
        0x86A3 => {
            let mut l = Vec::new();
            for (e, r) in [
                ("WEBGL_compressed_texture_s3tc", 0x83F0..0x83F4),
                ("WEBGL_compressed_texture_s3tc_srgb", 0x8C4C..0x8C50),
                ("EXT_texture_compression_bptc", 0x8E8C..0x8E90),
                ("EXT_texture_compression_rgtc", 0x8DBB..0x8DBF),
            ] {
                if g.on(e) {
                    l.extend(r.map(|v| v as u32));
                }
            }
            uint_array(vm, &l)
        }
        0x0D52..=0x0D57 | 0x80A8 | 0x80A9 => {
            let screen = s.draw.is_none();
            let none = screen && (name == 0x0D55 && !g.alpha || name == 0x0D56 && !g.depth || name == 0x0D57 && !g.stencil);
            if none { 0.out() } else { c.get_i(name)[0].out() }
        }
        0x8B9A | 0x8B9B => {
            check(textures::status(g, READ_FRAMEBUFFER) == 0x8CD5, BAD_OPERATION)?;
            g.before_read();
            let v = c.get_i(name)[0];
            match v {
                0x140B if !g.two => 0x8D61,
                0x8C42 => 0x1908,
                0x8C40 => 0x1907,
                v => v,
            }
            .out()
        }
        // Vectors, which the driver may count by their numbers.
        0x8DFB..=0x8DFD => c.get_i(name)[0].out(),
        0x8009 | 0x883D | 0x80C8..=0x80CB | 0x0B45 | 0x0B46 | 0x0B74 | 0x8192 | 0x0B91 | 0x0B92 | 0x0B94..=0x0B96 | 0x8800..=0x8803 | 0x0D50 => c.get_i(name)[0].out(),
        0x0CF5 => s.unpack.align.out(),
        0x0D05 => s.pack.align.out(),
        0x0D33 | 0x84E8 | 0x851C | 0x8869 | 0x8872 | 0x8B4C | 0x8B4D => c.get_i(name)[0].out(),
        0x1F00 => vm.new_str("WebKit"),
        0x1F01 => vm.new_str("WebKit WebGL"),
        0x1F02 => vm.new_str(if g.two { "WebGL 2.0 (OpenGL ES 3.0 Chromium)" } else { "WebGL 1.0 (OpenGL ES 2.0 Chromium)" }),
        0x8B8C => vm.new_str(if g.two { "WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Chromium)" } else { "WebGL GLSL ES 1.0 (OpenGL ES GLSL ES 1.0 Chromium)" }),
        // ---- extensions ----
        0x9245 | 0x9246 if g.on("WEBGL_debug_renderer_info") => {
            let t = c.string(if name == 0x9245 { 0x1F00 } else { 0x1F01 });
            vm.new_str(t)
        }
        0x8B8B if g.two_or("OES_standard_derivatives") => c.get_i(name)[0].out(),
        0x84FF if ratio => Value::Num(c.get_f(name)[0] as f64),
        0x85B5 if g.two_or("OES_vertex_array_object") => value_of(&s.vertex_array),
        0x8CDF | 0x8824 if g.two_or("WEBGL_draw_buffers") => c.get_i(name)[0].out(),
        0x8825..=0x8834 if g.two_or("WEBGL_draw_buffers") => {
            check(name < 0x8825 + c.get_i(0x8824)[0] as u32, BAD_ENUM)?;
            if s.draw.is_none() {
                (if name != 0x8825 { 0 } else if s.draw_buffer == 0 { 0 } else { 0x0405 }).out()
            } else {
                c.get_i(name)[0].out()
            }
        }
        0x864F if g.on("EXT_depth_clamp") => Value::Bool(c.IsEnabled(name) != 0),
        0x8E1B if g.on("EXT_polygon_offset_clamp") => Value::Num(c.get_f(name)[0] as f64),
        0x935C | 0x935D if g.on("EXT_clip_control") => c.get_i(name)[0].out(),
        0x0B40 if g.on("WEBGL_polygon_mode") => c.get_i(name)[0].out(),
        0x2A02 if g.on("WEBGL_polygon_mode") => Value::Bool(c.IsEnabled(name) != 0),
        0x88FC if g.on("WEBGL_blend_func_extended") => c.get_i(name)[0].out(),
        0x0D32 | 0x82F9 | 0x82FA if g.on("WEBGL_clip_cull_distance") => c.get_i(name)[0].out(),
        0x3000..=0x3007 if g.on("WEBGL_clip_cull_distance") => Value::Bool(c.IsEnabled(name) != 0),
        0x9631 if g.on("OVR_multiview2") => c.get_i(name)[0].out(),
        0x8E28 if g.on("EXT_disjoint_timer_query") || g.on("EXT_disjoint_timer_query_webgl2") => Value::Num(c.get_i64(name) as f64),
        0x8FBB if g.on("EXT_disjoint_timer_query") || g.on("EXT_disjoint_timer_query_webgl2") => Value::Bool(c.get_i(name)[0] != 0),
        // ---- WebGL 2 ----
        _ if !g.two => return Err(BAD_ENUM),
        0x8F36 | 0x8F37 | 0x8C8F | 0x8A28 => buffer(match name {
            0x8C8F => 0x8C8E,
            0x8A28 => 0x8A11,
            _ => name,
        }),
        0x88ED => buffer(PACK),
        0x88EF => buffer(UNPACK),
        0x8CAA => value_of(&s.read),
        0x806A => texture(2),
        0x8C1D => texture(3),
        0x8919 => value_of(&s.samplers[s.active]),
        0x8E25 => value_of(&s.feedback),
        0x8E24 => Value::Bool(s.recording().0),
        0x8E23 => Value::Bool(s.recording().1),
        0x8C89 => Value::Bool(c.IsEnabled(name) != 0),
        0x0C02 => {
            if s.read.is_none() { s.read_buffer.out() } else { c.get_i(name)[0].out() }
        }
        0x0CF2 => s.unpack.row.out(),
        0x806E => s.unpack.rows.out(),
        0x0CF4 => s.unpack.skip[0].out(),
        0x0CF3 => s.unpack.skip[1].out(),
        0x806D => s.unpack.skip[2].out(),
        0x0D02 => s.pack.row.out(),
        0x0D04 => s.pack.skip[0].out(),
        0x0D03 => s.pack.skip[1].out(),
        0x84FD => Value::Num(c.get_f(name)[0] as f64),
        // How long to wait is limited so that pages stay alive.
        0x9247 => 0.out(),
        0x8E5B | 0x8E5C if g.on("OES_shader_multisample_interpolation") => Value::Num(c.get_f(name)[0] as f64),
        0x8E5D if g.on("OES_shader_multisample_interpolation") => c.get_i(name)[0].out(),
        0x8D6B | 0x9111 | 0x8A31 | 0x8A33 | 0x8A30 => {
            let v = c.get_i64(name);
            Value::Num(if v < 0 { i64::MAX } else { v } as f64)
        }
        0x8073 | 0x80E9 | 0x80E8 | 0x88FF | 0x8D57 | 0x8904 | 0x8905 | 0x8A2B | 0x8A2D | 0x8A2E | 0x8A2F | 0x8A34 | 0x8B49 | 0x8B4A | 0x8B4B | 0x8C80 | 0x8C8A
        | 0x8C8B | 0x9122 | 0x9125 => c.get_i(name)[0].out(),
        _ => return Err(BAD_ENUM),
    })
}

fn query_target(g: &Gl, t: u32) -> R {
    let time = g.on("EXT_disjoint_timer_query") || g.on("EXT_disjoint_timer_query_webgl2");
    check(g.two && matches!(t, 0x8C2F | 0x8D6A | 0x8C88) || time && t == 0x88BF, BAD_ENUM)
}
/// The two targets that ask whether anything was drawn share a place.
fn query_place(t: u32) -> u32 {
    if t == 0x8D6A { 0x8C2F } else { t }
}

pub(super) const ONE: &[M] = &[
    // This one works even if the context is lost.
    M::Fn("getError", 0, |vm, this, _| {
        let g = context(vm, this)?;
        let mut l = g.errors.borrow_mut();
        if !l.is_empty() {
            return Ok(l.remove(0).out());
        }
        drop(l);
        Ok(if g.lost.get() { 0 } else { g.g().GetError() }.out())
    }),
    M::Fn("isContextLost", 0, |vm, this, _| Ok(Value::Bool(context(vm, this)?.lost.get()))),
    f!("getParameter", 1, Value::Null, |vm, g, a| {
        let name = e(vm, a, 0)?;
        get_parameter(vm, g, name)
    }),
    f!("blendColor", 4, |vm, g, a| {
        let v = [fl(vm, a, 0)?, fl(vm, a, 1)?, fl(vm, a, 2)?, fl(vm, a, 3)?];
        // Without colours that are floats, only those from 0 to 1 count.
        let float = g.on(if g.two { "EXT_color_buffer_float" } else { "WEBGL_color_buffer_float" }) || g.on("EXT_color_buffer_half_float");
        g.st.borrow_mut().blend = if float || g.two { v } else { v.map(|v| v.clamp(0.0, 1.0)) };
        Ok(())
    }),
    f!("blendEquation", 1, |vm, g, a| {
        let m = e(vm, a, 0)?;
        equation(g, m)?;
        g.g().BlendEquation(m);
        Ok(())
    }),
    f!("blendEquationSeparate", 2, |vm, g, a| {
        let (m, k) = (e(vm, a, 0)?, e(vm, a, 1)?);
        equation(g, m)?;
        equation(g, k)?;
        g.g().BlendEquationSeparate(m, k);
        Ok(())
    }),
    f!("blendFunc", 2, |vm, g, a| {
        let (s, d) = (e(vm, a, 0)?, e(vm, a, 1)?);
        factors(g, [s; 2], [d; 2])?;
        g.g().BlendFunc(s, d);
        Ok(())
    }),
    f!("blendFuncSeparate", 4, |vm, g, a| {
        let v = [e(vm, a, 0)?, e(vm, a, 1)?, e(vm, a, 2)?, e(vm, a, 3)?];
        factors(g, [v[0], v[2]], [v[1], v[3]])?;
        g.g().BlendFuncSeparate(v[0], v[1], v[2], v[3]);
        Ok(())
    }),
    f!("clearColor", 4, |vm, g, a| {
        let v = [fl(vm, a, 0)?, fl(vm, a, 1)?, fl(vm, a, 2)?, fl(vm, a, 3)?].map(|v| if v.is_nan() { 0.0 } else { v });
        g.g().ClearColor(v[0], v[1], v[2], v[3]);
        Ok(())
    }),
    f!("clearDepth", 1, |vm, g, a| {
        let v = fl(vm, a, 0)?;
        g.g().ClearDepthf(v);
        Ok(())
    }),
    f!("clearStencil", 1, |vm, g, a| {
        let v = n(vm, a, 0)?;
        g.g().ClearStencil(v);
        Ok(())
    }),
    f!("colorMask", 4, |vm, g, a| {
        g.g().ColorMask(b(vm, a, 0), b(vm, a, 1), b(vm, a, 2), b(vm, a, 3));
        Ok(())
    }),
    f!("cullFace", 1, |vm, g, a| {
        let m = e(vm, a, 0)?;
        g.g().CullFace(m);
        Ok(())
    }),
    f!("depthFunc", 1, |vm, g, a| {
        let m = e(vm, a, 0)?;
        g.g().DepthFunc(m);
        Ok(())
    }),
    f!("depthMask", 1, |vm, g, a| {
        g.g().DepthMask(b(vm, a, 0));
        Ok(())
    }),
    f!("depthRange", 2, |vm, g, a| {
        let (near, far) = (fl(vm, a, 0)?, fl(vm, a, 1)?);
        check(near <= far, BAD_OPERATION)?;
        g.g().DepthRangef(near, far);
        Ok(())
    }),
    f!("enable", 1, |vm, g, a| {
        let cap = e(vm, a, 0)?;
        capability(g, cap)?;
        g.g().Enable(cap);
        Ok(())
    }),
    f!("disable", 1, |vm, g, a| {
        let cap = e(vm, a, 0)?;
        capability(g, cap)?;
        g.g().Disable(cap);
        Ok(())
    }),
    f!("isEnabled", 1, Value::Bool(false), |vm, g, a| {
        let cap = e(vm, a, 0)?;
        capability(g, cap)?;
        if cap == 0x0BE2 && g.on("OES_draw_buffers_indexed") {
            return Ok(g.g().IsEnabledi(cap, 0) != 0);
        }
        Ok(g.g().IsEnabled(cap) != 0)
    }),
    f!("finish", 0, |_, g, _| {
        g.g().Finish();
        Ok(())
    }),
    f!("flush", 0, |_, g, _| {
        g.g().Flush();
        Ok(())
    }),
    f!("frontFace", 1, |vm, g, a| {
        let m = e(vm, a, 0)?;
        g.g().FrontFace(m);
        Ok(())
    }),
    f!("hint", 2, |vm, g, a| {
        let (t, m) = (e(vm, a, 0)?, e(vm, a, 1)?);
        check(t == 0x8192 || t == 0x8B8B && g.two_or("OES_standard_derivatives"), BAD_ENUM)?;
        g.g().Hint(t, m);
        Ok(())
    }),
    f!("lineWidth", 1, |vm, g, a| {
        let w = fl(vm, a, 0)?;
        check(w > 0.0, BAD_VALUE)?;
        g.g().LineWidth(w);
        Ok(())
    }),
    f!("pixelStorei", 2, |vm, g, a| {
        let name = e(vm, a, 0)?;
        pixel_store(vm, g, name, arg(a, 1))
    }),
    f!("polygonOffset", 2, |vm, g, a| {
        let (f, u) = (fl(vm, a, 0)?, fl(vm, a, 1)?);
        g.g().PolygonOffset(f, u);
        Ok(())
    }),
    f!("sampleCoverage", 2, |vm, g, a| {
        let v = fl(vm, a, 0)?;
        g.g().SampleCoverage(v, b(vm, a, 1));
        Ok(())
    }),
    f!("scissor", 4, |vm, g, a| {
        let v = [n(vm, a, 0)?, n(vm, a, 1)?, n(vm, a, 2)?, n(vm, a, 3)?];
        g.g().Scissor(v[0], v[1], v[2], v[3]);
        Ok(())
    }),
    f!("viewport", 4, |vm, g, a| {
        let v = [n(vm, a, 0)?, n(vm, a, 1)?, n(vm, a, 2)?, n(vm, a, 3)?];
        g.g().Viewport(v[0], v[1], v[2], v[3]);
        Ok(())
    }),
    f!("stencilFunc", 3, |vm, g, a| {
        let (f, r, m) = (e(vm, a, 0)?, n(vm, a, 1)?, e(vm, a, 2)?);
        stencil_func(g, 0x0408, f, r, m)
    }),
    f!("stencilFuncSeparate", 4, |vm, g, a| {
        let (s, f, r, m) = (e(vm, a, 0)?, e(vm, a, 1)?, n(vm, a, 2)?, e(vm, a, 3)?);
        stencil_func(g, s, f, r, m)
    }),
    f!("stencilMask", 1, |vm, g, a| {
        let m = e(vm, a, 0)?;
        stencil_mask(g, 0x0408, m)
    }),
    f!("stencilMaskSeparate", 2, |vm, g, a| {
        let (s, m) = (e(vm, a, 0)?, e(vm, a, 1)?);
        stencil_mask(g, s, m)
    }),
    f!("stencilOp", 3, |vm, g, a| {
        let v = [e(vm, a, 0)?, e(vm, a, 1)?, e(vm, a, 2)?];
        g.g().StencilOp(v[0], v[1], v[2]);
        Ok(())
    }),
    f!("stencilOpSeparate", 4, |vm, g, a| {
        let v = [e(vm, a, 0)?, e(vm, a, 1)?, e(vm, a, 2)?, e(vm, a, 3)?];
        g.g().StencilOpSeparate(v[0], v[1], v[2], v[3]);
        Ok(())
    }),
];

pub(super) const TWO: &[M] = &[
    // ---- queries ----
    f!("beginQuery", 2, |vm, g, a| {
        let (t, (v, q)) = (e(vm, a, 0)?, given(vm, g, a, 1, Thing::Query)?);
        query_target(g, t)?;
        check(q.target.get() == 0 || q.target.get() == t, BAD_OPERATION)?;
        let place = query_place(t);
        check(!g.st.borrow().queries.iter().any(|x| x.0 == place), BAD_OPERATION)?;
        q.target.set(t);
        *q.text.borrow_mut() = String::new();
        g.g().BeginQuery(t, q.id());
        g.st.borrow_mut().queries.push((place, (v, q)));
        Ok(())
    }),
    f!("endQuery", 1, |vm, g, a| {
        let t = e(vm, a, 0)?;
        query_target(g, t)?;
        let place = query_place(t);
        let i = g.st.borrow().queries.iter().position(|x| x.0 == place && x.1 .1.target.get() == t);
        let Some(i) = i else { return Err(BAD_OPERATION) };
        g.g().EndQuery(t);
        let (_, (_, q)) = g.st.borrow_mut().queries.remove(i);
        // Its result is there from the next task on.
        *q.text.borrow_mut() = format!("{:p}", Rc::as_ptr(&q));
        js(vm).gl_waiting.push(q);
        Ok(())
    }),
    f!("getQuery", 2, Value::Null, |vm, g, a| {
        let (t, what) = (e(vm, a, 0)?, e(vm, a, 1)?);
        let time = g.on("EXT_disjoint_timer_query") || g.on("EXT_disjoint_timer_query_webgl2");
        if what == 0x8864 && time && matches!(t, 0x88BF | 0x8E28) {
            return Ok(64u32.out());
        }
        check(t == 0x8E28 && time || query_target(g, t).is_ok(), BAD_ENUM)?;
        check(what == 0x8865, BAD_ENUM)?;
        let s = g.st.borrow();
        Ok(s.queries.iter().find(|x| x.0 == query_place(t) && x.1 .1.target.get() == t).map_or(Value::Null, |x| x.1 .0))
    }),
    f!("getQueryParameter", 2, Value::Null, |vm, g, a| {
        let ((_, q), what) = (given(vm, g, a, 0, Thing::Query)?, e(vm, a, 1)?);
        check(q.target.get() != 0 && !g.st.borrow().queries.iter().any(|x| Rc::ptr_eq(&x.1 .1, &q)), BAD_OPERATION)?;
        check(matches!(what, 0x8866 | 0x8867), BAD_ENUM)?;
        let c = g.g();
        let early = !q.text.borrow().is_empty();
        if what == 0x8867 {
            return Ok(Value::Bool(!early && c.query_info(q.id(), what) != 0));
        }
        if early {
            return Ok(0u32.out());
        }
        let v = c.query_info(q.id(), what);
        Ok(if matches!(q.target.get(), 0x8C2F | 0x8D6A) { ((v != 0) as u32).out() } else { Value::Num(v as f64) })
    }),
    f!("queryCounter", 2, |vm, g, a| {
        let ((_, q), t) = (given(vm, g, a, 0, Thing::Query)?, e(vm, a, 1)?);
        check(t == 0x8E28, BAD_ENUM)?;
        check(q.target.get() == 0 || q.target.get() == t, BAD_OPERATION)?;
        q.target.set(t);
        g.g().QueryCounter(q.id(), t);
        *q.text.borrow_mut() = "x".into();
        js(vm).gl_waiting.push(q);
        Ok(())
    }),
    // ---- samplers ----
    f!("bindSampler", 2, |vm, g, a| {
        let (unit, h) = (e(vm, a, 0)?, obj(vm, g, a, 1, Thing::Sampler)?);
        check((unit as usize) < g.st.borrow().samplers.len(), BAD_VALUE)?;
        g.g().BindSampler(unit, id_of(&h));
        g.st.borrow_mut().samplers[unit as usize] = h;
        Ok(())
    }),
    f!("samplerParameteri", 3, |vm, g, a| {
        let ((_, s), name, v) = (given(vm, g, a, 0, Thing::Sampler)?, e(vm, a, 1)?, n(vm, a, 2)?);
        sampler_name(g, name)?;
        check(!matches!(name, 0x2802 | 0x2803 | 0x8072) || matches!(v, 0x2901 | 0x812F | 0x8370) || v == 0x8743 && g.on("EXT_texture_mirror_clamp_to_edge"), BAD_ENUM)?;
        g.g().SamplerParameteri(s.id(), name, v);
        s.texture.borrow_mut().set(name, v);
        Ok(())
    }),
    f!("samplerParameterf", 3, |vm, g, a| {
        let ((_, s), name, v) = (given(vm, g, a, 0, Thing::Sampler)?, e(vm, a, 1)?, fl(vm, a, 2)?);
        sampler_name(g, name)?;
        check(!matches!(name, 0x2802 | 0x2803 | 0x8072) || matches!(v as u32, 0x2901 | 0x812F | 0x8370) || v as u32 == 0x8743 && g.on("EXT_texture_mirror_clamp_to_edge"), BAD_ENUM)?;
        g.g().SamplerParameterf(s.id(), name, v);
        s.texture.borrow_mut().set(name, v as i32);
        Ok(())
    }),
    f!("getSamplerParameter", 2, Value::Null, |vm, g, a| {
        let ((_, s), name) = (given(vm, g, a, 0, Thing::Sampler)?, e(vm, a, 1)?);
        sampler_name(g, name)?;
        let v = g.g().sampler_info(s.id(), name);
        Ok(if matches!(name, 0x813A | 0x813B | 0x84FE) { Value::Num(v as f64) } else { (v as i32).out() })
    }),
    // ---- fences ----
    f!("fenceSync", 2, Value::Null, |vm, g, a| {
        let (what, flags) = (e(vm, a, 0)?, e(vm, a, 1)?);
        check(what == 0x9117, BAD_ENUM)?;
        check(flags == 0, BAD_VALUE)?;
        let s = g.g().fence();
        let v = wrap_thing(vm, g, Thing::Sync, s, 1);
        if let Some(o) = host_object(vm, v).and_then(|h| h.get::<Obj>()) {
            *o.text.borrow_mut() = "x".into();
            js(vm).gl_waiting.push(o);
        }
        Ok(v)
    }),
    f!("clientWaitSync", 3, Value::Num(0x911D as f64), |vm, g, a| {
        let ((_, s), flags, time) = (given(vm, g, a, 0, Thing::Sync)?, e(vm, a, 1)?, number(vm, a, 2)?);
        if flags & !1 != 0 || time > 0.0 {
            g.fail(if flags & !1 != 0 { 0x501 } else { 0x502 });
            return Ok(0x911D);
        }
        // What this tells does not change while a task runs.
        if !s.text.borrow().is_empty() {
            g.g().Flush();
            return Ok(0x911B);
        }
        Ok(g.g().client_wait(s.name.get(), flags, 0))
    }),
    f!("waitSync", 3, |vm, g, a| {
        let ((_, s), flags, time) = (given(vm, g, a, 0, Thing::Sync)?, e(vm, a, 1)?, number(vm, a, 2)?);
        check(flags == 0 && time == -1.0, BAD_VALUE)?;
        g.g().wait(s.name.get());
        Ok(())
    }),
    f!("getSyncParameter", 2, Value::Null, |vm, g, a| {
        let ((_, s), what) = (given(vm, g, a, 0, Thing::Sync)?, e(vm, a, 1)?);
        check((0x9112..=0x9115).contains(&what), BAD_ENUM)?;
        if what == 0x9114 && !s.text.borrow().is_empty() {
            return Ok(0x9118);
        }
        Ok(g.g().sync_info(s.name.get(), what))
    }),
    // ---- things with a number ----
    f!("getIndexedParameter", 2, Value::Null, |vm, g, a| {
        let (t, i) = (e(vm, a, 0)?, e(vm, a, 1)?);
        let s = g.st.borrow();
        let c = g.g();
        Ok(match t {
            0x8A28..=0x8A2A => {
                let Some((b, at, size)) = s.uniform_buffers.get(i as usize) else { return Err(BAD_VALUE) };
                match t {
                    0x8A28 => value_of(b),
                    0x8A29 => Value::Num(*at as f64),
                    _ => Value::Num(*size as f64),
                }
            }
            0x8C8F | 0x8C84 | 0x8C85 => {
                check(i < c.get_i(0x8C8B)[0] as u32, BAD_VALUE)?;
                let f = s.feedback();
                let range = f.feedback.borrow().ranges.iter().find(|r| r.0 == i).map_or((0, 0), |r| (r.1, r.2));
                match t {
                    0x8C8F => value_of(&f.part(i)),
                    0x8C84 => Value::Num(range.0 as f64),
                    _ => Value::Num(range.1 as f64),
                }
            }
            0x8009 | 0x883D | 0x80C8..=0x80CB | 0x0C23 if g.on("OES_draw_buffers_indexed") => {
                check(i < c.get_i(0x8824)[0] as u32, BAD_VALUE)?;
                if t == 0x0C23 {
                    return Ok(list(vm, c.color_mask(i as usize).iter().map(|v| Value::Bool(*v != 0)).collect()));
                }
                let v = c.get_indexed(t, i);
                v[0].out()
            }
            _ => return Err(BAD_ENUM),
        })
    }),
    f!("enablei", 2, |vm, g, a| {
        let (t, i) = (e(vm, a, 0)?, e(vm, a, 1)?);
        check(t == 0x0BE2, BAD_ENUM)?;
        g.g().Enablei(t, i);
        Ok(())
    }),
    f!("disablei", 2, |vm, g, a| {
        let (t, i) = (e(vm, a, 0)?, e(vm, a, 1)?);
        check(t == 0x0BE2, BAD_ENUM)?;
        g.g().Disablei(t, i);
        Ok(())
    }),
    f!("blendEquationi", 2, |vm, g, a| {
        let (i, m) = (e(vm, a, 0)?, e(vm, a, 1)?);
        equation(g, m)?;
        g.g().BlendEquationi(i, m);
        Ok(())
    }),
    f!("blendEquationSeparatei", 3, |vm, g, a| {
        let (i, m, k) = (e(vm, a, 0)?, e(vm, a, 1)?, e(vm, a, 2)?);
        equation(g, m)?;
        equation(g, k)?;
        g.g().BlendEquationSeparatei(i, m, k);
        Ok(())
    }),
    f!("blendFunci", 3, |vm, g, a| {
        let (i, s, d) = (e(vm, a, 0)?, e(vm, a, 1)?, e(vm, a, 2)?);
        factors(g, [s; 2], [d; 2])?;
        g.g().BlendFunci(i, s, d);
        Ok(())
    }),
    f!("blendFuncSeparatei", 5, |vm, g, a| {
        let (i, v) = (e(vm, a, 0)?, [e(vm, a, 1)?, e(vm, a, 2)?, e(vm, a, 3)?, e(vm, a, 4)?]);
        factors(g, [v[0], v[2]], [v[1], v[3]])?;
        g.g().BlendFuncSeparatei(i, v[0], v[1], v[2], v[3]);
        Ok(())
    }),
    f!("colorMaski", 5, |vm, g, a| {
        let i = e(vm, a, 0)?;
        check(i < g.g().get_i(0x8824)[0].min(8) as u32, BAD_VALUE)?;
        g.g().ColorMaski(i, b(vm, a, 1), b(vm, a, 2), b(vm, a, 3), b(vm, a, 4));
        Ok(())
    }),
    f!("clipControl", 2, |vm, g, a| {
        let (o, d) = (e(vm, a, 0)?, e(vm, a, 1)?);
        g.g().ClipControl(o, d);
        Ok(())
    }),
    f!("polygonMode", 2, |vm, g, a| {
        let (s, m) = (e(vm, a, 0)?, e(vm, a, 1)?);
        check(s == 0x0408 && matches!(m, 0x1B01 | 0x1B02), BAD_ENUM)?;
        g.g().PolygonMode(s, m);
        Ok(())
    }),
    f!("polygonOffsetClamp", 3, |vm, g, a| {
        let (f, u, c) = (fl(vm, a, 0)?, fl(vm, a, 1)?, fl(vm, a, 2)?);
        g.g().PolygonOffsetClamp(f, u, c);
        Ok(())
    }),
];

fn sampler_name(g: &Gl, name: u32) -> R {
    check(matches!(name, 0x2800..=0x2803 | 0x8072 | 0x813A | 0x813B | 0x884C | 0x884D) || name == 0x84FE && g.on("EXT_texture_filter_anisotropic"), BAD_ENUM)
}
