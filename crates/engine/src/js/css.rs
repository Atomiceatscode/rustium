//! `CSSStyleDeclaration`: inline styles, computed styles and the styles of
//! rules (CSSOM §6.6).

use super::classes as c;
use super::*;
use crate::core::Dirty;
use rustium_css::cssom::{self, Block, BlockOf, Used};
use rustium_css::style::{Display, Position};
use rustium_css::{ComputedStyle, PseudoElement, Size};
use rustium_js::object::Prop;
use std::cell::RefCell;

enum Of {
    /// The `style` attribute, with the text that the block was made from.
    Inline(NodeId, RefCell<(String, Rc<Block>)>),
    Computed(NodeId, Option<PseudoElement>),
    /// A rule, with a function to call after changes.
    Rule(RefCell<Rc<Block>>, Value),
    /// The computed style of a pseudo-element that does not exist.
    Nothing,
}
struct Style(Of);
impl HostData for Style {
    fn trace(&self, f: &mut dyn FnMut(Value)) {
        if let Of::Rule(_, v) = &self.0 {
            f(*v);
        }
    }
    fn needs(&self, f: &mut dyn FnMut(u32)) {
        if let Of::Inline(n, ..) | Of::Computed(n, ..) = &self.0 {
            f(n.0);
        }
    }
}

/// The element whose styles an object has.
pub(super) fn styled(_: &Vm, h: &HostObject) -> Option<NodeId> {
    match &h.get::<Style>()?.0 {
        Of::Inline(n, ..) | Of::Computed(n, ..) => Some(*n),
        _ => None,
    }
}

/// `element.style`.
pub(super) fn inline_style(vm: &mut Vm, n: NodeId) -> Value {
    same(vm, n, 30, |vm| {
        let of = Of::Inline(n, RefCell::default());
        new_exotic(vm, c::CSS_STYLE_DECLARATION, 0, Some(Rc::new(Style(of))))
    })
}

/// The declarations, unless the style is a computed one.
fn block(vm: &mut Vm, s: &Style) -> Option<Rc<Block>> {
    match &s.0 {
        Of::Inline(n, cache) => {
            let text = core(vm).doc.element(*n).and_then(|e| e.inline_style()).unwrap_or("");
            let mut cache = cache.borrow_mut();
            if cache.0 != text {
                *cache = (text.to_string(), Rc::new(Block::parse(text)));
            }
            Some(cache.1.clone())
        }
        Of::Rule(b, _) => Some(b.borrow().clone()),
        Of::Computed(..) => None,
        Of::Nothing => Some(Rc::default()),
    }
}

fn store(vm: &mut Vm, s: &Style, b: Block) -> Res<()> {
    match &s.0 {
        Of::Inline(n, cache) => {
            let text = b.to_string();
            *cache.borrow_mut() = (text.clone(), Rc::new(b));
            core(vm).by_cssom = true;
            core(vm).set_attribute(*n, "style", &text);
            core(vm).by_cssom = false;
            settle(vm);
        }
        Of::Rule(old, f) => {
            let text = vm.new_str(b.to_string());
            *old.borrow_mut() = Rc::new(b);
            vm.call(*f, Value::Undefined, &[text])?;
        }
        Of::Computed(..) | Of::Nothing => {}
    }
    Ok(())
}

fn read_only(vm: &mut Vm, name: &str) -> Value {
    let what = call_context(vm);
    let what = if what.ends_with("''") { "Failed to set a property on 'CSSStyleDeclaration'".to_string() } else { what };
    dom_error(
        vm,
        "NoModificationAllowedError",
        format!("{what}: These styles are computed, and therefore the '{name}' property is read-only."),
    )
}

/// The property that a member of the object stands for.
fn property_of(vm: &mut Vm, key: PropKey) -> Option<&'static str> {
    let PropKey::Str(a) = key else { return None };
    if let Some(p) = js(vm).style_names.get(&a) {
        return *p;
    }
    let name = vm.key_text(key);
    let dashed = match name.as_str() {
        "cssFloat" => "float".to_string(),
        n if n.contains('-') => n.to_string(),
        n => {
            let mut out = String::new();
            for ch in n.chars() {
                if ch.is_ascii_uppercase() {
                    out.push('-');
                }
                out.push(ch.to_ascii_lowercase());
            }
            if out.starts_with("webkit-") {
                out.insert(0, '-');
            }
            out
        }
    };
    // What rules like `@font-face` describe is there too.
    const DESCRIPTORS: [&str; 16] = [
        "src", "size-adjust", "unicode-range", "font-display", "ascent-override", "descent-override", "line-gap-override", "size", "page-orientation",
        "additive-symbols", "base-palette", "override-colors", "inherits", "initial-value", "syntax", "result",
    ];
    let p = cssom::info(&dashed).map(|i| i.name).or_else(|| DESCRIPTORS.iter().find(|d| **d == dashed).copied());
    js(vm).style_names.insert(a, p);
    p
}

/// Whether a block has no such property, as those of `@position-try`.
fn lacks(vm: &mut Vm, s: &Style, name: &str) -> bool {
    matches!(s.0, Of::Rule(..)) && block(vm, s).is_some_and(|b| b.of == BlockOf::PositionTry) && !rustium_css::tries::allows(name)
}

pub(super) fn get_own(vm: &mut Vm, o: ObjId, class: u32, key: PropKey) -> Res<Option<Prop>> {
    if class != c::CSS_STYLE_DECLARATION {
        return geometry::get_own(vm, o, class, key);
    }
    let s: Rc<Style> = host_data(vm, Value::Obj(o))?;
    if let PropKey::Index(i) = key {
        let name = match block(vm, &s) {
            Some(b) => b.decls.get(i as usize).map(|d| d.name.clone()),
            None => computed_name(vm, &s, i as usize),
        };
        return Ok(name.map(|n| Prop { value: vm.new_str(n), attrs: E | C }));
    }
    let Some(name) = property_of(vm, key).filter(|n| !lacks(vm, &s, n)) else { return Ok(None) };
    let v = value(vm, &s, name);
    Ok(Some(Prop { value: vm.new_str(v), attrs: WEC }))
}

pub(super) fn set(vm: &mut Vm, o: ObjId, class: u32, key: PropKey, v: Value) -> Res<Option<bool>> {
    if class != c::CSS_STYLE_DECLARATION {
        return Ok(None);
    }
    if let PropKey::Index(_) = key {
        return Ok(Some(true));
    }
    let Some(name) = property_of(vm, key) else { return Ok(None) };
    let s: Rc<Style> = host_data(vm, Value::Obj(o))?;
    if lacks(vm, &s, name) {
        return Ok(None);
    }
    let v = if matches!(v, Value::Null) { String::new() } else { vm.to_text(v)? };
    change(vm, &s, name, &v, false)?;
    Ok(Some(true))
}

pub(super) fn own_keys(vm: &mut Vm, o: ObjId, class: u32) -> Res<Vec<PropKey>> {
    if class != c::CSS_STYLE_DECLARATION {
        return geometry::own_keys(vm, o, class);
    }
    let s: Rc<Style> = host_data(vm, Value::Obj(o))?;
    let count = block(vm, &s).map(|b| b.decls.len());
    let count = count.unwrap_or_else(|| cssom::computed_names().len() + custom_names(vm, &s).len());
    let mut keys: Vec<PropKey> = (0..count as u32).map(PropKey::Index).collect();
    for name in cssom::names() {
        let mut camel = String::new();
        let mut up = false;
        for ch in name.trim_start_matches('-').chars() {
            if ch == '-' {
                up = true;
            } else {
                camel.push(if up { ch.to_ascii_uppercase() } else { ch });
                up = false;
            }
        }
        keys.push(vm.heap.key(&camel));
    }
    Ok(keys)
}

fn change(vm: &mut Vm, s: &Style, name: &str, v: &str, important: bool) -> Res<()> {
    let Some(b) = block(vm, s).filter(|_| !matches!(s.0, Of::Nothing)) else { return Err(read_only(vm, name)) };
    let mut b = (*b).clone();
    let changed = if v.trim().is_empty() { b.remove(name) } else { b.set(name, v, important) };
    if changed {
        store(vm, s, b)?;
    }
    Ok(())
}

fn value(vm: &mut Vm, s: &Style, name: &str) -> String {
    match &s.0 {
        Of::Computed(n, p) => computed(super::frames::fitted(vm), *n, *p, name),
        _ => block(vm, s).map_or(String::new(), |b| b.get(name)),
    }
}

/// The custom properties of a computed style that have a value.
fn custom_names(vm: &mut Vm, s: &Style) -> Rc<Vec<Rc<str>>> {
    // Scripts go through them one by one.
    type Last = (Rc<rustium_css::Vars>, Rc<Vec<Rc<str>>>);
    thread_local!(static LAST: std::cell::RefCell<Option<Last>> = const { std::cell::RefCell::new(None) });
    let Of::Computed(n, p) = &s.0 else { return Rc::default() };
    let Some(s) = style_of(super::frames::fitted(vm), *n, *p) else { return Rc::default() };
    LAST.with_borrow_mut(|last| match last {
        Some((of, names)) if Rc::ptr_eq(of, &s.text.vars) => names.clone(),
        _ => {
            let names = Rc::new(s.text.vars.names());
            *last = Some((s.text.vars.clone(), names.clone()));
            names
        }
    })
}
fn computed_name(vm: &mut Vm, s: &Style, i: usize) -> Option<String> {
    let usual = cssom::computed_names();
    match usual.get(i) {
        Some(n) => Some(n.to_string()),
        None => custom_names(vm, s).get(i - usual.len()).map(|n| n.to_string()),
    }
}

/// Properties that boxes can give each other values for.
fn is_about_place(name: &str) -> bool {
    ["margin", "inset", "min-", "max-", "position-a"].iter().any(|p| name.starts_with(p))
        || matches!(name, "width" | "height" | "top" | "right" | "bottom" | "left" | "inline-size" | "block-size" | "align-self" | "justify-self" | "place-self")
}

/// Properties whose resolved values come from layout.
fn needs_layout(name: &str) -> bool {
    let n = name.trim_start_matches("-webkit-");
    ["margin", "padding", "inset", "transform", "perspective-origin"].iter().any(|p| n.starts_with(p))
        || matches!(
            n,
            "width" | "height" | "top" | "right" | "bottom" | "left" | "inline-size" | "block-size" | "logical-width"
                | "logical-height" | "grid-template-columns" | "grid-template-rows" | "grid-template" | "grid"
        )
}

/// The computed style of an element, even inside of hidden ones.
pub(crate) fn style_of(core: &mut Core, n: NodeId, pseudo: Option<PseudoElement>) -> Option<Rc<ComputedStyle>> {
    if !core.in_page(n) || core.doc.element(n).is_none() {
        return None;
    }
    core.settle_styles();
    let course = core.styles.computed(n).map(|s| s.text.course()).unwrap_or_default();
    let pseudo = pseudo.map(|p| p.on_side(course));
    if pseudo == Some(PseudoElement::ScrollMarker) && !crate::carousel::is_shown(core, n) {
        return None;
    }
    if let Some(p) = pseudo.filter(|p| p.is_highlight()) {
        return core.highlight_style(n, p).map(Rc::new);
    }
    let known = match pseudo {
        Some(p) => core.styles.pseudo(n, p),
        None => core.styles.computed(n),
    };
    let known = known.filter(|s| pseudo.is_some() || s.display != Display::None || core.doc.element(n).is_some());
    if let Some(s) = known {
        return Some(s.plain.as_ref().unwrap_or(s).clone());
    }
    let above = if pseudo.is_some() { Some(n) } else { core.doc.flat_parent(n).filter(|&p| core.doc.element(p).is_some()) };
    let parent = above.and_then(|p| style_of(core, p, None)).unwrap_or_default();
    let root = core.doc.document_element().and_then(|r| core.styles.get(r)).map_or(16.0, |s| s.text.font_size);
    let env = core.env.clone();
    let mut fonts = env.fonts.borrow_mut();
    let units = rustium_layout::PageUnits::new(&mut fonts);
    let cx = core.match_context();
    let s = core.stylist.as_ref()?.style_element(&core.doc, n, pseudo, &parent, root, &cx, &units, None);
    // Whoever asks again after a font has come wants to know better.
    core.font_units_told.set(core.font_units_told.get() | units.used.get());
    Some(Rc::new(s))
}

/// Sizes of an element's box as computed styles show them.
fn used(core: &Core, n: NodeId, s: &ComputedStyle) -> Option<Used> {
    let (f, x, y) = core.fragment_of(n)?;
    let (f, x, y) = (f, x, y);
    let parent = core.doc.flat_parent(n).and_then(|p| core.fragment_of(p));
    // The content box of the parent, or the viewport.
    let (left, right) = match parent {
        Some((p, px, _)) => {
            (px + p.style.border(3) + p.padding[3] + p.bars[3], px + p.w - p.style.border(1) - p.padding[1] - p.bars[1])
        }
        None => (0.0, core.port().0),
    };
    let basis = right - left;
    let edge = |a: usize, b: usize| s.border(a) + s.border(b) + f.padding[a] + f.padding[b];
    let inline = s.display.is_inline_box() || s.display == Display::RubyText;
    let size = (!inline || s.is_out_of_flow() || s.is_floating() || is_replaced(core, n)).then(|| {
        if s.border_box {
            (f.w, f.h)
        } else {
            ((f.w - edge(1, 3) - f.bars[1] - f.bars[3]).max(0.0), (f.h - edge(0, 2) - f.bars[0] - f.bars[2]).max(0.0))
        }
    });
    let margin = std::array::from_fn(|i| match &s.margin[i] {
        // Grid areas are what the percentages of items are about.
        Size::Lp(l) => if l.has_pct() && size.is_some() { f.margin[i] } else { l.resolve(basis) },
        _ if s.is_out_of_flow() || s.item => f.margin[i],
        _ => match i {
            1 => (right - x - f.w).max(0.0),
            3 => (x - left).max(0.0),
            _ => 0.0,
        },
    });
    let inset = (s.position != Position::Static).then(|| {
        let find = |p: NodeId| core.fragment_of(p);
        let up = |&p: &NodeId| core.doc.flat_parent(p);
        // Left, top, right and bottom of what is inside of a box's border, and
        // of its padding too.
        let inside = |p: NodeId, content: bool| {
            let (h, hx, hy) = find(p)?;
            let side = |i: usize| h.style.border(i) + if content { h.padding[i] } else { 0.0 };
            Some([hx + side(3) + h.bars[3], hy + side(0) + h.bars[0], hx + h.w - side(1) - h.bars[1], hy + h.h - side(2) - h.bars[2]])
        };
        let above = |test: &dyn Fn(&ComputedStyle) -> bool| std::iter::successors(core.doc.flat_parent(n), up).find(|&p| core.styles.get(p).is_some_and(|s| test(s)));
        let port = [0.0, 0.0, core.port().0, core.port().1];
        let own = |i: usize, area: &[f32; 4], percent: bool| match &s.inset[i] {
            Size::Lp(l) if percent || !l.has_pct() => Some(l.resolve(if i % 2 == 0 { area[3] - area[1] } else { area[2] - area[0] })),
            _ => None,
        };
        match s.position {
            Position::Relative => {
                let block = above(&|s| !matches!(s.display, Display::Inline | Display::Ruby | Display::Contents));
                let area = block.and_then(|b| inside(b, true)).unwrap_or(port);
                let definite = block.and_then(|b| core.styles.get(b)).is_none_or(|b| b.height != Size::Auto || b.is_out_of_flow());
                std::array::from_fn(|i| {
                    let side = |i| own(i, &area, definite || i % 2 == 1);
                    Some(side(i).or_else(|| side((i + 2) % 4).map(|v| -v)).unwrap_or(0.0))
                })
            }
            Position::Sticky => {
                let area = above(&|s| s.is_scroll_container()).and_then(|b| inside(b, true)).unwrap_or(port);
                std::array::from_fn(|i| own(i, &area, true))
            }
            _ => {
                let fixed = s.position == Position::Fixed;
                let area = above(&|s| s.holds_fixed() || !fixed && s.position != Position::Static).and_then(|h| inside(h, false)).unwrap_or(port);
                let area = f.area.as_ref().map_or(area, |a| [area[0] + a[3], area[1] + a[0], area[2] - a[1], area[3] - a[2]]);
                let laid = [y - area[1] - margin[0], area[2] - x - f.w - margin[1], area[3] - y - f.h - margin[2], x - area[0] - margin[3]];
                std::array::from_fn(|i| own(i, &area, true).or(Some(laid[i])))
            }
        }
    });
    Some(Used { size, margin, padding: f.padding, inset })
}

/// The transform or the size of a part of a drawing, which may come from its attributes.
fn drawn_value(core: &mut Core, n: NodeId, s: &ComputedStyle, name: &str) -> Option<String> {
    let e = core.doc.element(n).filter(|e| e.ns == rustium_dom::Namespace::Svg && e.name != "svg")?;
    if name == "transform" {
        let from = match &*e.name {
            "pattern" => "patternTransform",
            "linearGradient" | "radialGradient" => "gradientTransform",
            _ => "transform",
        };
        let m = e.seen(from).filter(|_| s.transform.is_empty()).and_then(rustium_paint::svg_transform)?;
        return Some(format!("matrix({})", m.map(rustium_css::cssom::num).join(", ")));
    }
    let is_gone = |p: NodeId| core.doc.element(p).is_some() && core.styles.get(p).is_none_or(|s| matches!(s.display, Display::None | Display::Contents));
    let hidden = super::html::is_never_drawn(&core.doc, n) || std::iter::successors(Some(n), |&p| core.doc.flat_parent(p)).any(is_gone);
    if hidden || !matches!(&*e.name, "rect" | "image" | "foreignObject") {
        return None;
    }
    let size = if name == "width" { &s.width } else { &s.height };
    let v = match size {
        Size::Lp(l) if l.has_pct() => {
            let basis = core.unit(n, name, "%") * 100.0;
            l.resolve(basis as f32)
        }
        Size::Lp(l) => l.resolve(0.0),
        Size::Auto if e.name == "image" => {
            let b = core.drawing_box(n)?;
            if name == "width" { b.w() } else { b.h() }
        }
        _ => 0.0,
    };
    Some(format!("{}px", rustium_css::cssom::num(v.max(0.0))))
}

fn is_replaced(core: &Core, n: NodeId) -> bool {
    core.doc.element(n).is_some_and(|e| {
        matches!(e.name.as_str(), "img" | "svg" | "canvas" | "video" | "iframe" | "embed" | "object" | "input" | "select" | "textarea" | "button")
    })
}

pub(crate) fn computed(core: &mut Core, n: NodeId, pseudo: Option<PseudoElement>, name: &str) -> String {
    let Some(s) = style_of(core, n, pseudo) else { return String::new() };
    if name == "view-transition-name" && s.raw(name).is_some_and(|v| matches!(&v[..], [t] if t.is_ident(rustium_css::effects::ROOT_NAME))) {
        return "root".into();
    }
    if name == "view-transition-name" && s.raw(name).is_some_and(|v| matches!(&v[..], [t] if t.is_ident("match-element"))) {
        return "match-element".into();
    }
    // The attribute of a path is as good as the property.
    if name == "d" && pseudo.is_none() && s.raw("d").is_none() {
        let e = core.doc.element(n).filter(|e| e.name == "path" && e.ns == rustium_dom::Namespace::Svg);
        let d = e.and_then(|e| e.seen("d")).map(|d| rustium_css::path::parse(d)).filter(|d| !d.is_empty());
        return d.map_or("none".into(), |d| format!("path(\"{}\")", rustium_css::path::text(&d)));
    }
    if pseudo.is_none() && matches!(name, "transform" | "width" | "height") {
        if let Some(v) = drawn_value(core, n, &s, name) {
            return v;
        }
    }
    // What other boxes give a box its place by shows in its style.
    let anchored = is_about_place(name) && rustium_layout::is_anchored(&s);
    if anchored {
        core.update();
    }
    let placed = core.placed.iter().find(|p| anchored && p.of == (n, pseudo)).cloned();
    let s = placed.as_ref().map_or(s, |p| p.style.clone());
    if let Some(p) = placed.as_ref().filter(|_| pseudo.is_some()) {
        let bp = |i: usize| s.border(i) + p.padding[i];
        let (w, h) = if s.border_box { p.size } else { ((p.size.0 - bp(1) - bp(3)).max(0.0), (p.size.1 - bp(0) - bp(2)).max(0.0)) };
        let used = Used { size: Some((w, h)), margin: p.margin, padding: p.padding, inset: Some(p.inset) };
        return cssom::computed(&s, name, Some(&used), &String::new);
    }
    if let Some(p) = pseudo.filter(|p| matches!(p, PseudoElement::Marker | PseudoElement::Before | PseudoElement::After)) {
        if name == "display" && p == PseudoElement::Marker && !s.text.list_style_inside {
            return "inline-block".into();
        }
        if needs_layout(name) {
            core.update_for(n);
            let k = core.zoom_of(n);
            // Boxes within lines take what their style says.
            let inline = |f: &rustium_layout::Fragment| f.style.display.is_inline_box() && !f.style.is_out_of_flow() && !f.style.is_floating() && p != PseudoElement::Marker;
            let found = box_of(core, n, p).filter(|f| !inline(f)).map(|f| {
                let bp = |i: usize| f.style.border(i) + f.padding[i];
                let size = if f.style.border_box { (f.w, f.h) } else { ((f.w - bp(1) - bp(3)).max(0.0), (f.h - bp(0) - bp(2)).max(0.0)) };
                Used { size: Some((size.0 / k, size.1 / k)), margin: f.margin.map(|v| v / k), padding: f.padding.map(|v| v / k), inset: None }
            });
            return cssom::computed(&s, name, found.as_ref(), &String::new);
        }
    }
    let layout = needs_layout(name) && pseudo.is_none();
    if layout {
        core.update_for(n);
    }
    // What pages see is without the zoom.
    let k = if layout { core.zoom_of(n) } else { 1.0 };
    let mut sizes = layout
        .then(|| {
            if k == 1.0 {
                return used(core, n, &s);
            }
            let u = used(core, n, &s.zoomed(k))?;
            Some(Used {
                size: u.size.map(|(w, h)| (w / k, h / k)),
                margin: u.margin.map(|v| v / k),
                padding: u.padding.map(|v| v / k),
                inset: u.inset.map(|i| i.map(|v| v.map(|v| v / k))),
            })
        })
        .flatten();
    if let (Some(p), Some(i)) = (&placed, sizes.as_mut().and_then(|u| u.inset.as_mut())) {
        *i = std::array::from_fn(|k| p.inset[k].or(i[k]));
    }
    let rect = if layout { core.element_rect(n) } else { None };
    let matrix = || {
        let zero = (rustium_css::Lp::ZERO, rustium_css::Lp::ZERO);
        let only = ComputedStyle { transform: s.transform.clone(), transform_origin: zero, ..Default::default() };
        let r = rect.map_or(rustium_paint::Rect::new(0.0, 0.0, 0.0, 0.0), |r| rustium_paint::Rect::new(0.0, 0.0, r.w() / k, r.h() / k));
        rustium_paint::transform_space(&only, r).text()
    };
    if layout && matches!(name, "grid-template-columns" | "grid-template-rows") {
        if let Some(t) = track_sizes(core, n, name == "grid-template-columns") {
            return t;
        }
    }
    if matches!(name, "min-width" | "min-height" | "min-inline-size" | "min-block-size") && pseudo.is_none() {
        // The automatic minimum size means something for flex and grid items.
        let size = if matches!(name, "min-width" | "min-inline-size") { &s.min_width } else { &s.min_height };
        let above = std::iter::successors(core.doc.flat_parent(n), |&p| core.doc.flat_parent(p));
        let above = above.filter_map(|p| core.styles.get(p)).find(|p| p.display != Display::Contents);
        let item = above.is_some_and(|p| matches!(p.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid));
        if *size == Size::Auto && item {
            return "auto".into();
        }
    }
    let v = cssom::computed(&s, name, sizes.as_ref(), &matrix);
    if v.contains("url(\"") && !name.starts_with("--") { with_whole_urls(core, &v) } else { v }
}

/// The box of a pseudo-element.
fn box_of(core: &Core, n: NodeId, p: PseudoElement) -> Option<&rustium_layout::Fragment> {
    let from = match core.fragment_of(n) {
        Some((f, ..)) => f,
        None => core.layout.as_ref()?,
    };
    let mut stack = vec![from];
    while let Some(f) = stack.pop() {
        if f.of == Some((n, p)) {
            return Some(f);
        }
        stack.extend(f.children.iter());
    }
    None
}

/// Makes the addresses in a computed value absolute; those of the document's own parts stay.
fn with_whole_urls(core: &Core, v: &str) -> String {
    let mut out = String::new();
    let mut rest = v;
    while let Some(i) = rest.find("url(\"") {
        let (before, from) = rest.split_at(i + 5);
        out += before;
        let Some(end) = from.find('"') else {
            rest = from;
            break;
        };
        let u = &from[..end];
        match core.resolve(u).ok().filter(|_| !u.is_empty() && !u.starts_with('#') && !u.contains('\\')) {
            Some(u) => out += &u.to_string(),
            None => out += u,
        }
        rest = &from[end..];
    }
    out + rest
}

/// The tracks of a grid as laid out.
fn track_sizes(core: &Core, n: NodeId, columns: bool) -> Option<String> {
    let (f, ..) = core.fragment_of(n)?;
    let mut t = f.tracks.as_ref()?[!columns as usize].clone();
    t.sizes.iter_mut().for_each(|v| *v /= f.style.zoom);
    Some(t.text())
}

/// `getComputedStyle()`.
pub(super) fn get_computed_style(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    // The object is one of the window that was asked, whatever the element is in.
    let realm = vm.realm;
    let of = computed_of(vm, args)?;
    Ok(frames::within(vm, realm, |vm| Value::Obj(new_exotic(vm, c::CSS_STYLE_DECLARATION, 0, Some(Rc::new(Style(of)))))))
}

fn computed_of(vm: &mut Vm, args: &[Value]) -> Res<Of> {
    let n = match as_node(vm, arg(args, 0)) {
        Some(n) if core(vm).doc.element(n).is_some() => n,
        _ => {
            return Err(vm.type_error(
                "Failed to execute 'getComputedStyle' on 'Window': parameter 1 is not of type 'Element'.",
            ))
        }
    };
    if let Some(r) = frames::realm_of_node(vm, n).filter(|&r| r != vm.realm) {
        let args = args.to_vec();
        return frames::within(vm, r, |vm| computed_of(vm, &args));
    }
    let pseudo = nullable_text(vm, args, 1)?.unwrap_or_default();
    if pseudo.trim().eq_ignore_ascii_case("::picker(select)") && core(vm).doc.is_html(n, "select") {
        let core = core(vm);
        core.settle_styles();
        core.fit_picker(n, true);
        return Ok(core.doc.picker(n).map_or(Of::Nothing, |p| Of::Computed(p, None)));
    }
    if pseudo.trim().to_ascii_lowercase().strip_prefix("::picker(").is_some_and(|r| r != "select)") {
        return Ok(Of::Nothing);
    }
    if let Some((kind, name)) = super::motion::transition_part(&pseudo) {
        let core = core(vm);
        core.settle_styles();
        let of = core.at_scope(n, |core| core.transition_node(kind, name.as_deref(), true)).flatten();
        return Ok(of.map_or(Of::Nothing, |p| Of::Computed(p, None)));
    }
    // Without a colon it means the element, but for the oldest ones.
    let old = ["before", "after", "first-line", "first-letter"].iter().any(|p| pseudo.eq_ignore_ascii_case(p));
    let pseudo = if old { format!(":{pseudo}") } else { pseudo };
    let pseudo = if pseudo.starts_with(':') { Some(rustium_css::selector::pseudo_element(&rustium_css::tokenizer::tokenize(&pseudo))) } else { None };
    if let Some(None) = pseudo {
        return Ok(Of::Nothing);
    }
    // Those that no page can see look like what they are in.
    Ok(Of::Computed(n, pseudo.flatten().flatten()))
}

fn data(vm: &mut Vm, this: Value) -> Res<Rc<Style>> {
    host_data(vm, this)
}
fn property_name(vm: &mut Vm, args: &[Value]) -> Res<String> {
    let name = text(vm, args, 0)?;
    Ok(if name.starts_with("--") { name } else { name.to_ascii_lowercase() })
}

/// Reads a boolean about CSS, for the self-hosted part.
fn supports(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let name = text(vm, args, 0)?;
    let tokens = if args.len() > 1 { rustium_css::tokenizer::tokenize(&text(vm, args, 1)?) } else { Vec::new() };
    let value = rustium_css::parser::trim(&tokens);
    if args.len() > 1 {
        let name = if name.starts_with("--") { name } else { name.to_ascii_lowercase() };
        return Ok(Value::Bool(cssom::accepts(&name, value) && !value.is_empty()));
    }
    let condition = rustium_css::tokenizer::tokenize(&name);
    let bare = rustium_css::tokenizer::tokenize(&format!("({name})"));
    Ok(Value::Bool(rustium_css::media::supports(&condition) || rustium_css::media::supports(&bare)))
}

fn slot_arg(vm: &mut Vm, args: &[Value]) -> Res<usize> {
    let i = vm.to_uint32(arg(args, 0))? as usize;
    if i >= core(vm).slots.len() {
        return Err(vm.type_error("no such style sheet"));
    }
    Ok(i)
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        M::Fn("getComputedStyle", 1, get_computed_style),
        M::Fn("supports", 1, supports),
        M::Fn("isShorthand", 1, |vm, _, args| Ok(Value::Bool(cssom::is_shorthand(&text(vm, args, 0)?)))),
        // A computed value, where `getComputedStyle` may show the used one.
        M::Fn("computedValue", 2, |vm, _, args| {
            let Some(n) = as_node(vm, arg(args, 0)) else { return Ok(Value::Null) };
            let name = text(vm, args, 1)?;
            let core = core(vm);
            let Some(s) = style_of(core, n, None) else { return string(vm, "") };
            if is_about_place(&name) && rustium_layout::is_anchored(&s) && s.is_out_of_flow() {
                let v = computed(core, n, None, &name);
                return string(vm, v);
            }
            let v = cssom::typed(&s, &name).unwrap_or_else(|| {
                let mixed = s.transform.iter().any(|t| matches!(t, rustium_css::style::Transform::Mix(..) | rustium_css::style::Transform::Sum(..)));
                let of = || if mixed { rustium_paint::transform_list(&s.transform, 0.0, 0.0).text() } else { cssom::transform_text(&s.transform) };
                cssom::computed(&s, &name, None, &of)
            });
            string(vm, v)
        }),
        // The transform of an element, or null if only a matrix can say it.
        M::Fn("shortTransform", 1, |vm, _, args| {
            let Some(n) = as_node(vm, arg(args, 0)) else { return Ok(Value::Null) };
            match style_of(core(vm), n, None).and_then(|s| cssom::transform_short(&s.transform)) {
                Some(t) => string(vm, t),
                None => Ok(Value::Null),
            }
        }),
        // The kind and the parts of the value of a registered property.
        M::Fn("customItems", 2, |vm, _, args| {
            let Some(n) = as_node(vm, arg(args, 0)) else { return Ok(Value::Null) };
            let name = text(vm, args, 1)?;
            let Some(s) = style_of(core(vm), n, None) else { return Ok(Value::Null) };
            let Some((kind, items)) = s.text.vars.get(&name).and_then(|v| s.text.registry.items(&name, v)) else { return Ok(Value::Null) };
            let mut out = vec![string(vm, kind)?];
            for i in items {
                out.push(string(vm, i)?);
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        M::Fn("cssEscape", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            string(vm, cssom::escape(&s))
        }),
        M::Fn("newStyle", 2, |vm, _, args| {
            let b = Block::parse_for(&text(vm, args, 0)?, match arg(args, 2) {
                Value::Num(1.0) => BlockOf::Page,
                Value::Num(2.0) => BlockOf::PositionTry,
                Value::Num(3.0) => BlockOf::FontFace,
                Value::Num(4.0) => BlockOf::Palette,
                Value::Num(5.0) => BlockOf::Function,
                Value::Num(6.0) => BlockOf::Keyframe,
                _ => BlockOf::Style,
            });
            let s = Style(Of::Rule(RefCell::new(Rc::new(b)), arg(args, 1)));
            Ok(Value::Obj(new_exotic(vm, c::CSS_STYLE_DECLARATION, 0, Some(Rc::new(s)))))
        }),
        // The name, result and parameters of an `@function` rule.
        M::Fn("propertyRule", 2, |vm, _, args| {
            let (name, body) = (text(vm, args, 0)?, text(vm, args, 1)?);
            let Some(p) = rustium_css::register::rule_of(&name, &body) else { return Ok(Value::Null) };
            let initial = match &p.initial {
                Some(v) => string(vm, cssom::custom_value(v))?,
                None => Value::Null,
            };
            let l = vec![string(vm, &*p.name)?, string(vm, &*p.syntax)?, Value::Bool(p.inherits()), initial];
            Ok(Value::Obj(vm.new_array(l)))
        }),
        M::Fn("canRegister", 2, |vm, _, args| {
            let kind = text(vm, args, 0)?;
            let initial = if matches!(arg(args, 1), Value::Undefined) { None } else { Some(text(vm, args, 1)?) };
            match rustium_css::register::can_register(&kind, initial.as_deref()) {
                Ok(()) => Ok(Value::Null),
                Err(e) => string(vm, e),
            }
        }),
        M::Fn("functionRule", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            let Some((name, parameters, returns)) = rustium_css::functions::prelude(&t) else { return Ok(Value::Null) };
            let mut out = vec![string(vm, &*name)?, string(vm, &*returns)?];
            for p in parameters {
                out.push(string(vm, &*p.name)?);
                out.push(string(vm, &*p.kind)?);
                out.push(match p.default {
                    Some(d) => string(vm, cssom::token_text(&d))?,
                    None => Value::Undefined,
                });
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        M::Fn("tryName", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            match rustium_css::tries::rule_name(&t) {
                Some(n) => string(vm, &*n),
                None => Ok(Value::Null),
            }
        }),
        // What an `@view-transition` rule says: the navigations, and types if
        // it has them.
        M::Fn("crossing", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            let c = rustium_css::crossing::Crossing::new(&rustium_css::parser::declaration_list(&t), &[], &None);
            let n = vm.new_str(c.navigation.map_or("", |n| if n { "auto" } else { "none" }));
            vm.keep(n);
            let types = match c.types {
                Some(l) => super::window::strings(vm, l.iter().map(|s| s.to_string()).collect()),
                None => Value::Null,
            };
            Ok(Value::Obj(vm.new_array(vec![n, types])))
        }),
        // The canonical text of declarations.
        M::Fn("styleText", 1, |vm, _, args| {
            let b = Block::parse(&text(vm, args, 0)?);
            string(vm, b.to_string())
        }),
        M::Fn("matchMedia", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            let vp = super::frames::fitted(vm).viewport;
            Ok(Value::Bool(rustium_css::media::matches(&t, &vp)))
        }),
        // The state and the text of every `@font-face` rule in use.
        M::Fn("fontFaces", 0, |vm, _, _| {
            let core = core(vm);
            core.restyle();
            let list = core.web_fonts.list(&core.env.fonts.borrow());
            let mut out = Vec::new();
            for (state, t) in list {
                out.push(Value::Num(state as f64));
                out.push(string(vm, &*t)?);
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        M::Fn("hasLocalFont", 1, |vm, _, args| {
            let name = text(vm, args, 0)?;
            Ok(Value::Bool(core(vm).env.fonts.borrow().has_local(&name)))
        }),
        M::Fn("isFont", 1, |vm, _, args| {
            let bytes = vm.view_bytes(arg(args, 0)).unwrap_or_default();
            Ok(Value::Bool(rustium_layout::woff::unpack(&bytes).is_some()))
        }),
        M::Fn("giveFace", 3, |vm, _, args| {
            let (i, source) = (number(vm, args, 0)? as usize, number(vm, args, 1)? as usize);
            let bytes = vm.view_bytes(arg(args, 2)).unwrap_or_default();
            let core = core(vm);
            core.web_fonts.give(i, source, bytes);
            core.web_fonts.install(&mut core.env.fonts.borrow_mut());
            core.refonted = true;
            core.mark(Dirty::Layout);
            Ok(Value::Undefined)
        }),
        M::Fn("loadFace", 1, |vm, _, args| {
            let i = number(vm, args, 0)? as usize;
            let core = core(vm);
            core.web_fonts.want(i);
            core.collect_fonts(false);
            core.mark(Dirty::Layout);
            Ok(Value::Undefined)
        }),
        // The canonical text of a descriptor of `@font-face`, or nothing.
        M::Fn("faceDescriptor", 2, |vm, _, args| {
            let name = text(vm, args, 0)?;
            let t = rustium_css::fonts::descriptor_tokens(&name, &text(vm, args, 1)?);
            nullable_string(vm, rustium_css::fonts::face_descriptor(&name, &t).map(|d| d.1))
        }),
        // Whether each source of a face is an installed font, its address or name, and its hash.
        M::Fn("fontSources", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            let mut out = Vec::new();
            for s in rustium_css::fonts::sources(&t) {
                let (local, name) = match s {
                    rustium_css::fonts::FontSource::Local(n) => (true, n),
                    rustium_css::fonts::FontSource::Url(u) => (false, u),
                    rustium_css::fonts::FontSource::Checked(u, c) => {
                        out.extend([Value::Bool(false), string(vm, &*u)?, string(vm, &*c)?]);
                        continue;
                    }
                };
                out.extend([Value::Bool(local), string(vm, &*name)?, string(vm, "")?]);
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        // The name of `@font-palette-values`.
        M::Fn("paletteName", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            nullable_string(vm, rustium_css::fonts::palette_name(&t).map(|n| n.to_string()))
        }),
        // The families of `@font-feature-values`.
        M::Fn("featureFamilies", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            nullable_string(vm, rustium_css::fonts::feature_families(&t))
        }),
        M::Fn("featureName", 1, |vm, _, args| {
            let t = rustium_css::fonts::feature_name(&text(vm, args, 0)?);
            string(vm, t)
        }),
        // `font-display`, then a kind, a name and numbers for every value.
        M::Fn("featureValues", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            let (display, values) = rustium_css::fonts::feature_values(&t);
            let mut out = vec![string(vm, display)?];
            for (kind, name, numbers) in values {
                out.push(Value::Num(kind as f64));
                out.push(string(vm, &*name)?);
                out.push(Value::Obj(vm.new_array(numbers.into_iter().map(|n| Value::Num(n as f64)).collect())));
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        M::Fn("facesFor", 3, |vm, _, args| {
            let (families, style, t) = (text(vm, args, 0)?, text(vm, args, 1)?, text(vm, args, 2)?);
            let core = core(vm);
            core.restyle();
            let s = rustium_css::fonts::styled(&style);
            let wish = rustium_layout::Wish { weight: s.font_weight, stretch: s.font_options.stretch, slant: s.slant() };
            let list = core.web_fonts.matching(&families, &wish, &t);
            Ok(Value::Obj(vm.new_array(list.into_iter().map(|i| Value::Num(i as f64)).collect())))
        }),
        M::Fn("containerConditions", 1, |vm, _, args| {
            let prelude = text(vm, args, 0)?;
            let Some(list) = rustium_css::container::describe(&prelude) else { return Ok(Value::Null) };
            let list: Result<Vec<Value>, _> = list.into_iter().flat_map(|(n, q)| [n, q]).map(|s| string(vm, s)).collect();
            let list = list?;
            Ok(Value::Obj(vm.new_array(list)))
        }),
        M::Fn("mediaText", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            string(vm, rustium_css::media::text(&t))
        }),
        // The text of a selector, nested in nothing (0), in `@scope` (1) or in
        // a style rule (2), below the given `@namespace` rules. Nothing if it
        // is invalid.
        M::Fn("selectorText", 3, |vm, _, args| {
            use rustium_css::selector::{self, Around};
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            let parent = match vm.to_uint32(arg(args, 1))? {
                0 => None,
                1 => Some(selector::scope_itself()),
                _ => selector::parse_list(&rustium_css::tokenizer::tokenize("x"), None).map(Into::into),
            };
            let spaces = text(vm, args, 2)?;
            let spaces = if spaces.is_empty() { Default::default() } else { rustium_css::Stylesheet::parse(&spaces).namespaces };
            let around = Around { parent: parent.as_ref(), namespaces: &spaces };
            nullable_string(vm, selector::text(rustium_css::parser::trim(&t), around).map(|t| t.0))
        }),
        // The name of `@keyframes`, or nothing if it is invalid.
        M::Fn("keyframesName", 1, |vm, _, args| {
            use rustium_css::tokenizer::Token;
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            let name = match rustium_css::parser::trim(&t) {
                [Token::String(s)] => Some(s.to_string()).filter(|s| !s.is_empty()),
                [Token::Ident(s)] if !cssom::is_reserved(s) => Some(s.to_string()),
                _ => None,
            };
            nullable_string(vm, name)
        }),
        // A name as an identifier, or as a string if it would mean something
        // else.
        M::Fn("nameText", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            string(vm, if cssom::is_reserved(&s) || s.is_empty() { cssom::quoted(&s) } else { cssom::escape(&s) })
        }),
        // The address of an `@import`, its layer, condition and media.
        M::Fn("importRule", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            let Some(i) = rustium_css::parser::import_prelude(rustium_css::parser::trim(&t)) else { return Ok(Value::Null) };
            let show = |t: &[rustium_css::tokenizer::Token]| cssom::serialize("", t);
            let l = vec![
                string(vm, i.url.to_string())?,
                nullable_string(vm, i.layer.map(|l| l.to_string()))?,
                nullable_string(vm, i.supports.map(show))?,
                string(vm, show(i.media))?,
            ];
            Ok(Value::Obj(vm.new_array(l)))
        }),
        M::Fn("keyframeSelector", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            nullable_string(vm, cssom::keyframe_selector(&t))
        }),
        M::Fn("pageSelector", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            nullable_string(vm, cssom::page_selector(&t))
        }),
        // The prefix and the address of an `@namespace` rule.
        M::Fn("namespaceRule", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            let Some((prefix, uri)) = rustium_css::selector::namespace_rule(&t) else { return Ok(Value::Null) };
            let l = vec![string(vm, prefix.map_or(String::new(), |p| p.to_string()))?, string(vm, uri.to_string())?];
            Ok(Value::Obj(vm.new_array(l)))
        }),
        // Why the value of a control is not acceptable, as bits.
        M::Fn("problems", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            Ok(Value::Num(crate::validity::problems(core(vm), n) as f64))
        }),
        M::Fn("isBarred", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            Ok(Value::Bool(crate::validity::is_barred(&core(vm).doc, n)))
        }),
        // The shadow root for what the browser itself puts into an element.
        M::Fn("inside", 1, |vm, _, args| {
            let host = node_arg(vm, args, 0)?;
            if let Some(s) = core(vm).doc.element(host).and_then(|e| e.shadow) {
                return Ok(wrap(vm, s));
            }
            let shadow = rustium_dom::Shadow {
                host,
                open: false,
                delegates_focus: false,
                manual_slots: false,
                clonable: false,
                serializable: false,
                declared: false,
                no_registry: false,
                reference: None,
            };
            let core = core(vm);
            let root = core.doc.attach_shadow(shadow);
            core.touch(|_, t, _| t.mark(host, true));
            Ok(wrap(vm, root))
        }),
        // Sets the flags in a mask.
        M::Fn("setFlags", 3, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let (mask, bits) = (vm.to_uint32(arg(args, 1))?, vm.to_uint32(arg(args, 2))?);
            core(vm).set_flags(n, mask, bits);
            Ok(Value::Undefined)
        }),
        // The name of the first file of an input and what is shown for them.
        M::Fn("setFiles", 2, |vm, _, args| {
            let (n, s) = (node_arg(vm, args, 0)?, text(vm, args, 1)?);
            crate::forms::set_value(&mut core(vm).doc, n, &s);
            core(vm).mark(crate::core::Dirty::Layout);
            Ok(Value::Undefined)
        }),
        M::Fn("hasFiles", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            Ok(Value::Bool(core(vm).doc.element(n).is_some_and(|e| !html::chosen_files(e).is_empty())))
        }),
        M::Fn("customStates", 2, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let mut l = Vec::new();
            for v in vm.array_like(arg(args, 1))? {
                l.push(vm.to_text(v)?);
            }
            let core = core(vm);
            if let Some(e) = core.doc.element_mut(n) {
                e.state.custom = (!l.is_empty()).then(|| l.into());
            }
            core.touch_feature(n, rustium_css::Feature::State);
            Ok(Value::Undefined)
        }),
        M::Fn("counterDescriptor", 2, |vm, _, args| {
            let name = text(vm, args, 0)?;
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 1)?);
            nullable_string(vm, rustium_css::counter_style::descriptor(&name, &t))
        }),
        M::Fn("counterName", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            nullable_string(vm, rustium_css::counter_style::rule_name(&t).map(|n| n.to_string()))
        }),
        M::Fn("quoted", 1, |vm, _, args| {
            let t = text(vm, args, 0)?;
            Ok(vm.new_str(cssom::quoted(&t)))
        }),
        M::Fn("escapeCss", 1, |vm, _, args| {
            let t = text(vm, args, 0)?;
            Ok(vm.new_str(cssom::escape(&t)))
        }),
        M::Fn("cssItems", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            Ok(Value::Num(t.iter().filter(|t| **t != rustium_css::tokenizer::Token::Whitespace).count() as f64))
        }),
        M::Fn("validScope", 1, |vm, _, args| {
            let t = rustium_css::tokenizer::tokenize(&text(vm, args, 0)?);
            Ok(Value::Bool(rustium_css::parser::scope(&t, rustium_css::selector::Around { parent: None, namespaces: &Default::default() }).is_some()))
        }),
        // Slots of style sheets, in cascade order.
        M::Fn("sheetsOf", 1, |vm, _, args| {
            let root = node_arg(vm, args, 0)?;
            let core_ = core(vm);
            if !core_.in_page(root) {
                let styles: Vec<NodeId> = core_.doc.descendants(root).filter(|&n| core_.doc.is_html(n, "style")).collect();
                styles.into_iter().for_each(|n| drop(core_.sheet_for(n)));
            }
            let all = core_.sheet_order(root);
            let adopted = core_.adopted.get(&root).cloned().unwrap_or_default();
            let list = all.into_iter().filter(|s| !adopted.contains(s) && core_.slots[*s].loaded);
            let list: Vec<Value> = list.map(|s| Value::Num(s as f64)).collect();
            Ok(Value::Obj(vm.new_array(list)))
        }),
        M::Fn("sheetOf", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let core = core(vm);
            Ok(match core.sheet_for(n).filter(|&s| core.slots[s].loaded) {
                Some(s) => Value::Num(s as f64),
                None => Value::Null,
            })
        }),
        M::Fn("newSheet", 1, |vm, _, args| {
            let media = text(vm, args, 0)?;
            let core = core(vm);
            let s = core.add_slot(&media, None, 0);
            core.slots[s].loaded = true;
            Ok(Value::Num(s as f64))
        }),
        M::Fn("adopt", 2, |vm, _, args| {
            let root = node_arg(vm, args, 0)?;
            let mut slots = Vec::new();
            for v in vm.array_like(arg(args, 1))? {
                slots.push(vm.to_uint32(v)? as usize);
            }
            let core = core(vm);
            slots.retain(|&s| s < core.slots.len());
            if core.adopted.get(&root).map_or(&[][..], |a| a) != slots {
                core.adopted.insert(root, slots);
                core.tree_changed(root);
            }
            Ok(Value::Undefined)
        }),
        // Text, address, media, owner and state of a sheet.
        M::Fn("sheetInfo", 1, |vm, _, args| {
            let i = slot_arg(vm, args)?;
            let s = &core(vm).slots[i];
            // The text is long, and few ask for it.
            let wanted = matches!(arg(args, 1), Value::Bool(true));
            let (source, href, media) = (if wanted { s.source.to_string() } else { String::new() }, s.href.clone(), s.media_text.clone());
            let (owner, disabled, imports, readable) = (s.owner, s.disabled, s.imports.clone(), s.clean);
            let title = s.title.clone();
            let imports = imports.into_iter().map(|i| Value::Num(i as f64)).collect();
            let v = vec![
                vm.new_str(source),
                nullable_string(vm, href)?,
                vm.new_str(media),
                wrap_opt(vm, owner),
                Value::Bool(disabled),
                Value::Obj(vm.new_array(imports)),
                Value::Bool(readable),
                nullable_string(vm, title)?,
            ];
            Ok(Value::Obj(vm.new_array(v)))
        }),
        M::Fn("setSheetText", 2, |vm, _, args| {
            let i = slot_arg(vm, args)?;
            let css = text(vm, args, 1)?;
            let base = core(vm).slots[i].base.clone();
            core(vm).fill_slot(i, &css, &base);
            Ok(Value::Undefined)
        }),
        // Has a sheet import another one, as the first few after those that it has before that.
        M::Fn("addImport", 3, |vm, _, args| {
            let i = slot_arg(vm, args)?;
            let at = vm.to_uint32(arg(args, 1))? as usize;
            let css = text(vm, args, 2)?;
            let child = core(vm).import(i, at, &css);
            Ok(child.map_or(Value::Undefined, |c| Value::Num(c as f64)))
        }),
        M::Fn("dropImport", 2, |vm, _, args| {
            let i = slot_arg(vm, args)?;
            let child = vm.to_uint32(arg(args, 1))? as usize;
            let core = core(vm);
            core.slots[i].imports.retain(|&c| c != child);
            core.sheet_changed(i);
            Ok(Value::Undefined)
        }),
        // Replaces some of the parts that make up a sheet with new ones.
        M::Fn("spliceSheet", 4, |vm, _, args| {
            let i = slot_arg(vm, args)?;
            let (at, count) = (vm.to_uint32(arg(args, 1))? as usize, vm.to_uint32(arg(args, 2))? as usize);
            let mut new = Vec::new();
            let mut spaces = rustium_css::selector::Namespaces::default();
            for p in &core(vm).slots[i].parts {
                if p.namespaces.default.is_none() && p.namespaces.prefixes.is_empty() {
                    continue;
                }
                if p.namespaces.default.is_some() {
                    spaces.default = p.namespaces.default.clone();
                }
                spaces.prefixes.extend(p.namespaces.prefixes.iter().filter(|p| !spaces.prefixes.contains(p)).cloned().collect::<Vec<_>>());
            }
            for v in vm.array_like(arg(args, 3))? {
                let css = vm.to_text(v)?;
                let base = core(vm).slots[i].base.clone();
                let resolve = |u: &str| base.join(u).map_or_else(|_| u.to_string(), |u| u.to_string());
                new.push(Rc::new(rustium_css::Stylesheet::parse_with(&css, &resolve, spaces.clone())));
            }
            let core = core(vm);
            let parts = &mut core.slots[i].parts;
            let at = at.min(parts.len());
            let end = (at + count).min(parts.len());
            parts.splice(at..end, new);
            core.sheet_changed(i);
            Ok(Value::Undefined)
        }),
        M::Fn("setSheetDisabled", 2, |vm, _, args| {
            let i = slot_arg(vm, args)?;
            let on = vm.truthy(arg(args, 1));
            let core = core(vm);
            core.slots[i].disabled = on;
            core.sheet_changed(i);
            Ok(Value::Undefined)
        }),
        M::Fn("setSheetMedia", 2, |vm, _, args| {
            let i = slot_arg(vm, args)?;
            let m = text(vm, args, 1)?;
            let core = core(vm);
            core.slots[i].media = rustium_css::tokenizer::tokenize(&m).into();
            core.slots[i].media_text = m;
            core.sheet_changed(i);
            Ok(Value::Undefined)
        }),
    ];
    define(vm, o, "", NATIVES, None);
}

pub(super) const DEFS: &[Def] = &[Def {
    class: c::CSS_STYLE_DECLARATION,
    ctor: None,
    members: &[
        M::GetSet(
            "cssText",
            |vm, this, _| {
                let s = data(vm, this)?;
                let t = block(vm, &s).map_or(String::new(), |b| b.to_string());
                string(vm, t)
            },
            |vm, this, args| {
                let s = data(vm, this)?;
                let t = text(vm, args, 0)?;
                if let Of::Computed(..) | Of::Nothing = s.0 {
                    return Err(read_only(vm, "cssText"));
                }
                let of = block(vm, &s).map(|b| b.of).unwrap_or_default();
                store(vm, &s, Block::parse_for(&t, of))?;
                Ok(Value::Undefined)
            },
        ),
        M::Get("length", |vm, this, _| {
            let s = data(vm, this)?;
            let n = match &s.0 {
                Of::Computed(n, _) if !core(vm).in_page(*n) => 0,
                _ => match block(vm, &s) {
                    Some(b) => b.decls.len(),
                    None => cssom::computed_names().len() + custom_names(vm, &s).len(),
                },
            };
            Ok(Value::Num(n as f64))
        }),
        M::Get("parentRule", |_, _, _| Ok(Value::Null)),
        M::Fn("item", 1, |vm, this, args| {
            let s = data(vm, this)?;
            let i = vm.to_uint32(arg(args, 0))? as usize;
            let name = match block(vm, &s) {
                Some(b) => b.decls.get(i).map(|d| d.name.clone()),
                None => computed_name(vm, &s, i),
            };
            string(vm, name.unwrap_or_default())
        }),
        M::Fn("getPropertyValue", 1, |vm, this, args| {
            let s = data(vm, this)?;
            let name = property_name(vm, args)?;
            let v = value(vm, &s, &name);
            string(vm, v)
        }),
        M::Fn("getPropertyPriority", 1, |vm, this, args| {
            let s = data(vm, this)?;
            let name = property_name(vm, args)?;
            let on = block(vm, &s).is_some_and(|b| b.important(&name));
            string(vm, if on { "important" } else { "" })
        }),
        M::Fn("setProperty", 2, |vm, this, args| {
            let s = data(vm, this)?;
            let name = property_name(vm, args)?;
            let v = text_or_empty(vm, args, 1)?;
            let priority = if args.len() > 2 { text_or_empty(vm, args, 2)? } else { String::new() };
            let important = priority.eq_ignore_ascii_case("important");
            if priority.is_empty() || important || priority == "undefined" {
                change(vm, &s, &name, &v, important)?;
            }
            Ok(Value::Undefined)
        }),
        M::Fn("removeProperty", 1, |vm, this, args| {
            let s = data(vm, this)?;
            let name = property_name(vm, args)?;
            if let Of::Computed(..) | Of::Nothing = s.0 {
                return Err(read_only(vm, &name));
            }
            let old = value(vm, &s, &name);
            change(vm, &s, &name, "", false)?;
            string(vm, old)
        }),
    ],
}];
