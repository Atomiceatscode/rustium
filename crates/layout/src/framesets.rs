//! `<frameset>` (HTML §15.6): rows and columns of frames that fill the viewport.

use crate::boxes::{node, BoxId, BoxKind, BoxTree};
use rustium_css::style::*;
use rustium_css::{Color, ComputedStyle, Lp, Size};
use rustium_dom::{Document, NodeId};
use std::rc::Rc;

/// How large a row or column wants to be.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Track {
    Pixels(i64),
    Percent(f64),
    Share(i64),
}

fn tracks(list: Option<&str>) -> Vec<Track> {
    let list = list.unwrap_or("").trim_matches(|c: char| c.is_ascii_whitespace());
    let list = list.strip_suffix(',').unwrap_or(list);
    if list.is_empty() {
        return vec![Track::Share(1)];
    }
    let one = |t: &str| {
        let t = t.trim_start_matches(|c: char| c.is_ascii_whitespace());
        let end = t.char_indices().find(|&(i, c)| !(c.is_ascii_digit() || c == '.' || i == 0 && c == '-')).map_or(t.len(), |(i, _)| i);
        let n = t[..end].parse::<f64>().unwrap_or(0.0).clamp(0.0, 1e12);
        match t[end..].trim_start_matches(|c: char| c.is_ascii_whitespace() || c.is_ascii_digit() || c == '.').chars().next() {
            Some('*') => Track::Share((n as i64).max(1)),
            Some('%') => Track::Percent(n),
            _ => Track::Pixels(n as i64),
        }
    };
    list.split(',').take(1000).map(one).collect()
}

/// Whole pixels for each track, which use all of `space`.
fn sizes(tracks: &[Track], space: f32) -> Vec<f32> {
    let space = space.max(0.0) as i64;
    let mut out: Vec<i64> = tracks
        .iter()
        .map(|t| match *t {
            Track::Pixels(n) => n,
            Track::Percent(p) => (p * space as f64 / 100.0) as i64,
            Track::Share(_) => 0,
        })
        .collect();
    let mut left = space;
    // What the ones of a kind get: all of `to` if they are to fill it, or only if they want more.
    let fit = |out: &mut Vec<i64>, is: &dyn Fn(&Track) -> bool, to: i64, fill: bool| -> i64 {
        let sum: i64 = tracks.iter().zip(out.iter()).filter(|(t, _)| is(t)).map(|(_, n)| *n).sum();
        if sum > to || fill && sum > 0 {
            for (t, n) in tracks.iter().zip(out.iter_mut()) {
                if is(t) {
                    *n = (*n as f64 * to as f64 / sum as f64) as i64;
                }
            }
        }
        tracks.iter().zip(out.iter()).filter(|(t, _)| is(t)).map(|(_, n)| *n).sum()
    };
    let pixels = |t: &Track| matches!(t, Track::Pixels(_));
    let percents = |t: &Track| matches!(t, Track::Percent(_));
    left -= fit(&mut out, &pixels, left, false);
    left -= fit(&mut out, &percents, left, false);
    let shares: i64 = tracks.iter().map(|t| if let Track::Share(n) = t { *n } else { 0 }).sum();
    let mut last = None;
    if shares > 0 {
        for (i, t) in tracks.iter().enumerate() {
            if let Track::Share(n) = t {
                out[i] = (*n as f64 * left as f64 / shares as f64) as i64;
                last = Some(i);
            }
        }
    } else if left > 0 {
        // Without anything to take the rest, the others grow.
        let of_percents = tracks.iter().zip(&out).any(|(t, n)| percents(t) && *n > 0);
        let is: &dyn Fn(&Track) -> bool = if of_percents { &percents } else { &pixels };
        let now: i64 = tracks.iter().zip(&out).filter(|(t, _)| is(t)).map(|(_, n)| *n).sum();
        fit(&mut out, is, now + left, true);
        last = tracks.iter().zip(&out).rposition(|(t, n)| is(t) && *n > 0);
    }
    let used: i64 = out.iter().sum();
    let last = last.unwrap_or(out.len() - 1);
    out[last] += space - used;
    out.into_iter().map(|n| n.max(0) as f32).collect()
}

/// The look of the lines between frames, which nested sets take over.
#[derive(Clone, Copy)]
struct Lines {
    width: f32,
    color: Color,
}

fn at(s: &ComputedStyle, [x, y, w, h]: [f32; 4]) -> ComputedStyle {
    let mut s = s.clone();
    let px = |v: f32| Size::Lp(Lp::px(v));
    (s.position, s.display, s.float) = (Position::Absolute, Display::Block, Float::None);
    s.inset = [px(y), Size::Auto, Size::Auto, px(x)];
    s.margin = std::array::from_fn(|_| px(0.0));
    (s.width, s.height, s.border_box) = (px(w), px(h), true);
    s
}

/// Puts what is in a `<frameset>` in its place.
fn arrange(doc: &Document, tree: &mut BoxTree, id: BoxId, (w, h): (f32, f32), mut lines: Lines) {
    let Some(e) = tree.get(id).node.and_then(|n| doc.element(n)) else { return };
    if let Some(v) = e.attr("border").and_then(|v| v.trim().parse::<f32>().ok()) {
        lines.width = v.clamp(0.0, 1000.0).floor();
    }
    if e.attr("frameborder").is_some_and(|v| matches!(v.trim(), "0") || v.trim().eq_ignore_ascii_case("no")) {
        lines.width = 0.0;
    }
    if let Some(c) = e.attr("bordercolor").and_then(rustium_css::hints::legacy_color) {
        lines.color = c;
    }
    let gaps = |n: usize| lines.width * (n - 1) as f32;
    let (cols, rows) = (tracks(e.attr("cols")), tracks(e.attr("rows")));
    let (cols, rows) = (sizes(&cols, w - gaps(cols.len())), sizes(&rows, h - gaps(rows.len())));
    let starts = |l: &[f32]| {
        let mut to = 0.0;
        l.iter().map(|v| (to, to += v + lines.width).0).collect::<Vec<f32>>()
    };
    let (lefts, tops) = (starts(&cols), starts(&rows));
    let is_part = |n: NodeId| doc.is_html(n, "frame") || doc.is_html(n, "frameset");
    let kids: Vec<BoxId> = tree.get(id).children.iter().copied().filter(|&k| tree.get(k).node.is_some_and(is_part)).take(cols.len() * rows.len()).collect();
    for (i, &k) in kids.iter().enumerate() {
        let (c, r) = (i % cols.len(), i / cols.len());
        let place = [lefts[c], tops[r], cols[c], rows[r]];
        let s = at(&tree.get(k).style, place);
        tree.get_mut(k).style = Rc::new(s);
        if tree.get(k).node.is_some_and(|n| doc.is_html(n, "frameset")) {
            arrange(doc, tree, k, (cols[c], rows[r]), lines);
        }
    }
    let mut all = kids;
    let plain = ComputedStyle::inherit_from(&tree.get(id).style);
    let mut line = |place: [f32; 4], across: bool| {
        let mut s = at(&plain, place);
        s.background_color = Some(lines.color);
        if lines.width >= 3.0 {
            let (a, b) = if across { (0, 2) } else { (3, 1) };
            (s.border_width[a], s.border_width[b]) = (1.0, 1.0);
            (s.border_style[a], s.border_style[b]) = (BorderStyle::Solid, BorderStyle::Solid);
            (s.border_color[a], s.border_color[b]) = (Some(Color::rgba(170, 170, 170, 255)), Some(Color::BLACK));
        }
        all.push(tree.push(node(BoxKind::BlockContainer, Rc::new(s), None, Vec::new())));
    };
    if lines.width > 0.0 {
        tops.iter().skip(1).for_each(|y| line([0.0, y - lines.width, w, lines.width], true));
        lefts.iter().skip(1).for_each(|x| line([x - lines.width, 0.0, lines.width, h], false));
    }
    tree.get_mut(id).children = all;
}

/// Arranges the outermost `<frameset>` of a page, which is as large as the viewport.
pub(crate) fn place(doc: &Document, tree: &mut BoxTree, root: BoxId, width: f32, height: f32) {
    let is_set = |t: &BoxTree, id: BoxId| t.get(id).node.is_some_and(|n| doc.is_html(n, "frameset"));
    let Some(id) = tree.get(root).children.iter().copied().find(|&k| is_set(tree, k)) else { return };
    let mut s = at(&tree.get(id).style, [0.0, 0.0, width, height]);
    s.position = Position::Relative;
    tree.get_mut(id).style = Rc::new(s);
    arrange(doc, tree, id, (width, height), Lines { width: 6.0, color: Color::rgba(208, 208, 208, 255) });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_pixels() {
        let of = |t: &str, w: f32| sizes(&tracks(Some(t)), w - 6.0 * (tracks(Some(t)).len() - 1) as f32);
        assert_eq!(of("25%,*,100", 600.0), [147.0, 341.0, 100.0]);
        assert_eq!(of("100,25%", 600.0), [100.0, 494.0]);
        assert_eq!(of("80%,60%", 600.0), [339.0, 255.0]);
        assert_eq!(of("700,300,*", 600.0), [411.0, 176.0, 1.0]);
        assert_eq!(of("4294967227*,*", 600.0), [593.0, 1.0]);
        assert_eq!(of("50 , 1.5*,*", 600.0), [50.0, 269.0, 269.0]);
        assert_eq!(of("700,10%,20%", 600.0), [588.0, 0.0, 0.0]);
        assert_eq!(of("10,-5", 600.0), [594.0, 0.0]);
        assert_eq!(of("", 600.0), [600.0]);
    }
}
