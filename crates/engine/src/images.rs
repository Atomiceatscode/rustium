//! Choosing image sources from `srcset`, `sizes` and `<picture>`
//! (HTML Standard §4.8.4.3).

use rustium_css::media;
use rustium_css::parser::{block_end, trim};
use rustium_css::tokenizer::{tokenize, Token};
use rustium_css::values::{Cursor, Units};
use rustium_css::Viewport;
use rustium_dom::{Document, Element, NodeId};

#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub url: String,
    /// Image pixels per CSS pixel.
    pub density: f32,
}

/// Picks the source for an `<img>` element. `auto` is the width that
/// `sizes=auto` stands for.
pub fn select(doc: &Document, img: NodeId, vp: &Viewport, auto: Option<f32>, there: &dyn Fn(&str) -> bool) -> Option<Source> {
    let e = doc.element(img)?;
    for source in sources_before(doc, img) {
        let supported = source.attr("type").is_none_or(|t| is_supported(&rustium_net::mime_essence(t)));
        let applies = source.attr("media").is_none_or(|m| media::matches(&tokenize(m), vp));
        if supported && applies {
            let sizes = source.attr("sizes").or(e.attr("sizes").filter(|_| auto.is_some())).unwrap_or("");
            if let Some(s) = pick(source.attr("srcset").unwrap_or(""), sizes, None, vp, auto, there) {
                return Some(s);
            }
        }
    }
    pick(e.attr("srcset").unwrap_or(""), e.attr("sizes").unwrap_or(""), e.attr("src"), vp, auto, there)
}
/// The width that `sizes` promises for what is shown.
pub fn promised(doc: &Document, img: NodeId, vp: &Viewport, auto: Option<f32>) -> Option<f32> {
    let own = || doc.attr(img, "sizes");
    let sizes = source_of(doc, img, vp).and_then(|s| doc.attr(s, "sizes")).or_else(own)?;
    Some(slot_width(sizes, vp, auto))
}
/// The `<source>` element whose image is shown.
pub fn source_of(doc: &Document, img: NodeId, vp: &Viewport) -> Option<NodeId> {
    let picture = doc.parent(img).filter(|&p| doc.is_html(p, "picture"))?;
    let all = doc.children(picture).iter().take_while(|&&s| s != img).copied();
    all.filter(|&s| doc.is_html(s, "source")).find(|&s| {
        doc.element(s).is_some_and(|e| {
            e.attr("type").is_none_or(|t| is_supported(&rustium_net::mime_essence(t)))
                && e.attr("media").is_none_or(|m| media::matches(&tokenize(m), vp))
                && !candidates(e.attr("srcset").unwrap_or("")).is_empty()
        })
    })
}
/// The `<source>` elements that an image goes by.
fn sources_before(doc: &Document, img: NodeId) -> impl Iterator<Item = &Element> {
    let picture = doc.parent(img).filter(|&p| doc.is_html(p, "picture"));
    let all = picture.map_or(&[][..], |p| doc.children(p));
    all.iter().take_while(move |&&s| s != img).filter_map(|&s| doc.element(s)).filter(|e| e.is_html("source"))
}
/// Whether the size of the image itself can matter for the choice.
pub fn is_auto(doc: &Document, img: NodeId) -> bool {
    let has = |e: &Element| may_auto(e.attr("sizes").unwrap_or(""));
    doc.element(img).is_some_and(has)
}

fn may_auto(sizes: &str) -> bool {
    let s = sizes.trim_matches(SPACES);
    s.get(..4).is_some_and(|a| a.eq_ignore_ascii_case("auto")) && matches!(s.as_bytes().get(4), None | Some(b','))
}

/// Whether images of a type can be shown.
pub fn is_supported(mime: &str) -> bool {
    matches!(mime, "" | "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/svg+xml" | "image/bmp" | "image/x-icon" | "image/avif" | "image/jxl")
}
/// Picks one of the images of a set.
pub fn from_set(set: &str, sizes: &str, src: Option<&str>, vp: &Viewport) -> Option<Source> {
    pick(set, sizes, src, vp, None, &|_| false)
}
fn pick(set: &str, sizes: &str, src: Option<&str>, vp: &Viewport, auto: Option<f32>, there: &dyn Fn(&str) -> bool) -> Option<Source> {
    let all = candidates(set);
    let slot = if all.iter().any(|c| matches!(c.1, Descriptor::Width(_))) { slot_width(sizes, vp, auto) } else { 0.0 };
    let mut list: Vec<Source> = Vec::new();
    let src = src.filter(|s| !s.is_empty() && !all.iter().any(|c| matches!(c.1, Descriptor::Width(_) | Descriptor::Density(1.0))));
    let src = src.map(|s| (s.to_string(), Descriptor::Density(1.0)));
    for (url, d) in all.into_iter().chain(src) {
        let density = match d {
            Descriptor::Density(x) => x,
            Descriptor::Width(w) => w as f32 / slot,
        };
        if !list.iter().any(|c| c.density == density) {
            list.push(Source { url, density });
        }
    }
    list.sort_by(|a, b| a.density.total_cmp(&b.density));
    let enough = list.iter().position(|c| c.density >= vp.scale * 0.99);
    let pick = enough.unwrap_or(list.len().checked_sub(1)?);
    // A larger one that is there already is better than loading another.
    let pick = if there(&list[pick].url) { pick } else { (pick + 1..list.len()).find(|&i| there(&list[i].url)).unwrap_or(pick) };
    Some(list.swap_remove(pick))
}

#[derive(Clone, Copy, PartialEq)]
enum Descriptor {
    Density(f32),
    Width(u32),
}
const SPACES: [char; 5] = [' ', '\t', '\n', '\u{c}', '\r'];

/// Splits a `srcset` into URLs and descriptors. URLs may contain commas, but
/// not start or end with one.
fn candidates(srcset: &str) -> Vec<(String, Descriptor)> {
    let mut out = Vec::new();
    let mut rest = srcset;
    loop {
        rest = rest.trim_start_matches(|c: char| SPACES.contains(&c) || c == ',');
        if rest.is_empty() {
            return out;
        }
        let (url, after) = rest.split_at(rest.find(SPACES).unwrap_or(rest.len()));
        let trimmed = url.trim_end_matches(',');
        rest = after;
        let mut words: Vec<String> = Vec::new();
        if trimmed.len() == url.len() {
            // Commas in parentheses do not end the descriptors.
            let (mut word, mut inside, mut end) = (String::new(), false, rest.len());
            for (i, c) in rest.char_indices() {
                match c {
                    ',' if !inside => {
                        end = i + 1;
                        break;
                    }
                    c if SPACES.contains(&c) && !inside => words.push(std::mem::take(&mut word)),
                    c => {
                        inside = if inside { c != ')' } else { c == '(' };
                        word.push(c);
                    }
                }
            }
            words.push(word);
            words.retain(|w| !w.is_empty());
            rest = &rest[end..];
        }
        out.extend(descriptor(&words).map(|d| (trimmed.to_string(), d)));
    }
}
/// What the words behind an address say, unless there is a mistake in them.
fn descriptor(words: &[String]) -> Option<Descriptor> {
    let (mut width, mut density, mut height) = (None, None, None);
    let whole = |v: &str| v.parse::<u32>().ok().filter(|v| *v > 0).filter(|_| v.bytes().all(|b| b.is_ascii_digit()));
    for w in words {
        let (v, unit) = w.split_at(w.char_indices().next_back()?.0);
        match unit {
            "w" if width.is_none() && density.is_none() => width = Some(whole(v)?),
            "x" if width.is_none() && density.is_none() && height.is_none() => density = Some(float(v)?),
            "h" if height.is_none() && density.is_none() => height = Some(whole(v)?),
            _ => return None,
        }
    }
    match (width, height) {
        (None, Some(_)) => None,
        (Some(w), _) => Some(Descriptor::Width(w)),
        _ => Some(Descriptor::Density(density.unwrap_or(1.0))),
    }
}
/// A number as HTML writes it, which cannot be negative here.
fn float(v: &str) -> Option<f32> {
    let digits = v.strip_prefix('-').unwrap_or(v);
    let ends = digits.starts_with(|c: char| c.is_ascii_digit() || c == '.') && digits.ends_with(|c: char| c.is_ascii_digit());
    v.parse::<f32>().ok().filter(|x| ends && x.is_finite() && *x >= 0.0).map(f32::abs)
}

/// The layout width promised by `sizes`; the whole viewport by default.
fn slot_width(sizes: &str, vp: &Viewport, auto: Option<f32>) -> f32 {
    let tokens = tokenize(sizes);
    let units = Units { viewport: *vp, ..Units::default() };
    let mut rest = &tokens[..];
    while !rest.is_empty() {
        let mut end = 0;
        while end < rest.len() && rest[end] != Token::Comma {
            end = if rest[end].closer().is_some() { block_end(rest, end) + 1 } else { end + 1 };
        }
        let entry = trim(&rest[..end.min(rest.len())]);
        rest = rest.get(end + 1..).unwrap_or(&[]);
        // The length comes last, after an optional media condition.
        let (mut last, mut i) = (0, 0);
        while i < entry.len() {
            last = if entry[i] == Token::Whitespace { last } else { i };
            i = if entry[i].closer().is_some() { block_end(entry, i) + 1 } else { i + 1 };
        }
        if let ([t], Some(w)) = (entry, auto) {
            if t.is_ident("auto") {
                return w;
            }
        }
        if !matches!(entry.get(last), Some(Token::Dimension(..) | Token::Number(..) | Token::Function(_))) {
            continue;
        }
        let mut c = Cursor::new(&entry[last..], units);
        let sum = matches!(entry[last], Token::Function(_));
        let Some(w) = c.length().filter(|w| w.is_finite() && *w > -3e7).map(|w| if sum { w.max(0.0) } else { w }).filter(|w| c.done() && *w >= 0.0) else { continue };
        let condition = trim(&entry[..last]);
        if condition.is_empty() || media::holds(condition, vp) {
            return w;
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
        let s = select(&doc, img, &vp, None, &|_| false).unwrap();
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
        let html = "<picture><source type=image/heic srcset=x.heic><source media='(min-width:900px)' srcset=wide.webp><img src=a.png></picture>";
        assert_eq!(pick(html, 1000.0, 1.0).0, "wide.webp");
        assert_eq!(pick(html, 800.0, 1.0).0, "a.png");
    }
}
