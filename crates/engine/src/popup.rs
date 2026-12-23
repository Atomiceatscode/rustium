//! The list that opens below a `<select>`.

use crate::core::{Core, Markup};
use crate::fetcher::LoadId;
use crate::interact::{set_focus, Key};
use crate::js::{self, checkpoint, core, fire_simple, Target};
use rustium_css::selector::is_disabled;
use rustium_css::Viewport;
use rustium_dom::NodeId;
use rustium_html::Step;
use rustium_js::vm::Vm;
use rustium_paint::{Canvas, Rect};
use std::fmt::Write;

/// The list is a small page of its own.
pub(crate) struct Popup {
    select: NodeId,
    page: Box<Core>,
    /// Where it is in the viewport.
    area: Rect,
    /// The option that would be picked.
    at: i32,
    /// The pointer went down on the select and has not come up since.
    fresh: bool,
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

/// Opens the list of a select, if it can be used.
pub(crate) fn open(vm: &mut Vm, select: NodeId) -> bool {
    let core_ = core(vm);
    core_.update();
    if is_disabled(&core_.doc, select) || core_.doc.is_list_box(select) {
        return false;
    }
    let Some(r) = core_.rects().get(&select).copied() else { return false };
    let Some(style) = core_.styles.get(select).cloned() else { return false };
    let families = js::css::computed(core_, select, None, "font-family");
    let doc = &core_.doc;
    let mut rows = String::new();
    let mut index = 0;
    let add = |o: NodeId, inner: bool, index: &mut i32, rows: &mut String| {
        let label = doc.attr(o, "label").map_or_else(|| doc.text_content(o), str::to_string);
        let label = label.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
        let hidden = doc.attr(o, "hidden").is_some() || doc.attr(o, "style").is_some_and(|s| s.replace(' ', "").contains("display:none"));
        if !hidden {
            let class = if is_disabled(doc, o) { "off" } else { "" };
            let _ = write!(rows, "<p class='{class}{}' id=o{index}>{}&nbsp;", if inner { " in" } else { "" }, escape(&label));
        }
        *index += 1;
    };
    for &c in doc.children(select) {
        if doc.is_html(c, "optgroup") {
            let _ = write!(rows, "<h1>{}&nbsp;</h1>", escape(doc.attr(c, "label").unwrap_or("")));
            for &o in doc.children(c).iter().filter(|&&o| doc.is_html(o, "option")) {
                add(o, true, &mut index, &mut rows);
            }
        } else if doc.is_html(c, "option") {
            add(c, false, &mut index, &mut rows);
        } else if doc.is_html(c, "hr") {
            rows += "<hr>";
        }
    }
    if rows.is_empty() {
        return false;
    }
    let t = &style.text;
    let dark = t.dark;
    let (back, ink, line) = if dark { ("#3b3b3b", "#fff", "#858585") } else { ("#fff", "#000", "#767676") };
    let html = format!(
        "<!doctype html><style>html{{overflow:hidden auto}}body{{margin:0;border:1px solid {line};background:{back};color:{ink};\
         font:{} {}px {};white-space:pre;cursor:default;width:max-content;min-width:100%;box-sizing:border-box}}\
         p,h1{{margin:0;padding:1px 4px;font-size:inherit}}hr{{margin:4px}}.in{{padding-left:20px}}.off{{color:#999}}.on{{background:#1967d2;color:#fff}}</style>{rows}",
        t.font_weight, t.font_size, families.replace('<', "")
    );
    let (vw, vh) = core_.port();
    let scale = core_.viewport().scale;
    let (sx, sy) = core_.scroll.page;
    let r = Rect { x0: r.x0 - sx, y0: r.y0 - sy, x1: r.x1 - sx, y1: r.y1 - sy };
    let make = |w: f32, h: f32| {
        let viewport = Viewport { width: w, height: h, scale, dark, ..Default::default() };
        let mut page = Box::new(Core::new(LoadId(0), &core_.url, &Markup::html(html.as_str()), false, viewport, &core_.env));
        while matches!(page.parse(), Some(Step::Script(_))) {}
        page.tasks.clear();
        page.update();
        page
    };
    let mut page = make(r.w(), 1.0);
    let content = page.content();
    // Below the select if that is where the room is.
    let (below, above) = ((vh - r.y1).max(0.0), r.y0.max(0.0));
    let limit = (vh.min(20.0 * t.font_size * 1.3)).max(40.0);
    let down = below >= content.1.min(limit) || below >= above;
    let h = content.1.min(limit).min(if down { below } else { above }.max(40.0)).ceil();
    let w = if content.1 > h { content.0 + 15.0 } else { content.0 }.max(r.w()).min(vw).ceil();
    page.set_viewport(Viewport { width: w, height: h, scale, dark, ..Default::default() });
    page.update();
    let x = r.x0.min(vw - w).max(0.0);
    let y = if down { r.y1 } else { r.y0 - h };
    let at = js::selected_index(core_, select);
    core_.doc.set_look(select, rustium_dom::PICKING, true);
    core_.mark(crate::core::Dirty::Style);
    core_.popup = Some(Popup { select, page, area: Rect::new(x, y, w, h), at: -1, fresh: true });
    mark(core_, at, true);
    true
}

/// Moves the highlight.
fn mark(core: &mut Core, at: i32, show: bool) {
    let Some(p) = &mut core.popup else { return };
    if p.at == at {
        return;
    }
    let row = |p: &Popup, i: i32| {
        let id = format!("o{i}");
        p.page.doc.descendants(p.page.doc.page).find(|&n| p.page.doc.attr(n, "id") == Some(&id))
    };
    for (i, on) in [(p.at, false), (at, true)] {
        if let Some(n) = row(p, i) {
            let class = p.page.doc.attr(n, "class").unwrap_or("").trim_end_matches(" on").to_string();
            p.page.doc.set_attr(n, "class", &if on { class + " on" } else { class });
        }
    }
    p.at = at;
    p.page.mark(crate::core::Dirty::Style);
    p.page.update();
    if let Some(r) = row(p, at).filter(|_| show).and_then(|n| p.page.element_rect(n)) {
        let y = p.page.scroll.page.1;
        let h = p.page.port().1;
        p.page.scroll_to(0.0, if r.y0 < y { r.y0 - 1.0 } else if r.y1 > y + h { r.y1 - h + 1.0 } else { y });
    }
    core.generation += 1;
}

/// Takes the list away.
fn close(core: &mut Core) -> Option<Popup> {
    let p = core.popup.take()?;
    core.doc.set_look(p.select, rustium_dom::PICKING, false);
    core.mark(crate::core::Dirty::Style);
    core.generation += 1;
    Some(p)
}

/// Picks an option and closes the list.
fn pick(vm: &mut Vm, i: i32) {
    let Some(p) = close(core(vm)) else { return };
    let core_ = core(vm);
    core_.generation += 1;
    if i < 0 || i == js::selected_index(core_, p.select) {
        return;
    }
    js::select_index(core_, p.select, i);
    crate::picker::show_selected(vm, p.select);
    fire_simple(vm, Target::Node(p.select), "input", true, false);
    fire_simple(vm, Target::Node(p.select), "change", true, false);
    checkpoint(vm);
}

impl Popup {
    fn row_at(&mut self, x: f32, y: f32) -> Option<i32> {
        if !self.area.contains(x, y) {
            return None;
        }
        let id = self.page.id_at(x - self.area.x0, y - self.area.y0)?;
        let n: i32 = id.strip_prefix('o')?.parse().ok()?;
        let off = self.page.doc.descendants(self.page.doc.page).any(|n| {
            self.page.doc.attr(n, "id") == Some(&id) && self.page.doc.attr(n, "class").is_some_and(|c| c.starts_with("off"))
        });
        (!off).then_some(n)
    }
    pub fn paint(&mut self, canvas: &mut Canvas, scale: f32) {
        let px = |v: f32| (v * scale).round() as i32;
        let mut own = Canvas::new(px(self.area.w()).max(1), px(self.area.h()).max(1));
        self.page.paint(&mut own);
        let (x0, y0) = (px(self.area.x0), px(self.area.y0));
        let (from, to) = (own.bounds(), canvas.bounds());
        for y in from.y0.max(to.y0 - y0)..from.y1.min(to.y1 - y0) {
            for x in from.x0.max(to.x0 - x0)..from.x1.min(to.x1 - x0) {
                let i = ((y + y0 - to.y0) * (to.x1 - to.x0) + x + x0 - to.x0) as usize;
                canvas.pixels[i] = own.pixels[(y * from.x1 + x) as usize];
            }
        }
    }
}

/// A button went down while a list is open. Returns false if there is none.
pub(crate) fn mouse_down(vm: &mut Vm, x: f32, y: f32) -> bool {
    let core_ = core(vm);
    let Some(p) = &mut core_.popup else { return false };
    p.fresh = false;
    if p.area.contains(x, y) {
        p.page.grab_bar(x - p.area.x0, y - p.area.y0);
    } else {
        close(core_);
    }
    true
}
pub(crate) fn mouse_move(vm: &mut Vm, x: f32, y: f32) -> bool {
    let core_ = core(vm);
    let Some(p) = &mut core_.popup else { return false };
    let (px, py) = (x - p.area.x0, y - p.area.y0);
    if p.page.drag_bar(px, py) {
        core_.generation += 1;
    } else if let Some(i) = p.row_at(x, y) {
        p.fresh = false;
        mark(core_, i, false);
    }
    true
}
pub(crate) fn mouse_up(vm: &mut Vm, x: f32, y: f32) -> bool {
    let Some(p) = &mut core(vm).popup else { return false };
    if p.page.grabbed.take().is_some() || std::mem::take(&mut p.fresh) {
        return true;
    }
    if let Some(i) = p.row_at(x, y) {
        pick(vm, i);
    }
    true
}
pub(crate) fn wheel(vm: &mut Vm, dy: f32) -> bool {
    let core_ = core(vm);
    let Some(p) = &mut core_.popup else { return false };
    let y = p.page.scroll.page.1;
    p.page.scroll_to(0.0, y + dy);
    core_.generation += 1;
    true
}
/// A key was pressed while a list is open.
pub(crate) fn key_down(vm: &mut Vm, k: &Key) -> bool {
    let core_ = core(vm);
    let Some(p) = &core_.popup else { return false };
    let (at, select) = (p.at, p.select);
    let options = core_.doc.options(select);
    let step = |core: &Core, step: i32| {
        let mut i = at + step;
        while let Some(&o) = usize::try_from(i).ok().and_then(|i| options.get(i)) {
            if !is_disabled(&core.doc, o) {
                return Some(i);
            }
            i += step;
        }
        None
    };
    match k.key.as_str() {
        "ArrowDown" | "ArrowUp" => {
            if let Some(i) = step(core_, if k.key == "ArrowDown" { 1 } else { -1 }) {
                mark(core_, i, true);
            }
        }
        "Enter" | " " => pick(vm, at),
        "Tab" | "Escape" => {
            close(core_);
        }
        t if t.chars().count() == 1 => {
            // The next option that starts so.
            let n = options.len() as i32;
            let hit = (1..=n).map(|d| (at.max(0) + d) % n).find(|&i| {
                core_.doc.text_content(options[i as usize]).trim_start().to_lowercase().starts_with(&t.to_lowercase())
            });
            if let Some(i) = hit {
                mark(core_, i, true);
            }
        }
        _ => {}
    }
    true
}

/// Clicks an option of a list box.
pub(crate) fn pick_in_list(vm: &mut Vm, select: NodeId, option: NodeId, toggle: bool) {
    let core_ = core(vm);
    if is_disabled(&core_.doc, select) || is_disabled(&core_.doc, option) {
        return;
    }
    let options = core_.doc.options(select);
    let Some(i) = options.iter().position(|&o| o == option) else { return };
    if toggle && core_.doc.attr(select, "multiple").is_some() {
        let on = core_.doc.is_checked(option);
        if let Some(e) = core_.doc.element_mut(option) {
            e.state.checked = Some(!on);
        }
        core_.mark(crate::core::Dirty::Style);
    } else if js::selected_index(core_, select) == i as i32 && options.iter().filter(|&&o| core_.doc.is_checked(o)).count() == 1 {
        js::select_index(core_, select, i as i32);
        return;
    } else {
        js::select_index(core_, select, i as i32);
    }
    let base = core_.is_base_list(select);
    crate::picker::show_selected(vm, select);
    set_focus(vm, Some(if base { option } else { select }));
    fire_simple(vm, Target::Node(select), "input", true, false);
    fire_simple(vm, Target::Node(select), "change", true, false);
    checkpoint(vm);
}
