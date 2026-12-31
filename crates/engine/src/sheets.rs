//! Author style sheets: where they come from and in which order they apply.

use rustium_dom::NodeData;
use crate::core::{Core, Cors, Dirty};
use crate::fetcher::Kind;
use crate::policy::Inline;
use rustium_css::parser::LayerName;
use rustium_css::tokenizer::{tokenize, Token};
use rustium_css::{media, ComputedStyle, Stylesheet};
use rustium_dom::NodeId;
use rustium_net::mime_essence;
use rustium_url::Url;
use rustium_dom::quick::HashMap;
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
    /// The sheet that imports it, or did.
    parent: Option<usize>,
    /// The sheet that waits for it, and how many of its own imports are not
    /// there yet.
    importer: Option<usize>,
    /// Something that it imports could not be had.
    lacks: bool,
    /// How the rule that imports it wants it to be asked for.
    pub(crate) wishes: rustium_css::tokenizer::Wishes,
    waiting: usize,
    /// The name of the encoding, for the sheets that it imports.
    pub charset: Option<&'static str>,
    /// The `<style>` or `<link>` element.
    pub owner: Option<NodeId>,
    pub href: Option<String>,
    pub disabled: bool,
    pub loaded: bool,
    /// Scripts may see what is in it.
    pub clean: bool,
    /// The title that it had when its element left it.
    pub title: Option<String>,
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
            parent: None,
            importer: None,
            lacks: false,
            wishes: Default::default(),
            waiting: 0,
            charset: None,
            owner: None,
            href: None,
            disabled: false,
            loaded: false,
            clean: true,
            title: None,
        });
        self.slots.len() - 1
    }

    fn request_sheet(&mut self, slot: usize, url: Url) -> bool {
        self.slots[slot].href = Some(url.to_string());
        let cors = Cors::from_attr(self.slots[slot].owner.and_then(|n| self.doc.attr(n, "crossorigin")));
        let wishes = self.slots[slot].wishes.clone();
        let cors = self.heed(&wishes).unwrap_or(cors);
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
        let ok = ok && !s.lacks;
        let (owner, importer) = (s.owner, s.importer.take());
        if let Some(n) = owner.filter(|n| self.scripting && self.sheet_of.get(n) == Some(&slot)) {
            self.image_event(n, ok);
        }
        if let Some(i) = importer {
            self.slots[i].waiting -= 1;
            self.slots[i].lacks |= !ok;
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
        // Every instance of a component may bring the same style.
        let key = self.slots[slot].href.is_none().then(|| (Rc::<str>::from(css), base.to_string()));
        let known = key.as_ref().and_then(|k| self.parsed.get(k)).and_then(|w| w.upgrade()).filter(|s| s.imports.is_empty());
        let sheet = known.unwrap_or_else(|| Rc::new(Stylesheet::parse_resolving(css, &resolve)));
        if let Some(k) = key {
            if self.parsed.len() > 200 {
                self.parsed.retain(|_, s| s.strong_count() > 0);
            }
            self.parsed.insert(k, Rc::downgrade(&sheet));
        }
        if self.slots[slot].href.is_some() {
            let imports = sheet.imports.iter().filter_map(|i| base.join(crate::pictures::address(&i.url)).ok()).map(|u| u.to_string());
            for u in seen.into_inner().into_iter().chain(imports) {
                self.url_from.insert(u, (base.clone(), self.sheet_policy));
            }
        }
        let depth = self.slots[slot].depth + 1;
        self.slots[slot].imports.clear();
        // Documents that nobody sees load nothing.
        if self.slots[slot].owner.is_none_or(|n| self.in_page(n)) {
            for i in &sheet.imports {
                self.begin_import(slot, i, base, depth);
            }
        }
        let s = &mut self.slots[slot];
        (s.source, s.base, s.loaded) = (css.into(), base.clone(), true);
        s.parts = vec![sheet];
        self.sheet_changed(slot);
    }

    /// Asks for a sheet that another one imports, and puts it behind those that it has.
    fn begin_import(&mut self, slot: usize, i: &rustium_css::parser::Import, base: &Url, depth: usize) -> Option<usize> {
        // The limit also ends import cycles.
        let (address, wishes) = rustium_css::tokenizer::wishes(&i.url);
        let url = base.join(address).ok().filter(|_| depth < 8)?;
        let child = self.add_slot(&rustium_css::media::text(&i.media), i.layer.clone(), depth);
        self.slots[child].wishes = wishes;
        self.slots[child].media = i.media.clone();
        self.slots[child].before = i.before.clone();
        self.slots[child].charset = self.slots[slot].charset;
        self.slots[slot].imports.push(child);
        self.slots[child].parent = Some(slot);
        self.slots[child].owner = self.slots[slot].owner;
        let sent = self.request_sheet(child, url);
        self.slots[child].owner = None;
        self.slots[slot].lacks |= !sent;
        // Its media may come to match later, but nobody waits for that.
        if sent && media::matches(&i.media, &self.viewport) {
            self.slots[child].importer = Some(slot);
            self.slots[slot].waiting += 1;
        }
        Some(child)
    }
    /// Has a sheet import another one that a script has added a rule for.
    pub(crate) fn import(&mut self, slot: usize, at: usize, css: &str) -> Option<usize> {
        let base = self.slots[slot].base.clone();
        let sheet = Stylesheet::parse_resolving(css, &|u: &str| u.to_string());
        let depth = self.slots[slot].depth + 1;
        let child = self.begin_import(slot, sheet.imports.first()?, &base, depth)?;
        let all = &mut self.slots[slot].imports;
        all.pop();
        all.insert(at.min(all.len()), child);
        Some(child)
    }

    /// Whether the title of the element that a sheet comes from lets it apply:
    /// of those with titles only one set does (HTML Standard §4.2.4).
    fn is_wanted(&self, slot: usize) -> bool {
        let Some(n) = self.slots[slot].owner else { return true };
        let Some(e) = self.doc.element(n).filter(|_| self.doc.shadow(self.doc.root(n)).is_none()) else { return true };
        let alternate = e.name == "link" && e.attr("rel").is_some_and(|r| r.split_ascii_whitespace().any(|r| r.eq_ignore_ascii_case("alternate")));
        match e.attr("title").filter(|t| !t.is_empty()) {
            _ if e.name == "link" && e.state.chosen => true,
            Some(t) => self.preferred_set.as_deref() == Some(t),
            None => !alternate,
        }
    }
    /// The first title there is names the set that applies.
    fn note_title(&mut self, n: NodeId) {
        let Some(e) = self.doc.element(n).filter(|_| self.preferred_set.is_none()) else { return };
        let alternate = e.attr("rel").is_some_and(|r| e.name == "link" && r.split_ascii_whitespace().any(|r| r.eq_ignore_ascii_case("alternate")));
        if let Some(t) = e.attr("title").filter(|t| !t.is_empty() && !alternate).map(str::to_string) {
            if self.doc.shadow(self.doc.root(n)).is_none() {
                self.preferred_set = Some(t);
            }
        }
    }
    /// Lets go of a sheet that its element has no more.
    fn orphan(&mut self, slot: usize, n: NodeId) {
        let title = self.doc.attr(n, "title").filter(|t| !t.is_empty()).map(str::to_string);
        let s = &mut self.slots[slot];
        (s.owner, s.title) = (None, title);
    }

    /// Style sheets in the order that they apply, for the tree of a document
    /// or shadow root.
    pub(crate) fn sheet_order(&self, root: NodeId) -> Vec<usize> {
        self.in_order(root, self.sheet_of.iter().filter(|(&n, _)| self.doc.root(n) == root).map(|(&n, &s)| (n, s)).collect())
    }
    /// The same, given the sheets of elements in the tree.
    fn in_order(&self, root: NodeId, mut owned: Vec<(NodeId, usize)>) -> Vec<usize> {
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
        if let Some(t) = self.transitions().find(|t| t.root == Some(root)) {
            return vec![t.sheet.clone()];
        }
        let mut out = Vec::new();
        for s in self.sheet_order(root) {
            if !self.is_wanted(s) {
                continue;
            }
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

    /// Has styles follow a sheet that is not what it was.
    pub(crate) fn sheet_changed(&mut self, slot: usize) {
        let mut roots: Vec<NodeId> = self.adopted.iter().filter(|(_, l)| l.contains(&slot)).map(|(&r, _)| r).collect();
        match self.slots[slot].owner {
            Some(n) => roots.push(self.doc.root(n)),
            None => {
                // Sheets that are in no tree yet, like new ones of scripts, are
                // no matter.
                if let Some(by) = self.slots[slot].parent.filter(|&p| self.slots[p].imports.contains(&slot)) {
                    return self.sheet_changed(by);
                }
                roots.extend(self.sheet_of.iter().filter(|(_, &s)| s == slot).map(|(&n, _)| self.doc.root(n)));
            }
        }
        roots.into_iter().for_each(|r| self.tree_changed(r));
    }
    /// The same for all sheets of a tree.
    pub(crate) fn tree_changed(&mut self, root: NodeId) {
        if root != self.doc.page && matches!(self.doc.node(root).data, NodeData::Document) {
            return;
        }
        if self.doc.shadow(root).is_none() && root != self.doc.page || self.stylist.is_none() {
            self.dirty = Dirty::Sheets;
        } else if self.resheeted.insert(root) {
            self.mark(Dirty::Some);
        }
    }
    /// Gives the stylist the new sheets of shadow trees, if that is all there
    /// is to do.
    pub(crate) fn resheet(&mut self) {
        if self.resheeted.is_empty() {
            return;
        }
        // The others may be put into the page later.
        let (roots, out) = std::mem::take(&mut self.resheeted).into_iter().partition::<Vec<_>, _>(|&r| self.in_page(r));
        self.resheeted = out.into_iter().collect();
        if self.dirty == Dirty::Sheets {
            return;
        }
        let page = self.doc.page;
        if roots.contains(&page) {
            let sheets = self.sheets();
            let cx = self.match_context();
            let Some(stylist) = &mut self.stylist else { return };
            let cx = rustium_css::MatchContext { log: Some(stylist.log.clone()), ..cx };
            let news = stylist.set_sheets(&sheets, &self.doc, &cx, &mut self.touched);
            let Some(news) = news else {
                self.dirty = Dirty::Sheets;
                return;
            };
            if news.fonts {
                self.web_fonts.set_rules(&sheets, &self.viewport);
                self.refonted = true;
            }
            if !news.keyframes.is_empty() {
                let moves = |s: &Rc<ComputedStyle>| rustium_css::animate::animations(s).iter().any(|a| news.keyframes.contains(&a.name));
                self.styles.all().filter(|(_, s)| moves(s)).for_each(|(n, _)| self.touched.mark(n, false));
            }
        }
        let roots: Vec<NodeId> = roots.into_iter().filter(|&r| r != page).collect();
        let sheets: Vec<_> = roots.iter().map(|&r| self.sheets_of(r)).collect();
        let Some(stylist) = &mut self.stylist else { return };
        if !sheets.iter().flatten().all(|s| s.is_local()) {
            self.dirty = Dirty::Sheets;
            return;
        }
        for (r, sheets) in roots.into_iter().zip(sheets) {
            stylist.set_shadow_sheets(&[r], &sheets);
            if let Some(s) = self.doc.shadow(r) {
                self.touched.mark(s.host, true);
            }
        }
    }

    /// Gives the shadow trees their own sheets.
    pub(crate) fn add_shadow_sheets(&self, stylist: &mut rustium_css::Stylist) {
        if !self.doc.has_shadow {
            return;
        }
        // Trees of the same kind of component often share their sheets.
        let mut groups: Vec<(Vec<usize>, Vec<NodeId>)> = Vec::new();
        let mut known: HashMap<Vec<usize>, usize> = HashMap::default();
        let mut owned: HashMap<NodeId, Vec<(NodeId, usize)>> = HashMap::default();
        for o in self.transitions().filter_map(|t| t.root) {
            stylist.set_shadow_sheets(&[o], &self.sheets_of(o));
        }
        for (&n, &s) in &self.sheet_of {
            owned.entry(self.doc.root(n)).or_default().push((n, s));
        }
        for n in self.everything_in(self.doc.page) {
            if self.doc.shadow(n).is_none() || self.doc.is_overlay(n) {
                continue;
            }
            let order = self.in_order(n, owned.remove(&n).unwrap_or_default());
            match known.get(&order) {
                Some(&i) => groups[i].1.push(n),
                None => {
                    known.insert(order.clone(), groups.len());
                    groups.push((order, vec![n]));
                }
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
            self.tree_changed(self.doc.root(n));
        }
        self.find_sheet(n, had);
        if let Some(s) = had.filter(|s| self.sheet_of.get(&n) != Some(s)) {
            self.orphan(s, n);
        }
    }
    /// The sheet of an element. In documents that nobody sees, `<style>` gets
    /// one when somebody asks.
    pub(crate) fn sheet_for(&mut self, n: NodeId) -> Option<usize> {
        if self.in_page(n) {
            return self.sheet_of.get(&n).copied();
        }
        let root = self.doc.composed_root(n);
        let is_css = |t: &str| t.is_empty() || t.eq_ignore_ascii_case("text/css");
        if !matches!(self.doc.node(root).data, NodeData::Document) || !self.doc.is_html(n, "style") || !self.doc.attr(n, "type").is_none_or(is_css) {
            if let Some(s) = self.sheet_of.remove(&n).filter(|_| !matches!(self.doc.node(root).data, NodeData::Document)) {
                self.slots[s].owner = None;
            }
            return None;
        }
        if let Some(&s) = self.sheet_of.get(&n) {
            return Some(s);
        }
        let (css, media) = (self.doc.text_content(n), self.doc.attr(n, "media").unwrap_or("").to_string());
        let slot = self.add_slot(&media, None, 0);
        self.slots[slot].owner = Some(n);
        self.sheet_of.insert(n, slot);
        let base = self.base.clone();
        self.fill_slot(slot, &css, &base);
        Some(slot)
    }
    fn find_sheet(&mut self, n: NodeId, had: Option<usize>) {
        if !self.in_page(n) {
            return;
        }
        let Some(e) = self.doc.element(n) else { return };
        let plain = e.name == "style";
        let is_css = e.attr("type").is_none_or(|t| if plain { t.is_empty() || t.eq_ignore_ascii_case("text/css") } else { t.trim().is_empty() || mime_essence(t) == "text/css" });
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
            self.note_title(n);
            let slot = self.add_slot(&media, None, 0);
            self.slots[slot].owner = Some(n);
            self.sheet_of.insert(n, slot);
            let base = self.base.clone();
            self.fill_slot(slot, &css, &base);
            self.settle_sheet(slot, true);
        } else if e.attr("disabled").is_none() {
            let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
            let is_sheet = rel.split_ascii_whitespace().any(|r| r == "stylesheet");
            if !is_sheet {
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
            self.note_title(n);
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
