//! Changes of the document, with everything that follows from them.

use crate::core::{After, Core, Dirty};
use rustium_dom::{Attribute, Document, Namespace, NodeData, NodeId};
use crate::forms;
use std::cell::Cell;
use std::rc::Weak;

/// A position in the document that follows its changes: a node and an offset
/// among its children or characters.
pub(crate) type Place = (NodeId, u32);

/// The two ends of a `Range`.
pub(crate) struct LiveRange {
    pub start: Cell<Place>,
    pub end: Cell<Place>,
}

/// The position of a `NodeIterator`.
pub(crate) struct LiveIterator {
    pub root: NodeId,
    pub node: Cell<NodeId>,
    pub before: Cell<bool>,
    /// The same while a filter looks at the next node.
    pub next: Cell<Option<(NodeId, bool)>>,
}

/// What a mutation observer wants to know about a node.
#[derive(Clone, Debug, Default)]
pub(crate) struct Interest {
    pub children: bool,
    pub attributes: bool,
    pub text: bool,
    pub subtree: bool,
    pub old_attribute: bool,
    pub old_text: bool,
    /// Only these attributes.
    pub filter: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Change {
    Children,
    Attribute,
    Text,
}

#[derive(Clone, Debug)]
pub(crate) struct Record {
    pub change: Change,
    pub target: NodeId,
    pub added: Vec<NodeId>,
    pub removed: Vec<NodeId>,
    pub prev: Option<NodeId>,
    pub next: Option<NodeId>,
    pub attribute: Option<(String, Option<String>)>,
    pub old: Option<String>,
}

#[derive(Default)]
pub(crate) struct Observer {
    /// The last entry of each is set for observers that only linger on
    /// removed nodes until the records are delivered: what they came from.
    pub targets: Vec<(NodeId, Interest, Option<NodeId>)>,
    pub records: Vec<Record>,
}

impl Core {
    /// Whether a node is part of the page that is shown.
    pub(crate) fn in_page(&self, n: NodeId) -> bool {
        let root = self.doc.composed_root(n);
        if root != self.doc.page && !self.frames.is_empty() {
            self.frames.stray(root);
        }
        root == self.doc.page
    }

    /// A node with its descendants, going into shadow trees.
    pub(crate) fn everything_in(&self, n: NodeId) -> Vec<NodeId> {
        if !self.doc.has_shadow {
            return self.doc.descendants(n).collect();
        }
        let mut out = Vec::new();
        let mut stack = vec![n];
        while let Some(n) = stack.pop() {
            out.push(n);
            stack.extend(self.doc.children(n).iter().rev());
            stack.extend(self.doc.element(n).and_then(|e| e.shadow));
            if n == self.doc.page {
                stack.extend(self.doc.overlay);
            }
            if !self.doc.scopes.is_empty() {
                stack.extend(self.doc.scope(n).and_then(|s| s.overlay));
            }
        }
        out
    }

    /// An element became part of the page, or the parser made it there.
    pub(crate) fn arrived(&mut self, n: NodeId) {
        let Some(e) = self.doc.element(n) else { return };
        if self.rules.csp.iter().any(|c| c.by_header) && e.attr("nonce").is_some() {
            self.hide_nonce(n);
        }
        let Some(e) = self.doc.element(n) else { return };
        if !self.rules.csp.is_empty() && e.attr("style").is_some() {
            self.vet_style(n);
        }
        let Some(e) = self.doc.element(n) else { return };
        if self.scripting && e.attr("autofocus").is_some() {
            self.autofocus.push(n);
        }
        if self.scripting && rustium_dom::is_asker(e) {
            self.askers.push(n);
        }
        if self.scripting {
            for a in &e.attrs {
                if a.ns == Namespace::Null && a.name.starts_with("on") {
                    self.after.push_back(After::Handler(n, a.name.clone()));
                }
            }
        }
        match e.name.as_str() {
            "style" | "link" => {
                if self.scripting && e.attr("rel").is_some_and(crate::ahead::is_ahead) {
                    self.after.push_back(After::Ahead(n, true));
                }
                self.refresh_sheet(n)
            }
            "img" if e.ns == Namespace::Html => self.image_arrived(n),
            "input" if e.ns == Namespace::Html => self.refresh_image(n),
            "image" if e.ns == Namespace::Svg => self.refresh_image(n),
            "object" | "embed" if e.ns == Namespace::Html => if self.scripting { self.hold(n) } else { self.refresh_image(n) },
            "base" => self.rebase(),
            "meta" => self.read_meta(n),
            _ if crate::smil::is_animation(e) => self.animation_arrived(n),
            "details" if self.scripting && e.attr("open").is_some() => self.after.push_back(After::Details(n, true)),
            "script" if self.scripting => self.after.push_back(After::Script(n)),
            "iframe" | "frame" => self.after.push_back(After::Frame(n)),
            "video" | "audio" if e.ns == Namespace::Html => {
                self.request_poster(n);
                if self.scripting {
                    self.after.push_back(After::Media(n, "new"));
                }
            }
            "track" if self.scripting => self.track_moved(n, self.doc.parent(n)),
            "source" if self.scripting => self.track_moved(n, self.doc.parent(n)),
            _ => {}
        }
    }

    fn departed(&mut self, n: NodeId) {
        let Some(e) = self.doc.element(n) else { return };
        if crate::smil::is_animation(e) {
            self.animation_departed(n);
            return;
        }
        match e.name.as_str() {
            "style" | "link" => self.refresh_sheet(n),
            "meta" if self.viewport().schemes != (false, false) => self.read_schemes(),
            "base" => self.rebase(),
            "iframe" | "frame" => self.after.push_back(After::FrameGone(n)),
            "object" | "embed" if e.state.framed => self.after.push_back(After::FrameGone(n)),
            "video" | "audio" if self.scripting => self.after.push_back(After::Media(n, "gone")),
            _ => {}
        }
        // What only moves keeps it, if it can still have it at the next frame.
        if self.focused == Some(n) && !self.moving {
            self.focused = None;
        }
    }

    /// Something about the children of an element has changed.
    pub(crate) fn children_changed(&mut self, parent: NodeId) {
        let Some(e) = self.doc.element(parent) else { return };
        match e.name.as_str() {
            "textarea" if e.state.value.is_none() && e.state.selection != (0, 0, 0) => {
                if let Some(e) = self.doc.element_mut(parent) {
                    e.state.selection = (0, 0, 0);
                }
            }
            "style" => self.refresh_sheet(parent),
            "script" if self.scripting => {
                // It runs before those that came into it.
                let inner = |a: &After| matches!(a, After::Script(n) if self.doc.parent(*n) == Some(parent));
                let at = self.after.iter().position(inner).unwrap_or(self.after.len());
                self.after.insert(at, After::Script(parent));
            }
            _ => {}
        }
    }

    /// Inserts a node, or the children of a fragment, before another child
    /// or at the end.
    pub(crate) fn insert(&mut self, parent: NodeId, node: NodeId, before: Option<NodeId>) {
        self.insert_as(parent, node, before, true);
    }
    /// The same, where the caller may tell observers about the new nodes itself.
    fn insert_as(&mut self, parent: NodeId, node: NodeId, mut before: Option<NodeId>, told: bool) {
        let fragment = matches!(self.doc.node(node).data, NodeData::Fragment | NodeData::Shadow(_));
        let nodes = if fragment { self.doc.children(node).to_vec() } else { vec![node] };
        if nodes.is_empty() {
            return;
        }
        if before == Some(node) {
            before = self.doc.next_sibling(node);
        }
        let from = self.js.custom.is_used().then(|| self.document_of(node)).flatten();
        if matches!(self.doc.node(node).data, NodeData::Shadow(_)) && self.doc.is_connected(node) {
            // They leave the page before they come back.
            nodes.iter().for_each(|&n| self.remove(n));
        } else if fragment {
            for &n in nodes.iter().rev() {
                self.doc.detach(n);
            }
            self.record(Record { removed: nodes.clone(), ..Record::of(Change::Children, node) });
        } else {
            self.remove(node);
        }
        let moved = from.map(|f| (f, crate::js::node::doc_of(self, parent))).filter(|(a, b)| a != b);
        let prev = match before {
            Some(b) => self.doc.prev_sibling(b),
            None => self.doc.children(parent).last().copied(),
        };
        if let Some(b) = before.filter(|_| !self.ranges.is_empty()) {
            let at = self.doc.index(b) as u32;
            self.move_places(|(n, i)| if n == parent && i > at { (n, i + nodes.len() as u32) } else { (n, i) });
        }
        let select = self.doc.select_around(parent);
        if let Some(s) = select {
            forms::keep_option(&mut self.doc, s);
        }
        for &n in &nodes {
            self.doc.insert(parent, n, before);
        }
        let mut chosen = None;
        for &n in &nodes {
            let on = |d: &NodeId| self.doc.element(*d).is_some_and(|e| matches!(e.name.as_str(), "input" | "option") && e.is_checked());
            let checked: Vec<NodeId> = self.doc.descendants(n).filter(on).collect();
            for d in checked {
                if self.doc.is_connected(d) || self.doc.form_of(d).is_some() {
                    forms::regroup(&mut self.doc, d);
                }
                let around = self.doc.parent(d).and_then(|p| self.doc.select_around(p));
                if self.doc.is_html(d, "option") && select.is_some() && around == select {
                    chosen = Some(d);
                }
            }
        }
        if let Some(s) = select {
            if chosen.is_some() {
                forms::single_option(&mut self.doc, s, chosen);
            } else {
                forms::unblank(&mut self.doc, s);
            }
        }
        if told {
            self.record(Record { added: nodes.clone(), prev, next: before, ..Record::of(Change::Children, parent) });
        }
        self.slots_after_insert(parent, &nodes);
        self.options_inserted(parent, &nodes);
        self.custom_inserted(parent, &nodes, moved);
        if self.scripting {
            nodes.iter().for_each(|&n| self.track_moved(n, Some(parent)));
        }
        if self.doc.is_html(parent, "picture") {
            for &n in &nodes {
                self.picture_child(n, Some(parent), self.doc.next_sibling(n));
            }
        }
        if self.in_page(parent) {
            self.touch_children(parent, &nodes, false);
            for &n in &nodes {
                for d in self.everything_in(n) {
                    self.arrived(d);
                    self.option_arrived(d, n);
                }
            }
        }
        self.children_changed(parent);
    }

    /// Subtitles have come to a video or have gone, or there is a new source for it.
    fn track_moved(&mut self, n: NodeId, parent: Option<NodeId>) {
        let why = if self.doc.is_html(n, "track") { "tracks" } else if self.doc.is_html(n, "source") && self.doc.parent(n) == parent { "source" } else { return };
        let video = parent.filter(|&p| self.doc.is_html(p, "video") || self.doc.is_html(p, "audio"));
        self.after.extend(video.map(|p| After::Media(p, why)));
    }

    /// Takes a node out of its parent.
    pub(crate) fn remove(&mut self, node: NodeId) {
        let Some(parent) = self.doc.parent(node) else { return };
        let shown = self.in_page(node);
        let connected = self.js.custom.is_used() && self.doc.is_connected(node);
        let (prev, next) = (self.doc.prev_sibling(node), self.doc.next_sibling(node));
        if !self.ranges.is_empty() {
            let at = self.doc.index(node) as u32;
            let inside: Vec<NodeId> = self.doc.descendants(node).collect();
            self.move_places(|(n, i)| match n {
                n if inside.contains(&n) => (parent, at),
                n if n == parent && i > at => (n, i - 1),
                n => (n, i),
            });
        }
        self.move_iterators(node);
        self.linger(node, parent);
        self.record(Record { removed: vec![node], prev, next, ..Record::of(Change::Children, parent) });
        let document = self.doc.root(node);
        let above = self.doc.top_layer.clone();
        if let Some(s) = self.doc.select_around(parent) {
            forms::keep_option(&mut self.doc, s);
            forms::unblank(&mut self.doc, s);
        }
        let select = self.doc.select_around(parent);
        let slots = self.slots_before_remove(parent, node);
        self.doc.detach(node);
        if shown && !self.moving && self.motion.has_past() {
            let inside: Vec<NodeId> = self.doc.descendants(node).filter(|&n| self.motion.bases.contains_key(&(n, None))).collect();
            inside.into_iter().for_each(|n| self.motion.taken_out(n));
        }
        if let Some(root) = slots {
            self.slots_moved(root, &[]);
        }
        if let Some(s) = select.filter(|_| self.scripting) {
            self.options_removed(s);
        }
        if self.scripting && !self.moving {
            let gone = above.into_iter().filter(|n| !self.doc.top_layer.contains(n));
            self.after.extend(gone.map(|n| After::Layer(n, true)));
        }
        if matches!(self.doc.node(document).data, NodeData::Document) {
            self.note_xml(node, document);
        }
        if document != Document::ROOT && matches!(self.doc.node(document).data, NodeData::Document) {
            self.owners.insert(node, document);
        } else if let Some(d) = self.doc.inert_document.filter(|_| self.doc.inert.contains(&document)) {
            self.owners.insert(node, d);
        }
        if shown {
            self.touch_children(parent, &[node], true);
            let focused = self.focused;
            for d in self.everything_in(node) {
                self.departed(d);
            }
            if self.focused != focused {
                self.start_at = prev.or(Some(parent));
                for a in self.ancestors(Some(parent)) {
                    self.touch_feature(a, rustium_css::Feature::Focus);
                }
            }
            self.hovered.retain(|&h| self.doc.composed_root(h) == self.doc.page);
        }
        if self.scripting {
            self.track_moved(node, Some(parent));
        }
        self.picture_child(node, Some(parent), next);
        self.custom_removed(node, connected);
        self.children_changed(parent);
    }

    /// Puts a node, or what is in a fragment, in the place of all children, as
    /// one change.
    pub(crate) fn replace_all(&mut self, parent: NodeId, node: NodeId) {
        let removed = self.doc.children(parent).to_vec();
        let added = match self.doc.node(node).data {
            NodeData::Fragment | NodeData::Shadow(_) => self.doc.children(node).to_vec(),
            _ => vec![node],
        };
        if removed.is_empty() && added.is_empty() {
            return;
        }
        let before = std::mem::replace(&mut self.unrecorded, true);
        self.remove_children(parent);
        self.unrecorded = before;
        self.insert_as(parent, node, None, false);
        self.record(Record { added, removed, ..Record::of(Change::Children, parent) });
    }

    /// Puts a node, or what is in a fragment, in the place of a child, as one
    /// change.
    pub(crate) fn replace(&mut self, parent: NodeId, node: NodeId, old: NodeId) {
        let mut next = self.doc.next_sibling(old);
        if next == Some(node) {
            next = self.doc.next_sibling(node);
        }
        let mut prev = self.doc.prev_sibling(old);
        if prev == Some(node) {
            prev = self.doc.prev_sibling(node);
        }
        let fragment = matches!(self.doc.node(node).data, NodeData::Fragment | NodeData::Shadow(_));
        let added = if fragment { self.doc.children(node).to_vec() } else { vec![node] };
        if !fragment {
            self.remove(node);
        }
        let mut removed = Vec::new();
        if self.doc.parent(old) == Some(parent) {
            let before = std::mem::replace(&mut self.unrecorded, true);
            self.remove(old);
            self.unrecorded = before;
            removed.push(old);
        }
        self.insert_as(parent, node, next, false);
        if !(added.is_empty() && removed.is_empty()) {
            self.record(Record { added, removed, prev, next, ..Record::of(Change::Children, parent) });
        }
    }

    /// Takes out all children, as one change.
    pub(crate) fn clear(&mut self, parent: NodeId) {
        let removed = self.doc.children(parent).to_vec();
        if removed.is_empty() {
            return;
        }
        let before = std::mem::replace(&mut self.unrecorded, true);
        self.remove_children(parent);
        self.unrecorded = before;
        self.record(Record { removed, ..Record::of(Change::Children, parent) });
    }
    pub(crate) fn remove_children(&mut self, parent: NodeId) {
        for c in self.doc.children(parent).to_vec().into_iter().rev() {
            self.remove(c);
        }
    }

    /// Changes the text of a text node, comment or processing instruction.
    pub(crate) fn set_data(&mut self, node: NodeId, text: String) {
        let place = match &mut self.doc.node_mut(node).data {
            NodeData::Text(t) | NodeData::Comment(t) | NodeData::ProcessingInstruction { data: t, .. } => t,
            _ => return,
        };
        let old = std::mem::replace(place, text);
        self.doc.note_mark(node);
        self.record(Record { old: Some(old), ..Record::of(Change::Text, node) });
        if self.in_page(node) {
            self.mark(Dirty::Layout);
            if let Some(p) = self.doc.parent(node) {
                self.touch(|s, t, doc| s.touch_text(t, doc, p));
            }
        }
        if let Some(p) = self.doc.parent(node) {
            self.children_changed(p);
        }
    }

    /// The parser has added to a text node.
    pub(crate) fn text_grown(&mut self, node: NodeId, old: String) {
        self.record(Record { old: Some(old), ..Record::of(Change::Text, node) });
        let Some(p) = self.doc.parent(node) else { return };
        if self.in_page(node) {
            self.touch(|s, t, doc| s.touch_text(t, doc, p));
        }
        self.children_changed(p);
    }

    pub(crate) fn set_attribute(&mut self, node: NodeId, name: &str, value: &str) {
        self.put_attribute(node, Attribute::new(name, value));
    }
    pub(crate) fn put_attribute(&mut self, node: NodeId, a: Attribute) {
        let Some(e) = self.doc.element(node) else { return };
        let old = e.attrs.iter().find(|x| x.ns == a.ns && x.name == a.name).map(|a| a.value.clone());
        let (ns, name, new) = (a.ns, a.name.clone(), a.value.clone());
        // Styles only depend on it if it changes.
        let same = old.as_deref() == Some(&*new);
        self.doc.set_attr_ns(node, a);
        self.attribute_changed(node, ns, name, old, Some(new), same);
    }
    pub(crate) fn remove_attribute(&mut self, node: NodeId, ns: Namespace, name: &str) -> Option<Attribute> {
        let a = self.doc.remove_attr(node, ns, name)?;
        self.attribute_changed(node, ns, name.to_string(), Some(a.value.clone()), None, false);
        Some(a)
    }

    fn attribute_changed(
        &mut self,
        n: NodeId,
        ns: Namespace,
        name: String,
        old: Option<String>,
        new: Option<String>,
        same: bool,
    ) {
        let uri = self.doc.namespace_uri(ns).map(str::to_string);
        if !self.observers.is_empty() {
            let attribute = Some((name.clone(), uri.clone()));
            self.record(Record { attribute, old: old.clone(), ..Record::of(Change::Attribute, n) });
        }
        if ns == Namespace::Null && matches!(name.as_str(), "slot" | "name") {
            self.slot_attribute(n, &name, old.as_deref(), new.as_deref());
        }
        if ns == Namespace::Null && !same && self.in_page(n) {
            let quiet = name != "id" && self.doc.element(n).is_some_and(|e| e.ns == Namespace::Html) && (name == "style" || rustium_css::is_silent(&name));
            let f = |s: &rustium_css::cascade::Stylist, t: &mut rustium_css::Touched, doc: &rustium_dom::Document| s.touch_attribute(t, doc, n, &name, old.as_deref(), new.as_deref());
            if quiet { self.touch_styles(f) } else { self.touch(f) }
        }
        let Some(e) = self.doc.element(n) else { return };
        let (was, has) = (old.is_some(), new.is_some());
        let element = e.name.clone();
        if self.scripting && ns == Namespace::Null && name.starts_with("on") {
            self.after.push_back(After::Handler(n, name.clone()));
        }
        if name == "popover" && self.scripting && e.state.layer != 0 {
            self.after.push_back(After::Layer(n, false));
        }
        if name.starts_with("aria-") && !self.references.is_empty() {
            self.references.remove(&(n, name.clone()));
        }
        self.custom_attribute(n, &name, uri, old.as_deref(), new.as_deref());
        let Some(e) = self.doc.element(n) else { return };
        if !same && e.ns == Namespace::Svg && !(self.smil.anims.is_empty() && !crate::smil::is_animation(e)) {
            self.smil.stale = true;
            if crate::smil::is_animation(e) && self.in_page(n) {
                self.animation_changed(n, &name);
            }
        }
        if ns == Namespace::XLink && element == "image" {
            self.refresh_image(n);
        }
        if ns != Namespace::Null {
            return self.touch(|_, t, _| t.mark(n, true));
        }
        if !same && self.doc.element(n).is_some_and(|e| e.ns == Namespace::MathMl) && self.in_page(n) {
            self.mark(Dirty::Layout);
        }
        if matches!(element.as_str(), "input" | "option" | "select") {
            crate::js::html::control_changed(self, n, &name, old.as_deref(), new.as_deref());
        }
        if self.mirrors.any && was != has && matches!((element.as_str(), name.as_str()), ("option", "selected" | "disabled") | ("optgroup", "disabled") | ("select", "multiple"))
            || self.mirrors.any && element == "select" && name == "size"
        {
            self.after.push_back(After::Options(n));
        }
        match name.as_str() {
            "style" => {
                let own = self.by_cssom;
                if let Some(e) = self.doc.element_mut(n) {
                    e.state.style_own = own;
                }
                self.vet_style(n);
            }
            // What is within can be written in as well.
            "contenteditable" if !same && self.in_page(n) => {
                self.touch(|_, t, _| t.mark(n, true));
                self.mark(Dirty::Some);
            }
            "disabled" if element == "link" => {
                if let Some(e) = self.doc.element_mut(n) {
                    e.state.chosen = !has;
                }
            }
            "nonce" => {
                if let Some(e) = self.doc.element_mut(n) {
                    e.state.nonce = None;
                }
            }
            _ => {}
        }
        if element == "link" && self.scripting && matches!(name.as_str(), "rel" | "href" | "as" | "type" | "media" | "crossorigin" | "imagesrcset" | "imagesizes") {
            self.after.push_back(After::Ahead(n, false));
        }
        if matches!(element.as_str(), "img" | "source") {
            self.image_attribute(n, &name, old.as_deref(), new.as_deref());
        }
        match (element.as_str(), name.as_str()) {
            ("meta", "content" | "name") if self.in_page(n) => {
                self.read_schemes();
                if self.doc.attr(n, "name").is_some() {
                    self.read_meta(n);
                }
            }
            ("style" | "link", "media" | "type" | "rel" | "href" | "disabled") => self.refresh_sheet(n),
            ("style" | "link", "title") if self.sheet_of.contains_key(&n) => self.tree_changed(self.doc.root(n)),
            ("img" | "iframe" | "video" | "audio", "loading") if self.doc.element(n).is_some_and(|e| e.state.deferred) && !self.is_lazy(n) => {
                self.after.push_back(After::Wake(n));
                if matches!(element.as_str(), "video" | "audio") {
                    self.after.push_back(After::Media(n, "loading"));
                }
            }
            ("img", "loading") if self.is_lazy(n) && self.scripting => self.delay_image(n),
            ("object", "data" | "type") | ("embed", "src" | "type") => if self.scripting { self.hold(n) } else { self.refresh_image(n) },
            ("input", "src" | "type") | ("image", "href") => self.refresh_image(n),
            ("video" | "audio", "src" | "autoplay" | "controls") if self.scripting => {
                self.after.push_back(After::Media(n, match name.as_str() { "src" => "src", "controls" => "controls", _ => "autoplay" }));
            }
            ("video", "disablepictureinpicture") if self.scripting && has => self.after.push_back(After::Media(n, "float")),
            ("track", "src" | "default" | "kind") if self.scripting => self.after.push_back(After::Media(n, if name == "src" { "src" } else { "default" })),
            ("details", "open") if self.scripting && was != has => self.after.push_back(After::Details(n, false)),
            ("video", "poster") => self.request_poster(n),
            ("canvas", "width" | "height") => {
                if let Some(s) = self.canvases.get(&n) {
                    s.resize(crate::js::canvas_size(self, n));
                    self.canvas_changed = true;
                }
            }
            ("iframe" | "frame", "marginwidth" | "marginheight") if self.frames.is_frame(n) => self.after.push_back(After::Margins(n)),
            ("iframe" | "frame", "src" | "srcdoc") => {
                let hidden = name == "src" && self.doc.attr(n, "srcdoc").is_some();
                if !hidden && self.frames.is_frame(n) {
                    self.after.push_back(After::Frame(n));
                }
            }
            ("base", "href") => self.rebase(),
            ("script", "src" | "href") if self.scripting && has => self.after.push_back(After::Script(n)),
            _ => {}
        }
    }

    // ---- mutation observers -------------------------------------------

    /// Tells observers of a node that the parser has put into the tree.
    pub(crate) fn record_parsed(&mut self, n: NodeId) {
        let Some(p) = self.doc.parent(n).filter(|_| !self.observers.is_empty()) else { return };
        self.record(Record { added: vec![n], prev: self.doc.prev_sibling(n), next: None, ..Record::of(Change::Children, p) });
    }
    fn record(&mut self, r: Record) {
        if self.unrecorded {
            return;
        }
        if self.observers.is_empty() {
            return;
        }
        let chain: Vec<NodeId> = std::iter::successors(Some(r.target), |&n| self.doc.parent(n)).collect();
        let mut noted = false;
        for o in self.observers.values_mut() {
            let mut wanted = false;
            let mut old = false;
            for (node, i, _) in &o.targets {
                if *node != r.target && !(i.subtree && chain.contains(node)) {
                    continue;
                }
                match r.change {
                    Change::Children => wanted |= i.children,
                    Change::Text => {
                        wanted |= i.text;
                        old |= i.text && i.old_text;
                    }
                    Change::Attribute => {
                        let (name, ns) = r.attribute.as_ref().expect("the record names its attribute");
                        let passes = i.filter.as_ref().is_none_or(|f| ns.is_none() && f.contains(name));
                        wanted |= i.attributes && passes;
                        old |= i.attributes && passes && i.old_attribute;
                    }
                }
            }
            if wanted {
                let mut r = r.clone();
                if !old {
                    r.old = None;
                }
                o.records.push(r);
                noted = true;
            }
        }
        if noted {
            self.after.push_back(After::Observers);
        }
    }

    /// Observers of a subtree go on watching a node that leaves it, until
    /// their records are delivered.
    fn linger(&mut self, node: NodeId, parent: NodeId) {
        if self.observers.is_empty() {
            return;
        }
        let chain: Vec<NodeId> = std::iter::successors(Some(parent), |&n| self.doc.parent(n)).collect();
        let mut some = false;
        for o in self.observers.values_mut() {
            let from = |t: &&(NodeId, Interest, Option<NodeId>)| t.1.subtree && chain.contains(&t.0);
            let more: Vec<_> = o.targets.iter().filter(from).map(|(n, i, of)| (node, i.clone(), of.or(Some(*n)))).collect();
            some |= !more.is_empty();
            o.targets.extend(more);
        }
        if some {
            self.after.push_back(After::Observers);
        }
    }

    // ---- ranges -------------------------------------------------------

    pub(crate) fn move_places(&mut self, f: impl Fn(Place) -> Place) {
        self.ranges.retain(|r: &Weak<LiveRange>| {
            let Some(r) = r.upgrade() else { return false };
            r.start.set(f(r.start.get()));
            r.end.set(f(r.end.get()));
            true
        });
    }

    fn move_iterators(&mut self, gone: NodeId) {
        let doc = &self.doc;
        self.iterators.retain(|i| {
            let Some(i) = i.upgrade() else { return false };
            let last_in = |mut n: NodeId| {
                while let Some(&c) = doc.children(n).last() {
                    n = c;
                }
                n
            };
            // Where a position goes when it is in what is removed.
            let moved = |node: NodeId, before: bool| {
            if i.root == gone || !doc.contains(gone, node) || !doc.contains(i.root, gone) {
                return (node, before);
            }
            if before {
                // The next node that stays, within the root.
                let next = std::iter::successors(Some(gone), |&n| doc.parent(n))
                    .take_while(|&n| n != i.root)
                    .find_map(|n| doc.next_sibling(n));
                if let Some(n) = next {
                    return (n, true);
                }
            }
            (doc.prev_sibling(gone).map_or_else(|| doc.parent(gone).unwrap_or(i.root), last_in), false)
            };
            let (node, before) = moved(i.node.get(), i.before.get());
            i.node.set(node);
            i.before.set(before);
            i.next.set(i.next.get().map(|(n, b)| moved(n, b)));
            true
        });
    }
}

impl Record {
    pub(crate) fn of(change: Change, target: NodeId) -> Record {
        Record {
            change,
            target,
            added: Vec::new(),
            removed: Vec::new(),
            prev: None,
            next: None,
            attribute: None,
            old: None,
        }
    }
}
