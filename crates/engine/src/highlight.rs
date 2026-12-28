//! Highlights that pages make themselves (CSS Custom Highlight API 1), and
//! how highlighted text looks.

use crate::core::Core;
use crate::mutate::{LiveRange, Place};
use rustium_css::highlight::{HighlightLook, Ink};
use rustium_css::PseudoElement;
use rustium_dom::{NodeData, NodeId};
use rustium_paint::{part_of, Highlighted};
use rustium_dom::quick::HashMap;
use std::rc::Rc;

/// A range of a highlight.
#[derive(Clone)]
pub(crate) enum Marked {
    Live(Rc<LiveRange>),
    Fixed(Place, Place),
}
impl Marked {
    pub(crate) fn ends(&self) -> (Place, Place) {
        match self {
            Marked::Live(r) => (r.start.get(), r.end.get()),
            Marked::Fixed(a, b) => (*a, *b),
        }
    }
}
/// The number of a name with its ranges.
pub(crate) type Highlight = (u32, Vec<Marked>);

type Looks = HashMap<(NodeId, PseudoElement), Option<Rc<HighlightLook>>>;

/// Elements that show something else than what is in them.
fn is_picture(name: &str) -> bool {
    matches!(name, "img" | "canvas" | "video" | "iframe" | "embed" | "svg")
}

impl Core {
    /// The texts and pictures between two places, and what is there of each.
    pub(crate) fn parts_between(&self, start: Place, end: Place) -> Vec<(NodeId, (u32, u32))> {
        let mut parts = Vec::new();
        if start == end || !self.in_page(start.0) {
            return parts;
        }
        let doc = &self.doc;
        let is_text = |n: NodeId| matches!(doc.node(n).data, NodeData::Text(_));
        let beyond = |n: NodeId| std::iter::successors(Some(n), |&n| doc.parent(n)).find_map(|n| doc.next_sibling(n));
        let after = |p: Place| match doc.children(p.0).get(p.1 as usize) {
            Some(&c) if !is_text(p.0) => Some(c),
            _ if is_text(p.0) => Some(p.0),
            _ => beyond(p.0),
        };
        let last = after(end);
        let mut at = after(start);
        while let Some(n) = at {
            if is_text(n) {
                let from = if n == start.0 { start.1 } else { 0 };
                let to = if n == end.0 { end.1 } else if Some(n) == last { 0 } else { u32::MAX };
                parts.push((n, (from, to)));
            }
            if Some(n) == last {
                break;
            }
            if doc.element(n).is_some_and(|e| is_picture(&e.name)) && !doc.contains(n, end.0) {
                parts.push((n, (0, u32::MAX)));
            }
            at = doc.children(n).first().copied().or_else(|| beyond(n));
        }
        parts
    }

    /// Whether both ends still exist, in the right order.
    fn is_sound(&self, (a, b): (Place, Place)) -> bool {
        let fits = |p: Place| match &self.doc.node(p.0).data {
            NodeData::Text(t) | NodeData::Comment(t) => p.1 as usize <= t.encode_utf16().count(),
            _ => p.1 as usize <= self.doc.children(p.0).len(),
        };
        fits(a) && fits(b) && crate::js::range::compare(&self.doc, a, b).is_some_and(|o| o.is_le())
    }

    /// What a highlight looks like in an element.
    fn look(&self, n: NodeId, kind: PseudoElement, looks: &mut Looks) -> Option<Rc<HighlightLook>> {
        let mut chain = Vec::new();
        let mut outer = None;
        for e in std::iter::successors(Some(n), |&n| self.doc.flat_parent(n)).filter(|&n| self.doc.element(n).is_some()) {
            if let Some(l) = looks.get(&(e, kind)) {
                outer = l.clone();
                break;
            }
            chain.push(e);
        }
        let stylist = self.stylist.as_ref()?;
        let root = self.doc.document_element().and_then(|r| self.styles.get(r)).map_or(16.0, |s| s.text.font_size);
        let mut fonts = self.env.fonts.borrow_mut();
        let units = rustium_layout::PageUnits::new(&mut fonts);
        let cx = self.match_context();
        for e in chain.into_iter().rev() {
            if let Some(own) = self.styles.computed(e) {
                outer = stylist.highlight(&self.doc, e, kind, own, outer.as_ref(), root, &cx, &units);
            }
            looks.insert((e, kind), outer.clone());
        }
        if kind == PseudoElement::TargetText && outer.as_ref().is_none_or(|l| l.color.is_none() && l.background.is_none() && !l.plain) {
            let (color, back) = crate::pointed::COLORS;
            let l = outer.map(|l| (*l).clone()).unwrap_or_default();
            return Some(Rc::new(HighlightLook { color: Some(color), background: Some(Ink::Given(back)), ..l }));
        }
        outer
    }

    /// The style of a kind of highlight in an element.
    pub(crate) fn highlight_style(&self, n: NodeId, kind: PseudoElement) -> Option<rustium_css::ComputedStyle> {
        let up = std::iter::successors(Some(n), |&n| self.doc.flat_parent(n)).filter(|&n| self.doc.element(n).is_some());
        let chain: Vec<NodeId> = up.collect();
        let stylist = self.stylist.as_ref()?;
        let root = self.doc.document_element().and_then(|r| self.styles.get(r)).map_or(16.0, |s| s.text.font_size);
        let mut fonts = self.env.fonts.borrow_mut();
        let units = rustium_layout::PageUnits::new(&mut fonts);
        let cx = self.match_context();
        let mut outer = None;
        for e in chain.into_iter().rev() {
            if let Some(own) = self.styles.computed(e) {
                outer = Some(stylist.highlight_style(&self.doc, e, kind, own, outer.as_ref(), root, &cx, &units));
            }
        }
        outer.map(|o| o.0)
    }

    /// All that is highlighted in the page in a way that the page defines.
    pub(crate) fn highlighted(&self) -> HashMap<NodeId, Vec<Highlighted>> {
        let mut out: HashMap<NodeId, Vec<Highlighted>> = HashMap::default();
        let mut looks = Looks::default();
        let mut add = |kind: PseudoElement, (n, (from, to)): (NodeId, (u32, u32))| {
            let of = if self.doc.element(n).is_some() { Some(n) } else { self.doc.flat_parent(n) };
            if let Some(l) = of.filter(|_| from < to).and_then(|e| self.look(e, kind, &mut looks)) {
                out.entry(n).or_default().push((from, to, l));
            }
        };
        for (name, ranges) in &self.highlights {
            let mut parts: HashMap<NodeId, Vec<(u32, u32)>> = HashMap::default();
            for r in ranges.iter().map(Marked::ends).filter(|&r| self.is_sound(r)) {
                self.parts_between(r.0, r.1).into_iter().for_each(|(n, p)| parts.entry(n).or_default().push(p));
            }
            for (n, mut l) in parts {
                // Ranges of one highlight count once where they overlap.
                l.sort_unstable();
                let mut at = 0;
                for (from, to) in l {
                    let from = from.max(at);
                    if from < to {
                        add(PseudoElement::Highlight(*name), (n, (from, to)));
                        at = to;
                    }
                }
            }
        }
        for r in &self.pointed_at.found {
            for (n, p) in self.parts_between(r.start.get(), r.end.get()) {
                add(PseudoElement::TargetText, (n, p));
            }
        }
        if let Some(r) = &self.selected {
            for (n, p) in self.parts_between(r.start.get(), r.end.get()) {
                let inert = |e: NodeId| self.styles.computed(e).is_some_and(|s| s.text.no_select || s.is_inert());
                if self.has_selection_style(n) && !self.doc.flat_parent(n).is_some_and(inert) {
                    add(PseudoElement::Selection, (n, p));
                }
            }
        }
        if let Some((n, l)) = self.caret_highlight() {
            out.entry(n).or_default().push(l);
        }
        out
    }

    /// Whether a range covers what is at a point of the viewport.
    pub(crate) fn range_covers(&self, r: &Marked, x: f32, y: f32) -> bool {
        let ends = r.ends();
        if !self.is_sound(ends) {
            return false;
        }
        let parts: HashMap<NodeId, (u32, u32)> = self.parts_between(ends.0, ends.1).into_iter().collect();
        let mut found = false;
        let inside = |r: rustium_paint::Rect| r.x0 <= x && x < r.x1 && r.y0 <= y && y < r.y1;
        self.text_runs(&mut |n, r, f, g| {
            if let Some(&(from, to)) = parts.get(&n).filter(|_| !found) {
                found = part_of(&r, f.style.text.writing_mode, g, from, to).is_some_and(inside);
            }
        });
        let (sx, sy) = self.scroll.page;
        found || parts.keys().any(|&n| self.doc.element(n).is_some() && self.rects().get(&n).is_some_and(|r| inside(rustium_paint::Rect { x0: r.x0 - sx, y0: r.y0 - sy, x1: r.x1 - sx, y1: r.y1 - sy })))
    }
}
