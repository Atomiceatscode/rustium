//! Custom properties with a type, an initial value and a say in whether they
//! inherit (CSS Properties and Values API Level 1).

use crate::cssom;
use crate::media;
use crate::parser::{block_end, trim};
use crate::tokenizer::{tokenize, Token};
use crate::values::{Calc, Color, Cursor, Units};
use std::collections::HashMap;
use std::rc::Rc;

/// An `@property` rule.
#[derive(Clone, Debug)]
pub struct PropertyRule {
    pub name: Rc<str>,
    pub media: Vec<Rc<[Token]>>,
    pub layer: Option<Rc<str>>,
    property: Rc<Property>,
}

#[derive(Debug, PartialEq)]
struct Property {
    /// Nothing if it takes any value.
    syntax: Option<Vec<Part>>,
    inherits: bool,
    initial: Option<Rc<[Token]>>,
}

/// One of the alternatives of a syntax.
#[derive(Clone, Debug, PartialEq)]
struct Part {
    kind: Kind,
    many: Many,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Many {
    One,
    Spaces,
    Commas,
}
#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Length,
    LengthPercentage,
    Percentage,
    Number,
    Integer,
    Angle,
    Time,
    Resolution,
    Color,
    Image,
    Url,
    Transform,
    Ident,
    String,
    Word(Rc<str>),
}

const WIDE: [&str; 7] = ["initial", "inherit", "unset", "revert", "revert-layer", "revert-rule", "default"];
const TRANSFORMS: [&str; 21] = [
    "matrix", "matrix3d", "translate", "translatex", "translatey", "translatez", "translate3d", "scale", "scalex",
    "scaley", "scalez", "scale3d", "rotate", "rotatex", "rotatey", "rotatez", "rotate3d", "skew", "skewx", "skewy",
    "perspective",
];

/// Reads a syntax string. The outer option is empty if it is wrong.
fn syntax(s: &str) -> Option<Option<Vec<Part>>> {
    let s = s.trim();
    if s == "*" {
        return Some(None);
    }
    let part = |s: &str| {
        let s = s.trim();
        let (s, many) = match s.strip_suffix(['+', '#']) {
            Some(r) => (r, if s.ends_with('+') { Many::Spaces } else { Many::Commas }),
            None => (s, Many::One),
        };
        let kind = match s {
            "<length>" => Kind::Length,
            "<length-percentage>" => Kind::LengthPercentage,
            "<percentage>" => Kind::Percentage,
            "<number>" => Kind::Number,
            "<integer>" => Kind::Integer,
            "<angle>" => Kind::Angle,
            "<time>" => Kind::Time,
            "<resolution>" => Kind::Resolution,
            "<color>" => Kind::Color,
            "<image>" => Kind::Image,
            "<url>" => Kind::Url,
            "<transform-function>" => Kind::Transform,
            "<transform-list>" => return (many == Many::One).then_some(Part { kind: Kind::Transform, many: Many::Spaces }),
            "<custom-ident>" => Kind::Ident,
            "<string>" => Kind::String,
            _ => match &tokenize(s)[..] {
                [Token::Ident(i)] if !WIDE.iter().any(|w| i.eq_ignore_ascii_case(w)) => Kind::Word(i.clone()),
                _ => return None,
            },
        };
        Some(Part { kind, many })
    };
    s.split('|').map(part).collect::<Option<Vec<_>>>().map(Some)
}

/// Whether a unit depends on the font of the element.
pub(crate) fn is_relative(unit: &str) -> bool {
    let u = unit.to_ascii_lowercase();
    crate::values::is_font_unit(&u) || matches!(&*u, "em" | "rem" | "lh" | "rlh")
}
/// Lengths in pixels, as far as they can be.
fn in_pixels(t: &[Token], units: &Units) -> Vec<Token> {
    let one = |t: &Token| match t {
        Token::Dimension(v, u) => units.to_px(*v, &u.to_ascii_lowercase()).map_or(t.clone(), |v| Token::Dimension(v, "px".into())),
        _ => t.clone(),
    };
    t.iter().map(one).collect()
}

impl Kind {
    /// Reads one value and gives what it computes to.
    fn read(&self, c: &mut Cursor) -> Option<Vec<Token>> {
        let from = c.i;
        // A number does not say what its unit was.
        let units = |c: &Cursor, l: &[&str]| {
            let mut dimensions = c.t[from..c.i].iter().filter_map(|t| match t {
                Token::Dimension(_, u) => Some(l.iter().any(|x| u.eq_ignore_ascii_case(x))),
                _ => None,
            });
            if l.is_empty() { dimensions.next().is_none() } else { dimensions.next() == Some(true) && dimensions.all(|b| b) }
        };
        let is_calc = matches!(c.peek(), Some(Token::Function(_)));
        Some(match self {
            Kind::Length | Kind::LengthPercentage | Kind::Percentage => {
                let v = match c.calc_value()? {
                    Calc::Len(l) => l,
                    Calc::Num(n) if n == 0.0 && !is_calc && *self != Kind::Percentage && units(c, &[]) => crate::Lp::ZERO,
                    _ => return None,
                };
                let part = c.t[from..c.i].iter().any(|t| matches!(t, Token::Percentage(_)));
                let whole = c.t[from..c.i].iter().any(|t| matches!(t, Token::Dimension(..) | Token::Number(_)));
                match self {
                    Kind::Length if part => return None,
                    Kind::Percentage if !part => return None,
                    Kind::Percentage => vec![Token::Percentage(v.resolve(100.0))],
                    _ if !part => vec![Token::Dimension(v.resolve(0.0), "px".into())],
                    _ if !whole => vec![Token::Percentage(v.resolve(100.0))],
                    _ => in_pixels(trim(&c.t[from..c.i]), &c.units),
                }
            }
            Kind::Integer => vec![Token::Number(c.integer()? as f32)],
            Kind::Number => vec![Token::Number(c.number()?)],
            Kind::Angle if matches!(c.peek(), Some(Token::Number(_))) => return None,
            Kind::Angle => vec![Token::Dimension(c.angle()?, "deg".into())],
            Kind::Time => vec![Token::Dimension(c.time()?, "s".into())],
            Kind::Resolution => match c.calc_value()? {
                Calc::Resolution(v) => vec![Token::Dimension(v, "dppx".into())],
                _ => return None,
            },
            Kind::Color => match c.color()? {
                Some(color) => tokenize(&cssom::color(color)),
                None => vec![Token::Ident("currentcolor".into())],
            },
            Kind::Image | Kind::Url | Kind::Transform => {
                match c.peek()? {
                    Token::Url(_) if *self != Kind::Transform => {
                        c.bump();
                    }
                    Token::Function(f) => {
                        let f = f.to_ascii_lowercase();
                        let fits = match self {
                            Kind::Transform => TRANSFORMS.contains(&&*f),
                            Kind::Url => matches!(&*f, "url" | "src"),
                            _ => f.ends_with("gradient") || matches!(&*f, "url" | "src" | "image" | "image-set" | "-webkit-image-set" | "cross-fade" | "element" | "paint"),
                        };
                        fits.then_some(())?;
                        c.enter()?;
                    }
                    _ => return None,
                }
                in_pixels(trim(&c.t[from..c.i]), &c.units)
            }
            Kind::Ident => match c.bump()? {
                t @ Token::Ident(i) if !WIDE.iter().any(|w| i.eq_ignore_ascii_case(w)) => vec![t.clone()],
                _ => return None,
            },
            Kind::String => match c.bump()? {
                t @ Token::String(_) => vec![t.clone()],
                _ => return None,
            },
            Kind::Word(w) => match c.bump()? {
                t @ Token::Ident(i) if i == w => vec![t.clone()],
                _ => return None,
            },
        })
    }
}

impl Part {
    fn read(&self, value: &[Token], units: Units) -> Option<Rc<[Token]>> {
        let mut c = Cursor::new(value, units);
        let mut out = self.kind.read(&mut c)?;
        while !c.done() {
            match self.many {
                Many::One => return None,
                Many::Spaces => {}
                Many::Commas if c.eat(&Token::Comma) => out.push(Token::Comma),
                Many::Commas => return None,
            }
            out.push(Token::Whitespace);
            out.extend(self.kind.read(&mut c)?);
        }
        Some(out.into())
    }
}

impl Property {
    fn compute(&self, value: &[Token], units: Units) -> Option<Rc<[Token]>> {
        match &self.syntax {
            None => Some(value.into()),
            Some(l) => l.iter().find_map(|p| p.read(trim(value), units)),
        }
    }
}

impl PropertyRule {
    /// Reads a rule from its descriptors.
    pub(crate) fn new(name: &[Token], descriptors: &[crate::parser::Declaration], media: &[Rc<[Token]>], layer: &Option<Rc<str>>) -> Option<PropertyRule> {
        let [Token::Ident(name)] = name else { return None };
        (name.starts_with("--") && name.len() > 2).then_some(())?;
        let get = |n: &str| descriptors.iter().rev().find(|d| &*d.name == n).map(|d| trim(&d.value));
        let [Token::String(s)] = get("syntax")? else { return None };
        let inherits = match get("inherits")? {
            [t] if t.is_ident("true") => true,
            [t] if t.is_ident("false") => false,
            _ => return None,
        };
        let mut p = Property { syntax: syntax(s)?, inherits, initial: None };
        // It must mean the same everywhere.
        let depends = |t: &Token| match t {
            Token::Function(_) => crate::substitute::is_pending(std::slice::from_ref(t)),
            Token::Dimension(_, u) => is_relative(u),
            _ => false,
        };
        p.initial = match get("initial-value") {
            Some(v) if p.syntax.is_some() && v.iter().any(depends) => return None,
            Some(v) => Some(p.compute(v, Units::default())?),
            None if p.syntax.is_some() => return None,
            None => None,
        };
        Some(PropertyRule { name: name.clone(), media: media.to_vec(), layer: layer.clone(), property: Rc::new(p) })
    }
}

/// Whether a value is of the type of a syntax.
pub(crate) fn is_syntax(kind: &str) -> bool {
    syntax(kind).is_some()
}
/// The computed value of a type.
pub(crate) fn typed(kind: &str, value: &[Token], units: Units) -> Option<Rc<[Token]>> {
    Property { syntax: syntax(kind)?, inherits: false, initial: None }.compute(value, units)
}
pub(crate) fn fits(kind: &str, value: &[Token], units: Units) -> bool {
    syntax(kind).is_some_and(|syntax| Property { syntax, inherits: false, initial: None }.compute(value, units).is_some())
}

/// All registered properties of a document.
#[derive(Clone, Debug, Default)]
pub struct Registry(HashMap<Rc<str>, Rc<Property>>, pub(crate) Rc<crate::functions::Functions>);
impl PartialEq for Registry {
    fn eq(&self, o: &Registry) -> bool {
        self.0 == o.0 && (Rc::ptr_eq(&self.1, &o.1) || self.1.is_empty() && o.1.is_empty())
    }
}
// Lets references to the same one count as equal without a look at it.
impl Eq for Registry {}

impl Registry {
    pub(crate) fn new<'a>(rules: impl Iterator<Item = &'a PropertyRule>, viewport: &media::Viewport) -> Registry {
        let active = rules.filter(|r| r.media.iter().all(|m| media::matches(m, viewport)));
        Registry(active.map(|r| (r.name.clone(), r.property.clone())).collect(), Rc::default())
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(crate) fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }
    /// Whether a property takes the value of the parent by itself.
    pub(crate) fn inherits(&self, name: &str) -> bool {
        self.0.get(name).is_none_or(|p| p.inherits)
    }
    pub(crate) fn initial(&self, name: &str) -> Option<Rc<[Token]>> {
        self.0.get(name)?.initial.clone()
    }
    /// All names with their initial values, or only of those that do not
    /// inherit.
    pub(crate) fn initials(&self, all: bool) -> impl Iterator<Item = (Rc<str>, Option<Rc<[Token]>>)> + '_ {
        self.0.iter().filter(move |p| all || !p.1.inherits).map(|(n, p)| (n.clone(), p.initial.clone()))
    }
    /// The computed value, or nothing if the value does not fit.
    pub(crate) fn compute(&self, name: &str, value: &[Token], units: Units) -> Option<Rc<[Token]>> {
        match self.0.get(name) {
            Some(p) => p.compute(value, units),
            None => Some(value.into()),
        }
    }

    /// The value between two computed ones, if there are such.
    pub(crate) fn blend(&self, name: &str, a: &[Token], b: &[Token], p: f32) -> Option<Rc<[Token]>> {
        let parts = self.0.get(name)?.syntax.as_ref()?;
        let whole = parts.iter().all(|p| p.kind == Kind::Integer);
        let between = |x: f32, y: f32| {
            let v = x + (y - x) * p;
            if whole { (v + 0.5).floor() } else { v }
        };
        let color = |t: &[Token], i: usize| -> Option<(Color, usize)> {
            matches!(&t[i], Token::Function(f) if crate::color::is_function(f)).then_some(())?;
            let end = block_end(t, i);
            Some((Cursor::new(&t[i..=end.min(t.len() - 1)], Units::default()).color()??, end + 1))
        };
        let (mut i, mut j) = (0, 0);
        let mut out = Vec::with_capacity(a.len());
        while i < a.len() && j < b.len() {
            if let (Some((x, k)), Some((y, l))) = (color(a, i), color(b, j)) {
                out.extend(tokenize(&cssom::color(x.mix(y, p))));
                (i, j) = (k, l);
                continue;
            }
            out.push(match (&a[i], &b[j]) {
                (Token::Number(x), Token::Number(y)) => Token::Number(between(*x, *y)),
                (Token::Percentage(x), Token::Percentage(y)) => Token::Percentage(between(*x, *y)),
                (Token::Dimension(x, u), Token::Dimension(y, v)) if u == v => Token::Dimension(between(*x, *y), u.clone()),
                (x, y) if x == y => x.clone(),
                _ => return None,
            });
            (i, j) = (i + 1, j + 1);
        }
        (i == a.len() && j == b.len()).then(|| out.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cssom::token_text;
    use crate::Stylesheet;

    fn registry(css: &str) -> Registry {
        Registry::new(Stylesheet::parse(css).properties.iter(), &media::Viewport::default())
    }
    fn rule(syntax: &str, initial: &str) -> Registry {
        registry(&format!("@property --x {{ syntax: \"{syntax}\"; inherits: false; initial-value: {initial} }}"))
    }

    #[test]
    fn values_of_each_type() {
        let units = Units { em: 10.0, ..Units::default() };
        let is = |syntax: &str, v: &str, want: Option<&str>| {
            let p = Property { syntax: super::syntax(syntax).unwrap(), inherits: false, initial: None };
            assert_eq!(p.compute(&tokenize(v), units).map(|t| token_text(&t)).as_deref(), want, "{syntax}: {v}");
        };
        is("<length>", "2em", Some("20px"));
        is("<length>", "calc(1em + 1px)", Some("11px"));
        is("<length>", "0", Some("0px"));
        is("<length>", "5", None);
        is("<length>", "5%", None);
        is("<percentage>", "5%", Some("5%"));
        is("<number>", "1.5", Some("1.5"));
        is("<number>", "1deg", None);
        is("<integer>", "1.5", None);
        is("<angle>", "0.5turn", Some("180deg"));
        is("<time>", "100ms", Some("0.1s"));
        is("<color>", "red", Some("rgb(255, 0, 0)"));
        is("<length>+", "1px 2em", Some("1px 20px"));
        is("<length>#", "1px,2em", Some("1px, 20px"));
        is("<length>#", "1px 2em", None);
        is("<color> | none", "none", Some("none"));
        is("small | large", "Large", None);
        is("<custom-ident>", "inherit", None);
        for bad in ["", "|", "<nope>", "<length>++", "<transform-list>+", "initial", "a b"] {
            assert!(super::syntax(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn rules_that_do_not_count() {
        assert!(rule("<length>", "1em").is_empty());
        assert!(rule("<length>", "red").is_empty());
        assert!(registry("@property --x { syntax: '<length>'; inherits: true }").is_empty());
        assert!(registry("@property x { syntax: '*'; inherits: true }").is_empty());
        assert!(registry("@property --x { syntax: '*'; inherits: true }").has("--x"));
    }

    #[test]
    fn between_two() {
        let mid = |s: &str, first: &str, a: &str, b: &str| {
            rule(s, first).blend("--x", &tokenize(a), &tokenize(b), 0.5).map(|t| token_text(&t))
        };
        assert_eq!(mid("<angle>", "0deg", "0deg", "90deg").as_deref(), Some("45deg"));
        assert_eq!(mid("<integer>", "0", "0", "5").as_deref(), Some("3"));
        assert_eq!(mid("<color>", "red", "rgb(0, 0, 0)", "rgb(200, 100, 0)").as_deref(), Some("rgb(100, 50, 0)"));
        assert_eq!(mid("<length>+", "0px", "1px 2px", "3px"), None);
    }
}
