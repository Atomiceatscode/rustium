//! Space between scripts, and in the punctuation of Chinese and Japanese
//! (`text-autospace` and `text-spacing-trim`, CSS Text 4 §8).

use crate::fonts::{FontContext, ShapedText};
use rustium_css::style::*;
use unicode_properties::{GeneralCategory, GeneralCategoryGroup, UnicodeGeneralCategory};

/// A change to the space at a character.
pub(crate) struct Spacing {
    /// Where in the text the character is.
    pub at: usize,
    kind: Kind,
    size: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Space comes before it.
    Before,
    /// Punctuation goes without the empty half at its start.
    Start,
    /// Or at its end.
    End,
}

#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Open,
    Close,
    Middle,
    Other,
}

fn mark(c: char, locale: Locale) -> Mark {
    match c {
        // Elsewhere these are as narrow as in Latin.
        '“' | '”' | '‘' | '’' if locale == Locale::Other => Mark::Other,
        '（' | '［' | '｛' | '｟' | '「' | '『' | '【' | '〔' | '〖' | '〘' | '〚' | '〝' | '《' | '〈' | '“' | '‘' | '(' | '[' | '{' => Mark::Open,
        '）' | '］' | '｝' | '｠' | '」' | '』' | '】' | '〕' | '〗' | '〙' | '〛' | '〞' | '〟' | '》' | '〉' | '”' | '’' | ')' | ']' | '}' => Mark::Close,
        '、' | '。' | '，' | '．' if locale == Locale::TraditionalChinese => Mark::Middle,
        '、' | '。' | '，' | '．' => Mark::Close,
        '：' | '；' if locale == Locale::SimplifiedChinese => Mark::Close,
        '：' | '；' | '・' | '\u{3000}' => Mark::Middle,
        _ => Mark::Other,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Script {
    Ideograph,
    Letter,
    Digit,
    Other,
}

fn script(c: char) -> Script {
    let n = c as u32;
    if c < '\u{2e80}' {
        if c.is_ascii_digit() {
            return Script::Digit;
        }
    } else if matches!(n, 0x2e80..=0x2fd5 | 0x3005..=0x3007 | 0x3021..=0x3029 | 0x3038..=0x303b | 0x3041..=0x309f | 0x30a1..=0x30fa | 0x30fc..=0x30ff
        | 0x31c0..=0x31ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0x1aff0..=0x1b16f | 0x20000..=0x3ffff)
    {
        return Script::Ideograph;
    } else if matches!(n, 0xff01..=0xff60) {
        return Script::Other;
    }
    match c.general_category() {
        GeneralCategory::DecimalNumber => Script::Digit,
        _ if c.general_category_group() == GeneralCategoryGroup::Letter => Script::Letter,
        _ => Script::Other,
    }
}

/// Which borders of ideographs get space: with letters, and with digits.
fn spaced(s: &TextStyle) -> (bool, bool) {
    let Some(v) = s.raw_value("text-autospace") else { return (false, false) };
    let has = |k: &str| v.iter().any(|t| t.is_ident(k));
    let all = has("normal") || has("auto");
    (all || has("ideograph-alpha"), all || has("ideograph-numeric"))
}

pub(crate) fn is_mark(c: char) -> bool {
    !c.is_ascii() && c.general_category_group() == GeneralCategoryGroup::Mark
}

/// Finds where the space in a text has to change. `styles` says where each
/// style begins.
pub(crate) fn find<'a>(text: &str, styles: impl Iterator<Item = (usize, &'a TextStyle)>) -> Vec<Spacing> {
    let mut out = Vec::new();
    // All of it is about characters that are not in most texts.
    if !text.chars().any(|c| matches!(c, '\u{2e80}'..='\u{ffef}' | '\u{1aff0}'..)) {
        return out;
    }
    let mut styles = styles.peekable();
    let Some(mut style) = styles.next().map(|s| s.1) else { return out };
    let rules = |s: &TextStyle| (spaced(s), !s.raw_value("text-spacing-trim").is_some_and(|v| v.iter().any(|t| t.is_ident("space-all"))));
    let mut rule = rules(style);
    let mut last: Option<(usize, char, Mark, f32, bool)> = None;
    for (at, c) in text.char_indices() {
        while let Some((_, s)) = styles.next_if(|s| s.0 <= at) {
            style = s;
            rule = rules(style);
        }
        if is_mark(c) || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            continue;
        }
        let ((letters, digits), trims) = rule;
        let size = style.font_size;
        let upright = style.is_central() && style.text_orientation == TextOrientation::Upright;
        let now = mark(c, style.locale);
        if let Some((before, p, was, was_size, stood)) = last {
            if (letters || digits) && !(if script(c) == Script::Ideograph { stood } else { upright }) {
                let wants = match (script(p), script(c)) {
                    (Script::Ideograph, Script::Letter) | (Script::Letter, Script::Ideograph) => letters,
                    (Script::Ideograph, Script::Digit) | (Script::Digit, Script::Ideograph) => digits,
                    _ => false,
                };
                if wants {
                    out.push(Spacing { at, kind: Kind::Before, size });
                }
            }
            if trims {
                if now == Mark::Open && !c.is_ascii() && was != Mark::Other {
                    out.push(Spacing { at, kind: Kind::Start, size });
                }
                if was == Mark::Close && !p.is_ascii() && matches!(now, Mark::Close | Mark::Middle) {
                    out.push(Spacing { at: before, kind: Kind::End, size: was_size });
                }
            }
        }
        last = Some((at, c, now, size, upright));
    }
    out.sort_by_key(|s| s.at);
    out
}

impl Spacing {
    /// Moves what was shaped from the piece of text that starts at `from`, and
    /// says how much space there is before that. Only `word` bytes are shown.
    pub fn apply(&self, t: &mut ShapedText, word: usize, from: usize, rtl: bool, fonts: &FontContext) -> f32 {
        let at = (self.at - from) as u32;
        if at as usize >= word {
            return if at == 0 && self.kind == Kind::Before { self.size / 8.0 } else { 0.0 };
        }
        let past = |g: &crate::fonts::Glyph| if rtl { g.at < at } else { g.at >= at };
        if self.kind == Kind::Before {
            let gap = self.size / 8.0;
            if at == 0 {
                return gap;
            }
            t.glyphs.iter_mut().filter(|g| past(g)).for_each(|g| g.x += gap);
            t.width += gap;
            return 0.0;
        }
        let Some(i) = t.glyphs.iter().position(|g| g.at == at) else { return 0.0 };
        let next = t.glyphs.get(i + 1).map_or(t.width, |g| g.x);
        let g = &t.glyphs[i];
        // Only punctuation as wide as an ideograph has such halves.
        if (next - g.x - self.size).abs() > 0.05 * self.size || !fonts.has_half_forms(g.face, g.upright.is_some()) {
            return 0.0;
        }
        let half = self.size / 2.0;
        let first = if self.kind == Kind::Start { i } else { i + 1 };
        t.glyphs[i].advance -= half;
        t.glyphs[i].lead += if self.kind == Kind::Start { half } else { 0.0 };
        t.glyphs[first..].iter_mut().for_each(|g| g.x -= half);
        t.width -= half;
        0.0
    }
}
