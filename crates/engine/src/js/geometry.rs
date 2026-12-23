//! Sizes, positions and scrolling (CSSOM View, Geometry Interfaces).

use super::classes as c;
use super::*;
use crate::core::find_fragment;
use rustium_css::style::{Display, Overflow, Position};
use rustium_js::object::Prop;
use rustium_layout::{Fragment, FragmentKind};
use rustium_paint::{scroll_area, scroll_range, Rect};
use std::cell::Cell;

struct RectData([Cell<f64>; 4]);
impl HostData for RectData {}
struct RectList(Vec<Value>);
impl HostData for RectList {
    fn trace(&self, f: &mut dyn FnMut(Value)) {
        self.0.iter().for_each(|v| f(*v));
    }
}

pub(crate) fn new_rect(vm: &mut Vm, r: Rect) -> Value {
    let v = [r.x0, r.y0, r.w(), r.h()].map(|v| Cell::new(v as f64));
    Value::Obj(new_object(vm, c::DOM_RECT, 0, Some(Rc::new(RectData(v)))))
}

pub(super) fn get_own(vm: &mut Vm, o: ObjId, class: u32, key: PropKey) -> Res<Option<Prop>> {
    let (c::DOM_RECT_LIST, PropKey::Index(i)) = (class, key) else { return Ok(None) };
    let l: Rc<RectList> = host_data(vm, Value::Obj(o))?;
    Ok(l.0.get(i as usize).map(|&value| Prop { value, attrs: E | C }))
}
pub(super) fn own_keys(vm: &mut Vm, o: ObjId, class: u32) -> Res<Vec<PropKey>> {
    if class != c::DOM_RECT_LIST {
        return Ok(Vec::new());
    }
    let l: Rc<RectList> = host_data(vm, Value::Obj(o))?;
    Ok((0..l.0.len() as u32).map(PropKey::Index).collect())
}

/// The box of an element, in viewport coordinates.
pub(crate) fn client_rect(core: &mut Core, n: NodeId) -> Option<Rect> {
    core.update();
    let (sx, sy) = core.scroll.page;
    let r = *core.rects().get(&n)?;
    Some(Rect { x0: r.x0 - sx, y0: r.y0 - sy, x1: r.x1 - sx, y1: r.y1 - sy })
}

/// The boxes of an element, or of a text node, in viewport coordinates.
pub(crate) fn client_rects(core: &mut Core, n: NodeId) -> Vec<Rect> {
    fn visit(f: &Fragment, x: f32, y: f32, n: NodeId, core: &Core, out: &mut Vec<Rect>) {
        let (sx, sy) = f.node.and_then(|n| core.scroll.elements.get(&n).copied()).unwrap_or_default();
        for c in &f.children {
            let (x, y) = (x + c.x - sx, y + c.y - sy);
            if (c.node == Some(n) || c.split == Some(n)) && !matches!(c.kind, FragmentKind::Text(_)) {
                out.push(Rect::new(x, y, c.w, c.h));
                continue;
            }
            visit(c, x, y, n, core, out);
        }
    }
    core.update();
    let mut out = Vec::new();
    let (sx, sy) = core.scroll.page;
    if let Some(l) = &core.layout {
        visit(l, -sx, -sy, n, core, &mut out);
    }
    if out.len() < 2 {
        return client_rect(core, n).into_iter().collect();
    }
    out
}

/// Whether scrolling an element means scrolling the page.
fn is_viewport(core: &Core, n: NodeId) -> bool {
    if core.quirks() {
        return core.doc.is_html(n, "body") && core.in_page(n);
    }
    core.doc.document_element() == Some(n)
}

fn fragment(core: &Core, n: NodeId) -> Option<(&Fragment, f32, f32)> {
    find_fragment(core.layout.as_ref()?, n, 0.0, 0.0)
}
fn is_inline(f: &Fragment) -> bool {
    f.style.display.is_inline_box() && !matches!(f.kind, FragmentKind::Replaced(_)) && !f.style.is_out_of_flow() && !f.style.is_floating()
}

/// The size of the padding box.
fn client_size(core: &mut Core, n: NodeId) -> (f32, f32) {
    core.update();
    if is_viewport(core, n) || core.doc.document_element() == Some(n) {
        return core.port();
    }
    match fragment(core, n) {
        Some((f, ..)) if !is_inline(f) => {
            let b = |i| f.style.border(i);
            ((f.w - b(1) - b(3) - f.bars[0]).max(0.0), (f.h - b(0) - b(2) - f.bars[1]).max(0.0))
        }
        _ => (0.0, 0.0),
    }
}
fn scroll_size(core: &mut Core, n: NodeId) -> (f32, f32) {
    let client = client_size(core, n);
    if is_viewport(core, n) {
        let s = core.size();
        return (s.0.max(client.0), s.1.max(client.1));
    }
    let Some((f, ..)) = fragment(core, n).filter(|f| !is_inline(f.0)) else { return client };
    let all = scroll_area(f);
    (client.0.max(all.w()), client.1.max(all.h()))
}

fn scroll_position(core: &mut Core, n: NodeId) -> (f32, f32) {
    if is_viewport(core, n) {
        core.update();
        return core.scroll.page;
    }
    core.scroll.elements.get(&n).copied().unwrap_or_default()
}

/// Scrolls an element, or the page for its root, as far as possible.
pub(crate) fn scroll_element(core: &mut Core, n: NodeId, x: Option<f32>, y: Option<f32>) {
    core.update();
    if is_viewport(core, n) {
        let (px, py) = core.scroll.page;
        core.scroll_to(x.unwrap_or(px), y.unwrap_or(py));
        return;
    }
    let Some((f, ..)) = fragment(core, n) else { return };
    if is_inline(f) || f.style.overflow_x == Overflow::Visible && f.style.overflow_y == Overflow::Visible {
        return;
    }
    let max = scroll_range(f);
    let old = core.scroll.elements.get(&n).copied().unwrap_or_default();
    let new = (x.unwrap_or(old.0).clamp(max.x0, max.x1), y.unwrap_or(old.1).clamp(max.y0, max.y1));
    if new != old {
        core.scroll.elements.insert(n, new);
        core.scrolled(Some(n));
    }
}

/// Where the edge of a box goes in what scrolls it.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Align {
    Start,
    Center,
    End,
    Nearest,
}
fn aligned(at: Align, (from, to): (f32, f32), size: f32) -> f32 {
    match at {
        Align::Start => from,
        Align::End => to - size,
        Align::Center => (from + to - size) / 2.0,
        Align::Nearest if from >= 0.0 && to <= size => 0.0,
        Align::Nearest if from <= 0.0 && to >= size => 0.0,
        Align::Nearest if (from < 0.0) == (to - from <= size) => from,
        Align::Nearest => to - size,
    }
}

/// Scrolls everything around an element so that it can be seen.
pub(crate) fn scroll_into_view(core: &mut Core, n: NodeId, block: Align, inline: Align) {
    core.update();
    let mut up = core.doc.flat_parent(n);
    while let Some(p) = up {
        up = core.doc.flat_parent(p);
        let clips = core.styles.get(p).is_some_and(|s| s.overflow_y != Overflow::Visible || s.overflow_x != Overflow::Visible);
        if !clips || is_viewport(core, p) {
            continue;
        }
        let (Some(r), Some(port)) = (client_rect(core, n), client_rect(core, p)) else { continue };
        let (w, h) = client_size(core, p);
        let border = fragment(core, p).map_or((0.0, 0.0), |(f, ..)| (f.style.border(3), f.style.border(0)));
        let (px, py) = (port.x0 + border.0, port.y0 + border.1);
        let dx = aligned(inline, (r.x0 - px, r.x1 - px), w);
        let dy = aligned(block, (r.y0 - py, r.y1 - py), h);
        let old = scroll_position(core, p);
        scroll_element(core, p, Some(old.0 + dx), Some(old.1 + dy));
    }
    let Some(r) = client_rect(core, n) else { return };
    let dx = aligned(inline, (r.x0, r.x1), core.port().0);
    let dy = aligned(block, (r.y0, r.y1), core.port().1);
    let (x, y) = core.scroll.page;
    if dx != 0.0 || dy != 0.0 {
        core.scroll_to(x + dx, y + dy);
    }
}

fn offset_parent(core: &Core, n: NodeId) -> Option<NodeId> {
    let s = core.styles.get(n)?;
    // Fixed boxes can belong to transformed elements and such.
    let held = || std::iter::successors(core.doc.flat_parent(n), |&p| core.doc.flat_parent(p)).any(|p| core.styles.get(p).is_some_and(|s| s.holds_fixed()));
    if s.position == Position::Fixed && !held() || core.doc.is_html(n, "body") || core.doc.document_element() == Some(n) {
        return None;
    }
    fragment(core, n)?;
    let still = s.position == Position::Static;
    // What is above the page is not in anything else.
    if core.doc.element(n).is_some_and(|e| e.state.layer != 0) {
        return core.doc.descendants(core.doc.page).find(|&n| core.doc.is_html(n, "body"));
    }
    let mut up = core.doc.flat_parent(n);
    while let Some(p) = up {
        let positioned = core.styles.get(p).is_some_and(|s| s.position != Position::Static || s.is_transformed() || s.holds_fixed());
        let table = still && ["td", "th", "table"].iter().any(|t| core.doc.is_html(p, t));
        if positioned || table || core.doc.is_html(p, "body") {
            return Some(p);
        }
        up = core.doc.flat_parent(p);
    }
    None
}
fn offset_position(core: &mut Core, n: NodeId) -> (f32, f32) {
    core.update();
    let Some((_, x, y)) = fragment(core, n) else { return (0.0, 0.0) };
    let Some(p) = offset_parent(core, n) else { return (x, y) };
    if core.doc.is_html(p, "body") && core.styles.get(p).is_some_and(|s| s.position == Position::Static) {
        return (x, y);
    }
    match fragment(core, p) {
        Some((f, px, py)) => (x - px - f.style.border(3), y - py - f.style.border(0)),
        None => (x, y),
    }
}
fn offset_size(core: &mut Core, n: NodeId) -> (f32, f32) {
    core.update();
    match fragment(core, n) {
        Some((f, ..)) if !is_inline(f) => (f.w, f.h),
        _ => core.rects().get(&n).map_or((0.0, 0.0), |r| (r.w(), r.h())),
    }
}

fn round(v: f32) -> Res {
    Ok(Value::Num((v as f64 + 1e-4).round() + 0.0))
}

/// The arguments of `scrollTo` and `scrollBy`: numbers or a dictionary.
fn scroll_args(vm: &mut Vm, args: &[Value]) -> Res<(Option<f32>, Option<f32>)> {
    let get = |vm: &mut Vm, v: Value| -> Res<Option<f32>> {
        if v.is_undefined() {
            return Ok(None);
        }
        let n = vm.to_number(v)?;
        Ok(Some(if n.is_finite() { n as f32 } else { 0.0 }))
    };
    if args.len() < 2 {
        let d = arg(args, 0);
        let (x, y) = (member(vm, d, "left")?, member(vm, d, "top")?);
        return Ok((get(vm, x)?, get(vm, y)?));
    }
    Ok((get(vm, args[0])?, get(vm, args[1])?))
}
fn scroll_to(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let n = element(vm, this)?;
    let (x, y) = scroll_args(vm, args)?;
    scroll_element(super::frames::fitted(vm), n, x, y);
    Ok(Value::Undefined)
}
/// `window.scrollTo()` and `window.scrollBy()`.
fn scroll_page(vm: &mut Vm, args: &[Value], by: bool) -> Res {
    let (x, y) = scroll_args(vm, args)?;
    super::frames::refit(vm);
    let core = core(vm);
    core.update();
    let (px, py) = core.scroll.page;
    if by {
        core.scroll_to(px + x.unwrap_or(0.0), py + y.unwrap_or(0.0));
    } else {
        core.scroll_to(x.unwrap_or(px), y.unwrap_or(py));
    }
    Ok(Value::Undefined)
}

fn into_view(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let n = element(vm, this)?;
    let o = arg(args, 0);
    let (mut block, mut inline) = (Align::Start, Align::Nearest);
    if o.as_obj().is_some() {
        for (name, to) in [("block", &mut block), ("inline", &mut inline)] {
            let v = member(vm, o, name)?;
            if !v.is_undefined() {
                *to = match vm.to_text(v)?.as_str() {
                    "center" => Align::Center,
                    "end" => Align::End,
                    "nearest" => Align::Nearest,
                    _ => Align::Start,
                };
            }
        }
    } else if !o.is_undefined() && !vm.truthy(o) {
        block = Align::End;
    }
    scroll_into_view(super::frames::fitted(vm), n, block, inline);
    Ok(Value::Undefined)
}

/// Elements under a point, topmost first.
fn at_point(vm: &mut Vm, args: &[Value], all: bool) -> Res<Vec<NodeId>> {
    let (x, y) = (number(vm, args, 0)? as f32, number(vm, args, 1)? as f32);
    super::frames::refit(vm);
    let core = core(vm);
    core.update();
    if !(0.0..=core.viewport.width).contains(&x) || !(0.0..=core.viewport.height).contains(&y) {
        return Ok(Vec::new());
    }
    let mut hit = core.hit(x, y).node.or(core.doc.document_element());
    while let Some(n) = hit.filter(|&n| core.doc.element(n).is_none()) {
        hit = core.doc.flat_parent(n);
    }
    let Some(n) = hit else { return Ok(Vec::new()) };
    if !all {
        return Ok(vec![event::retarget(core, n, Some(core.doc.page))]);
    }
    let rects = core.rects();
    let (sx, sy) = core.scroll.page;
    let covers = |n: &NodeId| {
        rects.get(n).is_some_and(|r| (r.x0..r.x1).contains(&(x + sx)) && (r.y0..r.y1).contains(&(y + sy)))
    };
    let chain = core.ancestors(Some(n));
    let chain = chain.into_iter().filter(|a| core.doc.element(*a).is_some() && (*a == n || covers(a)));
    let mut out: Vec<NodeId> = chain.map(|a| event::retarget(core, a, Some(core.doc.page))).collect();
    out.dedup();
    Ok(out)
}

fn is_rendered(core: &mut Core, n: NodeId) -> bool {
    core.update();
    fragment(core, n).is_some()
}

/// `[isIntersecting, ratio, target rect, root rect, visible part]`, for an
/// `IntersectionObserver`.
fn intersection(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let n = node_arg(vm, args, 0)?;
    let page = page(vm);
    let root = optional_node(vm, args, 1)?.filter(|&r| r != page);
    let mut margins = [0.0f32; 4];
    for (i, m) in vm.array_like(arg(args, 2))?.into_iter().enumerate().take(4) {
        // Numbers are pixels; strings are percentages.
        margins[i] = match m {
            Value::Num(n) => n as f32,
            m => {
                let t = vm.to_text(m)?;
                let core = core(vm);
                let basis = if i % 2 == 0 { core.viewport.height } else { core.viewport.width };
                t.trim_end_matches('%').parse::<f32>().unwrap_or(0.0) / 100.0 * basis
            }
        };
    }
    super::frames::refit(vm);
    let core = core(vm);
    core.update();
    let target = client_rect(core, n);
    let port = match root {
        Some(r) => client_rect(core, r).unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0)),
        None => Rect::new(0.0, 0.0, core.viewport.width, core.viewport.height),
    };
    let port = Rect { x0: port.x0 - margins[3], y0: port.y0 - margins[0], x1: port.x1 + margins[1], y1: port.y1 + margins[2] };
    let mut seen = target;
    let clip = |a: Rect, b: Rect| {
        let r = Rect { x0: a.x0.max(b.x0), y0: a.y0.max(b.y0), x1: a.x1.min(b.x1), y1: a.y1.min(b.y1) };
        (r.x0 <= r.x1 && r.y0 <= r.y1).then_some(r)
    };
    let mut up = core.doc.flat_parent(n);
    let mut inside = root.is_none();
    while let Some(p) = up {
        if Some(p) == root {
            inside = true;
            break;
        }
        let clips = core.styles.get(p).is_some_and(|s| s.overflow_x != Overflow::Visible || s.overflow_y != Overflow::Visible);
        if clips {
            if let Some(r) = client_rect(core, p) {
                seen = seen.and_then(|s| clip(s, r));
            }
        }
        up = core.doc.flat_parent(p);
    }
    seen = seen.filter(|_| inside).and_then(|s| clip(s, port));
    let empty = Rect::new(0.0, 0.0, 0.0, 0.0);
    let t = target.unwrap_or(empty);
    let area = t.w() * t.h();
    let ratio = match seen {
        Some(s) if area > 0.0 => s.w() * s.h() / area,
        Some(_) => 1.0,
        None => 0.0,
    };
    let rects = [t, port, seen.unwrap_or(empty)].map(|r| new_rect(vm, r));
    let v = [Value::Bool(seen.is_some()), Value::Num(ratio as f64)].into_iter().chain(rects).collect();
    Ok(Value::Obj(vm.new_array(v)))
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        M::Fn("intersection", 3, intersection),
        // Left and top padding, then the sizes of the content and border boxes.
        M::Fn("boxes", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            super::frames::refit(vm);
            let core = core(vm);
            core.update();
            let v = match fragment(core, n) {
                Some((f, ..)) if !is_inline(f) => {
                    let e = |a: usize, b: usize| f.style.border(a) + f.style.border(b) + f.padding[a] + f.padding[b];
                    [f.padding[3], f.padding[0], (f.w - e(1, 3)).max(0.0), (f.h - e(0, 2)).max(0.0), f.w, f.h]
                }
                _ => [0.0; 6],
            };
            let v = v.map(|v| Value::Num(v as f64)).to_vec();
            Ok(Value::Obj(vm.new_array(v)))
        }),
        M::Fn("scrollTo", 0, |vm, _, args| scroll_page(vm, args, false)),
        M::Fn("scrollBy", 0, |vm, _, args| scroll_page(vm, args, true)),
        // The lines that path data stands for.
        M::Fn("pathLines", 1, |vm, _, args| {
            let d = text(vm, args, 0)?;
            let mut out = Vec::new();
            for l in rustium_paint::path_lines(&d) {
                let l = l.into_iter().flat_map(|(x, y)| [Value::Num(x as f64), Value::Num(y as f64)]).collect();
                let l = vm.new_array(l);
                out.push(Value::Obj(l));
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        // Width, height, scale, whether dark, scroll position.
        M::Fn("viewport", 0, |vm, _, _| {
            let core = core(vm);
            if core.needs_update() && core.scroll.page != (0.0, 0.0) {
                core.update();
            }
            let v = core.viewport;
            let s = core.scroll.page;
            let l = [v.width, v.height, v.scale, v.dark as u8 as f32, s.0, s.1].map(|v| Value::Num(v as f64)).to_vec();
            Ok(Value::Obj(vm.new_array(l)))
        }),
    ];
    define(vm, o, "", NATIVES, None);
}

fn rect(vm: &mut Vm, this: Value) -> Res<Rc<RectData>> {
    host_data(vm, this)
}
fn rect_side(vm: &mut Vm, this: Value, side: usize) -> Res {
    let r = rect(vm, this)?;
    let [x, y, w, h] = [0, 1, 2, 3].map(|i| r.0[i].get());
    Ok(Value::Num(match side {
        0 => y.min(y + h),
        1 => x.max(x + w),
        2 => y.max(y + h),
        _ => x.min(x + w),
    }))
}
fn rect_ctor(vm: &mut Vm, class: u32, args: &[Value]) -> Res {
    let mut v = [0.0; 4];
    for (i, v) in v.iter_mut().enumerate() {
        if !arg(args, i).is_undefined() {
            *v = number(vm, args, i)?;
        }
    }
    construct(vm, class, 0, Some(Rc::new(RectData(v.map(Cell::new)))))
}
fn from_rect(vm: &mut Vm, class: u32, args: &[Value]) -> Res {
    let mut v = [0.0; 4];
    for (v, name) in v.iter_mut().zip(["x", "y", "width", "height"]) {
        let m = member(vm, arg(args, 0), name)?;
        if !m.is_undefined() {
            *v = vm.to_number(m)?;
        }
    }
    Ok(Value::Obj(new_object(vm, class, 0, Some(Rc::new(RectData(v.map(Cell::new)))))))
}

macro_rules! rect_part {
    ($name:literal, $i:literal) => {
        M::GetSet(
            $name,
            |vm, this, _| Ok(Value::Num(rect(vm, this)?.0[$i].get())),
            |vm, this, args| {
                let v = number(vm, args, 0)?;
                rect(vm, this)?.0[$i].set(v);
                Ok(Value::Undefined)
            },
        )
    };
}
macro_rules! rect_read {
    ($name:literal, $i:literal) => {
        M::Get($name, |vm, this, _| Ok(Value::Num(rect(vm, this)?.0[$i].get())))
    };
}
macro_rules! size {
    ($name:literal, $f:ident, $side:tt) => {
        M::Get($name, |vm, this, _| {
            let n = element(vm, this)?;
            round($f(super::frames::fitted(vm), n).$side)
        })
    };
}
macro_rules! border {
    ($name:literal, $side:literal) => {
        M::Get($name, |vm, this, _| {
            let n = element(vm, this)?;
            super::frames::refit(vm);
            let core = core(vm);
            core.update();
            round(fragment(core, n).filter(|f| !is_inline(f.0)).map_or(0.0, |(f, ..)| f.style.border($side)))
        })
    };
}

const POINTS: &[M] = &[
    M::Fn("elementFromPoint", 2, |vm, _, args| {
        let l = at_point(vm, args, false)?;
        Ok(wrap_opt(vm, l.first().copied()))
    }),
    M::Fn("elementsFromPoint", 2, |vm, _, args| {
        let l = at_point(vm, args, true)?;
        let l = wrap_all(vm, &l);
        Ok(Value::Obj(vm.new_array(l)))
    }),
];

pub(super) const DEFS: &[Def] = &[
    Def { class: c::DOCUMENT, ctor: None, members: POINTS },
    Def { class: c::SHADOW_ROOT, ctor: None, members: POINTS },
    Def {
        class: c::DOM_RECT_READ_ONLY,
        ctor: Some((0, |vm, _, args| rect_ctor(vm, c::DOM_RECT_READ_ONLY, args))),
        members: &[
            rect_read!("x", 0),
            rect_read!("y", 1),
            rect_read!("width", 2),
            rect_read!("height", 3),
            M::Get("top", |vm, this, _| rect_side(vm, this, 0)),
            M::Get("right", |vm, this, _| rect_side(vm, this, 1)),
            M::Get("bottom", |vm, this, _| rect_side(vm, this, 2)),
            M::Get("left", |vm, this, _| rect_side(vm, this, 3)),
            M::Static("fromRect", 0, |vm, _, args| from_rect(vm, c::DOM_RECT_READ_ONLY, args)),
            M::Fn("toJSON", 0, |vm, this, _| {
                let o = vm.new_object();
                vm.keep(Value::Obj(o));
                for name in ["x", "y", "width", "height", "top", "right", "bottom", "left"] {
                    let v = member(vm, this, name)?;
                    let key = vm.heap.key(name);
                    vm.put(o, key, v, WEC);
                }
                Ok(Value::Obj(o))
            }),
        ],
    },
    Def {
        class: c::DOM_RECT,
        ctor: Some((0, |vm, _, args| rect_ctor(vm, c::DOM_RECT, args))),
        members: &[
            rect_part!("x", 0),
            rect_part!("y", 1),
            rect_part!("width", 2),
            rect_part!("height", 3),
            M::Static("fromRect", 0, |vm, _, args| from_rect(vm, c::DOM_RECT, args)),
        ],
    },
    Def {
        class: c::DOM_RECT_LIST,
        ctor: None,
        members: &[
            M::Get("length", |vm, this, _| Ok(Value::Num(host_data::<RectList>(vm, this)?.0.len() as f64))),
            M::Fn("item", 1, |vm, this, args| {
                let i = vm.to_uint32(arg(args, 0))? as usize;
                Ok(host_data::<RectList>(vm, this)?.0.get(i).copied().unwrap_or(Value::Null))
            }),
        ],
    },
    Def {
        class: c::ELEMENT,
        ctor: None,
        members: &[
            M::Fn("getBoundingClientRect", 0, |vm, this, _| {
                let n = element(vm, this)?;
                let r = client_rect(super::frames::fitted(vm), n).unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0));
                Ok(new_rect(vm, r))
            }),
            M::Fn("getClientRects", 0, |vm, this, _| {
                let n = element(vm, this)?;
                let l = client_rects(super::frames::fitted(vm), n);
                Ok(rect_list(vm, l))
            }),
            size!("clientWidth", client_size, 0),
            size!("clientHeight", client_size, 1),
            border!("clientLeft", 3),
            border!("clientTop", 0),
            size!("scrollWidth", scroll_size, 0),
            size!("scrollHeight", scroll_size, 1),
            M::GetSet(
                "scrollLeft",
                |vm, this, _| {
                    let n = element(vm, this)?;
                    Ok(Value::Num(scroll_position(super::frames::fitted(vm), n).0 as f64))
                },
                |vm, this, args| {
                    let n = element(vm, this)?;
                    let v = number(vm, args, 0)? as f32;
                    scroll_element(super::frames::fitted(vm), n, Some(if v.is_finite() { v } else { 0.0 }), None);
                    Ok(Value::Undefined)
                },
            ),
            M::GetSet(
                "scrollTop",
                |vm, this, _| {
                    let n = element(vm, this)?;
                    Ok(Value::Num(scroll_position(super::frames::fitted(vm), n).1 as f64))
                },
                |vm, this, args| {
                    let n = element(vm, this)?;
                    let v = number(vm, args, 0)? as f32;
                    scroll_element(super::frames::fitted(vm), n, None, Some(if v.is_finite() { v } else { 0.0 }));
                    Ok(Value::Undefined)
                },
            ),
            M::Fn("scroll", 0, scroll_to),
            M::Fn("scrollTo", 0, scroll_to),
            M::Fn("scrollBy", 0, |vm, this, args| {
                let n = element(vm, this)?;
                let (x, y) = scroll_args(vm, args)?;
                let core = core(vm);
                let old = scroll_position(core, n);
                scroll_element(core, n, Some(old.0 + x.unwrap_or(0.0)), Some(old.1 + y.unwrap_or(0.0)));
                Ok(Value::Undefined)
            }),
            M::Fn("scrollIntoView", 0, into_view),
            M::Fn("scrollIntoViewIfNeeded", 0, |vm, this, args| {
                let n = element(vm, this)?;
                let center = arg(args, 0).is_undefined() || vm.truthy(arg(args, 0));
                let core = core(vm);
                let hidden = client_rect(core, n)
                    .is_some_and(|r| r.y0 < 0.0 || r.y1 > core.viewport.height || r.x0 < 0.0 || r.x1 > core.viewport.width);
                if hidden {
                    let a = if center { Align::Center } else { Align::Nearest };
                    scroll_into_view(core, n, a, a);
                }
                Ok(Value::Undefined)
            }),
            M::Fn("checkVisibility", 0, |vm, this, args| {
                let n = element(vm, this)?;
                let o = arg(args, 0);
                let opacity = flag(vm, o, "checkOpacity")? || flag(vm, o, "opacityProperty")?;
                let hidden = flag(vm, o, "checkVisibilityCSS")? || flag(vm, o, "visibilityProperty")?;
                let core = core(vm);
                if !is_rendered(core, n) && !core.styles.get(n).is_some_and(|s| s.display == Display::Contents) {
                    return Ok(Value::Bool(false));
                }
                let shown = !hidden || core.styles.get(n).is_some_and(|s| s.text.visible);
                let solid = !opacity
                    || core.ancestors(Some(n)).into_iter().all(|a| core.styles.get(a).is_none_or(|s| s.opacity > 0.0));
                Ok(Value::Bool(shown && solid))
            }),
        ],
    },
    Def {
        class: c::HTML_ELEMENT,
        ctor: None,
        members: &[
            M::Get("offsetParent", |vm, this, _| {
                let n = element(vm, this)?;
                super::frames::refit(vm);
                let core = core(vm);
                core.update();
                let p = offset_parent(core, n);
                Ok(wrap_opt(vm, p))
            }),
            size!("offsetLeft", offset_position, 0),
            size!("offsetTop", offset_position, 1),
            size!("offsetWidth", offset_size, 0),
            size!("offsetHeight", offset_size, 1),
        ],
    },
];

pub(crate) fn rect_list(vm: &mut Vm, l: Vec<Rect>) -> Value {
    let l: Vec<Value> = l.into_iter().map(|r| new_rect(vm, r)).collect();
    Value::Obj(new_exotic(vm, c::DOM_RECT_LIST, 0, Some(Rc::new(RectList(l)))))
}
