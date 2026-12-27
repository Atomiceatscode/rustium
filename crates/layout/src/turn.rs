//! Vertical writing (CSS Writing Modes 4). Layout itself only knows text that
//! runs to the right and blocks that go down. Where the writing mode changes,
//! boxes are laid out in a frame of reference of their own, and what comes of
//! it is turned afterwards.

use crate::boxes::*;
use crate::*;
use rustium_css::flow::{Course, Turn};

/// The styles that were made for layout, and what they were made from.
#[derive(Default)]
pub(crate) struct Styles {
    made: HashMap<(*const ComputedStyle, Turn, bool, [Option<bool>; 2]), Rc<ComputedStyle>>,
    real: HashMap<*const ComputedStyle, Rc<ComputedStyle>>,
}

impl Styles {
    /// `ends` says whether a box that aligns by its own directions goes to the
    /// end of what it is in, on both axes.
    fn turned(&mut self, s: &Rc<ComputedStyle>, t: Turn, rtl: bool, ends: [Option<bool>; 2]) -> Rc<ComputedStyle> {
        let logical = matches!(s.float, Float::Start | Float::End) || matches!(s.clear, Clear::Start | Clear::End);
        if t.is_none() && !logical && ends == [None; 2] {
            return s.clone();
        }
        let Styles { made, real } = self;
        let new = made.entry((Rc::as_ptr(s), t, rtl, ends)).or_insert_with(|| {
            let mut n = s.turned(t);
            n.float = match n.float {
                Float::Start => if rtl { Float::Right } else { Float::Left },
                Float::End => if rtl { Float::Left } else { Float::Right },
                f => f,
            };
            n.clear = match n.clear {
                Clear::Start => if rtl { Clear::Right } else { Clear::Left },
                Clear::End => if rtl { Clear::Left } else { Clear::Right },
                c => c,
            };
            for (a, end) in [&mut n.justify_self, &mut n.align_self].into_iter().zip(ends) {
                if let Some(end) = end {
                    a.to = if end { Align::End } else { Align::Start };
                }
            }
            let n = Rc::new(n);
            real.insert(Rc::as_ptr(&n), s.clone());
            n
        });
        new.clone()
    }

    /// Gives fragments the styles of the page.
    pub fn restore(&self, f: &mut Fragment) {
        if self.real.is_empty() {
            return;
        }
        if let Some(s) = self.real.get(&Rc::as_ptr(&f.style)) {
            f.style = s.clone();
        } else if !f.style.turn.is_none() {
            f.style = Rc::new(f.style.turned(f.style.turn.inverse()));
        }
        f.children.iter_mut().chain(&mut f.foreign).for_each(|c| self.restore(c));
    }
}

/// The frames of what boxes are positioned against.
#[derive(Clone, Copy)]
struct Around {
    parent: Turn,
    rtl: bool,
    absolute: Turn,
    fixed: Turn,
    course: Course,
    /// How the box around aligns what is in it, across and down.
    items: [Alignment; 2],
    /// It is a flex container whose items go below each other.
    is_column: bool,
}

impl Around {
    /// Whether a box that aligns by its own directions goes to the end.
    fn ends(&self, s: &ComputedStyle) -> [Option<bool>; 2] {
        let own = s.text.course();
        let starts = [own.inline_sides()[0], own.block_sides()[0]];
        let end = |own: Alignment, items: Alignment, sides: [usize; 2]| {
            let to = align::own(own, items).to;
            let is_end = match to {
                Align::SelfStart => false,
                Align::SelfEnd => true,
                _ => return None,
            };
            Some(is_end == starts.contains(&sides[0]))
        };
        let (across, down) = (self.course.inline_sides(), self.course.block_sides());
        [end(s.justify_self, self.items[0], across), end(s.align_self, self.items[1], if self.is_column { across } else { down })]
    }
}

impl BoxTree {
    /// Turns the styles of all boxes to the frames that they are laid out in.
    /// Returns that of the page and its directions.
    pub(crate) fn orient(&mut self, doc: &Document, root: BoxId) -> (Styles, Turn, Course) {
        let mut styles = Styles::default();
        let turns = |b: &BoxNode| {
            let s = &b.style;
            s.is_vertical() || matches!(s.float, Float::Start | Float::End) || matches!(s.clear, Clear::Start | Clear::End)
        };
        // The page takes its directions from the body.
        let is_body = |&k: &BoxId| self.get(k).node.is_some_and(|n| doc.is_html(n, "body"));
        let from = self.get(root).children.iter().copied().find(is_body).filter(|&k| ![root, k].iter().any(|&b| self.get(b).style.is_contained())).unwrap_or(root);
        let course = self.get(from).style.text.course();
        if !self.all().any(turns) {
            return (styles, Turn::default(), course);
        }
        let page = Turn::of(course.mode);
        self.orient_box(root, Around {
            parent: page,
            rtl: false,
            absolute: page,
            fixed: page,
            course,
            items: [Alignment { to: Align::Normal, safe: None, legacy: false }; 2],
            is_column: false,
        }, Some(page), &mut styles);
        (styles, page, course)
    }

    fn orient_box(&mut self, id: BoxId, around: Around, own: Option<Turn>, styles: &mut Styles) {
        let b = self.get(id);
        if b.settled {
            return;
        }
        let style = b.style.clone();
        let ends = around.ends(&style);
        let plain = matches!(b.kind, BoxKind::Text(_) | BoxKind::Inline | BoxKind::LineBreak);
        let frame = match style.position {
            Position::Fixed if !plain => around.fixed,
            Position::Absolute if !plain => around.absolute,
            _ => around.parent,
        };
        let part = style.display.is_table_part() && style.display != Display::TableCell;
        let own = match &b.kind {
            _ if plain || part => frame,
            BoxKind::Replaced(_) => frame,
            _ => own.unwrap_or(Turn::of(style.text.writing_mode)),
        };
        let is_svg = matches!(b.kind, BoxKind::Replaced(Replaced::Svg { .. }));
        let mut contents = id;
        if own != frame {
            let mut inner = self.get(id).clone();
            inner.style = styles.turned(&style, own, around.rtl, [None; 2]);
            (inner.frame, inner.settled) = (own, true);
            contents = self.push(inner);
            self.parents.insert(contents, id);
            let b = self.get_mut(id);
            b.kind = BoxKind::Turned(contents);
            (b.children, b.marker, b.control, b.legend, b.first_line) = (Vec::new(), None, None, None, None);
        }
        let b = self.get_mut(id);
        b.style = styles.turned(&style, frame, around.rtl, ends);
        (b.frame, b.settled) = (frame, true);
        let mut inside = Around {
            parent: own,
            rtl: style.text.rtl,
            course: style.text.course(),
            items: [style.justify_items, style.align_items],
            is_column: matches!(style.display, Display::Flex | Display::InlineFlex) && matches!(style.flex_direction, FlexDirection::Column | FlexDirection::ColumnReverse),
            ..around
        };
        if style.is_positioned() || style.holds_fixed() {
            inside.absolute = own;
        }
        if style.holds_fixed() {
            inside.fixed = own;
        }
        if is_svg {
            let none = Turn::default();
            inside = Around { parent: none, absolute: none, fixed: none, ..inside };
        }
        let b = self.get(contents);
        let kids: Vec<BoxId> = b.children.iter().copied().chain(b.legend).chain(b.first_line.as_ref().map(|f| f.container)).collect();
        for k in kids {
            // The copy of an inline container for its first line is no child.
            self.parents.insert(k, contents);
            self.orient_box(k, inside, None, styles);
        }
    }
}

impl Fragment {
    /// Turns the box and everything in it.
    pub(crate) fn turn(&mut self, t: Turn) {
        let room = (self.w, self.h);
        for c in &mut self.children {
            (c.x, c.y) = t.place((c.x, c.y), (c.w, c.h), room);
            c.turn(t);
        }
        for p in &mut self.pending {
            let spots = p.spot.unwrap_or_default();
            let size = spots.map(|s| s.room);
            (p.x, p.y) = t.place((p.x, p.y), (size[0], size[1]), room);
            let [a, b] = if t.swap { [spots[1], spots[0]] } else { spots };
            p.spot = Some([a.mirrored(t.flip_x), b.mirrored(t.flip_y)]);
            p.area = None;
        }
        if let Some([a, b, c, d]) = self.flow {
            let size = (c - a, d - b);
            let (x, y) = t.place((a, b), size, room);
            let (w, h) = t.size(size);
            self.flow = Some([x, y, x + w, y + h]);
        }
        (self.w, self.h) = t.size(room);
        self.padding = t.sides(&self.padding);
        self.margin = t.sides(&self.margin);
        self.outside = t.sides(&self.outside);
        self.area = self.area.take().map(|a| Box::new(t.sides(&a)));
        if let Some(b) = &mut self.beyond {
            (b.sizes, b.border) = (t.sides(&b.sizes), t.sides(&b.border));
        }
        let turned = |b: Option<f32>, flip: bool, room: f32| b.map(|b| if flip { room - b } else { b });
        let (down, across) = ([self.first_baseline, self.last_baseline], self.side_baselines);
        [self.first_baseline, self.last_baseline] = if t.swap { across.map(|b| turned(b, t.flip_y, room.0)) } else { down.map(|b| turned(b, t.flip_y, room.1)) };
        self.side_baselines = if t.swap { down.map(|b| turned(b, t.flip_x, room.1)) } else { across.map(|b| turned(b, t.flip_x, room.0)) };
        self.lines = None;
    }
}

/// Turns a laid out page. The part of it that shows first has the size `view`
/// on the screen, and what is not on it may be to its left.
pub(crate) fn turn_page(page: &mut Fragment, t: Turn, view: (f32, f32)) {
    if t.is_none() {
        return;
    }
    let size = t.size((page.w, page.h));
    (page.w, page.h) = t.inverse().size(view);
    page.turn(t);
    (page.w, page.h) = size;
}

impl Layouter<'_> {
    /// From the frame inside of a box to that around it, for a box where the
    /// writing mode changes.
    pub(crate) fn change(&self, id: BoxId) -> Option<(BoxId, Turn)> {
        let b = self.tree.get(id);
        let BoxKind::Turned(inner) = b.kind else { return None };
        Some((inner, self.tree.get(inner).frame.then(b.frame.inverse())))
    }

    /// Whether the lines in a box run across those around it.
    pub(crate) fn is_orthogonal(&self, id: BoxId) -> bool {
        self.change(id).is_some_and(|c| c.1.swap)
    }

    /// How long lines can be where nothing else limits them.
    fn view_along(&self, inner: BoxId) -> f32 {
        let down = self.tree.get(inner).frame.swap;
        let view = if down { self.view.1 } else { self.view.0 };
        // The container and what scrolls around it can say more.
        let mut next = self.tree.parents.get(&inner);
        if let Some(r) = self.rooms.get(&inner).or_else(|| next.and_then(|id| self.rooms.get(id))) {
            return *r;
        }
        let mut is_first = true;
        while let Some(&id) = next {
            let b = self.tree.get(id);
            next = self.tree.parents.get(&id);
            if matches!(b.kind, BoxKind::Turned(_)) {
                continue;
            }
            let (s, e) = (&b.style, self.edges(id, 0.0));
            let scrolls = s.is_scroll_container() && next.is_some();
            if scrolls || is_first {
                let (size, min, max, bp, box_) = if b.frame.swap == down {
                    (&s.width, &s.min_width, &s.max_width, e.bp_h(), e.box_h())
                } else {
                    (&s.height, &s.min_height, &s.max_height, e.bp_v(), e.box_v())
                };
                let [size, min, max] = [size, min, max].map(|z| definite(z, None).map(|v| Self::to_border_box(s, v, box_) - bp));
                let room = match (size.filter(|_| scrolls), max) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
                if let Some(r) = room {
                    return r.max(min.unwrap_or(0.0)).min(view).max(0.0);
                }
            }
            is_first = false;
        }
        view
    }

    /// Remembers how long lines can be in a box, if they cross those around it.
    pub(crate) fn set_room(&mut self, id: BoxId, room: Option<f32>) {
        let old = match room {
            Some(r) => self.rooms.insert(id, r),
            None => self.rooms.remove(&id),
        };
        if old != room {
            self.tree.get(id).intrinsic.set(None);
        }
    }

    /// Lines that go down in what is in a box depend on its height.
    pub(crate) fn note_height(&mut self, id: BoxId, c: &Constraint, e: &Edges) {
        let b = self.tree.get(id);
        if self.tree.parents.is_empty() || b.kind == BoxKind::Grid || !b.children.iter().any(|&k| self.is_orthogonal(k)) {
            return;
        }
        let known = c.height.or_else(|| height_of(&b.style, &b.style.height, c.cbh, e, None).map(|h| self.clamp_height(id, h, c.cbh, e)));
        for &k in &b.children {
            if self.is_orthogonal(k) {
                self.set_room(k, known.map(|h| (h - e.bp_v()).max(0.0)));
            }
        }
        b.intrinsic.set(None);
    }

    pub(crate) fn layout_turned(&mut self, id: BoxId, (inner, t): (BoxId, Turn), c: Constraint) -> Fragment {
        self.bases.insert(inner, c.cbw);
        let e = self.edges(id, c.cbw);
        let mut f = if t.swap {
            let room = c.cbh.unwrap_or_else(|| self.view_along(inner));
            let width = c.height.map_or(Width::Shrink(room + e.shared), Width::Exact);
            let height = if let Width::Exact(w) = c.width { Some(w) } else { None };
            let k = Constraint { cbw: room, cbh: Some(c.cbw), width, height, auto_height: false, auto_width: c.auto_height, loose: false, unlimited: false };
            self.layout(inner, k)
        } else {
            if e.shared != 0.0 {
                self.reach = Some((inner, e.shared));
            }
            self.layout(inner, c)
        };
        f.turn(t);
        f.style = self.tree.get(id).style.clone();
        f.margin = e.margin;
        f
    }

    /// The widths of a box around its content, whose lines run across those
    /// around it.
    pub(crate) fn turned_intrinsic(&mut self, (inner, t): (BoxId, Turn)) -> (f32, f32) {
        if !t.swap {
            return self.content_intrinsic(inner);
        }
        self.bases.insert(inner, 0.0);
        let room = self.view_along(inner);
        let mut c = Constraint::new(room, None, Width::Shrink(room));
        c.auto_height = true;
        let m = self.measure(inner, c);
        (m.h, m.h)
    }
}
