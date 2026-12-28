//! Text that runs from right to left (UAX #9, CSS Writing Modes 4 §2).

use crate::*;
use unicode_bidi::{BidiInfo, Level};

/// Whether text can have characters that go from right to left.
fn turns(text: &str) -> bool {
    let to_left = |c: char| {
        matches!(c as u32, 0x590..=0x8ff | 0x200f | 0x202b | 0x202e | 0x2067 | 0xfb1d..=0xfdff | 0xfe70..=0xfefe | 0x10800..=0x10fff | 0x1e800..=0x1efff)
    };
    !text.is_ascii() && text.chars().any(to_left)
}

/// How deep each byte of a text is embedded: even levels run to the right, odd
/// ones to the left. The second list has the level of the paragraph that it is
/// in. Without a direction (`rtl`) each paragraph finds out its own. `None`
/// where everything goes to the right.
pub(crate) fn levels(text: &str, rtl: Option<bool>) -> Option<(Vec<u8>, Vec<u8>)> {
    if rtl != Some(true) && !turns(text) {
        return None;
    }
    let info = BidiInfo::new(text, rtl.map(|r| if r { Level::rtl() } else { Level::ltr() }));
    let mut bases = vec![rtl.unwrap_or(false) as u8; text.len() + 1];
    for p in &info.paragraphs {
        // The last one goes on to the end.
        let end = if p.range.end == text.len() { text.len() + 1 } else { p.range.end };
        bases[p.range.start..end].fill(p.level.number());
    }
    let mut levels: Vec<u8> = info.levels.iter().map(|l| l.number()).collect();
    // Tabs and the spaces before them are as deep as the paragraph.
    let mut before_tab = false;
    for (i, c) in text.bytes().enumerate().rev() {
        before_tab = c == b'\t' || before_tab && c == b' ';
        if before_tab {
            levels[i] = bases[i];
        }
    }
    Some((levels, bases))
}

/// How deep each byte of a text is, unless everything goes to the right.
pub fn text_levels(text: &str, rtl: bool) -> Option<Vec<u8>> {
    levels(text, Some(rtl)).map(|l| l.0)
}

/// The order from left to right of pieces of a line with these levels.
pub fn order(levels: &[u8]) -> Vec<usize> {
    let mut all: Vec<usize> = (0..levels.len()).collect();
    let highest = levels.iter().copied().max().unwrap_or(0);
    let Some(lowest) = levels.iter().copied().filter(|l| l % 2 == 1).min() else { return all };
    for level in (lowest..=highest).rev() {
        let mut i = 0;
        while i < all.len() {
            let n = all[i..].iter().take_while(|&&k| levels[k] >= level).count();
            all[i..i + n].reverse();
            i += n.max(1);
        }
    }
    all
}

impl FontContext {
    /// Shapes a line of text, parts of which may go to the left.
    pub fn shape_line(&mut self, text: &str, s: &TextStyle) -> ShapedText {
        let Some((levels, _)) = levels(text, Some(s.rtl)) else { return self.shape(text, s) };
        let mut runs = Vec::new();
        let mut from = 0;
        for at in 1..=text.len() {
            if at == text.len() || levels[at] != levels[from] {
                runs.push((from, at));
                from = at;
            }
        }
        let mut out = ShapedText::default();
        for i in order(&runs.iter().map(|r| levels[r.0]).collect::<Vec<_>>()) {
            let (from, to) = runs[i];
            let t = self.shape_run_to(&text[from..to], s, Some(levels[from] % 2 == 1));
            out.glyphs.extend(t.glyphs.iter().map(|g| Glyph { x: g.x + out.width, at: g.at + from as u32, ..*g }));
            out.width += t.width;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_of_levels() {
        assert_eq!(order(&[0, 0, 0]), [0, 1, 2]);
        assert_eq!(order(&[0, 1, 1, 0]), [0, 2, 1, 3]);
        assert_eq!(order(&[1, 2, 2, 1]), [3, 1, 2, 0]);
    }

    #[test]
    fn plain_text_has_no_levels() {
        assert!(levels("abc (def)", Some(false)).is_none());
        let (all, bases) = levels("a \u{5d0}", None).unwrap();
        assert_eq!((all, bases[0]), (vec![0, 0, 1, 1], 0));
        assert_eq!(levels("a", Some(true)).unwrap().0, [2]);
    }
}
