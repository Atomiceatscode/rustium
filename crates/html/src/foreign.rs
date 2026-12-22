//! Adjustments applied to SVG and MathML tokens (HTML Standard §13.2.6.1, §13.2.6.5).

use crate::tokenizer::Tag;
use rustium_dom::Namespace;

/// Correctly-cased SVG attribute names; the token carries the lowercase form.
const SVG_ATTRS: &[&str] = &[
    "attributeName", "attributeType", "baseFrequency", "baseProfile", "calcMode", "clipPathUnits",
    "diffuseConstant", "edgeMode", "filterUnits", "glyphRef", "gradientTransform", "gradientUnits",
    "kernelMatrix", "kernelUnitLength", "keyPoints", "keySplines", "keyTimes", "lengthAdjust",
    "limitingConeAngle", "markerHeight", "markerUnits", "markerWidth", "maskContentUnits", "maskUnits",
    "numOctaves", "pathLength", "patternContentUnits", "patternTransform", "patternUnits", "pointsAtX",
    "pointsAtY", "pointsAtZ", "preserveAlpha", "preserveAspectRatio", "primitiveUnits", "refX", "refY",
    "repeatCount", "repeatDur", "requiredExtensions", "requiredFeatures", "specularConstant",
    "specularExponent", "spreadMethod", "startOffset", "stdDeviation", "stitchTiles", "surfaceScale",
    "systemLanguage", "tableValues", "targetX", "targetY", "textLength", "viewBox", "viewTarget",
    "xChannelSelector", "yChannelSelector", "zoomAndPan",
];

const SVG_TAGS: &[&str] = &[
    "altGlyph", "altGlyphDef", "altGlyphItem", "animateColor", "animateMotion", "animateTransform", "clipPath",
    "feBlend", "feColorMatrix", "feComponentTransfer", "feComposite", "feConvolveMatrix", "feDiffuseLighting",
    "feDisplacementMap", "feDistantLight", "feDropShadow", "feFlood", "feFuncA", "feFuncB", "feFuncG", "feFuncR",
    "feGaussianBlur", "feImage", "feMerge", "feMergeNode", "feMorphology", "feOffset", "fePointLight",
    "feSpecularLighting", "feSpotLight", "feTile", "feTurbulence", "foreignObject", "glyphRef", "linearGradient",
    "radialGradient", "textPath",
];

fn canonical(table: &[&'static str], name: &str) -> Option<&'static str> {
    table.iter().copied().find(|t| t.eq_ignore_ascii_case(name))
}

pub fn adjust_svg_tag_name(tag: &mut Tag) {
    if let Some(n) = canonical(SVG_TAGS, &tag.name) {
        tag.name = n.into();
    }
}

pub fn adjust_attributes(tag: &mut Tag, ns: Namespace) {
    for a in &mut tag.attrs {
        match ns {
            Namespace::MathMl if a.name == "definitionurl" => a.name = "definitionURL".into(),
            Namespace::Svg => {
                if let Some(n) = canonical(SVG_ATTRS, &a.name) {
                    a.name = n.into();
                }
            }
            _ => {}
        }
        let (space, prefix, local) = match a.name.as_str() {
            "xlink:actuate" | "xlink:arcrole" | "xlink:href" | "xlink:role" | "xlink:show" | "xlink:title"
            | "xlink:type" => (Namespace::XLink, Some("xlink"), &a.name[6..]),
            "xml:lang" | "xml:space" => (Namespace::Xml, Some("xml"), &a.name[4..]),
            "xmlns" => (Namespace::Xmlns, None, "xmlns"),
            "xmlns:xlink" => (Namespace::Xmlns, Some("xmlns"), &a.name[6..]),
            _ => continue,
        };
        a.name = local.to_string();
        a.ns = space;
        a.prefix = prefix.map(Into::into);
    }
}

/// Start tags that close foreign content and are processed as HTML.
pub fn breaks_out(tag: &Tag) -> bool {
    match tag.name.as_str() {
        "font" => tag.attrs.iter().any(|a| matches!(a.name.as_str(), "color" | "face" | "size")),
        n => matches!(
            n,
            "b" | "big" | "blockquote" | "body" | "br" | "center" | "code" | "dd" | "div" | "dl" | "dt" | "em"
                | "embed" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "head" | "hr" | "i" | "img" | "li"
                | "listing" | "menu" | "meta" | "nobr" | "ol" | "p" | "pre" | "ruby" | "s" | "small" | "span"
                | "strong" | "strike" | "sub" | "sup" | "table" | "tt" | "u" | "ul" | "var"
        ),
    }
}
