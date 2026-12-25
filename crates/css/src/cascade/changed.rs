//! Which elements a change of style sheets matters to: those that match a rule
//! that has come or gone. Pages that add rules one at a time would otherwise
//! be styled as a whole each time.

use super::*;
use crate::fast::Names;
use crate::restyle::Touched;

/// More rules than this are not looked at one by one.
const MANY: usize = 4000;

/// Whether two sheets are the same in all but their rules.
fn differ_in_rules(a: &Stylesheet, b: &Stylesheet) -> bool {
    a.fonts == b.fonts
        && a.palettes == b.palettes
        && a.features == b.features
        && a.keyframes == b.keyframes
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
    /// to. Returns false if it takes a new stylist.
    pub fn set_sheets(&mut self, sheets: &[Rc<Stylesheet>], doc: &Document, ctx: &MatchContext, touched: &mut Touched) -> bool {
        let lacks = |l: &[Rc<Stylesheet>], s: &Rc<Stylesheet>| !l.iter().any(|x| Rc::ptr_eq(x, s));
        let gone: Vec<&Rc<Stylesheet>> = self.sheets.iter().filter(|s| lacks(sheets, s)).collect();
        let come: Vec<&Rc<Stylesheet>> = sheets.iter().filter(|s| lacks(&self.sheets, s)).collect();
        let stay = self.sheets.iter().filter(|s| !lacks(sheets, s));
        if !stay.eq_by_address(sheets.iter().filter(|s| !lacks(&self.sheets, s))) {
            return false;
        }
        let none = Stylesheet::default();
        let same = if gone.len() == come.len() {
            gone.iter().zip(&come).all(|(a, b)| differ_in_rules(a, b))
        } else {
            gone.iter().chain(&come).all(|s| differ_in_rules(s, &none))
        };
        if !same {
            return false;
        }
        // The order of layers matters to more than rules.
        let more = |s: &Rc<Stylesheet>| !differ_in_rules(s, &none);
        let layers = |l: &[Rc<Stylesheet>]| l.iter().flat_map(|s| s.layers.clone()).collect::<Vec<_>>();
        if sheets.iter().any(more) && layers(sheets) != layers(&self.sheets) {
            return false;
        }
        let new = Rules::author(sheets, &self.viewport);
        let old = std::mem::replace(&mut self.author, new.clone());
        self.sheets = sheets.to_vec();
        let (a, b) = (&old.entries, &new.entries);
        let start = a.iter().zip(b).take_while(|(a, b)| is_same(a, b)).count();
        let end = a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(a, b)| is_same(a, b)).count();
        let changed: Vec<&Entry> = a[start..a.len() - end].iter().chain(&b[start..b.len() - end]).collect();
        self.features = OnceCell::new();
        self.carousels = OnceCell::new();
        self.look_for_containers();
        let mut some = Rules::default();
        for (i, e) in changed.iter().enumerate() {
            some.index(i as u32, &e.selector, &e.scopes);
        }
        // These are about elements in other trees.
        let elsewhere = !some.host.is_empty() || !some.slotted.is_empty() || !some.parts.is_empty();
        let global = |p: &Option<PseudoElement>| matches!(p, Some(PseudoElement::Scrollbar | PseudoElement::Highlight(_)));
        if elsewhere || changed.len() > MANY || some.named.keys().chain(some.other.keys()).any(global) {
            return false;
        }
        if changed.is_empty() {
            return true;
        }
        let Some(root) = doc.document_element() else { return false };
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
        true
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
