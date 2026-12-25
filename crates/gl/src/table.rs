//! The functions of the driver, with the types of the specification.

use super::Context;
use std::ffi::c_void;

macro_rules! functions {
    ($(fn $name:ident($($a:ident: $t:ty),*) $(-> $r:ty)?;)* raw: $(fn $raw:ident($($ra:ident: $rt:ty),*) $(-> $rr:ty)?;)*) => {
        #[allow(non_snake_case)]
        pub(super) struct Table {
            $(pub $name: unsafe extern "system" fn($($t),*) $(-> $r)?,)*
            $(pub $raw: unsafe extern "system" fn($($rt),*) $(-> $rr)?,)*
        }
        impl Table {
            pub(super) fn load() -> Table {
                // SAFETY: the types are those of the specification. Functions
                // that the driver lacks do nothing, which callers find out
                // from its list of extensions.
                unsafe {
                    Table {
                        $($name: std::mem::transmute::<usize, unsafe extern "system" fn($($t),*) $(-> $r)?>(find(concat!("gl", stringify!($name)))),)*
                        $($raw: std::mem::transmute::<usize, unsafe extern "system" fn($($rt),*) $(-> $rr)?>(find(concat!("gl", stringify!($raw)))),)*
                    }
                }
            }
        }
        /// Functions that take only numbers.
        #[allow(non_snake_case, clippy::too_many_arguments)]
        impl Context {
            $(pub fn $name(&self, $($a: $t),*) $(-> $r)? {
                self.enter();
                // SAFETY: no argument is a pointer, and the context is current.
                unsafe { (self.table.$name)($($a),*) }
            })*
        }
    };
}

extern "system" fn missing() -> usize {
    0
}
fn find(name: &str) -> usize {
    #[cfg(windows)]
    for end in ["", "EXT", "OES", "NV", "KHR"] {
        if let Some(a) = super::windows::address(&format!("{name}{end}")) {
            return a;
        }
    }
    let _ = name;
    missing as *const () as usize
}

/// An address as `glVertexAttribPointer` takes it: a place in a buffer.
type At = usize;
pub(super) type P = *const c_void;

functions! {
    fn ActiveTexture(unit: u32);
    fn AttachShader(program: u32, shader: u32);
    fn BeginQuery(target: u32, id: u32);
    fn BeginTransformFeedback(mode: u32);
    fn BindBuffer(target: u32, b: u32);
    fn BindBufferBase(target: u32, index: u32, b: u32);
    fn BindBufferRange(target: u32, index: u32, b: u32, offset: isize, size: isize);
    fn BindFramebuffer(target: u32, f: u32);
    fn BindRenderbuffer(target: u32, r: u32);
    fn BindSampler(unit: u32, s: u32);
    fn BindTexture(target: u32, t: u32);
    fn BindTransformFeedback(target: u32, t: u32);
    fn BindVertexArray(v: u32);
    fn BlendColor(r: f32, g: f32, b: f32, a: f32);
    fn BlendEquation(mode: u32);
    fn BlendEquationSeparate(rgb: u32, alpha: u32);
    fn BlendFunc(s: u32, d: u32);
    fn BlendFuncSeparate(s: u32, d: u32, sa: u32, da: u32);
    fn BlendEquationi(i: u32, mode: u32);
    fn BlendEquationSeparatei(i: u32, rgb: u32, alpha: u32);
    fn BlendFunci(i: u32, s: u32, d: u32);
    fn BlendFuncSeparatei(i: u32, s: u32, d: u32, sa: u32, da: u32);
    fn Enablei(cap: u32, i: u32);
    fn Disablei(cap: u32, i: u32);
    fn IsEnabledi(cap: u32, i: u32) -> u8;
    fn BlitFramebuffer(x0: i32, y0: i32, x1: i32, y1: i32, tx0: i32, ty0: i32, tx1: i32, ty1: i32, mask: u32, filter: u32);
    fn CheckFramebufferStatus(target: u32) -> u32;
    fn Clear(mask: u32);
    fn ClearBufferfi(buffer: u32, i: i32, depth: f32, stencil: i32);
    fn ClearColor(r: f32, g: f32, b: f32, a: f32);
    fn ClearDepthf(d: f32);
    fn ClearStencil(s: i32);
    fn ClipControl(origin: u32, depth: u32);
    fn CompileShader(s: u32);
    fn CopyBufferSubData(from: u32, to: u32, a: isize, b: isize, n: isize);
    fn CopyTexImage2D(target: u32, level: i32, format: u32, x: i32, y: i32, w: i32, h: i32, border: i32);
    fn CopyTexSubImage2D(target: u32, level: i32, tx: i32, ty: i32, x: i32, y: i32, w: i32, h: i32);
    fn CopyTexSubImage3D(target: u32, level: i32, tx: i32, ty: i32, tz: i32, x: i32, y: i32, w: i32, h: i32);
    fn CreateProgram() -> u32;
    fn CreateShader(kind: u32) -> u32;
    fn CullFace(mode: u32);
    fn DeleteProgram(p: u32);
    fn DeleteShader(s: u32);
    fn DepthFunc(f: u32);
    fn DepthRangef(near: f32, far: f32);
    fn DetachShader(program: u32, shader: u32);
    fn Disable(cap: u32);
    fn DisableVertexAttribArray(i: u32);
    fn DrawArrays(mode: u32, first: i32, n: i32);
    fn DrawArraysInstanced(mode: u32, first: i32, n: i32, times: i32);
    fn DrawArraysInstancedBaseInstance(mode: u32, first: i32, n: i32, times: i32, base: u32);
    fn Enable(cap: u32);
    fn EnableVertexAttribArray(i: u32);
    fn EndQuery(target: u32);
    fn EndTransformFeedback();
    fn Finish();
    fn Flush();
    fn FramebufferRenderbuffer(target: u32, at: u32, kind: u32, r: u32);
    fn FramebufferTexture2D(target: u32, at: u32, kind: u32, t: u32, level: i32);
    fn FramebufferTextureLayer(target: u32, at: u32, t: u32, level: i32, layer: i32);
    fn FramebufferTextureMultiviewOVR(target: u32, at: u32, t: u32, level: i32, base: i32, views: i32);
    fn FrontFace(mode: u32);
    fn GenerateMipmap(target: u32);
    fn GetError() -> u32;
    fn GetGraphicsResetStatus() -> u32;
    fn Hint(target: u32, mode: u32);
    fn IsEnabled(cap: u32) -> u8;
    fn LineWidth(w: f32);
    fn LinkProgram(p: u32);
    fn MaxShaderCompilerThreads(n: u32);
    fn PauseTransformFeedback();
    fn PixelStorei(name: u32, v: i32);
    fn PolygonMode(face: u32, mode: u32);
    fn PolygonOffset(factor: f32, units: f32);
    fn PolygonOffsetClamp(factor: f32, units: f32, clamp: f32);
    fn ProvokingVertex(mode: u32);
    fn QueryCounter(id: u32, target: u32);
    fn ReadBuffer(b: u32);
    fn RenderbufferStorage(target: u32, format: u32, w: i32, h: i32);
    fn RenderbufferStorageMultisample(target: u32, samples: i32, format: u32, w: i32, h: i32);
    fn ResumeTransformFeedback();
    fn SampleCoverage(v: f32, invert: u8);
    fn SamplerParameterf(s: u32, name: u32, v: f32);
    fn SamplerParameteri(s: u32, name: u32, v: i32);
    fn Scissor(x: i32, y: i32, w: i32, h: i32);
    fn StencilFunc(f: u32, r: i32, mask: u32);
    fn StencilFuncSeparate(face: u32, f: u32, r: i32, mask: u32);
    fn StencilMask(mask: u32);
    fn StencilMaskSeparate(face: u32, mask: u32);
    fn StencilOp(a: u32, b: u32, c: u32);
    fn StencilOpSeparate(face: u32, a: u32, b: u32, c: u32);
    fn TexParameterf(target: u32, name: u32, v: f32);
    fn TexParameteri(target: u32, name: u32, v: i32);
    fn TexStorage2D(target: u32, levels: i32, format: u32, w: i32, h: i32);
    fn TexStorage3D(target: u32, levels: i32, format: u32, w: i32, h: i32, d: i32);
    fn Uniform1f(l: i32, a: f32);
    fn Uniform2f(l: i32, a: f32, b: f32);
    fn Uniform3f(l: i32, a: f32, b: f32, c: f32);
    fn Uniform4f(l: i32, a: f32, b: f32, c: f32, d: f32);
    fn Uniform1i(l: i32, a: i32);
    fn Uniform2i(l: i32, a: i32, b: i32);
    fn Uniform3i(l: i32, a: i32, b: i32, c: i32);
    fn Uniform4i(l: i32, a: i32, b: i32, c: i32, d: i32);
    fn Uniform1ui(l: i32, a: u32);
    fn Uniform2ui(l: i32, a: u32, b: u32);
    fn Uniform3ui(l: i32, a: u32, b: u32, c: u32);
    fn Uniform4ui(l: i32, a: u32, b: u32, c: u32, d: u32);
    fn UniformBlockBinding(p: u32, block: u32, to: u32);
    fn UseProgram(p: u32);
    fn ValidateProgram(p: u32);
    fn VertexAttrib4f(i: u32, a: f32, b: f32, c: f32, d: f32);
    fn VertexAttribI4i(i: u32, a: i32, b: i32, c: i32, d: i32);
    fn VertexAttribI4ui(i: u32, a: u32, b: u32, c: u32, d: u32);
    fn VertexAttribDivisor(i: u32, n: u32);
    fn Viewport(x: i32, y: i32, w: i32, h: i32);
raw:
    fn ColorMaski(i: u32, r: u8, g: u8, b: u8, a: u8);
    fn ColorMask(r: u8, g: u8, b: u8, a: u8);
    fn DepthMask(on: u8);
    fn BindAttribLocation(p: u32, i: u32, name: P);
    fn BufferData(target: u32, size: isize, data: P, usage: u32);
    fn BufferSubData(target: u32, at: isize, size: isize, data: P);
    fn ClearBufferfv(buffer: u32, i: i32, v: P);
    fn ClearBufferiv(buffer: u32, i: i32, v: P);
    fn ClearBufferuiv(buffer: u32, i: i32, v: P);
    fn ClearTexImage(t: u32, level: i32, format: u32, kind: u32, data: P);
    fn ClientWaitSync(s: usize, flags: u32, time: u64) -> u32;
    fn CompressedTexImage2D(target: u32, level: i32, format: u32, w: i32, h: i32, border: i32, size: i32, data: At);
    fn CompressedTexImage3D(target: u32, level: i32, format: u32, w: i32, h: i32, d: i32, border: i32, size: i32, data: At);
    fn CompressedTexSubImage2D(target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, size: i32, data: At);
    fn CompressedTexSubImage3D(target: u32, level: i32, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32, format: u32, size: i32, data: At);
    fn DeleteSync(s: usize);
    fn DrawBuffers(n: i32, l: P);
    fn DrawElements(mode: u32, n: i32, kind: u32, at: At);
    fn DrawElementsInstanced(mode: u32, n: i32, kind: u32, at: At, times: i32);
    fn DrawElementsInstancedBaseVertexBaseInstance(mode: u32, n: i32, kind: u32, at: At, times: i32, vertex: i32, instance: u32);
    fn FenceSync(condition: u32, flags: u32) -> usize;
    fn GenBuffers(n: i32, out: *mut u32);
    fn GenFramebuffers(n: i32, out: *mut u32);
    fn GenQueries(n: i32, out: *mut u32);
    fn GenRenderbuffers(n: i32, out: *mut u32);
    fn GenSamplers(n: i32, out: *mut u32);
    fn GenTextures(n: i32, out: *mut u32);
    fn GenTransformFeedbacks(n: i32, out: *mut u32);
    fn GenVertexArrays(n: i32, out: *mut u32);
    fn DeleteBuffers(n: i32, l: *const u32);
    fn DeleteFramebuffers(n: i32, l: *const u32);
    fn DeleteQueries(n: i32, l: *const u32);
    fn DeleteRenderbuffers(n: i32, l: *const u32);
    fn DeleteSamplers(n: i32, l: *const u32);
    fn DeleteTextures(n: i32, l: *const u32);
    fn DeleteTransformFeedbacks(n: i32, l: *const u32);
    fn DeleteVertexArrays(n: i32, l: *const u32);
    fn GetActiveAttrib(p: u32, i: u32, cap: i32, len: *mut i32, size: *mut i32, kind: *mut u32, name: *mut u8);
    fn GetActiveUniform(p: u32, i: u32, cap: i32, len: *mut i32, size: *mut i32, kind: *mut u32, name: *mut u8);
    fn GetTransformFeedbackVarying(p: u32, i: u32, cap: i32, len: *mut i32, size: *mut i32, kind: *mut u32, name: *mut u8);
    fn GetActiveUniformBlockName(p: u32, i: u32, cap: i32, len: *mut i32, name: *mut u8);
    fn GetActiveUniformBlockiv(p: u32, i: u32, what: u32, out: *mut i32);
    fn GetActiveUniformsiv(p: u32, n: i32, l: *const u32, what: u32, out: *mut i32);
    fn GetAttribLocation(p: u32, name: P) -> i32;
    fn GetFragDataLocation(p: u32, name: P) -> i32;
    fn GetUniformLocation(p: u32, name: P) -> i32;
    fn GetUniformBlockIndex(p: u32, name: P) -> u32;
    fn GetUniformIndices(p: u32, n: i32, names: *const P, out: *mut u32);
    fn GetBooleanv(what: u32, out: *mut u8);
    fn GetFloatv(what: u32, out: *mut f32);
    fn GetIntegerv(what: u32, out: *mut i32);
    fn GetIntegeri_v(what: u32, i: u32, out: *mut i32);
    fn GetInteger64v(what: u32, out: *mut i64);
    fn GetBufferParameteriv(target: u32, what: u32, out: *mut i32);
    fn GetFramebufferAttachmentParameteriv(target: u32, at: u32, what: u32, out: *mut i32);
    fn GetInternalformativ(target: u32, format: u32, what: u32, n: i32, out: *mut i32);
    fn GetProgramInfoLog(p: u32, cap: i32, len: *mut i32, out: *mut u8);
    fn GetShaderInfoLog(s: u32, cap: i32, len: *mut i32, out: *mut u8);
    fn GetProgramiv(p: u32, what: u32, out: *mut i32);
    fn GetShaderiv(s: u32, what: u32, out: *mut i32);
    fn GetShaderPrecisionFormat(kind: u32, precision: u32, range: *mut i32, bits: *mut i32);
    fn GetQueryObjectuiv(q: u32, what: u32, out: *mut u32);
    fn GetQueryObjectui64v(q: u32, what: u32, out: *mut u64);
    fn GetRenderbufferParameteriv(target: u32, what: u32, out: *mut i32);
    fn GetSamplerParameterfv(s: u32, what: u32, out: *mut f32);
    fn GetTexParameterfv(target: u32, what: u32, out: *mut f32);
    fn GetString(what: u32) -> *const u8;
    fn GetSynciv(s: usize, what: u32, cap: i32, len: *mut i32, out: *mut i32);
    fn GetUniformfv(p: u32, l: i32, out: *mut f32);
    fn GetUniformiv(p: u32, l: i32, out: *mut i32);
    fn GetUniformuiv(p: u32, l: i32, out: *mut u32);
    fn GetVertexAttribfv(i: u32, what: u32, out: *mut f32);
    fn GetVertexAttribIiv(i: u32, what: u32, out: *mut i32);
    fn InvalidateFramebuffer(target: u32, n: i32, l: P);
    fn InvalidateSubFramebuffer(target: u32, n: i32, l: P, x: i32, y: i32, w: i32, h: i32);
    fn MapBufferRange(target: u32, at: isize, n: isize, how: u32) -> *mut u8;
    fn UnmapBuffer(target: u32) -> u8;
    fn ReadPixels(x: i32, y: i32, w: i32, h: i32, format: u32, kind: u32, out: At);
    fn ShaderSource(s: u32, n: i32, l: *const P, len: *const i32);
    fn TexImage2D(target: u32, level: i32, inner: i32, w: i32, h: i32, border: i32, format: u32, kind: u32, data: At);
    fn TexImage3D(target: u32, level: i32, inner: i32, w: i32, h: i32, d: i32, border: i32, format: u32, kind: u32, data: At);
    fn TexSubImage2D(target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, kind: u32, data: At);
    fn TexSubImage3D(target: u32, level: i32, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32, format: u32, kind: u32, data: At);
    fn TransformFeedbackVaryings(p: u32, n: i32, l: *const P, mode: u32);
    fn Uniform1fv(l: i32, n: i32, v: P);
    fn Uniform2fv(l: i32, n: i32, v: P);
    fn Uniform3fv(l: i32, n: i32, v: P);
    fn Uniform4fv(l: i32, n: i32, v: P);
    fn Uniform1iv(l: i32, n: i32, v: P);
    fn Uniform2iv(l: i32, n: i32, v: P);
    fn Uniform3iv(l: i32, n: i32, v: P);
    fn Uniform4iv(l: i32, n: i32, v: P);
    fn Uniform1uiv(l: i32, n: i32, v: P);
    fn Uniform2uiv(l: i32, n: i32, v: P);
    fn Uniform3uiv(l: i32, n: i32, v: P);
    fn Uniform4uiv(l: i32, n: i32, v: P);
    fn UniformMatrix2fv(l: i32, n: i32, turn: u8, v: P);
    fn UniformMatrix3fv(l: i32, n: i32, turn: u8, v: P);
    fn UniformMatrix4fv(l: i32, n: i32, turn: u8, v: P);
    fn UniformMatrix2x3fv(l: i32, n: i32, turn: u8, v: P);
    fn UniformMatrix3x2fv(l: i32, n: i32, turn: u8, v: P);
    fn UniformMatrix2x4fv(l: i32, n: i32, turn: u8, v: P);
    fn UniformMatrix4x2fv(l: i32, n: i32, turn: u8, v: P);
    fn UniformMatrix3x4fv(l: i32, n: i32, turn: u8, v: P);
    fn UniformMatrix4x3fv(l: i32, n: i32, turn: u8, v: P);
    fn VertexAttribPointer(i: u32, size: i32, kind: u32, normalized: u8, stride: i32, at: At);
    fn VertexAttribIPointer(i: u32, size: i32, kind: u32, stride: i32, at: At);
    fn WaitSync(s: usize, flags: u32, time: u64);
}
