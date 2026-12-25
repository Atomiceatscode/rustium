//! OpenGL ES 3 from the graphics driver, for WebGL.
//!
//! The functions of the driver are here with types that keep callers from
//! passing it pointers that lead nowhere. What pages may do with them is
//! checked by the callers.

use std::cell::Cell;
use std::ffi::CString;
use std::rc::Rc;

pub mod glsl;
mod table;
#[cfg(windows)]
mod windows;
use table::{Table, P};

/// What a context can make and delete.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Thing {
    Buffer,
    Framebuffer,
    Program,
    Query,
    Renderbuffer,
    Sampler,
    Shader,
    Sync,
    Texture,
    TransformFeedback,
    VertexArray,
}

/// Where the bytes of a picture come from.
#[derive(Clone, Copy)]
pub enum Pixels<'a> {
    None,
    /// The caller has checked that there are as many as the call reads.
    Bytes(&'a [u8]),
    /// A place in the buffer that is bound for this.
    Buffer(usize),
}
impl Pixels<'_> {
    fn at(&self) -> usize {
        match self {
            Pixels::None => 0,
            Pixels::Bytes(b) => b.as_ptr() as usize,
            Pixels::Buffer(at) => *at,
        }
    }
}
/// A part of a texture.
#[derive(Clone, Copy, Debug)]
pub struct Part {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub w: i32,
    pub h: i32,
    pub d: i32,
}

thread_local! {
    static CURRENT: Cell<u32> = const { Cell::new(0) };
    static NEXT: Cell<u32> = const { Cell::new(1) };
}

pub struct Context {
    id: u32,
    #[cfg(windows)]
    handle: windows::Handle,
    table: Table,
    extensions: Vec<String>,
    /// What colours and depths are written to. Some drivers have only one
    /// such setting for all contexts of a thread.
    masks: Cell<([[u8; 4]; 8], u8)>,
}
impl Drop for Context {
    fn drop(&mut self) {
        // Letting go of it leaves the thread without one.
        CURRENT.set(0);
    }
}

fn c_text(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

impl Context {
    /// A context of OpenGL ES 3, if the computer has a driver for it.
    pub fn new() -> Option<Rc<Context>> {
        #[cfg(windows)]
        {
            CURRENT.set(0);
            let handle = windows::Handle::new()?;
            let id = NEXT.replace(NEXT.get() + 1);
            CURRENT.set(id);
            let mut c = Context { id, handle, table: Table::load(), extensions: Vec::new(), masks: Cell::new(([[1; 4]; 8], 1)) };
            if !c.string(0x1F02).starts_with("OpenGL ES 3") {
                return None;
            }
            c.extensions = c.string(0x1F03).split_whitespace().map(|s| s.trim_start_matches("GL_").to_string()).collect();
            Some(Rc::new(c))
        }
        #[cfg(not(windows))]
        None
    }
    /// Directs the calls of this thread to this context.
    fn enter(&self) {
        if CURRENT.get() != self.id {
            #[cfg(windows)]
            self.handle.enter();
            CURRENT.set(self.id);
            self.mask();
        }
    }
    fn mask(&self) {
        let (l, depth) = self.masks.get();
        let [r, g, b, a] = l[0];
        // SAFETY: only numbers; the context is current.
        unsafe {
            if l.iter().all(|m| *m == l[0]) {
                (self.table.ColorMask)(r, g, b, a);
            } else {
                for (i, [r, g, b, a]) in l.into_iter().enumerate() {
                    (self.table.ColorMaski)(i as u32, r, g, b, a);
                }
            }
            (self.table.DepthMask)(depth);
        }
    }
    #[allow(non_snake_case)]
    pub fn ColorMask(&self, r: u8, g: u8, b: u8, a: u8) {
        self.enter();
        self.masks.set(([[r, g, b, a]; 8], self.masks.get().1));
        self.mask();
    }
    #[allow(non_snake_case)]
    pub fn ColorMaski(&self, i: u32, r: u8, g: u8, b: u8, a: u8) {
        self.enter();
        let (mut l, depth) = self.masks.get();
        if let Some(m) = l.get_mut(i as usize) {
            *m = [r, g, b, a];
        }
        self.masks.set((l, depth));
        self.mask();
    }
    /// What is written to, to set it again later.
    pub fn masks(&self) -> ([[u8; 4]; 8], u8) {
        self.masks.get()
    }
    pub fn set_masks(&self, m: ([[u8; 4]; 8], u8)) {
        self.enter();
        self.masks.set(m);
        self.mask();
    }
    /// The colours that a buffer lets be written.
    pub fn color_mask(&self, i: usize) -> [u8; 4] {
        self.masks.get().0.get(i).copied().unwrap_or([1; 4])
    }
    #[allow(non_snake_case)]
    pub fn DepthMask(&self, on: u8) {
        self.enter();
        self.masks.set((self.masks.get().0, on));
        self.mask();
    }
    pub fn has(&self, extension: &str) -> bool {
        self.extensions.iter().any(|e| e == extension)
    }

    pub fn string(&self, what: u32) -> String {
        self.enter();
        // SAFETY: the driver gives a string that ends in zero, or null.
        unsafe {
            let p = (self.table.GetString)(what);
            if p.is_null() { String::new() } else { std::ffi::CStr::from_ptr(p as _).to_string_lossy().into_owned() }
        }
    }

    pub fn make(&self, t: Thing) -> u32 {
        self.enter();
        let f = match t {
            Thing::Buffer => self.table.GenBuffers,
            Thing::Framebuffer => self.table.GenFramebuffers,
            Thing::Query => self.table.GenQueries,
            Thing::Renderbuffer => self.table.GenRenderbuffers,
            Thing::Sampler => self.table.GenSamplers,
            Thing::Texture => self.table.GenTextures,
            Thing::TransformFeedback => self.table.GenTransformFeedbacks,
            Thing::VertexArray => self.table.GenVertexArrays,
            Thing::Program => return self.CreateProgram(),
            Thing::Shader | Thing::Sync => return 0,
        };
        let mut n = 0;
        // SAFETY: one number is written to a place for one.
        unsafe { f(1, &mut n) };
        n
    }
    pub fn delete(&self, t: Thing, name: usize) {
        self.enter();
        let f = match t {
            Thing::Buffer => self.table.DeleteBuffers,
            Thing::Framebuffer => self.table.DeleteFramebuffers,
            Thing::Query => self.table.DeleteQueries,
            Thing::Renderbuffer => self.table.DeleteRenderbuffers,
            Thing::Sampler => self.table.DeleteSamplers,
            Thing::Texture => self.table.DeleteTextures,
            Thing::TransformFeedback => self.table.DeleteTransformFeedbacks,
            Thing::VertexArray => self.table.DeleteVertexArrays,
            Thing::Program => return self.DeleteProgram(name as u32),
            Thing::Shader => return self.DeleteShader(name as u32),
            // SAFETY: the handle came from `fence`, and is deleted once.
            Thing::Sync => return unsafe { (self.table.DeleteSync)(name) },
        };
        // SAFETY: one number is read.
        unsafe { f(1, &(name as u32)) };
    }

    // ---- shaders and programs -------------------------------------------

    pub fn shader_source(&self, s: u32, text: &str) {
        self.enter();
        let (p, n) = (text.as_ptr() as P, text.len() as i32);
        // SAFETY: one string with its length.
        unsafe { (self.table.ShaderSource)(s, 1, &p, &n) }
    }
    pub fn shader(&self, s: u32, what: u32) -> i32 {
        self.enter();
        let mut v = 0;
        // SAFETY: these all give one number, as those below.
        unsafe { (self.table.GetShaderiv)(s, what, &mut v) };
        v
    }
    pub fn program(&self, p: u32, what: u32) -> i32 {
        self.enter();
        let mut v = [0; 4];
        // SAFETY: at most three numbers.
        unsafe { (self.table.GetProgramiv)(p, what, v.as_mut_ptr()) };
        v[0]
    }
    fn log(&self, name: u32, n: i32, f: unsafe extern "system" fn(u32, i32, *mut i32, *mut u8)) -> String {
        let mut out = vec![0u8; n.max(0) as usize + 1];
        let mut len = 0;
        // SAFETY: the function is told how much there is room for.
        unsafe { f(name, out.len() as i32, &mut len, out.as_mut_ptr()) };
        out.truncate(len.clamp(0, n.max(0)) as usize);
        String::from_utf8_lossy(&out).trim_end_matches('\0').to_string()
    }
    pub fn shader_log(&self, s: u32) -> String {
        let n = self.shader(s, 0x8B84);
        self.log(s, n, self.table.GetShaderInfoLog)
    }
    pub fn program_log(&self, p: u32) -> String {
        let n = self.program(p, 0x8B84);
        self.log(p, n, self.table.GetProgramInfoLog)
    }
    pub fn bind_attribute(&self, p: u32, i: u32, name: &str) {
        self.enter();
        // SAFETY: a string that ends in zero, as in the next functions.
        unsafe { (self.table.BindAttribLocation)(p, i, c_text(name).as_ptr() as P) }
    }
    pub fn attribute(&self, p: u32, name: &str) -> i32 {
        self.enter();
        // SAFETY: see above.
        unsafe { (self.table.GetAttribLocation)(p, c_text(name).as_ptr() as P) }
    }
    pub fn fragment_output(&self, p: u32, name: &str) -> i32 {
        self.enter();
        // SAFETY: see above.
        unsafe { (self.table.GetFragDataLocation)(p, c_text(name).as_ptr() as P) }
    }
    pub fn uniform(&self, p: u32, name: &str) -> i32 {
        self.enter();
        // SAFETY: see above.
        unsafe { (self.table.GetUniformLocation)(p, c_text(name).as_ptr() as P) }
    }
    pub fn uniform_block(&self, p: u32, name: &str) -> u32 {
        self.enter();
        // SAFETY: see above.
        unsafe { (self.table.GetUniformBlockIndex)(p, c_text(name).as_ptr() as P) }
    }
    pub fn uniform_indices(&self, p: u32, names: &[String]) -> Vec<u32> {
        self.enter();
        let l: Vec<CString> = names.iter().map(|n| c_text(n)).collect();
        let at: Vec<P> = l.iter().map(|n| n.as_ptr() as P).collect();
        let mut out = vec![u32::MAX; l.len()];
        // SAFETY: both lists have as many items as the function is told.
        unsafe { (self.table.GetUniformIndices)(p, l.len() as i32, at.as_ptr(), out.as_mut_ptr()) };
        out
    }
    pub fn varyings(&self, p: u32, names: &[String], mode: u32) {
        self.enter();
        let l: Vec<CString> = names.iter().map(|n| c_text(n)).collect();
        let at: Vec<P> = l.iter().map(|n| n.as_ptr() as P).collect();
        // SAFETY: see above; the driver copies the names.
        unsafe { (self.table.TransformFeedbackVaryings)(p, l.len() as i32, at.as_ptr(), mode) }
    }
    /// Name, size and type of an active attribute (0), uniform (1) or
    /// varying (2).
    pub fn active(&self, kind: u8, p: u32, i: u32) -> (String, i32, u32) {
        self.enter();
        let f = match kind {
            0 => self.table.GetActiveAttrib,
            1 => self.table.GetActiveUniform,
            _ => self.table.GetTransformFeedbackVarying,
        };
        let (mut name, mut len, mut size, mut ty) = (vec![0u8; 1100], 0, 0, 0);
        // SAFETY: the function is told how much there is room for.
        unsafe { f(p, i, name.len() as i32, &mut len, &mut size, &mut ty, name.as_mut_ptr()) };
        name.truncate(len.clamp(0, 1099) as usize);
        (String::from_utf8_lossy(&name).into_owned(), size, ty)
    }
    pub fn uniforms_info(&self, p: u32, l: &[u32], what: u32) -> Vec<i32> {
        self.enter();
        let mut out = vec![0; l.len()];
        // SAFETY: both lists have as many items as the function is told.
        unsafe { (self.table.GetActiveUniformsiv)(p, l.len() as i32, l.as_ptr(), what, out.as_mut_ptr()) };
        out
    }
    pub fn block_name(&self, p: u32, i: u32) -> String {
        self.enter();
        let (mut name, mut len) = (vec![0u8; 1100], 0);
        // SAFETY: as in `active`.
        unsafe { (self.table.GetActiveUniformBlockName)(p, i, name.len() as i32, &mut len, name.as_mut_ptr()) };
        name.truncate(len.clamp(0, 1099) as usize);
        String::from_utf8_lossy(&name).into_owned()
    }
    pub fn block_info(&self, p: u32, i: u32, what: u32) -> i32 {
        self.enter();
        let mut v = 0;
        if what != 0x8A43 {
            // SAFETY: only the list of uniforms has more than one item.
            unsafe { (self.table.GetActiveUniformBlockiv)(p, i, what, &mut v) };
        }
        v
    }
    /// The indices of the uniforms in a block.
    pub fn block_uniforms(&self, p: u32, i: u32) -> Vec<i32> {
        let n = self.block_info(p, i, 0x8A42);
        let mut out = vec![0; n.max(0) as usize];
        if !out.is_empty() {
            // SAFETY: the driver has told how many there are.
            unsafe { (self.table.GetActiveUniformBlockiv)(p, i, 0x8A43, out.as_mut_ptr()) };
        }
        out
    }
    pub fn precision(&self, kind: u32, precision: u32) -> [i32; 3] {
        self.enter();
        let (mut range, mut bits) = ([0; 2], 0);
        // SAFETY: two numbers and one.
        unsafe { (self.table.GetShaderPrecisionFormat)(kind, precision, range.as_mut_ptr(), &mut bits) };
        [range[0], range[1], bits]
    }

    // ---- uniforms and attributes ----------------------------------------

    /// Sets vectors of `n` numbers.
    pub fn uniform_f(&self, l: i32, n: usize, v: &[f32]) {
        self.enter();
        let t = &self.table;
        let f = [t.Uniform1fv, t.Uniform2fv, t.Uniform3fv, t.Uniform4fv][n - 1];
        // SAFETY: as many whole vectors as the list has; as in the next ones.
        unsafe { f(l, (v.len() / n) as i32, v.as_ptr() as P) }
    }
    pub fn uniform_i(&self, l: i32, n: usize, v: &[i32]) {
        self.enter();
        let t = &self.table;
        let f = [t.Uniform1iv, t.Uniform2iv, t.Uniform3iv, t.Uniform4iv][n - 1];
        // SAFETY: see above.
        unsafe { f(l, (v.len() / n) as i32, v.as_ptr() as P) }
    }
    pub fn uniform_u(&self, l: i32, n: usize, v: &[u32]) {
        self.enter();
        let t = &self.table;
        let f = [t.Uniform1uiv, t.Uniform2uiv, t.Uniform3uiv, t.Uniform4uiv][n - 1];
        // SAFETY: see above.
        unsafe { f(l, (v.len() / n) as i32, v.as_ptr() as P) }
    }
    /// Sets matrices of `c` columns and `r` rows.
    pub fn uniform_matrix(&self, l: i32, c: usize, r: usize, turn: bool, v: &[f32]) {
        self.enter();
        let t = &self.table;
        let f = match (c, r) {
            (2, 2) => t.UniformMatrix2fv,
            (3, 3) => t.UniformMatrix3fv,
            (4, 4) => t.UniformMatrix4fv,
            (2, 3) => t.UniformMatrix2x3fv,
            (3, 2) => t.UniformMatrix3x2fv,
            (2, 4) => t.UniformMatrix2x4fv,
            (4, 2) => t.UniformMatrix4x2fv,
            (3, 4) => t.UniformMatrix3x4fv,
            _ => t.UniformMatrix4x3fv,
        };
        // SAFETY: see above.
        unsafe { f(l, (v.len() / (c * r)) as i32, turn as u8, v.as_ptr() as P) }
    }
    pub fn get_uniform_f(&self, p: u32, l: i32) -> [f32; 16] {
        self.enter();
        let mut v = [0.0; 16];
        // SAFETY: no uniform has more than sixteen numbers.
        unsafe { (self.table.GetUniformfv)(p, l, v.as_mut_ptr()) };
        v
    }
    pub fn get_uniform_i(&self, p: u32, l: i32) -> [i32; 16] {
        self.enter();
        let mut v = [0; 16];
        // SAFETY: see above.
        unsafe { (self.table.GetUniformiv)(p, l, v.as_mut_ptr()) };
        v
    }
    pub fn get_uniform_u(&self, p: u32, l: i32) -> [u32; 16] {
        self.enter();
        let mut v = [0; 16];
        // SAFETY: see above.
        unsafe { (self.table.GetUniformuiv)(p, l, v.as_mut_ptr()) };
        v
    }
    /// Reads from a place in the bound buffer. Callers never use this
    /// without one, except with a place of 0.
    pub fn attribute_pointer(&self, i: u32, size: i32, kind: u32, normalized: bool, stride: i32, at: usize) {
        self.enter();
        // SAFETY: this is an offset, and the driver checks access.
        unsafe { (self.table.VertexAttribPointer)(i, size, kind, normalized as u8, stride, at) }
    }
    pub fn attribute_pointer_i(&self, i: u32, size: i32, kind: u32, stride: i32, at: usize) {
        self.enter();
        // SAFETY: see above.
        unsafe { (self.table.VertexAttribIPointer)(i, size, kind, stride, at) }
    }
    pub fn attribute_info(&self, i: u32, what: u32) -> [f32; 4] {
        self.enter();
        let mut v = [0.0; 4];
        // SAFETY: at most four numbers.
        unsafe { (self.table.GetVertexAttribfv)(i, what, v.as_mut_ptr()) };
        v
    }
    pub fn attribute_info_i(&self, i: u32, what: u32) -> [i32; 4] {
        self.enter();
        let mut v = [0; 4];
        // SAFETY: at most four numbers.
        unsafe { (self.table.GetVertexAttribIiv)(i, what, v.as_mut_ptr()) };
        v
    }

    // ---- drawing --------------------------------------------------------

    /// Draws with the bound buffer of indices; there must be one.
    pub fn draw_elements(&self, mode: u32, n: i32, kind: u32, at: usize, times: Option<i32>) {
        self.enter();
        // SAFETY: the place is one in a buffer, whose size is checked.
        unsafe {
            match times {
                Some(t) => (self.table.DrawElementsInstanced)(mode, n, kind, at, t),
                None => (self.table.DrawElements)(mode, n, kind, at),
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub fn draw_elements_base(&self, mode: u32, n: i32, kind: u32, at: usize, times: i32, vertex: i32, instance: u32) {
        self.enter();
        // SAFETY: see above.
        unsafe { (self.table.DrawElementsInstancedBaseVertexBaseInstance)(mode, n, kind, at, times, vertex, instance) }
    }
    pub fn draw_buffers(&self, l: &[u32]) {
        self.enter();
        // SAFETY: as many as the list has.
        unsafe { (self.table.DrawBuffers)(l.len() as i32, l.as_ptr() as P) }
    }
    pub fn clear_buffer_f(&self, buffer: u32, i: i32, v: &[f32; 4]) {
        self.enter();
        // SAFETY: at most four numbers are read; as in the next ones.
        unsafe { (self.table.ClearBufferfv)(buffer, i, v.as_ptr() as P) }
    }
    pub fn clear_buffer_i(&self, buffer: u32, i: i32, v: &[i32; 4]) {
        self.enter();
        // SAFETY: see above.
        unsafe { (self.table.ClearBufferiv)(buffer, i, v.as_ptr() as P) }
    }
    pub fn clear_buffer_u(&self, buffer: u32, i: i32, v: &[u32; 4]) {
        self.enter();
        // SAFETY: see above.
        unsafe { (self.table.ClearBufferuiv)(buffer, i, v.as_ptr() as P) }
    }
    pub fn invalidate(&self, target: u32, l: &[u32], part: Option<[i32; 4]>) {
        self.enter();
        let (n, p) = (l.len() as i32, l.as_ptr() as P);
        // SAFETY: as many as the list has.
        unsafe {
            match part {
                Some([x, y, w, h]) => (self.table.InvalidateSubFramebuffer)(target, n, p, x, y, w, h),
                None => (self.table.InvalidateFramebuffer)(target, n, p),
            }
        }
    }
    /// Reads into memory with room for what the current settings write, which
    /// the caller has worked out.
    #[allow(clippy::too_many_arguments)]
    pub fn read_pixels(&self, x: i32, y: i32, w: i32, h: i32, format: u32, kind: u32, out: &mut [u8]) {
        self.enter();
        // SAFETY: see above.
        unsafe { (self.table.ReadPixels)(x, y, w, h, format, kind, out.as_mut_ptr() as usize) }
    }
    #[allow(clippy::too_many_arguments)]
    pub fn read_pixels_to_buffer(&self, x: i32, y: i32, w: i32, h: i32, format: u32, kind: u32, at: usize) {
        self.enter();
        // SAFETY: the driver checks the size of the buffer.
        unsafe { (self.table.ReadPixels)(x, y, w, h, format, kind, at) }
    }

    // ---- buffers --------------------------------------------------------

    pub fn buffer_data(&self, target: u32, data: &[u8], usage: u32) {
        self.enter();
        // SAFETY: as many bytes as the slice has; as in the next one.
        unsafe { (self.table.BufferData)(target, data.len() as isize, data.as_ptr() as P, usage) }
    }
    pub fn buffer_sub_data(&self, target: u32, at: usize, data: &[u8]) {
        self.enter();
        // SAFETY: see above.
        unsafe { (self.table.BufferSubData)(target, at as isize, data.len() as isize, data.as_ptr() as P) }
    }
    /// Copies out of a buffer, if the driver allows it.
    pub fn read_buffer(&self, target: u32, at: usize, out: &mut [u8]) -> bool {
        self.enter();
        if out.is_empty() {
            return true;
        }
        // SAFETY: a successful mapping has as many bytes as asked for.
        unsafe {
            let p = (self.table.MapBufferRange)(target, at as isize, out.len() as isize, 1);
            if p.is_null() {
                return false;
            }
            std::ptr::copy_nonoverlapping(p, out.as_mut_ptr(), out.len());
            (self.table.UnmapBuffer)(target);
        }
        true
    }

    // ---- textures -------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn tex_image(&self, target: u32, level: i32, inner: u32, w: i32, h: i32, d: Option<i32>, format: u32, kind: u32, data: Pixels) {
        self.enter();
        // SAFETY: the caller has checked the amount of data.
        unsafe {
            match d {
                Some(d) => (self.table.TexImage3D)(target, level, inner as i32, w, h, d, 0, format, kind, data.at()),
                None => (self.table.TexImage2D)(target, level, inner as i32, w, h, 0, format, kind, data.at()),
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub fn tex_sub_image(&self, target: u32, level: i32, p: Part, deep: bool, format: u32, kind: u32, data: Pixels) {
        self.enter();
        // SAFETY: the caller has checked the amount of data.
        unsafe {
            if deep {
                (self.table.TexSubImage3D)(target, level, p.x, p.y, p.z, p.w, p.h, p.d, format, kind, data.at())
            } else {
                (self.table.TexSubImage2D)(target, level, p.x, p.y, p.w, p.h, format, kind, data.at())
            }
        }
    }
    /// `size` is that of the data; the driver checks it.
    #[allow(clippy::too_many_arguments)]
    pub fn compressed_image(&self, target: u32, level: i32, format: u32, w: i32, h: i32, d: Option<i32>, size: i32, data: Pixels) {
        self.enter();
        // SAFETY: the size given is that of the slice.
        unsafe {
            match d {
                Some(d) => (self.table.CompressedTexImage3D)(target, level, format, w, h, d, 0, size, data.at()),
                None => (self.table.CompressedTexImage2D)(target, level, format, w, h, 0, size, data.at()),
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub fn compressed_sub_image(&self, target: u32, level: i32, p: Part, deep: bool, format: u32, size: i32, data: Pixels) {
        self.enter();
        // SAFETY: see above.
        unsafe {
            if deep {
                (self.table.CompressedTexSubImage3D)(target, level, p.x, p.y, p.z, p.w, p.h, p.d, format, size, data.at())
            } else {
                (self.table.CompressedTexSubImage2D)(target, level, p.x, p.y, p.w, p.h, format, size, data.at())
            }
        }
    }
    /// Fills a level of a texture with zeros, if the driver can.
    pub fn clear_texture(&self, t: u32, level: i32, format: u32, kind: u32) {
        self.enter();
        // SAFETY: without data, everything becomes zero.
        unsafe { (self.table.ClearTexImage)(t, level, format, kind, std::ptr::null()) }
    }

    // ---- state ----------------------------------------------------------

    pub fn get_i(&self, what: u32) -> [i32; 4] {
        let l = self.get_list(what, 4);
        [l[0], l[1], l[2], l[3]]
    }
    /// The first `n` numbers. The list of compressed formats is the only one
    /// that can be longer than what there is room for here.
    pub fn get_list(&self, what: u32, n: usize) -> Vec<i32> {
        self.enter();
        let mut v = vec![0; n.max(1024)];
        // SAFETY: no driver has a list as long as that.
        unsafe { (self.table.GetIntegerv)(what, v.as_mut_ptr()) };
        v.truncate(n);
        v
    }
    pub fn get_f(&self, what: u32) -> [f32; 4] {
        self.enter();
        let mut v = [0.0; 1024];
        // SAFETY: see above; as in the next ones.
        unsafe { (self.table.GetFloatv)(what, v.as_mut_ptr()) };
        [v[0], v[1], v[2], v[3]]
    }
    pub fn get_b(&self, what: u32) -> [bool; 4] {
        self.enter();
        let mut v = [0u8; 1024];
        // SAFETY: see above.
        unsafe { (self.table.GetBooleanv)(what, v.as_mut_ptr()) };
        [v[0] != 0, v[1] != 0, v[2] != 0, v[3] != 0]
    }
    pub fn get_i64(&self, what: u32) -> i64 {
        self.enter();
        let mut v = [0; 1024];
        // SAFETY: see above.
        unsafe { (self.table.GetInteger64v)(what, v.as_mut_ptr()) };
        v[0]
    }
    pub fn get_indexed(&self, what: u32, i: u32) -> [i32; 4] {
        self.enter();
        let mut v = [0; 4];
        // SAFETY: at most four numbers.
        unsafe { (self.table.GetIntegeri_v)(what, i, v.as_mut_ptr()) };
        v
    }
    pub fn buffer_info(&self, target: u32, what: u32) -> i32 {
        self.enter();
        let mut v = [0; 2];
        // SAFETY: one number, as in the next ones.
        unsafe { (self.table.GetBufferParameteriv)(target, what, v.as_mut_ptr()) };
        v[0]
    }
    pub fn attachment(&self, target: u32, at: u32, what: u32) -> i32 {
        self.enter();
        let mut v = [0; 2];
        // SAFETY: see above.
        unsafe { (self.table.GetFramebufferAttachmentParameteriv)(target, at, what, v.as_mut_ptr()) };
        v[0]
    }
    pub fn renderbuffer_info(&self, what: u32) -> i32 {
        self.enter();
        let mut v = [0; 2];
        // SAFETY: see above.
        unsafe { (self.table.GetRenderbufferParameteriv)(0x8D41, what, v.as_mut_ptr()) };
        v[0]
    }
    pub fn samples(&self, target: u32, format: u32) -> Vec<i32> {
        self.enter();
        let mut n = 0;
        // SAFETY: one number, and then as many as that says.
        unsafe {
            (self.table.GetInternalformativ)(target, format, 0x9380, 1, &mut n);
            let mut l = vec![0; n.clamp(0, 64) as usize];
            if !l.is_empty() {
                (self.table.GetInternalformativ)(target, format, 0x80A9, l.len() as i32, l.as_mut_ptr());
            }
            l
        }
    }
    pub fn tex_info(&self, target: u32, what: u32) -> f32 {
        self.enter();
        let mut v = [0.0; 4];
        // SAFETY: at most four numbers.
        unsafe { (self.table.GetTexParameterfv)(target, what, v.as_mut_ptr()) };
        v[0]
    }
    pub fn sampler_info(&self, s: u32, what: u32) -> f32 {
        self.enter();
        let mut v = [0.0; 4];
        // SAFETY: at most four numbers.
        unsafe { (self.table.GetSamplerParameterfv)(s, what, v.as_mut_ptr()) };
        v[0]
    }
    pub fn query_info(&self, q: u32, what: u32) -> u64 {
        self.enter();
        // SAFETY: one number.
        unsafe {
            if self.has("EXT_disjoint_timer_query") {
                let mut v = 0;
                (self.table.GetQueryObjectui64v)(q, what, &mut v);
                v
            } else {
                let mut v = 0;
                (self.table.GetQueryObjectuiv)(q, what, &mut v);
                v as u64
            }
        }
    }

    // ---- fences ---------------------------------------------------------

    pub fn fence(&self) -> usize {
        self.enter();
        // SAFETY: these are the only arguments there are.
        unsafe { (self.table.FenceSync)(0x9117, 0) }
    }
    /// `s` must be from `fence`, as in the next two.
    pub fn sync_info(&self, s: usize, what: u32) -> i32 {
        self.enter();
        let (mut v, mut n) = (0, 0);
        // SAFETY: one number.
        unsafe { (self.table.GetSynciv)(s, what, 1, &mut n, &mut v) };
        v
    }
    pub fn client_wait(&self, s: usize, flags: u32, time: u64) -> u32 {
        self.enter();
        // SAFETY: a valid fence.
        unsafe { (self.table.ClientWaitSync)(s, flags, time) }
    }
    pub fn wait(&self, s: usize) {
        self.enter();
        // SAFETY: a valid fence.
        unsafe { (self.table.WaitSync)(s, 0, u64::MAX) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Computers without a driver have nothing to test.
    #[test]
    fn clears_and_reads() {
        let Some(g) = Context::new() else { return };
        let (t, f) = (g.make(Thing::Texture), g.make(Thing::Framebuffer));
        g.BindTexture(0x0DE1, t);
        g.tex_image(0x0DE1, 0, 0x1908, 2, 2, None, 0x1908, 0x1401, Pixels::Bytes(&[9; 16]));
        g.BindFramebuffer(0x8D40, f);
        g.FramebufferTexture2D(0x8D40, 0x8CE0, 0x0DE1, t, 0);
        assert_eq!(g.CheckFramebufferStatus(0x8D40), 0x8CD5);
        let mut out = [0; 16];
        g.read_pixels(0, 0, 2, 2, 0x1908, 0x1401, &mut out);
        assert_eq!(out, [9; 16]);
        g.ClearColor(1.0, 0.0, 0.0, 1.0);
        g.Clear(0x4000);
        g.read_pixels(0, 0, 2, 2, 0x1908, 0x1401, &mut out);
        assert_eq!(out[..4], [255, 0, 0, 255]);
        assert_eq!(g.GetError(), 0);
    }
}
