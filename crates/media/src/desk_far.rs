//! The things of the computer for a process that may not get at them: the one
//! that started it does (see `rustium_gate`).

use super::*;
use rustium_gate::{gate, names, pack, packs, unpack, Gate, Pack};
use std::collections::HashMap;

packs! {
    Battery { charging, level, left }
    Pad { buttons, axes }
    Voice { id, name, lang }
    Speech { text, voice, rate, pitch, volume }
    Screen { name, all, free, scale, first }
    Choice { what, kinds, all, name, start }
}
names! {
    Pick { File, Files, Folder, Save }
    Noted { Shown, Clicked, Closed }
}
impl Pack for Said {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            Said::Start => (0u8, 0, 0),
            Said::Word(a, b) => (1, *a, *b),
            Said::End => (2, 0, 0),
            Said::Failed => (3, 0, 0),
        }
        .put(out);
    }
    fn get(from: &mut &[u8]) -> Option<Said> {
        Some(match Pack::get(from)? {
            (0u8, _, _) => Said::Start,
            (1, a, b) => Said::Word(a, b),
            (2, ..) => Said::End,
            _ => Said::Failed,
        })
    }
}

/// Asks the other process, if there is one, and else does it here.
pub(crate) fn or_ask<R: Pack>(topic: &str, about: &impl Pack, none: R, here: impl FnOnce() -> R) -> R {
    match gate() {
        Some(g) => g.ask(topic, about).unwrap_or(none),
        None => here(),
    }
}
/// The same for what takes long, while which somebody may pause or stop it.
/// `None` if there is nobody to ask.
fn long<R: Pack + Send, N: Pack + Send + 'static>(topic: &str, about: impl Pack + Send + Sync, pause: &AtomicBool, stop: &AtomicBool, say: &dyn Fn(N)) -> Option<Option<R>> {
    let g = gate()?;
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = Mutex::new(tx);
    let ear = g.hear(move |n: N| tx.lock().is_ok_and(|t| t.send(n).is_ok()));
    let done = std::thread::scope(|s| {
        let work = s.spawn(|| g.ask::<R>(topic, &(ear, about)));
        let mut was = (false, false);
        loop {
            let over = work.is_finished();
            while let Ok(n) = rx.recv_timeout(std::time::Duration::from_millis(if over { 0 } else { 15 })) {
                say(n);
            }
            if over {
                return work.join().ok().flatten();
            }
            let now = (pause.load(Ordering::Relaxed), stop.load(Ordering::Relaxed));
            if std::mem::replace(&mut was, now) != now {
                g.tell("desk flags", &(ear, now.0, now.1));
            }
        }
    });
    g.forget(ear);
    Some(done)
}
const NEVER: AtomicBool = AtomicBool::new(false);
pub(super) fn speak(what: &Speech, talk: &Talk, say: &dyn Fn(Said)) {
    if long::<(), Said>("desk speak", what.clone(), &talk.pause, &talk.stop, say).is_none() {
        system::speak(what, talk, say);
    }
}
pub(super) fn note(title: &str, body: &str, gone: &AtomicBool, say: &dyn Fn(Noted)) {
    if long::<(), Noted>("desk note", (title.to_string(), body.to_string()), &NEVER, gone, say).is_none() {
        system::note(title, body, gone, say);
    }
}
pub(super) fn pixel(stop: &AtomicBool) -> Option<[u8; 3]> {
    match long::<Option<[u8; 3]>, ()>("desk pixel", (), &NEVER, stop, &|_| {}) {
        Some(r) => r.flatten(),
        None => system::pixel(stop),
    }
}

/// The side that may do all that.
#[derive(Default)]
pub struct Server {
    busy: Mutex<HashMap<u32, Arc<Talk>>>,
    devices: crate::devices::Server,
}
impl Server {
    fn during<R>(&self, ear: u32, f: impl FnOnce(&Talk) -> R) -> R {
        let t = Arc::new(Talk::default());
        let lock = || self.busy.lock().unwrap_or_else(|e| e.into_inner());
        lock().insert(ear, t.clone());
        let r = f(&t);
        lock().remove(&ear);
        r
    }
    /// Does what a message says whose topic begins with `desk `.
    pub fn handle(&self, g: &Arc<Gate>, topic: &str, body: &[u8]) -> Option<Vec<u8>> {
        // Nothing of the real computer is touched where nobody looks.
        if is_silent() {
            return None;
        }
        Some(match topic {
            "desk flags" => {
                let (ear, pause, stop) = unpack(body)?;
                let b = self.busy.lock().ok()?;
                let t = b.get(&ear)?;
                t.pause.store(pause, Ordering::Relaxed);
                t.stop.store(stop, Ordering::Relaxed);
                return None;
            }
            "desk speak" => {
                let (ear, what): (u32, Speech) = unpack(body)?;
                pack(&self.during(ear, |t| system::speak(&what, t, &|n| g.news(ear, &n))))
            }
            "desk note" => {
                let (ear, (title, body)): (u32, (String, String)) = unpack(body)?;
                pack(&self.during(ear, |t| system::note(&title, &body, &t.stop, &|n| g.news(ear, &n))))
            }
            "desk pixel" => {
                let (ear, ()) = unpack(body)?;
                pack(&self.during(ear, |t| system::pixel(&t.stop)))
            }
            "desk pads" => pack(&system::pads()),
            "desk rumble" => {
                let (pad, strong, weak) = unpack(body)?;
                pack(&system::rumble(pad, strong, weak))
            }
            "desk idle" => pack(&system::idle()),
            "desk voices" => pack(&system::voices()),
            "desk locate" => pack(&system::locate(unpack(body)?)),
            "desk clip" => pack(&system::clip()),
            "desk set clip" => pack(&system::set_clip(&unpack(body)?).is_some()),
            "desk screens" => pack(&system::screens()),
            "desk pick" => {
                let l = system::pick(&unpack(body)?).unwrap_or_default();
                l.iter().for_each(|p| rustium_gate::disk::allow(p));
                pack(&l)
            }
            "desk colour" => pack(&system::colour(unpack(body)?)),
            _ => return self.devices.handle(g, topic, body),
        })
    }
}
