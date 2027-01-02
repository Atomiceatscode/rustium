//! The styles of highlighted text (CSS Pseudo-Elements 4 §3). They are
//! inherited from the highlight of the same kind around an element, and not
//! from the element.

use crate::cascade::Stylist;
use crate::style::Shadow;
use crate::tokenizer::Token;
use crate::{Color, ComputedStyle, FontUnits, MatchContext, PseudoElement};
use rustium_dom::{Document, NodeId};
use std::rc::Rc;
use std::sync::Mutex;

/// The names in `::highlight()`. They count from one, as zero stands for `*`.
static NAMES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The number for a name.
pub fn highlight_number(name: &str) -> u32 {
    let mut l = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let i = l.iter().position(|n| n == name).unwrap_or_else(|| {
        l.push(name.to_string());
        l.len() - 1
    });
    i as u32 + 1
}
/// What `::highlight(*)` applies to besides its own.
pub const ANY: PseudoElement = PseudoElement::Highlight(0);

/// A colour that may be that of the text below.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ink {
    Current,
    Given(Color),
}
impl Ink {
    pub fn on(self, text: Color) -> Color {
        match self {
            Ink::Current => text,
            Ink::Given(c) => c,
        }
    }
}

/// What a highlight does to text.
#[derive(Clone, Debug, Default)]
pub struct HighlightLook {
    /// The colour, if it changes.
    pub color: Option<Color>,
    pub background: Option<Ink>,
    /// The colours for the insides and the outlines of the glyphs, and how wide those are.
    pub fill: Option<Color>,
    pub stroke: Option<(f32, Color)>,
    /// The style with the lines to add.
    pub lines: Option<Rc<ComputedStyle>>,
    pub shadow: Vec<Shadow>,
    /// The page has said something about colours, which may be that there are none.
    pub plain: bool,
}

impl Stylist {
    /// What a highlight looks like in an element with the style `own`. `outer`
    /// is what it looks like around the element.
    #[allow(clippy::too_many_arguments)]
    pub fn highlight(
        &self,
        doc: &Document,
        n: NodeId,
        kind: PseudoElement,
        own: &ComputedStyle,
        outer: Option<&Rc<HighlightLook>>,
        root_size: f32,
        ctx: &MatchContext,
        fonts: &dyn FontUnits,
    ) -> Option<Rc<HighlightLook>> {
        // Lengths are relative to the element.
        let mut base = own.clone();
        let text = Rc::make_mut(&mut base.text);
        text.shadow = Default::default();
        if let Some(c) = outer.and_then(|o| o.color) {
            text.color = c;
        }
        let around = text.color;
        let given = self.declared(doc, n, kind, &base, root_size, ctx, fonts);
        if given.is_empty() {
            return outer.cloned();
        }
        let s = self.style_element(doc, n, Some(kind), &base, root_size, ctx, fonts, None);
        let mut look = outer.map(|o| (**o).clone()).unwrap_or_default();
        let has = |names: &[&str]| given.iter().any(|g| names.contains(&&*g.0));
        let current = given.iter().any(|g| &*g.0 == "color" && matches!(&g.1[..], [Token::Ident(i)] if ["currentcolor", "inherit", "unset"].iter().any(|w| i.eq_ignore_ascii_case(w))));
        look.plain |= has(&["color", "background", "background-color", "all"]);
        if has(&["color", "all"]) && !(current && s.text.color == around && outer.is_none_or(|o| o.color.is_none())) {
            look.color = Some(s.text.color);
        }
        if has(&["background", "background-color", "all"]) {
            look.background = Some(s.background_color.map_or(Ink::Current, Ink::Given)).filter(|b| !matches!(b, Ink::Given(c) if c.a == 0));
        }
        if has(&["-webkit-text-fill-color"]) {
            look.fill = Some(s.text_fill());
        }
        if has(&["-webkit-text-stroke", "-webkit-text-stroke-width", "-webkit-text-stroke-color"]) {
            look.stroke = s.text_stroke();
        }
        if has(&["text-shadow"]) {
            look.shadow = s.text.shadow.to_vec();
        }
        if given.iter().any(|g| g.0.starts_with("text-decoration") || g.0.starts_with("text-underline")) {
            look.lines = Some(Rc::new(s)).filter(|s| s.text_decoration.any());
        }
        Some(Rc::new(look))
    }

    /// The whole style of a highlight in an element with the style `own`, as
    /// scripts see it. `outer` is that of the same kind around the element, and
    /// tells whether anything has been said about the colour of its text.
    #[allow(clippy::too_many_arguments)]
    pub fn highlight_style(
        &self,
        doc: &Document,
        n: NodeId,
        kind: PseudoElement,
        own: &ComputedStyle,
        outer: Option<&(ComputedStyle, bool)>,
        root_size: f32,
        ctx: &MatchContext,
        fonts: &dyn FontUnits,
    ) -> (ComputedStyle, bool) {
        // Nobody is told which links were visited.
        let mut base = own.plain.as_deref().unwrap_or(own).clone();
        let text = Rc::make_mut(&mut base.text);
        text.shadow = outer.map(|o| o.0.text.shadow.clone()).unwrap_or_default();
        let given = self.declared(doc, n, kind, &base, root_size, ctx, fonts);
        // `currentcolor` is that of the text itself.
        if let Some((o, _)) = outer.filter(|o| o.1 && !given.iter().any(|g| &*g.0 == "color" && matches!(&*g.1, [Token::Ident(i)] if i.eq_ignore_ascii_case("currentcolor")))) {
            Rc::make_mut(&mut base.text).color = o.text.color;
        }
        let mut s = self.style_element(doc, n, Some(kind), &base, root_size, ctx, fonts, None);
        let has = |names: &[&str]| given.iter().any(|g| names.contains(&&*g.0));
        let colored = outer.is_some_and(|o| o.1) || has(&["color", "all"]);
        if let Some((o, _)) = outer {
            if !has(&["background", "background-color", "all"]) {
                s.background_color = o.background_color;
            }
            for name in ["text-decoration-line", "text-decoration-color", "text-decoration-style", "text-decoration-thickness"] {
                if !has(&["text-decoration", "all", name]) {
                    crate::properties::copy_value(&mut s, o, name);
                }
            }
        }
        (s, colored)
    }
}
