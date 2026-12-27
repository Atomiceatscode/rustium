//! What the caret in an element that is being edited looks like (CSS UI 4).
use crate::core::Core;
use rustium_css::highlight::{HighlightLook, Ink};
use rustium_css::parser::trim;
use rustium_css::style::{LineHeight, TextAlign};
use rustium_css::values::Cursor;
use rustium_css::{Color, ComputedStyle};
use rustium_dom::{NodeData, NodeId};
use rustium_paint::{Highlighted, Rect};
use std::rc::Rc;

/// The colours of the caret, and of text under it if the page says so.
fn colors(s: &ComputedStyle) -> (Color, Option<Color>) {
    let own = s.text.color;
    let Some(v) = s.raw("caret-color") else { return (own, None) };
    let mut c = Cursor::new(v, Default::default());
    let mut one = || if c.eat_ident("auto") { None } else { c.color().map(|c| c.unwrap_or(own)) };
    let first = one().unwrap_or(own);
    (first, one())
}

/// `block`, `underscore` or a bar.
fn shape(s: &ComputedStyle) -> &'static str {
    match s.raw("caret-shape").map(|v| trim(v)) {
        Some([t]) if t.is_ident("block") => "block",
        Some([t]) if t.is_ident("underscore") => "underscore",
        _ => "bar",
    }
}

impl Core {
    fn words(&self, n: NodeId) -> Option<&str> {
        if let NodeData::Text(t) = &self.doc.node(n).data { Some(t) } else { None }
    }

    /// Where the caret is, if there is one outside of a field.
    fn caret_at(&self) -> Option<(NodeId, u32)> {
        let (a, b) = self.selected.as_ref().map(|r| (r.start.get(), r.end.get()))?;
        (a == b && self.focused.is_some() && self.in_page(a.0) && crate::interact::is_editable(self, a.0)).then_some(a)
    }

    fn style_at(&self, n: NodeId) -> Option<&Rc<ComputedStyle>> {
        let e = if self.doc.element(n).is_some() { Some(n) } else { self.doc.flat_parent(n) };
        self.styles.get(e?)
    }

    /// The character that a caret as wide as one covers.
    fn covered(&self, (n, at): (NodeId, u32)) -> Option<(u32, u32)> {
        let mut from = 0;
        for c in self.words(n)?.chars() {
            if from >= at {
                let some = self.text_rects(n, from, from + c.len_utf16() as u32).iter().any(|r| r.w() > 0.0 && r.h() > 0.0);
                return some.then_some((from, from + c.len_utf16() as u32));
            }
            from += c.len_utf16() as u32;
        }
        None
    }

    /// A caret that text lies on is part of its background.
    pub(crate) fn caret_highlight(&self) -> Option<(NodeId, Highlighted)> {
        let at = self.caret_at()?;
        let s = self.style_at(at.0).filter(|s| shape(s) == "block")?;
        let (from, to) = self.covered(at)?;
        let (back, color) = colors(s);
        Some((at.0, (from, to, Rc::new(HighlightLook { color, background: Some(Ink::Given(back)), ..Default::default() }))))
    }

    /// The caret as a rectangle in the viewport, unless text lies on it.
    pub(crate) fn caret_box(&self) -> Option<(Rect, Color)> {
        let (n, at) = self.caret_at()?;
        let s = self.style_at(n)?;
        let shape = shape(s);
        if shape == "block" && self.covered((n, at)).is_some() {
            return None;
        }
        let vertical = s.is_vertical();
        let r = self.caret_line(n, at, s)?;
        let mut wide = 1.0;
        if shape != "bar" {
            let next = self.covered((n, at)).and_then(|(a, b)| self.text_rects(n, a, b).first().copied());
            wide = match next {
                Some(r) if vertical => r.h(),
                Some(r) => r.w(),
                None => self.env.fonts.borrow_mut().shape_run_to("0", &s.text, None).width,
            };
        }
        let back = s.text.rtl && shape != "bar";
        let mut r = if vertical {
            let y = if back { r.y0 - wide } else { r.y0 };
            Rect { y0: y, y1: y + wide, ..r }
        } else {
            let x = if back { r.x0 - wide } else { r.x0 };
            Rect { x0: x, x1: x + wide, ..r }
        };
        if shape == "underscore" {
            let thick = (s.text.font_size / 16.0).max(1.0);
            if vertical { r.x1 = r.x0 + thick } else { r.y0 = r.y1 - thick }
        }
        Some((r, colors(s).0))
    }

    /// The line between two characters or elements.
    fn caret_line(&self, n: NodeId, at: u32, s: &ComputedStyle) -> Option<Rect> {
        if self.doc.element(n).is_none() {
            return self.text_rects(n, at, at).first().copied();
        }
        let (sx, sy) = self.scroll.page;
        let rect = |n: NodeId| self.element_rect(n).map(|r| Rect { x0: r.x0 - sx, y0: r.y0 - sy, x1: r.x1 - sx, y1: r.y1 - sy });
        let kids = self.doc.children(n);
        let end = |k: NodeId, last: bool| match self.words(k) {
            Some(t) => {
                let at = if last { t.encode_utf16().count() as u32 } else { 0 };
                self.text_rects(k, at, at).first().copied()
            }
            None => rect(k).map(|r| if last != s.text.rtl { Rect { x0: r.x1, ..r } } else { Rect { x1: r.x0, ..r } }),
        };
        let before = (at as usize).checked_sub(1).and_then(|i| kids.get(i)).and_then(|&k| end(k, true));
        before.or_else(|| kids.get(at as usize).and_then(|&k| end(k, false))).or_else(|| {
            // Nothing is there yet: the start of the first line.
            let (r, e) = (rect(n)?, |i: usize| s.border(i) + s.padding[i].resolve(0.0));
            let line = match s.text.line_height {
                LineHeight::Normal => self.env.fonts.borrow_mut().metrics(&s.text).normal_line_height(),
                LineHeight::Number(n) => n * s.text.font_size,
                LineHeight::Px(p) => p,
            };
            let (left, right) = (r.x0 + e(3), r.x1 - e(1));
            let (indent, rtl) = (if s.text.text_indent.applies(true, false) { s.text.text_indent.by.resolve(right - left) } else { 0.0 }, s.text.rtl);
            let x = match s.text.text_align {
                TextAlign::Center | TextAlign::BlockCenter => (left + right + if rtl { -indent } else { indent }) / 2.0,
                TextAlign::Right | TextAlign::BlockRight if !rtl => right,
                TextAlign::End if !rtl => right,
                TextAlign::Left | TextAlign::End if rtl => left,
                _ if rtl => right - indent,
                _ => left + indent,
            };
            Some(if s.is_vertical() { Rect { x0: r.x0 + e(3), y0: r.y0 + e(0), x1: r.x0 + e(3) + line, y1: r.y0 + e(0) } } else { Rect { x0: x, y0: r.y0 + e(0), x1: x, y1: r.y0 + e(0) + line } })
        })
    }

    /// The colour of the caret in a field.
    pub(crate) fn field_caret_color(&self) -> Color {
        self.focused.and_then(|n| self.styles.get(n)).map_or(Color::rgb(0, 0, 0), |s| colors(s).0)
    }
}
