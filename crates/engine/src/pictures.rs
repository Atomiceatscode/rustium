//! What `<img>` elements show, and when they change it (HTML Standard
//! §4.8.4.3.5, "Updating the image data").
//!
//! Images are kept by a key: the address, with the pixel density behind it if
//! that is not one. `Element::current_src` is the key of what an element
//! shows, and `Wanted::next` that of what will take its place once it is
//! there.

/// A sheet with a hill on it that is torn in two.
const ICON: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'><path d='M1.5.5h9l4 4v3l-3 2-2-2-3 3-2-2-3 2z' fill='#fff' stroke='#8a8f96'/>\
<path d='M10.500.500v4h4' fill='#dfe3e8' stroke='#8a8f96'/><path d='M2 9.800l2.500-1.700 2 2 3-3 2 2 2.500-1.700V5H10V1H2z' fill='#cfe3f7'/>\
<path d='M1.500 13l3-2 2 2 3-3 2 2 3-2v5.500h-13z' fill='#7dbb6b' stroke='#8a8f96'/></svg>";

use crate::core::{After, Core, Cors, Dirty};
use crate::fetcher::Kind;
use crate::images::{self, Source};
use rustium_dom::{NodeId, Wanted};

/// The address in the key of an image.
pub(crate) fn address(key: &str) -> &str {
    key.split('\u{1}').next().unwrap_or(key)
}
fn key_for(url: &str, density: f32) -> String {
    if density == 1.0 { url.to_string() } else { format!("{url}\u{1}{density}") }
}
/// Image pixels per CSS pixel, from the key of an image.
pub(crate) fn density(key: &str) -> f32 {
    key.split('\u{1}').nth(1).and_then(|d| d.parse().ok()).unwrap_or(1.0)
}

const POLICIES: [&str; 8] = [
    "no-referrer", "no-referrer-when-downgrade", "same-origin", "origin", "strict-origin", "origin-when-cross-origin",
    "strict-origin-when-cross-origin", "unsafe-url",
];

impl Core {
    pub(crate) fn is_img(&self, n: NodeId) -> bool {
        self.doc.is_html(n, "img")
    }
    pub(crate) fn wanted(&mut self, n: NodeId) -> Option<&mut Wanted> {
        self.doc.element_mut(n).map(|e| &mut **e.wanted.get_or_insert_default())
    }
    fn is_loaded(&self, key: &str) -> bool {
        self.images.get(key).is_some_and(|i| i.loaded == Some(true))
    }
    /// Whether what an `<img>` shows depends on more than its `src`.
    fn has_choice(&self, n: NodeId) -> bool {
        self.doc.attr(n, "srcset").is_some() || self.doc.parent(n).is_some_and(|p| self.doc.is_html(p, "picture"))
    }

    /// An attribute was set or taken away, of an `<img>` or a `<source>`.
    pub(crate) fn image_attribute(&mut self, n: NodeId, name: &str, old: Option<&str>, new: Option<&str>) {
        if !self.is_img(n) {
            if matches!(name, "srcset" | "sizes" | "media" | "type" | "width" | "height") && old != new {
                self.source_changed(n, self.doc.parent(n), self.doc.next_sibling(n));
            }
            return;
        }
        let policy = |v: Option<&str>| POLICIES.iter().position(|p| v.is_some_and(|v| v.eq_ignore_ascii_case(p)));
        let changed = match name {
            "src" | "srcset" | "sizes" => name == "src" && new.is_some() || old != new,
            "crossorigin" => Cors::from_attr(old) != Cors::from_attr(new),
            "referrerpolicy" => policy(old) != policy(new),
            _ => false,
        };
        if changed || matches!(name, "srcset" | "sizes") && new.is_some() {
            self.image_changed(n);
        }
    }
    /// Something happened to a `<source>`: the images after it may change.
    pub(crate) fn source_changed(&mut self, source: NodeId, parent: Option<NodeId>, next: Option<NodeId>) {
        if !self.doc.is_html(source, "source") {
            return;
        }
        let Some(p) = parent.filter(|&p| self.doc.is_html(p, "picture")) else { return };
        let all = self.doc.children(p);
        let from = next.and_then(|n| all.iter().position(|&c| c == n)).unwrap_or(all.len());
        for n in all[from..].to_vec() {
            if self.is_img(n) {
                self.image_changed(n);
            }
        }
    }
    /// A child came into a `<picture>`, or went out of it.
    pub(crate) fn picture_child(&mut self, n: NodeId, parent: Option<NodeId>, next: Option<NodeId>) {
        if !parent.is_some_and(|p| self.doc.is_html(p, "picture")) {
            return;
        }
        if self.is_img(n) {
            self.image_changed(n);
        } else {
            self.source_changed(n, parent, next);
        }
    }

    /// Something that decides what an image shows has changed. That counts at
    /// the end of the script.
    pub(crate) fn image_changed(&mut self, n: NodeId) {
        if !self.is_img(n) {
            return;
        }
        if crate::js::node::doc_of(self, n) != self.doc.page {
            // Whoever shows it later starts anew.
            if let Some(e) = self.doc.element_mut(n) {
                (e.wanted, e.current_src, e.state.deferred) = (None, None, false);
            }
            return;
        }
        self.note_source(n);
        // Those who wait hear of it at once, unless it may stay as it is.
        let current = self.doc.element(n).and_then(|e| e.current_src.clone()).unwrap_or_default();
        if !self.is_loaded(&current) || self.wanted(n).is_some_and(|w| w.next.is_some()) {
            self.turn_image(n);
        } else if let Some(w) = self.wanted(n) {
            w.turn += 1;
        }
        let has_choice = self.has_choice(n);
        if !has_choice && self.doc.attr(n, "src").is_none_or(str::is_empty) {
            self.turn_image(n);
            self.forget_image(n);
            self.show_image(n, String::new());
        }
        let src = self.doc.attr(n, "src").filter(|s| !s.is_empty() && !has_choice);
        // What is there already is shown at once.
        if let Some(url) = src.and_then(|s| self.resolve(s).ok()) {
            let (key, cors) = (url.to_string(), Cors::from_attr(self.doc.attr(n, "crossorigin")));
            self.share_image(&key, cors);
            if self.images.get(&key).is_some_and(|i| i.loaded == Some(true) && i.cors == cors) {
                if key != current {
                    self.turn_image(n);
                }
                self.forget_image(n);
                self.show_image(n, key);
                self.image_event(n, true);
                return;
            }
        }
        if !self.scripting {
            return self.update_image(n);
        }
        let Some(w) = self.wanted(n) else { return };
        if !std::mem::replace(&mut w.due, true) {
            self.after.push_back(After::Image(n));
        }
    }
    /// Finds out which `<source>` an image has its size from.
    fn note_source(&mut self, n: NodeId) {
        let source = images::source_of(&self.doc, n, &self.viewport).filter(|&s| ["width", "height"].iter().any(|a| self.doc.attr(s, a).is_some()));
        let before = match source {
            Some(s) => self.doc.sized_by.insert(n, s),
            None => self.doc.sized_by.remove(&n),
        };
        if source.is_some() || before.is_some() {
            self.touch(|_, t, _| t.mark(n, true));
            self.mark(Dirty::Some);
        }
    }
    /// An image is part of the page now.
    pub(crate) fn image_arrived(&mut self, n: NodeId) {
        let Some(e) = self.doc.element(n) else { return };
        if e.wanted.as_ref().is_some_and(|w| w.due) {
            return;
        }
        if e.state.deferred {
            self.defers(n);
        } else if e.current_src.is_none() {
            self.update_image(n);
        }
    }

    /// An element no longer waits for anything.
    fn forget_image(&mut self, n: NodeId) {
        if let Some(w) = self.wanted(n) {
            (w.next, w.due, w.quiet) = (None, false, false);
        }
        if let Some(e) = self.doc.element_mut(n) {
            e.state.deferred = false;
        }
        let mut idle = Vec::new();
        for (key, i) in self.images.iter_mut().filter(|(_, i)| i.loaded.is_none()) {
            let before = i.waiting.len();
            i.waiting.retain(|&w| w != n);
            if before > 0 && i.waiting.is_empty() {
                idle.push(Kind::Image(key.clone()));
            }
        }
        // Nobody needs them, so the `load` event need not wait for them.
        for kind in idle {
            if !self.aside.contains(&kind) {
                self.set_aside(kind);
            }
        }
    }
    fn show_image(&mut self, n: NodeId, key: String) {
        let Some(e) = self.doc.element_mut(n) else { return };
        if e.current_src.as_deref() != Some(&*key) {
            (e.current_src, e.state.broken) = (Some(key), false);
        }
        self.mark(Dirty::Layout);
    }
    /// Something else is in the place of an image that could not be loaded.
    pub(crate) fn set_broken(&mut self, n: NodeId, broken: bool) {
        let Some(e) = self.doc.element_mut(n).filter(|e| e.state.broken != broken) else { return };
        e.state.broken = broken;
        self.mark(Dirty::Layout);
    }
    /// The picture shown for images that are not there.
    pub(crate) fn have_icon(&mut self) {
        thread_local!(static DRAWN: Option<std::rc::Rc<rustium_paint::Bitmap>> = rustium_paint::render_document(ICON, 0.0).map(std::rc::Rc::new));
        if !self.res.images.contains_key(rustium_layout::BROKEN) {
            self.res.images.extend(DRAWN.with(|b| b.clone()).map(|b| (rustium_layout::BROKEN.to_string(), b)));
        }
    }
    /// Another image is wanted from now on.
    fn turn_image(&mut self, n: NodeId) {
        if let Some(w) = self.wanted(n) {
            w.turn += 1;
            w.since = w.turn;
        }
        self.tell_decoders(n);
    }
    fn tell_decoders(&mut self, n: NodeId) {
        if self.wanted(n).is_some_and(|w| w.heard) {
            self.after.push_back(After::Decoded(n));
        }
    }

    /// Chooses the image of an element and asks for it.
    pub(crate) fn update_image(&mut self, n: NodeId) {
        if !self.is_img(n) || crate::js::node::doc_of(self, n) != self.doc.page {
            return;
        }
        self.note_source(n);
        let Some(w) = self.wanted(n) else { return };
        w.due = false;
        let waking = self.waking == Some(n);
        let has_choice = self.has_choice(n);
        if has_choice && !self.choosing.contains(&n) {
            self.choosing.push(n);
        }
        let auto = self.auto_width(n);
        let source = images::select(&self.doc, n, &self.viewport, auto, &|u| self.is_there(u));
        let Some(source) = source else {
            let named = self.doc.attr(n, "src").is_some();
            if named && !waking && self.is_lazy(n) && !self.in_page(n) && self.defers(n) {
                return;
            }
            self.forget_image(n);
            self.show_image(n, String::new());
            if named {
                self.image_event(n, false);
            }
            return;
        };
        let current = self.doc.element(n).and_then(|e| e.current_src.clone()).unwrap_or_default();
        let next = self.wanted(n).and_then(|w| w.next.clone());
        let Some(key) = self.key_of(&source) else {
            self.forget_image(n);
            self.images.insert(source.url.clone(), crate::core::ImageState { loaded: Some(false), ..Default::default() });
            self.show_image(n, source.url);
            return self.image_event(n, false);
        };
        let waits = |k: &str| self.images.get(k).is_some_and(|i| i.loaded.is_none() && i.waiting.contains(&n));
        if waits(next.as_deref().unwrap_or(&current)) && next.as_deref().unwrap_or(&current) == key {
            return;
        }
        if key != current && self.is_loaded(&current) {
            if let Some(w) = self.wanted(n) {
                w.since = w.turn;
            }
            self.tell_decoders(n);
        }
        self.forget_image(n);
        self.start_image(n, key, &current);
    }
    /// Whether an image need not be loaded any more.
    fn is_there(&self, url: &str) -> bool {
        url.starts_with("data:") || self.resolve(url).is_ok_and(|u| {
            let u = u.to_string();
            self.images.iter().any(|(k, i)| i.loaded == Some(true) && address(k) == u)
        })
    }
    fn key_of(&self, s: &Source) -> Option<String> {
        Some(key_for(&self.resolve(&s.url).ok()?.to_string(), s.density))
    }
    /// Asks for an image that an element is to show instead of its current one.
    fn start_image(&mut self, n: NodeId, key: String, current: &str) {
        let cors = Cors::from_attr(self.doc.attr(n, "crossorigin"));
        self.share_image(&key, cors);
        let there = self.images.get(&key).is_some_and(|i| i.loaded == Some(true) && i.cors == cors);
        if there {
            self.show_image(n, key);
            return self.image_event(n, true);
        }
        // The one before stays until there is something to show.
        if self.is_loaded(current) {
            if let Some(w) = self.wanted(n) {
                w.next = Some(key.clone());
            }
        } else {
            self.show_image(n, key.clone());
        }
        if self.defers(n) {
            return;
        }
        // Those that have failed get another chance.
        if self.images.get(&key).is_some_and(|i| i.loaded == Some(false)) {
            self.images.remove(&key);
        }
        let fresh = !self.images.contains_key(&key);
        let policy = self.policy_of(n);
        self.ask_for_image(n, policy, &key);
        match self.images.get_mut(&key) {
            Some(i) if i.loaded.is_none() => {
                if !i.waiting.contains(&n) {
                    i.waiting.push(n);
                }
                if fresh && (self.waking == Some(n) || self.is_lazy(n)) {
                    self.set_aside(Kind::Image(key));
                }
            }
            Some(i) => {
                let ok = i.loaded == Some(true);
                self.image_came(n, &key, ok);
            }
            None => {}
        }
    }
    /// What an element waited for is there, or could not be loaded.
    pub(crate) fn image_came(&mut self, n: NodeId, key: &str, ok: bool) {
        if self.is_img(n) {
            let Some(w) = self.wanted(n) else { return };
            let quiet = std::mem::take(&mut w.quiet);
            if w.next.as_deref() == Some(key) {
                w.next = None;
                if quiet && !ok {
                    return;
                }
                self.show_image(n, key.to_string());
            } else if self.doc.element(n).is_some_and(|e| e.current_src.as_deref() != Some(key)) {
                return;
            }
            self.tell_decoders(n);
            if quiet && !ok {
                return;
            }
        }
        self.image_event(n, ok);
    }

    /// An image with `loading=lazy` has come near the viewport.
    pub(crate) fn wake_image(&mut self, n: NodeId) {
        let Some(e) = self.doc.element(n) else { return };
        let current = e.current_src.clone().unwrap_or_default();
        let key = e.wanted.as_ref().and_then(|w| w.next.clone()).unwrap_or(current.clone());
        if key.is_empty() || self.is_lazy(n) && images::is_auto(&self.doc, n) {
            return self.update_image(n);
        }
        self.start_image(n, key, &current);
    }

    /// Takes an image that is there already with another density.
    fn share_image(&mut self, key: &str, cors: Cors) {
        if self.images.contains_key(key) {
            return;
        }
        let same = |k: &str, i: &crate::core::ImageState| i.loaded == Some(true) && i.cors == cors && address(k) == address(key);
        let Some((other, i)) = self.images.iter().find(|(k, i)| same(k, i)) else { return };
        let new = crate::core::ImageState { cors, clean: i.clean, loaded: Some(true), when: i.when, ..Default::default() };
        let Some(b) = self.res.images.get(other) else { return };
        let mut b = (**b).clone();
        b.set_density(density(other), density(key));
        self.res.images.insert(key.to_string(), std::rc::Rc::new(b));
        self.images.insert(key.to_string(), new);
    }

    /// An image has become lazy before anything was asked for.
    pub(crate) fn delay_image(&mut self, n: NodeId) {
        let waits = |k: &str| self.images.get(k).is_some_and(|i| i.loaded.is_none() && i.waiting.contains(&n));
        let e = self.doc.element(n);
        if e.and_then(|e| e.current_src.as_deref()).is_some_and(waits) && !self.in_page(n) {
            self.forget_image(n);
            self.defers(n);
        }
    }

    /// Chooses anew for all elements where this can depend on the viewport.
    pub(crate) fn images_react(&mut self) {
        for n in self.choosing.clone() {
            self.image_reacts(n);
        }
    }
    fn image_reacts(&mut self, n: NodeId) {
        let Some(e) = self.doc.element(n) else { return };
        if e.wanted.as_ref().is_some_and(|w| w.due) || crate::js::node::doc_of(self, n) != self.doc.page || !self.has_choice(n) {
            return;
        }
        let current = e.current_src.clone().unwrap_or_default();
        let next = e.wanted.as_ref().and_then(|w| w.next.clone());
        let deferred = e.state.deferred;
        let auto = self.auto_width(n);
        let Some(source) = images::select(&self.doc, n, &self.viewport, auto, &|u| self.is_there(u)) else { return };
        let Some(key) = self.key_of(&source) else { return };
        let now = next.as_deref().unwrap_or(&current);
        if address(&key) == address(now) {
            // The same picture stands for another number of pixels.
            if next.is_none() && key != current && self.is_loaded(&current) {
                let cors = self.images.get(&current).map_or(Cors::No, |i| i.cors);
                self.share_image(&key, cors);
                self.show_image(n, key);
            } else if deferred && self.is_there(&source.url) {
                self.forget_image(n);
                self.start_image(n, key, "");
            }
            return;
        }
        self.forget_image(n);
        if let Some(w) = self.wanted(n) {
            w.turn += 1;
            w.since = w.turn;
            w.quiet = true;
        }
        self.start_image(n, key, &current);
    }

    /// The width that `sizes=auto` stands for, if the element may have it.
    fn auto_width(&mut self, n: NodeId) -> Option<f32> {
        if !self.is_lazy(n) || !images::is_auto(&self.doc, n) {
            return None;
        }
        // One that is not rendered stays with what it had.
        let here = self.in_page(n);
        let now = self.content_size(n).filter(|_| here).map(|s| s.0);
        let w = self.wanted(n)?;
        w.width = now.or(w.width).filter(|_| here);
        w.width
    }
    /// Chooses anew for elements with `sizes=auto` that have another width.
    pub(crate) fn auto_sizes_react(&mut self) {
        for n in self.choosing.clone() {
            if !self.is_lazy(n) || !images::is_auto(&self.doc, n) || !self.in_page(n) {
                continue;
            }
            let before = self.wanted(n).and_then(|w| w.width);
            if self.auto_width(n) != before {
                self.image_reacts(n);
            }
        }
    }
}
