//! Value types and the token cursor used by property parsers
//! (CSS Values and Units Level 4, CSS Color Level 4).

use crate::media::Viewport;
use crate::parser::block_end;
use crate::style::TextStyle;
use crate::tokenizer::Token;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const BLACK: Color = Color::rgb(0, 0, 0);
    pub const WHITE: Color = Color::rgb(255, 255, 255);
    pub const TRANSPARENT: Color = Color { r: 0, g: 0, b: 0, a: 0 };

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
    fn from_f32(r: f32, g: f32, b: f32, a: f32) -> Self {
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self { r: c(r), g: c(g), b: c(b), a: c(a) }
    }
    pub fn with_alpha(self, f: f32) -> Self {
        Self { a: (self.a as f32 * f.clamp(0.0, 1.0)).round() as u8, ..self }
    }
    /// Interpolates with premultiplied alpha.
    pub fn mix(self, o: Color, t: f32) -> Color {
        let (a0, a1) = (self.a as f32 / 255.0 * (1.0 - t), o.a as f32 / 255.0 * t);
        let a = a0 + a1;
        if a <= 0.0 {
            return Color::TRANSPARENT;
        }
        let c = |x: u8, y: u8| (x as f32 * a0 + y as f32 * a1) / a / 255.0;
        Color::from_f32(c(self.r, o.r), c(self.g, o.g), c(self.b, o.b), a)
    }
}

/// A `<length-percentage>`: usually linear, or a tree when `min()`, `max()` or
/// `clamp()` involve percentages.
#[derive(Clone, Debug, PartialEq)]
pub enum Lp {
    Linear { px: f32, pct: f32 },
    Expr(Rc<LpExpr>),
}

#[derive(Debug, PartialEq)]
pub enum LpExpr {
    Min(Vec<Lp>),
    Max(Vec<Lp>),
    Add(Lp, Lp),
    Scale(Lp, f32),
}

impl Lp {
    pub const ZERO: Lp = Lp::Linear { px: 0.0, pct: 0.0 };

    /// What `normal` is as a gap; one that is given as zero is negative.
    pub fn is_normal_gap(&self) -> bool {
        matches!(self, Lp::Linear { px, pct } if *px == 0.0 && *pct == 0.0 && px.is_sign_positive())
    }

    pub fn px(px: f32) -> Lp {
        Lp::Linear { px, pct: 0.0 }
    }
    /// `pct` is a fraction: 1.0 is 100%.
    pub fn pct(pct: f32) -> Lp {
        Lp::Linear { px: 0.0, pct }
    }
    pub fn resolve(&self, basis: f32) -> f32 {
        match self {
            Lp::Linear { px, pct } => px + if *pct == 0.0 { 0.0 } else { pct * basis },
            Lp::Expr(e) => match &**e {
                LpExpr::Min(l) => l.iter().map(|x| x.resolve(basis)).fold(f32::INFINITY, f32::min),
                LpExpr::Max(l) => l.iter().map(|x| x.resolve(basis)).fold(f32::NEG_INFINITY, f32::max),
                LpExpr::Add(a, b) => a.resolve(basis) + b.resolve(basis),
                LpExpr::Scale(a, f) => a.resolve(basis) * f,
            },
        }
    }
    pub fn has_pct(&self) -> bool {
        match self {
            Lp::Linear { pct, .. } => *pct != 0.0,
            Lp::Expr(e) => match &**e {
                LpExpr::Min(l) | LpExpr::Max(l) => l.iter().any(Lp::has_pct),
                LpExpr::Add(a, b) => a.has_pct() || b.has_pct(),
                LpExpr::Scale(a, _) => a.has_pct(),
            },
        }
    }
    pub(crate) fn add(self, o: Lp) -> Lp {
        match (&self, &o) {
            (Lp::Linear { px: a, pct: b }, Lp::Linear { px: c, pct: d }) => Lp::Linear { px: a + c, pct: b + d },
            _ => Lp::Expr(Rc::new(LpExpr::Add(self, o))),
        }
    }
    pub(crate) fn scale(self, f: f32) -> Lp {
        match self {
            Lp::Linear { px, pct } => Lp::Linear { px: px * f, pct: pct * f },
            e => Lp::Expr(Rc::new(LpExpr::Scale(e, f))),
        }
    }
    fn extreme(l: Vec<Lp>, max: bool) -> Lp {
        if l.iter().any(Lp::has_pct) {
            return Lp::Expr(Rc::new(if max { LpExpr::Max(l) } else { LpExpr::Min(l) }));
        }
        let it = l.iter().map(|x| x.resolve(0.0));
        Lp::px(if max { it.fold(f32::NEG_INFINITY, f32::max) } else { it.fold(f32::INFINITY, f32::min) })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Size {
    /// `auto`, or `none` for `max-width` and `max-height`.
    Auto,
    Lp(Lp),
    MinContent,
    MaxContent,
    FitContent,
}

impl Size {
    /// Whether the size is one of the keywords that measure content.
    pub fn is_content(&self) -> bool {
        matches!(self, Size::MinContent | Size::MaxContent | Size::FitContent)
    }
}

/// Sizes taken from an element's primary font, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontSizes {
    /// Height of a lowercase x.
    pub ex: f32,
    /// Advance of the digit zero.
    pub ch: f32,
    /// Height of capital letters.
    pub cap: f32,
    /// Advance of the ideograph U+6C34.
    pub ic: f32,
    /// What `line-height: normal` comes to.
    pub line: f32,
}

impl FontSizes {
    /// What the specification prescribes when nothing is known about the font.
    pub fn fallback(em: f32) -> Self {
        FontSizes { ex: em * 0.5, ch: em * 0.5, cap: em, ic: em, line: em * 1.2 }
    }
}

/// Gives the cascade access to fonts, for units such as `ex` and `ch`.
pub trait FontUnits {
    fn sizes(&self, s: &TextStyle) -> FontSizes;
}

/// Stands in where no fonts are available.
pub struct NoFonts;

impl FontUnits for NoFonts {
    fn sizes(&self, s: &TextStyle) -> FontSizes {
        FontSizes::fallback(s.font_size)
    }
}

/// Whether a unit depends on more than the size of the font.
pub fn is_font_unit(unit: &str) -> bool {
    ["ex", "ch", "cap", "ic", "lh", "rex", "rch", "rcap", "ric", "rlh"].iter().any(|u| unit.eq_ignore_ascii_case(u))
}

/// Context for resolving relative units.
#[derive(Clone, Copy)]
pub struct Units {
    pub em: f32,
    pub font: FontSizes,
    pub rem: f32,
    pub line_height: f32,
    pub viewport: Viewport,
    /// What `currentcolor` is inside of colour functions.
    pub current: Color,
}

impl Default for Units {
    fn default() -> Self {
        Units { em: 16.0, font: FontSizes::fallback(16.0), rem: 16.0, line_height: 19.2, viewport: Viewport::default(), current: Color::BLACK }
    }
}

impl Units {
    pub(crate) fn to_px(self, v: f32, unit: &str) -> Option<f32> {
        let vp = self.viewport;
        if unit.starts_with("cq") {
            let (w, h) = (vp.container.0.unwrap_or(vp.width), vp.container.1.unwrap_or(vp.height));
            let part = match unit {
                "cqw" | "cqi" => w,
                "cqh" | "cqb" => h,
                "cqmin" => w.min(h),
                "cqmax" => w.max(h),
                _ => return None,
            };
            return Some(v * part / 100.0);
        }
        Some(match unit {
            "px" => v,
            "em" => v * self.em,
            "rem" => v * self.rem,
            "ex" => v * self.font.ex,
            "ch" => v * self.font.ch,
            "cap" => v * self.font.cap,
            "ic" => v * self.font.ic,
            "rex" | "rch" => v * self.rem * 0.5,
            "ric" | "rcap" => v * self.rem,
            "rlh" => v * self.rem * 1.2,
            "lh" => v * self.line_height,
            "vw" | "svw" | "lvw" | "dvw" | "vi" | "svi" | "lvi" | "dvi" => v * vp.width / 100.0,
            "vh" | "svh" | "lvh" | "dvh" | "vb" | "svb" | "lvb" | "dvb" => v * vp.height / 100.0,
            "vmin" | "svmin" | "lvmin" | "dvmin" => v * vp.width.min(vp.height) / 100.0,
            "vmax" | "svmax" | "lvmax" | "dvmax" => v * vp.width.max(vp.height) / 100.0,
            "pt" => v * 4.0 / 3.0,
            "pc" => v * 16.0,
            "in" => v * 96.0,
            "cm" => v * 96.0 / 2.54,
            "mm" => v * 96.0 / 25.4,
            "q" => v * 96.0 / 101.6,
            _ => return None,
        })
    }
}

/// Result of a math function: a plain number (angles and times are normalised
/// to degrees and seconds) or a length-percentage.
#[derive(Clone, Debug, PartialEq)]
pub enum Calc {
    Num(f32),
    Len(Lp),
}

impl Calc {
    fn add(self, o: Calc, sign: f32) -> Option<Calc> {
        Some(match (self, o) {
            (Calc::Num(a), Calc::Num(b)) => Calc::Num(a + b * sign),
            (Calc::Len(a), Calc::Len(b)) => Calc::Len(a.add(b.scale(sign))),
            _ => return None,
        })
    }
    fn mul(self, o: Calc) -> Option<Calc> {
        Some(match (self, o) {
            (Calc::Num(a), Calc::Num(b)) => Calc::Num(a * b),
            (Calc::Len(l), Calc::Num(n)) | (Calc::Num(n), Calc::Len(l)) => Calc::Len(l.scale(n)),
            _ => return None,
        })
    }
}

fn angle_or_time(v: f32, unit: &str) -> Option<f32> {
    Some(match unit {
        "deg" | "s" => v,
        "grad" => v * 0.9,
        "rad" => v.to_degrees(),
        "turn" => v * 360.0,
        "ms" => v / 1000.0,
        _ => return None,
    })
}

/// A cursor over the tokens of one property value. Whitespace is skipped.
#[derive(Clone)]
pub struct Cursor<'a> {
    pub t: &'a [Token],
    pub i: usize,
    pub units: Units,
}

impl<'a> Cursor<'a> {
    pub fn new(t: &'a [Token], units: Units) -> Self {
        let mut c = Cursor { t, i: 0, units };
        c.ws();
        c
    }
    fn ws(&mut self) {
        while self.t.get(self.i) == Some(&Token::Whitespace) {
            self.i += 1;
        }
    }
    pub fn peek(&self) -> Option<&'a Token> {
        self.t.get(self.i)
    }
    pub fn bump(&mut self) -> Option<&'a Token> {
        let t = self.t.get(self.i)?;
        self.i += 1;
        self.ws();
        Some(t)
    }
    /// What has not been read yet.
    pub fn rest(&self) -> &'a [Token] {
        &self.t[self.i.min(self.t.len())..]
    }
    pub fn done(&self) -> bool {
        self.i >= self.t.len()
    }
    pub fn eat(&mut self, t: &Token) -> bool {
        let hit = self.peek() == Some(t);
        if hit {
            self.bump();
        }
        hit
    }
    pub fn eat_ident(&mut self, name: &str) -> bool {
        let hit = self.peek().is_some_and(|t| t.is_ident(name));
        if hit {
            self.bump();
        }
        hit
    }
    pub fn ident(&mut self) -> Option<String> {
        match self.peek() {
            Some(Token::Ident(i)) => {
                self.bump();
                Some(i.to_ascii_lowercase())
            }
            _ => None,
        }
    }
    /// Runs `f`, restoring the position if it fails.
    pub fn attempt<T>(&mut self, f: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let start = self.i;
        let r = f(self);
        if r.is_none() {
            self.i = start;
        }
        r
    }
    /// Enters the function or block at the cursor, returning its contents.
    pub fn enter(&mut self) -> Option<Cursor<'a>> {
        self.peek()?.closer()?;
        let end = block_end(self.t, self.i);
        let inner = Cursor::new(&self.t[self.i + 1..end], self.units);
        self.i = (end + 1).min(self.t.len());
        self.ws();
        Some(inner)
    }
    pub fn function(&mut self, name: &str) -> Option<Cursor<'a>> {
        matches!(self.peek(), Some(Token::Function(f)) if &**f == name).then(|| self.enter())?
    }

    // ---- numbers and lengths ------------------------------------------

    pub fn calc_value(&mut self) -> Option<Calc> {
        match self.peek()? {
            Token::Number(n) => {
                self.bump();
                Some(Calc::Num(*n))
            }
            Token::Percentage(p) => {
                self.bump();
                Some(Calc::Len(Lp::pct(p / 100.0)))
            }
            Token::Dimension(v, u) => {
                let r = match self.units.to_px(*v, u) {
                    Some(px) => Calc::Len(Lp::px(px)),
                    None => Calc::Num(angle_or_time(*v, u)?),
                };
                self.bump();
                Some(r)
            }
            Token::OpenParen => {
                let mut c = self.enter()?;
                c.full_sum()
            }
            Token::Ident(i) => {
                let v = match &*i.to_ascii_lowercase() {
                    "pi" => std::f32::consts::PI,
                    "e" => std::f32::consts::E,
                    "infinity" => 1e9,
                    _ => return None,
                };
                self.bump();
                Some(Calc::Num(v))
            }
            Token::Function(f) => {
                let f = f.clone();
                let mut c = self.enter()?;
                match &*f {
                    "calc" | "-webkit-calc" => c.full_sum(),
                    "min" | "max" => c.extreme(&*f == "max"),
                    "clamp" => {
                        let mut args = c.sum_list()?;
                        let (hi, mid, lo) = (args.pop()?, args.pop()?, args.pop()?);
                        let inner = fold_extreme(vec![mid, hi], false)?;
                        fold_extreme(vec![lo, inner], true)
                    }
                    "abs" => match c.full_sum()? {
                        Calc::Num(n) => Some(Calc::Num(n.abs())),
                        Calc::Len(l) => Some(Calc::Len(Lp::extreme(vec![l.clone(), l.scale(-1.0)], true))),
                    },
                    "sign" => match c.full_sum()? {
                        Calc::Num(n) => Some(Calc::Num(if n == 0.0 { 0.0 } else { n.signum() })),
                        _ => None,
                    },
                    "env" => {
                        // Safe-area insets are all zero in a desktop window.
                        c.ident()?;
                        if c.eat(&Token::Comma) {
                            c.full_sum()
                        } else {
                            Some(Calc::Len(Lp::ZERO))
                        }
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn full_sum(&mut self) -> Option<Calc> {
        let v = self.sum()?;
        self.done().then_some(v)
    }

    fn sum(&mut self) -> Option<Calc> {
        let mut acc = self.product()?;
        loop {
            match self.peek() {
                Some(Token::Delim(c @ ('+' | '-'))) => {
                    let sign = if *c == '+' { 1.0 } else { -1.0 };
                    self.bump();
                    acc = acc.add(self.product()?, sign)?;
                }
                _ => return Some(acc),
            }
        }
    }

    fn product(&mut self) -> Option<Calc> {
        let mut acc = self.calc_value()?;
        loop {
            match self.peek() {
                Some(Token::Delim('*')) => {
                    self.bump();
                    acc = acc.mul(self.calc_value()?)?;
                }
                Some(Token::Delim('/')) => {
                    self.bump();
                    let Calc::Num(d) = self.calc_value()? else { return None };
                    acc = acc.mul(Calc::Num(if d == 0.0 { 0.0 } else { 1.0 / d }))?;
                }
                _ => return Some(acc),
            }
        }
    }

    fn sum_list(&mut self) -> Option<Vec<Calc>> {
        let mut out = vec![self.sum()?];
        while self.eat(&Token::Comma) {
            out.push(self.sum()?);
        }
        self.done().then_some(out)
    }

    fn extreme(&mut self, max: bool) -> Option<Calc> {
        fold_extreme(self.sum_list()?, max)
    }

    pub fn number(&mut self) -> Option<f32> {
        self.attempt(|c| match c.calc_value()? {
            Calc::Num(n) => Some(n),
            _ => None,
        })
    }

    /// A `<length-percentage>`. Unitless zero is accepted.
    pub fn lp(&mut self) -> Option<Lp> {
        self.attempt(|c| match c.calc_value()? {
            Calc::Len(l) => Some(l),
            Calc::Num(0.0) => Some(Lp::ZERO),
            _ => None,
        })
    }

    pub fn length(&mut self) -> Option<f32> {
        self.attempt(|c| c.lp().filter(|l| !l.has_pct()).map(|l| l.resolve(0.0)))
    }

    pub fn size(&mut self) -> Option<Size> {
        if let Some(l) = self.lp() {
            return Some(Size::Lp(l));
        }
        self.attempt(|c| match c.peek()? {
            Token::Function(f) if &**f == "fit-content" => {
                c.enter();
                Some(Size::FitContent)
            }
            _ => Some(match c.ident()?.as_str() {
                "auto" | "none" => Size::Auto,
                "min-content" => Size::MinContent,
                "max-content" => Size::MaxContent,
                "fit-content" | "-moz-fit-content" | "-webkit-fit-content" => Size::FitContent,
                "stretch" | "-webkit-fill-available" | "-moz-available" => Size::Lp(Lp::pct(1.0)),
                _ => return None,
            }),
        })
    }

    // ---- colours ------------------------------------------------------

    /// Parses a colour; `None` inside the result means `currentcolor`.
    pub fn color(&mut self) -> Option<Option<Color>> {
        self.attempt(|c| match c.bump()? {
            Token::Hash(h, _) => hex_color(h).map(Some),
            Token::Ident(i) => {
                let i = i.to_ascii_lowercase();
                match i.as_str() {
                    "currentcolor" => Some(None),
                    "transparent" => Some(Some(Color::TRANSPARENT)),
                    _ => named_color(&i).or_else(|| system_color(&i, c.units.viewport.dark)).map(Some),
                }
            }
            Token::Function(f) => {
                c.i -= 1;
                while c.t.get(c.i) == Some(&Token::Whitespace) {
                    c.i -= 1;
                }
                let mut inner = c.enter()?;
                color_function(f, &mut inner).map(Some)
            }
            _ => None,
        })
    }
}

fn fold_extreme(l: Vec<Calc>, max: bool) -> Option<Calc> {
    if l.iter().all(|c| matches!(c, Calc::Num(_))) {
        let it = l.iter().map(|c| if let Calc::Num(n) = c { *n } else { 0.0 });
        return Some(Calc::Num(if max { it.fold(f32::MIN, f32::max) } else { it.fold(f32::MAX, f32::min) }));
    }
    let l = l
        .into_iter()
        .map(|c| match c {
            Calc::Len(l) => Some(l),
            Calc::Num(0.0) => Some(Lp::ZERO),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Calc::Len(Lp::extreme(l, max)))
}

/// What a colour field makes of a text (HTML Standard §4.10.5.1.13).
pub fn input_color(s: &str, wide: bool, alpha: bool) -> String {
    let tokens = crate::tokenizer::tokenize(s);
    let units = Units::default();
    let mut c = Cursor::new(&tokens, units);
    let found = c.color().flatten().filter(|_| {
        c.ws();
        c.peek().is_none()
    });
    let c = found.unwrap_or(Color::BLACK);
    if !wide && !alpha {
        return format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
    }
    let mut v = [c.r, c.g, c.b].map(|v| v as f32 / 255.0);
    if wide {
        v = crate::gradient::Space::DisplayP3.from_srgb(v);
    }
    let round = |v: f32| (v as f64 * 1e6).round() / 1e6 + 0.0;
    let v = v.map(|v| round(v).to_string());
    let a = if alpha && c.a != 255 { format!(" / {}", round(c.a as f32 / 255.0)) } else { String::new() };
    format!("color({} {} {} {}{a})", if wide { "display-p3" } else { "srgb" }, v[0], v[1], v[2])
}

pub fn hex_color(h: &str) -> Option<Color> {
    let d: Vec<u8> = h.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
    let two = |i: usize| d[i] * 16 + d[i + 1];
    Some(match d.len() {
        3 => Color::rgb(d[0] * 17, d[1] * 17, d[2] * 17),
        4 => Color { r: d[0] * 17, g: d[1] * 17, b: d[2] * 17, a: d[3] * 17 },
        6 => Color::rgb(two(0), two(2), two(4)),
        8 => Color { r: two(0), g: two(2), b: two(4), a: two(6) },
        _ => return None,
    })
}

/// One colour channel; the flag marks a percentage.
fn channel(c: &mut Cursor) -> Option<(f32, bool)> {
    if c.eat_ident("none") {
        return Some((0.0, false));
    }
    if let Some(Token::Percentage(p)) = c.peek() {
        c.bump();
        return Some((p / 100.0, true));
    }
    match c.calc_value()? {
        Calc::Num(n) => Some((n, false)),
        Calc::Len(l) => Some((l.resolve(1.0), true)),
    }
}

/// A colour made from another one: its channels become numbers, and what is
/// left is read as usual (CSS Color 5 §4).
fn relative_color(name: &str, c: &mut Cursor) -> Option<Color> {
    use crate::gradient::Space;
    let origin = c.color()?.unwrap_or(c.units.current);
    let v = [origin.r, origin.g, origin.b].map(|v| v as f32 / 255.0);
    let mut out = Vec::new();
    let (names, channels) = match name {
        "rgb" | "rgba" => (["r", "g", "b"], v.map(|v| v * 255.0)),
        "hsl" | "hsla" => (["h", "s", "l"], Space::Hsl.encode(v)),
        "hwb" => (["h", "w", "b"], Space::Hwb.encode(v)),
        "lab" => (["l", "a", "b"], Space::Lab.encode(v)),
        "oklab" => (["l", "a", "b"], Space::Oklab.encode(v)),
        "lch" => (["l", "c", "h"], Space::Lch.encode(v)),
        "oklch" => (["l", "c", "h"], Space::Oklch.encode(v)),
        "color" => {
            let given = c.ident()?;
            let space = Space::named(&given)?;
            out.extend([Token::Ident(given.as_str().into()), Token::Whitespace]);
            let xyz = given.to_ascii_lowercase().starts_with("xyz");
            (if xyz { ["x", "y", "z"] } else { ["r", "g", "b"] }, space.from_srgb(v))
        }
        _ => return None,
    };
    let scale = |i: usize| if i > 0 && matches!(name, "hsl" | "hsla" | "hwb") { 100.0 } else { 1.0 };
    let alpha = origin.a as f32 / 255.0;
    let mut slash = false;
    for t in &c.t[c.i..] {
        slash |= *t == Token::Delim('/') && out.iter().filter(|t| matches!(t, Token::Function(_) | Token::OpenParen)).count()
            == out.iter().filter(|t| matches!(t, Token::CloseParen)).count();
        out.push(match t {
            Token::Ident(w) => match names.iter().position(|n| w.eq_ignore_ascii_case(n)) {
                Some(i) => Token::Number(channels[i] * scale(i)),
                None if w.eq_ignore_ascii_case("alpha") => Token::Number(alpha),
                None => t.clone(),
            },
            _ => t.clone(),
        });
    }
    if !slash {
        out.extend([Token::Whitespace, Token::Delim('/'), Token::Whitespace, Token::Number(alpha)]);
    }
    color_function(name, &mut Cursor::new(&out, c.units))
}

fn color_function(name: &str, c: &mut Cursor) -> Option<Color> {
    if c.eat_ident("from") {
        return relative_color(name, c);
    }
    let mut space = crate::gradient::Space::Srgb;
    match name {
        "light-dark" => {
            let light = c.color()?.unwrap_or(c.units.current);
            c.eat(&Token::Comma);
            let dark = c.color()?.unwrap_or(c.units.current);
            return Some(if c.units.viewport.dark { dark } else { light });
        }
        "color-mix" => {
            let method = crate::gradient::method(c);
            if method.is_some() && !c.eat(&Token::Comma) {
                return None;
            }
            let (space, hue) = method.unwrap_or((crate::gradient::Space::Oklab, crate::gradient::Hue::Shorter));
            let side = |c: &mut Cursor| {
                let pct = |c: &mut Cursor| match c.peek() {
                    Some(Token::Percentage(p)) => {
                        c.bump();
                        Some(p / 100.0)
                    }
                    _ => None,
                };
                let before = pct(c);
                let col = c.color()?.unwrap_or(c.units.current);
                Some((col, before.or_else(|| pct(c))))
            };
            let (a, pa) = side(c)?;
            c.eat(&Token::Comma);
            let (b, pb) = side(c)?;
            let t = match (pa, pb) {
                (Some(a), Some(b)) if a + b > 0.0 => b / (a + b),
                (Some(a), _) => 1.0 - a,
                (None, Some(b)) => b,
                _ => 0.5,
            };
            // Less than everything leaves the rest transparent.
            let part = match (pa, pb) {
                (Some(a), Some(b)) => (a + b).min(1.0),
                _ => 1.0,
            };
            let m = crate::gradient::mix(space, hue, a, b, t);
            let [r, g, b] = [m[0], m[1], m[2]].map(|v| if m[3] > 0.0 { (v / m[3] * 255.0).round() as u8 } else { 0 });
            return Some(Color { r, g, b, a: (m[3] * part * 255.0).round() as u8 });
        }
        "color" => {
            let name = c.ident()?;
            space = crate::gradient::Space::named(&name)?;
        }
        _ => {}
    }
    let mut ch = [(0.0, false); 3];
    let mut comma = false;
    for (i, slot) in ch.iter_mut().enumerate() {
        if i > 0 {
            comma |= c.eat(&Token::Comma);
        }
        *slot = channel(c)?;
    }
    let alpha = if c.eat(&Token::Delim('/')) || (comma && c.eat(&Token::Comma)) { channel(c)?.0 } else { 1.0 };
    if !c.done() {
        return None;
    }
    let [(x, xp), (y, yp), (z, zp)] = ch;
    let unit = |v: f32, pct: bool| if pct { v } else { v / 100.0 };
    let (r, g, b) = match name {
        "rgb" | "rgba" => {
            let f = |v: f32, p: bool| if p { v } else { v / 255.0 };
            (f(x, xp), f(y, yp), f(z, zp))
        }
        "color" => space.to_srgb([x, y, z]).into(),
        "hsl" | "hsla" => hsl(x, unit(y, yp), unit(z, zp)),
        "hwb" => {
            let (w, bl) = (unit(y, yp), unit(z, zp));
            if w + bl >= 1.0 {
                let g = w / (w + bl);
                (g, g, g)
            } else {
                let (r, g, b) = hsl(x, 1.0, 0.5);
                let f = |v: f32| v * (1.0 - w - bl) + w;
                (f(r), f(g), f(b))
            }
        }
        "oklab" => oklab(x, if yp { y * 0.4 } else { y }, if zp { z * 0.4 } else { z }),
        "oklch" => {
            let chroma = if yp { y * 0.4 } else { y };
            oklab(x, chroma * z.to_radians().cos(), chroma * z.to_radians().sin())
        }
        "lab" => lab(if xp { x * 100.0 } else { x }, if yp { y * 125.0 } else { y }, if zp { z * 125.0 } else { z }),
        "lch" => {
            let chroma = if yp { y * 150.0 } else { y };
            let h = z.to_radians();
            lab(if xp { x * 100.0 } else { x }, chroma * h.cos(), chroma * h.sin())
        }
        _ => return None,
    };
    Some(Color::from_f32(r, g, b, alpha))
}

fn hsl(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let (s, l) = (s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    let f = |n: f32| {
        let k = (n + h.rem_euclid(360.0) / 30.0) % 12.0;
        l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    (f(0.0), f(8.0), f(4.0))
}

fn srgb_gamma(v: f32) -> f32 {
    if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

fn oklab(l: f32, a: f32, b: f32) -> (f32, f32, f32) {
    let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    (
        srgb_gamma(4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_),
        srgb_gamma(-1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_4 * s_),
        srgb_gamma(-0.0041960863 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_),
    )
}

fn lab(l: f32, a: f32, b: f32) -> (f32, f32, f32) {
    let fy = (l + 16.0) / 116.0;
    let (fx, fz) = (fy + a / 500.0, fy - b / 200.0);
    let f = |t: f32| if t > 6.0 / 29.0 { t.powi(3) } else { (116.0 * t - 16.0) / 903.2963 };
    // D50 white, converted with the Bradford-adapted D50 → sRGB matrix.
    let (x, y, z) = (0.96422 * f(fx), f(fy), 0.82521 * f(fz));
    (
        srgb_gamma(3.1338561 * x - 1.6168667 * y - 0.4906146 * z),
        srgb_gamma(-0.9787684 * x + 1.9161415 * y + 0.033454 * z),
        srgb_gamma(0.0719453 * x - 0.2289914 * y + 1.4052427 * z),
    )
}

pub fn named_color(name: &str) -> Option<Color> {
    let i = NAMED.binary_search_by_key(&name, |(n, _)| n).ok()?;
    let v = NAMED[i].1;
    Some(Color::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

/// The colours of the system, in light and dark (CSS Color 4 §6.2 and
/// appendix A).
fn system_color(name: &str, dark: bool) -> Option<Color> {
    let v = match name {
        "canvas" | "activecaption" | "appworkspace" | "background" | "inactivecaption" | "infobackground" | "menu" | "scrollbar" | "window" => (0xffffff, 0x121212),
        "canvastext" | "captiontext" | "infotext" | "menutext" | "windowtext" => (0x000000, 0xffffff),
        "linktext" => (0x0000ee, 0x9e9eff),
        "visitedtext" => (0x551a8b, 0xd0adf0),
        "activetext" => (0xff0000, 0xff9e9e),
        "buttonface" | "buttonhighlight" | "buttonshadow" | "threedface" => (0xefefef, 0x6b6b6b),
        "buttontext" => (0x000000, 0xffffff),
        "buttonborder" | "activeborder" | "inactiveborder" | "threeddarkshadow" | "threedhighlight" | "threedlightshadow" | "threedshadow" | "windowframe" => (0x000000, 0xffffff),
        "field" => (0xffffff, 0x3b3b3b),
        "fieldtext" => (0x000000, 0xffffff),
        "highlight" => (0x0078d7, 0x0078d7),
        "highlighttext" => (0xffffff, 0xffffff),
        "selecteditem" => (0x0078d7, 0x0078d7),
        "selecteditemtext" => (0xffffff, 0xffffff),
        "mark" => (0xffff00, 0xffff00),
        "marktext" => (0x000000, 0x000000),
        "graytext" | "inactivecaptiontext" => (0x808080, 0x808080),
        "-webkit-focus-ring-color" => (0x101010, 0xffffff),
        "accentcolor" => (0x0075ff, 0x0075ff),
        "accentcolortext" => (0xffffff, 0xffffff),
        _ => return None,
    };
    let v = if dark { v.1 } else { v.0 };
    Some(Color::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

#[rustfmt::skip]
static NAMED: &[(&str, u32)] = &[
    ("aliceblue", 0xf0f8ff), ("antiquewhite", 0xfaebd7), ("aqua", 0x00ffff), ("aquamarine", 0x7fffd4),
    ("azure", 0xf0ffff), ("beige", 0xf5f5dc), ("bisque", 0xffe4c4), ("black", 0x000000),
    ("blanchedalmond", 0xffebcd), ("blue", 0x0000ff), ("blueviolet", 0x8a2be2), ("brown", 0xa52a2a),
    ("burlywood", 0xdeb887), ("cadetblue", 0x5f9ea0), ("chartreuse", 0x7fff00), ("chocolate", 0xd2691e),
    ("coral", 0xff7f50), ("cornflowerblue", 0x6495ed), ("cornsilk", 0xfff8dc), ("crimson", 0xdc143c),
    ("cyan", 0x00ffff), ("darkblue", 0x00008b), ("darkcyan", 0x008b8b), ("darkgoldenrod", 0xb8860b),
    ("darkgray", 0xa9a9a9), ("darkgreen", 0x006400), ("darkgrey", 0xa9a9a9), ("darkkhaki", 0xbdb76b),
    ("darkmagenta", 0x8b008b), ("darkolivegreen", 0x556b2f), ("darkorange", 0xff8c00), ("darkorchid", 0x9932cc),
    ("darkred", 0x8b0000), ("darksalmon", 0xe9967a), ("darkseagreen", 0x8fbc8f), ("darkslateblue", 0x483d8b),
    ("darkslategray", 0x2f4f4f), ("darkslategrey", 0x2f4f4f), ("darkturquoise", 0x00ced1), ("darkviolet", 0x9400d3),
    ("deeppink", 0xff1493), ("deepskyblue", 0x00bfff), ("dimgray", 0x696969), ("dimgrey", 0x696969),
    ("dodgerblue", 0x1e90ff), ("firebrick", 0xb22222), ("floralwhite", 0xfffaf0), ("forestgreen", 0x228b22),
    ("fuchsia", 0xff00ff), ("gainsboro", 0xdcdcdc), ("ghostwhite", 0xf8f8ff), ("gold", 0xffd700),
    ("goldenrod", 0xdaa520), ("gray", 0x808080), ("green", 0x008000), ("greenyellow", 0xadff2f),
    ("grey", 0x808080), ("honeydew", 0xf0fff0), ("hotpink", 0xff69b4), ("indianred", 0xcd5c5c),
    ("indigo", 0x4b0082), ("ivory", 0xfffff0), ("khaki", 0xf0e68c), ("lavender", 0xe6e6fa),
    ("lavenderblush", 0xfff0f5), ("lawngreen", 0x7cfc00), ("lemonchiffon", 0xfffacd), ("lightblue", 0xadd8e6),
    ("lightcoral", 0xf08080), ("lightcyan", 0xe0ffff), ("lightgoldenrodyellow", 0xfafad2), ("lightgray", 0xd3d3d3),
    ("lightgreen", 0x90ee90), ("lightgrey", 0xd3d3d3), ("lightpink", 0xffb6c1), ("lightsalmon", 0xffa07a),
    ("lightseagreen", 0x20b2aa), ("lightskyblue", 0x87cefa), ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899), ("lightsteelblue", 0xb0c4de), ("lightyellow", 0xffffe0), ("lime", 0x00ff00),
    ("limegreen", 0x32cd32), ("linen", 0xfaf0e6), ("magenta", 0xff00ff), ("maroon", 0x800000),
    ("mediumaquamarine", 0x66cdaa), ("mediumblue", 0x0000cd), ("mediumorchid", 0xba55d3), ("mediumpurple", 0x9370db),
    ("mediumseagreen", 0x3cb371), ("mediumslateblue", 0x7b68ee), ("mediumspringgreen", 0x00fa9a),
    ("mediumturquoise", 0x48d1cc), ("mediumvioletred", 0xc71585), ("midnightblue", 0x191970), ("mintcream", 0xf5fffa),
    ("mistyrose", 0xffe4e1), ("moccasin", 0xffe4b5), ("navajowhite", 0xffdead), ("navy", 0x000080),
    ("oldlace", 0xfdf5e6), ("olive", 0x808000), ("olivedrab", 0x6b8e23), ("orange", 0xffa500),
    ("orangered", 0xff4500), ("orchid", 0xda70d6), ("palegoldenrod", 0xeee8aa), ("palegreen", 0x98fb98),
    ("paleturquoise", 0xafeeee), ("palevioletred", 0xdb7093), ("papayawhip", 0xffefd5), ("peachpuff", 0xffdab9),
    ("peru", 0xcd853f), ("pink", 0xffc0cb), ("plum", 0xdda0dd), ("powderblue", 0xb0e0e6),
    ("purple", 0x800080), ("rebeccapurple", 0x663399), ("red", 0xff0000), ("rosybrown", 0xbc8f8f),
    ("royalblue", 0x4169e1), ("saddlebrown", 0x8b4513), ("salmon", 0xfa8072), ("sandybrown", 0xf4a460),
    ("seagreen", 0x2e8b57), ("seashell", 0xfff5ee), ("sienna", 0xa0522d), ("silver", 0xc0c0c0),
    ("skyblue", 0x87ceeb), ("slateblue", 0x6a5acd), ("slategray", 0x708090), ("slategrey", 0x708090),
    ("snow", 0xfffafa), ("springgreen", 0x00ff7f), ("steelblue", 0x4682b4), ("tan", 0xd2b48c),
    ("teal", 0x008080), ("thistle", 0xd8bfd8), ("tomato", 0xff6347), ("turquoise", 0x40e0d0),
    ("violet", 0xee82ee), ("wheat", 0xf5deb3), ("white", 0xffffff), ("whitesmoke", 0xf5f5f5),
    ("yellow", 0xffff00), ("yellowgreen", 0x9acd32),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::tokenize;

    fn units() -> Units {
        Units {
            em: 10.0,
            font: FontSizes::fallback(10.0),
            rem: 16.0,
            line_height: 20.0,
            current: Color::BLACK,
            viewport: Viewport { width: 1000.0, height: 500.0, ..Default::default() },
        }
    }
    fn color(s: &str) -> Option<Color> {
        let t = tokenize(s);
        let mut c = Cursor::new(&t, units());
        c.color().flatten().filter(|_| c.done())
    }
    fn lp(s: &str, basis: f32) -> Option<f32> {
        let t = tokenize(s);
        let mut c = Cursor::new(&t, units());
        c.lp().filter(|_| c.done()).map(|l| l.resolve(basis))
    }

    #[test]
    fn colors() {
        assert!(NAMED.windows(2).all(|w| w[0].0 < w[1].0));
        assert_eq!(color("#F00"), Some(Color::rgb(255, 0, 0)));
        assert_eq!(color("#11223344"), Some(Color { r: 17, g: 34, b: 51, a: 68 }));
        assert_eq!(color("RebeccaPurple"), Some(Color::rgb(0x66, 0x33, 0x99)));
        assert_eq!(color("rgba(1, 2, 3, .5)"), Some(Color { r: 1, g: 2, b: 3, a: 128 }));
        assert_eq!(color("rgb(100% 0% 0% / 50%)"), Some(Color { r: 255, g: 0, b: 0, a: 128 }));
        assert_eq!(color("hsl(120deg 100% 25%)"), Some(Color::rgb(0, 128, 0)));
        assert_eq!(color("hwb(0 100% 0%)"), Some(Color::WHITE));
        assert_eq!(color("oklch(1 0 0)"), Some(Color::WHITE));
        assert_eq!(color("oklch(62.796% 0.25768 29.234)"), Some(Color::rgb(255, 0, 0)));
        assert_eq!(color("color-mix(in srgb, white 25%, black)"), Some(Color::rgb(64, 64, 64)));
        assert_eq!(color("color(srgb-linear 0 0.2159 1)"), Some(Color::rgb(0, 128, 255)));
        assert_eq!(color("color(xyz 0.1515153 0.2298175 0.2108785)"), Some(Color::rgb(0x33, 0x93, 0x77)));
        assert_eq!(color("color(display-p3 1 1 1)"), Some(Color::WHITE));
        assert_eq!(color("color(hsl 1 1 1)"), None);
        assert_eq!(color("rgb(from red r g 128)"), Some(Color::rgb(255, 0, 128)));
        assert_eq!(color("rgb(from #11223344 b calc(g * 2) r)"), Some(Color { r: 51, g: 68, b: 17, a: 68 }));
        assert_eq!(color("hsl(from red calc(h + 120) s l / 50%)"), Some(Color { r: 0, g: 255, b: 0, a: 128 }));
        assert_eq!(color("oklch(from white l c h / alpha)"), Some(Color::WHITE));
        assert_eq!(color("color(from red srgb g r b)"), Some(Color::rgb(0, 255, 0)));
        assert_eq!(color("color-mix(in srgb, currentcolor 50%, transparent)"), Some(Color { r: 0, g: 0, b: 0, a: 128 }));
        assert_eq!(color("#12"), None);
        assert_eq!(color("notacolor"), None);
    }

    #[test]
    fn lengths_and_math() {
        assert_eq!(lp("2em", 0.0), Some(20.0));
        assert_eq!(lp("10vh", 0.0), Some(50.0));
        assert_eq!(lp("calc(100% - 2 * (10px + 1rem))", 200.0), Some(148.0));
        assert_eq!(lp("min(100%, 300px)", 200.0), Some(200.0));
        assert_eq!(lp("calc(1px + max(50%, 30px) / 2)", 100.0), Some(26.0));
        assert_eq!(lp("clamp(1rem, 50%, 3rem)", 1000.0), Some(48.0));
        assert_eq!(lp("0", 5.0), Some(0.0));
        assert_eq!(lp("5", 5.0), None);
        assert_eq!(lp("calc(1px + 1)", 5.0), None);
    }
}
