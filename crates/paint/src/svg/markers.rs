//! Markers on the vertices of lines (SVG 2 §13.7).

use super::refs::fragment;
use super::servers::Around;
use super::{fit, length, view_box, Point, Renderer};
use crate::canvas::{Matrix, Rect};
use rustium_css::style::ComputedStyle;
use rustium_css::tokenizer::Token;
use std::rc::Rc;

/// A place for a marker, with the directions of the line there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Vertex {
    at: Point,
    before: Option<Point>,
    after: Option<Point>,
}

/// Collects the vertices of a path.
#[derive(Default)]
pub(super) struct Tracer(pub Vec<Vertex>);

fn some(d: Point) -> Option<Point> {
    let l = d.0.hypot(d.1);
    (l > 0.0).then(|| (d.0 / l, d.1 / l))
}

impl Tracer {
    pub fn start(&mut self, at: Point) {
        self.0.push(Vertex { at, before: None, after: None });
    }
    /// A segment that leaves in one direction and arrives in another.
    pub fn add(&mut self, to: Point, first: Point, last: Point) {
        if let Some(v) = self.0.last_mut() {
            v.after = some(first);
        }
        self.0.push(Vertex { at: to, before: some(last), after: None });
    }
    /// A segment by its control points.
    pub fn curve(&mut self, p: &[Point]) {
        let to = |a: &Point, b: &Point| (b.0 - a.0, b.1 - a.1);
        let (a, z) = (p[0], p[p.len() - 1]);
        let first = p.iter().map(|q| to(&a, q)).find(|d| *d != (0.0, 0.0)).unwrap_or_default();
        let last = p.iter().rev().map(|q| to(q, &z)).find(|d| *d != (0.0, 0.0)).unwrap_or_default();
        self.add(z, first, last);
    }
    /// The line back to the start of a subpath.
    pub fn close(&mut self, from: Point, start: Point) {
        let Some(first) = self.0.iter().rposition(|v| v.at == start && v.before.is_none()) else { return };
        self.curve(&[from, start]);
        let last = self.0.len() - 1;
        self.0[last].before = self.0[last].before.or(self.0[last - 1].before);
        self.0[last].after = self.0[first].after;
        self.0[first].before = self.0[last].before;
    }
}

impl Vertex {
    /// The direction in the middle between arriving and leaving.
    fn angle(&self) -> f32 {
        let (a, b) = match (self.before, self.after) {
            (Some(a), Some(b)) => (a, b),
            (a, b) => {
                let d = a.or(b).unwrap_or((1.0, 0.0));
                (d, d)
            }
        };
        let (x, y) = (a.0 + b.0, a.1 + b.1);
        if x.hypot(y) < 1e-4 { (a.1 + std::f32::consts::FRAC_PI_2).atan2(a.0) } else { y.atan2(x) }
    }
}

const NAMES: [&str; 3] = ["marker-start", "marker-mid", "marker-end"];

fn reference<'a>(s: &'a ComputedStyle, name: &str) -> Option<&'a str> {
    match &**s.raw(name)? {
        [Token::Url(u), ..] | [Token::Function(_), Token::String(u), ..] => fragment(u),
        _ => None,
    }
}

/// Whether a shape has markers.
pub(super) fn any(s: &ComputedStyle) -> bool {
    NAMES.iter().any(|n| s.raw(n).is_some())
}

/// An `orient` attribute in radians.
fn turn(v: &str) -> f32 {
    let v = v.trim();
    let part = |unit: &str, k: f32| v.strip_suffix(unit).and_then(|v| v.trim().parse::<f32>().ok()).map(|v| v * k);
    let deg = std::f32::consts::PI / 180.0;
    let grad = part("grad", std::f32::consts::PI / 200.0);
    grad.or(part("turn", std::f32::consts::TAU)).or(part("rad", 1.0)).or(part("deg", deg)).or(part("", deg)).unwrap_or(0.0)
}

impl Renderer<'_> {
    pub(super) fn markers(&mut self, marks: &[Vertex], s: &ComputedStyle, bounds: &Rect, m: &Matrix) {
        let around = self.surroundings(s, *bounds, m);
        let last = marks.len() - 1;
        for (name, range) in [(NAMES[0], 0..1), (NAMES[1], 1..last.max(1)), (NAMES[2], last..last + 1)] {
            let Some(id) = reference(s, name) else { continue };
            for v in &marks[range] {
                self.marker(id, v, name == NAMES[0], s.text.stroke_width, &around, m);
            }
        }
    }

    fn marker(&mut self, id: &str, v: &Vertex, first: bool, stroke: f32, around: &Rc<Around>, m: &Matrix) {
        let Some((n, e)) = self.named(id, "marker") else { return };
        let get = |name: &str, usual: f32| self.coordinate(e, name).unwrap_or(usual);
        let (w, h) = (get("markerWidth", 3.0), get("markerHeight", 3.0));
        if w <= 0.0 || h <= 0.0 || self.nesting > 4 {
            return;
        }
        let angle = match e.seen("orient").map(str::trim) {
            Some("auto") => v.angle(),
            Some("auto-start-reverse") => v.angle() + if first { std::f32::consts::PI } else { 0.0 },
            Some(a) => turn(a),
            None => 0.0,
        };
        let k = if e.seen("markerUnits") == Some("userSpaceOnUse") { 1.0 } else { stroke };
        let view = view_box(e.seen("viewBox"));
        let fitted = match &view {
            Some(v) => fit(v, e.seen("preserveAspectRatio").unwrap_or(""), w, h),
            None => Matrix::IDENTITY,
        };
        let inside = view.as_ref().map_or([0.0, 0.0, w, h], |v| [v[0], v[1], v[2], v[3]]);
        let side = |name: &str, from: f32, size: f32| match e.seen(name).map(str::trim) {
            Some("left" | "top") => from,
            Some("center") => from + size / 2.0,
            Some("right" | "bottom") => from + size,
            Some(v) => match v.strip_suffix('%') {
                Some(p) => p.parse::<f32>().unwrap_or(0.0) / 100.0 * size,
                None => length(v).unwrap_or(0.0),
            },
            None => 0.0,
        };
        let at = fitted.apply(side("refX", inside[0], inside[2]), side("refY", inside[1], inside[3]));
        let port = m
            .then(Matrix::translate(v.at.0, v.at.1))
            .then(Matrix::rotate(angle))
            .then(Matrix::scale(k, k))
            .then(Matrix::translate(-at.0, -at.1));
        let mut clip = self.clip.clone();
        if self.styles.get(n).is_none_or(|s| s.clips()) {
            clip = clip.intersect(&Rect::new(0.0, 0.0, w, h), &[(0.0, 0.0); 4], &port);
        }
        if clip.is_empty() {
            return;
        }
        let (saved, nesting) = (std::mem::replace(&mut self.clip, clip), self.nesting);
        let state = (self.instance, self.used, self.around.clone(), self.viewport);
        (self.instance, self.used, self.around) = (None, None, Some(around.clone()));
        self.viewport = (inside[2], inside[3]);
        self.nesting += 1;
        self.children(n, &port.then(fitted), 8 * nesting);
        self.nesting = nesting;
        (self.instance, self.used, self.around, self.viewport) = state;
        self.clip = saved;
    }
}

#[cfg(test)]
mod tests {
    use super::super::Outline;

    #[test]
    fn directions() {
        let marks = |d: &str| {
            let mut o = Outline::new(0.1);
            o.path_data(d);
            o.marks.iter().map(|v| (v.at, v.angle().to_degrees().round())).collect::<Vec<_>>()
        };
        let corner = marks("M0 0 L10 0 L10 10");
        assert_eq!(corner, [((0.0, 0.0), 0.0), ((10.0, 0.0), 45.0), ((10.0, 10.0), 90.0)]);
        let closed = marks("M0 0 H10 V10 H0 Z");
        assert_eq!(closed.len(), 5);
        assert_eq!((closed[0].1, closed[4]), (-45.0, ((0.0, 0.0), -45.0)));
        assert_eq!(marks("M0 0 A10 10 0 0 1 10 10")[1].1, 90.0);
    }
}
