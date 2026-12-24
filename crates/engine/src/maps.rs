//! Image maps: which `<area>` of a `<map>` lies at a point of an image (HTML
//! Standard §4.8.13).

use crate::core::Core;
use rustium_dom::{Document, NodeId};

impl Core {
    /// The area at a point of the viewport where an image is.
    pub(crate) fn area_at(&self, img: NodeId, x: f32, y: f32) -> Option<NodeId> {
        if !self.doc.is_html(img, "img") {
            return None;
        }
        let map = self.map_of(self.doc.attr(img, "usemap")?)?;
        let (left, top) = self.content_origin(img)?;
        let zoom = self.styles.get(img).map_or(1.0, |s| s.zoom);
        let at = ((x - left) / zoom, (y - top) / zoom);
        self.doc.descendants(map).filter(|&n| self.doc.is_html(n, "area")).find(|&n| covers(&self.doc, n, at))
    }
    /// The map that a `#name` stands for.
    fn map_of(&self, reference: &str) -> Option<NodeId> {
        let name = &reference[reference.find('#')? + 1..];
        let named = |n: NodeId| ["name", "id"].iter().any(|a| self.doc.attr(n, a) == Some(name));
        self.doc.descendants(self.doc.page).find(|&n| !name.is_empty() && self.doc.is_html(n, "map") && named(n))
    }
}

/// Whether an area has a point, given from the corner of the image.
fn covers(doc: &Document, area: NodeId, (x, y): (f32, f32)) -> bool {
    let shape = doc.attr(area, "shape").unwrap_or("").to_ascii_lowercase();
    let c = numbers(doc.attr(area, "coords").unwrap_or(""));
    match shape.as_str() {
        "default" => true,
        "circle" | "circ" => c.len() >= 3 && c[2] > 0.0 && (x - c[0]).hypot(y - c[1]) <= c[2],
        "poly" | "polygon" => {
            let p: Vec<_> = c.chunks_exact(2).map(|p| (p[0], p[1])).collect();
            // Every side to the right of the point is a way out or in.
            let crosses = |(a, b): ((f32, f32), (f32, f32))| (a.1 > y) != (b.1 > y) && x < (b.0 - a.0) * (y - a.1) / (b.1 - a.1) + a.0;
            let on = |(a, b): ((f32, f32), (f32, f32))| {
                let (u, v) = ((b.0 - a.0, b.1 - a.1), (x - a.0, y - a.1));
                u.0 * v.1 == u.1 * v.0 && (a.0.min(b.0)..=a.0.max(b.0)).contains(&x) && (a.1.min(b.1)..=a.1.max(b.1)).contains(&y)
            };
            let sides: Vec<_> = p.iter().copied().zip(p.iter().copied().cycle().skip(1)).collect();
            p.len() >= 3 && (sides.iter().any(|&s| on(s)) || sides.iter().filter(|&&s| crosses(s)).count() % 2 == 1)
        }
        _ => c.len() >= 4 && (c[0].min(c[2])..c[0].max(c[2])).contains(&x) && (c[1].min(c[3])..c[1].max(c[3])).contains(&y),
    }
}

/// The rules for parsing a list of floating-point numbers.
fn numbers(s: &str) -> Vec<f32> {
    let parts = |c: char| matches!(c, ' ' | '\t' | '\n' | '\u{c}' | '\r' | ',' | ';');
    s.split(parts).filter(|w| !w.is_empty()).filter_map(|w| {
        let w = &w[w.find(|c: char| c.is_ascii_digit() || c == '.' || c == '-')?..];
        let digits = |s: &str| s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        let mut end = usize::from(w.starts_with('-'));
        end += digits(&w[end..]);
        if w[end..].starts_with('.') {
            end += 1 + digits(&w[end + 1..]);
        }
        let power = w[end..].strip_prefix(['e', 'E']).map(|p| (p, usize::from(p.starts_with(['-', '+']))));
        if let Some((p, sign)) = power.filter(|(p, sign)| digits(&p[*sign..]) > 0) {
            end += 1 + sign + digits(&p[sign..]);
        }
        Some(w[..end].parse().unwrap_or(0.0))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::numbers;

    #[test]
    fn lists_of_numbers() {
        assert_eq!(numbers(",,2;,;2,;,10 \t\r\n10;;"), [2.0, 2.0, 10.0, 10.0]);
        assert_eq!(numbers("='2a2,.5,1e1,-3px x"), [2.0, 0.5, 10.0, -3.0]);
    }
}
