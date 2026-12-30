//! Boxes that sit on a path (Motion Path 1). Where a box is on its path takes
//! what it is contained by, so that this is found once after layout and kept
//! in the styles of the fragments.

use crate::canvas::{Matrix, Path, Rect};
use crate::{effects, radii, shrink_radii, svg, Boxes, Corners};
use rustium_css::effects::{clip_path, BasicShape, RefBox};
use rustium_css::style::ComputedStyle;
use rustium_css::tokenizer::Token;
use rustium_css::values::{Cursor, Units};
use rustium_css::{Lp, StyleTree};
use rustium_dom::{Document, NodeId};
use rustium_layout::{marks, Fragment, FragmentKind};
use std::rc::Rc;

type Point = (f32, f32);

/// What can be moved along.
enum Way {
    /// Whether they are closed, and whether they stand for one curve.
    Lines(Vec<Vec<Point>>, bool, bool),
    /// From a point in a direction in degrees, with its length.
    Ray(Point, f32, f32),
}

/// Finds the places of all boxes on their paths.
pub fn place_on_paths(page: &mut Fragment, from: (&Document, &StyleTree)) {
    fn visit(f: &mut Fragment, around: Option<(&Fragment, f32, f32)>, from: (&Document, &StyleTree)) {
        if f.style.raw("offset-path").is_some() && !matches!(f.kind, FragmentKind::Inline { .. } | FragmentKind::Text(_)) {
            let own = Rect::new(0.0, 0.0, f.w, f.h);
            let at = |&(a, x, y): &(&Fragment, f32, f32)| (Boxes::new(a, -x - f.x, -y - f.y), a.style.clone());
            let m = motion(&f.style, &own, around.as_ref().map(at).as_ref(), from);
            Rc::make_mut(&mut f.style).motion = m;
        }
        if !f.children.has(marks::PATH) {
            return;
        }
        // Boxes without an element do not contain others.
        let holds = f.node.is_some() && !matches!(f.kind, FragmentKind::Inline { .. });
        let mut kids = std::mem::take(&mut f.children);
        let here = match around {
            Some((a, x, y)) if !holds => Some((a, x + f.x, y + f.y)),
            _ => Some((&*f, 0.0, 0.0)),
        };
        kids.iter_mut().for_each(|c| visit(c, here, from));
        f.children = kids;
    }
    // Copies of what layouts share are only made if it takes them.
    if page.has(marks::PATH) {
        visit(page, None, from);
    }
}

fn point(v: Option<&Rc<[Token]>>) -> Option<(Lp, Lp)> {
    rustium_css::effects::place(v?)
}

/// The matrix that moves a box onto its path, from the corner of `own`. The
/// boxes are those of what contains it, in the same coordinates.
pub fn motion(s: &ComputedStyle, own: &Rect, around: Option<&(Boxes, Rc<ComputedStyle>)>, from: (&Document, &StyleTree)) -> Option<[f32; 6]> {
    let value = s.raw("offset-path")?;
    let start = s.raw("offset-position");
    let is_auto = start.is_some_and(|v| v.first().is_some_and(|t| t.is_ident("auto")));
    let area_of = |area: RefBox| match around {
        None => (*own, Corners::default()),
        Some((b, style)) => {
            let r = match area {
                RefBox::Padding => b.padding,
                RefBox::Content | RefBox::Fill => b.content,
                _ => b.border,
            };
            let o = &b.border;
            (r, shrink_radii(radii(style, o), [r.y0 - o.y0, o.x1 - r.x1, o.y1 - r.y1, r.x0 - o.x0]))
        }
    };
    // Where the path begins if it does not say so itself.
    let center = |r: &Rect| match point(start).filter(|_| !is_auto) {
        Some((x, y)) => (r.x0 + x.resolve(r.w()), r.y0 + y.resolve(r.h())),
        None if is_auto => (own.x0, own.y0),
        None => ((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0),
    };
    let way = match value.first()? {
        Token::Url(u) => element_path(from, u)?,
        Token::Function(f) if f.eq_ignore_ascii_case("url") => match value.get(1)? {
            Token::String(u) => element_path(from, u)?,
            _ => return None,
        },
        Token::Function(f) if f.eq_ignore_ascii_case("ray") => {
            let end = value.iter().position(|t| *t == Token::CloseParen).filter(|&e| e + 2 >= value.len()).unwrap_or(value.len() - 1);
            let end = value.iter().rposition(|t| *t == Token::CloseParen).unwrap_or(end);
            let area = clip_path(rustium_css::parser::trim(&value[end + 1..]), Units::default()).map_or(RefBox::Border, |c| c.area);
            let r = area_of(area).0;
            let inside = &value[1..end];
            let at = inside.iter().position(|t| t.is_ident("at"));
            let given = at.and_then(|i| rustium_css::effects::place(&inside[i + 1..]));
            let start = given.map_or_else(|| center(&r), |(x, y)| (r.x0 + x.resolve(r.w()), r.y0 + y.resolve(r.h())));
            let words = &inside[..at.unwrap_or(inside.len())];
            let mut c = Cursor::new(&[], Units::default());
            let angle = words.iter().enumerate().find_map(|(i, _)| {
                c = Cursor::new(&words[i..], Units::default());
                c.angle()
            })?;
            let has = |k: &str| words.iter().any(|t| t.is_ident(k));
            let mut len = ray_length(&r, start, angle, &has);
            if has("contain") {
                len = (len - own.w().max(own.h()) / 2.0).max(0.0);
            }
            Way::Ray(start, angle, len)
        }
        _ => {
            let c = clip_path(value, Units::default())?;
            let (r, corners) = area_of(c.area);
            let at = |given: &Option<(Lp, Lp)>| {
                let at = center(&r);
                given.clone().or(Some((Lp::px(at.0 - r.x0), Lp::px(at.1 - r.y0))))
            };
            match c.shape {
                Some(BasicShape::Path { data, .. }) => from_data(&data, *own),
                Some(shape) => {
                    let (shape, round) = match shape {
                        BasicShape::Circle(reach, p) => (BasicShape::Circle(reach, at(&p)), true),
                        BasicShape::Ellipse(x, y, p) => (BasicShape::Ellipse(x, y, at(&p)), true),
                        s => (s, false),
                    };
                    let closed = match &shape {
                        BasicShape::Shape { steps, .. } => steps.last().is_some_and(|s| s.kind == 'z'),
                        _ => true,
                    };
                    let mut lines = effects::shape_path(&shape, &r).polygons;
                    if let (BasicShape::Inset(..), Some(l)) = (&shape, lines.first_mut()) {
                        after_corner(l);
                    }
                    if lines.is_empty() && round {
                        // Without any size it is a point.
                        let c = match &shape {
                            BasicShape::Circle(_, Some(p)) | BasicShape::Ellipse(_, _, Some(p)) => p.clone(),
                            _ => return None,
                        };
                        lines.push(vec![(r.x0 + c.0.resolve(r.w()), r.y0 + c.1.resolve(r.h())); 2]);
                    }
                    Way::Lines(lines, closed, round)
                }
                None => {
                    let mut lines = Path::rounded(&r, corners).polygons;
                    lines.iter_mut().for_each(after_corner);
                    Way::Lines(lines, true, false)
                }
            }
        }
    };

    let distance = s.raw("offset-distance").and_then(|v| Cursor::new(v, Units::default()).lp()).unwrap_or(Lp::ZERO);
    let (to, tangent) = match way {
        Way::Ray((x, y), angle, len) => {
            let d = distance.resolve(len);
            let (sin, cos) = angle.to_radians().sin_cos();
            ((x + sin * d, y - cos * d), angle - 90.0)
        }
        Way::Lines(l, closed, round) => along(l, closed, round, &distance)?,
    };
    let mut turn = 0.0;
    let rotate = s.raw("offset-rotate").map(|v| v.to_vec()).unwrap_or_else(|| vec![Token::Ident("auto".into())]);
    for (i, t) in rotate.iter().enumerate() {
        if t.is_ident("auto") {
            turn += tangent;
        } else if t.is_ident("reverse") {
            turn += tangent + 180.0;
        } else if let Some(a) = Cursor::new(&rotate[i..], Units::default()).angle() {
            turn += a;
            break;
        }
    }
    let (w, h) = (own.w(), own.h());
    let (ax, ay) = match point(s.raw("offset-anchor")) {
        Some((x, y)) => (x.resolve(w), y.resolve(h)),
        None => (s.transform_origin.0.resolve(w), s.transform_origin.1.resolve(h)),
    };
    let (mut sin, mut cos) = turn.to_radians().sin_cos();
    if (turn / 90.0 - (turn / 90.0).round()).abs() < 1e-4 {
        (sin, cos) = (sin.round(), cos.round());
    }
    let m = Matrix::translate(to.0 - own.x0, to.1 - own.y0).then(Matrix([cos, sin, -sin, cos, 0.0, 0.0])).then(Matrix::translate(-ax, -ay));
    Some(m.0)
}

/// Boxes with round corners are followed from the end of the first corner.
fn after_corner(l: &mut Vec<Point>) {
    let top = l.iter().map(|p| p.1).fold(f32::INFINITY, f32::min);
    let first = l.iter().enumerate().filter(|p| p.1 .1 <= top + 1e-3).min_by(|p, q| p.1 .0.total_cmp(&q.1 .0));
    if let Some((i, _)) = first {
        l.rotate_left(i);
    }
}

fn from_data(data: &str, own: Rect) -> Way {
    let closed = data.trim_end().ends_with(['z', 'Z']);
    let place = |l: Vec<Point>| l.into_iter().map(|p| (p.0 + own.x0, p.1 + own.y0)).collect();
    Way::Lines(svg::path_lines(data).into_iter().map(place).collect(), closed, false)
}

/// The path of an SVG shape in the document.
fn element_path((doc, styles): (&Document, &StyleTree), url: &str) -> Option<Way> {
    let id = url.strip_prefix('#')?;
    let n: NodeId = doc.descendants(doc.page).find(|&n| doc.attr(n, "id") == Some(id))?;
    let (lines, closed) = svg::lines_of(doc, styles, n)?;
    Some(Way::Lines(lines, closed, false))
}

fn ray_length(r: &Rect, (x, y): Point, angle: f32, has: &dyn Fn(&str) -> bool) -> f32 {
    let sides = [x - r.x0, r.x1 - x, y - r.y0, r.y1 - y];
    let near = |a: f32, b: f32| a.abs().min(b.abs());
    let far = |a: f32, b: f32| a.abs().max(b.abs());
    if has("farthest-side") {
        far(far(sides[0], sides[1]), far(sides[2], sides[3]))
    } else if has("closest-corner") {
        near(sides[0], sides[1]).hypot(near(sides[2], sides[3]))
    } else if has("farthest-corner") {
        far(sides[0], sides[1]).hypot(far(sides[2], sides[3]))
    } else if has("sides") {
        if sides.iter().any(|&s| s < 0.0) {
            return 0.0;
        }
        let (sin, cos) = angle.to_radians().sin_cos();
        let reach = |d: f32, back: f32, on: f32| if d.abs() < 1e-6 { f32::INFINITY } else if d < 0.0 { back / -d } else { on / d };
        reach(sin, sides[0], sides[1]).min(reach(-cos, sides[2], sides[3]))
    } else {
        near(near(sides[0], sides[1]), near(sides[2], sides[3]))
    }
}

/// The point at a distance along lines, and the direction there in degrees.
fn along(mut lines: Vec<Vec<Point>>, closed: bool, round: bool, distance: &Lp) -> Option<(Point, f32)> {
    if closed {
        for l in &mut lines {
            if l.first() != l.last() {
                l.push(l[0]);
            }
        }
    }
    let len = |p: Point, q: Point| (q.0 - p.0).hypot(q.1 - p.1);
    let total: f32 = lines.iter().flat_map(|l| l.windows(2)).map(|w| len(w[0], w[1])).sum();
    let first = *lines.first()?.first()?;
    if total <= 0.0 {
        return Some((first, 0.0));
    }
    let d = distance.resolve(total);
    let mut left = if closed && lines.len() == 1 { d.rem_euclid(total) } else { d.clamp(0.0, total) };
    let direction = |p: Point, q: Point| (q.1 - p.1).atan2(q.0 - p.0).to_degrees();
    let mut end = (first, 0.0);
    let count: usize = lines.first().map_or(0, |l| l.len() - 1);
    for (i, w) in lines.iter().flat_map(|l| l.windows(2)).enumerate() {
        let l = len(w[0], w[1]);
        if l <= 0.0 {
            continue;
        }
        if left < l {
            let k = left / l;
            let mut turn = direction(w[0], w[1]);
            if round && count > 2 {
                // The lines stand for a curve, which turns from one to the next.
                let next = |i: usize| direction(lines[0][i % count], lines[0][i % count + 1]);
                let (before, after) = (next(i + count - 1), next(i + 1));
                let step = |a: f32, b: f32| (b - a + 540.0).rem_euclid(360.0) - 180.0;
                turn += if k < 0.5 { -step(before, turn) * (0.5 - k) } else { step(turn, after) * (k - 0.5) };
            }
            return Some(((w[0].0 + (w[1].0 - w[0].0) * k, w[0].1 + (w[1].1 - w[0].1) * k), turn));
        }
        left -= l;
        end = (w[1], direction(w[0], w[1]));
    }
    Some(end)
}
