//! What the scripts of the Web Animations API are built on.

use super::*;
use crate::motion::{declaration, spread, Clock, Kind, MotionEvent, Note, Target, FRAME};
use rustium_css::animate::{Composite, Direction, Easing, Fill, Frames, Keyframe, Phase, Timing};
use crate::timelines::Source;
use rustium_css::timeline::{self, Axis, Edge};
use rustium_css::{cssom, tokenizer::{tokenize, Token}, PseudoElement};

const DIRECTIONS: [(&str, Direction); 4] = [
    ("normal", Direction::Normal),
    ("reverse", Direction::Reverse),
    ("alternate", Direction::Alternate),
    ("alternate-reverse", Direction::AlternateReverse),
];
const FILLS: [(&str, Fill); 4] =
    [("none", Fill::None), ("forwards", Fill::Forwards), ("backwards", Fill::Backwards), ("both", Fill::Both)];

fn pseudo_name(p: Option<PseudoElement>) -> &'static str {
    match p {
        Some(PseudoElement::ScrollButton(s)) => ["::scroll-button(up)", "::scroll-button(right)", "::scroll-button(down)", "::scroll-button(left)"][s as usize % 4],
        Some(PseudoElement::ScrollMarker) => "::scroll-marker",
        Some(PseudoElement::ScrollMarkerGroup) => "::scroll-marker-group",
        Some(PseudoElement::Before) => "::before",
        Some(PseudoElement::After) => "::after",
        Some(PseudoElement::Marker) => "::marker",
        Some(PseudoElement::Backdrop) => "::backdrop",
        Some(PseudoElement::Checkmark) => "::checkmark",
        Some(PseudoElement::PickerIcon) => "::picker-icon",
        Some(PseudoElement::PermissionIcon) => "::permission-icon",
        _ => "",
    }
}
fn pseudo(s: &str) -> Option<PseudoElement> {
    match s {
        "::before" | ":before" => Some(PseudoElement::Before),
        "::after" | ":after" => Some(PseudoElement::After),
        "::marker" => Some(PseudoElement::Marker),
        "::backdrop" => Some(PseudoElement::Backdrop),
        "::checkmark" => Some(PseudoElement::Checkmark),
        "::picker-icon" => Some(PseudoElement::PickerIcon),
        "::permission-icon" => Some(PseudoElement::PermissionIcon),
        _ => PseudoElement::carousel(s),
    }
}

/// The part of a view transition that text stands for.
pub(super) fn transition_part(s: &str) -> Option<(usize, Option<Rc<str>>)> {
    if !s.trim_start().get(..17).is_some_and(|p| p.eq_ignore_ascii_case("::view-transition")) {
        return None;
    }
    rustium_css::selector::transition_part(&tokenize(s))
}
/// The target that an element and the name of a pseudo-element make.
fn target_of(core: &mut Core, n: NodeId, p: &str) -> Option<Target> {
    match transition_part(p) {
        Some((kind, name)) => core.at_scope(n, |core| core.transition_node(kind, name.as_deref(), false)).flatten().map(|n| (n, None)),
        None => Some((n, pseudo(p))),
    }
}
/// The other way around.
fn target_name(core: &Core, t: Target) -> (NodeId, String) {
    core.transition_name(t.0).unwrap_or_else(|| (t.0, pseudo_name(t.1).to_string()))
}

fn opt(v: Option<f64>) -> Value {
    v.map_or(Value::Null, Value::Num)
}
fn list(vm: &mut Vm, v: Vec<Value>) -> Value {
    Value::Obj(vm.new_array(v))
}
fn items(vm: &mut Vm, v: Value) -> Res<Vec<Value>> {
    let Value::Obj(o) = v else { return Ok(Vec::new()) };
    let key = vm.heap.key("length");
    let n = vm.get(o, key)?;
    let n = vm.to_uint32(n)?;
    (0..n).map(|i| {
        let k = vm.heap.key(&i.to_string());
        vm.get(o, k)
    }).collect()
}

/// Everything that can be done with animations. The first argument says what,
/// the second is the number of an animation or effect.
fn anim(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let op = text(vm, args, 0)?;
    // The element that a view transition is for.
    let scope = if op.starts_with("move") { as_node(vm, arg(args, 1)) } else { None };
    let id = if scope.is_some() || arg(args, 1).is_nullish() { 0 } else { vm.to_uint32(arg(args, 1))? };
    let x = arg(args, 2);
    let time = if x.is_nullish() || !matches!(x, Value::Num(_)) { None } else { Some(vm.to_number(x)?) };
    // Styles may have changed the animations.
    let depends = match op.as_str() {
        "of" | "all" => true,
        "state" | "current" | "pending" | "start" | "moment" | "play" | "pause" => core(vm).motion.is_styled(id),
        "timing" | "frames" => core(vm).motion.effects.get(&id).and_then(|e| e.owner).is_some_and(|a| core(vm).motion.is_styled(a)),
        "clock" | "range" => core(vm).motion.is_guided(),
        _ => false,
    };
    if matches!(op.as_str(), "of" | "all") {
        super::frames::fitted(vm);
    }
    if depends {
        core(vm).settle_styles();
    }
    let m = &mut core(vm).motion;
    Ok(match op.as_str() {
        "now" => Value::Num(m.now),
        "owed" => {
            m.owed = true;
            Value::Undefined
        }
        "animation" => {
            let id = m.add(Kind::Script, None, None);
            m.anims.get_mut(&id).unwrap().wrapped = true;
            Value::Num(id as f64)
        }
        "effect" => {
            let id = m.add_effect(None);
            Value::Num(id as f64)
        }
        "effectId" => m.anims.get(&id).and_then(|a| a.effect).map_or(Value::Null, |e| Value::Num(e as f64)),
        "lost" => m.lost(id).map_or(Value::Null, |e| Value::Num(e as f64)),
        "has" => Value::Bool(m.anims.contains_key(&id)),
        "wrap" => {
            // Kind, name, effect.
            let Some(a) = m.anims.get_mut(&id) else { return Ok(Value::Null) };
            a.wrapped = true;
            let e = a.effect;
            let (k, name) = match &a.kind {
                Kind::Script => (0, String::new()),
                Kind::Animation { spec, .. } => (1, spec.name.to_string()),
                Kind::Transition { property, .. } => (2, property.to_string()),
            };
            let name = vm.new_str(name);
            return Ok(list(vm, vec![Value::Num(k as f64), name, opt(e.map(|e| e as f64))]));
        }
        "setEffect" => {
            m.set_effect(id, time.map(|t| t as u32));
            Value::Undefined
        }
        "setTimeline" => {
            // No timeline, that of the page, or the number of another one.
            let clock = match time {
                None => Clock::None,
                Some(0.0) => Clock::Page,
                Some(t) => Clock::Scroll(t as u32),
            };
            m.anims.get_mut(&id).unwrap().chosen[0] = true;
            m.guided.remove(&id);
            m.set_timeline(id, clock);
            Value::Undefined
        }
        "clock" => match m.anims[&id].clock {
            Clock::None => Value::Null,
            Clock::Page => Value::Num(0.0),
            Clock::Scroll(t) if m.timelines[&t].source == Some(Source::Nothing) => Value::Null,
            Clock::Scroll(t) => {
                m.timelines.get_mut(&t).unwrap().wrapped = true;
                Value::Num(t as f64)
            }
        },
        // A new timeline: whether it is for a box, the element, the axis and insets.
        "timeline" => {
            let n = as_node(vm, arg(args, 3));
            let axis = Axis::parse(&text(vm, args, 4)?).unwrap_or(Axis::Block);
            let source = if vm.truthy(x) {
                let inset = timeline::inset(&tokenize(&text(vm, args, 5)?)).unwrap_or([None, None]);
                n.map(|n| Source::View { subject: (n, None), axis, inset })
            } else {
                Some(Source::Scroll { of: n, axis, flat: None })
            };
            let core = super::frames::fitted(vm);
            let id = core.timeline(source, None);
            core.motion.timelines.get_mut(&id).unwrap().wrapped = true;
            core.update();
            core.sample_timelines(false);
            Value::Num(id as f64)
        }
        // A new trigger: its timeline, and where it is activated and stays so.
        "trigger" => {
            let clock = match time {
                None => Clock::None,
                Some(0.0) => Clock::Page,
                Some(t) => Clock::Scroll(t as u32),
            };
            let mut ends = Vec::new();
            for i in 3..args.len().min(7) {
                let s = text(vm, args, i)?;
                match Edge::parse(&tokenize(&s)) {
                    _ if s == "auto" && i > 4 => ends.push(ends.get(i - 5).cloned().flatten()),
                    Some(e) => ends.push(e),
                    None => return Ok(Value::Null),
                }
            }
            let mut ends = ends.into_iter();
            let range = [(); 2].map(|_| [(); 2].map(|_| ends.next().flatten()));
            Value::Num(core(vm).motion.add_trigger(None, clock, range) as f64)
        }
        // Returns whether that is possible.
        "attach" => {
            let actions = [text(vm, args, 3)?, text(vm, args, 4)?].map(|s| timeline::Action::parse(&s).unwrap_or_default());
            core(vm).settle_styles();
            let m = &mut core(vm).motion;
            let a = time.unwrap_or(0.0) as u32;
            if m.triggers.all.iter().any(|(k, t)| *k != id && t.list.iter().any(|l| l.0 == a)) {
                return Ok(Value::Bool(false));
            }
            m.triggers.armed.remove(&a);
            m.anims.get_mut(&a).unwrap().untriggered = true;
            m.attach(id, a, actions);
            Value::Bool(true)
        }
        "detach" => {
            m.detach(id, time.unwrap_or(0.0) as u32);
            Value::Undefined
        }
        "attached" => {
            core(vm).settle_styles();
            let l = core(vm).motion.triggers.all.get(&id).map(|t| t.list.iter().map(|a| Value::Num(a.0 as f64)).collect()).unwrap_or_default();
            return Ok(list(vm, l));
        }
        "timelineNow" => opt(m.timelines.get(&id).and_then(|t| t.now)),
        // Whether it is for a box, the element, the axis, what scrolls it, and
        // where it starts and ends.
        "timelineInfo" => {
            let core = super::frames::fitted(vm);
            let Some(t) = core.motion.timelines.get(&id) else { return Ok(Value::Null) };
            let (ends, source) = (t.offsets(), t.source.clone());
            let (view, n, axis, of) = match source {
                Some(Source::Scroll { of, axis, .. }) => (false, of, axis, of),
                Some(Source::View { subject, axis, .. }) => (true, Some(subject.0), axis, core.scroller_of(subject, axis).map(|s| s.0)),
                Some(Source::Nothing) | None => (true, None, Axis::Block, None),
            };
            let [n, of] = [n, of].map(|n| n.map_or(Value::Null, |n| wrap(vm, n)));
            let axis = vm.new_str(axis.name());
            let ends = [ends.map(|e| e.0), ends.map(|e| e.1)].map(opt);
            return Ok(list(vm, vec![Value::Bool(view), n, axis, of, ends[0], ends[1]]));
        }
        // The start or end of the range, as text.
        "range" => {
            let e = m.anims[&id].range[time.unwrap_or(0.0) as usize].clone();
            let s = e.map_or("normal".into(), |e| edge_text(&e));
            vm.new_str(s)
        }
        // Returns whether the text is one.
        "setRange" => {
            let s = text(vm, args, 3)?;
            let end = time.unwrap_or(0.0) as usize;
            let Some(e) = Edge::parse(&tokenize(&s)) else { return Ok(Value::Bool(false)) };
            let m = &mut core(vm).motion;
            m.anims.get_mut(&id).unwrap().chosen[end + 1] = true;
            m.set_range(id, end, e);
            Value::Bool(true)
        }
        "current" => opt(m.current(id)),
        "setCurrent" => {
            m.set_current(id, time.unwrap_or(0.0));
            Value::Undefined
        }
        "start" => opt(m.anims[&id].start),
        "setStart" => {
            m.set_start(id, time);
            Value::Undefined
        }
        "play" | "pause" => {
            m.anims.get_mut(&id).unwrap().taken = true;
            Value::Bool(if op == "play" { m.play(id, true) } else { m.pause(id) })
        }
        "finish" => Value::Bool(m.finish(id)),
        "commit" => {
            m.commit((id != 0).then_some(id));
            Value::Undefined
        }
        "reverse" => Value::Bool(m.reverse(id)),
        "cancel" => {
            m.cancel(id);
            Value::Undefined
        }
        "rate" => Value::Num(m.anims[&id].rate),
        "setRate" => {
            m.set_rate(id, time.unwrap_or(1.0));
            Value::Undefined
        }
        "updateRate" => {
            m.update_rate(id, time.unwrap_or(1.0));
            Value::Undefined
        }
        "place" => {
            let place = match m.anims[&id].place {
                crate::motion::Place::Active => "active",
                crate::motion::Place::Removed => "removed",
                crate::motion::Place::Persisted => "persisted",
            };
            vm.new_str(place)
        }
        "persist" => {
            m.persist(id);
            Value::Undefined
        }
        "state" => {
            let s = m.state(id);
            vm.new_str(s)
        }
        "pending" => Value::Bool(m.anims[&id].pending.is_some()),
        "target" => {
            let n = m.effects[&id].target;
            let n = n.map(|t| target_name(core(vm), t));
            let e = n.as_ref().map_or(Value::Null, |t| wrap(vm, t.0));
            let p = vm.new_str(n.map_or(String::new(), |t| t.1));
            return Ok(list(vm, vec![e, p]));
        }
        "setTarget" => {
            let p = text(vm, args, 3)?;
            let t: Option<Target> = as_node(vm, x).and_then(|n| target_of(core(vm), n, &p));
            core(vm).motion.retarget(id, t);
            Value::Undefined
        }
        "composite" => {
            let s = m.effects[&id].composite.keyword();
            vm.new_str(s)
        }
        "setComposite" => {
            let c = text(vm, args, 2)?;
            let m = &mut core(vm).motion;
            if let (Some(e), Some(c)) = (m.effects.get_mut(&id), Composite::parse(&c)) {
                e.composite = c;
                if let Some(t) = e.target.filter(|_| e.owner.is_some()) {
                    m.moved.insert(t.0);
                }
            }
            m.effect_changed(id);
            Value::Undefined
        }
        // Delay, end delay, start and number of iterations, duration,
        // direction, fill, easing; the last two flags stand for `auto`.
        "timing" => {
            let e = &m.effects[&id];
            let (t, auto) = (e.timing.clone(), e.auto);
            let d = DIRECTIONS.iter().find(|d| d.1 == t.direction).map_or("", |d| d.0);
            let f = FILLS.iter().find(|d| d.1 == t.fill).map_or("", |d| d.0);
            let mut out: Vec<Value> = [t.delay, t.end_delay, t.iteration_start, t.iterations, t.duration].map(Value::Num).to_vec();
            for s in [d.to_string(), f.to_string(), t.easing.to_string()] {
                out.push(vm.new_str(s));
            }
            out.extend(auto.map(Value::Bool));
            return Ok(list(vm, out));
        }
        "setTiming" => {
            let v = items(vm, x)?;
            let n = |i: usize| match v.get(i) {
                Some(Value::Num(n)) => *n,
                _ => 0.0,
            };
            let [d, f, e] = [5, 6, 7].map(|i| vm.text(v[i]).to_string());
            let auto = [8, 9].map(|i| vm.truthy(v[i]));
            let t = Timing {
                delay: n(0),
                end_delay: n(1),
                iteration_start: n(2),
                iterations: n(3),
                duration: n(4),
                direction: DIRECTIONS.iter().find(|x| x.0 == d).map_or(Direction::Normal, |x| x.1),
                fill: FILLS.iter().find(|x| x.0 == f).map_or(Fill::None, |x| x.1),
                easing: Easing::parse(&tokenize(&e)).unwrap_or(Easing::linear()),
            };
            let m = &mut core(vm).motion;
            if let Some(e) = m.effects.get_mut(&id) {
                (e.timing, e.auto) = (t, auto);
            }
            m.effect_changed(id);
            Value::Undefined
        }
        // Local time, progress, iteration, active duration, end.
        "moment" => {
            let e = &m.effects[&id];
            let t = e.owner.map_or_else(|| e.timing.clone(), |a| m.timing(a));
            let (active, end) = (t.active(), t.end());
            let (local, at) = match e.owner {
                Some(a) => (m.current(a), m.moment(a)),
                None => (None, t.at(None, 1.0, false)),
            };
            let finite = e.owner.is_some_and(|a| m.is_finite(a));
            let known = at.phase != Phase::Idle && at.progress.is_some();
            let v = vec![
                opt(local),
                opt(at.progress),
                opt(known.then_some(at.iteration)),
                Value::Num(active),
                Value::Num(end),
                if finite { Value::Num(t.duration) } else { Value::Null },
            ];
            return Ok(list(vm, v));
        }
        "easing" => {
            // The easing function as text, or null if it is not valid.
            let s = text(vm, args, 2)?;
            let e = Easing::parse(rustium_css::parser::trim(&tokenize(&s))).map(|e| e.to_string());
            return nullable_string(vm, e);
        }
        "frames" => return frames(vm, id),
        "setFrames" => return set_frames(vm, id, x),
        // The animations of an element or below it, in order.
        "of" | "all" => {
            let n = as_node(vm, arg(args, 3));
            let deep = vm.truthy(x);
            let name = match arg(args, 4) {
                v if v.is_nullish() => String::new(),
                _ => text(vm, args, 4)?,
            };
            let mut only = pseudo(&name);
            let core = core(vm);
            let Some(mut n) = n else { return Ok(list(vm, Vec::new())) };
            if transition_part(&name).is_some() {
                let Some(t) = target_of(core, n, &name) else { return Ok(list(vm, Vec::new())) };
                (n, only) = t;
            }
            let host = |n: NodeId| Some(core.doc.root(n)).filter(|&r| core.doc.is_overlay(r)).and_then(|r| core.doc.shadow(r)).map(|s| s.host);
            let mut l: Vec<Target> = core
                .motion
                .targets()
                .copied()
                .filter(|t| core.doc.element(t.0).is_some())
                .filter(|t| {
                    let from = host(t.0).unwrap_or(t.0);
                    let inside = || std::iter::successors(Some(from), |&p| core.doc.parent(p)).any(|p| p == n);
                    match only {
                        Some(_) if !deep => t.0 == n && t.1 == only,
                        _ if deep => inside(),
                        _ => t.0 == n && t.1.is_none(),
                    }
                })
                .collect();
            let order: HashMap<NodeId, usize> = core.doc.descendants(n).enumerate().map(|(i, n)| (n, i)).collect();
            let part = |p: Option<PseudoElement>| match p {
                None => 0,
                Some(PseudoElement::Marker) => 1,
                Some(PseudoElement::Before) => 2,
                _ => 3,
            };
            // Those of a view transition come right after their element.
            l.sort_by_key(|t| {
                let h = host(t.0);
                (order.get(&h.unwrap_or(t.0)).copied().unwrap_or(0), h.map_or(0, |_| t.0 .0 as usize + 1), part(t.1))
            });
            let m = &core.motion;
            let mut ids: Vec<(u8, usize, usize, u32)> = Vec::new();
            for (i, t) in l.iter().enumerate() {
                for id in m.of(*t) {
                    let r = m.rank(id);
                    // Animations of scripts are in the order of their making.
                    ids.push(if r.0 == 2 { (2, 0, id as usize, id) } else { (r.0, i, r.1, id) });
                }
            }
            ids.sort();
            let ids = ids.into_iter().map(|i| Value::Num(i.3 as f64)).collect();
            return Ok(list(vm, ids));
        }
        // View transitions.
        "moves" => Value::Bool(core(vm).is_crossing()),
        // Whether an element is on the page.
        "moveIn" => Value::Bool(scope.is_some_and(|n| core(vm).in_page(n))),
        "moveOn" => {
            core(vm).with_scope(scope, |core| core.transition.on = true);
            Value::Undefined
        }
        "moveStart" | "moveTypes" => {
            let mut l = Vec::new();
            for v in items(vm, x)? {
                l.push(Rc::from(&*vm.text(v).to_string()));
            }
            let solid = super::frames::is_outermost(vm);
            let core = core(vm);
            match scope {
                Some(n) => core.start_scope(n, l),
                None => core.doc.moving = Some(l),
            }
            core.with_scope(scope, |core| {
                core.transition.solid = solid;
                core.transition.on |= op == "moveStart";
            });
            core.mark(crate::core::Dirty::Layout);
            core.mark(crate::core::Dirty::Style);
            Value::Undefined
        }
        "moveHold" | "moveShow" => {
            let r = core(vm).with_scope(scope, |core| if op == "moveHold" { core.hold_page() } else { core.show_transition() });
            let r = r.unwrap_or(Err("gone"));
            return nullable_string(vm, r.err().map(str::to_string));
        }
        "moveFrame" => {
            let now = m.now;
            super::window::frame(vm, now);
            Value::Undefined
        }
        "moveRelease" => {
            core(vm).with_scope(scope, |core| core.let_page_go());
            Value::Undefined
        }
        // Whether something still moves, or what is wrong.
        "moveStep" => {
            let r = core(vm).with_scope(scope, |core| core.follow_transition().map(|()| core.is_transition_moving()));
            match r.unwrap_or(Err("gone")) {
                Ok(on) => Value::Bool(on),
                Err(e) => vm.new_str(e),
            }
        }
        "moveEnd" => {
            let core = core(vm);
            core.with_scope(scope, |core| core.end_transition());
            match scope {
                Some(n) => core.end_scope(n),
                None => core.doc.moving = None,
            }
            core.mark(crate::core::Dirty::Layout);
            core.mark(crate::core::Dirty::Style);
            Value::Undefined
        }
        // What has happened since the last time.
        "notes" => return notes(vm),
        _ => Value::Undefined,
    })
}

fn notes(vm: &mut Vm) -> Res {
    let l = std::mem::take(&mut core(vm).motion.notes);
    if l.is_empty() {
        return Ok(Value::Null);
    }
    let mut out = Vec::new();
    for n in l {
        let (id, what) = match n {
            Note::Ready(i) => (i, "ready"),
            Note::Waiting(i) => (i, "waiting"),
            Note::Finished { id, at_once } => (id, if at_once { "finish" } else { "finished" }),
            Note::Unfinished(i) => (i, "unfinished"),
            Note::Cancelled { id } => (id, "cancel"),
            Note::Removed(i) => (i, "removed"),
        };
        out.push(Value::Num(id as f64));
        out.push(vm.new_str(what));
    }
    Ok(list(vm, out))
}

/// Offset, computed offset, easing, composite, then names and values.
fn frames(vm: &mut Vm, id: u32) -> Res {
    let f = core(vm).motion.effects[&id].frames.clone();
    let mut out = Vec::new();
    match f {
        Frames::Keys(k) => {
            for k in core(vm).motion.full_frames(id).unwrap_or_else(|| k.to_vec()).iter().filter(|k| !k.is_implied()) {
                // Places on the timeline are text.
                let offset = match &k.edge {
                    Some(e) => vm.new_str(edge_text(e)),
                    None => opt(k.offset),
                };
                let mut l = vec![offset, opt(Some(k.at).filter(|a| a.is_finite())), vm.new_str(k.easing.to_string())];
                l.push(vm.new_str(k.composite.map_or("auto", Composite::keyword)));
                for d in k.declarations.iter() {
                    l.push(vm.new_str(&*d.name));
                    l.push(vm.new_str(cssom::serialize(&d.name, &d.value)));
                }
                let l = list(vm, l);
                vm.keep(l);
                out.push(l);
            }
        }
        Frames::Between { property, from, to } => {
            for (at, s) in [(0.0, from), (1.0, to)] {
                let v = cssom::computed(&s, &property, None, &|| {
                    let r = rustium_paint::Rect::new(0.0, 0.0, 0.0, 0.0);
                    rustium_paint::transform_space(&s, r).text()
                });
                let mut l = vec![Value::Num(at), Value::Num(at)];
                for s in ["linear".to_string(), "auto".into(), property.to_string(), v] {
                    l.push(vm.new_str(s));
                }
                let l = list(vm, l);
                vm.keep(l);
                out.push(l);
            }
        }
    }
    Ok(list(vm, out))
}

fn set_frames(vm: &mut Vm, id: u32, v: Value) -> Res {
    let mut keys = Vec::new();
    for f in items(vm, v)? {
        let l = items(vm, f)?;
        let n = |v: Value| if let Value::Num(n) = v { Some(n) } else { None };
        let easing = Easing::parse(&tokenize(&vm.text(l[2]).to_string())).unwrap_or(Easing::linear());
        let composite = Composite::parse(&vm.text(l[3]).to_string());
        let mut d = Vec::new();
        for p in l[4..].chunks(2) {
            let (name, value) = (vm.text(p[0]).to_string(), vm.text(p[1]).to_string());
            d.extend(declaration(&name, &value));
        }
        let edge = match l[0] {
            Value::Str(_) => Edge::parse(&tokenize(&vm.text(l[0]).to_string())).flatten(),
            _ => None,
        };
        keys.push((Keyframe { offset: n(l[0]), edge, at: 0.0, easing, composite, declarations: d.into() }, n(l[1])));
    }
    // Frames with a place on the timeline do not matter to where others are.
    let own = |k: &&(Keyframe, Option<f64>)| k.0.edge.is_none();
    let mut at = spread(&keys.iter().filter(own).map(|k| k.0.offset.or(k.1)).collect::<Vec<_>>()).into_iter();
    let mut place = |k: &Keyframe| if k.edge.is_some() { f64::INFINITY } else { at.next().unwrap_or(0.0) };
    let keys: Vec<Keyframe> = keys.into_iter().map(|(k, _)| Keyframe { at: place(&k), ..k }).collect();
    let unit = |t: &Token| matches!(t, Token::Dimension(_, u) if u.starts_with("cq"));
    let asks = keys.iter().flat_map(|k| k.declarations.iter()).any(|d| d.value.iter().any(unit));
    let m = &mut core(vm).motion;
    m.containers |= asks;
    if let Some(e) = m.effects.get_mut(&id) {
        e.frames = Frames::Keys(keys.into());
        if let Some(t) = e.target.filter(|_| e.owner.is_some()) {
            m.moved.insert(t.0);
        }
    }
    if let Some(a) = m.effects.get(&id).and_then(|e| e.owner) {
        m.place_frames(a);
    }
    m.effect_changed(id);
    Ok(Value::Undefined)
}

/// The text of the start or end of a range.
fn edge_text(e: &Edge) -> String {
    let name = e.name.map_or("", |n| n.name());
    let offset = e.offset.as_ref().map(|l| cssom::lp(l));
    [Some(name.to_string()).filter(|n| !n.is_empty()), offset].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

/// A new frame: moves animations on, and tells scripts about it.
pub(crate) fn frame(vm: &mut Vm, time: f64) {
    super::frames::fitted(vm).sample();
    core(vm).step_images(time);
    core(vm).step_animations(time);
    core(vm).motion.tick(time);
    core(vm).motion.replace();
    tell(vm);
}
pub(crate) fn tell(vm: &mut Vm) {
    let m = &mut core(vm).motion;
    if !std::mem::take(&mut m.owed) && m.notes.is_empty() && m.events.is_empty() {
        return;
    }
    let mark = vm.mark();
    let events: Vec<MotionEvent> = std::mem::take(&mut core(vm).motion.events);
    let mut out = Vec::new();
    for e in events {
        let (n, p) = target_name(core(vm), e.target);
        let n = wrap(vm, n);
        vm.keep(n);
        let [kind, name, p] = [e.kind, &e.name, &p].map(|s| vm.new_str(s));
        [kind, name, p].into_iter().for_each(|v| vm.keep(v));
        out.extend([n, Value::Bool(e.transition), kind, name, Value::Num(e.elapsed), p, Value::Num(e.id as f64)]);
    }
    let l = list(vm, out);
    vm.keep(l);
    enter(vm);
    for (f, args) in [("animationsMoved", &[l][..]), ("animationEvents", &[])] {
        if let Err(e) = hosted(vm, f, args) {
            event::report(vm, e);
        }
        checkpoint(vm);
    }
    vm.release(mark);
}

/// When the animations of a page need another frame.
pub(crate) fn wake(core: &Core) -> Option<f64> {
    let scrolled = core.has_scrolled().then_some(core.motion.now + FRAME);
    let next = core.motion.wake().map(|t| t.max(core.motion.now + FRAME));
    next.into_iter().chain(scrolled).chain(core.animations_wake()).chain(core.images_wake()).reduce(f64::min)
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[M::Fn("anim", 1, anim)];
    define(vm, o, "", NATIVES, None);
}
