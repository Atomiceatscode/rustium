//! The window: what the user does in it goes to the process that runs the
//! pages, and what that has drawn comes back. The rest is up to `ui`.

use crate::Options;
use rustium_engine::Modifiers;
use rustium_gate::{names, pack, packs, unpack, Gate, Pack};
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, Fullscreen, Theme, Window, WindowId};

/// What the window is like.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    /// In pixels.
    pub size: (u32, u32),
    pub scale: f32,
    pub dark: bool,
    pub monitor: Option<(u32, u32)>,
    pub minimized: bool,
}
/// A key by the names that the web has for it.
#[derive(Clone, Debug)]
pub struct Pressed {
    pub key: String,
    pub code: String,
    pub text: Option<String>,
    pub repeat: bool,
    /// The key has a name, and is not what it writes.
    pub named: bool,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}
/// What happens in the window.
#[derive(Clone, Debug)]
pub enum Event {
    Look(Look),
    Close,
    /// The last picture is on the screen.
    Shown,
    Modifiers([bool; 4]),
    /// Where the pointer is, in CSS pixels.
    Moved(f32, f32),
    Button(Button, bool),
    /// Lines or pixels to the right and down, in CSS pixels.
    Wheel(f32, f32),
    Key(Pressed, bool),
}
packs! {
    Look { size, scale, dark, monitor, minimized }
    Pressed { key, code, text, repeat, named }
}
names! { Button { Left, Middle, Right, Back, Forward } }
impl Pack for Event {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            Event::Look(l) => (0u8, *l).put(out),
            Event::Close => 1u8.put(out),
            Event::Shown => 2u8.put(out),
            Event::Modifiers(m) => (3u8, *m).put(out),
            Event::Moved(x, y) => (4u8, *x, *y).put(out),
            Event::Button(b, down) => (5u8, *b, *down).put(out),
            Event::Wheel(x, y) => (6u8, *x, *y).put(out),
            Event::Key(k, down) => (7u8, k.clone(), *down).put(out),
        }
    }
    fn get(from: &mut &[u8]) -> Option<Event> {
        Some(match u8::get(from)? {
            0 => Event::Look(Pack::get(from)?),
            1 => Event::Close,
            2 => Event::Shown,
            3 => Event::Modifiers(Pack::get(from)?),
            4 => Event::Moved(Pack::get(from)?, Pack::get(from)?),
            5 => Event::Button(Pack::get(from)?, Pack::get(from)?),
            6 => Event::Wheel(Pack::get(from)?, Pack::get(from)?),
            7 => Event::Key(Pack::get(from)?, Pack::get(from)?),
            _ => return None,
        })
    }
}
pub fn modifiers([ctrl, shift, alt, meta]: [bool; 4]) -> Modifiers {
    Modifiers { ctrl, shift, alt, meta }
}

/// What the other side wants from the window.
enum Wish {
    /// Has the events sent to this number.
    Begin(u32),
    Title(String),
    Cursor(String),
    Fullscreen(bool),
    /// Lines of pixels: how wide, how many there are in all, where these
    /// begin, and their bytes.
    Lines(u32, u32, u32, Vec<u8>),
    /// The other side is gone.
    End,
}

/// Pixels as the window wants them.
#[derive(Default)]
struct Picture {
    size: (u32, u32),
    pixels: Vec<u32>,
}

struct Shell {
    options: Options,
    window: Option<Rc<Window>>,
    surface: Option<softbuffer::Surface<Rc<Window>, Rc<Window>>>,
    picture: Picture,
    /// Whom to tell, and what they know.
    ear: Option<u32>,
    look: Option<Look>,
    gate: Arc<Mutex<Option<Arc<Gate>>>>,
    /// A picture that was not acknowledged yet.
    fresh: bool,
    error: Option<String>,
}

/// Says what the side with the pages wants, from any thread.
#[derive(Clone)]
pub struct Bell(EventLoopProxy<Wish>);
impl Bell {
    /// Does what a message says whose topic begins with `window `.
    pub fn handle(&self, topic: &str, body: &[u8]) -> Option<Vec<u8>> {
        let wish = match topic {
            "window begin" => Wish::Begin(unpack(body)?),
            "window title" => Wish::Title(unpack(body)?),
            "window cursor" => Wish::Cursor(unpack(body)?),
            "window full" => Wish::Fullscreen(unpack(body)?),
            "window lines" => {
                let (w, h, from, b) = unpack(body)?;
                Wish::Lines(w, h, from, b)
            }
            "window dialog" => return Some(pack(&crate::dialogs::show(&unpack::<crate::dialogs::Asked>(body)?.told()))),
            "window save" => {
                let (from_web, name, body): (bool, String, Vec<u8>) = unpack(body)?;
                let r = crate::downloads::save(&crate::downloads::folder(), &name, &body, from_web);
                return Some(pack(&r.map(|p| p.display().to_string()).map_err(|e| e.to_string())));
            }
            _ => return None,
        };
        let _ = self.0.send_event(wish);
        None
    }
    pub fn end(&self) {
        let _ = self.0.send_event(Wish::End);
    }
}

/// Opens the window. `start` begins the side with the pages, whose messages
/// about the window go to the bell; what it gives is kept until the end.
pub fn run<T>(options: &Options, start: impl FnOnce(Bell) -> Result<(Arc<Gate>, T), String>) -> Result<(), String> {
    let event_loop = EventLoop::<Wish>::with_user_event().build().map_err(|e| e.to_string())?;
    let bell = Bell(event_loop.create_proxy());
    let (gate, _kept) = start(bell)?;
    let mut shell = Shell {
        options: options.clone(),
        window: None,
        surface: None,
        picture: Picture::default(),
        ear: None,
        look: None,
        gate: Arc::new(Mutex::new(Some(gate))),
        fresh: false,
        error: None,
    };
    event_loop.run_app(&mut shell).map_err(|e| e.to_string())?;
    shell.error.map_or(Ok(()), Err)
}

impl Shell {
    fn tell(&self, e: Event) {
        if let (Some(ear), Some(g)) = (self.ear, &*self.gate.lock().unwrap_or_else(|e| e.into_inner())) {
            g.news(ear, &e);
        }
    }
    fn scale(&self) -> f32 {
        self.options.scale.unwrap_or_else(|| self.window.as_ref().map_or(1.0, |w| w.scale_factor() as f32))
    }
    /// Says what the window is like if that has changed.
    fn look(&mut self) {
        let Some(w) = self.window.as_ref().filter(|_| self.ear.is_some()) else { return };
        let size = w.inner_size();
        let now = Look {
            size: (size.width, size.height),
            scale: self.scale(),
            dark: self.options.dark || w.theme() == Some(Theme::Dark),
            monitor: w.current_monitor().map(|m| (m.size().width, m.size().height)),
            minimized: w.is_minimized() == Some(true),
        };
        if self.look.replace(now) != Some(now) {
            self.tell(Event::Look(now));
        }
    }
    fn redraw(&self) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }
    fn lines(&mut self, w: u32, h: u32, from: u32, b: &[u8]) {
        let (row, at) = (w as usize, from as usize * w as usize);
        // Nobody has such a screen.
        if row * h as usize > 1 << 28 {
            return;
        }
        if self.picture.size != (w, h) {
            self.picture = Picture { size: (w, h), pixels: vec![0xffffff; row * h as usize] };
        }
        for (d, s) in self.picture.pixels.iter_mut().skip(at).zip(b.as_chunks::<4>().0) {
            *d = u32::from_be_bytes([0, s[0], s[1], s[2]]);
        }
        self.fresh = true;
        self.redraw();
    }
    fn draw(&mut self) -> Result<(), String> {
        let (Some(window), Some(surface)) = (&self.window, &mut self.surface) else { return Ok(()) };
        let size = window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else { return Ok(()) };
        surface.resize(w, h).map_err(|e| e.to_string())?;
        let mut buffer = surface.buffer_mut().map_err(|e| e.to_string())?;
        let own = self.picture.size;
        if own == (w.get(), h.get()) {
            buffer.copy_from_slice(&self.picture.pixels);
        } else {
            // The next picture will fit again.
            for (y, line) in buffer.chunks_exact_mut(w.get() as usize).enumerate() {
                let old = self.picture.pixels.get(y * own.0 as usize..(y + 1) * own.0 as usize).filter(|o| !o.is_empty());
                let last = old.and_then(|o| o.last()).copied().unwrap_or(0xffffff);
                line.fill(last);
                if let Some(o) = old {
                    let n = o.len().min(line.len());
                    line[..n].copy_from_slice(&o[..n]);
                }
            }
        }
        window.pre_present_notify();
        buffer.present().map_err(|e| e.to_string())
    }
}

/// A key with the names that the web has for it.
fn page_key(e: &KeyEvent) -> Pressed {
    let key = match &e.logical_key {
        Key::Named(NamedKey::Space) => " ".to_string(),
        Key::Named(NamedKey::Super) => "Meta".to_string(),
        Key::Named(n) => format!("{n:?}"),
        Key::Character(c) => c.to_string(),
        Key::Dead(_) => "Dead".to_string(),
        Key::Unidentified(_) => "Unidentified".to_string(),
    };
    let code = match e.physical_key {
        PhysicalKey::Code(KeyCode::SuperLeft) => "MetaLeft".to_string(),
        PhysicalKey::Code(KeyCode::SuperRight) => "MetaRight".to_string(),
        PhysicalKey::Code(c) => format!("{c:?}"),
        PhysicalKey::Unidentified(_) => String::new(),
    };
    Pressed { key, code, text: e.text.as_ref().map(|t| t.to_string()), repeat: e.repeat, named: !matches!(e.logical_key, Key::Character(_)) }
}

impl ApplicationHandler<Wish> for Shell {
    fn about_to_wait(&mut self, _: &ActiveEventLoop) {
        self.look();
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let (w, h) = self.options.size.unwrap_or((1280.0, 800.0));
        let attributes = Window::default_attributes().with_title("Rustium").with_inner_size(LogicalSize::new(w, h));
        let opened = event_loop.create_window(attributes).map_err(|e| e.to_string()).and_then(|w| {
            let w = Rc::new(w);
            let context = softbuffer::Context::new(w.clone()).map_err(|e| e.to_string())?;
            let surface = softbuffer::Surface::new(&context, w.clone()).map_err(|e| e.to_string())?;
            Ok((w, surface))
        });
        match opened {
            Ok((w, s)) => (self.window, self.surface) = (Some(w), Some(s)),
            Err(e) => {
                self.error = Some(format!("cannot open a window: {e}"));
                return event_loop.exit();
            }
        }
        self.look();
        self.redraw();
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, wish: Wish) {
        match wish {
            Wish::Begin(ear) => {
                (self.ear, self.look) = (Some(ear), None);
                self.look();
            }
            Wish::Title(t) => {
                if let Some(w) = &self.window {
                    w.set_title(&t);
                }
            }
            Wish::Cursor(c) => {
                if let Some(w) = &self.window {
                    w.set_cursor(c.parse().unwrap_or(CursorIcon::Default));
                }
            }
            Wish::Fullscreen(on) => {
                if let Some(w) = &self.window {
                    w.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
                }
            }
            Wish::Lines(w, h, from, b) => self.lines(w, h, from, &b),
            Wish::End => event_loop.exit(),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.tell(Event::Close);
                event_loop.exit();
            }
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.draw() {
                    eprintln!("rustium: drawing failed: {e}");
                }
                if std::mem::take(&mut self.fresh) {
                    self.tell(Event::Shown);
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                let m = m.state();
                self.tell(Event::Modifiers([m.control_key(), m.shift_key(), m.alt_key(), m.super_key()]));
            }
            WindowEvent::CursorMoved { position, .. } => {
                let k = self.scale();
                self.tell(Event::Moved(position.x as f32 / k, position.y as f32 / k));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let b = match button {
                    MouseButton::Left => Button::Left,
                    MouseButton::Middle => Button::Middle,
                    MouseButton::Right => Button::Right,
                    MouseButton::Back => Button::Back,
                    MouseButton::Forward => Button::Forward,
                    MouseButton::Other(_) => return,
                };
                self.tell(Event::Button(b, state == ElementState::Pressed));
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x * 100.0, y * 100.0),
                    MouseScrollDelta::PixelDelta(p) => (p.x as f32 / self.scale(), p.y as f32 / self.scale()),
                };
                self.tell(Event::Wheel(x, y));
            }
            WindowEvent::KeyboardInput { event, .. } => self.tell(Event::Key(page_key(&event), event.state == ElementState::Pressed)),
            _ => {}
        }
        self.look();
    }
}
