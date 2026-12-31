//! Lines that decorate text, and the marks that emphasise it.

use crate::boxes::BoxId;
use crate::fonts::{FontContext, FontMetrics, Glyph, ShapedText};
use crate::{Fragment, FragmentKind, Layouter};
use rustium_css::style::*;
use rustium_css::tokenizer::Token;
use rustium_css::values::Cursor;
use rustium_css::{Color, ComputedStyle, Lp};
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum LineLook {
    #[default]
    Solid,
    Double,
    Dotted,
    Dashed,
    Wavy,
}

/// Where an underline is before it is moved by an offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UnderlinePlace {
    /// Close to the baseline.
    Auto,
    /// As far below the baseline as the font says.
    At(f32),
    /// Below everything that reaches under the baseline.
    Under,
}

/// The lines that an element adds to the text inside of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Decoration {
    pub lines: DecorationLines,
    pub color: Color,
    pub look: LineLook,
    pub thickness: f32,
    /// How far an underline is from the baseline unless something else is said.
    pub gap: f32,
    pub place: UnderlinePlace,
    pub offset: Option<f32>,
    /// Whether underlines are where overlines usually are, as in vertical Japanese.
    pub swapped: bool,
    /// Whether lines leave room for what crosses them.
    pub skips_ink: bool,
    /// Also for ideographs.
    pub skips_all: bool,
    /// The top of the element's text, from that of the run.
    pub top: f32,
    pub ascent: f32,
    pub descent: f32,
    /// How much further than the run the line starts and ends.
    pub from: f32,
    pub to: f32,
    /// How much of the line is on the runs before and after this one.
    pub before: f32,
    pub after: f32,
    /// Whether the thickness depends on the font size.
    usual: bool,
    /// Whether every line is on its own.
    alone: bool,
    /// How much shorter it is on both sides.
    inset: Option<[f32; 4]>,
    /// The baseline of the element, and what is above it.
    baseline: f32,
    above: f32,
    by: By,
}

/// Where the style is that some lines come from.
#[derive(Clone, Copy, Debug, Default)]
struct By(usize);
impl PartialEq for By {
    fn eq(&self, _: &By) -> bool {
        true
    }
}

impl Decoration {
    /// Whether it comes from an element with this style, which has to live.
    pub fn is_by(&self, s: *const ComputedStyle) -> bool {
        self.by.0 == s as usize
    }
    /// The style it comes from is another now, with the same lines.
    pub fn follow(&mut self, s: &std::rc::Rc<ComputedStyle>) {
        self.by = By(std::rc::Rc::as_ptr(s) as usize);
        self.color = s.line_color();
    }
    pub fn source(&self) -> *const ComputedStyle {
        self.by.0 as *const ComputedStyle
    }
    pub(crate) fn set_baseline(&mut self, y: f32) {
        self.baseline = y;
    }
}

/// Marks beside the characters of a run.
#[derive(Clone, Debug, PartialEq)]
pub struct Marks {
    /// Placed like the glyphs of the run.
    pub glyphs: Vec<Glyph>,
    pub color: Color,
}

fn is(s: &ComputedStyle, name: &str, word: &str) -> bool {
    s.raw(name).is_some_and(|v| v.iter().any(|t| t.is_ident(word)))
}

/// A length or a percentage of the font size.
fn length(s: &ComputedStyle, name: &str) -> Option<f32> {
    let mut c = Cursor::new(s.raw(name)?, Default::default());
    c.lp().map(|v| v.resolve(s.text.font_size))
}

/// Whether text that stands upright is from a language that has lines on its right.
fn is_eastern(s: &ComputedStyle) -> bool {
    matches!(s.text.locale, Locale::Japanese | Locale::Korean | Locale::Mongolian)
}

/// The sides that emphasis marks are on: whether they are over the line.
fn marks_are_over(s: &ComputedStyle) -> bool {
    if s.is_vertical() && s.text.writing_mode != WritingMode::SidewaysLr {
        return !is(s, "text-emphasis-position", "left");
    }
    let chinese = matches!(s.text.locale, Locale::SimplifiedChinese);
    let auto = !is(s, "text-emphasis-position", "over") && !is(s, "text-emphasis-position", "under");
    !is(s, "text-emphasis-position", "under") && !(auto && chinese)
}

/// The same for annotations.
pub(crate) fn notes_are_over(s: &ComputedStyle) -> bool {
    !is(s, "ruby-position", "under")
}

/// The mark that `text-emphasis-style` asks for.
fn mark(s: &ComputedStyle) -> Option<String> {
    let v = s.raw("text-emphasis-style")?;
    if let Some(Token::String(t)) = v.iter().find(|t| matches!(t, Token::String(_))) {
        use unicode_segmentation::UnicodeSegmentation;
        return t.graphemes(true).next().map(str::to_string);
    }
    let has = |k: &str| v.iter().any(|t| t.is_ident(k));
    let shapes = [
        ("dot", '\u{2022}', '\u{25e6}'),
        ("circle", '\u{25cf}', '\u{25cb}'),
        ("double-circle", '\u{25c9}', '\u{25ce}'),
        ("triangle", '\u{25b2}', '\u{25b3}'),
        ("sesame", '\u{fe45}', '\u{fe46}'),
    ];
    let named = shapes.iter().find(|x| has(x.0));
    if named.is_none() && !has("filled") && !has("open") {
        return None;
    }
    // Without a shape it depends on the direction of the text.
    let usual = if s.is_vertical() && s.text.writing_mode != WritingMode::SidewaysLr { &shapes[4] } else { &shapes[1] };
    let (_, filled, open) = named.unwrap_or(usual);
    Some(if has("open") { *open } else { *filled }.to_string())
}

/// Whether a character gets a mark.
fn takes_mark(c: char) -> bool {
    if matches!(
        c,
        '#' | '%' | '&' | '@' | '\u{a7}' | '\u{b6}' | '\u{609}' | '\u{60a}' | '\u{66a}' | '\u{2030}' | '\u{2031}' | '\u{204a}'
            | '\u{204b}' | '\u{2053}' | '\u{303d}' | '\u{ff03}' | '\u{ff05}' | '\u{ff06}' | '\u{ff20}' | '\u{fe5f}'
            | '\u{fe60}' | '\u{fe6a}' | '\u{fe6b}'
    ) {
        return true;
    }
    use GeneralCategory::*;
    !matches!(
        c.general_category(),
        SpaceSeparator | LineSeparator | ParagraphSeparator | Control | Format | Unassigned | ConnectorPunctuation
            | DashPunctuation | OpenPunctuation | ClosePunctuation | InitialPunctuation | FinalPunctuation | OtherPunctuation
    )
}

/// The lines that a style asks for.
pub fn decoration(fonts: &mut FontContext, s: &ComputedStyle) -> Option<Decoration> {
    if !s.text_decoration.any() {
        return None;
    }
    let size = s.text.font_size;
    let m = fonts.metrics(&s.text);
    let own = fonts.underline(&s.text);
    let usual = usual_thickness(size);
    let thickness = match own {
        Some((_, t)) if is(s, "text-decoration-thickness", "from-font") => t.max(1.0),
        _ => length(s, "text-decoration-thickness").map_or(usual, |t| t.floor().max(1.0)),
    };
    let look = [("double", LineLook::Double), ("dotted", LineLook::Dotted), ("dashed", LineLook::Dashed), ("wavy", LineLook::Wavy)]
        .into_iter()
        .find(|l| is(s, "text-decoration-style", l.0))
        .map_or(LineLook::Solid, |l| l.1);
    let upright = s.is_vertical() && s.text.text_orientation != TextOrientation::Sideways
        && !matches!(s.text.writing_mode, WritingMode::SidewaysLr | WritingMode::SidewaysRl);
    let on = |k| is(s, "text-underline-position", k);
    let place = match own {
        Some((p, _)) if on("from-font") => UnderlinePlace::At(p),
        _ if on("under") || upright => UnderlinePlace::Under,
        _ => UnderlinePlace::Auto,
    };
    Some(Decoration {
        lines: s.text_decoration,
        color: s.line_color(),
        look,
        thickness,
        gap: (usual / 2.0).ceil().max(1.0),
        place,
        offset: length(s, "text-underline-offset"),
        swapped: upright && (on("right") || !on("left") && is_eastern(s)),
        skips_all: is(s, "text-decoration-skip-ink", "all"),
        skips_ink: !is(s, "text-decoration-skip-ink", "none"),
        top: 0.0,
        ascent: m.ascent,
        descent: m.descent,
        from: 0.0,
        to: 0.0,
        before: 0.0,
        after: 0.0,
        alone: s.repeats_edges(),
        usual: s.raw("text-decoration-thickness").is_none(),
        inset: inset_of(s),
        baseline: 0.0,
        above: m.ascent,
        by: By::default(),
    })
}

impl Layouter<'_> {
    /// The lines of an element, if it has any.
    pub(crate) fn decoration(&mut self, s: &ComputedStyle) -> Option<Decoration> {
        let above = self.line_metrics(&s.text).ascent;
        decoration(self.fonts, s).map(|d| Decoration { above, by: By(s as *const ComputedStyle as usize), ..d })
    }

    /// Fits lines from the blocks around some text to the text.
    pub(crate) fn fit_decorations(&mut self, s: &ComputedStyle) {
        if self.decorations.is_empty() {
            return;
        }
        let (m, above) = (self.fonts.metrics(&s.text), self.line_metrics(&s.text).ascent);
        for d in &mut self.decorations {
            (d.ascent, d.descent, d.above) = (m.ascent, m.descent, above);
            if d.usual {
                d.thickness = usual_thickness(s.text.font_size);
            }
            d.gap = (usual_thickness(s.text.font_size) / 2.0).ceil().max(1.0);
        }
    }

    /// The lines of an element whose baseline is known.
    pub(crate) fn decoration_at(&mut self, s: &ComputedStyle, baseline: f32) -> Option<Decoration> {
        self.decoration(s).map(|d| Decoration { baseline, ..d })
    }

    /// How tall the marks of some text are above it and below.
    pub(crate) fn mark_room(&mut self, s: &ComputedStyle) -> (f32, f32) {
        if mark(s).is_none() {
            return (0.0, 0.0);
        }
        let h = self.mark_metrics(s);
        let h = h.ascent + h.descent;
        if marks_are_over(s) != s.text.is_flipped() { (h, 0.0) } else { (0.0, h) }
    }

    fn mark_metrics(&mut self, s: &ComputedStyle) -> FontMetrics {
        self.fonts.metrics(&half_size(s))
    }

    /// The marks beside a run of text.
    pub(crate) fn marks(&mut self, id: BoxId, s: &ComputedStyle, run: &ShapedText, width: f32) -> Option<Marks> {
        let mark = mark(s)?;
        let small = half_size(s);
        let shaped = self.fonts.shape(&mark, &small);
        let (m, own) = (self.fonts.metrics(&s.text), self.fonts.metrics(&small));
        let text: Vec<u16> = match &self.tree.get(id).kind {
            crate::boxes::BoxKind::Text(t) => t.encode_utf16().collect(),
            _ => return None,
        };
        let lift = self.mark_lift;
        let y = if marks_are_over(s) { -m.ascent - own.descent - lift } else { m.descent + own.ascent + lift };
        let mut out = Vec::new();
        let mut i = 0;
        while i < run.glyphs.len() {
            let g = &run.glyphs[i];
            let n = run.glyphs[i..].iter().take_while(|h| h.at == g.at).count().max(1);
            let end = run.glyphs.get(i + n).map_or(width.min(run.width.max(g.x)), |g| g.x);
            i += n;
            let c = char::decode_utf16(text.get((g.at - self.tree.get(id).start) as usize..).unwrap_or_default().iter().copied()).next();
            if !c.and_then(Result::ok).is_none_or(takes_mark) {
                continue;
            }
            for k in &shaped.glyphs {
                let mut k = Glyph { x: g.x + (end - g.x - shaped.width) / 2.0 + k.x, y: y + k.y, at: g.at, ..*k };
                if let Some((side, down)) = k.upright {
                    // They stand on the line of marks, which is beside that of the text.
                    let middle = (m.ascent + m.descent + own.ascent + own.descent) / 2.0 + lift;
                    k.upright = Some((side + if marks_are_over(s) { middle } else { -middle }, down));
                }
                out.push(k);
            }
        }
        let color = s.raw("text-emphasis-color").and_then(|v| Cursor::new(v, Default::default()).color()).flatten();
        (!out.is_empty()).then(|| Marks { glyphs: out, color: color.unwrap_or_else(|| s.text_fill()) })
    }

    /// Puts the lines of elements around a run where they belong.
    pub(crate) fn align_decorations(&mut self, s: &ComputedStyle, baseline: f32, all: &mut [Decoration]) {
        let above = self.line_metrics(&s.text).ascent;
        let turned = if s.text.is_flipped() { -1.0 } else { 1.0 };
        for d in all {
            d.top = (d.baseline - baseline) * turned - d.above + above;
        }
    }
}

fn usual_thickness(size: f32) -> f32 {
    (size / 10.0).max(1.0)
}

fn half_size(s: &ComputedStyle) -> TextStyle {
    let mut t = (*s.text).clone();
    t.font_size /= 2.0;
    if t.text_orientation == TextOrientation::Mixed {
        t.text_orientation = TextOrientation::Upright;
    }
    t
}

/// What `text-decoration-inset` says: lengths and parts of the width, for the start and the end.
fn inset_of(s: &ComputedStyle) -> Option<[f32; 4]> {
    let v = s.raw("text-decoration-inset")?;
    if v.iter().any(|t| t.is_ident("auto")) {
        let gap = s.text.font_size / 8.0;
        return Some([gap, 0.0, gap, 0.0]);
    }
    let mut c = Cursor::new(v, Default::default());
    let first = c.lp()?;
    while c.eat(&Token::Whitespace) {}
    let second = c.lp().unwrap_or_else(|| first.clone());
    let parts = |v: &Lp| (v.resolve(0.0), v.resolve(1.0) - v.resolve(0.0));
    let ((a, b), (c, d)) = (parts(&first), parts(&second));
    Some([a, b, c, d])
}

/// Shortens the lines on some text whose box is `total` wide on all lines together.
fn inset(v: [f32; 4], rtl: bool, total: f32, runs: &mut [Fragment], k: usize, edges: (bool, bool)) {
    let mut span = (f32::INFINITY, f32::NEG_INFINITY);
    each_run(runs, 0.0, k, &mut |x, w, d| span = (span.0.min(x + d.from), span.1.max(x + w + d.to)));
    if span.0 >= span.1 {
        return;
    }
    let (start, end) = (v[0] + v[1] * total, v[2] + v[3] * total);
    let (left, right) = if rtl { (end, start) } else { (start, end) };
    let (left, right) = (if edges.0 { left } else { 0.0 }, if edges.1 { right } else { 0.0 });
    let (from, to) = (span.0 + left, span.1 - right);
    each_run(runs, 0.0, k, &mut |x, w, d| {
        d.from = if x + d.from <= span.0 + 0.01 { from - x } else { (from - x).max(d.from) };
        d.to = if x + w + d.to >= span.1 - 0.01 { to - x - w } else { (to - x - w).min(d.to) };
    });
}

/// Applies `text-decoration-inset` to the text of a block. `starts` has the first box of each
/// line, and `around` are the decorations that come from outside.
pub(crate) fn inset_lines(children: &mut [Fragment], starts: &[usize], around: &[Decoration], rtl: bool) {
    for (k, d) in around.iter().enumerate() {
        let Some(v) = d.inset else { continue };
        let mut spans = vec![(f32::INFINITY, f32::NEG_INFINITY); starts.len()];
        let ends = |i: usize| starts.get(i + 1).copied().unwrap_or(usize::MAX);
        for i in 0..starts.len() {
            let end = ends(i).min(children.len());
            each_run(&mut children[starts[i]..end], 0.0, k, &mut |x, w, _| spans[i] = (spans[i].0.min(x), spans[i].1.max(x + w)));
        }
        let full = |s: &(f32, f32)| s.1 > s.0;
        let total = spans.iter().filter(|s| full(s)).map(|s| s.1 - s.0).sum();
        let (first, last) = (spans.iter().position(full), spans.iter().rposition(full));
        for i in 0..starts.len() {
            let end = ends(i).min(children.len());
            let (a, b) = (d.alone || Some(i) == first, d.alone || Some(i) == last);
            let total = if d.alone { (spans[i].1 - spans[i].0).max(0.0) } else { total };
            inset(v, rtl, total, &mut children[starts[i]..end], k, if rtl { (b, a) } else { (a, b) });
        }
    }
    let mut widths = Vec::new();
    inset_boxes(children, around.len(), &mut widths, true);
    if !widths.is_empty() {
        inset_boxes(children, around.len(), &mut widths, false);
    }
    for (i, &from) in starts.iter().enumerate() {
        let to = starts.get(i + 1).copied().unwrap_or(usize::MAX).min(children.len());
        for k in 0..around.len() {
            connect(&mut children[from..to], k);
        }
    }
    connect_boxes(children, around.len());
}

/// Tells the runs with one line how long it is on both sides of them.
fn connect(runs: &mut [Fragment], k: usize) {
    let mut span = (f32::INFINITY, f32::NEG_INFINITY);
    let mut n = 0;
    each_run(runs, 0.0, k, &mut |x, w, d| {
        if d.look != LineLook::Solid && w + d.to > d.from {
            n += 1;
            span = (span.0.min(x + d.from), span.1.max(x + w + d.to));
        }
    });
    if n > 1 {
        each_run(runs, 0.0, k, &mut |x, w, d| (d.before, d.after) = (x + d.from - span.0, span.1 - x - w - d.to));
    }
}

fn connect_boxes(children: &mut [Fragment], k: usize) {
    for f in children {
        if matches!(f.kind, FragmentKind::Inline { .. }) {
            let own = f.style.text_decoration.any();
            if own {
                connect(&mut f.children, k);
            }
            connect_boxes(&mut f.children, k + own as usize);
        }
    }
}

type Widths = Vec<(*const ComputedStyle, f32)>;

/// The same for the inline boxes: first adds up their widths, then uses them.
fn inset_boxes(children: &mut [Fragment], k: usize, widths: &mut Widths, adding: bool) {
    for f in children {
        let FragmentKind::Inline { left, right, .. } = f.kind else { continue };
        let own = f.style.text_decoration.any();
        if let Some(v) = own.then(|| inset_of(&f.style)).flatten() {
            let key = std::rc::Rc::as_ptr(&f.style);
            let at = widths.iter().position(|w| w.0 == key);
            match (adding, at) {
                (true, Some(i)) => widths[i].1 += f.w,
                (true, None) => widths.push((key, f.w)),
                (false, Some(_)) if f.style.repeats_edges() => inset(v, f.style.text.rtl, f.w, &mut f.children, k, (left, right)),
                (false, Some(i)) => inset(v, f.style.text.rtl, widths[i].1, &mut f.children, k, (left, right)),
                _ => {}
            }
        }
        inset_boxes(&mut f.children, k + own as usize, widths, adding);
    }
}

/// Visits the runs that have the decoration.
fn each_run(children: &mut [Fragment], x: f32, k: usize, visit: &mut dyn FnMut(f32, f32, &mut Decoration)) {
    for c in children {
        let (x, w) = (x + c.x, c.w);
        match &mut c.kind {
            FragmentKind::Text(t) => {
                // Spaces that hang are not a part of the line.
                if let Some(d) = t.decorations.get_mut(k).filter(|_| w > 0.0) {
                    visit(x, w, d);
                }
            }
            FragmentKind::Inline { .. } => each_run(&mut c.children, x, k, visit),
            _ => {}
        }
    }
}
