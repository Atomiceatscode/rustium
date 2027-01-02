//! Inline formatting contexts: white space processing, line breaking and
//! vertical alignment (CSS Text 3, CSS Inline 3, CSS 2 §9.4.2 and §10.8).

use crate::block::Flow;
use crate::boxes::*;
use crate::fonts::is_joining;
use crate::*;
use rustium_css::tokenizer::Token;
use std::borrow::Cow;
use unicode_linebreak::linebreaks;
use unicode_segmentation::UnicodeSegmentation;

/// A piece of inline content that lines never break inside of, except when
/// `overflow-wrap` allows it.
#[derive(Clone, Debug)]
pub(crate) struct Segment {
    kind: Kind,
    /// Width without trailing spaces.
    width: f32,
    /// Trailing spaces, which hang when they end a line.
    space: f32,
    spaces: u32,
    /// A line may end after this segment.
    breakable: bool,
    /// Width of the hyphen shown if a line ends here.
    hyphen: f32,
    /// The character that this hyphen comes after, or stands for.
    hyphen_at: u32,
    /// How deep it is embedded: at odd levels it goes to the left.
    level: u8,
    /// The level of the paragraph it is in.
    base: u8,
    /// It is a tab, whose width depends on where it is.
    tab: bool,
    /// Its spaces can be seen at the end of a line, too.
    visible: bool,
    /// A line may end after this if there is no other place for that, which
    /// may matter to the narrowest width, too.
    loose: Option<OverflowWrap>,
    /// How far an annotation goes over the text beside it.
    over: f32,
    /// Justified lines can have space after this, though it is not one, and
    /// before these glyphs of it.
    after: bool,
    within: Option<Rc<[u32]>>,
}

impl Segment {
    /// How many places for more space there are inside of it.
    fn places(&self) -> u32 {
        self.within.as_ref().map_or(0, |w| w.len() as u32)
    }
}

#[derive(Clone, Debug)]
enum Kind {
    Open(BoxId),
    Close(BoxId),
    Text(BoxId, Rc<ShapedText>),
    Atomic(BoxId),
    Float(BoxId),
    Abs(BoxId),
    /// A list marker shape inside the text.
    Marker(Rc<Marker>, Shape),
    /// Around some text with an annotation, whose box it is.
    Ruby(BoxId),
    RubyEnd(BoxId, Rc<Fragment>),
    /// A forced break, and its box if it has one.
    Break(Option<BoxId>),
}

#[derive(Clone)]
enum Flat {
    Ruby(BoxId),
    RubyEnd(BoxId),
    Marker(Rc<Marker>, Shape),
    Open(BoxId),
    Close(BoxId),
    Text(BoxId, usize, usize),
    Atomic(BoxId),
    Float(BoxId),
    Abs(BoxId),
    Break(Option<BoxId>),
}

/// Collects the text of a whole inline formatting context, so that white
/// space collapses and line break opportunities are found across elements.
struct Flattener {
    text: String,
    /// Where each byte comes from in its node, in UTF-16 units.
    origin: Vec<u32>,
    items: Vec<Flat>,
    /// Where in the text each item is.
    places: Vec<usize>,
    /// What starts the directions of text that are in effect, by element.
    within: Vec<&'static str>,
    after_space: bool,
}

fn wraps(s: &ComputedStyle) -> bool {
    !s.text.white_space.parts().1
}

/// The characters that set the direction of text in an element, and those that
/// end it (CSS Writing Modes 4 §2.4.1).
fn controls(s: &ComputedStyle) -> (&'static str, &'static str) {
    let by = |rtl, ltr| if s.text.rtl { rtl } else { ltr };
    match s.unicode_bidi {
        UnicodeBidi::Normal => ("", ""),
        UnicodeBidi::Embed => (by("\u{202b}", "\u{202a}"), "\u{202c}"),
        UnicodeBidi::Isolate => (by("\u{2067}", "\u{2066}"), "\u{2069}"),
        UnicodeBidi::Override => (by("\u{202e}", "\u{202d}"), "\u{202c}"),
        UnicodeBidi::IsolateOverride => (by("\u{2068}\u{202e}", "\u{2068}\u{202d}"), "\u{202c}\u{2069}"),
        UnicodeBidi::Plaintext => ("\u{2068}", "\u{2069}"),
    }
}

impl Flattener {
    fn item(&mut self, i: Flat) {
        self.places.push(self.text.len());
        self.items.push(i);
    }

    /// Text with annotations: each belongs to what is between it and the one before.
    fn add_ruby(&mut self, tree: &BoxTree, id: BoxId) {
        let kids = &tree.get(id).children;
        let note = |c: BoxId| {
            let b = tree.get(c);
            b.style.display == Display::RubyText && !b.style.is_floating() && !b.style.is_out_of_flow()
        };
        let mut from = 0;
        for (i, &c) in kids.iter().enumerate() {
            if !note(c) {
                continue;
            }
            let spaced = std::mem::replace(&mut self.after_space, true);
            let start = self.text.len();
            self.item(Flat::Ruby(c));
            self.add_boxes(tree, &kids[from..i]);
            // A space at the end is not a part of it.
            if self.after_space && self.text.len() > start {
                if let Some(Flat::Text(_, _, end)) = self.items.last_mut() {
                    if *end == self.text.len() && self.text.ends_with(' ') {
                        *end -= 1;
                        self.text.pop();
                        self.origin.truncate(self.text.len());
                    }
                }
                self.after_space = false;
            }
            if self.text.len() == start {
                self.after_space = spaced;
            }
            self.item(Flat::RubyEnd(c));
            from = i + 1;
        }
        // Spaces after the last annotation do not count, either.
        let blank = |&c: &BoxId| matches!(&tree.get(c).kind, BoxKind::Text(t) if t.chars().all(is_collapsible));
        if from == 0 || !kids[from..].iter().all(blank) {
            self.add_boxes(tree, &kids[from..]);
        }
    }

    fn add_children(&mut self, tree: &BoxTree, id: BoxId) {
        self.add_boxes(tree, &tree.get(id).children);
    }

    fn add_boxes(&mut self, tree: &BoxTree, boxes: &[BoxId]) {
        for &c in boxes {
            let b = tree.get(c);
            match &b.kind {
                BoxKind::Text(t) => self.add_text(c, t, &b.style, b.start),
                BoxKind::LineBreak => self.add_break(Some(c)),
                _ if b.style.is_out_of_flow() => self.item(Flat::Abs(c)),
                _ if b.style.is_floating() => self.item(Flat::Float(c)),
                BoxKind::Inline => {
                    self.item(Flat::Open(c));
                    let (start, end) = controls(&b.style);
                    self.text.push_str(start);
                    self.within.push(start);
                    if b.style.display == Display::Ruby {
                        self.add_ruby(tree, c);
                    } else {
                        self.add_children(tree, c);
                    }
                    self.within.pop();
                    self.text.push_str(end);
                    self.item(Flat::Close(c));
                }
                _ => {
                    self.item(Flat::Atomic(c));
                    self.text.push('\u{fffc}');
                    self.after_space = false;
                }
            }
        }
    }

    fn add_break(&mut self, id: Option<BoxId>) {
        self.text.push('\n');
        self.item(Flat::Break(id));
        // Directions end with a paragraph, and start again in the next.
        self.text.extend(self.within.iter().copied());
        self.after_space = true;
    }

    fn add_text(&mut self, id: BoxId, text: &str, s: &ComputedStyle, first: u32) {
        let preserve = preserves_space(s);
        let keep_newlines = preserve || s.text.white_space.keeps_lines();
        let mut start = self.text.len();
        let mut in_word = crate::letters::in_word(&self.text);
        let mut source = first;
        // What a run of spaces has already become.
        let mut spaced = false;
        for (at, c) in text.char_indices() {
            let here = source;
            source += c.len_utf16() as u32;
            self.origin.resize(self.text.len(), here);
            match c {
                '\n' if keep_newlines => {
                    if self.text.len() > start {
                        self.item(Flat::Text(id, start, self.text.len()));
                    }
                    self.add_break(None);
                    start = self.text.len();
                    in_word = false;
                    continue;
                }
                c if is_collapsible(c) => {
                    let space = if s.text.text_transform.full_width { '\u{3000}' } else { ' ' };
                    if preserve {
                        self.text.push(if c == '\t' { c } else { space });
                        self.after_space = false;
                    } else if !self.after_space && !std::mem::replace(&mut spaced, true) && !joins(&self.text, &text[at..], &s.text) {
                        self.text.push(space);
                        self.after_space = true;
                    }
                    self.origin.resize(self.text.len(), here);
                    in_word = false;
                    continue;
                }
                '\u{ad}' if s.text.hyphens == Hyphens::None => continue,
                c if crate::fonts::is_control(c) => {
                    self.text.push(c);
                    self.origin.resize(self.text.len(), here);
                    continue;
                }
                '\u{2061}'..='\u{2065}' => continue,
                _ => {}
            }
            spaced = false;
            match crate::letters::changed(c, &text[..at], &text[at + c.len_utf8()..], in_word, &s.text) {
                Some(new) => self.text.push_str(&new),
                None => self.text.push(c),
            }
            self.origin.resize(self.text.len(), here);
            in_word = crate::letters::stays_in_word(c, in_word);
            self.after_space = false;
        }
        if self.text.len() > start {
            self.item(Flat::Text(id, start, self.text.len()));
        }
    }
}

/// Whether justified lines have space between all letters.
fn by_letter(s: &ComputedStyle) -> bool {
    s.raw("text-justify").is_some_and(|v| v.iter().any(|t| t.is_ident("inter-character") || t.is_ident("distribute")))
}

/// Where in the `n` bytes at `from` a justified line can have more space:
/// before characters, or in front of all of it at 0. After spaces is
/// another matter.
fn spread_places(text: &str, from: usize, n: usize, s: &ComputedStyle) -> Vec<u32> {
    let letters = by_letter(s);
    if s.raw("text-justify").is_some_and(|v| v.iter().any(|t| t.is_ident("inter-word"))) {
        return Vec::new();
    }
    // Their letters are joined.
    let cursive = |c: char| matches!(c as u32, 0x600..=0x8ff | 0x1800..=0x18af | 0xa840..=0xa87f | 0xfb50..=0xfdff | 0xfe70..=0xfefc);
    let piece = &text[from..from + n];
    if !letters && piece.is_ascii() && text[..from].ends_with(|c: char| c.is_ascii()) {
        return Vec::new();
    }
    let wide = |c: char| matches!(c as u32, 0x2e80..=0x312f | 0x3190..=0x9fff | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff00..=0xffef | 0x1f000..=0x1faff | 0x20000..=0x3ffff);
    let unseen = |c: &char| !crate::spacing::is_mark(*c) && !matches!(*c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    let mut last = text[..from].chars().rev().find(unseen);
    let mut out = Vec::new();
    for (i, c) in piece.char_indices().filter(|(_, c)| unseen(c)) {
        let joined = last.is_none_or(|p| is_collapsible(p) || p == '\u{a0}');
        if !joined && (letters && !(cursive(c) && last.is_some_and(cursive)) || wide(c) || last.is_some_and(wide)) {
            out.push(i as u32);
        }
        last = Some(c);
    }
    out
}

/// Whether a new line in the source between two texts goes away, instead of
/// becoming a space (CSS Text 3 §4.1.3).
fn joins(before: &str, rest: &str, s: &TextStyle) -> bool {
    let spaces = rest.len() - rest.trim_start_matches(is_collapsible).len();
    if !rest[..spaces].contains('\n') {
        return false;
    }
    let unseen = |c: &char| !matches!(c, '\u{ad}' | '\u{200c}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}');
    let (Some(a), Some(b)) = (before.chars().rev().find(unseen), rest[spaces..].chars().find(unseen)) else { return false };
    if a == '\u{200b}' || b == '\u{200b}' {
        return true;
    }
    let hangul = |c: char| matches!(c as u32, 0x1100..=0x11ff | 0x3130..=0x318f | 0xa960..=0xa97f | 0xac00..=0xd7ff | 0xffa0..=0xffdc);
    let wide = |c: char| is_wide(c) && !hangul(c) || matches!(c as u32, 0xff61..=0xff9f | 0xffe0..=0xffe6);
    // Punctuation is as wide as the text around it is.
    let native = matches!(s.locale, Locale::Japanese | Locale::SimplifiedChinese | Locale::TraditionalChinese);
    let mark = |c: char| matches!(c, '\u{a7}' | '\u{b7}' | '\u{d7}' | '\u{2010}'..='\u{203b}');
    let wide_mark = |c: char| matches!(c as u32, 0x3001..=0x3003 | 0x3008..=0x3020 | 0x3030 | 0x30a0 | 0x30fb | 0xfe30..=0xfe6f | 0xff01..=0xff0f | 0xff1a..=0xff20 | 0xff3b..=0xff40 | 0xff5b..=0xff65);
    wide(a) && wide(b) || native && (wide(a) && mark(b) || mark(a) && wide(b) || wide_mark(a) || wide_mark(b))
}

/// What is on a line, from left to right. Boxes know whether they have the
/// edge that they start or end with.
#[derive(Clone, Copy)]
enum Step {
    Open(BoxId, bool),
    Close(bool),
    Item(usize),
}

/// An inline box being laid out on the current line.
struct OpenBox {
    id: BoxId,
    fragment: Fragment,
    edges: Edges,
    baseline: f32,
    /// Its line will be turned over.
    upside_down: bool,
}

/// Vertical position of an inline box while a line is being measured.
#[derive(Clone, Copy)]
struct Level {
    /// Index of the alignment group.
    group: usize,
    /// Baseline within the group, growing downwards.
    baseline: f32,
    /// Extent of the box for the line height, around the baseline.
    above: f32,
    below: f32,
    ascent: f32,
    descent: f32,
    x_height: f32,
    font_size: f32,
    /// Boxes without a baseline line up by their middle.
    central: bool,
    /// The side of boxes that the top of the text is on.
    over: usize,
}

/// Boxes aligned to each other by their baselines. The first group is the
/// line itself; `vertical-align: top` and `bottom` start new ones.
struct Group {
    top: f32,
    bottom: f32,
    align: VerticalAlign,
}

impl Group {
    fn empty(align: VerticalAlign) -> Group {
        Group { top: f32::INFINITY, bottom: f32::NEG_INFINITY, align }
    }
    fn include(&mut self, top: f32, bottom: f32) {
        self.top = self.top.min(top);
        self.bottom = self.bottom.max(bottom);
    }
}

impl Layouter<'_> {
    /// The metrics that text is aligned by.
    pub(crate) fn line_metrics(&mut self, s: &TextStyle) -> FontMetrics {
        let m = self.fonts.metrics(s);
        if !s.is_central() {
            return m;
        }
        let half = (m.ascent + m.descent) / 2.0;
        FontMetrics { ascent: half, descent: half, ..m }
    }

    pub(crate) fn line_height(&mut self, s: &ComputedStyle) -> f32 {
        match s.text.line_height {
            LineHeight::Normal => self.fonts.metrics(&s.text).normal_line_height(),
            // The font size is rounded to layout units before multiplying.
            LineHeight::Number(n) => unit(n * nearest_unit(s.text.font_size)),
            LineHeight::Px(p) => nearest_unit(p),
        }
    }

    /// Splits an inline formatting context into shaped segments.
    fn segments(&mut self, id: BoxId) -> Rc<Vec<Segment>> {
        if let Some(s) = self.segments.get(&id) {
            return s.clone();
        }
        let tree = self.tree;
        let b = tree.get(id);
        if let Some(s) = b.pieces.borrow().as_ref() {
            self.segments.insert(id, s.clone());
            return s.clone();
        }
        let mut f = Flattener {
            text: String::new(),
            origin: Vec::new(),
            items: Vec::new(),
            places: Vec::new(),
            within: Vec::new(),
            after_space: true,
        };
        if matches!(b.style.unicode_bidi, UnicodeBidi::Override | UnicodeBidi::IsolateOverride) {
            let start = if b.style.text.rtl { "\u{202e}" } else { "\u{202d}" };
            f.within.push(start);
            f.text.push_str(start);
        }
        if let Some(m) = b.marker.as_ref().filter(|_| b.style.text.list_style_inside) {
            match &m.content {
                MarkerContent::Text(t) => {
                    let start = f.text.len();
                    f.text.push_str(t);
                    f.item(Flat::Text(id, start, f.text.len()));
                }
                MarkerContent::Shape(s) => f.item(Flat::Marker(m.clone(), *s)),
            }
        }
        f.add_children(tree, id);
        let rtl = (b.style.unicode_bidi != UnicodeBidi::Plaintext).then_some(b.style.text.rtl);
        let levels = if b.style.text.is_upright() {
            None
        } else {
            bidi::levels(&f.text, rtl)
        };

        let mut allowed = vec![false; f.text.len() + 1];
        let texts = || f.items.iter().filter_map(|i| if let Flat::Text(c, start, end) = *i { Some((&tree.get(c).style, start, end)) } else { None });
        // What the rules are about, for which some characters count as others.
        let mut sample = Cow::Borrowed(&f.text[..]);
        if f.text.contains('\t') {
            // Lines end after tabs as they do after spaces.
            sample = Cow::Owned(f.text.replace('\t', " "));
        }
        let within = texts().any(|(s, ..)| s.text.word_break == WordBreak::BreakAll);
        let (sample, places) = if sample.is_ascii() && !within { (sample, None) } else { stand_ins(&sample, texts()) };
        break_opportunities(&sample, places.as_deref(), &mut allowed);
        // Spaces go together at the end of a line.
        for (i, c) in f.text.char_indices().filter(|(_, c)| is_other_space(*c)) {
            if f.text[..i].ends_with(|c| c == ' ' || is_other_space(c)) {
                allowed[i] = false;
            }
            if f.text[i + c.len_utf8()..].starts_with(' ') {
                allowed[i + c.len_utf8()] = false;
            }
        }
        for (s, start, end) in texts() {
            word_break(&f.text, start, end, &s.text, &mut allowed);
        }
        let mut hyphenated = Vec::new();
        if texts().any(|(s, ..)| s.text.hyphens == Hyphens::Auto && wraps(s)) {
            hyphenate(&f.text, &texts().collect::<Vec<_>>(), &mut hyphenated);
        }
        hyphenated.iter().for_each(|&i| allowed[i] = true);
        allowed[f.text.len()] = false;
        let mut out: Vec<Segment> = Vec::new();
        // The last piece of text and its final character, while the next one
        // can still be kerned against it.
        let mut previous: Option<(usize, BoxId, char)> = None;
        let plain = |kind| Segment { kind, width: 0.0, space: 0.0, spaces: 0, breakable: false, hyphen: 0.0, hyphen_at: 0, level: 0, base: 0, tab: false, visible: false, loose: None, over: 0.0, after: false, within: None };
        let justify = |s: &ComputedStyle, name| s.raw(name).is_some_and(|v| v.iter().any(|t| t.is_ident("justify")));
        let spread = b.style.text.text_align == TextAlign::Justify || justify(&b.style, "text-align-last");
        // The inline boxes around the current item.
        let mut around = vec![id];
        // Where the edges of boxes keep letters apart.
        let mut walls = Vec::new();
        for (item, at) in f.items.iter().zip(&f.places) {
            if let Flat::Open(b) | Flat::Close(b) = item {
                let e = self.edges(*b, 0.0);
                let side = self.side(*b, matches!(item, Flat::Open(_)));
                if e.margin[side] + e.bp(side) != 0.0 {
                    walls.push(*at);
                }
            }
        }
        let spacing = crate::spacing::find(&f.text, texts().map(|(s, start, _)| (start, &*s.text)));
        for (index, item) in f.items.iter().enumerate() {
            match item {
                Flat::Open(c) => around.push(*c),
                Flat::Close(_) => drop(around.pop()),
                _ => {}
            }
            // Tabs in markers have their own stops.
            let marked = if f.text.contains('\t') { around.iter().rev().copied().find(|b| tree.get(*b).is_marker) } else { None };
            let joins = match item {
                Flat::Ruby(_) | Flat::RubyEnd(_) => false,
                Flat::Open(c) | Flat::Close(c) => {
                    let e = self.edges(*c, 0.0);
                    let side = if matches!(item, Flat::Open(_)) { LEFT } else { RIGHT };
                    e.margin[side] + e.bp(side) == 0.0
                }
                Flat::Text(..) | Flat::Abs(_) => true,
                _ => false,
            };
            if !joins {
                previous = None;
            }
            // Things that are not text are as deep as what is around them.
            let place = f.places[index];
            let base = levels.as_ref().map_or(0, |l| l.1[place]);
            let level = levels.as_ref().map_or(0, |(all, bases)| match item {
                Flat::Atomic(_) => all[place],
                Flat::Marker(..) | Flat::Break(_) => base,
                _ if place == 0 || place >= all.len() || bases[place - 1] != base || f.text.as_bytes()[place - 1] == b'\n' => base,
                _ => all[place - 1].min(all[place]),
            });
            let plain = |kind| Segment { level, base, ..plain(kind) };
            match item.clone() {
                Flat::Open(c) => out.push(plain(Kind::Open(c))),
                Flat::Close(c) => out.push(plain(Kind::Close(c))),
                Flat::Float(c) => out.push(plain(Kind::Float(c))),
                Flat::Ruby(c) => out.push(plain(Kind::Ruby(c))),
                Flat::RubyEnd(c) => {
                    let end = plain(Kind::RubyEnd(c, Rc::new(Fragment::new(tree.get(c).style.clone(), None, 0.0, 0.0))));
                    self.close_ruby(c, end, &mut out);
                }
                Flat::Abs(c) => out.push(plain(Kind::Abs(c))),
                Flat::Break(c) => out.push(plain(Kind::Break(c))),
                Flat::Marker(m, s) => {
                    let width = self.shape_metrics(s, &m.style).advance;
                    let alone = matches!(f.items.get(index + 1), Some(Flat::Text(_, a, e)) if &f.text[*a..*e] == "\u{200b}");
                    let breakable = wraps(&b.style) && !alone;
                    out.push(Segment { width, breakable, ..plain(Kind::Marker(m, s)) });
                }
                Flat::Atomic(c) => {
                    let breakable = match next_content(&f.items, index, &around) {
                        Some((shared, next)) => {
                            // Not before a space, which goes on this line.
                            let open = match next {
                                Flat::Text(_, at, _) => {
                                    let after = f.places[index] + '\u{fffc}'.len_utf8();
                                    f.text[*at..].starts_with(|c: char| c == '\u{a0}' || c.is_ascii_punctuation()) || allowed[after..=*at].contains(&true)
                                }
                                _ => true,
                            };
                            wraps(self.style(shared)) && open
                        }
                        None => false,
                    };
                    if let Some(l) = out.iter_mut().rev().find(|s| matches!(s.kind, Kind::Text(..) | Kind::Atomic(_))).filter(|_| spread) {
                        l.after = matches!(l.kind, Kind::Text(..)) && l.space == 0.0 && by_letter(&b.style);
                    }
                    out.push(Segment { breakable, ..plain(Kind::Atomic(c)) })
                }
                Flat::Text(c, start, end) => {
                    let s = &tree.get(c).style;
                    let wrap = wraps(s);
                    // The boundary to the next item belongs to the box around both.
                    let mut loose = None;
                    let end_wraps = match next_content(&f.items, index, &around) {
                        Some((shared, next)) => {
                            let spaced = !wrap && f.text[start..end].ends_with(' ');
                            // Isolation marks may sit in between.
                            let open = match next {
                                Flat::Text(_, at, _) => allowed[end..=*at].contains(&true),
                                Flat::Atomic(_) => {
                                    let at = f.text[end..].find('\u{fffc}').map_or(end, |i| end + i);
                                    f.text[..end].ends_with(|c: char| c == '\u{a0}' || c.is_ascii()) || allowed[end..=at].contains(&true)
                                }
                                _ => true,
                            };
                            let around = self.style(shared);
                            let words = matches!(next, Flat::Text(_, at, _) if !f.text[*at..].starts_with(' ')) && !f.text[start..end].ends_with(' ');
                            loose = Some(around.text.wrapping()).filter(|w| *w != OverflowWrap::Normal && words && wraps(around));
                            wraps(self.style(shared)) && open && !spaced
                        }
                        None => false,
                    };
                    let mut from = start;
                    let size = s.text.font_size;
                    let (tighter, mut room) = (s.text.letter_spacing.resolve(size) < 0.0 || s.text.word_spacing.resolve(size) < 0.0, 0.0);
                    for at in start + 1..=end {
                        let turns = levels.as_ref().is_some_and(|(l, _)| at != end && l[at] != l[at - 1]);
                        let bytes = f.text.as_bytes();
                        let tab = at != end && bytes[at] == b'\t' || bytes[at - 1] == b'\t';
                        if at != end && !allowed[at] && !turns && !tab {
                            continue;
                        }
                        let level = levels.as_ref().map_or(0, |(l, _)| l[from]);
                        let to = levels.as_ref().map(|_| level % 2 == 1);
                        let piece = &f.text[from..at];
                        let from_at = from;
                        let origin = &f.origin[from.min(f.origin.len())..];
                        from = at;
                        let beside = |c: Option<char>, at: usize| c.filter(|c| is_joining(*c) && walls.binary_search(&at).is_err());
                        let around = if piece.is_ascii() {
                            [None; 2]
                        } else {
                            let seen = |c: &char| !matches!(c, '\u{202a}'..='\u{202e}');
                            [beside(f.text[..from_at].chars().rev().find(seen), from_at), beside(f.text[at..].chars().find(seen), at)]
                        };
                        // Spaces that stay have their place in lines that never wrap.
                        // So do those that lines can end between.
                        let stays = preserves_space(s) && (!wrap || s.text.white_space == WhiteSpace::BreakSpaces);
                        let word = if stays { piece } else { piece.trim_end_matches(|c| c == ' ' || is_other_space(c)) };
                        // `<wbr>` works even where wrapping is off.
                        let breakable = if at != end { wrap && allowed[at] } else { end_wraps || piece == "\u{200b}" };
                        let hyphen = if breakable && (piece.ends_with('\u{ad}') || hyphenated.binary_search(&at).is_ok()) {
                            self.shape_hyphen(s).width.max(f32::MIN_POSITIVE)
                        } else {
                            0.0
                        };
                        let spaces = piece.bytes().rev().take_while(|b| *b == b' ').count() as u32;
                        let visible = piece.len() - word.len() > spaces as usize;
                        let tab = piece == "\t";
                        let (mut shaped, mut space) = if tab { (self.fonts.shape(" ", &s.text), 0.0) } else { self.shape_piece(piece, word.len(), around, &s.text, to) };
                        if tab {
                            // It gets its size when the line does.
                            shaped.width = self.tab_stop(marked.map_or(&b.style, |b| &tree.get(b).style), s.text.tab_size);
                            if wrap && !stays {
                                space = std::mem::take(&mut shaped.width);
                            }
                        }
                        for s in spacing.iter().filter(|s| (from_at..at).contains(&s.at)) {
                            let before = s.apply(&mut shaped, word.len(), from_at, to == Some(true), &self.fonts);
                            // What is before a letter goes with what the line has before it.
                            if let Some((i, ..)) = previous.filter(|_| before != 0.0) {
                                out[i].space += before;
                            }
                        }
                        // Spacing never makes a text narrower than nothing.
                        if tighter {
                            shaped.width = shaped.width.max(-room);
                            space = space.max(-room - shaped.width);
                            room += shaped.width + space;
                        }
                        let mut within = None;
                        if spread && !tab {
                            let places = spread_places(&f.text, from_at, word.len(), s);
                            let before = out.iter_mut().rev().find(|s| matches!(s.kind, Kind::Text(..) | Kind::Atomic(_) | Kind::Break(_)));
                            if let Some(l) = before.filter(|l| l.spaces == 0 && places.first() == Some(&0)) {
                                l.after = true;
                            }
                            let find = |p: &u32| match to {
                                Some(true) => shaped.glyphs.iter().rposition(|g| g.at == *p).map(|i| i as u32 + 1),
                                _ => shaped.glyphs.iter().position(|g| g.at == *p).map(|i| i as u32),
                            };
                            let mut found: Vec<u32> = places.iter().filter(|p| **p > 0).filter_map(find).collect();
                            found.sort_unstable();
                            within = Some(found).filter(|f| !f.is_empty()).map(Into::into);
                        }
                        for g in &mut shaped.glyphs {
                            g.at = origin.get(g.at as usize).copied().unwrap_or(0);
                        }
                        if let (Some((i, b, last)), Some(first)) = (previous, piece.chars().next()) {
                            if out[i].level == level && !(is_joining(last) && is_joining(first)) && same_font(&tree.get(b).style.text, &s.text) {
                                out[i].space += self.fonts.kerning(last, first, &s.text, to);
                            }
                        }
                        previous = piece.chars().last().map(|l| (out.len(), c, l));
                        let last = piece.char_indices().last().map_or(0, |c| c.0);
                        out.push(Segment {
                            hyphen_at: origin.get(last).copied().unwrap_or(0),
                            width: shaped.width,
                            space,
                            spaces,
                            breakable,
                            hyphen,
                            level,
                            base,
                            tab,
                            visible,
                            loose: loose.filter(|_| at == end && !breakable),
                            over: 0.0,
                            after: false,
                            within,
                            kind: Kind::Text(c, Rc::new(shaped)),
                        });
                    }
                }
            }
        }
        if out.iter().any(|s| matches!(s.kind, Kind::RubyEnd(..))) {
            self.overhang(&mut out);
        }
        let out = Rc::new(out);
        // What has been laid out twice will be again.
        if b.lined.replace(true) && !out.iter().any(|s| matches!(s.kind, Kind::Ruby(_) | Kind::RubyEnd(..) | Kind::Marker(..))) {
            *b.pieces.borrow_mut() = Some(out.clone());
        }
        self.segments.insert(id, out.clone());
        out
    }

    fn include_strut(&self, l: Level, groups: &mut [Group]) {
        groups[l.group].include(l.baseline - l.above, l.baseline + l.below);
    }

    /// Where `line-height` is `normal`, fallback fonts can make a line taller.
    fn include_fallbacks(&mut self, id: BoxId, t: &ShapedText, at: Level, groups: &mut [Group]) {
        let s = &self.tree.get(id).style.text;
        if s.line_height != LineHeight::Normal {
            return;
        }
        let mut seen = self.fonts.primary_face(s);
        for g in &t.glyphs {
            if seen == Some(g.face) {
                continue;
            }
            seen = Some(g.face);
            let m = self.fonts.face_metrics(g.face, s.font_size);
            let lh = m.normal_line_height();
            let ascent = if at.central { (m.ascent + m.descent) / 2.0 } else { m.ascent };
            let above = ascent + ((lh - m.ascent - m.descent) / 2.0).floor();
            groups[at.group].include(at.baseline - above, at.baseline - above + lh);
        }
    }

    /// The distance between tab stops.
    fn tab_stop(&mut self, s: &ComputedStyle, (n, is_length): (f32, bool)) -> f32 {
        if is_length { n } else { n * self.fonts.shape(" ", &s.text).width }
    }

    /// Makes a tab reach to the next stop when it is `x` from where the
    /// content of its block starts.
    fn size_tab(&mut self, seg: &mut Segment, x: f32, id: BoxId) {
        let Kind::Text(b, t) = &mut seg.kind else { return };
        let s = &self.tree.get(*b).style;
        let block = &self.tree.get(if self.tree.get(*b).is_marker { *b } else { id }).style;
        let stop = self.tab_stop(block, s.text.tab_size);
        let mut w = 0.0;
        if stop > 0.0 {
            w = ((x + 0.01) / stop).floor() * stop + stop - x;
            // Stops that are too close are passed over.
            if w < self.fonts.shape("0", &block.text).width / 2.0 {
                w += stop;
            }
        }
        if wraps(s) && s.text.white_space != WhiteSpace::BreakSpaces {
            seg.space = w;
        } else {
            Rc::make_mut(t).width = w;
            seg.width = w;
        }
    }

    /// What is shown where a word is broken.
    fn shape_hyphen(&mut self, s: &ComputedStyle) -> ShapedText {
        if let Some(Token::String(c)) = s.raw("hyphenate-character").and_then(|v| v.first()) {
            return self.fonts.shape(c, &s.text);
        }
        let has = self.fonts.primary_face(&s.text).is_some_and(|f| self.fonts.covers(f, '\u{2010}'));
        self.fonts.shape(if has { "\u{2010}" } else { "-" }, &s.text)
    }

    /// Shows the hyphen of a line that ends at a soft one.
    fn add_hyphen(&mut self, segs: &mut Rc<Vec<Segment>>, start: usize, end: usize) {
        let is_text = |s: &Segment| matches!(s.kind, Kind::Text(..) | Kind::Atomic(_));
        let Some(i) = (start..end).rev().find(|&i| is_text(&segs[i])).filter(|&i| segs[i].hyphen > 0.0) else { return };
        let s = &mut Rc::make_mut(segs)[i];
        if let Kind::Text(b, t) = &mut s.kind {
            let mut hyphen = self.shape_hyphen(&self.tree.get(*b).style);
            hyphen.glyphs.iter_mut().for_each(|g| g.at = s.hyphen_at);
            let t = Rc::make_mut(t);
            if s.level % 2 == 1 {
                t.glyphs.iter_mut().for_each(|g| g.x += hyphen.width);
                t.glyphs.splice(0..0, hyphen.glyphs.iter().copied());
            } else {
                t.glyphs.extend(hyphen.glyphs.iter().map(|g| Glyph { x: g.x + t.width, ..*g }));
            }
            t.width += hyphen.width;
            s.width = t.width;
            s.hyphen = 0.0;
        }
    }

    /// Shapes a word with the spaces after it. Returns the word and the
    /// width of the spaces.
    fn shape_piece(&mut self, piece: &str, word: usize, around: [Option<char>; 2], s: &Rc<TextStyle>, rtl: Option<bool>) -> (ShapedText, f32) {
        let plain = around == [None; 2];
        if let Some(w) = plain.then(|| self.fonts.word(piece, s, rtl)).flatten() {
            return w;
        }
        let out = self.shape_new_piece(piece, word, around, s, rtl);
        if plain {
            self.fonts.keep_word(piece, s, rtl, &out);
        }
        out
    }
    fn shape_new_piece(&mut self, piece: &str, word: usize, around: [Option<char>; 2], s: &TextStyle, rtl: Option<bool>) -> (ShapedText, f32) {
        let mut t = self.fonts.shape_within(piece, around, s, rtl);
        if word == piece.len() {
            return (t, 0.0);
        }
        let n = t.glyphs.iter().take_while(|g| (g.at as usize) < word).count();
        if t.glyphs[n..].iter().any(|g| (g.at as usize) < word) || n == t.glyphs.len() {
            // Right-to-left text, where the spaces come first.
            let alone = self.fonts.shape_within(&piece[..word], [around[0], None], s, rtl);
            let space = t.width - alone.width;
            return (alone, space);
        }
        let width = t.glyphs[n].x;
        t.glyphs.truncate(n);
        let space = t.width - width;
        t.width = width;
        (t, space)
    }

    pub(crate) fn inline_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let first = self.tree.get(id).first_line.clone();
        let (lo, hi) = self.lines_intrinsic(id);
        let (a, b) = first.map_or((0.0, 0.0), |f| self.lines_intrinsic(f.container));
        (lo.max(a), hi.max(b))
    }
    fn lines_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let segs = self.segments(id);
        let how = self.style(id).text.text_indent.clone();
        let by = if how.by.has_pct() { 0.0 } else { how.by.resolve(0.0) };
        let indent_of = |first, forced| if how.applies(first, forced) { by } else { 0.0 };
        // Where a line begins that comes from wrapping, and one after a break.
        let (indent, wrapped, broken) = (indent_of(true, false), indent_of(false, false), indent_of(false, true));
        let (mut min, mut max) = (0.0f32, 0.0f32);
        let (mut run, mut line, mut floats) = (indent, indent, 0.0f32);
        // Spaces count only once something follows them on the line.
        let mut hanging = 0.0;
        let mut run_hangs = false;
        // Preserved spaces count, too, where the text ends.
        let mut kept = false;
        for s in segs.iter() {
            let mut sized;
            let mut s = s;
            if s.tab {
                sized = s.clone();
                self.size_tab(&mut sized, line + hanging, id);
                s = &sized;
            }
            if let Kind::Text(b, _) = s.kind {
                kept = self.style(b).text.white_space == WhiteSpace::PreWrap;
            } else {
                (run, line) = (unit_up(run), unit_up(line));
            }
            let anywhere = match &s.kind {
                Kind::Text(b, t) => {
                    let s = self.style(*b);
                    (s.text.wrapping() == OverflowWrap::Anywhere && wraps(s)).then(|| widest_cluster(t))
                }
                _ => None,
            };
            if let Some(w) = anywhere {
                min = min.max(run).max(w);
                line += std::mem::take(&mut hanging) + s.width;
                max = max.max(line + floats);
                hanging = s.space;
                (run, run_hangs) = (wrapped, false);
                continue;
            }
            let (lo, hi) = match s.kind {
                Kind::Open(b) | Kind::Close(b) => {
                    let e = self.edges(b, 0.0);
                    let side = self.side(b, matches!(s.kind, Kind::Open(_)));
                    let w = e.margin[side] + e.bp(side);
                    (w, w)
                }
                Kind::Text(..) | Kind::Marker(..) | Kind::Ruby(_) | Kind::RubyEnd(..) => (s.width, s.width),
                Kind::Atomic(b) => self.outer_intrinsic(b),
                Kind::Float(b) => {
                    let (lo, hi) = self.outer_intrinsic(b);
                    min = min.max(lo);
                    floats += hi;
                    max = max.max(line + floats);
                    continue;
                }
                Kind::Abs(_) => continue,
                Kind::Break(_) => {
                    max = max.max(line + floats + if kept { hanging } else { 0.0 });
                    (run, line, floats, hanging) = (broken, broken, 0.0, 0.0);
                    continue;
                }
            };
            if hi != 0.0 || s.space != 0.0 {
                line += hanging;
                run += if run_hangs { hanging } else { 0.0 };
                hanging = 0.0;
            }
            run += lo;
            line += hi;
            min = min.max(run + s.hyphen);
            max = max.max(line + floats);
            hanging += s.space;
            if s.breakable || s.loose == Some(OverflowWrap::Anywhere) {
                (run, run_hangs) = (wrapped, false);
            } else if s.space != 0.0 {
                run_hangs = true;
            }
        }
        max = max.max(line + floats + if kept { hanging } else { 0.0 });
        (min, max)
    }

    pub(crate) fn inline_contents(&mut self, id: BoxId, cw: f32, ch: Option<f32>, flow: &mut Flow) -> Contents {
        let mut out = self.lines_of(id, cw, ch, flow);
        self.resolve_pieces(&mut out, cw, false);
        out
    }

    fn lines_of(&mut self, id: BoxId, cw: f32, ch: Option<f32>, flow: &mut Flow) -> Contents {
        let room = std::mem::take(&mut self.room);
        let [mut trims_start, trims_end] = self.trim.filter(|t| t.0 == id).map_or([false; 2], |t| t.1);
        let mut slack = 0.0;
        // Blocks are put on lines once, and nobody else needs the pieces then.
        let once = !self.segments.contains_key(&id);
        let mut segs = self.segments(id);
        // The first line has its own boxes, all in one that the others lack.
        let mut first = self.tree.get(id).first_line.clone().map(|f| (std::mem::replace(&mut segs, self.segments(f.container)), f));
        let style = &self.tree.get(first.as_ref().map_or(id, |f| f.1.container)).style;
        let wraps_here = wraps(style);
        let mut out = Contents::default();
        let around = self.decorations.clone();
        self.fit_decorations(style);
        let mut starts = Vec::new();
        let mut beside = (0.0, room[0]);
        let mut any = false;
        // Atomic boxes, laid out when first reached.
        let mut atoms: HashMap<usize, Fragment> = HashMap::default();
        // Inline boxes that continue from the previous line.
        let mut open: Vec<BoxId> = Vec::new();
        let mut placed_floats = 0;
        let mut strut = self.line_height(style);
        let how = style.text.text_indent.clone();
        let by = unit(how.by.resolve(cw));
        let indent_of = |first, forced| if how.applies(first, forced) { by } else { 0.0 };
        let mut indent = indent_of(true, false);
        let mut y = 0.0;
        let mut pos = 0;
        let mut lines = Vec::new();
        let mut initial = None;
        let mut inset = Some(0.0).filter(|_| style.text.wrap_style != rustium_css::style::WrapStyle::Balance);
        while pos < segs.len() && self.clamp != Some(0) {
            let mut deferred = Vec::new();
            // The state before each of the floats that follow something on this
            // line, and the first float that has to come after the line.
            let mut before_floats: Vec<(usize, crate::block::Floats, usize, usize)> = Vec::new();
            let mut held = usize::MAX;
            let mut content = false;
            let mut forced = false;
            let mut last_break: Option<usize> = None;
            // Some boxes start again on every line, and end there.
            let (before, after) = open.iter().map(|&b| self.repeated_edges(b, cw)).fold((0.0, 0.0), |a, b| (a.0 + b.0, a.1 + b.1));
            let (mut x, mut room) = (indent + before, after);
            let mut i = pos;
            // How tall the line has become so far, about.
            let mut tall = strut;
            let mut band = flow.floats.line_band(flow.y + y, tall, flow.x, flow.x + cw);
            let end = loop {
                if segs.get(i).is_some_and(|s| s.tab) {
                    let at = band.0 - flow.x + x;
                    self.size_tab(&mut Rc::make_mut(&mut segs)[i], at, id);
                }
                let Some(s) = segs.get(i) else { break i };
                match s.kind {
                    Kind::Open(b) => {
                        let (e, side) = (self.edges(b, cw), self.side(b, true));
                        x += e.margin[side] + e.bp(side);
                        room += self.repeated_edges(b, cw).1;
                    }
                    Kind::Close(b) => {
                        let (e, side) = (self.edges(b, cw), self.side(b, false));
                        x += e.margin[side] + e.bp(side);
                        room -= self.repeated_edges(b, cw).1;
                        if last_break == Some(i) {
                            last_break = Some(i + 1);
                        }
                    }
                    Kind::Break(_) => {
                        forced = true;
                        // Elements that end here do not continue below.
                        let closes = segs[i + 1..].iter().take_while(|s| matches!(s.kind, Kind::Close(_))).count();
                        break i + 1 + closes;
                    }
                    Kind::Abs(_) => {}
                    Kind::Float(b) => {
                        if last_break == Some(i) {
                            last_break = Some(i + 1);
                        }
                        if i >= placed_floats {
                            placed_floats = i + 1;
                            if !content && self.tree.initials.contains_key(&b) {
                                let s = self.tree.get(id).style.clone();
                                let (f, down) = self.layout_initial(b, &s, (cw, ch), flow, y, indent);
                                beside = (0.0, down - y);
                                (y, indent) = (down, 0.0);
                                (x, room, i) = (before, after, i + 1);
                                initial = Some(out.children.len());
                                out.push(f, cw, ch);
                                band = flow.floats.line_band(flow.y + y, tall, flow.x, flow.x + cw);
                                continue;
                            }
                            let w = self.intrinsic_float_width(b, cw);
                            let hanging = segs[pos..i].iter().rev().find(|s| matches!(s.kind, Kind::Text(..) | Kind::Atomic(_))).map_or(0.0, |s| s.space);
                            if content && (x - hanging + w > band.1 - band.0 || !deferred.is_empty() || i >= held) {
                                deferred.push((i, b));
                            } else {
                                if content {
                                    before_floats.push((i, flow.floats.clone(), out.children.len(), out.pending.len()));
                                }
                                let f = self.layout_float(b, cw, ch, flow, y);
                                out.push(f, cw, ch);
                                band = flow.floats.line_band(flow.y + y, tall, flow.x, flow.x + cw);
                            }
                        }
                    }
                    Kind::Ruby(_) => x += s.width,
                    Kind::Text(..) | Kind::Atomic(_) | Kind::Marker(..) | Kind::RubyEnd(..) => {
                        let w = match s.kind {
                            Kind::Atomic(b) => {
                                let e = self.edges(b, cw);
                                if let std::collections::hash_map::Entry::Vacant(v) = atoms.entry(i) {
                                    v.insert(self.layout(b, Constraint::new(cw, ch, Width::Shrink(cw))));
                                }
                                atoms[&i].w + e.margin_h()
                            }
                            _ => s.width,
                        };
                        // The floats before the text are known now.
                        let inset = match inset {
                            Some(w) => w,
                            None => *inset.insert(self.balanced_inset(&segs[i..], indent, strut, (cw, y), flow)),
                        };
                        let avail = band.1 - band.0 - inset;
                        // Beside a float there has to be room for a hyphen, too.
                        let w = if s.breakable && !content && band.1 - band.0 < cw { w + s.hyphen } else { w };
                        // More tabs hang along with what already does.
                        if x + w + room > avail + crate::SLACK && !(s.tab && w == 0.0 && content) {
                            if let Some(b) = last_break {
                                break b;
                            }
                            if !before_floats.is_empty() {
                                // The floats inside of what cannot be broken come after it.
                                let (at, floats, children, pending) = before_floats.swap_remove(0);
                                before_floats.clear();
                                *flow.floats = floats;
                                out.children.truncate(children);
                                out.pending.truncate(pending);
                                (held, placed_floats, tall) = (at, at, strut);
                                band = flow.floats.line_band(flow.y + y, tall, flow.x, flow.x + cw);
                                (x, room, i, content) = (indent + before, after, pos, false);
                                deferred.clear();
                                continue;
                            }
                            let ends = match &s.kind {
                                // Spaces at the end need no room, wherever they are.
                                Kind::Text(b, _) if s.spaces > 0 && s.width > 0.0 && s.space == 0.0 => s.spaces as f32 * self.fonts.shape(" ", &self.tree.get(*b).style.text).width,
                                _ => 0.0,
                            };
                            if wraps_here && band.1 - band.0 < cw && x + w - ends + room > avail + crate::SLACK {
                                // Move down past the floats that narrow the line.
                                if let Some(n) = flow.floats.next_line(flow.y + y) {
                                    y = n - flow.y;
                                    tall = strut;
                                    band = flow.floats.line_band(flow.y + y, tall, flow.x, flow.x + cw);
                                    (x, room, i, content) = (indent + before, after, pos, false);
                                    continue;
                                }
                            }
                            if let Kind::Text(b, t) = &s.kind {
                                let to_left = s.level % 2 == 1;
                                let s = self.style(*b);
                                if s.text.wrapping() != OverflowWrap::Normal && wraps(s) {
                                    // A glyph fits if the next one starts inside.
                                    let mut n = if to_left {
                                        t.glyphs.iter().rev().take_while(|g| x + t.width - g.x <= avail + crate::SLACK).count().min(t.glyphs.len() - 1)
                                    } else {
                                        t.glyphs.iter().skip(1).take_while(|g| x + g.x <= avail + crate::SLACK).count()
                                    };
                                    if n == 0 && !content {
                                        n = 1;
                                    }
                                    // Combined characters stay in one piece.
                                    let nth = |n: usize| if to_left { t.glyphs.iter().nth_back(n) } else { t.glyphs.get(n) };
                                    let joined = |n: usize| nth(n).is_some_and(|g| nth(n - 1).is_some_and(|h| g.at == h.at));
                                    while n > 0 && joined(n) {
                                        n += 1;
                                    }
                                    if n == 0 {
                                        break i;
                                    }
                                    if n < t.glyphs.len() {
                                        split(&mut segs, i, n);
                                        if let Some((rest, _)) = &mut first {
                                            split(rest, i - 1, n);
                                        }
                                        // Everything after the split moves by one.
                                        atoms = atoms.drain().map(|(k, f)| (k + (k > i) as usize, f)).collect();
                                        placed_floats += (placed_floats > i) as usize;
                                        break i + 1;
                                    }
                                }
                            }
                            if let Some(k) = segs[pos..i].iter().rposition(|s| s.loose.is_some()).filter(|_| wraps_here) {
                                break pos + k + 1;
                            }
                        }
                        if flow.floats.next_edge(flow.y + y).is_some() {
                            let h = match &s.kind {
                                Kind::Atomic(b) => atoms[&i].h + self.edges(*b, cw).margin_v(),
                                Kind::Text(b, _) => self.line_height(self.style(*b)),
                                _ => 0.0,
                            };
                            if h > tall {
                                tall = h;
                                let narrower = flow.floats.line_band(flow.y + y, tall, flow.x, flow.x + cw);
                                if narrower != band {
                                    // There are floats next to the lower part of it.
                                    band = narrower;
                                    (x, room, i, content, last_break) = (indent + before, after, pos, false, None);
                                    continue;
                                }
                            }
                        }
                        x += if matches!(s.kind, Kind::Text(..)) { s.width } else { w } + s.space;
                        content = true;
                        if s.breakable && (s.hyphen == 0.0 || x + s.hyphen <= band.1 - band.0 || last_break.is_none()) {
                            last_break = Some(i + 1);
                            let anywhere = matches!(s.kind, Kind::Text(b, _) if self.style(b).text.wrapping() != OverflowWrap::Normal);
                            if s.hyphen > 0.0 && anywhere && x + s.hyphen > band.1 - band.0 {
                                // Words that can end anywhere do so without one.
                                Rc::make_mut(&mut segs)[i].hyphen = 0.0;
                            }
                        }
                    }
                }
                i += 1;
            };
            // Always make progress, even if nothing fits.
            let mut end = end.max(pos + 1);
            // Floats after the break belong to the next line.
            if let Some((at, floats, children, pending)) = before_floats.into_iter().find(|f| f.0 >= end) {
                *flow.floats = floats;
                out.children.truncate(children);
                out.pending.truncate(pending);
                placed_floats = at;
                deferred.clear();
                band = flow.floats.line_band(flow.y + y, tall, flow.x, flow.x + cw);
            }
            if first.is_some() && end + 1 == segs.len() {
                end += 1;
            }
            if let Some(n) = deferred.iter().position(|f| f.0 >= end) {
                placed_floats = deferred[n].0;
                deferred.truncate(n);
            }
            let last = end == segs.len();
            let clamped = self.clamp == Some(1) && !last;
            if !last && !forced {
                self.add_hyphen(&mut segs, pos, end);
            }
            starts.push(out.children.len());
            self.trims_start = trims_start;
            self.dots_of = Some(id);
            let (h, now) = self.build_line(
                first.as_ref().map_or(id, |f| f.1.container),
                &segs[pos..end],
                pos,
                LineSpace { beside, x: band.0 - flow.x, y, width: band.1 - band.0, indent, cw, ch, justify: !(forced || last), clamped },
                &mut open,
                &mut atoms,
                &mut out,
            );
            if let Some(k) = initial.take().filter(|_| h > 0.0) {
                // Annotations move the first line down, and the letter too.
                let (_, above, _) = self.level(&self.tree.get(id).style.clone(), 0, 0.0);
                let by = self.line_baseline - y + above;
                if by > 0.0 && !self.tree.get(id).style.text.is_flipped() {
                    out.children[k].y += by;
                    flow.floats.sink_initial(by);
                }
            }
            if h > 0.0 {
                any = true;
                beside = now;
                if self.in_columns {
                    lines.push(y);
                }
                y += h - if std::mem::take(&mut trims_start) { self.slack[0] } else { 0.0 };
                slack = self.slack[1];
                indent = indent_of(false, forced);
                self.clamp = self.clamp.map(|n| n - 1);
            }
            for (_, b) in deferred {
                let f = self.layout_float(b, cw, ch, flow, y);
                out.push(f, cw, ch);
            }
            pos = end;
            if h > 0.0 {
                if let Some((rest, f)) = first.take() {
                    pos = if last { rest.len() } else { pos - 1 };
                    segs = rest;
                    open = open.iter().filter_map(|b| f.of.get(b).copied()).collect();
                    atoms = atoms.drain().map(|(k, f)| (k.saturating_sub(1), f)).collect();
                    placed_floats = placed_floats.saturating_sub(1);
                    strut = self.line_height(&self.tree.get(id).style);
                }
            }
        }
        // What the last annotations take of the space after the lines is used up.
        out.height = y + (beside.0 - room[1]).max(0.0);
        self.behind = if any && beside.0 == 0.0 { beside.1 } else { f32::NEG_INFINITY };
        if trims_end || self.clamp_trim && self.clamp == Some(0) {
            out.height = y - slack;
        }
        if once {
            self.segments.remove(&id);
        }
        shrink(&mut out.children);
        crate::decor::inset_lines(&mut out.children, &starts, &self.decorations, style.text.rtl);
        self.decorations = around;
        if std::mem::take(&mut self.sliced) {
            let mut widths = HashMap::default();
            join_pieces(&mut out.children, &mut widths, true);
            join_pieces(&mut out.children, &mut widths, false);
        }
        if !lines.is_empty() {
            lines.push(y);
            out.lines = Some(lines.into());
        }
        out
    }

    /// How much shorter lines can be than there is room for without there
    /// being more of them, for `text-wrap: balance`.
    fn balanced_inset(&mut self, segs: &[Segment], indent: f32, strut: f32, (cw, y): (f32, f32), flow: &Flow) -> f32 {
        const MAX_LINES: usize = 6;
        if !segs.iter().all(|s| !matches!(s.kind, Kind::Float(_) | Kind::Atomic(_) | Kind::Break(_))) {
            return 0.0;
        }
        let rooms: Vec<f32> = (0..=MAX_LINES)
            .map(|k| {
                let band = flow.floats.line_band(flow.y + y + k as f32 * strut, strut, flow.x, flow.x + cw);
                band.1 - band.0
            })
            .collect();
        // Words, and the spaces after them.
        let mut words = vec![(0.0, 0.0)];
        for s in segs {
            if let Some(w) = words.last_mut() {
                *w = (w.0 + w.1 + s.width, s.space);
                if s.width == 0.0 && s.space == 0.0 {
                    *w = (w.0 - w.1, w.1);
                }
            }
            if s.breakable {
                words.push((0.0, 0.0));
            }
        }
        let lines = |inset: f32| {
            let (mut n, mut x) = (0, indent);
            for (i, (w, space)) in words.iter().enumerate() {
                if i > 0 && x + w > rooms.get(n)? - inset + crate::SLACK {
                    (n, x) = (n + 1, 0.0);
                }
                if x + w > rooms.get(n)? - inset + crate::SLACK {
                    return None;
                }
                x += w + space;
            }
            Some(n + 1)
        };
        let wanted = match lines(0.0) {
            Some(n) if (2..=MAX_LINES).contains(&n) && self.clamp.is_none_or(|c| n <= c as usize) => n,
            _ => return 0.0,
        };
        let (mut lo, mut hi) = (0.0, rooms.iter().fold(cw, |a, b| a.min(*b)));
        while hi - lo > 1.0 {
            let mid = (lo + hi) / 2.0;
            if lines(mid).is_some_and(|n| n <= wanted) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }

    fn intrinsic_float_width(&mut self, id: BoxId, cw: f32) -> f32 {
        let e = self.edges(id, cw);
        self.used_width(id, &Constraint::new(cw, None, Width::Shrink(cw)), &e) + e.margin_h()
    }

    fn level(&mut self, s: &ComputedStyle, group: usize, baseline: f32) -> (Level, f32, f32) {
        let m = self.line_metrics(&s.text);
        let lh = self.line_height(s);
        // Whole-pixel leading keeps baselines crisp.
        let above = m.ascent + ((lh - m.ascent - m.descent) / 2.0).floor();
        let l = Level {
            group,
            baseline,
            above,
            below: lh - above,
            ascent: m.ascent,
            descent: m.descent,
            x_height: m.x_height,
            font_size: s.text.font_size,
            central: s.text.is_central(),
            over: if s.text.is_flipped() { BOTTOM } else { TOP },
        };
        (l, baseline - above, baseline - above + lh)
    }

    /// Enters an inline box, returning its level.
    fn open_level(&mut self, id: BoxId, parent: Level, groups: &mut Vec<Group>) -> Level {
        let s = self.style(id);
        let (mut group, mut baseline) = (parent.group, parent.baseline);
        match &s.vertical_align {
            VerticalAlign::Baseline => {}
            VerticalAlign::Sub => baseline += parent.font_size / 5.0 + 1.0,
            VerticalAlign::Super => baseline -= parent.font_size / 3.0 + 1.0,
            VerticalAlign::Length(l) => baseline -= l.resolve(self.line_height(s)),
            // The box is as tall as its line height.
            VerticalAlign::TextTop => baseline += self.level(s, group, 0.0).0.above - parent.ascent,
            VerticalAlign::TextBottom => baseline += parent.descent - self.level(s, group, 0.0).0.below,
            VerticalAlign::Middle => {
                let (l, ..) = self.level(s, group, 0.0);
                baseline += middle_shift(l.above, l.below, &parent);
            }
            VerticalAlign::BaselineMiddle => {
                let (l, ..) = self.level(s, group, 0.0);
                baseline += unit((l.above - l.below) / 2.0);
            }
            a @ (VerticalAlign::Top | VerticalAlign::Bottom) => {
                group = groups.len();
                baseline = 0.0;
                groups.push(Group::empty(a.clone()));
            }
        }
        let (l, top, bottom) = self.level(s, group, baseline);
        // In quirks mode, boxes only count where they contain text.
        let e = self.edges(id, 0.0);
        if !self.quirks || (0..4).any(|i| e.margin[i] + e.border[i] + e.padding[i] != 0.0) {
            groups[group].include(top, bottom);
        }
        l
    }

    /// Top of an atomic box's margin box within its alignment group.
    fn place_atomic(&mut self, id: BoxId, f: &Fragment, cw: f32, p: Level, groups: &mut Vec<Group>) -> (usize, f32) {
        let b = self.tree.get(id);
        let s = &b.style;
        let e = self.edges(id, cw);
        let h = f.h + e.margin_v();
        let from_over = |b: Option<f32>| if p.over == TOP { b } else { b.map(|b| f.h - b) };
        let source = s.raw("baseline-source").and_then(|v| v.first());
        let source = source.filter(|t| t.is_ident("first") || t.is_ident("last"));
        // Boxes without text, and those that clip, sit on the baseline.
        let ascent = match b.kind {
            BoxKind::Replaced(_) => None,
            _ if source.is_some_and(|t| t.is_ident("first")) => from_over(f.first_baseline),
            _ if source.is_some() => from_over(f.last_baseline),
            BoxKind::Flex | BoxKind::Grid | BoxKind::Table | BoxKind::Math(_) => from_over(f.first_baseline),
            _ if matches!(s.appearance, Appearance::Checkbox | Appearance::Radio) => {
                // The bottom border edge, whatever the margin.
                return self.place_at(p, s, h, f.h + e.margin[p.over], groups);
            }
            _ if s.is_scroll_container() && !b.center_content && !matches!(b.kind, BoxKind::Flex | BoxKind::Grid) => None,
            _ if b.center_content && f.last_baseline.is_none() && s.text.white_space == WhiteSpace::Pre => {
                // Empty text fields align as though they contained text.
                let m = self.line_metrics(&s.text);
                Some((f.h - m.ascent - m.descent) / 2.0 + m.ascent)
            }
            _ => from_over(f.last_baseline),
        }
        .map_or(if p.central { h / 2.0 } else { h }, |a| a + e.margin[p.over]);
        self.place_at(p, s, h, ascent, groups)
    }

    /// Aligns a box of height `h` whose baseline is `ascent` below its top.
    fn place_at(&mut self, p: Level, s: &ComputedStyle, h: f32, ascent: f32, groups: &mut Vec<Group>) -> (usize, f32) {
        let top = match &s.vertical_align {
            VerticalAlign::Baseline => p.baseline - ascent,
            VerticalAlign::Sub => p.baseline - ascent + p.font_size / 5.0 + 1.0,
            VerticalAlign::Super => p.baseline - ascent - p.font_size / 3.0 - 1.0,
            VerticalAlign::Length(l) => p.baseline - ascent - l.resolve(self.line_height(s)),
            VerticalAlign::TextTop => p.baseline - p.ascent,
            VerticalAlign::TextBottom => p.baseline + p.descent - h,
            VerticalAlign::BaselineMiddle => p.baseline - unit(h / 2.0),
            VerticalAlign::Middle => p.baseline + middle_shift(ascent, h - ascent, &p) - ascent,
            a @ (VerticalAlign::Top | VerticalAlign::Bottom) => {
                groups.push(Group { top: 0.0, bottom: h, align: a.clone() });
                return (groups.len() - 1, 0.0);
            }
        };
        groups[p.group].include(top, top + h);
        (p.group, top)
    }

    /// Positions the segments of one line and returns its height.
    #[allow(clippy::too_many_arguments)]
    fn build_line(
        &mut self,
        id: BoxId,
        line: &[Segment],
        first_index: usize,
        space: LineSpace,
        open: &mut Vec<BoxId>,
        atoms: &mut HashMap<usize, Fragment>,
        out: &mut Contents,
    ) -> (f32, (f32, f32)) {
        let LineSpace { cw, ch, mut y, .. } = space;
        let dots_of = self.dots_of.take();
        // Preserved spaces at the end of a line go the way of the paragraph,
        // so they may have to be apart from the word before them.
        let apart = line.iter().rposition(|s| matches!(s.kind, Kind::Text(..) | Kind::Atomic(_))).filter(|&i| {
            let s = &line[i];
            s.space > 0.0 && s.width > 0.0 && s.level != s.base && matches!(s.kind, Kind::Text(b, _) if preserves_space(self.style(b)))
        });
        let split_line;
        let line = if let Some(i) = apart {
            let s = &line[i];
            let Kind::Text(b, _) = s.kind else { unreachable!("it has text") };
            let word = Segment { space: 0.0, spaces: 0, after: false, ..s.clone() };
            let spaces = Segment { width: 0.0, level: s.base, kind: Kind::Text(b, Rc::default()), within: None, ..s.clone() };
            split_line = [&line[..i], &[word, spaces], &line[i + 1..]].concat();
            &split_line[..]
        } else {
            line
        };
        // There is nothing to go over at the ends of a line.
        let whole;
        let shown = |s: &&Segment| !matches!(s.kind, Kind::Open(_) | Kind::Close(_) | Kind::Abs(_) | Kind::Float(_));
        let is_over = |s: Option<&Segment>| s.is_some_and(|s| s.over > 0.0);
        let ends = [is_over(line.iter().find(shown)), is_over(line.iter().rev().find(shown))];
        let line = if ends == [false; 2] { line } else {
            let mut l = line.to_vec();
            let shown = |s: &&mut Segment| !matches!(s.kind, Kind::Open(_) | Kind::Close(_) | Kind::Abs(_) | Kind::Float(_));
            let undo = |s: Option<&mut Segment>| {
                if let Some(s) = s {
                    s.width += std::mem::take(&mut s.over);
                }
            };
            if ends[0] {
                undo(l.iter_mut().find(shown));
            }
            if ends[1] {
                undo(l.iter_mut().rev().find(shown));
            }
            whole = l;
            &whole[..]
        };
        let style = &self.tree.get(id).style;

        // Pass 1: widths and vertical extents.
        let (root, top, bottom) = self.level(style, 0, 0.0);
        let mut groups = vec![if self.quirks { Group::empty(VerticalAlign::Baseline) } else {
            Group { top, bottom, align: VerticalAlign::Baseline }
        }];
        let mut levels = vec![root];
        for &b in open.iter() {
            let l = self.open_level(b, levels[levels.len() - 1], &mut groups);
            levels.push(l);
        }
        // Group and offset of each segment: a baseline, or an atomic's top.
        let mut at: Vec<(usize, f32)> = Vec::with_capacity(line.len());
        // What comes after it are only spaces that hang.
        let last = line.iter().rposition(|s| match &s.kind {
            Kind::Text(b, _) => s.width > 0.0 || s.spaces == 0 || s.visible || preserves_space(self.style(*b)),
            Kind::Atomic(_) => true,
            _ => false,
        });
        let hangs = |i: usize| last.is_none_or(|l| i >= l);
        // Where a justified line can have more space.
        let stiff = |b: BoxId| self.style(b).raw("text-justify").is_some_and(|v| v.iter().any(|t| t.is_ident("none")));
        let shown = line.iter().rposition(|s| matches!(s.kind, Kind::Atomic(_)) || matches!(s.kind, Kind::Text(..)) && s.width > 0.0).unwrap_or(0);
        let places: Vec<u32> = line
            .iter()
            .enumerate()
            .map(|(i, s)| match s.kind {
                Kind::Text(b, _) if (s.spaces > 0 || s.after || s.within.is_some()) && stiff(b) => 0,
                _ => (if hangs(i) { 0 } else { s.spaces }) + (s.after && i < shown) as u32 + s.places(),
            })
            .collect();
        let base = line.first().map_or(style.text.rtl as u8, |s| s.base);
        let rtl = if style.unicode_bidi == UnicodeBidi::Plaintext { base % 2 == 1 } else { style.text.rtl };
        let mut boxes: Vec<(BoxId, Level)> = open.iter().copied().zip(levels[1..].iter().copied()).collect();
        let mut empty = true;
        let mut used = space.indent;
        for &b in open.iter() {
            let edges = self.repeated_edges(b, cw);
            used += edges.0 + edges.1;
        }
        let mut gaps = 0;
        let mut tabbed = 0;
        // Annotations being gone through: the first segment, and what they go around.
        let mut notes: Vec<(usize, f32, f32)> = Vec::new();
        // What is on the line, by group: the text and what is beside it.
        let mut inked: Vec<(usize, f32, f32)> = Vec::new();
        let mut noted: Vec<(usize, f32, f32)> = Vec::new();
        // How far emphasis marks are from their text.
        let mut lifts = vec![0.0f32; line.len()];
        for (i, s) in line.iter().enumerate() {
            let cur = levels[levels.len() - 1];
            let mut here = (cur.group, cur.baseline);
            if !matches!(s.kind, Kind::Text(..)) {
                used = unit_up(used);
            }
            match &s.kind {
                Kind::Open(b) => {
                    let (e, side) = (self.edges(*b, cw), self.side(*b, true));
                    let w = e.margin[side] + e.bp(side);
                    used += w;
                    used += self.repeated_edges(*b, cw).1;
                    empty &= w == 0.0;
                    let l = self.open_level(*b, cur, &mut groups);
                    levels.push(l);
                    boxes.push((*b, l));
                    here = (l.group, l.baseline);
                }
                Kind::Close(b) => {
                    let (e, side) = (self.edges(*b, cw), self.side(*b, false));
                    let w = e.margin[side] + e.bp(side);
                    used += w - self.repeated_edges(*b, cw).1;
                    empty &= w == 0.0;
                    levels.pop();
                }
                Kind::Text(..) | Kind::Marker(..) => {
                    empty = false;
                    if self.quirks && (s.width > 0.0 || !hangs(i)) {
                        self.include_strut(cur, &mut groups);
                    }
                    if let Kind::Text(b, t) = &s.kind {
                        self.include_fallbacks(*b, t, cur, &mut groups);
                        let (above, below) = if s.width > 0.0 { self.mark_room(self.style(*b)) } else { (0.0, 0.0) };
                        if s.width > 0.0 {
                            let (up, down) = if self.rubies { self.em_box(*b) } else { (cur.ascent, cur.descent) };
                            let (a, b) = (cur.baseline - up, cur.baseline + down);
                            inked.push((cur.group, a - above, b + below));
                            notes.iter_mut().for_each(|n| (n.1, n.2) = (n.1.min(a), n.2.max(b)));
                        }
                        if above + below > 0.0 {
                            groups[cur.group].include(cur.baseline - cur.ascent - above, cur.baseline + cur.descent + below);
                        }
                    }
                    used += s.width;
                    if s.tab {
                        // Only what comes after the last tab can move.
                        (gaps, tabbed) = (0, i);
                    }
                    if !hangs(i) {
                        used += s.space;
                    }
                    gaps += places[i];
                }
                Kind::Atomic(b) => {
                    empty = false;
                    gaps += places[i];
                    let f = &atoms[&(first_index + i)];
                    used += f.w + self.edges(*b, cw).margin_h();
                    let h = f.h + self.edges(*b, cw).margin_v();
                    here = self.place_atomic(*b, f, cw, cur, &mut groups);
                    inked.push((here.0, here.1, here.1 + h));
                    notes.iter_mut().for_each(|n| (n.1, n.2) = (n.1.min(here.1), n.2.max(here.1 + h)));
                }
                Kind::Break(_) => {
                    // In quirks mode a break is only as tall as text on lines
                    // that have nothing else.
                    if !self.quirks || empty || last.is_none() {
                        self.include_strut(cur, &mut groups);
                    }
                    empty = false;
                }
                Kind::Ruby(_) => {
                    used += s.width;
                    notes.push((i, f32::INFINITY, f32::NEG_INFINITY));
                }
                Kind::RubyEnd(b, f) => {
                    empty = false;
                    used += s.width;
                    let (from, mut top, mut bottom) = notes.pop().unwrap_or((i, f32::INFINITY, f32::NEG_INFINITY));
                    if top > bottom {
                        // Like text would be.
                        let mut deep = 0;
                        let around = line[..i].iter().rev().find_map(|s| match s.kind {
                            Kind::Close(_) => { deep += 1; None }
                            Kind::Open(b) if deep == 0 => Some(b),
                            Kind::Open(_) => { deep -= 1; None }
                            _ => None,
                        });
                        let (up, down) = self.em_box(around.or(open.last().copied()).unwrap_or(id));
                        (top, bottom) = (cur.baseline - up, cur.baseline + down);
                    }
                    let (over, under) = self.note_extent(*b, f, cw);
                    let is_over = crate::decor::notes_are_over(self.style(*b)) != (cur.over == BOTTOM);
                    here.1 = if is_over { top - under } else { bottom + over };
                    // Marks go outside of annotations.
                    let mut room = (here.1 - over, here.1 + under);
                    for j in from..i {
                        let Kind::Text(t, _) = &line[j].kind else { continue };
                        let marks = self.mark_room(self.style(*t));
                        let mark = if is_over { marks.0 } else { marks.1 };
                        if mark > 0.0 && line[j].width > 0.0 {
                            lifts[j] += over + under;
                            room = if is_over { (room.0.min(here.1 - over - mark), room.1) } else { (room.0, room.1.max(here.1 + under + mark)) };
                        }
                    }
                    noted.push((cur.group, room.0, room.1));
                    notes.iter_mut().for_each(|n| (n.1, n.2) = (n.1.min(room.0), n.2.max(room.1)));
                }
                Kind::Float(_) | Kind::Abs(_) => {}
            }
            at.push(here);
        }
        groups.iter_mut().filter(|g| g.top > g.bottom).for_each(|g| (g.top, g.bottom) = (0.0, 0.0));
        let (mut line_top, mut line_bottom) = (groups[0].top, groups[0].bottom);
        for g in &groups[1..] {
            let h = g.bottom - g.top;
            if h > line_bottom - line_top {
                match g.align {
                    VerticalAlign::Bottom => line_top = line_bottom - h,
                    _ => line_bottom = line_top + h,
                }
            }
        }
        let height = if empty { 0.0 } else { line_bottom - line_top };
        // Annotations can be in the space between lines, but not on what is on the others.
        let place = |g: usize| match groups[g].align {
            VerticalAlign::Top => line_top - groups[g].top,
            VerticalAlign::Bottom => line_bottom - groups[g].bottom,
            _ => 0.0,
        };
        let reach = |all: &[(usize, f32, f32)]| {
            all.iter().fold((0.0f32, 0.0f32), |r, &(g, a, b)| (r.0.max(line_top - a - place(g)), r.1.max(b + place(g) - line_bottom)))
        };
        let room = inked.iter().chain(&noted).fold((f32::INFINITY, f32::INFINITY), |r, &(g, a, b)| {
            (r.0.min(a + place(g) - line_top), r.1.min(line_bottom - b - place(g)))
        });
        let finite = |v: f32| if v.is_finite() { v.max(0.0) } else { 0.0 };
        let (mut past, mut free) = (reach(&noted), (finite(room.0), finite(room.1)));
        if root.over == BOTTOM {
            (past, free) = ((past.1, past.0), (free.1, free.0));
        }
        let (before, before_free) = space.beside;
        let shift = match (before > 0.0, past.0 > 0.0) {
            _ if height == 0.0 || self.trims_start => 0.0,
            (true, true) => before + past.0,
            (true, false) => (before - free.0).max(0.0),
            _ => (past.0 - before_free).max(0.0),
        };
        let after = (past.1, if past.1 > 0.0 { 0.0 } else { free.1 });
        y += shift;
        if height > 0.0 {
            let (over, under) = self.text_edges(style, root.central);
            let mut slack = [root.baseline - over - line_top, line_top + height - root.baseline - under];
            if root.over == BOTTOM {
                slack.reverse();
            }
            self.slack = slack;
            if std::mem::take(&mut self.trims_start) {
                y -= slack[0];
            }
        }
        let offsets: Vec<f32> = groups
            .iter()
            .map(|g| match g.align {
                VerticalAlign::Top => y - g.top,
                VerticalAlign::Bottom => y + height - g.bottom,
                _ => y - line_top,
            })
            .collect();

        // Spaces that are preserved hang, too, if lines may wrap after them.
        let mut hanging = 0.0;
        // The first of these.
        let mut hung = last.unwrap_or(0);
        for (i, s) in line.iter().enumerate().rev() {
            match &s.kind {
                Kind::Text(b, _) if self.style(*b).text.white_space == WhiteSpace::PreWrap => {
                    hanging += s.space;
                    if !hangs(i) {
                        used -= s.space;
                        gaps -= places[i].saturating_sub(s.places()).min(gaps);
                    }
                    hung = hung.min(i);
                    if s.width > 0.0 {
                        break;
                    }
                }
                Kind::Open(_) | Kind::Close(_) | Kind::Abs(_) | Kind::Float(_) | Kind::Break(_) => {}
                _ => break,
            }
        }

        if !space.justify {
            // Before a line break they do so only where there is no room.
            let stays = hanging.min((space.width - used).max(0.0));
            used += stays;
            hanging -= stays;
        }

        // Horizontal alignment.
        let free = space.width - unit_up(used);
        let mut x = space.x + if rtl { 0.0 } else { space.indent };
        let mut gap_extra = 0.0;
        // What does not fit goes over the end.
        let past = if rtl { free.min(0.0) } else { 0.0 };
        x += past;
        let mut align = style.text.text_align;
        if !space.justify {
            align = match style.raw("text-align-last").and_then(|v| v.first()) {
                Some(t) if t.is_ident("start") => TextAlign::Start,
                Some(t) if t.is_ident("end") => TextAlign::End,
                Some(t) if t.is_ident("center") => TextAlign::Center,
                Some(t) if t.is_ident("justify") => TextAlign::Justify,
                Some(t) if t.is_ident("left") => TextAlign::Left,
                Some(t) if t.is_ident("right") => TextAlign::Right,
                _ if align == TextAlign::Justify => TextAlign::Start,
                _ => align,
            };
        }
        match align {
            TextAlign::Center | TextAlign::BlockCenter => x += unit(free.max(0.0) / 2.0),
            TextAlign::Right | TextAlign::BlockRight => x += free.max(0.0),
            TextAlign::Justify if gaps > 0 => gap_extra = free.max(0.0) / gaps as f32,
            TextAlign::End if !rtl => x += free.max(0.0),
            TextAlign::Start | TextAlign::Justify if rtl => x += free.max(0.0),
            _ => {}
        }
        x -= if rtl { hanging } else { 0.0 };
        let anonymous = self.tree.get(id).node.is_none() && self.tree.get(id).of.is_none();
        let marked = style.text_overflow != TextOverflow::Clip && (style.clips() || anonymous);
        let cut = space.clamped || marked && free < -0.05;
        self.cutting = cut;
        // Where the text of annotations begins.
        let mut begun: Vec<(BoxId, f32)> = Vec::new();

        self.line_baseline = root.baseline + offsets[0];
        let placed = out.children.len();
        // Pass 2: fragments, nested like the inline boxes they come from.
        let mut stack: Vec<OpenBox> = Vec::new();
        for step in self.steps(line, open, base) {
            let i = match step {
                Step::Open(b, edge) => {
                    let Some((_, l)) = boxes.iter().find(|x| x.0 == b) else { continue };
                    let e = self.edges(b, cw);
                    x += if edge { e.margin[LEFT] } else { 0.0 };
                    let mut f = self.start_inline(b, *l, offsets[l.group], x, cw, edge);
                    if empty {
                        // Nothing on the line has any size.
                        (f.fragment.y, f.fragment.h) = (y, 0.0);
                    }
                    x += if edge { e.bp(LEFT) } else { 0.0 };
                    stack.push(f);
                    continue;
                }
                Step::Close(edge) => {
                    if let Some(f) = stack.pop() {
                        x += if edge { f.edges.bp(RIGHT) } else { 0.0 };
                        let after = x + if edge { f.edges.margin[RIGHT] } else { 0.0 };
                        self.end_inline(f, x, edge, &mut stack, out, cw, ch);
                        x = after;
                    }
                    continue;
                }
                Step::Item(i) => i,
            };
            let s = &line[i];
            let (group, v) = at[i];
            let v = v + offsets[group];
            match &s.kind {
                Kind::Text(b, shaped) => {
                    self.mark_lift = lifts[i];
                    // Preserved spaces at the end of a line hang.
                    let trailing = if hangs(i) && !s.visible && !preserves_space(self.style(*b)) { 0.0 } else { s.space + if i >= hung && s.space > 0.0 || i < tabbed { 0.0 } else { gap_extra * places[i].saturating_sub(s.places()) as f32 } };
                    let spread;
                    let shaped = match &s.within {
                        Some(at) if gap_extra > 0.0 && i >= tabbed && places[i] > 0 => {
                            let mut t = (**shaped).clone();
                            for (k, g) in t.glyphs.iter_mut().enumerate() {
                                g.x += gap_extra * at.iter().filter(|a| **a as usize <= k).count() as f32;
                            }
                            t.width += gap_extra * at.len() as f32;
                            spread = Rc::new(t);
                            &spread
                        }
                        _ => shaped,
                    };
                    let mut w = s.width.max(shaped.width.min(s.width + gap_extra * s.places() as f32)) + trailing;
                    if !matches!(line.get(i + 1), Some(Segment { kind: Kind::Text(next, _), .. }) if next == b) {
                        w = unit_up(x + w) - x;
                    }
                    let to_left = s.level % 2 == 1;
                    if to_left && trailing != 0.0 {
                        let mut shaped = shaped.clone();
                        Rc::make_mut(&mut shaped).glyphs.iter_mut().for_each(|g| g.x += trailing);
                        self.push_text(*b, &shaped, to_left, x, v, w, &mut stack, out);
                    } else {
                        self.push_text(*b, shaped, to_left, x, v, w, &mut stack, out);
                    }
                    x += w;
                }
                Kind::Break(Some(b)) => {
                    let m = self.line_metrics(&self.style(*b).text);
                    let mut f = Fragment::of(self.tree.get(*b), 0.0, if empty { 0.0 } else { m.ascent + m.descent });
                    let line = stack.last().map_or(self.line_baseline, |o| o.baseline);
                    (f.x, f.y) = (x, if empty { y } else { line - m.ascent });
                    f.kind = FragmentKind::Inline { left: false, right: false, beside: [0.0; 2] };
                    attach(f, &mut stack, out, cw, ch);
                }
                Kind::Ruby(b) | Kind::RubyEnd(b, _) => {
                    // From right to left the end comes first.
                    let Some(k) = begun.iter().position(|n| n.0 == *b) else {
                        begun.push((*b, x - s.over));
                        x += s.width;
                        continue;
                    };
                    x += s.width;
                    let (_, from) = begun.remove(k);
                    let end = (0..line.len()).find(|&j| matches!(line[j].kind, Kind::RubyEnd(e, _) if e == *b)).unwrap_or(i);
                    let Kind::RubyEnd(_, f) = &line[end].kind else { continue };
                    let (group, v) = at[end];
                    let v = v + offsets[group];
                    let e = self.edges(*b, cw);
                    let mut f = (**f).clone();
                    let end = x + s.over;
                    if !f.children.is_empty() && is_text(&f) && f.pending.is_empty() {
                        // It is as large as its text, whatever the line height, and as wide as both.
                        let m = self.line_metrics(&f.style.text);
                        let (top, low) = if f.style.text.is_flipped() { (m.descent, m.ascent) } else { (m.ascent, m.descent) };
                        let up = self.note_baseline(*b, &f) - top - e.bp(TOP);
                        let w = (end - from - e.margin_h()).max(0.0);
                        let free = w - f.w;
                        let start = matches!(self.align_of(*b), RubyAlign::Start | RubyAlign::Between);
                        let part = if !start { 0.5 } else if f.style.text.rtl { 1.0 } else { 0.0 };
                        for c in &mut f.children {
                            (c.x, c.y) = (c.x + free * part, c.y - up);
                        }
                        (f.w, f.h) = (w, top + low + e.bp_v());
                        f.first_baseline = f.first_baseline.map(|v| v - up);
                        f.last_baseline = f.last_baseline.map(|v| v - up);
                    }
                    let free = end - from - f.w - e.margin_h();
                    let start = matches!(self.align_of(*b), RubyAlign::Start | RubyAlign::Between);
                    let part = if !start { 0.5 } else if f.style.text.rtl { 1.0 } else { 0.0 };
                    f.x = from + e.margin[LEFT] + free * part;
                    f.y = v - self.note_baseline(*b, &f);
                    attach(f, &mut stack, out, cw, ch);
                }
                Kind::Marker(m, shape) => {
                    let g = self.shape_metrics(*shape, &m.style);
                    let mut f = Fragment::new(m.style.clone(), self.tree.get(id).node, g.w, g.h);
                    (f.x, f.y) = (x, v - g.rise);
                    f.kind = FragmentKind::Shape(*shape);
                    attach(f, &mut stack, out, cw, ch);
                    x += s.width;
                }
                Kind::Atomic(b) => {
                    let e = self.edges(*b, cw);
                    if let Some(mut f) = atoms.remove(&(first_index + i)) {
                        f.x = x + e.margin[LEFT];
                        f.y = v + e.margin[root.over];
                        x += f.w + e.margin_h() + if i < tabbed { 0.0 } else { gap_extra * places[i] as f32 };
                        attach(f, &mut stack, out, cw, ch);
                    }
                }
                Kind::Abs(b) => {
                    let inline = self.style(*b).static_inline;
                    // Block-level boxes would have started below this line.
                    let begins = !line[..i].iter().any(|s| match s.kind {
                        Kind::Text(..) | Kind::Atomic(_) | Kind::Ruby(_) => true,
                        Kind::Open(b) => self.edges(b, cw).bp(LEFT) != 0.0,
                        _ => false,
                    });
                    let at_block = |y: f32| {
                        let mut p = Pending::at_start(*b, cw, y, rtl);
                        self.align_static(&mut p, style, cw);
                        p
                    };
                    let p = if !inline && begins {
                        at_block(y)
                    } else if inline || height == 0.0 {
                        Pending { x, ..Pending::at_start(*b, cw, y, s.level % 2 == 1) }
                    } else {
                        at_block(y + height)
                    };
                    match stack.last_mut() {
                        Some(o) => o.fragment.pending.push(p),
                        None => out.pending.push(p),
                    }
                }
                _ => {}
            }
        }
        for s in line {
            match s.kind {
                Kind::Open(b) => open.push(b),
                Kind::Close(_) => drop(open.pop()),
                _ => {}
            }
        }
        self.cutting = false;
        if cut {
            // The dots look like the block, even on a first line with a style.
            self.mark_cut(dots_of.unwrap_or(id), &mut out.children, placed, (space.x, space.x + space.width), space.clamped);
        }
        let mut baseline = y - line_top;
        if root.over == BOTTOM {
            baseline = 2.0 * y + height - baseline;
            mirror(&mut out.children[placed..], 2.0 * y + height, cw, ch);
        }
        if height > 0.0 {
            out.first_baseline.get_or_insert(baseline);
            out.last_baseline = Some(baseline);
        }
        (height + shift, after)
    }

    /// Hides what does not fit on a line, and puts dots in its place.
    fn mark_cut(&mut self, id: BoxId, line: &mut Vec<Fragment>, first: usize, (left, right): (f32, f32), clamped: bool) {
        let style = self.tree.get(id).style.clone();
        let dots = match &style.text_overflow {
            TextOverflow::Text(t) if !clamped => t.clone(),
            _ => "\u{2026}".into(),
        };
        let rtl = style.text.rtl;
        let shaped = self.fonts.shape(&dots, &style.text);
        let width = shaped.width;
        let mut c = Cut { limit: if rtl { left + width } else { right - width }, rtl, any: false, over: false, edge: if rtl { right } else { left } };
        let mut rest = line.split_off(first);
        c.apply(&mut rest, 0.0);
        line.append(&mut rest);
        let m = self.line_metrics(&style.text);
        let mut f = Fragment::new(style.clone(), None, width, m.ascent + m.descent);
        (f.x, f.y) = (if rtl { c.edge - width } else { c.edge }, self.line_baseline - m.ascent);
        f.kind = FragmentKind::Text(TextRun {
            glyphs: (&shaped.glyphs[..]).into(),
            rtl,
            font_size: style.text.font_size,
            ink: width,
            baseline: self.fonts.metrics(&style.text).ascent,
            decorations: Vec::new(),
            marks: None,
        });
        line.push(f);
    }

    /// The space that an annotation has above its baseline and below.
    fn note_extent(&mut self, id: BoxId, f: &Fragment, cw: f32) -> (f32, f32) {
        let e = self.edges(id, cw);
        let (top, bottom) = if self.style(id).text.is_flipped() { (BOTTOM, TOP) } else { (TOP, BOTTOM) };
        let (over, under) = (e.margin[top] + e.bp(top), e.margin[bottom] + e.bp(bottom));
        if f.children.is_empty() || !is_text(f) {
            let b = self.note_baseline(id, f);
            return (b + e.margin[top], f.h - b + e.margin[bottom]);
        }
        // Only the text counts, whatever the line height.
        let (up, down) = self.em_box(id);
        (up + over, down + under)
    }

    fn em_box(&mut self, id: BoxId) -> (f32, f32) {
        let s = &self.tree.get(id).style.text;
        let (up, down) = self.fonts.em_box(s);
        if s.is_central() { ((up + down) / 2.0, (up + down) / 2.0) } else { (up, down) }
    }

    /// Annotations that are wider than their text go over the text beside it
    /// by up to half of their font size.
    fn overhang(&mut self, out: &mut [Segment]) {
        let mut i = 0;
        while i < out.len() {
            let Kind::Ruby(b) = out[i].kind else {
                i += 1;
                continue;
            };
            let Some(end) = (i + 1..out.len()).find(|&j| matches!(out[j].kind, Kind::RubyEnd(e, _) if e == b)) else { return };
            let s = self.style(b);
            if s.raw("ruby-overhang").is_none_or(|v| v.iter().any(|t| t.is_ident("auto"))) {
                let most = s.text.font_size / 2.0;
                let filled = out[i..end].iter().any(|s| matches!(s.kind, Kind::Text(..) | Kind::Atomic(_)));
                let size = out[i..end].iter().find_map(|s| if let Kind::Text(b, _) = s.kind { Some(self.style(b).text.font_size) } else { None });
                let near = |near: &mut dyn Iterator<Item = &Segment>| {
                    let (mut of, mut wide) = (None, 0.0);
                    for s in near {
                        match s.kind {
                            Kind::Open(b) | Kind::Close(b) if of.is_none() => {
                                let (e, side) = (self.edges(b, 0.0), self.side(b, matches!(s.kind, Kind::Open(_))));
                                if e.margin[side] + e.bp(side) != 0.0 {
                                    break;
                                }
                            }
                            Kind::Abs(_) if of.is_none() => {}
                            Kind::Text(b, _) if of.is_none_or(|o| o == b) && !s.tab && size.is_none_or(|z| self.style(b).text.font_size <= z) => {
                                of = Some(b);
                                wide += s.width + s.space;
                            }
                            _ => break,
                        }
                    }
                    (wide / 2.0).min(most).max(0.0)
                };
                let (before, after) = if !filled { (0.0, 0.0) } else { (near(&mut out[..i].iter().rev()), near(&mut out[end + 1..].iter())) };
                for (k, o) in [(i, before), (end, after)] {
                    let o = o.min(out[k].width).max(0.0);
                    out[k].width -= o;
                    out[k].over = o;
                }
            }
            i = end + 1;
        }
    }

    fn note_baseline(&self, id: BoxId, f: &Fragment) -> f32 {
        let _ = id;
        f.first_baseline.unwrap_or(f.h)
    }

    fn align_of(&self, id: BoxId) -> RubyAlign {
        let v = self.style(id).raw("ruby-align");
        let is = |k: &str| v.is_some_and(|v| v.iter().any(|t| t.is_ident(k)));
        match () {
            _ if is("start") => RubyAlign::Start,
            _ if is("center") => RubyAlign::Center,
            _ if is("space-between") => RubyAlign::Between,
            _ => RubyAlign::Around,
        }
    }

    /// Lays out an annotation, and makes it and its text as wide as each other.
    fn close_ruby(&mut self, id: BoxId, mut end: Segment, out: &mut Vec<Segment>) {
        let Some(from) = out.iter().rposition(|s| matches!(s.kind, Kind::Ruby(b) if b == id)) else { return };
        // Lines may end after both, but not in between.
        let mut hangs = 0.0;
        for s in &mut out[from + 1..] {
            if matches!(s.kind, Kind::Text(..) | Kind::Atomic(_) | Kind::RubyEnd(..)) {
                end.breakable = std::mem::take(&mut s.breakable);
                hangs = s.space;
            }
        }
        let mut width = -hangs;
        for i in from..out.len() {
            let s = &out[i];
            width += s.space + match s.kind {
                Kind::Open(b) | Kind::Close(b) => {
                    let (e, side) = (self.edges(b, 0.0), self.side(b, matches!(s.kind, Kind::Open(_))));
                    e.margin[side] + e.bp(side)
                }
                Kind::Atomic(b) => self.outer_intrinsic(b).1,
                _ => s.width,
            };
        }
        let e = self.edges(id, 0.0);
        let mut wide = self.intrinsic(id).1.max(0.0);
        let free = width - wide - e.margin_h();
        let base = self.align_of(id);
        if free > 0.0 && self.tree.get(id).kind == BoxKind::InlineContainer {
            let segs = self.segments(id);
            let mut own = (*segs).clone();
            let (inner, _) = spread(&mut own, free, base, self.fonts);
            if inner > 0.0 {
                self.segments.insert(id, Rc::new(own));
                wide += inner;
            }
        } else if free < 0.0 {
            let (inner, side) = spread(&mut out[from + 1..], -free, base, self.fonts);
            out[from].width = side;
            end.width = -free - inner - side;
        }
        let mut f = self.layout(id, Constraint::new(wide, None, Width::Exact(wide)));
        f.padding = e.padding;
        end.kind = Kind::RubyEnd(id, Rc::new(f));
        out.push(end);
    }

    /// How wide the edges are that an inline box has on every line, at the start and the end.
    fn repeated_edges(&self, id: BoxId, cw: f32) -> (f32, f32) {
        if !self.style(id).repeats_edges() {
            return (0.0, 0.0);
        }
        let e = self.edges(id, cw);
        let (start, end) = (self.side(id, true), self.side(id, false));
        (e.margin[start] + e.bp(start), e.margin[end] + e.bp(end))
    }

    /// The side of an inline box on which its text starts or ends.
    fn side(&self, id: BoxId, start: bool) -> usize {
        if self.style(id).text.rtl == start { RIGHT } else { LEFT }
    }

    /// What there is on a line from left to right, where the boxes in `open`
    /// go on from the line before.
    fn steps(&self, line: &[Segment], open: &[BoxId], base: u8) -> Vec<Step> {
        let mut out = Vec::new();
        let rtl = |b: &BoxId| self.style(*b).text.rtl;
        let turns = |s: &Segment| s.level > 0 || matches!(&s.kind, Kind::Open(b) if rtl(b));
        if !line.iter().any(turns) && !open.iter().any(rtl) {
            out.extend(open.iter().map(|&b| Step::Open(b, self.style(b).repeats_edges())));
            let mut inside = open.to_vec();
            for (i, s) in line.iter().enumerate() {
                out.push(match s.kind {
                    Kind::Open(b) => Step::Open(b, true),
                    Kind::Close(_) => Step::Close(true),
                    _ => Step::Item(i),
                });
                match s.kind {
                    Kind::Open(b) => inside.push(b),
                    Kind::Close(_) => drop(inside.pop()),
                    _ => {}
                }
            }
            out.extend(inside.iter().rev().map(|&b| Step::Close(self.style(b).repeats_edges())));
            return out;
        }

        // Each piece with the boxes that it is in. Those without any contents
        // are pieces of their own.
        struct Piece {
            item: Option<usize>,
            level: u8,
            path: Vec<BoxId>,
        }
        let mut pieces: Vec<Piece> = Vec::new();
        let mut path = open.to_vec();
        // For each box whether it starts and ends here.
        let whole = |b: BoxId| self.style(b).repeats_edges();
        let mut edges: Vec<(BoxId, bool, bool)> = open.iter().map(|&b| (b, whole(b), whole(b))).collect();
        // Isolated text does not mix with what is next to it.
        let alone = |b: BoxId| matches!(self.style(b).unicode_bidi, UnicodeBidi::Isolate | UnicodeBidi::IsolateOverride | UnicodeBidi::Plaintext);
        for (i, s) in line.iter().enumerate() {
            match s.kind {
                Kind::Open(b) => {
                    if alone(b) {
                        pieces.push(Piece { item: None, level: s.level, path: path.clone() });
                    }
                    path.push(b);
                    edges.push((b, true, whole(b)));
                }
                Kind::Close(b) => {
                    if !pieces.iter().any(|p| p.path.contains(&b)) {
                        pieces.push(Piece { item: None, level: s.level, path: path.clone() });
                    }
                    path.pop();
                    if alone(b) {
                        pieces.push(Piece { item: None, level: s.level, path: path.clone() });
                    }
                    edges.iter_mut().filter(|e| e.0 == b).for_each(|e| e.2 = true);
                }
                Kind::Float(_) | Kind::Break(None) => {}
                _ => pieces.push(Piece { item: Some(i), level: s.level, path: path.clone() }),
            }
        }
        if path.last().is_some_and(|b| !pieces.iter().any(|p| p.path.contains(b))) {
            pieces.push(Piece { item: None, level: base, path });
        }
        // Spaces at the end of a line are as deep as the paragraph.
        for p in pieces.iter_mut().rev() {
            match p.item.map(|i| &line[i]) {
                Some(Segment { kind: Kind::Text(..), width, spaces, .. }) if *spaces > 0 && *width == 0.0 => p.level = base,
                None | Some(Segment { kind: Kind::Abs(_) | Kind::Break(_), .. }) => {}
                _ => break,
            }
        }

        let levels: Vec<u8> = pieces.iter().map(|p| p.level).collect();
        let mut now: Vec<BoxId> = Vec::new();
        for i in bidi::order(&levels) {
            let p = &pieces[i];
            let shared = now.iter().zip(&p.path).take_while(|(a, b)| a == b).count();
            out.extend((shared..now.len()).map(|_| Step::Close(false)));
            out.extend(p.path[shared..].iter().map(|&b| Step::Open(b, false)));
            now.clone_from(&p.path);
            out.extend(p.item.map(Step::Item));
        }
        out.extend(now.iter().map(|_| Step::Close(false)));
        // The first piece of a box has its left edge, the last the right one.
        let mut pairs: Vec<(BoxId, usize, usize)> = Vec::new();
        let mut stack = Vec::new();
        for (i, s) in out.iter().enumerate() {
            match s {
                Step::Open(b, _) => stack.push((*b, i)),
                Step::Close(_) => {
                    let Some((b, from)) = stack.pop() else { continue };
                    match pairs.iter_mut().find(|p| p.0 == b) {
                        Some(p) => (p.1, p.2) = (p.1.min(from), p.2.max(i)),
                        None => pairs.push((b, from, i)),
                    }
                }
                Step::Item(_) => {}
            }
        }
        for (b, from, to) in pairs {
            let (_, start, end) = edges.iter().find(|e| e.0 == b).copied().unwrap_or((b, true, true));
            let (left, right) = if rtl(&b) { (end, start) } else { (start, end) };
            out[from] = Step::Open(b, left);
            out[to] = Step::Close(right);
        }
        out
    }

    /// How far `text-box-edge` is over the baseline and under it.
    fn text_edges(&mut self, s: &ComputedStyle, central: bool) -> (f32, f32) {
        let m = self.line_metrics(&s.text);
        let (mut over, mut under) = (m.ascent, m.descent);
        let Some(v) = s.raw("text-box-edge") else { return (over, under) };
        let real = self.fonts.metrics(&s.text);
        let down = if central { (real.ascent - real.descent) / 2.0 } else { 0.0 };
        if v.iter().any(|t| t.is_ident("cap")) {
            over = self.fonts.cap_height(&s.text) - down;
        } else if v.iter().any(|t| t.is_ident("ex")) {
            over = real.x_height - down;
        }
        if v.iter().any(|t| t.is_ident("alphabetic")) {
            under = down;
        }
        (over, under)
    }

    fn start_inline(&mut self, id: BoxId, l: Level, offset: f32, x: f32, cw: f32, left: bool) -> OpenBox {
        let b = self.tree.get(id);
        let e = self.edges(id, cw);
        let trim = b.style.text_box_trim();
        let mut l = l;
        if trim != [false; 2] {
            let (over, under) = self.text_edges(&b.style, l.central);
            let flipped = l.over == BOTTOM;
            l.ascent = if trim[flipped as usize] { over } else { l.ascent };
            l.descent = if trim[!flipped as usize] { under } else { l.descent };
        }
        let mut f = Fragment::of(b, 0.0, l.ascent + l.descent + e.bp_v());
        f.x = x;
        f.y = l.baseline + offset - l.ascent - e.bp(l.over);
        f.kind = FragmentKind::Inline { left, right: false, beside: [0.0; 2] };
        OpenBox { id, fragment: f, edges: e, baseline: l.baseline + offset, upside_down: l.over == BOTTOM }
    }

    /// Places the boxes that are positioned in inline boxes with several
    /// pieces: from the start of the first one to the end of the last.
    /// `split` is about the ones that have blocks inside.
    pub(crate) fn resolve_pieces(&mut self, out: &mut Contents, cw: f32, split: bool) {
        let tree = self.tree;
        while let Some(id) = out.pending.iter().filter_map(|p| p.within).find(|b| tree.get(*b).split.is_some() == split) {
            let whose = tree.get(id).split;
            let is_mine = |p: &Pending| p.within.is_some_and(|b| b == id || split && tree.get(b).split == whose);
            let (mine, rest) = std::mem::take(&mut out.pending).into_iter().partition(is_mine);
            out.pending = rest;
            let order = tree.get(id).order;
            let is_piece = |f: &Fragment| if split { f.split == whose } else { f.order == order };
            let mut pieces = Vec::new();
            each_piece(&mut out.children, &is_piece, (0.0, 0.0), &mut |f, (x, y)| {
                let mut inside = std::mem::take(&mut f.children);
                inside.iter_mut().for_each(|c| (c.x, c.y) = (c.x + x, c.y + y));
                let is_block = !matches!(f.kind, FragmentKind::Inline { .. });
                pieces.push(([x, y, x + f.w, y + f.h], inside, is_block));
            });
            let rtl = self.style(id).text.rtl;
            let mut whole = Fragment::of(self.tree.get(id), 0.0, 0.0);
            // Lines without anything on them do not count, if there are others.
            let is_real = |e: &[f32; 4]| e[3] > e[1];
            let mut found = pieces.iter().filter(|p| !p.2).map(|p| p.0);
            let Some(mut first) = found.next() else { return };
            let mut last = first;
            for e in found {
                if !is_real(&first) && is_real(&e) {
                    (first, last) = (e, e);
                } else if is_real(&e) {
                    last = e;
                }
            }
            let (x0, x1) = if rtl { (last[0], first[2]) } else { (first[0], last[2]) };
            (whole.x, whole.y, whole.w, whole.h) = (x0, first[1], x1 - x0, last[3] - first[1]);
            let counts: Vec<usize> = pieces.iter().map(|p| p.1.len()).collect();
            whole.children = pieces.into_iter().flat_map(|p| p.1).collect();
            let total = whole.children.len();
            whole.children.iter_mut().for_each(|c| (c.x, c.y) = (c.x - x0, c.y - first[1]));
            whole.pending = mine.into_iter().map(|p| Pending { x: p.x - x0, y: p.y - first[1], within: None, ..p }).collect();
            let edges = self.edges(id, cw);
            self.resolve_pending(&mut whole, &edges);
            // Everything goes back to where it was, with the new boxes in the
            // first piece.
            let left = whole.take_pending();
            out.pending.extend(left);
            let mut added = whole.children.split_off(total);
            let mut all = whole.children.into_iter();
            let mut counts = counts.into_iter();
            each_piece(&mut out.children, &is_piece, (0.0, 0.0), &mut |f, (x, y)| {
                f.children = all.by_ref().take(counts.next().unwrap_or(0)).collect();
                f.children.append(&mut added);
                f.children.iter_mut().for_each(|c| (c.x, c.y) = (c.x + x0 - x, c.y + first[1] - y));
            });
        }
    }

    /// Completes an inline box fragment that ends at `x`.
    #[allow(clippy::too_many_arguments)]
    fn end_inline(
        &mut self,
        o: OpenBox,
        x: f32,
        right_edge: bool,
        stack: &mut [OpenBox],
        out: &mut Contents,
        cw: f32,
        ch: Option<f32>,
    ) {
        let OpenBox { id, mut fragment, edges, upside_down, .. } = o;
        fragment.w = (x - fragment.x).max(0.0);
        if let FragmentKind::Inline { right, .. } = &mut fragment.kind {
            *right = right_edge;
            self.sliced |= !right_edge && fragment.style.background.image.iter().any(|i| !matches!(i, Image::None));
        }
        // Children were placed in the container's coordinates.
        let (fx, fy) = (fragment.x, fragment.y);
        for c in &mut fragment.children {
            c.x -= fx;
            c.y -= fy;
        }
        for p in &mut fragment.pending {
            p.x -= fx;
            p.y -= fy;
        }
        if fragment.style.is_positioned() {
            if matches!(fragment.kind, FragmentKind::Inline { left: true, .. }) && right_edge && !upside_down && self.tree.get(id).split.is_none() {
                self.resolve_pending(&mut fragment, &edges);
            } else {
                // The other pieces are needed first, and where they end up.
                for p in &mut fragment.pending {
                    p.within.get_or_insert(id);
                }
            }
        }
        attach(fragment, stack, out, cw, ch);
    }

    #[allow(clippy::too_many_arguments)]
    fn push_text(
        &mut self,
        id: BoxId,
        shaped: &ShapedText,
        rtl: bool,
        x: f32,
        baseline: f32,
        width: f32,
        stack: &mut [OpenBox],
        out: &mut Contents,
    ) {
        let b = self.tree.get(id);
        let mut decorations = self.decorations.clone();
        decorations.iter_mut().for_each(|d| d.set_baseline(self.line_baseline));
        for o in stack.iter() {
            let s = self.style(o.id);
            decorations.extend(self.decoration_at(s, o.baseline));
        }
        self.align_decorations(&b.style, baseline, &mut decorations);
        let marks = self.marks(id, &b.style, shaped, width);
        let siblings = match stack.last_mut() {
            Some(o) => &mut o.fragment.children,
            None => &mut out.children,
        };
        let m = self.line_metrics(&b.style.text);
        // Join text from the same source so that a line has few fragments.
        if let Some(prev) = siblings.last_mut().filter(|_| !self.cutting) {
            let adjoins = Rc::ptr_eq(&prev.style, &b.style)
                && (prev.x + prev.w - x).abs() < 0.01
                && (prev.y + m.ascent - baseline).abs() < 0.01
                && matches!(&prev.kind, FragmentKind::Text(run) if {
                    let (a, b) = (run.glyphs.last().map(|g| g.at), shaped.glyphs.first().map(|g| g.at));
                    run.rtl == rtl && a.zip(b).is_none_or(|(a, b)| if rtl { b <= a } else { a <= b })
                });
            if let (true, FragmentKind::Text(run)) = (adjoins, &mut prev.kind) {
                let dx = x - prev.x;
                run.glyphs.extend(shaped.glyphs.iter().map(|g| Glyph { x: g.x + dx, ..*g }));
                if let Some(mut m) = marks {
                    m.glyphs.iter_mut().for_each(|g| g.x += dx);
                    match &mut run.marks {
                        Some(old) => old.glyphs.extend(m.glyphs),
                        none => *none = Some(Box::new(m)),
                    }
                }
                (prev.w, run.ink) = (dx + width, dx + shaped.width);
                return;
            }
        }
        let mut f = Fragment::of(b, width, m.ascent + m.descent);
        f.x = x;
        f.y = baseline - m.ascent;
        f.kind = FragmentKind::Text(TextRun {
            glyphs: (&shaped.glyphs[..]).into(),
            rtl,
            font_size: b.style.text.font_size,
            ink: shaped.width,
            baseline: self.fonts.metrics(&b.style.text).ascent,
            decorations,
            marks: marks.map(Box::new),
        });
        siblings.push(f);
    }
}

/// Where a line is cut off.
struct Cut {
    limit: f32,
    rtl: bool,
    /// Whether anything is shown. The first thing is, even if it does not fit.
    any: bool,
    /// Whether anything is hidden, and so all that follows.
    over: bool,
    /// Where the visible part ends.
    edge: f32,
}

impl Cut {
    /// Whether something still fits.
    fn fits(&mut self, from: f32, to: f32) -> bool {
        let inside = if self.rtl { from >= self.limit - 0.01 } else { to <= self.limit + 0.01 };
        self.over |= !inside && self.any;
        if !self.over {
            self.any |= to > from;
            self.edge = if self.rtl { self.edge.min(from) } else { self.edge.max(to) };
        }
        !self.over
    }

    fn apply(&mut self, line: &mut Vec<Fragment>, x: f32) {
        let order: Vec<usize> = if self.rtl { (0..line.len()).rev().collect() } else { (0..line.len()).collect() };
        let mut pieces = Vec::new();
        for i in order {
            let f = &mut line[i];
            let from = x + f.x;
            match &mut f.kind {
                FragmentKind::Text(run) => {
                    // Glyphs of the same characters stay together. A space
                    // before or after them has none.
                    let all = &run.glyphs;
                    let mut places = vec![(0, 0.0)];
                    places.extend(all.first().filter(|g| run.rtl && g.x > 0.01).map(|g| (0, g.x)));
                    places.extend((1..all.len()).filter(|&k| all.at(k).at != all.at(k - 1).at).map(|k| (k, all.at(k).x)));
                    places.extend((!run.rtl && run.ink < f.w - 0.01).then_some((all.len(), run.ink)));
                    let n = places.len();
                    places.push((all.len(), f.w));
                    let edge = |k: usize| places[k].1;
                    let shown = if self.rtl {
                        (0..n).rev().take_while(|&k| self.fits(from + edge(k), from + edge(k + 1))).count()
                    } else {
                        (0..n).take_while(|&k| self.fits(from + edge(k), from + edge(k + 1))).count()
                    };
                    if shown == n {
                        continue;
                    }
                    if shown == 0 {
                        f.hidden = true;
                        continue;
                    }
                    let k = if self.rtl { n - shown } else { shown };
                    let (glyph, at) = places[k];
                    let mut right = f.clone();
                    (right.x, right.w) = (f.x + at, f.w - at);
                    f.w = at;
                    let cut = |f: &mut Fragment, second: bool| {
                        let FragmentKind::Text(run) = &mut f.kind else { return };
                        if second { run.glyphs.cut_before(glyph, at) } else { run.glyphs.truncate(glyph) }
                        if let Some(m) = &mut run.marks {
                            m.glyphs.retain(|g| (g.x >= at) == second);
                            if second {
                                m.glyphs.iter_mut().for_each(|g| g.x -= at);
                            }
                        }
                    };
                    cut(f, false);
                    cut(&mut right, true);
                    if self.rtl { f.hidden = true } else { right.hidden = true }
                    pieces.push((i + 1, right));
                }
                FragmentKind::Inline { .. } => self.apply(&mut f.children, from),
                _ => {
                    if !self.fits(from - f.margin[LEFT], from + f.w + f.margin[RIGHT]) {
                        f.hidden = true;
                    }
                }
            }
        }
        pieces.sort_by_key(|p| std::cmp::Reverse(p.0));
        for (i, f) in pieces {
            line.insert(i, f);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum RubyAlign {
    Start,
    Center,
    Between,
    Around,
}

/// Gives back the room that runs of text had to become longer.
fn shrink(all: &mut crate::Kids) {
    for f in all.iter_mut() {
        match &mut f.kind {
            FragmentKind::Text(run) => run.glyphs.shrink(),
            FragmentKind::Inline { .. } => shrink(&mut f.children),
            _ => {}
        }
    }
}

/// Whether there is only text in a box.
fn is_text(f: &Fragment) -> bool {
    f.children.iter().all(|c| match c.kind {
        FragmentKind::Text(_) => true,
        FragmentKind::Inline { .. } => is_text(c),
        _ => false,
    })
}

/// Makes text wider where it can be justified. Returns how much wider it got,
/// and what there has to be before it.
fn spread(line: &mut [Segment], extra: f32, align: RubyAlign, fonts: &FontContext) -> (f32, f32) {
    let wide = |t: &ShapedText| {
        let mut out: Vec<(usize, bool)> = Vec::new();
        for (i, g) in t.glyphs.iter().enumerate() {
            if i == 0 || t.glyphs[i - 1].at != g.at {
                out.push((i, fonts.is_ideograph(g.face, g.id)));
            }
        }
        out
    };
    // Whether text can be justified after what came last.
    let count = |line: &[Segment]| {
        let (mut n, mut last) = (0, None);
        for s in line {
            if let Kind::Text(_, t) = &s.kind {
                for (_, w) in wide(t) {
                    n += last.is_some_and(|l: bool| l || w) as usize;
                    last = Some(w);
                }
                n += 2 * s.spaces as usize;
                if s.spaces > 0 {
                    last = Some(false);
                }
            }
        }
        n
    };
    let hanging = line.iter().rev().find(|s| matches!(s.kind, Kind::Text(..))).map_or(0, |s| 2 * s.spaces as usize);
    let n = count(line).saturating_sub(hanging);
    let gap = match align {
        RubyAlign::Between if n > 0 => extra / n as f32,
        RubyAlign::Around if n > 0 => extra / (n + 1) as f32,
        RubyAlign::Start => return (0.0, 0.0),
        _ => return (0.0, extra / 2.0),
    };
    let mut last: Option<(usize, bool)> = None;
    let mut done = 0;
    for i in 0..line.len() {
        let Kind::Text(_, t) = &line[i].kind else { continue };
        let units = wide(t);
        let mut t = (**t).clone();
        let mut shift = 0.0;
        for (k, &(from, w)) in units.iter().enumerate() {
            if last.is_some_and(|(_, l)| l || w) && done < n {
                done += 1;
                match last {
                    Some((j, _)) if k == 0 => line[j].space += gap,
                    _ => shift += gap,
                }
            }
            let to = units.get(k + 1).map_or(t.glyphs.len(), |u| u.0);
            t.glyphs[from..to].iter_mut().for_each(|g| g.x += shift);
            last = Some((i, w));
        }
        t.width += shift;
        let s = &mut line[i];
        s.width += shift;
        let spaces = (2 * s.spaces as usize).min(n - done);
        done += spaces;
        s.space += gap * spaces as f32;
        if s.spaces > 0 {
            last = Some((i, false));
        }
        if let Kind::Text(_, old) = &mut s.kind {
            *old = Rc::new(t);
        }
    }
    (gap * n as f32, if align == RubyAlign::Around { gap / 2.0 } else { 0.0 })
}

/// The room available to a line, in content-box coordinates.
struct LineSpace {
    /// How far annotations go past the line before, and what space there is.
    beside: (f32, f32),
    x: f32,
    y: f32,
    width: f32,
    indent: f32,
    cw: f32,
    ch: Option<f32>,
    justify: bool,
    /// The last line `-webkit-line-clamp` leaves of a longer text.
    clamped: bool,
}

/// Visits the pieces of an inline box, with where they are.
fn each_piece(all: &mut [Fragment], is_piece: &dyn Fn(&Fragment) -> bool, (x, y): (f32, f32), visit: &mut dyn FnMut(&mut Fragment, (f32, f32))) {
    for f in all.iter_mut().filter(|f| matches!(f.kind, FragmentKind::Inline { .. }) || f.node.is_none() && matches!(f.kind, FragmentKind::Box)) {
        let at = (x + f.x, y + f.y);
        if is_piece(f) {
            visit(f, at);
        } else {
            each_piece(&mut f.children, is_piece, at, visit);
        }
    }
}

/// Adds a finished fragment to the innermost open inline box.
fn attach(mut f: Fragment, stack: &mut [OpenBox], out: &mut Contents, cw: f32, ch: Option<f32>) {
    if f.style.position == Position::Relative {
        let (dx, dy) = relative_offset(&f.style, cw, ch);
        f.x += dx;
        f.y += dy;
    }
    let pending = f.take_pending();
    let (children, list) = match stack.last_mut() {
        Some(o) => (&mut o.fragment.children, &mut o.fragment.pending),
        None => (&mut out.children, &mut out.pending),
    };
    list.extend(pending);
    children.push(f);
}

/// Turns boxes on a line upside down, where the top of the text is on the side
/// where blocks end. `ends` is the sum of the edges of what they are in.
fn mirror(boxes: &mut [Fragment], ends: f32, cw: f32, ch: Option<f32>) {
    for f in boxes {
        f.y = ends - f.y - f.h;
        if f.style.position == Position::Relative {
            // The offset goes the same way as before.
            f.y += 2.0 * relative_offset(&f.style, cw, ch).1;
        }
        if matches!(f.kind, FragmentKind::Inline { .. }) {
            let h = f.h;
            mirror(&mut f.children, h, cw, ch);
        }
    }
}

/// How far `vertical-align: middle` moves a box, given the parts of it above
/// and below its baseline.
fn middle_shift(above: f32, below: f32, parent: &Level) -> f32 {
    unit((above - below) / 2.0) - nearest_unit(parent.x_height / 2.0)
}

/// The width of the widest cluster of glyphs.
fn widest_cluster(t: &ShapedText) -> f32 {
    let starts = t.glyphs.iter().enumerate().filter(|(i, g)| *i == 0 || t.glyphs[i - 1].at != g.at).map(|(_, g)| g.x);
    let mut widest = 0.0f32;
    let mut last = 0.0;
    for x in starts.chain([t.width]) {
        widest = widest.max(x - last);
        last = x;
    }
    widest
}

/// The next text or atomic box after an item, and the innermost inline box
/// that contains both.
fn next_content<'a>(items: &'a [Flat], index: usize, around: &[BoxId]) -> Option<(BoxId, &'a Flat)> {
    let mut depth = 0usize;
    let mut shared = around.len() - 1;
    for item in &items[index + 1..] {
        match item {
            Flat::Open(_) => depth += 1,
            Flat::Close(_) if depth > 0 => depth -= 1,
            Flat::Close(_) => shared = shared.saturating_sub(1),
            Flat::Float(_) | Flat::Abs(_) | Flat::Ruby(_) | Flat::RubyEnd(_) => {}
            Flat::Break(_) => return None,
            Flat::Text(..) | Flat::Atomic(_) | Flat::Marker(..) => return Some((around[shared], item)),
        }
    }
    None
}

/// Characters as wide as those of Chinese and Japanese.
fn is_wide(c: char) -> bool {
    matches!(c as u32, 0x1100..=0x11ff | 0x2e80..=0x9fff | 0xac00..=0xd7ff | 0xf900..=0xfaff | 0xff01..=0xff60 | 0x20000..=0x3ffff)
}

/// Spaces that take part in what `white-space` says besides the usual one.
fn is_other_space(c: char) -> bool {
    matches!(c, '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}')
}

/// Text in which characters that `line-break` allows a break at are ones that
/// always do (CSS Text 3 §5.3), with where each byte comes from.
fn stand_ins<'a, 't>(text: &str, items: impl Iterator<Item = (&'a Rc<ComputedStyle>, usize, usize)>) -> (Cow<'t, str>, Option<Vec<usize>>) {
    let mut rules: Vec<(usize, &Rc<ComputedStyle>)> = Vec::new();
    for (s, start, _) in items {
        rules.push((start, s));
    }
    let mut out = String::with_capacity(text.len());
    let mut from = Vec::with_capacity(text.len());
    let mut rule = 0;
    let mut previous = ' ';
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        while rules.get(rule + 1).is_some_and(|r| r.0 <= at) {
            rule += 1;
        }
        let next = chars.peek().map_or(' ', |c| c.1);
        let mut new = c;
        // Lines can end in any word as they do between ideographs.
        let rule_at = rules.get(rule);
        if rule_at.is_some_and(|r| r.1.text.word_break == WordBreak::BreakAll) && c.is_alphanumeric() && !crate::spacing::is_mark(c) && !matches!(c, '\u{1100}'..='\u{11ff}' | '\u{ac00}'..='\u{d7ff}') {
            new = '文';
        } else if let Some((_, s)) = rule_at.filter(|_| !c.is_ascii()) {
            let level = s.text.line_break;
            let chinese = matches!(s.text.locale, Locale::SimplifiedChinese | Locale::TraditionalChinese);
            let native = chinese || s.text.locale == Locale::Japanese;
            let ideographic = match c {
                // What boxes in a line count as.
                '\u{fffc}' => true,
                'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'っ' | 'ゃ' | 'ゅ' | 'ょ' | 'ゎ' | 'ゕ' | 'ゖ' | 'ァ' | 'ィ' | 'ゥ' | 'ェ' | 'ォ' | 'ッ' | 'ャ' | 'ュ'
                | 'ョ' | 'ヮ' | 'ヵ' | 'ヶ' | 'ー' | '\u{31f0}'..='\u{31ff}' | '\u{ff67}'..='\u{ff70}' => level != LineBreak::Strict,
                '〜' | '゠' => match level {
                    LineBreak::Strict => false,
                    LineBreak::Auto => chinese,
                    _ => native,
                },
                '々' | '〻' | 'ゝ' | 'ゞ' | 'ヽ' | 'ヾ' | '‥' | '…' => level == LineBreak::Loose,
                '‐' | '–' if s.text.word_break == WordBreak::BreakAll => level == LineBreak::Loose,
                '‐' | '–' | '・' | '：' | '；' | '･' | '‼' | '⁇' | '⁈' | '⁉' | '！' | '？' | '°' | '‰' | '′' | '″' | '℃' | '％' | '￠' | '¢'
                | '№' | '￡' | '￥' | '＄' | '€' | '£' | '¥' => level == LineBreak::Loose && native,
                _ => false,
            };
            if ideographic {
                new = '文';
            } else if is_wide(previous) && is_wide(next) {
                // Quotes in such text have a side.
                new = match c {
                    '“' | '‘' => '「',
                    '”' | '’' => '」',
                    _ => c,
                };
            }
        }
        previous = c;
        out.push(new);
        from.resize(out.len(), at);
    }
    from.push(text.len());
    (Cow::Owned(out), Some(from))
}

/// Finds where words can be broken with a hyphen (CSS Text 4 §6.1).
fn hyphenate(text: &str, styles: &[(&Rc<ComputedStyle>, usize, usize)], out: &mut Vec<usize>) {
    let auto = |s: &ComputedStyle| s.text.hyphens == Hyphens::Auto && wraps(s);
    let mut own = styles.iter().peekable();
    let mut at = 0;
    // Words go on where elements begin and end.
    for word in text.split(|c: char| !c.is_alphabetic()) {
        let from = at;
        at += word.len() + text[at + word.len()..].chars().next().map_or(0, char::len_utf8);
        while own.next_if(|s| s.2 <= from).is_some() {}
        let Some((s, ..)) = own.peek().filter(|s| auto(s.0)) else { continue };
        let mut found = Vec::new();
        hyphenate_word(text, from, word, s, &mut found);
        let within = |at: usize| styles[styles.partition_point(|s| s.2 < at)..].first().is_some_and(|s| auto(s.0));
        out.extend(found.into_iter().filter(|&at| within(at)));
    }
}

fn hyphenate_word(text: &str, from: usize, word: &str, s: &ComputedStyle, out: &mut Vec<usize>) {
    let limits: Vec<Option<usize>> = match s.raw("hyphenate-limit-chars") {
        Some(v) => v.iter().filter(|t| !matches!(t, Token::Whitespace)).map(|t| if let Token::Number(n) = t { Some(*n as usize) } else { None }).collect(),
        None => Vec::new(),
    };
    let limit = |i: usize| limits.get(i).copied().flatten();
    let shortest = limit(0).unwrap_or(5);
    let head = limit(1).unwrap_or(2).max(1);
    let tail = limit(2).or(limit(1).filter(|_| limits.len() == 2)).unwrap_or(2).max(1);
    let n = word.chars().count();
    // Words with soft hyphens say themselves where they can be broken.
    if n < shortest || n < head + tail || text[..from].ends_with('\u{ad}') || text[from + word.len()..].starts_with('\u{ad}') {
        return;
    }
    let Some(lang) = hypher::Lang::from_iso(s.text.language) else { return };
    let (mut offset, mut count) = (0, 0);
    for part in hypher::hyphenate(word, lang) {
        if count >= head && n - count >= tail {
            out.push(from + offset);
        }
        offset += part.len();
        count += part.chars().count();
    }
}

/// Applies `word-break`, `line-break: anywhere` and `break-spaces` to the
/// places inside a piece of text.
fn word_break(text: &str, start: usize, end: usize, s: &TextStyle, allowed: &mut [bool]) {
    let rule = s.word_break;
    let spaces = s.white_space == WhiteSpace::BreakSpaces;
    let anywhere = s.line_break == LineBreak::Anywhere;
    if !matches!(rule, WordBreak::Normal | WordBreak::BreakWord) || anywhere {
        let mut previous = text[..start].chars().next_back().filter(|_| anywhere);
        let bracket = |c: char| matches!(c, '「'..='】' | '〔'..='〟' | '（' | '）' | '［' | '］' | '｛' | '｝' | '｟' | '｠');
        for (i, g) in text[start..end].grapheme_indices(true) {
            let c = g.chars().next().unwrap_or(' ');
            if let Some(p) = previous {
                if anywhere {
                    allowed[start + i] = p != '\n' && (spaces || !is_collapsible(c) && !is_other_space(c));
                } else if rule == WordBreak::KeepAll && (p.is_alphanumeric() && (c.is_alphanumeric() || bracket(c)) || bracket(p) && c.is_alphanumeric()) {
                    allowed[start + i] = false;
                }
            }
            previous = g.chars().next();
        }
    }
    if rule == WordBreak::BreakAll && !text[start..end].is_ascii() {
        for (i, g) in text[start..end].grapheme_indices(true) {
            allowed[start + i + 1..start + i + g.len()].fill(false);
        }
    }
    if spaces {
        for (i, c) in text[start..end].char_indices().filter(|(_, c)| is_collapsible(*c) || is_other_space(*c) && !matches!(c, '\u{2007}' | '\u{202f}')) {
            allowed[start + i + c.len_utf8()] = true;
        }
    }
}

/// Marks the byte offsets where a line may end. The rules are those of
/// UAX #14, except between ASCII characters, where Chrome is known to use
/// simpler ones; the sets below were measured from its behaviour.
/// `places` says which offset is meant by each in the text.
fn break_opportunities(text: &str, places: Option<&[usize]>, allowed: &mut [bool]) {
    let place = |at: usize| places.map_or(at, |p| p[at]);
    if !text.is_ascii() {
        for (at, _) in linebreaks(text) {
            allowed[place(at)] = true;
        }
    }
    let b = text.as_bytes();
    for at in 1..b.len() {
        let (p, c) = (b[at - 1], b[at]);
        if p.is_ascii() && c.is_ascii() {
            allowed[place(at)] = c != b' ' && c != b'\n' && match p {
                b' ' | b'\n' => true,
                // A hyphen before a digit may be a minus sign.
                b'-' if c.is_ascii_digit() => at >= 2 && b[at - 2].is_ascii_alphanumeric(),
                b'-' => !b"!$),./:;?]}".contains(&c),
                b'?' => !b"!\"'),./:;?]}".contains(&c),
                b'$' | b'\'' | b'(' | b'/' | b'<' | b'@' | b'[' | b'^' | b'_' | b'`' | b'{' => false,
                _ => !p.is_ascii_alphanumeric() && b"(<[{".contains(&c),
            };
        }
    }
    allowed[place(text.len())] = false;
}

/// Whether text in both styles is shaped together.
fn same_font(a: &TextStyle, b: &TextStyle) -> bool {
    std::ptr::eq(a, b)
        || (a.font_size == b.font_size
            && a.font_weight == b.font_weight
            && a.italic == b.italic
            && a.letter_spacing == b.letter_spacing
            && a.font_options == b.font_options
            && a.word_spacing == b.word_spacing
            && a.font_family == b.font_family)
}

/// Splits a text segment after `n` glyphs.
fn split(segs: &mut Rc<Vec<Segment>>, i: usize, n: usize) {
    let segs = Rc::make_mut(segs);
    let s = segs[i].clone();
    let Kind::Text(id, t) = &s.kind else { return };
    let n = n.min(t.glyphs.len());
    let part = |first: bool| match &s.within {
        Some(w) if s.level % 2 == 0 => {
            let l: Vec<u32> = if first { w.iter().copied().filter(|&i| (i as usize) < n).collect() } else { w.iter().filter(|&&i| i as usize > n).map(|i| i - n as u32).collect() };
            Some(l).filter(|l| !l.is_empty()).map(Into::into)
        }
        _ => None,
    };
    if s.level % 2 == 1 {
        // The first ones are on the right.
        let n = t.glyphs.len() - n;
        let at = t.glyphs.get(n).map_or(t.width, |g| g.x);
        let head = ShapedText { glyphs: t.glyphs[n..].iter().map(|g| Glyph { x: g.x - at, ..*g }).collect(), width: t.width - at };
        let tail = ShapedText { glyphs: t.glyphs[..n].to_vec(), width: at };
        segs[i] = Segment { width: head.width, space: 0.0, spaces: 0, breakable: true, loose: None, hyphen: 0.0, after: false, within: None, kind: Kind::Text(*id, Rc::new(head)), ..s };
        segs.insert(i + 1, Segment { width: at, within: None, kind: Kind::Text(*id, Rc::new(tail)), ..s });
        return;
    }
    let at = t.glyphs.get(n).map_or(t.width, |g| g.x);
    let head = ShapedText { glyphs: t.glyphs[..n].to_vec(), width: at };
    let tail = ShapedText {
        glyphs: t.glyphs[n..].iter().map(|g| Glyph { x: g.x - at, ..*g }).collect(),
        width: t.width - at,
    };
    segs[i] = Segment { width: at, space: 0.0, spaces: 0, breakable: true, loose: None, hyphen: 0.0, after: false, within: part(true), kind: Kind::Text(*id, Rc::new(head)), ..s };
    segs.insert(i + 1, Segment { width: tail.width, within: part(false), kind: Kind::Text(*id, Rc::new(tail)), ..s });
}

#[cfg(test)]
mod tests {
    use super::break_opportunities;

    fn pieces(text: &str) -> Vec<&str> {
        let mut allowed = vec![false; text.len() + 1];
        break_opportunities(text, None, &mut allowed);
        let mut out = Vec::new();
        let mut from = 0;
        for at in (1..=text.len()).filter(|&i| i == text.len() || allowed[i]) {
            out.push(&text[from..at]);
            from = at;
        }
        out
    }

    #[test]
    fn breaking_like_chrome() {
        assert_eq!(pieces("C and C++ x"), ["C ", "and ", "C++ ", "x"]);
        assert_eq!(pieces("on 2018-12-25"), ["on ", "2018-", "12-", "25"]);
        assert_eq!(pieces("is -5 or a-b"), ["is ", "-5 ", "or ", "a-", "b"]);
        assert_eq!(pieces("http://a.b/c/d?e=f&g"), ["http://a.b/c/d?", "e=f&g"]);
        assert_eq!(pieces("f(x) or f)(x"), ["f(x) ", "or ", "f)", "(x"]);
        // Other scripts follow the Unicode rules.
        assert_eq!(pieces("\u{6f22}\u{5b57}\u{3002}a"), ["\u{6f22}", "\u{5b57}\u{3002}", "a"]);
    }
}

/// Tells the pieces of inline elements how wide the others are: a background
/// is placed as though all lines were next to each other. The first pass adds
/// the widths up, by element; the second one hands them out.
fn join_pieces(kids: &mut [Fragment], widths: &mut HashMap<(Option<NodeId>, *const ComputedStyle), [f32; 2]>, adding: bool) {
    for f in kids {
        let w = f.w;
        let FragmentKind::Inline { beside, .. } = &mut f.kind else { continue };
        let seen = widths.entry((f.node, Rc::as_ptr(&f.style))).or_default();
        if adding {
            seen[1] += w;
        } else {
            *beside = [seen[0], seen[1] - seen[0] - w];
            seen[0] += w;
        }
        join_pieces(&mut f.children, widths, adding);
    }
}
