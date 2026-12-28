//! The styles of what SVG `use` elements show. They are those of a copy: the
//! same rules apply, but the copy inherits from the `use` element
//! (SVG 2 §5.6).

use crate::cascade::{Animator, StyleTree, Stylist};
use crate::animate::{Again, Apply};
use crate::selector::{MatchContext, PseudoElement};
use crate::style::{ComputedStyle, Display, SvgPaint};
use crate::values::FontUnits;
use rustium_dom::{Document, Namespace, NodeId};
use rustium_dom::quick::HashMap;
use std::rc::Rc;

/// A copy that a `use` element shows.
#[derive(Default)]
pub struct Instance {
    /// The original, unless there is none or it would contain itself.
    pub target: Option<NodeId>,
    styles: HashMap<NodeId, Rc<ComputedStyle>>,
    uses: HashMap<NodeId, Instance>,
}

impl Instance {
    pub fn get(&self, n: NodeId) -> Option<&Rc<ComputedStyle>> {
        self.styles.get(&n)
    }
    /// Whether anything is painted like the `use` element or what is around it.
    pub fn has_context_paint(&self) -> bool {
        let context = |p: &SvgPaint| matches!(p, SvgPaint::Context(_));
        self.styles.values().any(|s| context(&s.text.fill) || context(&s.text.stroke))
            || self.uses.values().any(Instance::has_context_paint)
    }
    /// The copy inside this one that an inner `use` element shows.
    pub fn instance(&self, n: NodeId) -> Option<&Instance> {
        self.uses.get(&n)
    }
}

impl StyleTree {
    pub fn instance(&self, n: NodeId) -> Option<&Instance> {
        self.uses.get(&n)
    }
}

pub(crate) fn is_use(doc: &Document, n: NodeId) -> bool {
    doc.element(n).is_some_and(|e| e.ns == Namespace::Svg && e.name == "use")
}

/// The address in a `href` attribute.
pub fn href(e: &rustium_dom::Element) -> Option<&str> {
    if let Some(v) = e.shown_value("href") {
        return Some(v.trim());
    }
    let own = e.attrs.iter().find(|a| a.name == "href" && a.ns == Namespace::Null);
    let old = || e.attrs.iter().find(|a| a.name == "href" || a.name == "xlink:href");
    own.or_else(old).map(|a| a.value.trim())
}

/// How many elements all copies together may have. Copies of copies can
/// otherwise grow without limit.
const MOST: usize = 200_000;

/// Applies the animations of the originals to the copies.
struct Copied<'a>(&'a dyn Animator);
impl Animator for Copied<'_> {
    fn style(&self, el: (NodeId, Option<PseudoElement>), style: ComputedStyle, important: &dyn Fn(&str) -> bool, apply: Apply, again: Again) -> ComputedStyle {
        self.0.copy_style(el.0, style, important, apply, again)
    }
    fn is_idle(&self, el: (NodeId, Option<PseudoElement>), _: &ComputedStyle) -> bool {
        el.1.is_some() || self.0.is_copy_idle(el.0)
    }
    fn hidden(&self, _: NodeId) {}
}

struct Copier<'a> {
    anim: Option<Copied<'a>>,
    stylist: &'a Stylist,
    doc: &'a Document,
    root_size: f32,
    ctx: &'a MatchContext,
    fonts: &'a dyn FontUnits,
    /// The originals that are being copied.
    active: Vec<NodeId>,
    left: usize,
}

impl<'a> Copier<'a> {
    fn copy(&mut self, n: NodeId, style: &ComputedStyle) -> Instance {
        let mut out = Instance::default();
        let doc = self.doc;
        let Some(target) = doc.element(n).and_then(href).and_then(|u| doc.referred(n, u)) else { return out };
        let foreign = doc.element(target).is_none_or(|e| e.ns != Namespace::Svg);
        if foreign || doc.contains(target, n) || self.active.contains(&target) || self.active.len() > 32 {
            return out;
        }
        out.target = Some(target);
        self.active.push(target);
        let mut stack = vec![(target, None::<Rc<ComputedStyle>>)];
        while let Some((n, parent)) = stack.pop() {
            if self.left == 0 {
                break;
            }
            self.left -= 1;
            let parent = parent.as_deref().unwrap_or(style);
            let s = self.stylist.style_element(doc, n, None, parent, self.root_size, self.ctx, self.fonts, self.anim.as_ref().map(|a| a as &dyn Animator));
            let s = Rc::new(s);
            out.styles.insert(n, s.clone());
            if s.display == Display::None {
                continue;
            }
            if is_use(doc, n) {
                let inner = self.copy(n, &s);
                out.uses.insert(n, inner);
            }
            stack.extend(doc.children(n).iter().filter(|&&c| doc.element(c).is_some()).map(|&c| (c, Some(s.clone()))));
        }
        self.active.pop();
        out
    }
}

impl Stylist {
    /// Styles what the `use` elements of a styled document show.
    pub(crate) fn instantiate(&self, tree: &mut StyleTree, doc: &Document, root_size: f32, ctx: &MatchContext, fonts: &dyn FontUnits, anim: Option<&dyn Animator>) {
        if tree.uses.is_empty() {
            return;
        }
        let mut c =
            Copier { anim: anim.map(Copied), stylist: self, doc, root_size, ctx, fonts, active: Vec::new(), left: MOST };
        let mut uses: Vec<NodeId> = tree.uses.keys().copied().collect();
        uses.sort_by_key(|n| n.0);
        for n in uses {
            let Some(style) = tree.computed(n).cloned() else { continue };
            tree.uses.insert(n, c.copy(n, &style));
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{MatchContext, NoFonts, Stylesheet, Stylist, Viewport};
    use std::rc::Rc;

    #[test]
    fn copies_inherit_from_use() {
        let html = "<svg><g fill=red><path id=a /><g id=loop><use id=v href=#loop /></g></g><use id=u href=#a opacity=.5 /></svg>";
        let doc = rustium_html::parse(html, false);
        let id = |i: &str| doc.descendants(rustium_dom::Document::ROOT).find(|&n| doc.attr(n, "id") == Some(i)).unwrap();
        let css = Stylesheet::parse("#u{stroke-width:7} path{stroke-opacity:.5}");
        let t = Stylist::new(&[Rc::new(css)], Viewport::default(), false, false, false)
            .style_document(&doc, &MatchContext::default(), &NoFonts, None);
        let i = t.instance(id("u")).unwrap();
        assert_eq!(i.target, Some(id("a")));
        let s = i.get(id("a")).unwrap();
        assert_eq!((s.text.stroke_width, s.text.stroke_opacity, s.opacity), (7.0, 0.5, 1.0));
        assert_ne!(s.text.fill, t.get(id("a")).unwrap().text.fill);
        assert_eq!(t.instance(id("v")).unwrap().target, None);
    }
}
