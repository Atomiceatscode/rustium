//! Cameras, microphones and the screen, which another process looks after if
//! this one may not have them (see `rustium_gate`).

use crate::desk::or_ask;
use crate::system;
use rustium_gate::{gate, pack, unpack, Gate};
use rustium_paint::Bitmap;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

/// A picture as it is sent: its size, and four bytes a pixel.
type Sent = (u32, u32, Vec<u8>);
fn send(b: Bitmap) -> Sent {
    (b.width, b.height, b.pixels.into_flattened())
}
fn got((width, height, b): Sent) -> Option<Bitmap> {
    let pixels = b.as_chunks::<4>().0.to_vec();
    (pixels.len() == width as usize * height as usize).then(|| Bitmap { width, height, size: (width as f32, height as f32), pixels, vector: None, turned: 0, exact: None, wide: None })
}

/// The microphones or cameras: what identifies them, and what they are called.
pub fn devices(video: bool) -> Vec<(String, String)> {
    or_ask("desk devices", &video, Vec::new(), || system::devices(video))
}
/// Asks the user a question, and waits for the answer.
pub fn ask(question: &str) -> bool {
    or_ask("desk ask", &question.to_string(), false, || system::ask(question))
}
/// What is on the main screen, with the pointer, made to fit a size.
pub fn screen(size: (u32, u32)) -> Option<Bitmap> {
    match gate() {
        Some(g) => got(g.ask::<Option<Sent>>("desk screen", &size)??),
        None => system::screen(size),
    }
}

/// A device that the other process has. It reads once for each time that it is
/// asked to.
pub struct Far<T> {
    gate: Arc<Gate>,
    ear: u32,
    news: Receiver<Option<T>>,
}
impl<T: rustium_gate::Pack + Send + 'static> Far<T> {
    fn open(g: &Arc<Gate>, topic: &str, about: &impl rustium_gate::Pack) -> Option<Far<T>> {
        let (tx, news) = channel();
        let tx = Mutex::new(tx);
        let ear = g.hear(move |n: Option<T>| tx.lock().is_ok_and(|t| t.send(n).is_ok()));
        let f = Far { gate: g.clone(), ear, news };
        // It is closed again on the way out.
        let body = pack(about);
        g.ask::<bool>(topic, &(ear, body)).filter(|ok| *ok).map(|_| f)
    }
    fn read(&mut self) -> Option<T> {
        self.gate.tell("desk read", &(self.ear, true));
        self.news.recv().ok()?
    }
}
impl<T> Drop for Far<T> {
    fn drop(&mut self) {
        self.gate.forget(self.ear);
        self.gate.tell("desk read", &(self.ear, false));
    }
}

/// Picks up sound, as two channels at 48000 samples a second.
pub enum Microphone {
    Own(system::Microphone),
    Far(Far<Vec<f32>>),
}
impl Microphone {
    /// Has to be used on the thread that opened it.
    pub fn open(id: &str) -> Option<Microphone> {
        match gate() {
            Some(g) => Far::open(g, "desk microphone", &id.to_string()).map(Microphone::Far),
            None => system::Microphone::open(id).map(Microphone::Own),
        }
    }
    /// What has come since the last time. Nothing at all once it is gone.
    pub fn read(&mut self) -> Option<Vec<f32>> {
        match self {
            Microphone::Own(m) => m.read(),
            Microphone::Far(f) => f.read(),
        }
    }
}
/// Takes pictures.
pub enum Camera {
    Own(system::Camera),
    Far(Far<Option<Sent>>),
}
impl Camera {
    /// Opens a camera, or the first one, with about this size and rate. Has
    /// to be used on the thread that opened it.
    pub fn open(id: &str, size: (u32, u32), rate: f64) -> Option<Camera> {
        match gate() {
            Some(g) => Far::open(g, "desk camera", &(id.to_string(), size, rate)).map(Camera::Far),
            None => system::Camera::open(id, size, rate).map(Camera::Own),
        }
    }
    /// Waits for the next picture. Nothing at all once the camera is gone.
    pub fn read(&mut self) -> Option<Option<Bitmap>> {
        match self {
            Camera::Own(c) => c.read(),
            Camera::Far(f) => f.read().map(|p| p.and_then(got)),
        }
    }
}

/// The side that has the devices.
#[derive(Default)]
pub(crate) struct Server {
    open: Mutex<HashMap<u32, Sender<bool>>>,
    /// The user has said yes to something. Before that there is nothing to
    /// see, whatever the other process says.
    agreed: AtomicBool,
}
impl Server {
    /// Has a thread read from a device whenever it is asked to.
    fn begin<D, T: rustium_gate::Pack>(&self, g: &Arc<Gate>, ear: u32, open: impl FnOnce() -> Option<D> + Send + 'static, read: impl Fn(&mut D) -> Option<T> + Send + 'static) -> bool {
        if !self.agreed.load(Ordering::Relaxed) {
            return false;
        }
        let (tx, rx) = channel();
        let (said, says) = channel();
        self.open.lock().unwrap_or_else(|e| e.into_inner()).insert(ear, tx);
        let g = g.clone();
        std::thread::spawn(move || {
            let _system = system::enter();
            let mut d = open();
            let _ = said.send(d.is_some());
            while let (Some(d), Ok(true)) = (&mut d, rx.recv()) {
                g.news(ear, &read(d));
            }
        });
        says.recv().unwrap_or(false)
    }
    pub fn handle(&self, g: &Arc<Gate>, topic: &str, body: &[u8]) -> Option<Vec<u8>> {
        let agreed = self.agreed.load(Ordering::Relaxed);
        Some(match topic {
            "desk devices" => pack(&system::devices(unpack(body)?)),
            "desk ask" => {
                let yes = system::ask(&unpack::<String>(body)?);
                self.agreed.fetch_or(yes, Ordering::Relaxed);
                pack(&yes)
            }
            "desk screen" => pack(&system::screen(unpack(body)?).filter(|_| agreed).map(send)),
            "desk microphone" => {
                let (ear, about): (u32, Vec<u8>) = unpack(body)?;
                let id: String = unpack(&about)?;
                pack(&self.begin(g, ear, move || system::Microphone::open(&id), |m| m.read()))
            }
            "desk camera" => {
                let (ear, about): (u32, Vec<u8>) = unpack(body)?;
                let (id, size, rate): (String, (u32, u32), f64) = unpack(&about)?;
                pack(&self.begin(g, ear, move || system::Camera::open(&id, size, rate), |c| c.read().map(|b| b.map(send))))
            }
            "desk read" => {
                let (ear, more) = unpack(body)?;
                let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
                if more {
                    let _ = open.get(&ear)?.send(true);
                } else {
                    open.remove(&ear);
                }
                return None;
            }
            _ => return None,
        })
    }
}
