//! Which elements a change of style sheets matters to: those that match a rule
//! that has come or gone. Pages that add rules one at a time would otherwise
//! be styled as a whole each time.

use super::*;
use std::collections::HashSet;
use crate::fast::Names;
use crate::restyle::Touched;

/// More rules than this are not looked at one by one.
const MANY: usize = 20000;

/// What else has come with other sheets.
#[derive(Default)]
pub struct News {
    pub fonts: bool,
    /// The names of `@keyframes` rules. Elements with such animations are to
    /// be styled.
    pub keyframes: HashSet<Rc<str>>,
}

/// Whether two sheets are the same in all but their rules.
fn differ_in_rules(a: &Stylesheet, b: &Stylesheet) -> bool {
    a.fonts == b.fonts && a.keyframes == b.keyframes && differ_in_simple(a, b)
}
/// The same, but their fonts and keyframes may differ too.
fn differ_in_simple(a: &Stylesheet, b: &Stylesheet) -> bool {
    a.palettes == b.palettes
        && a.features == b.features
        && a.properties == b.properties
        && a.counter_styles == b.counter_styles
        && a.tries == b.tries
        && a.functions == b.functions
}

fn is_same(a: &Entry, b: &Entry) -> bool {
    (Rc::ptr_eq(&a.declarations, &b.declarations) || a.declarations == b.declarations)
        && (a.origin, a.layer, a.owner) == (b.origin, b.layer, b.owner)
        && a.containers == b.containers
        && a.scopes == b.scopes
        && a.selector == b.selector
}

impl Stylist {
    /// Gives the page other sheets, and marks the elements that this matters
    /// to. Returns nothing if it takes a new stylist.
    pub fn set_sheets(&mut self, sheets: &[Rc<Stylesheet>], doc: &Document, ctx: &MatchContext, touched: &mut Touched) -> Option<News> {
        let lacks = |l: &[Rc<Stylesheet>], s: &Rc<Stylesheet>| !l.iter().any(|x| Rc::ptr_eq(x, s));
        let gone: Vec<&Rc<Stylesheet>> = self.sheets.iter().filter(|s| lacks(sheets, s)).collect();
        let come: Vec<&Rc<Stylesheet>> = sheets.iter().filter(|s| lacks(&self.sheets, s)).collect();
        let stay = self.sheets.iter().filter(|s| !lacks(sheets, s));
        let in_order = stay.eq_by_address(sheets.iter().filter(|s| !lacks(&self.sheets, s)));
        let none = Stylesheet::default();
        let same = if gone.len() == come.len() {
            gone.iter().zip(&come).all(|(a, b)| differ_in_simple(a, b) && (a.keyframes.is_empty() || a.keyframes == b.keyframes))
        } else {
            gone.iter().chain(&come).all(|s| differ_in_simple(s, &none)) && gone.iter().all(|s| s.keyframes.is_empty())
        };
        if !same {
            return None;
        }
        let mut news = News::default();
        news.fonts = !gone.iter().flat_map(|s| &s.fonts).eq(come.iter().flat_map(|s| &s.fonts));
        // The order of layers matters to more than rules.
        let more = |s: &Rc<Stylesheet>| !differ_in_rules(s, &none);
        let layers = |l: &[Rc<Stylesheet>]| l.iter().flat_map(|s| s.layers.clone()).collect::<Vec<_>>();
        if sheets.iter().any(more) && (!in_order || layers(sheets) != layers(&self.sheets)) {
            return None;
        }
        if !gone.iter().flat_map(|s| &s.keyframes).eq(come.iter().flat_map(|s| &s.keyframes)) {
            let own: HashSet<&Rc<str>> = self.sheets.iter().flat_map(|s| &s.keyframes).map(|k| &k.name).collect();
            for k in by_layer(sheets, &self.viewport, |s| &s.keyframes, |k| &k.layer) {
                // Those of components go before those of the page.
                let theirs = self.keyframes.contains_key(&k.name) && !own.contains(&k.name) && !news.keyframes.contains(&k.name);
                if !theirs && k.media.iter().all(|m| media::matches(m, &self.viewport)) {
                    self.keyframes.insert(k.name.clone(), k.frames.clone());
                    news.keyframes.insert(k.name.clone());
                }
            }
        }
        let new = Rules::author(sheets, &self.viewport);
        let old = std::mem::replace(&mut self.author, new.clone());
        self.sheets = sheets.to_vec();
        let (a, b) = (&old.entries, &new.entries);
        let start = a.iter().zip(b).take_while(|(a, b)| is_same(a, b)).count();
        let end = a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(a, b)| is_same(a, b)).count();
        let changed: Vec<&Entry> = a[start..a.len() - end].iter().chain(&b[start..b.len() - end]).collect();
        self.forget_moving();
        self.features = OnceCell::new();
        self.carousels = OnceCell::new();
        self.look_for_containers();
        let mut some = Rules::default();
        for (i, e) in changed.iter().enumerate() {
            some.index(i as u32, &e.selector, &e.scopes);
        }
        // These are about elements in other trees. (`:host` and `::slotted()`
        // say nothing in the page itself.)
        let global = |p: &Option<PseudoElement>| matches!(p, Some(PseudoElement::Scrollbar | PseudoElement::Highlight(_)));
        if !some.parts.is_empty() || changed.len() > MANY || some.named.keys().chain(some.other.keys()).any(global) {
            return None;
        }
        if changed.is_empty() {
            return Some(news);
        }
        let Some(root) = doc.document_element() else { return None };
        for n in std::iter::once(root).chain(doc.descendants(root)) {
            let Some(e) = doc.element(n) else { continue };
            // All of them are tried, as what they ask for is noted.
            let mut hit = false;
            let mut visit = |ids: &[u32]| {
                for &i in ids {
                    let r = changed[i as usize];
                    hit |= r.near(doc, (n, false), ctx, &|| r.selector.matches(doc, n, ctx)).is_some();
                }
            };
            some.other.values().for_each(|l| visit(l));
            if !some.named.is_empty() {
                let names = Names::of(e);
                for m in some.named.values() {
                    names.all.iter().filter_map(|h| m.get(h)).for_each(|l| visit(l));
                }
            }
            if hit {
                touched.mark(n, false);
            }
        }
        Some(news)
    }
}

trait ByAddress<'a> {
    fn eq_by_address(self, other: impl Iterator<Item = &'a Rc<Stylesheet>>) -> bool;
}
impl<'a, I: Iterator<Item = &'a Rc<Stylesheet>>> ByAddress<'a> for I {
    fn eq_by_address(self, other: impl Iterator<Item = &'a Rc<Stylesheet>>) -> bool {
        self.map(Rc::as_ptr).eq(other.map(Rc::as_ptr))
    }
}
