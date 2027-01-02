//! Which part of a run of text is selected.

use crate::{Matrix, Rect};
use rustium_css::style::WritingMode;
use rustium_layout::{Glyphs, TextRun};

/// How far into a run a character starts. Characters without a glyph of their
/// own lie between their neighbours.
pub fn place_in(run: &TextRun, width: f32, at: u32) -> f32 {
    if !run.rtl {
        return place_among(&run.glyphs, width, at);
    }
    // Characters start on their right.
    let Some(i) = run.glyphs.iter().position(|g| g.at <= at) else { return width };
    if run.glyphs.at(i).at < at {
        return run.glyphs.at(i).x;
    }
    let same = run.glyphs.iter().skip(i).take_while(|g| g.at == at).count();
    run.glyphs.get(i + same).map_or(width, |g| g.x)
}

fn place_among(glyphs: &Glyphs, width: f32, at: u32) -> f32 {
    let i = glyphs.iter().rposition(|g| g.at <= at);
    let Some(i) = i else { return 0.0 };
    let g = glyphs.at(i);
    if g.at == at {
        let first = glyphs.iter().take(i).rev().take_while(|h| h.at == at).last().unwrap_or(g);
        return first.x + first.lead;
    }
    let Some(next) = glyphs.get(i + 1).filter(|n| n.at > at) else { return width };
    let end = g.x + g.advance;
    if next.x - end < 0.5 {
        // Inside of a glyph for several characters.
        return g.x + (next.x - g.x) * (at - g.at) as f32 / (next.at - g.at) as f32;
    }
    // White space has no glyph, and all of it but one character collapses.
    if at > g.at + 1 { next.x } else { end }
}

/// How long the line of a run is that takes up a box.
pub fn run_length(r: &Rect, mode: WritingMode) -> f32 {
    if mode.is_vertical() { r.h() } else { r.w() }
}

/// The part of a run between two places along its line.
pub fn run_piece(r: &Rect, mode: WritingMode, a: f32, b: f32) -> Rect {
    match mode {
        WritingMode::HorizontalTb => Rect { x0: r.x0 + a, x1: r.x0 + b, ..*r },
        WritingMode::SidewaysLr => Rect { y0: r.y1 - b, y1: r.y1 - a, ..*r },
        _ => Rect { y0: r.y0 + a, y1: r.y0 + b, ..*r },
    }
}

/// Where a point is along the line of a run.
pub fn along_run(r: &Rect, mode: WritingMode, x: f32, y: f32) -> f32 {
    match mode {
        WritingMode::HorizontalTb => x - r.x0,
        WritingMode::SidewaysLr => r.y1 - y,
        _ => y - r.y0,
    }
}

/// From a line that goes to the right, with its top left corner at the
/// origin, to where it is.
pub(crate) fn run_matrix(r: &Rect, mode: WritingMode) -> Matrix {
    match mode {
        WritingMode::HorizontalTb => Matrix::translate(r.x0, r.y0),
        WritingMode::SidewaysLr => Matrix([0.0, -1.0, 1.0, 0.0, r.x0, r.y1]),
        _ => Matrix([0.0, 1.0, -1.0, 0.0, r.x1, r.y0]),
    }
}

/// The box of the characters of a run that are in a range.
pub fn part_of(r: &Rect, mode: WritingMode, run: &TextRun, from: u32, to: u32) -> Option<Rect> {
    let glyphs = &run.glyphs;
    let len = run_length(r, mode);
    let end = |i: usize| glyphs.get(i + 1).map_or(len, |g| g.x);
    let (first, last) = (glyphs.iter().map(|g| g.at).min()?, glyphs.iter().map(|g| g.at).max()?);
    if last < from || first >= to {
        return None;
    }
    let (a, b) = if run.rtl {
        let inside = |i: &usize| (from..to).contains(&glyphs.at(*i).at);
        let all: Vec<usize> = (0..glyphs.len()).filter(inside).collect();
        (glyphs.at(*all.first()?).x, end(*all.last()?))
    } else {
        let a = if from <= first { 0.0 } else { place_among(glyphs, len, from) };
        (a, if to > last { len } else { place_among(glyphs, len, to) })
    };
    (b > a).then(|| run_piece(r, mode, a, b))
}
