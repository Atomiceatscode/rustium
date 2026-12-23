//! Which part of a run of text is selected.

use crate::Rect;
use rustium_layout::Glyph;

/// How far into a run a character starts. Characters without a glyph of their
/// own lie between their neighbours.
pub fn place_in(glyphs: &[Glyph], width: f32, at: u32) -> f32 {
    let i = glyphs.iter().rposition(|g| g.at <= at);
    let Some(i) = i else { return 0.0 };
    let g = &glyphs[i];
    if g.at == at {
        return glyphs[..i].iter().rev().take_while(|h| h.at == at).last().unwrap_or(g).x;
    }
    let Some(next) = glyphs.get(i + 1).filter(|n| n.at > at) else { return width };
    // White space has no glyph, and all of it but one character collapses.
    if at > g.at + 1 {
        return next.x;
    }
    (next.x - g.size * 0.25).max((g.x + next.x) / 2.0)
}

/// The box of the characters of a run that are in a range.
pub fn part_of(r: &Rect, glyphs: &[Glyph], from: u32, to: u32) -> Option<Rect> {
    let end = |i: usize| glyphs.get(i + 1).map_or(r.w(), |g| g.x);
    let rtl = glyphs.len() > 1 && glyphs[0].at > glyphs[glyphs.len() - 1].at;
    let (first, last) = (glyphs.iter().map(|g| g.at).min()?, glyphs.iter().map(|g| g.at).max()?);
    if last < from || first >= to {
        return None;
    }
    let (a, b) = if rtl {
        let inside = |i: &usize| (from..to).contains(&glyphs[*i].at);
        let all: Vec<usize> = (0..glyphs.len()).filter(inside).collect();
        (glyphs[*all.first()?].x, end(*all.last()?))
    } else {
        let a = if from <= first { 0.0 } else { place_in(glyphs, r.w(), from) };
        (a, if to > last { r.w() } else { place_in(glyphs, r.w(), to) })
    };
    (b > a).then(|| Rect { x0: r.x0 + a, x1: r.x0 + b, ..*r })
}
