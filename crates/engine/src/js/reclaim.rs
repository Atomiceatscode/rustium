//! Lets go of nodes that nobody can get at any more.
//!
//! The engine refers to nodes by number, which keeps none of them. So now and
//! then, between two tasks, the collector finds out which trees outside of
//! the documents that are shown scripts can still reach. The others go, with
//! their objects.

use super::{core, core_ref, frames, js};
use crate::core::{Core, Task};
use rustium_dom::quick::HashMap;
use rustium_dom::{NodeData, NodeId};
use rustium_js::heap::{Kin, KinGroup};
use rustium_js::vm::Vm;

/// So many new nodes are worth a look, at least.
const MANY: usize = 30_000;
const NONE: u32 = u32::MAX;
/// The group of what stays in any case.
const HELD: u32 = u32::MAX - 1;

/// Looks for such nodes if there are many more than after the last time.
pub(crate) fn reclaim(vm: &mut Vm) {
    let core = core_ref(vm);
    let left = core.doc.left();
    // For finding what is not known here.
    static ALWAYS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let always = *ALWAYS.get_or_init(|| std::env::var_os("RUSTIUM_RECLAIM").is_some());
    let heavy = super::canvas::MADE.get() > 128 << 20;
    if left < core.js.reclaim_at.max(MANY) && !always && !heavy || vm.is_running() || core.worker.is_some() {
        return;
    }
    let mut cores = frames::cores(vm);
    if !cores.iter().any(|c| std::ptr::eq(*c, core)) {
        cores.push(core);
    }
    if cores.iter().any(|c| !can_wait(c)) {
        // The parser may be at work on any of them.
        return;
    }
    super::canvas::MADE.set(0);
    let mut kin = kin(&cores, core);
    let faded = core.js.faded.values().flatten();
    faded.for_each(|n| if let Some(g) = kin.group_of.get_mut(n.0 as usize) { *g = HELD });
    // The objects of a group with such a node belong to several owners.
    let bad: Vec<bool> = {
        let mut bad = vec![false; kin.groups.len()];
        for n in core.js.faded.values().flatten() {
            let mut top = *n;
            while let Some(p) = core.doc.parent(top) {
                top = p;
            }
            for c in core.doc.descendants(top) {
                if let Some(b) = kin.group_of.get(c.0 as usize).and_then(|&g| bad.get_mut(g as usize)) {
                    *b = true;
                }
            }
        }
        bad
    };
    for g in kin.group_of.iter_mut().filter(|g| bad.get(**g as usize) == Some(&true)) {
        *g = HELD;
    }
    if !kin.group_of.iter().any(|&g| g < HELD) {
        js(vm).reclaim_at = left + (left / 2).max(MANY);
        return;
    }
    let group = |n: u32| kin.group_of.get(n as usize).copied().filter(|&g| g < HELD);
    let mut members: Vec<(u32, rustium_js::heap::ObjId)> = Vec::new();
    let own = core.js.wrappers.iter().filter_map(|(n, w)| Some((n.0, (*w)?)));
    let same = core.js.same.iter().map(|(k, &o)| (k.0, o));
    let attributes = core.js.attributes.iter().map(|(k, &o)| (k.0, o));
    members.extend(own.chain(same).chain(attributes).filter_map(|(n, o)| Some((group(n)?, o))));
    for (g, o) in members {
        kin.groups[g as usize].members.push(o);
    }
    let alone: Vec<bool> = kin.group_of.iter().map(|&g| g < HELD).collect();
    js(vm).alone = alone;
    vm.heap.kin = Some(kin);
    vm.heap.ask_for_collection();
    vm.collect_garbage();
    js(vm).alone = Vec::new();
    let Some(kin) = vm.heap.kin.take() else { return };
    let gone: Vec<bool> = kin.group_of.iter().map(|&g| kin.groups.get(g as usize).is_some_and(|g| !g.kept)).collect();
    let is_gone = |n: u32| gone.get(n as usize) == Some(&true);
    let shared = &mut core_mut(vm).js;
    shared.wrappers.iter_mut().filter(|(n, _)| is_gone(n.0)).for_each(|(_, w)| *w = None);
    shared.wrappers.tidy();
    shared.same.retain(|k, _| !is_gone(k.0));
    shared.attributes.retain(|k, _| !is_gone(k.0));
    frames::every_core(vm, |c| c.forget_nodes(&|n| is_gone(n.0)));
    let core = core_mut(vm);
    let all: Vec<NodeId> = gone.iter().enumerate().filter(|g| *g.1).map(|g| NodeId(g.0 as u32)).collect();
    core.doc.free(&all, &|n| is_gone(n.0));
    let left = core.doc.left();
    core.js.reclaim_at = left + (left / 2).max(MANY);
}
fn core_mut(vm: &mut Vm) -> &mut Core {
    core(vm)
}

/// Whether nothing holds on to nodes that is not known here.
fn can_wait(c: &Core) -> bool {
    c.actions.is_empty() && c.js.scripts.is_settled() && !c.transition.on && c.transition.root.is_none() && !c.transition.holds() && c.js.streams.is_empty()
}

/// The trees that scripts may have lost.
fn kin(cores: &[&Core], core: &Core) -> Kin {
    let doc = &core.doc;
    // Roots that belong to a node of another tree.
    let mut above: HashMap<NodeId, NodeId> = HashMap::default();
    for n in doc.elements() {
        if let Some(t) = doc.element(n).and_then(|e| e.template) {
            above.insert(t, n);
        }
        if let NodeData::Shadow(s) = &doc.node(n).data {
            above.insert(n, s.host);
        }
    }
    let mut kin = Kin { groups: Vec::new(), group_of: vec![NONE; doc.len()] };
    let shown = |n: NodeId| {
        n == rustium_dom::Document::ROOT || core.frames.shows(n) || cores.iter().any(|c| c.doc.page == n || c.view.0 == n) || doc.inert_document == Some(n)
    };
    let mut path = Vec::new();
    for n in doc.elements() {
        let mut at = n.0;
        let group = loop {
            let g = kin.group_of[at as usize];
            if g != NONE {
                break g;
            }
            path.push(at);
            let up = doc.parent(NodeId(at)).or_else(|| above.get(&NodeId(at)).copied()).map_or(NONE, |p| p.0);
            // A cycle can't be, but would be the end of the page.
            if up == NONE || path.len() > doc.left() {
                if matches!(doc.node(NodeId(at)).data, NodeData::Document) && shown(NodeId(at)) {
                    break HELD;
                }
                kin.groups.push(KinGroup::default());
                break kin.groups.len() as u32 - 1;
            }
            at = up;
        };
        path.drain(..).for_each(|n| kin.group_of[n as usize] = group);
    }
    for (n, d) in &core.owners {
        let (a, b) = (kin.group_of.get(n.0 as usize), kin.group_of.get(d.0 as usize));
        if let (Some(&a), Some(&b)) = (a, b) {
            if a < HELD && b < HELD && a != b {
                kin.groups[a as usize].leads.push(b);
            }
        }
    }
    let mut hold = |n: NodeId| {
        if let Some(g) = kin.group_of.get(n.0 as usize).and_then(|&g| kin.groups.get_mut(g as usize)) {
            g.kept = true;
        }
    };
    cores.iter().for_each(|c| c.each_held(&mut hold));
    // Pictures that are still to come have something to tell.
    for n in doc.elements() {
        let Some(e) = doc.element(n) else { continue };
        let waits = |k: &String| cores.iter().any(|c| c.images.get(k).is_some_and(|i| i.loaded.is_none()));
        if e.wanted.as_ref().is_some_and(|w| w.next.is_some() || w.due || w.heard) || e.current_src.as_ref().is_some_and(waits) {
            hold(n);
        }
    }
    kin
}

impl Core {
    /// Calls `hold` with the nodes that the engine is not done with, other
    /// than those in documents.
    fn each_held(&self, hold: &mut dyn FnMut(NodeId)) {
        self.media.values().for_each(|m| hold(m.node()));
        for t in &self.tasks {
            match t {
                Task::Event { target, .. } => target.iter().for_each(|&n| hold(n)),
                Task::Snap { at, block, inline, .. } => [at, block, inline].into_iter().flatten().for_each(|&n| hold(n)),
                Task::Violation(v, _) => v.node.iter().for_each(|&n| hold(n)),
                Task::Submit(s) => {
                    hold(s.form);
                    s.reason.source.iter().for_each(|&n| hold(n));
                }
                Task::Hold(n) | Task::Run(n, ..) => hold(*n),
                Task::Focus(_) | Task::Reveal | Task::Code(_) => {}
            }
        }
        self.motion.each_target(hold);
        self.motion.events.iter().for_each(|e| hold(e.target.0));
        for o in self.observers.values() {
            for r in &o.records {
                [Some(r.target), r.prev, r.next].into_iter().flatten().for_each(&mut *hold);
                r.added.iter().chain(&r.removed).for_each(|&n| hold(n));
            }
        }
        let some = [self.focused, self.target, self.start_at, self.waking, self.js.scripts.current, self.doc.overlay, self.crossed.0];
        some.into_iter().flatten().for_each(&mut *hold);
        let lists = [
            &self.hovered, &self.active, &self.autofocus, &self.askers, &self.submitting, &self.resetting, &self.choosing, &self.holders,
            &self.slot_watch.signals, &self.doc.top_layer,
        ];
        lists.into_iter().flatten().for_each(|&n| hold(n));
        self.waiting.iter().filter_map(|w| w.node).for_each(&mut *hold);
        self.doc.externals.values().for_each(|&n| hold(n));
        self.js.scripts.each_node(hold);
        self.js.custom.each_waiting(hold);
        if let Some((a, b)) = self.js.found {
            hold(a.0);
            hold(b.0);
        }
    }
    /// Drops what is known about nodes that are gone.
    fn forget_nodes(&mut self, gone: &dyn Fn(NodeId) -> bool) {
        let stays = |n: &NodeId| !gone(*n);
        self.styles.tidy();
        self.links.retain(|n, _| stays(n));
        self.histories.retain(|n, _| stays(n));
        self.framed.retain(|n, _| stays(n));
        self.trusted_text.retain(|n, _| stays(n));
        self.sheet_of.retain(|n, _| stays(n));
        self.resheeted.retain(stays);
        self.adopted.retain(|n, _| stays(n));
        self.past_names.retain(|k, n| stays(&k.0) && stays(n));
        self.canvases.retain(|n, _| stays(n));
        self.owners.retain(|n, _| stays(n));
        self.documents.retain(|n, _| stays(n));
        self.started.retain(stays);
        self.innate.retain(|k, _| stays(&k.0));
        self.references.retain(|k, l| {
            l.retain(stays);
            stays(&k.0)
        });
        for o in self.observers.values_mut() {
            o.targets.retain(|t| stays(&t.0));
        }
        if let Some(s) = &mut self.stylist {
            s.forget_nodes(gone);
        }
        self.slot_watch.forget_nodes(gone);
        self.motion.forget_nodes(gone);
        self.js.custom.forget_nodes(gone);
        self.js.scripts.not_async.retain(stays);
        self.js.vitals.came.retain(|n, _| stays(n));
    }
}
