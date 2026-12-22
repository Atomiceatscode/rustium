//! What pointer and keyboard do to a page.

use crate::core::{Action, Core, Dirty};
use crate::forms;
use rustium_css::selector::Simple;
use rustium_css::style::Cursor;
use rustium_dom::{Document, NodeId};
use rustium_net::Request;
use rustium_url::Url;

impl Core {
    // ---- interaction --------------------------------------------------

    pub fn max_scroll(&self) -> (f32, f32) {
        if self.styles.viewport_locked {
            return (0.0, 0.0);
        }
        let (w, h) = self.size();
        ((w - self.viewport.width).max(0.0), (h - self.viewport.height).max(0.0))
    }

    pub(crate) fn clamp_scroll(&mut self) {
        let (mx, my) = self.max_scroll();
        let s = &mut self.scroll.page;
        *s = (s.0.clamp(0.0, mx), s.1.clamp(0.0, my));
    }

    pub fn scroll_to(&mut self, x: f32, y: f32) {
        self.scroll.page = (x, y);
        self.clamp_scroll();
    }

    /// Scrolls what is under the pointer, or the page if that cannot move.
    pub fn scroll_by(&mut self, x: f32, y: f32, dx: f32, dy: f32) {
        for (n, mx, my) in self.hit(x, y).scrollers.into_iter().rev() {
            let s = self.scroll.elements.entry(n).or_default();
            let next = ((s.0 + dx).clamp(0.0, mx), (s.1 + dy).clamp(0.0, my));
            if next != *s {
                *s = next;
                return;
            }
        }
        let (sx, sy) = self.scroll.page;
        self.scroll_to(sx + dx, sy + dy);
    }

    pub(crate) fn scroll_to_fragment(&mut self) {
        let Some(f) = &self.url.fragment.clone() else { return };
        let decoded = String::from_utf8_lossy(&rustium_url::percent_decode(f.as_bytes())).into_owned();
        let doc = &self.doc;
        let find = |id: &str| {
            doc.descendants(Document::ROOT)
                .find(|&n| doc.attr(n, "id") == Some(id) || (doc.is_html(n, "a") && doc.attr(n, "name") == Some(id)))
        };
        let target = find(f).or_else(|| find(&decoded));
        if self.target != target {
            self.target = target;
            if self.uses(|s| matches!(s, Simple::Target)) {
                self.mark(Dirty::Style);
            }
        }
        if let Some(r) = target.and_then(|n| self.element_rect(n)) {
            self.scroll_to(self.scroll.page.0, r.y0);
        } else if f.is_empty() || f.eq_ignore_ascii_case("top") {
            self.scroll_to(0.0, 0.0);
        }
    }

    /// Follows a link that only changes the fragment. Returns false if the
    /// URL is a different document.
    pub fn navigate_within(&mut self, url: &Url) -> bool {
        if url.fragment.is_none() || url.without_fragment() != self.url.without_fragment() {
            return false;
        }
        self.url = url.clone();
        self.scroll_to_fragment();
        true
    }

    pub(crate) fn ancestors(&self, n: Option<NodeId>) -> Vec<NodeId> {
        std::iter::successors(n, |&n| self.doc.parent(n)).collect()
    }

    /// Whether the page's styles can depend on what `f` accepts.
    pub(crate) fn uses(&self, f: impl Fn(&Simple) -> bool) -> bool {
        self.stylist.as_ref().is_some_and(|s| s.uses(f))
    }

    /// Updates `:active` when the mouse button goes down or up.
    pub fn press(&mut self, down: bool) {
        self.active = if down { self.hovered.clone() } else { Vec::new() };
        if self.uses(|s| matches!(s, Simple::Active)) {
            self.mark(Dirty::Style);
        }
    }

    pub(crate) fn focus(&mut self, n: Option<NodeId>) {
        if self.focused != n {
            self.focused = n;
            // Mouse clicks show focus only on elements that take text.
            self.focus_visible = n.is_some();
            self.mark(Dirty::Style);
        }
    }

    pub fn needs_update(&self) -> bool {
        self.dirty != Dirty::Clean
    }

    pub(crate) fn link_at(&self, chain: &[NodeId]) -> Option<Url> {
        let n = chain.iter().find(|&&n| {
            self.doc.element(n).is_some_and(|e| matches!(e.name.as_str(), "a" | "area") && e.attr("href").is_some())
        })?;
        self.base.join(self.doc.attr(*n, "href")?).ok()
    }

    pub(crate) fn submit(&self, control: NodeId, submitter: Option<NodeId>) -> Option<Action> {
        let form = forms::form_of(&self.doc, control);
        match form.and_then(|f| forms::submit(&self.doc, f, submitter, &self.base, &self.url)) {
            Some((url, mut request)) => {
                request.referrer = Some(self.url.clone());
                Some(Action::navigate(url, request))
            }
            None => None,
        }
    }

    pub fn has_focus(&self) -> bool {
        self.focused.is_some()
    }

    pub fn blur(&mut self) {
        self.focus(None);
    }

    /// Updates `:hover` and returns the cursor and the link under it.
    pub fn hover(&mut self, x: f32, y: f32) -> (Cursor, Option<String>) {
        let hit = self.hit(x, y);
        let chain = self.ancestors(hit.node);
        if chain != self.hovered {
            self.hovered = chain;
            if self.uses(|s| matches!(s, Simple::Hover)) {
                self.mark(Dirty::Style);
            }
        }
        let link = self.link_at(&self.hovered).map(|u| u.to_string());
        let style = hit.node.and_then(|n| self.styles.get(n));
        let cursor = style.map_or(Cursor::Auto, |s| s.text.cursor);
        (cursor, link)
    }

    pub fn click(&mut self, x: f32, y: f32, new_tab: bool) -> Option<Action> {
        let hit = self.hit(x, y);
        let chain = self.ancestors(hit.node);
        let control = |doc: &Document, n: NodeId| {
            ["input", "button", "select", "textarea"].iter().any(|t| doc.is_html(n, t))
        };
        let mut target = chain.iter().copied().find(|&n| control(&self.doc, n));
        if let (None, Some(label)) = (target, chain.iter().copied().find(|&n| self.doc.is_html(n, "label"))) {
            target = match self.doc.attr(label, "for") {
                Some(id) => self.doc.descendants(Document::ROOT).find(|&n| self.doc.attr(n, "id") == Some(id)),
                None => self.doc.descendants(label).find(|&n| control(&self.doc, n)),
            };
        }
        if let Some(n) = target {
            let field = forms::is_text_field(&self.doc, n);
            self.focus(field.then_some(n));
            if field {
                return None;
            }
            return match forms::activate(&mut self.doc, n) {
                forms::Activation::Submit(b) => self.submit(b, Some(b)),
                forms::Activation::Changed => {
                    self.mark(Dirty::Style);
                    None
                }
                forms::Activation::Nothing => None,
            };
        }
        self.focus(None);
        if let Some(url) = self.link_at(&chain) {
            if url.scheme == "javascript" || (url.scheme == "file" && self.url.scheme != "file") {
                return None;
            }
            if new_tab {
                return Some(Action::OpenTab(url));
            }
            return Some(Action::navigate(url, Request { referrer: Some(self.url.clone()), ..Default::default() }));
        }
        // Clicking a summary opens or closes its details.
        if let Some(&s) = chain.iter().find(|&&n| self.doc.is_html(n, "summary")) {
            if let Some(d) = self.doc.parent(s).filter(|&d| self.doc.is_html(d, "details")) {
                let open = self.doc.attr(d, "open").is_some();
                forms::set_attr(&mut self.doc, d, "open", (!open).then_some(""));
                self.mark(Dirty::Style);
            }
        }
        None
    }

    /// Types into the focused field.
    pub fn type_text(&mut self, text: &str) {
        let Some(n) = self.focused else { return };
        let mut v = forms::value(&self.doc, n);
        v.extend(text.chars().filter(|c| !c.is_control()));
        forms::set_value(&mut self.doc, n, &v);
        self.mark(Dirty::Style);
    }

    pub fn backspace(&mut self) {
        let Some(n) = self.focused else { return };
        let mut v = forms::value(&self.doc, n);
        v.pop();
        forms::set_value(&mut self.doc, n, &v);
        self.mark(Dirty::Style);
    }

    /// Enter submits the form, or adds a line to a text area.
    pub fn enter(&mut self) -> Option<Action> {
        let Some(n) = self.focused else { return None };
        if self.doc.is_html(n, "textarea") {
            let v = forms::value(&self.doc, n) + "\n";
            forms::set_value(&mut self.doc, n, &v);
            self.mark(Dirty::Style);
            return None;
        }
        self.submit(n, None)
    }

}
