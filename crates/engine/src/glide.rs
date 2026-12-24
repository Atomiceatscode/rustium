//! Where the page and the boxes in it are scrolled to, and how they get there.

use std::collections::HashMap;

use rustium_dom::NodeId;

use crate::core::Core;

/// Whether to scroll at once or bit by bit.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Pace {
    /// As the `scroll-behavior` property says.
    Auto,
    Instant,
    Smooth,
}

/// Something on its way to a place.
struct Glide {
    id: u32,
    from: (f32, f32),
    to: (f32, f32),
    /// Known from the first frame on.
    start: Option<f64>,
    /// How long it takes in milliseconds.
    took: f64,
}

/// What is scrolling now. The page has no node.
#[derive(Default)]
pub(crate) struct Glides {
    list: HashMap<Option<NodeId>, Glide>,
    last: u32,
    /// What has ended, and whether that was too early.
    pub done: Vec<(u32, bool)>,
}

impl Glides {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty() && self.done.is_empty()
    }
}

/// How far along something is that starts and ends slowly.
fn ease(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

impl Core {
    pub(crate) fn scrolled_to(&self, at: Option<NodeId>) -> (f32, f32) {
        match at {
            Some(n) => self.scroll.elements.get(&n).copied().unwrap_or_default(),
            None => self.scroll.page,
        }
    }
    fn is_smooth(&self, at: Option<NodeId>, pace: Pace) -> bool {
        let says = || {
            let s = self.styles.get(at.or(self.doc.document_element())?)?;
            Some(s.raw("scroll-behavior")?.iter().any(|t| t.is_ident("smooth")))
        };
        pace == Pace::Smooth || pace == Pace::Auto && says() == Some(true)
    }

    pub(crate) fn is_gliding(&self, at: Option<NodeId>) -> bool {
        self.glides.list.contains_key(&at)
    }

    /// Ends the way something was on.
    pub(crate) fn stop_glide(&mut self, at: Option<NodeId>) {
        if let Some(g) = self.glides.list.remove(&at) {
            self.glides.done.push((g.id, true));
            self.moved(at, true);
        }
    }

    /// Whether anything is on its way or about to be.
    pub(crate) fn is_moving(&self) -> bool {
        !self.glides.is_empty() || !self.snaps.loose.is_empty()
    }

    /// Scrolls to a place that is known to exist, or to where something comes
    /// to rest near it. `by` says that this is meant as a direction. Returns
    /// what will be in `Glides::done` once it is there, if that takes a while.
    pub(crate) fn move_to(&mut self, at: Option<NodeId>, to: (f32, f32), pace: Pace, by: bool) -> Option<u32> {
        let to = self.rest_at(at, to, by);
        self.snaps.loose.remove(&at);
        self.snaps.moved.insert(at);
        let id = self.put(at, to, pace);
        if id.is_some() { self.foretell(at, to) } else { self.rested(at) }
        id
    }

    /// Scrolls to exactly this place.
    pub(crate) fn put(&mut self, at: Option<NodeId>, to: (f32, f32), pace: Pace) -> Option<u32> {
        let from = self.scrolled_to(at);
        let smooth = self.is_smooth(at, pace);
        if let Some(g) = self.glides.list.get(&at).filter(|g| smooth && g.to == to) {
            return Some(g.id);
        }
        // Something new begins where the last way ended.
        if let Some(g) = self.glides.list.remove(&at) {
            self.glides.done.push((g.id, true));
        }
        if from == to {
            return None;
        }
        if !smooth {
            self.set_scroll(at, to, true);
            return None;
        }
        let far = (to.0 - from.0).hypot(to.1 - from.1) as f64;
        self.glides.last += 1;
        let id = self.glides.last;
        self.glides.list.insert(at, Glide { id, from, to, start: None, took: (120.0 + far.sqrt() * 9.0).min(700.0) });
        Some(id)
    }

    fn set_scroll(&mut self, at: Option<NodeId>, to: (f32, f32), end: bool) {
        match at {
            Some(n) => drop(self.scroll.elements.insert(n, to)),
            None => self.scroll.page = to,
        }
        self.moved(at, end);
    }

    /// Goes on with what is on its way.
    pub(crate) fn step_glides(&mut self, now: f64) {
        self.catch_loose(now);
        let mut all: Vec<_> = self.glides.list.keys().copied().collect();
        all.sort();
        for at in all {
            let Some(g) = self.glides.list.get_mut(&at) else { continue };
            let t = ((now - *g.start.get_or_insert(now)) / g.took).clamp(0.0, 1.0) as f32;
            let (e, id, from, to) = (ease(t), g.id, g.from, g.to);
            let place = if t < 1.0 { (from.0 + (to.0 - from.0) * e, from.1 + (to.1 - from.1) * e) } else { to };
            if t >= 1.0 {
                self.glides.list.remove(&at);
                self.glides.done.push((id, false));
            }
            if t >= 1.0 {
                match at {
                    Some(n) => drop(self.scroll.elements.insert(n, place)),
                    None => self.scroll.page = place,
                }
                self.rested(at);
            }
            if t > 0.0 {
                self.set_scroll(at, place, t >= 1.0);
            }
        }
    }
}
