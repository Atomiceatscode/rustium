//! Floats that lines follow the shape of (CSS Shapes 1).

use crate::*;

/// A shape in the coordinates of the block formatting context, as closed
/// polygons, and how far lines stay away from it.
#[derive(Clone, Debug)]
pub(crate) struct Outline {
    parts: Vec<Vec<(f32, f32)>>,
    margin: f32,
}

impl Outline {
    /// How far the shape goes to the right (or, with -1, to the left) between
    /// two heights. `None` if it is not there.
    pub fn reach(&self, sign: f32, from: f32, to: f32) -> Option<f32> {
        // What only touches the line is not next to it.
        const EDGE: f32 = 1.0 / 128.0;
        let edge = EDGE.min((to - from) / 2.0);
        let (a, b) = (from + edge, to - edge);
        let mut most: Option<f32> = None;
        let mut add = |x: f32| most = Some(most.map_or(x, |m| m.max(x)));
        // The part of a line from p to q that is between the heights.
        let mut edge = |p: (f32, f32), q: (f32, f32)| {
            let (p, q) = if p.1 <= q.1 { (p, q) } else { (q, p) };
            if q.1 < a || p.1 > b {
                return;
            }
            let at = |y: f32| if q.1 - p.1 > 1e-6 { p.0 + (q.0 - p.0) * ((y - p.1) / (q.1 - p.1)).clamp(0.0, 1.0) } else { p.0.max(q.0) };
            add(at(a.max(p.1)));
            add(at(b.min(q.1)));
            if q.1 - p.1 <= 1e-6 {
                add(p.0.max(q.0));
            }
        };
        let m = self.margin;
        let mut discs = Vec::new();
        for part in &self.parts {
            for (i, &p) in part.iter().enumerate() {
                let q = part[(i + 1) % part.len()];
                let (p, q) = ((p.0 * sign, p.1), (q.0 * sign, q.1));
                edge(p, q);
                let len = (q.0 - p.0).hypot(q.1 - p.1);
                if m > 0.0 {
                    if len > 1e-6 {
                        // The same line moved to either side.
                        let (nx, ny) = ((q.1 - p.1) / len * m, (p.0 - q.0) / len * m);
                        let (nx, ny) = if nx < 0.0 { (-nx, -ny) } else { (nx, ny) };
                        edge((p.0 + nx, p.1 + ny), (q.0 + nx, q.1 + ny));
                    }
                    // Round about the corners.
                    let d = (p.1.clamp(a, b) - p.1).abs();
                    if d <= m {
                        discs.push(p.0 + (m * m - d * d).sqrt());
                    }
                }
            }
        }
        discs.into_iter().for_each(add);
        most.map(|x| x * sign)
    }
}

impl Layouter<'_> {
    /// The shape of a float, whose border box is at `at`.
    pub(crate) fn float_outline(&mut self, id: BoxId, f: &Fragment, cw: f32, at: (f32, f32)) -> Option<Rc<Outline>> {
        let b = self.tree.get(id);
        let s = &b.style;
        if s.raw.is_empty() || s.raw("shape-outside").is_none_or(|v| matches!(&**v, [t] if t.is_ident("none"))) {
            return None;
        }
        let margin = s.raw("shape-margin").and_then(|v| rustium_css::values::Cursor::new(v, Default::default()).lp());
        let margin = margin.map_or(0.0, |l| l.resolve(cw).max(0.0));
        // Shapes are about the page, whichever way lines go here.
        let mut own = Fragment { children: Kids::new(), pending: Vec::new(), foreign: Kids::new(), x: 0.0, y: 0.0, ..f.clone() };
        let t = b.frame;
        if !t.is_none() {
            own.style = Rc::new(s.turned(t));
            own.turn(t);
        }
        // Lines never start inside of the margin box but outside of the shape
        // on the side of the float itself.
        let mut parts = (self.shapes)(&own)?;
        let (back, room) = (t.inverse(), (own.w, own.h));
        for p in parts.iter_mut().flatten() {
            if !t.is_none() {
                *p = back.place(*p, (0.0, 0.0), room);
            }
            *p = (p.0 + at.0, p.1 + at.1);
        }
        Some(Rc::new(Outline { parts, margin }))
    }
}
