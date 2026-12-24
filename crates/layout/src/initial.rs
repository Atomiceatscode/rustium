//! Initial letters: the first letter of a text as tall as several lines
//! (CSS Inline 3 §7). Lines go around them as around floats.

use crate::block::Flow;
use crate::boxes::{BoxId, BoxTree};
use crate::*;
use rustium_css::style::LineHeight;
use rustium_css::values::Cursor;

/// How many lines an initial letter is tall, and how many it goes down.
#[derive(Clone, Copy)]
pub(crate) struct Initial {
    pub size: f32,
    pub sink: f32,
}

impl Initial {
    pub fn of(s: &ComputedStyle) -> Option<Initial> {
        let mut c = Cursor::new(s.raw("initial-letter")?, Default::default());
        let size = c.number()?;
        let sink = c.number().map(f32::round).unwrap_or(if c.eat_ident("raise") { 1.0 } else { size.floor() });
        Some(Initial { size, sink })
    }
}

/// Finds the sizes of the letters: capital ones reach from the top of capital
/// letters on the first line to the baseline of the last.
pub(crate) fn enlarge(tree: &mut BoxTree, fonts: &mut FontContext) {
    let all: Vec<(BoxId, BoxId, Initial)> = tree.initials.iter().map(|(k, v)| (*k, v.0, v.1)).collect();
    for (letter, block, i) in all {
        let block = tree.get(block).style.clone();
        let line = match block.text.line_height {
            LineHeight::Normal => fonts.metrics(&block.text).normal_line_height(),
            LineHeight::Number(n) => n * block.text.font_size,
            LineHeight::Px(p) => p,
        };
        let tall = (i.size - 1.0) * line + fonts.cap_height(&block.text);
        let mut own = (*tree.get(letter).style).clone();
        own.text_mut().font_size = 100.0;
        let size = tall * 100.0 / fonts.cap_height(&own.text).max(1.0);
        own.text_mut().font_size = size;
        let m = fonts.metrics(&own.text);
        let mut todo = vec![letter];
        while let Some(b) = todo.pop() {
            let b = tree.get_mut(b);
            let mut s = (*b.style).clone();
            let t = s.text_mut();
            (t.font_size, t.line_height) = (size, LineHeight::Px(m.ascent + m.descent));
            b.style = Rc::new(s);
            todo.extend(&b.children);
        }
    }
}

impl Layouter<'_> {
    /// Places an initial letter at the start of the line at `y`, which is
    /// indented by `indent`. Returns it, and where the line goes.
    pub(crate) fn layout_initial(&mut self, id: BoxId, block: &ComputedStyle, (cw, ch): (f32, Option<f32>), flow: &mut Flow, y: f32, indent: f32) -> (Fragment, f32) {
        let Some(&(_, i)) = self.tree.initials.get(&id) else { unreachable!("only for initial letters") };
        let (m, line) = (self.fonts.metrics(&block.text), self.line_height(block));
        // They stay clear of the ones before.
        let y = y.max(flow.floats.below_initials() - flow.y);
        let central = block.text.is_central();
        let first = ((line - m.ascent - m.descent) / 2.0).floor() + m.ascent;
        let e = self.edges(id, cw);
        let mut f = self.layout(id, Constraint::new(cw, ch, Width::Shrink(cw)));
        let baseline = f.first_baseline.unwrap_or(f.h);
        let at = if central {
            // The middle of the letter is in the middle of the lines.
            line / 2.0 + (i.size - 1.0) * line / 2.0
        } else {
            first + (i.size - 1.0) * line
        };
        f.y = y + at - baseline + e.margin[TOP] + e.bp(TOP);
        let left = self.style(id).float == Float::Left;
        let down = y + (i.size - i.sink).max(0.0) * line;
        let end = (f.y + f.h + e.margin[BOTTOM]).max(down + i.sink * line);
        let band = flow.floats.band(flow.y + y, end - y, flow.x, flow.x + cw);
        let w = f.w + e.margin_h();
        let x = if left { band.0 + indent } else { band.1 - indent - w };
        f.x = x - flow.x + e.margin[LEFT];
        flow.floats.add_initial(left, [x, x + w], [flow.y + y, flow.y + end]);
        (f, down)
    }
}
