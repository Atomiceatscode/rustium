//! What was drawn on a page, step by step. It is drawn for real afterwards,
//! by several threads at once, and only where it is not as it was before.

use crate::bitmap::{GradientPaint, ImagePaint};
use crate::blend::{composite, Operator};
use crate::effects::place;
use crate::canvas::{alone, Bounds, Canvas, Clip, Matrix, Paint, Path, Pixel, Rect};
use rustium_dom::quick::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// A paint that can be kept.
pub enum Ink {
    Solid(Pixel),
    Image(ImagePaint),
    Gradient(Box<GradientPaint>),
}

impl Ink {
    fn paint(&self) -> &dyn Paint {
        match self {
            Ink::Solid(p) => p,
            Ink::Image(p) => p,
            Ink::Gradient(p) => &**p,
        }
    }
    fn mark(&self, h: &mut impl Hasher) {
        match self {
            Ink::Solid(p) => p.hash(h),
            Ink::Image(p) => (p.bitmap.width, p.bitmap.height, p.smooth).hash(h),
            Ink::Gradient(_) => 1.hash(h),
        }
    }
    /// Whether another one is the same after moving down by `dy`.
    fn is(&self, old: &Ink, dy: i32) -> bool {
        match (self, old) {
            (Ink::Solid(a), Ink::Solid(b)) => a == b,
            (Ink::Image(a), Ink::Image(b)) => a.is(b, dy),
            (Ink::Gradient(a), Ink::Gradient(b)) => a.is(b, dy),
            _ => false,
        }
    }
}

enum What {
    Path(Path, Matrix, Ink),
    Rect(Rect, Matrix, Ink),
    /// Where the coverage is among all of it, and what it covers.
    Mask(Range<usize>, Bounds, Ink),
    Layer(Canvas, f32),
    Composite(Canvas, Operator),
    /// A layer that is drawn along with the rest.
    Group(Box<Record>, f32, Operator),
}

struct Step {
    what: What,
    clip: Clip,
    /// Nothing outside of this changes.
    area: Bounds,
    /// The same for steps that differ only in their place.
    mark: u64,
}

#[derive(Default)]
pub struct Record {
    steps: Vec<Step>,
    coverage: Vec<u8>,
    /// How many steps are among the pixels already.
    done: usize,
}

// SAFETY: what can be done with a shared one only reads the steps. Pictures
// are borrowed for it, and never counted anew.
unsafe impl Sync for Record {}

const NOTHING: Bounds = Bounds { x0: 0, y0: 0, x1: 0, y1: 0 };

fn same_place(a: &Matrix, b: &Matrix, dy: i32) -> bool {
    let near = |a: f32, b: f32| (a - b).abs() < 0.01;
    a.0[..4] == b.0[..4] && near(a.0[4], b.0[4]) && near(a.0[5], b.0[5] + dy as f32)
}
/// What is left of an area without another, in up to four pieces.
fn without(b: Bounds, p: &Bounds) -> [Bounds; 4] {
    let c = b.intersect(p);
    if c.is_empty() {
        let none = Bounds { x1: b.x0, ..b };
        return [b, none, none, none];
    }
    [Bounds { y1: c.y0, ..b }, Bounds { y0: c.y1, ..b }, Bounds { x1: c.x0, y0: c.y0, y1: c.y1, ..b }, Bounds { x0: c.x1, y0: c.y0, y1: c.y1, ..b }]
}
fn down(b: &Bounds, dy: i32) -> Bounds {
    Bounds { y0: b.y0 + dy, y1: b.y1 + dy, ..*b }
}

impl Record {
    fn add(&mut self, what: What, clip: &Clip, area: Bounds) {
        let mut h = DefaultHasher::new();
        std::mem::discriminant(&what).hash(&mut h);
        let place = |m: &Matrix, h: &mut DefaultHasher| m.0[..4].iter().for_each(|v| v.to_bits().hash(h));
        match &what {
            What::Path(p, m, ink) => {
                place(m, &mut h);
                p.polygons.iter().for_each(|p| (p.len(), p.first().map(|p| p.0.to_bits())).hash(&mut h));
                ink.mark(&mut h);
            }
            What::Rect(r, m, ink) => {
                place(m, &mut h);
                [r.x0, r.x1].map(f32::to_bits).hash(&mut h);
                ink.mark(&mut h);
            }
            What::Mask(at, b, ink) => {
                (b.x0, b.x1).hash(&mut h);
                // A few in the middle tell most of them apart.
                let all = &self.coverage[at.clone()];
                all[all.len() / 2..][..all.len().min(64) / 2].hash(&mut h);
                ink.mark(&mut h);
            }
            What::Layer(_, opacity) => opacity.to_bits().hash(&mut h),
            What::Composite(_, op) => (*op as u8).hash(&mut h),
            What::Group(_, opacity, op) => (opacity.to_bits(), *op as u8).hash(&mut h),
        }
        self.steps.push(Step { what, clip: clip.clone(), area, mark: h.finish() });
    }

    pub fn path(&mut self, path: &Path, m: &Matrix, ink: Ink, clip: &Clip, area: Bounds) {
        self.add(What::Path(path.clone(), *m, ink), clip, area);
    }
    pub fn rect(&mut self, r: &Rect, m: &Matrix, ink: Ink, clip: &Clip, area: Bounds) {
        self.add(What::Rect(*r, *m, ink), clip, area);
    }
    pub fn mask(&mut self, data: &[u8], at: Bounds, ink: Ink, clip: &Clip, area: Bounds) {
        let from = self.coverage.len();
        self.coverage.extend_from_slice(data);
        self.add(What::Mask(from..self.coverage.len(), at, ink), clip, area);
    }
    pub fn layer(&mut self, layer: &Canvas, opacity: f32, area: Bounds) {
        self.add(What::Layer(layer.kept(), opacity), &Clip::new(area), area);
    }
    pub fn composite(&mut self, layer: &Canvas, op: Operator, clip: &Clip, area: Bounds) {
        self.add(What::Composite(layer.kept(), op), clip, area);
    }

    /// A layer of which only the steps are known. `bounds` are those of what
    /// it goes on.
    pub fn group(&mut self, layer: Box<Record>, opacity: f32, op: Operator, clip: &Clip, bounds: &Bounds) {
        let mut area = clip.bounds.intersect(bounds);
        if op.leaves() {
            area = area.intersect(&layer.area());
        }
        if !area.is_empty() && !(layer.steps.is_empty() && op.leaves()) {
            self.add(What::Group(layer, opacity, op), clip, area);
        }
    }
    /// Around everything that it draws.
    pub fn area(&self) -> Bounds {
        self.steps.iter().fold(NOTHING, |a, s| a.unite(&s.area))
    }

    fn draw(&self, s: &Step, to: &mut Canvas) {
        match &s.what {
            What::Path(p, m, ink) => to.fill_path(p, m, ink.paint(), &s.clip),
            What::Rect(r, m, ink) => to.fill_rect(r, m, ink.paint(), &s.clip),
            What::Mask(at, b, ink) => to.fill_coverage(&self.coverage[at.clone()], b, ink.paint(), &s.clip),
            What::Layer(l, opacity) => to.draw_layer(l, *opacity),
            What::Composite(l, op) => composite(to, l, *op, &s.clip),
            What::Group(r, opacity, op) => {
                let b = s.area.intersect(&to.bounds());
                if !b.is_empty() {
                    let mut layer = Canvas::layer(&b);
                    r.look(&mut layer);
                    place(to, &layer, *opacity, *op, &s.clip);
                }
            }
        }
    }

    /// Draws what is left to draw, within some parts of a canvas.
    pub fn settle(&mut self, to: &mut Canvas, parts: &[Bounds]) {
        struct Team<'a>(&'a Record);
        struct Whole<'a>(&'a mut Canvas);
        // SAFETY: this one draws for real, so there are no steps in it.
        unsafe impl Send for Whole<'_> {}
        debug_assert!(to.notes().is_none());
        impl Team<'_> {
            fn band(&self, from: &Mutex<Whole>, b: &Bounds) {
                let r = self.0;
                let mut c = Canvas::layer(b);
                if r.done > 0 {
                    c.copy_from(from.lock().unwrap_or_else(|e| e.into_inner()).0, b);
                }
                for s in &r.steps[r.done..] {
                    if !s.area.intersect(b).is_empty() {
                        r.draw(s, &mut c);
                    }
                }
                from.lock().unwrap_or_else(|e| e.into_inner()).0.copy_from(&c, &c.used());
            }
        }
        // More bands than threads, as some are quicker than others.
        const HIGH: i32 = 64;
        const SMALL: i64 = 40_000;
        let mut bands = Vec::new();
        let mut size = 0;
        for p in parts {
            size += (p.x1 - p.x0) as i64 * (p.y1 - p.y0) as i64;
            let many = if size < SMALL { 1 } else { ((p.y1 - p.y0) / HIGH).max(1) };
            let edge = |i: i32| p.y0 + ((p.y1 - p.y0) as i64 * i as i64 / many as i64) as i32;
            bands.extend((0..many).map(|i| Bounds { y0: edge(i), y1: edge(i + 1), ..*p }));
        }
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8).min(bands.len());
        let (team, to, next) = (Team(self), Mutex::new(Whole(to)), AtomicUsize::new(0));
        let work = || {
            while let Some(b) = bands.get(next.fetch_add(1, Ordering::Relaxed)) {
                team.band(&to, b);
            }
        };
        if threads < 2 || size < SMALL {
            work();
        } else {
            std::thread::scope(|s| {
                (1..threads).for_each(|_| drop(s.spawn(|| alone(work))));
                alone(work);
            });
        }
        self.done = self.steps.len();
    }

    /// Draws a part of it as it is so far, to look at.
    pub fn look(&self, to: &mut Canvas) {
        let b = to.bounds();
        self.steps.iter().filter(|s| !s.area.intersect(&b).is_empty()).for_each(|s| self.draw(s, to));
    }

    /// Whether some of it had to be drawn before all was known.
    pub fn is_mixed(&self) -> bool {
        self.done > 0
    }

    /// Whether a step does the same as an earlier one, moved down by `dy`.
    /// Returns what is different all the same.
    fn compare(&self, s: &Step, old: &Record, o: &Step, dy: i32, seen: &Bounds) -> Option<Vec<Bounds>> {
        let clips = |a: &Clip, b: &Clip| a.is(b, dy, seen);
        // What is seen of plain areas counts, not where they end elsewhere.
        if let (What::Rect(p, m, Ink::Solid(i)), What::Rect(q, n, Ink::Solid(j))) = (&s.what, &o.what) {
            if i == j && s.clip.is_plain() && o.clip.is_plain() && m.is_axis_aligned() && n.is_axis_aligned() {
                let part = |r: Rect, c: &Clip, dy: i32| {
                    let c = down(&c.bounds, dy).intersect(seen);
                    let dy = dy as f32;
                    Rect { y0: r.y0 + dy, y1: r.y1 + dy, ..r }.intersect(&Rect { x0: c.x0 as f32, y0: c.y0 as f32, x1: c.x1 as f32, y1: c.y1 as f32 })
                };
                let (a, b) = (part(p.map(m), &s.clip, 0), part(q.map(n), &o.clip, dy));
                let near = |a: f32, b: f32| (a - b).abs() < 0.01;
                if near(a.x0, b.x0) && near(a.x1, b.x1) && near(a.y0, b.y0) && near(a.y1, b.y1) || a.is_empty() && b.is_empty() {
                    return Some(Vec::new());
                }
            }
        }
        let same = match (&s.what, &o.what) {
            (What::Path(p, m, i), What::Path(q, n, j)) => same_place(m, n, dy) && i.is(j, dy) && p == q,
            (What::Rect(p, m, i), What::Rect(q, n, j)) => same_place(m, n, dy) && i.is(j, dy) && p == q,
            (What::Mask(a, b, i), What::Mask(p, q, j)) => *b == down(q, dy) && i.is(j, dy) && self.coverage[a.clone()] == old.coverage[p.clone()],
            (What::Layer(a, i), What::Layer(b, j)) if i == j => return a.unlike(b, dy, seen).map(|b| vec![b]),
            (What::Composite(a, i), What::Composite(b, j)) if i == j && clips(&s.clip, &o.clip) => {
                return a.unlike(b, dy, seen).map(|b| vec![b]);
            }
            (What::Group(a, i, k), What::Group(b, j, l)) if i == j && k == l && clips(&s.clip, &o.clip) => {
                let mut all = Vec::new();
                a.differences(b, dy, seen, &mut |b| all.push(b));
                return Some(all);
            }
            _ => return None,
        };
        (same && clips(&s.clip, &o.clip)).then(Vec::new)
    }

    /// The parts of a canvas that look different from an earlier one, which
    /// has been moved down by `dy`. Nothing if that is most of it.
    pub fn changes(&self, old: &Record, dy: i32, all: &Bounds) -> Option<Vec<Bounds>> {
        let seen = all.intersect(&down(all, dy));
        let mut parts = Vec::new();
        if dy > 0 {
            parts.push(Bounds { y1: all.y0 + dy, ..*all });
        } else if dy < 0 {
            parts.push(Bounds { y0: all.y1 + dy, ..*all });
        }
        let mut add = |b: Bounds| {
            // Only what is not among them already.
            let mut left = vec![b.intersect(&seen)];
            left.retain(|b| !b.is_empty());
            if let Some(b) = left.first().copied() {
                parts.retain(|p| p.intersect(&b) != *p);
            }
            for p in &parts {
                left = left.into_iter().flat_map(|b| without(b, p)).filter(|b| !b.is_empty()).collect();
            }
            parts.append(&mut left);
            while parts.len() > 32 {
                // The two that waste the least together.
                let size = |b: &Bounds| (b.x1 - b.x0) as i64 * (b.y1 - b.y0) as i64;
                let pairs = (0..parts.len()).flat_map(|i| (0..i).map(move |j| (i, j)));
                let Some((i, j)) = pairs.min_by_key(|&(i, j)| size(&parts[i].unite(&parts[j])) - size(&parts[i]) - size(&parts[j])) else { return };
                let mut b = parts.swap_remove(i);
                b = b.unite(&parts.swap_remove(j));
                while let Some(i) = parts.iter().position(|p| !p.intersect(&b).is_empty()) {
                    b = b.unite(&parts.swap_remove(i));
                }
                parts.push(b);
            }
        };
        self.differences(old, dy, &seen, &mut add);
        let size = |b: &Bounds| (b.x1 - b.x0) as i64 * (b.y1 - b.y0) as i64;
        (parts.iter().map(size).sum::<i64>() * 3 < size(all) * 2).then_some(parts)
    }

    fn differences(&self, old: &Record, dy: i32, seen: &Bounds, add: &mut dyn FnMut(Bounds)) {
        let (new, was) = (&self.steps, &old.steps);
        // Most of the time only a few in the middle are different.
        let mut from = 0;
        while from < new.len().min(was.len()) && new[from].mark == was[from].mark {
            let Some(b) = self.compare(&new[from], old, &was[from], dy, seen) else { break };
            b.into_iter().for_each(&mut *add);
            from += 1;
        }
        let mut tail = 0;
        while tail < new.len().min(was.len()) - from {
            let (s, o) = (&new[new.len() - 1 - tail], &was[was.len() - 1 - tail]);
            let Some(b) = (s.mark == o.mark).then(|| self.compare(s, old, o, dy, seen)).flatten() else { break };
            b.into_iter().for_each(&mut *add);
            tail += 1;
        }
        let (new, was) = (&new[from..new.len() - tail], &was[from..was.len() - tail]);
        let mut places: HashMap<u64, Vec<usize>> = HashMap::default();
        was.iter().enumerate().for_each(|(i, o)| places.entry(o.mark).or_default().push(i));
        let mut next = 0;
        for s in new {
            let list = places.get(&s.mark).map_or(&[][..], |l| &l[l.partition_point(|&i| i < next)..]);
            // Things that repeat are not looked at forever.
            let found = list.iter().take(50).find_map(|&i| Some((i, self.compare(s, old, &was[i], dy, seen)?)));
            match found {
                Some((i, b)) => {
                    was[next..i].iter().for_each(|o| add(down(&o.area, dy)));
                    b.into_iter().for_each(&mut *add);
                    next = i + 1;
                }
                None => add(s.area),
            }
        }
        was[next..].iter().for_each(|o| add(down(&o.area, dy)));
    }
}

/// A page as it was drawn last.
#[derive(Default)]
pub struct Drawn {
    last: Option<(Record, Vec<Pixel>, Bounds, i32)>,
    /// Pages that are drawn once are not kept.
    again: bool,
}

impl Drawn {
    /// Finishes a canvas on which a page was only recorded. `top` is how far
    /// the page has scrolled, in pixels.
    pub fn finish(&mut self, canvas: &mut Canvas, top: i32) {
        let Some(mut record) = canvas.take_record() else { return };
        let (all, last) = (canvas.bounds(), self.last.take());
        let (mut parts, mixed) = (None, record.is_mixed());
        if let Some((old, pixels, bounds, was)) = last.filter(|l| !mixed && l.2 == all) {
            let mut dy = was - top;
            if dy.abs() >= bounds.y1 - bounds.y0 {
                dy = 0;
            }
            parts = record.changes(&old, dy, &all);
            if parts.is_some() {
                canvas.moved_from(pixels, dy);
            }
        }
        record.settle(canvas, parts.as_deref().unwrap_or(&[all]));
        let how = std::env::var("RUSTIUM_DRAW").unwrap_or_default();
        if let (Some(parts), "check") = (&parts, &*how) {
            let mut whole = Canvas::layer(&all);
            record.done = 0;
            record.settle(&mut whole, &[all]);
            let far = |(a, b): &(&Pixel, &Pixel)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 3);
            let off = canvas.pixels.iter().zip(&whole.pixels).filter(far).count();
            let first = canvas.pixels.iter().zip(&whole.pixels).position(|p| far(&p)).unwrap_or(0) as i32;
            let size: i32 = parts.iter().map(|b| (b.x1 - b.x0) * (b.y1 - b.y0)).sum();
            eprintln!("{} steps, {} parts, {}% drawn, {off} pixels off from {},{}", record.steps.len(), parts.len(), size * 100 / canvas.pixels.len() as i32, first % canvas.width, first / canvas.width);
        }
        if std::mem::replace(&mut self.again, true) && how != "whole" {
            // The next one may begin where this one did.
            self.last = (!mixed).then(|| (record, canvas.pixels.clone(), all, top));
        }
    }
    pub fn forget(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Mask;

    const ALL: Bounds = Bounds { x0: 0, y0: 0, x1: 300, y1: 400 };

    /// A page with a picture, text, a layer and a box that stays in place.
    fn page(c: &mut Canvas, top: i32, extra: bool) {
        let clip = Clip::new(ALL);
        let m = Matrix::translate(0.0, -top as f32);
        c.fill_rect(&Rect::new(0.0, 0.0, 300.0, 400.0), &Matrix::IDENTITY, &[255; 4], &clip);
        for i in 0..40 {
            let y = i as f32 * 30.0;
            let round = clip.intersect(&Rect::new(5.0, y, 90.0, 25.0), &[(8.0, 8.0); 4], &m);
            c.fill_rect(&Rect::new(0.0, y, 100.0, 25.0), &m, &[(i * 6) as u8, 90, 20, 255], &round);
            c.fill_path(&Path::rounded(&Rect::new(110.3, y + 0.4, 40.0, 20.0), &[(6.0, 6.0); 4]), &m, &[0, (i * 5) as u8, 90, 120 + i as u8], &clip);
            let b = Bounds { x0: 0, y0: 0, x1: 9, y1: 9 };
            let mask = Mask { bounds: b, data: (0..81).map(|v| (v * 3 + i) as u8).collect() };
            c.fill_mask(&mask, 200, y as i32 - top, &[9, 9, 90, 255], &clip);
        }
        let mut layer = Canvas::layer(&Bounds { x0: 20, y0: 200 - top, x1: 260, y1: 300 - top }.intersect(&ALL));
        layer.fill_rect(&Rect::new(30.0, 210.0, 60.0, 60.0), &m, &[200, 0, 0, 255], &clip);
        c.draw_layer(&layer, 0.5);
        composite(c, &layer, Operator::Multiply, &clip.intersect(&Rect::new(0.0, 0.0, 60.0, 400.0), &[(9.0, 9.0); 4], &Matrix::IDENTITY));
        let mut group = Canvas::group(&ALL);
        group.fill_rect(&Rect::new(100.0, 350.0, 90.0, 90.0), &m, &[0, 120, 0, 255], &clip);
        if extra {
            group.fill_rect(&Rect::new(152.0, 101.0, 5.0, 5.0), &m, &[0, 120, 0, 255], &clip);
        }
        c.place(group, 0.7, Operator::Screen, &clip);
        if extra {
            c.fill_rect(&Rect::new(150.0, 100.0, 20.0, 20.0), &m, &[1, 2, 3, 255], &clip);
        }
        c.fill_rect(&Rect::new(0.0, 0.0, 300.0, 30.0), &Matrix::IDENTITY, &[20, 40, 60, 255], &clip);
    }

    #[test]
    fn drawing_the_changes_is_like_drawing_all() {
        let mut drawn = Drawn::default();
        for (i, (top, extra)) in [(0, false), (0, false), (0, true), (0, false), (50, false), (53, true), (20, true), (900, false), (870, false), (0, false)].into_iter().enumerate() {
            let mut plain = Canvas::new(300, 400);
            page(&mut plain, top, extra);
            let mut c = Canvas::new(300, 400);
            c.record();
            page(&mut c, top, extra);
            drawn.finish(&mut c, top);
            let off = c.pixels.iter().zip(&plain.pixels).filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 1)).count();
            assert_eq!(off, 0, "frame {i}");
        }
    }

    #[test]
    fn little_changes_are_little_work() {
        let record = |top, extra| {
            let mut c = Canvas::new(300, 400);
            c.record();
            page(&mut c, top, extra);
            c.take_record().unwrap()
        };
        let (a, b) = (record(0, false), record(0, true));
        assert_eq!(b.changes(&a, 0, &ALL).unwrap(), [Bounds { x0: 149, y0: 99, x1: 171, y1: 121 }]);
        assert_eq!(a.changes(&record(0, false), 0, &ALL).unwrap(), []);
        // Scrolling shows a new strip, and leaves the box at the top alone.
        let parts = record(10, false).changes(&a, -10, &ALL).unwrap();
        let size: i32 = parts.iter().map(|b| (b.x1 - b.x0) * (b.y1 - b.y0)).sum();
        assert!(size < 40_000, "{parts:?}");
    }
}
