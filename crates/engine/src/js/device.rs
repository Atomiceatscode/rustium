//! What `boot/device.js` and `boot/notify.js` need of the computer. Whatever
//! takes long is done by other threads, which send news (see `capture`).

use super::window::strings;
use super::*;
use crate::features::{self, Features};
use rustium_media::desk::{self, Note, Noted, Place, Said, Speech, Talk};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// What a document has under way.
#[derive(Default)]
pub struct Device {
    talks: HashMap<u32, Arc<Talk>>,
    notes: HashMap<u32, Arc<Note>>,
    places: HashMap<u32, Arc<Mutex<Option<Result<Place, bool>>>>>,
    pixels: HashMap<u32, Arc<Pixel>>,
    awake: u32,
}
/// Whether to stop looking for a pixel, and the colour of the one found.
type Pixel = (AtomicBool, Mutex<Option<[u8; 3]>>);
impl Drop for Device {
    fn drop(&mut self) {
        // What a page says is over with it; its notes stay.
        self.talks.values().for_each(|t| t.stop.store(true, Ordering::Relaxed));
        self.pixels.values().for_each(|p| p.0.store(true, Ordering::Relaxed));
        (0..self.awake).for_each(|_| desk::keep_awake(false));
    }
}
fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
fn thread(name: &str, work: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name(name.into()).spawn(work);
}
fn list(vm: &mut Vm, l: impl IntoIterator<Item = Value>) -> Res {
    let l = l.into_iter().collect();
    Ok(Value::Obj(vm.new_array(l)))
}
fn maybe(v: Option<f64>) -> Value {
    v.map_or(Value::Null, Value::Num)
}

/// What this document or a frame in it may use, and the origin of that.
fn policy(vm: &mut Vm, frame: Option<NodeId>) -> (Features, String) {
    let c = core(vm);
    let Some(n) = frame else { return (c.rules.features.clone(), c.origin.clone()) };
    let attr = |a: &str| c.doc.attr(n, a);
    let url = attr("src").filter(|_| attr("srcdoc").is_none()).and_then(|s| c.base.join(s.trim()).ok());
    let apart = attr("sandbox").is_some_and(|s| !s.to_ascii_lowercase().split_ascii_whitespace().any(|w| w == "allow-same-origin"));
    let inner = match url {
        _ if apart => "null".into(),
        Some(u) if matches!(u.scheme.as_str(), "http" | "https" | "data") => u.origin(),
        _ => c.origin.clone(),
    };
    let f = features::Frame::new(attr("allow"), attr("allowfullscreen").is_some(), None);
    (c.rules.features.within(&c.origin, &inner, &f), inner)
}

/// How the policies see something: whether it is allowed, and otherwise or if
/// that is only watched, how and to whom it is reported.
fn judged(vm: &mut Vm, what: &str) -> (bool, Option<(&'static str, String)>) {
    let c = core(vm);
    let of = |f: &Features| f.allows(what, &c.origin, &c.origin);
    let ok = of(&c.rules.features);
    let told = if !ok {
        Some(("enforce", c.rules.features.told(what).to_string()))
    } else if !of(&c.rules.features_watch) {
        Some(("report", c.rules.features_watch.told(what).to_string()))
    } else {
        None
    };
    (ok, told)
}
/// Reports that something was against a policy.
fn tell(vm: &mut Vm, potential: bool, what: &str, how: &str, group: &str, at: &[Value]) {
    let mark = vm.mark();
    let at = Value::Obj(vm.new_array(at.to_vec()));
    vm.keep(at);
    let args = [what, how, group, if potential { "Permissions policy violation: a frame is given what its page may not use." } else { "Permissions policy violation: this is not allowed in this document." }].map(|s| {
        let s = vm.new_str(s);
        vm.keep(s);
        s
    });
    if let Err(e) = super::hosted(vm, "unruly", &[Value::Bool(potential), args[0], args[1], args[2], at, args[3]]) {
        super::report(vm, e);
    }
    vm.release(mark);
}
/// Whether the document may use something that it is about to use.
pub(super) fn may(vm: &mut Vm, what: &str) -> bool {
    let (ok, told) = judged(vm, what);
    if let Some((how, group)) = told {
        let at = match vm.position() {
            Some((url, line, column)) => {
                let url = vm.new_str(url.as_str());
                vm.keep(url);
                vec![url, Value::Num(line as f64), Value::Num(column as f64)]
            }
            None => Vec::new(),
        };
        tell(vm, false, what, how, &group, &at);
    }
    ok
}
/// Reports what a frame wants in vain.
pub(super) fn hoped(vm: &mut Vm, n: NodeId) {
    let c = core(vm);
    let Some(allow) = c.doc.attr(n, "allow").map(str::to_string) else { return };
    let src = c.doc.attr(n, "src").unwrap_or("").to_string();
    for what in features::Frame::new(Some(&allow), false, None).wishes().collect::<Vec<_>>() {
        if let (_, Some((how, group))) = judged(vm, what) {
            let at = [&allow, &src].map(|s| {
                let s = vm.new_str(s.as_str());
                vm.keep(s);
                s
            });
            tell(vm, true, what, how, &group, &at);
        }
    }
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        // Whether the document may use something.
        M::Fn("allows", 1, |vm, _, args| {
            let what = text(vm, args, 0)?;
            let c = core(vm);
            Ok(Value::Bool(c.rules.features.allows(&what, &c.origin, &c.origin)))
        }),
        // The same for what is used now, which is reported if it is not allowed.
        M::Fn("may", 1, |vm, _, args| {
            let what = text(vm, args, 0)?;
            Ok(Value::Bool(may(vm, &what)))
        }),
        // What there are rules for: all (0) or what may be used (1), in this
        // document or a frame.
        M::Fn("features", 2, |vm, _, args| {
            let (some, frame) = (vm.truthy(arg(args, 0)), as_node(vm, arg(args, 1)));
            let (f, own) = policy(vm, frame);
            let l = features::all().map(|a| a.0).filter(|w| !some || f.allows(w, &own, &own)).map(str::to_string);
            let l = l.collect();
            Ok(strings(vm, l))
        }),
        // Whether an origin may use something, or without one all that may.
        M::Fn("featureOrigins", 3, |vm, _, args| {
            let (what, frame) = (text(vm, args, 0)?, as_node(vm, arg(args, 1)));
            let (f, own) = policy(vm, frame);
            if arg(args, 2).is_undefined() {
                let l = f.list(&what, &own);
                return Ok(strings(vm, l));
            }
            let o = text(vm, args, 2)?;
            Ok(Value::Bool(f.allows(&what, if o.is_empty() { &own } else { &o }, &own)))
        }),
        // Whether it is charging, how full it is, and seconds left; or null.
        M::Fn("battery", 0, |vm, _, _| match desk::battery() {
            Some(b) => list(vm, [Value::Bool(b.charging), Value::Num(b.level), maybe(b.left)]),
            None => Ok(Value::Null),
        }),
        // For each of four gamepads, null or its 17 buttons and 4 axes.
        M::Fn("pads", 0, |vm, _, _| {
            let mut out = Vec::new();
            for p in desk::pads() {
                let v = match p {
                    Some(p) => list(vm, p.buttons.iter().chain(&p.axes).map(|&v| Value::Num(v as f64)))?,
                    None => Value::Null,
                };
                vm.keep(v);
                out.push(v);
            }
            list(vm, out)
        }),
        M::Fn("rumble", 3, |vm, _, args| {
            let (pad, a, b) = (vm.to_uint32(arg(args, 0))?, number(vm, args, 1)?, number(vm, args, 2)?);
            desk::rumble(pad, a as f32, b as f32);
            Ok(Value::Undefined)
        }),
        M::Fn("keepAwake", 1, |vm, _, args| {
            let (on, d) = (vm.truthy(arg(args, 0)), &mut core(vm).device);
            if on || d.awake > 0 {
                d.awake = if on { d.awake + 1 } else { d.awake - 1 };
                desk::keep_awake(on);
            }
            Ok(Value::Undefined)
        }),
        // Milliseconds since the last input, and whether the screen is locked.
        M::Fn("idleFor", 0, |vm, _, _| {
            let (ms, lock) = desk::idle();
            list(vm, [Value::Num(ms), Value::Bool(lock)])
        }),
        M::Fn("keyAt", 1, |vm, _, args| {
            let scan = vm.to_uint32(arg(args, 0))?;
            match desk::key_at(scan) {
                Some(c) => string(vm, c.to_string()),
                None => Ok(Value::Null),
            }
        }),
        // The names and languages of all voices, one after the other.
        M::Fn("voices", 0, |vm, _, _| {
            static ALL: std::sync::OnceLock<Vec<desk::Voice>> = std::sync::OnceLock::new();
            // Threads of pages may be set up in another way than voices need.
            let l = ALL.get_or_init(|| std::thread::spawn(desk::voices).join().unwrap_or_default());
            let mut out = Vec::new();
            for s in l.iter().flat_map(|v| [&v.name, &v.lang]) {
                let s = vm.new_str(s.as_str());
                vm.keep(s);
                out.push(s);
            }
            list(vm, out)
        }),
        // Has something said: number, text, voice, rate, pitch, volume.
        M::Fn("speak", 6, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let what = Speech {
                text: text(vm, args, 1)?,
                voice: text(vm, args, 2)?,
                rate: number(vm, args, 3)? as i32,
                pitch: number(vm, args, 4)? as i32,
                volume: number(vm, args, 5)? as u16,
            };
            let core = core(vm);
            let (talk, tell) = (Arc::new(Talk::default()), capture::teller(core, id));
            core.device.talks.insert(id, talk.clone());
            thread("speech", move || desk::speak(&what, &talk, &tell));
            Ok(Value::Undefined)
        }),
        // What has become of it since: kinds, places and lengths.
        M::Fn("spoken", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let talks = &mut core(vm).device.talks;
            let l = talks.get(&id).map(|t| std::mem::take(&mut *locked(&t.news))).unwrap_or_default();
            if l.iter().any(|s| matches!(s, Said::End | Said::Failed)) {
                talks.remove(&id);
            }
            let l = l.into_iter().flat_map(|s| match s {
                Said::Start => [0, 0, 0],
                Said::Word(at, n) => [1, at, n],
                Said::End => [2, 0, 0],
                Said::Failed => [3, 0, 0],
            });
            list(vm, l.map(|n| Value::Num(n as f64)))
        }),
        // Stops it (0), has it wait (1) or go on (2).
        M::Fn("speechTell", 2, |vm, _, args| {
            let (id, what) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))?);
            let talks = &mut core(vm).device.talks;
            if let Some(t) = talks.get(&id) {
                if what == 0 {
                    t.stop.store(true, Ordering::Relaxed);
                    talks.remove(&id);
                } else {
                    t.pause.store(what == 1, Ordering::Relaxed);
                }
            }
            Ok(Value::Undefined)
        }),
        M::Fn("locate", 2, |vm, _, args| {
            let (id, exact) = (vm.to_uint32(arg(args, 0))?, vm.truthy(arg(args, 1)));
            let core = core(vm);
            let (place, tell) = (Arc::new(Mutex::new(None)), capture::teller(core, id));
            core.device.places.insert(id, place.clone());
            thread("place", move || {
                let r = desk::locate(exact);
                *locked(&place) = Some(r);
                tell();
            });
            Ok(Value::Undefined)
        }),
        // Seven numbers or nulls; or true if the system does not allow it.
        M::Fn("located", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let r = core(vm).device.places.remove(&id).and_then(|p| locked(&p).take());
            match r {
                Some(Ok(p)) => list(vm, p.map(maybe)),
                r => Ok(Value::Bool(r == Some(Err(true)))),
            }
        }),
        M::Fn("notify", 3, |vm, _, args| {
            let (id, title, body) = (vm.to_uint32(arg(args, 0))?, text(vm, args, 1)?, text(vm, args, 2)?);
            let core = core(vm);
            let (note, tell) = (Arc::new(Note::default()), capture::teller(core, id));
            core.device.notes.insert(id, note.clone());
            thread("note", move || desk::note(&title, &body, &note, &tell));
            Ok(Value::Undefined)
        }),
        // What has become of a note since: shown 0, clicked 1, closed 2.
        M::Fn("notified", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let notes = &mut core(vm).device.notes;
            let l = notes.get(&id).map(|n| std::mem::take(&mut *locked(&n.news))).unwrap_or_default();
            if l.contains(&Noted::Closed) {
                notes.remove(&id);
            }
            list(vm, l.into_iter().map(|n| Value::Num(n as u32 as f64)))
        }),
        M::Fn("unnotify", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            if let Some(n) = core(vm).device.notes.get(&id) {
                n.gone.store(true, Ordering::Relaxed);
            }
            Ok(Value::Undefined)
        }),
        // What the clipboard has: types and buffers, one after the other.
        M::Fn("clip", 0, |vm, _, _| {
            let mut out = Vec::new();
            for (mime, bytes) in desk::clip() {
                let s = vm.new_str(mime);
                vm.keep(s);
                let b = Value::Obj(vm.new_buffer(bytes));
                vm.keep(b);
                out.extend([s, b]);
            }
            list(vm, out)
        }),
        // The focused text field: whether there is one, what is selected in
        // it, and changes to it.
        M::Fn("fieldHere", 0, |vm, _, _| {
            let core = core(vm);
            Ok(Value::Bool(core.focused.is_some_and(|n| crate::forms::is_text_field(&core.doc, n))))
        }),
        M::Fn("fieldText", 0, |vm, _, _| {
            let t = core(vm).selected_field_text().unwrap_or_default();
            string(vm, t.as_str())
        }),
        M::Fn("fieldCan", 1, |vm, _, args| {
            let what = text(vm, args, 0)?;
            let core = core(vm);
            Ok(Value::Bool(core.focused.is_some_and(|n| crate::interact::field_can(core, n, &what))))
        }),
        M::Fn("fieldEdit", 2, |vm, _, args| {
            let (what, s) = (text(vm, args, 0)?, text(vm, args, 1)?);
            Ok(Value::Bool(crate::interact::field_edit(vm, &what, &s)))
        }),
        // An EditContext hears of what is typed into an element, or not any more.
        M::Fn("setEdited", 2, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let on = vm.truthy(arg(args, 1));
            if let Some(e) = core(vm).doc.element_mut(n) {
                e.state.edited = on;
            }
            core(vm).mark(crate::core::Dirty::Layout);
            Ok(Value::Undefined)
        }),
        // Whether the whole document can be edited, which it may be told to be.
        M::Fn("design", 0, |vm, _, args| {
            if let Some(&v) = args.first() {
                let on = vm.truthy(v);
                let core = core(vm);
                core.design = on;
                core.mark(crate::core::Dirty::Style);
            }
            Ok(Value::Bool(core(vm).design))
        }),
        // What tests have us believe of something, or null; and telling them.
        M::Fn("pretended", 1, |vm, _, args| {
            let name = text(vm, args, 0)?;
            match desk::pretended(&name) {
                Some(s) => string(vm, s.as_str()),
                None => Ok(Value::Null),
            }
        }),
        M::Fn("pretend", 2, |vm, _, args| {
            let (name, what) = (text(vm, args, 0)?, text(vm, args, 1)?);
            desk::pretend(&name, Some(what));
            Ok(Value::Undefined)
        }),
        M::Fn("load", 0, |_, _, _| Ok(Value::Num(desk::load()))),
        // Of each screen its name, whether it is the first, how many pixels
        // make up one of ours, and eight numbers.
        M::Fn("screens", 0, |vm, _, _| {
            let mut out = Vec::new();
            for s in desk::screens() {
                let name = vm.new_str(s.name);
                vm.keep(name);
                out.extend([name, Value::Bool(s.first), Value::Num(s.scale)]);
                out.extend(s.all.iter().chain(&s.free).map(|&n| Value::Num(n as f64)));
            }
            list(vm, out)
        }),
        // Has a pixel picked; news of that come to `captureSinks`.
        M::Fn("pickPixel", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let core = core(vm);
            let (found, tell) = (Arc::new((AtomicBool::new(false), Mutex::new(None))), capture::teller(core, id));
            core.device.pixels.insert(id, found.clone());
            thread("pixel", move || {
                let c = desk::pixel(&found.0);
                *locked(&found.1) = c;
                tell();
            });
            Ok(Value::Undefined)
        }),
        // Stops that, and tells what it has found.
        M::Fn("pickedPixel", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let found = core(vm).device.pixels.remove(&id).and_then(|p| {
                p.0.store(true, Ordering::Relaxed);
                *locked(&p.1)
            });
            match found {
                Some([r, g, b]) => string(vm, format!("#{r:02x}{g:02x}{b:02x}")),
                None => Ok(Value::Null),
            }
        }),
        // The installed fonts, with four names each.
        M::Fn("localFonts", 0, |vm, _, _| {
            let l = core(vm).env.fonts.borrow().local_fonts().concat();
            Ok(strings(vm, l))
        }),
        M::Fn("localFont", 1, |vm, _, args| {
            let name = text(vm, args, 0)?;
            let file = core(vm).env.fonts.borrow().local_file(&name);
            Ok(Value::Obj(vm.new_buffer(file.unwrap_or_default())))
        }),
        M::Fn("setClip", 1, |vm, _, args| {
            let l = vm.iter_collect(arg(args, 0))?;
            let mut out = Vec::new();
            for p in l.chunks_exact(2) {
                out.push((text(vm, p, 0)?, vm.view_bytes(p[1]).unwrap_or_default()));
            }
            Ok(Value::Bool(desk::set_clip(out)))
        }),
    ];
    define(vm, o, "natives", NATIVES, None);
}
