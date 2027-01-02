//! What the same words and letters came out as a moment ago, in the styles
//! that text has most. Nothing of it outlasts a layout.

use crate::fonts::{FontContext, ShapedText};
use rustium_css::style::TextStyle;
use rustium_dom::quick::HashMap;
use std::rc::Rc;

pub(crate) struct Recent {
    style: Rc<TextStyle>,
    rtl: Option<bool>,
    /// How much closer two characters are.
    pairs: HashMap<(char, char), f32>,
    /// Words with the width of the spaces after them.
    words: HashMap<Box<str>, (ShapedText, f32)>,
}

const STYLES: usize = 8;
const WORDS: usize = 4000;

impl FontContext {
    /// The place of a style among the recent ones.
    fn recent(&mut self, s: &Rc<TextStyle>, rtl: Option<bool>) -> usize {
        if let Some(i) = self.recent.iter().position(|r| Rc::ptr_eq(&r.style, s) && r.rtl == rtl) {
            return i;
        }
        if let Some(i) = self.recent.iter().position(|r| r.rtl == rtl && *r.style == **s) {
            self.recent[i].style = s.clone();
            return i;
        }
        if self.recent.len() == STYLES {
            self.recent.remove(0);
        }
        self.recent.push(Recent { style: s.clone(), rtl, pairs: HashMap::default(), words: HashMap::default() });
        self.recent.len() - 1
    }

    /// How much closer two characters are than their widths suggest.
    pub(crate) fn kerning(&mut self, a: char, b: char, s: &Rc<TextStyle>, rtl: Option<bool>) -> f32 {
        let i = self.recent(s, rtl);
        if let Some(k) = self.recent[i].pairs.get(&(a, b)) {
            return *k;
        }
        let mut buf = [0; 4];
        let alone = self.shape_run_to(a.encode_utf8(&mut buf), s, rtl).width + self.shape_run_to(b.encode_utf8(&mut buf), s, rtl).width;
        let k = self.shape_run_to(&String::from_iter([a, b]), s, rtl).width - alone;
        self.recent[i].pairs.insert((a, b), k);
        k
    }

    pub(crate) fn word(&mut self, text: &str, s: &Rc<TextStyle>, rtl: Option<bool>) -> Option<(ShapedText, f32)> {
        let i = self.recent(s, rtl);
        self.recent[i].words.get(text).cloned()
    }

    pub(crate) fn keep_word(&mut self, text: &str, s: &Rc<TextStyle>, rtl: Option<bool>, word: &(ShapedText, f32)) {
        let i = self.recent(s, rtl);
        let words = &mut self.recent[i].words;
        if words.len() < WORDS && text.len() < 40 {
            words.insert(text.into(), word.clone());
        }
    }
}
