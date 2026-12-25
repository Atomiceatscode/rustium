//! Buffers, vertex arrays, and drawing.

use super::*;

/// How one attribute of a vertex array is read.
#[derive(Clone)]
pub(super) struct Attribute {
    pub enabled: bool,
    pub size: i32,
    pub kind: u32,
    pub stride: i32,
    pub at: i64,
    pub divisor: u32,
    pub whole: bool,
}
impl Default for Attribute {
    fn default() -> Attribute {
        Attribute { enabled: false, size: 4, kind: FLOAT, stride: 0, at: 0, divisor: 0, whole: false }
    }
}

/// What a transform feedback records at the moment.
#[derive(Default)]
pub(super) struct Feedback {
    pub active: bool,
    pub paused: bool,
    /// The kind of shapes, and how many more vertices there is room for.
    pub mode: u32,
    pub room: u64,
    /// How many buffers are written, and the program that does it.
    pub used: usize,
    pub program: Held,
    /// The parts of buffers that `bindBufferRange` gave.
    pub ranges: Vec<(u32, i64, i64)>,
}

fn target(g: &Gl, t: u32) -> R<u32> {
    let two = matches!(t, 0x8F36 | 0x8F37 | 0x8C8E | 0x8A11 | PACK | UNPACK);
    check(matches!(t, ARRAY | ELEMENTS) || g.two && two, BAD_ENUM)?;
    Ok(t)
}
fn bound(g: &Gl, t: u32) -> R<Rc<Obj>> {
    let t = target(g, t)?;
    g.st.borrow().buffer(t).map(|h| h.1).ok_or(BAD_OPERATION)
}
/// Buffers of indices cannot be used for anything else.
fn accept(o: &Held, t: u32) -> R {
    let Some((_, o)) = o else { return Ok(()) };
    let (was, copy) = (o.target.get(), matches!(t, 0x8F36 | 0x8F37));
    check(was == 0 || copy || (was == ELEMENTS) == (t == ELEMENTS), BAD_OPERATION)?;
    if was == 0 {
        o.target.set(t);
    }
    Ok(())
}
fn bind(g: &Gl, t: u32, h: Held) {
    g.g().BindBuffer(t, id_of(&h));
    keep(g, t, h);
}
fn keep(g: &Gl, t: u32, h: Held) {
    let mut s = g.st.borrow_mut();
    if t == ELEMENTS {
        s.array().set_part(ELEMENTS, h);
        return;
    }
    s.buffers.retain(|b| b.0 != t);
    s.buffers.extend(h.map(|h| (t, h)));
}
/// Whether a buffer is one of those for transform feedback while it is bound
/// for something else too, or is written at the moment. Then nothing can be
/// done with it.
pub(super) fn also_recorded(g: &Gl, o: &Rc<Obj>) -> bool {
    let s = g.st.borrow();
    let has = |f: &Obj| f.parts.borrow().iter().any(|p| Rc::ptr_eq(&p.1 .1, o));
    has(&s.feedback()) && elsewhere(&s, o) || s.recorders.iter().any(|r| has(r))
}
/// Whether a buffer is bound for something other than transform feedback.
fn elsewhere(s: &State, o: &Rc<Obj>) -> bool {
    s.buffers.iter().any(|b| b.0 != 0x8C8E && Rc::ptr_eq(&b.1 .1, o)) || s.uniform_buffers.iter().any(|b| is(&b.0, o)) || s.array().parts.borrow().iter().any(|p| Rc::ptr_eq(&p.1 .1, o))
}

fn bind_indexed(vm: &mut Vm, g: &Gl, a: &[Value], part: bool) -> R {
    let (t, i, h) = (e(vm, a, 0)?, e(vm, a, 1)?, obj(vm, g, a, 2, Thing::Buffer)?);
    let (at, size) = if part { (long(vm, a, 3)?, long(vm, a, 4)?) } else { (0, 0) };
    check(matches!(t, 0x8C8E | 0x8A11), BAD_ENUM)?;
    let c = g.g();
    let limit = if t == 0x8A11 { g.st.borrow().uniform_buffers.len() as i32 } else { c.get_i(0x8C8B)[0] };
    check((i as i32) < limit && i as i32 >= 0, BAD_VALUE)?;
    if part && h.is_some() {
        check(at >= 0 && size > 0, BAD_VALUE)?;
        let step = if t == 0x8C8E { 4 } else { c.get_i(0x8A34)[0].max(1) as i64 };
        check(at % step == 0 && (t == 0x8A11 || size % 4 == 0), BAD_VALUE)?;
    }
    if t == 0x8C8E {
        check(!g.st.borrow().recording().0, BAD_OPERATION)?;
    }
    accept(&h, t)?;
    if part && h.is_some() {
        c.BindBufferRange(t, i, id_of(&h), at as isize, size as isize);
    } else {
        c.BindBufferBase(t, i, id_of(&h));
    }
    if t == 0x8A11 {
        g.st.borrow_mut().uniform_buffers[i as usize] = (h.clone(), at, size);
    } else {
        let f = g.st.borrow().feedback();
        f.set_part(i, h.clone());
        let mut r = f.feedback.borrow_mut();
        r.ranges.retain(|r| r.0 != i);
        if part && h.is_some() {
            r.ranges.push((i, at, size));
        }
    }
    keep(g, t, h);
    Ok(())
}

fn buffer_data(vm: &mut Vm, g: &Gl, a: &[Value]) -> R {
    let (t, usage) = (e(vm, a, 0)?, e(vm, a, 2)?);
    let v = arg(a, 1);
    let view = vm.view_range(v).is_some();
    let size = if view || v.is_nullish() { 0 } else { long(vm, a, 1)? };
    let o = bound(g, t)?;
    check(matches!(usage, 0x88E0 | 0x88E4 | 0x88E8) || g.two && matches!(usage, 0x88E1 | 0x88E2 | 0x88E5 | 0x88E6 | 0x88E9 | 0x88EA), BAD_ENUM)?;
    check(!v.is_nullish(), BAD_VALUE)?;
    check(!also_recorded(g, &o), BAD_OPERATION)?;
    let c = g.g();
    if view {
        let (start, count) = if g.two { (long(vm, a, 3)?, e(vm, a, 4)? as u64) } else { (0, 0) };
        let (from, r) = part_of_view(vm, v, start, count)?;
        o.size.set(r.len());
        c.buffer_data(t, vm.bytes(from).and_then(|b| b.get(r)).unwrap_or_default(), usage);
    } else {
        check(size >= 0, BAD_VALUE)?;
        if size > i32::MAX as i64 {
            return Err(Fail::Gl(0x505));
        }
        o.size.set(size as usize);
        c.buffer_data(t, &vec![0; size as usize], usage);
    }
    Ok(())
}
fn buffer_sub_data(vm: &mut Vm, g: &Gl, a: &[Value]) -> R {
    let (t, at) = (e(vm, a, 0)?, long(vm, a, 1)?);
    let v = arg(a, 2);
    if vm.view_range(v).is_none() {
        return Err(wrong(vm, 2, "ArrayBuffer"));
    }
    let o = bound(g, t)?;
    check(at >= 0, BAD_VALUE)?;
    check(!also_recorded(g, &o), BAD_OPERATION)?;
    let (start, count) = if g.two { (long(vm, a, 3)?, e(vm, a, 4)? as u64) } else { (0, 0) };
    let (from, r) = part_of_view(vm, v, start, count)?;
    check(at as u64 + r.len() as u64 <= o.size.get() as u64, BAD_VALUE)?;
    if !r.is_empty() {
        g.g().buffer_sub_data(t, at as usize, vm.bytes(from).and_then(|b| b.get(r)).unwrap_or_default());
    }
    Ok(())
}
fn get_buffer_sub_data(vm: &mut Vm, g: &Gl, a: &[Value]) -> R {
    let (t, at) = (e(vm, a, 0)?, long(vm, a, 1)?);
    let v = arg(a, 2);
    if v.as_obj().is_none_or(|o| vm.view_range(v).is_none() || vm.bytes(o).is_some()) {
        return Err(wrong(vm, 2, "ArrayBufferView"));
    }
    let (start, count) = (long(vm, a, 3)?, e(vm, a, 4)? as u64);
    let o = bound(g, t)?;
    let (to, r) = part_of_view(vm, v, start, count)?;
    check(at >= 0 && at as u64 + r.len() as u64 <= o.size.get() as u64, BAD_VALUE)?;
    check(!also_recorded(g, &o), BAD_OPERATION)?;
    if let Some(b) = vm.bytes_mut(to).and_then(|b| b.get_mut(r)) {
        g.g().read_buffer(t, at as usize, b);
    }
    Ok(())
}

// ---- attributes ----------------------------------------------------------

fn slot(g: &Gl, i: u32) -> R<usize> {
    check((i as i32) < g.limits[3] && i as i32 >= 0, BAD_VALUE)?;
    let a = g.st.borrow().array();
    let mut l = a.attributes.borrow_mut();
    if l.len() < g.limits[3] as usize {
        l.resize(g.limits[3] as usize, Attribute::default());
    }
    Ok(i as usize)
}
fn pointer(vm: &mut Vm, g: &Gl, a: &[Value], whole: bool) -> R {
    let (i, size, kind) = (e(vm, a, 0)?, n(vm, a, 1)?, e(vm, a, 2)?);
    let normal = !whole && b(vm, a, 3) != 0;
    let (stride, at) = if whole { (n(vm, a, 3)?, long(vm, a, 4)?) } else { (n(vm, a, 4)?, long(vm, a, 5)?) };
    let bytes = match kind {
        0x1400 | 0x1401 => 1,
        0x1402 | 0x1403 => 2,
        0x1404 | 0x1405 if g.two => 4,
        FLOAT if !whole => 4,
        0x140B if g.two && !whole => 2,
        0x8368 | 0x8D9F if g.two && !whole => 4,
        _ => return Err(BAD_ENUM),
    };
    check((1..=4).contains(&size) && (0..=255).contains(&stride) && at >= 0, BAD_VALUE)?;
    check(stride % bytes == 0 && at % bytes as i64 == 0, BAD_OPERATION)?;
    check(size == 4 || !matches!(kind, 0x8368 | 0x8D9F), BAD_OPERATION)?;
    let k = slot(g, i)?;
    let buffer = g.st.borrow().buffer(ARRAY);
    check(buffer.is_some() || at == 0, BAD_OPERATION)?;
    let c = g.g();
    if whole {
        c.attribute_pointer_i(i, size, kind, stride, at as usize);
    } else {
        c.attribute_pointer(i, size, kind, normal, stride, at as usize);
    }
    let array = g.st.borrow().array();
    array.set_part(i, buffer);
    let mut l = array.attributes.borrow_mut();
    l[k] = Attribute { size, kind, stride, at, whole, ..l[k].clone() };
    Ok(())
}

// ---- drawing -------------------------------------------------------------

/// How much is drawn: vertices up to a number, for a number of instances.
#[derive(Clone, Copy)]
struct Extent {
    /// How many are drawn, which transform feedback has to have room for.
    drawn: u64,
    vertices: Option<u64>,
    instances: Option<u64>,
}

/// Checks what has to be right before anything is drawn.
fn ready(g: &Gl, mode: u32, x: Extent) -> R<Vec<(usize, usize)>> {
    check(mode <= 6, BAD_ENUM)?;
    let s = g.st.borrow();
    let Some((_, p)) = &s.program else { return Err(BAD_OPERATION) };
    let linked = p.linked();
    check(linked.fine, BAD_OPERATION)?;
    let (status, targets) = textures::known(g);
    check(status == 0x8CD5, Fail::Gl(0x506))?;
    check(!textures::timed_views(g), BAD_OPERATION)?;
    // Every colour that is drawn to needs a value of its kind.
    if targets.iter().any(|t| !linked.colours.contains(t)) {
        let c = g.g();
        let shut = |i: u32| c.color_mask(i as usize) == [0; 4];
        let bad = targets.iter().any(|t| !linked.colours.contains(t) && !shut(t.0));
        check(!bad || g.two && c.IsEnabled(0x8C89) != 0, BAD_OPERATION)?;
    }
    if (!linked.second || targets.len() > 1) && g.on("WEBGL_blend_func_extended") {
        let c = g.g();
        let seconds = |n: u32| matches!(c.get_i(n)[0], 0x8589 | 0x88F9..=0x88FB);
        let shut = targets.iter().all(|t| c.color_mask(t.0 as usize) == [0; 4]);
        let few = targets.iter().all(|t| (t.0 as i32) < g.shader_limits.dual.max(1) as i32);
        check(few && (shut || c.IsEnabled(0x0BE2) == 0) || !(0x80C8..=0x80CB).any(seconds), BAD_OPERATION)?;
    }
    // Only the bits that the buffer has count.
    let bits = match &s.draw {
        None => g.stencil,
        Some((_, f)) => f.part(STENCIL).is_some() || f.part(DEPTH_STENCIL).is_some(),
    };
    let [front, back] = if bits && g.g().IsEnabled(0x0B90) != 0 { s.stencil } else { Default::default() };
    check(front == back, BAD_OPERATION)?;
    // Attributes that the program reads need something to read from.
    let array = s.array();
    let l = array.attributes.borrow();
    for (i, _) in l.iter().enumerate().filter(|a| a.1.enabled) {
        check(array.part(i as u32).is_some(), BAD_OPERATION)?;
    }
    let feedback = s.feedback();
    let recorded = |b: &Rc<Obj>| feedback.parts.borrow().iter().any(|p| Rc::ptr_eq(&p.1 .1, b));
    let mut made = 0;
    {
        let r = feedback.feedback.borrow();
        if r.active && !r.paused {
            check(r.mode == mode, BAD_OPERATION)?;
            check((0..r.used as u32).all(|i| feedback.part(i).is_some_and(|b| !elsewhere(&s, &b.1))), BAD_OPERATION)?;
            made = match mode {
                1 => x.drawn / 2 * 2,
                4 => x.drawn / 3 * 3,
                _ => x.drawn,
            } * x.instances.unwrap_or(1);
            check(made <= r.room, BAD_OPERATION)?;
        }
    }
    let mut divided = linked.attributes.is_empty();
    for (at, columns, sort) in &linked.attributes {
        for i in *at..at + columns {
            let Some(d) = l.get(i as usize).filter(|d| d.enabled) else {
                divided = true;
                check(!g.two || programs::attribute_sort_of(&s, i) == *sort, BAD_OPERATION)?;
                continue;
            };
            divided |= d.divisor == 0;
            let Some((_, b)) = array.part(i) else { return Err(BAD_OPERATION) };
            check(!recorded(&b), BAD_OPERATION)?;
            if g.two {
                let given = if !d.whole { 0 } else if matches!(d.kind, 0x1400 | 0x1402 | 0x1404) { 1 } else { 2 };
                check(given == *sort, BAD_OPERATION)?;
            }
            let unit = match d.kind {
                0x1400 | 0x1401 => d.size,
                0x1402 | 0x1403 | 0x140B => 2 * d.size,
                0x8368 | 0x8D9F => 4,
                _ => 4 * d.size,
            } as u64;
            let count = if d.divisor == 0 { x.vertices } else { x.instances.or(Some(1)).map(|n| n.div_ceil(d.divisor as u64)) };
            if let Some(count) = count.filter(|c| *c > 0) {
                let stride = if d.stride == 0 { unit } else { d.stride as u64 };
                check(d.at as u64 + (count - 1) * stride + unit <= b.size.get() as u64, BAD_OPERATION)?;
            }
        }
    }
    if g.on("ANGLE_instanced_arrays") && !g.two {
        check(divided, BAD_OPERATION)?;
    }
    drop(l);
    // Blocks of uniforms need buffers that are large enough.
    for (binding, size) in linked.blocks.borrow().iter() {
        let Some((Some((_, b)), at, given)) = s.uniform_buffers.get(*binding as usize) else { return Err(BAD_OPERATION) };
        let room = if *given > 0 { (*given).min(b.size.get() as i64 - at) } else { b.size.get() as i64 };
        check(room >= *size as i64 && !recorded(b), BAD_OPERATION)?;
    }
    // Nothing may be read and drawn to at the same time.
    let mut bad = Vec::new();
    for (kind, units) in linked.samplers.borrow().iter() {
        let i = textures::place(*kind);
        for &u in units {
            let Some((_, t)) = s.units.get(u as usize).and_then(|l| l[i].as_ref()) else { continue };
            let sampler = s.samplers[u as usize].as_ref().map(|h| h.1.clone());
            let info = t.texture.borrow();
            check(!g.two || info.suits(*kind, sampler.as_deref()), BAD_OPERATION)?;
            if !info.complete(g, sampler.as_deref()) {
                bad.push((u as usize, i));
                continue;
            }
            if let Some((_, f)) = &s.draw {
                let min = sampler.as_deref().map(|s| s.texture.borrow().setting(0x2801));
                let loops = f.parts.borrow().iter().any(|p| Rc::ptr_eq(&p.1 .1, t) && info.reads_level(f.texture.borrow().level_at(p.0), min, t.target.get()));
                check(!loops, BAD_OPERATION)?;
            }
        }
    }
    feedback.feedback.borrow_mut().room -= made;
    Ok(bad)
}
/// Draws with textures that are not complete replaced by black ones.
fn draw(vm: &mut Vm, g: &Gl, mode: u32, x: Extent, empty: bool, f: impl FnOnce(&Context)) -> R {
    let bad = ready(g, mode, x)?;
    let c = g.g();
    if empty {
        return Ok(());
    }
    g.before_draw();
    let active = g.st.borrow().active;
    for &(u, i) in &bad {
        c.ActiveTexture(0x84C0 + u as u32);
        c.BindTexture(textures::TARGETS[i], textures::black(g, i));
    }
    let [r, gr, b, al] = if textures::takes_floats(g) { g.st.borrow().blend } else { g.st.borrow().blend.map(|v| v.clamp(0.0, 1.0)) };
    c.BlendColor(r, gr, b, al);
    f(&c);
    for &(u, i) in &bad {
        c.ActiveTexture(0x84C0 + u as u32);
        c.BindTexture(textures::TARGETS[i], id_of(&g.st.borrow().units[u][i]));
    }
    if !bad.is_empty() {
        c.ActiveTexture(0x84C0 + active as u32);
    }
    g.after_draw(vm);
    Ok(())
}
fn draw_arrays(vm: &mut Vm, g: &Gl, mode: u32, first: i32, count: i32, times: Option<i32>, base: Option<u32>) -> R {
    check(mode <= 6, BAD_ENUM)?;
    check(first >= 0 && count >= 0 && times.is_none_or(|t| t >= 0), BAD_VALUE)?;
    check(first as i64 + count as i64 - 1 <= i32::MAX as i64, BAD_OPERATION)?;
    let empty = count == 0 || times == Some(0);
    let instances = times.map(|t| t as u64 + base.unwrap_or(0) as u64);
    let x = Extent { drawn: count as u64, vertices: Some(if empty { 0 } else { first as u64 + count as u64 }), instances: if empty { Some(0) } else { instances } };
    draw(vm, g, mode, x, empty, |c| match (times, base) {
        (Some(t), Some(b)) => c.DrawArraysInstancedBaseInstance(mode, first, count, t, b),
        (Some(t), None) => c.DrawArraysInstanced(mode, first, count, t),
        _ => c.DrawArrays(mode, first, count),
    })
}
#[allow(clippy::too_many_arguments)]
fn draw_elements(vm: &mut Vm, g: &Gl, mode: u32, count: i32, kind: u32, at: i64, times: Option<i32>, base: Option<(i32, u32)>) -> R {
    check(mode <= 6, BAD_ENUM)?;
    let size = match kind {
        0x1401 => 1,
        0x1403 => 2,
        0x1405 if g.two_or("OES_element_index_uint") => 4,
        _ => return Err(BAD_ENUM),
    };
    check(count >= 0 && at >= 0 && times.is_none_or(|t| t >= 0), BAD_VALUE)?;
    check(at % size == 0, BAD_OPERATION)?;
    let Some((_, b)) = g.st.borrow().buffer(ELEMENTS) else { return Err(BAD_OPERATION) };
    let empty = count == 0 || times == Some(0);
    check(empty || at + count as i64 * size <= b.size.get() as i64, BAD_OPERATION)?;
    check(g.st.borrow().recording() != (true, false), BAD_OPERATION)?;
    let x = Extent { drawn: 0, vertices: empty.then_some(0), instances: if empty { Some(0) } else { times.map(|t| t as u64 + base.map_or(0, |b| b.1 as u64)) } };
    draw(vm, g, mode, x, empty, |c| match base {
        Some((v, i)) => c.draw_elements_base(mode, count, kind, at as usize, times.unwrap_or(1), v, i),
        None => c.draw_elements(mode, count, kind, at as usize, times),
    })
}
/// A list and where to start in it, as the extensions for drawing many
/// things at once take them.
fn many(vm: &mut Vm, a: &[Value], i: usize, n: i32) -> R<Vec<i32>> {
    let (start, l) = (long(vm, a, i + 1)?, ints(vm, arg(a, i), 0, 0)?);
    check(start >= 0 && start as u64 + n as u64 <= l.len() as u64, BAD_OPERATION)?;
    Ok(l[start as usize..start as usize + n as usize].to_vec())
}
fn times(vm: &mut Vm, a: &[Value], i: usize) -> R<i32> {
    let n = n(vm, a, i)?;
    check(n >= 0, BAD_VALUE)?;
    Ok(n)
}

/// Clears what `mask` says, and nothing that is not there.
/// Checks that a buffer of colours takes numbers of a kind.
fn right_kind(g: &Gl, what: u32, i: i32, kind: B) -> R {
    let (status, l) = textures::known(g);
    check(status == 0x8CD5, Fail::Gl(0x506))?;
    check(what != 0x1800 || l.iter().all(|t| t.0 as i32 != i || t.1 == kind), BAD_OPERATION)
}
fn clear(vm: &mut Vm, g: &Gl, mask: u32) -> R {
    check(mask & !0x4500 == 0, BAD_VALUE)?;
    check(textures::known(g).0 == 0x8CD5, Fail::Gl(0x506))?;
    check(!textures::timed_views(g), BAD_OPERATION)?;
    g.before_draw();
    if mask & 0x4000 != 0 {
        check(textures::known(g).1.iter().all(|t| t.1 == B::Float), BAD_OPERATION)?;
    }
    g.g().Clear(mask);
    g.after_draw(vm);
    Ok(())
}

pub(super) const ONE: &[M] = &[
    f!("bindBuffer", 2, |vm, g, a| {
        let (t, h) = (e(vm, a, 0)?, obj(vm, g, a, 1, Thing::Buffer)?);
        let t = target(g, t)?;
        accept(&h, t)?;
        bind(g, t, h);
        Ok(())
    }),
    f!("bufferData", 3, |vm, g, a| buffer_data(vm, g, a)),
    f!("bufferSubData", 3, |vm, g, a| buffer_sub_data(vm, g, a)),
    f!("getBufferParameter", 2, Value::Null, |vm, g, a| {
        let (t, what) = (e(vm, a, 0)?, e(vm, a, 1)?);
        target(g, t)?;
        check(matches!(what, 0x8764 | 0x8765), BAD_ENUM)?;
        bound(g, t)?;
        Ok(g.g().buffer_info(t, what))
    }),
    f!("enableVertexAttribArray", 1, |vm, g, a| {
        let i = e(vm, a, 0)?;
        let k = slot(g, i)?;
        g.st.borrow().array().attributes.borrow_mut()[k].enabled = true;
        g.g().EnableVertexAttribArray(i);
        Ok(())
    }),
    f!("disableVertexAttribArray", 1, |vm, g, a| {
        let i = e(vm, a, 0)?;
        let k = slot(g, i)?;
        g.st.borrow().array().attributes.borrow_mut()[k].enabled = false;
        g.g().DisableVertexAttribArray(i);
        Ok(())
    }),
    f!("vertexAttribPointer", 6, |vm, g, a| pointer(vm, g, a, false)),
    f!("getVertexAttribOffset", 2, Value::Num(0.0), |vm, g, a| {
        let (i, what) = (e(vm, a, 0)?, e(vm, a, 1)?);
        let k = slot(g, i)?;
        check(what == 0x8645, BAD_ENUM)?;
        let at = g.st.borrow().array().attributes.borrow()[k].at;
        Ok(Value::Num(at as f64))
    }),
    f!("getVertexAttrib", 2, Value::Null, |vm, g, a| {
        let (i, what) = (e(vm, a, 0)?, e(vm, a, 1)?);
        let k = slot(g, i)?;
        let array = g.st.borrow().array();
        let d = array.attributes.borrow()[k].clone();
        Ok(match what {
            0x8622 => Value::Bool(d.enabled),
            0x8623 => d.size.out(),
            0x8624 => d.stride.out(),
            0x8625 => d.kind.out(),
            0x886A => Value::Bool(g.g().attribute_info(i, what)[0] != 0.0),
            0x889F => value_of(&array.part(i)),
            0x88FD if g.two => Value::Bool(d.whole),
            0x88FE if g.two_or("ANGLE_instanced_arrays") => d.divisor.out(),
            0x8626 => match programs::attribute_sort(g, i) {
                0 => {
                    let v = g.g().attribute_info(i, what);
                    float_array(vm, &v)
                }
                1 => {
                    let v = g.g().attribute_info_i(i, what);
                    int_array(vm, &v)
                }
                _ => {
                    let v = g.g().attribute_info_i(i, what).map(|v| v as u32);
                    uint_array(vm, &v)
                }
            },
            _ => return Err(BAD_ENUM),
        })
    }),
    f!("drawArrays", 3, |vm, g, a| {
        let (mode, first, count) = (e(vm, a, 0)?, n(vm, a, 1)?, n(vm, a, 2)?);
        draw_arrays(vm, g, mode, first, count, None, None)
    }),
    f!("drawElements", 4, |vm, g, a| {
        let (mode, count, kind, at) = (e(vm, a, 0)?, n(vm, a, 1)?, e(vm, a, 2)?, long(vm, a, 3)?);
        draw_elements(vm, g, mode, count, kind, at, None, None)
    }),
    f!("clear", 1, |vm, g, a| {
        let mask = e(vm, a, 0)?;
        clear(vm, g, mask)
    }),
];

pub(super) const TWO: &[M] = &[
    f!("bindVertexArray", 1, |vm, g, a| {
        let h = obj(vm, g, a, 0, Thing::VertexArray)?;
        if let Some((_, o)) = &h {
            o.target.set(1);
        }
        let mut s = g.st.borrow_mut();
        s.vertex_array = h;
        g.g().BindVertexArray(s.array().id());
        Ok(())
    }),
    f!("bindBufferBase", 3, |vm, g, a| bind_indexed(vm, g, a, false)),
    f!("bindBufferRange", 5, |vm, g, a| bind_indexed(vm, g, a, true)),
    f!("copyBufferSubData", 5, |vm, g, a| {
        let (from, to) = (e(vm, a, 0)?, e(vm, a, 1)?);
        let (x, y, count) = (long(vm, a, 2)?, long(vm, a, 3)?, long(vm, a, 4)?);
        let (p, q) = (bound(g, from)?, bound(g, to)?);
        check(x >= 0 && y >= 0 && count >= 0, BAD_VALUE)?;
        check(x + count <= p.size.get() as i64 && y + count <= q.size.get() as i64, BAD_VALUE)?;
        check(!Rc::ptr_eq(&p, &q) || x + count <= y || y + count <= x, BAD_VALUE)?;
        check((p.target.get() == ELEMENTS) == (q.target.get() == ELEMENTS), BAD_OPERATION)?;
        check(!also_recorded(g, &p) && !also_recorded(g, &q), BAD_OPERATION)?;
        g.g().CopyBufferSubData(from, to, x as isize, y as isize, count as isize);
        Ok(())
    }),
    f!("getBufferSubData", 3, |vm, g, a| get_buffer_sub_data(vm, g, a)),
    f!("vertexAttribIPointer", 5, |vm, g, a| pointer(vm, g, a, true)),
    f!("vertexAttribDivisor", 2, |vm, g, a| {
        let (i, d) = (e(vm, a, 0)?, e(vm, a, 1)?);
        let k = slot(g, i)?;
        g.st.borrow().array().attributes.borrow_mut()[k].divisor = d;
        g.g().VertexAttribDivisor(i, d);
        Ok(())
    }),
    f!("drawArraysInstanced", 4, |vm, g, a| {
        let (mode, first, count, times) = (e(vm, a, 0)?, n(vm, a, 1)?, n(vm, a, 2)?, n(vm, a, 3)?);
        draw_arrays(vm, g, mode, first, count, Some(times), None)
    }),
    f!("drawElementsInstanced", 5, |vm, g, a| {
        let (mode, count, kind, at, times) = (e(vm, a, 0)?, n(vm, a, 1)?, e(vm, a, 2)?, long(vm, a, 3)?, n(vm, a, 4)?);
        draw_elements(vm, g, mode, count, kind, at, Some(times), None)
    }),
    f!("drawRangeElements", 6, |vm, g, a| {
        let (mode, start, end) = (e(vm, a, 0)?, e(vm, a, 1)?, e(vm, a, 2)?);
        let (count, kind, at) = (n(vm, a, 3)?, e(vm, a, 4)?, long(vm, a, 5)?);
        check(end >= start, BAD_VALUE)?;
        draw_elements(vm, g, mode, count, kind, at, None, None)
    }),
    f!("drawArraysInstancedBaseInstance", 5, |vm, g, a| {
        let (mode, first, count, times, base) = (e(vm, a, 0)?, n(vm, a, 1)?, n(vm, a, 2)?, n(vm, a, 3)?, e(vm, a, 4)?);
        draw_arrays(vm, g, mode, first, count, Some(times), Some(base))
    }),
    f!("drawElementsInstancedBaseVertexBaseInstance", 7, |vm, g, a| {
        let (mode, count, kind, at) = (e(vm, a, 0)?, n(vm, a, 1)?, e(vm, a, 2)?, long(vm, a, 3)?);
        let (times, vertex, base) = (n(vm, a, 4)?, n(vm, a, 5)?, e(vm, a, 6)?);
        draw_elements(vm, g, mode, count, kind, at, Some(times), Some((vertex, base)))
    }),
    f!("multiDrawArrays", 6, |vm, g, a| {
        let (mode, k) = (e(vm, a, 0)?, times(vm, a, 5)?);
        let (first, count) = (many(vm, a, 1, k)?, many(vm, a, 3, k)?);
        for i in 0..k as usize {
            programs::set_draw_id(g, i as i32);
            draw_arrays(vm, g, mode, first[i], count[i], None, None)?;
        }
        programs::set_draw_id(g, 0);
        Ok(())
    }),
    f!("multiDrawElements", 7, |vm, g, a| {
        let (mode, kind, k) = (e(vm, a, 0)?, e(vm, a, 3)?, times(vm, a, 6)?);
        let (count, at) = (many(vm, a, 1, k)?, many(vm, a, 4, k)?);
        for i in 0..k as usize {
            programs::set_draw_id(g, i as i32);
            draw_elements(vm, g, mode, count[i], kind, at[i] as i64, None, None)?;
        }
        programs::set_draw_id(g, 0);
        Ok(())
    }),
    f!("multiDrawArraysInstanced", 8, |vm, g, a| {
        let (mode, k) = (e(vm, a, 0)?, times(vm, a, 7)?);
        let (first, count, times) = (many(vm, a, 1, k)?, many(vm, a, 3, k)?, many(vm, a, 5, k)?);
        for i in 0..k as usize {
            programs::set_draw_id(g, i as i32);
            draw_arrays(vm, g, mode, first[i], count[i], Some(times[i]), None)?;
        }
        programs::set_draw_id(g, 0);
        Ok(())
    }),
    f!("multiDrawElementsInstanced", 9, |vm, g, a| {
        let (mode, kind, k) = (e(vm, a, 0)?, e(vm, a, 3)?, times(vm, a, 8)?);
        let (count, at, times) = (many(vm, a, 1, k)?, many(vm, a, 4, k)?, many(vm, a, 6, k)?);
        for i in 0..k as usize {
            programs::set_draw_id(g, i as i32);
            draw_elements(vm, g, mode, count[i], kind, at[i] as i64, Some(times[i]), None)?;
        }
        programs::set_draw_id(g, 0);
        Ok(())
    }),
    f!("multiDrawArraysInstancedBaseInstance", 10, |vm, g, a| {
        let (mode, k) = (e(vm, a, 0)?, times(vm, a, 9)?);
        let (first, count, times, base) = (many(vm, a, 1, k)?, many(vm, a, 3, k)?, many(vm, a, 5, k)?, many(vm, a, 7, k)?);
        for i in 0..k as usize {
            programs::set_draw_id(g, i as i32);
            draw_arrays(vm, g, mode, first[i], count[i], Some(times[i]), Some(base[i] as u32))?;
        }
        programs::set_draw_id(g, 0);
        Ok(())
    }),
    f!("multiDrawElementsInstancedBaseVertexBaseInstance", 13, |vm, g, a| {
        let (mode, kind, k) = (e(vm, a, 0)?, e(vm, a, 3)?, times(vm, a, 12)?);
        let (count, at, times) = (many(vm, a, 1, k)?, many(vm, a, 4, k)?, many(vm, a, 6, k)?);
        let (vertex, base) = (many(vm, a, 8, k)?, many(vm, a, 10, k)?);
        for i in 0..k as usize {
            programs::set_draw_id(g, i as i32);
            draw_elements(vm, g, mode, count[i], kind, at[i] as i64, Some(times[i]), Some((vertex[i], base[i] as u32)))?;
        }
        programs::set_draw_id(g, 0);
        Ok(())
    }),
    f!("clearBufferfv", 3, |vm, g, a| {
        let (k, i, l) = (e(vm, a, 0)?, n(vm, a, 1)?, floats(vm, arg(a, 2), 0, 0)?);
        let start = long(vm, a, 3)?;
        let need = match k {
            0x1800 => 4,
            0x1801 => 1,
            _ => return Err(BAD_ENUM),
        };
        check(start >= 0 && start as usize + need <= l.len(), BAD_VALUE)?;
        let mut v = [0.0; 4];
        v[..need].copy_from_slice(&l[start as usize..start as usize + need]);
        right_kind(g, k, i, B::Float)?;
        g.before_draw();
        g.g().clear_buffer_f(k, i, &v);
        g.after_draw(vm);
        Ok(())
    }),
    f!("clearBufferiv", 3, |vm, g, a| {
        let (k, i, l) = (e(vm, a, 0)?, n(vm, a, 1)?, ints(vm, arg(a, 2), 0, 0)?);
        let start = long(vm, a, 3)?;
        let need = match k {
            0x1800 => 4,
            0x1802 => 1,
            _ => return Err(BAD_ENUM),
        };
        check(start >= 0 && start as usize + need <= l.len(), BAD_VALUE)?;
        let mut v = [0; 4];
        v[..need].copy_from_slice(&l[start as usize..start as usize + need]);
        right_kind(g, k, i, B::Int)?;
        g.before_draw();
        g.g().clear_buffer_i(k, i, &v);
        g.after_draw(vm);
        Ok(())
    }),
    f!("clearBufferuiv", 3, |vm, g, a| {
        let (k, i, l) = (e(vm, a, 0)?, n(vm, a, 1)?, uints(vm, arg(a, 2), 0, 0)?);
        let start = long(vm, a, 3)?;
        check(k == 0x1800, BAD_ENUM)?;
        check(start >= 0 && start as usize + 4 <= l.len(), BAD_VALUE)?;
        let mut v = [0; 4];
        v.copy_from_slice(&l[start as usize..start as usize + 4]);
        right_kind(g, k, i, B::Uint)?;
        g.before_draw();
        g.g().clear_buffer_u(k, i, &v);
        g.after_draw(vm);
        Ok(())
    }),
    f!("clearBufferfi", 4, |vm, g, a| {
        let (k, i, d, s) = (e(vm, a, 0)?, n(vm, a, 1)?, fl(vm, a, 2)?, n(vm, a, 3)?);
        check(textures::known(g).0 == 0x8CD5, Fail::Gl(0x506))?;
        g.before_draw();
        g.g().ClearBufferfi(k, i, d, s);
        g.after_draw(vm);
        Ok(())
    }),
];
