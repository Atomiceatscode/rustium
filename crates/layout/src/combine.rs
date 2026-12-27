//! `text-combine-upright`: a few characters side by side in the place of one
//! in vertical text (CSS Writing Modes 4 §9.1).

use crate::boxes::{BoxId, BoxTree};
use crate::{BoxKind, FontContext};
use rustium_css::style::{ComputedStyle, Display, LineHeight, TextAlign, TextOrientation, WhiteSpace, WritingMode};
use rustium_css::values::{Lp, Size};
use std::rc::Rc;

/// Whether the text of an element is to be combined.
pub(crate) fn combines(s: &ComputedStyle) -> bool {
    matches!(s.text.writing_mode, WritingMode::VerticalRl | WritingMode::VerticalLr) && s.text.raw_is("text-combine-upright", "all")
}

/// The style of the square that the text is in.
pub(crate) fn square(of: &ComputedStyle) -> ComputedStyle {
    let mut s = ComputedStyle::inherit_from(of);
    s.unicode_bidi = of.unicode_bidi;
    s.display = Display::InlineBlock;
    let em = s.text.font_size;
    let t = s.text_mut();
    (t.writing_mode, t.text_orientation) = (WritingMode::HorizontalTb, TextOrientation::Mixed);
    (t.line_height, t.text_align) = (LineHeight::Px(em), TextAlign::Center);
    let keeps = matches!(t.white_space, WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces);
    t.white_space = if keeps { WhiteSpace::Pre } else { WhiteSpace::Nowrap };
    (t.letter_spacing, t.text_indent) = (Lp::ZERO, Default::default());
    (s.width, s.height) = (Size::Lp(Lp::px(em)), Size::Lp(Lp::px(em)));
    s
}

/// Makes what is wider than its square narrower: with narrow characters of the
/// font if there are any, or by force.
pub(crate) fn squeeze(tree: &mut BoxTree, fonts: &mut FontContext) {
    let squares: Vec<(BoxId, BoxId)> = std::mem::take(&mut tree.combined);
    for (outer, text) in squares {
        let BoxKind::Text(t) = &tree.get(text).kind else { continue };
        let keeps = tree.get(text).style.text.white_space == WhiteSpace::Pre;
        let mut t = if keeps { t.to_string() } else { t.split_ascii_whitespace().collect::<Vec<_>>().join(" ") };
        if t.chars().nth(1).is_some() {
            Rc::make_mut(&mut tree.get_mut(text).style).text_mut().text_transform.full_width = false;
        }
        if t.chars().nth(1).is_some() && t.contains(|c| matches!(c, '\u{ff01}'..='\u{ff5e}')) {
            // Wide forms are not wanted next to others.
            t = t.chars().map(|c| if matches!(c, '\u{ff01}'..='\u{ff5e}') { (c as u32 - 0xfee0) as u8 as char } else { c }).collect();
            tree.get_mut(text).kind = BoxKind::Text(t.as_str().into());
        }
        let mut style = (*tree.get(text).style).clone();
        let em = style.text.font_size;
        let mut width = fonts.shape_run_to(&t, &style.text, None).width;
        let narrow = match t.chars().count() {
            2 => Some(b"hwid"),
            3 => Some(b"twid"),
            4 => Some(b"qwid"),
            _ => None,
        };
        if let Some(tag) = narrow.filter(|tag| fonts.offers(&style.text, tag)) {
            let mut o = (*style.text.font_options).clone();
            o.features.push((*tag, 1));
            style.text_mut().font_options = Rc::new(o);
            let less = fonts.shape_run_to(&t, &style.text, None).width;
            if less <= em * 1.001 || less < width {
                width = less;
                tree.get_mut(text).style = Rc::new(style);
            }
        }
        if width > em * 1.001 {
            let mut s = (*tree.get(outer).style).clone();
            let side = Size::Lp(Lp::px((em - width) / 2.0));
            s.width = Size::Lp(Lp::px(width));
            (s.margin[1], s.margin[3]) = (side.clone(), side);
            s.scale = Some([em / width, 1.0, 1.0]);
            tree.get_mut(outer).style = Rc::new(s);
        }
    }
}
