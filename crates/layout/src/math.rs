//! Formulas: the layout of MathML (MathML Core §3).
//!
//! Every box of a formula has a baseline, and what is above and below it is
//! its margin box. Positions are counted from the start of the line, and are
//! turned over at the end where the direction is from right to left.

use crate::boxes::*;
use crate::operators::{is_wide, nature, Form, LARGE, MOVABLE, STRETCHY, SYMMETRIC};
use crate::*;
use rustybuzz::ttf_parser;
use rustium_css::hints::math_length;
use rustium_css::tokenizer::{tokenize, Token};
use rustium_css::values::Cursor;

/// What an element of MathML does with its children.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formula {
    Row,
    Fraction,
    /// With an index, if that is true.
    Root(bool),
    Space,
    Padded,
    /// Which of a script below and one above there are.
    Scripts([bool; 2]),
    Limits([bool; 2]),
    Many,
}

impl Formula {
    /// Elements that only have text are laid out differently.
    pub(crate) fn of(name: &str) -> Option<Formula> {
        Some(match name {
            "mi" | "mn" | "mo" | "ms" | "mtext" | "annotation" => return None,
            "mfrac" => Formula::Fraction,
            "msqrt" => Formula::Root(false),
            "mroot" => Formula::Root(true),
            "mspace" => Formula::Space,
            "mpadded" => Formula::Padded,
            "msub" => Formula::Scripts([true, false]),
            "msup" => Formula::Scripts([false, true]),
            "msubsup" => Formula::Scripts([true, true]),
            "munder" => Formula::Limits([true, false]),
            "mover" => Formula::Limits([false, true]),
            "munderover" => Formula::Limits([true, true]),
            "mmultiscripts" => Formula::Many,
            _ => Formula::Row,
        })
    }
}

/// How large an operator is to become: above and below the baseline, or wide.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Stretch {
    High(f32, f32),
    Wide(f32),
}

/// What others want to know about a box in a formula, besides its size.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Lean {
    /// How far its top leans over its end.
    italic: f32,
    /// Where accents go, counted from its start.
    accent: Option<f32>,
}

/// A child with its margins.
struct Item {
    f: Fragment,
    margin: [f32; 4],
    w: f32,
    ascent: f32,
    descent: f32,
    lean: Lean,
}

/// Children that have a place: from the start, and above the baseline.
#[derive(Default)]
struct Group {
    items: Vec<(Item, f32, f32)>,
    w: f32,
    ascent: f32,
    descent: f32,
    lean: Lean,
}

impl Group {
    /// Adds a child, making room for it above and below.
    fn put(&mut self, i: Item, x: f32, up: f32) {
        self.ascent = self.ascent.max(i.ascent + up);
        self.descent = self.descent.max(i.descent - up);
        self.items.push((i, x, up));
    }
}

/// An operator with all its properties.
struct Operator {
    core: BoxId,
    before: f32,
    after: f32,
    does: u8,
    wide: bool,
    /// Limits of its size: in pixels, or as parts of what it is.
    min: Option<(f32, bool)>,
    max: Option<(f32, bool)>,
}

impl Operator {
    fn is(&self, what: u8) -> bool {
        self.does & what != 0
    }
}

/// Something that is drawn between the children: how far it is from the start
/// and from the top, and its size.
enum Ink {
    Bar([f32; 4]),
    /// With the direction of the glyph, and where its baseline is.
    Sign(Stretched, f32, f32),
}

fn is_word(s: &ComputedStyle, name: &str, word: &str) -> bool {
    s.raw(name).and_then(|v| v.first()).is_some_and(|t| t.is_ident(word))
}
fn is_small(s: &ComputedStyle) -> bool {
    is_word(s, "math-style", "compact")
}
fn is_math(s: &ComputedStyle) -> bool {
    matches!(s.display, Display::Math | Display::InlineMath)
}

/// Tells the operators in a formula in which form they are, from the outside
/// in, as the form of `<msub><mo>` is about where the `<msub>` is.
pub(crate) fn forms(tree: &BoxTree, doc: &Document) -> HashMap<BoxId, Form> {
    let mut out = HashMap::default();
    let shapes = Shapes { tree, doc };
    for i in 0..tree.all().count() {
        let b = tree.get(BoxId(i as u32));
        // Boxes come after what is in them.
        if matches!(b.kind, BoxKind::Math(_)) {
            shapes.note(BoxId(i as u32), &mut out);
        }
    }
    out
}

/// Notes what the layout of formulas depends on besides styles, so that a
/// layout is not used again when that has changed.
pub(crate) fn note(tree: &mut BoxTree, doc: &Document) {
    use std::hash::{Hash, Hasher};
    for i in 0..tree.all().count() {
        let id = BoxId(i as u32);
        let Some(e) = tree.get(id).node.and_then(|n| doc.element(n)).filter(|e| e.ns == rustium_dom::Namespace::MathMl) else { continue };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        e.name.hash(&mut h);
        for a in e.attrs.iter().filter(|a| !matches!(a.name.as_str(), "id" | "class" | "style")) {
            (&a.name, &a.value).hash(&mut h);
        }
        tree.forms.get(&id).map(|f| *f as u8).hash(&mut h);
        tree.get_mut(id).said = h.finish();
    }
}

/// Looks at how formulas are put together.
struct Shapes<'a> {
    tree: &'a BoxTree,
    doc: &'a Document,
}

impl Shapes<'_> {
    fn name(&self, id: BoxId) -> &str {
        let e = self.tree.get(id).node.and_then(|n| self.doc.element(n));
        e.filter(|e| e.ns == rustium_dom::Namespace::MathMl).map_or("", |e| e.name.as_str())
    }
    fn kids(&self, id: BoxId) -> Vec<BoxId> {
        self.tree.get(id).children.iter().copied().filter(|&c| !self.tree.get(c).style.is_out_of_flow()).collect()
    }
    /// The `<mo>` that a box is about, if it is about one.
    fn core(&self, id: BoxId) -> Option<BoxId> {
        let b = self.tree.get(id);
        match b.kind {
            BoxKind::Math(Formula::Row | Formula::Padded) => {
                let mut found = None;
                for k in self.kids(id) {
                    if let Some(c) = self.core(k) {
                        if found.replace(c).is_some() {
                            return None;
                        }
                    } else if !self.is_space(k) {
                        return None;
                    }
                }
                found
            }
            BoxKind::Math(Formula::Fraction | Formula::Scripts(_) | Formula::Limits(_) | Formula::Many) => self.core(*self.kids(id).first()?),
            BoxKind::Math(_) => None,
            _ => (is_math(&b.style) && self.name(id) == "mo").then_some(id),
        }
    }
    fn is_space(&self, id: BoxId) -> bool {
        match self.tree.get(id).kind {
            BoxKind::Math(Formula::Space) => true,
            BoxKind::Math(Formula::Row | Formula::Padded) => self.kids(id).iter().all(|&k| self.is_space(k)),
            BoxKind::Math(_) => false,
            _ => is_math(&self.tree.get(id).style) && self.name(id) == "mtext",
        }
    }
    fn note(&self, id: BoxId, out: &mut HashMap<BoxId, Form>) {
        let BoxKind::Math(kind) = self.tree.get(id).kind else { return };
        let kids = self.kids(id);
        match kind {
            Formula::Row | Formula::Padded | Formula::Root(false) => {
                let real: Vec<BoxId> = kids.iter().copied().filter(|&k| !self.is_space(k)).collect();
                for &k in &real {
                    let Some(c) = self.core(k) else { continue };
                    let form = match () {
                        _ if real.len() < 2 => Form::Infix,
                        _ if k == real[0] => Form::Prefix,
                        _ if k == real[real.len() - 1] => Form::Postfix,
                        _ => Form::Infix,
                    };
                    // Those further out come later, and know better.
                    if real.len() > 1 || !out.contains_key(&c) {
                        out.insert(c, form);
                    }
                }
            }
            Formula::Scripts(_) | Formula::Limits(_) | Formula::Many => {
                for &k in kids.iter().skip(1) {
                    if let Some(c) = self.core(k) {
                        out.insert(c, Form::Postfix);
                    }
                }
            }
            _ => {}
        }
    }
}

impl Layouter<'_> {
    fn shapes_of(&self) -> Shapes<'_> {
        Shapes { tree: self.tree, doc: self.doc }
    }
    fn math_attr(&self, id: BoxId, name: &str) -> Option<&str> {
        let e = self.doc.element(self.tree.get(id).node?)?;
        e.attr(name)
    }
    /// A length of an attribute: in pixels, or as a part of something.
    fn math_size(&mut self, id: BoxId, name: &str) -> Option<(f32, bool)> {
        let v = self.math_attr(id, name)?.trim().to_string();
        let part = math_length(&v)?;
        let t = tokenize(&v);
        if let [Token::Percentage(p)] = t[..] {
            return Some((p / 100.0, part));
        }
        let s = self.style(id).clone();
        let units = {
            let (width, height) = self.window;
            let viewport = rustium_css::Viewport { width, height, ..Default::default() };
            let rem = self.doc.document_element().and_then(|n| self.styles.get(n)).map_or(16.0, |s| s.text.font_size);
            rustium_css::values::Units { em: s.text.font_size, font: self.fonts.unit_sizes(&s.text), rem, line_height: self.line_height(&s), viewport, ..Default::default() }
        };
        Cursor::new(&t, units).length().map(|l| (l, false))
    }
    /// The same for those that cannot be relative.
    fn math_px(&mut self, id: BoxId, name: &str) -> Option<f32> {
        self.math_size(id, name).filter(|l| !l.1).map(|l| l.0)
    }
    fn math_flag(&self, id: BoxId, name: &str) -> Option<bool> {
        let v = self.math_attr(id, name)?;
        if v.eq_ignore_ascii_case("true") { Some(true) } else { v.eq_ignore_ascii_case("false").then_some(false) }
    }

    /// The operator that a box is about.
    fn operator(&mut self, id: BoxId) -> Option<Operator> {
        let core = self.shapes_of().core(id)?;
        let text: String = self.math_text(core).unwrap_or_default();
        let text = text.trim_matches([' ', '\t', '\n', '\r']);
        let said = self.math_attr(core, "form").and_then(|f| match f.to_ascii_lowercase().as_str() {
            "infix" => Some(Form::Infix),
            "prefix" => Some(Form::Prefix),
            "postfix" => Some(Form::Postfix),
            _ => None,
        });
        let form = said.or_else(|| self.tree.forms.get(&core).copied()).unwrap_or(Form::Infix);
        let (before, after, mut does) = nature(text, form, said.is_some());
        for (name, what) in [("stretchy", STRETCHY), ("symmetric", SYMMETRIC), ("largeop", LARGE), ("movablelimits", MOVABLE)] {
            match self.math_flag(core, name) {
                Some(true) => does |= what,
                Some(false) => does &= !what,
                None => {}
            }
        }
        let em = self.style(core).text.font_size;
        let mut space = |name: &str, n: u8| {
            let usual = n as f32 / 18.0 * em;
            self.math_size(core, name).map_or(usual, |(l, part)| if part { l * usual } else { l })
        };
        let (before, after) = (space("lspace", before), space("rspace", after));
        let mut l = text.chars();
        let wide = matches!((l.next(), l.next()), (Some(c), None) if is_wide(c));
        let (min, max) = (self.math_size(core, "minsize"), self.math_size(core, "maxsize"));
        Some(Operator { core, before, after, does, wide, min, max })
    }
    /// What a box says if there is nothing but text in it.
    fn math_text(&self, id: BoxId) -> Option<String> {
        let mut out = String::new();
        for &k in &self.tree.get(id).children {
            match &self.tree.get(k).kind {
                BoxKind::Text(t) => out.push_str(t),
                _ => return None,
            }
        }
        Some(out)
    }

    fn math_item(&mut self, id: BoxId, cw: f32, stretch: Option<Stretch>) -> Item {
        let c = Constraint::new(cw, None, Width::Shrink(f32::INFINITY));
        let f = if stretch.is_some() {
            self.stretch = stretch;
            self.given(None, None, |this| this.layout_here(id, c))
        } else {
            self.layout(id, c)
        };
        let m = f.margin;
        let mut top = f.first_baseline.unwrap_or(f.h);
        // The middle of a matrix is where bars of fractions are.
        if self.tree.get(id).kind == BoxKind::Table && self.shapes_of().name(id) == "mtable" {
            let axis = self.fonts.math_constants(&self.style(id).text).axis_height;
            top = f.h / 2.0 + axis;
        }
        // What boxes want to have is asked for before operators are stretched.
        let wants = self.preferring.then(|| {
            self.preferring = false;
            let w = self.intrinsic(id).1;
            self.preferring = true;
            w
        });
        Item { w: wants.unwrap_or(f.w) + m[LEFT] + m[RIGHT], ascent: top + m[TOP], descent: f.h - top + m[BOTTOM], margin: m, lean: f.lean.as_ref().map_or(Lean::default(), |l| **l), f }
    }

    /// Children side by side.
    fn math_row(&mut self, kids: &[BoxId], cw: f32, stretch: Option<Stretch>, spaced: bool) -> Group {
        let mut ops: Vec<Option<Operator>> = kids.iter().map(|&k| self.operator(k)).collect();
        let grows = |o: &Option<Operator>| o.as_ref().is_some_and(|o| o.is(STRETCHY) && !o.wide);
        let mut done: Vec<Option<Item>> = kids.iter().map(|_| None).collect();
        if stretch.is_some() {
            for (i, &k) in kids.iter().enumerate() {
                done[i] = Some(self.math_item(k, cw, stretch.filter(|_| ops[i].is_some())));
            }
        } else {
            let all = ops.iter().all(grows);
            let (mut up, mut down) = (0.0f32, 0.0f32);
            let mut seen = false;
            for (i, &k) in kids.iter().enumerate() {
                if all || !grows(&ops[i]) {
                    let item = self.math_item(k, cw, all.then_some(Stretch::High(0.0, 0.0)));
                    (up, down) = if seen { (up.max(item.ascent), down.max(item.descent)) } else { (item.ascent, item.descent) };
                    seen = true;
                    done[i] = Some(item);
                }
            }
            for (i, &k) in kids.iter().enumerate() {
                if grows(&ops[i]) {
                    done[i] = Some(self.math_item(k, cw, Some(Stretch::High(up, down))));
                }
            }
        }
        let mut g = Group { ascent: f32::MIN, descent: f32::MIN, ..Group::default() };
        let mut x = 0.0;
        for (item, op) in done.into_iter().flatten().zip(ops.iter_mut()) {
            let (before, after) = op.as_ref().filter(|_| spaced).map_or((0.0, 0.0), |o| (o.before, o.after));
            x += before;
            let w = item.w;
            g.put(item, x, 0.0);
            x += w + after;
        }
        if g.items.is_empty() {
            (g.ascent, g.descent) = (0.0, 0.0);
        }
        g.w = x;
        g
    }

    /// Lays out what is in a box of a formula. Returns that, and what is drawn
    /// besides it.
    fn math_contents(&mut self, id: BoxId, kind: Formula, cw: f32, stretch: Option<Stretch>, kids: &[BoxId]) -> (Group, Vec<Ink>) {
        let s = self.style(id).clone();
        let n = kids.len();
        let small = is_small(&s);
        let k = match kind {
            Formula::Row | Formula::Space => None,
            _ => Some(self.fonts.math_constants(&s.text)),
        };
        let row = |this: &mut Self| {
            let spaced = this.tree.get(id).node.is_none() || this.shapes_of().name(id) == "math" || this.shapes_of().core(id).is_none();
            (this.math_row(kids, cw, stretch, spaced), Vec::new())
        };
        let Some(k) = k else {
            return if kind == Formula::Space { (Group { ascent: self.math_px(id, "height").unwrap_or(0.0).max(0.0), ..Group::default() }, Vec::new()) } else { row(self) };
        };
        match kind {
            Formula::Fraction if n == 2 => {
                let top = self.math_item(kids[0], cw, stretch);
                let low = self.math_item(kids[1], cw, None);
                let usual = k.fraction_rule_thickness;
                let line = self.math_size(id, "linethickness").map_or(usual, |(l, part)| if part { l * usual } else { l }).max(0.0);
                let axis = k.axis_height;
                let (up, down);
                if line > 0.0 {
                    let (a, b, c, d) = if small {
                        (k.fraction_numerator_shift_up, k.fraction_numerator_gap_min, k.fraction_denominator_shift_down, k.fraction_denominator_gap_min)
                    } else {
                        (k.fraction_numerator_display_style_shift_up, k.fraction_num_display_style_gap_min, k.fraction_denominator_display_style_shift_down, k.fraction_denom_display_style_gap_min)
                    };
                    up = a.max(axis + line / 2.0 + b + top.descent);
                    down = c.max(line / 2.0 + d + low.ascent - axis);
                } else {
                    let (a, b, least) = if small {
                        (k.stack_top_shift_up, k.stack_bottom_shift_down, k.stack_gap_min)
                    } else {
                        (k.stack_top_display_style_shift_up, k.stack_bottom_display_style_shift_down, k.stack_display_style_gap_min)
                    };
                    let more = (least - (b - low.ascent) - (a - top.descent)).max(0.0);
                    (up, down) = (a + more / 2.0, b + more / 2.0);
                }
                let w = top.w.max(low.w);
                let mut g = Group { w, ..Group::default() };
                if line > 0.0 {
                    (g.ascent, g.descent) = (axis + line / 2.0, line / 2.0 - axis);
                }
                g.descent = g.descent.max(0.0);
                let (a, b) = ((w - top.w) / 2.0, (w - low.w) / 2.0);
                g.put(top, a, up);
                g.put(low, b, -down);
                let y = g.ascent - axis - line / 2.0;
                let ink = if line > 0.0 { vec![Ink::Bar([f32::NAN, y, 0.0, line])] } else { Vec::new() };
                (g, ink)
            }
            Formula::Root(index) if !index || n == 2 => {
                let mut base = self.math_row(if index { &kids[..1] } else { kids }, cw, None, !index);
                let gap = if small { k.radical_vertical_gap } else { k.radical_display_style_vertical_gap };
                let (rule, extra) = (k.radical_rule_thickness, k.radical_extra_ascender);
                let target = rule + gap + base.ascent + base.descent;
                let mut sign = self.fonts.math_sign('\u{221a}', &s.text, target);
                (sign.ascent, sign.descent) = (up_to(sign.ascent), (sign.descent + 0.5).floor());
                if self.preferring {
                    if let Some(g) = sign.glyphs.first() {
                        sign.width = self.fonts.widest_of('\u{221a}', &s.text, g);
                    }
                }
                let ascent = base.ascent.max(base.ascent + gap + rule + extra);
                let descent = base.descent.max(sign.ascent + sign.descent + extra - ascent);
                let mut start = 0.0;
                let mut g = Group { ascent, descent, ..Group::default() };
                let mut ink = Vec::new();
                if index {
                    let i = self.math_item(kids[1], cw, None);
                    let before = k.radical_kern_before_degree.max(0.0);
                    start = before + i.w + k.radical_kern_after_degree.max(-i.w);
                    let up = k.radical_degree_bottom_raise_percent * (ascent + descent - extra) - descent + i.descent;
                    g.put(i, before, up);
                }
                let w = sign.width;
                let y = g.ascent - ascent + extra;
                ink.push(Ink::Bar([start + w, y, base.w, rule]));
                let down = y + sign.ascent;
                ink.push(Ink::Sign(sign, start, down));
                for (i, x, up) in base.items.drain(..) {
                    g.items.push((i, start + w + x, up));
                }
                g.w = start + w + base.w;
                (g, ink)
            }
            Formula::Padded => {
                let spaced = self.shapes_of().core(id).is_none();
                let mut g = self.math_row(kids, cw, stretch, spaced);
                let mut px = |name: &str| self.math_px(id, name);
                let (over, up) = (px("lspace").unwrap_or(0.0).max(0.0), px("voffset").unwrap_or(0.0));
                let (ascent, descent) = (px("height").map_or(g.ascent, |v| v.max(0.0)), px("depth").map_or(g.descent, |v| v.max(0.0)));
                for i in &mut g.items {
                    i.1 += over;
                    i.2 += up;
                }
                (g.ascent, g.descent) = (ascent, descent);
                (g, Vec::new())
            }
            Formula::Scripts(has) if n == 1 + has[0] as usize + has[1] as usize => (self.math_scripts(id, kids, has, cw, stretch, &k), Vec::new()),
            Formula::Limits(has) if n == 1 + has[0] as usize + has[1] as usize => {
                let op = self.operator(kids[0]);
                if small && op.as_ref().is_some_and(|o| o.is(MOVABLE)) {
                    return (self.math_scripts(id, kids, has, cw, stretch, &k), Vec::new());
                }
                (self.math_limits(id, kids, has, cw, stretch, &k, op), Vec::new())
            }
            Formula::Many => {
                let split = kids.iter().position(|&c| self.shapes_of().name(c) == "mprescripts");
                let (after, before) = kids.split_at(split.unwrap_or(n));
                let before = before.get(1..).unwrap_or_default();
                let more = before.iter().any(|&c| self.shapes_of().name(c) == "mprescripts");
                if after.len() % 2 == 0 || before.len() % 2 == 1 || more {
                    return row(self);
                }
                (self.math_pairs(id, after, split.map(|i| kids[i]), before, [true; 2], cw, stretch, &k), Vec::new())
            }
            _ => row(self),
        }
    }

    fn math_scripts(&mut self, id: BoxId, kids: &[BoxId], has: [bool; 2], cw: f32, stretch: Option<Stretch>, k: &MathConstants) -> Group {
        self.math_pairs(id, kids, None, &[], has, cw, stretch, k)
    }

    /// A base with pairs of scripts after and before it.
    #[allow(clippy::too_many_arguments)]
    fn math_pairs(&mut self, id: BoxId, kids: &[BoxId], split: Option<BoxId>, before: &[BoxId], has: [bool; 2], cw: f32, stretch: Option<Stretch>, k: &MathConstants) -> Group {
        let cramped = is_word(self.style(id), "math-shift", "compact");
        let large = self.operator(kids[0]).is_some_and(|o| o.is(LARGE));
        let base = self.math_item(kids[0], cw, stretch);
        let low_back = if large { base.lean.italic } else { 0.0 };
        let step = has[0] as usize + has[1] as usize;
        let pairs = |this: &mut Self, l: &[BoxId]| -> Vec<[Option<Item>; 2]> {
            l.chunks(step.max(1))
                .map(|p| {
                    let mut p = p.iter().map(|&c| this.math_item(c, cw, None));
                    [if has[0] { p.next() } else { None }, if has[1] { p.next() } else { None }]
                })
                .collect()
        };
        let (post, pre) = (pairs(self, &kids[1..]), pairs(self, before));
        // All pairs are as far up and down as the one that needs it most.
        let (mut down, mut up) = (0.0f32, 0.0f32);
        for p in post.iter().chain(&pre) {
            let mut d = p[0].as_ref().map_or(0.0, |i| k.subscript_shift_down.max(i.ascent - k.subscript_top_max).max(k.subscript_baseline_drop_min + base.descent));
            let shift = if cramped { k.superscript_shift_up_cramped } else { k.superscript_shift_up };
            let mut u = p[1].as_ref().map_or(0.0, |i| shift.max(k.superscript_bottom_min + i.descent).max(base.ascent - k.superscript_baseline_drop_max));
            if let [Some(low), Some(high)] = p {
                let gap = |d: f32, u: f32| d - low.ascent + u - high.descent;
                if gap(d, u) < k.sub_superscript_gap_min {
                    let more = k.superscript_bottom_max_with_subscript - (u - high.descent);
                    if more > 0.0 {
                        u += more.min(k.sub_superscript_gap_min - gap(d, u));
                    }
                    d += (k.sub_superscript_gap_min - gap(d, u)).max(0.0);
                }
            }
            (down, up) = (down.max(d), up.max(u));
        }
        let mut g = Group { ascent: base.ascent, descent: base.descent, ..Group::default() };
        let mut x = 0.0;
        let width = |p: &[Option<Item>; 2]| p.iter().flatten().map(|i| i.w).fold(0.0, f32::max);
        for p in pre {
            x += k.space_after_script;
            let w = width(&p);
            for (i, up) in p.into_iter().zip([-down, up]) {
                if let Some(i) = i {
                    let at = x + w - i.w;
                    g.put(i, at, up);
                }
            }
            x += w;
        }
        let w = base.w;
        g.put(base, x, 0.0);
        if let Some(s) = split {
            let i = self.math_item(s, cw, None);
            g.put(i, x, 0.0);
        }
        x += w;
        g.w = x;
        for p in post {
            let mut end = x;
            for (i, (up, lean)) in p.into_iter().zip([(-down, -low_back), (up, 0.0)]) {
                if let Some(i) = i {
                    end = end.max(x + lean + i.w);
                    g.put(i, x + lean, up);
                }
            }
            x = end + k.space_after_script;
            g.w = x;
        }
        g
    }

    /// A base with something below and above it.
    #[allow(clippy::too_many_arguments)]
    fn math_limits(&mut self, id: BoxId, kids: &[BoxId], has: [bool; 2], cw: f32, stretch: Option<Stretch>, k: &MathConstants, op: Option<Operator>) -> Group {
        let ops: Vec<Option<Operator>> = kids.iter().map(|&c| self.operator(c)).collect();
        let grows = |i: usize| ops[i].as_ref().is_some_and(|o| o.is(STRETCHY) && o.wide);
        let mut done: Vec<Option<Item>> = kids.iter().map(|_| None).collect();
        if stretch.is_some() {
            done[0] = Some(self.math_item(kids[0], cw, stretch));
        }
        let rest: Vec<usize> = (0..kids.len()).filter(|&i| done[i].is_none()).collect();
        let all = rest.iter().all(|&i| grows(i));
        for &i in rest.iter().filter(|&&i| all || !grows(i)) {
            done[i] = Some(self.math_item(kids[i], cw, all.then_some(Stretch::Wide(0.0))));
        }
        let most = done.iter().flatten().map(|i| i.w).fold(0.0, f32::max);
        for &i in rest.iter().filter(|&&i| grows(i)) {
            done[i] = Some(self.math_item(kids[i], cw, Some(Stretch::Wide(most))));
        }
        let mut l = done.into_iter().flatten();
        let base = l.next().expect("there is always a base");
        let low = if has[0] { l.next() } else { None };
        let high = if has[1] { l.next() } else { None };
        let large = op.as_ref().is_some_and(|o| o.is(LARGE));
        let wide = op.as_ref().is_some_and(|o| o.is(STRETCHY) && o.wide);
        let lean = if large { base.lean.italic / 2.0 } else { 0.0 };
        let accent = high.as_ref().map(|i| i.lean.accent.unwrap_or(i.w / 2.0));
        // Counted from the middle of the base.
        let (mut from, mut to) = (-base.w / 2.0, base.w / 2.0);
        if let Some(i) = &low {
            (from, to) = (from.min(-i.w / 2.0 - lean), to.max(i.w / 2.0 - lean));
        }
        if let (Some(i), Some(a)) = (&high, accent) {
            (from, to) = (from.min(-a + lean), to.max(i.w - a + lean));
        }
        let mut g = Group { w: to - from, ascent: base.ascent, descent: base.descent, ..Group::default() };
        let (ascent, descent) = (base.ascent, base.descent);
        let x = -from - base.w / 2.0;
        g.put(base, x, 0.0);
        if let Some(i) = low {
            let (shift, extra) = if large {
                (k.lower_limit_baseline_drop_min.max(k.lower_limit_gap_min + i.ascent), 0.0)
            } else if wide {
                (k.stretch_stack_bottom_shift_down.max(k.stretch_stack_gap_below_min + i.ascent), 0.0)
            } else {
                let gap = if self.math_flag(id, "accentunder") == Some(true) { 0.0 } else { k.underbar_vertical_gap };
                (gap + i.ascent, k.underbar_extra_descender)
            };
            let (x, end) = (-from - i.w / 2.0 - lean, i.descent + extra);
            g.put(i, x, -(descent + shift));
            g.descent = g.descent.max(descent + shift + end);
        }
        if let (Some(i), Some(a)) = (high, accent) {
            let (shift, extra) = if large {
                (k.upper_limit_baseline_rise_min.max(k.upper_limit_gap_min + i.descent), 0.0)
            } else if wide {
                (k.stretch_stack_top_shift_up.max(k.stretch_stack_gap_above_min + i.descent), 0.0)
            } else {
                let gap = if self.math_flag(id, "accent") == Some(true) { (k.accent_base_height - ascent).max(0.0) } else { k.overbar_vertical_gap };
                (gap + i.descent, k.overbar_extra_ascender)
            };
            let (x, end) = (-from - a + lean, i.ascent + extra);
            g.put(i, x, ascent + shift);
            g.ascent = g.ascent.max(ascent + shift + end);
        }
        g
    }

    /// Lays out a box of a formula that has others in it.
    pub(crate) fn layout_math(&mut self, id: BoxId, kind: Formula, c: &Constraint, e: &Edges, stretch: Option<Stretch>) -> Fragment {
        let s = self.style(id).clone();
        let mut out = Contents::default();
        let kids = self.ordered_items(id, &mut out);
        let free = |z: &Size| matches!(z, Size::Auto);
        let simple = matches!(c.width, Width::Shrink(_)) && s.width == Size::Auto && free(&s.min_width) && free(&s.max_width) && s.aspect_ratio.is_none() && !s.containment().width;
        let w = if simple { self.intrinsic(id).1 } else { self.used_width(id, c, e) };
        let preferring = std::mem::replace(&mut self.preferring, false);
        let (mut g, ink) = self.math_contents(id, kind, 0.0, stretch, &kids);
        self.preferring = preferring;
        let cw = (w - e.bp_h()).max(0.0);
        // It is in the middle of what is left.
        let over = if matches!(kind, Formula::Space) { 0.0 } else if matches!(kind, Formula::Padded | Formula::Root(_) | Formula::Scripts(_) | Formula::Many) || kind == Formula::Row && self.tree.get(id).node.is_some() && self.shapes_of().name(id) != "math" { 0.0 } else if matches!(kind, Formula::Row) { ((cw - g.w) / 2.0).max(0.0) } else { (cw - g.w) / 2.0 };
        let rtl = s.text.rtl;
        let turn = |x: f32, w: f32| if rtl { cw - x - w } else { x };
        for i in ink {
            let f = match i {
                Ink::Bar([x, y, w, h]) => {
                    let (x, w) = if x.is_nan() { (0.0, cw) } else { (x + over, w) };
                    let mut s = ComputedStyle::inherit_from(&s);
                    s.background_color = Some(s.text.color);
                    Fragment { x: turn(x, w), y, ..Fragment::new(Rc::new(s), None, w, h) }
                }
                Ink::Sign(sign, x, y) => {
                    let s = ComputedStyle::inherit_from(&s);
                    let (w, h) = (sign.width, sign.ascent + sign.descent);
                    let run = TextRun { glyphs: (&sign.glyphs[..]).into(), rtl, font_size: s.text.font_size, ink: w, baseline: sign.ascent, decorations: Vec::new(), marks: None };
                    Fragment { x: turn(x + over, w), y: y - sign.ascent, kind: FragmentKind::Text(run), ..Fragment::new(Rc::new(s), None, w, h) }
                }
            };
            out.children.push(f);
        }
        let mut lean = g.lean;
        lean.accent = None;
        for (mut i, x, up) in g.items.drain(..) {
            i.f.x = turn(x + over, i.w) + i.margin[LEFT];
            i.f.y = g.ascent - up - i.ascent + i.margin[TOP];
            out.push(i.f, cw, None);
        }
        out.height = (g.ascent + g.descent).max(0.0);
        (out.first_baseline, out.last_baseline) = (Some(g.ascent), Some(g.ascent));
        let h = self.definite_height(id, c, e, w);
        let mut f = self.finish(id, w, h, out, c, e);
        f.lean = Some(Box::new(lean));
        f
    }

    /// The width that a box of a formula wants to have.
    pub(crate) fn math_intrinsic(&mut self, id: BoxId) -> f32 {
        let kids = self.shapes_of().kids(id);
        match self.tree.get(id).kind {
            BoxKind::Math(Formula::Space) => self.math_px(id, "width").unwrap_or(0.0).max(0.0),
            BoxKind::Math(kind) => {
                let preferring = std::mem::replace(&mut self.preferring, true);
                let mut w = self.math_contents(id, kind, 0.0, None, &kids).0.w;
                self.preferring = preferring;
                if kind == Formula::Padded {
                    w = self.math_px(id, "width").map_or(w, |w| w.max(0.0));
                }
                w
            }
            _ => {
                let Some((_, t)) = self.math_token(id, None) else { return self.inline_intrinsic(id).1 };
                t.preferred
            }
        }
    }

    /// Whether a box is a piece of text in a formula, and nothing else.
    pub(crate) fn is_math_token(&self, id: BoxId) -> bool {
        let b = self.tree.get(id);
        is_math(&b.style) && matches!(b.kind, BoxKind::InlineContainer | BoxKind::BlockContainer) && b.marker.is_none() && b.children.iter().all(|&k| matches!(self.tree.get(k).kind, BoxKind::Text(_)))
    }

    /// Lays out text in a formula. Its box is as high as what is seen of it.
    fn math_token(&mut self, id: BoxId, stretch: Option<Stretch>) -> Option<(Contents, Token1)> {
        let s = self.style(id).clone();
        let mut out = self.block_root_contents(id, 1e7, None);
        let mut t = Token1::default();
        let mut runs: Vec<&mut Fragment> = out.children.iter_mut().collect();
        if runs.iter().any(|f| !matches!(f.kind, FragmentKind::Text(_))) {
            return None;
        }
        let at = |f: &Fragment| if let FragmentKind::Text(r) = &f.kind { f.y + r.baseline } else { 0.0 };
        let line = runs.first().map_or(0.0, |f| at(f));
        if runs.iter().any(|f| (at(f) - line).abs() > 0.5) {
            return None;
        }
        let (mut from, mut to) = (f32::MAX, f32::MIN);
        let (mut up, mut down) = (f32::MIN, f32::MIN);
        let mut only = None;
        let mut count = 0;
        for f in &runs {
            let FragmentKind::Text(r) = &f.kind else { continue };
            (from, to) = (from.min(f.x), to.max(f.x + f.w));
            for g in r.glyphs.iter() {
                count += 1;
                only = Some(g);
                if let Some((a, d)) = self.fonts.glyph_ink(g.face, g.id, g.size) {
                    (up, down) = (up.max(up_to(a - g.y)), down.max((d + g.y).round()));
                }
            }
        }
        if up == f32::MIN {
            (up, down) = (0.0, 0.0);
        }
        let width = if from <= to { to - from } else { 0.0 };
        (t.width, t.preferred, t.ascent, t.descent) = (width, width, up, down);
        let one = only.filter(|_| count == 1);
        if let Some(g) = &one {
            let (italic, accent) = self.fonts.glyph_lean(g.face, g.id, g.size);
            t.lean = Lean { italic, accent };
        }
        let mut sign = None;
        if let Some(g) = one.filter(|_| self.shapes_of().name(id) == "mo") {
            sign = self.math_operator(id, &g, &s, stretch, &mut t);
        }
        for f in &mut runs {
            f.x -= from;
            let base = t.ascent;
            if let (Some(g), FragmentKind::Text(r)) = (sign.take(), &mut f.kind) {
                r.glyphs = (&g[..]).into();
                (f.w, r.ink) = (t.width, t.width);
            }
            f.y += base - line;
        }
        out.height = (t.ascent + t.descent).max(0.0);
        (out.first_baseline, out.last_baseline) = (Some(t.ascent), Some(t.ascent));
        Some((out, t))
    }

    /// The glyphs of an operator that is larger than usual.
    fn math_operator(&mut self, id: BoxId, g: &Glyph, s: &ComputedStyle, stretch: Option<Stretch>, t: &mut Token1) -> Option<Vec<Glyph>> {
        let op = self.operator(id)?;
        debug_assert!(op.core == id);
        let axis = |this: &mut Self| this.fonts.math_constants(&s.text).axis_height;
        let mut sign = if op.is(STRETCHY) && self.fonts.can_stretch(&s.text, g, !op.wide) {
            if op.wide {
                let Some(Stretch::Wide(w)) = stretch else { return None };
                self.fonts.stretched(g, false, w)?
            } else {
                t.preferred = self.fonts.widest(g);
                let Some(Stretch::High(mut up, mut down)) = stretch else { return None };
                let axis = axis(self);
                if op.is(SYMMETRIC) {
                    let half = (up - axis).max(down + axis);
                    (up, down) = (half + axis, half - axis);
                }
                let own = self.fonts.glyph_ink(g.face, g.id, g.size).map_or(0.0, |i| i.0 + i.1);
                let size = |l: Option<(f32, bool)>| l.map(|(v, part)| if part { v * own } else { v });
                let least = size(op.min).unwrap_or(own).max(0.0);
                let most = size(op.max).unwrap_or(f32::INFINITY).max(least);
                let all = up + down;
                let fit = |to: f32| {
                    let up = (up - axis).max(0.0) * to / all + axis;
                    (up, to - up)
                };
                if all <= 0.0 {
                    up = least / 2.0 + axis;
                    down = least - up;
                } else if all < least {
                    (up, down) = fit(least);
                } else if most < all {
                    (up, down) = fit(most);
                }
                let mut z = self.fonts.stretched(g, true, up + down)?;
                z.lower(((z.ascent - z.descent) - (up - down)) / 2.0);
                z
            }
        } else if op.is(LARGE) && !is_small(s) && self.fonts.can_stretch(&s.text, g, true) {
            let least = self.fonts.math_constants(&s.text).display_operator_min_height;
            let mut z = self.fonts.stretched(g, true, least)?;
            if op.is(SYMMETRIC) {
                let axis = axis(self);
                z.lower((z.ascent - z.descent) / 2.0 - axis);
            }
            z
        } else {
            return None;
        };
        (t.width, t.ascent, t.descent) = (sign.width, up_to(sign.ascent), (sign.descent + 0.5).floor());
        if !op.is(STRETCHY) {
            t.preferred = t.width;
        } else if op.wide {
            // Its box stays as wide as it was.
            t.width = t.preferred;
            sign.glyphs.iter_mut().for_each(|x| x.x += (t.width - sign.width) / 2.0);
        } else {
            t.width = t.preferred;
        }
        t.lean = Lean { italic: sign.italic, accent: None };
        sign.glyphs.iter_mut().for_each(|x| x.at = g.at);
        Some(sign.glyphs)
    }

    pub(crate) fn layout_token(&mut self, id: BoxId, c: &Constraint, e: &Edges, stretch: Option<Stretch>) -> Option<Fragment> {
        let s = self.style(id).clone();
        let (mut out, t) = self.math_token(id, stretch)?;
        let free = |z: &Size| matches!(z, Size::Auto);
        let simple = matches!(c.width, Width::Shrink(_)) && s.width == Size::Auto && free(&s.min_width) && free(&s.max_width) && s.aspect_ratio.is_none() && !s.containment().width;
        let w = if simple { t.width + e.bp_h() } else { self.used_width(id, c, e) };
        let cw = (w - e.bp_h()).max(0.0);
        if s.text.rtl {
            out.children.iter_mut().for_each(|f| f.x += cw - t.width);
        }
        let h = self.definite_height(id, c, e, w);
        let mut f = self.finish(id, w, h, out, c, e);
        f.lean = Some(Box::new(t.lean));
        Some(f)
    }
}

/// Whole pixels, where halves count for less.
fn up_to(v: f32) -> f32 {
    (v - 0.53).ceil()
}

/// The measures of text in a formula.
#[derive(Default)]
struct Token1 {
    width: f32,
    preferred: f32,
    ascent: f32,
    descent: f32,
    lean: Lean,
}

/// A glyph that was replaced or put together from others to be larger.
#[derive(Clone, Debug, Default)]
pub(crate) struct Stretched {
    pub glyphs: Vec<Glyph>,
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
    pub italic: f32,
}

impl Stretched {
    fn lower(&mut self, by: f32) {
        self.glyphs.iter_mut().for_each(|g| g.y += by);
        self.ascent -= by;
        self.descent += by;
    }
}

macro_rules! constants {
    ($($field:ident $(= $usual:expr)?),* $(,)?) => {
        /// The measures of a font for formulas, in pixels (MathML Core §5.1).
        #[derive(Clone, Debug, Default)]
        pub(crate) struct MathConstants {
            $(pub $field: f32,)*
            pub display_operator_min_height: f32,
            pub radical_degree_bottom_raise_percent: f32,
        }
        impl FontContext {
            pub(crate) fn math_constants(&mut self, s: &rustium_css::style::TextStyle) -> Rc<MathConstants> {
                let Some(f) = self.primary_face(s) else { return Rc::default() };
                let key = (f, s.font_size.to_bits());
                if let Some(c) = self.math.get(&key) {
                    return c.clone();
                }
                let (face, k) = self.math_face(f, s.font_size);
                let t = face.tables().math.and_then(|m| m.constants);
                #[allow(non_snake_case)]
                let (EM, X) = (face.units_per_em() as f32, face.x_height().unwrap_or(0) as f32);
                let line = face.underline_metrics().map_or(0.0, |u| u.thickness as f32);
                let low = face.subscript_metrics().map_or(0.0, |u| u.y_offset as f32);
                let high = face.superscript_metrics().map_or(0.0, |u| u.y_offset as f32);
                let _ = (EM, X, line, low, high);
                let out = MathConstants {
                    $($field: t.map_or_else(|| {
                        #[allow(unused_mut, unused_assignments)]
                        let mut v = 0.0;
                        $(let usual: fn([f32; 5]) -> f32 = $usual; v = usual([EM, X, line, low, high]);)?
                        v
                    }, |t| t.$field().value as f32) * k,)*
                    display_operator_min_height: t.map_or(0.0, |t| {
                        // Cambria Math has it the other way round.
                        t.display_operator_min_height().max(t.delimited_sub_formula_min_height()) as f32
                    }) * k,
                    radical_degree_bottom_raise_percent: t.map_or(0.6, |t| (t.radical_degree_bottom_raise_percent() as f32 * 0.64).floor() / 64.0),
                };
                let out = Rc::new(out);
                self.math.insert(key, out.clone());
                out
            }
        }
    };
}

constants! {
    axis_height = |v| v[1] / 2.0,
    accent_base_height = |v| v[1],
    subscript_shift_down = |v| v[3],
    subscript_top_max = |v| v[1] * 0.8,
    subscript_baseline_drop_min,
    superscript_shift_up = |v| v[4],
    superscript_shift_up_cramped,
    superscript_bottom_min = |v| v[1] / 4.0,
    superscript_baseline_drop_max,
    sub_superscript_gap_min = |v| v[2] * 4.0,
    superscript_bottom_max_with_subscript = |v| v[1] * 0.8,
    space_after_script = |v| v[0] / 24.0,
    upper_limit_gap_min,
    upper_limit_baseline_rise_min,
    lower_limit_gap_min,
    lower_limit_baseline_drop_min,
    stack_top_shift_up,
    stack_top_display_style_shift_up,
    stack_bottom_shift_down,
    stack_bottom_display_style_shift_down,
    stack_gap_min = |v| v[2] * 3.0,
    stack_display_style_gap_min = |v| v[2] * 7.0,
    stretch_stack_top_shift_up,
    stretch_stack_bottom_shift_down,
    stretch_stack_gap_above_min,
    stretch_stack_gap_below_min,
    fraction_numerator_shift_up,
    fraction_numerator_display_style_shift_up,
    fraction_denominator_shift_down,
    fraction_denominator_display_style_shift_down,
    fraction_numerator_gap_min = |v| v[2],
    fraction_num_display_style_gap_min = |v| v[2] * 3.0,
    fraction_rule_thickness = |v| v[2],
    fraction_denominator_gap_min = |v| v[2],
    fraction_denom_display_style_gap_min = |v| v[2] * 3.0,
    overbar_vertical_gap = |v| v[2] * 3.0,
    overbar_extra_ascender = |v| v[2],
    underbar_vertical_gap = |v| v[2] * 3.0,
    underbar_extra_descender = |v| v[2],
    radical_vertical_gap = |v| v[2] * 1.25,
    radical_display_style_vertical_gap = |v| v[2] + v[1] / 4.0,
    radical_rule_thickness = |v| v[2],
    radical_extra_ascender = |v| v[2],
    radical_kern_before_degree = |v| v[0] * 5.0 / 18.0,
    radical_kern_after_degree = |v| v[0] * -10.0 / 18.0,
}

impl FontContext {
    pub(crate) fn math_scales(&mut self, s: &rustium_css::style::TextStyle) -> Option<(f32, f32)> {
        let f = self.primary_face(s)?;
        let c = self.math_face(f, s.font_size).0.tables().math?.constants?;
        let part = |v: i16, usual: f32| if v > 0 { v as f32 / 100.0 } else { usual };
        Some((part(c.script_percent_scale_down(), 0.71), part(c.script_script_percent_scale_down(), 0.5041)))
    }
    /// How far a glyph goes above and below the baseline.
    pub(crate) fn glyph_ink(&self, f: FaceId, g: u16, size: f32) -> Option<(f32, f32)> {
        let (face, k) = self.math_face(f, size);
        face.glyph_bounding_box(ttf_parser::GlyphId(g)).map(|b| (b.y_max as f32 * k, -b.y_min as f32 * k))
    }
    /// How far the top of a glyph leans over its end, and where accents go.
    fn glyph_lean(&self, f: FaceId, g: u16, size: f32) -> (f32, Option<f32>) {
        let (face, k) = self.math_face(f, size);
        let Some(i) = face.tables().math.and_then(|m| m.glyph_info) else { return (0.0, None) };
        let v = |l: Option<ttf_parser::math::MathValues>| l.and_then(|l| l.get(ttf_parser::GlyphId(g))).map(|v| v.value as f32 * k);
        (v(i.italic_corrections).unwrap_or(0.0), v(i.top_accent_attachments))
    }
    fn glyph_advance(&self, f: FaceId, g: u16, size: f32) -> f32 {
        let (face, k) = self.math_face(f, size);
        face.glyph_hor_advance(ttf_parser::GlyphId(g)).map_or(0.0, |w| w as f32 * k)
    }
    /// Whether the font of some text has larger forms of a glyph in it.
    fn can_stretch(&mut self, s: &rustium_css::style::TextStyle, g: &Glyph, high: bool) -> bool {
        self.primary_face(s) == Some(g.face) && self.construction(g, high).is_some()
    }
    fn construction(&self, g: &Glyph, high: bool) -> Option<(ttf_parser::math::GlyphConstruction<'_>, f32)> {
        let v = self.math_face(g.face, g.size).0.tables().math?.variants?;
        let l = if high { v.vertical_constructions } else { v.horizontal_constructions };
        l.get(ttf_parser::GlyphId(g.id)).map(|c| (c, v.min_connector_overlap as f32))
    }
    /// The width of the widest form of a glyph that can be higher.
    fn widest(&self, g: &Glyph) -> f32 {
        let own = self.glyph_advance(g.face, g.id, g.size);
        let Some((c, _)) = self.construction(g, true) else { return own };
        let parts = c.assembly.iter().flat_map(|a| a.parts.into_iter().map(|p| p.glyph_id));
        c.variants.into_iter().map(|v| v.variant_glyph).chain(parts).map(|i| self.glyph_advance(g.face, i.0, g.size)).fold(own, f32::max)
    }
    fn widest_of(&mut self, c: char, s: &rustium_css::style::TextStyle, g: &Glyph) -> f32 {
        let own = self.shape_run_to(c.encode_utf8(&mut [0; 4]), s, Some(s.rtl)).glyphs.into_iter().next();
        self.widest(&own.unwrap_or_else(|| g.clone()))
    }
    /// A glyph that is at least so high or wide, if its font can do that
    /// (MathML Core §5.3.2).
    fn stretched(&self, g: &Glyph, high: bool, target: f32) -> Option<Stretched> {
        let (c, overlap) = self.construction(g, high)?;
        let one = |id: u16| {
            let (ascent, descent) = self.glyph_ink(g.face, id, g.size).unwrap_or_default();
            let width = self.glyph_advance(g.face, id, g.size);
            let glyph = Glyph { id, x: 0.0, y: 0.0, advance: width, ..g.clone() };
            Stretched { glyphs: vec![glyph], width, ascent, descent, italic: self.glyph_lean(g.face, id, g.size).0 }
        };
        let own = one(g.id);
        if (if high { own.ascent + own.descent } else { own.width }) >= target {
            return Some(own);
        }
        let k = self.math_face(g.face, g.size).1;
        let mut last = g.id;
        for v in c.variants {
            last = v.variant_glyph.0;
            if v.advance_measurement as f32 * k >= target {
                return Some(one(last));
            }
        }
        let made = c.assembly.and_then(|a| {
            let (mut n, mut n_ext, mut sum, mut sum_ext) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            let parts: Vec<_> = a.parts.into_iter().collect();
            for p in &parts {
                let to = if p.part_flags.extender() { (&mut n_ext, &mut sum_ext) } else { (&mut n, &mut sum) };
                *to.0 += 1.0;
                *to.1 += p.full_advance as f32;
            }
            let fresh = sum_ext - overlap * n_ext;
            if n_ext == 0.0 || fresh <= 0.0 {
                return None;
            }
            let t = target / k;
            let r = ((t - sum + overlap * (n - 1.0)) / fresh).ceil().clamp(0.0, 4000.0);
            let count = n + r * n_ext;
            let mut over = overlap;
            if count > 1.0 {
                over = (sum + r * sum_ext - t) / (count - 1.0);
                for (i, p) in parts.iter().enumerate() {
                    let ext = p.part_flags.extender();
                    if ext || i + 1 < parts.len() {
                        over = over.min(p.end_connector_length as f32);
                    }
                    if ext || i > 0 {
                        over = over.min(p.start_connector_length as f32);
                    }
                }
                over = over.max(overlap);
            }
            let size = (sum + r * sum_ext - over * (count - 1.0)) * k;
            let mut out = Stretched { italic: a.italics_correction.value as f32 * k, ..Stretched::default() };
            if !high {
                (out.ascent, out.descent) = (f32::MIN, f32::MIN);
            }
            let mut at = 0.0;
            for p in &parts {
                let (ascent, descent) = self.glyph_ink(g.face, p.glyph_id.0, g.size).unwrap_or_default();
                let width = self.glyph_advance(g.face, p.glyph_id.0, g.size);
                let times = if p.part_flags.extender() { r as usize } else { 1 };
                if high {
                    out.width = out.width.max(width);
                } else {
                    (out.ascent, out.descent) = (out.ascent.max(ascent), out.descent.max(descent));
                }
                for _ in 0..times {
                    let (x, y) = if high { (0.0, -at - descent) } else { (at, 0.0) };
                    out.glyphs.push(Glyph { id: p.glyph_id.0, x, y, advance: width, ..g.clone() });
                    at += (p.full_advance as f32 - over) * k;
                }
            }
            if high {
                out.ascent = size;
            } else {
                out.width = size;
            }
            Some(out)
        });
        Some(made.unwrap_or_else(|| one(last)))
    }
    /// A sign that is at least so high, or as high as the font has it.
    fn math_sign(&mut self, c: char, s: &rustium_css::style::TextStyle, target: f32) -> Stretched {
        let shaped = self.shape_run_to(c.encode_utf8(&mut [0; 4]), s, Some(s.rtl));
        let Some(g) = shaped.glyphs.into_iter().next() else { return Stretched::default() };
        if self.can_stretch(s, &g, true) {
            if let Some(s) = self.stretched(&g, true, target) {
                return s;
            }
        }
        let (ascent, descent) = self.glyph_ink(g.face, g.id, g.size).unwrap_or_default();
        Stretched { width: shaped.width, ascent, descent, italic: 0.0, glyphs: vec![Glyph { x: 0.0, y: 0.0, ..g }] }
    }
}
