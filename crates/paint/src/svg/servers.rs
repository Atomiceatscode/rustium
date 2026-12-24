//! What shapes are painted with: colours, gradients and patterns
//! (SVG 2 §13 and §14).

use super::refs::fragment;
use super::{href, length, transform_of, Renderer};
use crate::bitmap::{GradientPaint, GradientShape};
use crate::canvas::{premultiply, Matrix, Path, Rect};
use rustium_css::style::{ColorStop, SvgPaint};
use rustium_css::tokenizer::Token;
use rustium_css::values::{Cursor, Units};
use rustium_css::Color;
use rustium_dom::NodeId;
use std::rc::Rc;

/// What `context-fill` and `context-stroke` refer to.
pub(super) struct Around {
    pub fill: SvgPaint,
    pub stroke: SvgPaint,
    pub current: Color,
    pub bounds: Rect,
    pub m: Matrix,
    pub outer: Option<Rc<Around>>,
}

enum Server {
    Color(Color),
    Gradient(GradientPaint),
}

impl Renderer<'_> {
    /// Fills a path. `m` and `bounds` belong to the element with the paint.
    pub(super) fn paint(
        &mut self,
        (path, at): (&Path, &Matrix),
        p: &SvgPaint,
        opacity: f32,
        bounds: &Rect,
        current: Color,
        m: &Matrix,
    ) {
        let around;
        match p {
            SvgPaint::None => {}
            SvgPaint::Color(c) => {
                let c = c.unwrap_or(current).with_alpha(opacity);
                if c.a > 0 {
                    self.canvas.fill_path(path, at, &premultiply(c), &self.clip);
                }
            }
            SvgPaint::Context(stroke) => {
                around = self.around.clone();
                let Some(a) = &around else { return };
                let p = if *stroke { &a.stroke } else { &a.fill };
                self.around = a.outer.clone();
                self.paint((path, at), p, opacity, &a.bounds, a.current, &a.m);
                self.around = around;
            }
            SvgPaint::Url(url, instead) => {
                let id = fragment(url).unwrap_or("");
                match self.gradient(id, bounds, opacity, m) {
                    Some(Server::Color(c)) => return self.canvas.fill_path(path, at, &premultiply(c), &self.clip),
                    Some(Server::Gradient(g)) => return self.canvas.fill_path(path, at, &g, &self.clip),
                    None => {}
                }
                if let Some(p) = self.pattern(id, bounds, opacity, m) {
                    return self.canvas.fill_path(path, at, &p, &self.clip);
                }
                if let Some(p) = instead {
                    self.paint((path, at), p, opacity, bounds, current, m);
                }
            }
        }
    }

    fn gradient(&self, id: &str, bounds: &Rect, opacity: f32, m: &Matrix) -> Option<Server> {
        let n = self.find(id).filter(|&n| self.styles.get(n).is_some())?;
        let e = self.doc.element(n).filter(|e| e.name.ends_with("Gradient"))?;
        // Attributes and stops may come from a referenced gradient.
        let mut chain = vec![(n, e)];
        while chain.len() < 8 {
            let Some(next) = href(chain[chain.len() - 1].1).and_then(|a| self.find(a)) else { break };
            match self.doc.element(next).filter(|e| e.name.ends_with("Gradient")) {
                Some(e) => chain.push((next, e)),
                None => break,
            }
        }
        let attr = |name: &str| chain.iter().find_map(|(_, e)| e.seen(name));
        let user_space = attr("gradientUnits") == Some("userSpaceOnUse");
        let (vw, vh) = if user_space { self.viewport } else { (1.0, 1.0) };
        let num = |name: &str, basis: f32| {
            let v = attr(name)?.trim();
            match v.strip_suffix('%') {
                Some(p) => p.parse::<f32>().ok().map(|p| p / 100.0 * basis),
                None => length(v),
            }
        };
        let is_stop = |s: &NodeId| self.doc.element(*s).is_some_and(|e| e.name == "stop");
        let mut stops: Vec<ColorStop> = Vec::new();
        for (n, _) in &chain {
            stops.extend(self.doc.children(*n).iter().filter(|s| is_stop(s)).map(|&s| self.stop(s, opacity)));
            if !stops.is_empty() {
                break;
            }
        }
        // They cannot go back.
        let mut from = 0.0f32;
        for s in &mut stops {
            from = from.max(s.at.map_or(0.0, |a| a.1));
            s.at = Some((0.0, from));
        }
        let last = *stops.last()?;
        if stops.len() == 1 {
            return Some(Server::Color(last.color));
        }
        let mut m = *m;
        if !user_space {
            if bounds.is_empty() {
                return Some(Server::Color(last.color.with_alpha(0.0)));
            }
            m = m.then(Matrix::translate(bounds.x0, bounds.y0)).then(Matrix::scale(bounds.w(), bounds.h()));
        }
        let style = self.styles.get(n);
        match style.filter(|s| s.is_transformed()) {
            Some(s) => m = m.then(crate::transform_matrix(s, *bounds)),
            None => {
                let own = chain.iter().find_map(|(_, e)| transform_of(e.seen("gradientTransform")?));
                m = m.then(own.unwrap_or(Matrix::IDENTITY));
            }
        }
        let spread = attr("spreadMethod").unwrap_or("pad");
        let repeating = matches!(spread, "repeat" | "reflect");
        let (shape, local) = if e.name == "radialGradient" {
            let diagonal = ((vw * vw + vh * vh) / 2.0).sqrt();
            let r = num("r", diagonal).unwrap_or(0.5 * diagonal);
            let (cx, cy) = (num("cx", vw).unwrap_or(0.5 * vw), num("cy", vh).unwrap_or(0.5 * vh));
            if r <= 0.0 {
                return Some(Server::Color(last.color));
            }
            let (fx, fy) = (num("fx", vw).unwrap_or(cx), num("fy", vh).unwrap_or(cy));
            let fr = num("fr", diagonal).unwrap_or(0.0).max(0.0);
            // In units of the radius, to keep the numbers in proportion.
            let circles = [(fx - cx) / r, (fy - cy) / r, fr / r, 0.0, 0.0, 1.0];
            let plain = circles[..3] == [0.0; 3];
            let shape = if plain { GradientShape::Radial } else { GradientShape::Circles(circles) };
            (shape, Matrix::translate(cx, cy).then(Matrix::scale(r, r)))
        } else {
            let (x1, y1) = (num("x1", vw).unwrap_or(0.0), num("y1", vh).unwrap_or(0.0));
            let (dx, dy) = (num("x2", vw).unwrap_or(vw) - x1, num("y2", vh).unwrap_or(0.0) - y1);
            if (dx, dy) == (0.0, 0.0) {
                return Some(Server::Color(last.color));
            }
            (GradientShape::Linear, Matrix([dx, dy, -dy, dx, x1, y1]))
        };
        if repeating {
            // Repetitions cover everything from 0 to 1.
            stops.insert(0, ColorStop { at: Some((0.0, 0.0)), ..stops[0] });
            stops.push(ColorStop { at: Some((0.0, 1.0)), ..last });
        }
        let linear = style.is_some_and(|s| super::keyword(s, "color-interpolation").eq_ignore_ascii_case("linearrgb"));
        let mut g = GradientPaint::straight(shape, m.then(local).invert()?, &stops, repeating);
        if linear {
            g = g.in_linear_light();
        }
        g.reflect = spread == "reflect";
        Some(Server::Gradient(g))
    }

    fn stop(&self, n: NodeId, opacity: f32) -> ColorStop {
        let ratio = |v: &str| match v.trim().strip_suffix('%') {
            Some(p) => p.parse::<f32>().ok().map(|p| p / 100.0),
            None => v.trim().parse().ok(),
        };
        let s = self.styles.get(n);
        let own = s.map_or(Color::BLACK, |s| s.text.color);
        let color = s.and_then(|s| s.raw("stop-color"));
        let color = color.and_then(|v| Cursor::new(v, Units::default()).color()).map_or(Color::BLACK, |c| c.unwrap_or(own));
        let alpha = s.and_then(|s| s.raw("stop-opacity")).and_then(|v| match &**v {
            [Token::Percentage(p)] => Some(p / 100.0),
            v => Cursor::new(v, Units::default()).number(),
        });
        let at = self.doc.element(n).and_then(|e| e.seen("offset")).and_then(ratio).unwrap_or(0.0).clamp(0.0, 1.0);
        ColorStop { color: color.with_alpha(alpha.unwrap_or(1.0).clamp(0.0, 1.0) * opacity), at: Some((0.0, at)) }
    }
}
