//! The glyphs of a run of text, which a page may have millions of. All but a
//! few have much in common, and that is only kept once.

use crate::fonts::{FaceId, Glyph};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Glyphs {
    all: Vec<Small>,
    looks: Vec<Look>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Small {
    x: f32,
    advance: f32,
    at: u32,
    id: u16,
    look: u16,
}

/// What is the same for most glyphs of a run.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    face: FaceId,
    size: f32,
    y: f32,
    lead: f32,
    upright: Option<(f32, f32)>,
}

impl Glyphs {
    pub fn push(&mut self, g: Glyph) {
        let look = Look { face: g.face, size: g.size, y: g.y, lead: g.lead, upright: g.upright };
        let last = self.all.last().map(|s| s.look).filter(|&i| self.looks[i as usize] == look);
        // Of very many only the newest are looked at.
        let known = last.or_else(|| {
            let from = self.looks.len().saturating_sub(64);
            self.looks[from..].iter().position(|l| *l == look).map(|i| (from + i) as u16)
        });
        let look = known.unwrap_or_else(|| {
            if self.looks.len() < u16::MAX as usize {
                self.looks.reserve_exact(1);
                self.looks.push(look);
            }
            (self.looks.len() - 1) as u16
        });
        self.all.push(Small { x: g.x, advance: g.advance, at: g.at, id: g.id, look });
    }
    fn full(&self, s: &Small) -> Glyph {
        let l = &self.looks[s.look as usize];
        Glyph { face: l.face, id: s.id, x: s.x, y: l.y, at: s.at, size: l.size, upright: l.upright, advance: s.advance, lead: l.lead }
    }
    pub fn len(&self) -> usize {
        self.all.len()
    }
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }
    pub fn get(&self, i: usize) -> Option<Glyph> {
        self.all.get(i).map(|s| self.full(s))
    }
    /// One that has to be there.
    pub fn at(&self, i: usize) -> Glyph {
        self.full(&self.all[i])
    }
    pub fn first(&self) -> Option<Glyph> {
        self.get(0)
    }
    pub fn last(&self) -> Option<Glyph> {
        self.all.last().map(|s| self.full(s))
    }
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = Glyph> + ExactSizeIterator + Clone + '_ {
        self.all.iter().map(|s| self.full(s))
    }
    /// Leaves out all before one of them, and moves the others back.
    pub fn cut_before(&mut self, i: usize, by: f32) {
        self.all.drain(..i.min(self.all.len()));
        self.all.iter_mut().for_each(|s| s.x -= by);
    }
    pub fn truncate(&mut self, n: usize) {
        self.all.truncate(n);
    }
    /// Gives back the room for more.
    pub fn shrink(&mut self) {
        self.all.shrink_to_fit();
    }
}

impl Extend<Glyph> for Glyphs {
    fn extend<I: IntoIterator<Item = Glyph>>(&mut self, more: I) {
        let more = more.into_iter();
        self.all.reserve(more.size_hint().0);
        more.for_each(|g| self.push(g));
    }
}

impl From<&[Glyph]> for Glyphs {
    fn from(all: &[Glyph]) -> Glyphs {
        let mut g = Glyphs::default();
        g.all.reserve_exact(all.len());
        g.extend(all.iter().copied());
        g
    }
}
