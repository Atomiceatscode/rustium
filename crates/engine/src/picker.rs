//! Selects with `appearance: base-select`. Their options are shown by a
//! popover in a shadow tree of the engine, which `::picker(select)` stands for.

use crate::core::{After, Core, Dirty};
use crate::interact::{fire_input, set_focus, Key, Modifiers};
use crate::js::{self, checkpoint, core, fire_simple, wrap, Align, Target};
use rustium_css::selector::{is_disabled, PICKER};
use rustium_css::style::{BOTTOM, TOP};
use rustium_dom::{Attribute, Document, Namespace, NodeData, NodeId, Shadow, BASE_PICKER, BASE_SELECT, PICKING};
use rustium_js::heap::Value;
use rustium_js::vm::{Job, Vm};
use rustium_dom::quick::HashMap;

impl Core {
    /// Gives selects whose look has changed the shadow tree that they need,
    /// or takes it away. Returns whether styles have to be worked out again.
    pub(crate) fn switch_pickers(&mut self) -> bool {
        let mut list = std::mem::take(&mut self.styles.switched);
        list.sort();
        list.dedup();
        for &s in &list {
            let open = self.doc.looks(s, PICKING);
            if let Some(p) = self.doc.picker(s).filter(|_| open && !self.doc.looks(s, BASE_SELECT | BASE_PICKER)) {
                self.hide_picker(p);
            }
            self.fit_picker(s, false);
        }
        !list.is_empty()
    }

    /// Closes a picker without asking anyone.
    fn hide_picker(&mut self, p: NodeId) {
        self.doc.set_layer(p, 0);
        self.after.push_back(After::Layer(p, true));
        self.mark(Dirty::Style);
    }

    /// The same for one select, which may have become a list box. `asked` is
    /// for scripts that want the style of the picker in any case.
    pub(crate) fn fit_picker(&mut self, s: NodeId, asked: bool) {
        let wants = (self.doc.looks(s, BASE_SELECT) || asked || self.doc.picker(s).is_some()) && !self.doc.is_list_box(s);
        let has = self.doc.picker(s);
        if self.doc.looks(s, BASE_SELECT) && self.doc.is_list_box(s) {
            self.doc.set_look(s, BASE_PICKER, true);
        }
        if wants == has.is_some() {
            return;
        }
        if let Some(p) = has {
            self.hide_picker(p);
            if let Some(e) = self.doc.element_mut(s) {
                e.shadow = None;
            }
        } else {
            let root = self.doc.attach_shadow(Shadow {
                host: s,
                open: false,
                delegates_focus: false,
                manual_slots: false,
                clonable: false,
                serializable: false,
                declared: false,
                no_registry: false,
                reference: None,
            });
            let mut add = |parent, name: &str, attrs: &[(&str, &str)]| {
                let attrs = attrs.iter().map(|a| Attribute::new(a.0, a.1)).collect();
                let n = self.doc.create_element(Namespace::Html, name, attrs);
                self.doc.append(parent, n);
                n
            };
            let button = add(root, "slot", &[]);
            add(button, "div", &[("part", "-rustium-label")]);
            let picker = add(root, "div", &[("part", PICKER), ("popover", "auto")]);
            add(picker, "slot", &[]);
        }
        self.mark(Dirty::Style);
    }

    /// Where the selects of the open pickers are in the viewport.
    pub(crate) fn picker_places(&self) -> HashMap<NodeId, [f32; 4]> {
        let mut out = HashMap::default();
        let (sx, sy) = self.scroll.page;
        for &p in &self.doc.top_layer {
            let Some(s) = self.doc.picker_of(p) else { continue };
            self.rects.replace(None);
            if let Some(r) = self.rects().get(&s) {
                out.insert(p, [r.x0 - sx, r.y0 - sy, r.x1 - sx, r.y1 - sy]);
            }
        }
        out
    }

    /// The select that a node is shown in, and whether in its picker.
    pub(crate) fn select_around(&self, n: NodeId) -> Option<(NodeId, bool)> {
        let mut inside = false;
        for a in self.ancestors(Some(n)) {
            inside |= self.doc.picker_of(a).is_some();
            if self.doc.is_html(a, "select") {
                return Some((a, inside));
            }
        }
        None
    }
    fn option_around(&self, n: NodeId) -> Option<NodeId> {
        self.ancestors(Some(n)).into_iter().find(|&a| self.doc.is_html(a, "option"))
    }

    /// The options of an open picker that can be picked and are visible.
    fn choices(&self, select: NodeId) -> Vec<NodeId> {
        let rects = self.rects();
        let seen = |o: &NodeId| rects.contains_key(o) && self.styles.get(*o).is_some_and(|s| s.text.visible);
        self.doc.options(select).into_iter().filter(|&o| !is_disabled(&self.doc, o)).filter(seen).collect()
    }

    /// Whether a select is a list box with `appearance: base-select`.
    pub(crate) fn is_base_list(&self, n: NodeId) -> bool {
        self.doc.looks(n, BASE_SELECT) && self.doc.is_list_box(n)
    }
    /// Tab goes to one option of such a list: the one with the focus, the
    /// first that is selected, or the first.
    pub(crate) fn is_list_stop(&self, n: NodeId) -> bool {
        if !self.doc.is_html(n, "option") {
            return true;
        }
        let Some(s) = self.doc.parent(n).and_then(|p| self.doc.select_around(p)).filter(|&s| self.is_base_list(s)) else { return true };
        let all = self.choices(s);
        let focused = self.focused.filter(|f| all.contains(f));
        let stop = focused.or_else(|| all.iter().copied().find(|&o| self.doc.is_checked(o)));
        stop.or(all.first().copied()) == Some(n)
    }

    /// Whether there is more than options to use in a picker, so that Tab goes
    /// around in it.
    fn is_dialog(&self, select: NodeId) -> Option<NodeId> {
        let p = self.doc.picker(select)?;
        let other = |&n: &NodeId| !self.doc.is_html(n, "option") && js::is_focusable(self, n) && self.styles.get(n).is_some();
        self.doc.flat_descendants(p).into_iter().filter(|&n| n != p).find(other)
    }
}

fn hosted(vm: &mut Vm, name: &str, n: NodeId, more: bool) {
    let mark = vm.mark();
    let n = wrap(vm, n);
    if let Err(e) = js::hosted(vm, name, &[n, Value::Bool(more)]) {
        js::report(vm, e);
    }
    checkpoint(vm);
    vm.release(mark);
}

/// Shows the options of a drop-down, if it can be used.
pub(crate) fn open(vm: &mut Vm, select: NodeId) -> bool {
    let core_ = core(vm);
    core_.update();
    if !core_.doc.looks(select, BASE_SELECT | BASE_PICKER) || core_.doc.is_list_box(select) {
        return crate::popup::open(vm, select);
    }
    if is_disabled(&core_.doc, select) || core_.doc.looks(select, PICKING) || core_.element_rect(select).is_none() {
        return false;
    }
    let Some(p) = core_.doc.picker(select) else { return false };
    hosted(vm, "openPicker", p, false);
    let core_ = core(vm);
    if !core_.doc.looks(select, PICKING) {
        return false;
    }
    core_.update();
    let all = core_.choices(select);
    let shown = core_.doc.selected_option(select).filter(|o| all.contains(o));
    let to = core_.is_dialog(select).or(shown).or(all.first().copied());
    if let Some(o) = to {
        js::scroll_into_view(core_, o, Align::Center, Align::Nearest, crate::glide::Pace::Instant, true);
        set_focus(vm, Some(o));
    }
    true
}

/// Hides the picker of a select. The focus goes back to the select.
pub(crate) fn close(vm: &mut Vm, select: NodeId) {
    let Some(p) = core(vm).doc.picker(select) else { return };
    hosted(vm, "closePicker", p, false);
    let core_ = core(vm);
    let inside = core_.focused.is_some_and(|f| core_.ancestors(Some(f)).contains(&p));
    if inside && core_.in_page(select) {
        set_focus(vm, Some(select));
    }
}

fn pick(vm: &mut Vm, select: NodeId, option: NodeId) {
    let core_ = core(vm);
    let Some(i) = core_.doc.options(select).iter().position(|&o| o == option) else { return };
    if is_disabled(&core_.doc, option) {
        return;
    }
    let was = js::selected_index(core_, select);
    let value = usize::try_from(was).ok().map(|w| core_.doc.option_value(core_.doc.options(select)[w]));
    js::select_index(core_, select, i as i32);
    show_selected(vm, select);
    if value.is_none_or(|v| v != core(vm).doc.option_value(option)) {
        fire_input(vm, select);
        fire_simple(vm, Target::Node(select), "change", true, false);
        checkpoint(vm);
    }
    close(vm, select);
}

/// Chooses an option of a list box, or no longer.
fn toggle(vm: &mut Vm, select: NodeId, option: NodeId) {
    let core_ = core(vm);
    if core_.doc.attr(select, "multiple").is_none() && core_.doc.is_checked(option) {
        js::select_index(core_, select, -1);
        show_selected(vm, select);
        fire_input(vm, select);
        fire_simple(vm, Target::Node(select), "change", true, false);
        checkpoint(vm);
    } else {
        crate::popup::pick_in_list(vm, select, option, true);
    }
}

/// Gives a select the focus that was in its picker, which someone has closed.
pub(crate) fn leave_closed(vm: &mut Vm) {
    let core_ = core(vm);
    let Some((s, true)) = core_.focused.and_then(|f| core_.select_around(f)) else { return };
    if !core_.doc.looks(s, PICKING) {
        set_focus(vm, Some(s));
    }
}

/// Whether pressing a button on `n` opens a picker, which gets the focus then.
pub(crate) fn would_open(core: &Core, n: NodeId) -> bool {
    let bits = BASE_SELECT | BASE_PICKER;
    core.select_around(n).is_some_and(|(s, inside)| {
        !inside && core.doc.looks(s, bits) && !core.doc.looks(s, PICKING) && !core.doc.is_list_box(s) && !is_disabled(&core.doc, s)
    })
}
/// A button went down on a drop-down or in its picker.
pub(crate) fn mouse_down(vm: &mut Vm, n: NodeId, x: f32, y: f32) -> bool {
    let core_ = core(vm);
    let Some((s, inside)) = core_.select_around(n) else { return false };
    core_.pointer.opened = None;
    if inside {
        return core_.option_around(n).is_some();
    }
    if core_.doc.looks(s, BASE_SELECT | BASE_PICKER | PICKING) {
        close(vm, s);
    } else if open(vm, s) {
        core(vm).pointer.opened = Some((x, y));
    }
    true
}
/// A button came up. Whoever drags to an option picks it, but not if the
/// option has just appeared under the pointer.
pub(crate) fn mouse_up(vm: &mut Vm, n: NodeId, x: f32, y: f32) {
    let core_ = core(vm);
    let from = core_.pointer.opened.take();
    if from.is_some_and(|(a, b)| (a - x).abs() < 5.0 && (b - y).abs() < 5.0) {
        return;
    }
    let Some((s, true)) = core_.select_around(n) else { return };
    let Some(o) = core_.option_around(n).filter(|_| core_.doc.looks(s, PICKING)) else { return };
    pick(vm, s, o);
}

/// Which way an arrow key goes along the options, and whether that is the way
/// that they are in.
fn direction(core: &mut Core, n: NodeId, key: &str) -> Option<(i32, bool)> {
    let mode = js::css::computed(core, n, None, "writing-mode");
    let (next, back, across) = match mode.as_str() {
        "vertical-lr" | "sideways-lr" => ("ArrowRight", "ArrowLeft", true),
        "vertical-rl" | "sideways-rl" => ("ArrowLeft", "ArrowRight", true),
        _ => ("ArrowDown", "ArrowUp", false),
    };
    Some(match key {
        k if k == next => (1, true),
        k if k == back => (-1, true),
        "ArrowDown" => (1, true),
        "ArrowUp" => (-1, true),
        "ArrowRight" => (1, across),
        "ArrowLeft" => (-1, across),
        _ => return None,
    })
}

/// What is found by typing: the next option that starts with a character, or
/// with all that were typed quickly one after another.
fn typed(core: &mut Core, select: NodeId, options: &[NodeId], at: Option<usize>, t: &str) -> Option<NodeId> {
    let now = std::time::Instant::now();
    if core.typing.1.replace((now, select)).is_none_or(|(before, s)| s != select || now - before > std::time::Duration::from_secs(1)) {
        core.typing.0.clear();
    }
    core.typing.0.push_str(&t.to_lowercase());
    let mut t = core.typing.0.clone();
    if t.chars().all(|c| t.starts_with(c)) {
        t.truncate(t.chars().next().map_or(0, char::len_utf8));
    }
    let n = options.len();
    let first = at.map_or(0, |i| if t.chars().count() > 1 { i } else { i + 1 });
    (0..n).map(|i| options[(first + i) % n]).find(|&o| {
        let label = core.doc.attr(o, "label").filter(|l| !l.is_empty()).map_or_else(|| core.doc.option_text(o), str::to_string);
        label.trim_start().to_lowercase().starts_with(&t)
    })
}

/// A key was pressed in an open picker, which may use it.
pub(crate) fn key_in_picker(vm: &mut Vm, k: &Key, m: Modifiers) -> bool {
    let core_ = core(vm);
    let Some(n) = core_.focused else { return false };
    let Some((s, inside)) = core_.select_around(n) else { return false };
    let list = core_.is_base_list(s);
    if !list && !(inside && core_.doc.looks(s, PICKING)) {
        return false;
    }
    core_.update();
    let own = core_.option_around(n);
    let all = core_.choices(s);
    let at = own.and_then(|o| all.iter().position(|&a| a == o));
    let to = match k.key.as_str() {
        "Enter" | " " if own.is_some() && list => {
            toggle(vm, s, own.unwrap_or(n));
            return true;
        }
        "Tab" if list => return false,
        "Enter" | " " if own.is_some() => {
            pick(vm, s, own.unwrap_or(n));
            return true;
        }
        "Tab" if core_.is_dialog(s).is_none() => {
            close(vm, s);
            return true;
        }
        "ArrowDown" | "ArrowUp" | "ArrowLeft" | "ArrowRight" => {
            let Some((step, true)) = direction(core_, s, &k.key) else { return true };
            match at {
                Some(i) => i.checked_add_signed(step as isize).and_then(|i| all.get(i).copied()),
                // From something else to the option after or before it.
                None => {
                    let order: Vec<NodeId> = core_.doc.picker(s).map(|p| core_.doc.flat_descendants(p)).unwrap_or_default();
                    let here = order.iter().position(|&a| a == n).unwrap_or(0);
                    let place = |o: &&NodeId| order.iter().position(|a| a == *o).is_some_and(|p| if step > 0 { p > here } else { p < here });
                    if step > 0 { all.iter().find(place) } else { all.iter().rfind(place) }.copied()
                }
            }
        }
        "Home" => all.first().copied(),
        "End" => all.last().copied(),
        "PageDown" | "PageUp" => page_step(core_, s, &all, at.unwrap_or(0), k.key == "PageDown"),
        t if t != " " && t.chars().count() == 1 && !m.ctrl && !m.meta && !m.alt => {
            if own.is_none() {
                return false;
            }
            typed(core_, s, &all, at, t)
        }
        _ => return false,
    };
    if let Some(o) = to.filter(|&o| Some(o) != own) {
        set_focus(vm, Some(o));
        js::scroll_into_view(core(vm), o, Align::Nearest, Align::Nearest, crate::glide::Pace::Instant, true);
    }
    true
}

/// The option at the end of what can be seen, or one page further.
fn page_step(core: &Core, select: NodeId, all: &[NodeId], at: usize, down: bool) -> Option<NodeId> {
    let p = core.doc.picker(select).unwrap_or(select);
    let rects = core.rects();
    let r = rects.get(&p)?;
    let style = core.styles.get(p)?;
    let (top, bottom) = (r.y0 + style.border(TOP), r.y1 - style.border(BOTTOM));
    let rect = |i: usize| rects.get(&all[i]);
    let seen = |i: usize| rect(i).is_some_and(|o| o.y0 >= top - 1.0 && o.y1 <= bottom + 1.0);
    let edge = if down { (0..all.len()).rev().find(|&i| seen(i)) } else { (0..all.len()).find(|&i| seen(i)) }?;
    if if down { edge > at } else { edge < at } {
        return Some(all[edge]);
    }
    let from = rect(at)?;
    let page = bottom - top;
    let fits = |i: usize| rect(i).is_some_and(|o| if down { o.y1 <= from.y0 + page } else { o.y0 >= from.y1 - page });
    let far = if down { (at + 1..all.len()).take_while(|&i| fits(i)).last() } else { (0..at).rev().take_while(|&i| fits(i)).last() };
    let next = if down { (at + 1).min(all.len() - 1) } else { at.saturating_sub(1) };
    Some(all[far.unwrap_or(next)])
}

/// A key was pressed on a drop-down that is closed.
pub(crate) fn key_on_select(vm: &mut Vm, s: NodeId, k: &Key, m: Modifiers) -> bool {
    let core_ = core(vm);
    let base = core_.doc.looks(s, BASE_SELECT | BASE_PICKER) && !core_.doc.is_list_box(s);
    let options = core_.doc.options(s);
    let usable: Vec<NodeId> = options.iter().copied().filter(|&o| !is_disabled(&core_.doc, o)).collect();
    let now = core_.doc.selected_option(s).and_then(|o| usable.iter().position(|&u| u == o));
    let key = k.key.as_str();
    let to = match key {
        " " | "Enter" | "F4" => {
            open(vm, s);
            return true;
        }
        "ArrowDown" | "ArrowUp" | "ArrowLeft" | "ArrowRight" => {
            if base || m.alt {
                open(vm, s);
                return true;
            }
            let Some((step, _)) = direction(core_, s, key) else { return true };
            now.map_or(Some(0), |i| i.checked_add_signed(step as isize)).and_then(|i| usable.get(i).copied())
        }
        "Home" | "PageUp" if !base => usable.first().copied(),
        "End" | "PageDown" if !base => usable.last().copied(),
        t if t.chars().count() == 1 && !m.ctrl && !m.meta && !m.alt => typed(core_, s, &usable, now, t),
        _ => return false,
    };
    let Some(o) = to.filter(|_| !core_.doc.is_list_box(s) && !is_disabled(&core_.doc, s)) else { return true };
    let i = options.iter().position(|&x| x == o).unwrap_or(0) as i32;
    if Some(o) != now.map(|i| usable[i]) {
        js::select_index(core_, s, i);
        show_selected(vm, s);
        fire_input(vm, s);
        fire_simple(vm, Target::Node(s), "change", true, false);
        checkpoint(vm);
    }
    true
}

// ---- <selectedcontent> -------------------------------------------------

/// What is known about the `<selectedcontent>` elements of a page.
#[derive(Default)]
pub(crate) struct Mirrors {
    /// There has been one at all.
    pub any: bool,
    /// By select, the options that its elements show.
    shown: HashMap<NodeId, Vec<NodeId>>,
    /// Selects whose elements have to be updated soon, and whether they had
    /// `multiple` when that was found out.
    stale: Vec<(NodeId, bool)>,
    /// Selects with new options that have not heard of it yet.
    pending: Vec<NodeId>,
    /// Elements that have been updated since they were inserted.
    fresh: Vec<NodeId>,
    /// Options and others that are not complete yet.
    parsed: Vec<NodeId>,
}

fn sources(core: &Core, select: NodeId) -> Vec<NodeId> {
    if core.doc.attr(select, "multiple").is_some() {
        return core.doc.options(select);
    }
    core.doc.chosen_options(select).into_iter().take(1).collect()
}

impl Core {
    fn is_mirrored(&self, n: NodeId) -> bool {
        self.doc.element(n).is_some_and(|e| e.is_html("option") || e.is_html("selectedcontent"))
    }
    /// Notes the options that the parser has completed.
    pub(crate) fn options_parsed(&mut self, first: usize, is_open: impl Fn(NodeId) -> bool) {
        let new: Vec<NodeId> = (first..self.doc.len()).map(|i| NodeId(i as u32)).filter(|&n| self.is_mirrored(n)).collect();
        self.mirrors.any |= new.iter().any(|&n| self.doc.is_html(n, "selectedcontent"));
        let mut all = std::mem::take(&mut self.mirrors.parsed);
        all.extend(new);
        for n in all {
            let select = self.doc.parent(n).and_then(|p| std::iter::successors(Some(p), |&p| self.doc.parent(p)).find(|&p| self.doc.is_html(p, "select")));
            let late = select.is_some_and(|s| self.doc.attr(s, "multiple").is_some() && is_open(s));
            let chosen = select.is_some_and(|s| self.doc.selected_option(s).is_some_and(&is_open));
            if is_open(n) || late || chosen {
                self.mirrors.parsed.push(n);
            } else if self.mirrors.any {
                self.after.push_back(After::Options(n));
            }
        }
    }
    /// Takes note of new options, before they are told of it one by one.
    pub(crate) fn options_inserted(&mut self, parent: NodeId, nodes: &[NodeId]) {
        if !self.scripting || !self.in_page(parent) {
            return;
        }
        for &n in nodes {
            for d in self.doc.descendants(n).filter(|&d| self.is_mirrored(d)).collect::<Vec<_>>() {
                if self.doc.is_html(d, "selectedcontent") {
                    self.mirrors.any = true;
                    self.mirrors.fresh.retain(|&f| f != d);
                    if let Some(s) = select_of(self, d).filter(|_| !self.moving) {
                        self.mirrors.shown.remove(&s);
                    }
                } else if let Some(s) = select_of(self, d).filter(|s| !self.mirrors.pending.contains(s)) {
                    self.mirrors.pending.push(s);
                }
            }
        }
        if !self.mirrors.any {
            self.mirrors.pending.clear();
        }
    }
    /// `n` arrived in the page with `top`.
    pub(crate) fn option_arrived(&mut self, n: NodeId, top: NodeId) {
        if !self.scripting || !self.mirrors.any || !self.is_mirrored(n) {
            return;
        }
        if !self.moving {
            self.after.push_back(After::Options(n));
        } else if select_of(self, n).is_some_and(|s| !self.doc.contains(top, s)) {
            self.after.push_back(After::OptionsLater(n));
        }
    }
    pub(crate) fn options_removed(&mut self, select: NodeId) {
        if self.mirrors.shown.get(&select).is_some_and(|s| *s != sources(self, select)) {
            self.after.push_back(After::OptionsLater(select));
        }
    }
}

fn select_of(core: &Core, n: NodeId) -> Option<NodeId> {
    std::iter::successors(Some(n), |&p| core.doc.parent(p)).find(|&p| core.doc.is_html(p, "select"))
}

pub(crate) fn options_changed(vm: &mut Vm, n: NodeId) {
    let core_ = core(vm);
    let Some(s) = select_of(core_, n) else { return };
    let stale = core_.mirrors.stale.iter().any(|x| x.0 == s);
    let same = core_.mirrors.shown.get(&s).is_some_and(|l| *l == sources(core_, s));
    if core_.doc.is_html(n, "selectedcontent") {
        let known = core_.mirrors.fresh.contains(&n) || core_.mirrors.pending.contains(&s);
        if !known && core_.doc.mirrors(s).contains(&n) {
            show_selected(vm, s);
        }
    } else if core_.doc.attr(s, "multiple").is_some() && !stale {
        if !same && n == s {
            show_selected(vm, s);
        } else if !same && core_.mirrors.pending.contains(&s) {
            options_later(vm, s);
        } else if !same {
            show_selected(vm, s);
        }
    } else if stale || !same {
        show_selected(vm, s);
    }
    core(vm).mirrors.pending.retain(|&p| p != s);
}
/// Updates what shows the options of a select in a microtask.
pub(crate) fn options_later(vm: &mut Vm, n: NodeId) {
    fn update(vm: &mut Vm, _: Value, _: &[Value]) -> Result<Value, Value> {
        for (s, was_multiple) in std::mem::take(&mut core(vm).mirrors.stale) {
            if was_multiple || core(vm).doc.attr(s, "multiple").is_none() {
                show_selected(vm, s);
            }
        }
        Ok(Value::Undefined)
    }
    let core_ = core(vm);
    let Some(s) = select_of(core_, n).filter(|&s| !core_.mirrors.stale.iter().any(|x| x.0 == s)) else { return };
    // Only new options matter where all are shown.
    if core_.doc.is_html(n, "option") && core_.mirrors.shown.get(&s).is_some_and(|l| *l == sources(core_, s)) {
        return;
    }
    let multiple = core_.doc.attr(s, "multiple").is_some();
    core_.mirrors.stale.push((s, multiple));
    if core_.mirrors.stale.len() == 1 {
        let f = vm.new_native("", 0, update);
        vm.jobs.push_back(Job::Call(Value::Obj(f), Vec::new()));
    }
}

/// Copies the chosen option into the `<selectedcontent>` of a select.
pub(crate) fn show_selected(vm: &mut Vm, select: NodeId) {
    let core_ = core(vm);
    core_.mirrors.stale.retain(|s| s.0 != select);
    core_.mirrors.pending.retain(|&s| s != select);
    if !core_.scripting || !core_.doc.descendants(select).any(|n| core_.doc.is_html(n, "selectedcontent")) {
        return;
    }
    let now = sources(core_, select);
    core_.mirrors.shown.insert(select, now);
    let page = js::page(vm);
    for target in core(vm).doc.mirrors(select) {
        if !core(vm).mirrors.fresh.contains(&target) {
            core(vm).mirrors.fresh.push(target);
        }
        let what = core(vm).doc.mirrored(select);
        let copies = core(vm).doc.create(NodeData::Fragment);
        let omit = |doc: &Document, n| doc.element(n).is_some_and(rustium_dom::is_omitted);
        for n in what {
            if !omit(&core(vm).doc, n) {
                let c = js::node::clone_with(vm, n, true, page, None, omit);
                core(vm).doc.append(copies, c);
            }
        }
        core(vm).replace_all(target, copies);
        // What is new hears of it before what is gone.
        let core = core(vm);
        let custom = &core.js.custom;
        core.after.make_contiguous().sort_by_key(|a| matches!(a, After::React(n) if custom.is_leaving(*n)));
    }
    js::settle(vm);
}
