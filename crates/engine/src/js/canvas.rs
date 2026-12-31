//! `<canvas>` with a 2D context, and `ImageBitmap` (HTML Standard §4.12.5).

use super::classes as c;
use super::*;
use rustium_css::cssom;
use rustium_css::gradient::Space;
use rustium_css::properties::{apply, ApplyContext};
use rustium_css::style::TextStyle;
use rustium_css::tokenizer::{tokenize, Token};
use rustium_css::values::Cursor;
use rustium_css::{Color, ComputedStyle};
use rustium_layout::PageUnits;
use rustium_paint::context2d::{Align, Baseline, Context2d, Fill, Gradient, GradientKind, Path2d, Pattern};
use image::ImageEncoder;
use rustium_paint::spaces;
use rustium_paint::{Bitmap, Exact, Matrix, Operator};
use std::cell::{Cell, RefCell};

/// Larger canvases stay blank, as pages could otherwise use up all memory.
pub(super) const MAX_AREA: u64 = 1 << 27;

/// A drawing surface: that of a canvas element, or one without an element.
pub(crate) struct Surface {
    context: RefCell<Context2d>,
    node: Option<NodeId>,
    size: Cell<(u32, u32)>,
    /// The gradients and patterns that are in use, along with the saved ones.
    styles: RefCell<Vec<[Value; 2]>>,
    /// How text is written, along with what was saved.
    looks: RefCell<Vec<Look>>,
    changed: Cell<bool>,
    /// How often it did.
    count: Cell<u32>,
    /// What draws the picture instead of the 2D context.
    gl: Option<Rc<dyn Draws>>,
}
/// The attributes of a context that are about text (`CanvasTextDrawingStyles`).
#[derive(Clone)]
struct Look {
    font: Rc<str>,
    /// The style that the font alone makes.
    base: Rc<TextStyle>,
    letter: Rc<str>,
    word: Rc<str>,
    kerning: Rc<str>,
    stretch: Rc<str>,
    caps: Rc<str>,
    rendering: Rc<str>,
    lang: Rc<str>,
    direction: Rc<str>,
}
impl Look {
    fn part(&mut self, name: &str) -> Option<&mut Rc<str>> {
        Some(match name {
            "letterSpacing" => &mut self.letter,
            "wordSpacing" => &mut self.word,
            "fontKerning" => &mut self.kerning,
            "fontStretch" => &mut self.stretch,
            "fontVariantCaps" => &mut self.caps,
            "textRendering" => &mut self.rendering,
            "lang" => &mut self.lang,
            "direction" => &mut self.direction,
            _ => return None,
        })
    }
    fn new() -> Look {
        Look {
            font: "10px sans-serif".into(),
            base: default_text(),
            letter: "0px".into(),
            word: "0px".into(),
            kerning: "auto".into(),
            stretch: "normal".into(),
            caps: "normal".into(),
            rendering: "auto".into(),
            lang: "inherit".into(),
            direction: "inherit".into(),
        }
    }
}
/// Something else than a 2D context that makes the picture of a canvas.
pub(super) trait Draws {
    fn trace(&self, f: &mut dyn FnMut(Value));
    /// Returns whether that clears it.
    fn resize(&self, size: (u32, u32), same: bool) -> bool;
    /// Whether each frame has a picture of its own, even when nobody sees it.
    fn expires(&self) -> bool {
        false
    }
    /// How often it drew something.
    fn drawn(&self) -> u32;
    /// What was drawn last.
    fn read(&self) -> Bitmap;
    fn has_changed(&self) -> bool;
    fn take_changed(&self) -> bool;
    /// The picture for showing it, after which it is cleared.
    fn present(&self) -> Bitmap;
    fn set_shown(&self);
    /// The picture as it is now.
    fn picture(&self) -> Bitmap;
    /// The picture goes to somebody else, and a clear one takes its place.
    fn hand_over(&self);
}
impl HostData for Surface {
    fn trace(&self, f: &mut dyn FnMut(Value)) {
        if let Some(g) = &self.gl {
            g.trace(f);
        }
        self.styles.borrow().iter().flatten().for_each(|v| f(*v));
    }
    fn needs(&self, f: &mut dyn FnMut(u32)) {
        self.node.iter().for_each(|n| f(n.0));
    }
}
struct GradientData(Rc<Gradient>);
impl HostData for GradientData {}
struct PatternData(Rc<Pattern>, bool);
impl HostData for PatternData {}
struct PathData(RefCell<Path2d>);
impl HostData for PathData {}
/// The pixels, and whether they may be read.
struct BitmapData(RefCell<Option<Rc<Bitmap>>>, bool);
impl HostData for BitmapData {}

fn default_text() -> Rc<TextStyle> {
    let mut t = ComputedStyle::default().text.as_ref().clone();
    t.font_size = 10.0;
    t.font_family = Rc::from([Rc::from("sans-serif")]);
    Rc::new(t)
}

fn blank(size: (u32, u32), opaque: bool) -> Context2d {
    let (w, h) = if size.0 as u64 * size.1 as u64 > MAX_AREA { (1, 1) } else { size };
    Context2d::new(w, h, default_text(), opaque)
}

thread_local! {
    /// How many bytes of pixels were made since somebody has looked for lost
    /// canvases.
    pub(super) static MADE: Cell<u64> = const { Cell::new(0) };
}
fn made(size: (u32, u32)) {
    MADE.set(MADE.get() + size.0 as u64 * size.1 as u64 * 4);
}

impl Surface {
    pub fn resize(&self, size: (u32, u32)) {
        made(size);
        if let Some(g) = &self.gl {
            let same = self.size.replace(size) == size;
            if !g.resize(size, same) {
                return;
            }
            self.changed.set(true);
            self.count.set(self.count.get() + self.count.get().min(1));
            return;
        }
        let mut c = self.context.borrow_mut();
        *c = blank(size, c.opaque).with_space(c.space).with_depth(c.is_deep());
        self.size.set(size);
        *self.styles.borrow_mut() = vec![[Value::Undefined; 2]];
        *self.looks.borrow_mut() = vec![Look::new()];
        self.changed.set(true);
        self.count.set(self.count.get() + self.count.get().min(1));
    }
    /// How often it was drawn on. Making an empty one larger does not count.
    pub fn changes(&self) -> u32 {
        self.count.get() + self.gl.as_ref().map_or(0, |g| g.drawn())
    }
    /// What was drawn last with WebGL, and whether it may be read.
    pub fn shown(&self) -> Option<(Rc<Bitmap>, bool)> {
        let g = self.gl.as_ref()?;
        Some((Rc::new(g.read()), self.context.borrow().clean))
    }
    /// The pixels, if they changed since the last time.
    pub fn take_changes(&self) -> Option<Bitmap> {
        if let Some(g) = &self.gl {
            return (self.changed.replace(false) || g.has_changed()).then(|| g.present());
        }
        self.changed.replace(false).then(|| self.context.borrow().bitmap())
    }
    pub fn expires(&self) -> bool {
        self.gl.as_ref().is_some_and(|g| g.expires())
    }
    /// Counts a picture of WebGL as shown, though nothing was painted.
    pub fn show(&self) {
        if let Some(g) = self.gl.as_ref().filter(|g| self.changed.get() || g.has_changed()) {
            g.set_shown();
        }
    }
    fn picture(&self) -> Bitmap {
        self.gl.as_ref().map_or_else(|| self.context.borrow().bitmap(), |g| g.picture())
    }
}

/// The size that the attributes of a canvas ask for.
pub(crate) fn canvas_size(core: &Core, n: NodeId) -> (u32, u32) {
    let side = |name: &str, d: u32| {
        core.doc.attr(n, name).and_then(html::parse_int).filter(|i| *i >= 0).map_or(d, |v| v as u32)
    };
    (side("width", 300), side("height", 150))
}

fn surface(vm: &mut Vm, this: Value) -> Res<Rc<Surface>> {
    host_data::<Surface>(vm, this)
}
/// Notes that a surface was drawn on.
fn drawn(vm: &mut Vm, s: &Surface) {
    s.changed.set(true);
    s.count.set(s.count.get() + 1);
    if s.node.is_some() {
        core(vm).canvas_changed = true;
    } else {
        js(vm).drawn = true;
    }
}

/// All arguments as numbers, or nothing if one is not finite.
fn numbers<const N: usize>(vm: &mut Vm, args: &[Value], from: usize) -> Res<Option<[f32; N]>> {
    let mut out = [0.0; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = number(vm, args, from + i)? as f32;
    }
    Ok(out.iter().all(|v| v.is_finite()).then_some(out))
}

/// Colours as canvases write them.
fn color_text(c: Color) -> String {
    if c.a == 255 && c.exact.is_none() {
        format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
    } else {
        cssom::color(c)
    }
}
fn parse_color(vm: &mut Vm, s: &Surface, text: &str) -> Option<Color> {
    let mut tokens = tokenize(text);
    let relative = rustium_css::color::is_relative(&tokens);
    if tokens.len() > 1 && tokens.iter().any(|t| t.is_ident("currentcolor")) {
        let core = core(vm);
        let now = s.node.and_then(|n| super::css::style_of(core, n, None)).map_or(Color::BLACK, |s| s.text.color);
        let now = tokenize(&cssom::color(now));
        tokens = tokens.iter().flat_map(|t| if t.is_ident("currentcolor") { now.clone() } else { vec![t.clone()] }).collect();
    }
    let mut cursor = Cursor::new(&tokens, Default::default());
    let found = cursor.color().filter(|_| cursor.done())?;
    if s.node.is_none() && relative {
        return None;
    }
    Some(found.unwrap_or_else(|| {
        let core = core(vm);
        s.node.and_then(|n| super::css::style_of(core, n, None)).map_or(Color::BLACK, |s| s.text.color)
    }))
}

/// A transform from six arguments or an object like a `DOMMatrix`.
fn matrix_arg(vm: &mut Vm, args: &[Value], i: usize) -> Res<Option<Matrix>> {
    let v = arg(args, i);
    if v.is_nullish() {
        return Ok(Some(Matrix::IDENTITY));
    }
    if v.as_obj().is_none() {
        return Ok(numbers::<6>(vm, args, i)?.map(Matrix));
    }
    let mut m = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    for (k, names) in [["a", "m11"], ["b", "m12"], ["c", "m21"], ["d", "m22"], ["e", "m41"], ["f", "m42"]].iter().enumerate() {
        let mut given: Option<f64> = None;
        for name in names {
            let x = member(vm, v, name)?;
            if x.is_undefined() {
                continue;
            }
            let x = vm.to_number(x)?;
            if given.is_some_and(|g| g != x && !(g.is_nan() && x.is_nan())) {
                return Err(vm.type_error(format!("The '{}' and '{}' properties are not the same.", names[0], names[1])));
            }
            given = Some(x);
            m[k] = x as f32;
        }
    }
    Ok(m.iter().all(|v| v.is_finite()).then_some(Matrix(m)))
}

fn invalid_state(vm: &mut Vm, message: &str) -> Value {
    let what = call_context(vm);
    dom_error(vm, "InvalidStateError", format!("{what}: {message}"))
}

// ---- where images come from --------------------------------------------

/// The pixels of anything that can be drawn, and whether scripts may see
/// them. There are none while an image is still loading.
pub(super) fn image_source(vm: &mut Vm, v: Value, styled: bool) -> Res<Option<(Rc<Bitmap>, bool)>> {
    if let Some(n) = as_node(vm, v) {
        let core_ = core(vm);
        let e = core_.doc.element(n);
        if e.is_some_and(|e| e.is_html("canvas")) {
            let size = canvas_size(core_, n);
            if size.0 == 0 || size.1 == 0 {
                return Err(invalid_state(vm, "The image argument is a canvas element with a width or height of 0."));
            }
            return Ok(Some(match core_.canvases.get(&n) {
                Some(s) => (Rc::new(s.picture()), s.context.borrow().clean),
                None => (Rc::new(blank(size, false).bitmap()), true),
            }));
        }
        if let Some(e) = e.filter(|e| e.is_html("img") || e.is_html("image")) {
            // One that is about to show something else has nothing for now.
            if e.wanted.as_ref().is_some_and(|w| w.due) {
                return Ok(None);
            }
            let Some(src) = e.current_src.as_deref() else { return Ok(None) };
            let Some(b) = core_.res.images.get(src).cloned() else {
                if core_.image_failed(src) {
                    return Err(invalid_state(vm, "The HTMLImageElement provided is in the 'broken' state."));
                }
                return Ok(None);
            };
            let clean = core_.images.get(src).is_none_or(|i| i.clean);
            let plain = styled && b.turned > 1 && core_.styles.get(n).is_some_and(|s| rustium_layout::is_plain(s));
            return Ok(Some((if plain { Rc::new(b.unturned()) } else { b }, clean)));
        }
        if e.is_some_and(|e| e.is_html("video")) {
            return Ok(core_.video_picture(n));
        }
        // An image in a drawing, by the address it has there.
        if let Some(e) = e.filter(|e| e.name == "image") {
            let Some(href) = rustium_paint::href(e) else { return Ok(None) };
            let Some(b) = core_.res.images.get(href).cloned() else {
                if core_.image_failed(href) {
                    return Err(invalid_state(vm, "The SVGImageElement provided is in the 'broken' state."));
                }
                return Ok(None);
            };
            // Others may have asked for it with their word that it can be read.
            let own = e.attr("crossorigin").is_some() || core_.resolve(href).is_ok_and(|u| u.origin() == core_.origin);
            let clean = core_.images.get(href).is_none_or(|i| i.clean && (own || i.cors == crate::core::Cors::No));
            return Ok(Some((b, clean)));
        }
    } else if let Ok(s) = host_data::<Surface>(vm, v) {
        if s.size.get().0 == 0 || s.size.get().1 == 0 {
            return Err(invalid_state(vm, "The image argument is a canvas element with a width or height of 0."));
        }
        let (b, clean) = (Rc::new(s.picture()), s.context.borrow().clean);
        if b.width == 0 || b.height == 0 {
            return Err(invalid_state(vm, "The image argument is a canvas element with a width or height of 0."));
        }
        return Ok(Some((b, clean)));
    } else if let Ok(b) = host_data::<BitmapData>(vm, v) {
        return match &*b.0.borrow() {
            Some(p) => Ok(Some((p.clone(), b.1))),
            None => Err(invalid_state(vm, "The image source is detached.")),
        };
    }
    let what = call_context(vm);
    Err(vm.type_error(format!(
        "{what}: The provided value is not of type '(CSSImageValue or HTMLCanvasElement or HTMLImageElement or HTMLVideoElement or ImageBitmap or OffscreenCanvas or SVGImageElement or VideoFrame)'."
    )))
}

/// The same with one pixel for each CSS pixel, which only matters for SVG.
/// The element can say how large that is; without that, those without a size
/// of their own have none.
pub(super) fn in_pixels(vm: &mut Vm, b: Rc<Bitmap>, from: Value) -> Rc<Bitmap> {
    let Some(v) = &b.vector else { return b };
    let own = |name: &str| {
        let n = as_node(vm, from)?;
        core(vm).doc.element(n)?.attr(name)?.trim().parse::<u32>().ok()
    };
    let mut own = own;
    if let (Some(w), Some(h)) = (own("width"), own("height")) {
        return b.drawn_at(w, h).unwrap_or(b);
    }
    if v.width.is_none() || v.height.is_none() {
        return Rc::new(Bitmap { width: 0, height: 0, size: (0.0, 0.0), pixels: Vec::new(), vector: None, turned: 0, exact: None, wide: None });
    }
    b.drawn_at(b.size.0.round() as u32, b.size.1.round() as u32).unwrap_or(b)
}
fn draw_image(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let s = surface(vm, this)?;
    let Some((b, clean)) = image_source(vm, arg(args, 0), true)? else { return Ok(Value::Undefined) };
    let b = {
        let c = s.context.borrow();
        b.within((c.canvas.width as f32, c.canvas.height as f32)).unwrap_or(b)
    };
    // SVG images are drawn at their natural size, whatever their resolution.
    let (w, h) = b.size;
    let (from, to) = match args.len() {
        3 | 4 => match numbers::<2>(vm, args, 1)? {
            Some([x, y]) => ([0.0, 0.0, w, h], [x, y, w, h]),
            None => return Ok(Value::Undefined),
        },
        5..=8 => match numbers::<4>(vm, args, 1)? {
            Some(to) => ([0.0, 0.0, w, h], to),
            None => return Ok(Value::Undefined),
        },
        9.. => match numbers::<8>(vm, args, 1)? {
            Some([a, b, c, d, e, f, g, h]) => ([a, b, c, d], [e, f, g, h]),
            None => return Ok(Value::Undefined),
        },
        n => {
            let what = call_context(vm);
            return Err(vm.type_error(format!("{what}: Valid arities are: [3, 5, 9], but {n} arguments provided.")));
        }
    };
    let (kx, ky) = (b.width as f32 / w.max(1e-6), b.height as f32 / h.max(1e-6));
    {
        let mut c = s.context.borrow_mut();
        let b = if c.space == Space::Srgb { b } else { crate::fetcher::with_wide(b) };
        c.draw_image(&b, [from[0] * kx, from[1] * ky, from[2] * kx, from[3] * ky], to);
        c.clean &= clean;
    }
    drawn(vm, &s);
    Ok(Value::Undefined)
}

// ---- attributes --------------------------------------------------------

fn get_style(vm: &mut Vm, this: Value, stroke: bool) -> Res {
    let s = surface(vm, this)?;
    let v = s.styles.borrow().last().map_or(Value::Undefined, |v| v[stroke as usize]);
    if v.as_obj().is_some() {
        return Ok(v);
    }
    let text = {
        let c = s.context.borrow();
        match if stroke { &c.state.stroke } else { &c.state.fill } {
            Fill::Color(c) => color_text(*c),
            _ => String::new(),
        }
    };
    string(vm, text)
}
fn set_style(vm: &mut Vm, this: Value, args: &[Value], stroke: bool) -> Res {
    let s = surface(vm, this)?;
    let v = arg(args, 0);
    let (fill, kept) = if let Ok(g) = host_data::<GradientData>(vm, v) {
        (Fill::Gradient(g.0.clone()), v)
    } else if let Ok(p) = host_data::<PatternData>(vm, v) {
        s.context.borrow_mut().clean &= p.1;
        (Fill::Pattern(p.0.clone()), v)
    } else {
        let text = vm.to_text(v)?;
        match parse_color(vm, &s, &text) {
            Some(c) => (Fill::Color(c), Value::Undefined),
            None => return Ok(Value::Undefined),
        }
    };
    if let Some(l) = s.styles.borrow_mut().last_mut() {
        l[stroke as usize] = kept;
    }
    let mut c = s.context.borrow_mut();
    *(if stroke { &mut c.state.stroke } else { &mut c.state.fill }) = fill;
    Ok(Value::Undefined)
}

fn set_font(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let s = surface(vm, this)?;
    let value = text(vm, args, 0)?;
    if s.looks.borrow().last().is_some_and(|l| *l.font == *value) {
        return Ok(Value::Undefined);
    }
    let tokens = tokenize(&value);
    let core_ = core(vm);
    // The styles around it only matter if the size is relative.
    let relative = !value.contains("px") || value.contains('(');
    let parent = s.node.and_then(|n| if relative { super::css::style_of(core_, n, None) } else { core_.styles.get(n).cloned() });
    let root = core_.doc.document_element().filter(|_| relative).and_then(|n| super::css::style_of(core_, n, None));
    let root_font_size = root.map_or(16.0, |s| s.text.font_size);
    let parent = parent.unwrap_or_else(|| {
        let mut s = ComputedStyle::default();
        s.text_mut().font_size = 10.0;
        Rc::new(s)
    });
    let mut style = ComputedStyle::default();
    let done = {
        let mut fonts = core_.env.fonts.borrow_mut();
        let units = PageUnits::new(&mut fonts);
        let cx = ApplyContext { parent: &parent, root_font_size, viewport: core_.viewport, fonts: &units, sibling: (1, 1), is_root: false, element: None };
        !matches!(value.trim(), "inherit" | "initial" | "unset" | "revert") && apply(&mut style, "font", &tokens, &cx).is_some()
    };
    if !done {
        return Ok(Value::Undefined);
    }
    let t = &style.text;
    let mut name = String::new();
    if t.italic {
        name.push_str("italic ");
    }
    if t.font_options.small_caps != rustium_css::style::SmallCaps::None {
        name.push_str("small-caps ");
    }
    match t.font_weight {
        400.0 => {}
        700.0 => name.push_str("bold "),
        w => name.push_str(&format!("{} ", cssom::num(w))),
    }
    name.push_str(&format!("{}px {}", cssom::num(t.font_size), rustium_css::fonts::families_text(&t.font_family)));
    if let Some(l) = s.looks.borrow_mut().last_mut() {
        (l.font, l.base) = (name.into(), style.text.clone());
    }
    write_like(vm, &s);
    Ok(Value::Undefined)
}

/// Makes text look as the attributes say.
fn write_like(vm: &mut Vm, s: &Surface) {
    let Some(l) = s.looks.borrow().last().cloned() else { return };
    let core_ = core(vm);
    let around = s.node.filter(|_| &*l.lang == "inherit" || &*l.direction == "inherit").and_then(|n| super::css::style_of(core_, n, None));
    let mut style = ComputedStyle { text: l.base.clone(), ..ComputedStyle::default() };
    {
        let parent = style.clone();
        let mut fonts = core_.env.fonts.borrow_mut();
        let units = PageUnits::new(&mut fonts);
        let cx = ApplyContext { parent: &parent, root_font_size: 16.0, viewport: core_.viewport, fonts: &units, sibling: (1, 1), is_root: false, element: None };
        let kerning = if &*l.rendering == "optimizeSpeed" && &*l.kerning == "auto" { "none" } else { &*l.kerning };
        let said = [("font-kerning", kerning, "auto"), ("font-stretch", &*l.stretch, "normal"), ("font-variant-caps", &*l.caps, "normal"), ("letter-spacing", &*l.letter, "0px"), ("word-spacing", &*l.word, "0px")];
        for (name, v, usual) in said {
            if v != usual {
                let _ = apply(&mut style, name, &tokenize(v), &cx);
            }
        }
        if &*l.rendering == "optimizeSpeed" {
            let _ = apply(&mut style, "font-variant-ligatures", &tokenize("none"), &cx);
        }
    }
    let t = style.text_mut();
    t.rtl = match &*l.direction {
        "inherit" => around.as_ref().is_some_and(|s| s.text.rtl),
        d => d == "rtl",
    };
    if &*l.lang != "inherit" {
        (t.locale, t.casing, t.language) = rustium_css::style::tongue(&l.lang);
    } else if let Some(s) = &around {
        (t.locale, t.casing, t.language) = (s.text.locale.clone(), s.text.casing, s.text.language);
    }
    s.context.borrow_mut().state.text = style.text;
}

/// Reads one of the attributes about text or, with a value, sets it.
fn look(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let s = surface(vm, arg(args, 0))?;
    let name = text(vm, args, 1)?;
    if args.len() < 3 {
        let v = s.looks.borrow_mut().last_mut().and_then(|l| l.part(&name).cloned());
        return string(vm, v.as_deref().unwrap_or(""));
    }
    let mut v = text(vm, args, 2)?;
    if name.ends_with("Spacing") {
        let css = if name == "letterSpacing" { "letter-spacing" } else { "word-spacing" };
        let t = tokenize(v.trim());
        if !matches!(t[..], [rustium_css::tokenizer::Token::Dimension(..)]) || !cssom::accepts(css, &t) {
            return Ok(Value::Undefined);
        }
        v = cssom::serialize(css, &t).to_ascii_lowercase();
    }
    if let Some(p) = s.looks.borrow_mut().last_mut().and_then(|l| l.part(&name)) {
        *p = v.into();
    }
    write_like(vm, &s);
    Ok(Value::Undefined)
}

/// An attribute that is a number, with the values that it takes.
macro_rules! number_attr {
    ($name:literal, [$($field:tt)+], $ok:expr) => {
        M::GetSet(
            $name,
            |vm, this, _| {
                let s = surface(vm, this)?;
                // Single precision should not show.
                let v = s.context.borrow().state.$($field)+;
                Ok(Value::Num(format!("{v}").parse().unwrap_or(v as f64)))
            },
            |vm, this, args| {
                let s = surface(vm, this)?;
                let v = number(vm, args, 0)?;
                let ok: fn(f64) -> bool = $ok;
                if v.is_finite() && ok(v) {
                    s.context.borrow_mut().state.$($field)+ = v as f32;
                }
                Ok(Value::Undefined)
            },
        )
    };
}
/// An attribute that is one of several words.
macro_rules! word_attr {
    ($name:literal, $get:expr, $set:expr) => {
        M::GetSet(
            $name,
            |vm, this, _| {
                let s = surface(vm, this)?;
                let get: fn(&Context2d) -> &'static str = $get;
                let v = get(&s.context.borrow());
                string(vm, v)
            },
            |vm, this, args| {
                let s = surface(vm, this)?;
                let v = text(vm, args, 0)?;
                let set: fn(&mut Context2d, &str) = $set;
                set(&mut s.context.borrow_mut(), &v);
                Ok(Value::Undefined)
            },
        )
    };
}
/// A method that draws or builds the path with a fixed number of numbers.
macro_rules! op {
    ($name:literal, $n:literal, $draws:literal, |$c:ident, $a:ident| $body:expr) => {
        M::Fn($name, $n, |vm, this, args| {
            let s = surface(vm, this)?;
            let Some($a) = numbers::<$n>(vm, args, 0)? else { return Ok(Value::Undefined) };
            {
                let $c = &mut *s.context.borrow_mut();
                $body;
            }
            if $draws {
                drawn(vm, &s);
            }
            Ok(Value::Undefined)
        })
    };
}

/// The path and fill rule that `fill()` and its like were given.
fn path_args(vm: &mut Vm, args: &[Value], i: usize) -> Res<(Option<Rc<PathData>>, usize)> {
    match host_data::<PathData>(vm, arg(args, i)) {
        Ok(p) => Ok((Some(p), i + 1)),
        Err(_) => Ok((None, i)),
    }
}
fn rule_arg(vm: &mut Vm, args: &[Value], i: usize) -> Res<bool> {
    match arg(args, i) {
        Value::Undefined => Ok(false),
        _ => match text(vm, args, i)?.as_str() {
            "nonzero" => Ok(false),
            "evenodd" => Ok(true),
            t => {
                let what = call_context(vm);
                Err(vm.type_error(format!("{what}: The provided value '{t}' is not a valid enum value of type CanvasFillRule.")))
            }
        },
    }
}
fn fill(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let s = surface(vm, this)?;
    let (p, i) = path_args(vm, args, 0)?;
    let rule = rule_arg(vm, args, i)?;
    s.context.borrow_mut().fill(p.as_ref().map(|p| p.0.borrow()).as_deref(), rule);
    drawn(vm, &s);
    Ok(Value::Undefined)
}
fn stroke(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let s = surface(vm, this)?;
    let (p, _) = path_args(vm, args, 0)?;
    s.context.borrow_mut().stroke(p.as_ref().map(|p| p.0.borrow()).as_deref());
    drawn(vm, &s);
    Ok(Value::Undefined)
}
fn clip(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let s = surface(vm, this)?;
    let (p, i) = path_args(vm, args, 0)?;
    let rule = rule_arg(vm, args, i)?;
    s.context.borrow_mut().clip(p.as_ref().map(|p| p.0.borrow()).as_deref(), rule);
    Ok(Value::Undefined)
}
fn is_in_path(vm: &mut Vm, this: Value, args: &[Value], stroke: bool) -> Res {
    let s = surface(vm, this)?;
    let (p, i) = path_args(vm, args, 0)?;
    let at = numbers::<2>(vm, args, i)?;
    let rule = !stroke && rule_arg(vm, args, i + 2)?;
    let Some([x, y]) = at else { return Ok(Value::Bool(false)) };
    let c = s.context.borrow();
    let p = p.as_ref().map(|p| p.0.borrow());
    Ok(Value::Bool(if stroke { c.stroke_contains(p.as_deref(), x, y) } else { c.contains(p.as_deref(), x, y, rule) }))
}

fn radius_error(vm: &mut Vm, r: f32) -> Value {
    let what = call_context(vm);
    dom_error(vm, "IndexSizeError", format!("{what}: The radius provided ({r}) is negative."))
}
/// Angles as small numbers, as single precision is not enough for large ones.
fn angles(args: &[Value], i: usize, from: f32, to: f32) -> Res<(f32, f32)> {
    if from.abs() < 7.0 && to.abs() < 7.0 {
        return Ok((from, to));
    }
    let (Value::Num(a), Value::Num(b)) = (arg(args, i), arg(args, i + 1)) else { return Ok((from, to)) };
    let start = a.rem_euclid(std::f64::consts::TAU);
    Ok((start as f32, (start + b - a) as f32))
}
/// Arguments of `ellipse()`, after which comes the direction.
fn add_ellipse(vm: &mut Vm, args: &[Value], m: Matrix, path: &mut Path2d) -> Res<()> {
    let Some([x, y, rx, ry, turn, from, to]) = numbers::<7>(vm, args, 0)? else { return Ok(()) };
    if rx < 0.0 || ry < 0.0 {
        return Err(radius_error(vm, rx.min(ry)));
    }
    let (from, to) = angles(args, 5, from, to)?;
    path.ellipse(&m, x, y, rx, ry, turn, from, to, vm.truthy(arg(args, 7)));
    Ok(())
}
fn add_arc(vm: &mut Vm, args: &[Value], m: Matrix, path: &mut Path2d) -> Res<()> {
    let Some([x, y, r, from, to]) = numbers::<5>(vm, args, 0)? else { return Ok(()) };
    if r < 0.0 {
        return Err(radius_error(vm, r));
    }
    let (from, to) = angles(args, 3, from, to)?;
    path.ellipse(&m, x, y, r, r, 0.0, from, to, vm.truthy(arg(args, 5)));
    Ok(())
}
fn add_arc_to(vm: &mut Vm, args: &[Value], m: Matrix, path: &mut Path2d) -> Res<()> {
    let Some([x1, y1, x2, y2, r]) = numbers::<5>(vm, args, 0)? else { return Ok(()) };
    if r < 0.0 {
        return Err(radius_error(vm, r));
    }
    path.arc_to(&m, x1, y1, x2, y2, r);
    Ok(())
}
fn add_round_rect(vm: &mut Vm, args: &[Value], m: Matrix, path: &mut Path2d) -> Res<()> {
    let Some([x, y, w, h]) = numbers::<4>(vm, args, 0)? else { return Ok(()) };
    let v = arg(args, 4);
    let list = match v {
        Value::Undefined => vec![Value::Num(0.0)],
        Value::Obj(o) if matches!(vm.heap[o].kind, Kind::Array { .. }) => vm.array_like(v)?,
        v => vec![v],
    };
    let mut r = Vec::new();
    for v in list {
        let p = if v.as_obj().is_some() {
            let mut side = |name: &str| -> Res<f32> {
                let x = member(vm, v, name)?;
                Ok(if x.is_undefined() { 0.0 } else { vm.to_number(x)? as f32 })
            };
            (side("x")?, side("y")?)
        } else {
            let k = vm.to_number(v)? as f32;
            (k, k)
        };
        if !p.0.is_finite() || !p.1.is_finite() {
            return Ok(());
        }
        if p.0 < 0.0 || p.1 < 0.0 {
            let what = call_context(vm);
            return Err(vm.range_error(format!("{what}: Radius value {} is negative.", p.0.min(p.1))));
        }
        r.push(p);
    }
    let radii = match r[..] {
        [a] => [a; 4],
        [a, b] => [a, b, a, b],
        [a, b, c] => [a, b, c, b],
        [a, b, c, d] => [a, b, c, d],
        _ => {
            let what = call_context(vm);
            return Err(vm.range_error(format!("{what}: {} radii provided. Between one and four radii are necessary.", r.len())));
        }
    };
    path.round_rect(&m, x, y, w, h, radii);
    Ok(())
}

/// The methods for paths, which contexts and `Path2D` objects share.
macro_rules! path_methods {
    ($with:ident) => {
        &[
            M::Fn("closePath", 0, |vm, this, _| $with(vm, this, |_, _, p| Ok(p.close()))),
            M::Fn("moveTo", 2, |vm, this, args| $with(vm, this, |vm, m, p| Ok(if let Some([x, y]) = numbers(vm, args, 0)? { p.move_to(&m, x, y) }))),
            M::Fn("lineTo", 2, |vm, this, args| $with(vm, this, |vm, m, p| Ok(if let Some([x, y]) = numbers(vm, args, 0)? { p.line_to(&m, x, y) }))),
            M::Fn("quadraticCurveTo", 4, |vm, this, args| $with(vm, this, |vm, m, p| Ok(if let Some(c) = numbers(vm, args, 0)? { p.quad_to(&m, c) }))),
            M::Fn("bezierCurveTo", 6, |vm, this, args| $with(vm, this, |vm, m, p| Ok(if let Some(c) = numbers(vm, args, 0)? { p.cubic_to(&m, c) }))),
            M::Fn("rect", 4, |vm, this, args| $with(vm, this, |vm, m, p| Ok(if let Some([x, y, w, h]) = numbers(vm, args, 0)? { p.rect(&m, x, y, w, h) }))),
            M::Fn("arc", 5, |vm, this, args| $with(vm, this, |vm, m, p| add_arc(vm, args, m, p))),
            M::Fn("ellipse", 7, |vm, this, args| $with(vm, this, |vm, m, p| add_ellipse(vm, args, m, p))),
            M::Fn("arcTo", 5, |vm, this, args| $with(vm, this, |vm, m, p| add_arc_to(vm, args, m, p))),
            M::Fn("roundRect", 4, |vm, this, args| $with(vm, this, |vm, m, p| add_round_rect(vm, args, m, p))),
        ]
    };
}
fn on_context(vm: &mut Vm, this: Value, f: impl FnOnce(&mut Vm, Matrix, &mut Path2d) -> Res<()>) -> Res {
    let s = surface(vm, this)?;
    // Arguments can run code that uses the context, so it is not held.
    let (m, mut p) = {
        let mut c = s.context.borrow_mut();
        (c.state.m, std::mem::take(&mut c.path))
    };
    let r = f(vm, m, &mut p);
    s.context.borrow_mut().path = p;
    r.map(|_| Value::Undefined)
}
fn on_path(vm: &mut Vm, this: Value, f: impl FnOnce(&mut Vm, Matrix, &mut Path2d) -> Res<()>) -> Res {
    let s = host_data::<PathData>(vm, this)?;
    let mut p = s.0.take();
    let r = f(vm, Matrix::IDENTITY, &mut p);
    s.0.replace(p);
    r.map(|_| Value::Undefined)
}

fn new_path(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let mut p = Path2d::default();
    match host_data::<PathData>(vm, arg(args, 0)) {
        Ok(o) => p = o.0.borrow().clone(),
        Err(_) if arg(args, 0).is_undefined() => {}
        Err(_) => p.append_data(&text(vm, args, 0)?),
    }
    construct(vm, c::PATH_2D, 0, Some(Rc::new(PathData(RefCell::new(p)))))
}

fn new_gradient(vm: &mut Vm, kind: GradientKind) -> Res {
    let g = Gradient { kind, stops: RefCell::default() };
    Ok(Value::Obj(new_object(vm, c::CANVAS_GRADIENT, 0, Some(Rc::new(GradientData(Rc::new(g)))))))
}
fn not_finite(vm: &mut Vm) -> Value {
    let what = call_context(vm);
    vm.type_error(format!("{what}: The provided double value is non-finite."))
}

fn draw_text(vm: &mut Vm, this: Value, args: &[Value], stroke: bool) -> Res {
    let s = surface(vm, this)?;
    let t = text(vm, args, 0)?;
    let Some([x, y]) = numbers::<2>(vm, args, 1)? else { return Ok(Value::Undefined) };
    let max = match arg(args, 3) {
        Value::Undefined => None,
        _ => match numbers::<1>(vm, args, 3)? {
            Some([w]) => Some(w),
            None => return Ok(Value::Undefined),
        },
    };
    let env = core(vm).env.clone();
    core(vm).web_fonts.install(&mut env.fonts.borrow_mut());
    s.context.borrow_mut().draw_text(&t, x, y, max, stroke, &mut env.fonts.borrow_mut());
    drawn(vm, &s);
    Ok(Value::Undefined)
}

fn security(vm: &mut Vm, name: &str) -> Value {
    let what = call_context(vm);
    dom_error(vm, "SecurityError", format!("{what}: {name}"))
}

const CONTEXT: &[M] = &[
    M::Fn("save", 0, |vm, this, _| {
        let s = surface(vm, this)?;
        s.context.borrow_mut().save();
        let last = s.styles.borrow().last().copied().unwrap_or_default();
        s.styles.borrow_mut().push(last);
        let last = s.looks.borrow().last().cloned().unwrap_or_else(Look::new);
        s.looks.borrow_mut().push(last);
        Ok(Value::Undefined)
    }),
    M::Fn("restore", 0, |vm, this, _| {
        let s = surface(vm, this)?;
        if s.context.borrow_mut().restore() {
            s.styles.borrow_mut().pop();
            s.looks.borrow_mut().pop();
        }
        Ok(Value::Undefined)
    }),
    M::Fn("reset", 0, |vm, this, _| {
        let s = surface(vm, this)?;
        s.resize(s.size.get());
        drawn(vm, &s);
        Ok(Value::Undefined)
    }),
    M::Fn("isContextLost", 0, |vm, this, _| surface(vm, this).map(|_| Value::Bool(false))),
    op!("scale", 2, false, |c, a| c.state.m = c.state.m.then(Matrix::scale(a[0], a[1]))),
    op!("rotate", 1, false, |c, a| c.state.m = c.state.m.then(Matrix::rotate(a[0]))),
    op!("translate", 2, false, |c, a| c.state.m = c.state.m.then(Matrix::translate(a[0], a[1]))),
    op!("transform", 6, false, |c, a| c.state.m = c.state.m.then(Matrix(a))),
    M::Fn("setTransform", 0, |vm, this, args| {
        let s = surface(vm, this)?;
        if (2..6).contains(&args.len()) || args.len() == 1 && !matches!(args[0], Value::Obj(_) | Value::Undefined | Value::Null) {
            return Err(vm.type_error("Failed to execute 'setTransform' on 'CanvasRenderingContext2D': Overload resolution failed."));
        }
        if let Some(m) = matrix_arg(vm, args, 0)? {
            s.context.borrow_mut().state.m = m;
        }
        Ok(Value::Undefined)
    }),
    M::Fn("resetTransform", 0, |vm, this, _| {
        surface(vm, this)?.context.borrow_mut().state.m = Matrix::IDENTITY;
        Ok(Value::Undefined)
    }),
    op!("clearRect", 4, true, |c, a| c.clear_rect(a[0], a[1], a[2], a[3])),
    op!("fillRect", 4, true, |c, a| c.fill_rect(a[0], a[1], a[2], a[3])),
    op!("strokeRect", 4, true, |c, a| c.stroke_rect(a[0], a[1], a[2], a[3])),
    M::Fn("beginPath", 0, |vm, this, _| {
        surface(vm, this)?.context.borrow_mut().path = Path2d::default();
        Ok(Value::Undefined)
    }),
    M::Fn("fill", 0, fill),
    M::Fn("stroke", 0, stroke),
    M::Fn("clip", 0, clip),
    M::Fn("isPointInPath", 2, |vm, this, args| is_in_path(vm, this, args, false)),
    M::Fn("isPointInStroke", 2, |vm, this, args| is_in_path(vm, this, args, true)),
    M::Fn("drawFocusIfNeeded", 1, |vm, this, args| {
        let s = surface(vm, this)?;
        let (p, i) = path_args(vm, args, 0)?;
        let n = as_node(vm, arg(args, i));
        let core = core(vm);
        if n.is_none() || n != core.focused || !s.node.is_some_and(|c| core.doc.contains(c, n.unwrap())) {
            return Ok(Value::Undefined);
        }
        s.context.borrow_mut().focus_ring(p.as_ref().map(|p| p.0.borrow()).as_deref());
        drawn(vm, &s);
        Ok(Value::Undefined)
    }),
    M::Fn("fillText", 3, |vm, this, args| draw_text(vm, this, args, false)),
    M::Fn("strokeText", 3, |vm, this, args| draw_text(vm, this, args, true)),
    M::Fn("drawImage", 3, draw_image),
    M::GetSet("fillStyle", |vm, this, _| get_style(vm, this, false), |vm, this, args| set_style(vm, this, args, false)),
    M::GetSet("strokeStyle", |vm, this, _| get_style(vm, this, true), |vm, this, args| set_style(vm, this, args, true)),
    M::GetSet(
        "font",
        |vm, this, _| {
            let s = surface(vm, this)?;
            let f = s.looks.borrow().last().map_or(String::new(), |l| l.font.to_string());
            string(vm, f)
        },
        set_font,
    ),
    M::GetSet(
        "shadowColor",
        |vm, this, _| {
            let s = surface(vm, this)?;
            let c = s.context.borrow().state.shadow_color;
            string(vm, color_text(c))
        },
        |vm, this, args| {
            let s = surface(vm, this)?;
            let t = text(vm, args, 0)?;
            if let Some(c) = parse_color(vm, &s, &t) {
                s.context.borrow_mut().state.shadow_color = c;
            }
            Ok(Value::Undefined)
        },
    ),
    number_attr!("shadowBlur", [shadow_blur], |v| v >= 0.0),
    number_attr!("shadowOffsetX", [shadow_offset.0], |_| true),
    number_attr!("shadowOffsetY", [shadow_offset.1], |_| true),
    number_attr!("globalAlpha", [alpha], |v| (0.0..=1.0).contains(&v)),
    number_attr!("lineWidth", [line.width], |v| v > 0.0),
    number_attr!("miterLimit", [line.miter_limit], |v| v > 0.0),
    number_attr!("lineDashOffset", [dash_offset], |_| true),
    word_attr!("globalCompositeOperation", |c| c.state.operator.name(), |c, v| {
        if let Some(o) = Operator::from_name(v) {
            c.state.operator = o;
        }
    }),
    word_attr!(
        "lineCap",
        |c| if c.state.line.round_cap { "round" } else if c.state.line.square_cap { "square" } else { "butt" },
        |c, v| {
            if matches!(v, "round" | "square" | "butt") {
                (c.state.line.round_cap, c.state.line.square_cap) = (v == "round", v == "square");
            }
        }
    ),
    word_attr!(
        "lineJoin",
        |c| if c.state.line.round_join { "round" } else if c.state.line.bevel_join { "bevel" } else { "miter" },
        |c, v| {
            if matches!(v, "round" | "bevel" | "miter") {
                (c.state.line.round_join, c.state.line.bevel_join) = (v == "round", v == "bevel");
            }
        }
    ),
    word_attr!(
        "textAlign",
        |c| match c.state.align {
            Align::Start => "start",
            Align::End => "end",
            Align::Left => "left",
            Align::Right => "right",
            Align::Center => "center",
        },
        |c, v| c.state.align = match v {
            "start" => Align::Start,
            "end" => Align::End,
            "left" => Align::Left,
            "right" => Align::Right,
            "center" => Align::Center,
            _ => return,
        }
    ),
    word_attr!(
        "textBaseline",
        |c| match c.state.baseline {
            Baseline::Top => "top",
            Baseline::Hanging => "hanging",
            Baseline::Middle => "middle",
            Baseline::Alphabetic => "alphabetic",
            Baseline::Ideographic => "ideographic",
            Baseline::Bottom => "bottom",
        },
        |c, v| c.state.baseline = match v {
            "top" => Baseline::Top,
            "hanging" => Baseline::Hanging,
            "middle" => Baseline::Middle,
            "alphabetic" => Baseline::Alphabetic,
            "ideographic" => Baseline::Ideographic,
            "bottom" => Baseline::Bottom,
            _ => return,
        }
    ),
    M::GetSet(
        "imageSmoothingEnabled",
        |vm, this, _| Ok(Value::Bool(surface(vm, this)?.context.borrow().state.smooth)),
        |vm, this, args| {
            let on = vm.truthy(arg(args, 0));
            surface(vm, this)?.context.borrow_mut().state.smooth = on;
            Ok(Value::Undefined)
        },
    ),
    M::Fn("setLineDash", 1, |vm, this, args| {
        let s = surface(vm, this)?;
        let mut l = Vec::new();
        for v in vm.array_like(arg(args, 0))? {
            let n = vm.to_number(v)? as f32;
            if !n.is_finite() || n < 0.0 {
                return Ok(Value::Undefined);
            }
            l.push(n);
        }
        if l.len() % 2 == 1 {
            l.extend(l.clone());
        }
        s.context.borrow_mut().state.dash = l;
        Ok(Value::Undefined)
    }),
    M::Fn("getLineDash", 0, |vm, this, _| {
        let s = surface(vm, this)?;
        let l = s.context.borrow().state.dash.iter().map(|&v| Value::Num(v as f64)).collect();
        Ok(Value::Obj(vm.new_array(l)))
    }),
    M::Fn("createLinearGradient", 4, |vm, this, args| {
        surface(vm, this)?;
        match numbers(vm, args, 0)? {
            Some(a) => new_gradient(vm, GradientKind::Linear(a)),
            None => Err(not_finite(vm)),
        }
    }),
    M::Fn("createRadialGradient", 6, |vm, this, args| {
        surface(vm, this)?;
        match numbers::<6>(vm, args, 0)? {
            Some(a) if a[2] < 0.0 || a[5] < 0.0 => {
                let what = call_context(vm);
                Err(dom_error(vm, "IndexSizeError", format!("{what}: The r{} provided is less than 0.", (a[5] < 0.0) as u8)))
            }
            Some(a) => new_gradient(vm, GradientKind::Radial(a)),
            None => Err(not_finite(vm)),
        }
    }),
    M::Fn("createConicGradient", 3, |vm, this, args| {
        surface(vm, this)?;
        match numbers(vm, args, 0)? {
            Some(a) => new_gradient(vm, GradientKind::Conic(a)),
            None => Err(not_finite(vm)),
        }
    }),
    M::Fn("createPattern", 2, |vm, _, args| {
        let source = image_source(vm, arg(args, 0), true)?;
        let how = if matches!(arg(args, 1), Value::Null) { String::new() } else { text(vm, args, 1)? };
        let repeat = match how.as_str() {
            "" | "repeat" => (true, true),
            "repeat-x" => (true, false),
            "repeat-y" => (false, true),
            "no-repeat" => (false, false),
            t => {
                let what = call_context(vm);
                return Err(dom_error(
                    vm,
                    "SyntaxError",
                    format!("{what}: The provided type ('{t}') is not one of 'repeat', 'no-repeat', 'repeat-x', or 'repeat-y'."),
                ));
            }
        };
        let Some((bitmap, clean)) = source.filter(|s| s.0.width > 0 && s.0.height > 0 && s.0.size.0 > 0.0 && s.0.size.1 > 0.0) else { return Ok(Value::Null) };
        let bitmap = crate::fetcher::with_wide(bitmap);
        let p = Pattern { bitmap, repeat, transform: Cell::new(Matrix::IDENTITY) };
        Ok(Value::Obj(new_object(vm, c::CANVAS_PATTERN, 0, Some(Rc::new(PatternData(Rc::new(p), clean))))))
    }),
];

const GRADIENT: &[M] = &[M::Fn("addColorStop", 2, |vm, this, args| {
    let g = host_data::<GradientData>(vm, this)?;
    let Some([at]) = numbers::<1>(vm, args, 0)? else { return Err(not_finite(vm)) };
    let what = call_context(vm);
    if !(0.0..=1.0).contains(&at) {
        return Err(dom_error(vm, "IndexSizeError", format!("{what}: The provided value ({at}) is outside the range (0.0, 1.0).")));
    }
    let t = text(vm, args, 1)?;
    let tokens = tokenize(&t);
    let mut cursor = Cursor::new(&tokens, Default::default());
    match cursor.color().filter(|_| cursor.done()) {
        Some(c) => g.0.stops.borrow_mut().push((at, c.unwrap_or(Color::BLACK))),
        None => return Err(dom_error(vm, "SyntaxError", format!("{what}: The value provided ('{t}') could not be parsed as a color."))),
    }
    Ok(Value::Undefined)
})];

pub(super) const DEFS: &[Def] = &[
    Def { class: c::CANVAS_2D, ctor: None, members: CONTEXT },
    Def { class: c::CANVAS_2D, ctor: None, members: path_methods!(on_context) },
    Def { class: c::CANVAS_GRADIENT, ctor: None, members: GRADIENT },
    Def {
        class: c::CANVAS_PATTERN,
        ctor: None,
        members: &[M::Fn("setTransform", 0, |vm, this, args| {
            let p = host_data::<PatternData>(vm, this)?;
            if let Some(m) = matrix_arg(vm, args, 0)? {
                p.0.transform.set(m);
            }
            Ok(Value::Undefined)
        })],
    },
    Def { class: c::PATH_2D, ctor: Some((0, new_path)), members: path_methods!(on_path) },
    Def {
        class: c::PATH_2D,
        ctor: None,
        members: &[M::Fn("addPath", 1, |vm, this, args| {
            let p = host_data::<PathData>(vm, this)?;
            let other = host_data::<PathData>(vm, arg(args, 0))?.0.borrow().clone();
            if let Some(m) = matrix_arg(vm, args, 1)? {
                p.0.borrow_mut().append(&m, &other);
            }
            Ok(Value::Undefined)
        })],
    },
    Def {
        class: c::IMAGE_BITMAP,
        ctor: None,
        members: &[
            M::Get("width", |vm, this, _| {
                let b = host_data::<BitmapData>(vm, this)?;
                let w = b.0.borrow().as_ref().map_or(0, |b| b.width);
                Ok(Value::Num(w as f64))
            }),
            M::Get("height", |vm, this, _| {
                let b = host_data::<BitmapData>(vm, this)?;
                let h = b.0.borrow().as_ref().map_or(0, |b| b.height);
                Ok(Value::Num(h as f64))
            }),
            M::Fn("close", 0, |vm, this, _| {
                host_data::<BitmapData>(vm, this)?.0.take();
                Ok(Value::Undefined)
            }),
        ],
    },
];

pub(super) fn new_bitmap(vm: &mut Vm, b: Bitmap, clean: bool) -> Value {
    Value::Obj(new_object(vm, c::IMAGE_BITMAP, 0, Some(Rc::new(BitmapData(RefCell::new(Some(Rc::new(b))), clean)))))
}

/// The colour space that an argument names, or sRGB.
fn space_arg(vm: &mut Vm, args: &[Value], i: usize) -> Res<Space> {
    if arg(args, i).is_nullish() {
        return Ok(Space::Srgb);
    }
    Ok(spaces::named(&text(vm, args, i)?).unwrap_or(Space::Srgb))
}

fn crop_list<T: Copy + Default>(l: &[[T; 4]], b: &Bitmap, [x, y, w, h]: [i32; 4]) -> Vec<[T; 4]> {
    let mut pixels = Vec::with_capacity((w * h) as usize);
    for py in y..y + h {
        for px in x..x + w {
            let inside = px >= 0 && py >= 0 && px < b.width as i32 && py < b.height as i32;
            pixels.push(if inside { l[(py * b.width as i32 + px) as usize] } else { [T::default(); 4] });
        }
    }
    pixels
}
/// Cuts a rectangle out of a bitmap, with nothing where it reaches outside.
fn crop(b: &Bitmap, [x, y, w, h]: [i32; 4]) -> Bitmap {
    let pixels = crop_list(&b.pixels, b, [x, y, w, h]);
    Bitmap { width: w as u32, height: h as u32, size: (w as f32, h as f32), pixels, vector: None, turned: 0, exact: None, wide: None }
}

/// A pixel without the alpha that its colours are multiplied by.
#[inline]
pub(crate) fn straight(p: &[u8; 4]) -> [u8; 4] {
    if p[3] == 255 {
        return *p;
    }
    let a = p[3] as u32;
    let f = |v: u8| if a == 0 { 0 } else { ((v as u32 * 255 + a / 2) / a).min(255) as u8 };
    [f(p[0]), f(p[1]), f(p[2]), p[3]]
}

/// The object for a surface of an element or without one.
pub(super) fn new_surface(vm: &mut Vm, n: Option<NodeId>, size: (u32, u32), opaque: bool, gl: Option<Rc<dyn Draws>>, space: Space) -> Value {
    made(size);
    let s = Rc::new(Surface {
        context: RefCell::new(blank(if gl.is_some() { (1, 1) } else { size }, opaque).with_space(space)),
        node: n,
        size: Cell::new(size),
        styles: RefCell::default(),
        looks: RefCell::new(vec![Look::new()]),
        changed: Cell::new(true),
        count: Cell::new(0),
        gl,
    });
    if s.gl.is_none() {
        s.resize(size);
    }
    if let Some(n) = n {
        core(vm).canvases.insert(n, s.clone());
        core(vm).canvas_changed = true;
    }
    let class = if n.is_some() { c::CANVAS_2D } else { c::OFFSCREEN_2D };
    let o = Value::Obj(new_object(vm, class, 0, Some(s)));
    vm.keep(o);
    o
}

/// What a context has drawn.
pub(super) fn picture_of(vm: &mut Vm, context: Value) -> Option<Bitmap> {
    surface(vm, context).ok().map(|s| s.picture())
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        // An image of the page, for scripts that draw for it.
        M::Fn("pageImage", 1, |vm, _, args| {
            let url = text(vm, args, 0)?;
            let Some(b) = core(vm).res.images.get(&url).cloned() else { return Ok(Value::Null) };
            Ok(new_bitmap(vm, (*b).clone(), true))
        }),
        // `context2d(canvas, opaque)`, or `context2d(null, opaque, w, h)`,
        // each with a colour space after the size, and whether the pixels are
        // to be kept in floating point.
        M::Fn("context2d", 2, |vm, _, args| {
            let opaque = vm.truthy(arg(args, 1));
            let n = as_node(vm, arg(args, 0));
            let size = match n {
                Some(n) => canvas_size(core(vm), n),
                None => (vm.to_uint32(arg(args, 2))?, vm.to_uint32(arg(args, 3))?),
            };
            let space = space_arg(vm, args, 4)?;
            let o = new_surface(vm, n, size, opaque, None, space);
            if vm.truthy(arg(args, 5)) {
                let s = surface(vm, o)?;
                let mut c = s.context.borrow_mut();
                *c = blank(size, opaque).with_space(space).with_depth(true);
            }
            Ok(o)
        }),
        M::Fn("canvasResize", 3, |vm, _, args| {
            let s = surface(vm, arg(args, 0))?;
            let size = (vm.to_uint32(arg(args, 1))?, vm.to_uint32(arg(args, 2))?);
            s.resize(size);
            drawn(vm, &s);
            Ok(Value::Undefined)
        }),
        // Whether something was drawn since the last time.
        M::Fn("canvasTake", 1, |vm, _, args| {
            let s = surface(vm, arg(args, 0))?;
            Ok(Value::Bool(s.changed.replace(false) | s.gl.as_ref().is_some_and(|g| g.take_changed())))
        }),
        M::Fn("canvasWipe", 1, |vm, _, args| {
            let s = surface(vm, arg(args, 0))?;
            s.context.borrow_mut().wipe();
            Ok(Value::Undefined)
        }),
        // Clears a picture that was handed over, if it is one of WebGL.
        M::Fn("canvasShown", 2, |vm, _, args| {
            let s = surface(vm, arg(args, 0))?;
            if let Some(g) = &s.gl {
                if vm.truthy(arg(args, 1)) {
                    g.hand_over();
                } else {
                    g.set_shown();
                }
            }
            Ok(Value::Bool(s.gl.is_some()))
        }),
        M::Fn("watchCanvases", 0, |vm, _, _| {
            (js(vm).showing, js(vm).drawn) = (true, true);
            Ok(Value::Undefined)
        }),
        // The numbers of a CSS transform without units that depend on a box.
        M::Fn("parseTransform", 1, |vm, _, args| {
            let t = text(vm, args, 0)?;
            let parent = ComputedStyle::default();
            let mut s = ComputedStyle::default();
            let cx = ApplyContext { parent: &parent, root_font_size: 16.0, viewport: core(vm).viewport, fonts: &rustium_css::NoFonts, sibling: (1, 1), is_root: false, element: None };
            let l = tokenize(&t);
            // There is no element that sizes could be relative to.
            let known = |u: &str| matches!(u, "px" | "cm" | "mm" | "q" | "in" | "pt" | "pc" | "deg" | "grad" | "rad" | "turn");
            let relative = l.iter().any(|t| match t {
                Token::Dimension(_, u) => !known(&u.to_ascii_lowercase()),
                Token::Percentage(_) => true,
                Token::Function(f) => matches!(&**f, "sibling-index" | "sibling-count" | "var" | "env" | "attr" | "if" | "inherit"),
                Token::Ident(k) => ["inherit", "initial", "unset", "revert", "revert-layer", "revert-rule"].iter().any(|w| k.eq_ignore_ascii_case(w)),
                _ => false,
            });
            let blank = l.iter().all(|t| *t == Token::Whitespace);
            if relative || blank || !rustium_css::cssom::accepts("transform", &l) || apply(&mut s, "transform", &l, &cx).is_none() {
                return Ok(Value::Null);
            }
            let m = rustium_paint::transform_matrix(&s, rustium_paint::Rect::new(0.0, 0.0, 0.0, 0.0)).0;
            Ok(Value::Obj(vm.new_array(m.iter().map(|&v| Value::Num(v as f64)).collect())))
        }),
        M::Fn("canvasMatrix", 1, |vm, _, args| {
            let s = surface(vm, arg(args, 0))?;
            let m = s.context.borrow().state.m.0;
            Ok(Value::Obj(vm.new_array(m.iter().map(|&v| Value::Num(v as f64)).collect())))
        }),
        // Without an argument, the filter as it was written.
        M::Fn("canvasFilter", 1, |vm, _, args| {
            let s = surface(vm, arg(args, 0))?;
            if !matches!(arg(args, 1), Value::Undefined) {
                let t = text(vm, args, 1)?;
                if let Some(l) = rustium_css::effects::filters(&tokenize(&t), Default::default()) {
                    let page = l.iter().any(|f| matches!(f, rustium_css::effects::Filter::Url(_))).then(|| {
                        let core = core(vm);
                        core.settle_styles();
                        Rc::new((core.doc.clone(), core.styles.snapshot()))
                    });
                    let mut c = s.context.borrow_mut();
                    c.state.filters = Rc::new((t, l));
                    c.state.page = page;
                }
            }
            let t = s.context.borrow().state.filters.0.clone();
            Ok(vm.new_str(if t.is_empty() { "none".into() } else { t }))
        }),
        // `canvasLook(context, name, value)`; without a value it returns it.
        M::Fn("canvasLook", 2, look),
        // Width, left, right, up, down, ascent, descent, the baseline, the em
        // square above and below it, the hanging and ideographic baselines.
        M::Fn("canvasMeasure", 2, |vm, _, args| {
            let s = surface(vm, arg(args, 0))?;
            let t = text(vm, args, 1)?;
            let env = core(vm).env.clone();
            core(vm).web_fonts.install(&mut env.fonts.borrow_mut());
            let m = s.context.borrow().measure(&t, &mut env.fonts.borrow_mut());
            let l = [m.width, m.ink[0], m.ink[1], m.ink[2], m.ink[3], m.font.ascent, m.font.descent, m.shift, m.em[0], m.em[1], m.hanging, m.ideographic];
            Ok(Value::Obj(vm.new_array(l.iter().map(|&v| Value::Num(v as f64)).collect())))
        }),
        M::Fn("canvasRead", 5, |vm, _, args| {
            let s = surface(vm, arg(args, 0))?;
            if !s.context.borrow().clean {
                return Err(security(vm, "The canvas has been tainted by cross-origin data."));
            }
            let (x, y) = (vm.to_int32(arg(args, 1))?, vm.to_int32(arg(args, 2))?);
            let (w, h) = (vm.to_uint32(arg(args, 3))?, vm.to_uint32(arg(args, 4))?);
            if w as u64 * h as u64 > MAX_AREA {
                return Err(vm.range_error("Out of memory at ImageData creation"));
            }
            let (to, half) = (space_arg(vm, args, 5)?, vm.truthy(arg(args, 6)));
            let bytes = {
                let c = s.context.borrow();
                match c.deep_pixels(x, y, w, h) {
                    Some(l) => spaces::export_deep(&l, c.space, to, half),
                    None => spaces::export(&c.pixels(x, y, w, h), c.space, to, half),
                }
            };
            Ok(Value::Obj(vm.new_buffer(bytes)))
        }),
        M::Fn("canvasWrite", 9, |vm, _, args| {
            let s = surface(vm, arg(args, 0))?;
            let bytes = vm.view_bytes(arg(args, 1)).unwrap_or_default();
            let mut n = [0; 8];
            for (i, n) in n.iter_mut().enumerate() {
                *n = vm.to_int32(arg(args, i + 2))?;
            }
            let (from, half) = (space_arg(vm, args, 10)?, vm.truthy(arg(args, 11)));
            let mut c = s.context.borrow_mut();
            let (space, dirty) = (c.space, [n[4], n[5], n[6], n[7]]);
            if c.is_deep() {
                c.put_deep(&spaces::import_deep(&bytes, from, space, half), n[0], n[1], n[2], n[3], dirty);
            } else {
                c.put_pixels(&spaces::import(&bytes, from, space, half), n[0], n[1], n[2], n[3], dirty);
            }
            drop(c);
            drawn(vm, &s);
            Ok(Value::Undefined)
        }),
        // The contents as a file: its type and bytes.
        M::Fn("canvasTainted", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let dirty = core(vm).canvases.get(&n).is_some_and(|s| !s.context.borrow().clean);
            Ok(Value::Bool(dirty))
        }),
        M::Fn("canvasEncode", 3, |vm, _, args| {
            let (b, clean) = image_source(vm, arg(args, 0), false)?.expect("canvases have pixels");
            if !clean {
                return Err(security(vm, "Tainted canvases may not be exported."));
            }
            let kind = text(vm, args, 1)?.to_ascii_lowercase();
            let quality = match arg(args, 2) {
                Value::Num(q) if (0.0..=1.0).contains(&q) => (q * 100.0).round() as u8,
                _ => 92,
            };
            let mut out = std::io::Cursor::new(Vec::new());
            let (w, h) = (b.width, b.height);
            // Colours that sRGB does not have are written with a profile.
            let b = crate::fetcher::with_wide(b);
            let wide = match &b.wide {
                Some(rustium_paint::Wide::Pixels(p)) => Some(p.clone()),
                _ => None,
            };
            let done = if kind == "image/jpeg" {
                let rgb: Vec<u8> = wide.as_deref().unwrap_or(&b.pixels).iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
                let mut e = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.max(1));
                if wide.is_some() {
                    let _ = e.set_icc_profile(crate::icc::display_p3());
                }
                e.encode(&rgb, w, h, image::ExtendedColorType::Rgb8)
            } else {
                let rgba: Vec<u8> = match &wide {
                    Some(p) => p.iter().flat_map(straight).collect(),
                    None => crate::fetcher::exact_pixels(&b).as_flattened().to_vec(),
                };
                if kind == "image/webp" {
                    let mut e = image::codecs::webp::WebPEncoder::new_lossless(&mut out);
                    if wide.is_some() {
                        let _ = e.set_icc_profile(crate::icc::display_p3());
                    }
                    e.encode(&rgba, w, h, image::ExtendedColorType::Rgba8)
                } else {
                    let mut e = image::codecs::png::PngEncoder::new(&mut out);
                    if wide.is_some() {
                        let _ = e.set_icc_profile(crate::icc::display_p3());
                    }
                    e.write_image(&rgba, w, h, image::ExtendedColorType::Rgba8)
                }
            };
            if done.is_err() {
                return Ok(Value::Null);
            }
            let kind = if matches!(kind.as_str(), "image/jpeg" | "image/webp") { kind } else { "image/png".into() };
            let kind = vm.new_str(kind);
            vm.keep(kind);
            let bytes = Value::Obj(vm.new_buffer(out.into_inner()));
            Ok(Value::Obj(vm.new_array(vec![kind, bytes])))
        }),
        // Width, height and RGBA bytes of an image, if pages may see them.
        // Whether a canvas element is to show pictures as they are in files.
        M::Fn("isUnturned", 1, |vm, _, args| {
            let n = as_node(vm, arg(args, 0));
            Ok(Value::Bool(n.and_then(|n| core(vm).styles.get(n)).is_some_and(|s| rustium_layout::is_plain(s))))
        }),
        M::Fn("imagePixels", 1, |vm, _, args| {
            let Some((b, true)) = image_source(vm, arg(args, 0), false)? else { return Ok(Value::Null) };
            let bytes = crate::fetcher::exact_pixels(&b).as_flattened().to_vec();
            let exact = b.exact.is_some();
            let wide = match &crate::fetcher::with_wide(b.clone()).wide {
                Some(rustium_paint::Wide::Pixels(p)) => Value::Obj(vm.new_buffer(p.as_flattened().to_vec())),
                _ => Value::Null,
            };
            vm.keep(wide);
            let list = vec![Value::Num(b.width as f64), Value::Num(b.height as f64), Value::Bool(exact), Value::Obj(vm.new_buffer(bytes)), wide];
            Ok(Value::Obj(vm.new_array(list)))
        }),
        // `newImageBitmap(source, x, y, w, h, toWidth, toHeight, flip, exact)`
        M::Fn("newImageBitmap", 9, |vm, _, args| {
            let Some((b, clean)) = image_source(vm, arg(args, 0), false)? else {
                return Err(dom_error(vm, "InvalidStateError", "The source image could not be decoded."));
            };
            let b = if b.vector.is_some() { b.drawn_at(b.size.0.round() as u32, b.size.1.round() as u32).unwrap_or(b) } else { b };
            if b.width == 0 || b.height == 0 || b.size.0 <= 0.0 || b.size.1 <= 0.0 {
                return Err(dom_error(vm, "InvalidStateError", "The source image width or height is 0."));
            }
            let how = vm.to_int32(arg(args, 9))?;
            // Some want it as it is in the file.
            let b = if how & 1 != 0 && b.turned > 1 { Rc::new(b.unturned()) } else { b };
            let mut n = [0; 6];
            for (i, n) in n.iter_mut().enumerate() {
                *n = vm.to_int32(arg(args, i + 1))?;
            }
            let area = [n[0], n[1], if n[2] == 0 { b.width as i32 } else { n[2] }, if n[3] == 0 { b.height as i32 } else { n[3] }];
            if area[2] as i64 * area[3] as i64 > MAX_AREA as i64 || (n[4] as u32).max(n[5] as u32) > 1 << 16 || n[4] as u32 as u64 * n[5] as u32 as u64 > MAX_AREA as u64 {
                return Err(dom_error(vm, "InvalidStateError", "The ImageBitmap could not be allocated."));
            }
            // Pixels in floating point stay so if none are to be mixed.
            let deep = match &b.wide {
                Some(rustium_paint::Wide::Deep(space, l)) if n[4] == 0 && n[5] == 0 => Some((*space, crop_list(l, &b, area))),
                _ => None,
            };
            let b = crate::fetcher::with_wide(b);
            let mut out = crop(&b, area);
            let mut wide = match &b.wide {
                Some(rustium_paint::Wide::Pixels(p)) => Some(Bitmap { pixels: crop_list(p, &b, area), ..out.clone() }),
                _ => None,
            };
            let (w, h) = match (n[4], n[5]) {
                (0, 0) => (out.width, out.height),
                (w, 0) => (w as u32, (out.height as f32 * w as f32 / out.width as f32).ceil() as u32),
                (0, h) => ((out.width as f32 * h as f32 / out.height as f32).ceil() as u32, h as u32),
                (w, h) => (w as u32, h as u32),
            };
            if (w, h) != (out.width, out.height) {
                let fit = |b: &Bitmap| if how & 2 != 0 { b.scaled_hard(w, h) } else { b.scaled(w, h) };
                out = fit(&out);
                wide = wide.map(|b| fit(&b));
                out.size = (w as f32, h as f32);
            }
            let turn = |l: &[[u8; 4]]| l.chunks(out.width as usize).rev().flatten().copied().collect::<Vec<_>>();
            let flip = vm.truthy(arg(args, 7));
            // Only those that are to have exact colours keep them.
            out.exact = vm.truthy(arg(args, 8)).then(|| {
                let same = (out.width, out.height) == (area[2] as u32, area[3] as u32);
                let mut l = if same { crop_list(&crate::fetcher::exact_pixels(&b), &b, area) } else { out.pixels.iter().map(straight).collect() };
                if flip {
                    l = turn(&l);
                }
                Exact::Pixels(l.into())
            });
            if flip {
                out.pixels = turn(&out.pixels);
                if let Some(b) = &mut wide {
                    b.pixels = turn(&b.pixels);
                }
            }
            out.wide = wide.map(|b| rustium_paint::Wide::Pixels(b.pixels.into()));
            if let Some((space, l)) = deep {
                let l = if flip { l.chunks(out.width as usize).rev().flatten().copied().collect() } else { l };
                out.wide = Some(rustium_paint::Wide::Deep(space, l.into()));
            }
            Ok(new_bitmap(vm, out, clean))
        }),
        // Decodes an image file, or gives null.
        M::Fn("decodeImage", 2, |vm, _, args| {
            let bytes = vm.view_bytes(arg(args, 0)).unwrap_or_default();
            let kind = text(vm, args, 1)?;
            match crate::fetcher::decode_image(&bytes, &kind) {
                Some(b) => Ok(new_bitmap(vm, b, true)),
                None => Ok(Value::Null),
            }
        }),
        M::Fn("bitmapFromPixels", 3, |vm, _, args| {
            let bytes = vm.view_bytes(arg(args, 0)).unwrap_or_default();
            let (w, h) = (vm.to_uint32(arg(args, 1))?, vm.to_uint32(arg(args, 2))?);
            let mut b = Bitmap::from_rgba(w, h, &bytes);
            b.exact = vm.truthy(arg(args, 3)).then(|| Exact::Pixels(bytes.as_chunks::<4>().0.to_vec().into()));
            if let Some(l) = vm.view_bytes(arg(args, 4)) {
                b.wide = Some(rustium_paint::Wide::Pixels(l.as_chunks::<4>().0.to_vec().into()));
            }
            Ok(new_bitmap(vm, b, true))
        }),
        // The same from what is in an `ImageData`: its pixels, size, colour
        // space, and whether its numbers are of half precision.
        M::Fn("bitmapFromData", 5, |vm, _, args| {
            let bytes = vm.view_bytes(arg(args, 0)).unwrap_or_default();
            let (w, h) = (vm.to_uint32(arg(args, 1))?, vm.to_uint32(arg(args, 2))?);
            let (from, half) = (space_arg(vm, args, 3)?, vm.truthy(arg(args, 4)));
            let plain = spaces::import(&bytes, from, Space::Srgb, half);
            let mut b = Bitmap::from_rgba(w, h, plain.as_flattened());
            b.exact = Some(Exact::Pixels(plain.into()));
            if half {
                b.wide = Some(rustium_paint::Wide::Deep(from, spaces::import_deep(&bytes, from, from, true).into()));
            } else if from != Space::Srgb {
                let wide = spaces::import(&bytes, from, Space::DisplayP3, half);
                b.wide = Some(rustium_paint::Wide::Pixels(Bitmap::from_rgba(w, h, wide.as_flattened()).pixels.into()));
            }
            Ok(new_bitmap(vm, b, true))
        }),
        // Such pixels as plain sRGB in eight bits.
        M::Fn("plainPixels", 3, |vm, _, args| {
            let bytes = vm.view_bytes(arg(args, 0)).unwrap_or_default();
            let (from, half) = (space_arg(vm, args, 1)?, vm.truthy(arg(args, 2)));
            let plain = spaces::import(&bytes, from, Space::Srgb, half).into_flattened();
            Ok(Value::Obj(vm.new_buffer(plain)))
        }),
    ];
    define(vm, o, "", NATIVES, None);
}
