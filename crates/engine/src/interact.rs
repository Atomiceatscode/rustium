//! What pointer and keyboard do to a page.

use crate::policy::{Asker, Use};
use rustium_css::selector::PseudoElement;
use rustium_paint::Bar;
use crate::core::{Action, Core, Dirty, Task};
use crate::forms;
use crate::js::{self, checkpoint, classes as c, core, fire, fire_simple, is_listened, new_event, units, wrap, wrap_opt, Target};
use rustium_css::selector::{is_disabled, Simple};
use rustium_css::style::Cursor;
use rustium_css::Feature;
use rustium_dom::NodeId;
use rustium_js::heap::{ObjId, Value};
use rustium_js::vm::Vm;
use rustium_url::Url;
use std::time::{Duration, Instant};
use rustium_dom::quick::HashMap;

/// Keys that are held down.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

/// A key as `KeyboardEvent` describes it.
#[derive(Clone, Debug, Default)]
pub struct Key {
    pub key: String,
    pub code: String,
    /// What it types.
    pub text: Option<String>,
    pub repeat: bool,
}

/// The state of the mouse.
#[derive(Default)]
pub(crate) struct Pointer {
    x: f32,
    y: f32,
    /// The element it is over, and the one where the button went down.
    over: Option<NodeId>,
    down: Option<NodeId>,
    /// The element whose pseudo-element it is over, and which one that is.
    on: Option<(NodeId, &'static str)>,
    /// The button or marker that scrolls and is being pressed.
    part: Option<crate::carousel::Part>,
    buttons: u8,
    /// The last press and how many came close after each other.
    clicks: Option<(Instant, f32, f32, u32)>,
    /// What a field held when it got the focus or last told of a change.
    before: String,
    edited: bool,
    /// Text that a press started to select, by how much at a time.
    selecting: Option<((NodeId, u32), (NodeId, u32))>,
    /// The place in a field where a press put the caret.
    from: Option<u32>,
    /// Where a press opened a picker.
    pub(crate) opened: Option<(f32, f32)>,
}

impl Core {
    // ---- interaction --------------------------------------------------

    pub fn max_scroll(&self) -> (f32, f32) {
        let range = self.scroll_range();
        (range.x1, range.y1)
    }

    pub(crate) fn clamp_scroll(&mut self) {
        let (x, y) = self.scroll.page;
        self.scroll_to(x, y);
    }

    pub fn scroll_to(&mut self, x: f32, y: f32) {
        let r = self.scroll_range();
        let new = (x.clamp(r.x0, r.x1), y.clamp(r.y0, r.y1));
        if new != self.scroll.page {
            self.stop_glide(None);
            self.scroll.page = new;
            self.scrolled(None);
        }
    }

    /// Scrolls what is under the pointer, or the page if that cannot move.
    pub fn scroll_by(&mut self, x: f32, y: f32, mut dx: f32, mut dy: f32) {
        js::vitals::scrolled(self);
        for (n, r) in self.hit(x, y).scrollers.into_iter().rev() {
            let s = self.scroll.elements.entry(n).or_default();
            let old = *s;
            let next = ((s.0 + dx).clamp(r.x0, r.x1), (s.1 + dy).clamp(r.y0, r.y1));
            if next != *s {
                *s = next;
                self.stop_glide(Some(n));
                self.let_loose(Some(n), old);
                self.scrolled(Some(n));
                return;
            }
            // What is left may go on to what is around it.
            let stays = |axis: &str| {
                let v = self.styles.get(n).filter(|s| s.scrolls(axis == "x")).and_then(|s| s.raw(&format!("overscroll-behavior-{axis}")));
                v.is_some_and(|t| t.iter().any(|t| t.is_ident("contain") || t.is_ident("none")))
            };
            if stays("x") {
                dx = 0.0;
            }
            if stays("y") {
                dy = 0.0;
            }
            if (dx, dy) == (0.0, 0.0) {
                return;
            }
        }
        let (sx, sy) = self.scroll.page;
        let still = |o| matches!(o, rustium_css::style::Overflow::Hidden | rustium_css::style::Overflow::Clip);
        self.scroll_to(if still(self.styles.overflow.0) { sx } else { sx + dx }, if still(self.styles.overflow.1) { sy } else { sy + dy });
        if self.scroll.page != (sx, sy) {
            self.let_loose(None, (sx, sy));
        }
    }

    /// Scrolls what has the focus, or the first thing around it that can go
    /// any further. Returns whether something has moved.
    fn scroll_by_key(&mut self, key: &str, shift: bool) -> bool {
        // By steps, by pages, or as far as it goes.
        let (dx, dy, unit) = match key {
            "ArrowDown" => (0.0, 1.0, 0),
            "ArrowUp" => (0.0, -1.0, 0),
            "ArrowRight" => (1.0, 0.0, 0),
            "ArrowLeft" => (-1.0, 0.0, 0),
            "PageDown" => (0.0, 1.0, 1),
            "PageUp" => (0.0, -1.0, 1),
            " " => (0.0, if shift { -1.0 } else { 1.0 }, 1),
            "Home" => (0.0, -1.0, 2),
            "End" => (0.0, 1.0, 2),
            _ => return false,
        };
        self.update();
        let far = |size: f32| [40.0, size * 0.875, f32::MAX][unit];
        let mut at = self.focused;
        while let Some(n) = at {
            at = self.doc.flat_parent(n);
            if js::geometry::is_viewport(self, n) || !self.styles.get(n).is_some_and(|s| s.is_scroll_container() && s.scrolls(dx != 0.0)) {
                continue;
            }
            let Some((f, ..)) = js::geometry::fragment(self, n) else { continue };
            let r = rustium_paint::scroll_range(f);
            let old = self.scroll.elements.get(&n).copied().unwrap_or_default();
            let new = ((old.0 + dx * far(f.w)).clamp(r.x0, r.x1), (old.1 + dy * far(f.h)).clamp(r.y0, r.y1));
            if new != old {
                self.stop_glide(Some(n));
                self.scroll.elements.insert(n, new);
                self.loosen(Some(n), old, unit < 2);
                self.scrolled(Some(n));
                return true;
            }
        }
        let still = |o| matches!(o, rustium_css::style::Overflow::Hidden | rustium_css::style::Overflow::Clip);
        if still(if dx != 0.0 { self.styles.overflow.0 } else { self.styles.overflow.1 }) {
            return false;
        }
        let (old, (w, h)) = (self.scroll.page, self.port());
        self.scroll_to(old.0 + dx * far(w), old.1 + dy * far(h));
        let moved = self.scroll.page != old;
        if moved {
            self.loosen(None, old, unit < 2);
        }
        moved
    }
    /// Someone has scrolled by hand, by some amount or to an end.
    fn loosen(&mut self, at: Option<NodeId>, from: (f32, f32), by: bool) {
        let ways = self.ways.get(&at).copied();
        self.let_loose(at, from);
        if !by {
            match ways {
                Some(w) => self.ways.insert(at, w),
                None => self.ways.remove(&at),
            };
        }
    }

    /// Whether the pointer is on a scroll bar, which it then holds.
    pub(crate) fn grab_bar(&mut self, x: f32, y: f32) -> bool {
        let page = self.page_scrollbars().into_iter().find(|b| b.track.contains(x, y));
        let page = page.map(|b| Bar { at: if b.vertical { y - b.track.y0 } else { x - b.track.x0 }, ..b });
        let Some(b) = page.or_else(|| self.hit(x, y).bar) else { return false };
        let pos = |c: &Core| {
            let p = b.node.map_or(c.scroll.page, |n| c.scroll.elements.get(&n).copied().unwrap_or_default());
            if b.vertical { p.1 } else { p.0 }
        };
        let (from, to, len) = if b.vertical {
            (b.thumb.y0 - b.track.y0, b.thumb.y1 - b.track.y0, b.track.h())
        } else {
            (b.thumb.x0 - b.track.x0, b.thumb.x1 - b.track.x0, b.track.w())
        };
        let wide = if b.vertical { b.track.w() } else { b.track.h() };
        let old = pos(self);
        if !(from..to).contains(&b.at) {
            let button = Bar::button(wide, len);
            let step = if b.at < button || b.at > len - button { 40.0 } else { len * 0.875 };
            self.move_bar(&b, if b.at < from { old - step } else { old + step });
            // The thumb is not held.
            self.grabbed = Some((Bar { max: 0.0, min: 0.0, ..b }, (x, y), pos(self)));
        } else {
            self.grabbed = Some((b, (x, y), old));
        }
        true
    }
    fn move_bar(&mut self, b: &Bar, to: f32) {
        let to = to.clamp(b.min, b.max);
        match b.node {
            None => {
                let (x, y) = self.scroll.page;
                if b.vertical { self.scroll_to(x, to) } else { self.scroll_to(to, y) }
                self.let_loose(None, (x, y));
            }
            Some(n) => {
                let p = self.scroll.elements.entry(n).or_default();
                let next = if b.vertical { (p.0, to) } else { (to, p.1) };
                if *p != next {
                    let old = std::mem::replace(p, next);
                    self.let_loose(Some(n), old);
                    self.scrolled(Some(n));
                }
            }
        }
    }
    /// Moves the scroll bar that is held. Returns false if there is none.
    pub(crate) fn drag_bar(&mut self, x: f32, y: f32) -> bool {
        let Some((b, start, pos)) = self.grabbed else { return false };
        if b.max > b.min {
            let by = if b.vertical { y - start.1 } else { x - start.0 };
            // This goes to a place and not in a direction, which `scroll-state()` can tell.
            let ways = self.ways.get(&b.node).copied();
            self.move_bar(&b, pos + by * b.ratio());
            match ways {
                Some(w) => self.ways.insert(b.node, w),
                None => self.ways.remove(&b.node),
            };
        }
        true
    }

    /// Makes an element the target of the address.
    pub(crate) fn aim(&mut self, target: Option<NodeId>) {
        if self.target != target {
            self.target = target;
            if self.uses(|s| matches!(s, Simple::Target)) {
                self.mark(Dirty::Style);
            }
        }
    }
    pub(crate) fn scroll_to_fragment(&mut self) {
        if !self.is_all_found() {
            self.update();
            if self.seek_text(self.js.scripts.is_complete() || !self.scripting) {
                return;
            }
        } else if self.unveiling && self.show_text() {
            return;
        }
        let Some(f) = &self.url.fragment.clone() else {
            if self.target.take().is_some() && self.uses(|s| matches!(s, Simple::Target)) {
                self.mark(Dirty::Style);
            }
            return;
        };
        self.update();
        let decoded = String::from_utf8_lossy(&rustium_url::percent_decode(f.as_bytes())).into_owned();
        let doc = &self.doc;
        let find = |id: &str| {
            doc.descendants(doc.page)
                .find(|&n| doc.attr(n, "id") == Some(id) || (doc.is_html(n, "a") && doc.attr(n, "name") == Some(id)))
        };
        let target = find(f).or_else(|| find(&decoded));
        self.aim(target);
        if let Some(n) = target {
            if !self.reveal(n) {
                return;
            }
            self.show_for(n);
        }
        if let Some(n) = target.filter(|&n| !self.is_locked_away(n) && self.element_rect(n).is_some()) {
            let pace = if self.js.scripts.is_complete() { crate::glide::Pace::Auto } else { crate::glide::Pace::Instant };
            crate::js::scroll_into_view(self, n, crate::js::Align::Start, crate::js::Align::Nearest, pace, false);
        } else if f.is_empty() || f.eq_ignore_ascii_case("top") {
            self.scroll_to(0.0, 0.0);
        }
    }

    /// Follows a link that only changes the fragment. Returns false if the
    /// URL is a different document.
    /// `known` says whether someone of the same origin asked for it, who may
    /// also scroll to a text.
    pub fn navigate_within(&mut self, url: &Url, known: bool) -> bool {
        if url.fragment.is_none() || url.without_fragment() != self.url.without_fragment() {
            return false;
        }
        let mut url = url.clone();
        let directive = crate::pointed::take_directive(&mut url);
        crate::places::note(&url);
        self.url = url;
        self.seek_fragment = directive.is_some() && !self.js.scripts.is_complete();
        self.point_at(directive, known);
        self.scroll_to_fragment();
        true
    }

    pub(crate) fn ancestors(&self, n: Option<NodeId>) -> Vec<NodeId> {
        std::iter::successors(n, |&n| self.doc.flat_parent(n)).collect()
    }

    /// Whether the page's styles can depend on what `f` accepts.
    pub(crate) fn uses(&self, f: impl Fn(&Simple) -> bool) -> bool {
        self.stylist.as_ref().is_some_and(|s| s.uses(f))
    }

    /// Updates `:active` when the mouse button goes down or up.
    pub fn press(&mut self, down: bool) {
        let old = std::mem::replace(&mut self.active, if down { self.hovered.clone() } else { Vec::new() });
        self.touch_states(&old, &self.active.clone(), Feature::Active);
        let part = self.carousel.hover.filter(|_| down);
        self.carousel.stale |= part != self.carousel.active;
        self.carousel.active = part;
    }


    pub fn needs_update(&self) -> bool {
        self.dirty != Dirty::Clean || self.is_carousel_stale() || self.canvas_changed || !self.motion.moved.is_empty()
    }

    pub(crate) fn link_at(&self, chain: &[NodeId]) -> Option<Url> {
        let n = chain.iter().find(|&&n| {
            self.doc.element(n).is_some_and(rustium_css::selector::is_link)
        })?;
        self.resolve(self.doc.attr(*n, "href")?).ok()
    }

    /// Updates `:hover` and returns the cursor and the link under it.
    pub fn hover(&mut self, x: f32, y: f32) -> (Cursor, Option<String>) {
        let hit = self.hit(x, y);
        let mut chain = self.ancestors(hit.node);
        // What is around a select is not under a pointer in its picker.
        if let Some(i) = chain.iter().position(|&a| self.doc.picker_of(a).is_some()) {
            chain.truncate(i + 1);
        }
        if chain != self.hovered {
            let old = std::mem::replace(&mut self.hovered, chain.clone());
            self.touch_states(&old, &chain, Feature::Hover);
        }
        let part = self.part_of(&hit);
        self.carousel.stale |= part != self.carousel.hover;
        self.carousel.hover = part;
        if let Some(s) = part.and_then(|(n, p)| self.styles.pseudo(n, p)) {
            return (s.text.cursor, None);
        }
        let link = self.link_at(&self.hovered).map(|u| u.to_string());
        let style = hit.node.and_then(|n| self.styles.get(n));
        // Areas have no box, and may have no style.
        let usual = if link.is_some() { Cursor::Pointer } else { Cursor::Auto };
        let cursor = style.map_or(usual, |s| s.text.cursor);
        (cursor, link)
    }
}

// ---- events and what they do -------------------------------------------

struct Mouse {
    button: i32,
    detail: u32,
    keys: Modifiers,
    related: Option<NodeId>,
}

/// Counts an event that nobody listens for.
fn unheard(vm: &mut Vm, kind: &str, n: NodeId, cancelable: bool, key: Option<&str>) {
    let time = js::vitals::event_time(vm);
    js::vitals::heard(vm, kind, Target::Node(n), time, time, cancelable, key);
}
fn mouse_event(vm: &mut Vm, class: u32, kind: &str, n: NodeId, m: &Mouse, bubbles: bool) -> bool {
    if !is_listened(vm, kind) {
        unheard(vm, kind, n, bubbles, None);
        return true;
    }
    let mark = vm.mark();
    let e = new_mouse_event(vm, class, kind, n, m, bubbles, &[]);
    let r = fire(vm, Target::Node(n), e);
    checkpoint(vm);
    vm.release(mark);
    r
}
fn new_mouse_event(vm: &mut Vm, class: u32, kind: &str, target: NodeId, m: &Mouse, bubbles: bool, more: &[(&str, Value)]) -> ObjId {
    let p = &core(vm).pointer;
    let (x, y, buttons) = (p.x as f64, p.y as f64, p.buttons);
    let related = wrap_opt(vm, m.related);
    let view = Value::Obj(vm.global_this);
    let text = vm.new_str("mouse");
    vm.keep(text);
    let part = match core(vm).pointer.on.filter(|&(n, _)| n == target) {
        Some((n, name)) => {
            let l = vec![wrap(vm, n), vm.new_str(name)];
            Value::Obj(vm.new_array(l))
        }
        None => Value::Null,
    };
    vm.keep(part);
    let mut fields = vec![
        ("view", view),
        ("detail", Value::Num(m.detail as f64)),
        ("clientX", Value::Num(x)),
        ("clientY", Value::Num(y)),
        ("screenX", Value::Num(x)),
        ("screenY", Value::Num(y)),
        ("button", Value::Num(m.button as f64)),
        ("buttons", Value::Num(buttons as f64)),
        ("which", Value::Num(if m.button >= 0 { m.button + 1 } else { 0 } as f64)),
        ("ctrlKey", Value::Bool(m.keys.ctrl)),
        ("shiftKey", Value::Bool(m.keys.shift)),
        ("altKey", Value::Bool(m.keys.alt)),
        ("metaKey", Value::Bool(m.keys.meta)),
        ("relatedTarget", related),
        ("pseudoTarget", part),
        ("pointerId", Value::Num(1.0)),
        ("pointerType", text),
        ("isPrimary", Value::Bool(true)),
        ("pressure", Value::Num(if buttons != 0 { 0.5 } else { 0.0 })),
    ];
    fields.extend_from_slice(more);
    let cancelable = !matches!(kind, "mouseenter" | "mouseleave" | "pointerenter" | "pointerleave");
    new_event(vm, class, kind, bubbles, cancelable, &fields)
}

fn element_at(core: &mut Core, x: f32, y: f32) -> Option<NodeId> {
    core.update();
    let hit = core.hit(x, y);
    core.pointer.on = hit.boxes.last().and_then(|&(n, p)| {
        let name = match p? {
            PseudoElement::Before => "::before",
            PseudoElement::After => "::after",
            PseudoElement::Marker => "::marker",
            PseudoElement::Backdrop => "::backdrop",
            PseudoElement::ScrollMarker => "::scroll-marker",
            _ => return None,
        };
        Some((n, name))
    });
    let hit = hit.node;
    let n = core.ancestors(hit).into_iter().find(|&n| core.doc.element(n).is_some());
    n.or(core.doc.document_element())
}

/// The pointer has moved, or left the page.
pub(crate) fn mouse_move(vm: &mut Vm, at: Option<(f32, f32)>, keys: Modifiers) {
    if at.is_some_and(|(x, y)| crate::popup::mouse_move(vm, x, y)) {
        return;
    }
    let core_ = core(vm);
    let new = at.and_then(|(x, y)| element_at(core_, x, y));
    if let Some((x, y)) = at {
        (core_.pointer.x, core_.pointer.y) = (x, y);
    }
    let old = std::mem::replace(&mut core_.pointer.over, new).filter(|&n| core_.in_page(n));
    let m = |related| Mouse { button: -1, detail: 0, keys, related };
    if old != new {
        let gone = core_.ancestors(old);
        let here = core_.ancestors(new);
        for (class, name, button) in [(c::POINTER_EVENT, "pointer", -1), (c::MOUSE_EVENT, "mouse", 0)] {
            let m = |related| Mouse { button, ..m(related) };
            if let Some(o) = old {
                mouse_event(vm, class, &format!("{name}out"), o, &m(new), true);
                for &n in gone.iter().filter(|n| !here.contains(n)) {
                    mouse_event(vm, class, &format!("{name}leave"), n, &m(new), false);
                }
            }
            if let Some(o) = new {
                mouse_event(vm, class, &format!("{name}over"), o, &m(old), true);
                for &n in here.iter().rev().filter(|n| !gone.contains(n)) {
                    mouse_event(vm, class, &format!("{name}enter"), n, &m(old), false);
                }
            }
        }
    }
    if old != new {
        attend(vm, "hover", new);
    }
    if let Some((x, y)) = at {
        drag_selection(vm, x, y);
    }
    if let (Some(n), Some(_)) = (new, at) {
        mouse_event(vm, c::POINTER_EVENT, "pointermove", n, &m(None), true);
        mouse_event(vm, c::MOUSE_EVENT, "mousemove", n, &Mouse { button: 0, ..m(None) }, true);
    }
}

fn button_bit(button: i32) -> u8 {
    match button {
        1 => 4,
        2 => 2,
        n => 1 << n,
    }
}

pub(crate) fn mouse_down(vm: &mut Vm, x: f32, y: f32, button: i32, keys: Modifiers) {
    if crate::popup::mouse_down(vm, x, y) {
        return;
    }
    let core_ = core(vm);
    core_.by_pointer = true;
    let Some(n) = element_at(core_, x, y) else { return };
    let now = Instant::now();
    let p = &mut core_.pointer;
    let count = match p.clicks {
        Some((t, px, py, k)) if now - t < Duration::from_millis(500) && (px - x).abs() + (py - y).abs() < 6.0 => k + 1,
        _ => 1,
    };
    (p.x, p.y, p.down) = (x, y, Some(n));
    p.clicks = Some((now, x, y, count));
    let first = p.buttons == 0;
    p.buttons |= button_bit(button);
    if button == 0 {
        core_.hover(x, y);
        core_.press(true);
    }
    let m = |detail| Mouse { button, detail, keys, related: None };
    mouse_event(vm, c::POINTER_EVENT, if first { "pointerdown" } else { "pointermove" }, n, &m(0), true);
    if !mouse_event(vm, c::MOUSE_EVENT, "mousedown", n, &m(count), true) {
        return;
    }
    let core_ = core(vm);
    core_.update();
    let hit = core_.hit(x, y);
    if let Some(p) = core_.part_of(&hit) {
        core_.pointer.part = Some(p).filter(|_| button == 0);
        let _ = js::hosted(vm, "clickedAt", &[]);
        crate::carousel::focus(vm, p, true);
        return;
    }
    let to = core_.ancestors(Some(n)).into_iter().find(|&a| js::is_focusable(core_, a) || is_editing_host(core_, a));
    // Labels give the focus to their controls, once clicked.
    if to.is_none() && core_.ancestors(Some(n)).into_iter().any(|a| core_.doc.is_html(a, "label")) {
        return;
    }
    if button == 0 && crate::picker::would_open(core_, n) {
        core_.pointed = true;
        core_.focus_visible = false;
        crate::picker::mouse_down(vm, n, x, y);
        let core_ = core(vm);
        core_.focus_visible = false;
        core_.mark(Dirty::Style);
        return;
    }
    set_focus(vm, to);
    let core_ = core(vm);
    if let Some(f) = core_.focused {
        core_.focus_visible = forms::is_text_field(&core_.doc, f);
        core_.pointed = true;
        core_.start_at = Some(n);
        core_.place_caret(f, x, y, count);
    }
    if to.is_none() || !is_editable(core(vm), n) {
        let _ = js::hosted(vm, "clickedAt", &[]);
    }
    if button == 0 {
        if crate::picker::mouse_down(vm, n, x, y) {
            return;
        }
        start_selecting(vm, n, x, y, count, keys);
    }
}

/// Starts to select text where the button went down.
fn start_selecting(vm: &mut Vm, n: NodeId, x: f32, y: f32, count: u32, keys: Modifiers) {
    let core_ = core(vm);
    if let Some(f) = core_.focused.filter(|&f| forms::is_text_field(&core_.doc, f)) {
        core_.pointer.from = core_.doc.element(f).map(|e| e.state.selection.0).filter(|_| count == 1);
        return;
    }
    let chain = core_.ancestors(Some(n));
    let control = chain.iter().any(|&a| {
        core_.doc.element(a).is_some_and(|e| matches!(e.name.as_str(), "button" | "select" | "input" | "img" | "video" | "canvas" | "iframe" | "svg"))
    });
    if control || core_.styles.get(n).is_some_and(|s| s.text.no_select || s.is_inert()) {
        return;
    }
    let Some((t, i)) = core_.text_at(x, y, false) else { return };
    if keys.shift {
        if let Some(a) = core_.selected.as_ref().map(|r| r.start.get()) {
            core_.pointer.selecting = Some((a, a));
            return js::range::select(vm, a, (t, i));
        }
    }
    if !is_event_ok(vm, t) {
        return;
    }
    let core_ = core(vm);
    let text: Vec<u16> = core_.doc.text_content(t).encode_utf16().collect();
    let i = (i as usize).min(text.len());
    let (from, to) = match count {
        1 => (i, i),
        2 => word_around(&text, i),
        _ => (0, text.len()),
    };
    let (a, b) = ((t, from as u32), (t, to as u32));
    core_.pointer.selecting = Some((a, b));
    js::range::select(vm, a, b);
}
fn is_event_ok(vm: &mut Vm, n: NodeId) -> bool {
    let ok = js::fire_simple(vm, js::Target::Node(n), "selectstart", true, true);
    ok && core(vm).in_page(n)
}

/// The ends of the word at a place in a text.
fn word_around(text: &[u16], at: usize) -> (usize, usize) {
    let part = |&u: &u16| char::from_u32(u as u32).is_none_or(|c| c.is_alphanumeric() || c == '_' || c == '\'');
    let end = text[at..].iter().position(|u| !part(u)).map_or(text.len(), |i| at + i);
    let start = text[..at].iter().rposition(|u| !part(u)).map_or(0, |i| i + 1);
    if start == end { (at, (at + 1).min(text.len())) } else { (start, end) }
}

/// Extends what is being selected to the pointer.
fn drag_selection(vm: &mut Vm, x: f32, y: f32) {
    let core_ = core(vm);
    if core_.pointer.buttons & 1 == 0 {
        return;
    }
    if let (Some(from), Some(f)) = (core_.pointer.from, core_.focused) {
        let at = core_.field_place(f, x, y) as u32;
        return core_.select_text(f, from.min(at), from.max(at), if at < from { 1 } else { 0 });
    }
    let Some((a, b)) = core_.pointer.selecting else { return };
    let Some(at) = core_.text_at(x, y, false) else { return };
    let before = js::range::compare(&core_.doc, at, a) == Some(std::cmp::Ordering::Less);
    let (anchor, focus) = if before { (b, at) } else { (a, if js::range::compare(&core_.doc, at, b) == Some(std::cmp::Ordering::Less) { b } else { at }) };
    let now = core_.selected.as_ref().map(|r| (r.start.get(), r.end.get()));
    let next = if before { (focus, anchor) } else { (anchor, focus) };
    if now != Some(next) {
        js::range::select(vm, anchor, focus);
    }
}

pub(crate) fn mouse_up(vm: &mut Vm, x: f32, y: f32, button: i32, keys: Modifiers) {
    if crate::popup::mouse_up(vm, x, y) {
        core(vm).pointer.buttons = 0;
        return;
    }
    let core_ = core(vm);
    let n = element_at(core_, x, y);
    let p = &mut core_.pointer;
    (p.x, p.y) = (x, y);
    p.buttons &= !button_bit(button);
    let last = p.buttons == 0;
    let down = p.down.take();
    let part = p.part.take();
    (p.selecting, p.from) = (None, None);
    let count = p.clicks.map_or(1, |c| c.3);
    if button == 0 {
        core_.press(false);
    }
    let Some(n) = n else { return };
    let m = |detail| Mouse { button, detail, keys, related: None };
    mouse_event(vm, c::POINTER_EVENT, if last { "pointerup" } else { "pointermove" }, n, &m(0), true);
    if mouse_event(vm, c::MOUSE_EVENT, "mouseup", n, &m(count), true) && button == 0 {
        crate::picker::mouse_up(vm, n, x, y);
    }
    // A click happens where both ends of it were.
    let core_ = core(vm);
    let from = core_.ancestors(down);
    let Some(n) = core_.ancestors(Some(n)).into_iter().find(|a| from.contains(a)) else { return };
    if core_.doc.element(n).is_none() {
        return;
    }
    let kind = if button == 0 { "click" } else { "auxclick" };
    let mark = vm.mark();
    let e = new_mouse_event(vm, c::POINTER_EVENT, kind, n, &m(count), true, &[]);
    let core_ = core(vm);
    let hit = core_.hit(x, y);
    let over = core_.part_of(&hit);
    let ok = match over {
        // Links around a button have nothing to do with it.
        Some(p) if crate::carousel::is_handled(core_, p) => {
            let ok = fire(vm, Target::Node(n), e);
            checkpoint(vm);
            ok
        }
        _ => click_with(vm, n, e),
    };
    vm.release(mark);
    if let Some(p) = over.filter(|_| ok && over == part) {
        crate::carousel::press(vm, p);
        js::settle(vm);
    }
    if button == 0 && count == 2 {
        mouse_event(vm, c::MOUSE_EVENT, "dblclick", n, &m(2), true);
    }
    if button == 2 && ok {
        mouse_event(vm, c::POINTER_EVENT, "contextmenu", n, &m(0), true);
    }
    let core_ = core(vm);
    if let Some(s) = core_.ancestors(Some(n)).into_iter().find(|&a| core_.doc.is_html(a, "select")).filter(|_| button == 0 && ok) {
        let option = core_.ancestors(Some(n)).into_iter().find(|&a| core_.doc.is_html(a, "option"));
        if let Some(o) = option.filter(|_| core_.doc.is_list_box(s)) {
            let base = core_.is_base_list(s);
            crate::popup::pick_in_list(vm, s, o, base || keys.ctrl || keys.meta);
        }
    }
}

/// Turns the wheel. Returns false if the page wants to handle it alone.
pub(crate) fn wheel(vm: &mut Vm, x: f32, y: f32, dx: f32, dy: f32, keys: Modifiers) -> bool {
    if crate::popup::wheel(vm, dy) {
        return false;
    }
    let core_ = core(vm);
    let Some(n) = element_at(core_, x, y) else { return true };
    (core_.pointer.x, core_.pointer.y) = (x, y);
    if !is_listened(vm, "wheel") {
        return true;
    }
    let mark = vm.mark();
    let more = [("deltaX", Value::Num(dx as f64)), ("deltaY", Value::Num(dy as f64))];
    let m = Mouse { button: 0, detail: 0, keys, related: None };
    let e = new_mouse_event(vm, c::WHEEL_EVENT, "wheel", n, &m, true, &more);
    let r = fire(vm, Target::Node(n), e);
    checkpoint(vm);
    vm.release(mark);
    r
}

/// Clicks an element for a script.
pub(crate) fn click(vm: &mut Vm, n: NodeId) {
    click_as(vm, n, false);
}
/// Clicks an element because of what the user did elsewhere.
fn click_as(vm: &mut Vm, n: NodeId, trusted: bool) {
    if is_control(core(vm), n) && is_disabled(&core(vm).doc, n) {
        return;
    }
    let mark = vm.mark();
    let m = Mouse { button: 0, detail: 0, keys: Modifiers::default(), related: None };
    let e = new_mouse_event(vm, c::POINTER_EVENT, "click", n, &m, true, &[]);
    if let Some(d) = js::host_object(vm, Value::Obj(e)).and_then(|h| h.get::<js::EventData>()) {
        d.trusted.set(trusted);
    }
    click_with(vm, n, e);
    vm.release(mark);
}

fn is_control(core: &Core, n: NodeId) -> bool {
    ["button", "input", "select", "textarea"].iter().any(|t| core.doc.is_html(n, t)) || core.doc.element(n).is_some_and(js::html::is_face)
}

/// Whether clicking an element does something by itself.
fn has_activation(core: &Core, n: NodeId) -> bool {
    let Some(e) = core.doc.element(n) else { return false };
    match e.name.as_str() {
        "a" | "area" => rustium_css::selector::is_link(e),
        "input" => forms::input_type(&core.doc, n) != "hidden",
        "button" | "label" => true,
        "video" | "audio" => e.attr("controls").is_some(),
        "summary" => core.doc.parent(n).is_some_and(|d| {
            core.doc.is_html(d, "details")
                && core.doc.children(d).iter().find(|&&k| core.doc.is_html(k, "summary")) == Some(&n)
        }),
        _ => false,
    }
}

/// Dispatches a click and does what it stands for, unless that is cancelled.
/// Returns whether it was not.
pub(crate) fn click_with(vm: &mut Vm, n: NodeId, e: ObjId) -> bool {
    let bubbles = js::host_object(vm, Value::Obj(e)).and_then(|h| h.get::<js::EventData>()).is_none_or(|d| d.bubbles.get());
    let core_ = core(vm);
    let mut target = core_.ancestors(Some(n)).into_iter().take(if bubbles { usize::MAX } else { 1 }).find(|&a| has_activation(core_, a));
    let doc = &core_.doc;
    if let Some(d) = target.filter(|&t| is_control(core_, t) && is_disabled(doc, t)) {
        let by_user = js::host_object(vm, Value::Obj(e)).and_then(|h| h.get::<js::EventData>()).is_some_and(|d| d.trusted.get());
        // Only what is around a disabled control notices.
        if d == n && by_user {
            return false;
        }
        // Scripts can still turn boxes on and off with events of their own.
        let doc = &core(vm).doc;
        let is_box = doc.is_html(d, "input") && matches!(&*forms::input_type(doc, d), "checkbox" | "radio");
        if d != n || !is_box {
            target = None;
        }
    }
    let core_ = core(vm);
    let doc = &core_.doc;
    let kind = target.filter(|&t| doc.is_html(t, "input")).map(|t| forms::input_type(doc, t));
    // Check boxes change before anyone hears of the click.
    let mut before = Vec::new();
    if let (Some(t), Some(k @ ("checkbox" | "radio"))) = (target, kind.as_deref()) {
        let root = doc.root(t);
        let group = doc.descendants(root).filter(|&o| {
            o == t || (k == "radio" && doc.is_html(o, "input") && forms::input_type(doc, o) == "radio" && doc.attr(o, "name") == doc.attr(t, "name"))
        });
        before = group.filter_map(|o| doc.element(o).map(|e| (o, e.state.checked, e.state.indeterminate))).collect();
        let on = k == "radio" || !doc.is_checked(t);
        js::set_checked(core_, t, on);
        if let Some(e) = core_.doc.element_mut(t) {
            e.state.indeterminate = false;
        }
    }
    let was_on = |s: &[(NodeId, Option<bool>, bool)], core: &Core, t: NodeId| {
        s.iter().find(|b| b.0 == t).is_some_and(|b| b.1.unwrap_or(core.doc.attr(t, "checked").is_some()))
    };
    let trusted = js::host_object(vm, Value::Obj(e)).and_then(|h| h.get::<js::EventData>()).is_some_and(|d| d.kind.borrow().is("click"));
    let ok = fire(vm, Target::Node(n), e);
    checkpoint(vm);
    let Some(t) = target else { return ok };
    if !ok {
        for (o, checked, indeterminate) in before {
            if let Some(e) = core(vm).doc.element_mut(o) {
                (e.state.checked, e.state.indeterminate) = (checked, indeterminate);
            }
        }
        core(vm).mark(Dirty::Style);
        return false;
    }
    // One that a script has made something else meanwhile does what that does.
    let still = |vm: &mut Vm| Some(forms::input_type(&core(vm).doc, t)) == kind;
    if !before.is_empty() && still(vm) {
        let changed = kind.as_deref() == Some("checkbox") || !was_on(&before, core(vm), t);
        if changed && core(vm).in_page(t) {
            fire_input(vm, t);
            fire_simple(vm, Target::Node(t), "change", true, false);
            checkpoint(vm);
        }
        return true;
    }
    if is_control(core(vm), t) && is_disabled(&core(vm).doc, t) {
        return true;
    }
    let is = |vm: &mut Vm, k: &str| matches!(js::field(vm, Value::Obj(e), k), Value::Bool(true));
    let middle = matches!(js::field(vm, Value::Obj(e), "button"), Value::Num(1.0));
    let new_tab = middle || is(vm, "ctrlKey") || is(vm, "metaKey");
    if trusted || middle {
        let by_user = js::host_object(vm, Value::Obj(e)).and_then(|h| h.get::<js::EventData>()).is_some_and(|d| d.trusted.get());
        core(vm).frames.reason = js::frames::Reason { user: by_user, ..Default::default() };
        activate(vm, t, n, new_tab, middle);
        core(vm).frames.reason = Default::default();
        checkpoint(vm);
    }
    true
}

fn activate(vm: &mut Vm, n: NodeId, clicked: NodeId, new_tab: bool, links_only: bool) {
    let core_ = core(vm);
    let doc = &core_.doc;
    let Some(e) = doc.element(n) else { return };
    let attr = |a: &str| e.attr(a).map(str::to_string);
    match e.name.as_str() {
        "video" | "audio" => {
            let (x, y) = (core_.pointer.x, core_.pointer.y);
            js::media_click(vm, n, x, y);
        }
        "a" | "area" => {
            let Some(url) = rustium_css::selector::link_address(e).and_then(|h| core_.resolve(h.trim()).ok()) else { return };
            let base = || doc.descendants(doc.page).find(|&n| doc.is_html(n, "base") && doc.attr(n, "target").is_some());
            let target = attr("target").or_else(|| doc.attr(base()?, "target").map(str::to_string)).unwrap_or_default();
            if new_tab && url.scheme != "javascript" {
                if core_.may_load(&url) {
                    core_.actions.push(Action::OpenTab(url));
                }
                return;
            }
            let rel = attr("rel").unwrap_or_default();
            let download = attr("download");
            let reason = &mut core_.frames.reason;
            (reason.source, reason.download) = (Some(n), download);
            js::frames::follow(vm, &target, &rel, url, Default::default());
        }
        _ if links_only => {}
        "summary" => {
            let Some(d) = doc.parent(n) else { return };
            if doc.attr(d, "open").is_some() {
                core_.remove_attribute(d, rustium_dom::Namespace::Null, "open");
            } else {
                core_.set_attribute(d, "open", "");
            }
            js::settle(vm);
        }
        _ if rustium_dom::is_asker(e) => {
            let by_user = core_.frames.reason.user;
            let e = wrap(vm, n);
            if let Err(e) = js::hosted(vm, "askerClicked", &[e, Value::Bool(by_user)]) {
                js::report(vm, e);
            }
        }
        "label" => {
            // Not if the click was on something inside that handles it.
            let inside = core_.ancestors(Some(clicked)).into_iter().take_while(|&a| a != n);
            if inside.into_iter().any(|a| core_.doc.element(a).is_some_and(js::html::is_interactive)) {
                return;
            }
            let Some(control) = js::labeled_control(core_, n).filter(|&k| !core_.doc.contains(k, clicked)) else { return };
            if js::is_focusable(core_, control) {
                focus_element(vm, control, false);
            }
            let by_user = core(vm).frames.reason.user;
            click_as(vm, control, by_user);
        }
        name => {
            let ty = if name == "button" { forms::button_type(doc, n).to_string() } else { forms::input_type(doc, n) };
            let (form, popover) = (forms::form_of(doc, n), attr("popovertarget").is_some() || attr("commandfor").is_some());
            let is_submit = matches!(ty.as_str(), "submit" | "image");
            if name == "input" && matches!(ty.as_str(), "color" | "file" | "date" | "month" | "week" | "time" | "datetime-local") {
                js::frames::use_activation(vm);
                if matches!(ty.as_str(), "color" | "file") {
                    let e = wrap(vm, n);
                    if let Err(e) = js::hosted(vm, "pickFor", &[e]) {
                        js::report(vm, e);
                    }
                }
            }
            match form {
                Some(f) if is_submit => submit_form(vm, f, Some(n)),
                Some(f) if ty == "reset" => reset_form(vm, f),
                _ if popover => {
                    let (b, on) = (wrap(vm, n), wrap(vm, clicked));
                    if let Err(e) = js::hosted(vm, "pressedButton", &[b, on]) {
                        js::report(vm, e);
                    }
                }
                _ => {}
            }
        }
    }
}

// ---- forms -------------------------------------------------------------

/// Whether an element is a button that submits its form.
pub(crate) fn submits(doc: &rustium_dom::Document, b: NodeId) -> bool {
    (doc.is_html(b, "input") && matches!(forms::input_type(doc, b).as_str(), "submit" | "image"))
        || (doc.is_html(b, "button") && forms::button_type(doc, b) == "submit")
}

/// Submits a form as a user does, with validation and a `submit` event.
pub(crate) fn submit_form(vm: &mut Vm, form: NodeId, submitter: Option<NodeId>) {
    let core_ = core(vm);
    if !core_.in_page(form) || core_.submitting.contains(&form) {
        return;
    }
    let doc = &core_.doc;
    let unchecked = doc.attr(form, "novalidate").is_some() || submitter.is_some_and(|s| doc.attr(s, "formnovalidate").is_some());
    let mark = vm.mark();
    core(vm).submitting.push(form);
    let (f, s) = (wrap(vm, form), wrap_opt(vm, submitter));
    let mut ok = true;
    if !unchecked {
        match js::hosted(vm, "validateForm", &[f]) {
            Ok(v) => ok = !matches!(v, Value::Bool(false)),
            Err(e) => js::report(vm, e),
        }
    }
    if ok {
        let e = new_event(vm, c::SUBMIT_EVENT, "submit", true, true, &[("submitter", s)]);
        ok = fire(vm, Target::Node(form), e);
    }
    core(vm).submitting.retain(|&f| f != form);
    checkpoint(vm);
    vm.release(mark);
    if ok {
        send_form(vm, form, submitter);
    }
}

/// Submits a form without asking anyone.
pub(crate) fn send_form(vm: &mut Vm, form: NodeId, submitter: Option<NodeId>) {
    let core_ = core(vm);
    if !core_.in_page(form) {
        return;
    }
    let doc = &core_.doc;
    let attr = |on_button: &str, on_form: &str| submitter.and_then(|s| doc.attr(s, on_button)).or_else(|| doc.attr(form, on_form));
    if attr("formmethod", "method").is_some_and(|m| m.eq_ignore_ascii_case("dialog")) {
        let (f, s) = (wrap(vm, form), wrap_opt(vm, submitter));
        if let Err(e) = js::hosted(vm, "closeDialog", &[f, s]) {
            js::report(vm, e);
        }
        return;
    }
    if !core_.rules.permits("allow-forms") {
        return core_.log("error", "Blocked form submission because the form's frame is sandboxed and the 'allow-forms' permission is not set.");
    }
    let target = attr("formtarget", "target").unwrap_or("").to_string();
    let rel = doc.attr(form, "rel").unwrap_or("").to_string();
    let charset = forms::encoding_of(doc, form, core_.charset()).name();
    let entries = {
        let mark = vm.mark();
        let (f, s) = (wrap(vm, form), wrap_opt(vm, submitter));
        let charset = vm.new_str(charset);
        let list = js::hosted(vm, "formEntries", &[f, s, charset]);
        let list = list.and_then(|l| read_entries(vm, l));
        vm.release(mark);
        match list {
            Ok(Some(l)) => l,
            Ok(None) => return,
            Err(e) => return js::report(vm, e),
        }
    };
    let core_ = core(vm);
    let doc = &core_.doc;
    if !core_.in_page(form) {
        return;
    }
    let Some((url, mut request)) = forms::submit(doc, form, submitter, entries, &|u| core_.resolve(u).ok(), &core_.url, core_.charset()) else { return };
    if !core_.may_use(Use::FormAction, &url, &url, &Asker::default()) {
        return;
    }
    request.guard = core_.guard(Use::FormAction, &url, &Asker::default());
    request.referrer = Some(core_.source_url());
    request.initiator = core_.initiator();
    request.policy = core_.referral();
    let mut reason = std::mem::take(&mut core_.frames.reason);
    (reason.source, reason.form) = (submitter.or(Some(form)), request.method == "POST");
    reason.early = !core_.js.scripts.load_over && !reason.user;
    // The latest one wins.
    core_.tasks.retain(|t| !matches!(t, Task::Submit(s) if s.form == form));
    core_.tasks.push_back(Task::Submit(Box::new(crate::core::Submission { form, target, rel, url, request, reason })));
}

/// The list that `formEntries` makes; nothing while another is being made.
fn read_entries(vm: &mut Vm, list: Value) -> Result<Option<Vec<(String, forms::Entry)>>, Value> {
    if list.is_nullish() {
        return Ok(None);
    }
    vm.keep(list);
    let mut out = Vec::new();
    for e in vm.array_like(list)? {
        let e = vm.array_like(e)?;
        let name = vm.to_text(e[0])?;
        out.push((name, match e[..] {
            [_, file, kind, bytes] => forms::Entry::File {
                name: vm.to_text(file)?,
                kind: vm.to_text(kind)?,
                bytes: vm.view_bytes(bytes).unwrap_or_default(),
            },
            _ => forms::Entry::Text(vm.to_text(e[1])?),
        }));
    }
    Ok(Some(out))
}

pub(crate) fn reset_form(vm: &mut Vm, form: NodeId) {
    if core(vm).resetting.contains(&form) {
        return;
    }
    core(vm).resetting.push(form);
    let ok = fire_simple(vm, Target::Node(form), "reset", true, true);
    core(vm).resetting.retain(|&f| f != form);
    if !ok {
        return;
    }
    let core_ = core(vm);
    let doc = &core_.doc;
    let controls: Vec<NodeId> = doc.around(form).into_iter().filter(|&n| doc.element(n).is_some() && forms::form_of(doc, n) == Some(form)).collect();
    let mut selects = Vec::new();
    for n in controls {
        if core_.doc.is_html(n, "output") {
            let v = js::html::output_default(core_, n);
            js::node::set_text(core_, n, &v);
        }
        let mut all = vec![n];
        if core_.doc.is_html(n, "select") {
            all.extend(core_.doc.options(n));
            selects.push(n);
        }
        for n in all {
            if core_.reset_face(n) {
                continue;
            }
            if let Some(e) = core_.doc.element_mut(n) {
                let selection = e.state.selection;
                e.state = Default::default();
                e.state.selection = selection;
            }
            if core_.doc.is_html(n, "input") {
                core_.refresh_image(n);
            }
        }
    }
    core_.mark(Dirty::Style);
    js::settle(vm);
    for s in selects {
        crate::picker::show_selected(vm, s);
    }
    checkpoint(vm);
}

/// `input` events leave shadow trees.
pub(crate) fn fire_input(vm: &mut Vm, n: NodeId) {
    if !js::is_listened(vm, "input") {
        return;
    }
    let mark = vm.mark();
    let e = new_event(vm, c::EVENT, "input", true, false, &[]);
    if let Some(h) = js::host_object(vm, Value::Obj(e)) {
        if let Some(d) = h.get::<js::EventData>() {
            d.composed.set(true);
        }
    }
    fire(vm, Target::Node(n), e);
    vm.release(mark);
}

// ---- focus -------------------------------------------------------------

pub(crate) fn is_editing_host(core: &Core, n: NodeId) -> bool {
    core.doc.element(n).is_some_and(|e| {
        e.state.edited || e.attr("contenteditable").map_or(core.design && core.doc.document_element() == Some(n), |v| !v.eq_ignore_ascii_case("false"))
    })
}
/// Whether the user can edit the content of an element.
pub(crate) fn is_editable(core: &Core, n: NodeId) -> bool {
    let mut cur = Some(n);
    while let Some(n) = cur {
        if core.doc.attr(n, "contenteditable").is_some() || is_editing_host(core, n) {
            return is_editing_host(core, n);
        }
        cur = core.doc.parent(n);
    }
    false
}

/// What Ctrl and a letter do to what is edited, by the names that events have
/// for it. `clip` ones have to do with the clipboard.
enum Shortcut {
    Clip(&'static str),
    Edit(&'static str),
}
fn shortcut(k: &Key, m: Modifiers) -> Option<Shortcut> {
    if m.alt || m.ctrl == m.meta {
        return None;
    }
    Some(match k.key.to_ascii_lowercase().as_str() {
        "c" | "insert" if !m.shift => Shortcut::Clip("copy"),
        "x" if !m.shift => Shortcut::Clip("cut"),
        "v" => Shortcut::Clip("paste"),
        "z" => Shortcut::Edit(if m.shift { "historyRedo" } else { "historyUndo" }),
        "y" if !m.shift => Shortcut::Edit("historyRedo"),
        "a" if !m.shift => Shortcut::Edit("selectAll"),
        "b" if !m.shift => Shortcut::Edit("formatBold"),
        "i" if !m.shift => Shortcut::Edit("formatItalic"),
        "u" if !m.shift => Shortcut::Edit("formatUnderline"),
        _ => return None,
    })
}

/// What was in a field before the user changed it, and what they took back.
#[derive(Default)]
pub(crate) struct FieldHistory {
    undo: Vec<(String, (u32, u32, u8))>,
    redo: Vec<(String, (u32, u32, u8))>,
    /// What the field had in it after the last change, where the caret was,
    /// and whether text was typed.
    now: (String, u32, bool),
}
/// Whether something can be taken back in a field, or done again.
pub(crate) fn field_can(core: &Core, n: NodeId, what: &str) -> bool {
    let v = core.doc.control_value(n);
    core.histories.get(&n).filter(|h| h.now.0 == v).is_some_and(|h| !if what == "historyUndo" { &h.undo } else { &h.redo }.is_empty())
}
fn take_back(vm: &mut Vm, n: NodeId, what: &str) -> bool {
    if !input_event(vm, n, "beforeinput", what, "", true) || !field_can(core(vm), n, what) {
        return false;
    }
    let core_ = core(vm);
    let old = (core_.doc.control_value(n), core_.doc.element(n).map_or((0, 0, 0), |e| e.state.selection));
    let Some(h) = core_.histories.get_mut(&n) else { return false };
    let (from, to) = if what == "historyUndo" { (&mut h.undo, &mut h.redo) } else { (&mut h.redo, &mut h.undo) };
    let Some((v, selection)) = from.pop() else { return false };
    to.push(old);
    h.now = (v.clone(), selection.1, false);
    forms::set_value(&mut core_.doc, n, &v);
    if let Some(e) = core_.doc.element_mut(n) {
        e.state.selection = selection;
    }
    core_.field_selection_moved(n);
    core_.pointer.edited = true;
    core_.control_changed(n);
    input_event(vm, n, "input", what, "", false);
    true
}

/// Does to the focused field what a command of the page says.
pub(crate) fn field_edit(vm: &mut Vm, what: &str, text: &str) -> bool {
    let core_ = core(vm);
    let Some(n) = core_.focused.filter(|&n| forms::is_text_field(&core_.doc, n)) else { return false };
    if matches!(what, "historyUndo" | "historyRedo") {
        return take_back(vm, n, what);
    }
    if what == "selectAll" {
        let len = units(&core_.doc.control_value(n));
        core_.select_text(n, 0, len, 0);
        return true;
    }
    if core_.doc.attr(n, "readonly").is_some() || is_disabled(&core_.doc, n) {
        return false;
    }
    let area = core_.doc.is_html(n, "textarea");
    let v: Vec<u16> = core_.doc.control_value(n).encode_utf16().collect();
    let (s, e, _) = core_.doc.element(n).map_or((0, 0, 0), |x| x.state.selection);
    let (s, e) = (s.min(v.len() as u32), e.min(v.len() as u32));
    let (from, to, text) = match what {
        "deleteContentBackward" if s == e => (s - before_caret(&v, s as usize), e, String::new()),
        "deleteContentForward" if s == e => (s, e + after_caret(&v, e as usize), String::new()),
        "deleteContentBackward" | "deleteContentForward" | "deleteByCut" => (s, e, String::new()),
        "insertLineBreak" if !area => return false,
        "insertLineBreak" => (s, e, "\n".to_string()),
        _ => (s, e, text.replace("\r\n", "\n").chars().filter(|&c| !c.is_control() || (area && matches!(c, '\n' | '\t'))).collect()),
    };
    edit(vm, n, from, to, &text, what);
    true
}
/// How many units one press of a key takes away.
fn before_caret(v: &[u16], at: usize) -> u32 {
    match at {
        0 => 0,
        1 => 1,
        _ if (0xdc00..0xe000).contains(&v[at - 1]) && (0xd800..0xdc00).contains(&v[at - 2]) => 2,
        _ => 1,
    }
}
fn after_caret(v: &[u16], at: usize) -> u32 {
    match v.get(at) {
        None => 0,
        Some(u) if (0xd800..0xdc00).contains(u) && v.get(at + 1).is_some_and(|u| (0xdc00..0xe000).contains(u)) => 2,
        Some(_) => 1,
    }
}

fn focus_event(vm: &mut Vm, kind: &str, n: NodeId, related: Option<NodeId>, bubbles: bool) {
    focus_event_at(vm, kind, Target::Node(n), related, bubbles);
}
/// Tells the window that it has got or lost the focus.
pub(crate) fn window_focus(vm: &mut Vm, kind: &str) {
    focus_event_at(vm, kind, Target::Window, None, false);
}
/// Tells the focused element that its window, which keeps it, has got or lost
/// the focus.
pub(crate) fn element_focus(vm: &mut Vm, on: bool) {
    let Some(n) = core(vm).focused else { return };
    let kinds = if on { ["focus", "focusin"] } else { ["blur", "focusout"] };
    focus_event(vm, kinds[0], n, None, false);
    focus_event(vm, kinds[1], n, None, true);
}
fn focus_event_at(vm: &mut Vm, kind: &str, to: Target, related: Option<NodeId>, bubbles: bool) {
    if !is_listened(vm, kind) {
        return;
    }
    let mark = vm.mark();
    let (r, view) = (wrap_opt(vm, related), Value::Obj(vm.global_this));
    let e = new_event(vm, c::FOCUS_EVENT, kind, bubbles, false, &[("relatedTarget", r), ("view", view)]);
    fire(vm, to, e);
    checkpoint(vm);
    vm.release(mark);
}

/// Tells of a change that a user has made to the focused field.
fn commit(vm: &mut Vm) {
    let core_ = core(vm);
    let Some(n) = core_.focused.filter(|_| std::mem::take(&mut core_.pointer.edited)) else { return };
    let value = core_.doc.control_value(n);
    if std::mem::replace(&mut core_.pointer.before, value.clone()) != value {
        fire_simple(vm, Target::Node(n), "change", true, false);
        checkpoint(vm);
    }
}

/// Moves the focus, with the events that tell of it.
pub(crate) fn set_focus(vm: &mut Vm, n: Option<NodeId>) {
    let old = core(vm).focused;
    core(vm).leave_part();
    if old == n {
        return;
    }
    // Scripts pass on whether the focus is shown.
    core(vm).focus_moves += 1;
    let hidden = old.is_some() && core(vm).pointed && !core(vm).focus_visible;
    let look = core(vm).focus_look.take();
    commit(vm);
    let core_ = core(vm);
    let value = n.map(|n| core_.doc.control_value(n)).unwrap_or_default();
    core_.focused = n;
    core_.focus_visible = n.is_some_and(|n| look.unwrap_or(!hidden) || forms::is_text_field(&core_.doc, n));
    core_.pointer.before = value;
    core_.pointer.edited = false;
    for f in old.into_iter().chain(n) {
        for a in core_.ancestors(Some(f)) {
            core_.touch_styles(|s, t, _| s.touch(t, a, Feature::Focus));
        }
    }
    // Text that is edited shows without dots, and what has the focus is never
    // left out.
    let matters = |a: NodeId| {
        core_.styles.get(a).is_some_and(|s| s.text_overflow != rustium_css::style::TextOverflow::Clip || s.content_visibility() != rustium_css::style::Skipping::Never)
    };
    if old.into_iter().chain(n).any(|f| core_.ancestors(Some(f)).into_iter().any(matters)) {
        core_.mark(Dirty::Layout);
    }
    core_.canvas_changed = true;
    if let Some(o) = old.filter(|&o| core(vm).in_page(o)) {
        // Nothing has the focus while the old element is told.
        core(vm).focused = None;
        let moves = core(vm).focus_moves;
        focus_event(vm, "blur", o, n, false);
        focus_event(vm, "focusout", o, n, true);
        if core(vm).focus_moves != moves {
            return;
        }
        core(vm).focused = n.filter(|&n| core(vm).in_page(n));
    }
    if let Some(n) = n.filter(|&n| is_editing_host(core(vm), n)) {
        let host = js::wrap(vm, n);
        js::frames::told(vm, "caretInto", &[host]);
    }
    if let Some(n) = n.filter(|&n| core(vm).focused == Some(n)) {
        focus_event(vm, "focus", n, old, false);
        focus_event(vm, "focusin", n, old, true);
    }
    if core(vm).focused == n {
        attend(vm, "focus", n);
    }
}

/// Tells the boot code that the pointer or the focus is in another element, if
/// that has to do with an `interestfor`.
fn attend(vm: &mut Vm, how: &str, n: Option<NodeId>) {
    let on = js::js(vm).attending;
    let core_ = core(vm);
    if !on && !core_.ancestors(n).into_iter().any(|a| core_.doc.attr(a, "interestfor").is_some()) {
        return;
    }
    let mark = vm.mark();
    let (how, n) = (vm.new_str(how), n.map_or(Value::Null, |n| js::wrap(vm, n)));
    vm.keep(how);
    vm.keep(n);
    js::frames::told(vm, "attends", &[how, n]);
    vm.release(mark);
}

/// What gets the focus of the host of a shadow tree that passes it on.
fn focus_delegate(core: &Core, root: NodeId) -> Option<NodeId> {
    let gives = |n: NodeId| core.doc.element(n).and_then(|e| e.shadow).filter(|&s| core.doc.shadow(s).is_some_and(|s| s.delegates_focus));
    let area = |n: NodeId| match gives(n) {
        Some(s) => focus_delegate(core, s),
        None => Some(n).filter(|&n| js::is_focusable(core, n) && core.styles.get(n).is_some_and(|s| s.display != rustium_css::style::Display::None)),
    };
    let all = || core.doc.descendants(root).skip(1).filter(|&n| core.doc.element(n).is_some());
    let first = all().find(|&n| core.doc.attr(n, "autofocus").is_some()).and_then(area);
    first.or_else(|| all().find_map(area))
}

/// `focus()`.
pub(crate) fn focus_element(vm: &mut Vm, n: NodeId, scroll: bool) {
    let core_ = core(vm);
    // Buttons for permissions get it only because of the user.
    let acts = core_.activation.as_ref().is_some_and(|a| a.until.is_some_and(|t| t > std::time::Instant::now()));
    if !acts && core_.doc.element(n).is_some_and(rustium_dom::is_asker) {
        return;
    }
    let mut target = n;
    // Some shadow trees pass the focus on to what is inside.
    if let Some(s) = core_.doc.element(n).and_then(|e| e.shadow) {
        if core_.doc.shadow(s).is_some_and(|s| s.delegates_focus) {
            let within = core_.focused.is_some_and(|f| std::iter::successors(Some(f), |&p| core_.doc.composed_parent(p)).any(|p| p == n));
            if within {
                return;
            }
            core_.update();
            match focus_delegate(core_, s) {
                Some(k) => target = k,
                None => return,
            }
        }
    }
    if !core_.in_page(target) {
        return;
    }
    core_.update();
    if !js::is_focusable(core_, target) && !scrolls_itself(core_, target) {
        return;
    }
    if core_.styles.get(target).is_none() {
        return;
    }
    let core_ = core(vm);
    let shown = !core_.by_pointer || core_.focused.is_some() && core_.focus_visible;
    core_.focus_look.get_or_insert(shown);
    core_.pointed = false;
    core(vm).start_at = Some(target);
    js::frames::take_focus(vm, target);
    set_focus(vm, Some(target));
    js::frames::focus_on(vm, target);
    core(vm).show_for(target);
    if scroll {
        js::scroll_into_view(core(vm), target, js::Align::Needed, js::Align::Needed, crate::glide::Pace::Instant, false);
    }
}

/// Focuses the first element that asked for it, once.
/// Tells the buttons for permissions that have come to the page about it.
pub(crate) fn askers_came(vm: &mut Vm) {
    if core(vm).askers.is_empty() {
        return;
    }
    let list = std::mem::take(&mut core(vm).askers);
    let list: Vec<Value> = list.into_iter().map(|n| wrap(vm, n)).collect();
    let list = Value::Obj(vm.new_array(list));
    if let Err(e) = js::hosted(vm, "askersCame", &[list]) {
        js::report(vm, e);
    }
}

pub(crate) fn autofocus(vm: &mut Vm) {
    let core_ = core(vm);
    if core_.autofocus.is_empty() || core_.pending_sheets > 0 {
        return;
    }
    let list = std::mem::take(&mut core_.autofocus);
    if !js::frames::all_around_same(vm) {
        return;
    }
    let core_ = core(vm);
    let target = core_.url.fragment.as_deref().is_some_and(|f| core_.doc.by_id(core_.doc.page, f).is_some());
    for n in list {
        let core_ = core(vm);
        if core_.focused.is_some() || core_.no_autofocus || target {
            return;
        }
        focus_element(vm, n, true);
        if core(vm).focused.is_some() {
            core(vm).no_autofocus = true;
        }
    }
}

/// Takes the focus from what can no longer have it, before a page is shown.
pub(crate) fn settle_focus(vm: &mut Vm) {
    let core_ = core(vm);
    let Some(n) = core_.focused else { return };
    core_.update();
    let shown = core_.styles.get(n).is_some_and(|s| s.text.visible && s.display != rustium_css::style::Display::None);
    let able = js::is_focusable(core_, n) || scrolls_itself(core_, n) || (core_.doc.is_html(n, "dialog") && !js::is_blocked(core_, n));
    // Areas are never shown themselves.
    if !(shown || core_.doc.is_html(n, "area")) || !able {
        set_focus(vm, None);
    }
}

/// Whether an element has more in it than it shows, and a way to see it.
fn scrolls_itself(core: &Core, n: NodeId) -> bool {
    use rustium_css::style::Overflow;
    let moves = |o| matches!(o, Overflow::Auto | Overflow::Scroll);
    if !core.styles.get(n).is_some_and(|s| moves(s.overflow_x) || moves(s.overflow_y)) || js::is_blocked(core, n) {
        return false;
    }
    let Some((f, ..)) = core.fragment_of(n) else { return false };
    let r = rustium_paint::scroll_range(f);
    moves(f.style.overflow_x) && r.w() > 0.5 || moves(f.style.overflow_y) && r.h() > 0.5
}

/// Moves the focus to the next or previous element in order.
/// The elements that Tab goes through, in their order: within each scope (a
/// document, a shadow tree, what is in a slot) those with a positive
/// `tabindex` come first (HTML §6.6.4).
fn tab_stops(core: &Core) -> Vec<NodeId> {
    enum Stop {
        One(NodeId),
        /// Perhaps the owner of a scope itself, and what is in it.
        Scope(Option<NodeId>, Vec<NodeId>),
    }
    fn collect(core: &Core, nodes: &[NodeId], out: &mut Vec<(i32, Stop)>) {
        let doc = &core.doc;
        for &n in nodes {
            let Some(e) = doc.element(n) else { continue };
            let given = e.attr("tabindex").and_then(|t| t.trim().parse::<i32>().ok());
            let slot = e.is_html("slot") && doc.has_shadow && doc.shadow(doc.root(n)).is_some();
            let host = e.shadow.is_some();
            let key = |i: i32| if i == 0 { i32::MAX } else { i };
            let index = given.unwrap_or(0);
            let shown = core.styles.get(n).is_some_and(|s| s.text.visible);
            let gives = e.shadow.and_then(|s| doc.shadow(s)).is_some_and(|s| s.delegates_focus);
            let stop = shown && !slot && !gives && js::is_focusable(core, n) && radio_stop(core, n) && core.is_list_stop(n);
            let flow = reading_flow(core, n);
            if host || slot || flow.is_some() {
                if index >= 0 {
                    let inside = flow.unwrap_or_else(|| doc.flat_children(n).to_vec());
                    out.push((key(index), Stop::Scope(Some(n).filter(|_| stop), inside)));
                }
                continue;
            }
            if stop && index >= 0 {
                out.push((key(index), Stop::One(n)));
            }
            let had = out.len();
            collect(core, &doc.flat_children(n), out);
            // What scrolls can do so with the keyboard, too.
            if out.len() == had && !stop && shown && given.is_none() && scrolls_itself(core, n) {
                out.push((key(0), Stop::One(n)));
            }
        }
    }
    fn walk(core: &Core, nodes: &[NodeId], out: &mut Vec<NodeId>) {
        let mut stops = Vec::new();
        collect(core, nodes, &mut stops);
        stops.sort_by_key(|s| s.0);
        for (_, s) in stops {
            match s {
                Stop::One(n) => out.push(n),
                Stop::Scope(owner, inside) => {
                    out.extend(owner);
                    walk(core, &inside, out);
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(core, core.doc.children(core.doc.page), &mut out);
    out
}

/// What is in a container with a `reading-flow`, in the order that it asks
/// for (CSS Display 4 §4).
fn reading_flow(core: &Core, n: NodeId) -> Option<Vec<NodeId>> {
    use rustium_css::style::{Display, FlexDirection, FlexWrap, WritingMode};
    let s = core.styles.get(n).filter(|s| !s.raw.is_empty())?;
    let flow = s.raw("reading-flow")?.first()?;
    let (flex, grid) = (matches!(s.display, Display::Flex | Display::InlineFlex), matches!(s.display, Display::Grid | Display::InlineGrid));
    let is = |k: &str| flow.is_ident(k);
    let applies = match () {
        _ if is("source-order") => flex || grid || matches!(s.display, Display::Block | Display::InlineBlock | Display::FlowRoot),
        _ if is("flex-visual") || is("flex-flow") => flex,
        _ => grid && (is("grid-rows") || is("grid-columns") || is("grid-order")),
    };
    if !applies {
        return None;
    }
    // Elements without a box give their place to what is in them.
    fn items(core: &Core, n: NodeId, out: &mut Vec<NodeId>) {
        for &c in core.doc.flat_children(n).iter() {
            match core.styles.get(c).map(|s| s.display) {
                Some(Display::Contents) if core.doc.element(c).is_some_and(|e| e.shadow.is_none()) => items(core, c, out),
                Some(_) => out.push(c),
                None => {}
            }
        }
    }
    let mut all = Vec::new();
    items(core, n, &mut all);
    let of = |c: NodeId| core.styles.get(c);
    if !is("source-order") {
        all.sort_by_key(|&c| of(c).map_or(0, |s| s.order));
    }
    let rects = core.rects();
    let vertical = s.text.writing_mode.is_vertical();
    // Where an item starts, along its line and across the lines.
    let place = |c: NodeId| {
        let r = rects.get(&c).copied().unwrap_or_default();
        let right_to_left = matches!(s.text.writing_mode, WritingMode::VerticalRl | WritingMode::SidewaysRl);
        let (along, across) = if vertical { ((r.y0, r.y1), (r.x0, r.x1)) } else { ((r.x0, r.x1), (r.y0, r.y1)) };
        let along = if s.text.rtl { -along.1 } else { along.0 };
        (along, if vertical && right_to_left { -across.1 } else { across.0 })
    };
    if is("grid-rows") {
        all.sort_by(|&a, &b| (place(a).1, place(a).0).partial_cmp(&(place(b).1, place(b).0)).unwrap_or(std::cmp::Ordering::Equal));
    } else if is("grid-columns") {
        all.sort_by(|&a, &b| place(a).partial_cmp(&place(b)).unwrap_or(std::cmp::Ordering::Equal));
    } else if is("flex-visual") {
        // The lines are read from the start, whichever way they are filled.
        let back = matches!(s.flex_direction, FlexDirection::RowReverse | FlexDirection::ColumnReverse);
        let column = matches!(s.flex_direction, FlexDirection::Column | FlexDirection::ColumnReverse);
        let along = |c: NodeId| if column { place(c).1 } else { place(c).0 };
        let mut lines: Vec<Vec<NodeId>> = Vec::new();
        for c in all.drain(..) {
            let goes_on = |l: &Vec<NodeId>| l.last().is_some_and(|&p| if back { along(c) < along(p) } else { along(c) > along(p) });
            match lines.last_mut().filter(|l| s.flex_wrap == FlexWrap::Nowrap || goes_on(l)) {
                Some(l) => l.push(c),
                None => lines.push(vec![c]),
            }
        }
        if back {
            lines.iter_mut().for_each(|l| l.reverse());
        }
        if s.flex_wrap == FlexWrap::WrapReverse {
            lines.reverse();
        }
        all = lines.concat();
    }
    // `reading-order` moves items between the others.
    let given = |c: NodeId| match of(c).and_then(|s| s.raw("reading-order")).and_then(|t| t.first()) {
        Some(rustium_css::tokenizer::Token::Number(v)) => *v as i32,
        _ => 0,
    };
    all.sort_by_key(|&c| given(c));
    Some(all)
}

/// Tab goes to one radio button of a group: the one with the focus, the one
/// that is checked, or the first.
fn radio_stop(core: &Core, n: NodeId) -> bool {
    let doc = &core.doc;
    if !doc.is_html(n, "input") || forms::input_type(doc, n) != "radio" || core.focused == Some(n) {
        return true;
    }
    let group: Vec<NodeId> = crate::validity::radio_group(doc, n).into_iter().filter(|&r| js::is_focusable(core, r) && core.styles.get(r).is_some_and(|s| s.text.visible)).collect();
    if core.focused.is_some_and(|f| group.contains(&f)) {
        return false;
    }
    match group.iter().find(|&&r| doc.is_checked(r)) {
        Some(&on) => on == n,
        None => group.first() == Some(&n),
    }
}

fn focus_next(vm: &mut Vm, back: bool) {
    let core_ = core(vm);
    core_.update();
    let order = tab_stops(core_);
    if !core_.styles.carousels.is_empty() {
        match crate::carousel::next_stop(core_, &order, back) {
            Some((n, None)) => return focus_element(vm, n, true),
            Some((n, Some(p))) => return crate::carousel::focus(vm, (n, p), false),
            None => {}
        }
    }
    let now = core_.focused.and_then(|f| order.iter().position(|&o| o == f));
    // From elsewhere, it goes on from there.
    let from = core_.focused.or(core_.start_at).filter(|&f| now.is_none() && core_.in_page(f));
    let next = match (now, back) {
        (Some(i), false) => Some(i + 1),
        (Some(i), true) => i.checked_sub(1),
        (None, back) => {
            let place = from.map(|f| {
                let all = core_.doc.flat_descendants(core_.doc.page);
                let places: HashMap<NodeId, usize> = all.into_iter().enumerate().map(|(i, n)| (n, i)).collect();
                let at = places.get(&f).copied().unwrap_or(0);
                let after = order.iter().position(|o| places.get(o).is_some_and(|&p| p > at)).unwrap_or(order.len());
                if back { order[..after].iter().rposition(|&o| o != f) } else { Some(after) }
            });
            place.unwrap_or(if back { order.len().checked_sub(1) } else { Some(0) })
        }
    };
    match next.and_then(|i| order.get(i).copied()) {
        Some(n) => {
            focus_element(vm, n, true);
            let core_ = core(vm);
            let end = units(&core_.doc.control_value(n));
            if core_.doc.is_html(n, "input") {
                if let Some(e) = core_.doc.element_mut(n) {
                    e.state.selection = (0, end, 0);
                }
            }
            js::frames::tab_into(vm, n, back);
        }
        None if js::frames::tab_out(vm, back) => {}
        None => {
            set_focus(vm, None);
            core(vm).start_at = None;
        }
    }
}
/// Goes on in the document of a frame that Tab has reached.
pub(crate) fn enter_frame(vm: &mut Vm, back: bool) {
    let core_ = core(vm);
    core_.focused = None;
    core_.start_at = None;
    focus_next(vm, back);
}
pub(crate) fn leave_frame(vm: &mut Vm, back: bool) {
    focus_next(vm, back);
}

// ---- keys --------------------------------------------------------------

/// The number that `keyCode` has for a key.
fn key_code(k: &Key) -> u32 {
    let c = k.code.as_str();
    if let Some(l) = c.strip_prefix("Key").and_then(|l| l.bytes().next()) {
        return l as u32;
    }
    if let Some(d) = c.strip_prefix("Digit").and_then(|l| l.bytes().next()) {
        return d as u32;
    }
    if let Some(n) = c.strip_prefix("Numpad").and_then(|l| l.parse::<u32>().ok()) {
        return 96 + n;
    }
    if let Some(n) = k.key.strip_prefix('F').and_then(|l| l.parse::<u32>().ok()) {
        return 111 + n;
    }
    match if c.is_empty() { k.key.as_str() } else { c } {
        "Backspace" => 8,
        "Tab" => 9,
        "Enter" | "NumpadEnter" => 13,
        "ShiftLeft" | "ShiftRight" | "Shift" => 16,
        "ControlLeft" | "ControlRight" | "Control" => 17,
        "AltLeft" | "AltRight" | "Alt" => 18,
        "Pause" => 19,
        "CapsLock" => 20,
        "Escape" => 27,
        "Space" | " " => 32,
        "PageUp" => 33,
        "PageDown" => 34,
        "End" => 35,
        "Home" => 36,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Insert" => 45,
        "Delete" => 46,
        "MetaLeft" | "Meta" => 91,
        "NumpadMultiply" => 106,
        "NumpadAdd" => 107,
        "NumpadSubtract" => 109,
        "NumpadDecimal" => 110,
        "NumpadDivide" => 111,
        "Semicolon" => 186,
        "Equal" => 187,
        "Comma" => 188,
        "Minus" => 189,
        "Period" => 190,
        "Slash" => 191,
        "Backquote" => 192,
        "BracketLeft" => 219,
        "Backslash" => 220,
        "BracketRight" => 221,
        "Quote" => 222,
        _ => 0,
    }
}

fn key_event(vm: &mut Vm, kind: &str, k: &Key, m: Modifiers) -> bool {
    let core_ = core(vm);
    let Some(n) = core_.focused.or_else(|| core_.doc.find_html("body")).or(core_.doc.document_element()) else { return true };
    if !is_listened(vm, kind) {
        unheard(vm, kind, n, true, Some(&k.code));
        return true;
    }
    let mark = vm.mark();
    let char_code = if kind == "keypress" { k.text.as_ref().and_then(|t| t.chars().next()).map_or(0, |c| c as u32) } else { 0 };
    let number = if kind == "keypress" { char_code } else { key_code(k) };
    let (key, code) = (vm.new_str(k.key.as_str()), vm.new_str(k.code.as_str()));
    let location = match k.code.as_str() {
        c if c.starts_with("Numpad") => 3.0,
        "ShiftLeft" | "ControlLeft" | "AltLeft" | "MetaLeft" => 1.0,
        "ShiftRight" | "ControlRight" | "AltRight" | "MetaRight" => 2.0,
        _ => 0.0,
    };
    let fields = [
        ("view", Value::Obj(vm.global_this)),
        ("key", key),
        ("code", code),
        ("location", Value::Num(location)),
        ("ctrlKey", Value::Bool(m.ctrl)),
        ("shiftKey", Value::Bool(m.shift)),
        ("altKey", Value::Bool(m.alt)),
        ("metaKey", Value::Bool(m.meta)),
        ("repeat", Value::Bool(k.repeat)),
        ("charCode", Value::Num(char_code as f64)),
        ("keyCode", Value::Num(number as f64)),
        ("which", Value::Num(number as f64)),
    ];
    let e = new_event(vm, c::KEYBOARD_EVENT, kind, true, true, &fields);
    let r = fire(vm, Target::Node(n), e);
    checkpoint(vm);
    vm.release(mark);
    r
}

/// Presses a key. Returns true if the page has used it.
pub(crate) fn key_down(vm: &mut Vm, k: &Key, m: Modifiers) -> bool {
    act_on_key(vm, k, m) || !m.ctrl && !m.alt && !m.meta && core(vm).scroll_by_key(&k.key, m.shift)
}
fn act_on_key(vm: &mut Vm, k: &Key, m: Modifiers) -> bool {
    if crate::popup::key_down(vm, k) {
        return true;
    }
    core(vm).by_pointer &= matches!(k.key.as_str(), "Shift" | "Control" | "Alt" | "Meta");
    let go_on = key_event(vm, "keydown", k, m);
    if k.key == "Escape" {
        crate::picker::leave_closed(vm);
    }
    if !go_on {
        return true;
    }
    if k.key == "Escape" {
        let closed = js::frames::told(vm, "closeRequest", &[]);
        crate::picker::leave_closed(vm);
        checkpoint(vm);
        if vm.truthy(closed) {
            return true;
        }
    }
    if k.key == "Tab" && !m.ctrl && !m.alt {
        if crate::picker::key_in_picker(vm, k, m) {
            return true;
        }
        focus_next(vm, m.shift);
        return true;
    }
    if matches!(k.key.as_str(), "Enter" | " ") && crate::picker::key_in_picker(vm, k, m) {
        return true;
    }
    if crate::carousel::key(vm, &k.key) {
        return true;
    }
    let command = m.ctrl && !m.alt || m.meta;
    let typed = k.text.as_deref().filter(|_| !command);
    if (typed.is_some_and(|t| !t.chars().all(char::is_control)) || k.key == "Enter") && !key_event(vm, "keypress", k, m) {
        return true;
    }
    if let Some(s) = shortcut(k, m) {
        let core_ = core(vm);
        let field = core_.focused.filter(|&n| forms::is_text_field(&core_.doc, n));
        let edits = core_.focused.or(core_.doc.document_element()).is_some_and(|n| is_editable(core_, n));
        match s {
            Shortcut::Clip(kind) => {
                let mark = vm.mark();
                let kind = vm.new_str(kind);
                if let Err(e) = js::hosted(vm, "clipKey", &[kind]) {
                    js::report(vm, e);
                }
                checkpoint(vm);
                vm.release(mark);
                return true;
            }
            Shortcut::Edit(what) if field.is_some() && !what.starts_with("format") => {
                field_edit(vm, what, "");
                return true;
            }
            Shortcut::Edit(what) if field.is_none() && (edits || what == "selectAll") => {
                edit_content(vm, what, "");
                return true;
            }
            _ => {}
        }
    }
    let core_ = core(vm);
    let Some(n) = core_.focused.or(core_.doc.document_element().filter(|_| core_.design)) else { return false };
    if !forms::is_text_field(&core_.doc, n) && crate::picker::key_in_picker(vm, k, m) {
        return true;
    }
    let core_ = core(vm);
    if forms::is_text_field(&core_.doc, n) {
        return field_key(vm, n, k, m, typed);
    }
    let doc = &core_.doc;
    if doc.is_html(n, "select") {
        return !doc.is_list_box(n) && crate::picker::key_on_select(vm, n, k, m);
    }
    if is_editable(core_, n) {
        let (what, text) = match k.key.as_str() {
            "Enter" => (if m.shift { "insertLineBreak" } else { "insertParagraph" }, String::new()),
            "Backspace" if m.ctrl => ("deleteWordBackward", String::new()),
            "Delete" if m.ctrl => ("deleteWordForward", String::new()),
            "Backspace" => ("deleteContentBackward", String::new()),
            "Delete" => ("deleteContentForward", String::new()),
            "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End" => ("move", format!("{}{}{}", k.key, if m.shift { "+" } else { "" }, if m.ctrl { "*" } else { "" })),
            _ => match typed.filter(|t| !t.chars().all(char::is_control)) {
                Some(t) => ("insertText", t.to_string()),
                None => return false,
            },
        };
        edit_content(vm, what, &text);
        return true;
    }
    let is_box = doc.is_html(n, "input") && matches!(forms::input_type(doc, n).as_str(), "checkbox" | "radio");
    let is_button = doc.is_html(n, "button") || doc.is_html(n, "summary") || (doc.is_html(n, "input") && !is_box);
    match k.key.as_str() {
        "Enter" if is_box => implicit_submit(vm, n),
        "Enter" if has_activation(core_, n) => click_as(vm, n, true),
        " " if is_box || is_button => click_as(vm, n, true),
        "Escape" => {
            set_focus(vm, None);
            return false;
        }
        _ => return false,
    }
    true
}
pub(crate) fn key_up(vm: &mut Vm, k: &Key, m: Modifiers) {
    key_event(vm, "keyup", k, m);
}

fn edit_content(vm: &mut Vm, what: &str, text: &str) {
    let mark = vm.mark();
    let (w, t) = (vm.new_str(what), vm.new_str(text));
    if let Err(e) = js::hosted(vm, "editContent", &[w, t]) {
        js::report(vm, e);
    }
    checkpoint(vm);
    vm.release(mark);
}

/// Enter in a field presses the form's first submit button.
fn implicit_submit(vm: &mut Vm, n: NodeId) {
    commit(vm);
    let doc = &core(vm).doc;
    let Some(form) = forms::form_of(doc, n) else { return };
    let button = doc.around(form).into_iter().find(|&b| submits(doc, b) && forms::form_of(doc, b) == Some(form));
    match button {
        Some(b) if is_disabled(doc, b) => {}
        Some(b) => click_as(vm, b, true),
        None => {
            // Several fields need a button.
            let fields = js::html::form_elements(core(vm), form).into_iter().filter(|&f| {
                let doc = &core(vm).doc;
                doc.is_html(f, "input")
                    && !matches!(forms::input_type(doc, f).as_str(), "hidden" | "range" | "color" | "checkbox" | "radio" | "file" | "submit" | "image" | "reset" | "button")
            });
            if fields.count() <= 1 {
                submit_form(vm, form, None);
            }
        }
    }
}

/// Where a word ends in a direction.
fn word(v: &[u16], mut at: usize, back: bool) -> usize {
    let is_word = |i: usize| char::from_u32(v[i] as u32).is_none_or(char::is_alphanumeric);
    if back {
        while at > 0 && !is_word(at - 1) {
            at -= 1;
        }
        while at > 0 && is_word(at - 1) {
            at -= 1;
        }
    } else {
        while at < v.len() && is_word(at) {
            at += 1;
        }
        while at < v.len() && !is_word(at) {
            at += 1;
        }
    }
    at
}

/// A key in a text field.
fn field_key(vm: &mut Vm, n: NodeId, k: &Key, m: Modifiers, typed: Option<&str>) -> bool {
    let core_ = core(vm);
    let v: Vec<u16> = core_.doc.control_value(n).encode_utf16().collect();
    let len = v.len() as u32;
    let area = core_.doc.is_html(n, "textarea");
    let (s, e, d) = core_.doc.element(n).map_or((0, 0, 0), |x| x.state.selection);
    let (s, e) = (s.min(len), e.min(len));
    // The end that moves, and the one that stays.
    let (head, anchor) = if d == 2 { (s, e) } else { (e, s) };
    let pair = |i: usize| v.get(i).is_some_and(|u| (0xdc00..0xe000).contains(u));
    let left = |i: u32| if i == 0 { 0 } else if pair(i as usize - 1) { i.saturating_sub(2) } else { i - 1 };
    let right = |i: u32| (i + if pair(i as usize + 1) { 2 } else { 1 }).min(len);
    let line_start = |i: u32| v[..i as usize].iter().rposition(|&u| u == 10).map_or(0, |p| p as u32 + 1);
    let line_end = |i: u32| v[i as usize..].iter().position(|&u| u == 10).map_or(len, |p| i + p as u32);
    let to = match k.key.as_str() {
        "ArrowLeft" if m.ctrl => word(&v, head as usize, true) as u32,
        "ArrowRight" if m.ctrl => word(&v, head as usize, false) as u32,
        "ArrowLeft" if s != e && !m.shift => s,
        "ArrowRight" if s != e && !m.shift => e,
        "ArrowLeft" => left(head),
        "ArrowRight" => right(head),
        "Home" if m.ctrl => 0,
        "End" if m.ctrl => len,
        "Home" => line_start(head),
        "End" => line_end(head),
        "ArrowUp" | "ArrowDown" if !area && forms::input_type(&core_.doc, n) == "number" => {
            let e = js::wrap(vm, n);
            if let Err(e) = js::hosted(vm, "stepField", &[e, Value::Bool(k.key == "ArrowUp")]) {
                js::report(vm, e);
            }
            checkpoint(vm);
            return true;
        }
        "ArrowUp" if area => {
            let l = line_start(head);
            if l == 0 { 0 } else { (line_start(l - 1) + head - l).min(l - 1) }
        }
        "ArrowDown" if area => {
            let next = line_end(head);
            if next == len { len } else { (next + 1 + head - line_start(head)).min(line_end(next + 1)) }
        }
        "Backspace" => {
            let from = if s != e { s } else if m.ctrl { word(&v, s as usize, true) as u32 } else { left(s) };
            let what = if m.ctrl && s == e { "deleteWordBackward" } else { "deleteContentBackward" };
            edit(vm, n, from, e, "", what);
            return true;
        }
        "Delete" => {
            let end = if s != e { e } else if m.ctrl { word(&v, e as usize, false) as u32 } else { right(e) };
            let what = if m.ctrl && s == e { "deleteWordForward" } else { "deleteContentForward" };
            edit(vm, n, s, end, "", what);
            return true;
        }
        "Enter" if area => {
            edit(vm, n, s, e, "\n", "insertLineBreak");
            return true;
        }
        "Enter" => {
            implicit_submit(vm, n);
            return true;
        }
        "Escape" => {
            set_focus(vm, None);
            return false;
        }
        "a" | "A" if m.ctrl && !m.alt => {
            core_.select_text(n, 0, len, 0);
            return true;
        }
        _ => match typed.filter(|t| !t.chars().all(char::is_control)) {
            Some(t) => {
                edit(vm, n, s, e, t, "insertText");
                return true;
            }
            None => return false,
        },
    };
    let fixed = if m.shift { anchor } else { to };
    core_.select_text(n, fixed.min(to), fixed.max(to), if to < fixed { 2 } else { 0 });
    true
}

/// Types or pastes text.
pub(crate) fn type_text(vm: &mut Vm, text: &str, what: &str) {
    let core_ = core(vm);
    let Some(n) = core_.focused else { return };
    if !forms::is_text_field(&core_.doc, n) {
        if is_editable(core_, n) {
            edit_content(vm, what, text);
        }
        return;
    }
    let area = core_.doc.is_html(n, "textarea");
    let text: String = text.replace("\r\n", "\n").chars().filter(|&c| !c.is_control() || (area && matches!(c, '\n' | '\t'))).collect();
    let (s, e, _) = core_.doc.element(n).map_or((0, 0, 0), |x| x.state.selection);
    edit(vm, n, s, e, &text, what);
}

/// Whether a text can go on to be a number.
fn starts_number(s: &str) -> bool {
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let (m, e) = s.split_once(['e', 'E']).map_or((s, ""), |(m, e)| (m, e));
    let m = m.strip_prefix(['-', '+']).unwrap_or(m);
    let (whole, part) = m.split_once('.').unwrap_or((m, ""));
    digits(whole) && digits(part) && digits(e.strip_prefix(['-', '+']).unwrap_or(e))
}
/// Replaces a part of what a field holds, on behalf of the user.
fn edit(vm: &mut Vm, n: NodeId, from: u32, to: u32, text: &str, what: &str) {
    if from == to && text.is_empty() || !input_event(vm, n, "beforeinput", what, text, true) {
        return;
    }
    let core_ = core(vm);
    let v = core_.doc.control_value(n);
    let len = units(&v);
    let (from, to) = (from.min(len), to.min(len));
    let max = core_.doc.attr(n, "maxlength").and_then(|m| m.trim().parse::<u32>().ok());
    let room = max.map_or(u32::MAX, |m| m.saturating_sub(len - (to - from)));
    let mut text = &text[..js::byte_at(text, room)];
    let kept;
    if forms::input_type(&core_.doc, n) == "number" && core_.doc.is_html(n, "input") {
        // Only what may become a number can be typed.
        let (before, after) = (&v[..js::byte_at(&v, from)], &v[js::byte_at(&v, to)..]);
        kept = text.chars().fold(String::new(), |s, c| {
            let new = format!("{s}{c}");
            if starts_number(&format!("{before}{new}{after}")) { new } else { s }
        });
        if kept.is_empty() && !text.is_empty() {
            return;
        }
        text = &kept;
    }
    let new = format!("{}{text}{}", &v[..js::byte_at(&v, from)], &v[js::byte_at(&v, to)..]);
    let was = core_.doc.element(n).map_or((0, 0, 0), |e| e.state.selection);
    let caret = from + units(text);
    let typed = what == "insertText";
    let h = core_.histories.entry(n).or_default();
    if h.now.0 != v {
        *h = FieldHistory::default();
    }
    // Text that is typed in one go is taken back in one go.
    if !(typed && h.now.2 && from == to && h.now.1 == from && !h.undo.is_empty()) {
        h.undo.push((v, was));
    }
    h.redo.clear();
    h.now = (new.clone(), caret, typed);
    forms::set_value(&mut core_.doc, n, &new);
    if let Some(e) = core_.doc.element_mut(n) {
        e.state.selection = (caret, caret, 0);
    }
    core_.field_selection_moved(n);
    core_.pointer.edited = true;
    core_.control_changed(n);
    input_event(vm, n, "input", what, text, false);
}
/// Tells the page that the user changes a field. Returns whether it may be.
fn input_event(vm: &mut Vm, n: NodeId, kind: &str, what: &str, text: &str, cancelable: bool) -> bool {
    if !is_listened(vm, kind) {
        return true;
    }
    let mark = vm.mark();
    let data = if text.is_empty() || text == "\n" { Value::Null } else { vm.new_str(text) };
    vm.keep(data);
    let what = vm.new_str(what);
    let view = Value::Obj(vm.global_this);
    let e = new_event(vm, c::INPUT_EVENT, kind, true, cancelable, &[("data", data), ("inputType", what), ("view", view)]);
    let r = fire(vm, Target::Node(n), e);
    checkpoint(vm);
    vm.release(mark);
    r
}

impl Core {
    /// The caret or the selection in a field is somewhere else.
    pub(crate) fn field_selection_moved(&mut self, n: NodeId) {
        let pending = |t: &Task| matches!(t, Task::Event { target: Some(t), kind: "selectionchange", .. } if *t == n);
        if self.scripting && !self.tasks.iter().any(pending) {
            self.tasks.push_back(Task::Event { target: Some(n), kind: "selectionchange", bubbles: true });
        }
    }
    fn select_text(&mut self, n: NodeId, from: u32, to: u32, direction: u8) {
        let Some(e) = self.doc.element_mut(n) else { return };
        let new = (from, to, direction);
        if std::mem::replace(&mut e.state.selection, new) != new {
            if from != to {
                self.tasks.push_back(Task::Event { target: Some(n), kind: "select", bubbles: true });
            }
            self.field_selection_moved(n);
        }
    }

    /// Puts the caret of a field where it was clicked. Two clicks select a
    /// word, three everything.
    fn place_caret(&mut self, n: NodeId, x: f32, y: f32, clicks: u32) {
        if !forms::is_text_field(&self.doc, n) {
            return;
        }
        let v: Vec<u16> = self.doc.control_value(n).encode_utf16().collect();
        let at = self.field_place(n, x, y).min(v.len());
        let (from, to) = match clicks {
            1 => (at, at),
            2 => word_around(&v, at),
            _ => (0, v.len()),
        };
        self.select_text(n, from as u32, to as u32, 0);
    }
    /// The place in a field's text that is closest to a point.
    pub(crate) fn field_place(&mut self, n: NodeId, x: f32, y: f32) -> usize {
        self.update();
        let (px, py) = self.scroll.page;
        let places = self.caret_places(n);
        let distance = |r: &rustium_paint::Rect| {
            let dy = if y + py < r.y0 { r.y0 - y - py } else { (y + py - r.y1).max(0.0) };
            dy * 1000.0 + (r.x0 - x - px).abs()
        };
        places.iter().enumerate().min_by(|a, b| distance(a.1).total_cmp(&distance(b.1))).map_or(0, |p| p.0)
    }

    /// Whether what is typed goes into the page.
    pub fn is_editing(&self) -> bool {
        self.focused.is_some_and(|n| forms::is_text_field(&self.doc, n) || is_editable(self, n))
    }
    /// The selected text of the focused field.
    pub fn selected_field_text(&self) -> Option<String> {
        let n = self.focused.filter(|&n| forms::is_text_field(&self.doc, n) && forms::input_type(&self.doc, n) != "password")?;
        let v = self.doc.control_value(n);
        let (s, e, _) = self.doc.element(n)?.state.selection;
        Some(v[js::byte_at(&v, s)..js::byte_at(&v, e)].to_string()).filter(|t| !t.is_empty())
    }
}
