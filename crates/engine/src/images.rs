//! Choosing image sources from `srcset`, `sizes` and `<picture>`
//! (HTML Standard §4.8.4.3).

use rustium_css::media;
use rustium_css::parser::trim;
use rustium_css::selector::split_commas;
use rustium_css::tokenizer::tokenize;
use rustium_css::values::{Cursor, Units};
use rustium_css::Viewport;
use rustium_dom::{Document, Element, NodeId};

#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub url: String,
    /// Image pixels per CSS pixel.
    pub density: f32,
}

/// Picks the source for an `<img>` element.
pub fn select(doc: &Document, img: NodeId, vp: &Viewport) -> Option<Source> {
    let e = doc.element(img)?;
    if let Some(p) = doc.parent(img).filter(|&p| doc.is_html(p, "picture")) {
        for &s in doc.children(p) {
            if s == img {
                break;
            }
            let Some(source) = doc.element(s).filter(|e| e.is_html("source")) else { continue };
            let supported = source.attr("type").is_none_or(|t| is_supported(&rustium_net::mime_essence(t)));
            let applies = source.attr("media").is_none_or(|m| media::matches(&tokenize(m), vp));
            if supported && applies {
                if let Some(s) = from_attributes(source, None, vp) {
                    return Some(s);
                }
            }
        }
    }
    from_attributes(e, e.attr("src"), vp)
}

/// Whether images of a type can be shown.
pub fn is_supported(mime: &str) -> bool {
    matches!(mime, "" | "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/svg+xml" | "image/bmp" | "image/x-icon")
}
fn from_attributes(e: &Element, src: Option<&str>, vp: &Viewport) -> Option<Source> {
    from_set(e.attr("srcset").unwrap_or(""), e.attr("sizes").unwrap_or(""), src, vp)
}
/// Picks one of the images of a set.
pub fn from_set(set: &str, sizes: &str, src: Option<&str>, vp: &Viewport) -> Option<Source> {
    let mut list = Vec::new();
    let mut by_width = false;
    for (url, descriptor) in candidates(set) {
        let value = |suffix: char| descriptor.strip_suffix(suffix).and_then(|v| v.parse::<f32>().ok()).filter(|v| *v > 0.0);
        let density = if descriptor.is_empty() {
            1.0
        } else if let Some(x) = value('x') {
            x
        } else if let Some(w) = value('w') {
            by_width = true;
            w / slot_width(sizes, vp).max(1.0)
        } else {
            continue;
        };
        list.push(Source { url, density });
    }
    if let Some(s) = src.map(str::trim).filter(|s| !s.is_empty()) {
        if !by_width && !list.iter().any(|c| c.density == 1.0) {
            list.push(Source { url: s.to_string(), density: 1.0 });
        }
    }
    list.sort_by(|a, b| a.density.total_cmp(&b.density));
    let enough = list.iter().position(|c| c.density >= vp.scale * 0.99);
    let pick = enough.unwrap_or(list.len().checked_sub(1)?);
    Some(list.swap_remove(pick))
}

/// Splits a `srcset` into URLs and descriptors. URLs may contain commas, but
/// not start or end with one.
fn candidates(srcset: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = srcset;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if rest.is_empty() {
            return out;
        }
        let end = rest.find(|c: char| c.is_ascii_whitespace()).unwrap_or(rest.len());
        let (url, after) = rest.split_at(end);
        let trimmed = url.trim_end_matches(',');
        if trimmed.len() < url.len() {
            out.push((trimmed.to_string(), String::new()));
            rest = after;
            continue;
        }
        let end = after.find(',').unwrap_or(after.len());
        out.push((url.to_string(), after[..end].trim().to_string()));
        rest = &after[end..];
    }
}

/// The layout width promised by `sizes`; the whole viewport by default.
fn slot_width(sizes: &str, vp: &Viewport) -> f32 {
    let tokens = tokenize(sizes);
    let units = Units { viewport: *vp, ..Units::default() };
    for entry in split_commas(&tokens) {
        let entry = trim(entry);
        // The length comes last, after an optional media condition.
        for start in 0..entry.len() {
            let mut c = Cursor::new(&entry[start..], units);
            if let Some(w) = c.length().filter(|_| c.done()) {
                if media::matches(&entry[..start], vp) {
                    return w;
                }
                break;
            }
        }
    }
    vp.width
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(html: &str, width: f32, scale: f32) -> (String, f32) {
        let doc = rustium_html::parse(html, false);
        let img = doc.find_html("img").unwrap();
        let vp = Viewport { width, height: 600.0, scale, dark: false, ..Default::default() };
        let s = select(&doc, img, &vp).unwrap();
        (s.url, s.density)
    }

    #[test]
    fn density_descriptors() {
        let html = "<img src=a.png srcset='b.png 2x, c,d.png 3x'>";
        assert_eq!(pick(html, 800.0, 1.0), ("a.png".into(), 1.0));
        assert_eq!(pick(html, 800.0, 1.5), ("b.png".into(), 2.0));
        assert_eq!(pick(html, 800.0, 4.0), ("c,d.png".into(), 3.0));
    }

    #[test]
    fn width_descriptors() {
        let html = "<img src=a.png srcset='s.png 400w,m.png 800w, l.png 1600w' sizes='(max-width: 500px) 100vw, 50vw'>";
        assert_eq!(pick(html, 1600.0, 1.0), ("m.png".into(), 1.0));
        assert_eq!(pick(html, 400.0, 1.0), ("s.png".into(), 1.0));
        assert_eq!(pick(html, 400.0, 2.0), ("m.png".into(), 2.0));
    }

    #[test]
    fn picture_sources() {
        let html = "<picture><source type=image/avif srcset=x.avif><source media='(min-width:900px)' srcset=wide.webp><img src=a.png></picture>";
        assert_eq!(pick(html, 1000.0, 1.0).0, "wide.webp");
        assert_eq!(pick(html, 800.0, 1.0).0, "a.png");
    }
}
