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
    /// The numbers of a colour that eight bits are not enough for.
    pub exact: Option<crate::color::Exact>,
}

impl Color {
    pub const BLACK: Color = Color::rgb(0, 0, 0);
    pub const WHITE: Color = Color::rgb(255, 255, 255);
    pub const TRANSPARENT: Color = Color::rgba(0, 0, 0, 0);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::rgba(r, g, b, 255)
    }
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a, exact: None }
    }
    /// Interpolates with premultiplied alpha.
    pub fn mix(self, o: Color, t: f32) -> Color {
        crate::color::between(self, o, t)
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
    /// Any other calculation, with its lengths in pixels.
    Math(crate::math::Node),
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
    /// `pct` is a fraction: 1.0 is 100%. Nothing percent is a negative zero,
    /// which is still a percentage.
    pub fn pct(pct: f32) -> Lp {
        Lp::Linear { px: 0.0, pct: if pct == 0.0 { -0.0 } else { pct } }
    }
    pub fn resolve(&self, basis: f32) -> f32 {
        match self {
            Lp::Linear { px, pct } => px + if *pct == 0.0 { 0.0 } else { pct * basis },
            Lp::Expr(e) => match &**e {
                LpExpr::Min(l) => l.iter().map(|x| x.resolve(basis)).fold(f32::INFINITY, f32::min),
                LpExpr::Max(l) => l.iter().map(|x| x.resolve(basis)).fold(f32::NEG_INFINITY, f32::max),
                LpExpr::Add(a, b) => a.resolve(basis) + b.resolve(basis),
                LpExpr::Scale(a, f) => a.resolve(basis) * f,
                LpExpr::Math(n) => crate::math::length(n, basis),
            },
        }
    }
    /// Whether it depends on an anchor.
    pub fn has_anchor(&self) -> bool {
        let Lp::Expr(e) = self else { return false };
        match &**e {
            LpExpr::Min(l) | LpExpr::Max(l) => l.iter().any(Lp::has_anchor),
            LpExpr::Add(a, b) => a.has_anchor() || b.has_anchor(),
            LpExpr::Scale(a, _) => a.has_anchor(),
            LpExpr::Math(n) => n.has_anchor(),
        }
    }
    /// The same with what `find` knows about anchors.
    pub fn settled(&self, find: &mut dyn FnMut(&crate::math::Anchored) -> Option<f32>) -> Option<Lp> {
        if !self.has_anchor() {
            return Some(self.clone());
        }
        let n = crate::math::Node::from(self).settled(find)?;
        Some(crate::math::to_lp(n.simplify(None)))
    }
    pub fn with_anchors(&self, f: &mut dyn FnMut(&crate::math::Anchored) -> crate::math::Anchored) -> Lp {
        if !self.has_anchor() {
            return self.clone();
        }
        crate::math::to_lp(crate::math::Node::from(self).with_anchors(f).simplify(None))
    }
    /// Whether it is zero, also as a percentage.
    pub fn is_nothing(&self) -> bool {
        matches!(self, Lp::Linear { px, pct } if *px == 0.0 && *pct == 0.0)
    }
    pub fn has_pct(&self) -> bool {
        match self {
            Lp::Linear { pct, .. } => pct.to_bits() != 0,
            Lp::Expr(e) => match &**e {
                LpExpr::Min(l) | LpExpr::Max(l) => l.iter().any(Lp::has_pct),
                LpExpr::Add(a, b) => a.has_pct() || b.has_pct(),
                LpExpr::Scale(a, _) => a.has_pct(),
                LpExpr::Math(n) => n.has_percent(),
            },
        }
    }
    pub(crate) fn add(self, o: Lp) -> Lp {
        match (&self, &o) {
            (Lp::Linear { px: a, pct: b }, Lp::Linear { px: c, pct: d }) => {
                let some = self.has_pct() || o.has_pct();
                Lp::Linear { px: a + c, pct: if some && b + d == 0.0 { -0.0 } else { b + d } }
            }
            _ => Lp::Expr(Rc::new(LpExpr::Add(self, o))),
        }
    }
    pub(crate) fn scale(self, f: f32) -> Lp {
        match self {
            Lp::Linear { px, pct } => Lp::Linear { px: px * f, pct: if pct.to_bits() == 0 { 0.0 } else if pct * f == 0.0 { -0.0 } else { pct * f } },
            e => Lp::Expr(Rc::new(LpExpr::Scale(e, f))),
        }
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
    /// All of the space there is.
    Stretch,
    Calc(Rc<CalcSize>),
}

/// A `calc-size()`: something made of another size.
#[derive(Clone, Debug, PartialEq)]
pub struct CalcSize {
    pub basis: Basis,
    /// The word `size` in it stands for the basis.
    pub made: crate::math::Node,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Basis {
    Any,
    /// All of the size around it. If that is not known, everything made of
    /// it is like `auto`.
    Percent,
    /// The size of the content, for `flex-basis`.
    Content,
    Of(Size),
}

impl CalcSize {
    /// Whether it is made of what `auto` gives.
    pub fn is_auto(&self) -> bool {
        match &self.basis {
            Basis::Of(Size::Auto) => true,
            Basis::Of(Size::Calc(c)) => c.is_auto(),
            _ => false,
        }
    }
    /// Without other functions like it or lengths as its basis. Nothing if
    /// that takes too much.
    fn flat(&self) -> Option<CalcSize> {
        Some(match &self.basis {
            Basis::Of(Size::Lp(l)) if l.has_pct() => {
                let of = match l {
                    Lp::Linear { px, pct } => {
                        let part = crate::math::Node::Word("size").weigh(*pct, crate::math::Node::px(*px as f64), 1.0);
                        if *px == 0.0 { crate::math::Node::Word("size").times(*pct) } else { part }
                    }
                    l => l.into(),
                };
                CalcSize { basis: Basis::Percent, made: self.made.of_size(&of) }
            }
            Basis::Of(Size::Lp(l)) => CalcSize { basis: Basis::Any, made: self.made.of_size(&l.into()) },
            Basis::Of(Size::Calc(c)) => {
                let c = c.flat()?;
                let made = self.made.of_size(&c.made);
                (made.count() < 10_000).then_some(())?;
                CalcSize { basis: c.basis, made }
            }
            Basis::Content => CalcSize { basis: Basis::Of(Size::MaxContent), made: self.made.clone() },
            _ => self.clone(),
        })
    }
}

impl Size {
    /// Whether it depends on an anchor.
    pub fn has_anchor(&self) -> bool {
        match self {
            Size::Lp(l) => l.has_anchor(),
            Size::Calc(c) => c.made.has_anchor() || matches!(&c.basis, Basis::Of(s) if s.has_anchor()),
            _ => false,
        }
    }
    /// The same with what `find` knows about anchors.
    pub fn settled(&self, find: &mut dyn FnMut(&crate::math::Anchored) -> Option<f32>) -> Option<Size> {
        Some(match self {
            Size::Lp(l) => Size::Lp(l.settled(find)?),
            Size::Calc(c) => {
                let basis = match &c.basis {
                    Basis::Of(s) => Basis::Of(s.settled(find)?),
                    b => b.clone(),
                };
                Size::Calc(Rc::new(CalcSize { basis, made: c.made.settled(find)? }))
            }
            s => s.clone(),
        })
    }

    pub fn with_anchors(&self, f: &mut dyn FnMut(&crate::math::Anchored) -> crate::math::Anchored) -> Size {
        match self {
            Size::Lp(l) => Size::Lp(l.with_anchors(f)),
            Size::Calc(c) => {
                let basis = match &c.basis {
                    Basis::Of(s) => Basis::Of(s.with_anchors(f)),
                    b => b.clone(),
                };
                Size::Calc(Rc::new(CalcSize { basis, made: c.made.with_anchors(f) }))
            }
            s => s.clone(),
        }
    }

    /// Whether the size is about the content.
    pub fn is_content(&self) -> bool {
        match self {
            Size::MinContent | Size::MaxContent | Size::FitContent => true,
            Size::Calc(c) => match &c.basis {
                Basis::Any | Basis::Percent => false,
                Basis::Content => true,
                Basis::Of(s) => *s == Size::Auto || s.is_content(),
            },
            _ => false,
        }
    }

    /// Part of the way from one size to another. `keywords` allows it
    /// between lengths and words.
    pub(crate) fn weigh(&self, a: f32, o: &Size, b: f32, keywords: bool) -> Option<Size> {
        let flat = |s: &Size| match s {
            Size::Lp(l) => Some(CalcSize { basis: Basis::Any, made: l.into() }),
            Size::Calc(c) => c.flat(),
            s => Some(CalcSize { basis: Basis::Of(s.clone()), made: crate::math::Node::Word("size") }),
        };
        if self == o && (a + b - 1.0).abs() < 1e-4 {
            return Some(self.clone());
        }
        if !keywords && !matches!((self, o), (Size::Calc(_), _) | (_, Size::Calc(_))) {
            return None;
        }
        let (x, y) = (flat(self)?, flat(o)?);
        let basis = match (x.basis, y.basis) {
            (Basis::Any, b) | (b, Basis::Any) => b,
            (a, b) => (a == b).then_some(a)?,
        };
        Some(Size::Calc(Rc::new(CalcSize { basis, made: x.made.weigh(a, y.made, b) })))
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

thread_local!(/// Whether units like `rex` are in use.
    pub(crate) static ROOT_FONT_ASKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// Gives the cascade access to fonts, for units such as `ex` and `ch`.
pub trait FontUnits {
    fn sizes(&self, s: &TextStyle) -> FontSizes;
    /// How often something has been asked.
    fn asked(&self) -> u32 {
        0
    }
    /// How much smaller scripts and scripts of those are, if it is a font for
    /// formulas.
    fn script_scales(&self, _: &TextStyle) -> Option<(f32, f32)> {
        None
    }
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
    /// The place of the element among its siblings, and how many they are.
    pub sibling: (u32, u32),
    /// What `currentcolor` is inside of colour functions.
    pub current: Color,
    /// The colour for controls, which `accentcolor` stands for.
    pub accent: Option<Color>,
}

impl Default for Units {
    fn default() -> Self {
        Units { em: 16.0, font: FontSizes::fallback(16.0), rem: 16.0, line_height: 19.2, viewport: Viewport::default(), sibling: (1, 1), current: Color::BLACK, accent: None }
    }
}

impl Units {
    pub(crate) fn system_color(&self, name: &str) -> Option<Color> {
        match (name, self.accent) {
            ("accentcolor", Some(c)) => Some(c),
            ("accentcolortext", Some(c)) => Some(crate::color::contrast(c)),
            _ => system_color(name, self.viewport.dark),
        }
    }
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
        let (width, height) = ((vp.width - vp.root.bars.0).max(0.0), (vp.height - vp.root.bars.1).max(0.0));
        let (along, across) = if vp.vertical { (height, width) } else { (width, height) };
        let root = vp.root.font;
        if matches!(unit.as_bytes(), [b'r' | b'R', ..]) && !unit.eq_ignore_ascii_case("rem") {
            ROOT_FONT_ASKED.set(true);
        }
        Some(match unit {
            "px" => v,
            "em" => v * self.em,
            "rem" => v * self.rem,
            "ex" => v * self.font.ex,
            "ch" => v * self.font.ch,
            "cap" => v * self.font.cap,
            "ic" => v * self.font.ic,
            "rex" => v * root.map_or(self.font.ex, |f| f.ex),
            "rch" => v * root.map_or(self.font.ch, |f| f.ch),
            "ric" => v * root.map_or(self.font.ic, |f| f.ic),
            "rcap" => v * root.map_or(self.font.cap, |f| f.cap),
            "rlh" if root.is_some() => v * vp.root.line,
            "rlh" => v * self.line_height,
            "lh" => v * self.line_height,
            "vw" | "svw" | "lvw" | "dvw" => v * width / 100.0,
            "vh" | "svh" | "lvh" | "dvh" => v * height / 100.0,
            "vi" | "svi" | "lvi" | "dvi" => v * along / 100.0,
            "vb" | "svb" | "lvb" | "dvb" => v * across / 100.0,
            "vmin" | "svmin" | "lvmin" | "dvmin" => v * width.min(height) / 100.0,
            "vmax" | "svmax" | "lvmax" | "dvmax" => v * width.max(height) / 100.0,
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

/// What a number, a dimension or a math function comes to.
#[derive(Clone, Debug, PartialEq)]
pub enum Calc {
    Num(f32),
    Len(Lp),
    /// In degrees.
    Angle(f32),
    /// In seconds.
    Time(f32),
    /// In hertz.
    Frequency(f32),
    /// In dots per pixel.
    Resolution(f32),
    Flex(f32),
}

fn other_unit(v: f32, unit: &str) -> Option<Calc> {
    Some(match unit {
        "deg" => Calc::Angle(v),
        "grad" => Calc::Angle(v * 0.9),
        "rad" => Calc::Angle(v.to_degrees()),
        "turn" => Calc::Angle(v * 360.0),
        "s" => Calc::Time(v),
        "ms" => Calc::Time(v / 1000.0),
        "hz" => Calc::Frequency(v),
        "khz" => Calc::Frequency(v * 1000.0),
        "dppx" | "x" => Calc::Resolution(v),
        "dpi" => Calc::Resolution(v / 96.0),
        "dpcm" => Calc::Resolution(v * 2.54 / 96.0),
        "fr" => Calc::Flex(v),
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
                    Some(px) => Calc::Len(Lp::px(px.clamp(-crate::math::LARGEST as f32, crate::math::LARGEST as f32))),
                    None => other_unit(*v, u)?,
                };
                self.bump();
                Some(r)
            }
            Token::Function(f) if &**f == "env" => {
                // Safe-area insets are all zero in a desktop window.
                let mut c = self.enter()?;
                c.ident()?;
                if c.eat(&Token::Comma) { c.calc_value().filter(|_| c.done()) } else { Some(Calc::Len(Lp::ZERO)) }
            }
            Token::Function(_) => crate::math::calculate(self),
            _ => None,
        }
    }

    pub fn number(&mut self) -> Option<f32> {
        self.attempt(|c| match c.calc_value()? {
            Calc::Num(n) => Some(n),
            _ => None,
        })
    }
    /// A whole number. Calculated ones are rounded.
    pub fn integer(&mut self) -> Option<i32> {
        let given = matches!(self.peek(), Some(Token::Number(_)));
        self.attempt(|c| c.number().filter(|n| !given || n.fract() == 0.0)).map(|n| (n as f64 + 0.5).floor() as i32)
    }
    /// An angle in degrees. A plain zero is accepted.
    pub fn angle(&mut self) -> Option<f32> {
        let zero = matches!(self.peek(), Some(Token::Number(0.0)));
        self.attempt(|c| match c.calc_value()? {
            // Nobody can turn without an end.
            Calc::Angle(a) => Some(if a.is_finite() { a } else { 0.0 }),
            Calc::Num(_) if zero => Some(0.0),
            _ => None,
        })
    }
    /// A time in seconds.
    pub fn time(&mut self) -> Option<f32> {
        self.attempt(|c| match c.calc_value()? {
            Calc::Time(t) => Some(t),
            _ => None,
        })
    }

    /// A `<length-percentage>`. Unitless zero is accepted.
    pub fn lp(&mut self) -> Option<Lp> {
        let zero = matches!(self.peek(), Some(Token::Number(0.0)));
        self.attempt(|c| match c.calc_value()? {
            Calc::Len(l) => Some(l),
            Calc::Num(_) if zero => Some(Lp::ZERO),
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
        fn calc(start: crate::math::Start, made: crate::math::Node, units: &Units) -> Option<Size> {
            use crate::math::Start;
            let basis = match start {
                Start::Word(w) => match &*w {
                    "any" => Basis::Any,
                    "content" => Basis::Content,
                    w => Basis::Of(sizing(w).filter(|_| w != "none")?),
                },
                Start::Length(n) => Basis::Of(Size::Lp(crate::math::to_lp(n.simplify(Some(units))))),
                Start::Nested(n) => Basis::Of(calc(n.0, n.1, units)?),
            };
            Some(Size::Calc(Rc::new(CalcSize { basis, made: made.simplify(Some(units)) })))
        }
        fn sizing(word: &str) -> Option<Size> {
            Some(match word {
                "auto" | "none" => Size::Auto,
                "min-content" => Size::MinContent,
                "max-content" => Size::MaxContent,
                "fit-content" | "-moz-fit-content" | "-webkit-fit-content" => Size::FitContent,
                "stretch" | "-webkit-fill-available" | "-moz-available" => Size::Stretch,
                _ => return None,
            })
        }
        self.attempt(|c| match c.peek()? {
            Token::Function(f) if f.eq_ignore_ascii_case("calc-size") => {
                let units = c.units;
                let (start, made) = crate::math::calc_size(c)?;
                calc(start, made, &units)
            }
            Token::Function(f) if &**f == "fit-content" => {
                c.enter();
                Some(Size::FitContent)
            }
            _ => sizing(&c.ident()?),
        })
    }

    // ---- colours ------------------------------------------------------

    /// Parses a colour; `None` inside the result means `currentcolor`.
    pub fn color(&mut self) -> Option<Option<Color>> {
        if matches!(self.peek()?, Token::Function(_)) {
            return crate::color::read(self);
        }
        self.attempt(|c| match c.bump()? {
            Token::Hash(h, _) => hex_color(h).map(Some),
            Token::Ident(i) => {
                let i = i.to_ascii_lowercase();
                match i.as_str() {
                    "currentcolor" => Some(None),
                    "transparent" => Some(Some(Color::TRANSPARENT)),
                    _ => named_color(&i).or_else(|| c.units.system_color(&i)).map(Some),
                }
            }
            _ => None,
        })
    }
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
    let space = if wide { crate::gradient::Space::DisplayP3 } else { crate::gradient::Space::Srgb };
    let (v, a) = crate::color::field(c, space);
    let round = |v: f64| (v * 1e6).round() / 1e6 + 0.0;
    let v = v.map(|v| round(v).to_string());
    let a = if alpha && a != 1.0 { format!(" / {}", round(a)) } else { String::new() };
    format!("color({} {} {} {}{a})", if wide { "display-p3" } else { "srgb" }, v[0], v[1], v[2])
}

pub fn hex_color(h: &str) -> Option<Color> {
    let d: Vec<u8> = h.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
    let two = |i: usize| d[i] * 16 + d[i + 1];
    Some(match d.len() {
        3 => Color::rgb(d[0] * 17, d[1] * 17, d[2] * 17),
        4 => Color::rgba(d[0] * 17, d[1] * 17, d[2] * 17, d[3] * 17),
        6 => Color::rgb(two(0), two(2), two(4)),
        8 => Color::rgba(two(0), two(2), two(4), two(6)),
        _ => return None,
    })
}

pub fn named_color(name: &str) -> Option<Color> {
    let i = NAMED.binary_search_by_key(&name, |(n, _)| n).ok()?;
    let v = NAMED[i].1;
    Some(Color::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

/// The colours of the system, in light and dark (CSS Color 4 §6.2 and
/// appendix A).
pub(crate) fn system_color(name: &str, dark: bool) -> Option<Color> {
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
        "highlight" => (0x0078d7, 0x2f8fe5),
        "highlighttext" => (0xffffff, 0xffffff),
        "selecteditem" => (0x0078d7, 0x2f8fe5),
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
            sibling: (1, 1),
            em: 10.0,
            font: FontSizes::fallback(10.0),
            rem: 16.0,
            line_height: 20.0,
            current: Color::BLACK,
            accent: None,
            viewport: Viewport { width: 1000.0, height: 500.0, ..Default::default() },
        }
    }
    fn color(s: &str) -> Option<Color> {
        let t = tokenize(s);
        let mut c = Cursor::new(&t, units());
        c.color().flatten().filter(|_| c.done()).map(|c| Color { exact: None, ..c })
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
        assert_eq!(color("#11223344"), Some(Color::rgba(17, 34, 51, 68)));
        assert_eq!(color("RebeccaPurple"), Some(Color::rgb(0x66, 0x33, 0x99)));
        assert_eq!(color("rgba(1, 2, 3, .5)"), Some(Color::rgba(1, 2, 3, 128)));
        assert_eq!(color("rgb(100% 0% 0% / 50%)"), Some(Color::rgba(255, 0, 0, 128)));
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
        assert_eq!(color("rgb(from #11223344 b calc(g * 2) r)"), Some(Color::rgba(51, 68, 17, 68)));
        assert_eq!(color("hsl(from red calc(h + 120) s l / 50%)"), Some(Color::rgba(0, 255, 0, 128)));
        assert_eq!(color("oklch(from white l c h / alpha)"), Some(Color::WHITE));
        assert_eq!(color("color(from red srgb g r b)"), Some(Color::rgb(0, 255, 0)));
        assert_eq!(color("color-mix(in srgb, currentcolor 50%, transparent)"), Some(Color::rgba(0, 0, 0, 128)));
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
