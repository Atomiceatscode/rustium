//! Images with several pictures that follow each other.

use crate::{Bitmap, Resources};
use std::rc::Rc;

/// Pictures, each with how many milliseconds it stays.
pub type Pictures = Box<dyn Iterator<Item = (Bitmap, f64)>>;

/// All pictures are kept if they have no more pixels than this together.
const KEPT: usize = 4_000_000;

pub(crate) struct Moving {
    /// Begins again with the first picture.
    start: Box<dyn Fn() -> Option<Pictures>>,
    coming: Option<Pictures>,
    kept: Vec<(Rc<Bitmap>, f64)>,
    /// All pictures are in `kept`.
    whole: bool,
    pixels: usize,
    /// How many pictures of this round have been shown.
    at: usize,
    /// How often it still begins again.
    rounds: Option<u32>,
    /// Natural size in CSS pixels.
    size: (f32, f32),
    shown: Option<Rc<Bitmap>>,
    /// When the next picture comes, once it has been painted.
    until: Option<f64>,
    over: bool,
    /// Painted since the last picture came.
    seen: bool,
}

impl Moving {
    fn next(&mut self) -> Option<(Rc<Bitmap>, f64)> {
        if self.whole {
            let p = self.kept.get(self.at).cloned();
            self.at += 1;
            return p;
        }
        let p = self.coming.as_mut()?.next().map(|(b, d)| (Rc::new(Bitmap { size: self.size, ..b }), d));
        self.at += 1;
        match &p {
            Some((b, d)) => {
                self.pixels += b.pixels.len();
                if self.pixels <= KEPT {
                    self.kept.push((b.clone(), *d));
                } else {
                    self.kept.clear();
                }
            }
            None => self.whole = self.kept.len() + 1 == self.at,
        }
        p
    }

    /// Moves on to the picture for a time. Returns whether there is another.
    fn step(&mut self, now: f64) -> bool {
        if self.over || !self.seen {
            return false;
        }
        let Some(mut until) = self.until else {
            self.coming = (self.start)();
            match self.next() {
                Some((_, d)) => self.until = Some(now + d),
                None => self.over = true,
            }
            return false;
        };
        let mut new = None;
        while until <= now {
            let Some((b, d)) = self.next() else {
                if self.at <= 2 || self.rounds == Some(0) {
                    self.over = true;
                    break;
                }
                self.rounds = self.rounds.map(|n| n - 1);
                (self.at, self.pixels) = (0, 0);
                if !self.whole {
                    self.kept.clear();
                    self.coming = (self.start)();
                }
                continue;
            };
            new = Some(b);
            until += d;
            // After a long pause, it goes on from where it was.
            if until < now - 3000.0 {
                until = now + d;
            }
        }
        self.until = Some(until);
        let any = new.is_some();
        if any {
            self.shown = new;
            self.seen = false;
        }
        any
    }
}

impl Resources {
    /// Makes an image move that has been added. `rounds` is how often it is
    /// repeated, if not for ever.
    pub fn move_image(&mut self, url: &str, rounds: Option<u32>, start: Box<dyn Fn() -> Option<Pictures>>) {
        let Some(size) = self.images.get(url).map(|b| b.size) else { return };
        let m = Moving {
            start,
            coming: None,
            kept: Vec::new(),
            whole: false,
            pixels: 0,
            at: 0,
            rounds,
            size,
            shown: None,
            until: None,
            over: false,
            seen: false,
        };
        self.moving.insert(url.to_string(), m);
    }

    /// Moves images on. Returns whether any looks different now.
    pub fn step_images(&mut self, now: f64) -> bool {
        let mut old = Vec::new();
        let mut any = false;
        for m in self.moving.values_mut() {
            m.seen |= self.unwatched;
            let before = m.shown.clone();
            if m.step(now) {
                any = true;
                old.extend(before);
            }
        }
        for b in old {
            let p = Rc::as_ptr(&b) as usize;
            self.scaled.retain(|k, _| k.0 != p);
            self.parts.retain(|k, _| k.0 != p);
        }
        any
    }
    /// When the next image changes that can be seen.
    pub fn images_wake(&self) -> Option<f64> {
        self.moving.values().filter(|m| (m.seen || self.unwatched) && !m.over).map(|m| m.until.unwrap_or(0.0)).reduce(f64::min)
    }

    /// What an image shows at the moment, for painting it.
    /// `plain` is for images that are not to be turned as they say.
    pub(crate) fn shown(&mut self, url: &str, plain: bool) -> Option<Rc<Bitmap>> {
        if let Some(m) = self.moving.get_mut(url) {
            m.seen = true;
            if m.shown.is_some() {
                return m.shown.clone();
            }
        }
        let b = self.images.get(url)?;
        if !plain || b.turned < 2 {
            return Some(b.clone());
        }
        let key = (Rc::as_ptr(b) as usize, 0, 0, false);
        Some(self.scaled.entry(key).or_insert_with(|| Rc::new(b.unturned())).clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_follow_each_other() {
        let picture = |v: u8| Bitmap::from_rgba(1, 1, &[v, 0, 0, 255]);
        let mut r = Resources::default();
        r.add_image("a", picture(1));
        let all = move || Some(Box::new([(picture(1), 100.0), (picture(2), 50.0)].into_iter()) as Pictures);
        r.move_image("a", Some(1), Box::new(all));
        assert_eq!(r.images_wake(), None);
        assert!(!r.step_images(0.0));
        let seen = |r: &mut Resources| r.shown("a", false).unwrap().pixels[0][0];
        assert_eq!(seen(&mut r), 1);
        assert_eq!(r.images_wake(), Some(0.0));
        assert!(!r.step_images(10.0));
        assert_eq!(r.images_wake(), Some(110.0));
        for (now, v) in [(110.0, 2), (160.0, 1), (260.0, 2)] {
            assert!(r.step_images(now));
            assert_eq!(seen(&mut r), v);
        }
        assert!(!r.step_images(310.0));
        assert_eq!((seen(&mut r), r.images_wake()), (2, None));
    }
}
