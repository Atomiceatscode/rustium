//! Which slots of shadow trees get other nodes, for `slotchange` events.

use rustium_dom::quick::HashMap;

use rustium_dom::{NodeData, NodeId};

use crate::core::{After, Core};

#[derive(Default)]
pub(crate) struct SlotWatch {
    /// The first slot for each name in the shadow trees that have changed.
    names: HashMap<NodeId, Vec<(String, NodeId)>>,
    /// What the slots had that scripts fill by hand.
    given: HashMap<NodeId, Vec<NodeId>>,
    /// Slots that wait for their events.
    pub signals: Vec<NodeId>,
}

impl SlotWatch {
    /// Drops what is known about nodes that are gone.
    pub fn forget_nodes(&mut self, gone: &dyn Fn(NodeId) -> bool) {
        self.names.retain(|n, _| !gone(*n));
        self.given.retain(|n, _| !gone(*n));
    }
}

impl Core {
    fn shadow_of(&self, host: NodeId) -> Option<(NodeId, bool)> {
        let root = self.doc.element(host)?.shadow?;
        Some((root, self.doc.shadow(root)?.manual_slots))
    }
    fn slot_name(&self, n: NodeId) -> Option<&str> {
        match &self.doc.node(n).data {
            NodeData::Element(e) => Some(e.attr("slot").unwrap_or("")),
            NodeData::Text(_) => Some(""),
            _ => None,
        }
    }
    /// The first slot for each name, without what is in some of the tree.
    fn slot_names(&self, root: NodeId, without: &[NodeId]) -> Vec<(String, NodeId)> {
        let mut out: Vec<(String, NodeId)> = Vec::new();
        for n in self.doc.descendants(root).filter(|&n| self.doc.is_html(n, "slot")) {
            let name = self.doc.attr(n, "name").unwrap_or("");
            if out.iter().any(|o| o.0 == name) || !without.is_empty() && std::iter::successors(Some(n), |&p| self.doc.parent(p)).any(|p| without.contains(&p)) {
                continue;
            }
            out.push((name.to_string(), n));
        }
        out
    }
    pub(crate) fn signal_slot(&mut self, slot: NodeId) {
        if self.scripting && !self.slot_watch.signals.contains(&slot) {
            self.slot_watch.signals.push(slot);
            self.after.push_back(After::Observers);
        }
    }
    fn holds_slot(&self, nodes: &[NodeId]) -> bool {
        nodes.iter().any(|&n| self.doc.descendants(n).any(|n| self.doc.is_html(n, "slot")))
    }

    /// Nodes have come to a parent.
    pub(crate) fn slots_after_insert(&mut self, parent: NodeId, nodes: &[NodeId]) {
        if !self.doc.has_shadow || !self.scripting {
            return;
        }
        if let Some((root, false)) = self.shadow_of(parent) {
            for &n in nodes {
                self.signal_for(root, n);
            }
        }
        let root = self.doc.root(parent);
        if self.doc.shadow(root).is_none() {
            return;
        }
        if self.doc.is_html(parent, "slot") && self.doc.slotted(parent).is_empty() {
            self.signal_slot(parent);
        }
        if self.holds_slot(nodes) {
            self.slots_moved(root, nodes);
        }
    }
    /// The slot that a child of a host is in gets an event.
    fn signal_for(&mut self, root: NodeId, child: NodeId) {
        let Some(name) = self.slot_name(child) else { return };
        let slot = match self.slot_watch.names.get(&root) {
            Some(l) => l.iter().find(|l| l.0 == name).map(|l| l.1),
            None => {
                let l = self.slot_names(root, &[]);
                let slot = l.iter().find(|l| l.0 == name).map(|l| l.1);
                self.slot_watch.names.insert(root, l);
                slot
            }
        };
        if let Some(s) = slot {
            self.signal_slot(s);
        }
    }

    /// Before a node leaves its parent. Returns what `slots_after_remove`
    /// needs.
    pub(crate) fn slots_before_remove(&mut self, parent: NodeId, node: NodeId) -> Option<NodeId> {
        if !self.doc.has_shadow || !self.scripting {
            return None;
        }
        match self.shadow_of(parent) {
            Some((root, false)) => self.signal_for(root, node),
            Some(_) => {
                if let Some(s) = self.doc.assigned_slot(node) {
                    self.signal_slot(s);
                    if let Some(l) = self.slot_watch.given.get_mut(&s) {
                        l.retain(|&n| n != node);
                    }
                }
            }
            None => {}
        }
        let root = self.doc.root(parent);
        self.doc.shadow(root)?;
        let last = self.doc.is_html(parent, "slot") && self.doc.slotted(parent).is_empty();
        if last {
            self.signal_slot(parent);
        }
        if !self.holds_slot(&[node]) {
            return None;
        }
        if !self.slot_watch.names.contains_key(&root) {
            let l = self.slot_names(root, &[]);
            self.slot_watch.names.insert(root, l);
        }
        Some(root)
    }

    /// Slots of a shadow tree have come, gone or changed their names.
    /// `new` is what has just come.
    pub(crate) fn slots_moved(&mut self, root: NodeId, new: &[NodeId]) {
        let Some(s) = self.doc.shadow(root).cloned() else { return };
        if s.manual_slots {
            return self.slots_given();
        }
        let old = match self.slot_watch.names.remove(&root) {
            Some(l) => l,
            None => self.slot_names(root, new),
        };
        let now = self.slot_names(root, &[]);
        let used: Vec<String> = self.doc.children(s.host).iter().filter_map(|&c| self.slot_name(c).map(str::to_string)).collect();
        let find = |l: &[(String, NodeId)], name: &str| l.iter().find(|l| l.0 == name).map(|l| l.1);
        let mut changed = Vec::new();
        for (name, slot) in now.iter().chain(&old) {
            if used.contains(name) && find(&now, name) != find(&old, name) {
                changed.push(*slot);
            }
        }
        self.slot_watch.names.insert(root, now);
        changed.into_iter().for_each(|s| self.signal_slot(s));
    }

    /// Scripts have given nodes to slots, or moved such slots.
    pub(crate) fn slots_given(&mut self) {
        let mut slots: Vec<NodeId> = self.doc.manual_slots.keys().copied().collect();
        slots.sort();
        for s in slots {
            let now = self.doc.slotted(s);
            let old = self.slot_watch.given.insert(s, now.clone()).unwrap_or_default();
            if old != now {
                self.signal_slot(s);
            }
        }
    }

    /// The `slot` attribute of a child, or the name of a slot has changed.
    pub(crate) fn slot_attribute(&mut self, n: NodeId, name: &str, old: Option<&str>, new: Option<&str>) {
        if !self.doc.has_shadow || !self.scripting || old.unwrap_or("") == new.unwrap_or("") {
            return;
        }
        if name == "slot" {
            let Some((root, false)) = self.doc.parent(n).and_then(|p| self.shadow_of(p)) else { return };
            let l = match self.slot_watch.names.remove(&root) {
                Some(l) => l,
                None => self.slot_names(root, &[]),
            };
            let of = |name: Option<&str>| l.iter().find(|l| l.0 == name.unwrap_or("")).map(|l| l.1);
            let both = [of(old), of(new)];
            self.slot_watch.names.insert(root, l);
            both.into_iter().flatten().for_each(|s| self.signal_slot(s));
        } else if name == "name" && self.doc.is_html(n, "slot") {
            let root = self.doc.root(n);
            if self.doc.shadow(root).is_some() {
                if !self.slot_watch.names.contains_key(&root) {
                    // As it was before.
                    let mut l = self.slot_names(root, &[n]);
                    if !l.iter().any(|l| l.0 == old.unwrap_or("")) {
                        l.push((old.unwrap_or("").to_string(), n));
                    }
                    self.slot_watch.names.insert(root, l);
                }
                self.slots_moved(root, &[]);
            }
        }
    }
}
