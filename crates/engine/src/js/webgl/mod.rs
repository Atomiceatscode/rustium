//! WebGL 1 and 2 (Khronos). What a page asks for goes to the OpenGL ES
//! driver, which finds most mistakes itself; the rules that only WebGL has
//! are checked here.
//!
//! Classes, constants and extension objects are made in `boot/webgl.js`,
//! which gives the methods here to their prototypes.

use super::*;
use rustium_gl::glsl::{self, inner_name, outer_name, B};
use rustium_gl::{Context, Part, Pixels, Thing};
use rustium_js::heap::ElemType;
use rustium_paint::Bitmap;
use std::cell::{Cell, RefCell};

mod buffers;
mod pixels;
mod programs;
mod state;
mod textures;
use pixels::Store;

pub(super) const FLOAT: u32 = 0x1406;
const TEXTURE_2D: u32 = 0x0DE1;
const FRAMEBUFFER: u32 = 0x8D40;
const READ_FRAMEBUFFER: u32 = 0x8CA8;
const DRAW_FRAMEBUFFER: u32 = 0x8CA9;
const RENDERBUFFER: u32 = 0x8D41;
const COLOR0: u32 = 0x8CE0;
const DEPTH: u32 = 0x8D00;
const STENCIL: u32 = 0x8D20;
const DEPTH_STENCIL: u32 = 0x821A;
const ARRAY: u32 = 0x8892;
const ELEMENTS: u32 = 0x8893;
const PACK: u32 = 0x88EB;
const UNPACK: u32 = 0x88EC;

/// Why a method does nothing: it throws, or leaves an error behind.
enum Fail {
    Js(Value),
    Gl(u32),
}
impl From<Value> for Fail {
    fn from(v: Value) -> Fail {
        Fail::Js(v)
    }
}
type R<T = ()> = Result<T, Fail>;
const BAD_ENUM: Fail = Fail::Gl(0x500);
const BAD_VALUE: Fail = Fail::Gl(0x501);
const BAD_OPERATION: Fail = Fail::Gl(0x502);
fn check(fine: bool, otherwise: Fail) -> R {
    if fine { Ok(()) } else { Err(otherwise) }
}

/// What a method gives back.
trait Out {
    fn out(self) -> Value;
}
impl Out for () {
    fn out(self) -> Value {
        Value::Undefined
    }
}
impl Out for Value {
    fn out(self) -> Value {
        self
    }
}
impl Out for bool {
    fn out(self) -> Value {
        Value::Bool(self)
    }
}
impl Out for i32 {
    fn out(self) -> Value {
        Value::Num(self as f64)
    }
}
impl Out for u32 {
    fn out(self) -> Value {
        Value::Num(self as f64)
    }
}

/// An object of a context: its name in the driver, and what WebGL has to
/// know about it.
pub(crate) struct Obj {
    owner: u32,
    thing: Thing,
    name: Cell<usize>,
    /// The page has deleted it; it may still be in use.
    marked: Cell<bool>,
    users: Cell<u32>,
    /// What it was first used as, or the kind of a shader or query.
    target: Cell<u32>,
    size: Cell<usize>,
    text: RefCell<String>,
    log: RefCell<Option<String>>,
    /// What belongs to it: the shaders of a program, the attachments of a
    /// framebuffer, the buffers of a vertex array.
    parts: RefCell<Vec<(u32, (Value, Rc<Obj>))>>,
    linked: RefCell<Rc<programs::Linked>>,
    /// A program that is being linked, which may take a while.
    linking: RefCell<Option<(Rc<Context>, bool)>>,
    /// A shader that was compiled, and the places that attributes were given.
    shader: RefCell<Option<Rc<glsl::Shader>>>,
    places: RefCell<Vec<(String, u32)>>,
    attributes: RefCell<Vec<buffers::Attribute>>,
    texture: RefCell<textures::Info>,
    feedback: RefCell<buffers::Feedback>,
    /// Where names go that nothing uses any more.
    gone: Rc<RefCell<Vec<(Thing, usize)>>>,
}
impl HostData for Obj {
    fn trace(&self, f: &mut dyn FnMut(Value)) {
        self.parts.borrow().iter().for_each(|p| f(p.1 .0));
        if let Some(p) = &self.feedback.borrow().program {
            f(p.0);
        }
    }
}
impl Drop for Obj {
    fn drop(&mut self) {
        if !self.marked.get() && self.name.get() != 0 {
            self.gone.borrow_mut().push((self.thing, self.name.get()));
        }
    }
}
impl Obj {
    fn id(&self) -> u32 {
        self.name.get() as u32
    }
    /// Whether the driver still has it.
    fn alive(&self) -> bool {
        !self.marked.get() || self.users.get() > 0 && matches!(self.thing, Thing::Program | Thing::Shader)
    }
    /// What is known about a program, once the driver is done with it.
    fn linked(&self) -> Rc<programs::Linked> {
        if let Some((c, two)) = self.linking.take() {
            let mut l = programs::linked(&c, two, self.id());
            l.colours = self.linked.borrow().colours.clone();
            l.second = self.linked.borrow().second;
            *self.linked.borrow_mut() = Rc::new(l);
        }
        self.linked.borrow().clone()
    }
    fn part(&self, key: u32) -> Held {
        self.parts.borrow().iter().find(|p| p.0 == key).map(|p| p.1.clone())
    }
    fn set_part(&self, key: u32, h: Held) {
        let mut l = self.parts.borrow_mut();
        l.retain(|p| p.0 != key);
        l.extend(h.map(|h| (key, h)));
    }
}
type Held = Option<(Value, Rc<Obj>)>;
fn id_of(h: &Held) -> u32 {
    h.as_ref().map_or(0, |h| h.1.id())
}
fn value_of(h: &Held) -> Value {
    h.as_ref().map_or(Value::Null, |h| h.0)
}
fn is(h: &Held, o: &Rc<Obj>) -> bool {
    h.as_ref().is_some_and(|h| Rc::ptr_eq(&h.1, o))
}

/// Where a uniform of a program is.
struct Location {
    program: Rc<Obj>,
    /// The linking of the program that it belongs to.
    linked: Rc<programs::Linked>,
    at: i32,
    kind: u32,
}
impl HostData for Location {}

/// What is bound at the moment.
struct State {
    buffers: Vec<(u32, (Value, Rc<Obj>))>,
    uniform_buffers: Vec<(Held, i64, i64)>,
    vertex_array: Held,
    /// The vertex array and transform feedback that are there from the start.
    plain_array: Rc<Obj>,
    feedback: Held,
    plain_feedback: Rc<Obj>,
    /// The transform feedbacks that have begun and not ended.
    recorders: Vec<Rc<Obj>>,
    active: usize,
    units: Vec<[Held; 4]>,
    samplers: Vec<Held>,
    program: Held,
    draw: Held,
    read: Held,
    renderbuffer: Held,
    queries: Vec<(u32, (Value, Rc<Obj>))>,
    unpack: Store,
    pack: Store,
    flip: bool,
    premultiply: bool,
    color_space: u32,
    /// Whether pictures become those of Display P3 on their way in, and
    /// whether the canvas has its colours.
    wide: [bool; 2],
    blend: [f32; 4],
    /// Reference and mask of the stencil test and mask, front and back.
    stencil: [(i32, u32, u32); 2],
    /// The colour buffers of the canvas that are drawn to and read from.
    draw_buffer: u32,
    read_buffer: u32,
}

/// The buffers behind the canvas.
#[derive(Default)]
struct Screen {
    fbo: u32,
    color: u32,
    depth: u32,
    /// With several samples for each pixel, where they are put together.
    flat: u32,
    flat_color: u32,
    samples: i32,
    size: (i32, i32),
}

/// A context.
pub(crate) struct Gl {
    pub two: bool,
    g: RefCell<Rc<Context>>,
    /// Changes when the context is restored.
    age: Cell<u32>,
    node: Option<NodeId>,
    alpha: bool,
    depth: bool,
    stencil: bool,
    antialias: bool,
    premultiplied: bool,
    preserve: bool,
    errors: RefCell<Vec<u32>>,
    lost: Cell<bool>,
    changed: Cell<bool>,
    /// How often something was drawn.
    pub drawn: Cell<u32>,
    /// Something was drawn since the samples were last put together.
    stale: Cell<bool>,
    /// The picture was shown, and is to be cleared before the next drawing.
    shown: Cell<bool>,
    /// A picture that is to be shown though the buffers were cleared.
    kept: RefCell<Option<Bitmap>>,
    screen: RefCell<Screen>,
    on: RefCell<Vec<String>>,
    st: RefCell<State>,
    gone: Rc<RefCell<Vec<(Thing, usize)>>>,
    /// Textures without contents that stand in for incomplete ones.
    black: RefCell<[u32; 4]>,
    limits: [i32; 4],
    scratch: Cell<u32>,
    /// Counts what can change the framebuffers, and what was found out about
    /// the one that is drawn to: whether it is complete, and its colours.
    changes: Cell<u32>,
    known: RefCell<(u32, usize, u32, Rc<Vec<(u32, B)>>)>,
    shader_limits: glsl::Limits,
}
impl canvas::Draws for Gl {
    fn trace(&self, f: &mut dyn FnMut(Value)) {
        HostData::trace(self, f)
    }
    /// One that stays as large as it was keeps its picture.
    fn resize(&self, size: (u32, u32), same: bool) -> bool {
        if !same {
            self.resize(size);
        }
        !same
    }
    fn drawn(&self) -> u32 {
        self.drawn.get()
    }
    fn read(&self) -> Bitmap {
        self.read()
    }
    fn has_changed(&self) -> bool {
        self.has_changed()
    }
    fn take_changed(&self) -> bool {
        self.take_changed()
    }
    fn present(&self) -> Bitmap {
        self.present()
    }
    fn set_shown(&self) {
        self.set_shown()
    }
    fn picture(&self) -> Bitmap {
        self.picture()
    }
    fn hand_over(&self) {
        self.hand_over()
    }
}
impl HostData for Gl {
    fn needs(&self, f: &mut dyn FnMut(u32)) {
        self.node.iter().for_each(|n| f(n.0));
    }
    fn trace(&self, f: &mut dyn FnMut(Value)) {
        let s = self.st.borrow();
        let mut all = |h: &Held| {
            if let Some(h) = h {
                f(h.0);
            }
        };
        s.uniform_buffers.iter().for_each(|b| all(&b.0));
        s.units.iter().flatten().chain(&s.samplers).for_each(&mut all);
        for h in [&s.vertex_array, &s.feedback, &s.program, &s.draw, &s.read, &s.renderbuffer] {
            all(h);
        }
        s.buffers.iter().chain(&s.queries).for_each(|b| f(b.1 .0));
        for o in [&s.plain_array, &s.plain_feedback] {
            o.trace(f);
        }
    }
}

thread_local! {
    static AGES: Cell<u32> = const { Cell::new(1) };
}

fn new_obj(age: u32, thing: Thing, name: usize, gone: &Rc<RefCell<Vec<(Thing, usize)>>>) -> Rc<Obj> {
    Rc::new(Obj {
        owner: age,
        thing,
        name: Cell::new(name),
        marked: Cell::new(false),
        users: Cell::new(0),
        target: Cell::new(0),
        size: Cell::new(0),
        text: RefCell::default(),
        log: RefCell::default(),
        parts: RefCell::default(),
        linked: RefCell::default(),
        linking: RefCell::default(),
        shader: RefCell::default(),
        places: RefCell::default(),
        attributes: RefCell::default(),
        texture: RefCell::default(),
        feedback: RefCell::default(),
        gone: gone.clone(),
    })
}

impl State {
    fn new(g: &Context, age: u32, gone: &Rc<RefCell<Vec<(Thing, usize)>>>, two: bool) -> State {
        // Vertex array 0 of the driver is only for what ES 2 allows.
        let array = g.make(Thing::VertexArray);
        g.BindVertexArray(array);
        let units = g.get_i(0x8B4D)[0].max(8) as usize;
        let back = if two { 0x0405 } else { COLOR0 };
        State {
            buffers: Vec::new(),
            uniform_buffers: vec![(None, 0, 0); g.get_i(0x8A2F)[0].max(1) as usize],
            vertex_array: None,
            plain_array: new_obj(age, Thing::VertexArray, array as usize, gone),
            feedback: None,
            plain_feedback: new_obj(age, Thing::TransformFeedback, 0, gone),
            recorders: Vec::new(),
            active: 0,
            units: vec![Default::default(); units],
            samplers: vec![None; units],
            program: None,
            draw: None,
            read: None,
            renderbuffer: None,
            queries: Vec::new(),
            unpack: Store::default(),
            pack: Store::default(),
            flip: false,
            premultiply: false,
            color_space: 0x9244,
            wide: [false; 2],
            blend: [0.0; 4],
            stencil: [(0, 255, 255); 2],
            draw_buffer: back,
            read_buffer: back,
        }
    }
    fn array(&self) -> Rc<Obj> {
        self.vertex_array.as_ref().map_or_else(|| self.plain_array.clone(), |h| h.1.clone())
    }
    fn feedback(&self) -> Rc<Obj> {
        self.feedback.as_ref().map_or_else(|| self.plain_feedback.clone(), |h| h.1.clone())
    }
    /// Whether feedback is recorded, and whether that pauses.
    fn recording(&self) -> (bool, bool) {
        let f = self.feedback();
        let r = f.feedback.borrow();
        (r.active, r.paused)
    }
    fn buffer(&self, target: u32) -> Held {
        if target == ELEMENTS {
            return self.array().part(ELEMENTS);
        }
        self.buffers.iter().find(|b| b.0 == target).map(|b| b.1.clone())
    }
}

impl Gl {
    /// A context for a canvas, if the computer has a driver.
    fn new(two: bool, node: Option<NodeId>, size: (u32, u32), flags: u32) -> Option<Rc<Gl>> {
        let g = Context::new()?;
        let age = AGES.replace(AGES.get() + 1);
        let gone = Rc::default();
        let bit = |i: u32| flags & 1 << i != 0;
        let limits = [0x0D33, 0x84E8, 0x8D57, 0x8869].map(|n| g.get_i(n)[0]);
        let shader_limits = programs::limits(&g, two);
        let st = RefCell::new(State::new(&g, age, &gone, two));
        let gl = Gl {
            two,
            g: RefCell::new(g),
            age: Cell::new(age),
            node,
            alpha: bit(0),
            depth: bit(1),
            stencil: bit(2),
            antialias: bit(3),
            premultiplied: bit(4),
            preserve: bit(5),
            errors: RefCell::default(),
            lost: Cell::new(false),
            changed: Cell::new(true),
            drawn: Cell::new(0),
            stale: Cell::new(false),
            shown: Cell::new(false),
            kept: RefCell::default(),
            screen: RefCell::default(),
            on: RefCell::default(),
            st,
            gone,
            black: RefCell::default(),
            limits,
            scratch: Cell::new(0),
            changes: Cell::new(1),
            known: RefCell::new((0, 0, 0, Rc::default())),
            shader_limits,
        };
        gl.begin();
        gl.resize(size);
        let g = gl.g();
        let (w, h) = gl.screen.borrow().size;
        g.Viewport(0, 0, w, h);
        g.Scissor(0, 0, w, h);
        Some(Rc::new(gl))
    }
    /// Makes a new context of the driver after the old one was lost.
    fn restore(&self) -> bool {
        let Some(g) = Context::new() else { return false };
        *self.g.borrow_mut() = g.clone();
        self.age.set(AGES.replace(AGES.get() + 1));
        self.gone.borrow_mut().clear();
        *self.st.borrow_mut() = State::new(&g, self.age.get(), &self.gone, self.two);
        let size = std::mem::take(&mut *self.screen.borrow_mut()).size;
        *self.black.borrow_mut() = [0; 4];
        self.scratch.set(0);
        self.changes();
        self.on.borrow_mut().clear();
        self.errors.borrow_mut().clear();
        self.lost.set(false);
        self.begin();
        self.resize((size.0 as u32, size.1 as u32));
        g.Viewport(0, 0, size.0, size.1);
        g.Scissor(0, 0, size.0, size.1);
        true
    }
    /// Settings that differ from those of the driver.
    fn begin(&self) {
        let g = self.g();
        g.MaxShaderCompilerThreads(u32::MAX);
        // Some drivers begin with those of the context before.
        g.ColorMask(1, 1, 1, 1);
        g.DepthMask(1);
        g.Disable(0x0BD0);
        g.Enable(0x0BD0);
        if self.two {
            g.Enable(0x8D69);
        }
    }

    fn g(&self) -> Rc<Context> {
        self.g.borrow().clone()
    }
    fn fail(&self, code: u32) {
        let mut l = self.errors.borrow_mut();
        if !l.contains(&code) {
            l.push(code);
        }
    }
    fn changes(&self) {
        self.changes.set(self.changes.get().wrapping_add(1));
    }
    fn on(&self, extension: &str) -> bool {
        self.on.borrow().iter().any(|e| e == extension)
    }
    /// In WebGL 2, or with an extension.
    fn two_or(&self, extension: &str) -> bool {
        self.two || self.on(extension)
    }
    /// Lets the driver forget what was collected.
    fn sweep(&self) {
        if self.gone.borrow().is_empty() {
            return;
        }
        let g = self.g();
        for (t, name) in std::mem::take(&mut *self.gone.borrow_mut()) {
            g.delete(t, name);
        }
    }

    // ---- the picture ----------------------------------------------------

    pub fn resize(&self, (w, h): (u32, u32)) {
        let g = self.g();
        let limit = self.limits[0].min(self.limits[1]).max(1) as u32;
        let (mut w, mut h) = (w.clamp(1, limit), h.clamp(1, limit));
        while w as u64 * h as u64 > 1 << 26 {
            (w, h) = ((w / 2).max(1), (h / 2).max(1));
        }
        let (w, h) = (w as i32, h as i32);
        let mut s = self.screen.borrow_mut();
        if s.fbo == 0 {
            s.fbo = g.make(Thing::Framebuffer);
            s.color = g.make(Thing::Renderbuffer);
            if self.antialias {
                let format = if self.alpha { 0x8058 } else { 0x8051 };
                s.samples = g.samples(RENDERBUFFER, format).into_iter().filter(|n| *n <= 4).max().unwrap_or(0);
            }
            if s.samples > 0 {
                s.flat = g.make(Thing::Framebuffer);
                s.flat_color = g.make(Thing::Renderbuffer);
            }
            if self.depth || self.stencil {
                s.depth = g.make(Thing::Renderbuffer);
            }
        }
        s.size = (w, h);
        let color = if self.alpha { 0x8058 } else { 0x8051 };
        let store = |name: u32, samples: i32, format: u32| {
            g.BindRenderbuffer(RENDERBUFFER, name);
            if samples > 0 {
                g.RenderbufferStorageMultisample(RENDERBUFFER, samples, format, w, h);
            } else {
                g.RenderbufferStorage(RENDERBUFFER, format, w, h);
            }
        };
        store(s.color, s.samples, color);
        g.BindFramebuffer(FRAMEBUFFER, s.fbo);
        g.FramebufferRenderbuffer(FRAMEBUFFER, COLOR0, RENDERBUFFER, s.color);
        if s.depth != 0 {
            let (format, at) = match (self.depth, self.stencil) {
                (true, true) => (0x88F0, DEPTH_STENCIL),
                (true, false) => (0x81A6, DEPTH),
                _ => (0x8D48, STENCIL),
            };
            store(s.depth, s.samples, format);
            g.FramebufferRenderbuffer(FRAMEBUFFER, at, RENDERBUFFER, s.depth);
        }
        if s.flat != 0 {
            store(s.flat_color, 0, color);
            g.BindFramebuffer(FRAMEBUFFER, s.flat);
            g.FramebufferRenderbuffer(FRAMEBUFFER, COLOR0, RENDERBUFFER, s.flat_color);
        }
        drop(s);
        self.wipe();
        g.BindRenderbuffer(RENDERBUFFER, id_of(&self.st.borrow().renderbuffer));
        self.changed.set(true);
        self.shown.set(false);
    }
    /// The framebuffer that the canvas is read from.
    fn front(&self) -> u32 {
        let s = self.screen.borrow();
        if s.flat != 0 { s.flat } else { s.fbo }
    }
    /// Binds what the page has bound.
    fn rebind(&self) {
        let (g, s) = (self.g(), self.st.borrow());
        g.BindFramebuffer(DRAW_FRAMEBUFFER, s.draw.as_ref().map_or(self.screen.borrow().fbo, |h| h.1.id()));
        g.BindFramebuffer(READ_FRAMEBUFFER, s.read.as_ref().map_or_else(|| self.front(), |h| h.1.id()));
    }
    /// Runs `f` with settings that let everything be written.
    fn open(&self, f: impl FnOnce(&Context)) {
        let g = self.g();
        let masks = g.masks();
        let (front, back) = (g.get_i(0x0B98)[0], g.get_i(0x8CA5)[0]);
        let caps = [0x0C11, 0x8C89].map(|c| (c, g.IsEnabled(c) != 0));
        for (c, _) in caps.iter().filter(|c| c.1) {
            g.Disable(*c);
        }
        g.ColorMask(1, 1, 1, 1);
        g.DepthMask(1);
        g.StencilMask(u32::MAX);
        f(&g);
        g.set_masks(masks);
        g.StencilMaskSeparate(0x0404, front as u32);
        g.StencilMaskSeparate(0x0405, back as u32);
        for (c, _) in caps.iter().filter(|c| c.1) {
            g.Enable(*c);
        }
    }
    /// Clears the canvas, whatever the settings are.
    fn wipe(&self) {
        let (fbo, flat, off) = {
            let s = self.screen.borrow();
            (s.fbo, s.flat, self.st.borrow().draw_buffer == 0)
        };
        self.open(|g| {
            for f in [fbo, flat] {
                if f == 0 {
                    continue;
                }
                g.BindFramebuffer(FRAMEBUFFER, f);
                if off {
                    g.draw_buffers(&[COLOR0]);
                }
                g.clear_buffer_f(0x1800, 0, &[0.0; 4]);
                if f == fbo {
                    if self.depth {
                        g.clear_buffer_f(0x1801, 0, &[1.0; 4]);
                    }
                    if self.stencil {
                        g.clear_buffer_i(0x1802, 0, &[0; 4]);
                    }
                    if off {
                        g.draw_buffers(&[0]);
                    }
                }
            }
        });
        self.rebind();
        self.stale.set(false);
    }
    /// Puts the samples together, if something was drawn.
    fn flatten(&self) {
        let (fbo, flat, (w, h)) = {
            let s = self.screen.borrow();
            (s.fbo, s.flat, s.size)
        };
        if flat != 0 && self.stale.replace(false) {
            self.open(|g| {
                g.BindFramebuffer(READ_FRAMEBUFFER, fbo);
                g.BindFramebuffer(DRAW_FRAMEBUFFER, flat);
                g.BlitFramebuffer(0, 0, w, h, 0, 0, w, h, 0x4000, 0x2600);
            });
            self.rebind();
        }
    }
    /// Before the canvas is read by the page itself.
    fn before_read(&self) {
        if self.st.borrow().read.is_none() {
            self.refresh(true);
            self.flatten();
        }
    }
    /// Clears a picture that was already shown. If nothing is drawn next, it
    /// stays on the page.
    fn refresh(&self, keep: bool) {
        if self.shown.replace(false) {
            if keep && self.changed.get() && self.kept.borrow().is_none() {
                let b = self.read();
                *self.kept.borrow_mut() = Some(b);
            }
            self.wipe();
        }
    }
    /// Before and after something is drawn.
    fn before_draw(&self) {
        if self.st.borrow().draw.is_none() {
            self.refresh(false);
        }
    }
    fn after_draw(&self, vm: &mut Vm) {
        if self.st.borrow().draw.is_some() {
            return;
        }
        self.stale.set(true);
        self.kept.take();
        self.drawn.set(self.drawn.get() + 1);
        if !self.changed.replace(true) {
            if self.node.is_some() {
                core(vm).canvas_changed = true;
            } else {
                js(vm).drawn = true;
            }
        }
    }
    pub fn has_changed(&self) -> bool {
        self.changed.get()
    }
    pub fn take_changed(&self) -> bool {
        self.changed.replace(false)
    }
    pub fn set_shown(&self) {
        if !self.preserve {
            self.shown.set(true);
        }
    }
    /// The picture goes to somebody else, and a clear one takes its place.
    pub fn hand_over(&self) {
        self.shown.set(true);
        self.changed.set(false);
    }
    /// The picture for showing it, after which it is cleared.
    pub fn present(&self) -> Bitmap {
        self.changed.set(false);
        let b = self.kept.take().unwrap_or_else(|| self.read());
        self.set_shown();
        b
    }
    pub fn picture(&self) -> Bitmap {
        self.refresh(true);
        self.read()
    }
    pub fn read(&self) -> Bitmap {
        let (w, h) = self.screen.borrow().size;
        let mut pixels = vec![[0u8; 4]; (w * h) as usize];
        let mut exact = None;
        if !self.lost.get() {
            self.flatten();
            let (g, n) = (self.g(), (w * 4) as usize);
            let mut raw = vec![0u8; n * h as usize];
            self.reading_plainly(|| {
                g.BindFramebuffer(READ_FRAMEBUFFER, self.front());
                let off = self.st.borrow().read_buffer == 0 && self.screen.borrow().flat == 0;
                if off {
                    g.ReadBuffer(COLOR0);
                }
                g.read_pixels(0, 0, w, h, 0x1908, 0x1401, &mut raw);
                if off {
                    g.ReadBuffer(0);
                }
            });
            self.rebind();
            if self.alpha && !self.premultiplied {
                let l: Vec<[u8; 4]> = raw.chunks_exact(n).rev().flat_map(|r| r.as_chunks::<4>().0.iter().copied()).collect();
                exact = Some(rustium_paint::Exact::Pixels(l.into()));
            }
            if self.st.borrow().wide[1] {
                raw.as_chunks_mut::<4>().0.iter_mut().for_each(|p| pixels::to_wide(p, true));
            }
            for (to, from) in pixels.chunks_exact_mut(w as usize).rev().zip(raw.chunks_exact(n)) {
                for (t, f) in to.iter_mut().zip(from.chunks_exact(4)) {
                    *t = match f[3] {
                        _ if !self.alpha => [f[0], f[1], f[2], 255],
                        a if !self.premultiplied => {
                            let m = |c: u8| ((c as u32 * a as u32 + 127) / 255) as u8;
                            [m(f[0]), m(f[1]), m(f[2]), a]
                        }
                        a => [f[0], f[1], f[2], a],
                    };
                }
            }
        }
        Bitmap { width: w as u32, height: h as u32, size: (w as f32, h as f32), pixels, vector: None, turned: 0, exact, wide: None }
    }
    /// Runs `f` with rows of pixels being read lying one after the other.
    fn reading_plainly(&self, f: impl FnOnce()) {
        let (g, p) = (self.g(), self.st.borrow().pack);
        let buffer = id_of(&self.st.borrow().buffer(PACK));
        store(&g, false, &Store { align: 1, ..Store::default() });
        if buffer != 0 {
            g.BindBuffer(PACK, 0);
        }
        f();
        store(&g, false, &p);
        if buffer != 0 {
            g.BindBuffer(PACK, buffer);
        }
    }
    /// The same for pixels that are given to the driver.
    fn writing_plainly(&self, f: impl FnOnce()) {
        let (g, p) = (self.g(), self.st.borrow().unpack);
        let buffer = id_of(&self.st.borrow().buffer(UNPACK));
        store(&g, true, &Store { align: 1, ..Store::default() });
        if buffer != 0 {
            g.BindBuffer(UNPACK, 0);
        }
        f();
        store(&g, true, &p);
        if buffer != 0 {
            g.BindBuffer(UNPACK, buffer);
        }
    }
    /// A framebuffer for things that pages do not see.
    fn scratch(&self) -> u32 {
        if self.scratch.get() == 0 {
            self.scratch.set(self.g().make(Thing::Framebuffer));
        }
        self.scratch.get()
    }
}

/// Tells the driver how pictures lie in memory.
fn store(g: &Context, unpack: bool, s: &Store) {
    if unpack {
        let l = [(0x0CF5, s.align), (0x0CF2, s.row), (0x806E, s.rows), (0x0CF4, s.skip[0]), (0x0CF3, s.skip[1]), (0x806D, s.skip[2])];
        l.iter().for_each(|(n, v)| g.PixelStorei(*n, *v));
    } else {
        let l = [(0x0D05, s.align), (0x0D02, s.row), (0x0D04, s.skip[0]), (0x0D03, s.skip[1])];
        l.iter().for_each(|(n, v)| g.PixelStorei(*n, *v));
    }
}

// ---- arguments -----------------------------------------------------------

fn context(vm: &mut Vm, this: Value) -> Res<Rc<Gl>> {
    host_data::<Gl>(vm, this)
}

/// Runs a method. `other` is what it gives if it fails.
fn run<T: Out>(vm: &mut Vm, this: Value, args: &[Value], other: Value, f: impl FnOnce(&mut Vm, &Rc<Gl>, &[Value]) -> R<T>) -> Res {
    let g = context(vm, this)?;
    if g.lost.get() {
        // Objects can still be made, but are of no use.
        return Ok(match other {
            Value::Num(t) if t < 0.0 && t > -1.0 => lost_thing(vm, &g, (-t * 16.0) as usize),
            _ => other,
        });
    }
    let other = match other {
        Value::Num(t) if t < 0.0 && t > -1.0 => Value::Null,
        _ => other,
    };
    match f(vm, &g, args) {
        Ok(v) => Ok(v.out()),
        Err(Fail::Js(e)) => Err(e),
        Err(Fail::Gl(code)) => {
            g.fail(code);
            Ok(other)
        }
    }
}
/// A method of a context.
macro_rules! f {
    ($name:literal, $n:literal, |$vm:pat_param, $g:pat_param, $a:pat_param| $body:expr) => {
        f!($name, $n, Value::Undefined, |$vm, $g, $a| $body)
    };
    ($name:literal, $n:literal, $other:expr, |$vm:pat_param, $g:pat_param, $a:pat_param| $body:expr) => {
        M::Fn($name, $n, |vm, this, args| run(vm, this, args, $other, |$vm: &mut Vm, $g: &Rc<Gl>, $a: &[Value]| $body))
    };
}
use f;

fn e(vm: &mut Vm, a: &[Value], i: usize) -> R<u32> {
    Ok(vm.to_uint32(arg(a, i))?)
}
fn n(vm: &mut Vm, a: &[Value], i: usize) -> R<i32> {
    Ok(vm.to_int32(arg(a, i))?)
}
fn fl(vm: &mut Vm, a: &[Value], i: usize) -> R<f32> {
    Ok(number(vm, a, i)? as f32)
}
fn b(vm: &mut Vm, a: &[Value], i: usize) -> u8 {
    vm.truthy(arg(a, i)) as u8
}
/// A `GLintptr` or `unsigned long long`; numbers beyond them do not matter.
fn long(vm: &mut Vm, a: &[Value], i: usize) -> R<i64> {
    let v = number(vm, a, i)?;
    Ok(if v.is_finite() { v as i64 } else { 0 })
}

/// Lets results be seen that a task had to wait for.
pub(super) fn next_task(vm: &mut Vm) {
    if !js(vm).gl_waiting.is_empty() {
        for o in std::mem::take(&mut js(vm).gl_waiting) {
            o.text.borrow_mut().clear();
        }
    }
}

fn class_of(t: Thing) -> &'static str {
    match t {
        Thing::Buffer => "WebGLBuffer",
        Thing::Framebuffer => "WebGLFramebuffer",
        Thing::Program => "WebGLProgram",
        Thing::Query => "WebGLQuery",
        Thing::Renderbuffer => "WebGLRenderbuffer",
        Thing::Sampler => "WebGLSampler",
        Thing::Shader => "WebGLShader",
        Thing::Sync => "WebGLSync",
        Thing::Texture => "WebGLTexture",
        Thing::TransformFeedback => "WebGLTransformFeedback",
        Thing::VertexArray => "WebGLVertexArrayObject",
    }
}
fn wrong(vm: &mut Vm, i: usize, class: &str) -> Fail {
    let what = call_context(vm);
    Fail::Js(vm.type_error(format!("{what}: parameter {} is not of type '{class}'.", i + 1)))
}
/// An object of any context, or nothing for `null`.
fn any_obj(vm: &mut Vm, a: &[Value], i: usize, t: Thing) -> R<Held> {
    let v = arg(a, i);
    if v.is_nullish() {
        return Ok(None);
    }
    match host_object(vm, v).and_then(|h| h.get::<Obj>()).filter(|o| o.thing == t) {
        Some(o) => Ok(Some((v, o))),
        None => Err(wrong(vm, i, class_of(t))),
    }
}
/// An object that can be bound, or nothing for `null`.
fn obj(vm: &mut Vm, g: &Gl, a: &[Value], i: usize, t: Thing) -> R<Held> {
    let h = any_obj(vm, a, i, t)?;
    if let Some((_, o)) = &h {
        check(o.owner == g.age.get() && o.alive(), BAD_OPERATION)?;
    }
    Ok(h)
}
/// An object that must be given.
fn given(vm: &mut Vm, g: &Gl, a: &[Value], i: usize, t: Thing) -> R<(Value, Rc<Obj>)> {
    let Some((v, o)) = any_obj(vm, a, i, t)? else { return Err(wrong(vm, i, class_of(t))) };
    check(o.owner == g.age.get(), BAD_OPERATION)?;
    let dead = if matches!(t, Thing::Program | Thing::Shader) { BAD_VALUE } else { BAD_OPERATION };
    check(o.alive(), dead)?;
    Ok((v, o))
}
fn program(vm: &mut Vm, g: &Gl, a: &[Value], i: usize) -> R<Rc<Obj>> {
    Ok(given(vm, g, a, i, Thing::Program)?.1)
}

/// The numbers of a typed array or a list, from `start`, at most `count` of
/// them if that is not 0.
fn numbers<const N: usize>(vm: &mut Vm, v: Value, ty: ElemType, start: usize, count: usize, back: fn(&mut Vm, Value) -> Res<[u8; N]>) -> R<Vec<[u8; N]>> {
    let whole = v.as_obj().is_some_and(|o| vm.elem_type(o) == Some(ty));
    let mut l: Vec<[u8; N]> = if whole {
        let (o, r) = vm.view_range(v).unwrap_or_else(|| (v.as_obj().unwrap(), 0..0));
        let b = vm.bytes(o).and_then(|b| b.get(r)).unwrap_or_default();
        let all = b.as_chunks::<N>().0;
        check(start <= all.len() && start + count <= all.len(), BAD_VALUE)?;
        let end = if count == 0 { all.len() } else { start + count };
        return Ok(all[start..end].to_vec());
    } else {
        if v.as_obj().is_none() {
            let what = call_context(vm);
            return Err(Fail::Js(vm.type_error(format!("{what}: The provided value cannot be converted to a sequence."))));
        }
        let items = vm.iter_collect(v)?;
        items.into_iter().map(|v| back(vm, v)).collect::<Res<_>>()?
    };
    check(start <= l.len() && start + count <= l.len(), BAD_VALUE)?;
    l.drain(..start);
    if count > 0 {
        l.truncate(count);
    }
    Ok(l)
}
fn floats(vm: &mut Vm, v: Value, start: usize, count: usize) -> R<Vec<f32>> {
    let l = numbers::<4>(vm, v, ElemType::F32, start, count, |vm, v| Ok((vm.to_number(v)? as f32).to_le_bytes()))?;
    Ok(l.into_iter().map(f32::from_le_bytes).collect())
}
fn ints(vm: &mut Vm, v: Value, start: usize, count: usize) -> R<Vec<i32>> {
    let l = numbers::<4>(vm, v, ElemType::I32, start, count, |vm, v| Ok(vm.to_int32(v)?.to_le_bytes()))?;
    Ok(l.into_iter().map(i32::from_le_bytes).collect())
}
fn uints(vm: &mut Vm, v: Value, start: usize, count: usize) -> R<Vec<u32>> {
    let l = numbers::<4>(vm, v, ElemType::U32, start, count, |vm, v| Ok(vm.to_uint32(v)?.to_le_bytes()))?;
    Ok(l.into_iter().map(u32::from_le_bytes).collect())
}
fn texts(vm: &mut Vm, v: Value) -> R<Vec<String>> {
    if v.as_obj().is_none() {
        let what = call_context(vm);
        return Err(Fail::Js(vm.type_error(format!("{what}: The provided value cannot be converted to a sequence."))));
    }
    let l = vm.iter_collect(v)?;
    Ok(l.into_iter().map(|v| vm.to_text(v)).collect::<Res<_>>()?)
}
/// A part of a view, counted in its own items, as `srcOffset` and `length`
/// give it.
fn part_of_view(vm: &mut Vm, v: Value, start: i64, count: u64) -> R<(ObjId, std::ops::Range<usize>)> {
    let Some((o, r)) = vm.view_range(v) else { return Err(BAD_VALUE) };
    let size = v.as_obj().and_then(|o| vm.elem_type(o)).map_or(1, |t| t.size()) as u64;
    let all = r.len() as u64 / size;
    check(start >= 0 && start as u64 <= all && start as u64 + count <= all, BAD_VALUE)?;
    let from = r.start + (start as u64 * size) as usize;
    let to = if count == 0 { r.end } else { from + (count * size) as usize };
    Ok((o, from..to))
}

fn new_typed(vm: &mut Vm, ty: ElemType, bytes: Vec<u8>) -> Value {
    let b = vm.new_buffer(bytes);
    vm.keep(Value::Obj(b));
    let a = Value::Obj(vm.new_typed_array(ty, b));
    vm.keep(a);
    a
}
fn float_array(vm: &mut Vm, l: &[f32]) -> Value {
    new_typed(vm, ElemType::F32, l.iter().flat_map(|v| v.to_le_bytes()).collect())
}
fn int_array(vm: &mut Vm, l: &[i32]) -> Value {
    new_typed(vm, ElemType::I32, l.iter().flat_map(|v| v.to_le_bytes()).collect())
}
fn uint_array(vm: &mut Vm, l: &[u32]) -> Value {
    new_typed(vm, ElemType::U32, l.iter().flat_map(|v| v.to_le_bytes()).collect())
}
fn list(vm: &mut Vm, l: Vec<Value>) -> Value {
    Value::Obj(vm.new_array(l))
}

// ---- objects -------------------------------------------------------------

/// The object for something that the driver has made.
fn wrap_thing(vm: &mut Vm, g: &Gl, t: Thing, name: usize, target: u32) -> Value {
    g.sweep();
    let o = new_obj(g.age.get(), t, name, &g.gone);
    o.target.set(target);
    Value::Obj(platform_object(vm, t as usize, o))
}
/// An object with one of the prototypes that the boot code gave.
fn platform_object(vm: &mut Vm, kind: usize, data: Rc<dyn HostData>) -> ObjId {
    let proto = js(vm).gl_protos.get(kind).copied();
    let o = vm.new_with(proto, Kind::Platform(HostObject { class: 0, id: 0, data: Some(data) }));
    vm.keep(Value::Obj(o));
    o
}
const THINGS: [Thing; 11] = [
    Thing::Buffer, Thing::Framebuffer, Thing::Program, Thing::Query, Thing::Renderbuffer, Thing::Sampler, Thing::Shader, Thing::Sync, Thing::Texture,
    Thing::TransformFeedback, Thing::VertexArray,
];
/// Stands for an object of a lost context.
const fn lost(t: Thing) -> Value {
    Value::Num((t as usize + 1) as f64 / -16.0)
}
fn lost_thing(vm: &mut Vm, g: &Gl, i: usize) -> Value {
    let o = new_obj(0, THINGS[i - 1], 0, &g.gone);
    o.marked.set(true);
    Value::Obj(platform_object(vm, i - 1, o))
}
fn create(vm: &mut Vm, g: &Gl, t: Thing) -> R<Value> {
    let name = g.g().make(t);
    Ok(wrap_thing(vm, g, t, name as usize, 0))
}
/// Takes a user away from a shader or program.
fn let_go(o: &Obj) {
    o.users.set(o.users.get().saturating_sub(1));
}

fn delete(vm: &mut Vm, g: &Gl, a: &[Value], t: Thing) -> R {
    let Some((_, o)) = any_obj(vm, a, 0, t)? else { return Ok(()) };
    check(o.owner == g.age.get(), BAD_OPERATION)?;
    if o.marked.get() {
        return Ok(());
    }
    g.changes();
    let c = g.g();
    if t == Thing::Query && g.st.borrow().queries.iter().any(|q| Rc::ptr_eq(&q.1 .1, &o)) {
        c.EndQuery(o.target.get());
    }
    {
        let mut s = g.st.borrow_mut();
        if t == Thing::TransformFeedback {
            check(!o.feedback.borrow().active, BAD_OPERATION)?;
        }
        o.marked.set(true);
        match t {
            Thing::Buffer => {
                s.buffers.retain(|x| !Rc::ptr_eq(&x.1 .1, &o));
                for x in s.uniform_buffers.iter_mut().filter(|x| is(&x.0, &o)) {
                    *x = (None, 0, 0);
                }
                s.array().parts.borrow_mut().retain(|p| !Rc::ptr_eq(&p.1 .1, &o));
                s.feedback().parts.borrow_mut().retain(|p| !Rc::ptr_eq(&p.1 .1, &o));
            }
            Thing::Texture => {
                for h in s.units.iter_mut().flatten().filter(|h| is(h, &o)) {
                    *h = None;
                }
            }
            Thing::Sampler => s.samplers.iter_mut().filter(|h| is(h, &o)).for_each(|h| *h = None),
            Thing::VertexArray if is(&s.vertex_array, &o) => {
                s.vertex_array = None;
                c.BindVertexArray(s.plain_array.id());
            }
            Thing::TransformFeedback if is(&s.feedback, &o) => s.feedback = None,
            Thing::Renderbuffer if is(&s.renderbuffer, &o) => s.renderbuffer = None,
            Thing::Query => s.queries.retain(|q| !Rc::ptr_eq(&q.1 .1, &o)),
            _ => {}
        }
        if matches!(t, Thing::Texture | Thing::Renderbuffer) {
            for h in [&s.draw, &s.read].into_iter().flatten() {
                h.1.parts.borrow_mut().retain(|p| !Rc::ptr_eq(&p.1 .1, &o));
            }
        }
    }
    if t == Thing::Framebuffer {
        let (draw, read) = {
            let s = g.st.borrow();
            (is(&s.draw, &o), is(&s.read, &o))
        };
        let mut s = g.st.borrow_mut();
        if draw {
            s.draw = None;
        }
        if read {
            s.read = None;
        }
    }
    c.delete(t, o.name.get());
    if t == Thing::Renderbuffer {
        let f = g.st.borrow().draw.clone();
        if let Some((_, f)) = f {
            textures::reattach(g, &f, 0x8D40);
        }
    }
    if t == Thing::Framebuffer {
        g.rebind();
    }
    Ok(())
}
fn exists(vm: &mut Vm, g: &Gl, a: &[Value], t: Thing) -> R<bool> {
    let h = any_obj(vm, a, 0, t)?;
    let bound = !matches!(t, Thing::Program | Thing::Shader | Thing::Sampler | Thing::Sync);
    Ok(h.is_some_and(|(_, o)| o.owner == g.age.get() && o.alive() && (!bound || o.target.get() != 0)))
}

/// Methods to make, delete and recognise objects.
const OBJECTS: &[M] = &[
    f!("createBuffer", 0, lost(Thing::Buffer), |vm, g, _| create(vm, g, Thing::Buffer)),
    f!("createFramebuffer", 0, lost(Thing::Framebuffer), |vm, g, _| create(vm, g, Thing::Framebuffer)),
    f!("createProgram", 0, lost(Thing::Program), |vm, g, _| create(vm, g, Thing::Program)),
    f!("createRenderbuffer", 0, lost(Thing::Renderbuffer), |vm, g, _| create(vm, g, Thing::Renderbuffer)),
    f!("createTexture", 0, lost(Thing::Texture), |vm, g, _| create(vm, g, Thing::Texture)),
    f!("createShader", 1, lost(Thing::Shader), |vm, g, a| {
        let kind = e(vm, a, 0)?;
        check(matches!(kind, 0x8B30 | 0x8B31), BAD_ENUM)?;
        let name = g.g().CreateShader(kind);
        Ok(wrap_thing(vm, g, Thing::Shader, name as usize, kind))
    }),
    f!("deleteBuffer", 1, |vm, g, a| delete(vm, g, a, Thing::Buffer)),
    f!("deleteFramebuffer", 1, |vm, g, a| delete(vm, g, a, Thing::Framebuffer)),
    f!("deleteProgram", 1, |vm, g, a| delete(vm, g, a, Thing::Program)),
    f!("deleteRenderbuffer", 1, |vm, g, a| delete(vm, g, a, Thing::Renderbuffer)),
    f!("deleteShader", 1, |vm, g, a| delete(vm, g, a, Thing::Shader)),
    f!("deleteTexture", 1, |vm, g, a| delete(vm, g, a, Thing::Texture)),
    f!("isBuffer", 1, Value::Bool(false), |vm, g, a| exists(vm, g, a, Thing::Buffer)),
    f!("isFramebuffer", 1, Value::Bool(false), |vm, g, a| exists(vm, g, a, Thing::Framebuffer)),
    f!("isProgram", 1, Value::Bool(false), |vm, g, a| exists(vm, g, a, Thing::Program)),
    f!("isRenderbuffer", 1, Value::Bool(false), |vm, g, a| exists(vm, g, a, Thing::Renderbuffer)),
    f!("isShader", 1, Value::Bool(false), |vm, g, a| exists(vm, g, a, Thing::Shader)),
    f!("isTexture", 1, Value::Bool(false), |vm, g, a| exists(vm, g, a, Thing::Texture)),
];
/// Those of WebGL 2, some of which extensions of WebGL 1 have too.
const OBJECTS_TWO: &[M] = &[
    f!("createQuery", 0, lost(Thing::Query), |vm, g, _| create(vm, g, Thing::Query)),
    f!("createSampler", 0, lost(Thing::Sampler), |vm, g, _| create(vm, g, Thing::Sampler)),
    f!("createTransformFeedback", 0, lost(Thing::TransformFeedback), |vm, g, _| create(vm, g, Thing::TransformFeedback)),
    f!("createVertexArray", 0, lost(Thing::VertexArray), |vm, g, _| create(vm, g, Thing::VertexArray)),
    f!("deleteQuery", 1, |vm, g, a| delete(vm, g, a, Thing::Query)),
    f!("deleteSampler", 1, |vm, g, a| delete(vm, g, a, Thing::Sampler)),
    f!("deleteSync", 1, |vm, g, a| delete(vm, g, a, Thing::Sync)),
    f!("deleteTransformFeedback", 1, |vm, g, a| delete(vm, g, a, Thing::TransformFeedback)),
    f!("deleteVertexArray", 1, |vm, g, a| delete(vm, g, a, Thing::VertexArray)),
    f!("isQuery", 1, Value::Bool(false), |vm, g, a| exists(vm, g, a, Thing::Query)),
    f!("isSampler", 1, Value::Bool(false), |vm, g, a| exists(vm, g, a, Thing::Sampler)),
    f!("isSync", 1, Value::Bool(false), |vm, g, a| exists(vm, g, a, Thing::Sync)),
    f!("isTransformFeedback", 1, Value::Bool(false), |vm, g, a| exists(vm, g, a, Thing::TransformFeedback)),
    f!("isVertexArray", 1, Value::Bool(false), |vm, g, a| exists(vm, g, a, Thing::VertexArray)),
];

// ---- what the boot code uses ---------------------------------------------

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        M::Fn("glTex", 14, |vm, _, args| run(vm, arg(args, 0), args, Value::Undefined, |vm, g, a| {
            g.changes();
            textures::tex(vm, g, a)
        })),
        M::Fn("glCompressed", 14, |vm, _, args| run(vm, arg(args, 0), args, Value::Undefined, |vm, g, a| {
            g.changes();
            textures::compressed_tex(vm, g, a)
        })),
        // The program of a part of the boot code.
        M::Fn("part", 1, |vm, _, args| {
            let i = vm.to_uint32(arg(args, 0))? as usize;
            // What it defines must not make it run again.
            js(vm).later.retain(|_, p| *p != i);
            let p = &PARTS[i];
            vm.run_internal(p.source, p.url)
        }),
        // Puts constants on a class or object: names with values.
        M::Fn("constants", 2, |vm, _, args| {
            let t = text(vm, args, 1)?;
            let Some(o) = arg(args, 0).as_obj() else { return Ok(Value::Undefined) };
            let key = vm.heap.key("prototype");
            let proto = if vm.is_callable(arg(args, 0)) { vm.get(o, key)?.as_obj() } else { None };
            for (name, v) in t.split_whitespace().filter_map(|c| c.split_once(':')) {
                let v = i64::from_str_radix(v, 16).unwrap_or(0) as f64;
                for o in [Some(o), proto].into_iter().flatten() {
                    vm.constant(o, name, Value::Num(v), E);
                }
            }
            Ok(Value::Undefined)
        }),
        M::Fn("glProtos", 1, |vm, _, args| {
            js(vm).gl_protos = vm.iter_collect(arg(args, 0))?.into_iter().filter_map(|v| v.as_obj()).collect();
            Ok(Value::Undefined)
        }),
        // Gives the methods of a version to a prototype.
        M::Fn("glMethods", 3, |vm, _, args| {
            let (Some(o), two) = (arg(args, 0).as_obj(), vm.truthy(arg(args, 1))) else { return Ok(Value::Undefined) };
            let owner = if two { "WebGL2RenderingContext" } else { "WebGLRenderingContext" };
            for l in [OBJECTS, buffers::ONE, programs::ONE, state::ONE, textures::ONE] {
                define(vm, o, owner, l, None);
            }
            if two || vm.truthy(arg(args, 2)) {
                for l in [OBJECTS_TWO, buffers::TWO, programs::TWO, state::TWO, textures::TWO] {
                    define(vm, o, owner, l, None);
                }
            }
            Ok(Value::Undefined)
        }),
        // `glContext(proto, two, canvas or null, flags, w, h)`: the context
        // and a surface with its picture.
        M::Fn("glContext", 4, |vm, _, args| {
            let node = as_node(vm, arg(args, 2));
            let size = match node {
                Some(n) => canvas::canvas_size(core(vm), n),
                None => (vm.to_uint32(arg(args, 4))?, vm.to_uint32(arg(args, 5))?),
            };
            let flags = vm.to_uint32(arg(args, 3))?;
            let Some(gl) = Gl::new(vm.truthy(arg(args, 1)), node, size, flags) else { return Ok(Value::Null) };
            let surface = canvas::new_surface(vm, node, size, flags & 1 == 0, Some(gl.clone()), rustium_css::gradient::Space::Srgb);
            let proto = arg(args, 0).as_obj();
            let o = vm.new_with(proto, Kind::Platform(HostObject { class: 0, id: 0, data: Some(gl) }));
            vm.keep(Value::Obj(o));
            Ok(Value::Obj(vm.new_array(vec![Value::Obj(o), surface])))
        }),
        // The extensions that a context can have.
        M::Fn("glExtensions", 1, |vm, _, args| {
            let g = context(vm, arg(args, 0))?;
            let l = state::extensions(&g).into_iter().map(|n| vm.new_str(n)).collect();
            Ok(Value::Obj(vm.new_array(l)))
        }),
        M::Fn("glEnable", 2, |vm, _, args| {
            let (g, name) = (context(vm, arg(args, 0))?, text(vm, args, 1)?);
            // Some bring others with them.
            let more = match name.as_str() {
                "WEBGL_multi_draw" => Some("ANGLE_instanced_arrays"),
                "OES_texture_float" => Some("WEBGL_color_buffer_float"),
                "OES_texture_half_float" => Some("EXT_color_buffer_half_float"),
                "WEBGL_color_buffer_float" | "EXT_color_buffer_float" => Some("EXT_float_blend"),
                _ => None,
            };
            let there = state::extensions(&g);
            g.changes();
            for name in more.filter(|n| there.contains(n)).map(String::from).into_iter().chain([name]) {
                if !g.on(&name) {
                    g.on.borrow_mut().push(name);
                }
            }
            Ok(Value::Undefined)
        }),
        // Whether the context is lost; `true` and `false` change that.
        M::Fn("glLost", 1, |vm, _, args| {
            let g = context(vm, arg(args, 0))?;
            match arg(args, 1) {
                Value::Bool(true) if !g.lost.get() => {
                    g.lost.set(true);
                    g.errors.borrow_mut().clear();
                    g.fail(0x9242);
                }
                Value::Bool(false) if g.lost.get() => return Ok(Value::Bool(g.restore())),
                _ => {}
            }
            Ok(Value::Bool(g.lost.get()))
        }),
        // `glWide(context, for the canvas, whether)`
        M::Fn("glWide", 3, |vm, _, args| {
            let g = context(vm, arg(args, 0))?;
            let (i, v) = (vm.truthy(arg(args, 1)), vm.truthy(arg(args, 2)));
            g.st.borrow_mut().wide[i as usize] = v;
            Ok(Value::Undefined)
        }),
        M::Fn("glFail", 2, |vm, _, args| {
            let (g, code) = (context(vm, arg(args, 0))?, vm.to_uint32(arg(args, 1))?);
            g.fail(code);
            Ok(Value::Undefined)
        }),
        M::Fn("glSize", 1, |vm, _, args| {
            let g = context(vm, arg(args, 0))?;
            let (w, h) = g.screen.borrow().size;
            Ok(Value::Obj(vm.new_array(vec![Value::Num(w as f64), Value::Num(h as f64)])))
        }),
    ];
    define(vm, o, "", NATIVES, None);
}
