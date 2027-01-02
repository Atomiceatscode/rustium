//! Painting: walks the fragment tree in CSS painting order (CSS 2 Appendix E)
//! and draws it on a software canvas. The same walk answers hit tests.

mod bitmap;
mod blend;
mod canvas;
pub mod context2d;
mod controls;
mod decor;
mod effects;
mod moving;
mod path;
mod record;
mod rim;
mod selection;
mod space;
pub mod spaces;
mod svg;

pub use bitmap::{Bitmap, Exact, Wide};
pub use blend::Operator;
pub use canvas::{Bounds, Canvas, Clip, Corners, Matrix, Path, Pixel, Rect};
pub use effects::filter;
pub use moving::{Drawing, Pictures};
pub use path::place_on_paths;
pub use record::Drawn;
pub use selection::{along_run, part_of, place_in, run_length, run_piece};
pub use space::{transform_list, box_space, SPACES, space_below, transform_space, Projection, Space};
pub use svg::{render_document, boxes as svg_boxes, box_of as svg_box, transform_values as svg_transform, outline as svg_outline, foreign_spaces, href, path_lines, render_document as render_svg, render_document_with as render_svg_with, suits as svg_suits, text_cells, Stroke, TextCell};

use bitmap::{GradientPaint, GradientShape, ImagePaint};
use blend::composite;
pub use canvas::premultiply;
use canvas::{Mask, Paint, PathBuilder};
use effects::Lens;
use rustium_css::effects::{Filter, RefBox};
use rustium_css::gradient::{Gradient, Line};
use rustium_css::highlight::{HighlightLook, Ink};
use rustium_css::style::*;
use rustium_css::{Color, ComputedStyle, Size, StyleTree};
use rustium_dom::{Document, NodeId};
use rustium_layout::{FaceId, FontContext, Fragment, FragmentKind, Replaced, Shape, TextRun};
use rustium_dom::quick::{HashMap, HashSet};
use std::cell::RefCell;
use std::rc::Rc;

/// Identifies a shadow: size, blur and radii as bits.
type ShadowKey = [u32; 16];

/// How high the controls of a video are.
pub const CONTROLS: f32 = 36.0;

/// What the controls of a video or sound show.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Controls {
    pub playing: bool,
    pub muted: bool,
    /// Parts of the whole length from 0 to 1.
    pub done: f32,
    pub loaded: f32,
}

/// Images and rendering caches, kept between frames.
#[derive(Default)]
pub struct Resources {
    /// Decoded images by the URL used in the page.
    pub images: HashMap<String, Rc<Bitmap>>,
    /// Those that move, which `images` has the first picture of.
    moving: HashMap<String, moving::Moving>,
    /// Images move though nobody paints them.
    pub unwatched: bool,
    /// The controls of videos, by the name of their pictures.
    pub controls: HashMap<String, Controls>,
    /// By the name of the picture of an element, where the picture is relative
    /// to the box of the element.
    pub shots: HashMap<String, Rect>,
    scaled: HashMap<(usize, u32, u32, u8), Rc<Bitmap>>,
    /// Parts of images, by their pixels.
    parts: HashMap<(usize, [u32; 4]), Rc<Bitmap>>,
    /// Whether what is painted now has a dark colour scheme, which drawings
    /// can follow.
    dark: bool,
    /// Drawings do not fit themselves into a size with another ratio.
    rigid: bool,
    glyphs: HashMap<(FaceId, u16, u32, u8), Rc<Mask>>,
    shadows: HashMap<ShadowKey, Rc<Mask>>,
    /// The properties that the scripts for `paint()` look at.
    pub painters: HashMap<Rc<str>, Vec<Rc<str>>>,
    /// What they have drawn, or nothing if they could not, and when it was
    /// last on show.
    pub painted: HashMap<String, (Option<Rc<Bitmap>>, u64)>,
    /// What they still have to draw.
    pub wanted: Vec<Wanted>,
    /// How often the page was painted.
    pub times: u64,
}

/// A picture that a script has to draw.
pub struct Wanted {
    pub key: String,
    pub name: Rc<str>,
    pub arguments: Vec<String>,
    /// Properties with their values, as `cssom::for_painter` has them.
    pub values: Vec<(Rc<str>, PainterValue)>,
    pub size: (f32, f32),
    pub scale: f32,
}
pub type PainterValue = (String, Option<(&'static str, Vec<String>)>);

use rustium_layout::is_plain;

impl Resources {
    pub fn add_image(&mut self, url: &str, b: Bitmap) {
        self.scaled.clear();
        self.parts.clear();
        self.moving.remove(url);
        self.images.insert(url.to_string(), Rc::new(b));
    }

    /// Replaces the pixels of a canvas, which are never scaled beforehand.
    pub fn set_canvas(&mut self, key: &str, b: Bitmap) {
        self.images.insert(key.to_string(), Rc::new(b));
    }

    /// Forgets everything that belongs to a page, keeping glyphs.
    pub fn clear_page(&mut self) {
        self.images.clear();
        self.moving.clear();
        self.controls.clear();
        self.scaled.clear();
        self.parts.clear();
        self.shadows.clear();
        self.painters.clear();
        self.painted.clear();
        self.wanted.clear();
    }

    /// What a script draws for a box. It is asked later if it is not there.
    fn painted(&mut self, call: &rustium_css::style::PaintCall, s: &ComputedStyle, size: (f32, f32), scale: f32) -> Option<Rc<Bitmap>> {
        use rustium_css::cssom;
        let names = self.painters.get(&call.name)?;
        let values: Vec<_> = names.iter().map(|n| (n.clone(), cssom::for_painter(s, n))).collect();
        let arguments: Vec<String> = call.arguments.iter().map(|a| cssom::token_text(a)).collect();
        let mut key = format!("{} {} {} {scale}", call.name, size.0, size.1);
        for t in arguments.iter().chain(values.iter().map(|v| &v.1.0)) {
            key.push('\0');
            key += t;
            if t.contains("url(") {
                key += &format!(" {}", self.images.len());
            }
        }
        if let Some((b, seen)) = self.painted.get_mut(&key) {
            *seen = self.times;
            return b.clone();
        }
        if self.wanted.iter().all(|w| w.key != key) {
            self.wanted.push(Wanted { key, name: call.name.clone(), arguments, values, size, scale });
        }
        None
    }

    /// The size that an image has by itself: width, height and their ratio.
    fn natural_of(&self, image: &Image) -> (Option<f32>, Option<f32>, Option<f32>) {
        match image.shown() {
            Image::Url(u) => self.images.get(&**u).map_or((None, None, None), |b| b.natural()),
            Image::Fade(f) => {
                let k = image.density();
                let (a, b) = (self.natural_of(&f.from), self.natural_of(&f.to));
                match (a, b) {
                    ((Some(w), Some(h), _), (Some(v), Some(g), _)) => {
                        let (w, h) = ((w + (v - w) * f.part) / k, (h + (g - h) * f.part) / k);
                        (Some(w), Some(h), Some(w / h))
                    }
                    ((None, None, None), b) => b,
                    (a, _) => a,
                }
            }
            _ => (None, None, None),
        }
    }
    /// An image of any kind as a picture for a tile of that size.
    fn drawn(&mut self, image: &Image, s: &ComputedStyle, size: (f32, f32), scale: f32) -> Option<Rc<Bitmap>> {
        let px = |v: f32| (v * scale).round().clamp(1.0, 4096.0) as u32;
        let (w, h) = (px(size.0), px(size.1));
        let whole = |pixels| Rc::new(Bitmap { width: w, height: h, size, pixels, vector: None, turned: 0, exact: None, wide: None });
        match image.shown() {
            Image::Url(u) => {
                let b = self.shown(u, is_plain(s))?;
                Some(self.sized(&b, size, w, h))
            }
            Image::Gradient(g) => {
                let m = Matrix::scale(w as f32 / size.0, h as f32 / size.1);
                let p = gradient_paint(g, &Rect::new(0.0, 0.0, size.0, size.1), s.text.color, &m)?;
                Some(whole((0..w * h).map(|i| p.at((i % w) as f32 + 0.5, (i / w) as f32 + 0.5)).collect()))
            }
            Image::Paint(p) => self.painted(p, s, size, scale),
            Image::Fade(f) => {
                let key = format!("cross-fade {} {f:?} {} {} {scale}", self.images.len(), size.0, size.1);
                if let Some((b, seen)) = self.painted.get_mut(&key) {
                    *seen = self.times;
                    return b.clone();
                }
                if self.painted.len() > 60 {
                    let now = self.times;
                    self.painted.retain(|_, p| p.1 + 1 >= now);
                    // These know pictures by where they are.
                    self.scaled.clear();
                    self.parts.clear();
                }
                let (a, b) = (self.drawn(&f.from, s, size, scale), self.drawn(&f.to, s, size, scale));
                let fits = |b: &Option<Rc<Bitmap>>| b.clone().filter(|b| (b.width, b.height) == (w, h));
                let (a, b) = (fits(&a), fits(&b));
                let of = |b: &Option<Rc<Bitmap>>, i: usize| b.as_ref().map_or([0; 4], |b| b.pixels[i]);
                let mix = |i: usize| {
                    let (a, b) = (of(&a, i), of(&b, i));
                    std::array::from_fn(|c| (a[c] as f32 * (1.0 - f.part) + b[c] as f32 * f.part).round() as u8)
                };
                let b = whole((0..(w * h) as usize).map(mix).collect());
                self.painted.insert(key, (Some(b.clone()), self.times));
                Some(b)
            }
            _ => None,
        }
    }

    fn scaled(&mut self, b: &Rc<Bitmap>, w: u32, h: u32) -> Rc<Bitmap> {
        if (w, h) == (b.width, b.height) {
            return b.clone();
        }
        let key = (Rc::as_ptr(b) as usize, w, h, 0);
        self.scaled.entry(key).or_insert_with(|| Rc::new(b.scaled(w, h))).clone()
    }

    /// An image for a tile with the given size, on `w` by `h` pixels. Drawings
    /// are made anew if they fit themselves to it, or would be blurred.
    fn sized(&mut self, b: &Rc<Bitmap>, tile: (f32, f32), w: u32, h: u32) -> Rc<Bitmap> {
        let rigid = self.rigid;
        let fits = move |v: &bitmap::Vector| match (v.width, v.height, v.ratio) {
            (Some(w), Some(h), _) if !v.fits || rigid => (w, h),
            (w, h, None) => (w.unwrap_or(tile.0), h.unwrap_or(tile.1)),
            _ => tile,
        };
        if let Some(v) = b.vector.as_ref().filter(|_| !self.moving.is_empty()) {
            self.note_extent(b, (fits(v), (w, h)));
        }
        let dark = self.dark && b.vector.as_ref().is_some_and(|v| v.has_schemes());
        let Some(v) = b.vector.as_ref().filter(|v| dark || v.width.is_none() || v.height.is_none() || w > b.width || v.fits && !self.rigid && (tile.0 * b.size.1 - tile.1 * b.size.0).abs() > b.size.0.max(b.size.1)) else {
            return self.scaled(b, w, h);
        };
        let key = (Rc::as_ptr(b) as usize, w, h, dark as u8 | (self.rigid as u8) << 1);
        if let Some(b) = self.scaled.get(&key) {
            return b.clone();
        }
        let new = Rc::new(svg::redraw(v, fits(v), (w, h), dark).unwrap_or_else(|| b.scaled(w, h)));
        self.scaled.insert(key, new.clone());
        new
    }

    /// The pixels of an image from `x0, y0` up to `x1, y1`.
    fn part(&mut self, b: &Rc<Bitmap>, [x0, y0, x1, y1]: [u32; 4]) -> Rc<Bitmap> {
        let make = || {
            let rows = (y0..y1).map(|y| (y * b.width) as usize);
            let pixels = rows.flat_map(|r| b.pixels[r + x0 as usize..r + x1 as usize].iter().copied()).collect();
            Rc::new(Bitmap { width: x1 - x0, height: y1 - y0, size: ((x1 - x0) as f32, (y1 - y0) as f32), pixels, vector: None, turned: 0, exact: None, wide: None })
        };
        self.parts.entry((Rc::as_ptr(b) as usize, [x0, y0, x1, y1])).or_insert_with(make).clone()
    }
}

/// Scroll offsets of the page and of scrollable elements.
#[derive(Clone, Debug, Default)]
pub struct Scroll {
    pub page: (f32, f32),
    pub elements: HashMap<NodeId, (f32, f32)>,
}

/// What highlights add to text.
struct Added {
    lines: Vec<(rustium_layout::Decoration, Color)>,
    stroke: Option<(f32, Color)>,
}

/// A part of a text, or a whole image, that is highlighted.
pub type Highlighted = (u32, u32, Rc<HighlightLook>);

/// Everything needed to paint a page or to look something up in it.
pub struct Scene<'a> {
    pub doc: &'a Document,
    pub styles: &'a StyleTree,
    pub page: &'a Fragment,
    pub scroll: &'a Scroll,
    /// Device pixels per CSS pixel.
    pub scale: f32,
    /// Highlighted parts of texts and what they look like, the topmost last.
    pub highlights: HashMap<NodeId, Vec<Highlighted>>,
    /// Elements that a view transition shows elsewhere.
    pub hidden: HashSet<NodeId>,
    /// Elements that must not change their look now, with the name of the
    /// picture to show instead.
    pub held: HashMap<NodeId, String>,
    /// The elements that were painted in one go, if someone wants to know.
    pub order: Option<RefCell<Vec<NodeId>>>,
}

/// What lies under a point.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hit {
    pub node: Option<NodeId>,
    /// Everything there, the topmost last.
    pub all: Vec<NodeId>,
    /// The boxes among it, with the pseudo-elements that some belong to.
    pub boxes: Vec<(NodeId, Option<rustium_css::selector::PseudoElement>)>,
    /// Scrollable boxes under the point, innermost last, with how far each
    /// can scroll.
    pub scrollers: Vec<(NodeId, Rect)>,
    /// The scroll bar under the point.
    pub bar: Option<Bar>,
}

/// A scroll bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    /// What it scrolls, if that is not the page.
    pub node: Option<NodeId>,
    pub vertical: bool,
    pub track: Rect,
    pub thumb: Rect,
    /// How far it can go, and from where.
    pub max: f32,
    pub min: f32,
    /// Where the pointer is on it, along its length.
    pub at: f32,
}

impl Bar {
    /// Places the bar for something that shows `track`'s length of its
    /// content and is scrolled to `pos`.
    pub fn new(node: Option<NodeId>, vertical: bool, track: Rect, pos: f32, (min, max): (f32, f32)) -> Bar {
        let (len, wide) = if vertical { (track.h(), track.w()) } else { (track.w(), track.h()) };
        let button = Bar::button(wide, len);
        let room = len - button * 2.0;
        let size = (room * len / (len + max - min)).max(17.0).min(room);
        let at = button + if max > min { (room - size) * (pos - min) / (max - min) } else { 0.0 };
        let thumb = if vertical {
            Rect::new(track.x0, track.y0 + at, wide, size)
        } else {
            Rect::new(track.x0 + at, track.y0, size, wide)
        };
        Bar { node, vertical, track, thumb, max, min, at: 0.0 }
    }
    /// The length of the buttons with arrows at both ends, if there is room.
    pub fn button(wide: f32, len: f32) -> f32 {
        if wide >= 14.0 && len > 45.0 { 18.0 } else { 0.0 }
    }
    /// How far to scroll for each pixel that the thumb moves.
    pub fn ratio(&self) -> f32 {
        let len = |r: &Rect| if self.vertical { r.h() } else { r.w() };
        let wide = if self.vertical { self.track.w() } else { self.track.h() };
        let button = Bar::button(wide, len(&self.track));
        (self.max - self.min) / (len(&self.track) - button * 2.0 - len(&self.thumb)).max(1.0)
    }
    fn paint(&self, s: &ComputedStyle, canvas: &mut Canvas, m: &Matrix, clip: &Clip) {
        let dark = s.text.dark;
        let (thumb, track) = match (s.scrollbar, s.text.scrollbar_color) {
            (_, Some((a, b))) => (premultiply(a), premultiply(b)),
            (Some((_, a, b, _)), _) => {
                let or = |c: Option<Color>, d: Pixel| c.map_or(d, premultiply);
                (or(a, [0; 4]), or(b, [0; 4]))
            }
            _ if dark => ([159, 159, 159, 255], [44, 44, 44, 255]),
            _ => ([139, 139, 139, 255], [252, 252, 252, 255]),
        };
        canvas.fill_rect(&self.track, m, &track, clip);
        if let Some((.., [round, gap])) = s.scrollbar {
            // Without anything to scroll there is no thumb.
            if self.max > 0.0 {
                let r = self.thumb.inset(gap, gap, gap, gap);
                let round = (round - gap).clamp(0.0, r.w().min(r.h()).max(0.0) / 2.0);
                canvas.fill_path(&Path::rounded(&r, &[(round, round); 4]), m, &thumb, clip);
            }
            return;
        }
        let wide = if self.vertical { self.track.w() } else { self.track.h() };
        let len = if self.vertical { self.track.h() } else { self.track.w() };
        if self.max > 0.0 {
            let side = wide / 5.0;
            let r = if self.vertical { self.thumb.inset(0.0, side, 0.0, side) } else { self.thumb.inset(side, 0.0, side, 0.0) };
            let round = r.w().min(r.h()) / 2.0;
            canvas.fill_path(&Path::rounded(&r, &[(round, round); 4]), m, &thumb, clip);
        }
        let button = Bar::button(wide, len);
        if button == 0.0 {
            return;
        }
        let t = &self.track;
        for end in [false, true] {
            let mid = if end { len - button / 2.0 } else { button / 2.0 };
            // An arrow head of rows that get wider.
            for i in 0..5 {
                let along = if end { mid + 1.0 - i as f32 } else { mid - 2.0 + i as f32 };
                let half = i as f32 + 0.5;
                let r = if self.vertical {
                    Rect::new(t.x0 + wide / 2.0 - half, t.y0 + along, half * 2.0, 1.0)
                } else {
                    Rect::new(t.x0 + along, t.y0 + wide / 2.0 - half, 1.0, half * 2.0)
                };
                canvas.fill_rect(&r, m, &thumb, clip);
            }
        }
    }
    /// Draws the page's own bars.
    pub fn paint_page(bars: &[Bar], root: &ComputedStyle, canvas: &mut Canvas, scale: f32) {
        let clip = Clip::new(canvas.bounds());
        for b in bars {
            b.paint(root, canvas, &Matrix::scale(scale, scale), &clip);
        }
    }
}

enum Target<'a> {
    Canvas(&'a mut Canvas),
    /// Nothing is drawn; the topmost box at this device position is recorded.
    Probe(f32, f32, Hit),
}

struct Painter<'a> {
    scene: &'a Scene<'a>,
    target: Target<'a>,
    fonts: &'a mut FontContext,
    res: &'a mut Resources,
    root_context: Context,
    /// Only text is drawn, in opaque black, to serve as a mask.
    stencil: bool,
    /// Whether anything on the page has a blend mode.
    blends: bool,
    /// Whether anything has a filter for what is behind it.
    backdrops: bool,
    /// The background of the canvas is still to be painted.
    root_waits: bool,
    /// Boxes that are placed outside of the stacking context that they are
    /// painted in, by its element.
    astray: HashMap<NodeId, Vec<Layer<'a>>>,
    /// The stacking context whose layers are looked for.
    within: Option<NodeId>,
    /// Looks for what is at a point everywhere.
    whole: bool,
}

/// The nested areas of a box that backgrounds refer to.
struct Boxes {
    border: Rect,
    padding: Rect,
    content: Rect,
    /// Lengths of an inline element on the lines before and after.
    beside: [f32; 4],
    /// The width of the border there, if it is divided among columns.
    lost: [f32; 4],
    /// What there is to scroll to, where it is now.
    scrolled: Option<Rect>,
    /// Set for the root element, whose background covers everything.
    canvas: Option<Rect>,
}


/// Draws an image layer of the mask of an SVG element.
#[allow(clippy::too_many_arguments)]
fn paint_mask_image(scene: &Scene, to: &mut Canvas, fonts: &mut FontContext, res: &mut Resources, s: &ComputedStyle, layers: &FillLayers, i: usize, boxes: &Boxes, cx: &Context) {
    let (target, root_context) = (Target::Canvas(to), cx.clone());
    let mut p = Painter { scene, target, fonts, res, root_context, stencil: false, blends: false, backdrops: false, root_waits: false, astray: HashMap::default(), within: None, whole: false };
    p.paint_image(s, layers, i, BoxArea::Border, boxes, &Corners::default(), cx);
}

impl Boxes {
    /// All of them are the same.
    fn all(r: Rect) -> Self {
        Boxes { border: r, padding: r, content: r, beside: [0.0; 4], lost: [0.0; 4], scrolled: None, canvas: None }
    }

    fn new(f: &Fragment, x: f32, y: f32) -> Self {
        let padding = padding_box(f, x, y);
        let mut p = f.padding;
        if let FragmentKind::Inline { .. } = f.kind {
            p = without_cuts(f, [0, 1, 2, 3].map(|i| f.style.padding[i].resolve(0.0)));
        }
        let mut around = [0.0; 4];
        if let FragmentKind::Inline { beside, .. } = f.kind {
            let [a, b] = f.style.text.writing_mode.line_sides();
            (around[a], around[b]) = (beside[0], beside[1]);
        }
        if let Some(b) = &f.beyond {
            around = b.sizes;
        }
        let content = padding.inset(p[TOP], p[RIGHT], p[BOTTOM], p[LEFT]);
        Boxes { border: border_box(f, x, y), padding, content, beside: around, lost: f.beyond.as_ref().map_or([0.0; 4], |b| b.border), scrolled: None, canvas: None }
    }

    /// The box through the middle of the border.
    fn middle(&self, s: &ComputedStyle) -> Rect {
        let e = [0, 1, 2, 3].map(|i| s.border(i) / 2.0);
        self.border.inset(e[TOP], e[RIGHT], e[BOTTOM], e[LEFT])
    }

    fn clip(&self, area: BoxArea, corners: &Corners, s: &ComputedStyle) -> (Rect, Corners) {
        if let Some(c) = self.canvas {
            return (c, *corners);
        }
        match area {
            BoxArea::Border | BoxArea::Text | BoxArea::Edge | BoxArea::EdgeText | BoxArea::Stroke | BoxArea::View | BoxArea::None => (self.border, *corners),
            BoxArea::Padding => (self.padding, inner_radii(*corners, s)),
            BoxArea::Content | BoxArea::Fill => {
                let (b, c) = (&self.border, &self.content);
                let edges = [c.y0 - b.y0, b.x1 - c.x1, b.y1 - c.y1, c.x0 - b.x0];
                (*c, shrink_radii(*corners, edges))
            }
        }
    }
}

/// Layer lists that are too short repeat.
fn pick<T: Copy>(list: &[T], i: usize) -> Option<T> {
    list.get(i % list.len().max(1)).copied()
}

/// State inherited down the tree while painting.
#[derive(Clone)]
struct Context {
    m: Matrix,
    clip: Clip,
    /// Top of the visible part of the nearest scroll container, for sticky
    /// positioning.
    /// How layers inside the current box appear, if not simply in its plane.
    lens: Option<Rc<Lens>>,
    /// The box about to be painted itself, if it was turned.
    plane: Option<Rc<Lens>>,
}

/// A box of a scene in space.
struct Plane<'f> {
    layer: Layer<'f>,
    depth: f32,
}

/// A positioned box waiting for its turn in the painting order.
#[derive(Clone)]
struct Layer<'f> {
    f: &'f Fragment,
    x: f32,
    y: f32,
    cx: Context,
    z: i32,
}

pub fn paint(scene: &Scene, canvas: &mut Canvas, fonts: &mut FontContext, res: &mut Resources) {
    let bounds = canvas.bounds();
    // Dark pages get the same backdrop as in Chrome.
    let dark = scene.page.children.first().is_some_and(|r| r.style.text.dark);
    canvas.fill_rect(
        &Rect { x0: bounds.x0 as f32, y0: bounds.y0 as f32, x1: bounds.x1 as f32, y1: bounds.y1 as f32 },
        &Matrix::IDENTITY,
        &if dark { [18, 18, 18, 255] } else { [255u8; 4] },
        &Clip::new(bounds),
    );
    Painter::new(scene, Target::Canvas(canvas), fonts, res, bounds).run();
}
/// Paints a page over what is on the canvas, for frames.
pub fn paint_over(scene: &Scene, canvas: &mut Canvas, fonts: &mut FontContext, res: &mut Resources) {
    let bounds = canvas.bounds();
    Painter::new(scene, Target::Canvas(canvas), fonts, res, bounds).run();
}

/// The stacking context that a box belongs to although it is placed in
/// something around it.
fn owner(scene: &Scene, f: &Fragment) -> Option<NodeId> {
    let fixed = f.style.position == Position::Fixed;
    if !fixed && f.style.position != Position::Absolute {
        return None;
    }
    let doc = scene.doc;
    let n = f.node.filter(|&n| doc.element(n).is_some_and(|e| e.state.layer == 0))?;
    let root = doc.document_element();
    for a in std::iter::successors(doc.flat_parent(n), |&p| doc.flat_parent(p)) {
        let Some(s) = scene.styles.get(a).filter(|_| Some(a) != root) else { return None };
        if s.display == Display::Contents {
            continue;
        }
        if s.holds_fixed() || !fixed && s.is_positioned() {
            return None;
        }
        if is_stacking_context(s) {
            return Some(a);
        }
    }
    None
}

/// Finds the boxes that belong to an element but are placed around it.
fn find_astray<'f>(scene: &Scene, parent: &'f Fragment, (x, y): (f32, f32), window: (f32, f32), node: NodeId, out: &mut Vec<(&'f Fragment, f32, f32)>) {
    for f in &parent.children {
        if f.hidden || matches!(f.kind, FragmentKind::Text(_) | FragmentKind::Shape(_)) {
            continue;
        }
        let (fx, fy) = if f.fixed { (window.0 + f.x, window.1 + f.y) } else { (x + f.x, y + f.y) };
        if is_layer(&f.style) && owner(scene, f) == Some(node) {
            out.push((f, fx, fy));
        }
        let (sx, sy) = f.node.filter(|_| is_scrolled(&f.style)).and_then(|n| scene.scroll.elements.get(&n)).copied().unwrap_or_default();
        find_astray(scene, f, (fx - sx, fy - sy), window, node, out);
    }
}

/// Paints an element with everything in it, as if nothing was around it.
/// `pieces` are its boxes, `at` is where its corner is among the pixels, and
/// only what is in `most` matters. Returns the picture and where it is, both
/// relative to the place of the pieces.
pub fn capture(scene: &Scene, node: NodeId, pieces: &[(&Fragment, f32, f32)], (dx, dy): (f32, f32), at: (f32, f32), most: &Rect, fonts: &mut FontContext, res: &mut Resources) -> Option<(Bitmap, Rect)> {
    let mut area: Option<Rect> = None;
    for (f, x, y) in pieces {
        let mut r = border_box(f, *x, *y);
        if !f.style.clips() {
            ink(f, *x, *y, &mut r);
        }
        area = Some(area.map_or(r, |a| Rect { x0: a.x0.min(r.x0), y0: a.y0.min(r.y0), x1: a.x1.max(r.x1), y1: a.y1.max(r.y1) }));
    }
    let mut area = area?;
    let mut astray = Vec::new();
    let (sx, sy) = scene.scroll.page;
    find_astray(scene, scene.page, (-dx - sx, -dy - sy), (-dx, -dy), node, &mut astray);
    for &(f, x, y) in &astray {
        let mut r = border_box(f, x, y);
        ink(f, x, y, &mut r);
        area = Rect { x0: area.x0.min(r.x0), y0: area.y0.min(r.y0), x1: area.x1.max(r.x1), y1: area.y1.max(r.y1) };
    }
    let area = area.inset(-100.0, -100.0, -100.0, -100.0);
    // As much as there would be in the window of what is closest to it.
    let part = |a: f32, b: f32, from: f32, to: f32| {
        let long = b - a;
        let start = a.min(to - long).max(from);
        (start, to.min(start + long))
    };
    let ((x0, x1), (y0, y1)) = (part(most.x0, most.x1, area.x0, area.x1), part(most.y0, most.y1, area.y0, area.y1));
    let area = Rect { x0, y0, x1, y1 };
    let k = scene.scale;
    let m = Matrix::scale(k, k).then(Matrix::translate(at.0, at.1));
    if area.is_empty() {
        return None;
    }
    let bounds = Bounds::around(&area.map(&m));
    let mut canvas = Canvas::layer(&bounds);
    let mut p = Painter::new(scene, Target::Canvas(&mut canvas), fonts, res, bounds);
    p.root_context.m = m;
    let cx = p.root_context.clone();
    p.backdrops = false;
    if !astray.is_empty() {
        let l = astray.into_iter().map(|(f, x, y)| Layer { f, x, y, cx: cx.clone(), z: f.style.z_index.unwrap_or(0) }).collect();
        p.astray.insert(node, l);
    }
    for (f, x, y) in pieces {
        p.paint_group(f, *x, *y, &cx, true);
    }
    cut_out(&canvas, k, at)
}

/// The elements that are painted as a unit, the topmost last.
pub fn paint_order(mut scene: Scene, fonts: &mut FontContext, res: &mut Resources) -> Vec<NodeId> {
    scene.order = Some(RefCell::default());
    hit_test(&scene, -1e5, -1e5, fonts, res);
    scene.order.map_or(Vec::new(), RefCell::into_inner)
}

/// What is not transparent on a canvas, and where it is.
fn cut_out(canvas: &Canvas, k: f32, at: (f32, f32)) -> Option<(Bitmap, Rect)> {
    let (w, h, b) = (canvas.width as usize, canvas.height as usize, canvas.bounds());
    let full = |y: &usize| canvas.pixels[y * w..(y + 1) * w].iter().any(|p| p[3] != 0);
    let (top, bottom) = ((0..h).find(full)?, (0..h).rev().find(full)? + 1);
    let (mut left, mut right) = (w, 0);
    for row in canvas.pixels.chunks_exact(w).take(bottom).skip(top) {
        left = row[..left].iter().position(|p| p[3] != 0).unwrap_or(left);
        right = row.iter().rposition(|p| p[3] != 0).map_or(right, |r| right.max(r + 1));
    }
    let pixels = canvas.pixels.chunks_exact(w).take(bottom).skip(top).flat_map(|r| &r[left..right]).copied().collect();
    let place = |v: usize, from: i32, at: f32| (v as i32 + from) as f32 / k - at;
    let r = Rect { x0: place(left, b.x0, at.0), y0: place(top, b.y0, at.1), x1: place(right, b.x0, at.0), y1: place(bottom, b.y0, at.1) };
    let (w, h) = ((right - left) as u32, (bottom - top) as u32);
    Some((Bitmap { width: w, height: h, size: (w as f32 / k, h as f32 / k), pixels, vector: None, turned: 1, exact: None, wide: None }, r))
}

/// Paints what can be seen of the page for the picture of its root.
/// `solid` says that nothing can be seen through it.
pub fn capture_page(scene: &Scene, (w, h): (f32, f32), solid: bool, fonts: &mut FontContext, res: &mut Resources) -> Option<(Bitmap, Rect)> {
    let mut canvas = Canvas::new((w * scene.scale).round().max(1.0) as i32, (h * scene.scale).round().max(1.0) as i32);
    if solid { paint(scene, &mut canvas, fonts, res) } else { paint_over(scene, &mut canvas, fonts, res) }
    cut_out(&canvas, scene.scale, (0.0, 0.0))
}

/// Finds what is at a position given in CSS pixels relative to the viewport.
pub fn hit_test(scene: &Scene, x: f32, y: f32, fonts: &mut FontContext, res: &mut Resources) -> Hit {
    let huge = Bounds { x0: -1_000_000, y0: -1_000_000, x1: 1_000_000, y1: 1_000_000 };
    let target = Target::Probe(x * scene.scale, y * scene.scale, Hit::default());
    let mut p = Painter::new(scene, target, &mut *fonts, &mut *res, huge);
    p.run();
    // Some boxes are found through others, which might have been left out.
    if !p.astray.is_empty() || !scene.doc.scopes.is_empty() {
        let target = Target::Probe(x * scene.scale, y * scene.scale, Hit::default());
        p = Painter::new(scene, target, fonts, res, huge);
        p.whole = true;
        p.run();
    }
    match p.target {
        Target::Probe(_, _, h) => h,
        Target::Canvas(_) => unreachable!(),
    }
}

/// Paints the contents of a `foreignObject` element, or finds what is at a
/// device position.
#[allow(clippy::too_many_arguments)]
fn paint_foreign(
    scene: &Scene,
    f: &Fragment,
    m: &Matrix,
    clip: &Clip,
    probe: Option<(f32, f32)>,
    canvas: &mut Canvas,
    fonts: &mut FontContext,
    res: &mut Resources,
) -> Vec<NodeId> {
    let cx = Context { m: *m, clip: clip.clone(), lens: None, plane: None };
    let target = match probe {
        Some((x, y)) => Target::Probe(x, y, Hit::default()),
        None => Target::Canvas(canvas),
    };
    let root_context = cx.clone();
    let blends = effects::blends_within(f, scene);
    let mut p =
        Painter { scene, target, fonts, res, root_context, stencil: false, blends, backdrops: false, root_waits: false, astray: HashMap::default(), within: None, whole: false };
    p.paint_unit(f, f.x, f.y, &cx, true);
    match p.target {
        Target::Probe(_, _, h) => h.all,
        Target::Canvas(_) => Vec::new(),
    }
}

/// Whether a box shows the view transition of the element that it is in.
fn is_apart(f: &Fragment) -> bool {
    !f.style.raw.is_empty() && f.style.raw(rustium_css::effects::APART).is_some()
}

fn is_layer(s: &ComputedStyle) -> bool {
    s.is_positioned() || s.item && s.z_index.is_some() || s.opacity < 1.0 || s.is_transformed() || s.mask.has_image() || s.is_effect()
}

fn is_stacking_context(s: &ComputedStyle) -> bool {
    s.z_index.is_some() && (s.is_positioned() || s.item)
        || s.opacity < 1.0
        || s.is_transformed()
        || s.mask.has_image()
        || s.is_effect()
        || matches!(s.position, Position::Fixed | Position::Sticky)
}

fn is_inline_level(f: &Fragment) -> bool {
    !matches!(f.kind, FragmentKind::Box | FragmentKind::Replaced(_)) || f.style.display.is_inline_level() || f.style.item
}

fn border_box(f: &Fragment, x: f32, y: f32) -> Rect {
    Rect::new(x, y, f.w, f.h).inset(f.outside[TOP], f.outside[RIGHT], f.outside[BOTTOM], f.outside[LEFT])
}

fn padding_box(f: &Fragment, x: f32, y: f32) -> Rect {
    let s = &f.style;
    border_box(f, x, y).inset(
        s.border(TOP) + f.bars[TOP],
        s.border(RIGHT) + f.bars[RIGHT],
        s.border(BOTTOM) + f.bars[BOTTOM],
        s.border(LEFT) + f.bars[LEFT],
    )
}

/// What is on the sides of a box, less where an inline element was cut at the
/// end of a line.
fn without_cuts(f: &Fragment, mut sides: [f32; 4]) -> [f32; 4] {
    if let FragmentKind::Inline { left, right, .. } = f.kind {
        let [a, b] = f.style.text.writing_mode.line_sides();
        sides[a] = if left { sides[a] } else { 0.0 };
        sides[b] = if right { sides[b] } else { 0.0 };
    }
    sides
}

/// Corner radii, scaled down when neighbours would overlap.
fn radii(s: &ComputedStyle, r: &Rect) -> Corners {
    let (w, h) = (r.w(), r.h());
    if s.appearance == Appearance::Radio {
        return [(w / 2.0, h / 2.0); 4].into();
    }
    if !s.raw.is_empty() && s.raw("border-shape").is_some() {
        return Corners::default();
    }
    let out = [0, 1, 2, 3].map(|i| {
        let (x, y) = &s.border_radius[i];
        (x.resolve(w).max(0.0), y.resolve(h).max(0.0))
    });
    let out = Corners { shape: if s.raw.is_empty() { [1.0; 4] } else { s.corner_shapes() }, ..out.into() };
    effects::fit_corners(out, r)
}

fn inner_radii(outer: Corners, s: &ComputedStyle) -> Corners {
    shrink_radii(outer, [s.border(TOP), s.border(RIGHT), s.border(BOTTOM), s.border(LEFT)])
}

/// The shape in `shape-outside` as polygons, measured from the corner of the
/// border box. `None` if the margin box counts.
pub fn float_shape(f: &Fragment, res: &Resources) -> Option<Vec<Vec<(f32, f32)>>> {
    let s = &f.style;
    let boxes = Boxes::new(f, 0.0, 0.0);
    let b = &boxes.border;
    if let Some(image) = s.shape_image() {
        let threshold = match s.raw("shape-image-threshold").and_then(|v| v.first()) {
            Some(rustium_css::tokenizer::Token::Number(n)) => n.clamp(0.0, 1.0),
            Some(rustium_css::tokenizer::Token::Percentage(n)) => (n / 100.0).clamp(0.0, 1.0),
            _ => 0.0,
        };
        let c = &boxes.content;
        let (w, h) = (c.w().ceil().min(4096.0) as u32, c.h().ceil().min(4096.0) as u32);
        if w == 0 || h == 0 {
            return Some(Vec::new());
        }
        let bitmap = match &image {
            Image::Url(u) => {
                let b = res.images.get(&**u)?;
                let drawn = b.vector.as_ref().and_then(|v| svg::redraw(v, (c.w(), c.h()), (w, h), false));
                Some(drawn.unwrap_or_else(|| b.scaled(w, h)))
            }
            _ => None,
        };
        let local = Rect::new(0.0, 0.0, c.w(), c.h());
        let paint = if let Image::Gradient(g) = &image { gradient_paint(g, &local, s.text.color, &Matrix::IDENTITY) } else { None };
        let seen = |x: u32, y: u32| {
            let p = match (&bitmap, &paint) {
                (Some(b), _) => b.pixels[(y * w + x) as usize],
                (_, Some(p)) => p.at(x as f32 + 0.5, y as f32 + 0.5),
                _ => [0; 4],
            };
            p[3] as f32 > threshold * 255.0
        };
        // Rows that are alike make one rectangle.
        let mut rows: Vec<(u32, u32, u32, u32)> = Vec::new();
        for y in 0..h {
            let Some(from) = (0..w).find(|&x| seen(x, y)) else { continue };
            let to = (0..w).rev().find(|&x| seen(x, y)).unwrap_or(from) + 1;
            match rows.last_mut() {
                Some(r) if r.3 == y && (r.0, r.1) == (from, to) => r.3 = y + 1,
                _ => rows.push((from, to, y, y + 1)),
            }
        }
        let place = |(x0, x1, y0, y1): (u32, u32, u32, u32)| {
            let ([x0, x1], [y0, y1]) = ([x0, x1].map(|x| c.x0 + x as f32), [y0, y1].map(|y| c.y0 + y as f32));
            vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
        };
        return Some(rows.into_iter().map(place).collect());
    }
    let (shape, half) = rustium_css::effects::float_area(s.raw("shape-outside")?)?;
    let m = f.margin;
    let area = match shape.area {
        _ if half => boxes.middle(s),
        RefBox::Margin => b.inset(-m[TOP], -m[RIGHT], -m[BOTTOM], -m[LEFT]),
        RefBox::Half => boxes.middle(s),
        RefBox::Border | RefBox::Stroke | RefBox::View => *b,
        RefBox::Padding => boxes.padding,
        RefBox::Content | RefBox::Fill => boxes.content,
    };
    let path = match &shape.shape {
        Some(shape) => effects::shape_path(shape, &area),
        None => {
            let corners = radii(s, b);
            let edges = [area.y0 - b.y0, b.x1 - area.x1, b.y1 - area.y1, area.x0 - b.x0];
            // Small radii grow less than the margin, so that corners that are
            // almost square stay so.
            let grown = |r: (f32, f32), h: usize, v: usize| {
                let one = |r: f32, m: f32| {
                    let k = if m > 0.0 && r < m { 1.0 + (r / m - 1.0).powi(3) } else { 1.0 };
                    r + m * k
                };
                (one(r.0, -edges[h]).max(0.0), one(r.1, -edges[v]).max(0.0))
            };
            let radii = if shape.area == RefBox::Margin {
                let c = &corners.radii;
                let grown = [grown(c[0], LEFT, TOP), grown(c[1], RIGHT, TOP), grown(c[2], RIGHT, BOTTOM), grown(c[3], LEFT, BOTTOM)];
                Corners { shape: corners.shape, ..grown.into() }
            } else {
                shrink_radii(corners, edges)
            };
            Path::rounded(&area, radii)
        }
    };
    Some(path.polygons)
}

/// Whether what is in a box can be moved. The text of an input can, although
/// it is not a scroll container.
fn is_scrolled(s: &ComputedStyle) -> bool {
    s.is_scroll_container() || s.own_look == Appearance::TextField && s.overflow_x == Overflow::Clip
}

/// The outline that `clip-path` cuts a box with.
fn clip_outline(f: &Fragment, x: f32, y: f32, c: &rustium_css::effects::ClipPath) -> Path {
    let boxes = Boxes::new(f, x, y);
    let area = match c.area {
        RefBox::Margin => effects::margin_box(f, x, y),
        RefBox::Half => boxes.middle(&f.style),
        RefBox::Border | RefBox::Stroke | RefBox::View => boxes.border,
        RefBox::Padding => boxes.padding,
        RefBox::Content | RefBox::Fill => boxes.content,
    };
    match &c.shape {
        Some(shape @ rustium_css::effects::BasicShape::Path { .. }) if f.style.zoom != 1.0 && f.style.zoom > 0.0 => {
            // Path data does not know that it is larger.
            let mut path = effects::shape_path(shape, &Rect::new(0.0, 0.0, 0.0, 0.0));
            path.polygons.iter_mut().flatten().for_each(|p| *p = (p.0 * f.style.zoom + area.x0, p.1 * f.style.zoom + area.y0));
            path
        }
        Some(shape) => effects::shape_path(shape, &area),
        None => {
            let b = &boxes.border;
            let edges = [area.y0 - b.y0, b.x1 - area.x1, b.y1 - area.y1, area.x0 - b.x0];
            let corners = radii(&f.style, b);
            let grown = shrink_radii(corners, edges);
            Path::rounded(&area, Corners { radii: [0, 1, 2, 3].map(|i| if corners[i].0 > 0.0 { grown[i] } else { (0.0, 0.0) }), ..grown })
        }
    }
}
/// The rectangles outside of which nothing in a box is seen, relative to it:
/// because of its overflow, and around its `clip-path`.
pub fn clip_boxes(f: &Fragment) -> [Option<Rect>; 2] {
    let path = f.style.clip_path().map(|c| {
        let mut r: Option<Rect> = None;
        for &(x, y) in clip_outline(f, 0.0, 0.0, &c).polygons.iter().flatten() {
            let r = r.get_or_insert(Rect { x0: x, y0: y, x1: x, y1: y });
            *r = Rect { x0: r.x0.min(x), y0: r.y0.min(y), x1: r.x1.max(x), y1: r.y1.max(y) };
        }
        // Where nothing is left, it should not even touch anything.
        r.filter(|r| r.w() > 0.0 && r.h() > 0.0).unwrap_or(Rect::new(-1e9, -1e9, 0.0, 0.0))
    });
    [clip_area(f, 0.0, 0.0).map(|c| c.0), path]
}
/// The inside of a box's borders and scroll bars, relative to it.
pub fn port_box(f: &Fragment) -> Rect {
    padding_box(f, 0.0, 0.0)
}

/// Where what is in a box is cut off, with the corners of that area.
fn clip_area(f: &Fragment, x: f32, y: f32) -> Option<(Rect, Corners)> {
    let s = &f.style;
    let outer = border_box(f, x, y);
    if s.skipped {
        return Some((Rect::new(outer.x0, outer.y0, 0.0, 0.0), Corners::default()));
    }
    let replaced = matches!(f.kind, FragmentKind::Replaced(_));
    if is_scrolled(s) && !replaced {
        return Some((padding_box(f, x, y), inner_radii(radii(s, &outer), s)));
    }
    let contained = if replaced { s.contains_paint_if_replaced() } else { s.contains_paint() };
    if !s.clips() && !contained {
        return None;
    }
    let (edge, by) = s.clip_margin();
    let edge = edge.unwrap_or(if replaced { ClipBox::Content } else { ClipBox::Padding });
    let sides = [TOP, RIGHT, BOTTOM, LEFT].map(|i| {
        let border = if edge == ClipBox::Border { 0.0 } else { s.border(i) };
        border + if edge == ClipBox::Content { f.padding[i] } else { 0.0 } - by
    });
    let mut r = outer.inset(sides[0], sides[1], sides[2], sides[3]);
    let mut b = [0.0; 4];
    for (side, v) in [TOP, RIGHT, BOTTOM, LEFT].into_iter().zip(sides) {
        b[side] = v;
    }
    let mut corners = grow_radii(radii(s, &outer), b);
    // Only one of the axes may be cut.
    const FAR: f32 = 1e7;
    if !contained && s.overflow_x == Overflow::Visible {
        (r.x0, r.x1, corners) = (-FAR, FAR, Corners::default());
    }
    if !contained && s.overflow_y == Overflow::Visible {
        (r.y0, r.y1, corners) = (-FAR, FAR, Corners::default());
    }
    Some((r, corners))
}

/// Corner radii after moving each edge inwards, or outwards where the
/// distance is negative; sharp corners stay sharp.
fn grow_radii(outer: Corners, b: [f32; 4]) -> Corners {
    let to = shrink_radii(outer, b);
    Corners { radii: [0, 1, 2, 3].map(|i| if outer[i].0 > 0.0 && outer[i].1 > 0.0 { to[i] } else { (0.0, 0.0) }), ..to }
}

/// Corner radii after moving each edge inwards.
fn shrink_radii(outer: Corners, b: [f32; 4]) -> Corners {
    let shrink = |r: (f32, f32), h: usize, v: usize| ((r.0 - b[h]).max(0.0), (r.1 - b[v]).max(0.0));
    let radii = [
        shrink(outer[0], LEFT, TOP),
        shrink(outer[1], RIGHT, TOP),
        shrink(outer[2], RIGHT, BOTTOM),
        shrink(outer[3], LEFT, BOTTOM),
    ];
    outer.moved(b, radii)
}

/// Whether what does not fit in a box sticks out to the left, and at the top.
fn backwards(f: &Fragment) -> (bool, bool) {
    let s = &f.style;
    let (mut left, mut up) = s.text.course().backwards();
    if matches!(s.display, Display::Flex | Display::InlineFlex) {
        let row = matches!(s.flex_direction, FlexDirection::Row | FlexDirection::RowReverse);
        let main = matches!(s.flex_direction, FlexDirection::RowReverse | FlexDirection::ColumnReverse);
        let cross = s.flex_wrap.is_reverse();
        // Rows go along the lines of text.
        let across = row == (s.text.course().inline_sides()[0] % 2 == 1);
        (left, up) = if across { (left ^ main, up ^ cross) } else { (left ^ cross, up ^ main) };
    }
    (left, up)
}

/// The area of everything inside a fragment, relative to its border box, whose
/// top left corner is always part of it. Fixed boxes and clipped content do
/// not count.
pub fn content_area(f: &Fragment) -> Rect {
    fn extent(f: &Fragment, x: f32, y: f32, around: Option<&Space>, whole: &Fragment, all: &mut Rect) {
        let (left, up) = backwards(whole);
        let scrolls = whole.style.is_scroll_container() || whole.node.is_none();
        let edges = padding_box(whole, 0.0, 0.0);
        if let (Some([x0, y0, x1, y1]), None, false) = (f.flow, around, f.style.is_scroll_container()) {
            // Lines are as wide as what is in them with its margins.
            let r = Rect { x0: x + x0, y0: y + y0, x1: x + x1, y1: y + y1 };
            if r.x1 > r.x0 && r.y1 > r.y0 && r.x1 > edges.x0 && r.y1 > edges.y0 && r.x0 < edges.x1 && r.y0 < edges.y1 {
                *all = Rect { x0: all.x0.min(r.x0), y0: all.y0.min(r.y0), x1: all.x1.max(r.x1), y1: all.y1.max(r.y1) };
            }
        }
        for c in f.children.iter().filter(|c| !c.fixed && !is_apart(c)) {
            // Sticky boxes count where they would be otherwise.
            let (cx, cy) = (x + c.x - c.stuck.0, y + c.y - c.stuck.1);
            let mut r = Rect::new(cx, cy, c.w, c.h);
            let is_box = matches!(c.kind, FragmentKind::Box | FragmentKind::Replaced(_));
            let mut own = None;
            if is_box && (around.is_some() || c.style.is_transformed()) {
                let around = around.copied().unwrap_or(Space::IDENTITY);
                let space = if c.style.is_transformed() { around.then(box_space(c, r)) } else { around };
                own = Some(space_below(&c.style, &r, space));
                r = space.projection().bounds(&r);
            } else if let Some(s) = around {
                r = s.projection().bounds(&r);
            }
            // What cannot be scrolled to does not make more room elsewhere.
            let beyond = scrolls && (if left { r.x0 >= edges.x1 } else { r.x1 <= edges.x0 } || if up { r.y0 >= edges.y1 } else { r.y1 <= edges.y0 });
            // Boxes without a width still are as high as they are.
            let thin = !scrolls && is_box && std::ptr::eq(f, whole) && !c.style.is_out_of_flow() && (r.w() > 0.0 || r.h() > 0.0);
            if !beyond && (thin || r.w() > 0.0 && r.h() > 0.0) {
                all.x0 = all.x0.min(r.x0);
                all.y0 = all.y0.min(r.y0);
                all.x1 = all.x1.max(r.x1);
                all.y1 = all.y1.max(r.y1);
            }
            let (h, v) = (c.style.overflow_x != Overflow::Visible, c.style.overflow_y != Overflow::Visible);
            match own.as_ref().or(around) {
                _ if is_box && !c.style.raw.is_empty() && (c.style.contains_paint() || c.style.containment().layout) => {}
                // Mostly nothing comes out of a box.
                None if c.tight().is_some_and(|a| cx + a[0] >= all.x0 && cy + a[1] >= all.y0 && cx + a[2] <= all.x1 && cy + a[3] <= all.y1) => {}
                around if !c.style.clips() => extent(c, cx, cy, around, whole, all),
                // Clipped on one axis only.
                None if h != v => {
                    let mut below = r;
                    extent(c, cx, cy, None, whole, &mut below);
                    if h {
                        (below.x0, below.x1) = (r.x0, r.x1);
                    } else {
                        (below.y0, below.y1) = (r.y0, r.y1);
                    }
                    *all = Rect { x0: all.x0.min(below.x0), y0: all.y0.min(below.y0), x1: all.x1.max(below.x1), y1: all.y1.max(below.y1) };
                }
                _ => {}
            }
        }
    }
    // Bars and borders at the start are no room to scroll to.
    let p = if f.style.is_scroll_container() { padding_box(f, 0.0, 0.0) } else { Rect::new(0.0, 0.0, 0.0, 0.0) };
    let mut all = Rect::new(p.x0, p.y0, 0.0, 0.0);
    extent(f, 0.0, 0.0, None, f, &mut all);
    all
}

/// The scroll bars of a box.
fn bars_of(f: &Fragment, x: f32, y: f32, scroll: &Scroll) -> Vec<Bar> {
    if f.bars == [0.0; 4] {
        return Vec::new();
    }
    let (p, max) = (padding_box(f, x, y), scroll_range(f));
    let at = f.node.and_then(|n| scroll.elements.get(&n).copied()).unwrap_or_default();
    let mut out = Vec::new();
    // Space may be kept for bars that are not there.
    let shown = |o: Overflow, far: f32| o == Overflow::Scroll || o == Overflow::Auto && far > 0.5;
    let [top, right, bottom, left] = f.bars;
    if right.max(left) > 0.0 && shown(f.style.overflow_y, max.h()) {
        let first = f.style.text.rtl && !f.style.is_vertical() && left > 0.0;
        let at_side = if first { Rect::new(p.x0 - left, p.y0, left, p.h()) } else { Rect::new(p.x1, p.y0, right, p.h()) };
        out.push(Bar::new(f.node, true, at_side, at.1, (max.y0, max.y1)));
    }
    if bottom.max(top) > 0.0 && shown(f.style.overflow_x, max.w()) {
        out.push(Bar::new(f.node, false, Rect::new(p.x0, p.y1, p.w(), bottom), at.0, (max.x0, max.x1)));
    }
    out
}

/// The area that a box can scroll to, relative to its border box. It has the
/// padding box in it.
pub fn scroll_area(f: &Fragment) -> Rect {
    let p = padding_box(f, 0.0, 0.0);
    let mut all = content_area(f);
    let (left, up) = backwards(f);
    if let Some([x0, y0, x1, y1]) = f.flow {
        all.x0 = all.x0.min(x0);
        all.y0 = all.y0.min(y0);
        all.x1 = all.x1.max(x1);
        all.y1 = all.y1.max(y1);
    }
    Rect {
        x0: if left { all.x0.min(p.x0) } else { p.x0 },
        y0: if up { all.y0.min(p.y0) } else { p.y0 },
        x1: if left { p.x1 } else { all.x1.max(p.x1) },
        y1: if up { p.y1 } else { all.y1.max(p.y1) },
    }
}

/// How far a box's content can scroll in each direction. Nothing is scrolled
/// at zero.
pub fn scroll_range(f: &Fragment) -> Rect {
    let (p, all) = (padding_box(f, 0.0, 0.0), scroll_area(f));
    let mut r = Rect { x0: all.x0 - p.x0, y0: all.y0 - p.y0, x1: all.x1 - p.x1, y1: all.y1 - p.y1 };
    let field = is_scrolled(&f.style) && !f.style.is_scroll_container();
    if field {
        // The text of a field ends at its padding.
        let (c, [a, b]) = (content_area(f), f.style.text.course().inline_sides());
        let pad = |i: usize| if i == a || i == b { f.padding[i] } else { 0.0 };
        if a % 2 == 1 {
            (r.x0, r.x1) = (if c.x0 < 0.0 { c.x0 - p.x0 - pad(LEFT) } else { 0.0 }, (c.x1 - p.x1 + pad(RIGHT)).max(0.0));
        } else {
            (r.y0, r.y1) = (if c.y0 < 0.0 { c.y0 - p.y0 - pad(TOP) } else { 0.0 }, (c.y1 - p.y1 + pad(BOTTOM)).max(0.0));
        }
    }
    let still = |o| o == Overflow::Visible || o == Overflow::Clip && !field;
    if still(f.style.overflow_x) {
        (r.x0, r.x1) = (0.0, 0.0);
    }
    if still(f.style.overflow_y) {
        (r.y0, r.y1) = (0.0, 0.0);
    }
    r
}

impl<'a> Painter<'a> {
    fn new(
        scene: &'a Scene<'a>,
        target: Target<'a>,
        fonts: &'a mut FontContext,
        res: &'a mut Resources,
        bounds: Bounds,
    ) -> Self {
        let root = Context { m: Matrix::scale(scene.scale, scene.scale), clip: Clip::new(bounds), lens: None, plane: None };
        let draws = matches!(target, Target::Canvas(_));
        let blends = draws && effects::blends_anywhere(scene.page, scene);
        let backdrops = draws && effects::any(scene.page, &|s| !s.backdrop_filters().is_empty());
        Painter { scene, target, fonts, res, root_context: root, stencil: false, blends, backdrops, root_waits: false, astray: HashMap::default(), within: None, whole: false }
    }


    fn run(&mut self) {
        // What blends at the top blends with the page only.
        let cx = self.root_context.clone();
        let area = match &self.target {
            Target::Canvas(c) => cx.clip.bounds.intersect(&c.bounds()),
            _ => return self.paint_page(),
        };
        match self.blends && !area.is_empty() {
            true => {
                let mut layer = Canvas::group(&area);
                self.nested(&mut layer).paint_page();
                if let Target::Canvas(c) = &mut self.target {
                    c.place(layer, 1.0, Operator::SourceOver, &cx.clip);
                }
            }
            false => self.paint_page(),
        }
    }

    fn paint_page(&mut self) {
        let page = self.scene.page;
        let (sx, sy) = self.scene.scroll.page;
        if !self.scene.hidden.is_empty() && page.children.first().and_then(|r| r.node).is_some_and(|n| self.scene.hidden.contains(&n)) {
            // Only what is over the root is left.
            let cx = self.root_context.clone();
            let mut units = Vec::new();
            for f in page.children.iter().chain(page.children.iter().take(1).flat_map(|r| &r.children)) {
                let over = |n| self.scene.doc.overlay.is_some() && Some(self.scene.doc.root(n)) == self.scene.doc.overlay && !self.scene.hidden.contains(&n);
                if f.node.is_some_and(over) {
                    match owner(self.scene, f) {
                        Some(o) => self.astray.entry(o).or_default().push(Layer { f, x: f.x, y: f.y, cx: cx.clone(), z: f.style.z_index.unwrap_or(0) }),
                        None => units.push(f),
                    }
                }
            }
            for f in units {
                self.paint_unit(f, f.x, f.y, &cx, true);
            }
            return;
        }
        let mut cx = self.root_context.clone();
        // Whole device pixels keep text crisp while scrolling.
        let k = self.scene.scale;
        let snap = |v: f32| (v * k).round() / k;
        cx.m = cx.m.then(Matrix::translate(-snap(sx), -snap(sy)));
        if let Some(root) = page.children.first().filter(|r| r.style.has_background()) {
            // The root element's background covers the whole canvas. It takes
            // part in the effects of the element.
            self.root_waits = is_layer(&root.style) && !root.style.is_transformed();
            if !self.root_waits {
                self.paint_canvas(root, root.x, root.y, &cx);
            }
        }
        self.paint_contents(page, 0.0, 0.0, &cx, true);
    }

    fn paint_canvas(&mut self, root: &Fragment, x: f32, y: f32, cx: &Context) {
        let mut boxes = Boxes::new(root, x, y);
        boxes.canvas = Some(self.viewport_rect(cx));
        self.paint_background(root, &boxes, &Corners::default(), (x, y), cx);
    }

    /// Records a hit on the box of a fragment if the probed point is inside.
    fn probe_box(&mut self, f: &Fragment, r: &Rect, cx: &Context) {
        // Blocks inside of an inline element take all of the line.
        let node = f.node.or(f.split);
        if self.probe(node.or(f.of.map(|o| o.0)), &f.style, r, cx) {
            if let Target::Probe(_, _, hit) = &mut self.target {
                hit.boxes.extend(hit.node.map(|n| (n, f.of.filter(|_| node.is_none()).map(|o| o.1))));
            }
        }
    }
    /// Whether a point that is looked for is in no part of a box.
    fn misses(&self, f: &Fragment, x: f32, y: f32, cx: &Context) -> bool {
        let Target::Probe(px, py, _) = self.target else { return false };
        if self.whole || cx.lens.is_some() || cx.plane.is_some() {
            return false;
        }
        let Some([x0, y0, x1, y1]) = f.reach() else { return false };
        let r = Rect { x0: x + x0 - 1.0, y0: y + y0 - 1.0, x1: x + x1 + 1.0, y1: y + y1 + 1.0 }.map(&cx.m);
        !(r.x0 <= px && px <= r.x1 && r.y0 <= py && py <= r.y1)
    }
    /// Records a hit if the probed point is inside.
    fn probe(&mut self, node: Option<NodeId>, s: &ComputedStyle, r: &Rect, cx: &Context) -> bool {
        let Target::Probe(px, py, hit) = &mut self.target else { return false };
        if s.text.pointer_events == PointerEvents::None || s.is_inert() || !s.text.visible || !cx.clip.contains(*px, *py) {
            return false;
        }
        let Some((x, y)) = cx.m.invert().map(|i| i.apply(*px, *py)) else { return false };
        // Text right in a shadow tree belongs to the host.
        let node = node.map(|n| self.scene.doc.shadow(n).map_or(n, |s| s.host));
        if r.contains(x, y) && node.is_some() {
            hit.node = node;
            hit.all.extend(node);
            return true;
        }
        false
    }

    /// Whether the probed point is not cut off by round corners.
    fn in_corners(&self, s: &ComputedStyle, r: &Rect, cx: &Context) -> bool {
        let corners = radii(s, r);
        if corners.is_square() {
            return true;
        }
        let Target::Probe(x, y, _) = self.target else { return true };
        cx.m.invert().map(|i| i.apply(x, y)).is_some_and(|p| Path::rounded(r, &corners).contains(p.0, p.1))
    }

    /// Records the box's scroll bar if the probed point is on it.
    fn probe_bars(&mut self, f: &Fragment, x: f32, y: f32, cx: &Context) {
        let Target::Probe(px, py, hit) = &mut self.target else { return };
        if !cx.clip.contains(*px, *py) {
            return;
        }
        let Some((px, py)) = cx.m.invert().map(|i| i.apply(*px, *py)) else { return };
        if border_box(f, x, y).contains(px, py) {
            let on = bars_of(f, x, y, self.scene.scroll).into_iter().find(|b| b.track.contains(px, py));
            hit.bar = on.map(|b| Bar { at: if b.vertical { py - b.track.y0 } else { px - b.track.x0 }, ..b });
        }
    }

    fn drawing(&self) -> bool {
        matches!(self.target, Target::Canvas(_))
    }

    /// Paints a box as a unit. `own_layers` is false when positioned
    /// descendants belong to an enclosing stacking context.
    fn paint_unit(&mut self, f: &'a Fragment, x: f32, y: f32, cx: &Context, own_layers: bool) {
        if let Some(o) = &self.scene.order {
            o.borrow_mut().extend(f.node);
        }
        if f.style.preserves_3d() && !cx.lens.as_ref().is_some_and(|l| l.kept) {
            // Everything in the same space is sorted by depth.
            let mut planes = Vec::new();
            self.gather(Layer { f, x, y, cx: cx.clone(), z: 0 }, &mut planes);
            planes.sort_by(|a, b| a.depth.total_cmp(&b.depth));
            for Plane { layer: l, .. } in &planes {
                self.paint_plane(l.f, l.x, l.y, &l.cx, true);
            }
            return;
        }
        self.paint_plane(f, x, y, cx, own_layers);
    }

    /// A box and those that share its space.
    fn gather(&mut self, l: Layer<'a>, out: &mut Vec<Plane<'a>>) {
        let f = l.f;
        let (cx, _, _) = turned(f, l.x, l.y, &l.cx);
        let mut inside = Vec::new();
        if f.style.preserves_3d() {
            let (inner, x, y) = self.layer_context(f, l.x, l.y, &cx);
            self.collect_layers(f, x, y, &inner, &mut inside);
            inside.retain(|l| l.cx.lens.as_ref().is_some_and(|l| l.kept));
            inside.sort_by_key(|l| (l.z, l.f.order));
        }
        let r = border_box(f, l.x, l.y);
        let depth = cx.plane.map_or(0.0, |p| p.space.depth((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0));
        let after = inside.split_off(inside.partition_point(|l| l.z < 0));
        for l in inside {
            self.gather(l, out);
        }
        out.push(Plane { layer: l, depth: (depth * 100.0).round() });
        for l in after {
            self.gather(l, out);
        }
    }

    fn paint_plane(&mut self, f: &'a Fragment, x: f32, y: f32, cx: &Context, own_layers: bool) {
        let (mut cx, projection, hidden) = turned(f, x, y, cx);
        if cx.clip.is_empty() || hidden {
            return;
        }
        let Some(p) = projection else { return self.paint_group(f, x, y, &cx, own_layers) };
        // The box is drawn flat, then as seen from the viewer's position.
        let Some(back) = cx.m.invert() else { return };
        let to = Space::from(cx.m).then(p.space()).then(back.into()).projection();
        let Some(from) = to.invert() else { return };
        if let Target::Probe(px, py, _) = &mut self.target {
            let outside = (*px, *py);
            let (u, v, _) = from.apply(*px, *py);
            if !cx.clip.contains(*px, *py) || to.apply(u, v).2 <= 0.0 {
                return;
            }
            (*px, *py) = (u, v);
            cx.clip = Clip::new(Bounds { x0: -1_000_000, y0: -1_000_000, x1: 1_000_000, y1: 1_000_000 });
            self.paint_group(f, x, y, &cx, own_layers);
            if let Target::Probe(px, py, _) = &mut self.target {
                (*px, *py) = outside;
            }
            return;
        }
        let clip = cx.clip.clone();
        let mut area = border_box(f, x, y);
        ink(f, x, y, &mut area);
        let mut area = area.inset(-60.0, -60.0, -60.0, -60.0).map(&cx.m);
        let b = &clip.bounds;
        let seen = Rect { x0: b.x0 as f32, y0: b.y0 as f32, x1: b.x1 as f32, y1: b.y1 as f32 };
        if [(seen.x0, seen.y0), (seen.x1, seen.y0), (seen.x1, seen.y1), (seen.x0, seen.y1)]
            .iter()
            .all(|p| from.apply(p.0, p.1).2 > 1e-3)
        {
            area = area.intersect(&from.bounds(&seen).inset(-2.0, -2.0, -2.0, -2.0));
        }
        const MOST: f32 = 6000.0;
        area.x1 = area.x1.min(area.x0 + MOST);
        area.y1 = area.y1.min(area.y0 + MOST);
        if area.is_empty() {
            return;
        }
        let bounds = Bounds::around(&area);
        let mut layer = Canvas::layer(&bounds);
        cx.clip = Clip::new(bounds);
        self.nested(&mut layer).paint_group(f, x, y, &cx, own_layers);
        if let Target::Canvas(c) = &mut self.target {
            space::warp(c, &layer, &to, &clip);
        }
    }

    /// Whether a box is the contents of a `foreignObject`.
    fn is_foreign(&self, f: &Fragment) -> bool {
        f.node.and_then(|n| self.scene.doc.element(n)).is_some_and(|e| e.name == "foreignObject")
    }

    /// Paints a box with the effects that apply to it as a whole.
    fn paint_group(&mut self, f: &'a Fragment, x: f32, y: f32, cx: &Context, own_layers: bool) {
        let s = &f.style;
        if let Some(n) = f.node.filter(|_| !self.scene.doc.scopes.is_empty()) {
            // Only what is over it is left when that shows the element too.
            if self.scene.hidden.contains(&n) {
                return self.paint_over(f, x, y, cx);
            }
            if let Some(key) = self.scene.held.get(&n) {
                return self.paint_held(f, key, x, y, cx);
            }
        }
        let masked = s.mask.has_image();
        let isolated = (is_stacking_context(s) || self.is_foreign(f))
            && (self.blends && effects::blends_within(f, self.scene)
                || self.backdrops && s.is_backdrop_root() && effects::any(f, &|s| !s.backdrop_filters().is_empty()));
        if s.raw.is_empty() && s.opacity >= 1.0 && !masked && !isolated {
            return self.paint_self(f, x, y, cx, own_layers);
        }
        let mut cx = cx.clone();
        if let Some(c) = s.clip_path() {
            let path = clip_outline(f, x, y, &c);
            if let Target::Probe(px, py, _) = &self.target {
                let inside = cx.m.invert().map(|i| i.apply(*px, *py)).is_some_and(|p| path.contains(p.0, p.1));
                if !inside {
                    return;
                }
            } else {
                cx.clip = cx.clip.intersect_path(&path, &cx.m);
                if cx.clip.is_empty() {
                    return;
                }
            }
        }
        if let Some(id) = svg::clip_reference(s) {
            let (r, probe) = (border_box(f, x, y), matches!(self.target, Target::Probe(..)));
            let area = match &self.target {
                Target::Canvas(c) => cx.clip.bounds.intersect(&c.bounds()),
                Target::Probe(px, py, _) => {
                    let (x0, y0) = (px.floor() as i32, py.floor() as i32);
                    Bounds { x0, y0, x1: x0 + 1, y1: y0 + 1 }
                }
            };
            if area.is_empty() {
                return;
            }
            if let Some(mask) = self.outside(&area, |o| o.clip(id, &r, &cx.m, &area, s.zoom)) {
                if probe && mask.data.first().is_none_or(|v| *v < 128) {
                    return;
                }
                cx.clip = cx.clip.intersect_mask(mask);
            }
        }
        if let Some([t, right, b, l]) = s.clip_rect() {
            let r = border_box(f, x, y);
            let cut = Rect {
                x0: r.x0 + l.unwrap_or(0.0),
                y0: r.y0 + t.unwrap_or(0.0),
                x1: right.map_or(r.x1, |v| r.x0 + v),
                y1: b.map_or(r.y1, |v| r.y0 + v),
            };
            if cut.is_empty() {
                return;
            }
            cx.clip = cx.clip.intersect(&cut, &[(0.0, 0.0); 4], &cx.m);
            if cx.clip.is_empty() {
                return;
            }
        }
        let (filters, behind, mode) = (s.filters(), s.backdrop_filters(), s.blend_mode());
        let plain = s.opacity >= 1.0 && !masked && !isolated && filters.is_empty() && behind.is_empty() && mode.is_none();
        let bounds = match &self.target {
            Target::Canvas(c) if !plain && !self.stencil => cx.clip.bounds.intersect(&c.bounds()),
            _ => return self.paint_self(f, x, y, &cx, own_layers),
        };
        if s.opacity <= 0.0 || bounds.is_empty() {
            return;
        }
        // Filters can move what is outside of the clip into view.
        let k = cx.m.mean_scale();
        let mut clip = Clip::new(bounds);
        let mut area = bounds;
        let mut inner = cx.clone();
        if !filters.is_empty() {
            clip = cx.clip.clone();
            let pad = effects::reach(&filters, k, &border_box(f, x, y));
            area = Bounds { x0: area.x0 - pad, y0: area.y0 - pad, x1: area.x1 + pad, y1: area.y1 + pad };
            inner.clip = Clip::new(area);
        }
        let mut layer = Canvas::group(&area);
        self.nested(&mut layer).paint_self(f, x, y, &inner, own_layers);
        if let Some(n) = f.node.filter(|_| !self.astray.is_empty()) {
            // They are not painted with the next piece again.
            self.astray.remove(&n);
        }
        if !behind.is_empty() || filters.iter().any(|f| matches!(f, Filter::Url(_))) {
            layer.settle_down();
        } else if !filters.is_empty() || masked {
            // Most layers are far larger than what is in them.
            let pad = if filters.is_empty() { 0 } else { effects::reach(&filters, k, &border_box(f, x, y)) };
            layer.settle_within(pad);
            area = layer.bounds();
        }
        let r = border_box(f, x, y);
        if let (false, Target::Canvas(c)) = (behind.is_empty(), &self.target) {
            let pad = effects::reach(&behind, k, &r);
            if let Some(mut b) = effects::backdrop(c, &Bounds::around(&r.map(&cx.m)), pad) {
                self.run_filters(&mut b, &behind, &r, &cx.m, s);
                let shape = match rim::Rim::new(f, x, y) {
                    Some(rim) => Clip::new(area).intersect_mask(rim.outside(0.0, &cx.m, &area)),
                    None => Clip::new(area).intersect(&r, &radii(s, &r), &cx.m),
                };
                composite(&mut layer, &b, Operator::DestinationOver, &shape);
            }
        }
        self.run_filters(&mut layer, &filters, &r, &cx.m, s);
        if masked {
            inner.clip = Clip::new(area);
            let mask = self.mask(f, &Boxes::new(f, x, y), &area, &inner);
            layer.multiply_alpha(&mask);
        }
        let op = mode.and_then(|m| if &*m == "plus-lighter" { Some(Operator::Lighter) } else { Operator::from_name(&m) });
        if let Target::Canvas(canvas) = &mut self.target {
            canvas.place(layer, s.opacity, op.unwrap_or(Operator::SourceOver), &clip);
        }
    }

    fn run_filters(&mut self, layer: &mut Canvas, filters: &[Filter], r: &Rect, m: &Matrix, s: &ComputedStyle) {
        if filters.iter().any(|f| matches!(f, Filter::Url(_))) {
            let area = layer.bounds();
            self.outside(&area, |o| o.filter(layer, filters, r, m, s));
            layer.touch();
        } else {
            effects::filter(layer, filters, m.mean_scale(), s.text.color);
        }
    }

    /// Follows references to SVG elements.
    fn outside<T>(&mut self, area: &Bounds, f: impl FnOnce(&mut svg::Outside) -> T) -> T {
        let b = self.root_context.clip.bounds;
        let k = self.scene.scale;
        let size = ((b.x1 - b.x0) as f32 / k, (b.y1 - b.y0) as f32 / k);
        let (mut canvas, clip) = (Canvas::new(1, 1), Clip::new(*area));
        f(&mut svg::Outside::new(self.scene.doc, self.scene.styles, size, self.fonts, self.res, &mut canvas, &clip))
    }

    /// The layers of a mask put together, as alpha.
    fn mask(&mut self, f: &Fragment, boxes: &Boxes, area: &Bounds, cx: &Context) -> Canvas {
        let s = &f.style;
        let corners = radii(s, &boxes.border);
        let mut out = Canvas::layer(area);
        let count = s.mask.image.len();
        for i in (0..count).rev() {
            let mut layer = Canvas::layer(area);
            let element = match s.mask.image[i].shown() {
                Image::Url(u) if u.contains('#') => self.outside(area, |o| o.mask(u, &boxes.border, &cx.m, area)),
                _ => None,
            };
            match element {
                Some(l) => layer = l,
                None => self.nested(&mut layer).paint_image(s, &s.mask, i, BoxArea::Border, boxes, &corners, cx),
            }
            if s.layer_word("mask-mode", i).as_deref() == Some("luminance") {
                effects::luminance(&mut layer);
            }
            let op = match s.layer_word("mask-composite", i).as_deref() {
                _ if i + 1 == count => Operator::SourceOver,
                Some("subtract") => Operator::SourceOut,
                Some("intersect") => Operator::SourceIn,
                Some("exclude") => Operator::Xor,
                _ => Operator::SourceOver,
            };
            composite(&mut out, &layer, op, &Clip::new(*area));
        }
        out
    }

    fn paint_self(&mut self, f: &'a Fragment, x: f32, y: f32, cx: &Context, own_layers: bool) {
        match &f.kind {
            FragmentKind::Text(t) => self.paint_text(f, t, x, y, cx),
            FragmentKind::Shape(s) => self.paint_shape(f, *s, x, y, cx),
            _ => {
                self.paint_box(f, x, y, cx);
                self.paint_replaced(f, x, y, cx);
                self.paint_contents(f, x, y, cx, own_layers);
                if !self.scene.doc.scopes.is_empty() {
                    self.paint_over(f, x, y, cx);
                }
            }
        }
    }

    /// Paints the view transition of an element, which is neither cut off nor
    /// scrolled with its contents.
    fn paint_over(&mut self, f: &'a Fragment, x: f32, y: f32, cx: &Context) {
        for o in f.children.iter().filter(|c| is_apart(c) && !c.node.is_some_and(|n| self.scene.hidden.contains(&n))) {
            let mut cx = cx.clone();
            cx.plane = None;
            cx.lens = None;
            self.paint_unit(o, x + o.x, y + o.y, &cx, true);
        }
    }

    /// Shows an element as it was before a change that is still under way.
    fn paint_held(&mut self, f: &Fragment, key: &str, x: f32, y: f32, cx: &Context) {
        if let Target::Probe(..) = &self.target {
            return self.probe_box(f, &border_box(f, x, y), cx);
        }
        let (Some(b), Some(r)) = (self.res.images.get(key).cloned(), self.res.shots.get(key).copied()) else { return };
        let dest = Rect { x0: x + r.x0, y0: y + r.y0, x1: x + r.x1, y1: y + r.y1 };
        let k = cx.m.then(Matrix::translate(dest.x0, dest.y0)).then(Matrix::scale(dest.w(), dest.h()));
        let same = (dest.w() * cx.m.mean_scale() - b.width as f32).abs() < 0.01;
        if let (Some(inverse), Target::Canvas(c)) = (k.invert(), &mut self.target) {
            let p = ImagePaint { bitmap: b, inverse, repeat: (false, false), smooth: !same || !cx.m.is_axis_aligned() };
            c.fill_rect(&snap(&dest, &cx.m), &cx.m, &p, &cx.clip);
        }
    }

    /// Context for a box's children: clipped and scrolled.
    fn inner_context(&mut self, f: &Fragment, x: f32, y: f32, cx: &Context) -> (Context, f32, f32) {
        let s = &f.style;
        let mut cx = cx.clone();
        let outer = border_box(f, x, y);
        let plane = cx.plane.take();
        if f.node.is_some() {
            cx.lens = None;
        }
        if !s.raw.is_empty() {
            cx.lens = effects::lens_below(f, &outer, &cx.m, plane.map(|p| (*p).clone())).map(Rc::new);
        }
        if !matches!(f.kind, FragmentKind::Box) {
            return (cx, x, y);
        }
        let Some((inner, corners)) = clip_area(f, x, y) else { return (cx, x, y) };
        let around = if is_scrolled(s) { cx.clip.intersect(&inner, &corners, &cx.m) } else { cx.clip.clone() };
        cx.clip = cx.clip.intersect(&inner, &corners, &cx.m);
        if let Some(rim) = rim::Rim::new(f, x, y).filter(|_| !s.skipped && s.clips()) {
            // The rectangle around it is of no use when that is larger.
            cx.clip = around.intersect_mask(rim.cut(s, &cx.m, &around.bounds));
        }
        let scrolls = |o| matches!(o, Overflow::Auto | Overflow::Scroll);
        let Some(node) = f.node.filter(|_| is_scrolled(s)) else {
            return (cx, x, y);
        };
        let (dx, dy) = self.scene.scroll.elements.get(&node).copied().unwrap_or_default();
        if let Target::Probe(px, py, hit) = &mut self.target {
            if s.is_scroll_container() && cx.clip.contains(*px, *py) {
                let mut range = scroll_range(f);
                if !scrolls(s.overflow_x) {
                    (range.x0, range.x1) = (0.0, 0.0);
                }
                if !scrolls(s.overflow_y) {
                    (range.y0, range.y1) = (0.0, 0.0);
                }
                hit.scrollers.push((node, range));
            }
        }
        (cx, x - dx, y - dy)
    }

    /// Paints the children of a box in the order of CSS 2 Appendix E.
    fn paint_contents(&mut self, f: &'a Fragment, x: f32, y: f32, cx: &Context, own_layers: bool) {
        if f.children.is_empty() && !f.node.is_some_and(|n| self.astray.contains_key(&n)) {
            return;
        }
        let (cx, x, y) = self.inner_context(f, x, y, cx);
        let mut layers = Vec::new();
        if own_layers {
            let before = std::mem::replace(&mut self.within, f.node);
            self.collect_layers(f, x, y, &cx, &mut layers);
            self.within = before;
            if !self.astray.is_empty() {
                layers.extend(f.node.and_then(|n| self.astray.remove(&n)).unwrap_or_default());
            }
            layers.sort_by_key(|l| (l.z, l.f.order));
            // Boxes in the same space were gathered before.
            layers.retain(|l| !l.cx.lens.as_ref().is_some_and(|l| l.kept));
        }
        let split = layers.partition_point(|l| l.z < 0);
        for l in &layers[..split] {
            self.paint_unit(l.f, l.x, l.y, &l.cx, is_stacking_context(&l.f.style));
        }
        self.paint_blocks(f, x, y, &cx);
        self.paint_floats(f, x, y, &cx);
        self.paint_inline(f, x, y, &cx);
        for l in &layers[split..] {
            self.paint_unit(l.f, l.x, l.y, &l.cx, is_stacking_context(&l.f.style));
        }
    }

    fn collect_layers(&mut self, parent: &'a Fragment, x: f32, y: f32, cx: &Context, out: &mut Vec<Layer<'a>>) {
        for f in &parent.children {
            if f.hidden || matches!(f.kind, FragmentKind::Text(_) | FragmentKind::Shape(_)) {
                continue;
            }
            if !self.scene.hidden.is_empty() && f.node.is_some_and(|n| self.scene.hidden.contains(&n)) && !f.children.iter().any(is_apart) {
                continue;
            }
            // This is painted together with the element around it.
            if is_apart(f) {
                continue;
            }
            let (mut fx, mut fy) = (x + f.x, y + f.y);
            if self.misses(f, fx, fy, cx) {
                continue;
            }
            let mut own = cx;
            let root = self.root_context.clone();
            let s = &f.style;
            if f.fixed {
                own = &root;
                (fx, fy) = (f.x, f.y);
            }
            if is_layer(s) {
                let on_top = f.node.and_then(|n| self.scene.doc.element(n)).is_some_and(|e| e.state.layer != 0);
                let z = match s.z_index {
                    _ if on_top => i32::MAX,
                    Some(z) if s.is_positioned() || s.item => z,
                    _ => 0,
                };
                let mut own = own.clone();
                // Boxes can be placed in a box that is not their parent.
                let boxless = |n: &NodeId| self.scene.styles.get(*n).is_some_and(|s| s.display == Display::Contents);
                let up = |n: &NodeId| self.scene.doc.flat_parent(*n);
                let parent = f.node.map(|n| std::iter::successors(up(&n), up).find(|n| !boxless(n)));
                own.lens = own.lens.filter(|l| f.node.is_none() || f.node == l.owner || parent == Some(l.owner));
                if let Some(o) = owner(self.scene, f).filter(|&o| !on_top && self.within != Some(o)) {
                    self.astray.entry(o).or_default().push(Layer { f, x: fx, y: fy, cx: own, z });
                    continue;
                }
                let spatial = own.lens.as_ref().is_some_and(|l| l.kept);
                out.push(Layer { f, x: fx, y: fy, cx: own, z });
                if spatial || on_top || is_stacking_context(s) {
                    continue;
                }
            }
            if !f.children.is_empty() {
                let (inner, ix, iy) = self.layer_context(f, fx, fy, own);
                self.collect_layers(f, ix, iy, &inner, out);
            }
        }
    }

    /// [`Self::inner_context`] without recording scrollers, which happens
    /// when the box itself is painted.
    fn layer_context(&mut self, f: &Fragment, x: f32, y: f32, cx: &Context) -> (Context, f32, f32) {
        let n = match &self.target {
            Target::Probe(_, _, h) => h.scrollers.len(),
            _ => 0,
        };
        let r = self.inner_context(f, x, y, cx);
        if let Target::Probe(_, _, h) = &mut self.target {
            h.scrollers.truncate(n);
        }
        r
    }

    fn paint_blocks(&mut self, parent: &'a Fragment, x: f32, y: f32, cx: &Context) {
        for f in &parent.children {
            if is_layer(&f.style) || f.style.is_floating() || is_inline_level(f) {
                continue;
            }
            let (fx, fy) = (x + f.x, y + f.y);
            if self.misses(f, fx, fy, cx) {
                continue;
            }
            self.paint_box(f, fx, fy, cx);
            if !f.children.is_empty() {
                let (inner, ix, iy) = self.inner_context(f, fx, fy, cx);
                self.paint_blocks(f, ix, iy, &inner);
            }
        }
    }

    fn paint_floats(&mut self, parent: &'a Fragment, x: f32, y: f32, cx: &Context) {
        for f in &parent.children {
            if is_layer(&f.style) {
                continue;
            }
            let (fx, fy) = (x + f.x, y + f.y);
            if self.misses(f, fx, fy, cx) {
                continue;
            }
            if f.style.is_floating() {
                self.paint_unit(f, fx, fy, cx, false);
            } else if !is_inline_level(f) && !f.children.is_empty() {
                let (inner, ix, iy) = self.layer_context(f, fx, fy, cx);
                self.paint_floats(f, ix, iy, &inner);
            }
        }
    }

    fn paint_inline(&mut self, parent: &'a Fragment, x: f32, y: f32, cx: &Context) {
        for f in &parent.children {
            if f.hidden {
                continue;
            }
            let (fx, fy) = (x + f.x, y + f.y);
            if self.misses(f, fx, fy, cx) {
                continue;
            }
            if let FragmentKind::Text(t) = &f.kind {
                self.paint_text(f, t, fx, fy, cx);
                continue;
            }
            if let FragmentKind::Shape(s) = &f.kind {
                self.probe_box(f, &Rect::new(fx, fy, f.w, f.h), cx);
                self.paint_shape(f, *s, fx, fy, cx);
                continue;
            }
            if is_layer(&f.style) || f.style.is_floating() {
                continue;
            }
            match &f.kind {
                FragmentKind::Inline { .. } => {
                    self.paint_box(f, fx, fy, cx);
                    self.paint_inline(f, fx, fy, cx);
                }
                _ if is_inline_level(f) => self.paint_unit(f, fx, fy, cx, false),
                _ => {
                    self.paint_replaced(f, fx, fy, cx);
                    if !f.children.is_empty() {
                        let (inner, ix, iy) = self.layer_context(f, fx, fy, cx);
                        self.paint_inline(f, ix, iy, &inner);
                    }
                }
            }
        }
    }

    // ---- boxes --------------------------------------------------------

    fn fill_path(&mut self, p: &Path, paint: &dyn Paint, cx: &Context) {
        if let Target::Canvas(c) = &mut self.target {
            c.fill_path(p, &cx.m, paint, &cx.clip);
        }
    }

    fn fill_rect(&mut self, r: &Rect, color: Color, cx: &Context) {
        if let Target::Canvas(c) = &mut self.target {
            c.fill_rect(&snap(r, &cx.m), &cx.m, &premultiply(color), &cx.clip);
        }
    }

    /// Whether anything in the rectangle could be visible.
    fn visible(&self, r: &Rect, cx: &Context) -> bool {
        let d = r.map(&cx.m);
        let b = &cx.clip.bounds;
        d.x1 >= b.x0 as f32 && d.x0 <= b.x1 as f32 && d.y1 >= b.y0 as f32 && d.y0 <= b.y1 as f32
    }

    /// Shadows, background, border and outline.
    fn paint_box(&mut self, f: &Fragment, x: f32, y: f32, cx: &Context) {
        let s = &f.style;
        let r = border_box(f, x, y);
        let rim = rim::Rim::new(f, x, y);
        if let (Some(rim), Target::Probe(px, py, _)) = (&rim, &self.target) {
            if cx.m.invert().map(|i| i.apply(*px, *py)).is_some_and(|p| rim.contains(p.0, p.1)) {
                self.probe_box(f, &rim.around().inset(-1.0, -1.0, -1.0, -1.0), cx);
            }
        } else if self.drawing() || self.in_corners(s, &r, cx) {
            self.probe_box(f, &r, cx);
        }
        self.probe_bars(f, x, y, cx);
        if !self.drawing() || !s.text.visible || self.stencil {
            return;
        }
        let reach = s.box_shadow.iter().map(|b| b.blur * 1.5 + b.spread + b.x.abs().max(b.y.abs())).fold(0.0, f32::max)
            + if s.outline_style == Some(BorderStyle::None) { 0.0 } else { s.outline_width.max(2.0) + s.outline_offset.max(0.0) };
        let seen = rim.as_ref().map_or(r, |rim| {
            let a = rim.around();
            Rect { x0: a.x0.min(r.x0), y0: a.y0.min(r.y0), x1: a.x1.max(r.x1), y1: a.y1.max(r.y1) }
        });
        if !self.visible(&seen.inset(-reach, -reach, -reach, -reach), cx) {
            return;
        }
        let corners = radii(s, &r);
        // Shadows are those of the whole box, and not at the edges where it was cut.
        let (mut whole, mut cut, mut round) = (r, cx.clone(), corners);
        if let Some(b) = f.beyond.as_ref().filter(|_| !s.box_shadow.is_empty()) {
            whole = r.inset(-b.sizes[TOP], -b.sizes[RIGHT], -b.sizes[BOTTOM], -b.sizes[LEFT]);
            let far = b.sizes.map(|v| if v > 0.0 { 0.0 } else { -reach - 1.0 });
            cut.clip = cx.clip.intersect(&r.inset(far[TOP], far[RIGHT], far[BOTTOM], far[LEFT]), &[(0.0, 0.0); 4], &cx.m);
            round = radii(s, &whole);
        }
        for b in s.box_shadow.iter().rev().filter(|b| !b.inset) {
            match &rim {
                Some(rim) => self.paint_rim_shadow(b, s, rim, cx),
                None => self.paint_shadow(b, s, &whole, &round, &cut),
            }
        }
        let native = self.paint_control(f, &r, cx);
        // The root's background was already painted on the canvas.
        let is_root = f.node.is_some() && f.node == self.scene.doc.document_element();
        if is_root && std::mem::take(&mut self.root_waits) {
            self.paint_canvas(f, x, y, cx);
        } else if !is_root && !native && s.has_background() {
            let mut cx = cx.clone();
            if let Some(rim) = &rim {
                cx.clip = cx.clip.intersect_mask(rim.ground(&cx.m, &cx.clip.bounds));
            }
            self.paint_background(f, &Boxes::new(f, x, y), &corners, (x, y), &cx);
        }
        for b in s.box_shadow.iter().rev().filter(|b| b.inset) {
            match &rim {
                Some(rim) => self.paint_rim_shadow(b, s, rim, cx),
                None => {
                    let mut area = padding_box(f, x, y);
                    if let Some(b) = &f.beyond {
                        let v = [0, 1, 2, 3].map(|i| b.border[i] - b.sizes[i]);
                        area = area.inset(v[TOP], v[RIGHT], v[BOTTOM], v[LEFT]);
                    }
                    self.paint_inset_shadow(b, s, &area, &inner_radii(corners, s), &cut)
                }
            }
        }
        if let Some(rim) = &rim {
            self.paint_rim(rim, cx);
        } else if !native && !self.paint_border_image(f, &r, cx) {
            self.paint_border(f, &r, &corners, cx);
        }
        if let Target::Canvas(canvas) = &mut self.target {
            for b in bars_of(f, x, y, self.scene.scroll) {
                b.paint(s, canvas, &cx.m, &cx.clip);
            }
            if f.bars[LEFT].max(f.bars[RIGHT]) > 0.0 && f.bars[BOTTOM] > 0.0 && s.scrollbar.is_none() {
                let p = padding_box(f, x, y);
                let side = if s.text.rtl && f.bars[LEFT] > 0.0 { (p.x0 - f.bars[LEFT], f.bars[LEFT]) } else { (p.x1, f.bars[RIGHT]) };
                let corner = Rect::new(side.0, p.y1, side.1, f.bars[BOTTOM]);
                canvas.fill_rect(&corner, &cx.m, &if s.text.dark { [44, 44, 44, 255] } else { [252, 252, 252, 255] }, &cx.clip);
            }
        }
        // An automatic one is a ring that can be seen well.
        let w = s.outline_style.map_or(s.outline_width.max(2.0), |_| s.outline_width);
        if w > 0.0 && s.outline_style != Some(BorderStyle::None) {
            let color = s.outline_color.unwrap_or(s.text.color);
            let o = s.outline_offset;
            let style = s.outline_style.unwrap_or(BorderStyle::Solid);
            if let Some(rim) = rim.filter(|_| matches!(style, BorderStyle::Solid | BorderStyle::Double)) {
                // Automatic ones lie on the edge.
                let (o, w) = if s.outline_style.is_none() { (o - 2.0, 2.0) } else { (o, w) };
                return self.paint_rim_outline(&rim, o, w, style == BorderStyle::Double, color, cx);
            }
            let inner = r.inset(-o, -o, -o, -o);
            let outer = inner.inset(-w, -w, -w, -w);
            let grow = |by: f32| corners.moved([-by; 4], corners.map(|c| if c.0 > 0.0 { ((c.0 + by).max(0.0), (c.1 + by).max(0.0)) } else { c }));
            if let Some(style) = s.outline_style.filter(|k| *k != BorderStyle::Solid) {
                let mut like = (**s).clone();
                like.border_style = [style; 4];
                like.border_color = [Some(color); 4];
                like.border_width = [w; 4];
                self.paint_sides(&like, [w; 4], None, &outer, &grow(o + w), cx);
                return;
            }
            let ring = Path::rounded(&outer, &grow(o + w)).minus(Path::rounded(&inner, &grow(o)));
            self.fill_path(&ring, &premultiply(color), cx);
        }
    }

    fn paint_background(
        &mut self,
        f: &Fragment,
        boxes: &Boxes,
        corners: &Corners,
        at: (f32, f32),
        cx: &Context,
    ) {
        if let Some(parts) = &f.parts {
            for [x0, y0, x1, y1] in parts.iter() {
                let mut part = cx.clone();
                part.clip = cx.clip.intersect(&Rect { x0: at.0 + x0, y0: at.1 + y0, x1: at.0 + x1, y1: at.1 + y1 }, &[(0.0, 0.0); 4], &cx.m);
                if !part.clip.is_empty() {
                    self.paint_behind(f, boxes, corners, at, &part);
                }
            }
            return;
        }
        self.paint_behind(f, boxes, corners, at, cx);
    }

    fn paint_behind(&mut self, f: &Fragment, boxes: &Boxes, corners: &Corners, at: (f32, f32), cx: &Context) {
        let s = &f.style;
        let mut own;
        let mut boxes = boxes;
        if s.background.fixed.contains(&Attachment::Local) && s.is_scroll_container() && s.background.has_image() {
            let (dx, dy) = f.node.and_then(|n| self.scene.scroll.elements.get(&n).copied()).unwrap_or_default();
            let all = scroll_area(f);
            own = Boxes::new(f, at.0, at.1);
            let (x, y) = (at.0 - dx, at.1 - dy);
            own.scrolled = Some(Rect { x0: x + all.x0, y0: y + all.y0, x1: x + all.x1, y1: y + all.y1 });
            boxes = &own;
        }
        let l = &s.background;
        let cut = |a: &BoxArea| matches!(a, BoxArea::Text | BoxArea::Edge | BoxArea::EdgeText);
        // The canvas is covered whatever the box is clipped to.
        if !self.drawing() || !l.clip.iter().any(cut) || boxes.canvas.is_some() && l.clip.iter().all(|a| *a == BoxArea::Edge) {
            return self.paint_fill(s, l, s.background_fill(), boxes, corners, cx);
        }
        let shown = &l.clip[..l.clip.len().min(l.image.len().max(1))];
        if shown.iter().all(|a| *a == shown[0]) {
            return self.paint_cut(f, l, s.background_fill(), shown[0], boxes, corners, at, cx);
        }
        // Each layer has a shape of its own.
        fn one<T: Clone>(l: &Rc<[T]>, i: usize) -> Rc<[T]> {
            if l.is_empty() { l.clone() } else { Rc::from([l[i % l.len()].clone()]) }
        }
        let n = l.image.len().max(1);
        for i in (0..n).rev() {
            let single = FillLayers {
                image: one(&l.image, i),
                position: one(&l.position, i),
                size: one(&l.size, i),
                repeat: one(&l.repeat, i),
                origin: one(&l.origin, i),
                clip: one(&l.clip, i),
                fixed: one(&l.fixed, i),
            };
            let color = if i + 1 == n { s.background_fill() } else { Color::TRANSPARENT };
            self.paint_cut(f, &single, color, single.clip[0], boxes, corners, at, cx);
        }
    }

    /// Paints a background as far as the text or the border of the box cover it, if it is clipped to them.
    #[allow(clippy::too_many_arguments)]
    fn paint_cut(&mut self, f: &Fragment, l: &FillLayers, color: Color, clip: BoxArea, boxes: &Boxes, corners: &Corners, at: (f32, f32), cx: &Context) {
        let s = &f.style;
        if !matches!(clip, BoxArea::Text | BoxArea::Edge | BoxArea::EdgeText) {
            return self.paint_fill(s, l, color, boxes, corners, cx);
        }
        let Some(mut layer) = self.layer(cx) else { return };
        self.nested(&mut layer).paint_fill(s, l, color, boxes, corners, cx);
        let Some(mut shape) = self.layer(cx) else { return };
        if clip != BoxArea::Text {
            let mut like = (**s).clone();
            like.border_color = [Some(Color::BLACK); 4];
            let w = without_cuts(f, [0, 1, 2, 3].map(|i| s.border(i)));
            if w.iter().any(|&v| v > 0.0) {
                self.nested(&mut shape).paint_sides(&like, w, None, &boxes.border, corners, cx);
            }
        }
        if clip != BoxArea::Edge {
            let mut sub = self.nested(&mut shape);
            sub.stencil = true;
            sub.paint_contents(f, at.0, at.1, cx, true);
        }
        layer.multiply_alpha(&shape);
        if let Target::Canvas(c) = &mut self.target {
            c.draw_layer(&layer, 1.0);
        }
    }

    /// Paints a colour and the image layers above it.
    fn paint_fill(
        &mut self,
        s: &ComputedStyle,
        layers: &FillLayers,
        color: Color,
        boxes: &Boxes,
        corners: &Corners,
        cx: &Context,
    ) {
        let count = layers.image.len().max(1);
        let last = pick(&layers.clip, count - 1).unwrap_or(BoxArea::Border);
        let modes = layers.has_image() && self.drawing() && s.raw("background-blend-mode").is_some();
        if let (true, Some(mut all)) = (modes, self.layer(cx)) {
            // The layers blend with each other, but not with the page.
            let bounds = all.bounds();
            let open = Context { clip: Clip::new(bounds), ..cx.clone() };
            self.nested(&mut all).paint_color(s, color, last, boxes, corners, &open);
            for i in (0..layers.image.len()).rev() {
                let mut one = Canvas::layer(&bounds);
                self.nested(&mut one).paint_image(s, layers, i, BoxArea::Padding, boxes, corners, &open);
                let op = s.layer_word("background-blend-mode", i).and_then(|m| Operator::from_name(&m));
                composite(&mut all, &one, op.unwrap_or(Operator::SourceOver), &Clip::new(bounds));
            }
            if let Target::Canvas(c) = &mut self.target {
                effects::place(c, &all, 1.0, Operator::SourceOver, &cx.clip);
            }
            return;
        }
        if boxes.scrolled.is_some() && layers.fixed.last() == Some(&Attachment::Local) {
            let mut cut = cx.clone();
            cut.clip = cut.clip.intersect(&boxes.padding, &inner_radii(*corners, s), &cx.m);
            self.paint_color(s, color, last, boxes, corners, &cut);
        } else {
            self.paint_color(s, color, last, boxes, corners, cx);
        }
        if self.drawing() {
            for i in (0..layers.image.len()).rev() {
                self.paint_image(s, layers, i, BoxArea::Padding, boxes, corners, cx);
            }
        }
    }

    fn paint_color(&mut self, s: &ComputedStyle, color: Color, clip: BoxArea, boxes: &Boxes, corners: &Corners, cx: &Context) {
        if color.a == 0 {
            return;
        }
        let (area, corners) = boxes.clip(clip, corners, s);
        if corners.is_square() {
            self.fill_rect(&area, color, cx);
        } else {
            self.fill_path(&Path::rounded(&area, &corners), &premultiply(color), cx);
        }
    }

    /// Paints one image layer of a background or mask.
    #[allow(clippy::too_many_arguments)]
    fn paint_image(
        &mut self,
        s: &ComputedStyle,
        layers: &FillLayers,
        i: usize,
        usual_origin: BoxArea,
        boxes: &Boxes,
        corners: &Corners,
        cx: &Context,
    ) {
        let (image, density) = (layers.image[i].shown(), layers.image[i].density());
        let bitmap = match image {
            Image::None => return,
            Image::Url(u) => match self.res.shown(u, is_plain(s)) {
                Some(b) => Some(b),
                None => return,
            },
            _ => None,
        };
        let clip = pick(&layers.clip, i).unwrap_or(BoxArea::Border);
        let (mut area, corners) = boxes.clip(clip, corners, s);
        let mut cx = cx.clone();
        let attachment = pick(&layers.fixed, i);
        // Moves with the content, and covers all of it.
        let local = boxes.scrolled.filter(|_| attachment == Some(Attachment::Local));
        if local.is_some() {
            area = area.intersect(&boxes.padding);
        }
        if clip == BoxArea::None {
            let b = cx.clip.bounds;
            let device = Rect { x0: b.x0 as f32, y0: b.y0 as f32, x1: b.x1 as f32, y1: b.y1 as f32 };
            area = cx.m.invert().map_or(area, |m| device.map(&m));
        } else {
            cx.clip = cx.clip.intersect(&area, &corners, &cx.m);
        }
        if cx.clip.is_empty() {
            return;
        }
        let origin = match pick(&layers.origin, i).unwrap_or(usual_origin) {
            _ if attachment == Some(Attachment::Fixed) => self.viewport_rect(&cx),
            BoxArea::Content if local.is_some() => local.map_or(boxes.content, |r| r.inset(
                boxes.content.y0 - boxes.padding.y0,
                boxes.padding.x1 - boxes.content.x1,
                boxes.padding.y1 - boxes.content.y1,
                boxes.content.x0 - boxes.padding.x0,
            )),
            _ if local.is_some() => local.unwrap_or(boxes.padding),
            BoxArea::Padding => boxes.padding,
            BoxArea::Content | BoxArea::Fill => boxes.content,
            _ => boxes.border,
        };
        let lost = if pick(&layers.origin, i).unwrap_or(usual_origin) == BoxArea::Border { [0.0; 4] } else { boxes.lost };
        // What the window holds is the same for each part of a divided box.
        let fixed = attachment == Some(Attachment::Fixed);
        let around = [0, 1, 2, 3].map(|i| if fixed { 0.0 } else { lost[i] - boxes.beside[i] });
        let origin = origin.inset(around[TOP], around[RIGHT], around[BOTTOM], around[LEFT]);
        let natural = bitmap.as_ref().map_or_else(|| self.res.natural_of(image), |b| b.natural());
        let k = s.zoom / density;
        let natural = (natural.0.map(|w| w * k), natural.1.map(|h| h * k), natural.2);
        let size = layers.size.get(i % layers.size.len().max(1));
        let (mut w, mut h) = background_size(size, natural, &origin);
        if !(w > 0.0 && h > 0.0) {
            return;
        }
        let repeat = pick(&layers.repeat, i).unwrap_or((Repeat::Repeat, Repeat::Repeat));
        // Whole numbers of tiles; a side without a size follows the other.
        let whole = |len: f32, tile: f32| len / (len / tile).round().max(1.0);
        let (own_w, own_h) = match size {
            Some(BgSize::Explicit(a, b)) => (matches!(a, Size::Lp(_)), matches!(b, Size::Lp(_))),
            Some(_) => (true, true),
            None => (false, false),
        };
        let (w0, h0) = (w, h);
        if repeat.0 == Repeat::Round {
            w = whole(origin.w(), w0);
            if repeat.1 != Repeat::Round && natural.2.is_some() && !own_h {
                h = h0 * w / w0;
            }
        }
        if repeat.1 == Repeat::Round {
            h = whole(origin.h(), h0);
            if repeat.0 != Repeat::Round && natural.2.is_some() && !own_w {
                w = w0 * h / h0;
            }
        }
        let (mut px, mut py) = match layers.position.get(i % layers.position.len().max(1)) {
            Some((px, py)) => (px.resolve(origin.w() - w), py.resolve(origin.h() - h)),
            None => (0.0, 0.0),
        };
        // Equal gaps between the tiles that fit.
        let spread = |r: Repeat, len: f32, tile: f32, at: &mut f32| match r {
            Repeat::No => None,
            Repeat::Space => {
                let n = (len / tile + 1e-3).floor();
                if n < 2.0 {
                    return None;
                }
                *at = 0.0;
                Some(((len - n * tile) / (n - 1.0)).max(0.0))
            }
            _ => Some(0.0),
        };
        let gaps = (spread(repeat.0, origin.w(), w, &mut px), spread(repeat.1, origin.h(), h, &mut py));
        let tile = Rect::new(origin.x0 + px, origin.y0 + py, w, h);
        self.paint_tiles(image, bitmap, &tile, gaps, &area, s, &cx);
    }

    /// The viewport in the local coordinates of a context.
    fn viewport_rect(&self, cx: &Context) -> Rect {
        let b = self.root_context.clip.bounds;
        let device = Rect { x0: b.x0 as f32, y0: b.y0 as f32, x1: b.x1 as f32, y1: b.y1 as f32 };
        cx.m.invert().map_or(device, |i| device.map(&i))
    }

    /// An empty canvas covering what a context can draw to.
    fn layer(&self, cx: &Context) -> Option<Canvas> {
        let Target::Canvas(c) = &self.target else { return None };
        let b = cx.clip.bounds.intersect(&c.bounds());
        (!b.is_empty()).then(|| Canvas::layer(&b))
    }

    /// A painter for the same scene that draws somewhere else.
    fn nested<'b>(&'b mut self, canvas: &'b mut Canvas) -> Painter<'b>
    where
        'a: 'b,
    {
        Painter {
            astray: self.astray.clone(),
            whole: self.whole,
            within: None,
            scene: self.scene,
            target: Target::Canvas(canvas),
            fonts: self.fonts,
            res: self.res,
            root_context: self.root_context.clone(),
            stencil: self.stencil,
            blends: self.blends,
            backdrops: self.backdrops,
            root_waits: self.root_waits,
        }
    }

    /// Fills an area with copies of an image. `gaps` are the distances
    /// between them, `None` for a single one.
    #[allow(clippy::too_many_arguments)]
    fn paint_tiles(
        &mut self,
        image: &Image,
        bitmap: Option<Rc<Bitmap>>,
        tile: &Rect,
        gaps: (Option<f32>, Option<f32>),
        area: &Rect,
        s: &ComputedStyle,
        cx: &Context,
    ) {
        let (current, crisp) = (s.text.color, is_crisp(s));
        self.res.dark = s.text.dark;
        let bitmap = match image {
            Image::Paint(p) if bitmap.is_none() => match self.res.painted(p, s, (tile.w(), tile.h()), cx.m.mean_scale()) {
                Some(b) => Some(b),
                None => return,
            },
            Image::Fade(_) => match self.res.drawn(image, s, (tile.w(), tile.h()), cx.m.mean_scale()) {
                Some(b) => Some(b),
                None => return,
            },
            _ => bitmap,
        };
        let mut dest = *area;
        if gaps.0.is_none() {
            (dest.x0, dest.x1) = (dest.x0.max(tile.x0), dest.x1.min(tile.x1));
        }
        if gaps.1.is_none() {
            (dest.y0, dest.y1) = (dest.y0.max(tile.y0), dest.y1.min(tile.y1));
        }
        if dest.is_empty() {
            return;
        }
        let apart = gaps.0.unwrap_or(0.0) > 0.0 || gaps.1.unwrap_or(0.0) > 0.0;
        if let (Some(b), false) = (&bitmap, apart) {
            let paint = self.image_paint(b, tile, (gaps.0.is_some(), gaps.1.is_some()), crisp, cx);
            if let (Some(p), Target::Canvas(c)) = (paint, &mut self.target) {
                c.fill_rect(&snap(&dest, &cx.m), &cx.m, &p, &cx.clip);
            }
            return;
        }
        let covers = |a: f32, b: f32, lo: f32, hi: f32| a <= lo + 0.5 && b >= hi - 0.5;
        let start = |t0: f32, len: f32, lo: f32| t0 + ((lo - t0) / len).floor() * len;
        let (step_x, step_y) = (tile.w() + gaps.0.unwrap_or(0.0), tile.h() + gaps.1.unwrap_or(0.0));
        let single_x = gaps.0.is_none() || covers(tile.x0, tile.x1, dest.x0, dest.x1);
        let single_y = gaps.1.is_none() || covers(tile.y0, tile.y1, dest.y0, dest.y1);
        let mut y = if single_y { tile.y0 } else { start(tile.y0, step_y, dest.y0) };
        let mut count = 0;
        loop {
            let mut x = if single_x { tile.x0 } else { start(tile.x0, step_x, dest.x0) };
            loop {
                let t = Rect::new(x, y, tile.w(), tile.h());
                let part = t.intersect(&dest);
                if !part.is_empty() && self.visible(&part, cx) {
                    let paint: Option<Box<dyn Paint>> = match (&bitmap, image) {
                        (Some(b), _) => self.image_paint(b, &t, (false, false), crisp, cx).map(|p| Box::new(p) as _),
                        (_, Image::Gradient(g)) => gradient_paint(g, &t, current, &cx.m).map(|p| Box::new(p) as _),
                        _ => None,
                    };
                    if let (Some(p), Target::Canvas(c)) = (paint, &mut self.target) {
                        c.fill_rect(&snap(&part, &cx.m), &cx.m, &*p, &cx.clip);
                    }
                }
                x += step_x;
                count += 1;
                if single_x || x >= dest.x1 || count > 20_000 {
                    break;
                }
            }
            y += step_y;
            if single_y || y >= dest.y1 || count > 20_000 {
                break;
            }
        }
    }

    /// Prepares a bitmap for drawing so that one copy exactly fills `tile`.
    fn image_paint(&mut self, b: &Rc<Bitmap>, tile: &Rect, repeat: (bool, bool), crisp: bool, cx: &Context) -> Option<ImagePaint> {
        if b.width == 0 || b.height == 0 {
            return None;
        }
        let k = cx.m.mean_scale();
        let aligned = cx.m.is_axis_aligned();
        let given = (tile.w(), tile.h());
        let tile = if aligned { snap(tile, &cx.m) } else { *tile };
        let px = |v: f32| (v * k).round().clamp(1.0, 8192.0) as u32;
        let (w, h) = (px(tile.w()), px(tile.h()));
        // Very large magnifications sample the original directly.
        let huge = w as u64 * h as u64 > 16_000_000;
        let crisp = crisp && b.vector.is_none();
        let bitmap = if huge || crisp { b.clone() } else { self.res.sized(b, given, w, h) };
        let to_device = cx.m.then(Matrix::translate(tile.x0, tile.y0)).then(Matrix::scale(tile.w(), tile.h()));
        Some(ImagePaint { bitmap, inverse: to_device.invert()?, repeat, smooth: !crisp && (huge || !aligned) })
    }

    fn paint_shadow(&mut self, b: &Shadow, s: &ComputedStyle, r: &Rect, corners: &Corners, cx: &Context) {
        let color = b.color.unwrap_or(s.text.color);
        let grow = b.spread;
        let shape = r.inset(-grow, -grow, -grow, -grow);
        if color.a == 0 || shape.is_empty() {
            return;
        }
        let corners2 = corners.moved([-grow; 4], corners.map(|c| if c.0 > 0.0 { ((c.0 + grow).max(0.0), (c.1 + grow).max(0.0)) } else { c }));
        // Shadows are not drawn underneath the box itself.
        let outside = {
            let reach = b.blur * 2.0 + grow.abs() + b.x.abs().max(b.y.abs()) + 10.0;
            let around = r.inset(-reach, -reach, -reach, -reach);
            Path::rect(&around).minus(Path::rounded(r, corners))
        };
        let clip = cx.clip.intersect_path(&outside, &cx.m);
        if clip.is_empty() {
            return;
        }
        let k = cx.m.mean_scale();
        let paint = premultiply(color);
        let (dx, dy) = cx.m.apply(shape.x0 + b.x, shape.y0 + b.y);
        let sigma = b.blur / 2.0 * k;
        if sigma < 0.3 || !cx.m.is_axis_aligned() || shape.w() * k > 6000.0 || shape.h() * k > 6000.0 {
            let moved = Rect::new(shape.x0 + b.x, shape.y0 + b.y, shape.w(), shape.h());
            if let Target::Canvas(c) = &mut self.target {
                c.fill_path(&Path::rounded(&moved, &corners2), &cx.m, &paint, &clip);
            }
            return;
        }
        let mut key = [0u32; 16];
        let parts = [shape.w() * k, shape.h() * k, sigma].into_iter().chain(corners2.iter().flat_map(|c| [c.0 * k, c.1 * k]));
        let parts = parts.chain(corners2.shape).chain([if corners2.is_usual() { 0.0 } else { grow }]);
        for (slot, v) in key.iter_mut().zip(parts) {
            *slot = v.to_bits();
        }
        let mask = self.res.shadows.entry(key).or_insert_with(|| {
            let local = Rect::new(0.0, 0.0, shape.w(), shape.h());
            let huge = Bounds { x0: 0, y0: 0, x1: 8192, y1: 8192 };
            Rc::new(Mask::from_path(&Path::rounded(&local, &corners2), &Matrix::scale(k, k), &huge).blurred(sigma))
        });
        if let Target::Canvas(c) = &mut self.target {
            c.fill_mask(mask, dx.round() as i32, dy.round() as i32, &paint, &clip);
        }
    }

    fn paint_inset_shadow(&mut self, b: &Shadow, s: &ComputedStyle, r: &Rect, corners: &Corners, cx: &Context) {
        let color = b.color.unwrap_or(s.text.color);
        let clip = cx.clip.intersect(r, corners, &cx.m);
        if color.a == 0 || clip.is_empty() {
            return;
        }
        let reach = b.blur * 2.0 + 10.0 + b.x.abs().max(b.y.abs());
        let g = b.spread;
        let hole = Rect::new(r.x0 + b.x, r.y0 + b.y, r.w(), r.h()).inset(g, g, g, g);
        let shrunk = corners.moved([g; 4], corners.map(|c| ((c.0 - g).max(0.0), (c.1 - g).max(0.0))));
        let mut frame = Path::rect(&r.inset(-reach, -reach, -reach, -reach));
        if !hole.is_empty() {
            frame = frame.minus(Path::rounded(&hole, &shrunk));
        }
        let sigma = b.blur / 2.0 * cx.m.mean_scale();
        let paint = premultiply(color);
        let Target::Canvas(c) = &mut self.target else { return };
        if sigma < 0.3 {
            c.fill_path(&frame, &cx.m, &paint, &clip);
            return;
        }
        // Blur only the visible part, with enough margin around it.
        let pad = (sigma * 3.0).ceil() as i32 + 2;
        let v = clip.bounds;
        let limit = Bounds { x0: v.x0 - pad, y0: v.y0 - pad, x1: v.x1 + pad, y1: v.y1 + pad };
        let mask = Mask::from_path(&frame, &cx.m, &limit).blurred(sigma);
        c.fill_mask(&mask, 0, 0, &paint, &clip);
    }

    /// Paints the image that takes the place of a border. Returns whether
    /// there is one.
    fn paint_border_image(&mut self, f: &Fragment, r: &Rect, cx: &Context) -> bool {
        use rustium_css::border_image::{BorderImage, Extent, Fill};
        let s = &f.style;
        let Some(b) = BorderImage::of(s) else { return false };
        let bitmap = match &b.source {
            Image::Url(u) => match self.res.shown(u, is_plain(s)) {
                Some(b) => Some(b),
                None => return false,
            },
            _ => None,
        };
        if !self.drawing() {
            return true;
        }
        let border = [0, 1, 2, 3].map(|i| s.border(i));
        let out = [0, 1, 2, 3].map(|i| match &b.outset[i] {
            Extent::Times(n) => n * border[i],
            Extent::Length(l) => l.resolve(0.0),
            Extent::Auto => 0.0,
        });
        let area = r.inset(-out[TOP], -out[RIGHT], -out[BOTTOM], -out[LEFT]);
        let (iw, ih) = match bitmap.as_ref().map(|b| b.natural()) {
            Some((Some(w), Some(h), _)) => (w, h),
            // What a drawing does not say comes from the area.
            Some((w, h, None)) => (w.unwrap_or(area.w()), h.unwrap_or(area.h())),
            Some((Some(w), _, Some(r))) => (w, w / r),
            Some((_, Some(h), Some(r))) => (h * r, h),
            Some((_, _, Some(r))) => (area.w().min(area.h() * r), area.h().min(area.w() / r)),
            None => match self.res.natural_of(&b.source) {
                (Some(w), Some(h), _) => (w, h),
                _ => (area.w(), area.h()),
            },
        };
        let bitmap = match &b.source {
            Image::Fade(_) => match self.res.drawn(&b.source, s, (iw, ih), cx.m.mean_scale()) {
                Some(b) => Some(b),
                None => return false,
            },
            Image::Paint(p) => match self.res.painted(p, s, (iw, ih), cx.m.mean_scale()) {
                Some(b) => Some(b),
                None => return false,
            },
            _ => bitmap,
        };
        let along = |i: usize, w: f32, h: f32| if i % 2 == 0 { h } else { w };
        let slice = [0, 1, 2, 3].map(|i| {
            let len = along(i, iw, ih);
            match &b.slice[i] {
                Extent::Times(n) => n.min(len),
                Extent::Length(l) => l.resolve(len).clamp(0.0, len),
                Extent::Auto => 0.0,
            }
        });
        let mut w = [0, 1, 2, 3].map(|i| match &b.width[i] {
            Extent::Times(n) => n * border[i],
            Extent::Length(l) => l.resolve(along(i, area.w(), area.h())).max(0.0),
            Extent::Auto => slice[i],
        });
        // Opposite sides that would overlap shrink together.
        let fit = |len: f32, a: f32, b: f32| if a + b > len { len / (a + b) } else { 1.0 };
        let k = fit(area.w(), w[LEFT], w[RIGHT]).min(fit(area.h(), w[TOP], w[BOTTOM]));
        w.iter_mut().for_each(|v| *v *= k);

        // The nine parts of the image, which can overlap, and of the area.
        let sx = [(0.0, slice[LEFT]), (slice[LEFT], iw - slice[RIGHT]), (iw - slice[RIGHT], iw)];
        let sy = [(0.0, slice[TOP]), (slice[TOP], ih - slice[BOTTOM]), (ih - slice[BOTTOM], ih)];
        let dx = [area.x0, area.x0 + w[LEFT], area.x1 - w[RIGHT], area.x1];
        let dy = [area.y0, area.y0 + w[TOP], area.y1 - w[BOTTOM], area.y1];
        // Start and length of each copy along one direction.
        let copies = |from: f32, len: f32, size: f32, fill: Fill| -> Vec<(f32, f32)> {
            if size <= 0.0 || len / size > 5000.0 {
                return Vec::new();
            }
            match fill {
                Fill::Stretch => vec![(from, len)],
                Fill::Repeat => {
                    // One copy is in the middle.
                    let first = (len - size) / 2.0;
                    let before = (first / size).ceil().max(0.0);
                    let n = ((len - first + before * size) / size).ceil() as usize;
                    (0..n).map(|i| (from + first + (i as f32 - before) * size, size)).collect()
                }
                Fill::Round => {
                    let n = (len / size).round().max(1.0);
                    (0..n as usize).map(|i| (from + i as f32 * len / n, len / n)).collect()
                }
                Fill::Space => {
                    let n = (len / size + 1e-3).floor();
                    let gap = (len - n * size) / (n + 1.0);
                    (0..n as usize).map(|i| (from + gap + i as f32 * (size + gap), size)).collect()
                }
            }
        };
        let ratio = |to: f32, from: f32| if from > 0.0 && to > 0.0 { to / from } else { 0.0 };
        // Parts of an image are stretched, whatever it says.
        self.res.rigid = true;
        for row in 0..3 {
            for col in 0..3 {
                let (sw, sh) = (sx[col].1 - sx[col].0, sy[row].1 - sy[row].0);
                let part = Rect::new(dx[col], dy[row], dx[col + 1] - dx[col], dy[row + 1] - dy[row]);
                let middle = (row, col) == (1, 1);
                if part.is_empty() || sw <= 0.0 || sh <= 0.0 || (middle && !b.fill) {
                    continue;
                }
                // Copies are scaled like the side they belong to; the middle
                // follows the top and the left.
                let kx = [ratio(w[TOP], slice[TOP]), ratio(w[BOTTOM], slice[BOTTOM])];
                let ky = [ratio(w[LEFT], slice[LEFT]), ratio(w[RIGHT], slice[RIGHT])];
                let or_one = |k: [f32; 2]| k.into_iter().find(|&k| k > 0.0).unwrap_or(1.0);
                let (wide, high) = match (row, col) {
                    (0, 1) => (sw * kx[0], part.h()),
                    (2, 1) => (sw * kx[1], part.h()),
                    (1, 0) => (part.w(), sh * ky[0]),
                    (1, 2) => (part.w(), sh * ky[1]),
                    (1, 1) => (sw * or_one(kx), sh * or_one(ky)),
                    _ => (part.w(), part.h()),
                };
                let across = copies(part.x0, part.w(), wide, if col == 1 { b.repeat.0 } else { Fill::Stretch });
                let down = copies(part.y0, part.h(), high, if row == 1 { b.repeat.1 } else { Fill::Stretch });
                // Only the pixels of the slice: those beside it must not
                // shine through where it is made larger.
                let mut from = [0.0, 0.0, iw, ih];
                let mut pixels = bitmap.clone();
                if let Some(b) = bitmap.as_ref().filter(|b| b.vector.is_none() && b.width > 0 && b.height > 0) {
                    let (px, py) = (b.width as f32 / iw, b.height as f32 / ih);
                    let cut = |(a, z): (f32, f32), k: f32, n: u32| {
                        let a = ((a * k + 0.01).floor() as u32).min(n - 1);
                        (a, ((z * k - 0.01).ceil() as u32).clamp(a + 1, n))
                    };
                    let ((x0, x1), (y0, y1)) = (cut(sx[col], px, b.width), cut(sy[row], py, b.height));
                    from = [x0 as f32 / px, y0 as f32 / py, x1 as f32 / px, y1 as f32 / py];
                    pixels = Some(self.res.part(b, [x0, y0, x1, y1]));
                }
                for &(y, h) in &down {
                    for &(x, w) in &across {
                        // The whole image, placed so that its slice is here.
                        let (kx, ky) = (w / sw, h / sh);
                        let at = (x + (from[0] - sx[col].0) * kx, y + (from[1] - sy[row].0) * ky);
                        let whole = Rect::new(at.0, at.1, (from[2] - from[0]) * kx, (from[3] - from[1]) * ky);
                        let piece = Rect::new(x, y, w, h).intersect(&part);
                        if !piece.is_empty() {
                            self.paint_tiles(&b.source, pixels.clone(), &whole, (None, None), &piece, s, cx);
                        }
                    }
                }
            }
        }
        self.res.rigid = false;
        true
    }

    fn paint_border(&mut self, f: &Fragment, r: &Rect, corners: &Corners, cx: &Context) {
        let s = &f.style;
        let w = without_cuts(f, [0, 1, 2, 3].map(|i| s.border(i)));
        if w.iter().all(|&v| v <= 0.0) {
            return;
        }
        // The legend of a fieldset interrupts its top border.
        let legend = f.children.first().filter(|l| {
            let is = |n: Option<NodeId>, name| n.is_some_and(|n| self.scene.doc.is_html(n, name));
            f.outside.iter().any(|o| *o > 0.0) && is(f.node, "fieldset") && is(l.node, "legend")
        });
        let hole = legend.map(|l| Rect::new(r.x0 - f.outside[LEFT] + l.x, r.y0 - f.outside[TOP] + l.y, l.w, l.h));
        self.paint_sides(s, w, hole, r, corners, cx);
    }

    /// Paints the borders of a style, but not in the `hole`.
    fn paint_sides(&mut self, s: &ComputedStyle, w: [f32; 4], hole: Option<Rect>, r: &Rect, corners: &Corners, cx: &Context) {
        let mut cut = cx.clone();
        if let Some(hole) = hole {
            let around = r.inset(-1.0, -1.0, -1.0, -1.0);
            cut.clip = cut.clip.intersect_path(&Path::rect(&around).minus(Path::rect(&hole.intersect(&around))), &cx.m);
        }
        let cx = &cut;
        let square = corners.is_square();
        let colors = [0, 1, 2, 3].map(|i| s.border_color(i));
        let styles = s.border_style;
        let shown = (0..4).find(|&i| w[i] > 0.0).unwrap_or(0);
        let uniform = colors.iter().zip(&w).all(|(c, w)| *w == 0.0 || *c == colors[shown])
            && styles.iter().zip(&w).all(|(k, w)| *w == 0.0 || *k == BorderStyle::Solid);
        let r = &snap(r, &cx.m);
        let inner = r.inset(w[TOP], w[RIGHT], w[BOTTOM], w[LEFT]);
        let ring = || {
            let outer = Path::rounded(r, corners);
            if inner.is_empty() {
                outer
            } else {
                outer.minus(Path::rounded(&inner, &inner_radii(*corners, s)))
            }
        };
        if uniform {
            if colors[shown].a == 0 {
                return;
            }
            return self.fill_path(&ring(), &premultiply(colors[shown]), cx);
        }
        for side in 0..4 {
            if w[side] <= 0.0 || colors[side].a == 0 {
                continue;
            }
            let (tl, tr, br, bl) = ((r.x0, r.y0), (r.x1, r.y0), (r.x1, r.y1), (r.x0, r.y1));
            // Where sides meet. With round corners the line goes on to the end
            // of the curve.
            let joint = |i: usize, x: f32, y: f32, dx: f32, dy: f32| {
                let ((a, b), (rx, ry)) = ((dx.abs(), dy.abs()), corners[i]);
                let far = |r: f32, d: f32| if d > 0.0 { r / d } else { 0.0 };
                let end = |d: f32, len: f32| if d > 0.0 { len / 2.0 / d } else { f32::MAX };
                let k = far(rx, a).max(far(ry, b)).min(end(a, r.w())).min(end(b, r.h())).max(1.0);
                if rx <= 0.0 || ry <= 0.0 { (x + dx, y + dy) } else { (x + dx * k, y + dy * k) }
            };
            let itl = joint(0, r.x0, r.y0, w[LEFT], w[TOP]);
            let itr = joint(1, r.x1, r.y0, -w[RIGHT], w[TOP]);
            let ibr = joint(2, r.x1, r.y1, -w[RIGHT], -w[BOTTOM]);
            let ibl = joint(3, r.x0, r.y1, w[LEFT], -w[BOTTOM]);
            let quad = match side {
                TOP => vec![tl, tr, itr, itl],
                RIGHT => vec![tr, br, ibr, itr],
                BOTTOM => vec![br, bl, ibl, ibr],
                _ => vec![bl, tl, itl, ibl],
            };
            let quad = Path::polygon(quad);
            if !square {
                let mut cx = cx.clone();
                cx.clip = cx.clip.intersect_path(&quad, &cx.m);
                self.fill_path(&ring(), &premultiply(colors[side]), &cx);
                continue;
            }
            self.paint_side(side, styles[side], w[side], colors[side], r, &quad, cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_side(&mut self, side: usize, style: BorderStyle, w: f32, color: Color, r: &Rect, quad: &Path, cx: &Context) {
        let horizontal = side == TOP || side == BOTTOM;
        // A strip along the side covering part of its width.
        let strip = |from: f32, to: f32| match side {
            TOP => Rect { y0: r.y0 + from, y1: r.y0 + to, ..*r },
            BOTTOM => Rect { y0: r.y1 - to, y1: r.y1 - from, ..*r },
            LEFT => Rect { x0: r.x0 + from, x1: r.x0 + to, ..*r },
            _ => Rect { x0: r.x1 - to, x1: r.x1 - from, ..*r },
        };
        let (light, dark) = relief(color);
        let lit_from_top_left = side == TOP || side == LEFT;
        match style {
            BorderStyle::Dashed | BorderStyle::Dotted if w >= 1.0 => {
                let band = strip(0.0, w);
                let length = if horizontal { band.w() } else { band.h() };
                let dotted = style == BorderStyle::Dotted;
                let dash = if dotted { w } else { w * if w < 3.0 { 3.0 } else { 2.0 } };
                // Fit a whole number of dashes with one at each end.
                let n = (((length + dash) / (dash * 2.0)).round().max(1.0)).min(5000.0);
                let gap = if n > 1.0 { (length - n * dash) / (n - 1.0) } else { 0.0 };
                for i in 0..n as i32 {
                    let at = i as f32 * (dash + gap);
                    let d = if horizontal {
                        Rect::new(band.x0 + at, band.y0, dash, w)
                    } else {
                        Rect::new(band.x0, band.y0 + at, w, dash)
                    };
                    if !self.visible(&d, cx) {
                        continue;
                    }
                    if dotted && w > 1.5 {
                        self.fill_path(&Path::rounded(&d, &[(w / 2.0, w / 2.0); 4]), &premultiply(color), cx);
                    } else {
                        self.fill_rect(&d, color, cx);
                    }
                }
            }
            BorderStyle::Double if w >= 3.0 => {
                let third = (w / 3.0).round();
                let mut cx = cx.clone();
                cx.clip = cx.clip.intersect_path(quad, &cx.m);
                self.fill_rect(&strip(0.0, third), color, &cx);
                self.fill_rect(&strip(w - third, w), color, &cx);
            }
            BorderStyle::Groove | BorderStyle::Ridge if w >= 2.0 => {
                let raised = (style == BorderStyle::Ridge) == lit_from_top_left;
                let (outer, inner) = if raised { (light, dark) } else { (dark, light) };
                let mut cx = cx.clone();
                cx.clip = cx.clip.intersect_path(quad, &cx.m);
                let half = (w / 2.0).round();
                self.fill_rect(&strip(0.0, half), outer, &cx);
                self.fill_rect(&strip(half, w), inner, &cx);
            }
            BorderStyle::Inset | BorderStyle::Outset => {
                let raised = (style == BorderStyle::Outset) == lit_from_top_left;
                self.fill_path(quad, &premultiply(if raised { light } else { dark }), cx)
            }
            _ => self.fill_path(quad, &premultiply(color), cx),
        }
    }

    // ---- replaced elements --------------------------------------------

    fn paint_replaced(&mut self, f: &Fragment, x: f32, y: f32, cx: &Context) {
        self.paint_picture(f, x, y, cx);
        // Highlights lie on top of pictures.
        let Some(l) = f.node.and_then(|n| self.scene.highlights.get(&n)) else { return };
        if self.drawing() && !self.stencil && f.style.text.visible {
            let p = &f.padding;
            let content = padding_box(f, x, y).inset(p[TOP], p[RIGHT], p[BOTTOM], p[LEFT]);
            let mut text = f.style.text.color;
            for h in l {
                text = h.2.color.unwrap_or(text);
                if let Some(b) = h.2.background {
                    self.fill_rect(&content, b.on(text), cx);
                }
            }
        }
    }
    fn paint_picture(&mut self, f: &Fragment, x: f32, y: f32, cx: &Context) {
        let FragmentKind::Replaced(kind) = &f.kind else { return };
        let s = &f.style;
        let svg = matches!(kind, Replaced::Svg { .. });
        if let (Target::Probe(px, py, hit), true, Some(node)) = (&mut self.target, svg, f.node) {
            // The shapes inside have boxes of their own.
            if cx.clip.contains(*px, *py) {
                let p = &f.padding;
                let content = padding_box(f, x, y).inset(p[TOP], p[RIGHT], p[BOTTOM], p[LEFT]);
                let inside = cx.m.invert().map(|i| i.apply(*px, *py)).is_some_and(|(x, y)| content.contains(x, y));
                if inside || !s.clips() {
                    let (scene, at) = (self.scene, (*px, *py));
                    let found = svg::hit(scene, node, &f.foreign, &content, &cx.m, at, self.fonts, self.res);
                    hit.node = found.last().copied().or(hit.node);
                    hit.boxes.extend(found.iter().map(|n| (*n, None)));
                    hit.all.extend(found);
                }
            }
            return;
        }
        if s.skipped || !self.drawing() || self.stencil || !s.text.visible && !svg {
            return;
        }
        let p = &f.padding;
        let content = padding_box(f, x, y).inset(p[TOP], p[RIGHT], p[BOTTOM], p[LEFT]);
        let cut = clip_area(f, x, y);
        if content.is_empty() || cut.is_some() && s.clip_margin().1 <= 0.0 && !self.visible(&content, cx) {
            return;
        }
        let mut cx = cx.clone();
        let mut room = Rect { x0: f32::NEG_INFINITY, y0: f32::NEG_INFINITY, x1: f32::INFINITY, y1: f32::INFINITY };
        if let Some((r, corners)) = cut {
            // What fits is snapped to pixels together with its box.
            if corners.iter().any(|c| c.0 > 0.0) || r != content {
                cx.clip = cx.clip.intersect(&r, &corners, &cx.m);
            }
            room = r;
        }
        if let Some(rim) = rim::Rim::new(f, x, y).filter(|_| s.clips()) {
            cx.clip = cx.clip.intersect_mask(rim.cut(s, &cx.m, &cx.clip.bounds));
        }
        match kind {
            Replaced::Image { url, .. } => {
                let Some(b) = self.res.shown(url, is_plain(s)) else { return };
                let dest = view_rect(s, &content, b.natural());
                self.res.dark = s.text.dark;
                let paint = self.image_paint(&b, &dest, (false, false), is_crisp(s), &cx);
                let area = dest.intersect(&room);
                if let (Some(p), Target::Canvas(c)) = (paint, &mut self.target) {
                    c.fill_rect(&snap(&area, &cx.m), &cx.m, &p, &cx.clip);
                }
            }
            Replaced::Svg { .. } => {
                let Some(node) = f.node else { return };
                if room == content {
                    cx.clip = cx.clip.intersect(&content, &[(0.0, 0.0); 4], &cx.m);
                }
                if let Target::Canvas(c) = &mut self.target {
                    svg::draw(self.scene.doc, self.scene.styles, node, Some((self.scene, &f.foreign)), &content, &cx.m, &cx.clip, c, Some(self.fonts), Some(self.res));
                }
            }
            Replaced::Canvas { key, .. } | Replaced::Frame { key } | Replaced::Video { key, .. } => {
                let mut found = self.res.images.get(&**key).cloned();
                if let (None, Replaced::Video { poster, .. }) = (&found, kind) {
                    found = self.res.shown(poster, is_plain(s));
                }
                let bar = self.res.controls.get(&**key).copied();
                let Some(b) = found else { return self.paint_controls(bar, &content, &cx) };
                // A document fills its frame.
                let mut dest = if matches!(kind, Replaced::Frame { .. }) { content } else { view_rect(s, &content, b.natural()) };
                if let (Replaced::Canvas { key, size: (w, h) }, false) = (kind, self.res.shots.is_empty()) {
                    if let Some(r) = self.res.shots.get(&**key).copied().filter(|_| *w > 0.0 && *h > 0.0) {
                        // Shadows and other things are outside of the box.
                        let d = view_rect(s, &content, (Some(*w), Some(*h), Some(w / h)));
                        let (kx, ky) = (d.w() / w, d.h() / h);
                        dest = Rect { x0: d.x0 + r.x0 * kx, y0: d.y0 + r.y0 * ky, x1: d.x0 + r.x1 * kx, y1: d.y0 + r.y1 * ky };
                    }
                }
                let k = cx.m.then(Matrix::translate(dest.x0, dest.y0)).then(Matrix::scale(dest.w(), dest.h()));
                let area = dest.intersect(&room);
                if b.vector.is_some() && matches!(kind, Replaced::Video { .. }) {
                    let paint = self.image_paint(&b, &dest, (false, false), false, &cx);
                    if let (Some(p), Target::Canvas(c)) = (paint, &mut self.target) {
                        c.fill_rect(&snap(&area, &cx.m), &cx.m, &p, &cx.clip);
                    }
                    return self.paint_controls(bar, &content, &cx);
                }
                // The contents change all the time, so nothing is cached.
                let same = (dest.w() * cx.m.mean_scale() - b.width as f32).abs() < 0.01;
                if let (Some(inverse), Target::Canvas(c)) = (k.invert(), &mut self.target) {
                    let smooth = (!same || !cx.m.is_axis_aligned()) && !is_crisp(s);
                    let p = ImagePaint { bitmap: b, inverse, repeat: (false, false), smooth };
                    c.fill_rect(&snap(&area, &cx.m), &cx.m, &p, &cx.clip);
                }
                self.paint_controls(bar, &content, &cx);
            }
        }
    }

    /// The controls at the lower edge: a button, the time line and the sound.
    fn paint_controls(&mut self, k: Option<Controls>, r: &Rect, cx: &Context) {
        let (Some(k), Target::Canvas(c)) = (k, &mut self.target) else { return };
        let h = r.h().min(CONTROLS);
        let bar = Rect::new(r.x0, r.y1 - h, r.w(), h);
        let mut fill = |p: Path, color: Pixel| c.fill_path(&p, &cx.m, &color, &cx.clip);
        fill(Path::rect(&bar), [18, 18, 18, 190]);
        let white: Pixel = [255; 4];
        let (x, y) = (bar.x0 + h / 2.0, bar.y0 + h / 2.0);
        if k.playing {
            fill(Path::rect(&Rect::new(x - 5.0, y - 6.0, 3.5, 12.0)), white);
            fill(Path::rect(&Rect::new(x + 1.5, y - 6.0, 3.5, 12.0)), white);
        } else {
            fill(Path::polygon(vec![(x - 4.0, y - 7.0), (x + 7.0, y), (x - 4.0, y + 7.0)]), white);
        }
        let w = bar.w() - 2.0 * h;
        if w > 0.0 {
            for (part, color) in [(1.0, [70, 70, 70, 120]), (k.loaded, [130, 130, 130, 180]), (k.done, white)] {
                fill(Path::rect(&Rect::new(bar.x0 + h, y - 2.0, w * part.clamp(0.0, 1.0), 4.0)), color);
            }
        }
        let x = bar.x1 - h / 2.0;
        let horn = [(-7.0, -3.0), (-3.0, -3.0), (1.0, -7.0), (1.0, 7.0), (-3.0, 3.0), (-7.0, 3.0)];
        fill(Path::polygon(horn.iter().map(|p| (x + p.0, y + p.1)).collect()), white);
        if k.muted {
            fill(Path::polygon(vec![(x + 3.0, y - 4.0), (x + 4.5, y - 5.0), (x + 10.0, y + 4.0), (x + 8.5, y + 5.0)]), white);
        } else {
            fill(Path::rect(&Rect::new(x + 4.0, y - 4.0, 1.5, 8.0)), white);
        }
    }

    // ---- text ---------------------------------------------------------

    fn paint_text(&mut self, f: &Fragment, t: &TextRun, x: f32, y: f32, cx: &Context) {
        let s = &f.style;
        let r = border_box(f, x, y);
        // Text belongs to the element around it.
        let parent = f.node.and_then(|n| match self.scene.doc.element(n) {
            Some(_) => Some(n),
            None => self.scene.doc.parent(n),
        });
        if self.probe(parent, s, &r, cx) {
            // A slot has no box, but still counts.
            let slot = |n: &NodeId| self.scene.doc.element(*n).is_some_and(|e| e.is_html("slot"));
            if let Target::Probe(_, _, hit) = &mut self.target {
                hit.boxes.extend(hit.node.filter(slot).map(|n| (n, None)));
            }
        }
        if !self.drawing() || !s.text.visible {
            return;
        }
        // Glyphs may overhang their advance widths.
        let shadow = s.text.shadow.iter().map(|b| b.blur * 1.5 + b.x.abs().max(b.y.abs())).fold(0.0, f32::max);
        let line = |d: &rustium_layout::Decoration| 4.0 * d.thickness + d.offset.unwrap_or(0.0).abs() + d.top.abs() + d.from.abs().max(d.to.abs());
        let lines = t.decorations.iter().map(line).fold(0.0, f32::max);
        let slack = t.font_size + shadow + lines + s.text_stroke().map_or(0.0, |s| s.0);
        if !self.visible(&r.inset(-slack, -slack, -slack, -slack), cx) {
            return;
        }
        if self.stencil {
            return self.draw_text(f, t, x, y, Some(Color::BLACK), None, cx);
        }
        self.draw_shadows(&s.text.shadow, s.text.color, f, t, (x, y), None, cx);
        match f.node.and_then(|n| self.scene.highlights.get(&n)) {
            Some(l) if l.iter().any(|h| part_of(&r, s.text.writing_mode, t, h.0, h.1).is_some()) => self.paint_highlighted(l, f, t, (x, y), cx),
            _ => self.draw_text(f, t, x, y, None, None, cx),
        }
    }

    /// Draws text of which parts are highlighted.
    fn paint_highlighted(&mut self, l: &[Highlighted], f: &Fragment, t: &TextRun, (x, y): (f32, f32), cx: &Context) {
        let (s, r) = (&f.style, border_box(f, x, y));
        let mode = s.text.writing_mode;
        let own = s.text.color;
        // The pieces between all places where a highlight starts or ends.
        let mut cuts: Vec<u32> = l.iter().flat_map(|h| [h.0, h.1]).collect();
        cuts.sort_unstable();
        cuts.dedup();
        let along = |p: &Rect| match mode {
            WritingMode::HorizontalTb => (p.x0, p.x1),
            _ => (p.y0, p.y1),
        };
        let mut pieces: Vec<(Rect, Vec<&HighlightLook>)> = Vec::new();
        for w in cuts.windows(2) {
            let over: Vec<&HighlightLook> = l.iter().filter(|h| h.0 <= w[0] && w[1] <= h.1).map(|h| &*h.2).collect();
            if let Some(p) = part_of(&r, mode, t, w[0], w[1]).filter(|_| !over.is_empty()) {
                pieces.push((p, over));
            }
        }
        // The colour of the text with the first highlights only.
        let ink = |over: &[&HighlightLook]| over.iter().rev().find_map(|h| h.color);
        for h in l {
            match h.2.background {
                Some(Ink::Given(c)) => {
                    if let Some(p) = part_of(&r, mode, t, h.0, h.1) {
                        self.fill_rect(&p, c, cx);
                    }
                }
                Some(Ink::Current) => {
                    for (p, over) in &pieces {
                        if let Some(i) = over.iter().position(|o| std::ptr::eq(*o, &*h.2)) {
                            self.fill_rect(p, ink(&over[..=i]).unwrap_or(own), cx);
                        }
                    }
                }
                None => {}
            }
        }
        pieces.sort_by(|a, b| along(&a.0).0.total_cmp(&along(&b.0).0));
        // An endless strip across the line.
        let edge = 1e6;
        let strip = |a: f32, b: f32| match mode {
            WritingMode::HorizontalTb => Rect { x0: a, x1: b, y0: -edge, y1: edge },
            _ => Rect { y0: a, y1: b, x0: -edge, x1: edge },
        };
        for (p, over) in &pieces {
            let (a, b) = along(p);
            for (i, h) in over.iter().enumerate() {
                self.draw_shadows(&h.shadow, ink(&over[..=i]).unwrap_or(own), f, t, (x, y), Some(strip(a, b)), cx);
            }
        }
        let mut from = -edge;
        for (p, over) in &pieces {
            let (a, b) = along(p);
            if a > from {
                let clip = cx.clip.intersect(&strip(from, a), &[(0.0, 0.0); 4], &cx.m);
                self.draw_text(f, t, x, y, None, None, &Context { clip, ..cx.clone() });
            }
            from = from.max(b);
            let cx = &Context { clip: cx.clip.intersect(&strip(a, b), &[(0.0, 0.0); 4], &cx.m), ..cx.clone() };
            let mut lines = Vec::new();
            for (i, h) in over.iter().enumerate() {
                let Some(s) = &h.lines else { continue };
                let Some(mut d) = rustium_layout::decoration(self.fonts, s) else { continue };
                let color = s.text_decoration_color.or(ink(&over[..=i])).unwrap_or(own);
                d.top = t.baseline - d.ascent;
                lines.push((d, color));
            }
            let fill = over.iter().rev().find_map(|h| h.fill);
            let added = Added { lines, stroke: over.iter().rev().find_map(|h| h.stroke) };
            self.draw_text(f, t, x, y, fill.or(ink(over)), Some(&added), cx);
        }
        if from < edge {
            let clip = cx.clip.intersect(&strip(from, edge), &[(0.0, 0.0); 4], &cx.m);
            self.draw_text(f, t, x, y, None, None, &Context { clip, ..cx.clone() });
        }
    }

    /// Draws shadows of text, or of what is in an area of it.
    #[allow(clippy::too_many_arguments)]
    fn draw_shadows(&mut self, l: &[rustium_css::style::Shadow], own: Color, f: &Fragment, t: &TextRun, (x, y): (f32, f32), area: Option<Rect>, cx: &Context) {
        let r = border_box(f, x, y);
        for b in l.iter().rev() {
            let color = b.color.unwrap_or(own);
            let sigma = b.blur / 2.0 * cx.m.mean_scale();
            if color.a == 0 {
                continue;
            }
            let within = |cx: &Context| match &area {
                Some(a) => {
                    let a = Rect { x0: a.x0 + b.x, y0: a.y0 + b.y, x1: a.x1 + b.x, y1: a.y1 + b.y };
                    Context { clip: cx.clip.intersect(&a, &[(0.0, 0.0); 4], &cx.m), ..cx.clone() }
                }
                None => cx.clone(),
            };
            if sigma < 0.3 {
                self.draw_text(f, t, x + b.x, y + b.y, Some(color), None, &within(cx));
                continue;
            }
            // Blur a separate drawing of the text.
            let pad = (sigma * 3.0).ceil() + t.font_size * cx.m.mean_scale();
            let d = Rect::new(r.x0 + b.x, r.y0 + b.y, r.w(), r.h()).map(&cx.m).inset(-pad, -pad, -pad, -pad);
            let v = cx.clip.bounds;
            let limit = Bounds { x0: v.x0 - pad as i32, y0: v.y0 - pad as i32, x1: v.x1 + pad as i32, y1: v.y1 + pad as i32 };
            let bounds = Bounds::around(&d).intersect(&limit);
            if bounds.is_empty() {
                continue;
            }
            let mut layer = Canvas::layer(&bounds);
            let open = within(&Context { clip: Clip::new(bounds), ..cx.clone() });
            self.nested(&mut layer).draw_text(f, t, x + b.x, y + b.y, Some(Color::BLACK), None, &open);
            let mask = layer.alpha_mask().blurred(sigma);
            if let Target::Canvas(c) = &mut self.target {
                c.fill_mask(&mask, 0, 0, &premultiply(color), &cx.clip);
            }
        }
    }

    /// Draws glyphs and decorations, all in one colour if one is given.
    /// Highlights add lines, and outline the glyphs in their own way.
    fn draw_text(&mut self, f: &Fragment, t: &TextRun, x: f32, y: f32, color: Option<Color>, over: Option<&Added>, cx: &Context) {
        let place = Rect::new(x, y, f.w, f.h);
        let mode = f.style.text.writing_mode;
        let long = run_length(&place, mode);
        let (flat, turned) = (cx, Context { m: cx.m.then(selection::run_matrix(&place, mode)), ..cx.clone() });
        let (x, y, cx) = if mode.is_vertical() { (0.0, 0.0, &turned) } else { (x, y, cx) };
        let baseline = y + t.baseline;
        let line = decor::Line { x, y, baseline, long, run: t };
        for d in &t.decorations {
            self.draw_lines(d, &line, color, false, cx);
        }
        let added = over.map_or(&[][..], |a| &a.lines);
        for (d, color) in added {
            self.draw_lines(d, &line, Some(*color), false, cx);
        }
        let own = color.unwrap_or_else(|| f.style.text_fill());
        if own.a > 0 {
            self.draw_glyphs(t.glyphs.iter(), own, color, None, (x, baseline), &place, flat, cx);
        }
        if let Some((width, c)) = over.map_or_else(|| f.style.text_stroke().map(|s| (s.0, color.unwrap_or(s.1))), |a| a.stroke) {
            self.draw_glyphs(t.glyphs.iter(), c, color, Some(width), (x, baseline), &place, flat, cx);
        }
        if let Some(m) = &t.marks {
            self.draw_glyphs(m.glyphs.iter().copied(), color.unwrap_or(m.color), color, None, (x, baseline), &place, flat, cx);
        }
        for d in &t.decorations {
            self.draw_lines(d, &line, color, true, cx);
        }
        for (d, color) in added {
            self.draw_lines(d, &line, Some(*color), true, cx);
        }
    }

    /// Draws glyphs, of which those that stand upright go by the box of the run.
    #[allow(clippy::too_many_arguments)]
    fn draw_glyphs(&mut self, glyphs: impl Iterator<Item = rustium_layout::Glyph>, own: Color, color: Option<Color>, stroke: Option<f32>, (x, baseline): (f32, f32), place: &Rect, flat: &Context, cx: &Context) {
        let paint = premultiply(own);
        {
            for g in glyphs {
                let g = &g;
                let mut at = (x + g.x, baseline + g.y, cx);
                if let Some((side, down)) = g.upright {
                    at = ((place.x0 + place.x1) / 2.0 + side, place.y0 + g.x + down, flat);
                }
                let (x, y, cx) = at;
                if let Some(width) = stroke {
                    self.stroke_glyph(g, width, x, y, &paint, cx);
                    continue;
                }
                if let Some(layers) = self.fonts.color_layers(g.face, g.id, own) {
                    for l in layers {
                        let c = color.unwrap_or(Color { a: (l.color.a as u32 * own.a as u32 / 255) as u8, ..l.color });
                        self.paint_layer(&l, g, x, y, &premultiply(c), cx);
                    }
                    continue;
                }
                self.paint_glyph(g.face, g.id, g.size, x, y, &paint, cx);
            }
        }
    }

    /// Draws the outline of a glyph.
    fn stroke_glyph(&mut self, g: &rustium_layout::Glyph, width: f32, x: f32, y: f32, paint: &Pixel, cx: &Context) {
        let Target::Canvas(canvas) = &mut self.target else { return };
        let (path, k) = glyph_path(self.fonts, g.face, g.id, g.size, cx.m.mean_scale());
        let points = |p: Vec<(f32, f32)>| p.into_iter().map(|(a, b)| (a * k, -b * k)).collect();
        let mut outline = svg::Outline::new(0.1 / cx.m.mean_scale().max(0.01));
        outline.lines = path.polygons.into_iter().map(|p| svg::Line { points: points(p), closed: true }).collect();
        let path = outline.stroke(&svg::Stroke { width, miter_limit: 4.0, ..Default::default() });
        canvas.fill_path(&path, &cx.m.then(Matrix::translate(x, y)), paint, &cx.clip);
    }

    /// Draws one part of a glyph with colours of its own.
    fn paint_layer(&mut self, l: &rustium_layout::ColorLayer, g: &rustium_layout::Glyph, x: f32, y: f32, paint: &Pixel, cx: &Context) {
        if l.transform == [1.0, 0.0, 0.0, 1.0, 0.0, 0.0] {
            return self.paint_glyph(g.face, l.glyph, g.size, x, y, paint, cx);
        }
        let Target::Canvas(canvas) = &mut self.target else { return };
        let (path, scale) = glyph_path(self.fonts, g.face, l.glyph, g.size, cx.m.mean_scale());
        let m = cx.m.then(Matrix::translate(x, y)).then(Matrix::scale(scale, -scale)).then(Matrix(l.transform));
        canvas.fill_path(&path, &m, paint, &cx.clip);
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_glyph(&mut self, face: FaceId, id: u16, size: f32, x: f32, y: f32, paint: &Pixel, cx: &Context) {
        let Target::Canvas(canvas) = &mut self.target else { return };
        let k = cx.m.0[0];
        let upright = cx.m.is_axis_aligned() && k > 0.0 && (k - cx.m.0[3]).abs() < 1e-4;
        let px = size * k;
        if !upright || px > 200.0 {
            let (path, scale) = glyph_path(self.fonts, face, id, size, cx.m.mean_scale());
            let m = cx.m.then(Matrix::translate(x, y)).then(Matrix::scale(scale, -scale));
            canvas.fill_path(&path, &m, paint, &cx.clip);
            return;
        }
        // Baselines snap to whole pixels; horizontal positions to quarters.
        let (dx, dy) = cx.m.apply(x, y);
        let quarter = (dx * 4.0).round() as i32;
        let (ix, sub) = (quarter.div_euclid(4), quarter.rem_euclid(4) as u8);
        let key = (face, id, px.to_bits(), sub);
        if self.res.glyphs.len() > 20_000 {
            self.res.glyphs.clear();
        }
        let mask = self.res.glyphs.entry(key).or_insert_with(|| {
            let (path, scale) = glyph_path(self.fonts, face, id, px, 1.0);
            let m = Matrix::translate(sub as f32 / 4.0, 0.0).then(Matrix::scale(scale, -scale));
            let limit = Bounds { x0: -2048, y0: -2048, x1: 2048, y1: 2048 };
            Rc::new(Mask::from_path(&path, &m, &limit))
        });
        canvas.fill_mask(mask, ix, dy.round() as i32, paint, &cx.clip);
    }
}

/// The combined transform of a box, about its transform origin, as far as it
/// fits into the plane.
pub fn transform_matrix(s: &ComputedStyle, r: Rect) -> Matrix {
    let p = space::transform_space(s, r).projection();
    p.affine().unwrap_or_else(|| {
        let m = &p.0;
        Matrix([m[0], m[3], m[1], m[4], m[2], m[5]])
    })
}

/// A matrix taken apart: translation, scale, angle in degrees and skew.
struct Parts {
    translate: [f32; 2],
    scale: [f32; 2],
    angle: f32,
    skew: f32,
}
impl Parts {
    fn of(m: Matrix) -> Option<Parts> {
        let [a, b, c, d, e, f] = m.0;
        let det = a * d - b * c;
        if det == 0.0 || !det.is_finite() {
            return None;
        }
        let mut wide = a.hypot(b);
        if wide == 0.0 {
            return None;
        }
        if det < 0.0 && a < d {
            wide = -wide;
        }
        let (x, y) = (a / wide, b / wide);
        let high = det / wide;
        Some(Parts { translate: [e, f], scale: [wide, high], angle: y.atan2(x).to_degrees(), skew: (x * c + y * d) / high })
    }
    fn matrix(&self) -> Matrix {
        let m = Matrix([1.0, 0.0, 0.0, 1.0, self.translate[0], self.translate[1]]);
        let m = if self.angle == 0.0 { m } else { m.then(Matrix::rotate(self.angle.to_radians())) };
        m.then(Matrix([1.0, 0.0, self.skew, 1.0, 0.0, 0.0])).then(Matrix::scale(self.scale[0], self.scale[1]))
    }
}
/// A matrix between two others.
fn mix_matrices(a: Matrix, b: Matrix, p: f32) -> Matrix {
    let (Some(mut x), Some(mut y)) = (Parts::of(a), Parts::of(b)) else { return if p < 0.5 { a } else { b } };
    if (x.scale[0] < 0.0 && y.scale[1] < 0.0) || (x.scale[1] < 0.0 && y.scale[0] < 0.0) {
        x.scale = x.scale.map(|v| -v);
        x.angle += if x.angle < 0.0 { 180.0 } else { -180.0 };
    }
    if (x.angle - y.angle).abs() > 180.0 {
        if x.angle > y.angle { x.angle -= 360.0 } else { y.angle -= 360.0 }
    }
    let mix = |a: f32, b: f32| a + (b - a) * p;
    let two = |a: [f32; 2], b: [f32; 2]| [mix(a[0], b[0]), mix(a[1], b[1])];
    Parts { translate: two(x.translate, y.translate), scale: two(x.scale, y.scale), angle: mix(x.angle, y.angle), skew: mix(x.skew, y.skew) }.matrix()
}
/// What one matrix does added to what another one does.
fn sum_matrices(a: Matrix, b: Matrix) -> Matrix {
    let (Some(x), Some(y)) = (Parts::of(a), Parts::of(b)) else { return b };
    Parts {
        translate: [x.translate[0] + y.translate[0], x.translate[1] + y.translate[1]],
        scale: [x.scale[0] + y.scale[0] - 1.0, x.scale[1] + y.scale[1] - 1.0],
        angle: x.angle + y.angle,
        skew: x.skew + y.skew,
    }
    .matrix()
}

/// Aligns a rectangle's edges to device pixels.
fn snap(r: &Rect, m: &Matrix) -> Rect {
    let (Some(inv), true) = (m.invert(), m.is_axis_aligned()) else { return *r };
    let d = r.map(m);
    let round = |v: f32| v.round();
    let mut s = Rect { x0: round(d.x0), y0: round(d.y0), x1: round(d.x1), y1: round(d.y1) };
    // Thin lines stay at least one pixel thick.
    if s.x1 == s.x0 && d.w() > 0.0 {
        s.x1 += 1.0;
    }
    if s.y1 == s.y0 && d.h() > 0.0 {
        s.y1 += 1.0;
    }
    s.map(&inv)
}

/// The light and dark sides of a 3D border. The steps match Chrome: both
/// sides move by a third of the brightness range, very dark colours are
/// lightened first and nearly white ones are not lightened.
fn relief(c: Color) -> (Color, Color) {
    let max = c.r.max(c.g).max(c.b);
    let level = |v: f32| {
        let v = v.clamp(0.0, 255.0);
        let m = |x: u8| if max == 0 { v } else { x as f32 * v / max as f32 }.round() as u8;
        Color::rgba(m(c.r), m(c.g), m(c.b), c.a)
    };
    let (v, step) = (max as f32, 84.0);
    match max {
        0..=50 => (level(v + 2.0 * step), level(v + step)),
        230.. => (c, level(v - step)),
        _ => (level(v + step), level(v - step)),
    }
}

/// `natural` is the width, height and ratio of the image (CSS Images 3 §5.3).
fn background_size(size: Option<&BgSize>, natural: (Option<f32>, Option<f32>, Option<f32>), area: &Rect) -> (f32, f32) {
    let (aw, ah) = (area.w(), area.h());
    let (nw, nh, ratio) = natural;
    let ratio = ratio.filter(|r| *r > 0.0 && r.is_finite());
    let fit = |cover: bool| match ratio {
        Some(r) if (aw / r > ah) != cover => (ah * r, ah),
        Some(r) => (aw, aw / r),
        None => (aw, ah),
    };
    let (w, h) = match size {
        Some(BgSize::Cover) => return fit(true),
        Some(BgSize::Contain) => return fit(false),
        Some(BgSize::Explicit(w, h)) => {
            let get = |s: &Size, basis: f32| match s {
                Size::Lp(l) => Some(l.resolve(basis).max(0.0)),
                _ => None,
            };
            (get(w, aw), get(h, ah))
        }
        None => (None, None),
    };
    match (w, h) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, ratio.map(|r| w / r).or(nh).unwrap_or(ah)),
        (None, Some(h)) => (ratio.map(|r| h * r).or(nw).unwrap_or(aw), h),
        (None, None) => match (nw, nh, ratio) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some(r)) => (w, w / r),
            (None, Some(h), Some(r)) => (h * r, h),
            (None, None, Some(_)) => fit(false),
            (w, h, None) => (w.unwrap_or(aw), h.unwrap_or(ah)),
        },
    }
}

/// Whether images keep hard edges when they are enlarged.
fn is_crisp(s: &ComputedStyle) -> bool {
    s.raw("image-rendering").is_some_and(|v| v.iter().any(|t| t.is_ident("pixelated") || t.is_ident("crisp-edges") || t.is_ident("-webkit-crisp-edges")))
}

/// Position of replaced content inside its box (`object-fit` and
/// `object-position`).
fn object_rect(s: &ComputedStyle, r: &Rect, natural: (Option<f32>, Option<f32>, Option<f32>)) -> Rect {
    if natural.0.is_some_and(|w| w <= 0.0) || natural.1.is_some_and(|h| h <= 0.0) {
        return *r;
    }
    let sized = |size: Option<&BgSize>| background_size(size, natural, r);
    let (w, h) = match s.object_fit {
        ObjectFit::Fill => (r.w(), r.h()),
        ObjectFit::Contain => sized(Some(&BgSize::Contain)),
        ObjectFit::Cover => sized(Some(&BgSize::Cover)),
        ObjectFit::None => sized(None),
        ObjectFit::ScaleDown => {
            let (a, b) = (sized(None), sized(Some(&BgSize::Contain)));
            if a.0 < b.0 || a.1 < b.1 { a } else { b }
        }
    };
    let (x, y) = rustium_css::properties::object_position(s);
    Rect::new(r.x0 + x.resolve(r.w() - w), r.y0 + y.resolve(r.h() - h), w, h)
}

/// Where all of an image is, of which only a part may be wanted.
fn view_rect(s: &ComputedStyle, r: &Rect, natural: (Option<f32>, Option<f32>, Option<f32>)) -> Rect {
    let size = match natural {
        (Some(w), Some(h), _) => Some((w, h)),
        _ => None,
    };
    let Some((size, [x, y, w, h])) = size.and_then(|z| Some((z, s.view_box(z)?))) else { return object_rect(s, r, natural) };
    let part = object_rect(s, r, (Some(w), Some(h), Some(w / h)));
    let (kx, ky) = (part.w() / w, part.h() / h);
    Rect::new(part.x0 - x * kx, part.y0 - y * ky, size.0 * kx, size.1 * ky)
}

/// The area that an image of a background covers within a border box, or
/// nothing if it is too small to be seen.
pub fn background_place(s: &ComputedStyle, i: usize, r: &Rect, (w, h): (f32, f32)) -> Option<Rect> {
    let b = &s.background;
    let size = (!b.size.is_empty()).then(|| &b.size[i % b.size.len()]);
    let (tw, th) = background_size(size, (Some(w), Some(h), Some(w / h)), r);
    if !(tw > 0.0 && th > 0.0) {
        return None;
    }
    let once = !b.repeat.is_empty() && b.repeat[i % b.repeat.len()] == (Repeat::No, Repeat::No);
    if !once {
        return Some(*r);
    }
    let (x, y) = if b.position.is_empty() { (0.0, 0.0) } else { let p = &b.position[i % b.position.len()]; (p.0.resolve(r.w() - tw), p.1.resolve(r.h() - th)) };
    Some(Rect::new(r.x0 + x, r.y0 + y, tw, th))
}

/// Where an image of some size is within the content box of its element.
pub fn object_place(s: &ComputedStyle, r: &Rect, (w, h): (f32, f32)) -> Rect {
    if w <= 0.0 || h <= 0.0 {
        return *r;
    }
    object_rect(s, r, (Some(w), Some(h), Some(w / h)))
}

fn gradient_paint(g: &Gradient, r: &Rect, current: Color, m: &Matrix) -> Option<GradientPaint> {
    let (cx, cy) = ((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0);
    let (shape, to_device, length) = match &g.line {
        Line::Linear { corner, angle } => {
            // Angles run clockwise from straight up. Corner gradients are
            // aimed so that the 50% line crosses the other two corners.
            let a = match corner {
                Some((sx, sy)) => (sx * r.h()).atan2(-sy * r.w()),
                None => angle.to_radians(),
            };
            let (dx, dy) = (a.sin(), -a.cos());
            let length = (r.w() * dx).abs() + (r.h() * dy).abs();
            if length <= 0.0 {
                return None;
            }
            let start = Matrix::translate(cx - dx * length / 2.0, cy - dy * length / 2.0);
            (GradientShape::Linear, start.then(Matrix([dx * length, dy * length, -dy * length, dx * length, 0.0, 0.0])), length)
        }
        Line::Radial { circle, extent, center } => {
            let (gx, gy) = (r.x0 + center.0.resolve(r.w()), r.y0 + center.1.resolve(r.h()));
            let far = |a: f32, b: f32| a.abs().max(b.abs());
            let near = |a: f32, b: f32| a.abs().min(b.abs());
            let (far_x, far_y) = (far(gx - r.x0, r.x1 - gx), far(gy - r.y0, r.y1 - gy));
            let (near_x, near_y) = (near(gx - r.x0, r.x1 - gx), near(gy - r.y0, r.y1 - gy));
            let round = |d: f32| (d, d);
            // Ellipses to a corner have the aspect ratio of those to the sides.
            let corner = std::f32::consts::SQRT_2;
            let (rx, ry) = match extent {
                Extent::Size(x, y) => (x.resolve(r.w()), y.resolve(r.h())),
                Extent::ClosestSide if *circle => round(near_x.min(near_y)),
                Extent::ClosestSide => (near_x, near_y),
                Extent::FarthestSide if *circle => round(far_x.max(far_y)),
                Extent::FarthestSide => (far_x, far_y),
                Extent::ClosestCorner if *circle => round(near_x.hypot(near_y)),
                Extent::ClosestCorner => (near_x * corner, near_y * corner),
                Extent::FarthestCorner if *circle => round(far_x.hypot(far_y)),
                Extent::FarthestCorner => (far_x * corner, far_y * corner),
            };
            let place = Matrix::translate(gx, gy).then(Matrix::scale(rx.max(0.001), ry.max(0.001)));
            (GradientShape::Radial, place, rx)
        }
        Line::Conic { from, center } => {
            let (gx, gy) = (r.x0 + center.0.resolve(r.w()), r.y0 + center.1.resolve(r.h()));
            (GradientShape::Conic, Matrix::translate(gx, gy).then(Matrix::rotate((from - 90.0).to_radians())), 1.0)
        }
    };
    let ramp = g.ramp(length, current);
    Some(GradientPaint::from_ramp(shape, m.then(to_device).invert()?, ramp, g.repeating))
}

/// The box a transformed or otherwise turned fragment is drawn in: its
/// context, a projection if it has a vanishing point, and whether it cannot
/// be seen.
fn turned(f: &Fragment, x: f32, y: f32, cx: &Context) -> (Context, Option<Projection>, bool) {
    let s = &f.style;
    let mut cx = cx.clone();
    let lens = cx.lens.take().filter(|_| is_layer(s));
    cx.plane = None;
    // Parts of a line are not transformed.
    let moved = s.is_transformed() && !matches!(f.kind, FragmentKind::Inline { .. });
    if lens.is_none() && !moved {
        return (cx, None, false);
    }
    let mut flat = false;
    let (base, mut space) = lens.map_or((cx.m, Space::IDENTITY), |l| (l.base, l.space));
    if moved {
        let own = box_space(f, border_box(f, x, y));
        flat = own.det().abs() < 1e-12;
        space = space.then(own);
    }
    cx.plane = Some(Rc::new(Lens { base, space, kept: true, owner: None }));
    let p = space.projection();
    let mut hidden = flat || p.det().abs() < 1e-9 || (s.hides_back() && space.shows_back());
    let affine = p.affine();
    cx.m = base;
    if let Some(a) = affine {
        cx.m = base.then(a);
        hidden |= p.0[8] <= 0.0;
    }
    (cx, if affine.is_some() { None } else { Some(p) }, hidden)
}

/// Widens a rectangle to everything drawn for a fragment.
fn ink(f: &Fragment, x: f32, y: f32, r: &mut Rect) {
    for c in &f.children {
        let (cx, cy) = (x + c.x, y + c.y);
        r.x0 = r.x0.min(cx);
        r.y0 = r.y0.min(cy);
        r.x1 = r.x1.max(cx + c.w);
        r.y1 = r.y1.max(cy + c.h);
        if !c.style.clips() {
            ink(c, cx, cy, r);
        }
    }
}

/// A glyph outline in font units, and the scale to pixels at `size`.
fn glyph_path(fonts: &FontContext, face: FaceId, id: u16, size: f32, device_scale: f32) -> (Path, f32) {
    struct Outline(PathBuilder);
    impl rustium_layout::OutlineBuilder for Outline {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.move_to(x, y);
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.line_to(x, y);
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            self.0.quad_to(x1, y1, x, y);
        }
        fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            self.0.cubic_to(x1, y1, x2, y2, x, y);
        }
        fn close(&mut self) {
            self.0.finish_polygon();
        }
    }
    let unit = fonts.units_per_em(face) / (size * device_scale).max(0.01);
    let mut o = Outline(PathBuilder::new(unit));
    let scale = fonts.outline(face, id, size, &mut o);
    (o.0.finish(), scale)
}
