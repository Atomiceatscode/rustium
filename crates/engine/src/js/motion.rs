//! What the scripts of the Web Animations API are built on.

use super::*;
use crate::motion::{declaration, spread, Kind, MotionEvent, Note, Target, FRAME};
use rustium_css::animate::{Composite, Direction, Easing, Fill, Frames, Keyframe, Phase, Timing};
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
        Some(PseudoElement::Before) => "::before",
        Some(PseudoElement::After) => "::after",
        Some(PseudoElement::Marker) => "::marker",
        Some(PseudoElement::Backdrop) => "::backdrop",
        Some(PseudoElement::Checkmark) => "::checkmark",
        Some(PseudoElement::PickerIcon) => "::picker-icon",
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
        _ => None,
    }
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
    let id = if arg(args, 1).is_nullish() { 0 } else { vm.to_uint32(arg(args, 1))? };
    let x = arg(args, 2);
    let time = if x.is_nullish() || !matches!(x, Value::Num(_)) { None } else { Some(vm.to_number(x)?) };
    // Styles may have changed the animations.
    if matches!(op.as_str(), "of" | "all" | "state" | "current" | "pending" | "start" | "timing" | "frames" | "moment" | "play" | "pause") {
        core(vm).settle_styles();
    }
    let m = &mut core(vm).motion;
    Ok(match op.as_str() {
        "now" => Value::Num(m.now),
        "animation" => {
            let id = m.add(Kind::Script, None, None);
            m.anims.get_mut(&id).unwrap().wrapped = true;
            Value::Num(id as f64)
        }
        "effect" => {
            let id = m.add_effect(None);
            Value::Num(id as f64)
        }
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
            let on = vm.truthy(x);
            core(vm).motion.set_timeline(id, on);
            Value::Undefined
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
        "state" => {
            let s = m.state(id);
            vm.new_str(s)
        }
        "pending" => Value::Bool(m.anims[&id].pending.is_some()),
        "target" => {
            let n = m.effects[&id].target;
            let e = n.map_or(Value::Null, |t| wrap(vm, t.0));
            let p = vm.new_str(pseudo_name(n.and_then(|t| t.1)));
            return Ok(list(vm, vec![e, p]));
        }
        "setTarget" => {
            let p = text(vm, args, 3)?;
            let t: Option<Target> = as_node(vm, x).map(|n| (n, pseudo(&p)));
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
            let (active, end) = (e.timing.active(), e.timing.end());
            let (local, at) = match e.owner {
                Some(a) => (m.current(a), m.moment(a)),
                None => (None, e.timing.at(None, 1.0)),
            };
            let known = at.phase != Phase::Idle && at.progress.is_some();
            let v = vec![
                opt(local),
                opt(at.progress),
                opt(known.then_some(at.iteration)),
                Value::Num(active),
                Value::Num(end),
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
            let only = pseudo(&match arg(args, 4) {
                v if v.is_nullish() => String::new(),
                _ => text(vm, args, 4)?,
            });
            let core = core(vm);
            let Some(n) = n else { return Ok(list(vm, Vec::new())) };
            let mut l: Vec<Target> = core
                .motion
                .targets()
                .copied()
                .filter(|t| core.doc.element(t.0).is_some())
                .filter(|t| {
                    let inside = || std::iter::successors(Some(t.0), |&p| core.doc.parent(p)).any(|p| p == n);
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
            l.sort_by_key(|t| (order.get(&t.0).copied().unwrap_or(0), part(t.1)));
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
                let mut l = vec![opt(k.offset), Value::Num(k.at), vm.new_str(k.easing.to_string())];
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
        keys.push((Keyframe { offset: n(l[0]), at: 0.0, easing, composite, declarations: d.into() }, n(l[1])));
    }
    let at = spread(&keys.iter().map(|k| k.0.offset.or(k.1)).collect::<Vec<_>>());
    let keys: Vec<Keyframe> = keys.into_iter().zip(at).map(|(k, at)| Keyframe { at, ..k.0 }).collect();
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
    m.effect_changed(id);
    Ok(Value::Undefined)
}

/// A new frame: moves animations on, and tells scripts about it.
pub(crate) fn frame(vm: &mut Vm, time: f64) {
    core(vm).motion.tick(time);
    tell(vm);
}
pub(crate) fn tell(vm: &mut Vm) {
    let m = &mut core(vm).motion;
    if m.notes.is_empty() && m.events.is_empty() {
        return;
    }
    let mark = vm.mark();
    let events: Vec<MotionEvent> = std::mem::take(&mut core(vm).motion.events);
    let mut out = Vec::new();
    for e in events {
        let n = wrap(vm, e.target.0);
        vm.keep(n);
        let [kind, name, p] = [e.kind, &e.name, pseudo_name(e.target.1)].map(|s| vm.new_str(s));
        [kind, name, p].into_iter().for_each(|v| vm.keep(v));
        out.extend([n, Value::Bool(e.transition), kind, name, Value::Num(e.elapsed), p]);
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
    core.motion.wake().map(|t| t.max(core.motion.now + FRAME))
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[M::Fn("anim", 1, anim)];
    define(vm, o, "", NATIVES, None);
}
