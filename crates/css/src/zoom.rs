//! `zoom` (CSS Viewport). Styles say what pages ask for; layout gets copies
//! of them in which all lengths are as large as they are shown.

use crate::cascade::StyleTree;
use crate::raw::Raw;
use crate::gradient::{Gradient, Line, Stop};
use crate::math::{Node, Unit};
use crate::style::*;
use crate::tokenizer::Token;
use crate::values::{Basis, CalcSize, Lp, LpExpr, Size};
use rustium_dom::{Document, NodeId};
use std::rc::Rc;

impl Node {
    /// The same with lengths that are `k` times as long.
    fn zoomed(&self, k: f32) -> Node {
        let all = |l: &[Node]| l.iter().map(|n| n.zoomed(k)).collect::<Vec<_>>();
        match self {
            Node::Value(v, Unit::Dimension(u)) if &**u == "px" => Node::Value(v * k as f64, Unit::Dimension(u.clone())),
            Node::Sum(l) => Node::Sum(all(l)),
            Node::Product(l) => Node::Product(all(l)),
            Node::Call(name, l) => Node::Call(name, all(l)),
            Node::Negate(n) => Node::Negate(n.zoomed(k).into()),
            Node::Invert(n) => Node::Invert(n.zoomed(k).into()),
            n => n.clone(),
        }
    }
}

fn lp(l: &Lp, k: f32) -> Lp {
    match l {
        Lp::Linear { px, pct } => Lp::Linear { px: px * k, pct: *pct },
        Lp::Expr(e) => Lp::Expr(Rc::new(match &**e {
            LpExpr::Min(l) => LpExpr::Min(l.iter().map(|l| lp(l, k)).collect()),
            LpExpr::Max(l) => LpExpr::Max(l.iter().map(|l| lp(l, k)).collect()),
            LpExpr::Add(a, b) => LpExpr::Add(lp(a, k), lp(b, k)),
            LpExpr::Scale(a, f) => LpExpr::Scale(lp(a, k), *f),
            LpExpr::Math(n) => LpExpr::Math(n.zoomed(k)),
        })),
    }
}

fn size(z: &Size, k: f32) -> Size {
    match z {
        Size::Lp(l) => Size::Lp(lp(l, k)),
        Size::Calc(c) => {
            let basis = match &c.basis {
                Basis::Of(z) => Basis::Of(size(z, k)),
                b => b.clone(),
            };
            Size::Calc(Rc::new(CalcSize { basis, made: c.made.zoomed(k) }))
        }
        z => z.clone(),
    }
}

fn track(t: &Track, k: f32) -> Track {
    match t {
        Track::Size(z) => Track::Size(size(z, k)),
        Track::MinMax(a, b) => Track::MinMax(size(a, k), Box::new(track(b, k))),
        Track::Fit(l) => Track::Fit(lp(l, k)),
        t => t.clone(),
    }
}

fn items(l: &[TrackItem], k: f32) -> Rc<[TrackItem]> {
    l.iter()
        .map(|t| match t {
            TrackItem::Track(t) => TrackItem::Track(track(t, k)),
            TrackItem::Repeat(n, l) => TrackItem::Repeat(n.clone(), items(l, k)),
            t => t.clone(),
        })
        .collect()
}

fn pair(p: &(Lp, Lp), k: f32) -> (Lp, Lp) {
    (lp(&p.0, k), lp(&p.1, k))
}

fn shadows(l: &[Shadow], k: f32) -> Rc<[Shadow]> {
    l.iter().map(|s| Shadow { x: s.x * k, y: s.y * k, blur: s.blur * k, spread: s.spread * k, ..s.clone() }).collect()
}

fn stop(s: &Stop, k: f32) -> Stop {
    let at = |(px, pct): (f32, f32)| (px * k, pct);
    match s {
        Stop::Color(c, p) => Stop::Color(c.clone(), p.map(at)),
        Stop::Hint(p) => Stop::Hint(at(*p)),
    }
}

fn image(i: &Image, k: f32) -> Image {
    let Image::Gradient(g) = i else { return i.clone() };
    let line = match &g.line {
        Line::Radial { circle, extent, center } => {
            let extent = match extent {
                Extent::Size(a, b) => Extent::Size(lp(a, k), lp(b, k)),
                e => e.clone(),
            };
            Line::Radial { circle: *circle, extent, center: pair(center, k) }
        }
        Line::Conic { from, center } => Line::Conic { from: *from, center: pair(center, k) },
        l => l.clone(),
    };
    let turns = matches!(line, Line::Conic { .. });
    let stops = g.stops.iter().map(|s| if turns { s.clone() } else { stop(s, k) }).collect();
    Image::Gradient(Rc::new(Gradient { line, stops, ..(**g).clone() }))
}

fn layers(l: &FillLayers, k: f32) -> FillLayers {
    FillLayers {
        image: l.image.iter().map(|i| image(i, k)).collect(),
        position: l.position.iter().map(|p| pair(p, k)).collect(),
        size: l
            .size
            .iter()
            .map(|z| match z {
                BgSize::Explicit(a, b) => BgSize::Explicit(size(a, k), size(b, k)),
                z => z.clone(),
            })
            .collect(),
        ..l.clone()
    }
}

fn transforms(l: &[Transform], k: f32) -> Rc<[Transform]> {
    l.iter()
        .map(|t| match t {
            Transform::Translate(x, y) => Transform::Translate(lp(x, k), lp(y, k)),
            Transform::TranslateOn(a, v) => Transform::TranslateOn(*a, lp(v, k)),
            Transform::Matrix([a, b, c, d, e, f]) => Transform::Matrix([*a, *b, *c, *d, e * k, f * k]),
            Transform::Translate3(x, y, z) => Transform::Translate3(lp(x, k), lp(y, k), z * k),
            Transform::Matrix3(m) => {
                let mut m = *m;
                // Where it moves to, and the parts that make a perspective.
                [12, 13, 14].into_iter().for_each(|i| m[i] *= k);
                [3, 7, 11].into_iter().for_each(|i| m[i] /= k);
                Transform::Matrix3(m)
            }
            Transform::Perspective(d) => Transform::Perspective(d.map(|d| d * k)),
            Transform::Mix(a, b, p) => Transform::Mix(transforms(a, k), transforms(b, k), *p),
            Transform::Sum(a, b) => Transform::Sum(transforms(a, k), transforms(b, k)),
            t => t.clone(),
        })
        .collect()
}

fn raw(l: &Raw, k: f32) -> Raw {
    let is_px = |t: &Token| matches!(t, Token::Dimension(_, u) if u.eq_ignore_ascii_case("px"));
    if !l.iter().any(|(_, v)| v.iter().any(is_px)) {
        return l.clone();
    }
    let longer = |t: &Token| match t {
        Token::Dimension(v, u) if is_px(t) => Token::Dimension(v * k, u.clone()),
        t => t.clone(),
    };
    Rc::new(l.iter().map(|(n, v)| (*n, if v.iter().any(is_px) { v.iter().map(longer).collect() } else { v.clone() })).collect())
}

/// Lines do not get thinner than a pixel.
fn width(w: f32, k: f32) -> f32 {
    let to = w * k;
    if to >= 1.0 { to.floor() } else if w > 0.0 { 1.0 } else { 0.0 }
}

impl TextStyle {
    fn zoomed(&self, k: f32) -> TextStyle {
        TextStyle {
            font_size: self.font_size * k,
            line_height: match self.line_height {
                LineHeight::Px(v) => LineHeight::Px(v * k),
                l => l,
            },
            text_indent: crate::style::TextIndent { by: lp(&self.text_indent.by, k), ..self.text_indent.clone() },
            tab_size: if self.tab_size.1 { (self.tab_size.0 * k, true) } else { self.tab_size },
            letter_spacing: lp(&self.letter_spacing, k),
            word_spacing: lp(&self.word_spacing, k),
            shadow: shadows(&self.shadow, k),
            border_spacing: (self.border_spacing.0 * k, self.border_spacing.1 * k),
            raw: raw(&self.raw, k),
            ..self.clone()
        }
    }
}

impl ComputedStyle {
    /// The `zoom` of the element itself.
    pub fn own_zoom(&self) -> f32 {
        if self.raw.is_empty() {
            return 1.0;
        }
        match self.raw("zoom").and_then(|v| v.first()) {
            Some(Token::Number(n)) if *n > 0.0 => *n,
            Some(Token::Percentage(n)) if *n > 0.0 => *n / 100.0,
            _ => 1.0,
        }
    }

    /// The style with everything `k` times as large.
    pub fn zoomed(&self, k: f32) -> ComputedStyle {
        let sizes = |l: &[Size; 4]| [0, 1, 2, 3].map(|i| size(&l[i], k));
        ComputedStyle {
            text: Rc::new(self.text.zoomed(k)),
            inset: sizes(&self.inset),
            tries: self.tries.as_ref().map(|t| t.iter().map(|(i, s)| (*i, Rc::new(s.zoomed(k)))).collect()),
            width: size(&self.width, k),
            height: size(&self.height, k),
            min_width: size(&self.min_width, k),
            min_height: size(&self.min_height, k),
            max_width: size(&self.max_width, k),
            max_height: size(&self.max_height, k),
            margin: sizes(&self.margin),
            padding: [0, 1, 2, 3].map(|i| lp(&self.padding[i], k)),
            border_width: self.border_width.map(|w| width(w, k)),
            border_radius: [0, 1, 2, 3].map(|i| pair(&self.border_radius[i], k)),
            outline_width: width(self.outline_width, k),
            outline_offset: self.outline_offset * k,
            box_shadow: shadows(&self.box_shadow, k),
            transform: transforms(&self.transform, k),
            transform_origin: pair(&self.transform_origin, k),
            transform_depth: self.transform_depth * k,
            translate: self.translate.as_ref().map(|(x, y, z)| (lp(x, k), lp(y, k), z * k)),
            background: layers(&self.background, k),
            mask: layers(&self.mask, k),
            vertical_align: match &self.vertical_align {
                VerticalAlign::Length(l) => VerticalAlign::Length(lp(l, k)),
                v => v.clone(),
            },
            flex_basis: size(&self.flex_basis, k),
            row_gap: lp(&self.row_gap, k),
            column_gap: lp(&self.column_gap, k),
            grid_columns: items(&self.grid_columns, k),
            grid_rows: items(&self.grid_rows, k),
            grid_auto_columns: self.grid_auto_columns.iter().map(|t| track(t, k)).collect(),
            grid_auto_rows: self.grid_auto_rows.iter().map(|t| track(t, k)).collect(),
            raw: raw(&self.raw, k),
            zoom: k,
            ..self.clone()
        }
    }
}

impl StyleTree {
    /// How much larger an element is shown than its styles say.
    pub fn zoom_of(&self, doc: &Document, n: NodeId) -> f32 {
        std::iter::successors(Some(n), |&n| doc.flat_parent(n)).filter_map(|n| self.get(n)).map(|s| s.own_zoom()).product()
    }

    /// The styles for layout, if there is any `zoom`.
    pub fn zoomed(&self, doc: &Document) -> Option<StyleTree> {
        let mut all = self.styles.iter().flatten().chain(self.pseudo.values());
        if !all.any(|s| s.own_zoom() != 1.0) {
            return None;
        }
        let mut out = self.snapshot();
        let mut made: rustium_dom::quick::HashMap<(usize, u32), Rc<ComputedStyle>> = Default::default();
        let mut one = |s: &Rc<ComputedStyle>, k: f32| made.entry((Rc::as_ptr(s) as usize, k.to_bits())).or_insert_with(|| Rc::new(s.zoomed(k))).clone();
        let mut zooms = rustium_dom::quick::HashMap::default();
        // Drawings are made larger as a whole.
        let is_svg = |n: NodeId| doc.element(n).is_some_and(|e| e.ns == rustium_dom::Namespace::Svg);
        for n in doc.flat_descendants(doc.page) {
            let above = doc.flat_parent(n);
            let around = above.filter(|&p| !is_svg(p)).and_then(|p| zooms.get(&p)).copied().unwrap_or(1.0);
            let Some(s) = self.get(n) else { continue };
            let k: f32 = around * s.own_zoom();
            zooms.insert(n, k);
            if k != 1.0 {
                out.styles[n.0 as usize] = Some(one(s, k));
            }
        }
        for (key, s) in out.pseudo.iter_mut() {
            let k = zooms.get(&key.0).copied().unwrap_or(1.0) * s.own_zoom();
            if k != 1.0 {
                *s = one(s, k);
            }
        }
        Some(out)
    }
}
