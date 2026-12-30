//! Something for each node of a document that has it.

use crate::NodeId;
use std::ops::{Index, IndexMut};
use std::rc::Rc;

const BITS: usize = 7;
const SIZE: usize = 1 << BITS;

/// What some nodes have, by their number. Only takes room where there is
/// something: numbers are never used again, so those of an old document are
/// large, and most of the nodes before them are gone. Copies share what is the
/// same in them.
#[derive(Clone, Debug)]
pub struct ByNode<T> {
    pages: Vec<Option<Rc<[T]>>>,
    none: T,
}

impl<T: Clone + PartialEq> ByNode<T> {
    /// `none` is what the others have.
    pub fn new(none: T) -> ByNode<T> {
        ByNode { pages: Vec::new(), none }
    }
    pub fn get(&self, i: usize) -> &T {
        match self.pages.get(i >> BITS) {
            Some(Some(p)) => &p[i % SIZE],
            _ => &self.none,
        }
    }
    /// All in the pages that there are, also those that have nothing.
    pub fn iter(&self) -> impl Iterator<Item = (NodeId, &T)> {
        let pages = self.pages.iter().enumerate().filter_map(|(k, p)| Some((k, p.as_ref()?)));
        pages.flat_map(|(k, p)| p.iter().enumerate().map(move |(i, t)| (NodeId((k * SIZE + i) as u32), t)))
    }
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (NodeId, &mut T)> {
        let pages = self.pages.iter_mut().enumerate().filter_map(|(k, p)| Some((k, Rc::make_mut(p.as_mut()?))));
        pages.flat_map(|(k, p)| p.iter_mut().enumerate().map(move |(i, t)| (NodeId((k * SIZE + i) as u32), t)))
    }
    /// Drops the pages in which nobody has anything.
    pub fn tidy(&mut self) {
        for p in &mut self.pages {
            if p.as_ref().is_some_and(|p| p.iter().all(|t| *t == self.none)) {
                *p = None;
            }
        }
    }
    /// Makes this the same as another, and calls `f` with the nodes for which
    /// `same` says that it was not.
    pub fn follow(&mut self, new: &ByNode<T>, same: impl Fn(&T, &T) -> bool, mut f: impl FnMut(NodeId)) {
        let n = self.pages.len().max(new.pages.len());
        self.pages.resize(n, None);
        for (k, p) in self.pages.iter_mut().enumerate() {
            let q = new.pages.get(k).and_then(|q| q.as_ref());
            match (&*p, q) {
                (None, None) => continue,
                (Some(p), Some(q)) if Rc::ptr_eq(p, q) => continue,
                _ => {}
            }
            let none = &self.none;
            let differ = |i: &usize| !same(p.as_ref().map_or(none, |p| &p[*i]), q.map_or(none, |q| &q[*i]));
            (0..SIZE).filter(differ).for_each(|i| f(NodeId((k * SIZE + i) as u32)));
            *p = q.cloned();
        }
    }
}

impl<T: Clone + PartialEq + Default> Default for ByNode<T> {
    fn default() -> Self {
        ByNode::new(T::default())
    }
}
impl<T: Clone + PartialEq> Index<usize> for ByNode<T> {
    type Output = T;
    #[inline]
    fn index(&self, i: usize) -> &T {
        self.get(i)
    }
}
impl<T: Clone + PartialEq> IndexMut<usize> for ByNode<T> {
    fn index_mut(&mut self, i: usize) -> &mut T {
        let k = i >> BITS;
        if self.pages.len() <= k {
            self.pages.resize(k + 1, None);
        }
        let none = &self.none;
        &mut Rc::make_mut(self.pages[k].get_or_insert_with(|| vec![none.clone(); SIZE].into()))[i % SIZE]
    }
}
