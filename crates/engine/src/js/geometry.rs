//! Sizes, positions and scrolling (CSSOM View, Geometry Interfaces).

use super::classes as c;
use super::*;
use crate::glide::Pace;
use rustium_css::style::{Appearance, ComputedStyle, Display, Overflow, Position};
use rustium_css::values::Cursor;
use rustium_js::atoms as a;
use rustium_js::object::{Desc, Prop};
use rustium_layout::{Fragment, FragmentKind};
use rustium_paint::{scroll_area, scroll_range, Rect};
use std::cell::Cell;

/// The characters in an SVG element, with those that take two UTF-16 units
/// twice, and whether glyphs start there.
fn text_cells(vm: &mut Vm, args: &[Value]) -> Result<Vec<(rustium_paint::TextCell, bool)>, Value> {
    let (n, w, h) = (node_arg(vm, args, 0)?, number(vm, args, 1)? as f32, number(vm, args, 2)? as f32);
    let core = core(vm);
    core.restyle();
    let is_text = |&k: &NodeId| core.doc.element(k).is_some_and(|e| e.name == "text");
    let Some(whole) = std::iter::successors(Some(n), |&k| core.doc.parent(k)).find(is_text) else { return Ok(Vec::new()) };
    let cells = rustium_paint::text_cells(&core.doc, &core.styles, whole, (w, h), &mut core.env.fonts.borrow_mut());
    let mine = cells.into_iter().filter(|c| c.owner == n || core.doc.contains(n, c.owner));
    Ok(mine.flat_map(|c| std::iter::once((c, c.is_first)).chain(c.wide.then_some((c, false)))).collect())
}

struct RectData([Cell<f64>; 4]);
impl HostData for RectData {}
struct RectList(Vec<Value>);
impl HostData for RectList {
    fn trace(&self, f: &mut dyn FnMut(Value)) {
        self.0.iter().for_each(|v| f(*v));
    }
}

pub(crate) fn new_rect(vm: &mut Vm, r: Rect) -> Value {
    // Whole pixels where only the arithmetic of transforms says otherwise.
    let whole = |v: f32| if (v - v.round()).abs() < 5e-5 { v.round() } else { v };
    let v = [r.x0, r.y0, r.w(), r.h()].map(|v| Cell::new(whole(v) as f64));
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
    core.update_for(n);
    let (sx, sy) = core.scroll.page;
    let known = core.rects().get(&n).copied();
    let r = known.or_else(|| core.shape_rect(n))?;
    Some(Rect { x0: r.x0 - sx, y0: r.y0 - sy, x1: r.x1 - sx, y1: r.y1 - sy })
}

/// The boxes of an element, or of a text node, in viewport coordinates.
/// Whether a fragment is one of those in another one.
fn within(outer: &Fragment, f: &Fragment) -> bool {
    outer.children.iter().any(|c| std::ptr::eq(c, f) || within(c, f))
}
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
    core.update_for(n);
    let mut out = Vec::new();
    let (sx, sy) = core.scroll.page;
    match core.pieces_of(n, false) {
        // Boxes in others of the same element do not count.
        Some(l) => {
            let mut last: Option<&Fragment> = None;
            for (f, x, y) in l {
                let inside = last.is_some_and(|l| within(l, f));
                if !inside && !matches!(f.kind, FragmentKind::Text(_)) {
                    out.push(Rect::new(x, y, f.w, f.h));
                    last = Some(f);
                }
            }
        }
        None => {
            if let Some(l) = &core.layout {
                visit(l, -sx, -sy, n, core, &mut out);
            }
        }
    }
    if out.len() < 2 {
        return client_rect(core, n).into_iter().collect();
    }
    out
}

/// Whether scrolling an element means scrolling the page.
pub(crate) fn is_viewport(core: &Core, n: NodeId) -> bool {
    if core.quirks() {
        return core.doc.is_html(n, "body") && core.in_page(n) && !scrolls_apart(core, n);
    }
    core.doc.document_element() == Some(n)
}
/// Whether the body scrolls by itself, beside the page.
fn scrolls_apart(core: &Core, body: NodeId) -> bool {
    let root = core.doc.document_element().and_then(|r| core.styles.get(r));
    core.styles.get(body).is_some_and(|s| s.is_scroll_container()) && root.is_some_and(|s| s.overflow_x != Overflow::Visible && s.overflow_y != Overflow::Visible)
}

pub(crate) fn fragment(core: &Core, n: NodeId) -> Option<(&Fragment, f32, f32)> {
    core.fragment_of(n)
}
fn is_inline(f: &Fragment) -> bool {
    f.style.display.is_inline_box() && !matches!(f.kind, FragmentKind::Replaced(_)) && !f.style.is_out_of_flow() && !f.style.is_floating()
}

/// The size of the padding box.
fn client_size(core: &mut Core, n: NodeId) -> (f32, f32) {
    core.update_for(n);
    if is_viewport(core, n) || core.doc.document_element() == Some(n) && !core.quirks() {
        return core.port();
    }
    match fragment(core, n) {
        Some((f, ..)) if !is_inline(f) => {
            // Tables have their borders inside.
            if matches!(f.style.display, Display::Table | Display::InlineTable) {
                return (f.w, f.h);
            }
            let pad = field_padding(core, n, f);
            let b = |i: usize| f.style.border(i) + pad[i];
            ((f.w - b(1) - b(3) - f.bars[1] - f.bars[3]).max(0.0), (f.h - b(0) - b(2) - f.bars[0] - f.bars[2]).max(0.0))
        }
        _ => (0.0, 0.0),
    }
}
/// What a text field has around its text besides its border, which does not
/// scroll along.
fn field_padding(core: &Core, n: NodeId, f: &Fragment) -> [f32; 4] {
    let mut out = [0.0; 4];
    let dates = |e: &rustium_dom::Element| ["date", "time", "datetime-local", "month", "week"].iter().any(|t| e.attr("type").is_some_and(|v| v.eq_ignore_ascii_case(t)));
    if core.doc.is_html(n, "input") && f.style.own_look == Appearance::TextField && !core.doc.element(n).is_some_and(dates) {
        f.style.text.course().inline_sides().into_iter().for_each(|i| out[i] = f.padding[i]);
    }
    out
}
fn scroll_size(core: &mut Core, n: NodeId) -> (f32, f32) {
    core.update_within(n);
    let client = client_size(core, n);
    if is_viewport(core, n) {
        let s = core.size();
        return (s.0.max(client.0), s.1.max(client.1));
    }
    let Some((f, ..)) = fragment(core, n).filter(|f| !is_inline(f.0)) else { return client };
    let all = scroll_area(f);
    if core.doc.is_html(n, "input") && f.style.own_look == Appearance::TextField {
        // Only its line of text can be longer than the field.
        let far = scroll_range(f);
        return if f.style.text.course().mode.is_vertical() { (client.0, client.1 + far.h()) } else { (client.0 + far.w(), client.1) };
    }
    (client.0.max(all.w()), client.1.max(all.h()))
}

fn scroll_position(core: &mut Core, n: NodeId) -> (f32, f32) {
    if is_viewport(core, n) {
        core.update();
        return core.scroll.page;
    }
    // Something may come to rest elsewhere.
    core.update_within(n);
    core.scroll.elements.get(&n).copied().unwrap_or_default()
}

/// Scrolls an element, or the page for its root, as far as possible.
pub(crate) fn scroll_element(core: &mut Core, n: NodeId, x: Option<f32>, y: Option<f32>, pace: Pace, by: bool) -> Option<u32> {
    core.update_within(n);
    if is_viewport(core, n) {
        return move_page(core, x, y, pace, by);
    }
    let (f, ..) = fragment(core, n)?;
    if is_inline(f) || f.style.overflow_x == Overflow::Visible && f.style.overflow_y == Overflow::Visible {
        return None;
    }
    let max = scroll_range(f);
    let old = core.scroll.elements.get(&n).copied().unwrap_or_default();
    let to = (x.unwrap_or(old.0).clamp(max.x0, max.x1), y.unwrap_or(old.1).clamp(max.y0, max.y1));
    if by {
        core.note_way(Some(n), old, to);
    }
    core.move_to(Some(n), to, pace, by)
}
fn move_page(core: &mut Core, x: Option<f32>, y: Option<f32>, pace: Pace, by: bool) -> Option<u32> {
    let (r, (px, py)) = (core.scroll_range(), core.scroll.page);
    let to = (x.unwrap_or(px).clamp(r.x0, r.x1), y.unwrap_or(py).clamp(r.y0, r.y1));
    if by {
        core.note_way(None, (px, py), to);
    }
    core.move_to(None, to, pace, by)
}

/// Where the edge of a box goes in what scrolls it.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Align {
    Start,
    Center,
    End,
    Nearest,
    /// As `Nearest`, but in the middle if nothing of it was to be seen.
    Needed,
}
fn aligned(at: Align, (from, to): (f32, f32), size: f32) -> f32 {
    match at {
        Align::Start => from,
        Align::End => to - size,
        Align::Center => (from + to - size) / 2.0,
        Align::Needed if to <= 0.0 || from >= size => aligned(Align::Center, (from, to), size),
        Align::Needed => aligned(Align::Nearest, (from, to), size),
        Align::Nearest if from >= 0.0 && to <= size => 0.0,
        Align::Nearest if from <= 0.0 && to >= size => 0.0,
        Align::Nearest if (from < 0.0) == (to - from <= size) => from,
        Align::Nearest => to - size,
    }
}

/// The lengths on the four sides that a property like `scroll-margin` has.
pub(crate) fn sides_of(s: &ComputedStyle, name: &str, size: (f32, f32)) -> [f32; 4] {
    ["top", "right", "bottom", "left"].map(|side| {
        let v = s.raw(&format!("{name}-{side}")).and_then(|v| Cursor::new(v, Default::default()).lp());
        v.map_or(0.0, |l| l.resolve(if matches!(side, "top" | "bottom") { size.1 } else { size.0 }))
    })
}

/// Scrolls everything around an element so that it can be seen, or only the
/// next thing around it that can scroll.
pub(crate) fn scroll_into_view(core: &mut Core, n: NodeId, block: Align, inline: Align, pace: Pace, nearest: bool) -> Vec<u32> {
    core.show_for(n);
    let Some(r) = client_rect(core, n) else { return Vec::new() };
    let ids = bring_into_view(core, n, r, block, inline, pace, nearest);
    core.choose_marker(n);
    ids
}
/// Does so with a part of an element.
pub(crate) fn scroll_rect_into_view(core: &mut Core, n: NodeId, r: Rect, block: Align, inline: Align, pace: Pace) {
    bring_into_view(core, n, r, block, inline, pace, false);
}
fn bring_into_view(core: &mut Core, n: NodeId, r: Rect, block: Align, inline: Align, pace: Pace, nearest: bool) -> Vec<u32> {
    let mut out = Vec::new();
    let Some(s) = core.styles.get(n).cloned() else { return out };
    let m = sides_of(&s, "scroll-margin", (0.0, 0.0));
    let around = |r: &Rect| Rect { x0: r.x0 - m[3], y0: r.y0 - m[0], x1: r.x1 + m[1], y1: r.y1 + m[2] };
    let mut own = r;
    let mut r = around(&r);
    // Which side things start at depends on how the text runs.
    let course = s.text.course();
    let physical = |at: Align, start: usize| match at {
        Align::Start if matches!(start, 1 | 2) => Align::End,
        Align::End if matches!(start, 1 | 2) => Align::Start,
        at => at,
    };
    let (block, inline) = (physical(block, course.block_sides()[0]), physical(inline, course.inline_sides()[0]));
    let (across, down) = if course.inline_sides()[0] % 2 == 1 { (inline, block) } else { (block, inline) };
    let mut position = s.position;
    let mut up = core.doc.flat_parent(n);
    while let Some(p) = up {
        up = core.doc.flat_parent(p);
        let Some(s) = core.styles.get(p).cloned() else { continue };
        // Only what the element is placed in moves it.
        let holds = match position {
            Position::Fixed => s.holds_fixed(),
            Position::Absolute => s.is_positioned() || s.holds_fixed(),
            _ => true,
        };
        if !holds {
            continue;
        }
        position = s.position;
        if !s.is_scroll_container() || is_viewport(core, p) {
            continue;
        }
        let Some(port) = client_rect(core, p) else { continue };
        let (w, h) = client_size(core, p);
        let Some((f, ..)) = fragment(core, p) else { continue };
        let edge = Rect::new(port.x0 + s.border(3) + f.bars[3], port.y0 + s.border(0) + f.bars[0], w, h);
        let pad = sides_of(&s, "scroll-padding", (w, h));
        let (px, py) = (port.x0 + s.border(3) + f.bars[3] + pad[3], port.y0 + s.border(0) + f.bars[0] + pad[0]);
        let (w, h) = ((w - pad[1] - pad[3]).max(0.0), (h - pad[0] - pad[2]).max(0.0));
        let dx = aligned(across, (r.x0 - px, r.x1 - px), w);
        let dy = aligned(down, (r.y0 - py, r.y1 - py), h);
        let max = scroll_range(f);
        let old = scroll_position(core, p);
        let to = ((old.0 + dx).clamp(max.x0, max.x1), (old.1 + dy).clamp(max.y0, max.y1));
        let to = core.rest_at(Some(p), to, false);
        out.extend(core.move_to(Some(p), to, pace, false));
        // This is where it will be.
        own = Rect { x0: own.x0 + old.0 - to.0, x1: own.x1 + old.0 - to.0, y0: own.y0 + old.1 - to.1, y1: own.y1 + old.1 - to.1 };
        // Only what can be seen of it matters further out.
        let seen = Rect { x0: own.x0.max(edge.x0), x1: own.x1.min(edge.x1), y0: own.y0.max(edge.y0), y1: own.y1.min(edge.y1) };
        if seen.x0 < seen.x1 && seen.y0 < seen.y1 {
            own = seen;
        }
        r = around(&own);
        if nearest {
            return out;
        }
    }
    if position == Position::Fixed {
        return out;
    }
    let (w, h) = core.port();
    let pad = core.doc.document_element().and_then(|r| core.styles.get(r)).map_or([0.0; 4], |s| sides_of(s, "scroll-padding", (w, h)));
    let (w, h) = ((w - pad[1] - pad[3]).max(0.0), (h - pad[0] - pad[2]).max(0.0));
    let dx = aligned(across, (r.x0 - pad[3], r.x1 - pad[3]), w);
    let dy = aligned(down, (r.y0 - pad[0], r.y1 - pad[0]), h);
    let (x, y) = core.scroll.page;
    out.extend(move_page(core, Some(x + dx), Some(y + dy), pace, false));
    out
}

/// The nearest box that scrolls an element, for `scrollParent()`.
fn scroll_parent(core: &mut Core, n: NodeId) -> Option<NodeId> {
    core.update_for(n);
    fragment(core, n)?;
    let page = if core.quirks() { core.doc.descendants(core.doc.page).find(|&n| core.doc.is_html(n, "body")) } else { core.doc.document_element() };
    if Some(n) == page || core.doc.document_element() == Some(n) {
        return None;
    }
    let mut position = core.styles.get(n)?.position;
    let mut up = core.doc.flat_parent(n);
    while let Some(p) = up {
        up = core.doc.flat_parent(p);
        let Some(s) = core.styles.get(p) else { continue };
        let holds = match position {
            Position::Fixed => s.holds_fixed(),
            Position::Absolute => s.is_positioned() || s.holds_fixed(),
            _ => true,
        };
        if !holds {
            continue;
        }
        if is_viewport(core, p) {
            break;
        }
        if s.is_scroll_container() && event::retarget(core, p, Some(n)) == p {
            return Some(p);
        }
        position = s.position;
    }
    if position == Position::Fixed { None } else { page }
}

fn offset_parent(core: &Core, n: NodeId) -> Option<NodeId> {
    let s = core.styles.get(n)?;
    // Fixed boxes can belong to transformed elements and such.
    let held = |n: NodeId| std::iter::successors(core.doc.flat_parent(n), |&p| core.doc.flat_parent(p)).any(|p| core.styles.get(p).is_some_and(|s| s.holds_fixed()));
    if s.position == Position::Fixed && !held(n) || core.doc.is_html(n, "body") || core.doc.document_element() == Some(n) {
        return None;
    }
    fragment(core, n)?;
    let (still, zoom) = (s.position == Position::Static, core.zoom_of(n));
    // What is above the page is not in anything else.
    if core.doc.element(n).is_some_and(|e| e.state.layer != 0) {
        return core.doc.descendants(core.doc.page).find(|&n| core.doc.is_html(n, "body"));
    }
    let mut up = core.doc.flat_parent(n);
    while let Some(p) = up {
        let positioned = core.styles.get(p).is_some_and(|s| s.position != Position::Static || s.is_transformed() || s.holds_fixed() || core.zoom_of(p) != zoom)
            || core.doc.element(p).is_some_and(|e| e.name == "foreignObject");
        let table = still && ["td", "th", "table"].iter().any(|t| core.doc.is_html(p, t));
        if positioned || table || core.doc.is_html(p, "body") {
            // Not those in shadow trees that the element is not in.
            if event::retarget(core, p, Some(n)) == p {
                return Some(p);
            }
            if core.styles.get(p).is_some_and(|s| s.position == Position::Fixed) && !held(p) {
                return None;
            }
        }
        up = core.doc.flat_parent(p);
    }
    None
}
fn offset_position(core: &mut Core, n: NodeId) -> (f32, f32) {
    core.update_for(n);
    let Some((_, x, y)) = fragment(core, n) else { return (0.0, 0.0) };
    let Some(p) = offset_parent(core, n) else { return (x, y) };
    if core.doc.is_html(p, "body") && core.styles.get(p).is_some_and(|s| s.position == Position::Static) {
        return (x, y);
    }
    match fragment(core, p) {
        Some((f, px, py)) if is_inline(f) => (x - px, y - py),
        Some((f, px, py)) => (x - px - f.style.border(3), y - py - f.style.border(0)),
        None => (x, y),
    }
}
fn offset_size(core: &mut Core, n: NodeId) -> (f32, f32) {
    core.update_for(n);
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
/// The `behavior` in the options for scrolling.
fn pace_arg(vm: &mut Vm, args: &[Value], at: usize) -> Res<Pace> {
    let o = arg(args, at);
    if args.len() > at + 1 || o.as_obj().is_none() {
        return Ok(Pace::Auto);
    }
    let v = member(vm, o, "behavior")?;
    if v.is_undefined() {
        return Ok(Pace::Auto);
    }
    match vm.to_text(v)?.as_str() {
        "auto" => Ok(Pace::Auto),
        "instant" => Ok(Pace::Instant),
        "smooth" => Ok(Pace::Smooth),
        k => Err(vm.type_error(format!("The provided value '{k}' is not a valid enum value of type ScrollBehavior."))),
    }
}
/// `scrollTo()` and `scrollBy()` of elements, or of the page.
fn scroll(vm: &mut Vm, n: Option<NodeId>, args: &[Value], by: bool) -> Res {
    let r = try_scroll(vm, n, args, by);
    promised(vm, r)
}
/// What is wrong with the arguments is told by the promise.
fn promised(vm: &mut Vm, r: Res) -> Res {
    match r {
        Err(e) => {
            let p = vm.new_promise();
            vm.reject_promise(p, e);
            Ok(Value::Obj(p))
        }
        r => r,
    }
}
fn try_scroll(vm: &mut Vm, n: Option<NodeId>, args: &[Value], by: bool) -> Res {
    let one = args.len() == 1;
    if one && !matches!(args[0], Value::Undefined | Value::Null) && args[0].as_obj().is_none() {
        return Err(vm.type_error("The provided value is not of type 'ScrollToOptions'."));
    }
    let pace = if one { pace_arg(vm, args, 0)? } else { Pace::Auto };
    let (mut x, mut y) = scroll_args(vm, args)?;
    let core = super::frames::fitted(vm);
    core.update();
    let zoom = n.map_or(1.0, |n| core.zoom_of(n));
    (x, y) = (x.map(|x| x * zoom), y.map(|y| y * zoom));
    if by {
        let old = n.map_or(core.scroll.page, |n| scroll_position(core, n));
        (x, y) = (Some(old.0 + x.unwrap_or(0.0)), Some(old.1 + y.unwrap_or(0.0)));
    }
    let id = match n {
        Some(n) => scroll_element(core, n, x, y, pace, by),
        None => move_page(core, x, y, pace, by),
    };
    super::window::when_scrolled(vm, id.into_iter().collect())
}
fn scroll_to(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    match element(vm, this) {
        Ok(n) => scroll(vm, Some(n), args, false),
        e => promised(vm, e.map(|_| Value::Undefined)),
    }
}

fn into_view(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let r = element(vm, this).and_then(|n| try_into_view(vm, n, args));
    promised(vm, r)
}
fn try_into_view(vm: &mut Vm, n: NodeId, args: &[Value]) -> Res {
    let o = arg(args, 0);
    let (mut block, mut inline) = (Align::Start, Align::Nearest);
    let pace = pace_arg(vm, args, 0)?;
    let mut nearest = false;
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
        let v = member(vm, o, "container")?;
        nearest = !v.is_undefined() && vm.to_text(v)?.as_str() == "nearest";
    } else if !matches!(o, Value::Undefined | Value::Null) && !vm.truthy(o) {
        block = Align::End;
    }
    let ids = scroll_into_view(super::frames::fitted(vm), n, block, inline, pace, nearest);
    if !nearest {
        super::frames::bubble(vm, n, block, inline);
    }
    super::window::when_scrolled(vm, ids)
}

/// Elements under a point, topmost first.
fn at_point(vm: &mut Vm, this: Value, args: &[Value], all: bool) -> Res<Vec<NodeId>> {
    let from = as_node(vm, this);
    if from.is_none() {
        return Err(vm.type_error("Illegal invocation"));
    }
    if args.len() < 2 {
        let n = args.len();
        return Err(vm.type_error(format!("2 arguments required, but only {n} present.")));
    }
    let (x, y) = (number(vm, args, 0)? as f32, number(vm, args, 1)? as f32);
    if !x.is_finite() || !y.is_finite() {
        return Err(vm.type_error("The provided double value is non-finite."));
    }
    super::frames::refit(vm);
    let core = core(vm);
    // Documents that are not shown have no points.
    if from.is_some_and(|d| matches!(core.doc.node(d).data, rustium_dom::NodeData::Document) && core.doc.shadow(d).is_none() && d != core.doc.page) {
        return Ok(Vec::new());
    }
    core.update();
    if !(0.0..=core.viewport.width).contains(&x) || !(0.0..=core.viewport.height).contains(&y) {
        return Ok(Vec::new());
    }
    let hit = core.hit(x, y);
    let root = core.doc.document_element();
    let mut found: Vec<NodeId> = hit.node.into_iter().collect();
    if all {
        // A box counts once, but the element of one with others in between
        // can be there again.
        let mut seen = rustium_dom::quick::HashSet::default();
        found = hit.boxes.into_iter().rev().filter(|b| seen.insert(*b)).map(|b| b.0).collect();
    }
    if all || found.is_empty() {
        found.retain(|n| Some(*n) != root);
        found.extend(root);
    }
    let mut out: Vec<NodeId> = Vec::new();
    for n in found {
        let mut n = Some(n);
        while let Some(m) = n.filter(|&n| core.doc.element(n).is_none()) {
            n = core.doc.flat_parent(m);
        }
        // Parts of tables do not count on their own.
        let row = |s: &ComputedStyle| s.display.is_table_part() && !matches!(s.display, Display::TableCell | Display::TableCaption);
        let Some(n) = n.filter(|&n| !all || !core.styles.get(n).is_some_and(|s| row(s))) else { continue };
        let n = event::retarget(core, n, from.or(Some(core.doc.page)));
        if out.last() != Some(&n) {
            out.push(n);
        }
    }
    Ok(out)
}

fn is_rendered(core: &mut Core, n: NodeId) -> bool {
    core.update();
    let by = core.skipped_by(n);
    if !by.is_empty() {
        return !core.is_locked_away(n) && core.styles.get(n).is_some_and(|s| s.display != Display::None);
    }
    fragment(core, n).is_some()
}

// ---- what can be seen of a box ----------------------------------------

/// Four distances, each in pixels or as a part of what they are around.
type Margins = [(f32, bool); 4];
fn margins_arg(vm: &mut Vm, args: &[Value], i: usize) -> Res<Margins> {
    let mut out = [(0.0, false); 4];
    for (o, v) in out.iter_mut().zip(vm.array_like(arg(args, i))?) {
        // Strings are percentages.
        *o = match v {
            Value::Num(n) => (n as f32, false),
            v => (vm.to_text(v)?.trim_end_matches('%').parse::<f32>().unwrap_or(0.0) / 100.0, true),
        };
    }
    Ok(out)
}
fn widen(r: Rect, m: &Margins) -> Rect {
    let by = |i: usize| match m[i] {
        // Never so much that nothing would be left where that adds up to all.
        (v, true) => (v * if i % 2 == 0 { r.h() } else { r.w() } * 64.0).trunc() / 64.0,
        (v, _) => v,
    };
    Rect { x0: r.x0 - by(3), y0: r.y0 - by(0), x1: r.x1 + by(1), y1: r.y1 + by(2) }
}
/// What two boxes have in common, which can be no more than an edge.
fn common(a: Rect, b: Rect) -> Option<Rect> {
    let r = Rect { x0: a.x0.max(b.x0), y0: a.y0.max(b.y0), x1: a.x1.min(b.x1), y1: a.y1.min(b.y1) };
    (r.x0 <= r.x1 && r.y0 <= r.y1).then_some(r)
}
/// Moves something relative to a box to where the box is shown.
fn shown_at(r: Rect, size: (f32, f32), at: Rect) -> Rect {
    let k = |shown: f32, size: f32| if size > 0.0 && (shown - size).abs() > 0.01 { shown / size } else { 1.0 };
    let (kx, ky) = (k(at.w(), size.0), k(at.h(), size.1));
    Rect { x0: at.x0 + r.x0 * kx, y0: at.y0 + r.y0 * ky, x1: at.x0 + r.x1 * kx, y1: at.y0 + r.y1 * ky }
}

/// Where the search for the root has come to.
enum Way {
    /// The root, which is this area.
    Root(Rect),
    /// The viewport of the document.
    Viewport,
    /// The root is not around the target.
    Lost,
}
/// Goes up through the boxes that an element is in as far as the root, and
/// takes away from `seen` what they hide.
fn go_up(core: &mut Core, from: NodeId, root: Option<NodeId>, margins: Option<&Margins>, seen: &mut Option<Rect>) -> Way {
    let Some(mut position) = core.styles.get(from).map(|s| s.position) else { return Way::Lost };
    let mut up = core.doc.flat_parent(from);
    while let Some(p) = up {
        up = core.doc.flat_parent(p);
        let Some(s) = core.styles.get(p) else { continue };
        let holds = match position {
            Position::Fixed => s.holds_fixed(),
            Position::Absolute => s.is_positioned() || s.holds_fixed(),
            _ => true,
        };
        if !holds {
            continue;
        }
        position = s.position;
        let Some(at) = client_rect(core, p) else { continue };
        let Some((f, ..)) = fragment(core, p) else {
            if Some(p) == root {
                return Way::Root(at);
            }
            continue;
        };
        let size = (f.w, f.h);
        let [cut, path] = rustium_paint::clip_boxes(f).map(|r| r.map(|r| shown_at(r, size, at)));
        // Tables do not scroll.
        let cut = cut.filter(|_| !(f.style.is_scroll_container() && matches!(f.style.display, Display::Table | Display::InlineTable)));
        if Some(p) == root {
            return Way::Root(if cut.is_some() { shown_at(rustium_paint::port_box(f), size, at) } else { at });
        }
        let scrolls = f.style.is_scroll_container();
        let cut = cut.filter(|_| core.doc.document_element() != Some(p) && !is_viewport(core, p));
        let both = match (cut, path) {
            (Some(a), Some(b)) => common(a, b),
            (a, b) => match a.or(b) {
                Some(r) => Some(r),
                None => continue,
            },
        };
        let both = both.map(|r| margins.filter(|_| scrolls && cut.is_some()).map_or(r, |m| widen(r, m)));
        *seen = seen.and_then(|s| common(s, both?));
    }
    if root.is_some() { Way::Lost } else { Way::Viewport }
}

/// Whether nothing changes how an element looks or is over a part of it.
fn is_plain_sight(core: &mut Core, n: NodeId, part: Rect) -> bool {
    let mut up = Some(n);
    while let Some(p) = up {
        up = core.doc.flat_parent(p);
        let Some(s) = core.styles.get(p) else { continue };
        let effect = ["filter", "mix-blend-mode"].iter().any(|k| s.raw(k).is_some_and(|v| !v.iter().any(|t| t.is_ident("none") || t.is_ident("normal"))));
        if s.opacity < 1.0 || effect || s.mask.has_image() || s.rotate.is_some() || p == n && !s.text.visible {
            return false;
        }
        if s.is_transformed() {
            let Some((f, ..)) = fragment(core, p) else { continue };
            let size = (f.w, f.h);
            let Some(r) = client_rect(core, p) else { continue };
            let (kx, ky) = (r.w() / size.0.max(0.01), r.h() / size.1.max(0.01));
            if (kx - ky).abs() > 0.01 || kx < 0.99 {
                return false;
            }
        }
    }
    const STEPS: usize = 4;
    let along = |a: f32, b: f32, i: usize| a + ((b - a) * i as f32 / STEPS as f32).clamp(0.05, (b - a - 0.05).max(0.05));
    for i in 0..=STEPS {
        for j in 0..=STEPS {
            let hit = core.hit(along(part.x0, part.x1, i), along(part.y0, part.y1, j));
            let around = |a: NodeId| std::iter::successors(Some(a), |&p| core.doc.flat_parent(p));
            let clear = |a: NodeId| around(a).any(|p| core.styles.get(p).is_some_and(|s| s.opacity <= 0.0));
            let Some(&top) = hit.all.iter().rev().find(|&&a| !clear(a)) else { continue };
            let within = |a: NodeId, b: NodeId| around(a).any(|p| p == b);
            if !within(top, n) && !within(n, top) {
                return false;
            }
        }
    }
    true
}

/// `[whether they meet, ratio, target rect, root rect, visible part, whether
/// nothing is over it]`, for an `IntersectionObserver` with a target, a root,
/// the margins of the root and of what scrolls in between, and whether the
/// last one matters.
fn intersection(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let n = node_arg(vm, args, 0)?;
    let root = optional_node(vm, args, 1)?;
    let (margins, scroll_margins) = (margins_arg(vm, args, 2)?, margins_arg(vm, args, 3)?);
    let sight = matches!(args.get(4), Some(Value::Bool(true)));
    let shown = super::frames::realm_of_node(vm, n).is_some() || node::doc_of(core(vm), n) == core(vm).doc.page;
    if !shown && root.is_none() {
        return Ok(Value::Null);
    }
    let found = if core(vm).in_page(n) || super::frames::realm_of_node(vm, n).is_some() { find_intersection(vm, n, root, &margins, &scroll_margins, sight) } else { None };
    let empty = Rect::new(0.0, 0.0, 0.0, 0.0);
    let (target, port, seen, plain) = found.unwrap_or((empty, Some(empty), None, false));
    let area = |r: Rect| r.w() as f64 * r.h() as f64;
    let ratio = match seen {
        Some(s) if area(target) > 0.0 => (area(s) / area(target)).min(1.0),
        Some(_) => 1.0,
        None => 0.0,
    };
    let port = port.map_or(Value::Null, |r| new_rect(vm, r));
    let (target, part) = (new_rect(vm, target), new_rect(vm, seen.unwrap_or(empty)));
    Ok(Value::Obj(vm.new_array(vec![Value::Bool(seen.is_some()), Value::Num(ratio), target, port, part, Value::Bool(plain)])))
}
#[allow(clippy::type_complexity)]
fn find_intersection(vm: &mut Vm, n: NodeId, root: Option<NodeId>, margins: &Margins, scroll_margins: &Margins, sight: bool) -> Option<(Rect, Option<Rect>, Option<Rect>, bool)> {
    use super::frames;
    let mut realm = frames::realm_of_node(vm, n).unwrap_or(vm.realm);
    let watcher = vm.realm;
    let target = frames::within(vm, realm, |vm| {
        let core = frames::fitted(vm);
        core.update();
        if core.skipped_by(n).is_empty() { client_rect(core, n) } else { None }
    })?;
    let mut seen = Some(target);
    // Lengths there are `k` times as long as in the target's document.
    let (mut k, mut by) = ((1.0f32, 1.0f32), (0.0f32, 0.0f32));
    let (mut at, mut same, mut plain) = (n, true, sight);
    let port = loop {
        let view = frames::within(vm, realm, |vm| {
            let core = frames::fitted(vm);
            core.update();
            let is_document = root == Some(core.doc.page);
            let way = go_up(core, at, root.filter(|_| !is_document), Some(scroll_margins).filter(|_| same), &mut seen);
            let (w, h) = core.port();
            (way, Rect::new(0.0, 0.0, w, h), is_document)
        });
        let outside = frames::frame_around(vm, realm);
        let (port, done) = match view {
            (Way::Root(r), ..) => (widen(r, margins), true),
            (Way::Lost, ..) if root.is_none() || outside.is_none() => return None,
            (_, r, true) => (widen(r, margins), true),
            _ if root.is_some() => return None,
            (_, r, _) if outside.is_none() => (if same { widen(r, margins) } else { r }, true),
            (_, r, _) => (r, false),
        };
        let wide = if same && !matches!(view.0, Way::Root(_)) { widen(port, scroll_margins) } else { port };
        seen = seen.and_then(|s| common(s, wide));
        if let (true, Some(s)) = (plain, seen) {
            plain = frames::within(vm, realm, |vm| is_plain_sight(core(vm), at, s));
        }
        if done {
            break port;
        }
        let (element, around) = outside?;
        let place = frames::within(vm, around, |vm| {
            let core = frames::fitted(vm);
            core.update();
            let at = client_rect(core, element)?;
            let (f, ..) = fragment(core, element)?;
            let edge = |i: usize| f.style.border(i) + f.padding[i];
            let content = Rect { x0: edge(3), y0: edge(0), x1: (f.w - edge(1)).max(edge(3)), y1: (f.h - edge(2)).max(edge(0)) };
            Some((shown_at(content, (f.w, f.h), at), (content.w(), content.h())))
        });
        let (r, size) = place?;
        if (r.w() <= 0.0 || r.h() <= 0.0) && size.0 > 0.0 && size.1 > 0.0 {
            seen = None;
        }
        let step = (r.w() / size.0.max(0.01), r.h() / size.1.max(0.01));
        let step = if (step.0 - 1.0).abs() < 1e-3 && (step.1 - 1.0).abs() < 1e-3 { (1.0, 1.0) } else { step };
        seen = seen.map(|s| Rect { x0: r.x0 + s.x0 * step.0, y0: r.y0 + s.y0 * step.1, x1: r.x0 + s.x1 * step.0, y1: r.y0 + s.y1 * step.1 });
        (k, by) = ((k.0 * step.0, k.1 * step.1), (r.x0 + by.0 * step.0, r.y0 + by.1 * step.1));
        (at, realm) = (element, around);
        same &= frames::within(vm, watcher, |vm| frames::is_same_origin(vm, around));
    };
    // The visible part, as the document of the target sees it.
    let back = |v: f32, by: f32, k: f32| if k == 1.0 { v - by } else { (v - by) / k };
    let seen = seen.map(|s| Rect { x0: back(s.x0, by.0, k.0), y0: back(s.y0, by.1, k.1), x1: back(s.x1, by.0, k.0), y1: back(s.y1, by.1, k.1) });
    Some((target, Some(port).filter(|_| same), seen, plain && seen.is_some()))
}

/// Members that say in a promise what is wrong.
const PROMISING: &[&str] = &[
    "play", "setSinkId", "setMediaKeys", "requestPictureInPicture", "exitPictureInPicture", "requestFullscreen", "exitFullscreen", "exitPointerLock", "requestPointerLock", "hasStorageAccess", "requestStorageAccess", "hasUnpartitionedCookieAccess", "decode", "hasPrivateToken", "hasRedemptionRecord", "requestStorageAccessFor", "browsingTopics",
];
/// A function that only works on objects of a class.
fn guarded(vm: &mut Vm, class: u32, f: Value) -> Res {
    let Some(id) = f.as_obj().filter(|_| class != 0 && vm.is_callable(f)) else { return Ok(f) };
    let name = vm.function_name(id);
    let length = vm.get(id, a::LENGTH)?;
    let length = if let Value::Num(n) = length { n as u32 } else { 0 };
    let g = vm.new_native_with(name, length, |vm, this, args| {
        let f = vm.captured(0);
        vm.call(f, this, args)
    }, vec![f], false);
    if let Kind::Native(n) = &mut vm.heap[g].kind {
        n.guard = class;
    }
    Ok(Value::Obj(g))
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        M::Fn("intersection", 5, intersection),
        // Copies members to a prototype or a namespace.
        M::Fn("extend", 2, |vm, _, args| {
            let (Some(target), Some(from)) = (arg(args, 0).as_obj(), arg(args, 1).as_obj()) else { return Ok(Value::Undefined) };
            let class = js(vm).protos.iter().position(|p| *p == target).unwrap_or(0) as u32;
            for key in vm.own_keys(from)? {
                let mark = vm.mark();
                let Some(p) = vm.slot(from, key) else { continue };
                let name = if let PropKey::Str(_) = key { Some(vm.key_text(key).to_string()) } else { None };
                let class = if name.as_deref().is_some_and(|n| PROMISING.contains(&n)) { 0 } else { class };
                let attrs = p.attrs & (W | ACCESSOR) | C | if matches!(key, PropKey::Sym(_)) { 0 } else { E };
                let value = if p.attrs & ACCESSOR == 0 {
                    guarded(vm, class, p.value)?
                } else {
                    let (get, set) = vm.accessor_parts(p.value);
                    let mut both = [get, set];
                    for (f, what) in both.iter_mut().zip(["get", "set"]) {
                        // Those made for a computed name do not know it yet.
                        if let (Some(id), Some(name)) = (f.as_obj(), &name) {
                            let own = vm.function_name(id).to_string();
                            if own.is_empty() || own == what {
                                let text = vm.new_str(format!("{what} {name}").as_str());
                                let _ = vm.slot(id, a::NAME.into());
                                vm.put(id, a::NAME.into(), text, C);
                            }
                        }
                        *f = guarded(vm, class, *f)?;
                        vm.keep(*f);
                    }
                    vm.accessor(both[0], both[1])
                };
                if matches!(vm.heap[target].kind, Kind::Host(_) | Kind::Proxy { .. }) {
                    let d = if attrs & ACCESSOR == 0 {
                        Desc::data(value, attrs)
                    } else {
                        let (get, set) = vm.accessor_parts(value);
                        Desc { get: (!get.is_undefined()).then_some(get), set: (!set.is_undefined()).then_some(set), attrs, has: E | C, ..Desc::default() }
                    };
                    vm.define_or_throw(target, key, d)?;
                } else {
                    let _ = vm.slot(target, key);
                    vm.put(target, key, value, attrs);
                }
                vm.release(mark);
            }
            Ok(arg(args, 0))
        }),
        // Adds numbers that never change.
        M::Fn("numbered", 2, |vm, _, args| {
            let (Some(target), Some(from)) = (arg(args, 0).as_obj(), arg(args, 1).as_obj()) else { return Ok(Value::Undefined) };
            for key in vm.own_keys(from)? {
                if let Some(p) = vm.slot(from, key) {
                    vm.put(target, key, p.value, E);
                }
            }
            Ok(Value::Undefined)
        }),
        // Makes the members of a class enumerable, as those of the platform are.
        M::Fn("show", 1, |vm, _, args| {
            let Some(o) = arg(args, 0).as_obj() else { return Ok(Value::Undefined) };
            let of_class: &[a::Atom] = if vm.is_callable(arg(args, 0)) { &[a::PROTOTYPE, a::NAME, a::LENGTH] } else { &[a::CONSTRUCTOR] };
            for key in vm.own_keys(o)? {
                if !matches!(key, PropKey::Str(k) if !of_class.contains(&k)) {
                    continue;
                }
                if let Some(p) = vm.slot(o, key).filter(|p| p.attrs & (C | E) == C) {
                    vm.put(o, key, p.value, p.attrs | E);
                }
            }
            Ok(Value::Undefined)
        }),
        // The type of a node, of whatever document, and 0 for all else.
        M::Fn("nodeKind", 1, |vm, _, args| {
            let n = as_node(vm, arg(args, 0));
            let core = core(vm);
            Ok(Value::Num(n.map_or(0.0, |n| if core.doc.element(n).is_some() { 1.0 } else if matches!(core.doc.node(n).data, rustium_dom::NodeData::Document) { 9.0 } else { 3.0 })))
        }),
        // Left and top padding, then the sizes of the content and border boxes,
        // the zoom, and whether the lines run from top to bottom.
        M::Fn("boxes", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            super::frames::refit(vm);
            let core = core(vm);
            core.update();
            // The size stays what it was while it is left out.
            if !core.skipped_by(n).is_empty() {
                return Ok(Value::Null);
            }
            let vertical = core.styles.get(n).is_some_and(|s| s.is_vertical());
            let zoom = core.styles.zoom_of(&core.doc, n);
            let v = match fragment(core, n) {
                Some((f, ..)) if !is_inline(f) => {
                    let e = |a: usize, b: usize| f.style.border(a) + f.style.border(b) + f.padding[a] + f.padding[b] + f.bars[a] + f.bars[b];
                    [f.padding[3], f.padding[0], (f.w - e(1, 3)).max(0.0), (f.h - e(0, 2)).max(0.0), f.w, f.h]
                }
                _ => [0.0; 6],
            };
            let mut v = v.map(|v| Value::Num(v as f64)).to_vec();
            v.extend([Value::Num(zoom as f64), Value::Bool(vertical)]);
            Ok(Value::Obj(vm.new_array(v)))
        }),
        // The text at a point, or else the element there, and how far into it.
        M::Fn("caretAt", 2, |vm, _, args| {
            let (x, y) = (number(vm, args, 0)? as f32, number(vm, args, 1)? as f32);
            super::frames::refit(vm);
            let core = core(vm);
            core.update();
            let inside = (0.0..=core.viewport.width).contains(&x) && (0.0..=core.viewport.height).contains(&y);
            let Some(n) = core.hit(x, y).node.filter(|_| inside) else { return Ok(Value::Null) };
            if crate::forms::is_text_field(&core.doc, n) {
                let at = core.field_place(n, x, y);
                let l = vec![wrap(vm, n), Value::Num(at as f64)];
                return Ok(Value::Obj(vm.new_array(l)));
            }
            // Of players there is only the place before them.
            if core.doc.is_html(n, "video") || core.doc.is_html(n, "audio") {
                if let Some(p) = core.doc.node(n).parent {
                    let at = core.doc.index(n);
                    let l = vec![wrap(vm, p), Value::Num(at as f64)];
                    return Ok(Value::Obj(vm.new_array(l)));
                }
            }
            let (n, at) = core.text_at(x, y, true).filter(|(t, _)| core.ancestors(Some(*t)).contains(&n)).unwrap_or((n, 0));
            let l = vec![wrap(vm, n), Value::Num(at as f64)];
            Ok(Value::Obj(vm.new_array(l)))
        }),
        M::Fn("scrollTo", 0, |vm, _, args| scroll(vm, None, args, false)),
        M::Fn("scrollBy", 0, |vm, _, args| scroll(vm, None, args, true)),
        // The lines that path data stands for.
        // For each UTF-16 unit of the text in an SVG element: its start, its
        // end, its box, its direction, its advance and whether glyphs start there.
        M::Fn("textCells", 3, |vm, _, args| {
            let mut out = Vec::new();
            for (c, first) in text_cells(vm, args)? {
                let r = c.cell.unwrap_or(Rect::new(f32::NAN, 0.0, 0.0, 0.0));
                let all = [c.start.0, c.start.1, c.end.0, c.end.1, r.x0, r.y0, r.x1, r.y1, c.turn, c.advance];
                out.extend(all.map(|v| Value::Num(v as f64)));
                out.push(Value::Bool(first));
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        // The box around an element of a drawing, in its own coordinates.
        M::Fn("drawingBox", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let Some(r) = core(vm).drawing_box(n) else { return Ok(Value::Null) };
            Ok(Value::Obj(vm.new_array([r.x0, r.y0, r.x1, r.y1].map(|v| Value::Num(v as f64)).to_vec())))
        }),
        // Where the contents of a box are in the viewport: the transforms of
        // it and those around it, and the corner before these.
        M::Fn("contentSpace", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            core(vm).update();
            let Some((m, x, y)) = core(vm).content_space(n) else { return Ok(Value::Null) };
            let m = vm.new_str(m.text());
            Ok(Value::Obj(vm.new_array(vec![m, Value::Num(x as f64), Value::Num(y as f64)])))
        }),
        // The text node and the offset of one of them.
        M::Fn("textSpot", 4, |vm, _, args| {
            let i = number(vm, args, 3)? as usize;
            let cells = text_cells(vm, args)?;
            let Some((c, first)) = cells.get(i) else { return Ok(Value::Null) };
            let after = !first && c.wide && i > 0 && cells[i - 1].0.spot == c.spot;
            let list = vec![wrap(vm, c.spot.0), Value::Num((c.spot.1 + after as u32) as f64)];
            Ok(Value::Obj(vm.new_array(list)))
        }),
        // What a length is in pixels for an element.
        M::Fn("pixels", 2, |vm, _, args| {
            let n = optional_node(vm, args, 0)?;
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 1)?);
            let core = core(vm);
            let style = n.and_then(|n| super::css::style_of(core, n, None));
            let root = core.doc.document_element().and_then(|n| super::css::style_of(core, n, None));
            let parent = style.unwrap_or_default();
            let mut style = (*parent).clone();
            let mut fonts = core.env.fonts.borrow_mut();
            let units = rustium_layout::PageUnits::new(&mut fonts);
            let root_font_size = root.map_or(16.0, |s| s.text.font_size);
            let viewport = rustium_css::media::Viewport { root: core.stylist.as_ref().map_or(core.viewport.root, |s| s.root_look()), ..core.viewport };
            let cx = rustium_css::properties::ApplyContext { parent: &parent, root_font_size, viewport, fonts: &units, sibling: (1, 1), is_root: false, element: None };
            let done = rustium_css::properties::apply(&mut style, "left", &t, &cx);
            Ok(match &style.inset[3] {
                rustium_css::values::Size::Lp(l) if done.is_some() => Value::Num(l.resolve(0.0) as f64),
                _ => Value::Null,
            })
        }),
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
        // What an animation shows for an attribute, or nothing.
        M::Fn("shownAttribute", 2, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let name = text(vm, args, 1)?;
            match core(vm).doc.element(n).and_then(|e| e.shown_value(&name)).map(str::to_string) {
                Some(v) => super::string(vm, &*v),
                None => Ok(Value::Null),
            }
        }),
        M::Fn("animationClock", 3, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let what = text(vm, args, 1)?;
            let t = number(vm, args, 2)?;
            Ok(Value::Num(core(vm).animation_clock(n, &what, t)))
        }),
        M::Fn("orderAnimation", 3, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let offset = number(vm, args, 2)?;
            core(vm).order_animation(n, matches!(args[1], Value::Bool(true)), offset);
            Ok(Value::Undefined)
        }),
        M::Fn("animationStart", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            Ok(core(vm).animation_start(n).map_or(Value::Null, Value::Num))
        }),
        // Width, height, scale, whether dark, scroll position.
        M::Fn("viewport", 0, |vm, _, _| {
            super::frames::refit(vm);
            let core = core(vm);
            if core.needs_update() && core.scroll.page != (0.0, 0.0) {
                core.update();
            }
            let v = core.viewport;
            let s = core.scroll.page;
            let l = [v.width, v.height, v.scale, v.dark as u8 as f32, s.0, s.1, v.device().0, v.device().1].map(|v| Value::Num(v as f64)).to_vec();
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
    // What is not a number is not left out, as `min` and `max` would.
    let (a, b) = if side % 2 == 0 { (y, y + h) } else { (x, x + w) };
    Ok(Value::Num(match side {
        _ if a.is_nan() || b.is_nan() => f64::NAN,
        0 | 3 => a.min(b),
        _ => a.max(b),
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
            let core = super::frames::fitted(vm);
            let v = $f(core, n).$side;
            round(v / core.zoom_of(n))
        })
    };
}
macro_rules! border {
    ($name:literal, $side:literal) => {
        M::Get($name, |vm, this, _| {
            let n = element(vm, this)?;
            super::frames::refit(vm);
            let core = core(vm);
            core.update_for(n);
            round(fragment(core, n).filter(|f| !is_inline(f.0)).map_or(0.0, |(f, ..)| (f.style.border($side) + f.bars[$side] + field_padding(core, n, f)[$side]) / f.style.zoom))
        })
    };
}

const POINTS: &[M] = &[
    M::Fn("elementFromPoint", 2, |vm, this, args| {
        let l = at_point(vm, this, args, false)?;
        Ok(wrap_opt(vm, l.first().copied()))
    }),
    M::Fn("elementsFromPoint", 2, |vm, this, args| {
        let l = at_point(vm, this, args, true)?;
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
                rect(vm, this)?;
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
                    let core = super::frames::fitted(vm);
                    Ok(Value::Num((scroll_position(core, n).0 / core.zoom_of(n)) as f64))
                },
                |vm, this, args| {
                    let n = element(vm, this)?;
                    let v = number(vm, args, 0)? as f32;
                    let core = super::frames::fitted(vm);
                    scroll_element(core, n, Some(if v.is_finite() { v * core.zoom_of(n) } else { 0.0 }), None, Pace::Auto, false);
                    Ok(Value::Undefined)
                },
            ),
            M::GetSet(
                "scrollTop",
                |vm, this, _| {
                    let n = element(vm, this)?;
                    let core = super::frames::fitted(vm);
                    Ok(Value::Num((scroll_position(core, n).1 / core.zoom_of(n)) as f64))
                },
                |vm, this, args| {
                    let n = element(vm, this)?;
                    let v = number(vm, args, 0)? as f32;
                    let core = super::frames::fitted(vm);
                    scroll_element(core, n, None, Some(if v.is_finite() { v * core.zoom_of(n) } else { 0.0 }), Pace::Auto, false);
                    Ok(Value::Undefined)
                },
            ),
            M::Fn("scroll", 0, scroll_to),
            M::Fn("scrollTo", 0, scroll_to),
            M::Fn("scrollBy", 0, |vm, this, args| match element(vm, this) {
                Ok(n) => scroll(vm, Some(n), args, true),
                e => promised(vm, e.map(|_| Value::Undefined)),
            }),
            M::Fn("scrollParent", 0, |vm, this, _| {
                let n = element(vm, this)?;
                let p = scroll_parent(super::frames::fitted(vm), n);
                Ok(wrap_opt(vm, p))
            }),
            M::Fn("scrollIntoView", 0, into_view),
            M::Fn("scrollIntoViewIfNeeded", 0, |vm, this, args| {
                let n = element(vm, this)?;
                let center = arg(args, 0).is_undefined() || vm.truthy(arg(args, 0));
                let core = core(vm);
                let a = if center { Align::Needed } else { Align::Nearest };
                scroll_into_view(core, n, a, a, Pace::Auto, false);
                Ok(Value::Undefined)
            }),
            M::Get("currentCSSZoom", |vm, this, _| {
                let n = element(vm, this)?;
                super::frames::refit(vm);
                let core = core(vm);
                core.settle_styles();
                let shown = core.ancestors(Some(n)).into_iter().all(|a| core.styles.get(a).is_none_or(|s| s.display != Display::None));
                Ok(Value::Num(if shown && core.styles.get(n).is_some() { core.styles.zoom_of(&core.doc, n) } else { 1.0 } as f64))
            }),
            M::Fn("checkVisibility", 0, |vm, this, args| {
                let n = element(vm, this)?;
                let o = arg(args, 0);
                let opacity = flag(vm, o, "checkOpacity")? || flag(vm, o, "opacityProperty")?;
                let auto = flag(vm, o, "contentVisibilityAuto")?;
                let hidden = flag(vm, o, "checkVisibilityCSS")? || flag(vm, o, "visibilityProperty")?;
                let core = core(vm);
                if !is_rendered(core, n) || core.styles.get(n).is_some_and(|s| s.display == Display::None) {
                    return Ok(Value::Bool(false));
                }
                if core.is_locked_away(n) || auto && !core.skipped_by(n).is_empty() {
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
