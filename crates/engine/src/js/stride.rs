//! Where the caret goes when it is moved by characters, words, lines and so
//! on (Selection API, `modify()`), which is also what the arrow keys do.

use super::range::{anchor_and_focus, select};
use super::*;
use crate::mutate::Place;
use rustium_css::style::{ComputedStyle, Display, WritingMode};
use rustium_layout::TextRun;
use rustium_paint::{part_of, Rect};
use unicode_segmentation::UnicodeSegmentation;

/// A character, or an element that counts as one.
struct Cell {
    from: Place,
    to: Place,
    /// Spaces that go away at the end of a line.
    soft: bool,
}
/// The part of a text that is in a paragraph: its cells, and where it ends.
struct Piece {
    paragraph: usize,
    first: usize,
    to: u32,
}
/// What is between two breaks that do not depend on how wide lines are.
/// The caret can be before each cell and after the last one.
#[derive(Default)]
struct Paragraph {
    cells: Vec<Cell>,
    /// Where the caret is if there are no cells, if it can be there at all.
    empty: Option<Place>,
    /// The block that it is in.
    block: Option<NodeId>,
    text: String,
    /// Where in `text` the cells start.
    starts: Vec<usize>,
}
/// A paragraph, and how many of its cells are before the caret.
type Stop = (usize, usize);

struct Course<'a> {
    core: &'a Core,
    paragraphs: Vec<Paragraph>,
    texts: HashMap<NodeId, Vec<Piece>>,
    /// The first and last stop in each element.
    spans: HashMap<NodeId, (Stop, Stop)>,
    runs: HashMap<NodeId, Vec<(Rect, &'a TextRun, WritingMode)>>,
    /// Whether the next collapsible space does not show.
    after_space: bool,
    /// The place after the last line break in a text.
    hint: Option<Place>,
    edited: bool,
}

fn is_atom(core: &Core, n: NodeId, e: &rustium_dom::Element, edited: bool) -> bool {
    matches!(
        e.name.as_str(),
        "input" | "textarea" | "video" | "audio" | "canvas" | "iframe" | "img" | "object" | "select" | "embed" | "svg" | "math" | "hr" | "meter" | "progress" | "button"
    ) || edited && e.attr("contenteditable").is_some() && !crate::interact::is_editable(core, n)
}

impl<'a> Course<'a> {
    fn new(core: &'a Core, top: NodeId, edited: bool) -> Course<'a> {
        let mut runs: HashMap<NodeId, Vec<(Rect, &TextRun, WritingMode)>> = HashMap::default();
        core.text_runs(&mut |n, r, f, run| {
            if !run.glyphs.is_empty() {
                runs.entry(n).or_default().push((r, run, f.style.text.writing_mode));
            }
        });
        let mut c = Course {
            core,
            paragraphs: vec![Paragraph { block: Some(top), ..Default::default() }],
            texts: HashMap::default(),
            spans: HashMap::default(),
            runs,
            after_space: true,
            hint: None,
            edited,
        };
        c.inside(top, top);
        c.end_paragraph(top);
        if edited && c.paragraphs.iter().all(|p| p.cells.is_empty() && p.empty.is_none()) {
            c.paragraphs[0].empty = Some((top, 0));
        }
        c
    }
    fn here(&self) -> Stop {
        let p = self.paragraphs.len() - 1;
        (p, self.paragraphs[p].cells.len())
    }
    fn trim(&mut self) {
        let p = self.paragraphs.last_mut().unwrap();
        if p.cells.last().is_some_and(|c| c.soft) {
            p.cells.pop();
            p.text.truncate(p.starts.pop().unwrap_or(0));
        }
    }
    /// Goes to a new paragraph, unless nothing is in this one.
    fn end_paragraph(&mut self, block: NodeId) {
        self.trim();
        let p = self.paragraphs.last_mut().unwrap();
        if p.cells.is_empty() && p.empty.is_none() {
            p.block = Some(block);
        } else {
            self.paragraphs.push(Paragraph { block: Some(block), ..Default::default() });
        }
        self.after_space = true;
        self.hint = None;
    }
    fn push(&mut self, from: Place, to: Place, text: &str, soft: bool) {
        let p = self.paragraphs.last_mut().unwrap();
        p.starts.push(p.text.len());
        p.text.push_str(text);
        p.cells.push(Cell { from, to, soft });
    }

    fn inside(&mut self, n: NodeId, block: NodeId) {
        if self.core.skips(n) {
            return;
        }
        for &k in self.core.doc.flat_children(n).iter() {
            let from = self.here();
            let start = match self.core.doc.element(k) {
                None => {
                    self.text(n, k, block);
                    from
                }
                Some(e) => self.element(k, e, block),
            };
            self.spans.insert(k, (start, self.here()));
        }
    }

    fn element(&mut self, k: NodeId, e: &rustium_dom::Element, block: NodeId) -> Stop {
        let core = self.core;
        let here = self.here();
        let Some(s) = core.styles.get(k).filter(|s| s.display != Display::None) else { return here };
        let at = core.doc.parent(k).map(|p| (p, core.doc.index(k) as u32));
        if e.is_html("br") {
            self.trim();
            let p = self.paragraphs.last_mut().unwrap();
            if p.cells.is_empty() {
                p.empty = self.hint.or(at);
            }
            let here = self.here();
            self.end_paragraph(block);
            return here;
        }
        let inline = s.display.is_inline_level() || s.display == Display::Contents;
        if !inline {
            self.end_paragraph(k);
        }
        let start = self.here();
        if is_atom(core, k, e, self.edited) {
            if let Some((p, i)) = at.filter(|_| s.text.visible) {
                self.push((p, i), (p, i + 1), "\u{fffc}", false);
                self.after_space = false;
            }
        } else {
            self.inside(k, if inline { block } else { k });
            if !inline && self.here() == start && s.text.visible && matches!(s.display, Display::Block | Display::ListItem | Display::FlowRoot | Display::TableCell | Display::TableCaption) {
                // An empty box has a place for the caret if it can be seen.
                if core.element_rect(k).is_some_and(|r| r.h() > 0.0) {
                    self.paragraphs.last_mut().unwrap().empty = Some((k, 0));
                }
            }
        }
        if !inline {
            self.end_paragraph(block);
        }
        start
    }

    fn text(&mut self, parent: NodeId, n: NodeId, block: NodeId) {
        let NodeData::Text(t) = &self.core.doc.node(n).data else { return };
        let len = t.encode_utf16().count() as u32;
        let Some(s) = self.core.styles.get(parent).filter(|s| s.text.visible) else { return };
        let keep = s.text.white_space;
        let (spaces, lines) = (keep.keeps_spaces(), keep.keeps_spaces() || keep.keeps_lines());
        let mut pieces = Vec::new();
        let mut at = 0;
        let mut start = self.here();
        let shown = self.runs.contains_key(&n);
        for g in t.graphemes(true) {
            let next = at + g.encode_utf16().count() as u32;
            let space = g.chars().all(|c| matches!(c, ' ' | '\n' | '\t' | '\r'));
            if lines && matches!(g, "\n" | "\r\n") {
                let p = self.paragraphs.last_mut().unwrap();
                if p.cells.is_empty() && p.empty.is_none() {
                    p.empty = Some((n, at));
                }
                pieces.push(Piece { paragraph: start.0, first: start.1, to: at });
                self.end_paragraph(block);
                start = self.here();
                self.hint = Some((n, next));
                self.after_space = true;
            } else if space && !spaces {
                if !std::mem::replace(&mut self.after_space, true) {
                    self.push((n, at), (n, next), " ", true);
                }
            } else if shown || spaces {
                self.push((n, at), (n, next), if space { " " } else { g }, false);
                self.after_space = false;
            }
            at = next;
        }
        pieces.push(Piece { paragraph: start.0, first: start.1, to: len });
        self.texts.insert(n, pieces);
    }

    fn is_real(&self, p: usize) -> bool {
        self.paragraphs.get(p).is_some_and(|p| !p.cells.is_empty() || p.empty.is_some())
    }
    /// A stop that there is, at or after this one, or else before it.
    fn settle(&self, (p, k): Stop) -> Option<Stop> {
        if self.is_real(p) {
            return Some((p, k.min(self.paragraphs[p].cells.len())));
        }
        self.after(p).or_else(|| self.before(p))
    }
    /// The start of the next paragraph, and the end of the last one.
    fn after(&self, p: usize) -> Option<Stop> {
        (p + 1..self.paragraphs.len()).find(|&p| self.is_real(p)).map(|p| (p, 0))
    }
    fn before(&self, p: usize) -> Option<Stop> {
        (0..p).rev().find(|&p| self.is_real(p)).map(|p| (p, self.paragraphs[p].cells.len()))
    }

    fn stop_of(&self, (n, at): Place) -> Option<Stop> {
        if let Some(pieces) = self.texts.get(&n) {
            let i = pieces.iter().position(|p| at <= p.to)?;
            let p = &pieces[i];
            let cells = &self.paragraphs[p.paragraph].cells;
            let past = cells.get(p.first..).unwrap_or(&[]).iter().take_while(|c| c.from.0 == n && c.to.1 <= at).count();
            return self.settle((p.paragraph, p.first + past));
        }
        let kids = self.core.doc.children(n);
        let next = kids.get(at as usize).and_then(|k| self.spans.get(k)).map(|s| s.0);
        let last = (at as usize).checked_sub(1).and_then(|i| kids.get(i)).and_then(|k| self.spans.get(k)).map(|s| s.1);
        let whole = || self.spans.get(&n).map(|s| if at == 0 { s.0 } else { s.1 });
        // The end of a line is nearer than the next one.
        let near = last.filter(|s| next.is_none_or(|n| n.0 != s.0) && s.1 > 0 && kids.get(at as usize - 1).is_some_and(|&k| self.core.doc.element(k).is_none_or(|e| !e.is_html("br"))));
        self.settle(near.or(next).or(last).or_else(whole).unwrap_or((0, 0)))
    }

    /// Where a stop is in the document, after going there in a direction.
    fn place(&self, (p, k): Stop, back: bool) -> Option<Place> {
        let q = &self.paragraphs[p];
        if q.cells.is_empty() {
            return q.empty;
        }
        Some(if k == q.cells.len() || !back && k > 0 { q.cells[k - 1].to } else { q.cells[k].from })
    }

    fn style(&self, p: usize) -> Option<&Rc<ComputedStyle>> {
        self.core.styles.get(self.paragraphs[p].block?)
    }
    fn is_rtl(&self, p: usize) -> bool {
        self.style(p).is_some_and(|s| s.text.rtl)
    }
    fn is_vertical(&self, p: usize) -> bool {
        self.style(p).is_some_and(|s| s.is_vertical())
    }

    /// The box of a cell, and whether it is read from right to left.
    fn cell_box(&self, c: &Cell) -> Option<(Rect, bool)> {
        if let Some(runs) = self.runs.get(&c.from.0) {
            let start = |r: &TextRun| r.glyphs.iter().map(|g| g.at).min().unwrap_or(0);
            let (r, run, mode) = runs.iter().rev().find(|r| start(r.1) <= c.from.1).or(runs.first())?;
            return Some((part_of(r, *mode, run, c.from.1, c.to.1).unwrap_or(*r), run.rtl));
        }
        let k = *self.core.doc.children(c.from.0).get(c.from.1 as usize)?;
        let (x, y) = self.core.scroll.page;
        self.core.element_rect(k).map(|r| (Rect { x0: r.x0 - x, y0: r.y0 - y, x1: r.x1 - x, y1: r.y1 - y }, self.core.styles.get(c.from.0).is_some_and(|s| s.text.rtl)))
    }
    /// The visual lines of a paragraph: their stops, and from where to where
    /// they go in the direction of the block.
    fn lines(&self, p: usize) -> Vec<Line> {
        let vertical = self.is_vertical(p);
        let q = &self.paragraphs[p];
        let mut out: Vec<Line> = Vec::new();
        for (i, c) in q.cells.iter().enumerate() {
            let Some((r, rtl)) = self.cell_box(c) else { continue };
            let (from, to, a, b) = if vertical { (r.x0, r.x1, r.y0, r.y1) } else { (r.y0, r.y1, r.x0, r.x1) };
            let same = out.last().is_some_and(|l| from.max(l.from) < to.min(l.to) - 0.5 * (to - from).min(l.to - l.from) || r.is_empty());
            if !same {
                if let Some(l) = out.last_mut() {
                    l.last = i;
                }
                out.push(Line { first: if out.is_empty() { 0 } else { i }, last: 0, from, to, cells: Vec::new() });
            }
            let l = out.last_mut().unwrap();
            (l.from, l.to) = (l.from.min(from), l.to.max(to));
            l.cells.push((i, a, b, rtl));
        }
        match out.last_mut() {
            Some(l) => l.last = q.cells.len(),
            None => {
                let at = q.empty.and_then(|(n, i)| {
                    let k = self.core.doc.children(n).get(i as usize).copied().filter(|&k| self.core.doc.element(k).is_some()).unwrap_or(n);
                    let r = self.core.element_rect(k).or_else(|| self.core.element_rect(q.block?))?;
                    let (x, y) = self.core.scroll.page;
                    Some(if vertical { (r.x0 - x, r.x1 - x) } else { (r.y0 - y, r.y1 - y) })
                });
                let (from, to) = at.unwrap_or_default();
                out.push(Line { first: 0, last: 0, from, to, cells: Vec::new() });
            }
        }
        out
    }
    fn line_of(lines: &[Line], k: usize) -> usize {
        lines.iter().rposition(|l| l.first <= k).unwrap_or(0)
    }
    /// How far along its line a stop is.
    fn along(&self, p: usize, l: &Line, k: usize) -> f32 {
        let base = self.is_rtl(p);
        let before = k.checked_sub(1).and_then(|k| l.cells.iter().find(|c| c.0 == k)).map(|c| (if c.3 { c.1 } else { c.2 }, c.3));
        let after = l.cells.iter().find(|c| c.0 == k).map(|c| (if c.3 { c.2 } else { c.1 }, c.3));
        // Between two directions, the text that goes like the block decides.
        match (before, after) {
            (Some(b), Some(a)) => if b.1 == base || a.1 != base { b.0 } else { a.0 },
            (Some(b), None) => b.0,
            (None, Some(a)) => a.0,
            _ => 0.0,
        }
    }

    fn by_character(&self, (p, k): Stop, back: bool) -> Option<Stop> {
        if back {
            if k > 0 { Some((p, k - 1)) } else { self.before(p) }
        } else if k < self.paragraphs[p].cells.len() {
            Some((p, k + 1))
        } else {
            self.after(p)
        }
    }
    /// To the left or right, over what is there on the screen. Also says
    /// whether that goes back in the text.
    fn by_sight(&self, (p, k): Stop, left: bool) -> (Option<Stop>, bool) {
        let base = self.is_rtl(p);
        let lines = self.lines(p);
        let l = &lines[Self::line_of(&lines, k)];
        if l.cells.iter().all(|c| c.3 == l.cells[0].3) {
            let back = l.cells.first().map_or(base, |c| c.3) != left;
            return (self.by_character((p, k), back), back);
        }
        let x = self.along(p, l, k);
        let next = |c: &&(usize, f32, f32, bool)| if left { c.1 < x - 0.3 && c.2 < x + 0.3 } else { c.2 > x + 0.3 && c.1 > x - 0.3 };
        let found = l.cells.iter().filter(next).min_by(|a, b| if left { b.2.total_cmp(&a.2) } else { a.1.total_cmp(&b.1) });
        match found {
            Some(c) => (Some((p, if c.3 == left { c.0 + 1 } else { c.0 })), c.3 != left),
            None if base != left => ((if l.first > 0 { Some((p, l.first - 1)) } else { self.before(p) }), true),
            None => ((if l.last < self.paragraphs[p].cells.len() { Some((p, l.last)) } else { self.after(p) }), false),
        }
    }

    fn by_word(&self, (p, k): Stop, back: bool) -> Option<Stop> {
        let q = &self.paragraphs[p];
        let kind = |k: usize| {
            let end = q.starts.get(k + 1).copied().unwrap_or(q.text.len());
            let c = q.text[q.starts[k]..end].chars().next().unwrap_or(' ');
            if c.is_whitespace() { 0 } else if c.is_alphanumeric() || c == '_' { 1 } else { 2 }
        };
        // Whether a word may end before a cell.
        let bounds: Vec<usize> = q.text.split_word_bound_indices().map(|b| b.0).collect();
        let bound = |k: usize| kind(k) != kind(k - 1) || kind(k) == 1 && bounds.binary_search(&q.starts[k]).is_ok();
        let mut k = k;
        if back {
            if k == 0 {
                return self.before(p).map(|s| if self.paragraphs[s.0].cells.is_empty() { s } else { self.by_word(s, true).unwrap_or(s) });
            }
            while k > 0 && kind(k - 1) == 0 {
                k -= 1;
            }
            while k > 0 {
                k -= 1;
                if k > 0 && bound(k) {
                    break;
                }
            }
        } else {
            if k == q.cells.len() {
                return self.after(p);
            }
            while k < q.cells.len() {
                k += 1;
                if k < q.cells.len() && bound(k) && kind(k - 1) != 0 {
                    break;
                }
            }
            while k < q.cells.len() && kind(k) == 0 {
                k += 1;
            }
        }
        Some((p, k))
    }

    fn by_sentence(&self, (p, k): Stop, back: bool, within: bool) -> Option<Stop> {
        let q = &self.paragraphs[p];
        let starts: Vec<usize> = q.text.split_sentence_bound_indices().filter_map(|(i, _)| q.starts.binary_search(&i).ok()).collect();
        if back {
            let edge = starts.iter().rev().find(|&&s| if within { s <= k } else { s < k });
            return edge.map(|&s| (p, s)).or_else(|| if within { Some((p, 0)) } else { self.before(p) });
        }
        let edge = starts.iter().find(|&&s| s > k).map_or(q.cells.len(), |&s| s);
        if edge == k && !within { self.after(p) } else { Some((p, edge)) }
    }

    fn by_line(&self, (p, k): Stop, back: bool, goal: Option<f32>) -> (Stop, f32) {
        let lines = self.lines(p);
        let i = Self::line_of(&lines, k);
        let here = &lines[i];
        let x = goal.unwrap_or_else(|| if here.cells.is_empty() { self.empty_at(p) } else { self.along(p, here, k) });
        let flipped = self.style(p).is_some_and(|s| s.text.writing_mode == WritingMode::VerticalRl);
        let middle = (here.from + here.to) / 2.0;
        // Lines beside this one, such as in the next cell of a table, are not
        // above or below it.
        let is_past = |l: &Line| if back != flipped { (l.from + l.to) / 2.0 < here.from.min(middle) } else { (l.from + l.to) / 2.0 > here.to.max(middle) };
        let mut nearest = None;
        let own: Vec<Line> = if back { lines[..i].iter().rev().cloned().collect() } else { lines[i + 1..].to_vec() };
        let mut others: Box<dyn Iterator<Item = usize>> = if back { Box::new((0..p).rev()) } else { Box::new(p + 1..self.paragraphs.len()) };
        let mut at = (p, own);
        for _ in 0..200 {
            for l in &at.1 {
                nearest = nearest.or(Some((at.0, l.clone())));
                if is_past(l) {
                    return ((at.0, self.nearest(at.0, l, x)), x);
                }
            }
            let Some(next) = others.by_ref().find(|&p| self.is_real(p)) else { break };
            let mut l = self.lines(next);
            if back {
                l.reverse();
            }
            at = (next, l);
        }
        match nearest {
            Some((p, l)) => ((p, self.nearest(p, &l, x)), x),
            None if back => ((p, 0), x),
            None => ((p, self.paragraphs[p].cells.len()), x),
        }
    }
    fn empty_at(&self, p: usize) -> f32 {
        let r = self.paragraphs[p].block.and_then(|b| self.core.element_rect(b));
        r.map_or(0.0, |r| if self.is_vertical(p) { r.y0 - self.core.scroll.page.1 } else if self.is_rtl(p) { r.x1 - self.core.scroll.page.0 } else { r.x0 - self.core.scroll.page.0 })
    }
    fn nearest(&self, p: usize, l: &Line, x: f32) -> usize {
        // The place at the end of a line that goes on belongs to the next one.
        let last = if l.last < self.paragraphs[p].cells.len() { l.last - 1 } else { l.last };
        let far = |k: usize| (self.along(p, l, k) - x).abs();
        (l.first..=last.max(l.first)).min_by(|&a, &b| far(a).total_cmp(&far(b))).unwrap_or(l.first)
    }
}

#[derive(Clone)]
struct Line {
    first: usize,
    last: usize,
    from: f32,
    to: f32,
    /// Its cells: which, from where to where, and whether right to left.
    cells: Vec<(usize, f32, f32, bool)>,
}

/// The element that is edited as a whole around a node, or the whole page.
fn scope(core: &Core, n: NodeId) -> Option<(NodeId, bool)> {
    let page = core.doc.document_element();
    let body = page.and_then(|r| core.doc.children(r).iter().copied().find(|&b| core.doc.is_html(b, "body"))).or(page)?;
    if !crate::interact::is_editable(core, n) {
        return Some((body, false));
    }
    let mut top = None;
    for a in std::iter::successors(Some(n), |&n| core.doc.parent(n)).filter(|&a| core.doc.element(a).is_some()) {
        if !crate::interact::is_editable(core, a) {
            break;
        }
        top = Some(a);
    }
    let top = top?;
    Some((if Some(top) == page { body } else { top }, true))
}

/// `Selection.modify()`.
pub(super) fn modify(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let mut words = Vec::new();
    for i in 0..3 {
        let v = arg(args, i);
        words.push(if v.is_undefined() { String::new() } else { vm.to_text(v)?.to_string().to_ascii_lowercase() });
    }
    let extend = match words[0].as_str() {
        "extend" => true,
        "move" => false,
        _ => return Ok(Value::Undefined),
    };
    let Some((anchor, focus)) = anchor_and_focus(vm) else { return Ok(Value::Undefined) };
    let goal = js(vm).stride.filter(|g| g.0 == anchor && g.1 == focus).map(|g| g.2);
    core(vm).update();
    let Some((to, x)) = target(core(vm), anchor, focus, extend, &words[1], &words[2], goal) else { return Ok(Value::Undefined) };
    let from = if extend { anchor } else { to };
    select(vm, from, to);
    js(vm).stride = x.map(|x| (from, to, x));
    if crate::interact::is_editable(core(vm), to.0) {
        reveal(vm, to);
    }
    Ok(Value::Undefined)
}
/// Scrolls so that the caret can be seen.
fn reveal(vm: &mut Vm, (n, _): Place) {
    let core_ = core(vm);
    let seen = |r: &Rect| r.y0 >= 0.0 && r.y1 <= core_.viewport().height;
    if core_.caret_box().is_some_and(|c| !seen(&c.0)) {
        let e = if core_.doc.element(n).is_some() { Some(n) } else { core_.doc.flat_parent(n) };
        if let Some(e) = e {
            let (a, p) = (Align::Needed, crate::glide::Pace::Instant);
            scroll_into_view(core(vm), e, a, a, p, false);
        }
    }
}

fn target(core: &Core, anchor: Place, focus: Place, extend: bool, way: &str, step: &str, goal: Option<f32>) -> Option<(Place, Option<f32>)> {
    let (top, edited) = scope(core, focus.0)?;
    let c = Course::new(core, top, edited);
    let at = c.stop_of(focus)?;
    let sideways = matches!(way, "left" | "right");
    let mut back = match way {
        "backward" => true,
        "forward" => false,
        "left" => !c.is_rtl(at.0),
        "right" => c.is_rtl(at.0),
        _ => return None,
    };
    let selected = !extend && anchor != focus;
    // The end of the selection in the direction of the way.
    let edge = |back: bool| -> Option<Stop> {
        let other = c.stop_of(anchor)?;
        Some(if back { at.min(other) } else { at.max(other) })
    };
    let all = c.paragraphs[at.0].cells.len();
    let mut x = None;
    let to = match step {
        "character" if selected => edge(back),
        "character" if sideways => {
            let to;
            (to, back) = c.by_sight(at, way == "left");
            to
        }
        "character" => c.by_character(at, back),
        "word" => c.by_word(at, back),
        "sentence" => c.by_sentence(at, back, false),
        "sentenceboundary" => c.by_sentence(at, back, true),
        "line" => {
            let from = if selected { edge(back)? } else { at };
            let (to, goal) = c.by_line(from, back, goal);
            x = Some(goal);
            Some(to)
        }
        "lineboundary" => {
            let from = if selected { edge(back)? } else { at };
            let lines = c.lines(from.0);
            let l = &lines[Course::line_of(&lines, from.1)];
            // Going on in the next line would be the same place.
            let end = if l.last < c.paragraphs[from.0].cells.len() { l.last - 1 } else { l.last };
            Some((from.0, if back { l.first } else { end.max(l.first) }))
        }
        "paragraph" if back => if at.1 > 0 { Some((at.0, 0)) } else { c.before(at.0).map(|s| (s.0, 0)) },
        "paragraph" => c.after(at.0).or(Some((at.0, all))),
        "paragraphboundary" => Some((at.0, if back { 0 } else { all })),
        "documentboundary" if back => c.settle((0, 0)),
        "documentboundary" => c.before(c.paragraphs.len()),
        _ => return None,
    };
    let to = to.or_else(|| step.starts_with("word").then_some((at.0, if back { 0 } else { all })))?;
    Some((c.place(to, back || step == "lineboundary" && back)?, x))
}
