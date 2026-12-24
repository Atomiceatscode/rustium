//! Addresses that point at text (URL Fragment Text Directives).

use crate::core::{Core, Dirty};
use crate::js::{core, fire_simple, settle, Align, Target};
use crate::mutate::{LiveRange, Place};
use rustium_css::style::Display;
use rustium_css::Color;
use rustium_dom::{NodeData, NodeId};
use rustium_js::vm::Vm;
use rustium_paint::Rect;
use rustium_url::Url;
use std::cell::Cell;
use std::rc::Rc;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

/// What an address says about the text to show.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Directive {
    prefix: Option<Vec<char>>,
    start: Vec<char>,
    end: Option<Vec<char>>,
    suffix: Option<Vec<char>>,
}

/// The texts that a page still has to find, and those that it has found.
#[derive(Default)]
pub(crate) struct Pointed {
    wanted: Vec<Directive>,
    pub found: Vec<Rc<LiveRange>>,
    /// Whether the page may be scrolled there.
    pub scrolls: bool,
}

/// Takes what is only for the browser off the end of an address.
pub(crate) fn take_directive(url: &mut Url) -> Option<String> {
    let f = url.fragment.as_mut()?;
    let at = f.find(":~:")?;
    let d = f.split_off(at)[3..].to_string();
    Some(d).filter(|d| !d.is_empty())
}

/// A letter without its case and marks.
fn plain(c: char) -> char {
    c.nfd().next().unwrap_or(c).to_lowercase().next().unwrap_or(c)
}
fn is_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{a0}'
}

/// `text=[prefix-,]start[,end][,-suffix]`.
fn parse(d: &str) -> Option<Directive> {
    let mut parts: Vec<&str> = d.strip_prefix("text=")?.split(',').collect();
    let words = |t: &str| {
        let t = String::from_utf8(rustium_url::percent_decode(t.as_bytes())).ok()?;
        let mut t: Vec<char> = t.chars().map(|c| if is_space(c) { ' ' } else { plain(c) }).collect();
        t.dedup_by(|a, b| *a == ' ' && *b == ' ');
        Some(t).filter(|t| t.iter().any(|&c| c != ' '))
    };
    let mut out = Directive::default();
    if parts.first()?.ends_with('-') {
        let p = parts.remove(0);
        out.prefix = Some(words(&p[..p.len() - 1])?);
    }
    if parts.last()?.starts_with('-') {
        out.suffix = Some(words(&parts.pop()?[1..])?);
    }
    if !(1..=2).contains(&parts.len()) || parts.iter().any(|p| p.starts_with('-') || p.ends_with('-') || p.contains('&')) {
        return None;
    }
    out.start = words(parts[0])?;
    if let Some(e) = parts.get(1) {
        out.end = Some(words(e)?);
    }
    Some(out)
}

/// The text of a block as it is shown, without what interrupts it.
#[derive(Default)]
struct Block {
    text: Vec<char>,
    plain: Vec<char>,
    places: Vec<Place>,
    /// Whether a word starts or ends before each character, and at the end.
    bounds: Vec<bool>,
}

impl Block {
    fn finish(&mut self) {
        let s: String = self.text.iter().collect();
        self.bounds = vec![false; self.text.len() + 1];
        let mut at = 0;
        for w in s.split_word_bounds() {
            self.bounds[at] = true;
            at += w.chars().count();
        }
        self.bounds[at] = true;
        self.plain = self.text.iter().map(|&c| plain(c)).collect();
    }
}

/// A character in the list of blocks.
type Spot = (usize, usize);

fn find(blocks: &[Block], what: &[char], from: Spot, starts: bool, ends: bool) -> Option<(Spot, Spot)> {
    for (b, block) in blocks.iter().enumerate().skip(from.0) {
        let first = if b == from.0 { from.1 } else { 0 };
        let last = (block.plain.len() + 1).saturating_sub(what.len());
        for i in first..last {
            let j = i + what.len();
            if block.plain[i..j] == *what && !(starts && !block.bounds[i]) && !(ends && !block.bounds[j]) {
                return Some(((b, i), (b, j)));
            }
        }
    }
    None
}
/// Skips white space, also between blocks.
fn next_word(blocks: &[Block], (mut b, mut i): Spot) -> Option<Spot> {
    loop {
        match blocks.get(b)?.text.get(i) {
            Some(' ') => i += 1,
            Some(_) => return Some((b, i)),
            None => (b, i) = (b + 1, 0),
        }
    }
}
impl Directive {
    fn find(&self, blocks: &[Block]) -> Option<(Spot, Spot)> {
        let whole = self.end.is_some() || self.suffix.is_none();
        let mut from = (0, 0);
        loop {
            let (start, mut end) = match &self.prefix {
                Some(p) => {
                    let before = find(blocks, p, from, true, false)?;
                    from = (before.0 .0, before.0 .1 + 1);
                    let at = next_word(blocks, before.1)?;
                    let m = find(blocks, &self.start, at, false, whole)?;
                    if m.0 != at {
                        continue;
                    }
                    m
                }
                None => {
                    let m = find(blocks, &self.start, from, true, whole)?;
                    from = (m.0 .0, m.0 .1 + 1);
                    m
                }
            };
            let mut after = end;
            loop {
                if let Some(e) = &self.end {
                    end = find(blocks, e, after, true, self.suffix.is_none())?.1;
                }
                let Some(s) = &self.suffix else { return Some((start, end)) };
                let at = next_word(blocks, end)?;
                if find(blocks, s, at, false, true)?.0 == at {
                    return Some((start, end));
                }
                if self.end.is_none() {
                    break;
                }
                after = end;
            }
        }
    }
}

/// Elements whose contents are not text of the page.
fn is_opaque(name: &str) -> bool {
    matches!(name, "iframe" | "img" | "meter" | "object" | "progress" | "style" | "script" | "video" | "audio" | "select" | "textarea" | "input")
}

impl Core {
    pub(crate) fn is_all_found(&self) -> bool {
        self.pointed_at.wanted.is_empty()
    }
    /// Notes what the end of an address wants to be shown.
    pub(crate) fn point_at(&mut self, directive: Option<String>, scrolls: bool) {
        let Some(d) = directive else { return };
        self.pointed_at.wanted = d.split('&').filter_map(parse).collect();
        self.pointed_at.scrolls = scrolls;
        self.pointed_at.found.clear();
        self.generation += 1;
    }

    fn blocks(&self) -> Vec<Block> {
        let doc = &self.doc;
        let mut out = vec![Block::default()];
        let cut = |out: &mut Vec<Block>| {
            if out.last().is_some_and(|b| !b.text.is_empty()) {
                out.push(Block::default());
            }
        };
        // An element comes a second time when it ends.
        let mut stack: Vec<(NodeId, bool)> = doc.document_element().map(|r| (r, false)).into_iter().collect();
        while let Some((n, over)) = stack.pop() {
            if let NodeData::Text(t) = &doc.node(n).data {
                let Some(s) = doc.flat_parent(n).and_then(|p| self.styles.get(p)).filter(|s| s.text.visible) else { continue };
                let keeps = s.text.white_space.keeps_spaces();
                let b = out.last_mut().expect("there is always one");
                let mut at = 0;
                for c in t.chars() {
                    let gap = is_space(c);
                    if !gap || keeps || b.text.last() != Some(&' ') {
                        b.text.push(if gap { ' ' } else { c });
                        b.places.push((n, at));
                    }
                    at += c.len_utf16() as u32;
                }
                continue;
            }
            let Some(e) = doc.element(n) else { continue };
            let Some(s) = self.styles.get(n) else { continue };
            if s.display == Display::None || is_opaque(&e.name) {
                continue;
            }
            let apart = !s.display.is_inline_level() && s.display != Display::Contents;
            if apart {
                cut(&mut out);
            }
            if over {
                continue;
            }
            if apart {
                stack.push((n, true));
            }
            stack.extend(doc.flat_children(n).iter().rev().map(|&c| (c, false)));
        }
        out.iter_mut().for_each(Block::finish);
        out
    }

    /// Looks for the text that the address points at. Returns whether the page
    /// has been scrolled there.
    pub(crate) fn seek_text(&mut self, last: bool) -> bool {
        if self.pointed_at.wanted.is_empty() {
            return false;
        }
        let blocks = self.blocks();
        let mut found = Vec::new();
        for d in &self.pointed_at.wanted {
            let Some((a, b)) = d.find(&blocks) else { continue };
            let start = blocks[a.0].places[a.1];
            let (block, i) = (&blocks[b.0], b.1 - 1);
            let end = (block.places[i].0, block.places[i].1 + block.text[i].len_utf16() as u32);
            found.push(Rc::new(LiveRange { start: Cell::new(start), end: Cell::new(end) }));
        }
        let done = last || found.len() == self.pointed_at.wanted.len();
        if !done {
            return false;
        }
        self.pointed_at.wanted.clear();
        for r in &found {
            self.ranges.push(Rc::downgrade(r));
        }
        self.pointed_at.found = found;
        self.generation += 1;
        self.show_text()
    }
    /// Scrolls to the first text that was found, if the page may do that.
    pub(crate) fn show_text(&mut self) -> bool {
        let Some(r) = self.pointed_at.found.first().cloned() else { return false };
        let (a, b) = (r.start.get(), r.end.get());
        if !self.reveal(a.0) {
            return true;
        }
        if !self.pointed_at.scrolls {
            return false;
        }
        let around = std::iter::successors(Some(a.0), |&n| self.doc.flat_parent(n)).find(|&p| self.doc.element(p).is_some() && self.contains_flat(p, b.0));
        self.aim(around);
        self.show_for(a.0);
        let mut area: Option<Rect> = None;
        for (n, (from, to)) in self.parts_between(a, b) {
            for r in self.text_rects(n, from, to) {
                area = Some(area.map_or(r, |o| Rect { x0: o.x0.min(r.x0), y0: o.y0.min(r.y0), x1: o.x1.max(r.x1), y1: o.y1.max(r.y1) }));
            }
        }
        let (Some(area), Some(of)) = (area, self.doc.flat_parent(a.0)) else { return false };
        // What does not fit starts at the top.
        let block = if area.h() > self.port().1 { Align::Start } else { Align::Center };
        crate::js::scroll_rect_into_view(self, of, area, block, Align::Center, crate::glide::Pace::Instant);
        true
    }
    fn contains_flat(&self, outer: NodeId, n: NodeId) -> bool {
        std::iter::successors(Some(n), |&n| self.doc.flat_parent(n)).any(|p| p == outer)
    }

    /// What hides an element until someone looks for it, from the inside, and
    /// whether that is a `<details>`.
    fn veils(&self, n: NodeId) -> Vec<(NodeId, bool)> {
        let doc = &self.doc;
        let mut out = Vec::new();
        let mut inner = n;
        for p in std::iter::successors(Some(n), |&n| doc.flat_parent(n)) {
            if p != n && self.is_veiled(p, true) {
                let summary = doc.children(p).iter().copied().find(|&c| doc.is_html(c, "summary"));
                if !summary.is_some_and(|s| self.contains_flat(s, inner)) {
                    out.push((p, true));
                }
            }
            if self.is_veiled(p, false) {
                out.push((p, false));
            }
            inner = p;
        }
        out
    }
    fn is_veiled(&self, n: NodeId, details: bool) -> bool {
        let doc = &self.doc;
        if details {
            return doc.is_html(n, "details") && doc.attr(n, "open").is_none();
        }
        doc.attr(n, "hidden").is_some_and(|v| v.eq_ignore_ascii_case("until-found"))
    }
    fn unveil(&mut self, n: NodeId, details: bool) {
        if details {
            self.set_attribute(n, "open", "");
        } else {
            self.remove_attribute(n, rustium_dom::Namespace::Null, "hidden");
        }
    }

    /// Opens what hides an element until someone looks for it. Returns false
    /// if scripts have to hear about it first.
    pub(crate) fn reveal(&mut self, n: NodeId) -> bool {
        let veils = self.veils(n);
        if veils.is_empty() || self.unveiling {
            return true;
        }
        if self.scripting {
            self.veiled = Some(n);
            return false;
        }
        for (p, details) in veils {
            self.unveil(p, details);
        }
        if self.dirty > Dirty::Clean {
            self.update();
        }
        true
    }
}

/// Opens what hides an element that was looked for, and goes there.
pub(crate) fn reveal(vm: &mut Vm) {
    let Some(n) = core(vm).veiled.take() else { return };
    for (p, details) in core(vm).veils(n) {
        let stays = |vm: &mut Vm| core(vm).doc.is_connected(p) && core(vm).is_veiled(p, details);
        if !stays(vm) {
            break;
        }
        if !details {
            fire_simple(vm, Target::Node(p), "beforematch", true, false);
            if !stays(vm) {
                break;
            }
        }
        core(vm).unveil(p, details);
        settle(vm);
    }
    if core(vm).doc.is_connected(n) {
        let core = core(vm);
        core.unveiling = true;
        core.scroll_to_fragment();
        core.unveiling = false;
    }
}

/// How text that an address points at looks unless a page says otherwise.
pub(crate) const COLORS: (Color, Color) = (Color::BLACK, Color::rgb(0xe9, 0xd2, 0xfd));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_words() {
        let block = |t: &str| {
            let mut b = Block { text: t.chars().collect(), places: Vec::new(), ..Default::default() };
            b.finish();
            b
        };
        let blocks = [block("The quick brown fox"), block("jumps over the lazy dog")];
        let find = |d: &str| parse(d).unwrap().find(&blocks);
        assert_eq!(find("text=quick"), Some(((0, 4), (0, 9))));
        assert_eq!(find("text=uick"), None);
        assert_eq!(find("text=quick,LAZY"), Some(((0, 4), (1, 19))));
        assert_eq!(find("text=fox-,jumps,-over"), Some(((1, 0), (1, 5))));
        assert_eq!(parse("text=a,b,c,d"), None);
        assert_eq!(parse("text=-a"), None);
    }
}
