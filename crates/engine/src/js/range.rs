//! Ranges, the selection, and walking through trees (DOM Standard §5 and §6,
//! Selection API).

use crate::highlight::Marked;
use super::classes as c;
use super::node::{char_data, replace_data, split, substring, units};
use super::*;
use crate::mutate::{LiveIterator, LiveRange, Place};
use rustium_paint::Rect;
use std::cell::Cell;
use std::cmp::Ordering;

struct RangeData(Rc<LiveRange>);
impl HostData for RangeData {
    fn needs(&self, f: &mut dyn FnMut(u32)) {
        [self.0.start.get(), self.0.end.get()].iter().for_each(|p| f(p.0 .0));
    }
}
struct StaticData(Place, Place);
impl HostData for StaticData {
    fn needs(&self, f: &mut dyn FnMut(u32)) {
        [self.0, self.1].iter().for_each(|p| f(p.0 .0));
    }
}

/// Compares two places in tree order, if they are in the same tree.
pub(crate) fn compare(doc: &Document, a: Place, b: Place) -> Option<Ordering> {
    if a.0 == b.0 {
        return Some(a.1.cmp(&b.1));
    }
    let path = |n: NodeId| {
        let mut p: Vec<NodeId> = std::iter::successors(Some(n), |&n| doc.parent(n)).collect();
        p.reverse();
        p
    };
    let (pa, pb) = (path(a.0), path(b.0));
    if pa[0] != pb[0] {
        return None;
    }
    let shared = pa.iter().zip(&pb).take_while(|(x, y)| x == y).count();
    Some(match (pa.get(shared), pb.get(shared)) {
        // One is inside of the other.
        (None, Some(&k)) => if a.1 as usize > doc.index(k) { Ordering::Greater } else { Ordering::Less },
        (Some(&k), None) => if b.1 as usize > doc.index(k) { Ordering::Less } else { Ordering::Greater },
        (Some(&x), Some(&y)) => doc.index(x).cmp(&doc.index(y)),
        (None, None) => Ordering::Equal,
    })
}

pub(super) fn length(core: &Core, n: NodeId) -> u32 {
    char_data(core, n).map_or_else(|| core.doc.children(n).len() as u32, units)
}

pub(crate) fn new_range(vm: &mut Vm, start: Place, end: Place) -> Value {
    let r = Rc::new(LiveRange { start: Cell::new(start), end: Cell::new(end) });
    core(vm).ranges.push(Rc::downgrade(&r));
    Value::Obj(new_object(vm, c::RANGE, 0, Some(Rc::new(RangeData(r)))))
}

fn live(vm: &mut Vm, v: Value) -> Res<Rc<LiveRange>> {
    let d: Rc<RangeData> = host_data(vm, v)?;
    Ok(d.0.clone())
}
/// The ends of a live or static range.
fn ends(vm: &mut Vm, v: Value) -> Res<(Place, Place)> {
    if let Some(d) = host_object(vm, v).and_then(|h| h.get::<RangeData>()) {
        return Ok((d.0.start.get(), d.0.end.get()));
    }
    let d: Rc<StaticData> = host_data(vm, v)?;
    Ok((d.0, d.1))
}

/// A node and offset from two arguments.
fn place(vm: &mut Vm, args: &[Value], i: usize) -> Res<Place> {
    let n = node_arg(vm, args, i)?;
    let offset = vm.to_uint32(arg(args, i + 1))?;
    if matches!(core(vm).doc.node(n).data, NodeData::Doctype(_)) {
        return Err(failed(vm, "InvalidNodeTypeError", "The node provided is of an invalid type."));
    }
    if offset > length(core(vm), n) {
        let m = format!("There is no child at offset {offset}.");
        return Err(failed(vm, "IndexSizeError", &m));
    }
    Ok((n, offset))
}
fn around(vm: &mut Vm, args: &[Value]) -> Res<(NodeId, u32)> {
    let n = node_arg(vm, args, 0)?;
    let core_ = core(vm);
    match core_.doc.parent(n) {
        Some(p) => Ok((p, core_.doc.index(n) as u32)),
        None => Err(failed(vm, "InvalidNodeTypeError", "the given Node has no parent.")),
    }
}

fn set_end(vm: &mut Vm, this: Value, p: Place, is_start: bool) -> Res {
    let r = live(vm, this)?;
    let doc = &core(vm).doc;
    if is_start {
        r.start.set(p);
        if compare(doc, p, r.end.get()).is_none_or(|o| o == Ordering::Greater) {
            r.end.set(p);
        }
    } else {
        r.end.set(p);
        if compare(doc, r.start.get(), p).is_none_or(|o| o == Ordering::Greater) {
            r.start.set(p);
        }
    }
    selection_moved(vm, this);
    Ok(Value::Undefined)
}

fn common(doc: &Document, a: NodeId, b: NodeId) -> NodeId {
    let mut n = a;
    while !doc.contains(n, b) {
        match doc.parent(n) {
            Some(p) => n = p,
            None => break,
        }
    }
    n
}

/// Copies or moves what is in a range to a fragment. Returns where the range
/// collapses to after moving.
fn contents(vm: &mut Vm, start: Place, end: Place, take: bool) -> (NodeId, Place) {
    let f = core(vm).doc.create(NodeData::Fragment);
    let owner = node::doc_of(core(vm), start.0);
    node::own(core(vm), f, owner);
    if start == end {
        return (f, start);
    }
    let part = |vm: &mut Vm, n: NodeId, from: u32, to: u32| {
        let copy = node::clone(vm, n, false, owner);
        let s = char_data(core(vm), n).map(|s| substring(s, from, to - from)).unwrap_or_default();
        core(vm).set_data(copy, s);
        if take {
            replace_data(core(vm), n, from, to - from, "");
        }
        copy
    };
    if start.0 == end.0 && char_data(core(vm), start.0).is_some() {
        let copy = part(vm, start.0, start.1, end.1);
        core(vm).doc.append(f, copy);
        return (f, start);
    }
    let doc = &core(vm).doc;
    let top = common(doc, start.0, end.0);
    let child_with = |n: NodeId| doc.children(top).iter().copied().find(|&c| doc.contains(c, n));
    let first = if doc.contains(start.0, end.0) { None } else { child_with(start.0) };
    let last = if doc.contains(end.0, start.0) { None } else { child_with(end.0) };
    let from = first.map_or(start.1 as usize, |n| doc.index(n) + 1);
    let to = last.map_or(end.1 as usize, |n| doc.index(n));
    let inner: Vec<NodeId> = doc.children(top).get(from..to.max(from)).unwrap_or(&[]).to_vec();
    let after = if doc.contains(start.0, end.0) {
        start
    } else {
        let mut n = start.0;
        while let Some(p) = doc.parent(n).filter(|&p| !doc.contains(p, end.0)) {
            n = p;
        }
        (doc.parent(n).unwrap_or(n), doc.index(n) as u32 + 1)
    };
    if let Some(n) = first {
        let copy = if char_data(core(vm), n).is_some() {
            let len = length(core(vm), n);
            part(vm, n, start.1, len)
        } else {
            let copy = node::clone(vm, n, false, owner);
            let len = length(core(vm), n);
            let (k, _) = contents(vm, start, (n, len), take);
            for k in core(vm).doc.children(k).to_vec() {
                core(vm).doc.detach(k);
                core(vm).doc.append(copy, k);
            }
            copy
        };
        core(vm).doc.append(f, copy);
    }
    for n in inner {
        let n = if take {
            core(vm).remove(n);
            n
        } else {
            node::clone(vm, n, true, owner)
        };
        core(vm).doc.append(f, n);
    }
    if let Some(n) = last {
        let copy = if char_data(core(vm), n).is_some() {
            part(vm, n, 0, end.1)
        } else {
            let copy = node::clone(vm, n, false, owner);
            let (k, _) = contents(vm, (n, 0), end, take);
            for k in core(vm).doc.children(k).to_vec() {
                core(vm).doc.detach(k);
                core(vm).doc.append(copy, k);
            }
            copy
        };
        core(vm).doc.append(f, copy);
    }
    (f, after)
}

/// Whether a node lies wholly in a range.
fn holds(doc: &Document, s: Place, e: Place, n: NodeId) -> bool {
    doc.parent(n).is_some()
        && compare(doc, (n, 0), s) == Some(Ordering::Greater)
        && !doc.contains(n, e.0)
        && compare(doc, (n, 0), e) == Some(Ordering::Less)
}

/// Takes away what is in a range, without making new nodes.
fn delete_contents(vm: &mut Vm, this: Value) -> Res<()> {
    let r = live(vm, this)?;
    let (s, e) = (r.start.get(), r.end.get());
    if s == e {
        return Ok(());
    }
    let core_ = core(vm);
    if s.0 == e.0 && char_data(core_, s.0).is_some() {
        replace_data(core_, s.0, s.1, e.1 - s.1, "");
        settle(vm);
        return Ok(());
    }
    let doc = &core_.doc;
    let top = common(doc, s.0, e.0);
    let mut gone = Vec::new();
    // Those whose parents are gone too go with them.
    let mut waiting = vec![top];
    while let Some(n) = waiting.pop() {
        for &k in doc.children(n).iter().rev() {
            if holds(doc, s, e, k) { gone.push(k) } else if doc.contains(k, s.0) || doc.contains(k, e.0) { waiting.push(k) }
        }
    }
    gone.sort_by(|&a, &b| compare(doc, (a, 0), (b, 0)).unwrap_or(Ordering::Equal));
    let after = if doc.contains(s.0, e.0) {
        s
    } else {
        let mut n = s.0;
        while let Some(p) = doc.parent(n).filter(|&p| !doc.contains(p, e.0)) {
            n = p;
        }
        (doc.parent(n).unwrap_or(n), doc.index(n) as u32 + 1)
    };
    if char_data(core_, s.0).is_some() {
        let len = length(core_, s.0);
        replace_data(core_, s.0, s.1, len - s.1, "");
    }
    gone.into_iter().for_each(|n| core_.remove(n));
    if char_data(core_, e.0).is_some() {
        replace_data(core_, e.0, 0, e.1, "");
    }
    r.start.set(after);
    r.end.set(after);
    settle(vm);
    Ok(())
}

/// A doctype can't be in a fragment.
fn check_doctype(vm: &mut Vm, s: Place, e: Place) -> Res<()> {
    let doc = &core(vm).doc;
    let top = common(doc, s.0, e.0);
    if matches!(doc.node(top).data, NodeData::Document) {
        let is_type = |&n: &NodeId| matches!(doc.node(n).data, NodeData::Doctype(_));
        if doc.children(top).iter().any(|n| is_type(n) && holds(doc, s, e, *n)) {
            return Err(failed(vm, "HierarchyRequestError", "A doctype cannot be taken out."));
        }
    }
    Ok(())
}
fn take_contents(vm: &mut Vm, this: Value) -> Res<NodeId> {
    let r = live(vm, this)?;
    check_doctype(vm, r.start.get(), r.end.get())?;
    let (f, at) = contents(vm, r.start.get(), r.end.get(), true);
    r.start.set(at);
    r.end.set(at);
    settle(vm);
    Ok(f)
}

fn insert_node(vm: &mut Vm, this: Value, n: NodeId) -> Res<()> {
    let r = live(vm, this)?;
    let (at, offset) = r.start.get();
    let is_text = matches!(core(vm).doc.node(at).data, NodeData::Text(_));
    if char_data(core(vm), at).is_some() && !is_text || at == n || is_text && core(vm).doc.parent(at).is_none() {
        return Err(failed(vm, "HierarchyRequestError", "The node cannot be inserted here."));
    }
    let doc = &core(vm).doc;
    let (into, near) = match doc.parent(at).filter(|_| is_text) {
        Some(p) => (p, Some(at)),
        None => (at, doc.children(at).get(offset as usize).copied()),
    };
    node::check_insertion(vm, into, n, near, None)?;
    let core = core(vm);
    let mut before = if is_text { Some(split(core, at, offset)) } else { core.doc.children(at).get(offset as usize).copied() };
    let parent = if is_text { core.doc.parent(at).unwrap_or(at) } else { at };
    if before == Some(n) {
        before = core.doc.next_sibling(n);
    }
    core.remove(n);
    let count = if matches!(core.doc.node(n).data, NodeData::Fragment | NodeData::Shadow(_)) { core.doc.children(n).len() } else { 1 };
    let index = before.map_or(core.doc.children(parent).len(), |b| core.doc.index(b));
    core.insert(parent, n, before);
    // Taking the node away may have left nothing in it.
    if r.start.get() == r.end.get() {
        r.end.set((parent, (index + count) as u32));
        if is_text && r.start.get() == (at, offset) {
            r.start.set((at, offset));
        }
    }
    settle(vm);
    Ok(())
}

fn range_text(core: &Core, start: Place, end: Place, shown: &dyn Fn(NodeId) -> bool) -> String {
    let doc = &core.doc;
    let text = |n: NodeId| match &doc.node(n).data {
        NodeData::Text(t) if shown(n) => Some(t.as_str()),
        _ => None,
    };
    if start.0 == end.0 {
        if let Some(t) = text(start.0) {
            return substring(t, start.1, end.1 - start.1);
        }
    }
    let mut out = String::new();
    for n in doc.descendants(common(doc, start.0, end.0)) {
        let Some(t) = text(n) else { continue };
        let len = units(t);
        if n == start.0 {
            out += &substring(t, start.1, len - start.1.min(len));
        } else if n == end.0 {
            out += &substring(t, 0, end.1);
        } else if compare(doc, start, (n, 0)) == Some(Ordering::Less) && compare(doc, (n, len), end) == Some(Ordering::Less) {
            out += t;
        }
    }
    out
}

/// The boxes of a range: those of the elements in it, and of its text.
fn range_rects(core: &mut Core, start: Place, end: Place) -> Vec<Rect> {
    core.update_for(start.0);
    core.update_for(end.0);
    let top = common(&core.doc, start.0, end.0);
    let mut out = Vec::new();
    let all: Vec<NodeId> = core.doc.descendants(top).collect();
    let inside = |core: &Core, n: NodeId| {
        core.doc.parent(n).is_some_and(|p| {
            let i = core.doc.index(n) as u32;
            compare(&core.doc, start, (p, i)).is_some_and(|o| o != Ordering::Greater)
                && compare(&core.doc, (p, i + 1), end).is_some_and(|o| o != Ordering::Greater)
        })
    };
    // What an element without a box is in.
    let around = |core: &Core, n: NodeId| {
        let boxless = |p: &NodeId| core.styles.get(*p).is_some_and(|s| s.display == rustium_css::style::Display::Contents);
        std::iter::successors(core.doc.parent(n), |&p| core.doc.parent(p)).find(|p| !boxless(p) || !inside(core, *p))
    };
    for n in all {
        let is_text = matches!(core.doc.node(n).data, NodeData::Text(_));
        if is_text {
            let len = length(core, n);
            let (mut from, mut to) = (if n == start.0 { start.1 } else { 0 }, if n == end.0 { end.1 } else { len });
            // Nothing starts or ends within a character.
            if (from > 0 || to < len) && from < to {
                let text: Vec<u16> = core.doc.text_content(n).encode_utf16().collect();
                let within = |i: u32| text.get(i as usize).is_some_and(|c| (0xdc00..0xe000).contains(c));
                from -= (from > 0 && within(from)) as u32;
                to += within(to) as u32;
            }
            if (n == start.0 || n == end.0 || inside(core, n)) && (to > from || start == end) {
                let up = core.doc.parent(n).filter(|&p| core.doc.element(p).is_some_and(|e| e.ns == rustium_dom::Namespace::Svg));
                match up.and_then(|p| core.shape_rect(p)) {
                    // Every character of a drawn text counts as equally wide.
                    Some(r) => {
                        let (sx, sy) = core.scroll.page;
                        let at = |i: u32| r.x0 - sx + r.w() * i as f32 / len.max(1) as f32;
                        out.push(Rect { x0: at(from), y0: r.y0 - sy, x1: at(to), y1: r.y1 - sy });
                    }
                    None => out.extend(core.text_rects(n, from, to)),
                }
            }
        } else if inside(core, n) && around(core, n).is_some_and(|p| !inside(core, p)) {
            out.extend(geometry::client_rects(core, n));
        }
    }
    out
}

fn abstract_part(vm: &mut Vm, this: Value, which: u8) -> Res {
    let (s, e) = ends(vm, this)?;
    Ok(match which {
        0 => wrap(vm, s.0),
        1 => Value::Num(s.1 as f64),
        2 => wrap(vm, e.0),
        3 => Value::Num(e.1 as f64),
        _ => Value::Bool(s == e),
    })
}

// ---- highlights --------------------------------------------------------

/// A range as something to highlight.
fn marked(vm: &mut Vm, v: Value) -> Res<Marked> {
    if let Some(d) = host_object(vm, v).and_then(|h| h.get::<RangeData>()) {
        return Ok(Marked::Live(d.0.clone()));
    }
    ends(vm, v).map(|(a, b)| Marked::Fixed(a, b))
}
/// The text that can be seen, with the place of each character. Blocks are
/// apart by a character that nobody looks for.
fn seen_text(core: &Core) -> (Vec<char>, Vec<Place>) {
    fn go(core: &Core, n: NodeId, out: &mut (Vec<char>, Vec<Place>)) {
        let doc = &core.doc;
        let style = match &doc.node(n).data {
            NodeData::Text(t) => {
                let Some(s) = doc.flat_parent(n).and_then(|p| core.styles.get(p)) else { return };
                if !s.text.visible || s.is_inert() || s.text.no_select {
                    return;
                }
                let keeps = s.text.white_space.keeps_spaces();
                let mut at = 0;
                for c in t.chars() {
                    let plain = if c == '\u{a0}' || c.is_ascii_whitespace() { ' ' } else { c };
                    if plain != ' ' || keeps || c == '\u{a0}' || !matches!(out.0.last(), None | Some(' ' | '\0')) {
                        out.0.push(plain);
                        out.1.push((n, at));
                    }
                    at += c.len_utf16() as u32;
                }
                return;
            }
            NodeData::Element(_) => core.styles.get(n),
            _ => None,
        };
        let element = doc.element(n).is_some();
        if element && style.is_none_or(|s| s.display == rustium_css::style::Display::None) {
            return;
        }
        let apart = element && (doc.is_html(n, "br") || style.is_some_and(|s| !s.display.is_inline_level() && s.display != rustium_css::style::Display::Contents));
        let edge = |out: &mut (Vec<char>, Vec<Place>)| {
            if apart && !matches!(out.0.last(), None | Some('\0')) {
                out.0.push('\0');
                out.1.push((n, 0));
            }
        };
        edge(out);
        for &c in doc.flat_children(n).iter() {
            go(core, c, out);
        }
        edge(out);
    }
    let mut out = Default::default();
    go(core, core.doc.page, &mut out);
    out
}
/// `findText(text, case, back, wrap, word)`: selects the next place that has
/// a text, and tells whether there is one.
fn find_text(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let fold = |c: char, case: bool| if case { c } else { c.to_lowercase().next().unwrap_or(c) };
    let [case, back, wrap, word] = [1, 2, 3, 4].map(|i| vm.truthy(arg(args, i)));
    let wanted: Vec<char> = text(vm, args, 0)?.chars().map(|c| if c.is_whitespace() { ' ' } else { fold(c, case) }).collect();
    if wanted.is_empty() {
        return Ok(Value::Bool(false));
    }
    let selected = selection_range(vm);
    let last = js(vm).found;
    let core = core(vm);
    core.update();
    let (chars, places) = seen_text(core);
    let folded: Vec<char> = chars.iter().map(|&c| fold(c, case)).collect();
    // On from what is selected, or from what was found where that cannot be.
    let after = |p: Place| places.iter().position(|&q| q.0 == p.0 && q.1 >= p.1 || q.0 != p.0 && compare(&core.doc, p, q) == Some(Ordering::Less));
    let from = match selected {
        Some((s, e)) => after(if back { s } else { e }).unwrap_or(places.len()),
        None => last.and_then(|(s, e)| {
            let i = places.iter().position(|&q| q == s)?;
            Some(if back { i } else { places.iter().position(|&q| q == e).map_or(i, |i| i + 1) })
        }).unwrap_or(if back { places.len() } else { 0 }),
    };
    let edge = |i: Option<usize>| i.and_then(|i| chars.get(i)).is_none_or(|c| !c.is_alphanumeric());
    let fits = |&i: &usize| folded[i..].starts_with(&wanted) && (!word || edge(i.checked_sub(1)) && edge(Some(i + wanted.len())));
    let len = wanted.len();
    let hit = if back {
        let first = (0..(from + 1).saturating_sub(len)).rev().find(fits);
        first.or_else(|| (0..chars.len()).rev().filter(|_| wrap).find(fits))
    } else {
        (from..chars.len()).find(fits).or_else(|| (0..chars.len()).filter(|_| wrap).find(fits))
    };
    let Some(i) = hit else { return Ok(Value::Bool(false)) };
    let (start, end) = (places[i], places[i + len - 1]);
    let wide = chars[i + len - 1].len_utf16() as u32;
    let near = core.doc.root(start.0) == core.doc.page && core.doc.root(end.0) == core.doc.page;
    let n = core.doc.flat_parent(start.0);
    js(vm).found = Some((start, end));
    if near {
        select(vm, start, (end.0, end.1 + wide));
    } else {
        clear_selection(vm);
    }
    if let Some(n) = n {
        super::scroll_into_view(super::core(vm), n, super::Align::Needed, super::Align::Needed, crate::glide::Pace::Instant, false);
    }
    Ok(Value::Bool(true))
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    define(vm, o, "", NATIVES, None);
}
const NATIVES: &[M] = &[
    M::Fn("isRange", 1, |vm, _, args| Ok(Value::Bool(ends(vm, arg(args, 0)).is_ok()))),
    // Every highlight is an array of its name and its ranges.
    M::Fn("setHighlights", 1, |vm, _, args| {
        let mut all = Vec::new();
        for h in vm.array_like(arg(args, 0))? {
            let l = vm.array_like(h)?;
            let name = text(vm, &l, 0)?;
            let ranges = l[1..].iter().map(|&r| marked(vm, r)).collect::<Res<Vec<_>>>()?;
            all.push((rustium_css::highlight::highlight_number(&name), ranges));
        }
        core(vm).highlights = all;
        core(vm).generation += 1;
        Ok(Value::Undefined)
    }),
    M::Fn("findText", 5, find_text),
    M::Fn("rangeCovers", 3, |vm, _, args| {
        let r = marked(vm, arg(args, 0))?;
        let (x, y) = (number(vm, args, 1)? as f32, number(vm, args, 2)? as f32);
        let n = r.ends().0 .0;
        let core = super::frames::fitted(vm);
        core.update_for(n);
        let (w, h) = core.port();
        Ok(Value::Bool(x <= w && y <= h && core.range_covers(&r, x, y)))
    }),
];

// ---- the selection -----------------------------------------------------

fn selection_range(vm: &mut Vm) -> Option<(Place, Place)> {
    let r = js(vm).selection?;
    ends(vm, Value::Obj(r)).ok()
}
fn selection_changed(vm: &mut Vm) {
    let range = js(vm).selection.and_then(|r| live(vm, Value::Obj(r)).ok());
    core(vm).selected = range;
    if core(vm).has_skipping() {
        for n in core(vm).selected_nodes() {
            core(vm).show_for(n);
        }
    }
    core(vm).generation += 1;
    let page = page(vm);
    let t = Task::Event { target: Some(page), kind: "selectionchange", bubbles: false };
    let tasks = &mut core(vm).tasks;
    if !tasks.iter().any(|t| matches!(t, Task::Event { kind: "selectionchange", target: Some(t), .. } if *t == page)) {
        tasks.push_back(t);
    }
}
/// A range changed that may be the selection.
fn selection_moved(vm: &mut Vm, range: Value) {
    if !core(vm).highlights.is_empty() {
        core(vm).generation += 1;
    }
    if js(vm).selection.is_some() && js(vm).selection == range.as_obj() {
        // A range that leaves the document is no longer selected.
        if ends(vm, range).is_ok_and(|(s, e)| !is_here(vm, s.0) || !is_here(vm, e.0)) {
            js(vm).selection = None;
        }
        selection_changed(vm);
    }
}
pub(crate) fn select(vm: &mut Vm, anchor: Place, focus: Place) {
    let backwards = compare(&core(vm).doc, focus, anchor) == Some(Ordering::Less);
    let (a, b) = if backwards { (focus, anchor) } else { (anchor, focus) };
    let same = selection_range(vm) == Some((a, b)) && js(vm).selection_backwards == backwards;
    js(vm).selection = new_range(vm, a, b).as_obj();
    js(vm).selection_backwards = backwards;
    if !same {
        selection_changed(vm);
    }
}
pub(super) fn anchor_and_focus(vm: &mut Vm) -> Option<(Place, Place)> {
    let (a, b) = selection_range(vm)?;
    Some(if js(vm).selection_backwards { (b, a) } else { (a, b) })
}
fn clear_selection(vm: &mut Vm) {
    if js(vm).selection.take().is_some() {
        selection_changed(vm);
    }
}
pub(crate) fn get_selection(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    // Documents that no window shows have none.
    let shown = page(vm);
    if as_node(vm, this).is_some_and(|n| n != shown && matches!(core(vm).doc.node(n).data, NodeData::Document)) {
        return Ok(Value::Null);
    }
    Ok(same(vm, page(vm), 31, |vm| new_object(vm, c::SELECTION, 0, None)))
}
fn selection_part(vm: &mut Vm, which: u8) -> Res {
    let Some((a, f)) = anchor_and_focus(vm) else {
        return Ok(if which % 2 == 0 { Value::Null } else { Value::Num(0.0) });
    };
    let p = if which < 2 { a } else { f };
    Ok(if which % 2 == 0 { wrap(vm, p.0) } else { Value::Num(p.1 as f64) })
}
fn collapse(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    if arg(args, 0).is_nullish() {
        clear_selection(vm);
        return Ok(Value::Undefined);
    }
    let n = node_arg(vm, args, 0)?;
    let p = if args.len() < 2 { (n, 0) } else { place(vm, args, 0)? };
    if is_here(vm, p.0) {
        select(vm, p, p);
    }
    Ok(Value::Undefined)
}
/// Whether a node is in the document whose selection this is.
fn is_here(vm: &mut Vm, n: NodeId) -> bool {
    let page = page(vm);
    core(vm).doc.composed_root(n) == page
}

// ---- walking -----------------------------------------------------------

/// What `NodeIterator` and `TreeWalker` show.
struct Shown {
    what: u32,
    filter: Value,
    busy: Cell<bool>,
}
struct Iterator_ {
    shown: Shown,
    at: Rc<LiveIterator>,
}
struct Walker {
    shown: Shown,
    root: NodeId,
    at: Cell<NodeId>,
}
impl HostData for Iterator_ {
    fn trace(&self, f: &mut dyn FnMut(Value)) {
        f(self.shown.filter);
    }
    fn needs(&self, f: &mut dyn FnMut(u32)) {
        f(self.at.root.0);
        f(self.at.node.get().0);
    }
}
impl HostData for Walker {
    fn trace(&self, f: &mut dyn FnMut(Value)) {
        f(self.shown.filter);
    }
    fn needs(&self, f: &mut dyn FnMut(u32)) {
        f(self.root.0);
        f(self.at.get().0);
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Verdict {
    Accept,
    Reject,
    Skip,
    /// Some other number.
    Other,
}

impl Shown {
    fn new(vm: &mut Vm, args: &[Value]) -> Res<Shown> {
        let what = if arg(args, 1).is_undefined() { u32::MAX } else { vm.to_uint32(arg(args, 1))? };
        let filter = arg(args, 2);
        Ok(Shown { what, filter: if filter.is_nullish() { Value::Null } else { filter }, busy: Cell::new(false) })
    }
    fn check(&self, vm: &mut Vm, n: NodeId) -> Res<Verdict> {
        if self.busy.get() {
            return Err(dom_error(vm, "InvalidStateError", "The filter is already running."));
        }
        let kind = match core(vm).doc.node(n).data {
            NodeData::Element(_) => 1,
            NodeData::Text(_) => 3,
            NodeData::ProcessingInstruction { .. } => 7,
            NodeData::Comment(_) => 8,
            NodeData::Document => 9,
            NodeData::Doctype(_) => 10,
            NodeData::Fragment | NodeData::Shadow(_) => 11,
        };
        if self.what & (1 << (kind - 1)) == 0 {
            return Ok(Verdict::Skip);
        }
        let Value::Obj(o) = self.filter else { return Ok(Verdict::Accept) };
        let (mut f, mut this) = (self.filter, Value::Undefined);
        if !vm.is_callable(f) {
            let key = vm.heap.key("acceptNode");
            f = vm.get(o, key)?;
            this = self.filter;
        }
        let v = wrap(vm, n);
        self.busy.set(true);
        let r = vm.call(f, this, &[v]);
        self.busy.set(false);
        let r = r?;
        Ok(match vm.to_uint32(r)? as u16 {
            1 => Verdict::Accept,
            2 => Verdict::Reject,
            3 => Verdict::Skip,
            _ => Verdict::Other,
        })
    }
}

fn iterate(vm: &mut Vm, this: Value, forward: bool) -> Res {
    let d: Rc<Iterator_> = host_data(vm, this)?;
    let (mut n, mut before) = (d.at.node.get(), d.at.before.get());
    loop {
        if forward {
            if before {
                before = false;
            } else {
                match core(vm).doc.next_in(n, d.at.root) {
                    Some(x) => n = x,
                    None => return Ok(Value::Null),
                }
            }
        } else if !before {
            before = true;
        } else {
            if n == d.at.root {
                return Ok(Value::Null);
            }
            let doc = &core(vm).doc;
            n = match doc.prev_sibling(n) {
                Some(mut p) => {
                    while let Some(&c) = doc.children(p).last() {
                        p = c;
                    }
                    p
                }
                None => match doc.parent(n) {
                    Some(p) => p,
                    None => return Ok(Value::Null),
                },
            };
        }
        // The filter may take nodes out of the tree, even this one.
        let outer = d.at.next.replace(Some((n, before)));
        let verdict = d.shown.check(vm, n);
        let now = d.at.next.replace(outer).unwrap_or((n, before));
        if verdict? == Verdict::Accept {
            d.at.node.set(now.0);
            d.at.before.set(now.1);
            return Ok(wrap(vm, n));
        }
        (n, before) = now;
    }
}

fn walker(vm: &mut Vm, this: Value) -> Res<Rc<Walker>> {
    host_data(vm, this)
}
fn go(vm: &mut Vm, w: &Walker, n: NodeId) -> Res {
    w.at.set(n);
    Ok(wrap(vm, n))
}
fn walk_child(vm: &mut Vm, this: Value, first: bool) -> Res {
    let w = walker(vm, this)?;
    let edge = |vm: &mut Vm, n: NodeId, first: bool| {
        let k = core(vm).doc.children(n);
        if first { k.first() } else { k.last() }.copied()
    };
    let mut cur = edge(vm, w.at.get(), first);
    while let Some(n) = cur {
        match w.shown.check(vm, n)? {
            Verdict::Accept => return go(vm, &w, n),
            Verdict::Skip => {
                if let Some(k) = edge(vm, n, first) {
                    cur = Some(k);
                    continue;
                }
            }
            Verdict::Reject | Verdict::Other => {}
        }
        let mut up = n;
        cur = loop {
            let doc = &core(vm).doc;
            if let Some(s) = if first { doc.next_sibling(up) } else { doc.prev_sibling(up) } {
                break Some(s);
            }
            match doc.parent(up) {
                Some(p) if p != w.root && p != w.at.get() => up = p,
                _ => return Ok(Value::Null),
            }
        };
    }
    Ok(Value::Null)
}
fn walk_sibling(vm: &mut Vm, this: Value, next: bool) -> Res {
    let w = walker(vm, this)?;
    let mut n = w.at.get();
    if n == w.root {
        return Ok(Value::Null);
    }
    loop {
        let side = |vm: &mut Vm, n: NodeId| if next { core(vm).doc.next_sibling(n) } else { core(vm).doc.prev_sibling(n) };
        let mut sibling = side(vm, n);
        while let Some(s) = sibling {
            n = s;
            let v = w.shown.check(vm, n)?;
            if v == Verdict::Accept {
                return go(vm, &w, n);
            }
            let kids = core(vm).doc.children(n);
            sibling = if next { kids.first() } else { kids.last() }.copied();
            if v == Verdict::Reject || sibling.is_none() {
                sibling = side(vm, n);
            }
        }
        match core(vm).doc.parent(n) {
            Some(p) if p != w.root => n = p,
            _ => return Ok(Value::Null),
        }
        if w.shown.check(vm, n)? == Verdict::Accept {
            return Ok(Value::Null);
        }
    }
}
fn walk_next(vm: &mut Vm, this: Value) -> Res {
    let w = walker(vm, this)?;
    let mut n = w.at.get();
    let mut v = Verdict::Accept;
    loop {
        while v != Verdict::Reject {
            let Some(&k) = core(vm).doc.children(n).first() else { break };
            n = k;
            v = w.shown.check(vm, n)?;
            if v == Verdict::Accept {
                return go(vm, &w, n);
            }
        }
        loop {
            if n == w.root {
                return Ok(Value::Null);
            }
            if let Some(s) = core(vm).doc.next_sibling(n) {
                n = s;
                break;
            }
            match core(vm).doc.parent(n) {
                Some(p) => n = p,
                None => return Ok(Value::Null),
            }
        }
        v = w.shown.check(vm, n)?;
        if v == Verdict::Accept {
            return go(vm, &w, n);
        }
    }
}
fn walk_previous(vm: &mut Vm, this: Value) -> Res {
    let w = walker(vm, this)?;
    let mut n = w.at.get();
    while n != w.root {
        while let Some(s) = core(vm).doc.prev_sibling(n) {
            n = s;
            let mut v = w.shown.check(vm, n)?;
            while v != Verdict::Reject {
                let Some(&k) = core(vm).doc.children(n).last() else { break };
                n = k;
                v = w.shown.check(vm, n)?;
            }
            if v == Verdict::Accept {
                return go(vm, &w, n);
            }
        }
        match core(vm).doc.parent(n) {
            Some(p) if n != w.root => n = p,
            _ => return Ok(Value::Null),
        }
        if w.shown.check(vm, n)? == Verdict::Accept {
            return go(vm, &w, n);
        }
    }
    Ok(Value::Null)
}

macro_rules! part {
    ($name:literal, $f:ident, $i:literal) => {
        M::Get($name, |vm, this, _| $f(vm, this, $i))
    };
}
macro_rules! selected {
    ($name:literal, $i:literal) => {
        M::Get($name, |vm, _, _| selection_part(vm, $i))
    };
}

pub(super) const DEFS: &[Def] = &[
    Def {
        class: c::ABSTRACT_RANGE,
        ctor: None,
        members: &[
            part!("startContainer", abstract_part, 0),
            part!("startOffset", abstract_part, 1),
            part!("endContainer", abstract_part, 2),
            part!("endOffset", abstract_part, 3),
            part!("collapsed", abstract_part, 4),
        ],
    },
    Def {
        class: c::STATIC_RANGE,
        ctor: Some((1, |vm, _, args| {
            let mut ends = [(page(vm), 0); 2];
            for n in ["endContainer", "endOffset", "startContainer", "startOffset"] {
                if member(vm, arg(args, 0), n)?.is_undefined() {
                    let what = super::call_context(vm);
                    return Err(vm.type_error(format!("{what}: Failed to read the '{n}' property from 'StaticRangeInit': Required member is undefined.")));
                }
            }
            for (e, (n, o)) in ends.iter_mut().zip([("startContainer", "startOffset"), ("endContainer", "endOffset")]) {
                let v = member(vm, arg(args, 0), n)?;
                let o = member(vm, arg(args, 0), o)?;
                let of = if super::collection::attr_of(vm, v).is_some() { None } else { Some(node_arg(vm, &[v], 0)?) };
                let Some(n) = of.filter(|&n| !matches!(core(vm).doc.node(n).data, NodeData::Doctype(_))) else {
                    return Err(super::failed(vm, "InvalidNodeTypeError", "Neither a doctype nor an attribute can be a boundary point."));
                };
                *e = (n, vm.to_uint32(o)?);
            }
            construct(vm, c::STATIC_RANGE, 0, Some(Rc::new(StaticData(ends[0], ends[1]))))
        })),
        members: &[],
    },
    Def {
        class: c::RANGE,
        ctor: Some((0, |vm, _, _| {
            let r = Rc::new(LiveRange { start: Cell::new((page(vm), 0)), end: Cell::new((page(vm), 0)) });
            core(vm).ranges.push(Rc::downgrade(&r));
            construct(vm, c::RANGE, 0, Some(Rc::new(RangeData(r))))
        })),
        members: &[
            M::Const("START_TO_START", 0),
            M::Const("START_TO_END", 1),
            M::Const("END_TO_END", 2),
            M::Const("END_TO_START", 3),
            M::Get("commonAncestorContainer", |vm, this, _| {
                let (s, e) = ends(vm, this)?;
                let n = common(&core(vm).doc, s.0, e.0);
                Ok(wrap(vm, n))
            }),
            M::Fn("setStart", 2, |vm, this, args| {
                let p = place(vm, args, 0)?;
                set_end(vm, this, p, true)
            }),
            M::Fn("setEnd", 2, |vm, this, args| {
                let p = place(vm, args, 0)?;
                set_end(vm, this, p, false)
            }),
            M::Fn("setStartBefore", 1, |vm, this, args| {
                let p = around(vm, args)?;
                set_end(vm, this, p, true)
            }),
            M::Fn("setStartAfter", 1, |vm, this, args| {
                let (p, i) = around(vm, args)?;
                set_end(vm, this, (p, i + 1), true)
            }),
            M::Fn("setEndBefore", 1, |vm, this, args| {
                let p = around(vm, args)?;
                set_end(vm, this, p, false)
            }),
            M::Fn("setEndAfter", 1, |vm, this, args| {
                let (p, i) = around(vm, args)?;
                set_end(vm, this, (p, i + 1), false)
            }),
            M::Fn("collapse", 0, |vm, this, args| {
                let r = live(vm, this)?;
                if vm.truthy(arg(args, 0)) { r.end.set(r.start.get()) } else { r.start.set(r.end.get()) }
                selection_moved(vm, this);
                Ok(Value::Undefined)
            }),
            M::Fn("selectNode", 1, |vm, this, args| {
                let (p, i) = around(vm, args)?;
                let r = live(vm, this)?;
                r.start.set((p, i));
                r.end.set((p, i + 1));
                selection_moved(vm, this);
                Ok(Value::Undefined)
            }),
            M::Fn("selectNodeContents", 1, |vm, this, args| {
                let (n, _) = place(vm, &[arg(args, 0), Value::Num(0.0)], 0)?;
                let len = length(core(vm), n);
                let r = live(vm, this)?;
                r.start.set((n, 0));
                r.end.set((n, len));
                selection_moved(vm, this);
                Ok(Value::Undefined)
            }),
            M::Fn("compareBoundaryPoints", 2, |vm, this, args| {
                let how = vm.to_uint32(arg(args, 0))? as u16;
                let (a, b) = (ends(vm, this)?, live(vm, arg(args, 1))?);
                let (x, y) = match how {
                    0 => (a.0, b.start.get()),
                    1 => (a.1, b.start.get()),
                    2 => (a.1, b.end.get()),
                    3 => (a.0, b.end.get()),
                    _ => return Err(failed(vm, "NotSupportedError", "The comparison method provided must be one of 'START_TO_START', 'START_TO_END', 'END_TO_END', or 'END_TO_START'.")),
                };
                match compare(&core(vm).doc, x, y) {
                    Some(o) => Ok(Value::Num(o as i32 as f64)),
                    None => Err(failed(vm, "WrongDocumentError", "The source range is in a different document than this range.")),
                }
            }),
            M::Fn("comparePoint", 2, |vm, this, args| {
                let (s, e) = ends(vm, this)?;
                let n = node_arg(vm, args, 0)?;
                if core(vm).doc.root(n) != core(vm).doc.root(s.0) {
                    return Err(failed(vm, "WrongDocumentError", "The node provided and the Range are not in the same tree."));
                }
                let p = place(vm, args, 0)?;
                let doc = &core(vm).doc;
                Ok(Value::Num(match (compare(doc, p, s), compare(doc, p, e)) {
                    (None, _) => return Err(failed(vm, "WrongDocumentError", "The node provided and the Range are not in the same tree.")),
                    (Some(Ordering::Less), _) => -1.0,
                    (_, Some(Ordering::Greater)) => 1.0,
                    _ => 0.0,
                }))
            }),
            M::Fn("isPointInRange", 2, |vm, this, args| {
                let (s, e) = ends(vm, this)?;
                let n = node_arg(vm, args, 0)?;
                if core(vm).doc.root(n) != core(vm).doc.root(s.0) {
                    return Ok(Value::Bool(false));
                }
                let p = place(vm, args, 0)?;
                let doc = &core(vm).doc;
                Ok(Value::Bool(compare(doc, p, s) != Some(Ordering::Less) && compare(doc, p, e) != Some(Ordering::Greater)))
            }),
            M::Fn("intersectsNode", 1, |vm, this, args| {
                let (s, e) = ends(vm, this)?;
                let n = node_arg(vm, args, 0)?;
                let doc = &core(vm).doc;
                if doc.root(n) != doc.root(s.0) {
                    return Ok(Value::Bool(false));
                }
                let Some(p) = doc.parent(n) else { return Ok(Value::Bool(true)) };
                let i = doc.index(n) as u32;
                Ok(Value::Bool(
                    compare(doc, (p, i), e) == Some(Ordering::Less) && compare(doc, (p, i + 1), s) == Some(Ordering::Greater),
                ))
            }),
            M::Fn("deleteContents", 0, |vm, this, _| {
                delete_contents(vm, this)?;
                Ok(Value::Undefined)
            }),
            M::Fn("extractContents", 0, |vm, this, _| {
                let f = take_contents(vm, this)?;
                Ok(wrap(vm, f))
            }),
            M::Fn("cloneContents", 0, |vm, this, _| {
                let (s, e) = ends(vm, this)?;
                check_doctype(vm, s, e)?;
                let (f, _) = contents(vm, s, e, false);
                Ok(wrap(vm, f))
            }),
            M::Fn("insertNode", 1, |vm, this, args| {
                let n = node_arg(vm, args, 0)?;
                insert_node(vm, this, n)?;
                Ok(Value::Undefined)
            }),
            M::Fn("surroundContents", 1, |vm, this, args| {
                let n = node_arg(vm, args, 0)?;
                let (s, e) = ends(vm, this)?;
                let doc = &core(vm).doc;
                let of = |p: NodeId| if matches!(doc.node(p).data, NodeData::Text(_)) { doc.parent(p) } else { Some(p) };
                if of(s.0) != of(e.0) {
                    return Err(failed(vm, "InvalidStateError", "The Range has partially selected a non-Text node."));
                }
                if matches!(doc.node(n).data, NodeData::Document | NodeData::Doctype(_) | NodeData::Fragment | NodeData::Shadow(_)) {
                    return Err(failed(vm, "InvalidNodeTypeError", "The node provided is of an invalid type."));
                }
                let f = take_contents(vm, this)?;
                core(vm).clear(n);
                insert_node(vm, this, n)?;
                node::check_insertion(vm, n, f, None, None)?;
                core(vm).insert(n, f, None);
                let (p, i) = around(vm, args)?;
                let r = live(vm, this)?;
                r.start.set((p, i));
                r.end.set((p, i + 1));
                settle(vm);
                Ok(Value::Undefined)
            }),
            M::Fn("cloneRange", 0, |vm, this, _| {
                let (s, e) = ends(vm, this)?;
                Ok(new_range(vm, s, e))
            }),
            M::Fn("detach", 0, |_, _, _| Ok(Value::Undefined)),
            M::Fn("toString", 0, |vm, this, _| {
                let (s, e) = ends(vm, this)?;
                let t = range_text(core(vm), s, e, &|_| true);
                string(vm, t)
            }),
            M::Fn("createContextualFragment", 1, |vm, this, args| {
                let (s, _) = ends(vm, this)?;
                let m = node::markup_arg(vm, s.0, arg(args, 0), "Range createContextualFragment", true)?;
                let doc = &core(vm).doc;
                let at = std::iter::successors(Some(s.0), |&n| doc.parent(n)).find(|&n| doc.element(n).is_some());
                // Without an element, or in the outermost one, it is as in a body.
                let xml = matches!(m, node::Markup::Xml(..));
                let at = match at.filter(|&n| xml || !doc.is_html(n, "html")) {
                    Some(n) => n,
                    None => {
                        let owner = node::doc_of(core(vm), s.0);
                        let b = core(vm).doc.create_element(Namespace::Html, "body", Vec::new());
                        node::own(core(vm), b, owner);
                        b
                    }
                };
                let f = node::legacy_fragment(vm, at, &m)?;
                if xml {
                    node::strip_outer(core(vm), f);
                }
                Ok(wrap(vm, f))
            }),
            M::Fn("getClientRects", 0, |vm, this, _| {
                let (s, e) = ends(vm, this)?;
                let l = range_rects(super::frames::fitted(vm), s, e);
                Ok(geometry::rect_list(vm, l))
            }),
            M::Fn("getBoundingClientRect", 0, |vm, this, _| {
                let (s, e) = ends(vm, this)?;
                let l = range_rects(super::frames::fitted(vm), s, e);
                let all = l.into_iter().reduce(|a, b| Rect {
                    x0: a.x0.min(b.x0),
                    y0: a.y0.min(b.y0),
                    x1: a.x1.max(b.x1),
                    y1: a.y1.max(b.y1),
                });
                Ok(geometry::new_rect(vm, all.unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0))))
            }),
        ],
    },
    Def {
        class: c::SELECTION,
        ctor: None,
        members: &[
            selected!("anchorNode", 0),
            selected!("anchorOffset", 1),
            selected!("focusNode", 2),
            selected!("focusOffset", 3),
            selected!("baseNode", 0),
            selected!("baseOffset", 1),
            selected!("extentNode", 2),
            selected!("extentOffset", 3),
            M::Get("isCollapsed", |vm, _, _| Ok(Value::Bool(selection_range(vm).is_none_or(|(a, b)| a == b)))),
            M::Get("rangeCount", |vm, _, _| Ok(Value::Num(js(vm).selection.is_some() as u8 as f64))),
            M::Get("type", |vm, _, _| {
                let t = match selection_range(vm) {
                    None => "None",
                    Some((a, b)) if a == b => "Caret",
                    _ => "Range",
                };
                string(vm, t)
            }),
            M::Get("direction", |vm, _, _| {
                let t = match selection_range(vm) {
                    Some((a, b)) if a != b => if js(vm).selection_backwards { "backward" } else { "forward" },
                    _ => "none",
                };
                string(vm, t)
            }),
            M::Fn("getRangeAt", 1, |vm, _, args| {
                let i = vm.to_uint32(arg(args, 0))?;
                match js(vm).selection.filter(|_| i == 0) {
                    Some(r) => Ok(Value::Obj(r)),
                    None => Err(failed(vm, "IndexSizeError", &format!("{i} is not a valid index."))),
                }
            }),
            M::Fn("addRange", 1, |vm, _, args| {
                let (s, e) = ends(vm, arg(args, 0))?;
                if js(vm).selection.is_none() && is_here(vm, s.0) && is_here(vm, e.0) {
                    js(vm).selection = arg(args, 0).as_obj();
                    js(vm).selection_backwards = false;
                    selection_changed(vm);
                }
                Ok(Value::Undefined)
            }),
            M::Fn("removeRange", 1, |vm, _, args| {
                live(vm, arg(args, 0))?;
                if js(vm).selection != arg(args, 0).as_obj() {
                    return Err(failed(vm, "NotFoundError", "The given range isn't in document."));
                }
                clear_selection(vm);
                Ok(Value::Undefined)
            }),
            M::Fn("removeAllRanges", 0, |vm, _, _| {
                clear_selection(vm);
                Ok(Value::Undefined)
            }),
            M::Fn("empty", 0, |vm, _, _| {
                clear_selection(vm);
                Ok(Value::Undefined)
            }),
            M::Fn("collapse", 1, collapse),
            M::Fn("setPosition", 1, collapse),
            M::Fn("collapseToStart", 0, |vm, _, _| match selection_range(vm) {
                Some((a, _)) => {
                    select(vm, a, a);
                    Ok(Value::Undefined)
                }
                None => Err(failed(vm, "InvalidStateError", "there is no selection.")),
            }),
            M::Fn("collapseToEnd", 0, |vm, _, _| match selection_range(vm) {
                Some((_, b)) => {
                    select(vm, b, b);
                    Ok(Value::Undefined)
                }
                None => Err(failed(vm, "InvalidStateError", "there is no selection.")),
            }),
            M::Fn("extend", 1, |vm, _, args| {
                let n = node_arg(vm, args, 0)?;
                match anchor_and_focus(vm) {
                    _ if !is_here(vm, n) => {}
                    Some((a, _)) => {
                        let p = if args.len() < 2 { (n, 0) } else { place(vm, args, 0)? };
                        select(vm, a, p)
                    }
                    None => return Err(failed(vm, "InvalidStateError", "This Selection object doesn't have any Ranges.")),
                }
                Ok(Value::Undefined)
            }),
            M::Fn("setBaseAndExtent", 4, |vm, _, args| {
                if arg(args, 0).is_nullish() || arg(args, 2).is_nullish() {
                    clear_selection(vm);
                    return Ok(Value::Undefined);
                }
                let (a, b) = (place(vm, args, 0)?, place(vm, args, 2)?);
                if is_here(vm, a.0) && is_here(vm, b.0) {
                    select(vm, a, b);
                }
                Ok(Value::Undefined)
            }),
            M::Fn("selectAllChildren", 1, |vm, _, args| {
                let n = node_arg(vm, args, 0)?;
                if matches!(core(vm).doc.node(n).data, NodeData::Doctype(_)) {
                    return Err(failed(vm, "InvalidNodeTypeError", "The node provided is of an invalid type."));
                }
                let len = core(vm).doc.children(n).len() as u32;
                if is_here(vm, n) {
                    select(vm, (n, 0), (n, len));
                }
                Ok(Value::Undefined)
            }),
            M::Fn("containsNode", 1, |vm, _, args| {
                let n = node_arg(vm, args, 0)?;
                let partly = vm.truthy(arg(args, 1));
                let Some((s, e)) = selection_range(vm) else { return Ok(Value::Bool(false)) };
                let doc = &core(vm).doc;
                let Some(p) = doc.parent(n).filter(|_| doc.root(n) == doc.root(s.0)) else { return Ok(Value::Bool(false)) };
                // What has no place in a shadow tree is nowhere to be selected.
                let top = std::iter::successors(Some(n), |&n| doc.flat_parent(n)).last();
                if top != Some(doc.page) && top != doc.document_element() && doc.root(n) == doc.page {
                    return Ok(Value::Bool(false));
                }
                let i = doc.index(n) as u32;
                let (from, to) = ((p, i), (p, i + 1));
                let less = |a, b| compare(doc, a, b) == Some(Ordering::Less);
                Ok(Value::Bool(if partly { less(from, e) && less(s, to) } else { !less(from, s) && !less(e, to) }))
            }),
            M::Fn("deleteFromDocument", 0, |vm, _, _| {
                if let Some(r) = js(vm).selection {
                    take_contents(vm, Value::Obj(r))?;
                }
                Ok(Value::Undefined)
            }),
            M::Fn("modify", 0, super::stride::modify),
            M::Fn("toString", 0, |vm, _, _| {
                let t = selection_range(vm).map(|(s, e)| {
                    let core = core(vm);
                    core.update();
                    let mut top = common(&core.doc, s.0, e.0);
                    while core.doc.element(top).is_none() {
                        let Some(p) = core.doc.composed_parent(top) else { break };
                        top = p;
                    }
                    super::html::shown_text(core, top, Some(&super::html::Cut(s, e)))
                });
                string(vm, t.unwrap_or_default())
            }),
        ],
    },
    Def {
        class: c::DOCUMENT,
        ctor: None,
        members: &[
            M::Fn("createRange", 0, |vm, this, _| {
                let d = node(vm, this)?;
                Ok(new_range(vm, (d, 0), (d, 0)))
            }),
            M::Fn("getSelection", 0, get_selection),
            M::Fn("createNodeIterator", 1, |vm, _, args| {
                let root = node_arg(vm, args, 0)?;
                let shown = Shown::new(vm, args)?;
                let at = Rc::new(LiveIterator { root, node: Cell::new(root), before: Cell::new(true), next: Cell::new(None) });
                core(vm).iterators.push(Rc::downgrade(&at));
                Ok(Value::Obj(new_object(vm, c::NODE_ITERATOR, 0, Some(Rc::new(Iterator_ { shown, at })))))
            }),
            M::Fn("createTreeWalker", 1, |vm, _, args| {
                let root = node_arg(vm, args, 0)?;
                let shown = Shown::new(vm, args)?;
                let w = Walker { shown, root, at: Cell::new(root) };
                Ok(Value::Obj(new_object(vm, c::TREE_WALKER, 0, Some(Rc::new(w)))))
            }),
        ],
    },
    Def { class: c::SHADOW_ROOT, ctor: None, members: &[M::Fn("getSelection", 0, get_selection)] },
    Def {
        class: c::NODE_ITERATOR,
        ctor: None,
        members: &[
            M::Get("root", |vm, this, _| {
                let n = host_data::<Iterator_>(vm, this)?.at.root;
                Ok(wrap(vm, n))
            }),
            M::Get("referenceNode", |vm, this, _| {
                let n = host_data::<Iterator_>(vm, this)?.at.node.get();
                Ok(wrap(vm, n))
            }),
            M::Get("pointerBeforeReferenceNode", |vm, this, _| {
                Ok(Value::Bool(host_data::<Iterator_>(vm, this)?.at.before.get()))
            }),
            M::Get("whatToShow", |vm, this, _| Ok(Value::Num(host_data::<Iterator_>(vm, this)?.shown.what as f64))),
            M::Get("filter", |vm, this, _| Ok(host_data::<Iterator_>(vm, this)?.shown.filter)),
            M::Fn("nextNode", 0, |vm, this, _| iterate(vm, this, true)),
            M::Fn("previousNode", 0, |vm, this, _| iterate(vm, this, false)),
            M::Fn("detach", 0, |_, _, _| Ok(Value::Undefined)),
        ],
    },
    Def {
        class: c::TREE_WALKER,
        ctor: None,
        members: &[
            M::Get("root", |vm, this, _| {
                let n = walker(vm, this)?.root;
                Ok(wrap(vm, n))
            }),
            M::Get("whatToShow", |vm, this, _| Ok(Value::Num(walker(vm, this)?.shown.what as f64))),
            M::Get("filter", |vm, this, _| Ok(walker(vm, this)?.shown.filter)),
            M::GetSet(
                "currentNode",
                |vm, this, _| {
                    let n = walker(vm, this)?.at.get();
                    Ok(wrap(vm, n))
                },
                |vm, this, args| {
                    let n = node_arg(vm, args, 0)?;
                    walker(vm, this)?.at.set(n);
                    Ok(Value::Undefined)
                },
            ),
            M::Fn("parentNode", 0, |vm, this, _| {
                let w = walker(vm, this)?;
                let mut n = w.at.get();
                while n != w.root {
                    let Some(p) = core(vm).doc.parent(n) else { break };
                    n = p;
                    if w.shown.check(vm, n)? == Verdict::Accept {
                        return go(vm, &w, n);
                    }
                }
                Ok(Value::Null)
            }),
            M::Fn("firstChild", 0, |vm, this, _| walk_child(vm, this, true)),
            M::Fn("lastChild", 0, |vm, this, _| walk_child(vm, this, false)),
            M::Fn("nextSibling", 0, |vm, this, _| walk_sibling(vm, this, true)),
            M::Fn("previousSibling", 0, |vm, this, _| walk_sibling(vm, this, false)),
            M::Fn("nextNode", 0, |vm, this, _| walk_next(vm, this)),
            M::Fn("previousNode", 0, |vm, this, _| walk_previous(vm, this)),
        ],
    },
];
