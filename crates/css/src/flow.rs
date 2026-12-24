//! Writing modes, and the physical properties behind flow-relative ones
//! (CSS Writing Modes 4, CSS Logical Properties 1).

use crate::style::{Align, ComputedStyle, TextOrientation, TextStyle, WritingMode, BOTTOM, LEFT, RIGHT, TOP};
use std::rc::Rc;

impl WritingMode {
    pub fn is_vertical(self) -> bool {
        self != WritingMode::HorizontalTb
    }

    /// The sides where blocks start and end.
    pub fn block_sides(self) -> [usize; 2] {
        match self {
            WritingMode::HorizontalTb => [TOP, BOTTOM],
            WritingMode::VerticalRl | WritingMode::SidewaysRl => [RIGHT, LEFT],
            WritingMode::VerticalLr | WritingMode::SidewaysLr => [LEFT, RIGHT],
        }
    }

    /// The sides where left-to-right lines start and end.
    pub fn line_sides(self) -> [usize; 2] {
        match self {
            WritingMode::HorizontalTb => [LEFT, RIGHT],
            WritingMode::SidewaysLr => [BOTTOM, TOP],
            _ => [TOP, BOTTOM],
        }
    }
}

/// The directions of blocks and of text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Course {
    pub mode: WritingMode,
    pub rtl: bool,
}

impl Default for Course {
    fn default() -> Self {
        Course { mode: WritingMode::HorizontalTb, rtl: false }
    }
}

impl TextStyle {
    /// Whether characters stand upright in vertical lines, so that text lines
    /// up by its middle.
    pub fn is_central(&self) -> bool {
        matches!(self.writing_mode, WritingMode::VerticalRl | WritingMode::VerticalLr) && self.text_orientation != TextOrientation::Sideways
    }
    /// Whether all characters stand upright, which only works from the top down.
    pub fn is_upright(&self) -> bool {
        self.is_central() && self.text_orientation == TextOrientation::Upright
    }
    /// Whether the top of the text is on the side where blocks end.
    pub fn is_flipped(&self) -> bool {
        self.writing_mode == WritingMode::VerticalLr
    }
    pub fn course(&self) -> Course {
        Course { mode: self.writing_mode, rtl: self.rtl }
    }
}

impl ComputedStyle {
    /// Whether the text runs from top to bottom.
    pub fn is_vertical(&self) -> bool {
        self.text.writing_mode.is_vertical()
    }
}

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

impl Course {
    pub fn is_usual(self) -> bool {
        self == Course::default()
    }
    pub fn block_sides(self) -> [usize; 2] {
        self.mode.block_sides()
    }
    pub fn inline_sides(self) -> [usize; 2] {
        let [a, b] = self.mode.line_sides();
        if self.rtl { [b, a] } else { [a, b] }
    }

    /// Whether what does not fit goes to the left, and to the top.
    pub fn backwards(self) -> (bool, bool) {
        let starts = [self.block_sides()[0], self.inline_sides()[0]];
        (starts.contains(&RIGHT), starts.contains(&BOTTOM))
    }

    /// The corner between the start or end of blocks and that of lines,
    /// from the top left one clockwise.
    fn corner(self, block: usize, inline: usize) -> usize {
        let (a, b) = (self.block_sides()[block], self.inline_sides()[inline]);
        match (a.min(b), a.max(b)) {
            (TOP, LEFT) => 0,
            (TOP, RIGHT) => 1,
            (RIGHT, BOTTOM) => 2,
            _ => 3,
        }
    }

    /// The physical property behind a flow-relative one.
    pub fn physical(self, name: &str) -> Option<String> {
        let vertical = self.mode.is_vertical();
        let size = |inline: bool| if inline != vertical { "width" } else { "height" };
        let axis = |inline: bool| if inline != vertical { "x" } else { "y" };
        Some(match name {
            "inline-size" => size(true).into(),
            "block-size" => size(false).into(),
            "min-inline-size" => format!("min-{}", size(true)),
            "min-block-size" => format!("min-{}", size(false)),
            "max-inline-size" => format!("max-{}", size(true)),
            "max-block-size" => format!("max-{}", size(false)),
            "contain-intrinsic-inline-size" => format!("contain-intrinsic-{}", size(true)),
            "contain-intrinsic-block-size" => format!("contain-intrinsic-{}", size(false)),
            "overflow-inline" => format!("overflow-{}", axis(true)),
            "overflow-block" => format!("overflow-{}", axis(false)),
            "overscroll-behavior-inline" => format!("overscroll-behavior-{}", axis(true)),
            "overscroll-behavior-block" => format!("overscroll-behavior-{}", axis(false)),
            "border-start-start-radius" | "border-start-end-radius" | "border-end-start-radius" | "border-end-end-radius" => {
                let mut ends = name.split('-').skip(1).map(|p| (p == "end") as usize);
                let k = self.corner(ends.next()?, ends.next()?);
                format!("border-{}-radius", ["top-left", "top-right", "bottom-right", "bottom-left"][k])
            }
            "corner-start-start-shape" | "corner-start-end-shape" | "corner-end-start-shape" | "corner-end-end-shape" => {
                let mut ends = name.split('-').skip(1).map(|p| (p == "end") as usize);
                let k = self.corner(ends.next()?, ends.next()?);
                format!("corner-{}-shape", ["top-left", "top-right", "bottom-right", "bottom-left"][k])
            }
            _ => {
                let of = |k: &str| name.starts_with(k);
                if !(of("margin-") || of("padding-") || of("border-") || of("inset-") || of("scroll-margin-") || of("scroll-padding-")) {
                    return None;
                }
                let (from, side) = [("inline-start", 1, 0), ("inline-end", 1, 1), ("block-start", 0, 0), ("block-end", 0, 1)]
                    .into_iter()
                    .find(|k| name.contains(k.0))
                    .map(|(k, inline, end)| (k, if inline == 1 { self.inline_sides()[end] } else { self.block_sides()[end] }))?;
                match name.strip_prefix("inset-") {
                    Some(_) => SIDES[side].into(),
                    None => name.replace(from, SIDES[side]),
                }
            }
        })
    }
}

/// How a frame of reference in which text runs to the right and blocks go
/// down sits on the page: the axes change places first, and may then run the
/// other way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Turn {
    pub swap: bool,
    pub flip_x: bool,
    pub flip_y: bool,
}

impl Turn {
    pub fn of(mode: WritingMode) -> Turn {
        let (flip_x, flip_y) = match mode {
            WritingMode::HorizontalTb => return Turn::default(),
            WritingMode::VerticalRl | WritingMode::SidewaysRl => (true, false),
            WritingMode::VerticalLr => (false, false),
            WritingMode::SidewaysLr => (false, true),
        };
        Turn { swap: true, flip_x, flip_y }
    }
    pub fn is_none(self) -> bool {
        self == Turn::default()
    }
    pub fn inverse(self) -> Turn {
        if self.swap { Turn { swap: true, flip_x: self.flip_y, flip_y: self.flip_x } } else { self }
    }
    /// This turn with another one after it.
    pub fn then(self, next: Turn) -> Turn {
        let (x, y) = if next.swap { (self.flip_y, self.flip_x) } else { (self.flip_x, self.flip_y) };
        Turn { swap: self.swap != next.swap, flip_x: next.flip_x != x, flip_y: next.flip_y != y }
    }
    /// Where a side ends up.
    pub fn side(self, side: usize) -> usize {
        let side = if self.swap { [LEFT, BOTTOM, RIGHT, TOP][side] } else { side };
        match side {
            LEFT | RIGHT if self.flip_x => LEFT + RIGHT - side,
            TOP | BOTTOM if self.flip_y => TOP + BOTTOM - side,
            s => s,
        }
    }
    /// What there is on each side afterwards.
    pub fn sides<T: Clone>(self, from: &[T; 4]) -> [T; 4] {
        let back = self.inverse();
        std::array::from_fn(|i| from[back.side(i)].clone())
    }
    /// Width and height afterwards.
    pub fn size(self, (w, h): (f32, f32)) -> (f32, f32) {
        if self.swap { (h, w) } else { (w, h) }
    }
    /// The corner of a box afterwards, within something of the size `room`.
    pub fn place(self, (x, y): (f32, f32), size: (f32, f32), room: (f32, f32)) -> (f32, f32) {
        let ((x, y), (w, h), (rw, rh)) = (self.size((x, y)), self.size(size), self.size(room));
        (if self.flip_x { rw - x - w } else { x }, if self.flip_y { rh - y - h } else { y })
    }
}

impl ComputedStyle {
    /// The style as layout sees it in another frame of reference. What only
    /// painting needs stays as it is.
    pub fn turned(&self, t: Turn) -> ComputedStyle {
        let mut s = self.clone();
        s.turn = self.turn.then(t);
        // From the page into the frame.
        let into = t.inverse();
        if s.text.rtl && s.text.is_upright() {
            Rc::make_mut(&mut s.text).rtl = false;
        }
        s.margin = into.sides(&self.margin);
        s.padding = into.sides(&self.padding);
        s.inset = into.sides(&self.inset);
        s.border_width = into.sides(&self.border_width);
        s.border_style = into.sides(&self.border_style);
        s.border_color = into.sides(&self.border_color);
        if t.swap {
            use std::mem::swap;
            swap(&mut s.width, &mut s.height);
            swap(&mut s.min_width, &mut s.min_height);
            swap(&mut s.max_width, &mut s.max_height);
            swap(&mut s.overflow_x, &mut s.overflow_y);
            s.aspect_ratio = s.aspect_ratio.map(|r| 1.0 / r);
            s.remembered.swap(0, 1);
            // Without a left and right they are the start.
            for a in [&mut s.justify_content, &mut s.justify_items] {
                if matches!(a.to, Align::Left | Align::Right) {
                    a.to = Align::Start;
                }
            }
            if !s.raw.is_empty() {
                let (w, h) = ("contain-intrinsic-width", "contain-intrinsic-height");
                let (a, b) = (s.raw(w).cloned(), s.raw(h).cloned());
                s.set_raw(w, b);
                s.set_raw(h, a);
            }
        }
        s
    }
}
