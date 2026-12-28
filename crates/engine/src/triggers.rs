//! Triggers, which play animations when timelines come to some part
//! (Animation Triggers 1).

use crate::core::Core;
use crate::motion::{Clock, Kind, Motion, Target};
use crate::timelines::Source;
use rustium_css::timeline::{is_trigger_scope, triggers, Action, Named, TriggerRange};
use rustium_dom::NodeId;
use std::collections::{BTreeMap, BTreeSet};
use rustium_dom::quick::HashMap;
use std::rc::Rc;

pub(crate) struct Trigger {
    /// The element whose style defines it, and its name there.
    pub owner: Option<(NodeId, Rc<str>)>,
    pub clock: Clock,
    pub range: TriggerRange,
    active: bool,
    /// The animations that it plays.
    pub list: Vec<(u32, [Action; 2])>,
}

#[derive(Default)]
pub(crate) struct Triggers {
    pub all: BTreeMap<u32, Trigger>,
    /// Animations of style sheets that ask for one, and the one they have.
    pub armed: BTreeMap<u32, Option<u32>>,
    /// They must be looked at even if nothing is scrolled.
    pub due: bool,
}

impl Motion {
    pub fn add_trigger(&mut self, owner: Option<(NodeId, Rc<str>)>, clock: Clock, range: TriggerRange) -> u32 {
        let id = self.next();
        self.triggers.all.insert(id, Trigger { owner, clock, range, active: false, list: Vec::new() });
        self.triggers.due = true;
        id
    }

    /// Lets a trigger play an animation, which waits for that at its start.
    pub fn attach(&mut self, trigger: u32, id: u32, actions: [Action; 2]) {
        self.detach(trigger, id);
        if self.state(id) == "idle" {
            self.hold(id);
        }
        let Some(t) = self.triggers.all.get_mut(&trigger) else { return };
        t.list.push((id, actions));
        if t.active {
            self.act(id, actions[0]);
        } else {
            self.triggers.due = true;
        }
    }
    pub fn detach(&mut self, trigger: u32, id: u32) {
        if let Some(t) = self.triggers.all.get_mut(&trigger) {
            t.list.retain(|a| a.0 != id);
        }
    }
    /// No trigger plays the animation from now on.
    pub(crate) fn release(&mut self, id: u32) {
        for t in self.triggers.all.values_mut() {
            t.list.retain(|a| a.0 != id);
        }
        self.triggers.armed.remove(&id);
    }

    fn act(&mut self, id: u32, action: Action) {
        if !self.anims.contains_key(&id) || action == Action::None {
            return;
        }
        match action {
            Action::None => {}
            Action::Pause => {
                if self.state(id) == "running" {
                    self.pause(id);
                }
            }
            Action::Reset => {
                self.hold(id);
            }
            _ => {
                let rate = self.anims[&id].rate;
                let wanted = match action {
                    Action::PlayForwards => rate.abs(),
                    Action::PlayBackwards => -rate.abs(),
                    _ => rate,
                };
                if wanted != rate {
                    self.set_rate(id, wanted);
                }
                if action == Action::Replay {
                    self.set_current(id, 0.0);
                }
                self.start_triggered(id);
            }
        }
    }

    /// Looks at which parts of their timelines the triggers are in.
    pub fn pull(&mut self) {
        self.triggers.due = false;
        let mut todo: Vec<(u32, Action)> = Vec::new();
        let timelines = &self.timelines;
        for t in self.triggers.all.values_mut() {
            let (inside, outside) = match t.clock {
                Clock::None => continue,
                Clock::Page => (true, false),
                Clock::Scroll(id) => {
                    let Some(line) = timelines.get(&id) else { continue };
                    let Some(now) = line.now else { continue };
                    let within = |r: &[Option<_>; 2]| {
                        let [a, b] = [0, 1].map(|end| r[end].as_ref().map_or([0.0, 100.0][end], |e| line.place(e, end)));
                        now >= a && now <= b
                    };
                    (within(&t.range[0]), !within(&t.range[1]))
                }
            };
            let next = if t.active { !outside } else { inside && !outside };
            if next != t.active {
                t.active = next;
                todo.extend(t.list.iter().map(|&(id, a)| (id, a[!next as usize])));
            }
        }
        for (id, action) in todo {
            self.act(id, action);
        }
    }
}

impl Core {
    /// Finds the triggers that style sheets define, and the animations that
    /// they play.
    pub(crate) fn arm(&mut self, names: &mut HashMap<NodeId, Vec<Named>>) {
        if self.motion.triggers.armed.is_empty() && self.motion.triggers.all.values().all(|t| t.owner.is_none()) {
            return;
        }
        let mut defined: Vec<(NodeId, Vec<rustium_css::timeline::Trigger>)> = Vec::new();
        for n in self.doc.flat_descendants(self.doc.page) {
            let l = self.styles.get(n).map(|s| triggers(s)).unwrap_or_default();
            if !l.is_empty() {
                defined.push((n, l));
            }
        }
        let mut known: BTreeSet<u32> = BTreeSet::new();
        for (n, l) in &defined {
            for t in l {
                let clock = self.clock_of((*n, None), &t.source, names);
                let key = Some((*n, t.name.clone()));
                let old = self.motion.triggers.all.iter().find(|(_, t)| t.owner == key).map(|(id, _)| *id);
                let id = match old {
                    Some(id) => {
                        let old = self.motion.triggers.all.get_mut(&id).expect("it was found just now");
                        if old.clock != clock || old.range != t.range {
                            (old.clock, old.range) = (clock, t.range.clone());
                            self.motion.triggers.due = true;
                        }
                        id
                    }
                    None => self.motion.add_trigger(key, clock, t.range.clone()),
                };
                known.insert(id);
            }
        }
        self.motion.triggers.all.retain(|id, t| t.owner.is_none() || known.contains(id));
        let armed: Vec<(u32, Option<u32>)> = self.motion.triggers.armed.iter().map(|(a, t)| (*a, *t)).collect();
        for (id, old) in armed {
            let Some(a) = self.motion.anims.get(&id) else { continue };
            let (Some(owner), Kind::Animation { spec, .. }) = (a.owner, &a.kind) else { continue };
            let Some((name, actions)) = spec.trigger.clone() else { continue };
            let by = self.trigger_for(owner, &name, &defined);
            let now = by.and_then(|t| self.motion.triggers.all.get(&t)?.list.iter().find(|a| a.0 == id)).map(|a| a.1);
            if by == old && (by.is_none() || now == Some(actions)) {
                continue;
            }
            if let Some(old) = old {
                self.motion.detach(old, id);
            }
            if let Some(t) = by {
                self.motion.attach(t, id, actions);
            }
            self.motion.triggers.armed.insert(id, by);
        }
    }

    /// The trigger with a name that an element knows: that of the nearest
    /// element around it, or else the last one in its scope.
    fn trigger_for(&self, (n, _): Target, name: &str, defined: &[(NodeId, Vec<rustium_css::timeline::Trigger>)]) -> Option<u32> {
        let has = |n: NodeId| defined.iter().any(|(d, l)| *d == n && l.iter().any(|t| *t.name == *name));
        let is_scope = |n: NodeId| self.styles.get(n).is_some_and(|s| is_trigger_scope(s, name));
        let id = |n: NodeId| self.motion.triggers.all.iter().find(|(_, t)| t.owner.as_ref().is_some_and(|o| o.0 == n && *o.1 == *name)).map(|(id, _)| *id);
        let mut scope = None;
        let mut up = Some(n);
        while let Some(p) = up {
            if has(p) {
                return id(p);
            }
            if is_scope(p) {
                scope = Some(p);
                break;
            }
            up = self.doc.flat_parent(p);
        }
        let found = defined.iter().rev().map(|d| d.0).filter(|&n| has(n)).find(|&n| {
            let mut up = Some(n);
            while let Some(p) = up {
                if scope == Some(p) {
                    return true;
                }
                if is_scope(p) {
                    return false;
                }
                up = self.doc.flat_parent(p);
            }
            scope.is_none()
        });
        id(found?)
    }

    /// The clock of a timeline that a style asks for.
    fn clock_of(&mut self, owner: Target, wanted: &rustium_css::timeline::TimelineRef, names: &mut HashMap<NodeId, Vec<Named>>) -> Clock {
        if *wanted == rustium_css::timeline::TimelineRef::Auto {
            return Clock::Page;
        }
        match self.source_of(owner, wanted, names) {
            None | Some(Source::Nothing) => Clock::None,
            Some(s) => self.clock_for(s, wanted, owner),
        }
    }
}
