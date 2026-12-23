//! Fragments of addresses that choose a part of an SVG image: `view`
//! elements, `svgView()` (SVG 2 §16.4) and `xywh` (Media Fragments §4.2).

use rustium_dom::{Document, NodeId};

/// An area in pixels or as parts of the whole.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Region {
    area: [f32; 4],
    percent: bool,
}

impl Region {
    /// The part of the region inside an image, in pixels.
    pub fn within(&self, w: f32, h: f32) -> Option<[f32; 4]> {
        let [mut x, mut y, mut rw, mut rh] = self.area;
        if self.percent {
            (x, rw) = (x * w / 100.0, rw * w / 100.0);
            (y, rh) = (y * h / 100.0, rh * h / 100.0);
        }
        let (x1, y1) = ((x + rw).min(w), (y + rh).min(h));
        (x1 > x && y1 > y).then_some([x, y, x1 - x, y1 - y])
    }
}

fn region(v: &str) -> Option<Region> {
    let (percent, v) = match v.strip_prefix("percent:") {
        Some(v) => (true, v),
        None => (false, v.strip_prefix("pixel:").unwrap_or(v)),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let list: Vec<f32> = v.split(',').map(|s| s.parse().ok().filter(|_| digits(s))).collect::<Option<_>>()?;
    let area: [f32; 4] = list.try_into().ok()?;
    let fits = !percent || area[0] + area[2] <= 100.0 && area[1] + area[3] <= 100.0;
    (area[2] > 0.0 && area[3] > 0.0 && fits).then_some(Region { area, percent })
}

/// Whether an area is given correctly. An empty one hides everything.
fn is_view_box(v: &str) -> bool {
    let v = super::numbers(v);
    v.len() == 4 && v[2] >= 0.0 && v[3] >= 0.0
}

fn decoded(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = s.get(i + 1..i + 3).filter(|_| b[i] == b'%').and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Changes the attributes of the outermost element to what a fragment asks
/// for, or returns the region to cut out.
pub(super) fn choose(doc: &mut Document, root: NodeId, fragment: &str) -> Option<Region> {
    // Directives are for the browser only.
    let fragment = decoded(fragment.split(":~:").next()?);
    if let Some(rest) = fragment.strip_prefix("svgView(") {
        // Only times can follow, and blanks only be inside the values.
        let mut parts = rest.split('&');
        let spec = parts.next()?.strip_suffix(')')?;
        let blank = |s: &str| s.trim() != s;
        if parts.any(|p| !p.starts_with("t=")) || spec.split(';').any(|p| blank(p) || !p.ends_with(')')) {
            return None;
        }
        for part in spec.split(';') {
            let Some((name, value)) = part.strip_suffix(')').and_then(|p| p.split_once('(')) else { continue };
            match name {
                "viewBox" if !is_view_box(value) => {}
                "viewBox" | "preserveAspectRatio" => doc.set_attr(root, name, value),
                "transform" => {
                    let kids = doc.children(root).to_vec();
                    let g = doc.create_element(rustium_dom::Namespace::Svg, "g", Vec::new());
                    doc.set_attr(g, "transform", value);
                    doc.append(root, g);
                    kids.into_iter().for_each(|k| doc.append(g, k));
                }
                _ => {}
            }
        }
        return None;
    }
    if fragment.is_empty() {
        return None;
    }
    if let Some(n) = doc.descendants(root).find(|&n| doc.attr(n, "id") == Some(&fragment)) {
        if doc.element(n).is_some_and(|e| e.name == "view") {
            for name in ["viewBox", "preserveAspectRatio"] {
                let usable = |v: &&str| name != "viewBox" || is_view_box(v);
                if let Some(v) = doc.attr(n, name).filter(usable).map(str::to_string) {
                    doc.set_attr(root, name, &v);
                }
            }
        }
        return None;
    }
    if fragment.split('&').any(|p| !p.starts_with("xywh=") && !p.starts_with("t=")) {
        return None;
    }
    fragment.split('&').filter_map(|p| region(p.strip_prefix("xywh=")?)).next_back()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regions() {
        assert_eq!(region("10,20,30,40").and_then(|r| r.within(100.0, 100.0)), Some([10.0, 20.0, 30.0, 40.0]));
        assert_eq!(region("percent:50,50,50,50").and_then(|r| r.within(200.0, 100.0)), Some([100.0, 50.0, 100.0, 50.0]));
        assert_eq!(region("90,90,30,30").and_then(|r| r.within(100.0, 100.0)), Some([90.0, 90.0, 10.0, 10.0]));
        for bad in ["1,2,3", "1.5,2,3,4", "percent:60,0,50,50", "0,0,0,5"] {
            assert_eq!(region(bad), None, "{bad}");
        }
    }

    #[test]
    fn views() {
        let view = |fragment: &str| {
            let (mut doc, _) = rustium_html::xml::parse_partially(
                "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 9 9'><view id='v' viewBox='1 1 1 1'/></svg>",
            );
            let root = doc.document_element().unwrap();
            choose(&mut doc, root, fragment);
            doc.attr(root, "viewBox").unwrap().to_string()
        };
        assert_eq!(view("v"), "1 1 1 1");
        assert_eq!(view("svgView(viewBox(2,2,2,2))"), "2,2,2,2");
        assert_eq!(view("svgView(viewBox(2,2,-2,2))"), "0 0 9 9");
        assert_eq!(view("svgView( viewBox(2,2,2,2))"), "0 0 9 9");
    }
}
