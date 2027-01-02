//! The fragments in a fragment. Copies share them until one of the two gets
//! changed, so that whole parts of a page can be used again at no cost.

use crate::{Fragment, FragmentKind};
use crate::Position;
use std::cell::Cell;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

#[derive(Clone, Default, Debug)]
pub struct Kids(Option<Rc<List>>);

#[derive(Clone, Default, Debug)]
struct List {
    all: Vec<Fragment>,
    /// What there is somewhere in these, if that is known.
    marks: Cell<u8>,
    /// The area that all of these take, if that is known.
    area: Cell<Option<Area>>,
    /// The same without what is drawn outside of boxes.
    tight: Cell<Option<Area>>,
    /// Bits for the nodes and styles somewhere in these, or 0 if not known.
    who: Cell<u128>,
}

/// Left, top, right and bottom from the corner of the box around, or infinite
/// if that is not easily said.
type Area = [f32; 4];
const ANYWHERE: Area = [f32::NEG_INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::INFINITY];

/// What some fragments are looked for by, so that whole parts of a page
/// without them can be left out.
pub mod marks {
    pub(super) const KNOWN: u8 = 1;
    /// Sticky boxes.
    pub const STICKY: u8 = 2;
    /// Those that are not in their own places.
    pub const STUCK: u8 = 4;
    /// Boxes on an `offset-path`.
    pub const PATH: u8 = 8;
    /// Scroll containers.
    pub const SCROLLS: u8 = 16;
    /// Boxes that may leave out their contents, or have a size for then.
    pub const SKIPS: u8 = 32;
    /// `scroll-initial-target`
    pub const INITIAL: u8 = 64;
}

/// The bit of a node in [`Kids::may_have`].
pub fn bit_of(n: rustium_dom::NodeId) -> u128 {
    1 << (n.0.wrapping_mul(0x9e37_79b1) >> 25)
}
/// The same for a style.
pub fn bit_of_style(s: *const crate::ComputedStyle) -> u128 {
    1 << ((s as usize as u64 >> 4).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 57)
}

impl Fragment {
    fn own_marks(&self) -> u8 {
        let s = &*self.style;
        let mut m = 0;
        if s.position == Position::Sticky {
            m |= marks::STICKY;
        }
        if self.stuck != (0.0, 0.0) {
            m |= marks::STUCK;
        }
        if s.is_scroll_container() {
            m |= marks::SCROLLS;
        }
        for r in s.raw.iter() {
            m |= match r.0 {
                "offset-path" => marks::PATH,
                "content-visibility" | "contain-intrinsic-width" | "contain-intrinsic-height" => marks::SKIPS,
                "scroll-initial-target" => marks::INITIAL,
                _ => 0,
            };
        }
        m
    }
    /// The area that this box and all in it take, from its own corner, and
    /// `None` if parts of it may be anywhere.
    pub fn reach(&self) -> Option<[f32; 4]> {
        let a = self.area();
        (a[2] < f32::INFINITY).then_some(a)
    }
    /// The area that the boxes in this one take, clipped or not, from its own
    /// corner, and `None` if some of them are not easily placed.
    pub fn tight(&self) -> Option<[f32; 4]> {
        let a = self.tight_area();
        (a[2] < f32::INFINITY).then_some(a)
    }
    fn tight_area(&self) -> Area {
        if self.fixed || self.stuck != (0.0, 0.0) || self.beyond.is_some() || !self.foreign.is_empty() || self.style.is_transformed() {
            return ANYWHERE;
        }
        let mut a = [0.0, 0.0, self.w, self.h];
        let kids = self.children.0.as_ref().map(|l| {
            l.tight.get().unwrap_or_else(|| {
                let t = l.sum(Fragment::tight_area);
                l.tight.set(Some(t));
                t
            })
        });
        for b in self.flow.into_iter().chain(kids) {
            a = [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
        }
        a
    }
    fn area(&self) -> Area {
        let s = &*self.style;
        let drawn_outside = matches!(self.kind, FragmentKind::Replaced(_)) && !s.clips();
        if self.fixed || drawn_outside || self.beyond.is_some() || !self.foreign.is_empty() || s.is_transformed() || !s.raw.is_empty() && s.raw("border-shape").is_some() {
            return ANYWHERE;
        }
        let more = if matches!(self.kind, FragmentKind::Text(_)) { s.text.font_size } else { 0.0 };
        let mut a = [-more, -more, self.w + more, self.h + more];
        if let Some(b) = self.children.area() {
            if b[2] == f32::INFINITY {
                return ANYWHERE;
            }
            if !s.is_scroll_container() {
                a = [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
            }
        }
        a
    }
    /// Whether this or something in it has one of some [`marks`].
    pub fn has(&self, some: u8) -> bool {
        self.own_marks() & some != 0 || self.children.has(some) || self.foreign.has(some)
    }
}

impl List {
    fn sum(&self, of: impl Fn(&Fragment) -> Area) -> Area {
        let mut a = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for f in &self.all {
            let b = of(f);
            a = [a[0].min(f.x + b[0]), a[1].min(f.y + b[1]), a[2].max(f.x + b[2]), a[3].max(f.y + b[3])];
            if a[2] == f32::INFINITY {
                return ANYWHERE;
            }
        }
        a
    }
}

const NONE: &Vec<Fragment> = &Vec::new();

impl Kids {
    pub fn new() -> Kids {
        Kids(None)
    }
    /// Whether something in these has one of some [`marks`].
    pub fn has(&self, some: u8) -> bool {
        self.marks() & some != 0
    }
    fn area(&self) -> Option<Area> {
        let l = self.0.as_ref()?;
        if l.area.get().is_none() {
            l.area.set(Some(l.sum(Fragment::area)));
        }
        l.area.get().filter(|_| !l.all.is_empty())
    }
    /// Whether something in these may be of one of some nodes or have one of
    /// some styles, by their bits. If not, there is no need to look.
    pub fn may_have(&self, bits: u128) -> bool {
        self.who() & bits != 0
    }
    fn who(&self) -> u128 {
        let Some(l) = &self.0 else { return 0 };
        if l.who.get() == 0 {
            let of = |f: &Fragment| f.node.map_or(0, bit_of) | f.split.map_or(0, bit_of) | f.of.map_or(0, |o| bit_of(o.0)) | bit_of_style(Rc::as_ptr(&f.style)) | f.children.who() | f.foreign.who();
            l.who.set(l.all.iter().fold(0, |m, f| m | of(f)));
        }
        l.who.get()
    }
    fn marks(&self) -> u8 {
        let Some(l) = &self.0 else { return 0 };
        if l.marks.get() & marks::KNOWN == 0 {
            let all = l.all.iter().fold(marks::KNOWN, |m, f| m | f.own_marks() | f.children.marks() | f.foreign.marks());
            l.marks.set(all);
        }
        l.marks.get()
    }
    pub fn iter_mut(&mut self) -> std::slice::IterMut<'_, Fragment> {
        // Nothing has to be made for an empty list.
        if self.0.is_none() { [].iter_mut() } else { self.deref_mut().iter_mut() }
    }
    /// The list itself, copied if it is still shared.
    pub fn take(&mut self) -> Vec<Fragment> {
        self.0.take().map_or(Vec::new(), |l| Rc::unwrap_or_clone(l).all)
    }
}
impl Deref for Kids {
    type Target = Vec<Fragment>;
    #[inline]
    fn deref(&self) -> &Vec<Fragment> {
        self.0.as_deref().map_or(NONE, |l| &l.all)
    }
}
impl DerefMut for Kids {
    fn deref_mut(&mut self) -> &mut Vec<Fragment> {
        let l = Rc::make_mut(self.0.get_or_insert_with(Rc::default));
        l.marks.set(0);
        l.area.set(None);
        l.tight.set(None);
        l.who.set(0);
        &mut l.all
    }
}
impl Kids {
    /// Most boxes have one or two in them, for which a list would make room for four.
    pub fn push(&mut self, f: Fragment) {
        let l: &mut Vec<Fragment> = self;
        if l.len() == l.capacity() {
            l.reserve_exact(1 + l.len() / 2);
        }
        l.push(f);
    }
}
impl From<Vec<Fragment>> for Kids {
    fn from(mut l: Vec<Fragment>) -> Kids {
        l.shrink_to_fit();
        Kids((!l.is_empty()).then(|| Rc::new(List { all: l, ..Default::default() })))
    }
}
impl FromIterator<Fragment> for Kids {
    fn from_iter<T: IntoIterator<Item = Fragment>>(l: T) -> Kids {
        l.into_iter().collect::<Vec<_>>().into()
    }
}
impl IntoIterator for Kids {
    type Item = Fragment;
    type IntoIter = std::vec::IntoIter<Fragment>;
    fn into_iter(mut self) -> Self::IntoIter {
        self.take().into_iter()
    }
}
impl<'a> IntoIterator for &'a Kids {
    type Item = &'a Fragment;
    type IntoIter = std::slice::Iter<'a, Fragment>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
impl<'a> IntoIterator for &'a mut Kids {
    type Item = &'a mut Fragment;
    type IntoIter = std::slice::IterMut<'a, Fragment>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}
