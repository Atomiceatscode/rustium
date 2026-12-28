//! Textures, renderbuffers, framebuffers, and the pictures that go in and out
//! of them.

use super::pixels::{channels, fits, from_rgba, pixel_size, plain_format, premultiply};
use super::*;
use rustium_dom::quick::HashMap;

/// The targets that each unit has a texture for.
pub(super) const TARGETS: [u32; 4] = [TEXTURE_2D, 0x8513, 0x806F, 0x8C1A];

/// Which of them a type of sampler reads.
pub(super) fn place(sampler: u32) -> usize {
    match sampler {
        0x8B60 | 0x8DC5 | 0x8DCC | 0x8DD4 => 1,
        0x8B5F | 0x8DCB | 0x8DD3 => 2,
        0x8DC1 | 0x8DC4 | 0x8DCF | 0x8DD7 => 3,
        _ => 0,
    }
}

/// A picture of a texture, or of a renderbuffer.
#[derive(Clone, Copy, Debug)]
pub(super) struct Level {
    w: i32,
    h: i32,
    d: i32,
    inner: u32,
    kind: u32,
    /// Of renderbuffers with several for each pixel.
    samples: i32,
}

/// What is known about a texture, sampler or framebuffer.
#[derive(Default)]
pub(super) struct Info {
    /// By face and number.
    levels: HashMap<(u32, i32), Level>,
    /// Levels of a texture whose size cannot change any more.
    frozen: i32,
    settings: HashMap<u32, i32>,
    /// For framebuffers: where, which level, and which face or layer.
    attached: Vec<(u32, i32, u32)>,
    /// And how many layers, for those that several views are drawn to.
    views: Vec<(u32, i32)>,
}
impl Info {
    pub fn setting(&self, name: u32) -> i32 {
        self.settings.get(&name).copied().unwrap_or(match name {
            0x2801 => 0x2702,
            0x2800 => 0x2601,
            0x2802 | 0x2803 | 0x8072 => 0x2901,
            0x813D => 1000,
            _ => 0,
        })
    }
    pub fn set(&mut self, name: u32, v: i32) {
        self.settings.insert(name, v);
    }
    pub fn level_at(&self, at: u32) -> i32 {
        self.attached.iter().find(|a| a.0 == at).map_or(0, |a| a.1)
    }
    pub fn reads_level(&self, i: i32, min: Option<i32>, target: u32) -> bool {
        let base = self.base();
        if self.frozen == 0 && base > self.setting(0x813D) {
            return false;
        }
        if min.unwrap_or(self.setting(0x2801)) < 0x2700 {
            return i == base;
        }
        // Textures without all of their levels are read as black.
        let top = if self.frozen > 0 { self.frozen - 1 } else { self.top(target) };
        i >= base && i <= top.min(self.setting(0x813D).max(base)) && (self.frozen > 0 || self.has_part(top, target))
    }
    /// The first level that is read.
    fn base(&self) -> i32 {
        let base = self.setting(0x813C);
        if self.frozen > 0 { base.clamp(0, self.frozen - 1) } else { base }
    }
    /// Whether a level belongs to what is read, with all others there as well.
    fn has_part(&self, level: i32, target: u32) -> bool {
        let base = self.base();
        if self.frozen > 0 {
            return true;
        }
        if base > self.setting(0x813D) {
            return false;
        }
        let Some(first) = self.levels.get(&(0, base)) else { return false };
        let (deep, top) = (target == 0x806F, self.top(target));
        let half = |n: i32, k: i32| (n >> (k - base)).max(1);
        let right = |k: i32| {
            (0..if target == 0x8513 { 6 } else { 1 }).all(|face| {
                let size = (half(first.w, k), half(first.h, k), if deep { half(first.d, k) } else { first.d });
                self.levels.get(&(face, k)).is_some_and(|l| (l.w, l.h, l.d) == size && l.inner == first.inner)
            })
        };
        level == base && (target != 0x8513 || right(base)) || level > base && level <= top && (base..=top).all(right)
    }
    /// The last level that mipmaps have.
    fn top(&self, target: u32) -> i32 {
        let base = self.base();
        let Some(first) = self.levels.get(&(0, base)) else { return base };
        let size = first.w.max(first.h).max(if target == 0x806F { first.d } else { 1 }).max(1);
        (base + 31 - size.leading_zeros() as i32).min(self.setting(0x813D))
    }
    /// Whether a type of sampler can read this: floats, whole numbers, or
    /// comparisons with depths.
    pub fn suits(&self, kind: u32, sampler: Option<&Obj>) -> bool {
        let Some(l) = self.levels.get(&(0, self.base())) else { return true };
        let compares = match sampler {
            Some(s) => s.texture.borrow().setting(0x884C),
            None => self.setting(0x884C),
        } == 0x884E;
        let stencil = has_stencil(l.inner) && self.setting(0x90EA) == 0x1901;
        let depth = has_depth(l.inner) && !stencil;
        let (whole, sort) = plain_format(l.inner);
        let whole = matches!(whole, 0x8D94 | 0x8228 | 0x8D98 | 0x8D99);
        match kind {
            0x8B62 | 0x8DC4 | 0x8DC5 => depth && compares,
            0x8DCA..=0x8DCF => whole && sort == 0x1404,
            0x8DD2..=0x8DD7 => stencil || whole && sort == 0x1405,
            _ => !whole && !stencil && !(depth && compares),
        }
    }
    /// Whether it can be read by the rules that the driver does not have.
    pub fn complete(&self, g: &Gl, sampler: Option<&Obj>) -> bool {
        let Some(l) = self.levels.get(&(0, self.base())) else { return true };
        let given = sampler.map(|s| s.texture.borrow());
        let of = |n: u32| given.as_ref().map_or_else(|| self.setting(n), |s| s.setting(n));
        let min = of(0x2801);
        let odd = |n: i32| n & (n - 1) != 0;
        if !g.two && (odd(l.w) || odd(l.h)) && (min >= 0x2700 || of(0x2802) != 0x812F || of(0x2803) != 0x812F) {
            return false;
        }
        let smooth = !matches!(min, 0x2600 | 0x2700) || of(0x2800) != 0x2600;
        if g.two && smooth {
            let whole = matches!(plain_format(l.inner).0, 0x8D94 | 0x8228 | 0x8D98 | 0x8D99);
            let stencil = has_stencil(l.inner) && self.setting(0x90EA) == 0x1901;
            if whole || stencil || has_depth(l.inner) && of(0x884C) != 0x884E {
                return false;
            }
        }
        let float = match l.kind {
            FLOAT => !matches!(l.inner, 0x8C3A | 0x8C3D | 0x881A | 0x881B | 0x822D | 0x822F | 0x8051 | 0x8058) && !g.on("OES_texture_float_linear"),
            0x8D61 => !g.on("OES_texture_half_float_linear"),
            _ => false,
        };
        !(smooth && float)
    }
}

fn has_depth(inner: u32) -> bool {
    matches!(inner, 0x1902 | 0x81A5..=0x81A7 | 0x8CAC | 0x84F9 | 0x88F0 | 0x8CAD)
}
fn has_stencil(inner: u32) -> bool {
    matches!(inner, 0x84F9 | 0x88F0 | 0x8CAD | 0x8D48)
}
/// Whether WebGL 2 can draw colours of a format.
fn drawable(g: &Gl, inner: u32) -> bool {
    match inner {
        0x1907 | 0x1908 | 0x8229 | 0x822B | 0x8051 | 0x8058 | 0x8D62 | 0x8056 | 0x8057 | 0x8059 | 0x906F | 0x8C43 => true,
        0x8231..=0x823C | 0x8D70 | 0x8D76 | 0x8D7C | 0x8D82 | 0x8D88 | 0x8D8E => true,
        0x822D | 0x822F | 0x881A => g.on("EXT_color_buffer_float") || g.on("EXT_color_buffer_half_float"),
        0x822E | 0x8230 | 0x8814 | 0x8C3A => g.on("EXT_color_buffer_float"),
        0x8F94 | 0x8F95 | 0x8F97 => g.on("EXT_render_snorm"),
        0x822A | 0x822C | 0x805B => g.on("EXT_texture_norm16"),
        0x8F98 | 0x8F99 | 0x8F9B => g.on("EXT_texture_norm16") && g.on("EXT_render_snorm"),
        _ => false,
    }
}

/// A black texture for units whose own cannot be read.
pub(super) fn black(g: &Gl, i: usize) -> u32 {
    let mut l = g.black.borrow_mut();
    if l[i] == 0 {
        let c = g.g();
        l[i] = c.make(Thing::Texture);
        c.BindTexture(TARGETS[i], l[i]);
        let faces = if i == 1 { 0x8515..0x851B } else { TARGETS[i]..TARGETS[i] + 1 };
        g.writing_plainly(|| {
            for f in faces.clone() {
                c.tex_image(f, 0, 0x1908, 1, 1, (i > 1).then_some(1), 0x1908, 0x1401, Pixels::Bytes(&[0, 0, 0, 255]));
            }
        });
        c.TexParameteri(TARGETS[i], 0x2801, 0x2600);
    }
    l[i]
}

/// Which target a face or target belongs to, and the number of the face.
fn split(g: &Gl, target: u32, deep: bool) -> R<(usize, u32)> {
    match target {
        TEXTURE_2D if !deep => Ok((0, 0)),
        0x8515..=0x851A if !deep => Ok((1, target - 0x8515)),
        0x806F if deep && g.two => Ok((2, 0)),
        0x8C1A if deep && g.two => Ok((3, 0)),
        _ => Err(BAD_ENUM),
    }
}
fn whole(g: &Gl, target: u32) -> R<usize> {
    let i = TARGETS.iter().position(|t| *t == target).ok_or(BAD_ENUM)?;
    check(i < 2 || g.two, BAD_ENUM)?;
    Ok(i)
}
fn bound(g: &Gl, i: usize) -> R<Rc<Obj>> {
    let s = g.st.borrow();
    s.units[s.active][i].as_ref().map(|h| h.1.clone()).ok_or(BAD_OPERATION)
}

/// Moves what the driver complains about to the list of errors.
fn collect(g: &Gl) {
    let c = g.g();
    for _ in 0..8 {
        match c.GetError() {
            0 => break,
            code => g.fail(code),
        }
    }
}
/// Runs `f`, and tells whether the driver was content.
fn trying(g: &Gl, f: impl FnOnce(&Context)) -> bool {
    collect(g);
    let c = g.g();
    f(&c);
    match c.GetError() {
        0 => true,
        code => {
            g.fail(code);
            false
        }
    }
}

/// Whether the format of a compressed picture may be used.
fn compressed(g: &Gl, format: u32) -> bool {
    let name = match format {
        0x83F0..=0x83F3 => "WEBGL_compressed_texture_s3tc",
        0x8C4C..=0x8C4F => "WEBGL_compressed_texture_s3tc_srgb",
        0x9270..=0x9279 => "WEBGL_compressed_texture_etc",
        0x93B0..=0x93BD | 0x93D0..=0x93DD => "WEBGL_compressed_texture_astc",
        0x8E8C..=0x8E8F => "EXT_texture_compression_bptc",
        0x8DBB..=0x8DBE => "EXT_texture_compression_rgtc",
        0x8D64 => "WEBGL_compressed_texture_etc1",
        _ => return false,
    };
    g.on(name)
}
/// Whether a format has blocks of four by four pixels that pictures have to
/// be made of.
fn in_blocks(format: u32) -> bool {
    matches!(format, 0x83F0..=0x83F3 | 0x8C4C..=0x8C4F | 0x8E8C..=0x8E8F | 0x8DBB..=0x8DBE)
}
fn is_compressed(format: u32) -> bool {
    in_blocks(format) || matches!(format, 0x9270..=0x9279 | 0x93B0..=0x93BD | 0x93D0..=0x93DD | 0x8D64)
}

/// Checks format and type by the rules of WebGL 1, whose textures take any
/// that extensions allow.
fn check_one(g: &Gl, format: u32, kind: u32) -> R {
    let depth = g.on("WEBGL_depth_texture");
    let known = match format {
        0x1906..=0x190A => true,
        0x8C40 | 0x8C42 => g.on("EXT_sRGB"),
        0x1902 | 0x84F9 => depth,
        _ => false,
    };
    check(known, BAD_ENUM)?;
    let known = match kind {
        0x1401 | 0x8363 | 0x8033 | 0x8034 => true,
        FLOAT => g.on("OES_texture_float"),
        0x8D61 => g.on("OES_texture_half_float"),
        0x1403 | 0x1405 | 0x84FA => depth,
        _ => false,
    };
    check(known, BAD_ENUM)?;
    let fine = match kind {
        0x8363 => format == 0x1907,
        0x8033 | 0x8034 => format == 0x1908,
        0x1403 | 0x1405 => format == 0x1902,
        0x84FA => format == 0x84F9,
        0x1401 => !matches!(format, 0x1902 | 0x84F9),
        _ => (0x1906..=0x190A).contains(&format),
    };
    check(fine, BAD_OPERATION)
}
/// What the driver of OpenGL ES 3 is told for textures of WebGL 1.
fn sized(g: &Gl, inner: u32, format: u32, kind: u32) -> (u32, u32, u32) {
    if g.two {
        return (inner, format, kind);
    }
    match (format, kind) {
        (0x1908, FLOAT) => (0x8814, format, kind),
        (0x1907, FLOAT) => (0x8815, format, kind),
        (0x1908, 0x8D61) => (0x881A, format, 0x140B),
        (0x1907, 0x8D61) => (0x881B, format, 0x140B),
        (0x8C42, _) => (0x8C43, 0x1908, kind),
        (0x8C40, _) => (0x8C41, 0x1907, kind),
        _ => (inner, format, kind),
    }
}
/// Whether the driver finds a sized format where WebGL has none.
fn foreign(g: &Gl, inner: u32) -> bool {
    match inner {
        0x822A | 0x822C | 0x8054 | 0x805B | 0x8F98..=0x8F9B => !g.on("EXT_texture_norm16"),
        0x1903 | 0x8227 | 0x8D94 | 0x8228 | 0x8D98 | 0x8D99 | 0x8C40 | 0x8C42 => true,
        0x8D48 | 0x80E1 | 0x93A1 | 0x8FBD | 0x8FBE | 0x1901 => true,
        0x83F0..=0x83F3 | 0x8C4C..=0x8C4F | 0x9270..=0x9279 | 0x93B0..=0x93DD | 0x8E8C..=0x8E8F | 0x8DBB..=0x8DBE | 0x8D64 => true,
        _ => false,
    }
}

fn foreign_picture(vm: &mut Vm) -> Fail {
    Fail::Js(dom_error(vm, "SecurityError", "The image element contains cross-origin data, and may not be loaded."))
}

/// `glTex(context, sub, deep, target, level, inner, x, y, z, w, h, d, format,
/// type, how, source, offset, sourceWidth, sourceHeight)`. The source is a
/// view (`how` 0), a place in a buffer (1), an element or canvas (2), the
/// bytes of `ImageData` (3), or an `ImageBitmap` (4). A width of -1 is that of
/// the source.
pub(super) fn tex(vm: &mut Vm, g: &Gl, a: &[Value]) -> R {
    let (sub, deep) = (b(vm, a, 1) != 0, b(vm, a, 2) != 0);
    let mut v = [0; 12];
    for (i, v) in v.iter_mut().enumerate() {
        *v = n(vm, a, i + 3)?;
    }
    let [target, level, inner, x, y, z, mut w, mut h, d, format, kind, how] = v;
    let (target, inner, format, kind) = (target as u32, inner as u32, format as u32, kind as u32);
    let source = arg(a, 15);
    // What an element shows comes first, as getting it can throw.
    let mut picture: Option<(i32, i32, Vec<u8>)> = None;
    let (flip, multiply) = {
        let s = g.st.borrow();
        (s.flip && how != 4, s.premultiply)
    };
    let (i, face) = split(g, target, deep)?;
    let t = match bound(g, i) {
        Err(e) if how == 2 => {
            // Pictures of others are errors first of all.
            return Err(match canvas::image_source(vm, source, false)? {
                Some((_, false)) => foreign_picture(vm),
                _ => e,
            });
        }
        t => t?,
    };
    if !g.two {
        check_one(g, format, kind)?;
        if !sub {
            check(inner == format, BAD_OPERATION)?;
        }
    } else {
        check(channels(format).is_some() && pixel_size(format, kind).is_some() && kind != 0x8D61, BAD_ENUM)?;
        check(sub || !foreign(g, inner), BAD_VALUE)?;
        if !sub && inner != format && matches!(inner, 0x1906..=0x190A) {
            return Err(BAD_OPERATION);
        }
        // Formats without a size are for bytes only.
        if !sub && matches!(inner, 0x1906..=0x190A) {
            check(kind == 0x1401 || inner == 0x1907 && kind == 0x8363 || inner == 0x1908 && matches!(kind, 0x8033 | 0x8034), BAD_OPERATION)?;
        }
        check(how < 2 || format != 0x8D99 || kind != 0x8368, BAD_ENUM)?;
    }
    check(level >= 0, BAD_VALUE)?;
    if !g.two && matches!(format, 0x1902 | 0x84F9) {
        check(target == TEXTURE_2D && level == 0 && !sub && source.is_nullish() && how < 2, BAD_OPERATION)?;
    }
    let pixel = pixel_size(format, kind).map_or(4, |p| p.0);
    if how >= 2 {
        if g.st.borrow().buffer(UNPACK).is_some() {
            return Err(BAD_OPERATION);
        }
        check(channels(format).is_some() && !matches!(format, 0x1902 | 0x84F9 | 0x1901), BAD_OPERATION)?;
        let skip = if g.two { g.st.borrow().unpack } else { Store::default() };
        let (sw, sh, rgba) = if how == 3 {
            let bytes = vm.view_bytes(source).unwrap_or_default();
            (n(vm, a, 17)?, n(vm, a, 18)?, std::sync::Arc::new(bytes.as_chunks::<4>().0.to_vec()))
        } else {
            let Some((b, clean)) = canvas::image_source(vm, source, false)? else { return Ok(()) };
            if !clean {
                return Err(foreign_picture(vm));
            }
            let b = canvas::in_pixels(vm, b, source);
            // Some want the numbers in the file, whatever colours they mean.
            let as_written = match &b.wide {
                Some(rustium_paint::Wide::File(f)) if how == 2 && !multiply && g.st.borrow().color_space == 0 => crate::fetcher::unconverted(f),
                _ => None,
            };
            let as_written = as_written.filter(|l| l.len() == b.width as usize * b.height as usize);
            let l = if let Some(l) = as_written {
                l.into()
            } else if how == 4 && b.exact.is_none() || how == 2 && multiply { b.pixels.clone().into() } else { crate::fetcher::exact_pixels(&b) };
            (b.width as i32, b.height as i32, l)
        };
        let all = w < 0;
        if all {
            (w, h) = (sw, sh);
        }
        check(w >= 0 && h >= 0 && d >= 0, BAD_VALUE)?;
        let (left, top) = if all { (0, 0) } else { (skip.skip[0], skip.skip[1]) };
        let tall = if skip.rows > 0 && deep { skip.rows } else { h };
        let first = if deep { skip.skip[2] } else { 0 };
        check(left as i64 + w as i64 <= sw as i64, BAD_OPERATION)?;
        check(top as i64 + (first as i64 + d as i64 - 1) * tall as i64 + h as i64 <= sh as i64, BAD_OPERATION)?;
        let at = |z: i32, y: i32| {
            // The picture is turned over as a whole, before a part is taken.
            let row = top + (first + z) * tall + y;
            let row = if flip { sh - 1 - row } else { row };
            (row * sw + left) as usize
        };
        let rows = (0..d).flat_map(|z| (0..h).map(move |y| (z, y)));
        let count = (w * h * d) as usize;
        let list = rows.clone().flat_map(|(z, y)| rgba[at(z, y)..at(z, y) + w as usize].iter().copied());
        let wide = {
            let s = g.st.borrow();
            s.wide[0] && s.color_space != 0
        };
        let m = |c: u8, a: u8| ((c as u32 * a as u32 + 127) / 255) as u8;
        // Neighbours are often the same.
        let mut last = ([0; 4], [0; 4]);
        let list = list.map(move |mut p: [u8; 4]| {
            if wide {
                if last.0 != p {
                    last.0 = p;
                    super::pixels::to_wide(&mut p, false);
                    last.1 = p;
                }
                return last.1;
            }
            p
        });
        let plain = move |[r, g, b, a]: [u8; 4]| if how == 3 && multiply { [m(r, a), m(g, a), m(b, a), a] } else { [r, g, b, a] };
        let as_is = kind == 0x1401 && !wide && !(how == 3 && multiply);
        let bytes = if as_is && format == 0x1908 {
            // What is there row by row is what is wanted.
            let mut l = Vec::with_capacity(count * 4);
            rows.clone().for_each(|(z, y)| l.extend_from_slice(rgba[at(z, y)..at(z, y) + w as usize].as_flattened()));
            l
        } else if as_is && format == 0x1907 {
            let mut l = vec![0; count * 3];
            let all = rows.clone().flat_map(|(z, y)| &rgba[at(z, y)..at(z, y) + w as usize]);
            l.as_chunks_mut::<3>().0.iter_mut().zip(all).for_each(|(o, p)| *o = [p[0], p[1], p[2]]);
            l
        } else {
            from_rgba(list.map(plain), count, format, kind)
        };
        picture = Some((w, h, bytes));
    }
    check(w >= 0 && h >= 0 && d >= 0, BAD_VALUE)?;
    if !g.two && level > 0 && !sub {
        check(w & (w - 1) == 0 && h & (h - 1) == 0, BAD_VALUE)?;
    }
    if !sub {
        check(t.texture.borrow().frozen == 0, BAD_OPERATION)?;
    }
    if sub {
        let l = t.texture.borrow().levels.get(&(face, level)).copied();
        let Some(l) = l else { return Err(BAD_OPERATION) };
        check(x >= 0 && y >= 0 && z >= 0, BAD_VALUE)?;
        check(x as i64 + w as i64 <= l.w as i64 && y as i64 + h as i64 <= l.h as i64 && z as i64 + d as i64 <= l.d as i64, BAD_VALUE)?;
        if !g.two {
            check(l.inner == format && l.kind == kind, BAD_OPERATION)?;
        } else {
            check(!is_compressed(l.inner), BAD_OPERATION)?;
        }
    }
    let (inner_, format_, kind_) = sized(g, inner, format, kind);
    let part = Part { x, y, z, w, h, d };
    let send = |c: &Context, p: Pixels| {
        if sub {
            c.tex_sub_image(target, level, part, deep, format_, kind_, p);
        } else {
            c.tex_image(target, level, inner_, w, h, deep.then_some(d), format_, kind_, p);
        }
    };
    let packer = id_of(&g.st.borrow().buffer(UNPACK));
    let fine = if let Some((.., bytes)) = &picture {
        trying(g, |c| g.writing_plainly(|| send(c, Pixels::Bytes(bytes))))
    } else if how == 1 {
        check(packer != 0, BAD_OPERATION)?;
        let at = long(vm, a, 15)?;
        check(at >= 0, BAD_VALUE)?;
        check(!flip && !multiply, BAD_OPERATION)?;
        if let Some((_, b)) = g.st.borrow().buffer(UNPACK) {
            check(!buffers::also_recorded(g, &b), BAD_OPERATION)?;
        }
        let (size, unpack) = {
            let s = g.st.borrow();
            (s.buffer(UNPACK).map_or(0, |b| b.1.size.get()), s.unpack)
        };
        let unpack = if deep { unpack } else { Store { rows: 0, skip: [unpack.skip[0], unpack.skip[1], 0], ..unpack } };
        check(unpack.fits(w, h, deep), BAD_OPERATION)?;
        check(at as u64 + unpack.needed(w, h, d, pixel) <= size as u64, BAD_OPERATION)?;
        check(at as u64 % pixel_size(format, kind).map_or(1, |p| p.1) as u64 == 0, BAD_OPERATION)?;
        let (row, layer) = unpack.strides(w, h, pixel);
        if w == 0 || h == 0 || d == 0 || row == w as u64 * pixel as u64 {
            trying(g, |c| send(c, Pixels::Buffer(at as usize)))
        } else {
            // Drivers want room for the end of the last row, too.
            let mut fine = true;
            if !sub {
                fine = trying(g, |c| g.writing_plainly(|| c.tex_image(target, level, inner_, w, h, deep.then_some(d), format_, kind_, Pixels::None)));
            }
            let put = |c: &Context, z0: i32, y0: i32, h: i32, d: i32, at: u64| {
                if h > 0 && d > 0 {
                    let part = Part { x, y: y + y0, z: z + z0, w, h, d };
                    c.tex_sub_image(target, level, part, deep, format_, kind_, Pixels::Buffer(at as usize));
                }
            };
            fine && trying(g, |c| {
                let last = at as u64 + (d as u64 - 1) * layer;
                put(c, 0, 0, h, d - 1, at as u64);
                put(c, d - 1, 0, h - 1, 1, last);
                store(c, true, &Store { align: 1, ..Store::default() });
                put(c, d - 1, h - 1, 1, 1, last + unpack.start(w, h, pixel) + (h as u64 - 1) * row);
                store(c, true, &g.st.borrow().unpack);
            })
        }
    } else if source.is_nullish() {
        check(!sub, BAD_VALUE)?;
        check(packer == 0, BAD_OPERATION)?;
        let fine = trying(g, |c| send(c, Pixels::None));
        if fine && w > 0 && h > 0 && d > 0 {
            let c = g.g();
            if i != 1 && c.has("EXT_clear_texture") {
                let (f, k) = if inner_ == format_ { (format_, kind_) } else { plain_format(inner_) };
                c.clear_texture(t.id(), level, f, k);
                c.GetError();
            } else {
                let zero = vec![0; w as usize * h as usize * d as usize * pixel];
                g.writing_plainly(|| c.tex_sub_image(target, level, Part { x: 0, y: 0, z: 0, w, h, d }, deep, format_, kind_, Pixels::Bytes(&zero)));
            }
        }
        fine
    } else {
        check(packer == 0 && !(deep && (flip || multiply)), BAD_OPERATION)?;
        let view = source.as_obj().and_then(|o| vm.elem_type(o));
        let float_depth = kind == 0x8DAD;
        check(!float_depth && fits(kind, view), BAD_OPERATION)?;
        let start = long(vm, a, 16)?;
        let (o, r) = part_of_view(vm, source, start, 0).map_err(|_| BAD_OPERATION)?;
        let unpack = g.st.borrow().unpack;
        let unpack = if deep { unpack } else { Store { rows: 0, skip: [unpack.skip[0], unpack.skip[1], 0], ..unpack } };
        check(!g.two || unpack.fits(w, h, deep), BAD_OPERATION)?;
        let need = unpack.needed(w, h, d, pixel);
        check(need <= r.len() as u64, BAD_OPERATION)?;
        let bytes = vm.bytes(o).and_then(|b| b.get(r)).unwrap_or_default();
        if (flip || multiply) && need > 0 {
            let mut l = unpack.tight(bytes, (w, h, d), pixel, flip);
            if multiply {
                premultiply(&mut l, format, kind);
            }
            trying(g, |c| g.writing_plainly(|| send(c, Pixels::Bytes(&l))))
        } else if need == 0 {
            trying(g, |c| send(c, Pixels::None))
        } else {
            trying(g, |c| send(c, Pixels::Bytes(bytes)))
        }
    };
    if fine && !sub {
        t.texture.borrow_mut().levels.insert((face, level), Level { w, h, d, inner, kind, samples: 0 });
    }
    Ok(())
}

/// `glCompressed(context, sub, deep, target, level, format, x, y, z, w, h, d,
/// border, source or place, start or size, length)`
pub(super) fn compressed_tex(vm: &mut Vm, g: &Gl, a: &[Value]) -> R {
    let (sub, deep) = (b(vm, a, 1) != 0, b(vm, a, 2) != 0);
    let mut v = [0; 10];
    for (i, v) in v.iter_mut().enumerate() {
        *v = n(vm, a, i + 3)?;
    }
    let [target, level, format, x, y, z, w, h, d, border] = v;
    let (target, format) = (target as u32, format as u32);
    let source = arg(a, 13);
    if vm.view_range(source).is_none() && !(g.two && matches!(source, Value::Num(_))) {
        return Err(wrong(vm, 6, "ArrayBufferView"));
    }
    let (i, face) = split(g, target, deep)?;
    let t = bound(g, i)?;
    check(compressed(g, format), BAD_ENUM)?;
    check(border == 0 && level >= 0 && w >= 0 && h >= 0 && d >= 0, BAD_VALUE)?;
    let packer = g.st.borrow().buffer(UNPACK);
    let part = Part { x, y, z, w, h, d };
    if sub {
        let l = t.texture.borrow().levels.get(&(face, level)).copied();
        let Some(l) = l else { return Err(BAD_OPERATION) };
        check(l.inner == format && format != 0x8D64, BAD_OPERATION)?;
        check(x >= 0 && y >= 0 && z >= 0, BAD_VALUE)?;
        check(x as i64 + w as i64 <= l.w as i64 && y as i64 + h as i64 <= l.h as i64 && z as i64 + d as i64 <= l.d as i64, BAD_VALUE)?;
        if in_blocks(format) {
            let fine = |at: i32, n: i32, all: i32| at % 4 == 0 && (n % 4 == 0 || at + n == all);
            check(fine(x, w, l.w) && fine(y, h, l.h), BAD_OPERATION)?;
        }
    } else {
        if in_blocks(format) {
            if !g.two && level > 0 {
                check(w & (w - 1) == 0 && h & (h - 1) == 0, BAD_VALUE)?;
            }
            // The first level that it would belong to has whole blocks.
            let fine = |n: i32| (n as i64) << level.min(16) & 3 == 0;
            check(fine(w) && fine(h), BAD_OPERATION)?;
        }
        check(t.texture.borrow().frozen == 0, BAD_OPERATION)?;
    }
    let send = |c: &Context, size: i32, p: Pixels| {
        if sub {
            c.compressed_sub_image(target, level, part, deep, format, size, p);
        } else {
            c.compressed_image(target, level, format, w, h, deep.then_some(d), size, p);
        }
    };
    let fine = if vm.view_range(source).is_some() {
        check(packer.is_none(), BAD_OPERATION)?;
        let (start, count) = if g.two { (long(vm, a, 14)?, e(vm, a, 15)? as u64) } else { (0, 0) };
        let (o, r) = part_of_view(vm, source, start, count)?;
        let bytes = vm.bytes(o).and_then(|b| b.get(r)).unwrap_or_default();
        trying(g, |c| send(c, bytes.len() as i32, Pixels::Bytes(bytes)))
    } else if g.two && matches!(source, Value::Num(_)) {
        let (size, at) = (n(vm, a, 13)?, long(vm, a, 14)?);
        let Some((_, b)) = packer else { return Err(BAD_OPERATION) };
        check(size >= 0 && at >= 0, BAD_VALUE)?;
        check(!buffers::also_recorded(g, &b), BAD_OPERATION)?;
        check(at as u64 + size as u64 <= b.size.get() as u64, BAD_OPERATION)?;
        trying(g, |c| send(c, size, Pixels::Buffer(at as usize)))
    } else {
        return Err(wrong(vm, 6, "ArrayBufferView"));
    };
    if fine && !sub {
        t.texture.borrow_mut().levels.insert((face, level), Level { w, h, d, inner: format, kind: 0, samples: 0 });
    }
    Ok(())
}

fn tex_storage(vm: &mut Vm, g: &Gl, a: &[Value], deep: bool) -> R {
    let (target, levels, inner, w, h) = (e(vm, a, 0)?, n(vm, a, 1)?, e(vm, a, 2)?, n(vm, a, 3)?, n(vm, a, 4)?);
    let d = if deep { n(vm, a, 5)? } else { 1 };
    let i = whole(g, target)?;
    check((i > 1) == deep, BAD_ENUM)?;
    let t = bound(g, i)?;
    let packed = compressed(g, inner);
    if packed && i == 2 {
        check(matches!(inner, 0x8E8C..=0x8E8F), BAD_OPERATION)?;
    }
    if in_blocks(inner) {
        check(w % 4 == 0 && h % 4 == 0, BAD_OPERATION)?;
    }
    check(packed || !foreign(g, inner), BAD_ENUM)?;
    let fine = trying(g, |c| if deep { c.TexStorage3D(target, levels, inner, w, h, d) } else { c.TexStorage2D(target, levels, inner, w, h) });
    if !fine {
        return Ok(());
    }
    let (f, k) = plain_format(inner);
    let mut info = t.texture.borrow_mut();
    info.frozen = levels;
    info.levels.clear();
    for l in 0..levels {
        let d = if i == 2 { (d >> l).max(1) } else { d };
        let level = Level { w: (w >> l).max(1), h: (h >> l).max(1), d, inner, kind: if packed { 0 } else { k }, samples: 0 };
        for face in 0..if i == 1 { 6 } else { 1 } {
            info.levels.insert((face, l), level);
        }
    }
    drop(info);
    let c = g.g();
    if c.has("EXT_clear_texture") && !packed {
        (0..levels).for_each(|l| c.clear_texture(t.id(), l, f, k));
        while c.GetError() != 0 {}
    }
    Ok(())
}

/// Size and format of what a framebuffer reads from or draws to.
fn attached_level(g: &Gl, f: &Obj, at: u32) -> Option<Level> {
    let (_, o) = f.part(at)?;
    let info = f.texture.borrow();
    let &(_, level, face) = info.attached.iter().find(|x| x.0 == at)?;
    let l = o.texture.borrow().levels.get(&(if o.target.get() == 0x8513 { face } else { 0 }, level)).copied();
    let _ = g;
    l
}
fn read_level(g: &Gl) -> Option<Level> {
    let read = g.st.borrow().read.clone();
    match read {
        None => {
            let (w, h) = g.screen.borrow().size;
            Some(Level { w, h, d: 1, inner: if g.alpha { 0x8058 } else { 0x8051 }, kind: 0x1401, samples: 0 })
        }
        Some((_, f)) => {
            if g.two {
                return attached_level(g, &f, g.g().get_i(0x0C02)[0] as u32);
            }
            let at = f.parts.borrow().iter().map(|p| p.0).filter(|k| (COLOR0..COLOR0 + 16).contains(k)).min()?;
            attached_level(g, &f, at)
        }
    }
}
/// Whether the framebuffer that is drawn to is complete, and the kinds of
/// numbers of the colours that are drawn to.
pub(super) fn known(g: &Gl) -> (u32, Rc<Vec<(u32, B)>>) {
    let draw = g.st.borrow().draw.clone();
    let id = draw.as_ref().map_or(0, |d| d.1.name.get());
    let old = g.known.borrow().clone();
    if old.0 == g.changes.get() && old.1 == id {
        return (old.2, old.3);
    }
    let s = status(g, DRAW_FRAMEBUFFER);
    let mut l = Vec::new();
    let c = g.g();
    if let Some((_, f)) = &draw {
        let most = if g.two_or("WEBGL_draw_buffers") { c.get_i(0x8824)[0].max(1) as u32 } else { 1 };
        for i in 0..most {
            let on = c.get_i(0x8825 + i)[0] as u32;
            let Some(at) = attached_level(g, f, on).filter(|_| on != 0) else { continue };
            let kind = match at.inner {
                0x8231..=0x823C if at.inner % 2 == 1 => B::Int,
                0x8D82..=0x8D8F => B::Int,
                0x8231..=0x823C | 0x8D70..=0x8D7D | 0x906F => B::Uint,
                _ => B::Float,
            };
            l.push((i, kind));
        }
    } else if g.st.borrow().draw_buffer != 0 {
        l.push((0, B::Float));
    }
    let l = Rc::new(l);
    *g.known.borrow_mut() = (g.changes.get(), id, s, l.clone());
    (s, l)
}
/// Whether a colour buffer that is drawn to has floats.
pub(super) fn takes_floats(g: &Gl) -> bool {
    let draw = g.st.borrow().draw.clone();
    let Some((_, f)) = draw else { return false };
    let keys: Vec<u32> = f.parts.borrow().iter().map(|p| p.0).filter(|k| (COLOR0..COLOR0 + 16).contains(k)).collect();
    keys.into_iter().filter_map(|k| attached_level(g, &f, k)).any(|l| matches!(l.kind, FLOAT | 0x8D61 | 0x140B) || plain_format(l.inner).1 == FLOAT)
}
/// Whether several views are drawn to while time is measured.
pub(super) fn timed_views(g: &Gl) -> bool {
    let s = g.st.borrow();
    s.draw.as_ref().is_some_and(|f| f.1.texture.borrow().views.iter().any(|v| v.1 > 1)) && s.queries.iter().any(|q| q.0 == 0x88BF)
}
/// Whether two places of framebuffers have the same picture.
fn same_picture(a: &Obj, i: u32, b: &Obj, j: u32) -> bool {
    let (Some(p), Some(q)) = (a.part(i), b.part(j)) else { return false };
    let at = |f: &Obj, k: u32| f.texture.borrow().attached.iter().find(|x| x.0 == k).map(|x| (x.1, x.2));
    Rc::ptr_eq(&p.1, &q.1) && at(a, i) == at(b, j)
}
pub(super) fn status(g: &Gl, target: u32) -> u32 {
    let h = if target == READ_FRAMEBUFFER { g.st.borrow().read.clone() } else { g.st.borrow().draw.clone() };
    let Some((_, f)) = h else { return 0x8CD5 };
    if !g.two {
        let depth = f.parts.borrow().iter().filter(|p| matches!(p.0, DEPTH | STENCIL | DEPTH_STENCIL)).count();
        if depth > 1 {
            return 0x8CDD;
        }
        let keys: Vec<u32> = f.parts.borrow().iter().map(|p| p.0).collect();
        let color = |k: &u32| (COLOR0..COLOR0 + 16).contains(k);
        let depth = keys.iter().find(|k| matches!(**k, DEPTH | STENCIL | DEPTH_STENCIL)).and_then(|k| Some((*k, attached_level(g, &f, *k)?.inner)));
        let right = depth.is_none_or(|(k, inner)| match inner {
            0x84F9 | 0x88F0 => k == DEPTH_STENCIL,
            0x1902 | 0x81A5..=0x81A7 => k == DEPTH,
            0x1901 | 0x8D48 => k == STENCIL,
            _ => false,
        });
        if !right {
            return 0x8CD6;
        }
        // Formats that nothing can be drawn to.
        let no = |l: Level| matches!(l.inner, 0x1906 | 0x1909 | 0x190A | 0x8C40) || is_compressed(l.inner)
            || l.kind == FLOAT && (l.inner == 0x1907 || !g.on("WEBGL_color_buffer_float")) || l.kind == 0x8D61 && !g.on("EXT_color_buffer_half_float");
        if keys.iter().filter(|k| color(k)).filter_map(|k| attached_level(g, &f, *k)).any(no) {
            return 0x8CD6;
        }
        let same = |k: &u32, j: &u32| same_picture(&f, *k, &f, *j);
        if keys.iter().enumerate().any(|(i, k)| color(k) && keys[..i].iter().any(|j| color(j) && same(k, j))) {
            return 0x8CDD;
        }
        let sizes: Vec<(i32, i32)> = keys.iter().filter_map(|k| attached_level(g, &f, *k)).map(|l| (l.w, l.h)).collect();
        let s = g.g().CheckFramebufferStatus(target);
        return if s == 0x8CD5 && sizes.windows(2).any(|w| w[0] != w[1]) { 0x8CD9 } else { s };
    }
    let keys: Vec<u32> = f.parts.borrow().iter().map(|p| p.0).collect();
    let mut sizes = Vec::new();
    for (i, k) in keys.iter().enumerate() {
        let Some(l) = attached_level(g, &f, *k) else { return 0x8CD6 };
        let fine = match *k {
            DEPTH => has_depth(l.inner),
            STENCIL => has_stencil(l.inner),
            _ => drawable(g, l.inner),
        };
        if !fine || l.w == 0 || l.h == 0 {
            return 0x8CD6;
        }
        let level = f.texture.borrow().level_at(*k);
        if f.part(*k).is_some_and(|p| p.1.thing == Thing::Texture && !p.1.texture.borrow().has_part(level, p.1.target.get())) {
            return 0x8CD6;
        }
        sizes.push((l.w, l.h));
        if *k >= COLOR0 && *k < COLOR0 + 32 && keys[..i].iter().any(|j| same_picture(&f, *k, &f, *j)) {
            return 0x8CDD;
        }
    }
    {
        let info = f.texture.borrow();
        let view = |k: u32| info.views.iter().find(|v| v.0 == k).map(|v| (v.1, info.attached.iter().find(|x| x.0 == k).map(|x| x.2)));
        if keys.windows(2).any(|w| view(w[0]) != view(w[1])) {
            return 0x9633;
        }
    }
    let s = g.g().CheckFramebufferStatus(target);
    if s != 0x8CD5 && s != 0x8CDD {
        return s;
    }
    if sizes.windows(2).any(|w| w[0] != w[1]) {
        return 0x8CD9;
    }
    if keys.contains(&DEPTH) && keys.contains(&STENCIL) && !same_picture(&f, DEPTH, &f, STENCIL) {
        return 0x8CDD;
    }
    s
}

/// Copies from the framebuffer; what lies outside of it becomes zero.
#[allow(clippy::too_many_arguments)]
fn copied(g: &Gl, target: u32, deep: bool, level: i32, inner: u32, to: [i32; 3], [x, y, w, h]: [i32; 4], from: Level) {
    let (r, b) = (x.saturating_add(w), y.saturating_add(h));
    if x >= 0 && y >= 0 && r <= from.w && b <= from.h || w <= 0 || h <= 0 {
        return;
    }
    let (f, k) = if matches!(inner, 0x1906..=0x190A) { (inner, 0x1401) } else { plain_format(inner) };
    let size = pixel_size(f, k).map_or(4, |p| p.0);
    let (x0, y0) = (x.clamp(0, from.w), y.clamp(0, from.h));
    let (x1, y1) = (r.clamp(x0, from.w.max(x0)), b.clamp(y0, from.h.max(y0)));
    let zero = vec![0; w as usize * h as usize * size];
    let c = g.g();
    collect(g);
    g.writing_plainly(|| {
        let wipe = |px: i32, py: i32, w: i32, h: i32| {
            if w > 0 && h > 0 {
                let p = Part { x: to[0] + px - x, y: to[1] + py - y, z: to[2], w, h, d: 1 };
                c.tex_sub_image(target, level, p, deep, f, k, Pixels::Bytes(&zero));
            }
        };
        if x1 <= x0 || y1 <= y0 {
            wipe(x, y, w, h);
            return;
        }
        wipe(x, y, w, y0 - y);
        wipe(x, y1, w, b - y1);
        wipe(x, y0, x0 - x, y1 - y0);
        wipe(x1, y0, r - x1, y1 - y0);
    });
    c.GetError();
}
fn copy(vm: &mut Vm, g: &Gl, a: &[Value], deep: bool) -> R {
    let mut v = [0; 9];
    let count = if deep { 9 } else { 8 };
    for (i, v) in v[..count].iter_mut().enumerate() {
        *v = n(vm, a, i)?;
    }
    let ([target, level, tx, ty], tz, at) = ([v[0], v[1], v[2], v[3]], if deep { v[4] } else { 0 }, if deep { 5 } else { 4 });
    let [x, y, w, h] = [v[at], v[at + 1], v[at + 2], v[at + 3]];
    let (i, face) = split(g, target as u32, deep)?;
    let t = bound(g, i)?;
    let l = t.texture.borrow().levels.get(&(face, level)).copied();
    let Some(l) = l else { return Err(BAD_OPERATION) };
    check(status(g, READ_FRAMEBUFFER) == 0x8CD5, Fail::Gl(0x506))?;
    check(w >= 0 && h >= 0, BAD_VALUE)?;
    check(!g.two || read_level(g).is_some(), BAD_OPERATION)?;
    check(loops(g, &t, level).is_none(), BAD_OPERATION)?;
    check(!is_compressed(l.inner) && !(!g.two && matches!(l.inner, 0x1902 | 0x84F9)), BAD_OPERATION)?;
    check(tx >= 0 && ty >= 0 && tz >= 0 && tx as i64 + w as i64 <= l.w as i64 && ty as i64 + h as i64 <= l.h as i64 && tz < l.d.max(1), BAD_VALUE)?;
    g.before_read();
    // What lies outside of the framebuffer stays as it is.
    let from = read_level(g).unwrap_or(l);
    let (x0, y0) = (x.clamp(0, from.w), y.clamp(0, from.h));
    let (x1, y1) = (x.saturating_add(w).clamp(x0, from.w), y.saturating_add(h).clamp(y0, from.h));
    let empty = x1 <= x0 || y1 <= y0;
    let (tx, ty, x, y, w, h) = if empty { (tx, ty, 0, 0, 0, 0) } else { (tx + x0 - x, ty + y0 - y, x0, y0, x1 - x0, y1 - y0) };
    if !g.two && matches!(from.kind, FLOAT | 0x8D61) && matches!(l.inner, 0x1906 | 0x1909 | 0x190A) && matches!(l.kind, FLOAT | 0x8D61) {
        by_hand(g, target as u32, level, l.inner, Some((tx, ty)), [x, y, w, h]);
        return Ok(());
    }
    trying(g, |c| {
        if deep {
            c.CopyTexSubImage3D(target as u32, level, tx, ty, tz, x, y, w, h);
        } else {
            c.CopyTexSubImage2D(target as u32, level, tx, ty, x, y, w, h);
        }
    });
    Ok(())
}
/// Copies from the framebuffer where the driver cannot: floats to some
/// formats, and a picture of a texture to another of its own.
fn by_hand(g: &Gl, target: u32, level: i32, inner: u32, at: Option<(i32, i32)>, [x, y, w, h]: [i32; 4]) -> bool {
    let from = read_level(g).map_or((0x1908, 0), |l| (l.inner, l.kind));
    // There is no alpha to take from a colour without one.
    if matches!(from.0, 0x1907 | 0x8815 | 0x881B) && matches!(inner, 0x1906 | 0x1908 | 0x190A) {
        g.fail(0x502);
        return false;
    }
    let float = from.1 == FLOAT || from.1 == 0x8D61;
    let (sort, kind) = if float { (0, FLOAT) } else { plain_format(from.0) };
    let whole = matches!(sort, 0x8D94 | 0x8228 | 0x8D98 | 0x8D99);
    let size = if kind == 0x1401 { 1 } else { 4 };
    let format = if g.two && !matches!(inner, 0x1906..=0x190A) { plain_format(inner).0 } else { inner };
    let mut colours = vec![0u8; w as usize * h as usize * size * 4];
    g.reading_plainly(|| g.g().read_pixels(x, y, w, h, if whole { 0x8D99 } else { 0x1908 }, kind, &mut colours));
    let keep: &[usize] = match format {
        0x1906 => &[3],
        0x190A => &[0, 3],
        _ => &[0, 1, 2, 3][..channels(format).unwrap_or(4)],
    };
    let some: Vec<u8> = colours.chunks_exact(size * 4).flat_map(|c| keep.iter().flat_map(|i| c[i * size..i * size + size].iter().copied())).collect();
    trying(g, |c| {
        g.writing_plainly(|| match at {
            Some((x, y)) => c.tex_sub_image(target, level, Part { x, y, z: 0, w, h, d: 1 }, false, format, kind, Pixels::Bytes(&some)),
            None => c.tex_image(target, level, inner, w, h, None, format, kind, Pixels::Bytes(&some)),
        })
    })
}
/// Whether a level of a texture is read from at the moment.
fn loops(g: &Gl, t: &Rc<Obj>, level: i32) -> Option<()> {
    let (_, f) = g.st.borrow().read.clone()?;
    let info = f.texture.borrow();
    if g.two {
        let at = g.g().get_i(0x0C02)[0] as u32;
        return (f.part(at).is_some_and(|p| Rc::ptr_eq(&p.1, t)) && info.level_at(at) == level).then_some(());
    }
    let same = f.parts.borrow().iter().any(|p| Rc::ptr_eq(&p.1 .1, t) && info.level_at(p.0) == level);
    same.then_some(())
}

fn parameter(vm: &mut Vm, g: &Gl, a: &[Value], float: bool) -> R {
    let (target, name, f) = (e(vm, a, 0)?, e(vm, a, 1)?, number(vm, a, 2)?);
    let v = if float { f as i32 } else { vm.to_int32(Value::Num(f))? };
    let t = bound(g, whole(g, target)?)?;
    let fine = match name {
        0x2800 | 0x2801 => true,
        0x2802 | 0x2803 | 0x8072 => (name != 0x8072 || g.two) && (matches!(v, 0x2901 | 0x812F | 0x8370) || v == 0x8743 && g.on("EXT_texture_mirror_clamp_to_edge")),
        0x813A..=0x813D | 0x884C | 0x884D => g.two,
        0x84FE => g.on("EXT_texture_filter_anisotropic"),
        0x90EA => g.on("WEBGL_stencil_texturing"),
        _ => false,
    };
    check(fine, BAD_ENUM)?;
    let c = g.g();
    let fine = trying(g, |_| if float { c.TexParameterf(target, name, f as f32) } else { c.TexParameteri(target, name, v) });
    if fine {
        t.texture.borrow_mut().set(name, v);
    }
    Ok(())
}

// ---- framebuffers --------------------------------------------------------

/// The framebuffer that a target means.
fn framebuffer(g: &Gl, target: u32) -> R<Held> {
    let s = g.st.borrow();
    match target {
        FRAMEBUFFER => Ok(s.draw.clone()),
        DRAW_FRAMEBUFFER if g.two => Ok(s.draw.clone()),
        READ_FRAMEBUFFER if g.two => Ok(s.read.clone()),
        _ => Err(BAD_ENUM),
    }
}
fn check_place(g: &Gl, at: u32) -> R {
    let many = if g.two_or("WEBGL_draw_buffers") { g.g().get_i(0x8CDF)[0] as u32 } else { 1 };
    check((COLOR0..COLOR0 + many).contains(&at) || matches!(at, DEPTH | STENCIL | DEPTH_STENCIL), BAD_ENUM)
}
/// Notes what is attached, after the driver has accepted it.
fn attach(g: &Gl, f: &Obj, at: u32, h: Held, level: i32, face: u32) {
    let keys: &[u32] = if at == DEPTH_STENCIL && g.two { &[DEPTH, STENCIL] } else { &[at] };
    for k in keys {
        f.set_part(*k, h.clone());
        let mut info = f.texture.borrow_mut();
        info.attached.retain(|x| x.0 != *k);
        info.views.retain(|x| x.0 != *k);
        info.attached.push((*k, level, face));
    }
}
/// In WebGL 1, depth and stencil together are a place of their own, so that
/// taking them away brings back what was there before.
pub(super) fn reattach(g: &Gl, f: &Obj, target: u32) {
    if g.two {
        return;
    }
    let c = g.g();
    c.FramebufferRenderbuffer(target, DEPTH_STENCIL, RENDERBUFFER, 0);
    for k in [DEPTH, STENCIL, DEPTH_STENCIL] {
        if let Some((_, o)) = f.part(k) {
            if o.thing == Thing::Texture {
                c.FramebufferTexture2D(target, k, TEXTURE_2D, o.id(), 0);
            } else {
                c.FramebufferRenderbuffer(target, k, RENDERBUFFER, o.id());
            }
        }
    }
}
fn attach_texture(vm: &mut Vm, g: &Gl, a: &[Value]) -> R {
    let (target, at, kind) = (e(vm, a, 0)?, e(vm, a, 1)?, e(vm, a, 2)?);
    let (h, level) = (obj(vm, g, a, 3, Thing::Texture)?, n(vm, a, 4)?);
    let f = framebuffer(g, target)?;
    check(matches!(kind, TEXTURE_2D | 0x8515..=0x851A), BAD_ENUM)?;
    check_place(g, at)?;
    if let Some((_, t)) = &h {
        check(level == 0 || g.two_or("OES_fbo_render_mipmap"), BAD_VALUE)?;
        check((t.target.get() == TEXTURE_2D) == (kind == TEXTURE_2D) && t.target.get() != 0, BAD_OPERATION)?;
    }
    let Some((_, f)) = f else { return Err(BAD_OPERATION) };
    // Levels that a texture will never have are attached all the same.
    let beyond = h.as_ref().is_some_and(|t| t.1.texture.borrow().frozen > 0 && level >= t.1.texture.borrow().frozen && level <= 31 - g.limits[0].max(1).leading_zeros() as i32);
    let given = if beyond { 0 } else { id_of(&h) };
    if trying(g, |c| c.FramebufferTexture2D(target, at, kind, given, if beyond { 0 } else { level })) {
        attach(g, &f, at, h, level, kind.saturating_sub(0x8515));
        if !(COLOR0..DEPTH).contains(&at) {
            reattach(g, &f, target);
        }
    }
    Ok(())
}
fn attachment_info(vm: &mut Vm, g: &Gl, a: &[Value]) -> R<Value> {
    let (target, at, what) = (e(vm, a, 0)?, e(vm, a, 1)?, e(vm, a, 2)?);
    let f = framebuffer(g, target)?;
    let c = g.g();
    let Some((_, f)) = f else {
        check(g.two, BAD_OPERATION)?;
        let (at, there) = match at {
            0x0405 => (COLOR0, true),
            0x1801 => (DEPTH, g.depth),
            0x1802 => (STENCIL, g.stencil),
            _ => return Err(BAD_ENUM),
        };
        return Ok(match what {
            0x8CD0 => if there { 0x8218 } else { 0 }.out(),
            0x8210..=0x8217 => {
                check(there, BAD_OPERATION)?;
                c.attachment(target, at, what).out()
            }
            _ => return Err(BAD_ENUM),
        });
    };
    check_place(g, at)?;
    let part = if at == DEPTH_STENCIL && g.two {
        let (d, s) = (f.part(DEPTH), f.part(STENCIL));
        check(d.is_none() == s.is_none() && d.as_ref().zip(s.as_ref()).is_none_or(|(d, s)| Rc::ptr_eq(&d.1, &s.1)), BAD_OPERATION)?;
        check(what != 0x8211, BAD_OPERATION)?;
        d
    } else {
        f.part(at)
    };
    let Some((v, o)) = part else {
        return match what {
            0x8CD0 => Ok(0u32.out()),
            0x8CD1 if g.two => Ok(Value::Null),
            _ => Err(if g.two { BAD_OPERATION } else { BAD_ENUM }),
        };
    };
    let texture = o.thing == Thing::Texture;
    Ok(match what {
        0x8CD0 => if texture { 0x1702 } else { RENDERBUFFER }.out(),
        0x8CD1 => v,
        0x8CD2 | 0x8CD3 if texture => c.attachment(target, at, what).out(),
        0x8CD4 if texture && g.two => c.attachment(target, at, what).out(),
        0x8210 if g.on("EXT_sRGB") || g.on("EXT_color_buffer_half_float") => c.attachment(target, at, what).out(),
        0x8211 if at == DEPTH_STENCIL => return Err(BAD_OPERATION),
        0x8210..=0x8217 if g.two || what == 0x8211 && (g.on("WEBGL_color_buffer_float") || g.on("EXT_color_buffer_half_float")) => c.attachment(target, at, what).out(),
        0x9630 | 0x9632 if g.on("OVR_multiview2") => c.attachment(target, at, what).out(),
        _ => return Err(BAD_ENUM),
    })
}

fn storage(vm: &mut Vm, g: &Gl, a: &[Value], several: bool) -> R {
    let target = e(vm, a, 0)?;
    let k = several as usize;
    let samples = if several { n(vm, a, 1)? } else { 0 };
    let (format, w, h) = (e(vm, a, 1 + k)?, n(vm, a, 2 + k)?, n(vm, a, 3 + k)?);
    check(target == RENDERBUFFER, BAD_ENUM)?;
    let Some((_, r)) = g.st.borrow().renderbuffer.clone() else { return Err(BAD_OPERATION) };
    let inner = match format {
        0x8056 | 0x8057 | 0x8D62 | 0x81A5 | 0x8D48 => format,
        0x84F9 => 0x88F0,
        0x8C43 if g.on("EXT_sRGB") => format,
        0x8814 if g.on("WEBGL_color_buffer_float") => format,
        0x881A | 0x881B if !g.two && g.on("EXT_color_buffer_half_float") => format,
        _ if g.two && (drawable(g, format) && !matches!(format, 0x1907 | 0x1908) || has_depth(format) && format != 0x1902) => format,
        _ => return Err(BAD_ENUM),
    };
    check(w >= 0 && h >= 0 && samples >= 0, BAD_VALUE)?;
    check(samples == 0 || format != 0x84F9, BAD_OPERATION)?;
    let fine = trying(g, |c| {
        if several {
            c.RenderbufferStorageMultisample(target, samples, inner, w, h);
        } else {
            c.RenderbufferStorage(target, inner, w, h);
        }
    });
    if !fine {
        return Ok(());
    }
    r.texture.borrow_mut().levels.insert((0, 0), Level { w, h, d: 1, inner: format, kind: 0, samples });
    if w == 0 || h == 0 {
        return Ok(());
    }
    // What was in that memory before must not be seen.
    let (f, sort) = plain_format(inner);
    let at = match (f, inner) {
        (_, 0x8D48) => STENCIL,
        (0x1902, _) => DEPTH,
        (0x84F9, _) => DEPTH_STENCIL,
        _ => COLOR0,
    };
    let fbo = g.scratch();
    g.open(|c| {
        c.BindFramebuffer(FRAMEBUFFER, fbo);
        c.FramebufferRenderbuffer(FRAMEBUFFER, at, RENDERBUFFER, r.id());
        match (at, sort) {
            (COLOR0, _) if !matches!(f, 0x8D94 | 0x8228 | 0x8D98 | 0x8D99) => c.clear_buffer_f(0x1800, 0, &[0.0; 4]),
            (COLOR0, 0x1404) => c.clear_buffer_i(0x1800, 0, &[0; 4]),
            (COLOR0, _) => c.clear_buffer_u(0x1800, 0, &[0; 4]),
            _ => {
                if at != STENCIL {
                    c.clear_buffer_f(0x1801, 0, &[1.0; 4]);
                }
                if at != DEPTH {
                    c.clear_buffer_i(0x1802, 0, &[0; 4]);
                }
            }
        }
        c.FramebufferRenderbuffer(FRAMEBUFFER, at, RENDERBUFFER, 0);
    });
    g.rebind();
    while g.g().GetError() != 0 {}
    Ok(())
}

fn read_pixels(vm: &mut Vm, g: &Gl, a: &[Value]) -> R {
    let (x, y, w, h) = (n(vm, a, 0)?, n(vm, a, 1)?, n(vm, a, 2)?, n(vm, a, 3)?);
    let (format, kind) = (e(vm, a, 4)?, e(vm, a, 5)?);
    let v = arg(a, 6);
    check(status(g, READ_FRAMEBUFFER) == 0x8CD5, Fail::Gl(0x506))?;
    check(w >= 0 && h >= 0, BAD_VALUE)?;
    if g.st.borrow().read.is_none() && g.st.borrow().read_buffer == 0 {
        return Err(BAD_OPERATION);
    }
    check(!g.two || read_level(g).is_some(), BAD_OPERATION)?;
    check(!g.two || !matches!(format, 0x84F9 | 0x1909 | 0x190A | 0x1902) && !matches!(kind, 0x84FA | 0x8DAD), BAD_ENUM)?;
    check(!g.two || g.st.borrow().pack.fits(w, h, false), BAD_OPERATION)?;
    g.before_read();
    let c = g.g();
    let Some((pixel, _)) = pixel_size(format, kind).filter(|_| kind != 0x8D61 || !g.two) else { return Err(BAD_ENUM) };
    if !g.two {
        check(matches!(format, 0x1906..=0x1908), BAD_ENUM)?;
        check(matches!(kind, 0x1401 | 0x8363 | 0x8033 | 0x8034) || matches!(kind, FLOAT | 0x8D61), BAD_ENUM)?;
        let own = [c.get_i(0x8B9B)[0] as u32, c.get_i(0x8B9A)[0] as u32];
        let float = read_level(g).is_some_and(|l| matches!(l.kind, FLOAT | 0x8D61) || matches!(l.inner, 0x8814 | 0x881A | 0x881B));
        let half = kind == 0x8D61 && own[1] == 0x140B;
        check(format == 0x1908 && (kind == if float { FLOAT } else { 0x1401 }) || [format, kind] == own || half && format == own[0], BAD_OPERATION)?;
    }
    let real = if kind == 0x8D61 { 0x140B } else { kind };
    let packer = g.st.borrow().buffer(PACK);
    if vm.view_range(v).is_none() {
        if v.is_nullish() {
            return Err(if g.two && packer.is_some() { BAD_OPERATION } else { BAD_VALUE });
        }
        if !g.two || !matches!(v, Value::Num(_)) {
            return Err(wrong(vm, 6, "ArrayBufferView"));
        }
        let at = long(vm, a, 6)?;
        let Some((_, b)) = packer else { return Err(BAD_OPERATION) };
        check(at >= 0, BAD_VALUE)?;
        check(!buffers::also_recorded(g, &b), BAD_OPERATION)?;
        let need = g.st.borrow().pack.needed(w, h, 1, pixel);
        check(at as u64 + need <= b.size.get() as u64, BAD_OPERATION)?;
        let pack = g.st.borrow().pack;
        if w == 0 || h == 0 {
            return Ok(());
        }
        // Drivers want room for the end of the last row, too.
        let last = pack.start(w, h, pixel) + (h as u64 - 1) * pack.strides(w, h, pixel).0;
        if h > 1 {
            c.read_pixels_to_buffer(x, y, w, h - 1, format, real, at as usize);
        }
        store(&c, false, &Store { align: 1, ..Store::default() });
        c.read_pixels_to_buffer(x, y + h - 1, w, 1, format, real, at as usize + last as usize);
        store(&c, false, &pack);
        return Ok(());
    }
    check(packer.is_none(), BAD_OPERATION)?;
    check(fits(kind, v.as_obj().and_then(|o| vm.elem_type(o))), BAD_OPERATION)?;
    let start = if g.two { long(vm, a, 7)? } else { 0 };
    let (o, r) = part_of_view(vm, v, start, 0)?;
    let need = g.st.borrow().pack.needed(w, h, 1, pixel);
    check(need <= r.len() as u64, BAD_OPERATION)?;
    if need == 0 {
        return Ok(());
    }
    if let Some(b) = vm.bytes_mut(o).and_then(|b| b.get_mut(r)) {
        c.read_pixels(x, y, w, h, format, real, b);
    }
    Ok(())
}

fn blit(vm: &mut Vm, g: &Gl, a: &[Value]) -> R {
    let mut v = [0; 8];
    for (i, v) in v.iter_mut().enumerate() {
        *v = n(vm, a, i)?;
    }
    let (mask, filter) = (e(vm, a, 8)?, e(vm, a, 9)?);
    check(mask & !0x4500 == 0, BAD_VALUE)?;
    check(v.chunks(4).all(|r| r[2].checked_sub(r[0]).is_some_and(|d| d != i32::MIN) && r[3].checked_sub(r[1]).is_some_and(|d| d != i32::MIN)), BAD_VALUE)?;
    check(status(g, READ_FRAMEBUFFER) == 0x8CD5 && status(g, DRAW_FRAMEBUFFER) == 0x8CD5, Fail::Gl(0x506))?;
    let drawn = known(g).1;
    {
        let s = g.st.borrow();
        let views = |h: &Held| h.as_ref().and_then(|f| f.1.texture.borrow().views.iter().map(|v| v.1).max()).unwrap_or(0);
        check(views(&s.read) < 2 && views(&s.draw) == 0, Fail::Gl(0x506))?;
        check(s.read.is_some() || s.draw.is_some(), BAD_OPERATION)?;
        if let (Some((_, r)), Some((_, d))) = (&s.read, &s.draw) {
            let from = g.g().get_i(0x0C02)[0] as u32;
            let same = mask & 0x4000 != 0 && drawn.iter().any(|(i, _)| same_picture(r, from, d, COLOR0 + i));
            check(!same, BAD_OPERATION)?;
            for (bit, at) in [(0x0100, DEPTH), (0x0400, STENCIL)] {
                check(mask & bit == 0 || !same_picture(r, at, d, at), BAD_OPERATION)?;
            }
        }
        // What is written has to come from somewhere.
        let has = |h: &Held, at: u32, own: bool| h.as_ref().map_or(own, |f| f.1.part(at).is_some());
        for (bit, at, own) in [(0x0100, DEPTH, g.depth), (0x0400, STENCIL, g.stencil)] {
            check(mask & bit == 0 || has(&s.read, at, own) || !has(&s.draw, at, own), BAD_OPERATION)?;
        }
        let samples = |f: &Obj| f.parts.borrow().iter().filter_map(|p| p.1 .1.texture.borrow().levels.get(&(0, 0)).map(|l| l.samples)).max().unwrap_or(0);
        check(s.draw.as_ref().is_none_or(|d| samples(&d.1) == 0), BAD_OPERATION)?;
        let several = s.read.as_ref().is_some_and(|r| samples(&r.1) > 0) || s.read.is_none() && g.screen.borrow().flat != 0;
        check(!several || v[..4] == v[4..], BAD_OPERATION)?;
        drop(s);
        if several && mask & 0x4000 != 0 {
            let (from, to) = (read_level(g).map(|l| l.inner), g.st.borrow().draw.clone());
            let same = drawn.iter().all(|(i, _)| to.as_ref().and_then(|d| attached_level(g, &d.1, COLOR0 + i)).map(|l| l.inner).is_none_or(|t| Some(t) == from));
            check(same, BAD_OPERATION)?;
        }
    }
    if mask & 0x4000 != 0 && !drawn.is_empty() {
        check(read_level(g).is_some() && (g.st.borrow().read.is_some() || g.st.borrow().read_buffer != 0), BAD_OPERATION)?;
    }
    g.before_read();
    g.before_draw();
    let c = g.g();
    let deep = mask & 0x0500;
    let plain = g.st.borrow().read.is_none() && g.screen.borrow().flat != 0 && deep != 0;
    if plain {
        // Only the buffers with samples have depth.
        c.BindFramebuffer(READ_FRAMEBUFFER, g.screen.borrow().fbo);
        c.BlitFramebuffer(v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], deep, filter);
        g.rebind();
        if mask & 0x4000 != 0 {
            c.BlitFramebuffer(v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], 0x4000, filter);
        }
    } else {
        c.BlitFramebuffer(v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], mask, filter);
    }
    g.after_draw(vm);
    Ok(())
}
/// The names of a canvas's buffers, as attachments of the one behind it.
fn invalidate(vm: &mut Vm, g: &Gl, a: &[Value], part: Option<[i32; 4]>) -> R {
    let (target, l) = (e(vm, a, 0)?, uints(vm, arg(a, 1), 0, 0)?);
    if framebuffer(g, target)?.is_some() {
        g.g().invalidate(target, &l, part);
        return Ok(());
    }
    // Leaving a canvas as it is always works.
    check(l.iter().all(|k| matches!(k, 0x1800..=0x1802)), BAD_ENUM)?;
    Ok(())
}

pub(super) const ONE: &[M] = &[
    f!("activeTexture", 1, |vm, g, a| {
        let unit = e(vm, a, 0)?;
        let i = unit.wrapping_sub(0x84C0) as usize;
        check(i < g.st.borrow().units.len(), BAD_ENUM)?;
        g.g().ActiveTexture(unit);
        g.st.borrow_mut().active = i;
        Ok(())
    }),
    f!("bindTexture", 2, |vm, g, a| {
        let (target, h) = (e(vm, a, 0)?, obj(vm, g, a, 1, Thing::Texture)?);
        let i = whole(g, target)?;
        if let Some((_, t)) = &h {
            check(t.target.get() == 0 || t.target.get() == target, BAD_OPERATION)?;
            t.target.set(target);
        }
        g.g().BindTexture(target, id_of(&h));
        let mut s = g.st.borrow_mut();
        let unit = s.active;
        s.units[unit][i] = h;
        Ok(())
    }),
    f!("texParameteri", 3, |vm, g, a| parameter(vm, g, a, false)),
    f!("texParameterf", 3, |vm, g, a| parameter(vm, g, a, true)),
    f!("getTexParameter", 2, Value::Null, |vm, g, a| {
        let (target, name) = (e(vm, a, 0)?, e(vm, a, 1)?);
        let t = bound(g, whole(g, target)?)?;
        let v = g.g().tex_info(target, name);
        Ok(match name {
            0x2800..=0x2803 => (v as i32).out(),
            0x8072 | 0x813C | 0x813D | 0x884C | 0x884D if g.two => (v as i32).out(),
            0x813A | 0x813B if g.two => Value::Num(v as f64),
            0x912F if g.two => Value::Bool(t.texture.borrow().frozen > 0),
            0x82DF if g.two => t.texture.borrow().frozen.out(),
            0x84FE if g.on("EXT_texture_filter_anisotropic") => Value::Num(v as f64),
            0x90EA if g.on("WEBGL_stencil_texturing") => (v as i32).out(),
            _ => {
                g.g().GetError();
                return Err(BAD_ENUM);
            },
        })
    }),
    f!("generateMipmap", 1, |vm, g, a| {
        g.changes();
        let target = e(vm, a, 0)?;
        let i = whole(g, target)?;
        let t = bound(g, i)?;
        let base = t.texture.borrow().base();
        let level = t.texture.borrow().levels.get(&(0, base)).copied();
        let Some(l) = level else { return Err(BAD_OPERATION) };
        let odd = |n: i32| n & (n - 1) != 0;
        if !g.two {
            check(!odd(l.w) && !odd(l.h), BAD_OPERATION)?;
            check(!matches!(l.inner, 0x8C40 | 0x8C42 | 0x1902 | 0x84F9), BAD_OPERATION)?;
        }
        check(!is_compressed(l.inner), BAD_OPERATION)?;
        if g.two {
            check(l.w > 0 && l.h > 0 && l.d > 0, BAD_OPERATION)?;
            let whole = matches!(plain_format(l.inner).0, 0x8D94 | 0x8228 | 0x8D98 | 0x8D99);
            let large = matches!(l.inner, 0x822E | 0x8230 | 0x8814);
            check(matches!(l.inner, 0x1906..=0x190A) || drawable(g, l.inner) && !whole && (!large || g.on("OES_texture_float_linear")), BAD_OPERATION)?;
        }
        if trying(g, |c| c.GenerateMipmap(target)) {
            let mut info = t.texture.borrow_mut();
            let deep = if i == 2 { l.d } else { 1 };
            let top = 31 - l.w.max(l.h).max(deep).max(1).leading_zeros() as i32;
            for k in 1..=top.min(info.setting(0x813D) - base) {
                let d = if i == 2 { (l.d >> k).max(1) } else { l.d };
                for face in 0..if i == 1 { 6 } else { 1 } {
                    info.levels.insert((face, base + k), Level { w: (l.w >> k).max(1), h: (l.h >> k).max(1), d, ..l });
                }
            }
        }
        Ok(())
    }),
    f!("copyTexImage2D", 8, |vm, g, a| {
        g.changes();
        let (target, level, inner) = (e(vm, a, 0)?, n(vm, a, 1)?, e(vm, a, 2)?);
        let (x, y, w, h, border) = (n(vm, a, 3)?, n(vm, a, 4)?, n(vm, a, 5)?, n(vm, a, 6)?, n(vm, a, 7)?);
        let (i, face) = split(g, target, false)?;
        let t = bound(g, i)?;
        check(matches!(inner, 0x1906..=0x190A) || g.two && !foreign(g, inner), BAD_ENUM)?;
        check(level >= 0 && w >= 0 && h >= 0 && border == 0, BAD_VALUE)?;
        if !g.two && level > 0 {
            check(w & (w - 1) == 0 && h & (h - 1) == 0, BAD_VALUE)?;
        }
        check(t.texture.borrow().frozen == 0, BAD_OPERATION)?;
        check(status(g, READ_FRAMEBUFFER) == 0x8CD5, Fail::Gl(0x506))?;
        check(!g.two || read_level(g).is_some(), BAD_OPERATION)?;
        check(loops(g, &t, level).is_none(), BAD_OPERATION)?;
        g.before_read();
        // Floats stay so.
        let sized = match (inner, read_level(g).map_or(0, |l| if l.kind == FLOAT { 0x8814 } else if l.kind == 0x8D61 { 0x881A } else { l.inner })) {
            (0x1908, 0x8814) if !g.two => 0x8814,
            (0x1907, 0x8814) if !g.two => 0x8815,
            (0x1908, 0x881A) if !g.two => 0x881A,
            (0x1907, 0x881A | 0x881B) if !g.two => 0x881B,
            _ => inner,
        };
        let own = g.st.borrow().read.as_ref().is_some_and(|f| f.1.parts.borrow().iter().any(|p| Rc::ptr_eq(&p.1 .1, &t)));
        let fine = if own {
            by_hand(g, target, level, sized, None, [x, y, w, h])
        } else if sized == 0x1908 || matches!(sized, 0x8814 | 0x8815 | 0x881A | 0x881B) || g.two || read_level(g).is_none_or(|l| !matches!(l.kind, FLOAT | 0x8D61)) {
            trying(g, |c| c.CopyTexImage2D(target, level, sized, x, y, w, h, 0))
        } else {
            by_hand(g, target, level, inner, None, [x, y, w, h])
        };
        if fine {
            let from = read_level(g);
            let kind = if from.is_some_and(|l| l.kind == FLOAT) { FLOAT } else if from.is_some_and(|l| l.kind == 0x8D61) && !g.two { 0x8D61 } else { 0x1401 };
            t.texture.borrow_mut().levels.insert((face, level), Level { w, h, d: 1, inner, kind, samples: 0 });
            if let Some(from) = from {
                copied(g, target, false, level, inner, [0; 3], [x, y, w, h], from);
            }
        }
        Ok(())
    }),
    f!("copyTexSubImage2D", 8, |vm, g, a| copy(vm, g, a, false)),
    // ---- renderbuffers ----
    f!("bindRenderbuffer", 2, |vm, g, a| {
        let (target, h) = (e(vm, a, 0)?, obj(vm, g, a, 1, Thing::Renderbuffer)?);
        check(target == RENDERBUFFER, BAD_ENUM)?;
        if let Some((_, r)) = &h {
            r.target.set(target);
        }
        g.g().BindRenderbuffer(target, id_of(&h));
        g.st.borrow_mut().renderbuffer = h;
        Ok(())
    }),
    f!("renderbufferStorage", 4, |vm, g, a| {
        g.changes();
        storage(vm, g, a, false)
    }),
    f!("getRenderbufferParameter", 2, Value::Null, |vm, g, a| {
        let (target, what) = (e(vm, a, 0)?, e(vm, a, 1)?);
        check(target == RENDERBUFFER, BAD_ENUM)?;
        let Some((_, r)) = g.st.borrow().renderbuffer.clone() else { return Err(BAD_OPERATION) };
        let format = r.texture.borrow().levels.get(&(0, 0)).map_or(0x8056, |l| l.inner);
        Ok(match what {
            0x8D44 => format.out(),
            0x8D42 | 0x8D43 | 0x8D50..=0x8D55 => g.g().renderbuffer_info(what).out(),
            0x8CAB if g.two => g.g().renderbuffer_info(what).out(),
            _ => return Err(BAD_ENUM),
        })
    }),
    // ---- framebuffers ----
    f!("bindFramebuffer", 2, |vm, g, a| {
        let (target, h) = (e(vm, a, 0)?, obj(vm, g, a, 1, Thing::Framebuffer)?);
        framebuffer(g, target)?;
        if let Some((_, f)) = &h {
            f.target.set(FRAMEBUFFER);
        }
        {
            let mut s = g.st.borrow_mut();
            if target != READ_FRAMEBUFFER {
                s.draw = h.clone();
            }
            if target != DRAW_FRAMEBUFFER {
                s.read = h;
            }
        }
        g.rebind();
        Ok(())
    }),
    f!("checkFramebufferStatus", 1, Value::Num(0x8CDD as f64), |vm, g, a| {
        let target = e(vm, a, 0)?;
        if framebuffer(g, target).is_err() {
            g.fail(0x500);
            return Ok(0);
        }
        Ok(status(g, target))
    }),
    f!("framebufferTexture2D", 5, |vm, g, a| {
        g.changes();
        attach_texture(vm, g, a)
    }),
    f!("framebufferRenderbuffer", 4, |vm, g, a| {
        g.changes();
        let (target, at, kind) = (e(vm, a, 0)?, e(vm, a, 1)?, e(vm, a, 2)?);
        let h = obj(vm, g, a, 3, Thing::Renderbuffer)?;
        let f = framebuffer(g, target)?;
        check(kind == RENDERBUFFER, BAD_ENUM)?;
        check_place(g, at)?;
        if let Some((_, r)) = &h {
            check(r.target.get() != 0, BAD_OPERATION)?;
        }
        let Some((_, f)) = f else { return Err(BAD_OPERATION) };
        if trying(g, |c| c.FramebufferRenderbuffer(target, at, kind, id_of(&h))) {
            attach(g, &f, at, h, 0, 0);
            if !(COLOR0..DEPTH).contains(&at) {
                reattach(g, &f, target);
            }
        }
        Ok(())
    }),
    f!("getFramebufferAttachmentParameter", 3, Value::Null, |vm, g, a| attachment_info(vm, g, a)),
    f!("readPixels", 7, |vm, g, a| read_pixels(vm, g, a)),
];

pub(super) const TWO: &[M] = &[
    f!("texStorage2D", 5, |vm, g, a| {
        g.changes();
        tex_storage(vm, g, a, false)
    }),
    f!("texStorage3D", 6, |vm, g, a| {
        g.changes();
        tex_storage(vm, g, a, true)
    }),
    f!("copyTexSubImage3D", 9, |vm, g, a| copy(vm, g, a, true)),
    f!("renderbufferStorageMultisample", 5, |vm, g, a| {
        g.changes();
        storage(vm, g, a, true)
    }),
    f!("framebufferTextureLayer", 5, |vm, g, a| {
        g.changes();
        let (target, at) = (e(vm, a, 0)?, e(vm, a, 1)?);
        let (h, level, layer) = (obj(vm, g, a, 2, Thing::Texture)?, n(vm, a, 3)?, n(vm, a, 4)?);
        let f = framebuffer(g, target)?;
        check_place(g, at)?;
        if let Some((_, t)) = &h {
            check(matches!(t.target.get(), 0x806F | 0x8C1A), BAD_OPERATION)?;
            check(level >= 0 && layer >= 0, BAD_VALUE)?;
        }
        let Some((_, f)) = f else { return Err(BAD_OPERATION) };
        if trying(g, |c| c.FramebufferTextureLayer(target, at, id_of(&h), level, layer)) {
            attach(g, &f, at, h, level, layer as u32);
        }
        Ok(())
    }),
    f!("framebufferTextureMultiviewOVR", 6, |vm, g, a| {
        g.changes();
        let (target, at) = (e(vm, a, 0)?, e(vm, a, 1)?);
        let (h, level, base, views) = (obj(vm, g, a, 2, Thing::Texture)?, n(vm, a, 3)?, n(vm, a, 4)?, n(vm, a, 5)?);
        let f = framebuffer(g, target)?;
        check_place(g, at)?;
        if let Some((_, t)) = &h {
            check(t.target.get() == 0x8C1A, BAD_OPERATION)?;
            check(level >= 0 && base >= 0 && views > 0, BAD_VALUE)?;
        }
        let Some((_, f)) = f else { return Err(BAD_OPERATION) };
        if trying(g, |c| c.FramebufferTextureMultiviewOVR(target, at, id_of(&h), level, base, views)) {
            let many = h.is_some();
            attach(g, &f, at, h, level, base as u32);
            for k in [at, DEPTH, STENCIL].iter().filter(|k| many && (**k == at || at == DEPTH_STENCIL)) {
                f.texture.borrow_mut().views.push((*k, views));
            }
        }
        Ok(())
    }),
    f!("blitFramebuffer", 10, |vm, g, a| blit(vm, g, a)),
    f!("invalidateFramebuffer", 2, |vm, g, a| invalidate(vm, g, a, None)),
    f!("invalidateSubFramebuffer", 6, |vm, g, a| {
        let p = [n(vm, a, 2)?, n(vm, a, 3)?, n(vm, a, 4)?, n(vm, a, 5)?];
        check(p[2] >= 0 && p[3] >= 0, BAD_VALUE)?;
        invalidate(vm, g, a, Some(p))
    }),
    f!("readBuffer", 1, |vm, g, a| {
        let from = e(vm, a, 0)?;
        let c = g.g();
        if g.st.borrow().read.is_some() {
            check(from == 0 || from == 0x0405 || (COLOR0..COLOR0 + 32).contains(&from), BAD_ENUM)?;
            check(from != 0x0405, BAD_OPERATION)?;
            c.ReadBuffer(from);
            return Ok(());
        }
        check(from == 0 || from == 0x0405 || (COLOR0..COLOR0 + 32).contains(&from), BAD_ENUM)?;
        check(matches!(from, 0 | 0x0405), BAD_OPERATION)?;
        c.ReadBuffer(if from == 0 { 0 } else { COLOR0 });
        g.st.borrow_mut().read_buffer = from;
        Ok(())
    }),
    f!("drawBuffers", 1, |vm, g, a| {
        g.changes();
        let l = uints(vm, arg(a, 0), 0, 0)?;
        let c = g.g();
        let own = if g.two { 0x0405 } else { COLOR0 };
        if g.st.borrow().draw.is_some() {
            check(l.len() as i32 <= c.get_i(0x8824)[0], BAD_VALUE)?;
            check(l.iter().all(|k| matches!(k, 0 | 0x0405) || (COLOR0..COLOR0 + 32).contains(k)), BAD_ENUM)?;
            check(l.iter().enumerate().all(|(i, k)| *k == 0 || *k == COLOR0 + i as u32), BAD_OPERATION)?;
            c.draw_buffers(&l);
            return Ok(());
        }
        let back = if g.two { 0x0405 } else { 0x0405 };
        check(l.len() == 1, BAD_OPERATION)?;
        check(matches!(l[0], 0 | 0x0405) || (COLOR0..COLOR0 + 32).contains(&l[0]), BAD_ENUM)?;
        check(l[0] == 0 || l[0] == back, BAD_OPERATION)?;
        c.draw_buffers(&[if l[0] == 0 { 0 } else { COLOR0 }]);
        g.st.borrow_mut().draw_buffer = if l[0] == 0 { 0 } else { own };
        Ok(())
    }),
    f!("getInternalformatParameter", 3, Value::Null, |vm, g, a| {
        let (target, format, what) = (e(vm, a, 0)?, e(vm, a, 1)?, e(vm, a, 2)?);
        check(target == RENDERBUFFER && what == 0x80A9, BAD_ENUM)?;
        check(drawable(g, format) && !matches!(format, 0x1907 | 0x1908) || format == 0x8D48 || has_depth(format) && !matches!(format, 0x1902 | 0x84F9 | 0x81A7), BAD_ENUM)?;
        let (f, _) = plain_format(format);
        let mut l = g.g().samples(target, format);
        if matches!(f, 0x8D94 | 0x8228 | 0x8D98 | 0x8D99) {
            // Pictures of whole numbers have one sample in OpenGL ES 3.0.
            l.clear();
        }
        Ok(int_array(vm, &l))
    }),
];
