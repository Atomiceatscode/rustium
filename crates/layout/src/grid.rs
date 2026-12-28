//! Grid layout (CSS Grid 2). Masonry is not implemented.

use crate::align::{fills, own, Course};
use crate::boxes::*;
use crate::*;
use rustium_css::grid::{areas, subgrid_names, unfold};

/// Implicit grids larger than this are clamped, as the specification permits.
const MAX_LINES: i32 = 10_000;

type Names = Vec<Vec<Rc<str>>>;

/// How large a track is at least.
#[derive(Clone, Copy, PartialEq)]
enum Least {
    Fixed(f32),
    Auto,
    MinContent,
    MaxContent,
}

/// How large a track is at most.
#[derive(Clone, Copy, PartialEq)]
enum Most {
    Fixed(f32),
    Auto,
    MinContent,
    MaxContent,
    Fit(f32),
    Flex(f32),
}

/// What the tracks are being sized for.
#[derive(Clone, Copy, PartialEq)]
enum Space {
    Definite(f32),
    MinContent,
    MaxContent,
}

/// What an item asks of the tracks it spans.
#[derive(Clone, Debug)]
struct Share {
    start: usize,
    end: usize,
    /// The minimum contribution, and those of the content.
    least: f32,
    min: f32,
    max: f32,
}

/// Which items share a baseline: the track at the side that they go to, and
/// whether that is its end.
type Base = (usize, bool);
/// How far the baselines are from that side.
type Bases = HashMap<Base, f32>;
/// Positions and sizes.
type Tracks<'a> = (&'a [f32], &'a [f32]);

/// Where an item goes to share a baseline.
#[derive(Clone, Copy)]
struct Aim {
    end: bool,
    shim: f32,
}

/// What a subgrid has between an edge of one of its tracks and that of the
/// track around it.
fn subgrid_edge((track, end): Base, count: usize, (before, after, half): (f32, f32, f32)) -> f32 {
    match end {
        false if track == 0 => before,
        true if track + 1 == count => after,
        _ => half,
    }
}

/// The tracks that a subgrid takes from its parent.
#[derive(Clone, Debug)]
pub(crate) struct Inherited {
    count: usize,
    names: Names,
    /// Position and size of each track within the content box, once known.
    tracks: Option<Vec<(f32, f32)>>,
    bases: Bases,
}

/// Which boxes are subgrids, and on which axis (0 for columns).
pub(crate) type Subgrids = HashMap<(BoxId, usize), Rc<Inherited>>;

/// The tracks on one axis.
struct Lines {
    tracks: Vec<Track>,
    /// Empty tracks of `auto-fit`.
    shut: Vec<bool>,
    /// Names of the explicit lines as given, and with those from areas.
    given: Names,
    names: Names,
    /// Implicit tracks before the explicit ones, and the number of those.
    lead: usize,
    explicit: usize,
    inherited: Option<Rc<Inherited>>,
}

/// One axis of an item's placement before auto-placement.
#[derive(Clone, Copy)]
enum Place {
    At(i32, i32),
    Span(i32),
}

struct GridItem {
    id: BoxId,
    /// Zero-based lines.
    rows: (usize, usize),
    cols: (usize, usize),
}

/// What is known about the height of a grid while its columns are sized.
#[derive(Default)]
struct Down<'a> {
    height: Option<f32>,
    /// Where the rows start, and their sizes.
    rows: Option<(&'a [f32], &'a [f32])>,
}

struct Grid {
    items: Vec<GridItem>,
    cols: Lines,
    rows: Lines,
}

/// The tracks after layout, for `getComputedStyle()`.
#[derive(Clone, Debug, PartialEq)]
pub struct UsedTracks {
    pub sizes: Vec<f32>,
    /// The names of each line, starting after the first implicit tracks.
    pub names: Vec<Vec<Rc<str>>>,
    pub lead: usize,
    pub subgrid: bool,
}

impl UsedTracks {
    pub fn text(&self) -> String {
        use rustium_css::cssom::num;
        use rustium_css::grid::names_text;
        if self.subgrid {
            return std::iter::once("subgrid".to_string()).chain(self.names.iter().map(|n| names_text(n))).collect::<Vec<_>>().join(" ");
        }
        let mut out = Vec::new();
        for i in 0..=self.sizes.len() {
            if let Some(n) = i.checked_sub(self.lead).and_then(|i| self.names.get(i)).filter(|n| !n.is_empty()) {
                out.push(names_text(n));
            }
            if let Some(s) = self.sizes.get(i) {
                out.push(num(*s) + "px");
            }
        }
        if self.sizes.is_empty() { "none".into() } else { out.join(" ") }
    }
}

// ---- tracks and lines -------------------------------------------------

/// The size of a track that counts towards how often a list repeats.
fn counted(t: &Track, space: Option<f32>) -> f32 {
    let v = match t {
        Track::Size(s) => definite(s, space),
        Track::MinMax(min, max) => {
            let min = definite(min, space);
            match &**max {
                Track::Size(s) => definite(s, space).map(|m| m.max(min.unwrap_or(0.0))).or(min),
                _ => min,
            }
        }
        Track::Fr(_) | Track::Fit(_) => None,
    };
    v.unwrap_or(0.0)
}

/// How often an automatic repetition fits. `space` is a size to fill, and
/// whether it may be exceeded.
fn repetitions(list: &[TrackItem], space: Option<(f32, bool)>, gap: f32) -> usize {
    let Some((space, over)) = space else { return 1 };
    let all = |n: usize| {
        let t = unfold(list, n).0;
        t.iter().map(|t| counted(&t.0, Some(space)).max(1.0) + gap).sum::<f32>()
    };
    let (none, one) = (unfold(list, 0).0.iter().map(|t| counted(&t.0, Some(space)) + gap).sum::<f32>(), all(1));
    let once = unfold(list, 1).0.len() - unfold(list, 0).0.len();
    let each = one - unfold(list, 0).0.iter().map(|t| counted(&t.0, Some(space)).max(1.0) + gap).sum::<f32>();
    let n = (space + gap - none) / each.max(0.001);
    let n = if over { (n - 0.001).ceil() } else { (n + 0.001).floor() };
    (n.max(1.0) as usize).min(MAX_LINES as usize / once.max(1)).max(1)
}

/// Finds the line that a name and a number stand for.
fn nth(lines: &Names, name: &str, n: i32) -> i32 {
    let last = lines.len() as i32 - 1;
    let mut all = lines.iter().enumerate().filter(|l| l.1.iter().any(|m| &**m == name)).map(|l| l.0 as i32);
    let count = all.clone().count() as i32;
    // All implicit lines count as having the name.
    if n > 0 {
        all.nth(n as usize - 1).unwrap_or(last + n - count)
    } else {
        let k = -n;
        if k <= count { all.nth((count - k) as usize).unwrap_or(0) } else { -(k - count) }
    }
}

/// The end of a span that starts at a line, or ends there.
fn span_from(lines: &Names, from: i32, n: u32, name: &Option<Rc<str>>, back: bool) -> i32 {
    let n = n.min(MAX_LINES as u32) as i32;
    let Some(name) = name else { return if back { from - n } else { from + n } };
    let last = lines.len() as i32 - 1;
    let has = |i: i32| lines[i as usize].iter().any(|m| m == name);
    // Of the implicit lines, only those beyond the explicit ones count.
    if back {
        let mut hits = (0..from.min(last + 1)).rev().filter(|&i| has(i));
        let count = hits.clone().count() as i32;
        return hits.nth(n as usize - 1).unwrap_or(from.min(0) - (n - count));
    }
    let mut hits = ((from + 1).max(0)..=last).filter(|&i| has(i));
    let count = hits.clone().count() as i32;
    hits.nth(n as usize - 1).unwrap_or(from.max(last) + n - count)
}

/// The line that is given, if it does not depend on the other one.
fn fixed_line(l: &GridLine, lines: &Names, is_end: bool) -> Option<i32> {
    let v = match l {
        GridLine::Line(n, None) if *n > 0 => n - 1,
        GridLine::Line(n, None) => lines.len() as i32 + n,
        GridLine::Line(n, Some(name)) => nth(lines, name, *n),
        GridLine::Name(n) => {
            let edge = format!("{n}{}", if is_end { "-end" } else { "-start" });
            match lines.iter().position(|l| l.iter().any(|m| **m == *edge)) {
                Some(i) => i as i32,
                None => nth(lines, n, 1),
            }
        }
        GridLine::Auto | GridLine::Span(..) => return None,
    };
    Some(v.clamp(-MAX_LINES, MAX_LINES))
}

/// Resolves a pair of grid lines. Explicit lines are zero-based.
fn placement(start: &GridLine, end: &GridLine, lines: &Names) -> Place {
    let clamp = |v: i32| v.clamp(-MAX_LINES, MAX_LINES);
    match (fixed_line(start, lines, false), fixed_line(end, lines, true)) {
        (Some(a), Some(b)) if a == b => Place::At(a, a + 1),
        (Some(a), Some(b)) => Place::At(a.min(b), a.max(b)),
        (Some(a), None) => Place::At(a, match end {
            GridLine::Span(n, name) => clamp(span_from(lines, a, *n, name, false)).max(a + 1),
            _ => a + 1,
        }),
        (None, Some(b)) => Place::At(
            match start {
                GridLine::Span(n, name) => clamp(span_from(lines, b, *n, name, true)).min(b - 1),
                _ => b - 1,
            },
            b,
        ),
        (None, None) => {
            // Named spans need a line to start from.
            let of = |l: &GridLine| match l {
                GridLine::Span(n, None) => Some((*n).min(MAX_LINES as u32) as i32),
                GridLine::Span(_, Some(_)) => Some(1),
                _ => None,
            };
            Place::Span(of(start).or(of(end)).unwrap_or(1))
        }
    }
}

/// The lines around an absolutely positioned box, without those that are
/// `auto` or outside of the grid.
fn absolute_lines(start: &GridLine, end: &GridLine, l: &Lines) -> (Option<usize>, Option<usize>) {
    let (a, b) = (fixed_line(start, &l.names, false), fixed_line(end, &l.names, true));
    let (a, b) = match (a, b) {
        (Some(a), Some(b)) if a > b => (Some(b), Some(a)),
        (Some(a), Some(b)) if a == b => (Some(a), None),
        (Some(a), None) => match end {
            GridLine::Span(n, name) => (Some(a), Some(span_from(&l.names, a, *n, name, false))),
            _ => (Some(a), None),
        },
        (None, Some(b)) => match start {
            GridLine::Span(n, name) => (Some(span_from(&l.names, b, *n, name, true)), Some(b)),
            _ => (None, Some(b)),
        },
        both => both,
    };
    let seen = |i: Option<i32>| i.map(|i| i + l.lead as i32).filter(|i| (0..=l.tracks.len() as i32).contains(i)).map(|i| i as usize);
    (seen(a), seen(b))
}

impl Lines {
    /// The edges of the area between two lines, infinite for the padding edge.
    fn area(&self, tracks: &[(f32, f32)], start: &GridLine, end: &GridLine) -> (f32, f32) {
        let (a, b) = absolute_lines(start, end, self);
        let (first, last) = (tracks.first().map_or(0.0, |t| t.0), tracks.last().map_or(0.0, |t| t.0 + t.1));
        let start = a.map(|a| tracks.get(a).map_or(last, |t| t.0));
        let end = b.map(|b| b.checked_sub(1).and_then(|b| tracks.get(b)).map_or(first, |t| t.0 + t.1));
        (start.unwrap_or(f32::NEG_INFINITY), end.unwrap_or(f32::INFINITY))
    }
    /// The gap before each track. Those around empty tracks become one.
    fn gaps(&self, gap: f32) -> Vec<f32> {
        let mut any = false;
        self.shut.iter().map(|shut| if *shut { 0.0 } else if std::mem::replace(&mut any, true) { gap } else { 0.0 }).collect()
    }
}

/// The tracks of a grid for the absolutely positioned boxes inside.
pub(crate) struct Areas {
    lines: [Lines; 2],
    /// Position and size of the tracks within the content box.
    tracks: [Vec<(f32, f32)>; 2],
    /// The width of the content, with text from right to left.
    mirror: Option<f32>,
}

impl Areas {
    /// The edges of the area that a box asks for.
    pub fn of(&self, s: &ComputedStyle) -> [f32; 4] {
        let p = &s.grid_placement;
        let (mut l, mut r) = self.lines[0].area(&self.tracks[0], &p[1], &p[3]);
        let (t, b) = self.lines[1].area(&self.tracks[1], &p[0], &p[2]);
        if let Some(w) = self.mirror {
            (l, r) = (w - r, w - l);
        }
        [l, t, r, b]
    }
}

/// Which cells are taken, as ranges in each line of the major axis.
#[derive(Default)]
struct Occupied(HashMap<i32, Vec<(i32, i32)>>);

impl Occupied {
    /// The end of something in the way.
    fn blocked(&self, a: (i32, i32), b: (i32, i32)) -> Option<i32> {
        (a.0..a.1).filter_map(|i| self.0.get(&i)).flatten().filter(|t| t.0 < b.1 && t.1 > b.0).map(|t| t.1).max()
    }
    fn fill(&mut self, a: (i32, i32), b: (i32, i32)) {
        (a.0..a.1).for_each(|i| self.0.entry(i).or_default().push(b));
    }
}

impl Layouter<'_> {
    /// The tracks that the container itself asks for on an axis.
    fn explicit(&mut self, id: BoxId, axis: usize, space: Option<(f32, bool)>, gap: f32) -> (Lines, Vec<bool>) {
        let s = self.style(id);
        let list = if axis == 0 { &s.grid_columns } else { &s.grid_rows };
        let named = areas(&s.grid_areas).unwrap_or_default();
        let wide = if axis == 0 { s.grid_areas.first().map_or(0, Vec::len) } else { s.grid_areas.len() };
        let is_subgrid = matches!(list.first(), Some(TrackItem::Subgrid));
        let inherited = self.subgrids.get(&(id, axis)).filter(|_| is_subgrid).cloned();
        let (tracks, mut given): (Vec<(Track, bool)>, Names) = match &inherited {
            Some(i) => (vec![(Track::Size(Size::Auto), false); i.count], subgrid_names(list, i.count)),
            None if is_subgrid => (Vec::new(), vec![Vec::new()]),
            None => unfold(list, repetitions(list, space, gap)),
        };
        let explicit = if inherited.is_some() { tracks.len() } else { tracks.len().max(wide) };
        given.resize(explicit + 1, Vec::new());
        let mut names = given.clone();
        for a in &named {
            let (start, end) = if axis == 0 { (a.3, a.4) } else { (a.1, a.2) };
            if start <= explicit {
                names[start].push(format!("{}-start", a.0).into());
                names[end.min(explicit)].push(format!("{}-end", a.0).into());
            }
        }
        if let Some(i) = &inherited {
            for (l, more) in names.iter_mut().zip(&i.names) {
                l.extend(more.iter().cloned());
            }
        }
        let fit = tracks.iter().map(|t| t.1).collect();
        let tracks = tracks.into_iter().map(|t| t.0).collect();
        (Lines { tracks, shut: Vec::new(), given, names, lead: 0, explicit, inherited }, fit)
    }

    /// Finds the place of each item (§8.5).
    fn build_grid(&mut self, id: BoxId, items: Vec<BoxId>, w: Option<(f32, bool)>, h: Option<(f32, bool)>) -> Grid {
        let s = self.style(id);
        let (mut cols, col_fit) = self.explicit(id, 0, w, resolve_gap(&s.column_gap, w.map(|w| w.0)));
        let (mut rows, row_fit) = self.explicit(id, 1, h, resolve_gap(&s.row_gap, h.map(|h| h.0)));

        // `major` is the axis auto-placement grows along.
        let (by_column, dense) = s.grid_auto_flow;
        let mut taken = Occupied::default();
        let mut placed: Vec<Option<((i32, i32), (i32, i32))>> = Vec::new();
        let mut wanted = Vec::new();
        for &i in &items {
            let st = self.style(i);
            let p = &st.grid_placement;
            let place = |start: &GridLine, end: &GridLine, l: &Lines, list: &[TrackItem]| {
                let mut at = placement(start, end, &l.names);
                // A subgrid spans as many tracks as it has names for.
                if matches!((start, end, list.first()), (GridLine::Auto, GridLine::Auto, Some(TrackItem::Subgrid))) {
                    at = Place::Span((subgrid_names(list, 0).len() as i32 - 1).max(1));
                }
                if l.inherited.is_some() {
                    // There are no implicit tracks in subgrids.
                    let n = (l.explicit as i32).max(1);
                    at = match at {
                        Place::At(a, b) => {
                            let a = a.clamp(0, n - 1);
                            Place::At(a, b.clamp(a + 1, n))
                        }
                        Place::Span(k) => Place::Span(k.min(n)),
                    };
                }
                at
            };
            let r = place(&p[0], &p[2], &rows, &st.grid_rows);
            let c = place(&p[1], &p[3], &cols, &st.grid_columns);
            let (major, minor) = if by_column { (c, r) } else { (r, c) };
            wanted.push((major, minor));
            placed.push(match (major, minor) {
                (Place::At(a, b), Place::At(c, d)) => {
                    taken.fill((a, b), (c, d));
                    Some(((a, b), (c, d)))
                }
                _ => None,
            });
        }
        let (minor_lines, major_lines) = if by_column { (&rows, &cols) } else { (&cols, &rows) };
        let (mut lo, mut hi) = (0, (minor_lines.explicit as i32).max(1));
        for w in &wanted {
            if let Place::At(a, b) = w.1 {
                (lo, hi) = (lo.min(a), hi.max(b));
            }
        }
        let bounded = minor_lines.inherited.is_some();
        // Items locked to a major position come first.
        let mut cursors: HashMap<i32, i32> = HashMap::default();
        for (p, w) in placed.iter_mut().zip(&wanted) {
            if let (None, Place::At(a, b), Place::Span(n)) = (&*p, w.0, w.1) {
                let mut c = if dense { lo } else { cursors.get(&a).copied().unwrap_or(lo) };
                while let Some(end) = taken.blocked((a, b), (c, c + n)) {
                    c = end;
                }
                if bounded {
                    c = c.min(hi - n);
                }
                cursors.insert(a, c + n);
                taken.fill((a, b), (c, c + n));
                *p = Some(((a, b), (c, c + n)));
            }
        }
        for (p, w) in placed.iter().zip(&wanted) {
            hi = hi.max(p.map_or(0, |p| p.1 .1));
            if let Place::Span(n) = w.1 {
                hi = hi.max(lo + n);
            }
        }
        let first_major = wanted.iter().filter_map(|w| if let Place::At(a, _) = w.0 { Some(a) } else { None }).fold(0, i32::min);
        let last_major = major_lines.inherited.is_some().then_some(major_lines.explicit as i32);
        let (mut r, mut c) = (first_major, lo);
        for (p, w) in placed.iter_mut().zip(&wanted) {
            let Place::Span(n) = w.0 else { continue };
            if p.is_some() {
                continue;
            }
            if dense {
                (r, c) = (first_major, lo);
            }
            let mut at = match w.1 {
                Place::At(a, b) => {
                    if a < c {
                        r += 1;
                    }
                    while taken.blocked((r, r + n), (a, b)).is_some() {
                        r += 1;
                    }
                    ((r, r + n), (a, b))
                }
                Place::Span(m) => {
                    loop {
                        if c + m > hi {
                            (r, c) = (r + 1, lo);
                        }
                        match taken.blocked((r, r + n), (c, c + m)) {
                            Some(end) => c = end,
                            None => break,
                        }
                    }
                    ((r, r + n), (c, c + m))
                }
            };
            if let Some(last) = last_major {
                let a = at.0 .0.min(last - n).max(0);
                at.0 = (a, a + n);
            }
            taken.fill(at.0, at.1);
            c = at.1 .1;
            *p = Some(at);
        }

        // Shift so that every line index is non-negative.
        let all: Vec<_> = placed.into_iter().flatten().collect();
        let min_major = all.iter().map(|p| p.0 .0).fold(0, i32::min);
        let min_minor = all.iter().map(|p| p.1 .0).fold(0, i32::min);
        let shift = |(a, b): (i32, i32), by: i32| ((a - by) as usize, (b - by) as usize);
        let mut out = Vec::new();
        for (&id, p) in items.iter().zip(&all) {
            let (major, minor) = (shift(p.0, min_major), shift(p.1, min_minor));
            let (rows, cols) = if by_column { (minor, major) } else { (major, minor) };
            out.push(GridItem { id, rows, cols });
        }
        let (lead_r, lead_c) = if by_column { (min_minor, min_major) } else { (min_major, min_minor) };
        let finish = |l: &mut Lines, fit: Vec<bool>, lead: i32, spans: Vec<(usize, usize)>, auto: &[Track]| {
            l.lead = -lead as usize;
            let last = spans.iter().map(|s| s.1).max().unwrap_or(0);
            let own = l.tracks.len();
            // The pattern of implicit tracks goes on in both directions.
            let mut v: Vec<Track> = (0..l.lead).map(|i| auto[(auto.len() - (l.lead - i) % auto.len()) % auto.len()].clone()).collect();
            v.append(&mut l.tracks);
            let count = last.max(l.lead + l.explicit);
            v.extend((0..count - l.lead - own).map(|i| auto[i % auto.len()].clone()));
            l.tracks = v;
            l.shut = vec![false; count];
            for (i, _) in fit.iter().enumerate().filter(|f| *f.1) {
                l.shut[i + l.lead] = !spans.iter().any(|s| (s.0..s.1).contains(&(i + l.lead)));
            }
        };
        finish(&mut cols, col_fit, lead_c, out.iter().map(|i| i.cols).collect(), &s.grid_auto_columns);
        finish(&mut rows, row_fit, lead_r, out.iter().map(|i| i.rows).collect(), &s.grid_auto_rows);
        Grid { items: out, cols, rows }
    }

    /// Tells apart what a subgrid is measured with.
    pub(crate) fn subgrid_key(&self, id: BoxId) -> u64 {
        use std::hash::{Hash, Hasher};
        if self.subgrids.is_empty() {
            return 0;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for axis in 0..2 {
            let Some(i) = self.subgrids.get(&(id, axis)) else { continue };
            (axis, i.count).hash(&mut h);
            i.tracks.iter().flatten().for_each(|t| (t.0.to_bits(), t.1.to_bits()).hash(&mut h));
            let mut bases: Vec<_> = i.bases.iter().map(|(k, d)| (*k, d.to_bits())).collect();
            bases.sort_unstable();
            bases.hash(&mut h);
        }
        h.finish()
    }

    /// Whether a grid item takes the tracks on an axis from its container.
    fn is_subgrid(&self, id: BoxId, axis: usize) -> bool {
        let b = self.tree.get(id);
        let list = if axis == 0 { &b.style.grid_columns } else { &b.style.grid_rows };
        b.kind == BoxKind::Grid && matches!(list.first(), Some(TrackItem::Subgrid)) && {
            let c = b.style.containment();
            !(c.layout || c.width || c.height)
        }
    }

    /// Tells the subgrids among the items about their tracks.
    fn hand_down(&mut self, g: &Grid, axis: usize, tracks: Option<(&[f32], &[f32])>, gap: f32, cw: f32, bases: &Bases) {
        for i in &g.items {
            if !self.is_subgrid(i.id, axis) {
                continue;
            }
            let (l, (a, b)) = if axis == 0 { (&g.cols, i.cols) } else { (&g.rows, i.rows) };
            let line = |n: usize| n.checked_sub(l.lead).and_then(|n| l.names.get(n)).cloned().unwrap_or_default();
            let mut names: Names = (a..=b).map(line).collect();
            // Areas that go beyond the subgrid are cut off at its edges.
            let of = |end: &str, r: std::ops::Range<usize>| r.flat_map(line).filter(|n| n.ends_with(end)).collect::<Vec<_>>();
            let closed = |n: &str, from: &str, to: &str, r: std::ops::RangeInclusive<usize>| {
                let other = n.strip_suffix(from).map(|n| format!("{n}{to}"));
                other.is_some_and(|o| r.into_iter().any(|k| line(k).iter().any(|m| **m == *o)))
            };
            let end = l.tracks.len();
            for n in of("-start", 0..a) {
                if closed(&n, "-start", "-end", a + 1..=end) {
                    names[0].push(n);
                }
            }
            for n in of("-end", b + 1..end + 1) {
                if closed(&n, "-end", "-start", 0..=b.saturating_sub(1)) {
                    names[b - a].push(n);
                }
            }
            let edges = self.subgrid_edges(i.id, axis, cw, gap);
            let inside = bases.iter().filter(|((k, _), _)| (a..b).contains(k));
            let bases = inside.map(|(&(k, end), d)| ((k - a, end), d - subgrid_edge((k - a, end), b - a, edges))).collect();
            let tracks = tracks.map(|(pos, sizes)| {
                let w = if axis == 0 { pos[b - 1] + sizes[b - 1] - pos[a] } else { cw };
                let (before, after, half) = self.subgrid_edges(i.id, axis, w, gap);
                let from = pos[a] + before;
                (a..b)
                    .map(|k| {
                        let stop = pos[k] + sizes[k] - if k + 1 == b { after } else { half };
                        let start = if k == a { from } else if k + 1 == b { (pos[k] + half).min(stop) } else { pos[k] + half };
                        (start - from, (stop - start).max(0.0))
                    })
                    .collect()
            });
            self.subgrids.insert((i.id, axis), Rc::new(Inherited { count: b - a, names, tracks, bases }));
        }
    }

    /// What a subgrid takes from its outer tracks, and half the difference
    /// between its gap and that of its container.
    fn subgrid_edges(&self, id: BoxId, axis: usize, w: f32, gap: f32) -> (f32, f32, f32) {
        let (s, e) = (self.style(id), self.edges(id, w));
        let own = if axis == 0 { &s.column_gap } else { &s.row_gap };
        let own = if own.is_normal_gap() { gap } else { resolve_gap(own, Some(w)) };
        let mut sides = if axis == 0 { [LEFT, RIGHT] } else { [TOP, BOTTOM] };
        if axis == 0 && s.text.rtl {
            sides.reverse();
        }
        let [a, b] = sides.map(|k| e.margin[k] + e.bp(k));
        (a, b, (own - gap) / 2.0)
    }

    /// The smallest an item may become across, besides its margins.
    fn least_width(&mut self, id: BoxId, cw: f32, auto: bool, limit: Option<f32>, min: f32) -> f32 {
        let s = self.style(id);
        let e = self.edges(id, cw);
        let depends = match &s.width {
            Size::Lp(l) => l.has_pct(),
            z => matches!(z, Size::Auto | Size::Stretch),
        };
        if !depends {
            return min;
        }
        let specified = match &s.min_width {
            Size::Auto => None,
            z => Some(self.resolve_width(id, z, cw, cw, &e).unwrap_or(e.bp_h())),
        };
        let w = match specified {
            Some(w) => w,
            None if !auto || s.is_scroll_container() => e.bp_h(),
            None => {
                let mut w = self.widths_by_ratio(id, &e).0;
                // Compressible replaced elements can lose all of their width.
                if (matches!(s.width, Size::Lp(_)) || matches!(&s.max_width, Size::Lp(l) if l.has_pct())) && matches!(self.tree.get(id).kind, BoxKind::Replaced(_)) {
                    w = e.bp_h();
                }
                if let Size::Lp(l) = &s.max_width {
                    if !l.has_pct() {
                        w = w.min(Self::to_border_box(s, l.resolve(0.0), e.box_h()));
                    }
                }
                w.min(limit.map_or(f32::INFINITY, |l| (l - e.margin_h()).max(e.bp_h())))
            }
        };
        w + e.margin_h()
    }

    /// What the tracks of an item say about its automatic minimum size: if
    /// there is one, and a limit for it.
    fn automatic(sizing: &[(Least, Most)], gaps: &[f32], (a, b): (usize, usize)) -> (bool, Option<f32>) {
        let t = &sizing[a..b];
        let auto = t.iter().any(|t| t.0 == Least::Auto) && (b - a == 1 || !t.iter().any(|t| matches!(t.1, Most::Flex(_))));
        let limit = t.iter().map(|t| if let Most::Fixed(m) = t.1 { Some(m) } else { None }).sum::<Option<f32>>();
        (auto, limit.map(|l| l + gaps[a + 1..b].iter().sum::<f32>()))
    }

    /// What the items ask of the columns, including those of subgrids.
    fn column_shares(&mut self, id: BoxId, g: &Grid, cw: f32, sizing: &[(Least, Most)], gap: f32, down: &Down, basis: Option<f32>) -> (Vec<Share>, Bases) {
        let gaps = g.cols.gaps(gap);
        let mut out = Vec::new();
        let rows = down.rows.filter(|r| r.0.len() == g.rows.tracks.len());
        let (aims, bases) = self.aims(id, g, 0, (rows, None), basis, gap, cw);
        self.hand_down(g, 0, None, gap, cw, &bases);
        let heights = self.area_heights(id, g, down);
        for ((i, h), aim) in g.items.iter().zip(heights).zip(aims) {
            let shim = aim.map_or(0.0, |a| a.shim);
            if self.is_orthogonal(i.id) {
                let m = self.edges(i.id, cw).margin_v();
                self.set_room(i.id, h.map(|h| (h - m).max(0.0)));
            }
            // Widths can follow from the height of the area.
            let forced = h.filter(|_| self.fills_height(id, i.id)).map(|h| {
                let e = self.edges(i.id, cw);
                self.clamp_height(i.id, (h - e.margin_v()).max(e.bp_v()), Some(h), &e)
            });
            self.given(h, forced, |this| this.column_share(i.id, i.cols, cw, sizing, (&gaps, gap), [shim, 0.0], &mut out));
        }
        (out, bases)
    }

    /// The heights of the areas of all items, as far as they are known before
    /// the columns are.
    fn area_heights(&self, id: BoxId, g: &Grid, down: &Down) -> Vec<Option<f32>> {
        let s = self.style(id);
        if let Some((pos, sizes)) = down.rows.filter(|r| r.0.len() == g.rows.tracks.len()) {
            return g.items.iter().map(|i| Some(pos[i.rows.1 - 1] + sizes[i.rows.1 - 1] - pos[i.rows.0])).collect();
        }
        if g.rows.inherited.is_some() {
            return vec![None; g.items.len()];
        }
        let gaps = g.rows.gaps(resolve_gap(&s.row_gap, down.height));
        let kinds = sizing(&g.rows, down.height);
        // What a row will be at most is taken for its size.
        let rows: Vec<Option<f32>> = kinds
            .iter()
            .map(|k| match *k {
                (Least::Fixed(a), Most::Fixed(b)) => Some(b.max(a)),
                (_, Most::Fixed(b)) => Some(b),
                _ => None,
            })
            .collect();
        let grows = |k: &(Least, Most)| matches!(k.1, Most::Flex(f) if f >= 1.0) || k.1 == Most::Auto && fills(s.align_content);
        g.items
            .iter()
            .map(|i| {
                let (a, b) = i.rows;
                let all = b - a == kinds.len() && kinds.iter().any(grows);
                let sum = rows[a..b].iter().copied().sum::<Option<f32>>().map(|h| h + gaps[a + 1..b].iter().sum::<f32>());
                sum.or(down.height.filter(|_| all))
            })
            .collect()
    }

    /// Whether an item gets the height of its area.
    fn fills_height(&self, grid: BoxId, id: BoxId) -> bool {
        let (g, s) = (self.style(grid), self.style(id));
        let ratio = s.aspect_ratio.is_some() || matches!(self.tree.get(id).kind, BoxKind::Replaced(_));
        let a = own(s.align_self, g.align_items).to;
        s.height == Size::Auto && s.margin[TOP] != Size::Auto && s.margin[BOTTOM] != Size::Auto && (a == Align::Stretch || a == Align::Normal && !ratio)
    }

    #[allow(clippy::too_many_arguments)]
    fn column_share(
        &mut self,
        id: BoxId,
        span: (usize, usize),
        cw: f32,
        sizing: &[(Least, Most)],
        gaps: (&[f32], f32),
        extra: [f32; 2],
        out: &mut Vec<Share>,
    ) {
        let more = extra[0] + extra[1];
        if self.is_subgrid(id, 0) && self.subgrids.contains_key(&(id, 0)) {
            let (before, after, half) = self.subgrid_edges(id, 0, cw, gaps.1);
            let ids = self.ordered_items(id, &mut Contents::default());
            let g = self.build_grid(id, ids, None, None);
            let (aims, bases) = self.aims(id, &g, 0, (None, None), None, gaps.1 + 2.0 * half, cw);
            self.hand_down(&g, 0, None, gaps.1 + 2.0 * half, cw, &bases);
            let n = span.1 - span.0;
            for (i, aim) in g.items.iter().zip(aims) {
                let (a, b) = i.cols;
                let edge = [if a == 0 { extra[0] + before } else { half } + aim.map_or(0.0, |a| a.shim), if b == n { extra[1] + after } else { half }];
                self.column_share(i.id, (span.0 + a, span.0 + b), cw, sizing, gaps, edge, out);
            }
            let w = before + after + more;
            out.push(Share { start: span.0, end: span.1, least: w, min: w, max: w });
            return;
        }
        let (lo, hi) = self.outer_intrinsic(id);
        let (auto, limit) = Self::automatic(sizing, gaps.0, span);
        let least = self.least_width(id, 0.0, auto, limit.map(|l| (l - more).max(0.0)), lo);
        out.push(Share { start: span.0, end: span.1, least: least + more, min: lo + more, max: hi.max(lo) + more });
    }

    /// The columns of a grid with a known width.
    fn grid_across(&mut self, id: BoxId, cw: f32, h: Option<(f32, bool)>, down: &Down) -> (Grid, Vec<f32>, Vec<f32>) {
        let s = self.style(id);
        let ids = self.ordered_items(id, &mut Contents::default());
        let g = self.build_grid(id, ids, Some((cw, false)), h);
        let gap = resolve_gap(&s.column_gap, Some(cw));
        let mut bases = Bases::default();
        let (sizes, pos) = match g.cols.inherited.as_ref().and_then(|i| i.tracks.clone()) {
            Some(t) => t.into_iter().map(|t| (t.1, t.0)).unzip(),
            None => {
                let sizing = sizing(&g.cols, Some(cw));
                let (shares, found) = self.column_shares(id, &g, cw, &sizing, gap, down, Some(cw));
                bases = found;
                let gaps = g.cols.gaps(gap);
                let sizes = size_tracks(&sizing, &shares, Space::Definite(cw), &gaps, fills(s.justify_content), false);
                let course = Course { reversed: false, across: Some(s.text.rtl) };
                let pos = positions(&sizes, &gaps, &g.cols.shut, cw, course, s.justify_content);
                (sizes, pos)
            }
        };
        self.hand_down(&g, 0, Some((&pos, &sizes)), gap, cw, &bases);
        (g, sizes, pos)
    }

    /// Where the items that share baselines on an axis go. `at` is where the
    /// tracks across that axis are, and those along it once they are known, and
    /// `basis` the size along it.
    #[allow(clippy::too_many_arguments)]
    fn aims(&mut self, id: BoxId, g: &Grid, axis: usize, at: (Option<Tracks>, Option<Tracks>), basis: Option<f32>, gap: f32, cw: f32) -> (Vec<Option<Aim>>, Bases) {
        let mut most = self.subgrids.get(&(id, axis)).map(|i| i.bases.clone()).unwrap_or_default();
        let found = self.depths(id, g, axis, at, basis, gap, cw, &mut most);
        let aims = found.into_iter().map(|f| f.map(|(key, d)| Aim { end: key.1, shim: d.map_or(0.0, |d| most[&key] - d) })).collect();
        (aims, most)
    }

    /// The groups that items belong to by their baselines, and how far those
    /// are from the edges of the tracks.
    #[allow(clippy::too_many_arguments)]
    fn depths(&mut self, id: BoxId, g: &Grid, axis: usize, (at, sized): (Option<Tracks>, Option<Tracks>), basis: Option<f32>, gap: f32, cw: f32, most: &mut Bases) -> Vec<Option<(Base, Option<f32>)>> {
        let s = self.style(id);
        let lines = if axis == 0 { &g.cols } else { &g.rows };
        if g.items.iter().any(|i| self.is_subgrid(i.id, axis)) {
            self.hand_down(g, axis, None, gap, cw, &Bases::default());
        }
        let mut out = Vec::with_capacity(g.items.len());
        for i in &g.items {
            let ((a, b), other) = if axis == 0 { (i.cols, i.rows) } else { (i.rows, i.cols) };
            let area = at.map(|(pos, sizes)| pos[other.1 - 1] + sizes[other.1 - 1] - pos[other.0]);
            if self.is_subgrid(i.id, axis) {
                // What is in there takes part.
                let w = if axis == 0 { cw } else { area.unwrap_or(cw) };
                let (before, after, half) = self.subgrid_edges(i.id, axis, w, gap);
                let (sub, place) = if axis == 0 {
                    let ids = self.ordered_items(i.id, &mut Contents::default());
                    (self.build_grid(i.id, ids, None, None), None)
                } else {
                    let (c, e) = (self.grid_item_constraint(id, i.id, w, None), self.edges(i.id, w));
                    let inner = (self.used_width(i.id, &c, &e) - e.bp_h()).max(0.0);
                    let (sub, sizes, pos) = self.grid_across(i.id, inner, None, &Down::default());
                    (sub, Some((pos, sizes)))
                };
                let mut inner = Bases::default();
                let place = place.as_ref().map(|p| (&p.0[..], &p.1[..]));
                self.depths(i.id, &sub, axis, (place, None), None, gap + 2.0 * half, w, &mut inner);
                for ((track, end), d) in inner {
                    let edge = subgrid_edge((track, end), b - a, (before, after, half));
                    let m = most.entry((a + track, end)).or_insert(0.0);
                    *m = m.max(d + edge);
                }
                out.push(None);
                continue;
            }
            let st = self.style(i.id);
            let to = if axis == 0 { own(st.justify_self, s.justify_items) } else { own(st.align_self, s.align_items) }.to;
            let last = match to {
                Align::Baseline => false,
                Align::LastBaseline => true,
                _ => {
                    out.push(None);
                    continue;
                }
            };
            let turn = self.change(i.id).map(|c| c.1);
            let along = turn.filter(|t| t.swap == (axis == 0));
            let frame = self.tree.get(id).frame;
            let ([start, stop], size) = if axis == 0 { ([LEFT, RIGHT], &st.width) } else { ([TOP, BOTTOM], &st.height) };
            // Boxes without lines along the axis are taken for ones whose
            // blocks go the way of the container.
            let from = match along {
                Some(t) => t.side(TOP),
                None if axis == 1 => TOP,
                None if frame.swap => frame.inverse().side(TOP),
                None => if s.text.rtl { RIGHT } else { LEFT },
            };
            let far = (from == stop) != last;
            // From the left to the right the tracks may go backwards.
            let end = far != (axis == 0 && s.text.rtl);
            let key = (if end { b - 1 } else { a }, end);
            // Sizes that depend on the tracks would go round in circles.
            let known = |t: &Track| match t {
                Track::Size(s) => definite(s, basis).is_some(),
                Track::MinMax(a, b) => definite(a, basis).is_some() && matches!(&**b, Track::Size(s) if definite(s, basis).is_some()),
                _ => false,
            };
            let circular = matches!(size, Size::Lp(l) if l.has_pct()) && !lines.tracks[a..b].iter().all(known);
            if circular || st.margin[start] == Size::Auto || st.margin[stop] == Size::Auto {
                out.push(Some((key, None)));
                continue;
            }
            let mut least = None;
            let (w, c) = if axis == 1 {
                let w = area.unwrap_or(cw);
                let sizes = sizing(lines, basis);
                let fixed = |t: &(Least, Most)| if let (Least::Fixed(a), Most::Fixed(b)) = *t { Some(b.max(a)) } else { None };
                let sum = sizes[a..b].iter().map(fixed).sum::<Option<f32>>().map(|h| h + gap * (b - a - 1) as f32);
                let sum = sized.map(|(pos, sizes)| pos[b - 1] + sizes[b - 1] - pos[a]).or(sum.filter(|_| lines.inherited.is_none()));
                if let Some((inner, _)) = self.change(i.id).filter(|t| t.1.swap && sum.is_none()) {
                    // Lines that go down are as short as they can be, until the rows have a size.
                    let m = self.edges(i.id, w).margin_v();
                    least = Some(self.given(Some(w), None, |this| this.outer_intrinsic(inner)).0 - m);
                }
                (w, self.grid_item_constraint(id, i.id, w, sum))
            } else {
                (cw, Constraint::new(cw, area, Width::Shrink(cw)))
            };
            let (mut m, e) = (self.measure(i.id, c), self.edges(i.id, w));
            if let Some(h) = least {
                (m.h, m.first_baseline, m.last_baseline) = (h, None, None);
            }
            let (size, lines) = if axis == 0 { (m.w, m.side_baselines) } else { (m.h, [m.first_baseline, m.last_baseline]) };
            // Without lines it is the edge below them.
            let left = |mode| if mode == WritingMode::SidewaysLr { RIGHT } else { LEFT };
            let under = match (frame.swap, axis) {
                (false, 0) => left(st.text.writing_mode),
                (true, 1) => left(s.text.writing_mode),
                _ => BOTTOM,
            };
            let edge = if frame.inverse().side(under) == stop { size } else { 0.0 };
            let line = lines[last as usize].unwrap_or(edge);
            let d = if far { size - line + e.margin[stop] } else { line + e.margin[start] };
            let m = most.entry(key).or_insert(0.0);
            *m = m.max(d);
            out.push(Some((key, Some(d))));
        }
        out
    }

    /// What the items ask of the rows. `at` is where the columns are.
    #[allow(clippy::too_many_arguments)]
    fn row_shares(
        &mut self,
        id: BoxId,
        g: &Grid,
        at: (&[f32], &[f32]),
        (aims, bases): (&[Option<Aim>], &Bases),
        sizing: &[(Least, Most)],
        gaps: (&[f32], f32),
        // The first row, and more space needed at the edges and elsewhere.
        outer: Option<(usize, [f32; 3])>,
        out: &mut Vec<Share>,
    ) {
        self.hand_down(g, 1, None, gaps.1, 0.0, bases);
        let (first, more) = outer.unwrap_or((0, [0.0; 3]));
        let n = g.rows.tracks.len();
        for (k, i) in g.items.iter().enumerate() {
            let (a, b) = i.rows;
            let edge = if outer.is_some() {
                [if a == 0 { more[0] } else { more[2] }, if b == n { more[1] } else { more[2] }]
            } else {
                [0.0; 2]
            };
            let span = (first + a, first + b);
            let w = at.0[i.cols.1 - 1] + at.1[i.cols.1 - 1] - at.0[i.cols.0];
            let e = self.edges(i.id, w);
            let c = self.grid_item_constraint(id, i.id, w, None);
            if self.is_subgrid(i.id, 1) && self.subgrids.contains_key(&(i.id, 1)) {
                let (before, after, half) = self.subgrid_edges(i.id, 1, w, gaps.1);
                let inner = (self.used_width(i.id, &c, &e) - e.bp_h()).max(0.0);
                let (sub, sizes, pos) = self.grid_across(i.id, inner, None, &Down::default());
                let own = (gaps.0, gaps.1 + 2.0 * half);
                let (aims, bases) = self.aims(i.id, &sub, 1, (Some((&pos, &sizes)), None), None, own.1, inner);
                let more = [edge[0] + before, edge[1] + after, half];
                self.row_shares(i.id, &sub, (&pos, &sizes), (&aims, &bases), sizing, own, Some((span.0, more)), out);
                let h = more[0] + more[1];
                out.push(Share { start: span.0, end: span.1, least: h, min: h, max: h });
                continue;
            }
            let more = edge[0] + edge[1] + aims[k].map_or(0.0, |a| a.shim);
            // Lines that go down can be shorter than all of the text.
            let (h, most) = match self.change(i.id).filter(|t| t.1.swap) {
                Some((inner, _)) => self.given(Some(w), None, |this| this.outer_intrinsic(inner)),
                None => {
                    let h = self.measure(i.id, c).h + e.margin_v();
                    (h, h)
                }
            };
            let s = self.style(i.id);
            let depends = match &s.height {
                Size::Lp(l) => l.has_pct(),
                z => matches!(z, Size::Auto | Size::Stretch),
            };
            let (auto, limit) = Self::automatic(sizing, gaps.0, span);
            let least = if !depends {
                h
            } else if s.min_height != Size::Auto {
                height_of(s, &s.min_height, None, &e, Some(h - e.margin_v())).unwrap_or(e.bp_v()) + e.margin_v()
            } else if auto && !s.is_scroll_container() {
                h.min(limit.map_or(f32::INFINITY, |l| (l - more).max(e.bp_v() + e.margin_v())))
            } else {
                e.bp_v() + e.margin_v()
            };
            out.push(Share { start: span.0, end: span.1, least: least + more, min: h + more, max: most.max(h) + more });
        }
    }

    pub(crate) fn grid_contents(
        &mut self,
        id: BoxId,
        cw: f32,
        ch: Option<f32>,
        c: &Constraint,
        e: &Edges,
    ) -> Contents {
        let s = self.style(id);
        let rtl = s.text.rtl;
        let mut out = Contents::default();
        self.ordered_items(id, &mut out);
        // Rows repeat to fill the height, or its limits.
        let inner = |z: &Size| height_of(s, z, c.cbh, e, None).map(|h| (h - e.bp_v()).max(0.0));
        let room = ch.map(|h| (h, false)).or_else(|| match (inner(&s.max_height), inner(&s.min_height)) {
            (Some(max), min) => Some((max.max(min.unwrap_or(0.0)), false)),
            (None, Some(min)) if min > 0.0 => Some((min, true)),
            _ => None,
        });
        let asked = std::mem::replace(&mut self.asked, false);
        let (mut g, mut cols, mut col_pos) = self.grid_across(id, cw, room, &Down { height: ch, rows: None });
        let depends = std::mem::replace(&mut self.asked, asked);
        let area = |pos: &[f32], size: &[f32], (a, b): (usize, usize)| (pos[a], pos[b - 1] + size[b - 1] - pos[a]);

        let course = Course::default();
        let turned = g.items.iter().any(|i| self.is_orthogonal(i.id));
        let mut again = depends || turned;
        let ((rows, row_pos, height), (aims, bases)) = loop {
            // Rows are sized from the height of items at their final width.
            let shims = self.aims(id, &g, 1, (Some((&col_pos, &cols)), None), ch, resolve_gap(&s.row_gap, ch), cw);
            let found = match g.rows.inherited.as_ref().and_then(|i| i.tracks.clone()) {
                Some(t) => {
                    let total = t.last().map_or(0.0, |t| t.0 + t.1);
                    let (sizes, pos): (Vec<f32>, Vec<f32>) = t.into_iter().map(|t| (t.1, t.0)).unzip();
                    (sizes, pos, ch.unwrap_or(total))
                }
                None => {
                    let run = |this: &mut Self, basis: Option<f32>, space: Space| {
                        let gap = resolve_gap(&s.row_gap, basis);
                        let gaps = g.rows.gaps(gap);
                        let sizing = sizing(&g.rows, basis);
                        let mut shares = Vec::new();
                        this.row_shares(id, &g, (&col_pos, &cols), (&shims.0, &shims.1), &sizing, (&gaps, gap), None, &mut shares);
                        let sizes = size_tracks(&sizing, &shares, space, &gaps, fills(s.align_content), false);
                        (sizes, gaps)
                    };
                    let total = |(sizes, gaps): &(Vec<f32>, Vec<f32>)| sizes.iter().sum::<f32>() + gaps.iter().sum::<f32>();
                    let mut rows = run(self, ch, ch.map_or(Space::MaxContent, Space::Definite));
                    let height = ch.unwrap_or_else(|| self.clamped_content_height(id, total(&rows), c, e));
                    if ch.is_none() {
                        let flexible = g.rows.tracks.iter().any(|t| match t {
                            Track::Fr(_) => true,
                            Track::MinMax(_, m) => matches!(**m, Track::Fr(_)),
                            _ => false,
                        });
                        let of = |l: &Lp| l.has_pct();
                        let relative = of(&s.row_gap) || g.rows.tracks.iter().any(|t| match t {
                            Track::Size(Size::Lp(l)) | Track::Fit(l) => of(l),
                            Track::MinMax(a, b) => matches!(a, Size::Lp(l) if of(l)) || matches!(&**b, Track::Size(Size::Lp(l)) if of(l)),
                            _ => false,
                        });
                        let free = height - total(&rows);
                        if relative {
                            // Percentages are of the height that comes out without them.
                            rows = run(self, Some(height), Space::Definite(height));
                        } else if free > 0.01 || flexible {
                            // `min-height` leaves room that tracks can use, and
                            // flexible ones take a part of what came out.
                            rows = run(self, None, Space::Definite(height));
                        }
                    }
                    let pos = positions(&rows.0, &rows.1, &g.rows.shut, height, course, s.align_content);
                    (rows.0, pos, height)
                }
            };
            if std::mem::take(&mut again) {
                // Where lines go down, widths follow from the rows.
                for i in g.items.iter().filter(|_| turned) {
                    let (_, h) = area(&found.1, &found.0, i.rows);
                    let m = self.edges(i.id, cw).margin_v();
                    self.set_room(i.id, Some((h - m).max(0.0)));
                }
                let new = self.grid_across(id, cw, room, &Down { height: ch, rows: Some((&found.1, &found.0)) });
                if new.1 != cols {
                    (g, cols, col_pos) = new;
                    continue;
                }
            }
            break (found, shims);
        };
        let row_gap = resolve_gap(&s.row_gap, Some(height));
        let (aims, bases) = if turned && g.rows.inherited.is_none() && aims.iter().any(|a| a.is_some()) {
            self.aims(id, &g, 1, (Some((&col_pos, &cols)), Some((&row_pos, &rows))), ch, row_gap, cw)
        } else {
            (aims, bases)
        };
        // Across, the heights of the areas count by now.
        let baseline = |a: Alignment| matches!(a.to, Align::Baseline | Align::LastBaseline);
        let is_shared = g.items.iter().any(|i| baseline(own(self.style(i.id).justify_self, s.justify_items)));
        let sideways = if is_shared {
            let col_gap = resolve_gap(&s.column_gap, Some(cw));
            let (found, bases) = self.aims(id, &g, 0, (Some((&row_pos, &rows)), None), Some(cw), col_gap, cw);
            self.hand_down(&g, 0, Some((&col_pos, &cols)), col_gap, cw, &bases);
            found
        } else {
            vec![None; g.items.len()]
        };
        self.hand_down(&g, 1, Some((&row_pos, &rows)), row_gap, cw, &bases);

        // Baselines are those of the first and last row with items.
        let first_row = g.items.iter().map(|i| i.rows.0).min().unwrap_or(0);
        let last_row = g.items.iter().map(|i| i.rows.1).max().unwrap_or(0);
        let (mut first, mut last): (Option<(bool, usize, f32)>, Option<(bool, usize, f32)>) = (None, None);
        let across = Course { reversed: false, across: Some(rtl) };
        for (k, i) in g.items.iter().enumerate() {
            let (x, w) = area(&col_pos, &cols, i.cols);
            let (y, h) = area(&row_pos, &rows, i.rows);
            let c = self.grid_item_constraint(id, i.id, w, Some(h));
            let mut f = self.layout(i.id, c);
            let e = self.edges(i.id, w);
            let st = self.style(i.id);
            let place = |used: &mut [f32; 4], sides: [usize; 2], free: f32, a: Alignment, course: Course| {
                let auto = sides.map(|k| st.margin[k] == Size::Auto);
                let share = free.max(0.0) / auto.iter().filter(|a| **a).count().max(1) as f32;
                sides.into_iter().zip(auto).filter(|a| a.1).for_each(|(k, _)| used[k] = share);
                e.margin[sides[0]]
                    + match auto {
                        [true, true] => free.max(0.0) / 2.0,
                        [true, false] => free.max(0.0),
                        [false, true] => 0.0,
                        _ => course.offset(a, st.text.rtl, free),
                    }
            };
            let sides = if rtl { [RIGHT, LEFT] } else { [LEFT, RIGHT] };
            let aimed = |a: Alignment, aim: Option<Aim>| {
                let to = |end: bool| if end { Align::End } else { Align::Start };
                aim.map_or((a, 0.0), |m| (Alignment { to: to(m.end), ..a }, if m.end { -m.shim } else { m.shim }))
            };
            let (to, shim) = aimed(own(st.justify_self, s.justify_items), sideways[k]);
            f.x = x + place(&mut f.margin, sides, w - f.w - e.margin_h(), to, across) + shim;
            if rtl {
                f.x = cw - f.x - f.w;
            }
            let up = own(st.align_self, s.align_items);
            let (to, shim) = aimed(up, aims[k]);
            f.y = y + place(&mut f.margin, [TOP, BOTTOM], h - f.h - e.margin_v(), to, course) + shim;
            let shared = baseline(up);
            // Items that share a baseline have priority, then those that come
            // first.
            let rank = |edge: bool| edge.then_some((shared, i.cols.0));
            if let Some((own, col)) = rank(i.rows.0 == first_row) {
                let at = f.y + f.first_baseline.unwrap_or(f.h);
                if first.is_none_or(|b| own && !b.0 || own == b.0 && col < b.1) {
                    first = Some((own, col, at));
                }
            }
            if let Some((own, col)) = rank(i.rows.1 == last_row) {
                let own = own && up.to == Align::LastBaseline;
                let at = f.y + f.last_baseline.unwrap_or(f.h);
                if last.is_none_or(|b| own && !b.0 || own == b.0 && col >= b.1) {
                    last = Some((own, col, at));
                }
            }
            out.push(f, w, Some(h));
        }
        out.first_baseline = first.map(|b| b.2);
        out.last_baseline = last.map(|b| b.2);
        out.height = height;

        let used = |l: &Lines, sizes: &[f32]| UsedTracks {
            sizes: sizes.to_vec(),
            names: l.given.clone(),
            lead: l.lead,
            subgrid: l.inherited.is_some(),
        };
        out.tracks = Some(Rc::new([used(&g.cols, &cols), used(&g.rows, &rows)]));
        if !out.pending.is_empty() && (s.is_positioned() || s.holds_fixed()) {
            let areas = Areas {
                lines: [g.cols, g.rows],
                tracks: [col_pos.into_iter().zip(cols).collect(), row_pos.into_iter().zip(rows).collect()],
                mirror: rtl.then_some(cw),
            };
            for p in &mut out.pending {
                let st = self.style(p.id);
                if st.position != Position::Fixed || s.holds_fixed() {
                    p.area = Some(areas.of(st));
                }
            }
        }
        self.place_static(id, &mut out, (cw, e), [across, Course::default()], &|p| [own(p.justify_self, s.justify_items), own(p.align_self, s.align_items)]);
        out
    }

    /// Constraint for an item in a grid area; the height is unknown while
    /// rows are being sized.
    fn grid_item_constraint(&mut self, grid: BoxId, id: BoxId, w: f32, h: Option<f32>) -> Constraint {
        let (g, s) = (self.style(grid), self.style(id));
        let e = self.edges(id, w);
        let replaced = matches!(self.tree.get(id).kind, BoxKind::Replaced(_));
        // With an aspect ratio the height follows from the width that fills
        // the area, unless something is said about the height.
        let free_height = height_of(s, &s.height, h, &e, None).is_none();
        let high = own(s.align_self, g.align_items).to == Align::Stretch && free_height && h.is_some();
        let stretches = |a: Alignment, container: Alignment, size: &Size, sides: [usize; 2], by_ratio: bool| {
            let a = own(a, container).to;
            let natural = replaced || s.aspect_ratio.is_some() && !by_ratio;
            *size == Size::Auto
                && sides.iter().all(|&k| s.margin[k] != Size::Auto)
                && (a == Align::Stretch || a == Align::Normal && !natural)
        };
        let subgrid = |this: &Self, axis: usize| this.subgrids.contains_key(&(id, axis)) && this.is_subgrid(id, axis);
        let mut c = Constraint::new(w, h, Width::Shrink(w));
        if subgrid(self, 0) {
            c.width = Width::Exact((w - e.margin_h()).max(e.bp_h()));
        } else if stretches(s.justify_self, g.justify_items, &s.width, [LEFT, RIGHT], free_height && !high) {
            let avail = w - e.margin_h();
            let wide = match s.aspect_ratio.filter(|_| free_height) {
                Some(r) => self.limit_by_ratio(s, avail, r, h, &e),
                None => avail,
            };
            c.width = Width::Exact(self.clamp_width(id, wide, w, avail, &e));
        }
        if let Some(h) = h {
            if subgrid(self, 1) {
                c.height = Some((h - e.margin_v()).max(e.bp_v()));
            } else if stretches(s.align_self, g.align_items, &s.height, [TOP, BOTTOM], s.width == Size::Auto && !matches!(c.width, Width::Exact(_))) {
                c.height = Some(self.clamp_height(id, h - e.margin_v(), Some(h), &e));
            }
        }
        c
    }

    /// The size of a grid without its items.
    pub(crate) fn empty_grid(&mut self, id: BoxId) -> (f32, f32) {
        let g = self.build_grid(id, Vec::new(), None, None);
        let s = self.style(id);
        let size = |l: &Lines, gap: f32| {
            let gaps = l.gaps(gap);
            let t = size_tracks(&sizing(l, None), &[], Space::MaxContent, &gaps, false, true);
            t.iter().sum::<f32>() + gaps.iter().sum::<f32>()
        };
        (size(&g.cols, resolve_gap(&s.column_gap, None)), size(&g.rows, resolve_gap(&s.row_gap, None)))
    }

    pub(crate) fn grid_intrinsic(&mut self, id: BoxId) -> (f32, f32) {
        let s = self.style(id);
        let items = self.ordered_items(id, &mut Contents::default());
        // Columns repeat to fill a width that is known, or its limits.
        let fixed = |z: &Size| match z {
            Size::Lp(l) if !l.has_pct() => Some(l.resolve(0.0)),
            _ => None,
        };
        let room = fixed(&s.width).map(|w| (w, false)).or_else(|| match (fixed(&s.max_width), fixed(&s.min_width)) {
            (Some(max), min) => Some((max.max(min.unwrap_or(0.0)), false)),
            (None, Some(min)) if min > 0.0 => Some((min, true)),
            _ => None,
        });
        let g = self.build_grid(id, items, room, None);
        let gap = resolve_gap(&s.column_gap, None);
        let sizing = sizing(&g.cols, None);
        let e = self.edges(id, 0.0);
        let height = self.own_height(id, &e).map(|h| (h - e.bp_v()).max(0.0));
        let (mut shares, _) = self.column_shares(id, &g, 0.0, &sizing, gap, &Down { height, rows: None }, None);
        let gaps = g.cols.gaps(gap);
        if g.rows.inherited.is_none() && g.cols.inherited.is_none() && g.items.iter().any(|i| self.is_orthogonal(i.id)) {
            // Where lines go down, widths follow from the rows.
            let cols = size_tracks(&sizing, &shares, Space::MaxContent, &gaps, false, true);
            let pos = positions(&cols, &gaps, &g.cols.shut, 0.0, Course::default(), Alignment::new(Align::Start));
            let row_gap = resolve_gap(&s.row_gap, height);
            let row_gaps = g.rows.gaps(row_gap);
            let kinds = self::sizing(&g.rows, height);
            let mut asked = Vec::new();
            self.row_shares(id, &g, (&pos, &cols), (&vec![None; g.items.len()], &Bases::default()), &kinds, (&row_gaps, row_gap), None, &mut asked);
            let rows = size_tracks(&kinds, &asked, height.map_or(Space::MaxContent, Space::Definite), &row_gaps, fills(s.align_content), false);
            let pos = positions(&rows, &row_gaps, &g.rows.shut, height.unwrap_or(0.0), Course::default(), Alignment::new(Align::Start));
            shares = self.column_shares(id, &g, 0.0, &sizing, gap, &Down { height, rows: Some((&pos, &rows)) }, None).0;
        }
        let size = |space| size_tracks(&sizing, &shares, space, &gaps, false, true).iter().sum::<f32>() + gaps.iter().sum::<f32>();
        (size(Space::MinContent), size(Space::MaxContent))
    }
}

// ---- track sizing -----------------------------------------------------

/// The sizing functions of the tracks. Percentages of nothing are `auto`.
fn sizing(l: &Lines, basis: Option<f32>) -> Vec<(Least, Most)> {
    let least = |s: &Size| match s {
        Size::MinContent => Least::MinContent,
        Size::MaxContent => Least::MaxContent,
        s => definite(s, basis).map_or(Least::Auto, |v| Least::Fixed(v.max(0.0))),
    };
    let most = |s: &Size| match s {
        Size::MinContent => Most::MinContent,
        Size::MaxContent => Most::MaxContent,
        s => definite(s, basis).map_or(Most::Auto, |v| Most::Fixed(v.max(0.0))),
    };
    let one = |t: &Track| match t {
        Track::Size(s) => (least(s), most(s)),
        Track::Fr(f) => (Least::Auto, Most::Flex(*f)),
        Track::Fit(l) => (Least::Auto, definite(&Size::Lp(l.clone()), basis).map_or(Most::MaxContent, |v| Most::Fit(v.max(0.0)))),
        Track::MinMax(min, max) => (
            least(min),
            match &**max {
                Track::Size(s) => most(s),
                Track::Fr(f) => Most::Flex(*f),
                _ => Most::Auto,
            },
        ),
    };
    l.tracks.iter().zip(&l.shut).map(|(t, shut)| if *shut { (Least::Fixed(0.0), Most::Fixed(0.0)) } else { one(t) }).collect()
}

/// Start of each track after content distribution.
fn positions(sizes: &[f32], gaps: &[f32], shut: &[bool], space: f32, course: Course, align: Alignment) -> Vec<f32> {
    let total = sizes.iter().sum::<f32>() + gaps.iter().sum::<f32>();
    let open = shut.iter().filter(|s| !**s).count();
    let (mut pos, extra) = course.distribute(align, space - total, open);
    let mut any = false;
    let mut out = Vec::with_capacity(sizes.len());
    for ((s, gap), shut) in sizes.iter().zip(gaps).zip(shut) {
        if !shut {
            pos += gap + if any { extra } else { 0.0 };
            any = true;
        }
        out.push(pos);
        pos += s;
    }
    out
}

/// Tracks while they are being sized.
struct Sizes<'a> {
    kinds: &'a [(Least, Most)],
    gaps: &'a [f32],
    base: Vec<f32>,
    limit: Vec<f32>,
    /// Limits that were infinite until just now.
    growable: Vec<bool>,
}

fn is_flexible(m: Most) -> bool {
    matches!(m, Most::Flex(_))
}

impl Sizes<'_> {
    /// Distributes what items need beyond the size of their tracks (§12.5.1),
    /// to the base sizes or the growth limits of those that `takes` says.
    /// Beyond their limits, those that `more` says go first.
    fn spread(
        &mut self,
        items: &[&Share],
        limits: bool,
        flexible: bool,
        takes: impl Fn((Least, Most)) -> bool,
        more: impl Fn((Least, Most)) -> bool,
        need: impl Fn(&Share, &Self) -> f32,
    ) {
        let n = self.kinds.len();
        let mut planned = vec![0.0f32; n];
        let mut touched = vec![false; n];
        for it in items {
            let range = it.start..it.end;
            let to: Vec<usize> = range.clone().filter(|&i| takes(self.kinds[i]) && (!flexible || is_flexible(self.kinds[i].1))).collect();
            if to.is_empty() {
                continue;
            }
            to.iter().for_each(|&i| touched[i] = true);
            let size = |i: usize| if limits && self.limit[i].is_finite() { self.limit[i] } else { self.base[i] };
            let used: f32 = range.clone().map(size).sum::<f32>() + self.gaps[it.start + 1..it.end].iter().sum::<f32>();
            let mut extra = need(it, self) - used;
            if extra <= 0.0 {
                continue;
            }
            let mut got = vec![0.0f32; n];
            if flexible {
                let flex = |i: usize| if let Most::Flex(f) = self.kinds[i].1 { f } else { 0.0 };
                let sum: f32 = to.iter().map(|&i| flex(i)).sum();
                for &i in &to {
                    got[i] = if sum > 0.0 { extra * flex(i) / sum } else { extra / to.len() as f32 };
                }
            } else {
                let fit = |i: usize| if let Most::Fit(f) = self.kinds[i].1 { f } else { f32::INFINITY };
                let cap = |i: usize| {
                    let own = if !limits {
                        self.limit[i]
                    } else if self.limit[i].is_finite() && !self.growable[i] {
                        self.limit[i]
                    } else {
                        f32::INFINITY
                    };
                    (own.min(fit(i)) - size(i)).max(0.0)
                };
                share(&mut got, &to, &mut extra, cap);
                // Other tracks take what they can before limits are exceeded.
                if extra > 0.001 && !limits {
                    let rest: Vec<usize> = range.clone().filter(|i| !to.contains(i)).collect();
                    share(&mut got, &rest, &mut extra, |i| (self.limit[i].min(fit(i)) - self.base[i]).max(0.0));
                    rest.iter().for_each(|&i| touched[i] = true);
                }
                if extra > 0.001 {
                    let some: Vec<usize> = to.iter().copied().filter(|&i| more(self.kinds[i])).collect();
                    let to = if some.is_empty() { to } else { some };
                    let taken = got.clone();
                    share(&mut got, &to, &mut extra, |i| (fit(i) - size(i) - taken[i]).max(0.0) + taken[i]);
                    if extra > 0.001 && !limits {
                        let each = extra / to.len() as f32;
                        to.iter().for_each(|&i| got[i] += each);
                    }
                }
            }
            for &i in &(it.start..it.end).collect::<Vec<_>>() {
                planned[i] = planned[i].max(got[i]);
            }
        }
        for i in (0..n).filter(|&i| touched[i]) {
            if !limits {
                self.base[i] += planned[i];
            } else if self.limit[i].is_finite() {
                self.limit[i] += planned[i];
            } else {
                self.limit[i] = self.base[i] + planned[i];
                self.growable[i] = true;
            }
        }
        if !limits {
            for i in 0..n {
                self.limit[i] = self.limit[i].max(self.base[i]);
            }
        }
    }

    /// Fits the tracks around some items of the same span (§12.5).
    fn fit(&mut self, items: &[&Share], flexible: bool, space: Space, tight: bool) {
        if items.is_empty() {
            return;
        }
        let limited = |it: &Share, v: f32, this: &Self| {
            let most: Option<f32> = this.kinds[it.start..it.end]
                .iter()
                .map(|k| match k.1 {
                    Most::Fixed(m) | Most::Fit(m) => Some(m),
                    _ => None,
                })
                .sum();
            let most = most.map_or(f32::INFINITY, |m| m + this.gaps[it.start + 1..it.end].iter().sum::<f32>());
            v.min(most).max(it.least)
        };
        let intrinsic_max = |k: (Least, Most)| !matches!(k.1, Most::Fixed(_));
        self.spread(items, false, flexible, |k| !matches!(k.0, Least::Fixed(_)), intrinsic_max, |it, this| {
            if tight { limited(it, it.min, this) } else { it.least }
        });
        self.spread(items, false, flexible, |k| matches!(k.0, Least::MinContent | Least::MaxContent), intrinsic_max, |it, _| it.min);
        let max_max = |k: (Least, Most)| matches!(k.1, Most::MaxContent | Most::Auto | Most::Fit(_));
        if space == Space::MaxContent && tight {
            self.spread(items, false, flexible, |k| matches!(k.0, Least::Auto | Least::MaxContent), max_max, |it, this| limited(it, it.max, this));
        }
        self.spread(items, false, flexible, |k| k.0 == Least::MaxContent, max_max, |it, _| it.max);
        if flexible {
            return;
        }
        self.growable.fill(false);
        let grows = |k: (Least, Most)| matches!(k.1, Most::MinContent | Most::MaxContent | Most::Auto | Most::Fit(_));
        self.spread(items, true, false, grows, |_| true, |it, _| it.min);
        self.spread(items, true, false, max_max, |_| true, |it, _| it.max);
    }
}

/// The track sizing algorithm (§12).
/// `tight` is for finding the intrinsic size of the grid, not its layout.
fn size_tracks(kinds: &[(Least, Most)], items: &[Share], space: Space, gaps: &[f32], stretch: bool, tight: bool) -> Vec<f32> {
    let n = kinds.len();
    let base: Vec<f32> = kinds.iter().map(|k| if let Least::Fixed(v) = k.0 { v } else { 0.0 }).collect();
    let limit = kinds.iter().zip(&base).map(|(k, b)| if let Most::Fixed(v) = k.1 { v.max(*b) } else { f32::INFINITY }).collect();
    let mut s = Sizes { kinds, gaps, base, limit, growable: vec![false; n] };
    let flex: Vec<f32> = kinds.iter().map(|k| if let Most::Flex(f) = k.1 { f } else { 0.0 }).collect();
    let crosses = |i: &Share| kinds[i.start..i.end].iter().any(|k| is_flexible(k.1));

    let (loose, mut order): (Vec<&Share>, Vec<&Share>) = items.iter().partition(|i| crosses(i));
    order.sort_by_key(|i| i.end - i.start);
    for group in order.chunk_by(|a, b| a.end - a.start == b.end - b.start) {
        s.fit(group, false, space, tight);
    }
    s.fit(&loose, true, space, tight);
    let (mut base, mut limit) = (s.base, s.limit);
    for i in 0..n {
        if limit[i].is_infinite() {
            limit[i] = base[i];
        }
        limit[i] = limit[i].max(base[i]);
    }

    // Maximise (§12.6).
    let all_gaps: f32 = gaps.iter().sum();
    match space {
        Space::MinContent => {}
        Space::MaxContent => (0..n).filter(|&i| !is_flexible(kinds[i].1)).for_each(|i| base[i] = limit[i]),
        Space::Definite(w) => {
            let mut free = w - all_gaps - base.iter().sum::<f32>();
            if free > 0.0 {
                let to: Vec<usize> = (0..n).collect();
                let start = base.clone();
                let mut got = vec![0.0; n];
                share(&mut got, &to, &mut free, |i| limit[i] - start[i]);
                base.iter_mut().zip(got).for_each(|(b, g)| *b += g);
            }
        }
    }

    // Expand flexible tracks (§12.7).
    let fraction = |range: std::ops::Range<usize>, base: &[f32], space: f32| {
        let mut fixed: Vec<bool> = range.clone().map(|i| !is_flexible(kinds[i].1)).collect();
        loop {
            let tracks = || range.clone().zip(fixed.iter());
            let used: f32 = tracks().filter(|t| *t.1).map(|t| base[t.0]).sum();
            let sum: f32 = tracks().filter(|t| !*t.1).map(|t| flex[t.0]).sum();
            let fr = (space - used).max(0.0) / sum.max(1.0);
            let small: Vec<usize> = tracks().filter(|t| !*t.1 && fr * flex[t.0] < base[t.0] - 0.001).map(|t| t.0 - range.start).collect();
            if small.is_empty() {
                return fr;
            }
            small.into_iter().for_each(|i| fixed[i] = true);
        }
    };
    if kinds.iter().any(|k| is_flexible(k.1)) {
        let fr = match space {
            Space::MinContent => 0.0,
            Space::Definite(w) => fraction(0..n, &base, w - all_gaps),
            Space::MaxContent => {
                let own = (0..n).filter(|&i| flex[i] > 0.0).map(|i| base[i] / flex[i].max(1.0)).fold(0.0, f32::max);
                loose.iter().map(|i| fraction(i.start..i.end, &base, i.max - gaps[i.start + 1..i.end].iter().sum::<f32>())).fold(own, f32::max)
            }
        };
        (0..n).filter(|&i| is_flexible(kinds[i].1)).for_each(|i| base[i] = base[i].max(fr * flex[i]));
    }

    // Stretch `auto` tracks (§12.8).
    if let (Space::Definite(w), true) = (space, stretch) {
        let free = w - all_gaps - base.iter().sum::<f32>();
        let autos: Vec<usize> = (0..n).filter(|&i| kinds[i].1 == Most::Auto).collect();
        if free > 0.0 {
            autos.iter().for_each(|&i| base[i] += free / autos.len() as f32);
        }
    }
    base
}

/// Distributes extra space equally, up to a cap for what each gets.
fn share(got: &mut [f32], to: &[usize], extra: &mut f32, cap: impl Fn(usize) -> f32) {
    let mut open: Vec<usize> = to.iter().copied().filter(|&i| cap(i) > got[i]).collect();
    while *extra > 0.001 && !open.is_empty() {
        let each = *extra / open.len() as f32;
        for &i in &open {
            let add = each.min(cap(i) - got[i]).max(0.0);
            got[i] += add;
            *extra -= add;
        }
        open.retain(|&i| cap(i) > got[i] + 0.001);
    }
}
