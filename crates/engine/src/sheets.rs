//! Author style sheets: where they come from and in which order they apply.

use crate::core::{Core, Cors, Dirty};
use crate::fetcher::Kind;
use crate::policy::Inline;
use rustium_css::parser::LayerName;
use rustium_css::tokenizer::{tokenize, Token};
use rustium_css::{media, Stylesheet};
use rustium_dom::NodeId;
use rustium_net::mime_essence;
use rustium_url::Url;
use std::collections::HashMap;
use std::rc::Rc;

/// An author style sheet, or one that is still loading.
pub(crate) struct Slot {
    /// The contents: one sheet, or one for each rule once scripts have
    /// changed the list of rules.
    pub parts: Vec<Rc<Stylesheet>>,
    pub source: Rc<str>,
    pub base: Url,
    pub media: Rc<[Token]>,
    pub media_text: String,
    pub layer: Option<Rc<str>>,
    /// The layers that the importing sheet declares before.
    before: Vec<LayerName>,
    /// Slots of `@import`ed sheets, which come before this one's own rules.
    pub imports: Vec<usize>,
    depth: usize,
    /// The sheet that imports it, and how many of its own imports are not
    /// there yet.
    importer: Option<usize>,
    waiting: usize,
    /// The name of the encoding, for the sheets that it imports.
    pub charset: Option<&'static str>,
    /// The `<style>` or `<link>` element.
    pub owner: Option<NodeId>,
    pub href: Option<String>,
    pub disabled: bool,
    pub loaded: bool,
}

impl Core {
    pub(crate) fn add_slot(&mut self, media: &str, layer: Option<Rc<str>>, depth: usize) -> usize {
        self.slots.push(Slot {
            parts: Vec::new(),
            source: "".into(),
            base: self.base.clone(),
            media: tokenize(media).into(),
            media_text: media.trim().to_string(),
            layer,
            before: Vec::new(),
            imports: Vec::new(),
            depth,
            importer: None,
            waiting: 0,
            charset: None,
            owner: None,
            href: None,
            disabled: false,
            loaded: false,
        });
        self.slots.len() - 1
    }

    fn request_sheet(&mut self, slot: usize, url: Url) -> bool {
        self.slots[slot].href = Some(url.to_string());
        let cors = Cors::from_attr(self.slots[slot].owner.and_then(|n| self.doc.attr(n, "crossorigin")));
        if self.request_as(Kind::Sheet(slot), url, "text/css,*/*;q=0.1", cors) {
            self.pending_sheets += 1;
            return true;
        }
        false
    }

    /// Whether a sheet came from the origin of the page all the way.
    pub(crate) fn is_near(&self, url: &Url, slot: usize) -> bool {
        let asked = self.slots[slot].href.as_ref().and_then(|h| self.base.join(h).ok());
        url.origin() == self.origin && asked.is_some_and(|u| u.origin() == self.origin)
    }

    /// Tells the element that a sheet belongs to when it and all that it
    /// imports have arrived.
    pub(crate) fn settle_sheet(&mut self, slot: usize, ok: bool) {
        let s = &mut self.slots[slot];
        if s.waiting > 0 {
            return;
        }
        let (owner, importer) = (s.owner, s.importer.take());
        if let Some(n) = owner.filter(|n| self.scripting && self.sheet_of.get(n).is_none_or(|&s| s == slot)) {
            self.image_event(n, ok);
        }
        if let Some(i) = importer {
            self.slots[i].waiting -= 1;
            self.settle_sheet(i, true);
        }
    }

    pub(crate) fn fill_slot(&mut self, slot: usize, css: &str, base: &Url) {
        let seen = std::cell::RefCell::new(Vec::new());
        let resolve = |u: &str| {
            let u = base.join(u).map_or_else(|_| u.to_string(), |u| u.to_string());
            seen.borrow_mut().push(u.clone());
            u
        };
        let sheet = Stylesheet::parse_resolving(css, &resolve);
        if self.slots[slot].href.is_some() {
            let imports = sheet.imports.iter().filter_map(|i| base.join(&i.url).ok()).map(|u| u.to_string());
            for u in seen.into_inner().into_iter().chain(imports) {
                self.url_from.insert(u, (base.clone(), self.sheet_policy));
            }
        }
        let depth = self.slots[slot].depth + 1;
        self.slots[slot].imports.clear();
        for i in &sheet.imports {
            // The limit also ends import cycles.
            let Some(url) = base.join(&i.url).ok().filter(|_| depth < 8) else { continue };
            let child = self.add_slot("", i.layer.clone(), depth);
            self.slots[child].media = i.media.clone();
            self.slots[child].before = i.before.clone();
            self.slots[child].charset = self.slots[slot].charset;
            self.slots[slot].imports.push(child);
            self.slots[child].owner = self.slots[slot].owner;
            let sent = self.request_sheet(child, url);
            self.slots[child].owner = None;
            // Its media may come to match later, but nobody waits for that.
            if sent && media::matches(&i.media, &self.viewport) {
                self.slots[child].importer = Some(slot);
                self.slots[slot].waiting += 1;
            }
        }
        let s = &mut self.slots[slot];
        (s.source, s.base, s.loaded) = (css.into(), base.clone(), true);
        s.parts = vec![Rc::new(sheet)];
        self.dirty = Dirty::Sheets;
    }

    /// Style sheets in the order that they apply, for the tree of a document
    /// or shadow root.
    pub(crate) fn sheet_order(&self, root: NodeId) -> Vec<usize> {
        let mut owned: Vec<(NodeId, usize)> =
            self.sheet_of.iter().filter(|(&n, _)| self.doc.root(n) == root).map(|(&n, &s)| (n, s)).collect();
        if owned.len() > 1 {
            let places: HashMap<NodeId, usize> = self.doc.descendants(root).enumerate().map(|(i, n)| (n, i)).collect();
            owned.sort_by_key(|(n, _)| places.get(n).copied());
        }
        owned.into_iter().map(|(_, s)| s).chain(self.adopted.get(&root).into_iter().flatten().copied()).collect()
    }

    /// The sheets of the page itself in cascade order.
    pub(crate) fn sheets(&self) -> Vec<Rc<Stylesheet>> {
        self.sheets_of(self.doc.page)
    }
    pub(crate) fn sheets_of(&self, root: NodeId) -> Vec<Rc<Stylesheet>> {
        fn add(p: &Core, slot: usize, out: &mut Vec<Rc<Stylesheet>>) {
            let s = &p.slots[slot];
            if !s.before.is_empty() {
                out.push(Rc::new(Stylesheet { layers: s.before.clone(), ..Default::default() }));
            }
            if s.disabled || !media::matches(&s.media, &p.viewport) {
                return;
            }
            let start = out.len();
            for &i in &s.imports {
                add(p, i, out);
            }
            out.extend(s.parts.iter().cloned());
            if s.layer.is_some() {
                out.insert(start, Rc::default());
                for sheet in &mut out[start..] {
                    *sheet = Rc::new(sheet.nested_in(&Rc::from([]), s.layer.as_ref()));
                }
            }
        }
        let mut out = Vec::new();
        for s in self.sheet_order(root) {
            let start = out.len();
            add(self, s, &mut out);
            let Some(parent) = self.slots[s].owner.and_then(|n| self.doc.parent(n)) else { continue };
            for sheet in &mut out[start..] {
                if sheet.rules.iter().any(|r| r.scopes.iter().any(|s| s.roots.is_none())) {
                    let owner = self.doc.shadow(parent).map_or(parent, |s| s.host);
                    *sheet = Rc::new(Stylesheet { owner: Some(owner), ..(**sheet).clone() });
                }
            }
        }
        out
    }

    /// Gives the shadow trees their own sheets.
    pub(crate) fn add_shadow_sheets(&self, stylist: &mut rustium_css::Stylist) {
        if !self.doc.has_shadow {
            return;
        }
        // Trees of the same kind of component often share their sheets.
        let mut groups: Vec<(Vec<usize>, Vec<NodeId>)> = Vec::new();
        for n in self.everything_in(self.doc.page) {
            if self.doc.shadow(n).is_none() {
                continue;
            }
            let order = self.sheet_order(n);
            match groups.iter_mut().find(|g| g.0 == order) {
                Some(g) => g.1.push(n),
                None => groups.push((order, vec![n])),
            }
        }
        for (_, roots) in groups {
            stylist.set_shadow_sheets(&roots, &self.sheets_of(roots[0]));
        }
    }

    /// Looks again at a `<style>` or `<link>` element that has changed.
    pub(crate) fn refresh_sheet(&mut self, n: NodeId) {
        let had = self.sheet_of.remove(&n);
        if had.is_some() {
            self.dirty = Dirty::Sheets;
        }
        if !self.in_page(n) {
            return;
        }
        let Some(e) = self.doc.element(n) else { return };
        let is_css = e.attr("type").is_none_or(|t| t.trim().is_empty() || mime_essence(t) == "text/css");
        if !is_css {
            return;
        }
        let media = e.attr("media").unwrap_or("").to_string();
        if e.name == "style" {
            let css = self.doc.text_content(n);
            let asker = self.asker_of(n, false);
            if !css.is_empty() && !self.may_inline(Inline::Style, &asker, &css) {
                if self.scripting {
                    self.image_event(n, false);
                }
                return;
            }
            let slot = self.add_slot(&media, None, 0);
            self.slots[slot].owner = Some(n);
            self.sheet_of.insert(n, slot);
            let base = self.base.clone();
            self.fill_slot(slot, &css, &base);
            self.settle_sheet(slot, true);
        } else if e.attr("disabled").is_none() {
            let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
            let is_sheet = rel.split_ascii_whitespace().any(|r| r == "stylesheet");
            if !is_sheet || !e.state.chosen && rel.split_ascii_whitespace().any(|r| r == "alternate") {
                return;
            }
            let href = e.attr("href").filter(|h| !h.trim().is_empty());
            let Some(url) = href.and_then(|h| self.resolve(h).ok()) else { return };
            // Only its media may have changed.
            if let Some(s) = had.filter(|&s| self.slots[s].href.as_ref() == Some(&url.to_string())) {
                self.slots[s].media = tokenize(&media).into();
                self.slots[s].media_text = media;
                self.sheet_of.insert(n, s);
                return;
            }
            let slot = self.add_slot(&media, None, 0);
            self.slots[slot].owner = Some(n);
            self.sheet_of.insert(n, slot);
            self.asker_policy = self.policy_of(n);
            if !self.request_sheet(slot, url) {
                self.settle_sheet(slot, false);
            }
        }
    }
}
