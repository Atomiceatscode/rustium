//! Property parsing: turns a declaration's tokens into computed values.

use crate::grid;
use crate::media::Viewport;
use crate::selector::split_commas;
use crate::style::*;
use crate::tokenizer::Token;
use crate::values::{Basis, is_font_unit, Calc, Color, Cursor as Cur, FontSizes, FontUnits, Lp, NoFonts, Size, Units};
use std::rc::Rc;

/// Everything a declaration's computed value can depend on.
pub struct ApplyContext<'a> {
    pub parent: &'a ComputedStyle,
    pub root_font_size: f32,
    /// This is the root itself, whose own font counts for all but the font.
    pub is_root: bool,
    pub viewport: Viewport,
    pub fonts: &'a dyn FontUnits,
    /// The place among the siblings, and how many they are.
    pub sibling: (u32, u32),
    /// The element whose attributes `attr()` is about.
    pub element: Option<(&'a rustium_dom::Document, rustium_dom::NodeId)>,
}

/// Whether the engine understands `name: value` (for `@supports`).
pub fn supports(name: &str, value: &[Token]) -> bool {
    if name.starts_with("--") {
        return true;
    }
    if crate::substitute::is_pending(value) {
        return supports_arranged(name, value);
    }
    crate::grammar::arrange(&name.to_ascii_lowercase(), value).is_some_and(|v| supports_arranged(name, &v))
}

/// The same for a value that `arrange` gave.
pub(crate) fn supports_arranged(name: &str, value: &[Token]) -> bool {
    let parent = ComputedStyle::default();
    let ctx = ApplyContext { parent: &parent, root_font_size: 16.0, viewport: Viewport::default(), fonts: &NoFonts, sibling: (1, 1), is_root: false, element: None };
    let mut s = parent.clone();
    let name = name.to_ascii_lowercase();
    if crate::substitute::is_pending(value) {
        return longhands(&name).is_some() || copy(&mut s, &parent, &name).is_some();
    }
    let motion = name.starts_with("animation") || name.starts_with("transition");
    if motion && !name.contains("range") && !name.contains("trigger") {
        return crate::raw::store(&mut s, &name, value, &ctx).is_some();
    }
    apply_known(&mut s, &name, value, &ctx).is_some()
}

/// Whether the engine does anything with a property.
pub fn is_known(name: &str) -> bool {
    thread_local! {
        static KNOWN: std::cell::RefCell<rustium_dom::quick::HashMap<Box<str>, bool>> = Default::default();
    }
    if let Some(k) = KNOWN.with(|m| m.borrow().get(name).copied()) {
        return k;
    }
    let n = canonical_name(name);
    let s = ComputedStyle::default();
    let known = longhands(n).is_some() || copy(&mut s.clone(), &s, n).is_some();
    KNOWN.with(|m| m.borrow_mut().insert(name.into(), known));
    known
}

/// Longhands reset by a shorthand.
fn longhands(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "margin" => &["margin-top", "margin-right", "margin-bottom", "margin-left"],
        "margin-inline" => &["margin-left", "margin-right"],
        "margin-block" => &["margin-top", "margin-bottom"],
        "padding" => &["padding-top", "padding-right", "padding-bottom", "padding-left"],
        "padding-inline" => &["padding-left", "padding-right"],
        "padding-block" => &["padding-top", "padding-bottom"],
        "inset" => &["top", "right", "bottom", "left"],
        "inset-inline" => &["left", "right"],
        "inset-block" => &["top", "bottom"],
        "border" => &["border-width", "border-style", "border-color"],
        "border-width" => &["border-top-width", "border-right-width", "border-bottom-width", "border-left-width"],
        "border-style" => &["border-top-style", "border-right-style", "border-bottom-style", "border-left-style"],
        "border-color" => &["border-top-color", "border-right-color", "border-bottom-color", "border-left-color"],
        "border-block" => &["border-block-width", "border-block-style", "border-block-color"],
        "border-inline" => &["border-inline-width", "border-inline-style", "border-inline-color"],
        "border-block-width" => &["border-top-width", "border-bottom-width"],
        "border-block-style" => &["border-top-style", "border-bottom-style"],
        "border-block-color" => &["border-top-color", "border-bottom-color"],
        "border-inline-width" => &["border-left-width", "border-right-width"],
        "border-inline-style" => &["border-left-style", "border-right-style"],
        "border-inline-color" => &["border-left-color", "border-right-color"],
        "border-top" => &["border-top-width", "border-top-style", "border-top-color"],
        "border-right" => &["border-right-width", "border-right-style", "border-right-color"],
        "border-bottom" => &["border-bottom-width", "border-bottom-style", "border-bottom-color"],
        "border-left" => &["border-left-width", "border-left-style", "border-left-color"],
        "border-radius" => &[
            "border-top-left-radius",
            "border-top-right-radius",
            "border-bottom-right-radius",
            "border-bottom-left-radius",
        ],
        "background" => &[
            "background-color",
            "background-image",
            "background-position",
            "background-size",
            "background-repeat",
            "background-origin",
            "background-clip",
            "background-attachment",
        ],
        "mask" => &["mask-image", "mask-position", "mask-size", "mask-repeat", "mask-origin", "mask-clip"],
        "font" => &[
            "font-family",
            "font-size",
            "font-weight",
            "font-style",
            "line-height",
            "font-variant",
            "font-width",
            "font-kerning",
            "font-feature-settings",
            "font-variation-settings",
        ],
        "list-style" => &["list-style-type", "list-style-position", "list-style-image"],
        "text-decoration" => &["text-decoration-line", "text-decoration-color", "text-decoration-style", "text-decoration-thickness"],
        "overflow" => &["overflow-x", "overflow-y"],
        "flex" => &["flex-grow", "flex-shrink", "flex-basis"],
        "flex-flow" => &["flex-direction", "flex-wrap"],
        "gap" | "grid-gap" => &["row-gap", "column-gap"],
        "place-items" => &["align-items", "justify-items"],
        "place-content" => &["align-content", "justify-content"],
        "place-self" => &["align-self", "justify-self"],
        "grid-row" => &["grid-row-start", "grid-row-end"],
        "grid-column" => &["grid-column-start", "grid-column-end"],
        "grid-area" => &["grid-row-start", "grid-column-start", "grid-row-end", "grid-column-end"],
        "grid-template" | "grid" => &["grid-template-columns", "grid-template-rows", "grid-template-areas"],
        _ => return None,
    })
}

/// Maps logical and legacy property names to the physical ones used here.
/// Those are the ones for horizontal text from left to right.
fn canonical_name(name: &str) -> &str {
    match name {
        "margin-inline-start" => "margin-left",
        "margin-inline-end" => "margin-right",
        "margin-block-start" => "margin-top",
        "margin-block-end" => "margin-bottom",
        "padding-inline-start" => "padding-left",
        "padding-inline-end" => "padding-right",
        "padding-block-start" => "padding-top",
        "padding-block-end" => "padding-bottom",
        "inset-inline-start" => "left",
        "inset-inline-end" => "right",
        "inset-block-start" => "top",
        "inset-block-end" => "bottom",
        "border-inline-start" => "border-left",
        "border-inline-end" => "border-right",
        "border-block-start" => "border-top",
        "border-block-end" => "border-bottom",
        "border-inline-start-width" => "border-left-width",
        "border-inline-end-width" => "border-right-width",
        "border-block-start-width" => "border-top-width",
        "border-block-start-style" => "border-top-style",
        "border-block-start-color" => "border-top-color",
        "border-block-end-width" => "border-bottom-width",
        "border-block-end-style" => "border-bottom-style",
        "border-block-end-color" => "border-bottom-color",
        "border-inline-start-style" => "border-left-style",
        "border-inline-end-style" => "border-right-style",
        "border-inline-start-color" => "border-left-color",
        "border-inline-end-color" => "border-right-color",
        "border-start-start-radius" => "border-top-left-radius",
        "border-start-end-radius" => "border-top-right-radius",
        "border-end-start-radius" => "border-bottom-left-radius",
        "border-end-end-radius" => "border-bottom-right-radius",
        "inline-size" => "width",
        "block-size" => "height",
        "min-inline-size" => "min-width",
        "min-block-size" => "min-height",
        "max-inline-size" => "max-width",
        "max-block-size" => "max-height",
        "word-wrap" => "overflow-wrap",
        "font-stretch" => "font-width",
        "grid-row-gap" => "row-gap",
        "grid-column-gap" => "column-gap",
        "-webkit-box-sizing" | "-moz-box-sizing" => "box-sizing",
        "-webkit-transform" => "transform",
        "-webkit-border-radius" | "-moz-border-radius" => "border-radius",
        "-webkit-writing-mode" => "writing-mode",
        "-webkit-flex" => "flex",
        "-webkit-mask" => "mask",
        "-webkit-mask-image" => "mask-image",
        "-webkit-mask-position" => "mask-position",
        "-webkit-mask-position-x" => "mask-position-x",
        "-webkit-mask-position-y" => "mask-position-y",
        "-webkit-mask-size" => "mask-size",
        "-webkit-mask-repeat" => "mask-repeat",
        "-webkit-mask-origin" => "mask-origin",
        "-webkit-mask-clip" => "mask-clip",
        "-webkit-background-clip" => "background-clip",
        "-webkit-background-size" => "background-size",
        "-webkit-transform-origin" => "transform-origin",
        "-webkit-appearance" | "-moz-appearance" => "appearance",
        n => n,
    }
}

/// Copies one longhand from `src`. Returns whether the property inherits, or
/// `None` if it is unknown.
fn copy(dst: &mut ComputedStyle, src: &ComputedStyle, name: &str) -> Option<bool> {
    if name == "font-size" {
        dst.text_mut().size_origin = src.text.size_origin;
    }
    if name == "display" {
        dst.legacy_box = src.legacy_box;
        dst.also_item = src.also_item;
    }
    if name == "aspect-ratio" {
        (dst.aspect_auto, dst.aspect_parts) = (src.aspect_auto, src.aspect_parts);
    }
    if let "background-position-x" | "background-position-y" = name {
        let x = name.ends_with('x');
        let mut l: Vec<Lp> = src.background.position.iter().map(|p| if x { p.0.clone() } else { p.1.clone() }).collect();
        if l.is_empty() {
            l.push(Lp::pct(0.0));
        }
        dst.background.position = one_axis(&dst.background.position, &l, x);
        return Some(false);
    }
    if name == "color-scheme" {
        dst.set_raw("color-scheme", src.raw("color-scheme").cloned());
    }
    if matches!(name, "white-space-collapse" | "text-wrap-mode") {
        let (own, other) = (dst.text.white_space.parts(), src.text.white_space.parts());
        let v = if name == "text-wrap-mode" { WhiteSpace::of(own.0, other.1) } else { WhiteSpace::of(other.0, own.1) };
        dst.text_mut().white_space = v;
        return Some(true);
    }
    let known = copy_font_option(dst, src, name).map(|()| true).or_else(|| copy_field(dst, src, name));
    if let Some(k) = WORDED.iter().find(|k| **k == name).filter(|_| known.is_some()) {
        dst.set_raw(k, src.raw(k).cloned());
    }
    known
}

/// Copies the value of any property.
pub(crate) fn copy_value(dst: &mut ComputedStyle, src: &ComputedStyle, name: &'static str) {
    if copy(dst, src, name).is_none() {
        dst.set_raw(name, src.raw(name).cloned());
    }
    if name == "transform-origin" {
        dst.transform_depth = src.transform_depth;
    }
}

/// Properties whose fields do not tell everything that was said, which is kept as well.
const WORDED: &[&str] = &[
    "content", "cursor", "font-style", "font-variant-alternates", "font-variant-east-asian",
    "font-variant-ligatures", "font-variant-numeric", "font-variant-position", "text-decoration-line",
];

/// Whether the words of such a property have to be kept.
fn has_more_to_say(name: &str, value: &[Token]) -> bool {
    match name {
        "content" => value.contains(&Token::Delim('/')),
        "cursor" => value.len() > 1,
        "font-style" => value.len() > 1 || value.iter().any(|t| t.is_ident("oblique")),
        "text-decoration-line" => value.iter().any(|t| ["blink", "spelling-error", "grammar-error"].iter().any(|k| t.is_ident(k))),
        _ => !value.iter().any(|t| t.is_ident("normal")),
    }
}

/// Copies any longhand.
pub(crate) fn assign(dst: &mut ComputedStyle, src: &ComputedStyle, name: &str) {
    if name == "transform-origin" {
        dst.transform_depth = src.transform_depth;
    }
    if name.starts_with("--") {
        let vars = crate::fast::Vars::with(
            &dst.text.vars,
            [name, &crate::substitute::taint_of(name)].map(|n| (n.into(), src.text.vars.get(n).cloned())),
        );
        dst.text_mut().vars = vars;
    } else if copy(dst, src, name).is_none() {
        crate::raw::copy(dst, src, name);
    }
}
/// Whether two styles have the same value for a longhand.
pub(crate) fn same(a: &ComputedStyle, b: &ComputedStyle, name: &str) -> bool {
    if name.starts_with("font-") && !NAMES.contains(&name) {
        return a.text.font_options == b.text.font_options && a.raw(name) == b.raw(name);
    }
    if name == "font-style" && a.raw(name) != b.raw(name) || name == "aspect-ratio" && (a.aspect_auto, a.aspect_parts) != (b.aspect_auto, b.aspect_parts) {
        return false;
    }
    if let "background-position-x" | "background-position-y" = name {
        let of = |s: &ComputedStyle, i: usize| {
            let p = s.background.position.get(i).cloned().unwrap_or((Lp::pct(0.0), Lp::pct(0.0)));
            if name.ends_with('x') { p.0 } else { p.1 }
        };
        let (n, m) = (a.background.position.len().max(1), b.background.position.len().max(1));
        return n == m && (0..n).all(|i| of(a, i) == of(b, i));
    }
    same_field(a, b, name).unwrap_or_else(|| a.raw(name) == b.raw(name))
}
pub(crate) fn longhands_of(name: &str) -> Option<&'static [&'static str]> {
    longhands(name)
}
pub(crate) fn wide(s: &mut ComputedStyle, name: &str, kw: &str, ctx: &ApplyContext) -> Option<()> {
    let real = real_name(s, name);
    apply_wide_keyword(s, canonical_name(real.as_deref().unwrap_or(name)), kw, ctx)
}

macro_rules! fields {
    (text { $($t:literal => $tf:ident,)* } own { $($b:literal => { $($bf:tt)+ },)* }) => {
        /// The longhands with a field in the computed style.
        pub(crate) const NAMES: &[&str] = &[$($t,)* $($b,)*];

        fn copy_field(dst: &mut ComputedStyle, src: &ComputedStyle, name: &str) -> Option<bool> {
            Some(match name {
                $($t => { dst.text_mut().$tf = src.text.$tf.clone(); true })*
                $($b => { dst.$($bf)+ = src.$($bf)+.clone(); false })*
                _ => return None,
            })
        }
        fn same_field(a: &ComputedStyle, b: &ComputedStyle, name: &str) -> Option<bool> {
            Some(match name {
                $($t => a.text.$tf == b.text.$tf,)*
                $($b => a.$($bf)+ == b.$($bf)+,)*
                _ => return None,
            })
        }
    };
}
fields! {
    text {
        "color" => color, "font-family" => font_family, "font-size" => font_size, "font-weight" => font_weight,
        "font-style" => italic, "line-height" => line_height, "text-align" => text_align,
        "text-indent" => text_indent, "text-transform" => text_transform, "white-space" => white_space,
        "overflow-wrap" => overflow_wrap, "word-break" => word_break, "line-break" => line_break, "hyphens" => hyphens,
        "text-wrap-style" => wrap_style, "tab-size" => tab_size, "direction" => rtl, "writing-mode" => writing_mode, "text-orientation" => text_orientation, "letter-spacing" => letter_spacing, "word-spacing" => word_spacing,
        "list-style-type" => list_style_type, "list-style-position" => list_style_inside,
        "visibility" => visible, "cursor" => cursor, "pointer-events" => pointer_events,
        "border-collapse" => border_collapse, "border-spacing" => border_spacing,
        "caption-side" => caption_bottom,
        "fill" => fill, "stroke" => stroke, "stroke-width" => stroke_width, "fill-opacity" => fill_opacity,
        "stroke-opacity" => stroke_opacity, "fill-rule" => fill_even_odd, "stroke-linejoin" => stroke_join,
        "accent-color" => accent_color, "user-select" => no_select, "scrollbar-color" => scrollbar_color, "text-shadow" => shadow, "quotes" => quotes, "color-scheme" => dark,
    }
    own {
        "display" => { display }, "position" => { position }, "float" => { float }, "clear" => { clear },
        "overflow-x" => { overflow_x }, "overflow-y" => { overflow_y }, "scrollbar-width" => { scrollbar_width },
        "top" => { inset[0] }, "right" => { inset[1] }, "bottom" => { inset[2] }, "left" => { inset[3] },
        "z-index" => { z_index }, "width" => { width }, "height" => { height }, "min-width" => { min_width },
        "min-height" => { min_height }, "max-width" => { max_width }, "max-height" => { max_height },
        "aspect-ratio" => { aspect_ratio }, "box-sizing" => { border_box },
        "margin-top" => { margin[0] }, "margin-right" => { margin[1] },
        "margin-bottom" => { margin[2] }, "margin-left" => { margin[3] },
        "padding-top" => { padding[0] }, "padding-right" => { padding[1] },
        "padding-bottom" => { padding[2] }, "padding-left" => { padding[3] },
        "border-top-width" => { border_width[0] }, "border-right-width" => { border_width[1] },
        "border-bottom-width" => { border_width[2] }, "border-left-width" => { border_width[3] },
        "border-top-style" => { border_style[0] }, "border-right-style" => { border_style[1] },
        "border-bottom-style" => { border_style[2] }, "border-left-style" => { border_style[3] },
        "border-top-color" => { border_color[0] }, "border-right-color" => { border_color[1] },
        "border-bottom-color" => { border_color[2] }, "border-left-color" => { border_color[3] },
        "border-top-left-radius" => { border_radius[0] }, "border-top-right-radius" => { border_radius[1] },
        "border-bottom-right-radius" => { border_radius[2] }, "border-bottom-left-radius" => { border_radius[3] },
        "outline-width" => { outline_width }, "outline-style" => { outline_style }, "outline-color" => { outline_color }, "outline-offset" => { outline_offset }, "opacity" => { opacity },
        "box-shadow" => { box_shadow }, "transform" => { transform },
        "background-color" => { background_color }, "background-image" => { background.image },
        "background-position" => { background.position }, "background-size" => { background.size },
        "background-repeat" => { background.repeat }, "background-origin" => { background.origin },
        "background-clip" => { background.clip }, "background-attachment" => { background.fixed },
        "mask-image" => { mask.image }, "mask-position" => { mask.position }, "mask-size" => { mask.size },
        "mask-repeat" => { mask.repeat }, "mask-origin" => { mask.origin }, "mask-clip" => { mask.clip },
        "vertical-align" => { vertical_align }, "unicode-bidi" => { unicode_bidi }, "transform-origin" => { transform_origin },
        "translate" => { translate }, "rotate" => { rotate }, "scale" => { scale },
        "counter-reset" => { counter_reset }, "counter-increment" => { counter_increment },
        "counter-set" => { counter_set },
        "text-decoration-line" => { text_decoration }, "text-decoration-color" => { text_decoration_color },
        "-webkit-line-clamp" => { line_clamp }, "-webkit-box-orient" => { legacy_box_vertical },
        "text-overflow" => { text_overflow }, "content" => { content }, "object-fit" => { object_fit },
        "appearance" => { appearance },
        "table-layout" => { table_layout_fixed }, "flex-direction" => { flex_direction },
        "flex-wrap" => { flex_wrap }, "flex-grow" => { flex_grow }, "flex-shrink" => { flex_shrink },
        "flex-basis" => { flex_basis }, "order" => { order }, "justify-content" => { justify_content },
        "align-items" => { align_items }, "align-content" => { align_content }, "align-self" => { align_self },
        "justify-items" => { justify_items }, "justify-self" => { justify_self }, "row-gap" => { row_gap },
        "column-gap" => { column_gap }, "grid-template-columns" => { grid_columns },
        "grid-template-rows" => { grid_rows }, "grid-template-areas" => { grid_areas },
        "grid-auto-columns" => { grid_auto_columns }, "grid-auto-rows" => { grid_auto_rows },
        "grid-auto-flow" => { grid_auto_flow }, "grid-row-start" => { grid_placement[0] },
        "grid-column-start" => { grid_placement[1] }, "grid-row-end" => { grid_placement[2] },
        "grid-column-end" => { grid_placement[3] },
    }
}

thread_local!(static ASKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
/// Whether an element has ever taken over a property that is not inherited by itself.
pub(crate) fn asked_parent() -> bool {
    ASKED.get()
}
/// Applies `inherit`, `initial`, `unset` and `revert`. `revert` behaves like
/// `unset`: rolling back to the UA origin is not implemented.
fn apply_wide_keyword(s: &mut ComputedStyle, name: &str, kw: &str, ctx: &ApplyContext) -> Option<()> {
    if kw == "inherit" && ["width", "height", "min-", "max-", "margin", "padding", "inset", "left", "right", "top", "bottom", "inline-size", "block-size", "opacity", "transform", "background", "all"].iter().any(|p| name.starts_with(p)) {
        ASKED.set(true);
    }
    if name == "all" {
        let from = match kw {
            "initial" => ComputedStyle::default(),
            "inherit" => ctx.parent.clone(),
            _ => ComputedStyle::inherit_from(ctx.parent),
        };
        let old = std::mem::replace(s, from);
        s.text_mut().vars = old.text.vars.clone();
        // The two that text itself decides about stay.
        copy(s, &old, "direction");
        copy(s, &old, "unicode-bidi");
        return Some(());
    }
    if let Some(l) = longhands(name).filter(|_| name != "border-spacing") {
        for n in l {
            apply_wide_keyword(s, n, kw, ctx)?;
        }
        return Some(());
    }
    let initial = ComputedStyle::default();
    let Some(inherits) = copy(s, &initial, name) else { return crate::raw::apply_wide(s, name, kw, ctx) };
    if kw == "inherit" || (kw != "initial" && inherits) {
        copy(s, ctx.parent, name);
    } else if name == "color" && s.text.dark {
        s.text_mut().color = crate::values::Color::WHITE;
    }
    Some(())
}

/// The name of a flow-relative property as it is for the element, if
/// `canonical_name` does not know it.
fn real_name(s: &ComputedStyle, name: &str) -> Option<String> {
    let course = s.text.course();
    let kept = !course.is_usual() || ["contain-intrinsic-", "over", "scroll-", "corner-"].iter().any(|p| name.starts_with(p));
    if kept { course.physical(name) } else { None }
}

/// Applies one declaration. Returns `None`, leaving the style unchanged, if the
/// property is unknown or the value is invalid.
pub fn apply(s: &mut ComputedStyle, name: &str, value: &[Token], ctx: &ApplyContext) -> Option<()> {
    let real = real_name(s, name);
    let name = real.as_deref().unwrap_or(name);
    // The two parts of `border-spacing`.
    if matches!(name, "-webkit-border-horizontal-spacing" | "-webkit-border-vertical-spacing") {
        let old = s.text.border_spacing;
        apply(s, "border-spacing", value, ctx)?;
        let new = s.text.border_spacing;
        s.text_mut().border_spacing = if name.contains("horizontal") { (new.0, old.1) } else { (old.0, new.1) };
        return Some(());
    }
    if matches!(name, "text-decoration" | "font-variant" | "font-synthesis") {
        crate::raw::store(s, name, value, ctx)?;
        return Some(());
    }
    let done = apply_known(s, name, value, ctx);
    if let Some(k) = WORDED.iter().find(|k| **k == name).filter(|_| done.is_some() && !crate::cssom::is_wide(value)) {
        let mut said: Option<Vec<Token>> = has_more_to_say(k, value).then(|| value.to_vec());
        if *k == "font-style" && value.len() > 1 {
            let mut c = Cur::new(&value[1..], units_for(s, name, value, ctx));
            while c.eat(&Token::Whitespace) {}
            let v = c.angle()?.clamp(-90.0, 90.0);
            s.text_mut().italic = v != 0.0;
            said = (v != 0.0).then(|| crate::tokenizer::tokenize(&format!("oblique {}deg", crate::cssom::num(v))));
        }
        s.set_raw(k, said.map(Rc::from));
    }
    if done.is_some() && matches!(name, "background-color" | "background" | "all") {
        // Colours made of `currentcolor` are made again where they are inherited.
        let own = ctx.parent.raw("background-color").filter(|_| matches!(value, [Token::Ident(k)] if k.eq_ignore_ascii_case("inherit"))).cloned();
        let mixed = name == "background-color" && value.len() > 3 && value.iter().any(|t| t.is_ident("currentcolor"));
        if let Some(v) = &own {
            apply_known(s, "background-color", v, ctx);
        }
        let said = own.or_else(|| mixed.then(|| value.into()));
        if said.is_some() || s.raw("background-color").is_some() {
            s.set_raw("background-color", said);
        }
    }
    let mut plain = done.is_some() && matches!(value, [Token::Ident(k)] if k.eq_ignore_ascii_case("inherit"));
    plain = plain || is_known(name);
    if plain { done } else { done.or_else(|| crate::raw::store(s, name, value, ctx)) }
}

/// What the units in a value stand for.
pub(crate) fn units_for(s: &ComputedStyle, name: &str, value: &[Token], ctx: &ApplyContext) -> Units {
    // Font-relative units in what makes the font refer to the parent.
    let of = if name.starts_with("font") { &ctx.parent.text } else { &s.text };
    // So do lines in the height of lines.
    let lines = if name == "line-height" { &ctx.parent.text } else { of };
    let sizes = if value.iter().any(|t| matches!(t, Token::Dimension(_, u) if is_font_unit(u))) {
        ctx.fonts.sizes(of)
    } else {
        FontSizes::fallback(of.font_size)
    };
    Units {
        em: of.font_size,
        font: sizes,
        rem: if ctx.is_root && !name.starts_with("font") { s.text.font_size } else { ctx.root_font_size },
        line_height: match lines.line_height {
            LineHeight::Normal if name == "line-height" => ctx.fonts.sizes(lines).line,
            LineHeight::Normal => sizes.line,
            LineHeight::Number(n) => n * lines.font_size,
            LineHeight::Px(p) => p,
        },
        // `light-dark()` follows the element's own colour scheme.
        viewport: Viewport { dark: s.text.dark, vertical: s.is_vertical(), ..ctx.viewport },
        sibling: ctx.sibling,
        current: if name == "color" { ctx.parent.text.color } else { s.text.color },
        accent: if name == "accent-color" { ctx.parent.text.accent_color } else { s.text.accent_color },
    }
}

fn apply_known(s: &mut ComputedStyle, name: &str, value: &[Token], ctx: &ApplyContext) -> Option<()> {
    let name = canonical_name(name);
    if let [Token::Ident(kw)] = value {
        let kw = kw.to_ascii_lowercase();
        if matches!(kw.as_str(), "inherit" | "initial" | "unset" | "revert" | "revert-layer" | "revert-rule") {
            return apply_wide_keyword(s, name, &kw, ctx);
        }
    }
    let units = units_for(s, name, value, ctx);
    let mut c = Cur::new(value, units);
    let c = &mut c;

    let course = s.text.course();
    let ([start, end], [before, after]) = (course.inline_sides(), course.block_sides());
    macro_rules! set {
        ($field:expr, $v:expr) => {{
            let v = $v;
            c.done().then(|| $field = v)
        }};
    }
    macro_rules! keyword {
        ($field:expr, $ty:ident) => {
            set!($field, $ty::from_keyword(&c.ident()?)?)
        };
    }

    match name {
        // ---- box model ---------------------------------------------------
        "margin" => set!(s.margin, sides(c, margin)?),
        "margin-inline" => pair(c, margin).map(|(a, b)| (s.margin[start], s.margin[end]) = (a, b)),
        "margin-block" => pair(c, margin).map(|(a, b)| (s.margin[before], s.margin[after]) = (a, b)),
        "margin-top" => set!(s.margin[TOP], margin(c)?),
        "margin-right" => set!(s.margin[RIGHT], margin(c)?),
        "margin-bottom" => set!(s.margin[BOTTOM], margin(c)?),
        "margin-left" => set!(s.margin[LEFT], margin(c)?),
        "padding" => set!(s.padding, sides(c, Cur::lp)?),
        "padding-inline" => pair(c, Cur::lp).map(|(a, b)| (s.padding[start], s.padding[end]) = (a, b)),
        "padding-block" => pair(c, Cur::lp).map(|(a, b)| (s.padding[before], s.padding[after]) = (a, b)),
        "padding-top" => set!(s.padding[TOP], c.lp()?),
        "padding-right" => set!(s.padding[RIGHT], c.lp()?),
        "padding-bottom" => set!(s.padding[BOTTOM], c.lp()?),
        "padding-left" => set!(s.padding[LEFT], c.lp()?),
        "inset" => set!(s.inset, sides(c, margin)?),
        "inset-inline" => pair(c, margin).map(|(a, b)| (s.inset[start], s.inset[end]) = (a, b)),
        "inset-block" => pair(c, margin).map(|(a, b)| (s.inset[before], s.inset[after]) = (a, b)),
        "top" => set!(s.inset[TOP], margin(c)?),
        "right" => set!(s.inset[RIGHT], margin(c)?),
        "bottom" => set!(s.inset[BOTTOM], margin(c)?),
        "left" => set!(s.inset[LEFT], margin(c)?),
        "width" => set!(s.width, sizing(c, false)?),
        "height" => set!(s.height, sizing(c, false)?),
        "min-width" => set!(s.min_width, sizing(c, false)?),
        "min-height" => set!(s.min_height, sizing(c, false)?),
        "max-width" => set!(s.max_width, sizing(c, false).filter(|z| !matches!(z, Size::Calc(c) if c.is_auto()))?),
        "max-height" => set!(s.max_height, sizing(c, false).filter(|z| !matches!(z, Size::Calc(c) if c.is_auto()))?),
        "aspect-ratio" => {
            let auto = c.eat_ident("auto");
            let ratio = match c.number() {
                Some(w) => {
                    let h = if c.eat(&Token::Delim('/')) { c.number()? } else { 1.0 };
                    s.aspect_parts = (w.max(0.0), h.max(0.0));
                    (w > 0.0 && h > 0.0).then_some(w / h)
                }
                None if auto => {
                    s.aspect_parts = (-1.0, -1.0);
                    None
                }
                None => return None,
            };
            let auto = c.eat_ident("auto") || auto;
            s.aspect_auto = auto;
            set!(s.aspect_ratio, ratio)
        }
        "box-sizing" => set!(
            s.border_box,
            match c.ident()?.as_str() {
                "border-box" => true,
                "content-box" => false,
                _ => return None,
            }
        ),

        // ---- borders -----------------------------------------------------
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let (w, st, col) = border(c)?;
            let range = match name {
                "border-top" => TOP..TOP + 1,
                "border-right" => RIGHT..RIGHT + 1,
                "border-bottom" => BOTTOM..BOTTOM + 1,
                "border-left" => LEFT..LEFT + 1,
                _ => 0..4,
            };
            for i in range {
                (s.border_width[i], s.border_style[i], s.border_color[i]) = (w, st, col);
            }
            if name == "border" && !s.raw.is_empty() {
                for l in ["source", "slice", "width", "outset", "repeat"] {
                    s.set_raw(crate::cssom::info(&format!("border-image-{l}"))?.name, None);
                }
            }
            Some(())
        }
        "border-inline" | "border-block" => {
            let (w, st, col) = border(c)?;
            for i in if name == "border-inline" { [start, end] } else { [before, after] } {
                (s.border_width[i], s.border_style[i], s.border_color[i]) = (w, st, col);
            }
            Some(())
        }
        "border-block-width" | "border-inline-width" => {
            let pair = pair(c, line_width)?;
            let (a, b) = if name == "border-block-width" { (before, after) } else { (start, end) };
            (s.border_width[a], s.border_width[b]) = pair;
            Some(())
        }
        "border-block-style" | "border-inline-style" => {
            let pair = pair(c, border_style)?;
            let (a, b) = if name == "border-block-style" { (before, after) } else { (start, end) };
            (s.border_style[a], s.border_style[b]) = pair;
            Some(())
        }
        "border-block-color" | "border-inline-color" => {
            let pair = pair(c, Cur::color)?;
            let (a, b) = if name == "border-block-color" { (before, after) } else { (start, end) };
            (s.border_color[a], s.border_color[b]) = pair;
            Some(())
        }
        "border-width" => set!(s.border_width, sides(c, line_width)?),
        "border-style" => set!(s.border_style, sides(c, border_style)?),
        "border-color" => set!(s.border_color, sides(c, Cur::color)?),
        "border-top-width" => set!(s.border_width[TOP], line_width(c)?),
        "border-right-width" => set!(s.border_width[RIGHT], line_width(c)?),
        "border-bottom-width" => set!(s.border_width[BOTTOM], line_width(c)?),
        "border-left-width" => set!(s.border_width[LEFT], line_width(c)?),
        "border-top-style" => set!(s.border_style[TOP], border_style(c)?),
        "border-right-style" => set!(s.border_style[RIGHT], border_style(c)?),
        "border-bottom-style" => set!(s.border_style[BOTTOM], border_style(c)?),
        "border-left-style" => set!(s.border_style[LEFT], border_style(c)?),
        "border-top-color" => set!(s.border_color[TOP], c.color()?),
        "border-right-color" => set!(s.border_color[RIGHT], c.color()?),
        "border-bottom-color" => set!(s.border_color[BOTTOM], c.color()?),
        "border-left-color" => set!(s.border_color[LEFT], c.color()?),
        "border-radius" => set!(s.border_radius, crate::effects::round_corners(c)?),
        "border-top-left-radius" => radius(c).map(|r| s.border_radius[0] = r),
        "border-top-right-radius" => radius(c).map(|r| s.border_radius[1] = r),
        "border-bottom-right-radius" => radius(c).map(|r| s.border_radius[2] = r),
        "border-bottom-left-radius" => radius(c).map(|r| s.border_radius[3] = r),
        "outline" => {
            let (mut w, mut st, mut col) = (None, None, None);
            while !c.done() {
                if w.is_none() && { w = line_width(c); w.is_some() } || st.is_none() && { st = outline_style(c); st.is_some() } || col.is_none() && c.eat_ident("auto") {
                    continue;
                }
                if col.is_some() {
                    return None;
                }
                col = Some(c.color()?);
            }
            s.outline_width = w.unwrap_or(3.0);
            s.outline_style = st.unwrap_or(Some(BorderStyle::None));
            set!(s.outline_color, col.flatten())
        }
        "outline-width" => set!(s.outline_width, line_width(c)?),
        "outline-style" => set!(s.outline_style, outline_style(c)?),
        "outline-color" => set!(s.outline_color, if c.eat_ident("auto") { None } else { c.color()? }),
        "outline-offset" => set!(s.outline_offset, c.length()?),
        "box-shadow" | "-webkit-box-shadow" => {
            if c.eat_ident("none") {
                return set!(s.box_shadow, Rc::new([]));
            }
            s.box_shadow = comma_list(value, units, shadow)?;
            Some(())
        }

        // ---- positioning and formatting -----------------------------------
        "display" => {
            let legacy = matches!(value, [Token::Ident(k)] if k.to_ascii_lowercase().contains("-box"));
            // What is a list item besides something else is only known from the words.
            let words: Vec<&Token> = value.iter().filter(|t| **t != Token::Whitespace).collect();
            let is = |w: &str| words.iter().any(|t| t.is_ident(w));
            let also = words.len() > 1 && is("list-item");
            let of = if also {
                let known = words.iter().all(|t| ["list-item", "block", "inline", "flow", "flow-root"].iter().any(|w| t.is_ident(w)));
                if !known || is("block") && is("inline") || is("flow") && is("flow-root") || (1..words.len()).any(|i| words[..i].contains(&words[i])) {
                    return None;
                }
                while c.bump().is_some() {}
                match (is("inline"), is("flow-root")) {
                    (true, true) => Display::InlineBlock,
                    (true, false) => Display::Inline,
                    (false, true) => Display::FlowRoot,
                    _ => Display::ListItem,
                }
            } else {
                match display(c)? {
                    // Only elements of MathML are laid out like formulas.
                    d @ (Display::Math | Display::InlineMath) if !ctx.element.and_then(|(doc, n)| doc.element(n)).is_some_and(|e| e.ns == rustium_dom::Namespace::MathMl) => {
                        if d == Display::Math { Display::Block } else { Display::Inline }
                    }
                    d => d,
                }
            };
            set!(s.display, of)?;
            s.also_item = also && of != Display::ListItem;
            s.legacy_box = legacy;
            Some(())
        }
        "-webkit-line-clamp" => {
            let n = if c.eat_ident("none") { None } else { Some(c.number().filter(|n| *n >= 1.0)? as u32) };
            set!(s.line_clamp, n)
        }
        "-webkit-box-orient" => {
            set!(s.legacy_box_vertical, matches!(c.ident()?.as_str(), "vertical" | "block-axis"))
        }
        "-webkit-box-flex" => {
            let n = c.number().filter(|n| *n >= 0.0)?;
            (s.flex_grow, s.flex_shrink) = (n, n.min(1.0));
            Some(())
        }
        "position" => keyword!(s.position, Position),
        "float" => keyword!(s.float, Float),
        "clear" => keyword!(s.clear, Clear),
        "overflow" => {
            let x = Overflow::from_keyword(&c.ident()?)?;
            let y = if c.done() { x } else { Overflow::from_keyword(&c.ident()?)? };
            (s.overflow_x, s.overflow_y) = (x, y);
            Some(())
        }
        "user-select" => {
            let v = c.ident()?;
            if !matches!(&*v.to_ascii_lowercase(), "none" | "auto" | "text" | "all" | "contain") {
                return None;
            }
            let v = v.to_ascii_lowercase();
            let plain = !matches!(&*v, "text" | "all");
            c.done().then(|| {
                if v == "auto" {
                    s.text_mut().no_select = ctx.parent.text.no_select;
                    return s.set_raw("user-select", ctx.parent.raw("user-select").cloned());
                }
                s.text_mut().no_select = v == "none";
                s.set_raw("user-select", (!plain).then(|| [Token::Ident(v.into())].into()));
            })
        }
        "scrollbar-width" => keyword!(s.scrollbar_width, ScrollbarWidth),
        "scrollbar-color" => {
            let v = if c.eat_ident("auto") { None } else { Some((c.color()?.unwrap_or(s.text.color), c.color()?.unwrap_or(s.text.color))) };
            set!(s.text_mut().scrollbar_color, v)
        }
        "overflow-x" => keyword!(s.overflow_x, Overflow),
        "overflow-y" => keyword!(s.overflow_y, Overflow),
        "z-index" => set!(s.z_index, if c.eat_ident("auto") { None } else { Some(c.integer()?) }),
        "opacity" => {
            let v = match c.calc_value()? {
                Calc::Num(n) => n,
                // Only percentages are meant.
                Calc::Len(l) if l.has_pct() && l.resolve(0.0) == 0.0 => l.resolve(1.0),
                _ => return None,
            };
            set!(s.opacity, v.clamp(0.0, 1.0))
        }
        "visibility" => {
            let v = c.ident()?;
            let v = (v.eq_ignore_ascii_case("visible"), v.eq_ignore_ascii_case("collapse"));
            set!((s.text_mut().visible, s.text_mut().collapsed), v)
        }
        "cursor" => {
            // Custom cursor images fall through to the final keyword.
            let kw = value.iter().rev().find_map(|t| if let Token::Ident(i) = t { Some(i) } else { None })?;
            s.text_mut().cursor = Cursor::from_keyword(&kw.to_ascii_lowercase()).unwrap_or(Cursor::Default);
            Some(())
        }
        "fill" => set!(s.text_mut().fill, svg_paint(c)?),
        "stroke" => set!(s.text_mut().stroke, svg_paint(c)?),
        "stroke-width" => {
            let v = c.attempt(|c| c.lp()).or_else(|| c.number().map(crate::values::Lp::px))?;
            let t = s.text_mut();
            (t.stroke_width, t.stroke_part) = (v.resolve(0.0), v.resolve(1.0) - v.resolve(0.0));
            Some(())
        }
        "fill-opacity" | "stroke-opacity" => {
            let v = match c.calc_value()? {
                Calc::Num(n) => n,
                Calc::Len(l) => l.resolve(1.0),
                _ => return None,
            };
            let t = s.text_mut();
            *(if name == "fill-opacity" { &mut t.fill_opacity } else { &mut t.stroke_opacity }) = v.clamp(0.0, 1.0);
            Some(())
        }
        "fill-rule" => set!(s.text_mut().fill_even_odd, c.ident()? == "evenodd"),
        "stroke-linejoin" => {
            let join = match c.ident()?.as_str() {
                "round" => LineJoin::Round,
                "bevel" => LineJoin::Bevel,
                "miter" => LineJoin::Miter,
                _ => return None,
            };
            set!(s.text_mut().stroke_join, join)
        },
        "stroke-linecap" => {
            let kw = c.ident()?;
            s.text_mut().stroke_round_cap = kw == "round";
            s.text_mut().stroke_square_cap = kw == "square";
            Some(())
        }
        "pointer-events" => {
            let kw = c.ident()?.to_ascii_lowercase();
            set!(s.text_mut().pointer_events, PointerEvents::ALL.iter().find(|p| p.0 == kw)?.1)
        },
        "vertical-align" => {
            let v = match c.lp() {
                Some(l) => VerticalAlign::Length(l),
                None => match c.ident()?.as_str() {
                    "baseline" => VerticalAlign::Baseline,
                    "top" => VerticalAlign::Top,
                    "middle" => VerticalAlign::Middle,
                    "bottom" => VerticalAlign::Bottom,
                    "text-top" => VerticalAlign::TextTop,
                    "text-bottom" => VerticalAlign::TextBottom,
                    "-webkit-baseline-middle" => VerticalAlign::BaselineMiddle,
                    "sub" => VerticalAlign::Sub,
                    "super" => VerticalAlign::Super,
                    _ => return None,
                },
            };
            s.set_raw("baseline-source", None);
            set!(s.vertical_align, v)
        }
        "object-fit" => keyword!(s.object_fit, ObjectFit),
        "appearance" => {
            let word = c.ident()?;
            let own = matches!(word.as_str(), "none" | "auto" | "base-select") || word.starts_with('-');
            s.set_raw("appearance", (!own).then(|| Rc::from([Token::Ident(word.as_str().into())])));
            let v = match word.as_str() {
                "none" => Appearance::None,
                "base-select" => Appearance::Base,
                // These keep the element's own look.
                "auto" | "menulist" | "menulist-button" | "checkbox" | "radio" | "listbox" | "meter"
                | "progress-bar" | "searchfield" | "textarea" | "textfield" | "button" => s.own_look,
                own => {
                    s.own_look = match own {
                        "-rustium-textfield" => Appearance::TextField,
                        "-rustium-button" => Appearance::Button,
                        "-rustium-select" => Appearance::Select,
                        "-rustium-listbox" => Appearance::ListBox,
                        "-rustium-checkbox" => Appearance::Checkbox,
                        "-rustium-radio" => Appearance::Radio,
                        "-rustium-range" => Appearance::Range,
                        "-rustium-progress" => Appearance::Progress,
                        "-rustium-meter" => Appearance::Meter,
                        "-rustium-color" => Appearance::Color,
                        _ => return None,
                    };
                    s.own_look
                }
            };
            set!(s.appearance, v)
        }
        "accent-color" => {
            let v = if c.eat_ident("auto") { None } else { Some(c.color()?.unwrap_or(s.text.color)) };
            set!(s.text_mut().accent_color, v)
        }
        "transform" => {
            if c.eat_ident("none") {
                return set!(s.transform, Rc::new([]));
            }
            let mut out = Vec::new();
            while !c.done() {
                transform(c, &mut out)?;
            }
            s.transform = out.into();
            Some(())
        }
        "transform-origin" => {
            // Two lengths leave a third to be the depth.
            let two = c.attempt(|c| Some((c.lp()?, c.lp()?)));
            let v = match two {
                Some(v) => v,
                None => match c.attempt(two_words) {
                    Some(v) => v,
                    None => position(c)?,
                },
            };
            let depth = c.length().unwrap_or(0.0);
            c.done().then(|| (s.transform_origin, s.transform_depth) = (v, depth))
        }
        "translate" => {
            let v = if c.eat_ident("none") {
                None
            } else {
                let x = c.lp()?;
                let y = c.lp().unwrap_or(Lp::ZERO);
                Some((x, y, c.length().unwrap_or(0.0)))
            };
            set!(s.translate, v)
        }
        "rotate" => {
            let v = if c.eat_ident("none") {
                None
            } else {
                let bare = |c: &Cur| matches!(c.peek(), Some(Token::Number(n)) if *n != 0.0);
                let axis = |c: &mut Cur| {
                    c.attempt(|c| match c.ident()?.as_str() {
                        "x" => Some([1.0, 0.0, 0.0]),
                        "y" => Some([0.0, 1.0, 0.0]),
                        "z" => Some([0.0, 0.0, 1.0]),
                        _ => None,
                    })
                    .or_else(|| c.attempt(|c| Some([c.number()?, c.number()?, c.number()?])))
                };
                let before = axis(c);
                if bare(c) {
                    return None;
                }
                let angle = c.angle()?;
                let [x, y, z] = before.or_else(|| axis(c)).unwrap_or([0.0, 0.0, 1.0]);
                Some([x, y, z, angle])
            };
            set!(s.rotate, v)
        }
        "scale" => {
            let v = if c.eat_ident("none") {
                None
            } else {
                let x = factor(c)?;
                let y = factor(c).unwrap_or(x);
                Some([x, y, factor(c).unwrap_or(1.0)])
            };
            set!(s.scale, v)
        }

        // ---- text --------------------------------------------------------
        "color" => {
            let col = c.color()?.unwrap_or(ctx.parent.text.color);
            set!(s.text_mut().color, col)
        }
        "font" => {
            font(s, c, ctx)?;
            const OTHERS: [&str; 4] = ["font-language-override", "font-optical-sizing", "font-size-adjust", "font-variant-emoji"];
            for k in WORDED.iter().filter(|k| k.starts_with("font-")).chain(&OTHERS) {
                s.set_raw(k, None);
            }
            if let Some(i) = value.iter().position(|t| t.is_ident("oblique")) {
                let rest = crate::parser::trim(&value[i + 1..]);
                let mut c = Cur::new(rest, units_for(s, name, value, ctx));
                match c.angle().filter(|_| !matches!(rest[0], Token::Number(_))) {
                    Some(_) => drop(apply(s, "font-style", &[&value[i..i + 1], &[Token::Whitespace], &rest[..c.i]].concat(), ctx)),
                    None => s.set_raw("font-style", Some([Token::Ident("oblique".into())].into())),
                }
            }
            Some(())
        }
        "font-variant" => {
            let mut o = FontOptions { variants: Vec::new(), ..(*s.text.font_options).clone() };
            o.small_caps = SmallCaps::None;
            if !c.eat_ident("normal") {
                font_variants(c, &mut o)?;
            }
            set_font_options(s, c, o)
        }
        "font-variant-caps" => {
            let small_caps = SmallCaps::from_keyword(&c.ident()?)?;
            let o = FontOptions { small_caps, ..(*s.text.font_options).clone() };
            set_font_options(s, c, o)
        }
        "font-variant-ligatures" | "font-variant-numeric" | "font-variant-east-asian" | "font-variant-position"
        | "font-variant-alternates" => {
            let mut o = (*s.text.font_options).clone();
            // Drop what the same property turned on before.
            let own = own_variants(name);
            o.variants.retain(|v| !own.contains(&&v.0));
            if !c.eat_ident("normal") {
                font_variants(c, &mut o)?;
            }
            set_font_options(s, c, o)
        }
        "font-kerning" => {
            let kerning = Kerning::from_keyword(&c.ident()?)?;
            let o = FontOptions { kerning, ..(*s.text.font_options).clone() };
            set_font_options(s, c, o)
        }
        "font-width" => {
            let stretch = font_stretch(c)?;
            let o = FontOptions { stretch, ..(*s.text.font_options).clone() };
            set_font_options(s, c, o)
        }
        "font-feature-settings" => {
            let features = feature_settings(c)?;
            let o = FontOptions { features, ..(*s.text.font_options).clone() };
            set_font_options(s, c, o)
        }
        "font-variation-settings" => {
            let variations = variation_settings(c)?;
            let o = FontOptions { variations, ..(*s.text.font_options).clone() };
            set_font_options(s, c, o)
        }
        "font-family" => {
            let f = crate::fonts::families(value)?;
            s.text_mut().font_family = f;
            Some(())
        }
        "font-size" => {
            if c.eat_ident("math") {
                let p = &ctx.parent.text;
                let k = math_scale(depth(ctx.parent), depth(s), ctx.fonts.script_scales(p));
                let origin = if k == 1.0 { p.size_origin } else { SizeOrigin::Relative };
                return set!((s.text_mut().font_size, s.text_mut().size_origin), (p.font_size * k, origin));
            }
            let v = font_size(c, ctx.parent)?;
            set!((s.text_mut().font_size, s.text_mut().size_origin), v)
        }
        "font-weight" => {
            let v = font_weight(c, ctx.parent)?;
            set!(s.text_mut().font_weight, v)
        }
        "font-style" => {
            s.text_mut().italic = match c.ident()?.as_str() {
                "normal" => false,
                "italic" | "oblique" => true,
                _ => return None,
            };
            Some(())
        }
        "line-height" => {
            let v = line_height(c)?;
            set!(s.text_mut().line_height, v)
        }
        "writing-mode" => {
            let v = WritingMode::from_keyword(&c.ident()?)?;
            set!(s.text_mut().writing_mode, v)
        }
        "text-orientation" => {
            let v = TextOrientation::from_keyword(&c.ident()?)?;
            set!(s.text_mut().text_orientation, v)
        }
        "text-align" => {
            let kw = c.ident()?;
            let v = match kw.as_str() {
                // There is nothing around the root.
                "match-parent" if ctx.element.is_some_and(|(doc, n)| doc.document_element() == Some(n)) => TextAlign::Start,
                "match-parent" => match (ctx.parent.text.text_align, ctx.parent.text.rtl) {
                    (TextAlign::Start, false) | (TextAlign::End, true) => TextAlign::Left,
                    (TextAlign::Start, true) | (TextAlign::End, false) => TextAlign::Right,
                    (a, _) => a,
                },
                // In headers, where nothing else is wanted for the row.
                "-rustium-center" if ctx.parent.text.text_align == TextAlign::Start => TextAlign::Center,
                "-rustium-center" => ctx.parent.text.text_align,
                k => TextAlign::from_keyword(k)?,
            };
            set!(s.text_mut().text_align, v)
        }
        "text-indent" => {
            let (mut by, mut hanging, mut each_line) = (None, false, false);
            while !c.done() {
                if !hanging && c.eat_ident("hanging") {
                    hanging = true;
                } else if !each_line && c.eat_ident("each-line") {
                    each_line = true;
                } else if by.is_none() {
                    by = Some(c.lp()?);
                } else {
                    return None;
                }
            }
            set!(s.text_mut().text_indent, TextIndent { by: by?, hanging, each_line, later: false })
        }
        "text-transform" => {
            let mut v = TextTransform::default();
            let mut first = true;
            while first || !c.done() {
                let k = c.ident()?;
                match k.as_str() {
                    "none" | "math-auto" if first && c.done() => v.math = k == "math-auto",
                    "full-width" if !v.full_width => v.full_width = true,
                    "full-size-kana" if !v.full_size_kana => v.full_size_kana = true,
                    "none" => return None,
                    _ if v.case == Case::None => v.case = Case::from_keyword(&k)?,
                    _ => return None,
                }
                first = false;
            }
            set!(s.text_mut().text_transform, v)
        }
        "text-decoration" | "text-decoration-line" => {
            let mut lines = DecorationLines::default();
            let mut color = None;
            while !c.done() {
                if let Some(col) = c.color() {
                    color = col;
                    continue;
                }
                if c.length().is_some() {
                    continue;
                }
                match c.ident()?.as_str() {
                    "underline" => lines.underline = true,
                    "overline" => lines.overline = true,
                    "line-through" => lines.line_through = true,
                    "none" | "blink" | "solid" | "double" | "dotted" | "dashed" | "wavy" | "auto" | "from-font" => {}
                    _ => return None,
                }
            }
            s.text_decoration = lines;
            if name == "text-decoration" {
                s.text_decoration_color = color;
            }
            Some(())
        }
        "text-decoration-color" => set!(s.text_decoration_color, c.color()?),
        "text-overflow" => {
            if let Some(Token::String(t)) = c.peek() {
                let t = TextOverflow::Text((**t).into());
                c.bump();
                return set!(s.text_overflow, t);
            }
            set!(s.text_overflow, match c.ident()?.as_str() {
                "ellipsis" => TextOverflow::Ellipsis,
                "clip" => TextOverflow::Clip,
                _ => return None,
            })
        }
        "white-space" => {
            let (collapse, nowrap) = white_space(&crate::cssom::token_text(value))?;
            s.text_mut().white_space = WhiteSpace::of(collapse, nowrap);
            Some(())
        }
        "white-space-collapse" => {
            let k = c.ident()?;
            let v = WhiteSpace::of(&k, s.text.white_space.parts().1);
            set!(s.text_mut().white_space, v)
        }
        "overflow-wrap" => {
            let v = OverflowWrap::from_keyword(&c.ident()?)?;
            set!(s.text_mut().overflow_wrap, v)
        }
        "word-break" => {
            let v = WordBreak::from_keyword(&c.ident()?)?;
            set!(s.text_mut().word_break, v)
        }
        "line-break" => {
            let v = LineBreak::from_keyword(&c.ident()?)?;
            set!(s.text_mut().line_break, v)
        }
        "hyphens" => {
            let v = Hyphens::from_keyword(&c.ident()?)?;
            set!(s.text_mut().hyphens, v)
        }
        "text-wrap" | "text-wrap-mode" | "text-wrap-style" => {
            if name == "text-wrap" {
                let t = s.text_mut();
                (t.white_space, t.wrap_style) = (WhiteSpace::of(t.white_space.parts().0, false), WrapStyle::Auto);
            }
            while let Some(k) = c.ident() {
                let t = s.text_mut();
                match k.as_str() {
                    "nowrap" | "wrap" => t.white_space = WhiteSpace::of(t.white_space.parts().0, k == "nowrap"),
                    k => t.wrap_style = WrapStyle::from_keyword(k)?,
                }
            }
            Some(())
        }
        "tab-size" => {
            let v = match c.number() {
                Some(n) => (n, false),
                None => (c.lp().filter(|l| !l.has_pct())?.resolve(0.0), true),
            };
            set!(s.text_mut().tab_size, (v.0.max(0.0), v.1))
        }
        "direction" => {
            let v = c.ident()? == "rtl";
            set!(s.text_mut().rtl, v)
        }
        "unicode-bidi" => keyword!(s.unicode_bidi, UnicodeBidi),
        "letter-spacing" => {
            let v = if c.eat_ident("normal") { Lp::ZERO } else { c.lp()? };
            set!(s.text_mut().letter_spacing, v)
        }
        "word-spacing" => {
            let v = if c.eat_ident("normal") { Lp::ZERO } else { c.lp()? };
            set!(s.text_mut().word_spacing, v)
        }
        "list-style-type" => {
            let v = list_style(c)?;
            set!(s.text_mut().list_style_type, v)
        }
        "list-style-position" => {
            let v = match c.ident()?.as_str() {
                "inside" => true,
                "outside" => false,
                _ => return None,
            };
            set!(s.text_mut().list_style_inside, v)
        }
        "list-style" => {
            let (mut ty, mut place) = (None, None);
            let mut picture = vec![Token::Ident("none".into())];
            let (mut nones, mut pictured) = (0, false);
            while let Some(t) = c.peek() {
                if t.is_ident("none") {
                    // It is about whatever else is not given.
                    nones += 1;
                    c.bump();
                } else if place.is_none() && (t.is_ident("inside") || t.is_ident("outside")) {
                    place = Some(t.is_ident("inside"));
                    c.bump();
                } else if let Some((v, i)) = c.attempt(|c| {
                    let from = c.rest();
                    let i = image(c).filter(|i| *i != Image::None)?;
                    Some((from[..from.len() - c.rest().len()].to_vec(), i))
                }) {
                    let _ = i;
                    if std::mem::replace(&mut pictured, true) {
                        return None;
                    }
                    picture = v;
                } else if ty.is_none() {
                    ty = Some(list_style(c)?);
                } else {
                    return None;
                }
            }
            if nones + ty.is_some() as i32 + pictured as i32 > 2 {
                return None;
            }
            let (ty, inside) = (ty.unwrap_or(if nones > 0 { ListStyle::None } else { ListStyle::Disc }), place.unwrap_or(false));
            crate::raw::store(s, "list-style-image", &picture, ctx);
            s.text_mut().list_style_type = ty;
            s.text_mut().list_style_inside = inside;
            Some(())
        }
        "content" => {
            if matches!(c.peek(), Some(t) if t.is_ident("none") || t.is_ident("normal")) {
                // That there is to be nothing is an empty list.
                let none = c.peek().is_some_and(|t| t.is_ident("none"));
                (s.content, s.content_alt) = (none.then(|| Rc::new([]) as Rc<[ContentItem]>), None);
                return Some(());
            }
            let mut out = Vec::new();
            let mut shown = None;
            while let Some(t) = c.peek() {
                match t {
                    Token::String(v) => out.push(ContentItem::Text(v.clone())),
                    Token::Delim('/') if shown.is_none() => shown = Some(std::mem::take(&mut out)),
                    Token::Function(f) if matches!(&**f, "image-set" | "-webkit-image-set") => {
                        if let Image::Url(u) = told_image(c)? {
                            out.push(ContentItem::Url(u));
                        }
                        continue;
                    }
                    Token::Function(f) if f.ends_with("-gradient") => {
                        out.push(ContentItem::Image(told_image(c)?));
                        continue;
                    }
                    Token::Function(f) => {
                        let a = c.enter()?;
                        match (&**f, a.peek()) {
                            ("counter" | "counters", Some(Token::Ident(n))) => {
                                let name = n.clone();
                                let mut a = a;
                                a.bump();
                                let mut join = None;
                                if &**f == "counters" {
                                    a.eat(&Token::Comma).then_some(())?;
                                    let Token::String(j) = a.bump()? else { return None };
                                    join = Some(j.clone());
                                }
                                let style = if a.eat(&Token::Comma) { list_style(&mut a)? } else { ListStyle::Named("decimal".into()) };
                                out.push(ContentItem::Counter { name, join, style });
                            }
                            ("url", Some(Token::String(u))) => out.push(ContentItem::Url(u.clone())),
                            _ => {}
                        }
                        continue;
                    }
                    Token::Ident(i) => match &*i.to_ascii_lowercase() {
                        "open-quote" => out.push(ContentItem::OpenQuote),
                        "close-quote" => out.push(ContentItem::CloseQuote),
                        "no-open-quote" => out.push(ContentItem::NoOpenQuote),
                        "no-close-quote" => out.push(ContentItem::NoCloseQuote),
                        _ => {}
                    },
                    Token::Url(u) => out.push(ContentItem::Url(u.clone())),
                    _ => return None,
                }
                c.bump();
            }
            s.content_alt = shown.is_some().then(|| out.clone().into());
            s.content = Some(shown.unwrap_or(out).into());
            Some(())
        }

        "counter-reset" => set!(s.counter_reset, counters(c, 0)?),
        "counter-increment" => set!(s.counter_increment, counters(c, 1)?),
        "counter-set" => set!(s.counter_set, counters(c, 0)?),
        "quotes" => {
            let v = if c.eat_ident("auto") {
                None
            } else if c.eat_ident("none") {
                Some(Rc::from([]))
            } else {
                let mut pairs = Vec::new();
                while let Some(t) = c.bump() {
                    let (Token::String(a), Some(Token::String(b))) = (t, c.bump()) else { return None };
                    pairs.push((a.clone(), b.clone()));
                }
                Some(pairs.into())
            };
            set!(s.text_mut().quotes, v)
        }
        "text-shadow" => {
            let v = if c.eat_ident("none") { Rc::from([]) } else { comma_list(value, units, shadow)? };
            s.text_mut().shadow = v;
            Some(())
        }
        "color-scheme" => {
            let mut has = (false, false);
            while let Some(i) = c.ident() {
                has.0 |= i == "light";
                has.1 |= i == "dark";
            }
            let normal = matches!(value, [t] if t.is_ident("normal"));
            s.text_mut().dark = if normal { ctx.viewport.is_dark_page() } else { has.1 && (ctx.viewport.dark || !has.0) };
            s.set_raw("color-scheme", Some(crate::grammar::arrange(name, value)?.into_owned().into()).filter(|_| !matches!(value, [t] if t.is_ident("normal"))));
            Some(())
        }

        // ---- backgrounds -------------------------------------------------
        "background-color" => set!(s.background_color, c.color()?),
        "background" => {
            (s.background, s.background_color) = fill_shorthand(value, units, true)?;
            Some(())
        }
        "mask" => {
            s.mask = fill_shorthand(value, units, false)?.0;
            for (name, usual, words) in [
                ("mask-composite", "add", &["add", "subtract", "intersect", "exclude"][..]),
                ("mask-mode", "match-source", &["match-source", "alpha", "luminance"]),
            ] {
                let of = |l: &[Token]| l.iter().find(|t| words.iter().any(|w| t.is_ident(w))).cloned();
                let l: Vec<Token> = split_commas(value).into_iter().map(|l| of(l).unwrap_or(Token::Ident(usual.into()))).collect();
                let plain = l.iter().all(|t| t.is_ident(usual));
                let l = l.into_iter().flat_map(|t| [Token::Comma, t]).skip(1).collect();
                s.set_raw(name, if plain { None } else { Some(l) });
            }
            Some(())
        }
        "background-image" | "background-position" | "background-size" | "background-repeat" | "background-origin"
        | "background-clip" | "background-attachment" => fill_longhand(&mut s.background, &name[11..], value, units),
        "background-position-x" | "background-position-y" | "mask-position-x" | "mask-position-y" => {
            let x = name.ends_with('x');
            let list = if name.starts_with('m') { &mut s.mask.position } else { &mut s.background.position };
            let p = comma_list(value, units, |c| {
                if let Some(l) = c.lp() {
                    return Some(l);
                }
                let far = match c.ident()?.as_str() {
                    "left" | "top" => false,
                    "right" | "bottom" => true,
                    "center" => return Some(Lp::pct(0.5)),
                    _ => return None,
                };
                let l = c.lp();
                Some(match (l, far) {
                    (Some(l), true) => Lp::pct(1.0).add(l.scale(-1.0)),
                    (Some(l), false) => l,
                    (None, _) => Lp::pct(far as u8 as f32),
                })
            })?;
            let old = list.clone();
            *list = one_axis(&old, &p, x);
            Some(())
        }
        "mask-image" | "mask-position" | "mask-size" | "mask-repeat" | "mask-origin" | "mask-clip" => {
            fill_longhand(&mut s.mask, &name[5..], value, units)
        }

        // ---- tables ------------------------------------------------------
        "border-collapse" => {
            let v = c.ident()? == "collapse";
            set!(s.text_mut().border_collapse, v)
        }
        "border-spacing" => {
            let x = c.length()?.max(0.0);
            let y = if c.done() { x } else { c.length()?.max(0.0) };
            set!(s.text_mut().border_spacing, (x, y))
        }
        "caption-side" => {
            let v = matches!(c.ident()?.as_str(), "bottom" | "block-end");
            set!(s.text_mut().caption_bottom, v)
        }
        "table-layout" => set!(s.table_layout_fixed, c.ident()? == "fixed"),

        // ---- flex and alignment ------------------------------------------
        "flex-direction" => keyword!(s.flex_direction, FlexDirection),
        "flex-wrap" => {
            let (mut wrap, mut balance) = (None, false);
            while !c.done() {
                if !balance && c.eat_ident("balance") {
                    balance = true;
                } else if wrap.is_none() {
                    wrap = Some(FlexWrap::from_keyword(&c.ident()?)?);
                } else {
                    return None;
                }
            }
            s.flex_wrap = match wrap {
                Some(FlexWrap::Nowrap) if balance => return None,
                Some(FlexWrap::WrapReverse) if balance => FlexWrap::BalanceReverse,
                Some(w) if !balance => w,
                _ => FlexWrap::Balance,
            };
            Some(())
        }
        "flex-flow" => {
            let (mut direction, mut wrap) = (None, Vec::new());
            while !c.done() {
                let token = c.peek()?.clone();
                let k = c.ident()?;
                match FlexDirection::from_keyword(&k) {
                    Some(d) if direction.is_none() => direction = Some(d),
                    Some(_) => return None,
                    None => wrap.extend([token, Token::Whitespace]),
                }
            }
            s.flex_direction = direction.unwrap_or(FlexDirection::Row);
            s.flex_wrap = FlexWrap::Nowrap;
            if wrap.is_empty() { Some(()) } else { apply(s, "flex-wrap", crate::parser::trim(&wrap), ctx) }
        }
        "flex-grow" => set!(s.flex_grow, flex_factor(c)?),
        "flex-shrink" => set!(s.flex_shrink, flex_factor(c)?),
        "flex-basis" => set!(s.flex_basis, if c.eat_ident("content") { Size::MaxContent } else { sizing(c, true)? }),
        "flex" => {
            // Without a basis it is `0%`, which is the content where nothing
            // is known that it could be a part of.
            let (mut g, mut sh, mut b) = (1.0, 1.0, Size::Lp(Lp::pct(0.0)));
            if c.eat_ident("none") {
                (g, sh, b) = (0.0, 0.0, Size::Auto);
            } else if c.eat_ident("auto") {
                b = Size::Auto;
            } else {
                let mut numbers = 0;
                while !c.done() {
                    if let Some(n) = flex_factor(c) {
                        match numbers {
                            0 => g = n,
                            1 => sh = n,
                            2 if n == 0.0 => b = Size::Lp(Lp::ZERO),
                            _ => return None,
                        }
                        numbers += 1;
                    } else {
                        b = if c.eat_ident("content") { Size::MaxContent } else { sizing(c, true)? };
                    }
                }
            }
            c.done().then(|| (s.flex_grow, s.flex_shrink, s.flex_basis) = (g, sh, b))
        }
        "order" => set!(s.order, c.integer()?),
        "justify-content" | "align-content" | "align-items" | "align-self" | "justify-items" | "justify-self" => {
            let a = align(name, c)?;
            c.done().then_some(())?;
            *match name {
                "justify-content" => &mut s.justify_content,
                "align-content" => &mut s.align_content,
                "align-items" => &mut s.align_items,
                "align-self" => &mut s.align_self,
                "justify-items" => &mut s.justify_items,
                _ => &mut s.justify_self,
            } = if name == "justify-items" && a.legacy && a.to == Align::Normal && ctx.parent.justify_items.legacy { ctx.parent.justify_items } else { a };
            Some(())
        }
        "place-items" | "place-content" | "place-self" => {
            let (a, b) = place(name, c)?;
            match name {
                "place-items" => (s.align_items, s.justify_items) = (a, legacy_of(b, ctx)),
                "place-content" => (s.align_content, s.justify_content) = (a, b),
                _ => (s.align_self, s.justify_self) = (a, b),
            }
            Some(())
        }
        "gap" | "grid-gap" => pair(c, gap).map(|(a, b)| (s.row_gap, s.column_gap) = (a, b)),
        "row-gap" => set!(s.row_gap, gap(c)?),
        "column-gap" => set!(s.column_gap, gap(c)?),

        // ---- grid --------------------------------------------------------
        "grid-template-columns" => set!(s.grid_columns, grid::track_list(c)?),
        "grid-template-rows" => set!(s.grid_rows, grid::track_list(c)?),
        "grid-auto-columns" => set!(s.grid_auto_columns, grid::auto_tracks(c)?),
        "grid-auto-rows" => set!(s.grid_auto_rows, grid::auto_tracks(c)?),
        "grid-auto-flow" => set!(s.grid_auto_flow, grid::auto_flow(c)?),
        "grid-template-areas" => set!(s.grid_areas, grid::template_areas(c)?),
        "grid-template" | "grid" => {
            let units = c.units;
            let parts = grid::longhands(name, value)?;
            let of = |i: usize| Cur::new(&parts[i], units);
            let (rows, columns) = (grid::track_list(&mut of(0))?, grid::track_list(&mut of(1))?);
            (s.grid_rows, s.grid_columns, s.grid_areas) = (rows, columns, grid::template_areas(&mut of(2))?);
            if name == "grid" {
                s.grid_auto_flow = grid::auto_flow(&mut of(3))?;
                (s.grid_auto_rows, s.grid_auto_columns) = (grid::auto_tracks(&mut of(4))?, grid::auto_tracks(&mut of(5))?);
            }
            Some(())
        }
        "grid-row-start" => set!(s.grid_placement[0], grid::line(c)?),
        "grid-column-start" => set!(s.grid_placement[1], grid::line(c)?),
        "grid-row-end" => set!(s.grid_placement[2], grid::line(c)?),
        "grid-column-end" => set!(s.grid_placement[3], grid::line(c)?),
        "grid-row" | "grid-column" => {
            let start = grid::line(c)?;
            let end = grid::line_end(c, &start)?;
            let i = (name == "grid-column") as usize;
            c.done().then(|| (s.grid_placement[i], s.grid_placement[i + 2]) = (start, end))
        }
        "grid-area" => {
            let rs = grid::line(c)?;
            let cs = grid::line_end(c, &rs)?;
            let re = grid::line_end(c, &rs)?;
            let ce = grid::line_end(c, &cs)?;
            set!(s.grid_placement, [rs, cs, re, ce])
        }
        _ => None,
    }
}


// ---- value helpers ----------------------------------------------------

/// A number that is not negative, as `flex` takes them.
fn flex_factor(c: &mut Cur) -> Option<f32> {
    if matches!(c.peek(), Some(Token::Number(n)) if *n < 0.0) {
        return None;
    }
    Some(c.number()?.clamp(0.0, 1e30))
}

/// Parses one to four values in top/right/bottom/left order.
pub(crate) fn sides<'a, T: Clone>(c: &mut Cur<'a>, f: impl Fn(&mut Cur<'a>) -> Option<T>) -> Option<[T; 4]> {
    let mut v = vec![f(c)?];
    while v.len() < 4 && !c.done() && c.peek() != Some(&Token::Delim('/')) {
        v.push(f(c)?);
    }
    let get = |i: usize, alt: usize| v.get(i).or(v.get(alt)).unwrap_or(&v[0]).clone();
    Some([v[0].clone(), get(1, 0), get(2, 0), get(3, 1)])
}

fn pair<'a, T: Clone>(c: &mut Cur<'a>, f: impl Fn(&mut Cur<'a>) -> Option<T>) -> Option<(T, T)> {
    let a = f(c)?;
    let b = if c.done() { a.clone() } else { f(c)? };
    c.done().then_some((a, b))
}

fn comma_list<T>(value: &[Token], units: Units, f: impl Fn(&mut Cur) -> Option<T>) -> Option<Rc<[T]>> {
    split_commas(value)
        .into_iter()
        .map(|p| {
            let mut c = Cur::new(p, units);
            f(&mut c).filter(|_| c.done())
        })
        .collect()
}

/// A size. Only `flex-basis` can be about `content`.
fn sizing(c: &mut Cur, content: bool) -> Option<Size> {
    fn has_content(z: &Size) -> bool {
        match z {
            Size::Calc(c) => match &c.basis {
                Basis::Content => true,
                Basis::Of(z) => has_content(z),
                Basis::Any | Basis::Percent => false,
            },
            _ => false,
        }
    }
    let z = c.size().filter(|z| content || !has_content(z))?;
    Some(match z {
        Size::Lp(l) => Size::Lp(crate::effects::least(l)),
        z => z,
    })
}

fn margin(c: &mut Cur) -> Option<Size> {
    if c.eat_ident("auto") {
        return Some(Size::Auto);
    }
    c.lp().map(Size::Lp)
}

fn gap(c: &mut Cur) -> Option<Lp> {
    if c.eat_ident("normal") {
        return Some(Lp::ZERO);
    }
    // Columns have a gap unless it is given as zero.
    c.lp().map(|l| match l {
        Lp::Linear { px, pct } if px <= 0.0 && pct == 0.0 => Lp::px(-0.0),
        l => l,
    })
}

fn radius(c: &mut Cur) -> Option<(Lp, Lp)> {
    pair(c, Cur::lp)
}

fn line_width(c: &mut Cur) -> Option<f32> {
    if let Some(l) = c.length() {
        // Whole device pixels, but never so thin that the line disappears.
        let scale = c.units.viewport.scale;
        let device = l.max(0.0) * scale;
        return Some(if device > 0.0 && device < 1.0 { 1.0 } else { device.floor() } / scale);
    }
    c.attempt(|c| match c.ident()?.as_str() {
        "thin" => Some(1.0),
        "medium" => Some(3.0),
        "thick" => Some(5.0),
        _ => None,
    })
}

fn border_style(c: &mut Cur) -> Option<BorderStyle> {
    c.attempt(|c| BorderStyle::from_keyword(&c.ident()?))
}

/// As for borders, without `hidden`; nothing for `auto`.
fn outline_style(c: &mut Cur) -> Option<Option<BorderStyle>> {
    if c.eat_ident("auto") {
        return Some(None);
    }
    c.attempt(|c| border_style(c).filter(|s| *s != BorderStyle::Hidden)).map(Some)
}

fn border(c: &mut Cur) -> Option<(f32, BorderStyle, Option<Color>)> {
    let (mut w, mut st, mut col) = (3.0, BorderStyle::None, None);
    while !c.done() {
        if let Some(x) = line_width(c) {
            w = x;
        } else if let Some(x) = border_style(c) {
            st = x;
        } else {
            col = c.color()?;
        }
    }
    Some((w, st, col))
}

fn shadow(c: &mut Cur) -> Option<Shadow> {
    let mut lengths = Vec::new();
    let (mut color, mut inset) = (None, false);
    while !c.done() {
        if let Some(l) = c.length() {
            lengths.push(l);
        } else if c.eat_ident("inset") {
            inset = true;
        } else {
            color = c.color()?;
        }
    }
    let at = |i: usize| lengths.get(i).copied().unwrap_or(0.0);
    (2..=4).contains(&lengths.len()).then(|| Shadow {
        x: at(0),
        y: at(1),
        blur: at(2).max(0.0),
        spread: at(3),
        color,
        inset,
    })
}

fn display(c: &mut Cur) -> Option<Display> {
    let first = c.ident()?;
    let second = c.ident();
    // Two-keyword syntax: `<outside> <inside>`.
    let key = match (first.as_str(), second.as_deref()) {
        (a, None) => a.to_string(),
        ("block", Some("flow")) => "block".into(),
        ("block", Some("math")) | ("math", Some("block")) => return Some(Display::Math),
        ("inline", Some("math")) | ("math", Some("inline")) => return Some(Display::InlineMath),
        ("block", Some("ruby")) | ("ruby", Some("block")) => return Some(Display::BlockRuby),
        ("inline", Some("ruby")) | ("ruby", Some("inline")) => return Some(Display::Ruby),
        ("block", Some(x)) | (x, Some("block")) => x.to_string(),
        ("inline", Some("flow")) => "inline".into(),
        ("inline", Some("flow-root")) => "inline-block".into(),
        ("inline", Some(x)) | (x, Some("inline")) => format!("inline-{x}"),
        _ => return None,
    };
    Some(match key.as_str() {
        "none" => Display::None,
        "contents" => Display::Contents,
        "inline" => Display::Inline,
        "math" => Display::InlineMath,
        "ruby" => Display::Ruby,
        "ruby-text" => Display::RubyText,
        "block" => Display::Block,
        "inline-block" => Display::InlineBlock,
        "list-item" => Display::ListItem,
        "flow-root" => Display::FlowRoot,
        "flex" | "-webkit-flex" | "-webkit-box" | "-ms-flexbox" => Display::Flex,
        "inline-flex" | "-webkit-inline-flex" | "-webkit-inline-box" => Display::InlineFlex,
        "grid" => Display::Grid,
        "inline-grid" => Display::InlineGrid,
        "table" => Display::Table,
        "inline-table" => Display::InlineTable,
        "table-row" => Display::TableRow,
        "table-row-group" => Display::TableRowGroup,
        "table-header-group" => Display::TableHeaderGroup,
        "table-footer-group" => Display::TableFooterGroup,
        "table-cell" => Display::TableCell,
        "table-caption" => Display::TableCaption,
        "table-column" => Display::TableColumn,
        "table-column-group" => Display::TableColumnGroup,
        _ => return None,
    })
}

/// How deep an element is in a formula: its `math-depth`.
pub(crate) fn depth(s: &ComputedStyle) -> i32 {
    match s.raw("math-depth").map(|v| &**v) {
        Some([Token::Number(n)]) => *n as i32,
        _ => 0,
    }
}
/// How the size of the font changes between two depths, with the scales that
/// the font has for the first two (MathML Core §4.5).
fn math_scale(from: i32, to: i32, font: Option<(f32, f32)>) -> f32 {
    let (a, b) = (from.min(to), from.max(to));
    let (mut s, mut e) = (1.0f64, b as i64 - a as i64);
    if e == 0 {
        return 1.0;
    }
    if let Some((one, two)) = font.map(|f| (f.0 as f64, f.1 as f64)) {
        if a <= 0 && b >= 2 {
            s *= two;
            e -= 2;
        } else if a == 1 {
            s *= two / one;
            e -= 1;
        } else if b == 1 {
            s *= one;
            e -= 1;
        }
    }
    s *= 0.71f64.powi(e.min(10_000) as i32);
    (if to < from { 1.0 / s } else { s }) as f32
}

/// Sizes of the font size keywords, normally and in monospace fonts.
pub(crate) const KEYWORD_SIZES: [(&str, f32, f32); 8] = [
    ("xx-small", 9.0, 9.0),
    ("x-small", 10.0, 10.0),
    ("small", 13.0, 12.0),
    ("medium", 16.0, 13.0),
    ("large", 18.0, 16.0),
    ("x-large", 24.0, 20.0),
    ("xx-large", 32.0, 26.0),
    ("xxx-large", 48.0, 39.0),
];

fn font_size(c: &mut Cur, parent: &ComputedStyle) -> Option<(f32, SizeOrigin)> {
    let base = parent.text.font_size;
    let relative = match parent.text.size_origin {
        SizeOrigin::Absolute => SizeOrigin::Absolute,
        _ => SizeOrigin::Relative,
    };
    let origin = match c.peek() {
        Some(Token::Percentage(_)) => relative,
        Some(Token::Dimension(_, u)) if matches!(&*u.to_ascii_lowercase(), "em" | "ex" | "ch") => relative,
        _ => SizeOrigin::Absolute,
    };
    if let Some(l) = c.lp() {
        return Some((l.resolve(base).max(0.0), origin));
    }
    c.attempt(|c| {
        let k = c.ident()?;
        if let Some(i) = KEYWORD_SIZES.iter().position(|e| e.0 == k) {
            return Some((KEYWORD_SIZES[i].1, SizeOrigin::Keyword(i as u8)));
        }
        Some(match k.as_str() {
            "smaller" => (base / 1.2, relative),
            "larger" => (base * 1.2, relative),
            _ => return None,
        })
    })
}

/// The settings of some features of fonts, sorted.
pub(crate) fn feature_settings(c: &mut Cur) -> Option<Vec<([u8; 4], u32)>> {
    settings(c, |c| {
        let on = c.eat_ident("on");
        Some(if on { 1 } else if c.eat_ident("off") { 0 } else { c.integer().unwrap_or(1).max(0) as u32 })
    })
}
pub(crate) fn variation_settings(c: &mut Cur) -> Option<Vec<([u8; 4], f32)>> {
    settings(c, |c| c.number())
}
fn settings<T>(c: &mut Cur, value: impl Fn(&mut Cur) -> Option<T>) -> Option<Vec<([u8; 4], T)>> {
    let mut out = std::collections::BTreeMap::new();
    if !c.eat_ident("normal") {
        loop {
            out.insert(font_tag(c)?, value(c)?);
            if !c.eat(&Token::Comma) {
                break;
            }
        }
    }
    Some(out.into_iter().collect())
}

fn font_weight(c: &mut Cur, parent: &ComputedStyle) -> Option<f32> {
    let is_math = matches!(c.peek(), Some(Token::Function(_)));
    if let Some(n) = c.number() {
        return (is_math || (1.0..=1000.0).contains(&n)).then_some(n.clamp(1.0, 1000.0));
    }
    let p = parent.text.font_weight;
    c.attempt(|c| {
        Some(match c.ident()?.as_str() {
            "normal" => 400.0,
            "bold" => 700.0,
            "bolder" if p < 350.0 => 400.0,
            "bolder" if p < 550.0 => 700.0,
            "bolder" => p.max(900.0),
            "lighter" if p < 100.0 => p,
            "lighter" if p < 550.0 => 100.0,
            "lighter" if p < 750.0 => 400.0,
            "lighter" => 700.0,
            _ => return None,
        })
    })
}

fn line_height(c: &mut Cur) -> Option<LineHeight> {
    if c.eat_ident("normal") {
        return Some(LineHeight::Normal);
    }
    if let Some(n) = c.number() {
        return (n >= 0.0).then_some(LineHeight::Number(n));
    }
    let em = c.units.em;
    c.lp().map(|l| LineHeight::Px(l.resolve(em).max(0.0)))
}

/// Copies one of the properties kept in [`FontOptions`].
fn copy_font_option(dst: &mut ComputedStyle, src: &ComputedStyle, name: &str) -> Option<()> {
    if !name.starts_with("font-") {
        return None;
    }
    let from = &src.text.font_options;
    let mut o = (*dst.text.font_options).clone();
    match name {
        "font-variant" => {
            (o.small_caps, o.variants) = (from.small_caps, from.variants.clone())
        }
        "font-variant-caps" => o.small_caps = from.small_caps,
        "font-variant-ligatures" | "font-variant-numeric" | "font-variant-east-asian" | "font-variant-position"
        | "font-variant-alternates" => {
            let own = own_variants(name);
            o.variants.retain(|v| !own.contains(&&v.0));
            o.variants.extend(from.variants.iter().filter(|v| own.contains(&&v.0)));
        }
        "font-kerning" => o.kerning = from.kerning,
        "font-width" => o.stretch = from.stretch,
        "font-feature-settings" => o.features = from.features.clone(),
        "font-variation-settings" => o.variations = from.variations.clone(),
        _ => return None,
    }
    dst.text_mut().font_options = Rc::new(o);
    Some(())
}

fn set_font_options(s: &mut ComputedStyle, c: &Cur, o: FontOptions) -> Option<()> {
    if !c.done() {
        return None;
    }
    if *s.text.font_options != o {
        s.text_mut().font_options = Rc::new(o);
    }
    Some(())
}

/// The features that one of the `font-variant` properties sets.
fn own_variants(name: &str) -> &'static [&'static [u8; 4]] {
    match name {
        "font-variant-ligatures" => &[b"liga", b"clig", b"dlig", b"hlig", b"calt"],
        "font-variant-numeric" => &[b"lnum", b"onum", b"pnum", b"tnum", b"frac", b"afrc", b"ordn", b"zero"],
        "font-variant-position" => &[b"subs", b"sups"],
        "font-variant-alternates" => &[b"hist"],
        _ => &[b"jp78", b"jp83", b"jp90", b"jp04", b"smpl", b"trad", b"fwid", b"pwid", b"ruby"],
    }
}

/// The keywords of `font-variant` and its longhands other than `normal`.
fn font_variants(c: &mut Cur, o: &mut FontOptions) -> Option<()> {
    while !c.done() {
        if let Some(Token::Function(_)) = c.peek() {
            // What named alternates are depends on the font.
            c.enter()?;
            continue;
        }
        let word = c.ident()?;
        if let Some(caps) = SmallCaps::from_keyword(&word).filter(|c| *c != SmallCaps::None) {
            o.small_caps = caps;
            continue;
        }
        let more: &[(&[u8; 4], u32)] = match word.as_str() {
            "none" => &[(b"liga", 0), (b"clig", 0), (b"dlig", 0), (b"hlig", 0), (b"calt", 0)],
            "no-common-ligatures" => &[(b"liga", 0), (b"clig", 0)],
            "common-ligatures" => &[(b"liga", 1), (b"clig", 1)],
            "contextual" => &[(b"calt", 1)],
            "no-contextual" => &[(b"calt", 0)],
            "no-discretionary-ligatures" => &[(b"dlig", 0)],
            "no-historical-ligatures" => &[(b"hlig", 0)],
            _ => &[],
        };
        if !more.is_empty() {
            o.variants.extend(more.iter().map(|(t, v)| (**t, *v)));
            continue;
        }
        let tag = match word.as_str() {
            "historical-forms" => b"hist",
            "discretionary-ligatures" => b"dlig",
            "historical-ligatures" => b"hlig",
            "lining-nums" => b"lnum",
            "oldstyle-nums" => b"onum",
            "proportional-nums" => b"pnum",
            "tabular-nums" => b"tnum",
            "diagonal-fractions" => b"frac",
            "stacked-fractions" => b"afrc",
            "ordinal" => b"ordn",
            "slashed-zero" => b"zero",
            "sub" => b"subs",
            "super" => b"sups",
            "jis78" => b"jp78",
            "jis83" => b"jp83",
            "jis90" => b"jp90",
            "jis04" => b"jp04",
            "simplified" => b"smpl",
            "traditional" => b"trad",
            "full-width" => b"fwid",
            "proportional-width" => b"pwid",
            "ruby" => b"ruby",
            _ => return None,
        };
        if !o.variants.iter().any(|v| v.0 == *tag) {
            o.variants.push((*tag, 1));
        }
    }
    Some(())
}

fn font_tag(c: &mut Cur) -> Option<[u8; 4]> {
    match c.bump()? {
        Token::String(t) => t.as_bytes().try_into().ok(),
        _ => None,
    }
}

fn font_stretch(c: &mut Cur) -> Option<f32> {
    c.attempt(|c| {
        if let Some(l) = c.lp() {
            return Some(l.resolve(100.0).max(0.0));
        }
        let word = c.ident()?;
        crate::fonts::WIDTHS.iter().find(|w| w.0 == word).map(|w| w.1)
    })
}

/// The position keywords that leave room for a depth: `left top 5px`.
fn two_words(c: &mut Cur) -> Option<(Lp, Lp)> {
    let start = c.i;
    let word = |c: &mut Cur| {
        c.attempt(|c| {
            let k = c.ident()?;
            ["left", "right", "top", "bottom", "center"].contains(&k.as_str()).then_some(())
        })
    };
    let a = word(c).is_some();
    let b = word(c).is_some();
    if !a || !(b || c.lp().is_some()) {
        return None;
    }
    let mut head = Cur::new(&c.t[start..c.i], c.units);
    position(&mut head)
}

/// A number or percentage.
fn factor(c: &mut Cur) -> Option<f32> {
    c.attempt(|c| match c.calc_value()? {
        Calc::Num(n) => Some(n),
        Calc::Len(Lp::Linear { px: 0.0, pct }) => Some(pct),
        Calc::Len(l @ Lp::Expr(_)) if l.resolve(0.0) == 0.0 => Some(l.resolve(1.0)),
        _ => None,
    })
}

fn font(s: &mut ComputedStyle, c: &mut Cur, ctx: &ApplyContext) -> Option<()> {
    let (mut italic, mut weight) = (false, 400.0);
    let mut options = FontOptions::default();
    if let [Token::Ident(k)] = c.t {
        // System fonts: `font: menu` and friends.
        if matches!(&**k, "caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar") {
            let t = s.text_mut();
            t.font_family = [Rc::from("system-ui")].into();
            (t.font_size, t.font_weight, t.italic, t.line_height) = (13.333, 400.0, false, LineHeight::Normal);
            t.size_origin = SizeOrigin::Absolute;
            return Some(());
        }
    }
    // Every property once at most, and `normal` for the others.
    let (mut said, mut normal) = ([false; 4], 0);
    let (size, origin) = loop {
        let which = if c.eat_ident("italic") {
            italic = true;
            0
        } else if c.eat_ident("oblique") {
            italic = true;
            if matches!(c.peek(), Some(Token::Dimension(..) | Token::Function(_))) {
                let given = matches!(c.peek(), Some(Token::Dimension(..)));
                if let Some(a) = c.angle() {
                    if given && !(-90.0..=90.0).contains(&a) {
                        return None;
                    }
                }
            }
            0
        } else if c.eat_ident("small-caps") {
            options.small_caps = SmallCaps::Lower;
            1
        } else if c.eat_ident("normal") {
            normal += 1;
            continue;
        } else if let Some(w) = font_weight(c, ctx.parent) {
            weight = w;
            2
        } else if let Some(w) = matches!(c.peek(), Some(Token::Ident(_))).then(|| font_stretch(c)).flatten() {
            options.stretch = w;
            3
        } else {
            break font_size(c, ctx.parent)?;
        };
        if std::mem::replace(&mut said[which], true) {
            return None;
        }
    };
    if said.iter().filter(|s| **s).count() + normal > 4 {
        return None;
    }
    let lh = if c.eat(&Token::Delim('/')) {
        c.units.em = size;
        line_height(c)?
    } else {
        LineHeight::Normal
    };
    let family = crate::fonts::families(&c.t[c.i..])?;
    let t = s.text_mut();
    (t.font_family, t.font_size, t.font_weight, t.italic, t.line_height) = (family, size, weight, italic, lh);
    t.size_origin = origin;
    t.font_options = Rc::new(options);
    Some(())
}

fn list_style(c: &mut Cur) -> Option<ListStyle> {
    c.attempt(|c| {
        if let Some(mut a) = c.function("symbols") {
            let kind = a.ident().unwrap_or_else(|| "symbolic".into());
            let mut list = Vec::new();
            while let Some(t) = a.bump() {
                let Token::String(s) = t else { return None };
                list.push(s.clone());
            }
            return crate::counter_style::CounterStyle::from_symbols(&kind, list).map(|s| ListStyle::Symbols(Rc::new(s)));
        }
        let name = match c.bump()? {
            Token::String(s) => return Some(ListStyle::Text(s.clone())),
            Token::Ident(n) => n,
            _ => return None,
        };
        if name.eq_ignore_ascii_case("none") {
            return Some(ListStyle::None);
        }
        let name = crate::counter_style::style_name(name)?;
        Some(match &*name {
            "disc" => ListStyle::Disc,
            "circle" => ListStyle::Circle,
            "square" => ListStyle::Square,
            "disclosure-open" => ListStyle::DisclosureOpen,
            "disclosure-closed" => ListStyle::DisclosureClosed,
            _ => ListStyle::Named(name),
        })
    })
}

/// `legacy` without a side is what the parent has, if that is one with it.
fn legacy_of(a: Alignment, ctx: &ApplyContext) -> Alignment {
    match ctx.parent {
        _ if !a.legacy || a.to != Align::Normal => a,
        p if p.justify_items.legacy => p.justify_items,
        _ => Alignment::new(Align::Normal),
    }
}

/// The value of an alignment property.
fn align(name: &str, c: &mut Cur) -> Option<Alignment> {
    let content = name.ends_with("content");
    let across = name.starts_with("justify");
    let first = c.ident()?;
    let plain = |to| Some(Alignment::new(to));
    match first.as_str() {
        "auto" if name.ends_with("self") => return plain(Align::Auto),
        "normal" => return plain(Align::Normal),
        "stretch" => return plain(Align::Stretch),
        "space-between" | "space-around" | "space-evenly" if content => return plain(Align::from_keyword(&first)?),
        "baseline" if name != "justify-content" => {
            return plain(Align::Baseline)
        }
        "first" | "last" if name != "justify-content" => {
            return c.eat_ident("baseline").then(|| Alignment::new(if first == "last" { Align::LastBaseline } else { Align::Baseline }));
        }
        "legacy" if name == "justify-items" => {
            let side = c.attempt(|c| c.ident().filter(|k| matches!(k.as_str(), "left" | "right" | "center")));
            return Some(Alignment { legacy: true, ..Alignment::new(side.map_or(Align::Normal, |k| Align::from_keyword(&k).unwrap_or(Align::Normal))) });
        }
        _ => {}
    }
    let (safe, word) = match first.as_str() {
        "safe" => (Some(true), c.ident()?),
        "unsafe" => (Some(false), c.ident()?),
        _ => (None, first),
    };
    let to = Align::from_keyword(&word)?;
    let fits = match to {
        Align::Center | Align::Start | Align::End | Align::FlexStart | Align::FlexEnd | Align::FlowStart | Align::FlowEnd => true,
        Align::Left | Align::Right => across,
        Align::SelfStart | Align::SelfEnd => !content,
        Align::AnchorCenter => !content && name != "justify-items",
        _ => false,
    };
    let legacy = safe.is_none() && name == "justify-items" && matches!(to, Align::Left | Align::Right | Align::Center) && c.eat_ident("legacy");
    fits.then_some(Alignment { to, safe, legacy })
}

/// The values of both axes in a `place-*` shorthand.
fn place(name: &str, c: &mut Cur) -> Option<(Alignment, Alignment)> {
    let of = |axis: &str| format!("{axis}{}", &name[5..]);
    let a = align(&of("align"), c)?;
    let b = if !c.done() {
        align(&of("justify"), c)?
    } else if name == "place-content" && matches!(a.to, Align::Baseline | Align::LastBaseline) {
        Alignment::new(Align::Start)
    } else {
        a
    };
    c.done().then_some((a, b))
}

/// The same for the declarations of a script.
pub(crate) fn placed(name: &str, value: &[Token]) -> Option<(String, String)> {
    place(name, &mut Cur::new(value, Units::default())).map(|(a, b)| (a.text(), b.text()))
}

fn transform(c: &mut Cur, out: &mut Vec<Transform>) -> Option<()> {
    let Some(Token::Function(f)) = c.peek() else { return None };
    let f = f.clone();
    let mut a = c.enter()?;
    let num = |a: &mut Cur| {
        let v = a.number();
        a.eat(&Token::Comma);
        v
    };
    let turn = |a: &mut Cur| {
        let v = a.angle();
        a.eat(&Token::Comma);
        v
    };
    // Close to a right angle, small differences become large ones.
    let exact = |a: &mut Cur| {
        let v = match a.peek() {
            Some(Token::Dimension(v, u)) if u.eq_ignore_ascii_case("rad") => Some((*v as f64).to_degrees()),
            _ => None,
        };
        turn(a).map(|t| v.unwrap_or(t as f64))
    };
    let len = |a: &mut Cur| {
        let v = a.lp();
        a.eat(&Token::Comma);
        v
    };
    out.push(match &*f {
        "translate" => {
            let x = len(&mut a)?;
            Transform::Translate(x, len(&mut a).unwrap_or(Lp::ZERO))
        }
        "translatex" => Transform::TranslateOn(0, len(&mut a)?),
        "translatey" => Transform::TranslateOn(1, len(&mut a)?),
        "scale" => {
            let x = num(&mut a)?;
            Transform::Scale(x, num(&mut a).unwrap_or(x))
        }
        "scalex" => Transform::ScaleOn(0, num(&mut a)?),
        "scaley" => Transform::ScaleOn(1, num(&mut a)?),
        "rotate" => Transform::Rotate(turn(&mut a)?),
        "matrix" => {
            let mut m = [0.0; 6];
            for v in &mut m {
                *v = num(&mut a)?;
            }
            Transform::Matrix(m)
        }
        "translatez" => Transform::TranslateOn(2, Lp::px(a.length()?)),
        "scalez" => Transform::ScaleOn(2, num(&mut a)?),
        "rotatex" => Transform::RotateOn(0, turn(&mut a)?),
        "rotatey" => Transform::RotateOn(1, turn(&mut a)?),
        "rotatez" => Transform::RotateOn(2, turn(&mut a)?),
        "rotate3d" => Transform::Rotate3([num(&mut a)?, num(&mut a)?, num(&mut a)?, turn(&mut a)?]),
        "translate3d" => Transform::Translate3(len(&mut a)?, len(&mut a)?, a.length()?),
        "scale3d" => Transform::Scale3([num(&mut a)?, num(&mut a)?, num(&mut a)?]),
        "matrix3d" => {
            let mut m = [0.0; 16];
            for v in &mut m {
                *v = num(&mut a)?;
            }
            Transform::Matrix3(m)
        }
        "perspective" => {
            let negative = matches!(a.peek(), Some(Token::Dimension(n, _)) if *n < 0.0);
            Transform::Perspective(if a.eat_ident("none") { None } else { Some(a.length().filter(|_| !negative)?) })
        }
        "skew" => {
            let x = exact(&mut a)?;
            Transform::Skew(x, exact(&mut a).unwrap_or(0.0))
        }
        "skewx" => Transform::SkewX(exact(&mut a)?),
        "skewy" => Transform::SkewY(exact(&mut a)?),
        _ => return None,
    });
    Some(())
}

// ---- backgrounds ------------------------------------------------------

fn svg_paint(c: &mut Cur) -> Option<SvgPaint> {
    if c.eat_ident("none") {
        return Some(SvgPaint::None);
    }
    for (kw, stroke) in [("context-fill", false), ("context-stroke", true)] {
        if c.eat_ident(kw) {
            return Some(SvgPaint::Context(stroke));
        }
    }
    if let Some(Image::Url(u)) = c.attempt(image) {
        let instead = if c.eat_ident("none") { Some(SvgPaint::None) } else { c.color().map(SvgPaint::Color) };
        return Some(SvgPaint::Url(u, instead.map(Box::new)));
    }
    c.color().map(SvgPaint::Color)
}

/// One image over another.
pub(crate) fn fade(from: Image, to: Image, part: f32, own: bool, current: Color) -> Image {
    use crate::cssom::num;
    let (a, b) = (crate::cssom::image(&from, current), crate::cssom::image(&to, current));
    let text = if own { format!("cross-fade({a} {}%, {b})", num((1.0 - part) * 100.0)) } else { format!("-webkit-cross-fade({a}, {b}, {})", num(part)) };
    Image::Told(Rc::new(crate::style::ToldImage { shown: Image::Fade(Rc::new(crate::style::Fade { from, to, part })), density: 1.0, text }))
}
/// An image that somebody may write.
fn written_image(c: &mut Cur) -> Option<Image> {
    told_image(c).filter(|i| !matches!(i, Image::Told(t) if t.text.starts_with("cross-fade(")))
}

pub(crate) fn image(c: &mut Cur) -> Option<Image> {
    told_image(c).map(|i| i.shown().clone())
}

/// The same, with how it is written where that is different.
pub(crate) fn told_image(c: &mut Cur) -> Option<Image> {
    match c.peek()? {
        t if t.is_ident("none") => {
            c.bump();
            Some(Image::None)
        }
        Token::Url(u) => {
            c.bump();
            Some(Image::Url(u.clone()))
        }
        Token::Function(f) => {
            let f = f.clone();
            let mut a = c.enter()?;
            let f = f.to_ascii_lowercase();
            if f.ends_with("gradient") {
                return crate::gradient::parse(&f, &mut a).map(|g| Image::Gradient(Rc::new(g)));
            }
            match f.strip_prefix("-webkit-").unwrap_or(&f) {
                "url" => match a.peek()? {
                    Token::String(u) => {
                        a.bump();
                        a.done().then(|| Image::Url(u.clone()))
                    }
                    _ => None,
                },
                "image-set" => image_set(&mut a),
                // Without the prefix only animations make them.
                "cross-fade" => {
                    let own = !f.starts_with('-');
                    let from = told_image(&mut a)?;
                    let rest = if own { Some(1.0 - factor(&mut a)?) } else { None };
                    a.eat(&Token::Comma).then_some(())?;
                    let to = told_image(&mut a)?;
                    let part = match rest {
                        Some(p) => p,
                        None => {
                            a.eat(&Token::Comma).then_some(())?;
                            factor(&mut a)?.clamp(0.0, 1.0)
                        }
                    };
                    a.done().then(|| fade(from, to, part, own, c.units.current))
                }
                "image" if !f.starts_with('-') => {
                    let from = a.rest();
                    let color = a.color()?;
                    a.done().then_some(())?;
                    let shown = crate::gradient::parse("linear-gradient", &mut Cur::new(from, c.units))?;
                    let text = format!("image({})", crate::cssom::color(color.unwrap_or(c.units.current)));
                    Some(Image::Told(Rc::new(crate::style::ToldImage { shown: Image::Gradient(Rc::new(shown)), density: 1.0, text })))
                }
                "paint" => {
                    let Some(Token::Ident(name)) = a.bump() else { return None };
                    let mut arguments = Vec::new();
                    while !a.done() {
                        a.eat(&Token::Comma).then_some(())?;
                        let from = a.i;
                        while a.peek().is_some_and(|t| *t != Token::Comma) {
                            if a.enter().is_none() {
                                a.bump();
                            }
                        }
                        let mut one = a.t[from..a.i].to_vec();
                        while one.last() == Some(&Token::Whitespace) {
                            one.pop();
                        }
                        (!one.is_empty()).then_some(())?;
                        arguments.push(one);
                    }
                    Some(Image::Paint(Rc::new(crate::style::PaintCall { name: name.clone(), arguments })))
                }
                "light-dark" => {
                    let light = image(&mut a)?;
                    a.eat(&Token::Comma).then_some(())?;
                    let dark = image(&mut a)?;
                    a.done().then_some(if c.units.viewport.dark { dark } else { light })
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// The image for this screen: the first with enough pixels, or else the one
/// with the most.
fn image_set(c: &mut Cur) -> Option<Image> {
    let scale = c.units.viewport.scale;
    let mut best: Option<(f32, Image)> = None;
    let mut told = Vec::new();
    // They are not found inside of each other.
    if c.rest().iter().any(|t| matches!(t, Token::Function(f) if f.to_ascii_lowercase().ends_with("image-set"))) {
        return None;
    }
    loop {
        let one = match c.peek()? {
            Token::String(u) => {
                c.bump();
                Image::Url(u.clone())
            }
            _ => image(c).filter(|i| *i != Image::None)?,
        };
        let (mut density, mut known) = (1.0, true);
        let (mut sized, mut kind_of) = (false, String::new());
        while let Some(t) = c.peek().filter(|t| **t != Token::Comma) {
            if matches!(t, Token::Function(f) if crate::math::is_math(f)) && !sized {
                let Some(crate::values::Calc::Resolution(v)) = c.calc_value() else { return None };
                (density, sized) = (v.max(0.0), true);
            } else if let Token::Dimension(v, u) = t {
                if sized || *v < 0.0 {
                    return None;
                }
                sized = true;
                density = match &*u.to_ascii_lowercase() {
                    "x" | "dppx" => *v,
                    "dpi" => v / 96.0,
                    "dpcm" => v * 2.54 / 96.0,
                    _ => return None,
                };
                c.bump();
            } else if matches!(t, Token::Function(f) if f.eq_ignore_ascii_case("type")) && kind_of.is_empty() {
                let mut inner = c.enter()?;
                let Some(Token::String(kind)) = inner.bump() else { return None };
                inner.done().then_some(())?;
                kind_of = format!(" type({})", crate::cssom::quoted(kind));
                let list = ["png", "jpeg", "gif", "webp", "avif", "svg+xml", "bmp", "x-icon", "apng"];
                known = kind.to_ascii_lowercase().strip_prefix("image/").is_some_and(|k| list.contains(&k));
            } else {
                return None;
            }
        }
        told.push(format!("{} {}dppx{kind_of}", crate::cssom::image(&one, c.units.current), crate::cssom::num(density)));
        if known && density > 0.0 {
            let better = best.as_ref().is_none_or(|b| {
                if b.0 >= scale - 0.01 { density >= scale - 0.01 && density < b.0 } else { density > b.0 }
            });
            if better {
                best = Some((density, one));
            }
        }
        if !c.eat(&Token::Comma) {
            c.done().then_some(())?;
            let (density, shown) = best.unwrap_or((1.0, Image::None));
            return Some(Image::Told(Rc::new(crate::style::ToldImage { shown, density, text: format!("image-set({})", told.join(", ")) })));
        }
    }
}

/// Where replaced content is inside of its box.
pub fn object_position(s: &ComputedStyle) -> (Lp, Lp) {
    let own = s.raw("object-position").and_then(|v| position(&mut Cur::new(v, Units::default())));
    own.unwrap_or((Lp::pct(0.5), Lp::pct(0.5)))
}

pub(crate) fn position(c: &mut Cur) -> Option<(Lp, Lp)> {
    #[derive(PartialEq)]
    enum Part {
        X(f32),
        Y(f32),
        Center,
        Length(Lp),
    }
    let mut parts = Vec::new();
    while parts.len() < 4 {
        let part = if let Some(l) = c.lp() {
            Part::Length(l)
        } else {
            let p = match c.peek() {
                Some(Token::Ident(i)) => match &*i.to_ascii_lowercase() {
                    "left" => Part::X(0.0),
                    "right" => Part::X(1.0),
                    "top" => Part::Y(0.0),
                    "bottom" => Part::Y(1.0),
                    "center" => Part::Center,
                    _ => break,
                },
                _ => break,
            };
            c.bump();
            p
        };
        parts.push(part);
    }
    let half = || Lp::pct(0.5);
    let (mut x, mut y) = (None, None);
    let mut it = parts.into_iter().peekable();
    it.peek()?;
    let two_axis = |edge: f32, off: Lp| match off {
        Lp::Linear { px, pct } if edge == 1.0 => Lp::Linear { px: -px, pct: 1.0 - pct },
        l => l,
    };
    let mut has_edge_offsets = false;
    let parts: Vec<Part> = it.collect();
    if parts.len() > 2 {
        has_edge_offsets = true;
    }
    let mut i = 0;
    while i < parts.len() {
        let offset = match parts.get(i + 1) {
            Some(Part::Length(l)) if has_edge_offsets => Some(l.clone()),
            _ => None,
        };
        match &parts[i] {
            Part::X(e) => {
                i += offset.is_some() as usize;
                x = Some(offset.map_or(Lp::pct(*e), |o| two_axis(*e, o)));
            }
            Part::Y(e) => {
                i += offset.is_some() as usize;
                y = Some(offset.map_or(Lp::pct(*e), |o| two_axis(*e, o)));
            }
            Part::Center => {
                let next_is_x = matches!(parts.get(i + 1), Some(Part::X(_)));
                if x.is_none() && !next_is_x {
                    x = Some(half());
                } else {
                    y = Some(half());
                }
            }
            Part::Length(l) => {
                if x.is_none() {
                    x = Some(l.clone());
                } else {
                    y = Some(l.clone());
                }
            }
        }
        i += 1;
    }
    Some((x.unwrap_or_else(half), y.unwrap_or_else(half)))
}

fn bg_size(c: &mut Cur) -> Option<BgSize> {
    if c.eat_ident("cover") {
        return Some(BgSize::Cover);
    }
    if c.eat_ident("contain") {
        return Some(BgSize::Contain);
    }
    let least = |s: Size| match s {
        Size::Lp(l) => Size::Lp(crate::effects::least(l)),
        s => s,
    };
    let w = margin(c)?;
    let h = margin(c).unwrap_or(Size::Auto);
    Some(BgSize::Explicit(least(w), least(h)))
}

/// Positions with those of one axis replaced. Lists that are too short repeat.
pub(crate) fn one_axis(old: &[(Lp, Lp)], new: &[Lp], x: bool) -> Rc<[(Lp, Lp)]> {
    let n = if old.len() > new.len() && old.len() % new.len().max(1) == 0 && new.len() > 0 && !same_axis(old, x) { old.len() } else { new.len() };
    let merged = (0..n).map(|i| {
        let old = old.get(i % old.len().max(1)).cloned().unwrap_or((Lp::pct(0.0), Lp::pct(0.0)));
        let v = new[i % new.len()].clone();
        if x { (v, old.1) } else { (old.0, v) }
    });
    merged.collect()
}
/// Whether the other axis is the same in all layers.
fn same_axis(l: &[(Lp, Lp)], x: bool) -> bool {
    l.iter().all(|p| if x { p.1 == l[0].1 } else { p.0 == l[0].0 })
}

fn bg_repeat(c: &mut Cur) -> Option<(Repeat, Repeat)> {
    if c.eat_ident("repeat-x") {
        return Some((Repeat::Repeat, Repeat::No));
    }
    if c.eat_ident("repeat-y") {
        return Some((Repeat::No, Repeat::Repeat));
    }
    let one = |c: &mut Cur| c.attempt(|c| Repeat::from_keyword(&c.ident()?));
    let a = one(c)?;
    Some((a, one(c).unwrap_or(a)))
}

fn box_area(c: &mut Cur) -> Option<BoxArea> {
    c.attempt(|c| {
        Some(match c.ident()?.as_str() {
            "border-box" => BoxArea::Border,
            "padding-box" => BoxArea::Padding,
            "content-box" => BoxArea::Content,
            "text" if c.eat_ident("border-area") => BoxArea::EdgeText,
            "text" => BoxArea::Text,
            "border-area" if c.eat_ident("text") => BoxArea::EdgeText,
            "border-area" => BoxArea::Edge,
            "fill-box" => BoxArea::Fill,
            "stroke-box" => BoxArea::Stroke,
            "view-box" => BoxArea::View,
            "no-clip" => BoxArea::None,
            _ => return None,
        })
    })
}

fn attachment(c: &mut Cur) -> Option<Attachment> {
    c.attempt(|c| match c.ident()?.as_str() {
        k => Attachment::from_keyword(k),
    })
}

/// One longhand of `background` or `mask`, by the name after the prefix.
fn fill_longhand(l: &mut FillLayers, name: &str, value: &[Token], units: Units) -> Option<()> {
    match name {
        "image" => l.image = comma_list(value, units, written_image)?,
        "position" => l.position = comma_list(value, units, position)?,
        "size" => l.size = comma_list(value, units, bg_size)?,
        "repeat" => l.repeat = comma_list(value, units, bg_repeat)?,
        "origin" => l.origin = comma_list(value, units, box_area)?,
        "clip" => l.clip = comma_list(value, units, box_area)?,
        "attachment" => l.fixed = comma_list(value, units, attachment)?,
        _ => return None,
    }
    Some(())
}

/// The `background` and `mask` shorthands. Only the last layer of a
/// background may have a colour.
fn fill_shorthand(value: &[Token], units: Units, with_color: bool) -> Option<(FillLayers, Option<Color>)> {
    let layers = split_commas(value);
    let n = layers.len();
    let mut color = Some(Color::TRANSPARENT);
    let (mut images, mut positions, mut sizes, mut repeats) = (vec![], vec![], vec![], vec![]);
    let (mut origins, mut clips, mut fixed) = (vec![], vec![], vec![]);
    for (i, layer) in layers.into_iter().enumerate() {
        let mut c = Cur::new(layer, units);
        let mut img = Image::None;
        let mut pos = (Lp::pct(0.0), Lp::pct(0.0));
        let mut size = BgSize::Explicit(Size::Auto, Size::Auto);
        let mut rep = (Repeat::Repeat, Repeat::Repeat);
        let mut areas = Vec::new();
        let mut fix = Attachment::Scroll;
        if c.done() {
            return None;
        }
        while !c.done() {
            if let Some(v) = c.attempt(written_image) {
                img = v;
            } else if let Some(v) = c.attempt(bg_repeat) {
                rep = v;
            } else if let Some(v) = attachment(&mut c) {
                fix = v;
            } else if let Some(v) = box_area(&mut c) {
                areas.push(v);
            } else if let Some(v) = c.attempt(position) {
                pos = v;
                if c.eat(&Token::Delim('/')) {
                    size = bg_size(&mut c)?;
                }
            } else if let Some(v) = c.color().filter(|_| with_color && i == n - 1) {
                color = v;
            } else if with_color || !matches!(c.ident()?.as_str(), "alpha" | "luminance" | "match-source" | "add" | "subtract" | "intersect" | "exclude") {
                return None;
            }
        }
        images.push(img);
        positions.push(pos);
        sizes.push(size);
        repeats.push(rep);
        let drawn = areas.iter().copied().find(|a| matches!(a, BoxArea::Text | BoxArea::Edge | BoxArea::EdgeText));
        let edge = matches!(drawn, Some(BoxArea::Edge | BoxArea::EdgeText));
        let origin = areas.iter().copied().find(|a| *a != BoxArea::None && Some(*a) != drawn);
        origins.push(origin.unwrap_or(if with_color && !edge { BoxArea::Padding } else { BoxArea::Border }));
        clips.push(drawn.or(areas.last().copied()).unwrap_or(BoxArea::Border));
        fixed.push(fix);
    }
    let l = FillLayers {
        image: images.into(),
        position: positions.into(),
        size: sizes.into(),
        repeat: repeats.into(),
        origin: origins.into(),
        clip: clips.into(),
        fixed: fixed.into(),
    };
    Some((l, color))
}

/// `counter-reset` and friends: names with optional numbers.
fn counters(c: &mut Cur, default: i32) -> Option<Rc<[(Rc<str>, i32)]>> {
    if c.eat_ident("none") {
        return Some(Rc::new([]));
    }
    let mut out = Vec::new();
    while let Some(t) = c.bump() {
        let Token::Ident(n) = t else { return None };
        let n = n.clone();
        out.push((n, c.number().map_or(default, |v| v as i32)));
    }
    Some(out.into())
}

/// What `white-space` says about spaces, and whether lines stay whole.
pub(crate) fn white_space(text: &str) -> Option<(&'static str, bool)> {
    let text = text.trim().to_ascii_lowercase();
    if let Some(v) = WhiteSpace::from_keyword(&text) {
        return Some(v.parts());
    }
    let (mut collapse, mut nowrap) = (None, None);
    for k in text.split_whitespace() {
        let known = ["collapse", "preserve", "preserve-breaks", "preserve-spaces", "break-spaces"].into_iter().find(|c| *c == k);
        match k {
            "wrap" | "nowrap" if nowrap.is_none() => nowrap = Some(k == "nowrap"),
            _ if collapse.is_none() => collapse = Some(known?),
            _ => return None,
        }
    }
    (collapse.is_some() || nowrap.is_some()).then(|| (collapse.unwrap_or("collapse"), nowrap.unwrap_or(false)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::tokenize;

    fn styled(css: &str) -> ComputedStyle {
        let mut parent = ComputedStyle::default();
        parent.text_mut().font_size = 20.0;
        let ctx = ApplyContext { parent: &parent, root_font_size: 16.0, viewport: Viewport::default(), fonts: &NoFonts, sibling: (1, 1), is_root: false, element: None };
        let mut s = ComputedStyle::inherit_from(&parent);
        for d in crate::parser::parse_declarations(css) {
            apply(&mut s, &d.name, &d.value, &ctx);
        }
        s
    }

    #[test]
    fn shorthands() {
        let s = styled("margin: 1px auto 2em; border: solid red; border-left: 0; padding-inline: 3px 4px");
        assert_eq!(s.margin, [Size::Lp(Lp::px(1.0)), Size::Auto, Size::Lp(Lp::px(40.0)), Size::Auto]);
        assert_eq!((s.border(TOP), s.border(LEFT)), (3.0, 0.0));
        assert_eq!(s.border_color[TOP], Some(Color::rgb(255, 0, 0)));
        assert_eq!((&s.padding[LEFT], &s.padding[RIGHT]), (&Lp::px(3.0), &Lp::px(4.0)));

        let s = styled("font: italic 700 12px/1.5 'My Font', Arial, sans-serif; flex: 2");
        assert_eq!((s.text.font_size, s.text.font_weight, s.text.italic), (12.0, 700.0, true));
        assert_eq!(s.text.line_height, LineHeight::Number(1.5));
        assert_eq!(&*s.text.font_family[0], "My Font");
        assert_eq!((s.flex_grow, s.flex_shrink, s.flex_basis), (2.0, 1.0, Size::Lp(Lp::ZERO)));
    }

    #[test]
    fn invalid_values_are_ignored() {
        let s = styled("width: 5px; width: 5; width: banana; color: red; color: nope");
        assert_eq!(s.width, Size::Lp(Lp::px(5.0)));
        assert_eq!(s.text.color, Color::rgb(255, 0, 0));
    }

    #[test]
    fn backgrounds() {
        let s = styled("background: url(a.png) no-repeat right 10px top 50% / cover, linear-gradient(to right, red, blue 50%) #fff");
        assert_eq!(s.background.image.len(), 2);
        assert_eq!(s.background.repeat[0], (Repeat::No, Repeat::No));
        assert_eq!(s.background.size[0], BgSize::Cover);
        assert_eq!(s.background.position[0], (Lp::Linear { px: -10.0, pct: 1.0 }, Lp::pct(0.5)));
        assert_eq!(s.background_color, Some(Color::WHITE));
        assert!(matches!(&s.background.image[1], Image::Gradient(g) if matches!(g.line, crate::gradient::Line::Linear { angle, .. } if angle == 90.0)));
    }

    #[test]
    fn grid_and_wide_keywords() {
        let s = styled("grid-template-columns: repeat(2, 1fr) minmax(10px, 2fr) [end]; grid-area: main; width: 3px; width: initial; color: inherit");
        assert_eq!(s.grid_columns.len(), 3);
        assert_eq!(s.grid_placement[3], GridLine::Name("main".into()));
        assert_eq!(s.width, Size::Auto);
        assert!(supports("display", &tokenize("grid")));
        assert!(!supports("display", &tokenize("masonry")));
        assert!(!supports("frobnicate", &tokenize("1px")));
    }
}
