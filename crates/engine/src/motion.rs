//! Animations of a document: those that style sheets ask for, transitions,
//! and those of scripts (Web Animations 1, CSS Animations 2, CSS Transitions 2).

use crate::core::{Core, Dirty};
use rustium_css::animate::{
    self, apply_layers, differs, is_gradual, targets, AnimationSpec, Apply, Composite, Direction, Easing, Fill, Frames, Keyframe,
    Layer, Moment, Phase, Timing, TransitionSpec,
};
use rustium_css::parser::Declaration;
use rustium_css::timeline::{Edge, TimelineRef};
use rustium_css::{Animator, ComputedStyle, FrameAt, KeyframeList, PseudoElement, StyleTree};
use crate::timelines::Timeline;
use crate::triggers::Triggers;
use rustium_dom::NodeId;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use rustium_dom::quick::{HashMap, HashSet};
use std::rc::Rc;

pub(crate) type Target = (NodeId, Option<PseudoElement>);

/// Milliseconds between two frames.
pub(crate) const FRAME: f64 = 1000.0 / 60.0;

pub(crate) struct Effect {
    pub target: Option<Target>,
    pub frames: Frames,
    pub composite: Composite,
    pub timing: Timing,
    /// The duration and fill mode were given as `auto`.
    pub auto: [bool; 2],
    /// The animation that it belongs to.
    pub owner: Option<u32>,
}

pub(crate) enum Kind {
    Script,
    Animation { spec: AnimationSpec, keys: KeyframeList },
    Transition {
        property: Rc<str>,
        from: Rc<ComputedStyle>,
        to: Rc<ComputedStyle>,
        /// Where a change back would lead, and how much shorter it is.
        back: Rc<ComputedStyle>,
        shorten: f64,
    },
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Pending {
    Play,
    Pause,
}

/// What gives an animation its time.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Clock {
    None,
    Page,
    /// The timeline with this number, which goes by scrolling. Its times are
    /// percentages.
    Scroll(u32),
}

pub(crate) struct Anim {
    pub kind: Kind,
    /// The element whose style asked for it.
    pub owner: Option<Target>,
    pub effect: Option<u32>,
    pub start: Option<f64>,
    hold: Option<f64>,
    previous: Option<f64>,
    pub rate: f64,
    pending_rate: Option<f64>,
    pub pending: Option<Pending>,
    pub clock: Clock,
    /// A script has chosen the timeline or the range.
    pub chosen: [bool; 3],
    pub range: [Option<Edge>; 2],
    /// It starts where its range of the timeline does.
    align: bool,
    /// Whether scripts have been told that it has finished.
    finished: bool,
    phase: Phase,
    iteration: f64,
    /// What the style was last computed with.
    shown: Option<(Option<f64>, f64)>,
    /// A script knows it.
    pub wrapped: bool,
    /// Scripts have played or paused it, so that the style no longer does.
    pub taken: bool,
    /// It waits at its start for a trigger, as if it had not begun.
    held: bool,
    /// Triggers of style sheets have no say in it.
    pub untriggered: bool,
    pub place: Place,
}

/// Whether later animations may take the place of one that has finished (Web
/// Animations §5.5).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(crate) enum Place {
    #[default]
    Active,
    Removed,
    /// A script wants it to stay.
    Persisted,
}

/// What scripts want to know about animations.
pub(crate) enum Note {
    /// It has started or paused as it was asked to.
    Ready(u32),
    /// It was asked to start or pause.
    Waiting(u32),
    Finished { id: u32, at_once: bool },
    Unfinished(u32),
    Cancelled { id: u32 },
    Removed(u32),
}

pub(crate) struct MotionEvent {
    pub target: Target,
    pub transition: bool,
    pub kind: &'static str,
    /// The animation or property.
    pub name: Rc<str>,
    /// In seconds.
    pub elapsed: f64,
    pub id: u32,
}

#[derive(Default)]
pub(crate) struct Motion {
    /// Scripts animate to sizes relative to containers.
    pub containers: bool,
    /// The time of the last frame.
    pub now: f64,
    pub anims: BTreeMap<u32, Anim>,
    pub effects: BTreeMap<u32, Effect>,
    /// Animations that change with time.
    running: BTreeSet<u32>,
    /// Animations that may have an effect on an element.
    by_target: HashMap<Target, BTreeSet<u32>>,
    css: HashMap<Target, Vec<u32>>,
    transitions: HashMap<Target, HashMap<Rc<str>, u32>>,
    /// Styles without animations, of elements that have some.
    pub(crate) bases: HashMap<Target, Rc<ComputedStyle>>,
    /// What those will look like that are inside of others with transitions, once these are over.
    aims: HashMap<Target, Rc<ComputedStyle>>,
    /// Elements that were taken out of the page, whose old style does not count when they are back.
    gone: HashSet<NodeId>,
    /// Elements whose style must be computed again.
    pub moved: HashSet<NodeId>,
    /// The animation whose styles are being committed: those above it have no
    /// effect for now, and it has one at its very end too.
    committing: Option<u32>,
    pub timelines: BTreeMap<u32, Timeline>,
    /// Animations of style sheets that ask for a timeline.
    pub guided: BTreeSet<u32>,
    /// It is not known yet which timelines those are.
    pub unguided: bool,
    pub triggers: Triggers,
    /// What animations of SVG do to properties.
    pub smil: HashMap<NodeId, Vec<Layer>>,
    pub notes: Vec<Note>,
    /// Scripts have events to send in the next frame.
    pub owed: bool,
    pub events: Vec<MotionEvent>,
    last: u32,
}

impl Motion {
    pub(crate) fn next(&mut self) -> u32 {
        self.last += 1;
        self.last
    }

    /// Calls `f` with the elements whose animations scripts may still ask about.
    pub(crate) fn each_target(&self, f: &mut dyn FnMut(NodeId)) {
        let seen = |a: u32| self.anims.get(&a).is_none_or(|a| a.wrapped);
        self.effects.values().filter(|e| e.owner.is_none_or(seen)).filter_map(|e| e.target.as_ref()).for_each(|t| f(t.0));
    }
    /// The object of an animation is gone. So is the animation, unless
    /// something can still be seen of it. Returns its effect in that case.
    pub(crate) fn lost(&mut self, id: u32) -> Option<u32> {
        let a = self.anims.get_mut(&id)?;
        a.wrapped = false;
        if !matches!(a.kind, Kind::Script) || a.clock != Clock::Page {
            return None;
        }
        let effect = a.effect;
        if effect.is_some() && (self.state(id) == "running" || self.moment(id).progress.is_some()) {
            return None;
        }
        self.forget(id);
        effect
    }
    /// Drops what is known about nodes that are gone.
    pub(crate) fn forget_nodes(&mut self, gone: &dyn Fn(NodeId) -> bool) {
        let of = |e: &Effect| e.target.as_ref().is_some_and(|t| gone(t.0)).then_some(e.owner).flatten();
        let lost: Vec<u32> = self.effects.values().filter_map(of).filter(|a| self.anims.get(a).is_some_and(|a| !a.wrapped)).collect();
        lost.into_iter().for_each(|a| self.forget(a));
        self.by_target.retain(|t, _| !gone(t.0));
        self.css.retain(|t, _| !gone(t.0));
        self.transitions.retain(|t, _| !gone(t.0));
        self.bases.retain(|t, _| !gone(t.0));
        self.aims.retain(|t, _| !gone(t.0));
        self.gone.retain(|n| !gone(*n));
        self.moved.retain(|n| !gone(*n));
        self.smil.retain(|n, _| !gone(*n));
    }

    pub fn add_effect(&mut self, target: Option<Target>) -> u32 {
        let id = self.next();
        let e = Effect {
            target,
            frames: Frames::Keys(Rc::new([])),
            composite: Composite::Replace,
            timing: Timing::default(),
            auto: [false; 2],
            owner: None,
        };
        self.effects.insert(id, e);
        id
    }
    pub fn add(&mut self, kind: Kind, owner: Option<Target>, effect: Option<u32>) -> u32 {
        let id = self.next();
        let a = Anim {
            kind,
            owner,
            effect: None,
            start: None,
            hold: None,
            previous: None,
            rate: 1.0,
            pending_rate: None,
            pending: None,
            clock: Clock::Page,
            chosen: [false; 3],
            range: [None, None],
            align: false,
            finished: false,
            phase: Phase::Idle,
            iteration: 0.0,
            shown: None,
            wrapped: false,
            taken: false,
            held: false,
            untriggered: false,
            place: Place::Active,
        };
        self.anims.insert(id, a);
        if effect.is_some() {
            self.set_effect(id, effect);
        }
        id
    }

    // ---- times --------------------------------------------------------

    /// What time it is for an animation.
    fn time(&self, id: u32) -> Option<f64> {
        match self.anims[&id].clock {
            Clock::None => None,
            Clock::Page => Some(self.now),
            Clock::Scroll(t) => self.timelines.get(&t)?.now,
        }
    }
    /// Whether times are parts of a timeline that has an end.
    pub fn is_finite(&self, id: u32) -> bool {
        matches!(self.anims[&id].clock, Clock::Scroll(_))
    }
    /// Without a timeline from its style sheet, nothing happens.
    fn is_lost(&self, id: u32) -> bool {
        let a = &self.anims[&id];
        a.clock == Clock::None && !a.chosen[0] && matches!(&a.kind, Kind::Animation { spec, .. } if spec.timeline != TimelineRef::None)
    }
    /// The part of the timeline that an animation is for, in percent.
    pub fn span(&self, id: u32) -> (f64, f64) {
        let a = &self.anims[&id];
        let Clock::Scroll(t) = a.clock else { return (0.0, 100.0) };
        let place = |e: &Option<Edge>, end: usize| match (e, self.timelines.get(&t)) {
            (Some(e), Some(t)) => t.place(e, end),
            _ => [0.0, 100.0][end],
        };
        (place(&a.range[0], 0), place(&a.range[1], 1))
    }
    /// The timing of the effect. With timelines that have an end it is
    /// stretched to fit them.
    pub fn timing(&self, id: u32) -> Timing {
        let Some(e) = self.anims[&id].effect.and_then(|e| self.effects.get(&e)) else { return Timing::default() };
        let mut t = e.timing.clone();
        if !self.is_finite(id) {
            return t;
        }
        let (from, to) = self.span(id);
        let long = (to - from).max(0.0);
        if e.auto[0] || t.duration.is_infinite() {
            (t.delay, t.end_delay) = (0.0, 0.0);
            t.duration = if t.iterations == 0.0 || t.iterations.is_infinite() { 0.0 } else { long / t.iterations };
            return t;
        }
        let all = t.delay + t.active() + t.end_delay;
        let k = if all > 0.0 && all.is_finite() { long / all } else { 0.0 };
        for v in [&mut t.delay, &mut t.duration, &mut t.end_delay] {
            *v = if v.is_finite() { *v * k } else { 0.0 };
        }
        t
    }
    /// Starts an animation where its range does.
    fn align(&mut self, id: u32) {
        let (from, to) = self.span(id);
        let rate = self.effective_rate(id);
        if !self.anims[&id].align || !self.is_finite(id) || self.time(id).is_none() {
            return;
        }
        let state = self.state(id);
        let a = self.get(id);
        if state == "idle" || state == "paused" && a.hold.is_some() {
            return;
        }
        a.start = Some(if rate >= 0.0 { from } else { to });
        a.hold = None;
        if a.pending == Some(Pending::Play) {
            a.rate = a.pending_rate.take().unwrap_or(a.rate);
        }
    }
    /// The timelines have moved, or the ranges on them.
    pub fn timelines_moved(&mut self, moved: &BTreeSet<u32>) {
        let l: Vec<u32> = self.anims.iter().filter(|(_, a)| matches!(a.clock, Clock::Scroll(t) if moved.contains(&t))).map(|(id, _)| *id).collect();
        for id in l {
            self.align(id);
            self.place_frames(id);
            self.settle(id, false, false);
        }
    }
    pub fn set_range(&mut self, id: u32, end: usize, e: Option<Edge>) {
        self.get(id).range[end] = e;
        self.align(id);
        self.place_frames(id);
        self.settle(id, false, false);
    }
    /// Works out where the keyframes with a place on the timeline are.
    pub fn place_frames(&mut self, id: u32) {
        let Some(effect) = self.anims[&id].effect else { return };
        let Some(Frames::Keys(k)) = self.effects.get(&effect).map(|e| &e.frames) else { return };
        if !k.iter().any(|k| k.edge.is_some()) {
            return;
        }
        let (from, to) = self.span(id);
        let timeline = match self.anims[&id].clock {
            Clock::Scroll(t) => self.timelines.get(&t).filter(|t| t.now.is_some()),
            _ => None,
        };
        let place = |e: &Edge| match timeline {
            Some(t) if to > from => (t.place(e, 0) - from) / (to - from),
            _ => f64::INFINITY,
        };
        let k: Rc<[Keyframe]> = k.iter().map(|k| Keyframe { at: k.edge.as_ref().map_or(k.at, place), ..k.clone() }).collect();
        if let Some(e) = self.effects.get_mut(&effect) {
            e.frames = Frames::Keys(k);
            if let Some(t) = e.target {
                self.moved.insert(t.0);
            }
        }
    }

    pub fn current(&self, id: u32) -> Option<f64> {
        let a = &self.anims[&id];
        let time = self.time(id);
        // One that has got to its end is held there only while time passes.
        if a.hold.is_some() && !(time.is_none() && a.start.is_some() && self.is_finite(id)) {
            return a.hold;
        }
        let v = (time? - a.start?) * a.rate;
        Some(if v == 0.0 { 0.0 } else { v })
    }
    pub fn end(&self, id: u32) -> f64 {
        if self.anims[&id].effect.is_some() { self.timing(id).end() } else { 0.0 }
    }
    fn effective_rate(&self, id: u32) -> f64 {
        let a = &self.anims[&id];
        a.pending_rate.unwrap_or(a.rate)
    }
    pub fn state(&self, id: u32) -> &'static str {
        let a = &self.anims[&id];
        let now = self.current(id);
        let rate = self.effective_rate(id);
        match now {
            None if a.pending.is_none() && (a.start.is_none() || a.clock == Clock::Page) => "idle",
            _ if a.pending == Some(Pending::Pause) || (a.start.is_none() && a.pending != Some(Pending::Play)) => "paused",
            Some(t) if (rate > 0.0 && t >= self.end(id)) || (rate < 0.0 && t <= 0.0) => "finished",
            _ => "running",
        }
    }
    /// Where the effect of an animation is.
    pub fn moment(&self, id: u32) -> Moment {
        let a = &self.anims[&id];
        match a.effect.and_then(|e| self.effects.get(&e)) {
            Some(_) if a.held => self.timing(id).at(Some(-1.0), 1.0, false),
            Some(_) if self.is_lost(id) => Timing::default().at(None, 1.0, false),
            Some(_) => {
                let limit = self.is_finite(id) && matches!(self.time(id), Some(0.0 | 100.0));
                self.timing(id).at(self.current(id), a.rate, limit)
            }
            None => Moment { phase: Phase::Idle, progress: None, iteration: 0.0 },
        }
    }

    /// Whether styles ask for timelines or triggers.
    pub fn is_guided(&self) -> bool {
        !self.guided.is_empty() || !self.triggers.armed.is_empty()
    }
    /// Lets an animation wait at its start.
    pub(crate) fn hold(&mut self, id: u32) {
        let a = self.get(id);
        (a.hold, a.start, a.previous, a.align) = (Some(0.0), None, None, false);
        a.rate = a.pending_rate.take().unwrap_or(a.rate);
        if a.pending.take().is_some() {
            self.notes.push(Note::Ready(id));
        }
        self.settle(id, false, false);
        self.get(id).held = true;
        self.touch(id);
    }
    /// Plays an animation that a trigger is for, from where it is.
    pub(crate) fn start_triggered(&mut self, id: u32) {
        let a = self.get(id);
        if matches!(&a.kind, Kind::Animation { spec, .. } if spec.paused) && !a.taken {
            // It goes on when its style lets it.
            a.held = false;
            return;
        }
        if self.state(id) != "running" {
            self.play(id, false);
        }
    }

    fn get(&mut self, id: u32) -> &mut Anim {
        self.anims.get_mut(&id).expect("animations are kept while something uses them")
    }

    // ---- what scripts can do ------------------------------------------

    pub fn set_effect(&mut self, id: u32, effect: Option<u32>) {
        self.touch(id);
        if let Some(old) = self.get(id).effect.take() {
            if let Some(e) = self.effects.get_mut(&old) {
                e.owner = None;
            }
        }
        self.unlink(id);
        if let Some(e) = effect {
            if let Some(o) = self.effects.get(&e).and_then(|e| e.owner) {
                self.set_effect(o, None);
            }
            if let Some(e) = self.effects.get_mut(&e) {
                e.owner = Some(id);
            }
            self.get(id).effect = effect;
            self.align(id);
            self.place_frames(id);
        }
        self.settle(id, false, false);
    }
    pub fn set_timeline(&mut self, id: u32, clock: Clock) {
        if self.anims[&id].clock == clock {
            return;
        }
        let (state, now, end, was) = (self.state(id), self.current(id), self.end(id), self.is_finite(id));
        let part = now.map(|t| if end == 0.0 { 0.0 } else { t / end });
        self.get(id).clock = clock;
        let is = self.is_finite(id);
        let on = clock != Clock::None;
        self.place_frames(id);
        if is {
            let end = self.end(id);
            let a = self.get(id);
            a.rate = a.pending_rate.take().unwrap_or(a.rate);
            (a.align, a.start, a.hold) = (true, None, None);
            match state {
                "running" | "finished" => {
                    let fresh = a.pending.is_none();
                    a.pending = Some(Pending::Play);
                    if fresh {
                        self.notes.push(Note::Waiting(id));
                    }
                }
                "paused" => a.hold = part.map(|p| p * end),
                _ => {}
            }
            self.align(id);
            self.settle(id, false, false);
            return;
        }
        if let (true, Some(p)) = (was, part) {
            let t = p * self.end(id);
            let a = self.get(id);
            a.align = false;
            if on || a.start.is_none() {
                self.silently_set_current(id, t);
            } else {
                a.hold = Some(t);
                a.start = None;
            }
            self.settle(id, false, false);
            return;
        }
        let a = self.get(id);
        if a.start.is_some() {
            a.hold = None;
        }
        if !on && a.start.is_none() && a.hold.is_none() {
            a.hold = now;
        }
        self.settle(id, false, false);
    }

    /// The effect has changed.
    pub fn effect_changed(&mut self, effect: u32) {
        if let Some(id) = self.effects.get(&effect).and_then(|e| e.owner) {
            self.settle(id, false, false);
        }
    }
    /// Another element is animated from now on.
    pub fn retarget(&mut self, effect: u32, target: Option<Target>) {
        let owner = self.effects.get(&effect).and_then(|e| e.owner);
        if let Some(id) = owner {
            self.touch(id);
            self.unlink(id);
        }
        if let Some(e) = self.effects.get_mut(&effect) {
            e.target = target;
        }
        if let Some(id) = owner {
            self.get(id).shown = None;
            self.settle(id, false, false);
        }
    }

    fn silently_set_current(&mut self, id: u32, t: f64) {
        let now = self.time(id);
        let a = self.get(id);
        (a.align, a.held) = (false, false);
        match now {
            Some(now) if a.hold.is_none() && a.start.is_some() && a.rate != 0.0 => a.start = Some(now - t / a.rate),
            _ => a.hold = Some(t),
        }
        if now.is_none() {
            a.start = None;
        }
        a.previous = None;
    }
    pub fn set_current(&mut self, id: u32, t: f64) {
        self.silently_set_current(id, t);
        let a = self.get(id);
        if a.pending == Some(Pending::Pause) {
            a.hold = Some(t);
            a.rate = a.pending_rate.take().unwrap_or(a.rate);
            a.start = None;
            a.pending = None;
            self.notes.push(Note::Ready(id));
        }
        self.settle(id, true, false);
    }
    pub fn set_start(&mut self, id: u32, t: Option<f64>) {
        let now = self.time(id);
        let before = self.current(id);
        let a = self.get(id);
        (a.align, a.held) = (false, false);
        if now.is_none() && t.is_some() {
            a.hold = None;
        }
        let before = if a.hold.is_none() && now.is_none() { None } else { before };
        a.rate = a.pending_rate.take().unwrap_or(a.rate);
        a.start = t;
        if t.is_some() {
            a.hold = if a.rate == 0.0 { before.or(now.map(|n| n - t.unwrap_or(0.0))) } else { None };
        } else {
            a.hold = before;
        }
        if a.pending.take().is_some() {
            self.notes.push(Note::Ready(id));
        }
        self.settle(id, true, false);
    }

    /// Returns false if there is no end to start from.
    pub fn play(&mut self, id: u32, rewind: bool) -> bool {
        let rate = self.effective_rate(id);
        let end = self.end(id);
        let now = self.current(id);
        let finite = self.is_finite(id) || self.is_lost(id);
        let a = self.get(id);
        a.held = false;
        let rewinds = rewind;
        let rewind = rewind && !finite;
        if finite && (rewinds || a.hold.is_some() || now.is_none()) {
            a.align = true;
        }
        let was_pausing = a.pending == Some(Pending::Pause);
        let mut seek = None;
        let mut ready = false;
        if rewind && rate >= 0.0 && now.is_none_or(|t| t < 0.0 || t >= end) {
            seek = Some(0.0);
        } else if rewind && rate < 0.0 && now.is_none_or(|t| t <= 0.0 || t > end) {
            if end.is_infinite() {
                return false;
            }
            seek = Some(end);
        }
        if seek.is_none() && a.start.is_none() && now.is_none() && !finite {
            seek = Some(0.0);
        }
        if seek.is_some() {
            a.start = None;
            a.hold = seek;
        } else if a.hold.is_some() && a.start.is_some() {
            a.start = None;
        }
        if a.pending.take().is_some() {
            ready = true;
        }
        if a.hold.is_none() && seek.is_none() && !was_pausing && a.pending_rate.is_none() && !(finite && a.align) {
            // It is running already.
            if ready {
                self.get(id).pending = Some(Pending::Play);
            }
            return true;
        }
        if a.hold.is_some() {
            a.start = None;
        }
        a.pending = Some(Pending::Play);
        if !ready {
            self.notes.push(Note::Waiting(id));
        }
        self.settle(id, false, false);
        true
    }
    pub fn pause(&mut self, id: u32) -> bool {
        if self.anims[&id].pending == Some(Pending::Pause) || self.state(id) == "paused" {
            return true;
        }
        let now = self.current(id);
        let end = self.end(id);
        let finite = self.is_finite(id) || self.is_lost(id);
        let a = self.get(id);
        if now.is_none() && finite {
            a.align = true;
        } else if now.is_none() {
            let seek = if a.pending_rate.unwrap_or(a.rate) >= 0.0 { 0.0 } else { end };
            if seek.is_infinite() {
                return false;
            }
            a.hold = Some(seek);
        }
        let ready = a.pending.take().is_some();
        a.pending = Some(Pending::Pause);
        if !ready {
            self.notes.push(Note::Waiting(id));
        }
        self.settle(id, false, false);
        true
    }
    pub fn cancel(&mut self, id: u32) {
        let was = self.state(id) != "idle";
        self.touch(id);
        if was {
            self.notes.push(Note::Cancelled { id });
        }
        self.tell(id, true);
        let a = self.get(id);
        a.rate = a.pending_rate.take().unwrap_or(a.rate);
        (a.pending, a.hold, a.start, a.previous, a.finished, a.align) = (None, None, None, None, false, false);
        a.shown = None;
        (a.held, a.untriggered) = (false, true);
        self.unlink(id);
        self.running.remove(&id);
        self.release(id);
    }
    /// Returns false if it has no end.
    pub fn finish(&mut self, id: u32) -> bool {
        let rate = self.effective_rate(id);
        let end = self.end(id);
        if rate == 0.0 || (rate > 0.0 && end.is_infinite()) {
            return false;
        }
        let now = self.time(id);
        let a = self.get(id);
        a.rate = a.pending_rate.take().unwrap_or(a.rate);
        let limit = if rate > 0.0 { end } else { 0.0 };
        self.silently_set_current(id, limit);
        let a = self.get(id);
        if a.start.is_none() {
            a.start = now.map(|n| n - limit / a.rate);
        }
        if a.pending == Some(Pending::Pause) && a.start.is_some() {
            a.hold = None;
        }
        if a.pending.is_some() && a.start.is_some() {
            a.pending = None;
            self.notes.push(Note::Ready(id));
        }
        self.settle(id, true, true);
        true
    }
    pub fn set_rate(&mut self, id: u32, rate: f64) {
        let before = self.current(id);
        let end = self.end(id);
        let finite = self.is_finite(id);
        let a = self.get(id);
        a.pending_rate = None;
        let old = a.rate;
        a.rate = rate;
        if finite && a.align {
            // It starts at the other end of its range now.
            self.align(id);
        } else if finite {
            if (old < 0.0) != (rate < 0.0) {
                a.start = a.start.map(|s| end - s);
            }
        } else if let Some(t) = before {
            self.set_current(id, t);
            return;
        }
        self.settle(id, false, false);
    }
    pub fn update_rate(&mut self, id: u32, rate: f64) {
        let state = self.state(id);
        let current = self.current(id);
        let now = self.time(id);
        let a = self.get(id);
        a.pending_rate = Some(rate);
        if a.pending.is_some() {
            return;
        }
        match state {
            "idle" | "paused" => {
                a.rate = rate;
                a.pending_rate = None;
            }
            "finished" => {
                let t = a.start.and_then(|s| Some((now? - s) * a.rate)).or(current).unwrap_or(0.0);
                a.start = if rate == 0.0 { now } else { now.map(|n| n - t / rate) };
                a.rate = rate;
                a.pending_rate = None;
                self.settle(id, false, false);
            }
            _ => drop(self.play(id, false)),
        }
        self.settle(id, false, false);
    }
    pub fn reverse(&mut self, id: u32) -> bool {
        let old = self.anims[&id].pending_rate;
        let rate = self.effective_rate(id);
        self.get(id).pending_rate = Some(if rate == 0.0 { rate } else { -rate });
        let ok = self.play(id, true);
        if !ok {
            self.get(id).pending_rate = old;
        }
        ok
    }

    // ---- as time passes -----------------------------------------------

    /// Updates the finished state, and everything that depends on the time.
    fn settle(&mut self, id: u32, seek: bool, at_once: bool) {
        let end = self.end(id);
        let now = self.time(id);
        let current = self.current(id);
        let finite = self.is_finite(id);
        let a = self.get(id);
        if finite && a.align {
            // Its range may have changed since.
            a.previous = None;
        }
        let free = match (now, a.start) {
            (Some(n), Some(s)) if !seek => Some((n - s) * a.rate),
            _ => current,
        };
        if let (Some(t), true, None) = (free, a.start.is_some(), a.pending) {
            if a.rate > 0.0 && t >= end {
                a.hold = Some(if seek { t } else { a.previous.map_or(end, |p| p.max(end)) });
            } else if a.rate < 0.0 && t <= 0.0 {
                a.hold = Some(if seek { t } else { a.previous.map_or(0.0, |p| p.min(0.0)) });
            } else if a.rate != 0.0 {
                if let (true, Some(h)) = (seek, a.hold) {
                    a.start = now.map(|n| n - h / a.rate);
                }
                a.hold = None;
            }
        }
        let current = self.current(id);
        self.get(id).previous = current;
        let finished = self.state(id) == "finished";
        if finished && !self.anims[&id].finished {
            self.notes.push(Note::Finished { id, at_once });
        } else if !finished && self.anims[&id].finished {
            self.notes.push(Note::Unfinished(id));
        }
        self.get(id).finished = finished;
        self.link(id);
        self.running.insert(id);
    }

    fn target(&self, id: u32) -> Option<Target> {
        self.anims.get(&id)?.effect.and_then(|e| self.effects.get(&e)?.target)
    }
    /// Whether style sheets made the animation.
    pub(crate) fn is_styled(&self, id: u32) -> bool {
        self.anims.get(&id).is_some_and(|a| !matches!(a.kind, Kind::Script))
    }
    /// Shows elements as they are for `commitStyles()`, or as usual again.
    pub(crate) fn commit(&mut self, id: Option<u32>) {
        let last = std::mem::replace(&mut self.committing, id);
        if let Some(id) = last.filter(|&i| self.anims.contains_key(&i)) {
            self.link(id);
            if let Some(t) = self.target(id) {
                self.moved.insert(t.0);
            }
        }
        if let Some((id, t)) = id.and_then(|id| Some((id, self.target(id)?))) {
            self.by_target.entry(t).or_default().insert(id);
            self.moved.insert(t.0);
        }
    }
    /// The style of the element must be computed again.
    fn touch(&mut self, id: u32) {
        if let Some(t) = self.target(id) {
            if self.by_target.get(&t).is_some_and(|l| l.contains(&id)) {
                self.moved.insert(t.0);
            }
        }
    }
    fn unlink(&mut self, id: u32) {
        let Some(t) = self.target(id) else { return };
        if let Some(l) = self.by_target.get_mut(&t) {
            l.remove(&id);
            if l.is_empty() {
                self.by_target.remove(&t);
            }
        }
    }
    /// Notes which element the animation has an effect on now, and whether
    /// that has changed.
    fn link(&mut self, id: u32) {
        if self.anims[&id].place == Place::Removed {
            return;
        }
        let m = self.moment(id);
        let shows = (m.progress, m.iteration);
        let Some(t) = self.target(id) else { return };
        // On a timeline that can go back, nothing is over for good.
        let returns = self.is_finite(id) && self.state(id) != "idle";
        let rate = self.anims[&id].rate;
        let over = match m.phase {
            Phase::Idle => true,
            Phase::Before => rate <= 0.0,
            Phase::Active => false,
            Phase::After => rate >= 0.0,
        };
        let ends = over && m.progress.is_none() && !returns;
        let changed = self.anims[&id].shown != Some(shows);
        if ends {
            if self.by_target.get(&t).is_some_and(|l| l.contains(&id)) {
                self.moved.insert(t.0);
                self.unlink(id);
            }
        } else {
            self.by_target.entry(t).or_default().insert(id);
            if changed {
                self.moved.insert(t.0);
            }
        }
        self.get(id).shown = None;
        if !changed || ends {
            self.get(id).shown = Some(shows);
        }
    }
    /// Lets one begin or pause that waits for a frame.
    fn get_ready(&mut self, id: u32) {
        let now = self.time(id);
        let a = self.get(id);
        if let (Some(p), Some(now)) = (a.pending, now) {
            match p {
                Pending::Play => {
                    if let Some(h) = a.hold {
                        a.rate = a.pending_rate.take().unwrap_or(a.rate);
                        a.start = Some(if a.rate == 0.0 { now } else { now - h / a.rate });
                        if a.rate != 0.0 {
                            a.hold = None;
                        }
                    } else if let (Some(s), Some(r)) = (a.start, a.pending_rate.take()) {
                        let t = (now - s) * a.rate;
                        a.rate = r;
                        a.start = Some(if r == 0.0 { now } else { now - t / r });
                        if r == 0.0 {
                            a.hold = Some(t);
                        }
                    }
                }
                Pending::Pause => {
                    if let (Some(s), None) = (a.start, a.hold) {
                        a.hold = Some((now - s) * a.rate);
                    }
                    a.rate = a.pending_rate.take().unwrap_or(a.rate);
                    a.start = None;
                }
            }
            a.pending = None;
            self.notes.push(Note::Ready(id));
        }
    }
    /// Those that scripts have made during a frame begin with it.
    pub fn start_new(&mut self) {
        for id in self.running.clone() {
            if self.anims.get(&id).is_some_and(|a| a.pending.is_some() && a.clock == Clock::Page) {
                self.align(id);
                self.get_ready(id);
                self.settle(id, false, false);
            }
        }
    }

    /// Moves the time on for a new frame.
    pub fn tick(&mut self, now: f64) {
        self.now = now;
        for id in self.running.clone() {
            if !self.anims.contains_key(&id) {
                self.running.remove(&id);
                continue;
            }
            self.align(id);
            self.get_ready(id);
            self.settle(id, false, false);
            self.tell(id, false);
            let a = &self.anims[&id];
            let still = a.start.is_none() || a.finished || a.rate == 0.0 || a.clock != Clock::Page;
            if still && a.pending.is_none() {
                self.running.remove(&id);
                if matches!(a.kind, Kind::Transition { .. }) && a.finished {
                    self.end_transition(id);
                }
            }
        }
    }

    /// The properties that an animation has an effect on.
    fn properties(&self, id: u32, s: &ComputedStyle) -> HashSet<Rc<str>> {
        let Some(e) = self.anims[&id].effect.and_then(|e| self.effects.get(&e)) else { return HashSet::default() };
        match &e.frames {
            Frames::Keys(k) => {
                let names: HashSet<&str> = k.iter().flat_map(|k| k.declarations.iter().map(|d| &*d.name)).collect();
                names.into_iter().flat_map(|n| targets(n, s)).collect()
            }
            Frames::Between { property, .. } => HashSet::from_iter([property.clone()]),
        }
    }
    /// Takes away animations that have finished and that others have covered.
    pub fn replace(&mut self) {
        let over = |m: &Motion, id: u32| {
            let a = &m.anims[&id];
            let tied = a.owner.is_some() && !matches!(a.kind, Kind::Script);
            !tied && a.clock == Clock::Page && m.state(id) == "finished" && m.moment(id).progress.is_some()
        };
        let mut gone = Vec::new();
        for (t, l) in self.by_target.iter().filter(|(_, l)| l.len() > 1) {
            if l.iter().filter(|&&id| over(self, id)).count() < 2 {
                continue;
            }
            let Some(style) = self.bases.get(t) else { continue };
            let mut covered: HashSet<Rc<str>> = HashSet::default();
            for id in self.of(*t).into_iter().rev().filter(|&id| over(self, id)) {
                let own = self.properties(id, style);
                if self.anims[&id].place == Place::Active && !own.is_empty() && own.iter().all(|p| covered.contains(p)) {
                    gone.push(id);
                } else {
                    covered.extend(own);
                }
            }
        }
        for id in gone {
            self.touch(id);
            self.unlink(id);
            self.get(id).place = Place::Removed;
            self.notes.push(Note::Removed(id));
        }
    }
    /// Keeps an animation whatever happens, or brings it back.
    pub fn persist(&mut self, id: u32) {
        let was = std::mem::replace(&mut self.get(id).place, Place::Persisted);
        if was == Place::Removed {
            self.get(id).shown = None;
            self.link(id);
        }
    }

    /// A transition that is over makes way for the style itself.
    fn end_transition(&mut self, id: u32) {
        let a = &self.anims[&id];
        let (Some(owner), Kind::Transition { property, .. }) = (a.owner, &a.kind) else { return };
        let property = property.clone();
        if let Some(l) = self.transitions.get_mut(&owner) {
            if l.get(&property) == Some(&id) {
                l.remove(&property);
            }
            if l.is_empty() {
                self.transitions.remove(&owner);
            }
        }
        self.forget(id);
    }
    /// Drops an animation that nobody can see any more.
    fn forget(&mut self, id: u32) {
        if self.anims[&id].wrapped {
            return;
        }
        self.touch(id);
        self.unlink(id);
        self.running.remove(&id);
        self.guided.remove(&id);
        self.release(id);
        if let Some(e) = self.anims.remove(&id).and_then(|a| a.effect) {
            self.effects.remove(&e);
        }
        self.notes.retain(|n| {
            !matches!(n, Note::Ready(i) | Note::Waiting(i) | Note::Finished { id: i, .. } | Note::Unfinished(i) | Note::Cancelled { id: i } | Note::Removed(i) if *i == id)
        });
    }

    /// Queues the events of an animation from a style sheet.
    fn tell(&mut self, id: u32, cancelled: bool) {
        let m = if cancelled { Moment { phase: Phase::Idle, progress: None, iteration: 0.0 } } else { self.moment(id) };
        let current = self.current(id);
        let a = &self.anims[&id];
        let (Some(target), Some(_)) = (a.owner, a.effect) else { return };
        let (name, transition) = match &a.kind {
            Kind::Script => return,
            Kind::Animation { spec, .. } => (spec.name.clone(), false),
            Kind::Transition { property, .. } => (property.clone(), true),
        };
        let t = &self.timing(id);
        let active = t.active();
        let first = (-t.delay).min(active).max(0.0);
        let last = (t.end() - t.delay).min(active).max(0.0);
        let (old, new) = (a.phase, m.phase);
        let mut out: Vec<(&'static str, f64)> = Vec::new();
        const START: usize = 0;
        const END: usize = 1;
        const CANCEL: usize = 2;
        let names = if transition {
            ["transitionstart", "transitionend", "transitioncancel"]
        } else {
            ["animationstart", "animationend", "animationcancel"]
        };
        if transition && old == Phase::Idle && new != Phase::Idle {
            out.push(("transitionrun", first));
        }
        match (old, new) {
            (Phase::Idle | Phase::Before, Phase::Active) => out.push((names[START], first)),
            (Phase::Idle | Phase::Before, Phase::After) => out.extend([(names[START], first), (names[END], last)]),
            (Phase::Active, Phase::Before) => out.push((names[END], first)),
            (Phase::Active, Phase::After) => out.push((names[END], last)),
            (Phase::After, Phase::Active) => out.push((names[START], last)),
            (Phase::After, Phase::Before) => out.extend([(names[START], last), (names[END], first)]),
            (Phase::Before | Phase::Active, Phase::Idle) => {
                out.push((names[CANCEL], current.map_or(0.0, |c| (c - t.delay).clamp(0.0, active.max(0.0)))));
            }
            (Phase::Active, Phase::Active) if !transition => {
                // The iteration is known without a progress as well.
                let now = m.iteration;
                if now != a.iteration {
                    let edge = if a.iteration > now { now + 1.0 } else { now };
                    out.push(("animationiteration", (edge - t.iteration_start) * t.duration));
                }
            }
            _ => {}
        }
        for (kind, elapsed) in out {
            self.events.push(MotionEvent { target, transition, kind, name: name.clone(), elapsed: elapsed / 1000.0, id });
        }
        let a = self.get(id);
        (a.phase, a.iteration) = (m.phase, m.iteration);
    }

    /// When something changes next, in the page's time.
    pub fn wake(&self) -> Option<f64> {
        if !self.moved.is_empty() || !self.events.is_empty() || self.triggers.due || self.owed {
            return Some(self.now + FRAME);
        }
        self.running
            .iter()
            .filter_map(|&id| {
                let a = &self.anims[&id];
                if a.pending.is_some() {
                    return self.time(id).map(|_| self.now + FRAME);
                }
                if a.clock != Clock::Page {
                    return None;
                }
                let e = a.effect.and_then(|e| self.effects.get(&e));
                let (Some(start), Some(e)) = (a.start, e) else { return Some(self.now + FRAME) };
                let local = (self.now - start) * a.rate;
                // Nothing happens during a delay, nor in frames without a target.
                if a.rate > 0.0 && local < e.timing.delay {
                    return Some((start + e.timing.delay / a.rate).max(self.now + FRAME));
                }
                Some(self.now + FRAME)
            })
            .reduce(f64::min)
    }
    /// Whether something will come to an end soon.
    pub fn is_busy(&self, within: f64) -> bool {
        !self.events.is_empty()
            || self.running.iter().any(|&id| {
                let a = &self.anims[&id];
                a.clock == Clock::Page && (a.pending.is_some() && self.end(id) <= within
                    || a.start.is_some_and(|s| a.rate > 0.0 && s + self.end(id) / a.rate - self.now <= within))
            })
    }

    /// The animations of an element that have or will have an effect.
    pub fn of(&self, t: Target) -> Vec<u32> {
        let mut l: Vec<u32> = self.by_target.get(&t).into_iter().flatten().copied().collect();
        l.sort_by_key(|&id| self.rank(id));
        l
    }
    pub fn targets(&self) -> impl Iterator<Item = &Target> {
        self.by_target.keys()
    }
    /// Transitions come first, then animations of style sheets, then others.
    pub fn rank(&self, id: u32) -> (u8, usize, u32) {
        let a = &self.anims[&id];
        match (&a.kind, a.owner) {
            (Kind::Transition { .. }, Some(_)) => (0, 0, id),
            (Kind::Animation { .. }, Some(o)) => {
                let at = self.css.get(&o).and_then(|l| l.iter().position(|&i| i == id)).unwrap_or(usize::MAX);
                (1, at, id)
            }
            _ => (2, 0, id),
        }
    }

    /// The keyframes of an animation from a style sheet with their longhands
    /// and the first and last ones, which can be left out there.
    pub fn full_frames(&self, effect: u32) -> Option<Vec<Keyframe>> {
        let e = self.effects.get(&effect)?;
        let Kind::Animation { spec, keys } = &self.anims.get(&e.owner?)?.kind else { return None };
        let Frames::Keys(k) = &e.frames else { return None };
        let base = self.bases.get(&e.target?).cloned().unwrap_or_default();
        // Scripts may have set others.
        if k.len() != keyframes(keys, spec).len() {
            return None;
        }
        let mut out: Vec<Keyframe> = k.iter().filter(|k| !k.is_implied()).cloned().collect();
        for k in &mut out {
            let split = |d: &Declaration| -> Vec<Declaration> {
                let l = rustium_css::cssom::expand_exactly(&d.name, &d.value);
                l.into_iter().filter_map(|(n, v)| declaration(n, &v)).collect()
            };
            k.declarations = k.declarations.iter().flat_map(split).collect();
        }
        let mut names: Vec<Rc<str>> = Vec::new();
        for d in out.iter().filter(|k| k.at.is_finite()).flat_map(|k| k.declarations.iter()) {
            if !names.contains(&d.name) {
                names.push(d.name.clone());
            }
        }
        for at in [0.0, 1.0] {
            let has = |n: &Rc<str>| out.iter().any(|k| if at == 0.0 { k.at <= at } else { k.at >= at && k.at.is_finite() } && k.declarations.iter().any(|d| d.name == *n));
            let missing: Vec<Declaration> = names
                .iter()
                .filter(|n| !has(n))
                .filter_map(|n| {
                    let v = rustium_css::cssom::computed(&base, n, None, &|| {
                        let r = rustium_paint::Rect::new(0.0, 0.0, 0.0, 0.0);
                        if base.is_transformed() { rustium_paint::transform_space(&base, r).text() } else { "none".into() }
                    });
                    declaration(n, &v)
                })
                .collect();
            if missing.is_empty() {
                continue;
            }
            let k = Keyframe { offset: Some(at), edge: None, at, easing: spec.easing.clone(), composite: Some(Composite::Replace), declarations: missing.into() };
            // Those with a place on the timeline come after the others.
            let last = out.iter().position(|k| k.edge.is_some()).unwrap_or(out.len());
            out.insert(if at == 0.0 { 0 } else { last }, k);
        }
        Some(out)
    }

    // ---- style sheets -------------------------------------------------

    /// Starts, changes and ends the animations that a style asks for.
    fn update_css(&mut self, el: Target, specs: Vec<AnimationSpec>, rules: &HashMap<Rc<str>, KeyframeList>) {
        let mut old = self.css.remove(&el).unwrap_or_default();
        if specs.is_empty() && old.is_empty() {
            return;
        }
        let mut new = Vec::new();
        for spec in specs.into_iter().rev() {
            let Some(keys) = rules.get(&spec.name) else { continue };
            let same = old.iter().rposition(|id| matches!(&self.anims[id].kind, Kind::Animation { spec: s, .. } if s.name == spec.name));
            if let Some(i) = same {
                let id = old.remove(i);
                self.adjust(id, spec, keys);
                new.push(id);
                continue;
            }
            let e = self.add_effect(Some(el));
            self.describe(e, &spec, keys);
            let (paused, triggered) = (spec.paused, spec.trigger.is_some());
            let (auto, range) = (spec.timeline == TimelineRef::Auto, spec.range.clone());
            let id = self.add(Kind::Animation { spec, keys: keys.clone() }, Some(el), Some(e));
            self.get(id).range = range;
            if !auto {
                self.get(id).clock = Clock::None;
                self.guided.insert(id);
                self.unguided = true;
            }
            if triggered {
                self.hold(id);
                self.triggers.armed.insert(id, None);
                self.unguided = true;
            } else if paused {
                self.pause(id);
            } else {
                self.play(id, true);
            }
            new.push(id);
        }
        new.reverse();
        for id in old {
            self.drop_css(id);
        }
        if !new.is_empty() {
            self.css.insert(el, new);
        }
    }
    fn drop_css(&mut self, id: u32) {
        self.cancel(id);
        self.get(id).owner = None;
        self.forget(id);
    }
    fn describe(&mut self, effect: u32, spec: &AnimationSpec, keys: &KeyframeList) {
        let Some(e) = self.effects.get_mut(&effect) else { return };
        e.timing = spec.timing.clone();
        e.auto[0] = spec.auto;
        e.composite = spec.composite;
        e.frames = Frames::Keys(keyframes(keys, spec));
    }
    fn adjust(&mut self, id: u32, spec: AnimationSpec, keys: &KeyframeList) {
        let Kind::Animation { spec: s, keys: k } = &mut self.get(id).kind else { return };
        let fresh = !Rc::ptr_eq(k, keys);
        if *s == spec && !fresh {
            return;
        }
        let (was, paused) = (s.paused, spec.paused);
        let triggers = [&s.trigger, &spec.trigger].map(|t| t.is_some());
        (*s, *k) = (spec.clone(), keys.clone());
        if let Some(e) = self.anims[&id].effect {
            self.describe(e, &spec, keys);
        }
        let chosen = self.anims[&id].chosen;
        for end in 0..2 {
            if !chosen[end + 1] {
                self.get(id).range[end] = spec.range[end].clone();
            }
        }
        if !chosen[0] {
            if spec.timeline == TimelineRef::Auto {
                self.guided.remove(&id);
                self.set_timeline(id, Clock::Page);
            } else {
                self.guided.insert(id);
                self.unguided = true;
            }
        }
        self.align(id);
        self.place_frames(id);
        let a = &self.anims[&id];
        let mut free = false;
        if !a.untriggered && triggers != [false, false] {
            self.unguided = true;
            if triggers[1] {
                self.triggers.armed.entry(id).or_insert(None);
            } else {
                // Nothing keeps it from running any more.
                free = a.held;
                self.release(id);
                self.get(id).held = false;
            }
        }
        let a = &self.anims[&id];
        if (was != paused || free) && !a.taken && !a.held {
            if paused {
                self.pause(id);
            } else {
                self.play(id, false);
            }
        }
        self.settle(id, false, false);
    }

    /// Starts and ends transitions between the style from before and `after`.
    fn update_transitions(&mut self, el: Target, before: Option<&Rc<ComputedStyle>>, last: Option<&Rc<ComputedStyle>>, after: &Rc<ComputedStyle>) {
        let running = self.transitions.get(&el).cloned().unwrap_or_default();
        let specs = animate::transitions(after);
        let changed = before.is_some_and(|b| **b != **after);
        if running.is_empty() && (!changed || specs.is_empty()) {
            return;
        }
        let mut wanted: HashMap<Rc<str>, &TransitionSpec> = HashMap::default();
        for s in &specs {
            for t in targets(&s.property, after) {
                wanted.insert(t, s);
            }
            if &*s.property == "all" {
                for t in running.keys() {
                    wanted.insert(t.clone(), s);
                }
                for t in before.iter().flat_map(|b| animate::kept(b)) {
                    wanted.insert(t, s);
                }
                for v in after.text.vars.keys() {
                    wanted.insert(v, s);
                }
            }
        }
        for (property, &id) in &running {
            if !wanted.contains_key(property) {
                self.stop_transition(el, property, id);
            }
        }
        let Some(before) = before.filter(|_| changed || !running.is_empty()) else { return };
        // What other animations decide does not change with the style.
        let mut covered: HashSet<Rc<str>> = HashSet::default();
        if self.by_target.contains_key(&el) {
            for id in self.of(el) {
                if !matches!(self.anims[&id].kind, Kind::Transition { .. }) && self.moment(id).progress.is_some() {
                    covered.extend(self.properties(id, after));
                }
            }
        }
        for (property, spec) in wanted {
            if &*property == "overlay" && &*spec.property == "all" && !spec.discrete {
                continue;
            }
            let lasts = spec.duration.max(0.0) + spec.delay > 0.0;
            // One that is over counts as long as it is where it should be.
            let running = running.get(&property).filter(|&&id| {
                let over = self.moment(id).phase == Phase::After;
                let Kind::Transition { to, .. } = &self.anims[&id].kind else { return false };
                if over && differs(to, after, &property) {
                    self.end_transition(id);
                    return false;
                }
                true
            });
            let Some(&id) = running else {
                if last.is_some_and(|l| !differs(l, after, &property)) {
                    continue;
                }
                if lasts && !animate::is_fixed(&property) && !covered.contains(&property) && differs(before, after, &property) && (spec.discrete || is_gradual(before, after, &property)) {
                    self.start_transition(el, &property, before.clone(), after, spec, before.clone(), 1.0, 1.0);
                }
                continue;
            };
            let progress = self.moment(id).progress;
            let Kind::Transition { from, to, back, shorten, .. } = &self.anims[&id].kind else { continue };
            if !differs(to, after, &property) {
                continue;
            }
            // What is shown at the moment.
            let mut now = (**to).clone();
            animate::interpolate(&mut now, &property, from, to, progress.unwrap_or(0.0) as f32);
            let now = Rc::new(now);
            if !lasts || !differs(&now, after, &property) || !(spec.discrete || is_gradual(&now, after, &property)) {
                self.stop_transition(el, &property, id);
                continue;
            }
            let (mut next_back, mut portion) = (now.clone(), 1.0);
            let reversed = !differs(back, after, &property);
            if reversed {
                portion = (progress.unwrap_or(0.0) * shorten + (1.0 - shorten)).abs().min(1.0);
                next_back = to.clone();
            }
            self.stop_transition(el, &property, id);
            self.start_transition(el, &property, now, after, spec, next_back, portion, if reversed { portion } else { 1.0 });
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn start_transition(
        &mut self,
        el: Target,
        property: &Rc<str>,
        from: Rc<ComputedStyle>,
        to: &Rc<ComputedStyle>,
        spec: &TransitionSpec,
        back: Rc<ComputedStyle>,
        shorten: f64,
        portion: f64,
    ) {
        let id = self.add_effect(Some(el));
        if let Some(e) = self.effects.get_mut(&id) {
            e.frames = Frames::Between { property: property.clone(), from: from.clone(), to: to.clone() };
            e.timing = Timing {
                delay: if spec.delay < 0.0 { spec.delay * portion } else { spec.delay },
                duration: spec.duration * portion,
                fill: Fill::Backwards,
                easing: spec.easing.clone(),
                ..Timing::default()
            };
        }
        let kind = Kind::Transition { property: property.clone(), from, to: to.clone(), back, shorten };
        let id = self.add(kind, Some(el), Some(id));
        self.play(id, true);
        self.transitions.entry(el).or_default().insert(property.clone(), id);
    }
    fn stop_transition(&mut self, el: Target, property: &Rc<str>, id: u32) {
        if let Some(l) = self.transitions.get_mut(&el) {
            l.remove(property);
            if l.is_empty() {
                self.transitions.remove(&el);
            }
        }
        self.drop_css(id);
    }

    /// Whether something about an element depends on what it looked like.
    pub(crate) fn has_past(&self) -> bool {
        !self.bases.is_empty()
    }
    /// An element is taken out of the page, with all that moves it.
    pub(crate) fn taken_out(&mut self, n: NodeId) {
        self.gone.insert(n);
        for p in std::iter::once(None).chain(PseudoElement::STYLED.map(Some)) {
            self.vanish((n, p));
        }
    }

    /// The element is no longer there or not shown.
    fn vanish(&mut self, el: Target) {
        self.bases.remove(&el);
        self.aims.remove(&el);
        for id in self.css.remove(&el).unwrap_or_default() {
            self.drop_css(id);
        }
        for (_, id) in self.transitions.remove(&el).unwrap_or_default() {
            self.drop_css(id);
        }
    }
}

/// Keyframes from a style sheet.
fn keyframes(keys: &KeyframeList, spec: &AnimationSpec) -> Rc<[Keyframe]> {
    let mut out: Vec<Keyframe> = Vec::new();
    for (at, d) in keys.iter() {
        let find = |n: &str| d.iter().rev().find(|d| *d.name == *n).map(|d| &d.value);
        let easing = find("animation-timing-function").and_then(|v| Easing::parse(v)).unwrap_or(spec.easing.clone());
        let composite = find("animation-composition").and_then(|v| match &v[..] {
            [rustium_css::tokenizer::Token::Ident(k)] => Composite::parse(k),
            _ => None,
        });
        let own = d.iter().filter(|d| !d.important && !d.name.starts_with("animation")).cloned();
        let edge = match at {
            FrameAt::Edge(e) => Some(e.clone()),
            _ => None,
        };
        let at = if let FrameAt::Part(at) = at { *at as f64 } else { f64::INFINITY };
        let at = if at.is_finite() { (at * 1e6).round() / 1e6 } else { at };
        let same = |l: &Keyframe| l.at == at && l.edge == edge && l.easing == easing && l.composite == composite;
        let known = if edge.is_some() { out.iter().rposition(same) } else { out.len().checked_sub(1).filter(|&i| same(&out[i])) };
        if let (Some(i), Some(_)) = (known, &edge) {
            // It moves to the later place.
            let k = out.remove(i);
            out.push(k);
        }
        match out.last_mut() {
            Some(l) if known.is_some() => {
                l.declarations = l.declarations.iter().cloned().chain(own).collect();
            }
            _ => out.push(Keyframe { offset: Some(at), edge, at, easing, composite, declarations: own.collect() }),
        }
    }
    // The frame that is implied at the start has the usual easing.
    if out.first().is_some_and(|k| k.at != 0.0) {
        out.insert(0, Keyframe { offset: Some(Keyframe::IMPLIED), edge: None, at: 0.0, easing: spec.easing.clone(), composite: None, declarations: [].into() });
    }
    out.into()
}

/// Applies animations while the document is styled.
struct Driver<'a> {
    motion: RefCell<&'a mut Motion>,
    /// The styles from before, if all of them are computed again.
    before: Option<&'a StyleTree>,
    keyframes: &'a HashMap<Rc<str>, KeyframeList>,
    seen: RefCell<HashSet<Target>>,
    first: std::cell::Cell<Option<Rc<ComputedStyle>>>,
    /// What the next element will look like when the transitions around it
    /// are over, and what was known about that before.
    aim: std::cell::Cell<Option<Rc<ComputedStyle>>>,
    last: std::cell::Cell<Option<Rc<ComputedStyle>>>,
}

impl Motion {
    /// All that is animated of an element at the moment.
    fn layers(&mut self, el: Target) -> Vec<Layer> {
        let mut layers = if el.1.is_none() { self.smil.get(&el.0).cloned().unwrap_or_default() } else { Vec::new() };
        for id in self.of(el) {
            let mut moment = self.moment(id);
            if let Some(c) = self.committing.filter(|&c| self.target(c) == Some(el)) {
                if self.rank(id) > self.rank(c) {
                    continue;
                }
                if id == c && moment.progress.is_none() {
                    moment = self.timing(id).at(self.current(id), self.anims[&id].rate, true);
                }
            }
            self.get(id).shown = Some((moment.progress, moment.iteration));
            let a = &self.anims[&id];
            let (Some(progress), Some(e)) = (moment.progress, a.effect.and_then(|e| self.effects.get(&e))) else { continue };
            // Which side of a step counts depends on where it goes.
            let back = match e.timing.direction {
                Direction::Normal => false,
                Direction::Reverse => true,
                Direction::Alternate => moment.iteration % 2.0 == 1.0,
                Direction::AlternateReverse => moment.iteration % 2.0 == 0.0,
            };
            let before = if back { moment.phase == Phase::After } else { moment.phase == Phase::Before };
            layers.push(Layer { frames: e.frames.clone(), composite: e.composite, progress, before });
        }
        layers
    }
}

impl Motion {
    /// Whether an animation that goes on, or will, makes an element a
    /// stacking context (Web Animations 1 §5.7).
    fn stacks(&self, el: Target) -> bool {
        const NAMES: [&str; 11] =
            ["opacity", "transform", "translate", "rotate", "scale", "filter", "backdrop-filter", "perspective", "clip-path", "mix-blend-mode", "isolation"];
        self.by_target.get(&el).is_some_and(|l| {
            l.iter().any(|&id| {
                let effect = self.anims[&id].effect.and_then(|e| self.effects.get(&e));
                let moves = |e: &Effect| match &e.frames {
                    animate::Frames::Keys(l) => l.iter().any(|f| f.declarations.iter().any(|d| NAMES.contains(&&*d.name))),
                    animate::Frames::Between { property, .. } => NAMES.contains(&&**property),
                };
                effect.is_some_and(moves) && self.moment(id).phase != Phase::Idle
            })
        })
    }
}

impl Driver<'_> {
    /// The style that an element had before, if it was shown.
    fn before(&self, m: &Motion, el: Target) -> Option<Rc<ComputedStyle>> {
        let before = m.bases.get(&el).cloned().or_else(|| {
            if m.gone.contains(&el.0) {
                return None;
            }
            let t = self.before?;
            match el.1 {
                None => t.computed(el.0).cloned(),
                Some(p) => t.pseudo(el.0, p).cloned(),
            }
        });
        before.filter(|b| b.display != rustium_css::style::Display::None)
    }
}

impl Animator for Driver<'_> {
    fn asks_containers(&self) -> bool {
        self.motion.borrow().containers
    }

    fn is_new(&self, el: Target) -> bool {
        self.before(&self.motion.borrow(), el).is_none()
    }

    fn aim_of(&self, n: NodeId, shown: &ComputedStyle) -> Option<Rc<ComputedStyle>> {
        let m = self.motion.borrow();
        if m.transitions.is_empty() {
            return None;
        }
        let own = || m.transitions.get(&(n, None)).and_then(|_| m.bases.get(&(n, None)));
        m.aims.get(&(n, None)).or_else(own).filter(|a| a.text != shown.text).cloned()
    }

    fn aims_for(&self, el: Target, aim: Option<Rc<ComputedStyle>>) {
        let mut m = self.motion.borrow_mut();
        self.last.set(match &aim {
            Some(a) => m.aims.insert(el, a.clone()).or_else(|| m.bases.get(&el).cloned()),
            None if m.aims.is_empty() => None,
            None => m.aims.remove(&el),
        });
        self.aim.set(aim);
    }

    fn starts_as(&self, s: ComputedStyle) {
        self.first.set(Some(Rc::new(s)));
    }

    fn is_idle(&self, el: Target, s: &ComputedStyle) -> bool {
        let mut m = self.motion.borrow_mut();
        let still = s.raw("animation-name").is_none()
            && !animate::has_transitions(s)
            && !m.by_target.contains_key(&el)
            && (m.smil.is_empty() || !m.smil.contains_key(&el.0))
            && !m.css.contains_key(&el)
            && !m.transitions.contains_key(&el);
        if still && el.1.is_none() && !m.gone.is_empty() {
            m.gone.remove(&el.0);
        }
        if still && !m.bases.is_empty() {
            m.bases.remove(&el);
        }
        still
    }

    fn style(&self, el: Target, mut s: ComputedStyle, important: &dyn Fn(&str) -> bool, apply: Apply, again: animate::Again) -> ComputedStyle {
        let mut m = self.motion.borrow_mut();
        self.seen.borrow_mut().insert(el);
        m.update_css(el, animate::animations(&s), self.keyframes);
        let base = Rc::new(s.clone());
        let mut last = self.last.take();
        let before = match self.first.take() {
            Some(s) => {
                last = None;
                Some(s).filter(|b| b.display != rustium_css::style::Display::None)
            }
            None => self.before(&m, el),
        };
        let aim = self.aim.take();
        if el.1.is_none() && !m.gone.is_empty() {
            m.gone.remove(&el.0);
        }
        m.update_transitions(el, before.as_ref(), last.as_ref(), aim.as_ref().unwrap_or(&base));
        m.bases.insert(el, base);
        let layers = m.layers(el);
        m.moved.remove(&el.0);
        if m.stacks(el) {
            s.set_raw(rustium_css::effects::STACKED, Some([rustium_css::tokenizer::Token::Ident("auto".into())].into()));
        }
        drop(m);
        if !layers.is_empty() {
            apply_layers(&mut s, &layers, important, apply, again);
        }
        s
    }

    fn is_copy_idle(&self, n: NodeId) -> bool {
        let m = self.motion.borrow();
        !m.smil.contains_key(&n) && !m.by_target.contains_key(&(n, None))
    }
    fn copy_style(&self, n: NodeId, mut s: ComputedStyle, important: &dyn Fn(&str) -> bool, apply: Apply, again: animate::Again) -> ComputedStyle {
        let layers = self.motion.borrow_mut().layers((n, None));
        if !layers.is_empty() {
            apply_layers(&mut s, &layers, important, apply, again);
        }
        s
    }

    fn hidden(&self, n: NodeId) {
        let mut m = self.motion.borrow_mut();
        if m.bases.is_empty() && m.css.is_empty() {
            return;
        }
        for p in std::iter::once(None).chain(PseudoElement::STYLED.map(Some)) {
            m.vanish((n, p));
        }
    }
}

impl Core {
    /// Whether a node is in another document that this one shows a part of.
    fn is_outside(&self, n: NodeId) -> bool {
        !self.doc.externals.is_empty() && { let root = self.doc.root(n); self.doc.externals.values().any(|&r| r == root) }
    }
    /// Styles the whole page. `again` is set when that is because of what the
    /// layout turned out to be, so that nothing seems to have changed since.
    pub(crate) fn style_all(&mut self, fonts: &dyn rustium_css::FontUnits, again: bool) {
        self.just_styled = None;
        let Some(stylist) = &self.stylist else { return };
        let cx = rustium_css::MatchContext { log: Some(stylist.log.clone()), ..self.match_context() };
        let mut old = std::mem::take(&mut self.styles);
        if again {
            old = std::mem::take(&mut self.styles_before);
        }
        let mut motion = std::mem::take(&mut self.motion);
        let driver = Driver {
            motion: RefCell::new(&mut motion),
            before: Some(&old),
            keyframes: &stylist.keyframes,
            seen: RefCell::default(),
            first: Default::default(), aim: Default::default(), last: Default::default(),
        };
        self.styles = stylist.style_document(&self.doc, &cx, fonts, Some(&driver));
        let seen = driver.seen.take();
        drop(driver);
        let gone: Vec<Target> = motion.bases.keys().filter(|t| !seen.contains(t)).copied().collect();
        for t in gone {
            motion.vanish(t);
        }
        motion.moved.clear();
        self.motion = motion;
        if self.follows_layout() {
            self.styles_before = old;
        }
    }

    /// Styles what has been touched, and moves animations along. Returns false
    /// if everything must be styled again.
    /// `again` is for a second time with other sizes of containers.
    /// `swaps` gets the styles to put into the layout if that is all it needs.
    #[allow(clippy::type_complexity)]
    pub(crate) fn style_touched(&mut self, fonts: &dyn rustium_css::FontUnits, again: bool, swaps: Option<&mut Option<Vec<rustium_css::Swap>>>) -> bool {
        let Some(stylist) = &self.stylist else { return false };
        let cx = rustium_css::MatchContext { log: Some(stylist.log.clone()), ..self.match_context() };
        let old = if again { std::mem::take(&mut self.styles_before) } else { self.styles.snapshot() };
        let mut motion = std::mem::take(&mut self.motion);
        let moved: Vec<NodeId> = std::mem::take(&mut motion.moved).into_iter().filter(|&n| self.in_page(n) || self.is_outside(n)).collect();
        let Some(stylist) = &self.stylist else { return false };
        let driver = Driver {
            motion: RefCell::new(&mut motion),
            before: Some(&old),
            keyframes: &stylist.keyframes,
            seen: RefCell::default(),
            first: Default::default(), aim: Default::default(), last: Default::default(),
        };
        let looked = stylist.restyle_touched(&mut self.styles, &self.doc, &self.touched, &moved, &cx, fonts, &driver);
        let seen = driver.seen.take();
        drop(driver);
        let Some(looked) = looked else {
            self.motion = motion;
            *(if again { &mut self.styles_before } else { &mut self.styles }) = old;
            return false;
        };
        let gone = |t: &&Target| !seen.contains(t) && (looked.contains(&t.0) || self.styles.get(t.0).is_none());
        let gone: Vec<Target> = motion.bases.keys().filter(gone).copied().collect();
        for t in gone {
            motion.vanish(t);
        }
        if let Some(swaps) = swaps {
            *swaps = self.styles.compare(&old, &looked, &self.doc);
        }
        self.just_styled = Some(looked);
        self.motion = motion;
        self.touched.clear();
        if self.follows_layout() {
            self.styles_before = old;
        }
        true
    }

    /// Styles the elements whose animations have moved on. Returns false if
    /// everything must be styled again.
    pub(crate) fn style_moved(&mut self, fonts: &dyn rustium_css::FontUnits) -> bool {
        let Some(stylist) = &self.stylist else { return false };
        let cx = self.match_context();
        let mut motion = std::mem::take(&mut self.motion);
        let moved: Vec<NodeId> = std::mem::take(&mut motion.moved).into_iter().filter(|&n| self.in_page(n) || self.is_outside(n)).collect();
        let driver =
            Driver { motion: RefCell::new(&mut motion), before: None, keyframes: &stylist.keyframes, seen: RefCell::default(), first: Default::default(), aim: Default::default(), last: Default::default() };
        let mut done = Default::default();
        let change = stylist.restyle(&mut self.styles, &self.doc, &moved, &cx, fonts, &driver, &mut done);
        drop(driver);
        motion.moved.clear();
        self.motion = motion;
        self.just_styled = Some(done);
        match change {
            rustium_css::Change::All => return false,
            rustium_css::Change::Below(l) => {
                l.into_iter().for_each(|n| self.touched.mark(n, true));
                // What else has changed may matter to the layout.
                (self.dirty, self.unsettled) = (self.dirty.max(Dirty::Some), true);
            }
            rustium_css::Change::Layout => self.dirty = self.dirty.max(Dirty::Layout),
            // Boxes can be placed by others that move.
            // Paths go by where boxes are, too.
            rustium_css::Change::Paint(swaps) if !self.placed.is_empty() && !swaps.is_empty() || !swaps.is_empty() && self.zoomed.is_some() || swaps.values().any(|s| s.raw("offset-path").is_some()) => self.dirty = self.dirty.max(Dirty::Layout),
            rustium_css::Change::Paint(mut swaps) => {
                if self.dirty == Dirty::Clean && !swaps.is_empty() {
                    let own: Vec<_> = swaps.keys().copied().collect();
                    let found = if self.kept.follow(&mut swaps) { self.layout.as_ref().map(|l| Found::new(l, &swaps)) } else { None };
                    // Text has to be found along with its element.
                    let whole = |f: &Found| !f.lacks && (swaps.len() == own.len() || own.iter().all(|o| f.styles.contains(o)));
                    let Some(found) = found.filter(whole) else {
                        self.dirty = Dirty::Layout;
                        return true;
                    };
                    self.kept.swap(&swaps);
                    if let Some(l) = &mut self.layout {
                        found.swap(l, &swaps);
                    }
                    if found.styles.is_empty() {
                        self.dirty = Dirty::Layout;
                    }
                    self.rects.replace(None);
                    self.generation += 1;
                    self.canvas_changed = true;
                }
            }
        }
        true
    }
}

type Swaps = HashMap<*const ComputedStyle, Rc<ComputedStyle>>;

/// Where some styles are in the layout.
#[derive(Default)]
pub(crate) struct Found {
    pub styles: HashSet<*const ComputedStyle>,
    /// Something with the look of an element whose text changes is not among
    /// them.
    pub lacks: bool,
    /// The places of the fragments, as the numbers of the children to them.
    ways: Vec<Vec<u32>>,
    /// Those of texts that have lines from an element with one of the styles.
    lined: Vec<Vec<u32>>,
}
/// The styles that the boxes of some elements get, and which they replace.
type Changed<'a> = HashMap<(NodeId, Option<rustium_css::PseudoElement>), &'a [(Rc<ComputedStyle>, Rc<ComputedStyle>)]>;
/// Has the fragments of some elements get other styles. Returns false if not
/// all of them can be found.
pub(crate) fn swap_in(page: &mut rustium_layout::Fragment, all: &Changed) -> bool {
    struct Look<'a> {
        all: &'a Changed<'a>,
        bits: u128,
        found: HashSet<(NodeId, Option<rustium_css::PseudoElement>)>,
        lacks: bool,
        out: Vec<(Vec<u32>, Rc<ComputedStyle>)>,
        /// The styles with lines at the text, and the text with such lines.
        lines: Swaps,
        lined: Vec<Vec<u32>>,
    }
    impl<'a> Look<'a> {
        fn visit(&mut self, f: &rustium_layout::Fragment, around: Option<&'a [(Rc<ComputedStyle>, Rc<ComputedStyle>)]>, lined: bool, way: &mut Vec<u32>) {
            let mut lined = lined;
            let key = match (f.of, f.node) {
                (Some((n, p)), _) => Some((n, Some(p))),
                (None, Some(n)) if !matches!(f.kind, rustium_layout::FragmentKind::Text(_)) => Some((n, None)),
                _ => None,
            };
            let mine = match key {
                Some(k) => self.all.get(&k).copied(),
                None => around,
            };
            self.lacks |= f.split.is_some_and(|n| Some((n, None)) != key && self.all.contains_key(&(n, None)));
            if let Some(pairs) = mine {
                match pairs.iter().find(|p| Rc::ptr_eq(&p.0, &f.style)) {
                    Some(p) => {
                        self.found.extend(key);
                        self.out.push((way.clone(), p.1.clone()));
                        if p.0.text_decoration.any() && !matches!(f.kind, rustium_layout::FragmentKind::Text(_)) {
                            lined = true;
                            self.lines.insert(Rc::as_ptr(&p.0), p.1.clone());
                        }
                    }
                    None => self.lacks |= pairs[0].0.text != pairs[0].1.text || pairs[0].0.text_decoration.any() && pairs[0].0.line_color() != pairs[0].1.line_color(),
                }
            }
            if lined && has_lines(f, &self.lines) {
                self.lined.push(way.clone());
            }
            if lined || mine.is_some() || f.children.may_have(self.bits) {
                for (i, c) in f.children.iter().enumerate() {
                    way.push(i as u32);
                    self.visit(c, mine, lined, way);
                    way.pop();
                }
            }
        }
    }
    let bits = all.keys().fold(0, |m, k| m | rustium_layout::bit_of(k.0));
    let mut l = Look { all, bits, found: HashSet::default(), lacks: false, out: Vec::new(), lines: Swaps::default(), lined: Vec::new() };
    l.visit(page, None, false, &mut Vec::new());
    if l.lacks || l.found.len() < all.len() {
        return false;
    }
    for (way, s) in l.out {
        way.iter().fold(&mut *page, |f, &i| &mut f.children[i as usize]).style = s;
    }
    recolor_lines(page, &l.lined, &l.lines);
    true
}

/// Whether this is text with lines from one of these styles.
fn has_lines(f: &rustium_layout::Fragment, swaps: &Swaps) -> bool {
    matches!(&f.kind, rustium_layout::FragmentKind::Text(t) if t.decorations.iter().any(|d| swaps.contains_key(&d.source())))
}
fn recolor_lines(page: &mut rustium_layout::Fragment, ways: &[Vec<u32>], swaps: &Swaps) {
    for way in ways {
        let f = way.iter().fold(&mut *page, |f, &i| &mut f.children[i as usize]);
        if let rustium_layout::FragmentKind::Text(t) = &mut f.kind {
            for d in &mut t.decorations {
                if let Some(s) = swaps.get(&d.source()) {
                    d.follow(s);
                }
            }
        }
    }
}

impl Found {
    pub fn new(page: &rustium_layout::Fragment, swaps: &Swaps) -> Found {
        let bits = swaps.keys().fold(0, |m, &s| m | rustium_layout::bit_of_style(s));
        let mut out = Found::default();
        out.look(page, swaps, None, false, bits, &mut Vec::new());
        out
    }
    /// `under` is the element around, if it is one whose text changes.
    fn look(&mut self, f: &rustium_layout::Fragment, swaps: &Swaps, under: Option<Option<NodeId>>, lined: bool, bits: u128, way: &mut Vec<u32>) {
        let at = Rc::as_ptr(&f.style);
        let lined = lined || f.style.text_decoration.any() && swaps.contains_key(&at);
        if lined && has_lines(f, swaps) {
            self.lined.push(way.clone());
        }
        let under = match swaps.get(&at) {
            Some(new) => {
                self.styles.insert(at);
                self.ways.push(way.clone());
                (f.style.text != new.text).then_some(f.node)
            }
            None => {
                self.lacks |= under.is_some_and(|n| f.node.is_none() || f.node == n);
                None
            }
        };
        if lined || under.is_some() || f.children.may_have(bits) {
            for (i, c) in f.children.iter().enumerate() {
                way.push(i as u32);
                self.look(c, swaps, under, lined, bits, way);
                way.pop();
            }
        }
    }
    /// Has the fragments get their new styles.
    pub fn swap(&self, page: &mut rustium_layout::Fragment, swaps: &Swaps) {
        for way in &self.ways {
            let f = way.iter().fold(&mut *page, |f, &i| &mut f.children[i as usize]);
            if let Some(s) = swaps.get(&Rc::as_ptr(&f.style)) {
                f.style = s.clone();
            }
        }
        recolor_lines(page, &self.lined, swaps);
    }
}

/// Works out where keyframes without an offset are.
pub(crate) fn spread(offsets: &[Option<f64>]) -> Vec<f64> {
    let n = offsets.len();
    let mut at = offsets.to_vec();
    if n > 0 {
        at[n - 1].get_or_insert(1.0);
        if n > 1 {
            at[0].get_or_insert(0.0);
        }
    }
    let mut i = 0;
    while i < n {
        if at[i].is_some() {
            i += 1;
            continue;
        }
        let end = (i..n).find(|&k| at[k].is_some()).unwrap_or(n - 1);
        let (a, b) = (at[i - 1].unwrap_or(0.0), at[end].unwrap_or(1.0));
        for k in i..end {
            at[k] = Some(a + (b - a) * (k + 1 - i) as f64 / (end + 1 - i) as f64);
        }
        i = end;
    }
    at.into_iter().map(|v| v.unwrap_or(0.0)).collect()
}

/// The declaration of a property in a keyframe, if it is a valid one.
pub(crate) fn declaration(name: &str, value: &str) -> Option<Declaration> {
    let t = rustium_css::tokenizer::tokenize(value);
    let t = rustium_css::parser::trim(&t);
    if name.starts_with("page-break-") || name.starts_with("-webkit-column-break-") {
        // These have their own words.
        return rustium_css::raw::take_apart(Declaration { name: name.into(), value: t.into(), important: false }).pop();
    }
    if !rustium_css::cssom::accepts(name, t) {
        return None;
    }
    let value = if name.starts_with("--") { t.into() } else { rustium_css::grammar::arrange(name, t).map_or_else(|| t.into(), |t| t.into_owned().into()) };
    Some(Declaration { name: name.into(), value, important: false })
}
