//! What the classes of WebGPU (`boot/gpu.js`) need: the graphics card
//! (`rustium_gpu`), and canvases that show a texture of it. Descriptions of
//! things come as JSON, commands as numbers.

use super::*;
use crate::js::canvas::{self, Draws};
use rustium_gpu::{Image, News, Op, Shown, Way, Wrong};
use rustium_paint::Bitmap;
use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex};

/// The cards that a page has asked for. Nothing is there until it does.
#[derive(Default)]
pub(crate) struct Gpu(Option<rustium_gpu::Gpu>);

impl Gpu {
    /// Whether answers are still to come.
    pub(crate) fn is_busy(&self) -> bool {
        self.0.as_ref().is_some_and(|g| g.is_busy())
    }
}

/// What a canvas shows that is drawn on with WebGPU.
pub(super) struct Screen {
    node: Option<NodeId>,
    size: Cell<(u32, u32)>,
    /// The texture that the page draws on until the next frame.
    now: RefCell<Option<Shown>>,
    opaque: Cell<bool>,
    drawn: Cell<u32>,
    last: RefCell<Option<Bitmap>>,
    /// Set while that was not painted.
    fresh: Cell<bool>,
}

fn bitmap((w, h): (u32, u32), pixels: Vec<[u8; 4]>) -> Bitmap {
    Bitmap { width: w, height: h, size: (w as f32, h as f32), pixels, vector: None, turned: 0, exact: None, wide: None }
}

impl Screen {
    fn is_empty(&self) -> bool {
        self.now.borrow().is_none()
    }
    /// The page has to ask for a texture again.
    fn expire(&self) {
        if let Some(s) = self.now.take() {
            s.texture.destroy();
        }
    }
}
impl Draws for Screen {
    fn trace(&self, _: &mut dyn FnMut(Value)) {}
    fn expires(&self) -> bool {
        true
    }
    fn resize(&self, size: (u32, u32), _: bool) -> bool {
        self.size.set(size);
        self.last.take();
        self.expire();
        true
    }
    fn drawn(&self) -> u32 {
        self.drawn.get()
    }
    fn read(&self) -> Bitmap {
        match &*self.last.borrow() {
            Some(b) if self.is_empty() => b.clone(),
            _ => self.picture(),
        }
    }
    fn has_changed(&self) -> bool {
        !self.is_empty() || self.fresh.get()
    }
    fn take_changed(&self) -> bool {
        !self.is_empty()
    }
    fn present(&self) -> Bitmap {
        self.fresh.set(false);
        if !self.is_empty() {
            let b = self.picture();
            self.last.replace(Some(b.clone()));
            self.expire();
            return b;
        }
        self.read()
    }
    fn set_shown(&self) {
        // Somebody may look at the page later.
        if self.node.is_some() && !self.is_empty() {
            self.present();
            self.fresh.set(true);
        }
        self.expire();
    }
    fn picture(&self) -> Bitmap {
        let size = self.size.get();
        if size.0 as u64 * size.1 as u64 > canvas::MAX_AREA {
            return bitmap((1, 1), vec![[0; 4]]);
        }
        let pixels = self.now.borrow().as_ref().and_then(|s| s.read(self.opaque.get()));
        match pixels {
            Some(p) if p.len() == size.0 as usize * size.1 as usize => bitmap(size, p),
            _ => bitmap(size, vec![[0; 4]; size.0 as usize * size.1 as usize]),
        }
    }
    fn hand_over(&self) {
        self.expire();
    }
}
/// The object behind a canvas: the class is that of its surface.
struct ScreenData(Rc<Screen>);
impl HostData for ScreenData {
    fn needs(&self, f: &mut dyn FnMut(u32)) {
        self.0.node.iter().for_each(|n| f(n.0));
    }
}

fn gpu(vm: &mut Vm) -> Res<&mut rustium_gpu::Gpu> {
    if core(vm).gpu.0.is_none() {
        return Err(vm.type_error("There is no graphics card."));
    }
    Ok(core(vm).gpu.0.as_mut().expect("a card"))
}
/// What the boot code should have seen to.
fn wrong(vm: &mut Vm, e: String) -> Value {
    vm.type_error(e)
}
/// The number of something new, or of nothing if the device is gone.
fn number_of(vm: &mut Vm, r: Result<u32, Wrong>) -> Res {
    match r {
        Ok(id) => Ok(Value::Num(id as f64)),
        Err(None) => Ok(Value::Num(gpu(vm)?.nothing() as f64)),
        Err(Some(e)) => Err(wrong(vm, e)),
    }
}
fn some(v: f64) -> Option<u64> {
    (v >= 0.0).then_some(v as u64)
}

/// `gpuImage(device, json, picture, w, h, x, y, how)`: a picture of the page to
/// a texture, or with no JSON to one of its own. The bits of `how` say to turn
/// it over, to multiply colours, to widen them, and that it is a video.
fn image(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let device = vm.to_uint32(arg(args, 0))?;
    let json = if arg(args, 1).is_nullish() { None } else { Some(text(vm, args, 1)?) };
    let from = arg(args, 2);
    let how = vm.to_uint32(arg(args, 7))?;
    let (size, rgba, clean) = if !arg(args, 3).is_nullish() {
        let size = (vm.to_uint32(arg(args, 3))?, vm.to_uint32(arg(args, 4))?);
        (size, Arc::new(vm.view_bytes(from).unwrap_or_default().as_chunks::<4>().0.to_vec()), true)
    } else {
        let Some((b, clean)) = canvas::image_source(vm, from, false)? else {
            return Err(dom_error(vm, "InvalidStateError", "The picture has not loaded."));
        };
        let b = canvas::in_pixels(vm, b, from);
        ((b.width, b.height), crate::fetcher::exact_pixels(&b), clean)
    };
    if !clean {
        return Err(dom_error(vm, "SecurityError", "The picture is from another origin."));
    }
    let origin = (vm.to_uint32(arg(args, 5))?, vm.to_uint32(arg(args, 6))?);
    let i = Image { size, rgba: &rgba };
    let g = gpu(vm)?;
    let Some(json) = json else {
        let r = g.external(device, String::new(), &i, how & 4 != 0);
        return number_of(vm, r);
    };
    match g.write_image(device, &json, &i, Way { origin, flip: how & 1 != 0, multiply: how & 2 != 0, wide: how & 4 != 0 }) {
        Ok(true) => Ok(Value::Undefined),
        Ok(false) => Err(dom_error(vm, "OperationError", "The part to copy reaches outside of the picture.")),
        Err(None) => Ok(Value::Undefined),
        Err(Some(e)) => Err(wrong(vm, e)),
    }
}

/// What is new, as a list whose first number says what it is.
fn take(vm: &mut Vm) -> Res {
    let Some(news) = gpu(vm)?.take() else { return Ok(Value::Null) };
    let n = |v: u32| Value::Num(v as f64);
    let l = match news {
        News::Adapter(ask, None) => vec![n(0), n(ask)],
        News::Adapter(ask, Some((id, json))) => vec![n(0), n(ask), n(id), string(vm, json)?],
        News::Device(ask, Ok((id, _, json))) => vec![n(1), n(ask), n(id), string(vm, json)?],
        News::Device(ask, Err(e)) => vec![n(1), n(ask), n(0), string(vm, e)?],
        News::Error(id, kind, text) => vec![n(2), n(id), string(vm, kind)?, string(vm, text)?],
        News::Lost(id, wanted, text) => vec![n(3), n(id), Value::Bool(wanted), string(vm, text)?],
        News::Done(ask, Ok(())) => vec![n(4), n(ask), Value::Null],
        News::Done(ask, Err(e)) => vec![n(4), n(ask), string(vm, e)?],
        News::Pipeline(ask, Ok(id)) => vec![n(5), n(ask), n(id)],
        News::Pipeline(ask, Err((page, e))) => vec![n(5), n(ask), n(0), Value::Bool(page), string(vm, e)?],
    };
    Ok(Value::Obj(vm.new_array(l)))
}

/// Commands that give nothing back.
macro_rules! told {
    ($vm:ident, $e:expr) => {
        match $e {
            Ok(_) => Ok(Value::Undefined),
            // Nothing happens with a device that is gone.
            Err(None) => Ok(Value::Undefined),
            Err(Some(e)) => Err(wrong($vm, e)),
        }
    };
}
/// Those that give the number of something new.
macro_rules! made {
    ($vm:ident, $e:expr) => {{
        let r = $e;
        number_of($vm, r)
    }};
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        // Begins, and gives the number under which news come.
        M::Fn("gpuBegin", 0, |vm, _, _| {
            js(vm).next_id += 1;
            let id = js(vm).next_id;
            let core = core(vm);
            let tell = Mutex::new(capture::teller(core, id));
            core.gpu.0 = Some(rustium_gpu::Gpu::new(Arc::new(move || (tell.lock().unwrap_or_else(|e| e.into_inner()))())));
            Ok(Value::Num(id as f64))
        }),
        // What the shading language can do besides the basics, and the limits
        // of devices that ask for nothing.
        M::Fn("gpuWords", 0, |vm, _, _| {
            let l = rustium_gpu::language().into_iter().map(|w| vm.new_str(w)).collect();
            Ok(Value::Obj(vm.new_array(l)))
        }),
        M::Fn("gpuLimits", 0, |vm, _, _| string(vm, rustium_gpu::usual_limits())),
        M::Fn("gpuTake", 0, |vm, _, _| take(vm)),
        M::Fn("gpuFind", 3, |vm, _, args| {
            let (ask, power, fallback) = (vm.to_uint32(arg(args, 0))?, text(vm, args, 1)?, vm.truthy(arg(args, 2)));
            gpu(vm)?.find(ask, &power, fallback);
            Ok(Value::Undefined)
        }),
        M::Fn("gpuOpen", 3, |vm, _, args| {
            let (ask, adapter, json) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))?, text(vm, args, 2)?);
            told!(vm, gpu(vm)?.open(ask, adapter, &json))
        }),
        // `gpuMake(kind, on, json, ask)`: with `ask`, it is told later.
        M::Fn("gpuMake", 3, |vm, _, args| {
            let (kind, on, json) = (text(vm, args, 0)?, vm.to_uint32(arg(args, 1))?, text(vm, args, 2)?);
            if !arg(args, 3).is_undefined() {
                let ask = vm.to_uint32(arg(args, 3))?;
                return told!(vm, gpu(vm)?.make_later(ask, &kind, on, &json));
            }
            let g = gpu(vm)?;
            made!(vm, match &*kind {
                "computePass" => g.begin_compute(on, &json),
                "renderPass" => g.begin_render(on, &json),
                "finish" => g.finish(on, &json),
                _ => g.make(&kind, on, &json),
            })
        }),
        M::Fn("gpuDrop", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            gpu(vm)?.drop_thing(id);
            Ok(Value::Undefined)
        }),
        M::Fn("gpuDestroy", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            gpu(vm)?.destroy(id);
            Ok(Value::Undefined)
        }),
        M::Fn("gpuLayout", 2, |vm, _, args| {
            let (id, i) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))?);
            made!(vm, gpu(vm)?.layout_of(id, i))
        }),
        // What the compiler said, six values for each message.
        M::Fn("gpuMessages", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let l = match gpu(vm)?.messages(id) {
                Ok(l) => l,
                Err(_) => Vec::new(),
            };
            let mut out = Vec::new();
            for (kind, at, message) in l {
                out.push(string(vm, message)?);
                out.push(string(vm, kind)?);
                out.extend(at.map(|n| Value::Num(n as f64)));
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        M::Fn("gpuPush", 2, |vm, _, args| {
            let (id, filter) = (vm.to_uint32(arg(args, 0))?, text(vm, args, 1)?);
            told!(vm, gpu(vm)?.push_scope(id, &filter))
        }),
        // Kind and text of an error, `null` if there was none, or nothing if
        // there was no scope.
        M::Fn("gpuPop", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            Ok(match gpu(vm)?.pop_scope(id) {
                Err(Some(_)) => Value::Undefined,
                Ok(None) | Err(None) => Value::Null,
                Ok(Some((kind, e))) => {
                    let l = vec![string(vm, kind)?, string(vm, e)?];
                    Value::Obj(vm.new_array(l))
                }
            })
        }),
        // `gpuMap(ask, device, buffer, mode, offset, size)`.
        M::Fn("gpuMap", 6, |vm, _, args| {
            let mut n = [0.0; 6];
            for (i, n) in n.iter_mut().enumerate() {
                *n = number(vm, args, i)?;
            }
            told!(vm, gpu(vm)?.map(n[0] as u32, n[1] as u32, n[2] as u32, n[3] as u32, n[4] as u64, some(n[5])))
        }),
        // The bytes of a part of a buffer, or nothing if they cannot be had.
        M::Fn("gpuMapped", 3, |vm, _, args| {
            let (id, from, size) = (vm.to_uint32(arg(args, 0))?, number(vm, args, 1)?, number(vm, args, 2)?);
            Ok(match gpu(vm)?.mapped(id, from as u64, some(size)) {
                Ok(b) => Value::Obj(vm.new_buffer(b)),
                Err(_) => Value::Null,
            })
        }),
        // Whether scripts may hand over a buffer.
        M::Fn("gpuPin", 2, |vm, _, args| {
            let on = vm.truthy(arg(args, 1));
            vm.pin_buffer(arg(args, 0), on);
            Ok(Value::Undefined)
        }),
        M::Fn("gpuPut", 3, |vm, _, args| {
            let (id, at, data) = (vm.to_uint32(arg(args, 0))?, number(vm, args, 1)?, vm.view_bytes(arg(args, 2)).unwrap_or_default());
            let _ = gpu(vm)?.put_mapped(id, at as u64, &data);
            Ok(Value::Undefined)
        }),
        M::Fn("gpuUnmap", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            told!(vm, gpu(vm)?.unmap(id))
        }),
        M::Fn("gpuSubmit", 2, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let l = ids(vm, arg(args, 1))?;
            told!(vm, gpu(vm)?.submit(id, &l))
        }),
        // Something is wrong that only the boot code knows of.
        M::Fn("gpuComplain", 2, |vm, _, args| {
            let (id, e) = (vm.to_uint32(arg(args, 0))?, text(vm, args, 1)?);
            told!(vm, gpu(vm)?.complain(id, e))
        }),
        M::Fn("gpuDone", 2, |vm, _, args| {
            let (ask, id) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))?);
            told!(vm, gpu(vm)?.when_done(ask, id))
        }),
        // `gpuWrite(device, buffer, offset, bytes)`, or with JSON for a
        // texture `gpuWrite(device, json, null, bytes)`.
        M::Fn("gpuWrite", 4, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let data = vm.view_bytes(arg(args, 3)).unwrap_or_default();
            if arg(args, 2).is_nullish() {
                let json = text(vm, args, 1)?;
                return told!(vm, gpu(vm)?.write_texture(id, &json, &data));
            }
            let (to, at) = (vm.to_uint32(arg(args, 1))?, number(vm, args, 2)?);
            told!(vm, gpu(vm)?.write_buffer(id, to, at as u64, &data))
        }),
        M::Fn("gpuImage", 3, image),
        // `gpuEncode(what, on, numbers or JSON)`.
        M::Fn("gpuEncode", 3, |vm, _, args| {
            let (op, on) = (text(vm, args, 0)?, vm.to_uint32(arg(args, 1))?);
            if arg(args, 2).as_obj().is_some() {
                let mut l = Vec::new();
                for v in vm.iter_collect(arg(args, 2))? {
                    l.push(vm.to_number(v)?);
                }
                return told!(vm, gpu(vm)?.encode(&op, on, &l));
            }
            let json = text(vm, args, 2)?;
            told!(vm, gpu(vm)?.copy(&op, on, &json))
        }),
        // `gpuMark(on, text or null, whether it begins a group)`.
        M::Fn("gpuMark", 3, |vm, _, args| {
            let (on, group) = (vm.to_uint32(arg(args, 0))?, vm.truthy(arg(args, 2)));
            let t = if arg(args, 1).is_nullish() { None } else { Some(text(vm, args, 1)?) };
            told!(vm, gpu(vm)?.mark(on, t.as_deref(), group))
        }),
        M::Fn("gpuEnd", 1, |vm, _, args| {
            let on = vm.to_uint32(arg(args, 0))?;
            gpu(vm)?.end(on);
            Ok(Value::Undefined)
        }),
        // `gpuGroup(on, index, group or 0, offsets)`.
        M::Fn("gpuGroup", 4, |vm, _, args| {
            let (on, i, g) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))?, vm.to_uint32(arg(args, 2))?);
            let l = if arg(args, 3).is_nullish() { Vec::new() } else { ids(vm, arg(args, 3))? };
            told!(vm, gpu(vm)?.set_group(on, i, (g != 0).then_some(g), &l))
        }),
        M::Fn("gpuImmediates", 3, |vm, _, args| {
            let (on, at, data) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))?, vm.view_bytes(arg(args, 2)).unwrap_or_default());
            gpu(vm)?.set_immediates(on, at, &data);
            Ok(Value::Undefined)
        }),
        M::Fn("gpuBundles", 2, |vm, _, args| {
            let on = vm.to_uint32(arg(args, 0))?;
            let l = ids(vm, arg(args, 1))?;
            told!(vm, gpu(vm)?.run_bundles(on, &l))
        }),
        // `gpuDraw(on, command, up to six numbers)`.
        M::Fn("gpuDraw", 2, |vm, _, args| {
            let (on, op) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))?);
            let mut n = [0.0; 6];
            for (n, v) in n.iter_mut().zip(args.iter().skip(2)) {
                *n = vm.to_number(*v)?;
            }
            let Some(op) = Op::of(op) else { return Ok(Value::Undefined) };
            told!(vm, gpu(vm)?.draw(on, op, n))
        }),
        // The surface of a canvas, and what it shows: `gpuScreen(canvas or
        // null, w, h)`.
        M::Fn("gpuScreen", 3, |vm, _, args| {
            let node = as_node(vm, arg(args, 0));
            let size = match node {
                Some(n) => canvas::canvas_size(core(vm), n),
                None => (vm.to_uint32(arg(args, 1))?, vm.to_uint32(arg(args, 2))?),
            };
            let s = Rc::new(Screen { node, size: Cell::new(size), now: RefCell::default(), opaque: Cell::new(true), drawn: Cell::new(0), last: RefCell::default(), fresh: Cell::new(false) });
            let surface = canvas::new_surface(vm, node, size, false, Some(s.clone()), rustium_css::gradient::Space::Srgb);
            let o = Value::Obj(new_object(vm, 0, 0, Some(Rc::new(ScreenData(s)))));
            vm.keep(o);
            Ok(Value::Obj(vm.new_array(vec![surface, o])))
        }),
        // Whether the texture that was given to a screen is still in use.
        M::Fn("gpuShows", 1, |vm, _, args| {
            let s = host_data::<ScreenData>(vm, arg(args, 0))?;
            Ok(Value::Bool(!s.0.is_empty()))
        }),
        // `gpuShow(screen, device, texture, opaque)`; without a device, it
        // shows nothing any more.
        M::Fn("gpuShow", 4, |vm, _, args| {
            let s = host_data::<ScreenData>(vm, arg(args, 0))?.0.clone();
            let (device, texture, opaque) = (vm.to_uint32(arg(args, 1))?, vm.to_uint32(arg(args, 2))?, vm.truthy(arg(args, 3)));
            s.expire();
            if device == 0 {
                s.last.take();
            } else {
                *s.now.borrow_mut() = Shown::new(gpu(vm)?, device, texture).ok();
            }
            s.opaque.set(opaque);
            s.drawn.set(s.drawn.get() + 1);
            if s.node.is_some() {
                core(vm).canvas_changed = true;
            } else {
                js(vm).drawn = true;
            }
            Ok(Value::Undefined)
        }),
    ];
    define(vm, o, "", NATIVES, None);
}

/// A list of numbers.
fn ids(vm: &mut Vm, l: Value) -> Res<Vec<u32>> {
    let mut out = Vec::new();
    for v in vm.iter_collect(l)? {
        out.push(vm.to_uint32(v)?);
    }
    Ok(out)
}
