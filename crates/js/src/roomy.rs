//! Lists that can become very long and never move: addresses for as many
//! entries as there can be are set aside, and memory is put behind them as the
//! list grows. Growing copies nothing and hardly more memory is taken than used.

use crate::shared::sys;
use std::mem::{size_of, ManuallyDrop};

/// A new piece, which is taken from the system at once.
const PIECE: usize = 64 << 10;
/// What is set aside for each list. There are far more addresses than that.
const ROOM: usize = if cfg!(windows) { 16 << 30 } else { 4 << 30 };

/// Laid out as a `Vec`, which machine code relies on.
#[repr(transparent)]
pub struct Roomy<T>(ManuallyDrop<Vec<T>>);

impl<T> Default for Roomy<T> {
    fn default() -> Roomy<T> {
        Roomy(ManuallyDrop::new(Vec::new()))
    }
}
impl<T> Roomy<T> {
    #[inline]
    pub fn push(&mut self, v: T) {
        if self.0.len() == self.0.capacity() {
            self.grow();
        }
        // There is room, so the list does not ask its allocator for any.
        self.0.push(v);
    }
    pub fn capacity(&self) -> usize {
        self.0.capacity()
    }
    #[cold]
    fn grow(&mut self) {
        let (len, old) = (self.0.len(), self.0.capacity());
        let start = if old == 0 { sys::reserve(ROOM) } else { self.0.as_mut_ptr().cast() };
        // Larger pieces for longer lists, as each of them takes a moment.
        let used = (old * size_of::<T>()).next_multiple_of(PIECE);
        let end = used + (used / 16).next_multiple_of(PIECE).max(PIECE);
        assert!(!start.is_null() && end <= ROOM && sys::commit(start.wrapping_add(used), end - used), "out of memory");
        // SAFETY: the memory is there for that many, and `len` of them are set.
        // The old list is forgotten, and no list frees this memory.
        self.0 = ManuallyDrop::new(unsafe { Vec::from_raw_parts(start.cast(), len, end / size_of::<T>()) });
    }
}
impl<T> Drop for Roomy<T> {
    fn drop(&mut self) {
        let start: *mut u8 = self.0.as_mut_ptr().cast();
        self.0.clear();
        if self.0.capacity() > 0 {
            sys::free(start, ROOM);
        }
    }
}
impl<T> std::ops::Deref for Roomy<T> {
    type Target = [T];
    #[inline(always)]
    fn deref(&self) -> &[T] {
        &self.0
    }
}
impl<T> std::ops::DerefMut for Roomy<T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [T] {
        &mut self.0
    }
}
impl<'a, T> IntoIterator for &'a Roomy<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn grows_in_place_and_drops_all() {
        let one = Rc::new(());
        let mut l = Roomy::default();
        l.push((0usize, one.clone()));
        let at = l.as_ptr();
        (1..100_000).for_each(|i| l.push((i, one.clone())));
        assert_eq!((l.as_ptr(), l.len(), l[99_999].0), (at, 100_000, 99_999));
        drop(l);
        assert_eq!(Rc::strong_count(&one), 1);
    }
}
