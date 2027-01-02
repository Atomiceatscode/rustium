//! Where boxes go along an axis (CSS Box Alignment 3).

use crate::*;

/// The direction things are laid out in, and how it relates to the text.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Course {
    /// `row-reverse`, `column-reverse` and `wrap-reverse`: the start of the
    /// text is at the end of the axis.
    pub reversed: bool,
    /// For horizontal axes, whether the container has text from right to left.
    pub across: Option<bool>,
}

impl Course {
    /// Whether the axis starts at the right or the bottom.
    pub fn is_flipped(self) -> bool {
        self.reversed != self.across.unwrap_or(false)
    }

    /// Reduces an alignment to `Start` and `End` of the axis, `Center` and
    /// what is not about sides. `own` is whether the box itself has text from
    /// right to left.
    pub fn settle(self, a: Align, own: bool) -> Align {
        let flow = |end: bool| if end != self.reversed { Align::End } else { Align::Start };
        match a {
            Align::Start => flow(false),
            Align::End => flow(true),
            Align::FlexStart | Align::FlowStart => Align::Start,
            Align::FlexEnd | Align::FlowEnd => Align::End,
            // Without a left side they are the start.
            Align::Left | Align::Right => flow(self.across.is_some_and(|rtl| (a == Align::Right) != rtl)),
            Align::SelfStart | Align::SelfEnd => flow((a == Align::SelfEnd) != self.across.is_some_and(|rtl| rtl != own)),
            Align::AnchorCenter => Align::Center,
            a => a,
        }
    }

    /// Where a box goes within free space that may be negative.
    pub fn offset(self, a: Alignment, own: bool, free: f32) -> f32 {
        if a.safe == Some(true) && free < 0.0 {
            return if self.reversed { free } else { 0.0 };
        }
        match self.settle(a.to, own) {
            Align::Center => free / 2.0,
            Align::End | Align::LastBaseline => free,
            _ => 0.0,
        }
    }

    /// Offsets for distributing `free` space among `n` items: before the first
    /// item and between neighbours.
    pub fn distribute(self, a: Alignment, free: f32, n: usize) -> (f32, f32) {
        let n = n as f32;
        match a.to {
            Align::SpaceBetween if free > 0.0 && n > 1.0 => (0.0, free / (n - 1.0)),
            Align::SpaceAround if free > 0.0 => (free / n / 2.0, free / n),
            Align::SpaceEvenly if free > 0.0 => (free / (n + 1.0), free / (n + 1.0)),
            // They fall back to a safe alignment.
            Align::SpaceAround | Align::SpaceEvenly if self.reversed => (free, 0.0),
            Align::SpaceBetween | Align::SpaceAround | Align::SpaceEvenly => (0.0, 0.0),
            _ => (self.offset(a, self.across.unwrap_or(false), free), 0.0),
        }
    }
}

/// `auto` is what the container says.
pub(crate) fn own(own: Alignment, container: Alignment) -> Alignment {
    if own.to == Align::Auto { container } else { own }
}

/// Whether a box fills its area where its size is `auto`.
pub(crate) fn fills(a: Alignment) -> bool {
    matches!(a.to, Align::Normal | Align::Stretch | Align::Auto)
}

/// The alignment that a box or its content was given, if it is about sides.
pub(crate) fn sided(a: Alignment) -> Option<Alignment> {
    (!fills(a)).then_some(a)
}

/// How far down content goes in a box with some space left.
pub(crate) fn content_shift(a: Alignment, free: f32) -> Option<f32> {
    let a = sided(a)?;
    let free = if a.safe == Some(false) { free } else { free.max(0.0) };
    Some(match Course::default().settle(a.to, false) {
        Align::Center | Align::SpaceAround | Align::SpaceEvenly => free / 2.0,
        Align::End | Align::LastBaseline => free,
        _ => 0.0,
    })
}

impl Layouter<'_> {
    /// Static positions of the absolutely positioned children of a flex or
    /// grid container, which align as if each were the only item there. `to`
    /// gives the alignment on both axes.
    pub(crate) fn place_static(
        &mut self,
        id: BoxId,
        out: &mut Contents,
        (cw, e): (f32, &Edges),
        axes: [Course; 2],
        to: &dyn Fn(&ComputedStyle) -> [Alignment; 2],
    ) {
        let own = &self.tree.get(id).children;
        let height = out.height;
        for p in out.pending.iter_mut().filter(|p| own.contains(&p.id)) {
            // Open sides of its area are those of the padding.
            let area = p.area.unwrap_or([0.0, 0.0, cw, height]);
            let edges = [-e.padding[LEFT], -e.padding[TOP], cw + e.padding[RIGHT], height + e.padding[BOTTOM]];
            let [x, y, r, b]: [f32; 4] = std::array::from_fn(|i| if area[i].is_finite() { area[i] } else { edges[i] });
            (p.x, p.y) = (x, y);
            let [across, down] = to(self.style(p.id));
            p.spot = Some([Spot { room: r - x, course: axes[0], to: across, mirrored: false }, Spot { room: b - y, course: axes[1], to: down, mirrored: false }]);
        }
    }
}

/// How an absolutely positioned box aligns within its static position.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Spot {
    pub room: f32,
    course: Course,
    to: Alignment,
    /// Seen from the other end.
    mirrored: bool,
}

impl Default for Spot {
    /// A box starts at the point.
    fn default() -> Self {
        let to = Alignment { to: Align::Start, safe: None, legacy: false };
        Spot { room: 0.0, course: Course::default(), to, mirrored: false }
    }
}

impl Spot {
    pub fn new(room: f32, course: Course, to: Alignment) -> Spot {
        Spot { room, course, to, mirrored: false }
    }
    pub fn mirrored(self, flip: bool) -> Spot {
        Spot { mirrored: self.mirrored != flip, ..self }
    }
    /// How far from the left or top a box of some size is.
    pub fn offset(&self, len: f32, rtl: bool) -> f32 {
        let free = self.room - len;
        // Nothing shares a baseline with it.
        let to = match self.to.to {
            Align::Baseline => Align::Start,
            Align::LastBaseline => Align::End,
            a => a,
        };
        let o = self.course.offset(Alignment { to, ..self.to }, rtl, free);
        if self.course.is_flipped() != self.mirrored { free - o } else { o }
    }
}
