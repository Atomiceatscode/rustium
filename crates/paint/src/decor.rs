//! Lines under, over and through text.

use crate::canvas::{Path, Rect};
use crate::{glyph_path, premultiply, Context, Painter, Target};
use rustium_css::Color;
use rustium_layout::{Decoration, LineLook, TextRun, UnderlinePlace};

/// The text that a line belongs to.
pub(crate) struct Line<'a> {
    pub x: f32,
    /// The top of the run, and its baseline.
    pub y: f32,
    pub baseline: f32,
    pub long: f32,
    pub run: &'a TextRun,
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Under,
    Over,
    Through,
}

impl Painter<'_> {
    /// Draws the lines of one element: those through the text, or the others.
    pub(crate) fn draw_lines(&mut self, d: &Decoration, l: &Line, color: Option<Color>, through: bool, cx: &Context) {
        let color = color.unwrap_or(d.color);
        if color.a == 0 {
            return;
        }
        let t = d.thickness;
        let top = l.y + d.top;
        let base = top + d.ascent;
        let mut under = d.lines.underline;
        let mut over = d.lines.overline;
        if d.swapped {
            std::mem::swap(&mut under, &mut over);
        }
        let offset = d.offset.unwrap_or(0.0);
        if through {
            if d.lines.line_through {
                self.draw_line(d, l, base - d.ascent / 3.0 - t / 2.0, Side::Through, color, cx);
            }
            return;
        }
        // Lines that change places keep their distance.
        if under {
            let y = match d.place {
                _ if d.swapped => base + d.descent,
                UnderlinePlace::Auto if d.offset.is_none() => base + d.gap,
                UnderlinePlace::Auto => base + offset,
                UnderlinePlace::At(p) => base + p + offset,
                UnderlinePlace::Under => base + d.descent + offset,
            };
            self.draw_line(d, l, y, Side::Under, color, cx);
        }
        if over {
            let away = if d.swapped { offset } else { 0.0 };
            self.draw_line(d, l, top - t - away, Side::Over, color, cx);
        }
    }

    fn draw_line(&mut self, d: &Decoration, l: &Line, y: f32, side: Side, color: Color, cx: &Context) {
        let (x0, x1) = (l.x + d.from, l.x + l.long + d.to);
        if x1 <= x0 {
            return;
        }
        let y = (y + 1e-3).round();
        let t = d.thickness.round().max(1.0);
        // The second of two lines is further away from the text.
        let away = match side {
            Side::Over => -1.0,
            _ => 1.0,
        };
        let wave = 1.5 * t.max(2.0);
        let (from, to) = match d.look {
            LineLook::Double if side == Side::Through => (y - t, y + 2.0 * t),
            LineLook::Double if side == Side::Over => (y - 2.0 * t, y + t),
            LineLook::Double => (y, y + 3.0 * t),
            LineLook::Wavy if side == Side::Through => (y + t / 2.0 - wave, y + t / 2.0 + wave),
            LineLook::Wavy if side == Side::Over => (y + t - 2.0 * wave, y + t),
            LineLook::Wavy => (y, y + 2.0 * wave),
            _ => (y, y + t),
        };
        let gaps = if d.skips_ink && side != Side::Through { self.crossings(l, from, to, t, d.skips_all, cx) } else { Vec::new() };
        let mut pieces = Vec::new();
        let mut at = x0;
        for (a, b) in gaps {
            if a > at {
                pieces.push((at, a.min(x1)));
            }
            at = at.max(b);
        }
        if at < x1 {
            pieces.push((at, x1));
        }
        // Patterns go on from one run to the next.
        let (x0, x1) = (x0 - d.before, x1 + d.after);
        let path = match d.look {
            LineLook::Solid => {
                for (a, b) in pieces {
                    self.fill_rect(&Rect::new(a, y, b - a, t), color, cx);
                }
                return;
            }
            LineLook::Double => {
                let first = if side == Side::Through { y - t } else { y };
                for (a, b) in pieces {
                    self.fill_rect(&Rect::new(a, first, b - a, t), color, cx);
                    self.fill_rect(&Rect::new(a, first + 2.0 * t * away, b - a, t), color, cx);
                }
                return;
            }
            LineLook::Dotted if t < 2.0 => dashes(x0, x1, y, t, t, t),
            LineLook::Dotted => dots(x0, x1, y, t),
            LineLook::Dashed => dashes(x0, x1, y, t, 3.0 * t, 2.0 * t),
            LineLook::Wavy => waves(x0, x1, (from + to) / 2.0, wave - t / 2.0, t),
        };
        let Target::Canvas(canvas) = &mut self.target else { return };
        let slack = 4.0 * t;
        for (a, b) in pieces {
            let clip = cx.clip.intersect(&Rect::new(a, from - slack, b - a, to - from + 2.0 * slack), &[(0.0, 0.0); 4], &cx.m);
            canvas.fill_path(&path, &cx.m, &premultiply(color), &clip);
        }
    }

    /// Where glyphs cross a line, with some room around them.
    fn crossings(&self, l: &Line, top: f32, bottom: f32, t: f32, all: bool, cx: &Context) -> Vec<(f32, f32)> {
        let mut out: Vec<(f32, f32)> = Vec::new();
        let room = t.clamp(1.0, 13.0);
        for g in l.run.glyphs.iter() {
            // Ideographs stand on lines without gaps.
            if g.upright.is_some() || !all && self.fonts.is_ideograph(g.face, g.id) {
                continue;
            }
            let (path, k) = glyph_path(self.fonts, g.face, g.id, g.size, cx.m.mean_scale());
            let (x, y) = (l.x + g.x, l.baseline + g.y);
            let (mut a, mut b) = (f32::INFINITY, f32::NEG_INFINITY);
            for p in &path.polygons {
                let at = |i: usize| (x + p[i % p.len()].0 * k, y - p[i % p.len()].1 * k);
                for i in 0..p.len() {
                    let ((ax, ay), (bx, by)) = (at(i), at(i + 1));
                    if ay.max(by) <= top || ay.min(by) >= bottom {
                        continue;
                    }
                    let on = |y: f32| if ay == by { ax } else { ax + (bx - ax) * (y - ay) / (by - ay) };
                    for v in [on(ay.clamp(top, bottom)), on(by.clamp(top, bottom))].into_iter().chain((ay == by).then_some(bx)) {
                        (a, b) = (a.min(v), b.max(v));
                    }
                }
            }
            if a <= b {
                out.push((a - room, b + room));
            }
        }
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        out
    }
}

fn dashes(x0: f32, x1: f32, y: f32, t: f32, long: f32, gap: f32) -> Path {
    let mut out = Path::default();
    // Gaps change a little for the line to end with a dash.
    let n = ((x1 - x0 + gap) / (long + gap)).round().max(1.0);
    let step = if n > 1.0 { (x1 - x0 - long) / (n - 1.0) } else { 0.0 };
    for i in 0..n as usize {
        let a = x0 + i as f32 * step;
        out.polygons.extend(Path::rect(&Rect::new(a, y, long.min(x1 - a), t)).polygons);
    }
    out
}

fn dots(x0: f32, x1: f32, y: f32, t: f32) -> Path {
    let mut out = Path::default();
    let n = ((x1 - x0 + t) / (2.0 * t)).round().max(1.0);
    let step = if n > 1.0 { (x1 - x0 - t) / (n - 1.0) } else { 0.0 };
    for i in 0..n as usize {
        out.polygons.extend(Path::rounded(&Rect::new(x0 + i as f32 * step, y, t, t), &[(t / 2.0, t / 2.0); 4]).polygons);
    }
    out
}

/// A wave around a height, which goes on from one run to the next.
fn waves(x0: f32, x1: f32, middle: f32, high: f32, t: f32) -> Path {
    let long = 4.0 * t.max(2.0);
    let steps = 16.0;
    let first = (x0 / long * steps).floor() as i64 - 1;
    let last = (x1 / long * steps).ceil() as i64 + 1;
    let (mut above, mut below) = (Vec::new(), Vec::new());
    for i in first..=last.min(first + 100_000) {
        let turn = i as f32 / steps * std::f32::consts::TAU;
        let (x, y) = (i as f32 / steps * long, middle - high * turn.sin());
        let slope = -high * turn.cos() * std::f32::consts::TAU / long;
        let k = t / 2.0 / (1.0 + slope * slope).sqrt();
        above.push((x + slope * k, y - k));
        below.push((x - slope * k, y + k));
    }
    above.extend(below.into_iter().rev());
    Path::polygon(above)
}
