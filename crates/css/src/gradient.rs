//! Gradients (CSS Images 4 §3): their syntax, and the colours along their
//! line in any interpolation space.

use crate::cssom::{color, lp, num};
use crate::properties::position;
use crate::style::Extent;
use crate::tokenizer::Token;
use crate::values::{Color, Cursor as Cur, Lp};

/// A place along the line, in pixels and as a fraction of its length. Turns
/// count as the length of a conic gradient.
type At = (f32, f32);

#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    /// `None` is `currentcolor`.
    Color(Option<Color>, Option<At>),
    /// Where the colours on both sides are mixed equally.
    Hint(At),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    /// The angle runs clockwise from straight up. A corner is the signs of
    /// its direction.
    Linear { corner: Option<(f32, f32)>, angle: f32 },
    Radial { circle: bool, extent: Extent, center: (Lp, Lp) },
    Conic { from: f32, center: (Lp, Lp) },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    Srgb,
    SrgbLinear,
    DisplayP3,
    DisplayP3Linear,
    A98,
    ProPhoto,
    Rec2020,
    Lab,
    Oklab,
    XyzD50,
    XyzD65,
    Hsl,
    Hwb,
    Lch,
    Oklch,
}
const SPACES: [(&str, Space); 16] = [
    ("srgb", Space::Srgb),
    ("srgb-linear", Space::SrgbLinear),
    ("display-p3", Space::DisplayP3),
    ("display-p3-linear", Space::DisplayP3Linear),
    ("a98-rgb", Space::A98),
    ("prophoto-rgb", Space::ProPhoto),
    ("rec2020", Space::Rec2020),
    ("lab", Space::Lab),
    ("oklab", Space::Oklab),
    ("xyz-d65", Space::XyzD65),
    ("xyz", Space::XyzD65),
    ("xyz-d50", Space::XyzD50),
    ("hsl", Space::Hsl),
    ("hwb", Space::Hwb),
    ("lch", Space::Lch),
    ("oklch", Space::Oklch),
];

/// Which way round the hue goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hue {
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub line: Line,
    pub stops: Vec<Stop>,
    pub repeating: bool,
    pub space: Space,
    pub hue: Hue,
    /// Some colours use the newer syntaxes, which are mixed in Oklab unless
    /// something else is asked for.
    pub modern: bool,
}

fn is_modern(t: &[Token]) -> bool {
    let new = ["oklab", "oklch", "lab", "lch", "color", "color-mix", "color-layers", "alpha"];
    t.iter().any(|t| matches!(t, Token::Function(f) if new.iter().any(|n| f.eq_ignore_ascii_case(n))))
}

/// `in <space> [<hue> hue]`.
pub(crate) fn method(c: &mut Cur) -> Option<(Space, Hue)> {
    c.eat_ident("in").then_some(())?;
    let k = c.ident()?;
    let space = SPACES.iter().find(|s| s.0 == k)?.1;
    let mut hue = Hue::Shorter;
    if matches!(space, Space::Hsl | Space::Hwb | Space::Lch | Space::Oklch) {
        let set = c.attempt(|c| {
            let h = match c.ident()?.as_str() {
                "shorter" => Hue::Shorter,
                "longer" => Hue::Longer,
                "increasing" => Hue::Increasing,
                "decreasing" => Hue::Decreasing,
                _ => return None,
            };
            c.eat_ident("hue").then_some(h)
        });
        hue = set.unwrap_or(hue);
    }
    Some((space, hue))
}

/// Parses what is in the parentheses of a gradient, by the function's name.
pub fn parse(name: &str, c: &mut Cur) -> Option<Gradient> {
    let old = name.strip_prefix("-webkit-");
    let plain = old.unwrap_or(name);
    if plain == "gradient" {
        return ancient(c);
    }
    let repeating = plain.starts_with("repeating-");
    let modern = is_modern(c.t);
    let mut way = None;
    let found = c.i;
    let mut line = match plain.strip_prefix("repeating-").unwrap_or(plain) {
        "linear-gradient" => Line::Linear { corner: None, angle: 180.0 },
        "radial-gradient" => Line::Radial { circle: false, extent: Extent::default(), center: middle() },
        "conic-gradient" if old.is_none() => Line::Conic { from: 0.0, center: middle() },
        _ => return None,
    };
    // Without a comma after it, this is the first colour.
    let first_is_color = c.color().is_some();
    c.i = found;
    if !first_is_color {
        let mut ellipse = false;
        while !c.eat(&Token::Comma) {
            if c.done() {
                return None;
            }
            if way.is_none() {
                way = c.attempt(method);
                if way.is_some() {
                    continue;
                }
            }
            match &mut line {
                Line::Linear { corner, angle } => {
                    let to = c.eat_ident("to");
                    let bare = matches!(c.peek(), Some(Token::Number(n)) if *n != 0.0);
                    if let Some(a) = c.angle() {
                        if to || bare {
                            return None;
                        }
                        *angle = if old.is_some() { 90.0 - a } else { a };
                        continue;
                    }
                    let (mut x, mut y) = (0.0f32, 0.0f32);
                    let mut count = 0;
                    while let Some(k) = c.attempt(|c| c.ident().filter(|k| k != "in")) {
                        match k.as_str() {
                            "left" if x == 0.0 => x = -1.0,
                            "right" if x == 0.0 => x = 1.0,
                            "top" if y == 0.0 => y = -1.0,
                            "bottom" if y == 0.0 => y = 1.0,
                            _ => return None,
                        }
                        count += 1;
                    }
                    if count == 0 || to == old.is_some() {
                        return None;
                    }
                    if !to {
                        (x, y) = (-x, -y);
                    }
                    if x != 0.0 && y != 0.0 {
                        *corner = Some((x, y));
                    }
                    *angle = x.atan2(-y).to_degrees();
                }
                Line::Radial { circle, extent, center } => {
                    if c.eat_ident("circle") {
                        *circle = true;
                    } else if c.eat_ident("ellipse") {
                        ellipse = true;
                    } else if c.eat_ident("at") {
                        *center = position(c)?;
                    } else if let Some(p) = if old.is_some() { c.attempt(position) } else { None } {
                        // The prefixed form begins with the centre, and
                        // another argument may give the shape.
                        *center = p;
                        let size = c.attempt(|c| {
                            c.eat(&Token::Comma).then_some(())?;
                            let (x, y) = (c.lp()?, c.lp()?);
                            (c.peek() == Some(&Token::Comma)).then_some((x, y))
                        });
                        if let Some((x, y)) = size {
                            if x.resolve(1.0) < 0.0 || y.resolve(1.0) < 0.0 {
                                return None;
                            }
                            *extent = Extent::Size(x, y);
                            continue;
                        }
                        c.attempt(|c| {
                            c.eat(&Token::Comma).then_some(())?;
                            let word = c.peek().is_some_and(|t| ["circle", "ellipse"].iter().any(|w| t.is_ident(w)));
                            (word || extent_word(&mut c.clone()).is_some()).then_some(())
                        });
                        continue;
                    } else if let Some(x) = c.lp() {
                        *extent = match c.lp() {
                            Some(y) => Extent::Size(x, y),
                            None => {
                                *circle = true;
                                Extent::Size(x.clone(), x)
                            }
                        };
                    } else if let Some(e) = c.attempt(extent_word) {
                        *extent = e;
                    } else {
                        return None;
                    }
                    if ellipse && *circle || (*circle && matches!(extent, Extent::Size(x, y) if x != y)) {
                        return None;
                    }
                }
                Line::Conic { from, center } => {
                    if c.eat_ident("from") {
                        *from = c.angle()?;
                    } else if c.eat_ident("at") {
                        *center = position(c)?;
                    } else {
                        return None;
                    }
                }
            }
        }
    }
    let conic = matches!(line, Line::Conic { .. });
    let stops = stops(c, conic)?;
    let usual = if modern { Space::Oklab } else { Space::Srgb };
    let (space, hue) = way.unwrap_or((usual, Hue::Shorter));
    Some(Gradient { line, stops, repeating, space, hue, modern })
}

fn middle() -> (Lp, Lp) {
    (Lp::pct(0.5), Lp::pct(0.5))
}

fn extent_word(c: &mut Cur) -> Option<Extent> {
    Some(match c.ident()?.as_str() {
        "closest-side" | "contain" => Extent::ClosestSide,
        "closest-corner" => Extent::ClosestCorner,
        "farthest-side" => Extent::FarthestSide,
        "farthest-corner" | "cover" => Extent::FarthestCorner,
        _ => return None,
    })
}

fn stops(c: &mut Cur, conic: bool) -> Option<Vec<Stop>> {
    let place = |c: &mut Cur| -> Option<At> {
        if conic {
            if let Some(a) = c.angle() {
                // A negative zero says that it was an angle.
                return Some((-0.0, a / 360.0));
            }
            // Sums of angles and percentages.
            if matches!(c.peek(), Some(Token::Function(f)) if crate::math::is_math(f)) {
                let share = |t: &Token| match t {
                    Token::Dimension(..) => Cur::new(std::slice::from_ref(t), Default::default()).angle().map_or_else(|| t.clone(), |a| Token::Percentage(a / 3.6)),
                    t => t.clone(),
                };
                let from = c.rest();
                let whole = c.attempt(|c| {
                    c.enter()?;
                    let l: Vec<Token> = from[..from.len() - c.rest().len()].iter().map(share).collect();
                    match Cur::new(&l, Default::default()).lp()? {
                        Lp::Linear { px: 0.0, pct } => Some((0.0, pct)),
                        _ => None,
                    }
                });
                if whole.is_some() {
                    return whole;
                }
            }
        }
        // Lengths mean nothing here and make the whole gradient invalid.
        c.attempt(|c| match c.lp()? {
            Lp::Linear { px, .. } if conic && px != 0.0 => None,
            Lp::Linear { px, pct } => Some((px, pct)),
            l => Some((l.resolve(0.0), l.resolve(1.0) - l.resolve(0.0))),
        })
    };
    let mut out = Vec::new();
    let mut colors = 0;
    loop {
        // The position may come first.
        let first = place(c);
        match c.color() {
            Some(v) => {
                let first = first.or_else(|| place(c));
                out.push(Stop::Color(v, first));
                if let (Some(_), Some(second)) = (first, place(c)) {
                    out.push(Stop::Color(v, Some(second)));
                }
                colors += 1;
            }
            None => {
                // Hints stand between two colours.
                let between = matches!(out.last(), Some(Stop::Color(..))) && c.peek() == Some(&Token::Comma);
                out.push(Stop::Hint(first.filter(|_| between)?));
            }
        }
        if !c.eat(&Token::Comma) {
            break;
        }
    }
    let ends = matches!(out.last(), Some(Stop::Color(..)));
    (c.done() && ends && colors > 0).then_some(out)
}

/// `-webkit-gradient(linear, left top, left bottom, from(red), to(blue))`,
/// as far as the points are on the edges of the box.
fn ancient(c: &mut Cur) -> Option<Gradient> {
    let radial = match c.ident()?.as_str() {
        "linear" => false,
        "radial" => true,
        _ => return None,
    };
    c.eat(&Token::Comma).then_some(())?;
    let from = position(c)?;
    c.eat(&Token::Comma).then_some(())?;
    if radial {
        c.number()?;
        c.eat(&Token::Comma).then_some(())?;
    }
    let to = position(c)?;
    let mut radius = 0.0;
    if radial {
        c.eat(&Token::Comma).then_some(())?;
        radius = c.number()?;
    }
    let mut list = Vec::new();
    while c.eat(&Token::Comma) {
        let Some(Token::Function(f)) = c.peek() else { return None };
        let f = f.to_ascii_lowercase();
        let mut a = c.enter()?;
        let at = match f.as_str() {
            "from" => 0.0,
            "to" => 1.0,
            "color-stop" => {
                let v = a.number().or_else(|| a.lp().map(|l| l.resolve(1.0)))?;
                a.eat(&Token::Comma);
                v
            }
            _ => return None,
        };
        list.push((at, a.color()?));
    }
    list.sort_by(|a, b| a.0.total_cmp(&b.0));
    match list.len() {
        0 => return None,
        1 => list.push(list[0]),
        _ => {}
    }
    let side = |l: &Lp| l.resolve(1.0);
    let (dx, dy) = (side(&to.0) - side(&from.0), side(&to.1) - side(&from.1));
    let line = if radial {
        Line::Radial { circle: true, extent: Extent::Size(Lp::px(radius), Lp::px(radius)), center: to }
    } else {
        let corner = (dx != 0.0 && dy != 0.0).then(|| (dx.signum(), dy.signum()));
        Line::Linear { corner, angle: dx.atan2(-dy).to_degrees() }
    };
    let stops = list.into_iter().map(|(at, c)| Stop::Color(c, Some((0.0, if at == 0.0 { -0.0 } else { at })))).collect();
    Some(Gradient { line, stops, repeating: false, space: Space::Srgb, hue: Hue::Shorter, modern: false })
}

// ---- colours ----------------------------------------------------------

/// A colour on the way to being painted: red, green, blue and alpha from 0
/// to 1, premultiplied.
pub type Tint = [f32; 4];

impl Space {
    #[cfg(test)]
    pub(crate) const ALL: [Space; 15] = {
        let mut all = [Space::Srgb; 15];
        let mut i = 0;
        while i < 15 {
            all[i] = SPACES[i].1;
            i += 1;
        }
        all
    };
    pub(crate) fn by_name(name: &str) -> Option<Space> {
        SPACES.iter().find(|s| s.0.eq_ignore_ascii_case(name)).map(|s| s.1)
    }
    pub(crate) fn name(self) -> &'static str {
        SPACES.iter().find(|s| s.1 == self).map_or("srgb", |s| s.0)
    }
}

pub fn tint(c: Color) -> Tint {
    let [r, g, b, a] = [c.r, c.g, c.b, c.a].map(|v| v as f32 / 255.0);
    [r * a, g * a, b * a, a]
}

/// Mixes two colours in a space.
pub fn mix(space: Space, hue: Hue, a: Color, b: Color, t: f32) -> Tint {
    crate::color::tint(space, hue, a, b, t)
}

impl Gradient {
    /// The colours along the line with their places as fractions of its
    /// length, close enough together to be mixed plainly in between.
    pub fn ramp(&self, length: f32, current: Color) -> Vec<(f32, Tint)> {
        let along = |(px, pct): At| pct + if length > 0.0 { px / length } else { 0.0 };
        let n = self.stops.len();
        let mut at: Vec<Option<f32>> = self
            .stops
            .iter()
            .map(|s| match s {
                Stop::Color(_, p) => p.map(along),
                Stop::Hint(p) => Some(along(*p)),
            })
            .collect();
        at[0] = at[0].or(Some(0.0));
        at[n - 1] = at[n - 1].or(Some(1.0));
        let mut max = f32::NEG_INFINITY;
        for a in at.iter_mut().flatten() {
            max = max.max(*a);
            *a = max;
        }
        // Stops without a place are spread evenly.
        for i in 1..n {
            if at[i].is_none() {
                let end = (i..n).find(|&j| at[j].is_some()).unwrap_or(n - 1);
                let (a, b) = (at[i - 1].unwrap_or(0.0), at[end].unwrap_or(1.0));
                at[i] = Some(a + (b - a) / (end - i + 1) as f32);
            }
        }
        let mut out: Vec<(f32, Tint)> = Vec::new();
        let mut last: Option<(f32, Color)> = None;
        let mut hint = None;
        for (s, t) in self.stops.iter().zip(at) {
            let t = t.unwrap_or(0.0);
            let c = match s {
                Stop::Hint(_) => {
                    hint = Some(t);
                    continue;
                }
                Stop::Color(c, _) => c.unwrap_or(current),
            };
            if let Some((t0, c0)) = last {
                // Where the halfway point is between the two.
                let h = hint.take().filter(|_| t > t0).map(|h: f32| ((h - t0) / (t - t0)).clamp(0.0, 1.0));
                match h {
                    Some(h) if h <= 0.0 => out.push((t0, tint(c))),
                    Some(h) if h >= 1.0 => out.push((t, tint(c0))),
                    _ if t > t0 && (self.space != Space::Srgb || h.is_some_and(|h| h != 0.5)) => {
                        let power = h.map_or(1.0, |h| 0.5f32.ln() / h.ln());
                        const PARTS: i32 = 32;
                        for i in 1..PARTS {
                            let f = i as f32 / PARTS as f32;
                            out.push((t0 + (t - t0) * f, mix(self.space, self.hue, c0, c, f.powf(power))));
                        }
                    }
                    _ => {}
                }
            }
            out.push((t, tint(c)));
            last = Some((t, c));
        }
        // Repeating something without a length gives its last colour.
        if let (true, Some(&(b, c))) = (self.repeating && out[0].0 >= out[out.len() - 1].0, out.last()) {
            return vec![(b, c), (b, c)];
        }
        out
    }

    pub fn text(&self, current: Color) -> String {
        let mut head = Vec::new();
        let at = |c: &(Lp, Lp)| (*c != middle()).then(|| format!("at {} {}", lp(&c.0), lp(&c.1)));
        let name = match &self.line {
            Line::Linear { corner, angle } => {
                match corner {
                    Some((x, y)) => {
                        let (x, y) = (if *x < 0.0 { "left" } else { "right" }, if *y < 0.0 { "top" } else { "bottom" });
                        head.push(format!("to {x} {y}"));
                    }
                    None if (*angle - 180.0).abs() < 1e-3 => {}
                    None => head.push(num(*angle) + "deg"),
                }
                "linear"
            }
            Line::Radial { circle, extent, center } => {
                let size = |l: &Lp| match l {
                    Lp::Linear { px, pct } => lp(&Lp::Linear { px: if *pct == 0.0 { px.max(0.0) } else { *px }, pct: if *px == 0.0 { pct.max(0.0) } else { *pct } }),
                    l => lp(l),
                };
                if *circle && !matches!(extent, Extent::Size(..)) {
                    head.push("circle".into());
                }
                match extent {
                    Extent::ClosestSide => head.push("closest-side".into()),
                    Extent::ClosestCorner => head.push("closest-corner".into()),
                    Extent::FarthestSide => head.push("farthest-side".into()),
                    Extent::FarthestCorner => {}
                    Extent::Size(x, _) if *circle => head.push(size(x)),
                    Extent::Size(x, y) => head.push(format!("{} {}", size(x), size(y))),
                }
                head.extend(at(center));
                "radial"
            }
            Line::Conic { from, center } => {
                if *from != 0.0 {
                    head.push(format!("from {}deg", num(*from)));
                }
                head.extend(at(center));
                "conic"
            }
        };
        let usual = if self.modern { Space::Oklab } else { Space::Srgb };
        if self.space != usual {
            let hue = match self.hue {
                Hue::Shorter => "",
                Hue::Longer => " longer hue",
                Hue::Increasing => " increasing hue",
                Hue::Decreasing => " decreasing hue",
            };
            head.push(format!("in {}{hue}", self.space.name()));
        }
        let conic = matches!(self.line, Line::Conic { .. });
        let place = |&(px, pct): &At| match (px, pct) {
            (px, p) if conic && px.is_sign_negative() => num(p * 360.0) + "deg",
            (0.0, p) if conic => num(p * 100.0) + "%",
            (px, p) if p == 0.0 && (px != 0.0 || p.to_bits() == 0) => num(px) + "px",
            (0.0, p) => num(p * 100.0) + "%",
            (px, pct) => lp(&Lp::Linear { px, pct }),
        };
        let mut parts = if head.is_empty() { Vec::new() } else { vec![head.join(" ")] };
        parts.extend(self.stops.iter().map(|s| match s {
            Stop::Color(c, None) => color(c.unwrap_or(current)),
            Stop::Color(c, Some(p)) => format!("{} {}", color(c.unwrap_or(current)), place(p)),
            Stop::Hint(p) => place(p),
        }));
        format!("{}{name}-gradient({})", if self.repeating { "repeating-" } else { "" }, parts.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::tokenize;
    use crate::values::Units;

    fn gradient(s: &str) -> Option<Gradient> {
        let t = tokenize(s);
        let mut c = Cur::new(&t, Units::default());
        let Some(Token::Function(f)) = c.peek() else { return None };
        parse(f, &mut c.enter()?)
    }
    fn text(s: &str) -> String {
        gradient(s).map_or("invalid".into(), |g| g.text(Color::BLACK))
    }

    #[test]
    fn syntax() {
        assert_eq!(text("linear-gradient(red, 30%, blue)"), "linear-gradient(rgb(255, 0, 0), 30%, rgb(0, 0, 255))");
        assert_eq!(
            text("conic-gradient(from 45deg at 10px 20px in oklch longer hue, red 0deg 90deg, blue)"),
            "conic-gradient(from 45deg at 10px 20px in oklch longer hue, rgb(255, 0, 0) 0deg, rgb(255, 0, 0) 90deg, rgb(0, 0, 255))"
        );
        assert_eq!(text("-webkit-linear-gradient(left, red, blue)"), text("linear-gradient(90deg, red, blue)"));
        assert_eq!(text("-webkit-gradient(linear, 0 0, 0 100%, from(red), to(blue))"), "linear-gradient(rgb(255, 0, 0) 0%, rgb(0, 0, 255) 100%)");
        for bad in ["linear-gradient(red, 10%)", "linear-gradient(10%, red, blue)", "linear-gradient(left, red, blue)", "conic-gradient(red 5px, blue)"] {
            assert_eq!(text(bad), "invalid", "{bad}");
        }
    }

    #[test]
    fn colours_between() {
        for s in SPACES {
            let (a, b) = (Color::rgb(200, 30, 90), Color::rgb(20, 230, 120));
            for (t, want) in [(0.0, a), (1.0, b)] {
                let got = mix(s.1, Hue::Shorter, a, b, t);
                let want = tint(want);
                assert!(got.iter().zip(want).all(|(x, y)| (x - y).abs() < 0.004), "{} {got:?} {want:?}", s.0);
            }
        }
        // The hint is where both are mixed equally.
        let r = gradient("linear-gradient(black, 25%, white)").unwrap().ramp(100.0, Color::BLACK);
        let quarter = r.iter().find(|s| s.0 >= 0.25).unwrap();
        assert!((quarter.1[0] - 0.5).abs() < 0.01, "{quarter:?}");
        let r = gradient("linear-gradient(red, lime, blue 50px, red 20%, blue)").unwrap().ramp(100.0, Color::BLACK);
        assert_eq!(r.iter().map(|s| s.0).collect::<Vec<_>>(), [0.0, 0.25, 0.5, 0.5, 1.0]);
    }
}
