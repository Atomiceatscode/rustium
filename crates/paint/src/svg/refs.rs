//! What SVG elements refer to: clip paths, masks and patterns.

use super::{fit, href, length, transform, transform_of, view_box, Renderer, MAX_DEPTH};
use crate::bitmap::{Bitmap, ImagePaint};
use crate::blend::Operator;
use crate::canvas::{Bounds, Canvas, Clip, Mask, Matrix, Rect};
use crate::effects;
use rustium_css::effects::{Filter, RefBox};
use rustium_css::style::{ComputedStyle, Image};
use rustium_css::tokenizer::Token;
use rustium_dom::{Element, NodeId};
use std::rc::Rc;

/// What a renderer does with the shapes that it finds.
pub(super) enum Mode {
    Draw,
    /// Finds the box around them.
    Measure(Option<Rect>),
    /// Collects their outlines for clipping.
    Stencil(Vec<Mask>),
    /// Nothing is drawn; the elements at this device position are found, the
    /// topmost last.
    Probe(f32, f32, Vec<NodeId>),
    /// Finds the space around each `foreignObject`.
    Locate(Vec<(NodeId, Matrix)>),
    /// Finds the box of each element.
    Boxes(Vec<(NodeId, Rect)>),
}

/// An address with an identifier.
pub fn fragment(url: &str) -> Option<&str> {
    url.split_once('#').filter(|u| !u.1.is_empty()).map(|_| url)
}

/// The element that `clip-path` refers to.
pub fn clip_reference(s: &ComputedStyle) -> Option<&str> {
    match &**s.raw("clip-path")? {
        [Token::Url(u), ..] | [Token::Function(_), Token::String(u), ..] => fragment(u),
        _ => None,
    }
}

/// The element that a mask refers to.
pub fn mask_reference(s: &ComputedStyle) -> Option<&str> {
    s.mask.image.iter().find_map(|i| match i.shown() {
        Image::Url(u) => fragment(u),
        _ => None,
    })
}

pub(super) fn unite(a: Option<Rect>, b: Rect) -> Rect {
    match a {
        Some(a) => Rect { x0: a.x0.min(b.x0), y0: a.y0.min(b.y0), x1: a.x1.max(b.x1), y1: a.y1.max(b.y1) },
        None => b,
    }
}

impl Mode {
    pub(super) fn measure(&mut self, r: Rect) {
        if let Mode::Measure(all) = self {
            *all = Some(unite(all.take(), r));
        }
    }
}

/// Maps the unit square to a box.
pub(super) fn unit_box(r: &Rect) -> Matrix {
    Matrix::translate(r.x0, r.y0).then(Matrix::scale(r.w(), r.h()))
}

impl Renderer<'_> {
    /// The same renderer for another canvas.
    pub(super) fn onto<'b>(&'b mut self, canvas: &'b mut Canvas, clip: Clip, mode: Mode) -> Renderer<'b> {
        Renderer {
            res: self.res.as_deref_mut(),
            base: self.base,
            scene: self.scene,
            foreign: self.foreign,
            current: self.current,
            instance: self.instance,
            used: self.used,
            sized: self.sized,
            around: self.around.clone(),
            left: self.left.clone(),
            doc: self.doc,
            styles: self.styles,
            root: self.root,
            viewport: self.viewport,
            fonts: self.fonts.as_deref_mut(),
            clip,
            canvas,
            mode,
            nesting: self.nesting,
        }
    }

    /// The same for something that the element refers to, which has nothing to
    /// do with the copy that the element is in.
    pub(super) fn apart<'b>(&'b mut self, canvas: &'b mut Canvas, clip: Clip, mode: Mode) -> Renderer<'b> {
        let mut r = self.onto(canvas, clip, mode);
        (r.instance, r.used, r.sized, r.around) = (None, None, None, None);
        r
    }

    pub(super) fn named(&self, id: &str, name: &str) -> Option<(NodeId, &Element)> {
        let n = self.find(id).filter(|&n| self.styles.get(n).is_some())?;
        self.doc.element(n).filter(|e| e.name.eq_ignore_ascii_case(name)).map(|e| (n, e))
    }

    /// The area that shapes cover in the space of the element.
    pub(super) fn bounding_box(&mut self, n: NodeId, s: &ComputedStyle, depth: usize) -> Option<Rect> {
        let (mut canvas, clip) = (Canvas::new(1, 1), self.clip.clone());
        let mut r = self.onto(&mut canvas, clip, Mode::Measure(None));
        r.body(n, s, &Matrix::IDENTITY, depth, 1.0);
        match r.mode {
            Mode::Measure(b) => b,
            _ => None,
        }
    }

    pub(super) fn has_effects(&self, s: &ComputedStyle) -> bool {
        s.mask.has_image() || ["clip-path", "filter", "mix-blend-mode", "isolation", "will-change"].iter().any(|p| s.raw(p).is_some())
    }

    /// Draws an element that is clipped, masked, filtered or blended.
    pub(super) fn with_effects(&mut self, n: NodeId, s: &ComputedStyle, m: &Matrix, depth: usize) {
        let area = self.clip.bounds.intersect(&self.canvas.bounds());
        if area.is_empty() || depth > MAX_DEPTH {
            return;
        }
        let empty = Rect::new(0.0, 0.0, 0.0, 0.0);
        let container = self.doc.element(n).is_some_and(|e| matches!(e.name.as_str(), "g" | "a" | "svg" | "use" | "switch"));
        let Some(bounds) = self.bounding_box(n, s, depth).or(container.then_some(empty)) else { return };
        let clip = self.clipped(s, &bounds, m, &area, depth);
        let filters = s.filters();
        let masked = s.mask.has_image();
        let mode = s.blend_mode();
        let isolated = s.is_effect() && effects::svg_blends(n, self.doc, self.styles);
        if !masked && filters.is_empty() && mode.is_none() && !isolated {
            let saved = std::mem::replace(&mut self.clip, clip);
            self.body(n, s, m, depth, s.opacity);
            self.clip = saved;
            return;
        }
        let mut wide = area;
        if !filters.is_empty() {
            let pad = effects::reach(&filters, m.mean_scale(), &bounds);
            wide = Bounds { x0: area.x0 - pad, y0: area.y0 - pad, x1: area.x1 + pad, y1: area.y1 + pad };
        }
        let mut layer = Canvas::layer(&wide);
        self.onto(&mut layer, Clip::new(wide), Mode::Draw).body(n, s, m, depth, 1.0);
        self.sized = None;
        self.run_filters(&mut layer, &filters, &bounds, m, s);
        if let Some(mask) = masked.then(|| self.masks(s, &bounds, m, &wide, depth)).flatten() {
            layer.multiply_alpha(&mask);
        }
        let op = mode.and_then(|m| Operator::from_name(&m)).unwrap_or(Operator::SourceOver);
        effects::place(self.canvas, &layer, s.opacity, op, &clip);
    }

    /// The layers of a mask put together, or `None` if none of them is there.
    fn masks(&mut self, s: &ComputedStyle, bounds: &Rect, m: &Matrix, area: &Bounds, depth: usize) -> Option<Canvas> {
        use rustium_css::style::BoxArea;
        let count = s.mask.image.len();
        let by = match s.raw("stroke").is_some_and(|v| !v.iter().any(|t| t.is_ident("none"))) {
            true => -self.stroke_width(s) / 2.0,
            false => 0.0,
        };
        let (stroke, view) = (bounds.inset(by, by, by, by), Rect::new(0.0, 0.0, self.viewport.0, self.viewport.1));
        let place = |b: Option<BoxArea>| match b.unwrap_or(BoxArea::Border) {
            BoxArea::View => view,
            BoxArea::Fill | BoxArea::Content | BoxArea::Padding => *bounds,
            _ => stroke,
        };
        let mut out: Option<Canvas> = None;
        for i in (0..count).rev() {
            let element = match s.mask.image[i].shown() {
                Image::Url(u) => fragment(u).and_then(|id| self.mask(id, bounds, m, area, depth)),
                _ => None,
            };
            let mut layer = match (element, self.scene, &mut self.fonts, &mut self.res) {
                (Some(l), ..) => l,
                (None, Some(scene), Some(fonts), Some(res)) => {
                    if let Image::Url(u) = s.mask.image[i].shown() {
                        // References to nothing do not hide it.
                        if u.starts_with('#') || res.shown(u, crate::is_plain(s)).is_none() {
                            continue;
                        }
                    }
                    let mut layer = Canvas::layer(area);
                    let mut layers = s.mask.clone();
                    let clip = match crate::pick(&layers.clip, i) {
                        Some(BoxArea::None) => Clip::new(*area),
                        b => Clip::new(*area).intersect(&place(b), &[(0.0, 0.0); 4], m),
                    };
                    let origin = place(crate::pick(&layers.origin, i));
                    (layers.clip, layers.origin) = ([BoxArea::None].into(), [BoxArea::Border].into());
                    if !clip.is_empty() {
                        let boxes = crate::Boxes::all(origin);
                        crate::paint_mask_image(scene, &mut layer, fonts, res, s, &layers, i, &boxes, &crate::Context { m: *m, clip, lens: None, plane: None });
                    }
                    layer
                }
                _ => continue,
            };
            if s.layer_word("mask-mode", i).as_deref() == Some("luminance") {
                effects::luminance(&mut layer);
            }
            let Some(all) = &mut out else {
                out = Some(layer);
                continue;
            };
            let op = match s.layer_word("mask-composite", i).as_deref() {
                Some("subtract") => Operator::SourceOut,
                Some("intersect") => Operator::SourceIn,
                Some("exclude") => Operator::Xor,
                _ => Operator::SourceOver,
            };
            crate::composite(all, &layer, op, &Clip::new(*area));
        }
        out
    }

    /// The clip inside an element with a `clip-path`.
    pub(super) fn clipped(&mut self, s: &ComputedStyle, bounds: &Rect, m: &Matrix, area: &Bounds, depth: usize) -> Clip {
        if let Some(id) = clip_reference(s) {
            return match self.clip_mask(id, bounds, m, area, depth) {
                Some(mask) => self.clip.intersect_mask(mask),
                None => self.clip.clone(),
            };
        }
        let Some(c) = s.clip_path() else { return self.clip.clone() };
        let r = if c.area == RefBox::View { Rect::new(0.0, 0.0, self.viewport.0, self.viewport.1) } else { *bounds };
        let path = c.shape.as_ref().map_or_else(|| crate::Path::rect(&r), |shape| effects::shape_path(shape, &r));
        self.clip.intersect_path(&path, m)
    }

    pub(super) fn run_filters(&mut self, layer: &mut Canvas, filters: &[Filter], bounds: &Rect, m: &Matrix, s: &ComputedStyle) {
        for f in filters {
            match f {
                Filter::Url(u) => {
                    if let Some(id) = fragment(u) {
                        self.filter_element(id, layer, bounds, m, s.text.color);
                    }
                }
                f => effects::filter(layer, std::slice::from_ref(f), m.mean_scale(), s.text.color),
            }
        }
    }

    /// What a `clipPath` lets through, or `None` if there is none.
    pub(super) fn clip_mask(&mut self, id: &str, bounds: &Rect, m: &Matrix, area: &Bounds, depth: usize) -> Option<Mask> {
        let (n, e) = self.named(id, "clipPath")?;
        let mut m = *m;
        match self.styles.get(n).filter(|s| s.is_transformed()) {
            Some(s) => m = m.then(crate::transform_matrix(s, *bounds)),
            None => m = m.then(transform(e.seen("transform").unwrap_or(""))),
        }
        let around = m;
        if e.seen("clipPathUnits") == Some("objectBoundingBox") {
            m = m.then(unit_box(bounds));
        }
        let (w, h) = ((area.x1 - area.x0).max(0), (area.y1 - area.y0).max(0));
        let mut all = Mask { bounds: *area, data: vec![0; (w * h) as usize] };
        if depth > MAX_DEPTH {
            return Some(all);
        }
        let own = self.styles.get(n).and_then(|s| clip_reference(s)).map(str::to_string);
        let (mut canvas, clip) = (Canvas::new(1, 1), Clip::new(*area));
        for c in self.doc.children(n).to_vec() {
            if self.doc.element(c).is_none_or(|e| matches!(e.name.as_str(), "g" | "svg" | "switch" | "a")) {
                continue;
            }
            let mut r = self.apart(&mut canvas, clip.clone(), Mode::Stencil(Vec::new()));
            r.element(c, &m, depth + 1);
            if let Mode::Stencil(found) = r.mode {
                found.iter().for_each(|f| all.unite(f));
            }
        }
        if let Some(outer) = own.and_then(|id| self.clip_mask(&id, bounds, &around, area, depth + 8)) {
            all.multiply(&outer);
        }
        Some(all)
    }

    /// A length of a reference element that is relative to a box or to the
    /// viewport.
    fn extent(&self, e: &Element, names: [&str; 4], usual: [f32; 4], in_box: bool, bounds: &Rect) -> Rect {
        let (vw, vh) = self.viewport;
        let get = |i: usize| {
            let basis = if i % 2 == 0 { vw } else { vh };
            let v = e.seen(names[i]).map(str::trim);
            let part = v.and_then(|v| v.strip_suffix('%')).and_then(|p| p.trim().parse::<f32>().ok());
            match (part, v.and_then(length)) {
                (Some(p), _) if in_box => p / 100.0,
                (Some(p), _) => p / 100.0 * basis,
                (_, Some(v)) => v,
                _ if in_box => usual[i],
                _ => usual[i] * basis,
            }
        };
        let r = Rect::new(get(0), get(1), get(2).max(0.0), get(3).max(0.0));
        if in_box { r.map(&unit_box(bounds)) } else { r }
    }

    /// The area of a `mask` or `filter` element.
    pub(super) fn region(&self, e: &Element, units: &str, bounds: &Rect) -> Rect {
        let in_box = e.seen(units) != Some("userSpaceOnUse");
        self.extent(e, ["x", "y", "width", "height"], [-0.1, -0.1, 1.2, 1.2], in_box, bounds)
    }

    /// The alpha that a `mask` element leaves, or `None` if there is none.
    pub(super) fn mask(&mut self, id: &str, bounds: &Rect, m: &Matrix, area: &Bounds, depth: usize) -> Option<Canvas> {
        let (n, e) = self.named(id, "mask")?;
        let r = self.region(e, "maskUnits", bounds);
        let in_box = e.seen("maskContentUnits") == Some("objectBoundingBox");
        let alpha = self.styles.get(n).and_then(|s| s.raw("mask-type")).is_some();
        let own = self.styles.get(n).and_then(|s| mask_reference(s)).map(str::to_string);
        let mut layer = Canvas::layer(area);
        if depth > MAX_DEPTH {
            return Some(layer);
        }
        let clip = Clip::new(*area).intersect(&r, &[(0.0, 0.0); 4], m);
        let inner = if in_box { m.then(unit_box(bounds)) } else { *m };
        if !clip.is_empty() {
            self.apart(&mut layer, clip, Mode::Draw).children(n, &inner, depth + 1);
        }
        if !alpha {
            effects::luminance(&mut layer);
        }
        if let Some(outer) = own.and_then(|id| self.mask(&id, bounds, m, area, depth + 8)) {
            layer.multiply_alpha(&outer);
        }
        Some(layer)
    }

    /// A tile of a `pattern` as a paint.
    pub(super) fn pattern(&mut self, id: &str, bounds: &Rect, opacity: f32, m: &Matrix) -> Option<ImagePaint> {
        let (n, e) = self.named(id, "pattern")?;
        let mut chain = vec![(n, e)];
        while chain.len() < 8 {
            let last = chain[chain.len() - 1].1;
            let Some(next) = href(last).and_then(|a| self.named(a, "pattern")) else { break };
            chain.push(next);
        }
        let attr = |name: &str| chain.iter().find_map(|(_, e)| e.seen(name));
        let has_elements = |n: NodeId| self.doc.children(n).iter().any(|&c| self.doc.element(c).is_some());
        let content = chain.iter().map(|c| c.0).find(|&n| has_elements(n))?;
        // Attributes come from the first element of the chain that has them.
        let mut merged = e.clone();
        for name in ["x", "y", "width", "height"] {
            if let (None, Some((_, from))) = (e.seen(name), chain.iter().find(|c| c.1.seen(name).is_some())) {
                merged.attrs.extend(from.attrs.iter().filter(|a| a.name == *name).cloned());
            }
        }
        let in_box = attr("patternUnits") != Some("userSpaceOnUse");
        let tile = self.extent(&merged, ["x", "y", "width", "height"], [0.0; 4], in_box, bounds);
        if tile.is_empty() {
            return None;
        }
        let view = view_box(attr("viewBox"));
        let aspect = attr("preserveAspectRatio").unwrap_or("").to_string();
        let scaled = attr("patternContentUnits") == Some("objectBoundingBox");
        let to_user = match self.styles.get(n).filter(|s| s.is_transformed()) {
            Some(s) => crate::transform_matrix(s, *bounds),
            None => chain.iter().find_map(|c| transform_of(c.1.seen("patternTransform")?)).unwrap_or(Matrix::IDENTITY),
        };
        let place = m.then(to_user);
        let [a, b, c, d, ..] = place.0;
        let size = |v: f32, k: f32| (v * k).round().clamp(1.0, 2048.0);
        let (pw, ph) = (size(tile.w(), a.hypot(b)), size(tile.h(), c.hypot(d)));
        let mut canvas = Canvas::new(pw as i32, ph as i32);
        let clip = Clip::new(canvas.bounds());
        let mut inner = Matrix::scale(pw / tile.w(), ph / tile.h());
        if let Some(v) = view {
            inner = inner.then(fit(&v, &aspect, tile.w(), tile.h()));
        } else {
            inner = inner.then(Matrix::translate(-tile.x0, -tile.y0));
            if scaled {
                inner = inner.then(unit_box(bounds));
            }
        }
        // A pattern that is filled with itself would never end.
        self.nesting += 1;
        if self.nesting < 6 {
            self.apart(&mut canvas, clip, Mode::Draw).children(content, &inner, 0);
        }
        self.nesting -= 1;
        for p in &mut canvas.pixels {
            *p = p.map(|v| (v as f32 * opacity + 0.5) as u8);
        }
        let bitmap = Bitmap { width: pw as u32, height: ph as u32, size: (pw, ph), pixels: std::mem::take(&mut canvas.pixels), vector: None, turned: 0, exact: None, wide: None };
        let inverse = place.then(unit_box(&tile)).invert()?;
        Some(ImagePaint { bitmap: Rc::new(bitmap), inverse, repeat: (true, true), smooth: !place.is_axis_aligned() })
    }
}

/// Clips, masks and filters of boxes outside of SVG that refer to elements.
pub struct Outside<'a>(Renderer<'a>);

impl<'a> Outside<'a> {
    pub fn new(
        doc: &'a rustium_dom::Document,
        styles: &'a rustium_css::StyleTree,
        size: (f32, f32),
        fonts: &'a mut rustium_layout::FontContext,
        res: &'a mut crate::Resources,
        canvas: &'a mut Canvas,
        clip: &Clip,
    ) -> Self {
        Outside(Renderer::new(doc, styles, doc.page, clip.clone(), canvas, size, Some(fonts), Some(res)))
    }
    /// Runs a filter element of another document than the one that is drawn.
    pub fn filter_apart(doc: &rustium_dom::Document, styles: &rustium_css::StyleTree, id: &str, layer: &mut Canvas, size: (f32, f32)) {
        let (mut canvas, clip) = (Canvas::new(1, 1), Clip::new(layer.bounds()));
        let mut r = Renderer::new(doc, styles, doc.page, clip, &mut canvas, size, None, None);
        r.filter_element(id, layer, &Rect::new(0.0, 0.0, size.0, size.1), &Matrix::IDENTITY, rustium_css::Color::BLACK);
    }
    /// `zoom` is how much larger than usual the box is.
    pub fn clip(&mut self, id: &str, r: &Rect, m: &Matrix, area: &Bounds, zoom: f32) -> Option<Mask> {
        let k = if zoom > 0.0 { zoom } else { 1.0 };
        self.0.clip_mask(id, &Rect::new(0.0, 0.0, r.w() / k, r.h() / k), &m.then(Matrix::translate(r.x0, r.y0)).then(Matrix::scale(k, k)), area, 0)
    }
    pub fn mask(&mut self, id: &str, r: &Rect, m: &Matrix, area: &Bounds) -> Option<Canvas> {
        self.0.mask(id, &Rect::new(0.0, 0.0, r.w(), r.h()), &m.then(Matrix::translate(r.x0, r.y0)), area, 0)
    }
    pub fn filter(&mut self, layer: &mut Canvas, filters: &[Filter], r: &Rect, m: &Matrix, s: &ComputedStyle) {
        self.0.run_filters(layer, filters, &Rect::new(0.0, 0.0, r.w(), r.h()), &m.then(Matrix::translate(r.x0, r.y0)), s);
    }
}
