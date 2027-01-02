//! Presentational hints: legacy HTML attributes that map to CSS
//! (HTML Standard §15, "Rendering").

use crate::parser::{parse_declarations, Declaration};
use crate::values::{hex_color, named_color, Color};
use rustium_dom::{Document, Element, NodeId};
use std::fmt::Write;
use std::rc::Rc;

/// The properties that attributes of SVG stand for.
pub const SVG_PROPERTIES: &[&str] = &[
    "alignment-baseline", "baseline-shift",
    "fill", "stroke", "stroke-width", "stroke-linecap", "stroke-linejoin", "fill-rule", "fill-opacity",
    "stroke-opacity", "opacity", "color", "display", "visibility", "clip-path", "clip-rule", "clip", "color-interpolation",
    "color-interpolation-filters", "cursor", "direction", "dominant-baseline", "filter", "flood-color",
    "flood-opacity", "font-family", "font-size", "font-size-adjust", "font-stretch", "font-style", "font-variant",
    "font-weight", "image-rendering", "letter-spacing", "lighting-color", "marker-end", "marker-mid",
    "marker-start", "mask", "mask-type", "overflow", "paint-order", "pointer-events", "shape-rendering",
    "stop-color", "stop-opacity", "stroke-dasharray", "stroke-dashoffset", "stroke-miterlimit", "text-anchor",
    "text-decoration", "text-overflow", "text-rendering", "transform-origin", "unicode-bidi", "vector-effect",
    "white-space", "word-spacing", "writing-mode",
];
/// Those that need a unit in style sheets but not here.
pub const SVG_LENGTHS: &[&str] = &["font-size", "letter-spacing", "word-spacing", "stroke-dashoffset", "baseline-shift"];

/// The declarations of hints. Many elements have the same ones, and elements
/// get new styles again and again.
pub(crate) fn parsed(css: String) -> Rc<[Declaration]> {
    type Known = std::collections::HashMap<String, Rc<[Declaration]>>;
    thread_local!(static KNOWN: std::cell::RefCell<Known> = std::cell::RefCell::default());
    KNOWN.with_borrow_mut(|known| {
        if let Some(d) = known.get(&css) {
            return d.clone();
        }
        if known.len() > 500 {
            known.clear();
        }
        let d: Rc<[Declaration]> = if css.is_empty() { Rc::default() } else { parse_declarations(&css).into() };
        known.insert(css, d.clone());
        d
    })
}

/// SVG presentation attributes (SVG 2 §6.6).
pub fn svg_presentation_attributes(e: &Element, outer: bool) -> Rc<[Declaration]> {
    let geometry: &[&str] = match e.name.as_str() {
        "rect" => &["x", "y", "width", "height", "rx", "ry"],
        "circle" => &["cx", "cy", "r"],
        "ellipse" => &["cx", "cy", "rx", "ry"],
        "image" | "foreignObject" | "use" => &["x", "y", "width", "height"],
        "svg" => &["x", "y"],
        "symbol" => &["x", "y", "width", "height"],
        _ => &[],
    };
    let mut css = String::new();
    // `fill` is something else for these.
    let is_animation = matches!(e.name.as_str(), "animate" | "animateMotion" | "animateTransform" | "set");
    for (name, value) in e.all_seen() {
        if is_animation && name == "fill" {
            continue;
        }
        if geometry.contains(&name) && !value.contains([';', '{', '}']) {
            let v = value.trim();
            match v.parse::<f32>() {
                Ok(n) if n >= 0.0 || matches!(name, "x" | "y" | "cx" | "cy") => {
                    let _ = write!(css, "{name}:{v}px;");
                }
                Ok(_) => {}
                Err(_) if crate::cssom::accepts(name, &crate::tokenizer::tokenize(v)) => {
                    let _ = write!(css, "{name}:{v};");
                }
                Err(_) => {}
            }
        } else if SVG_PROPERTIES.contains(&name) && !value.contains([';', '{', '}']) {
            let unit = if SVG_LENGTHS.contains(&name) && value.trim().parse::<f32>().is_ok() { "px" } else { "" };
            if name == "transform-origin" {
                // Numbers are lengths in attributes.
                let _ = write!(css, "{name}:");
                for w in value.split_ascii_whitespace() {
                    let _ = write!(css, "{w}{} ", if w.parse::<f32>().is_ok() { "px" } else { "" });
                }
                css.push(';');
                continue;
            }
            let _ = write!(css, "{name}:{}{unit};", value.trim());
        } else if name == "space" && value == "preserve" {
            css.push_str("white-space:pre;");
        } else if e.name == "svg" && outer && name == "transform" {
            if let Some(t) = transform(value) {
                let _ = write!(css, "transform:{t};");
            }
        } else if e.name == "svg" && outer && matches!(name, "width" | "height") {
            if let Some(d) = parse_dimension(value) {
                let _ = write!(css, "{name}:{d};");
            }
        }
    }
    if e.name != "svg" || !outer {
        // Elements without a CSS box turn around the corner of the viewport.
        css.insert_str(0, "transform-origin:0 0;");
    }
    parsed(css)
}

/// The value of a `transform` attribute as one of the property, which wants
/// units.
fn transform(v: &str) -> Option<String> {
    let mut out = String::new();
    let separator = |c: char| c.is_ascii_whitespace() || c == ',';
    for part in v.split(')') {
        let part = part.trim_matches(separator);
        if part.is_empty() {
            continue;
        }
        let (name, args) = part.split_once('(')?;
        // Path data has the same notation for numbers.
        let a: Vec<f32> = args.split(separator).filter(|s| !s.is_empty()).map(|s| s.parse().ok()).collect::<Option<_>>()?;
        let _ = match (name.trim(), &a[..]) {
            ("matrix", [a, b, c, d, e, f]) => write!(out, "matrix({a},{b},{c},{d},{e},{f})"),
            ("translate", [x]) => write!(out, "translate({x}px)"),
            ("translate", [x, y]) => write!(out, "translate({x}px,{y}px)"),
            ("scale", [x]) => write!(out, "scale({x})"),
            ("scale", [x, y]) => write!(out, "scale({x},{y})"),
            ("rotate", [a]) => write!(out, "rotate({a}deg)"),
            ("rotate", [a, x, y]) => {
                write!(out, "translate({x}px,{y}px) rotate({a}deg) translate({}px,{}px)", -x, -y)
            }
            ("skewX" | "skewY", [a]) => write!(out, "{}({a}deg)", name.trim()),
            _ => return None,
        };
        out.push(' ');
    }
    (!out.is_empty()).then_some(out)
}

/// What attributes of MathML stand for (MathML Core §2.1.3).
pub fn math_attributes(e: &Element) -> Rc<[Declaration]> {
    let mut css = String::new();
    let is = |v: &str, k: &str| v.eq_ignore_ascii_case(k);
    for (name, value) in e.all_seen() {
        if value.contains([';', '{', '}', '!']) {
            continue;
        }
        let v = value.trim_matches([' ', '\t', '\n', '\r', '\x0c']);
        let _ = match name {
            "dir" if is(value, "ltr") || is(value, "rtl") => write!(css, "direction:{value};"),
            "mathcolor" => write!(css, "color:{v};"),
            "mathbackground" => write!(css, "background-color:{v};"),
            "mathsize" if math_length(v).is_some() => write!(css, "font-size:{v};"),
            "displaystyle" if is(value, "true") => write!(css, "math-style:normal;"),
            "displaystyle" if is(value, "false") => write!(css, "math-style:compact;"),
            "scriptlevel" => {
                let digits = v.strip_prefix(['+', '-']);
                let d = digits.unwrap_or(v);
                match d.parse::<u32>() {
                    Ok(_) if d.bytes().all(|b| b.is_ascii_digit()) => match digits {
                        Some(_) => write!(css, "math-depth:add({});", v.trim_start_matches('+')),
                        None => write!(css, "math-depth:{v};"),
                    },
                    _ => continue,
                }
            }
            "mathvariant" if e.name == "mi" && is(value, "normal") => write!(css, "text-transform:none;"),
            "width" if matches!(e.name.as_str(), "mspace" | "mpadded") && math_length(v) == Some(false) => write!(css, "width:{v};"),
            _ => continue,
        };
    }
    if e.name == "mspace" {
        let own = |a| e.attr(a).map(|v| v.trim()).filter(|v| math_length(v) == Some(false));
        let _ = match (own("height"), own("depth")) {
            (Some(a), Some(b)) => write!(css, "height:calc({a} + {b});"),
            (Some(a), None) | (None, Some(a)) => write!(css, "height:{a};"),
            _ => Ok(()),
        };
    }
    parsed(css)
}
/// Whether a length of MathML is a percentage; nothing for what is not valid.
pub fn math_length(v: &str) -> Option<bool> {
    use crate::tokenizer::Token;
    match &crate::tokenizer::tokenize(v)[..] {
        [Token::Percentage(_)] => Some(true),
        [Token::Dimension(..)] => crate::values::Cursor::new(&crate::tokenizer::tokenize(v), Default::default()).length().map(|_| false),
        [Token::Number(0.0)] => Some(false),
        _ => None,
    }
}

pub fn presentational_hints(doc: &Document, n: NodeId, e: &Element) -> Rc<[Declaration]> {
    if e.attrs.is_empty() && !matches!(e.name.as_str(), "td" | "th" | "body" | "tr" | "thead" | "tbody" | "tfoot" | "colgroup" | "img") {
        return Rc::default();
    }
    let mut css = String::new();
    let name = e.name.as_str();
    let mut color = |prop: &str, attr: &str| {
        if let Some(c) = e.attr(attr).and_then(legacy_color) {
            let _ = write!(css, "{prop}:rgb({} {} {});", c.r, c.g, c.b);
        }
    };
    match name {
        "body" => {
            color("background-color", "bgcolor");
            color("color", "text");
        }
        "table" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" | "marquee" => {
            color("background-color", "bgcolor")
        }
        "font" => color("color", "color"),
        "hr" => color("color", "color"),
        _ => {}
    }
    if name == "table" {
        color("border-color", "bordercolor");
    }
    if matches!(name, "body" | "table" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th") {
        if let Some(u) = e.attr("background").map(str::trim).filter(|u| !u.is_empty()) {
            let _ = write!(css, "background-image:url(\"{}\");", u.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\a "));
        }
    }

    // The chosen `<source>` says how large the image is, if it says anything.
    let source = doc.sized_by.get(&n).and_then(|&s| doc.element(s));
    let sized = source.unwrap_or(e);
    // Nothing at all is no size for some.
    let some = matches!(name, "table" | "td" | "th");
    let mut dimension = |prop: &str, attr: &str| {
        if let Some(d) = sized.attr(attr).and_then(parse_dimension).filter(|d| !some || name == "table" && attr == "height" || !matches!(&**d, "0px" | "0%")) {
            let _ = write!(css, "{prop}:{d};");
        }
    };
    match name {
        "table" | "td" | "th" | "col" | "colgroup" | "hr" | "marquee" => {
            dimension("width", "width");
            dimension("height", "height");
        }
        "tr" | "thead" | "tbody" | "tfoot" => dimension("height", "height"),
        "img" | "iframe" | "video" | "object" | "embed" | "svg" => {
            dimension("width", "width");
            dimension("height", "height");
        }
        "input" if e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image")) => {
            dimension("width", "width");
            dimension("height", "height");
        }
        _ => {}
    }
    if name == "body" {
        // Those of the frame around it count, too.
        let around = if doc.margins.is_empty() { None } else { doc.margins.get(&doc.root(n)) };
        let around = |i: usize| around.and_then(|m| m[i].as_deref()).and_then(pixels);
        let own = |a: &str, b: &str| e.attr(a).and_then(pixels).or_else(|| e.attr(b).and_then(pixels));
        if let Some(w) = own("marginwidth", "leftmargin").or_else(|| around(0)) {
            let _ = write!(css, "margin-left:{w}px;margin-right:{w}px;");
        }
        if let Some(h) = own("marginheight", "topmargin").or_else(|| around(1)) {
            let _ = write!(css, "margin-top:{h}px;margin-bottom:{h}px;");
        }
    }
    if name == "iframe" && e.attr("frameborder").is_some_and(|v| integer(v).unwrap_or(0) == 0) {
        css.push_str("border-width:0;");
    }
    let image = matches!(name, "img" | "object") || name == "input" && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image"));
    if image || matches!(name, "video" | "embed") {
        // The attributes also give the aspect ratio while the image loads.
        let num = |a: &str| sized.attr(a).and_then(parse_dimension).and_then(|v| v.strip_suffix("px")?.parse::<f32>().ok()).filter(|_| !matches!(name, "object" | "embed"));
        if let (Some(w), Some(h)) = (num("width"), num("height")) {
            let _ = write!(css, "aspect-ratio:auto {w}/{h};");
        }
        for (attr, a, b) in [("hspace", "margin-left", "margin-right"), ("vspace", "margin-top", "margin-bottom")] {
            if let Some(d) = e.attr(attr).and_then(parse_dimension) {
                let _ = write!(css, "{a}:{d};{b}:{d};");
            }
        }
        if let Some(b) = e.attr("border").filter(|_| image).and_then(pixels) {
            let _ = write!(css, "border:{b}px solid;");
        }
    }

    if name == "marquee" {
        for (attr, a, b) in [("hspace", "margin-left", "margin-right"), ("vspace", "margin-top", "margin-bottom")] {
            if let Some(d) = e.attr(attr).and_then(parse_dimension) {
                let _ = write!(css, "{a}:{d};{b}:{d};");
            }
        }
    }
    if name == "canvas" {
        if let (Some(w), Some(h)) = (e.attr("width").and_then(pixels), e.attr("height").and_then(pixels)) {
            let _ = write!(css, "aspect-ratio:auto {w}/{h};");
        }
    }

    if let Some(align) = e.attr("align").map(|a| a.to_ascii_lowercase()) {
        let align = align.trim();
        match name {
            "table" | "img" | "iframe" | "object" | "embed" | "input" if name != "input" || image => match align {
                "left" | "right" => drop(write!(css, "float:{align};")),
                "center" if name == "table" => css.push_str("margin-left:auto;margin-right:auto;"),
                "middle" | "center" => css.push_str("vertical-align:-webkit-baseline-middle;"),
                "absmiddle" | "abscenter" => css.push_str("vertical-align:middle;"),
                "absbottom" => css.push_str("vertical-align:bottom;"),
                "top" => css.push_str("vertical-align:top;"),
                "texttop" => css.push_str("vertical-align:text-top;"),
                "bottom" | "baseline" => css.push_str("vertical-align:baseline;"),
                _ => {}
            },
            // It only places the legend.
            "legend" => {
                if let Some(a) = e.attr("align").filter(|a| ["left", "center", "right"].iter().any(|w| a.eq_ignore_ascii_case(w))) {
                    let _ = write!(css, "justify-self:{a};");
                }
            }
            "hr" => match align {
                "left" => css.push_str("margin-left:0;margin-right:auto;"),
                "right" => css.push_str("margin-left:auto;margin-right:0;"),
                _ => {}
            },
            _ => match align {
                "center" | "middle" => css.push_str("text-align:-webkit-center;"),
                "right" => css.push_str("text-align:-webkit-right;"),
                "left" | "justify" => drop(write!(css, "text-align:{align};")),
                _ => {}
            },
        }
    }
    if let Some(v @ ("top" | "middle" | "bottom" | "baseline")) =
        e.attr("valign").map(|v| v.to_ascii_lowercase()).as_deref()
    {
        let _ = write!(css, "vertical-align:{v};");
    }

    match name {
        "table" => {
            if let Some(b) = e.attr("border") {
                let w = pixels(b).unwrap_or(1);
                let _ = write!(css, "border:{w}px outset;");
            }
            let framed = e.attr("frame").and_then(|f| {
                const SIDES: [(&str, &str); 9] = [
                    ("void", "hidden"), ("above", "outset hidden hidden"), ("below", "hidden hidden outset"), ("hsides", "outset hidden"),
                    ("lhs", "hidden hidden hidden outset"), ("rhs", "hidden outset hidden hidden"), ("vsides", "hidden outset"),
                    ("box", "outset"), ("border", "outset"),
                ];
                SIDES.iter().find(|s| s.0.eq_ignore_ascii_case(f)).map(|s| s.1)
            });
            let ruled = rules_of(e).is_some();
            if ruled {
                css.push_str("border-collapse:collapse;");
            }
            match framed {
                Some(sides) => drop(write!(css, "border-width:1px;border-style:{sides};")),
                None if ruled && e.attr("border").is_none() => css.push_str("border-style:hidden;"),
                None => {}
            }
            if let Some(s) = e.attr("cellspacing").and_then(pixels) {
                let _ = write!(css, "border-spacing:{s}px;");
            }
        }
        "td" | "th" => {
            if e.attr("nowrap").is_some() {
                css.push_str("white-space:nowrap;");
            }
            // Cell padding and borders come from attributes on the table.
            if let Some(t) = table_of(doc, n) {
                if let Some(d) = t.attr("cellpadding").and_then(pixels) {
                    let _ = write!(css, "padding:{d}px;");
                }
                let bordered = t.attr("border").is_some_and(|b| b.trim() != "0");
                match rules_of(t) {
                    Some("cols") => css.push_str("border-inline:1px solid;"),
                    Some("all") => css.push_str("border:1px solid;"),
                    None if bordered => css.push_str("border:1px inset;"),
                    _ => {}
                }
                if let Some(c) = t.attr("bordercolor").and_then(legacy_color).filter(|_| bordered || rules_of(t).is_some()) {
                    let _ = write!(css, "border-color:rgb({} {} {});", c.r, c.g, c.b);
                }
            }
        }
        "tr" | "thead" | "tbody" | "tfoot" | "colgroup" => {
            let rules = table_of(doc, n).and_then(rules_of);
            match (name, rules) {
                ("tr", Some("rows")) | ("thead" | "tbody" | "tfoot", Some("groups")) => css.push_str("border-block:1px solid;"),
                ("colgroup", Some("groups")) => css.push_str("border-inline:1px solid;"),
                _ => {}
            }
        }
        "font" => {
            if let Some(size) = e.attr("size").and_then(font_size) {
                let _ = write!(css, "font-size:{size};");
            }
            if let Some(face) = e.attr("face") {
                let _ = write!(css, "font-family:{};", face.replace([';', '{', '}'], ""));
            }
        }
        "ol" | "ul" | "li" => {
            if let Some(t) = e.attr("type") {
                let kw = match t {
                    // Lists without numbers have only the others.
                    "1" | "a" | "A" | "i" | "I" if name == "ul" => "",
                    t if name == "ol" && t.len() > 1 => "",
                    "1" => "decimal",
                    "a" => "lower-alpha",
                    "A" => "upper-alpha",
                    "i" => "lower-roman",
                    "I" => "upper-roman",
                    t if t.eq_ignore_ascii_case("disc") => "disc",
                    t if t.eq_ignore_ascii_case("circle") => "circle",
                    t if t.eq_ignore_ascii_case("square") => "square",
                    t if t.eq_ignore_ascii_case("none") => "none",
                    _ => "",
                };
                if !kw.is_empty() {
                    let _ = write!(css, "list-style-type:{kw};");
                }
            }
        }
        "br" => match e.attr("clear").map(|c| c.to_ascii_lowercase()).as_deref() {
            Some("all" | "both") => css.push_str("clear:both;"),
            Some(c @ ("left" | "right")) => drop(write!(css, "clear:{c};")),
            _ => {}
        },
        "hr" => {
            if let Some(s) = e.attr("size").and_then(|s| s.trim().parse::<u32>().ok()) {
                let _ = write!(css, "height:{}px;", s.saturating_sub(2));
            }
        }
        "textarea" => {
            if e.attr("wrap").is_some_and(|w| w.eq_ignore_ascii_case("off")) {
                css.push_str("white-space:pre;");
            }
        }
        _ => {}
    }
    parsed(css)
}

/// The table that something of a table is in.
fn table_of(doc: &Document, n: NodeId) -> Option<&Element> {
    std::iter::successors(doc.parent(n), |&p| doc.parent(p)).find(|&p| doc.is_html(p, "table")).and_then(|p| doc.element(p))
}
/// Between what a table has lines.
fn rules_of(table: &Element) -> Option<&'static str> {
    let rules = table.attr("rules")?;
    ["none", "groups", "rows", "cols", "all"].into_iter().find(|r| r.eq_ignore_ascii_case(rules))
}

/// "Rules for parsing dimension values": pixels or a percentage.
fn parse_dimension(s: &str) -> Option<String> {
    let s = s.trim_start();
    let whole = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let part = s[whole..].strip_prefix('.').map_or(0, |r| 1 + r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len()));
    let end = whole + part;
    let v: f32 = s[..whole].parse::<f32>().ok()? + if part > 1 { s[whole..end].parse::<f32>().unwrap_or(0.0) } else { 0.0 };
    Some(if s[end..].starts_with('%') { format!("{v}%") } else { format!("{v}px") })
}

/// "Rules for parsing integers".
fn integer(s: &str) -> Option<i64> {
    let s = s.trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
    let (sign, rest) = match s.as_bytes().first()? {
        b'-' => (-1, &s[1..]),
        b'+' => (1, &s[1..]),
        _ => (1, s),
    };
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    rest[..end].parse::<i64>().ok().map(|v| v * sign)
}

/// "Rules for parsing non-negative integers".
fn pixels(s: &str) -> Option<i64> {
    integer(s).filter(|v| *v >= 0)
}

fn font_size(s: &str) -> Option<&'static str> {
    let s = s.trim();
    let n: i32 = s.trim_start_matches('+').parse().ok()?;
    let v = if s.starts_with(['+', '-']) { 3 + n } else { n };
    Some(["x-small", "small", "medium", "large", "x-large", "xx-large", "xxx-large"][(v.clamp(1, 7) - 1) as usize])
}

/// "Rules for parsing a legacy color value".
pub fn legacy_color(s: &str) -> Option<Color> {
    let s = s.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("transparent") {
        return None;
    }
    if let Some(c) = named_color(&s.to_ascii_lowercase()) {
        return Some(c);
    }
    if s.len() == 4 && s.starts_with('#') {
        if let Some(c) = hex_color(&s[1..]) {
            return Some(c);
        }
    }
    let mut d: Vec<char> = Vec::new();
    for c in s.chars().take(128) {
        d.push(if c.is_ascii_hexdigit() { c } else { '0' });
        if c as u32 > 0xffff {
            d.push('0');
        }
    }
    if s.starts_with('#') {
        d.remove(0);
    }
    while d.is_empty() || d.len() % 3 != 0 {
        d.push('0');
    }
    let len = d.len() / 3;
    let mut parts: Vec<&[char]> = d.chunks(len).collect();
    if len > 8 {
        parts.iter_mut().for_each(|p| *p = &p[len - 8..]);
    }
    while parts[0].len() > 2 && parts.iter().all(|p| p[0] == '0') {
        parts.iter_mut().for_each(|p| *p = &p[1..]);
    }
    let v = |p: &[char]| p.iter().take(2).fold(0, |a, c| a * 16 + c.to_digit(16).unwrap()) as u8;
    Some(Color::rgb(v(parts[0]), v(parts[1]), v(parts[2])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_colors() {
        assert_eq!(legacy_color("#ff6600"), Some(Color::rgb(0xff, 0x66, 0)));
        assert_eq!(legacy_color("ff6600"), Some(Color::rgb(0xff, 0x66, 0)));
        assert_eq!(legacy_color("#f60"), Some(Color::rgb(0xff, 0x66, 0)));
        assert_eq!(legacy_color("Red"), Some(Color::rgb(255, 0, 0)));
        // The well-known example of the legacy algorithm.
        assert_eq!(legacy_color("chucknorris"), Some(Color::rgb(0xc0, 0, 0)));
    }
}
