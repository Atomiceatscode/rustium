//! Custom properties with a type, an initial value and a say in whether they
//! inherit (CSS Properties and Values API Level 1).

use crate::animate::Blend;
use crate::cssom;
use crate::media;
use crate::parser::{block_end, trim};
use crate::tokenizer::{tokenize, Token};
use crate::values::{Calc, Cursor, Units};
use rustium_dom::quick::HashMap;
use std::rc::Rc;

/// An `@property` rule.
#[derive(Clone, Debug, PartialEq)]
pub struct PropertyRule {
    pub name: Rc<str>,
    pub media: Vec<Rc<[Token]>>,
    pub layer: Option<Rc<str>>,
    /// The syntax as written, and the tokens of the initial value.
    pub syntax: Rc<str>,
    pub initial: Option<Rc<[Token]>>,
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
                    _ => tokenize(&cssom::lp(&v)),
                }
            }
            Kind::Integer => vec![Token::Number(c.integer()? as f32)],
            Kind::Number => vec![Token::Number(c.number()?)],
            Kind::Angle if matches!(c.peek(), Some(Token::Number(_))) => return None,
            Kind::Angle => vec![Token::Dimension(c.angle()?, "deg".into())],
            Kind::Time => vec![Token::Dimension(c.time()?, "s".into())],
            Kind::Resolution => match c.calc_value()? {
                Calc::Resolution(v) if v >= 0.0 => vec![Token::Dimension(v, "dppx".into())],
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
                let t = in_pixels(trim(&c.t[from..c.i]), &c.units);
                let property = if *self == Kind::Transform { "transform" } else { "background-image" };
                // Mathematics is worked out as far as it can be.
                let mut t = crate::grammar::arrange(property, &t).map_or(t.clone(), |t| t.into_owned());
                if let Some(u) = t.first().and_then(|f| if let Token::Url(u) = f { Some(u) } else { None }).filter(|u| t.len() == 1 && !u.contains('\u{1}')) {
                    t = vec![Token::Function("url".into()), Token::String(u.clone()), Token::CloseParen];
                }
                if let (Kind::Transform, Some(Token::Function(f))) = (self, t.first_mut()) {
                    let mut name = f.to_ascii_lowercase();
                    if matches!(name.as_bytes().last(), Some(b'x' | b'y' | b'z')) && name != "matrix" {
                        let axis = name.pop().unwrap().to_ascii_uppercase();
                        name.push(axis);
                    }
                    *f = name.into();
                    t = settle(&t, c.units);
                }
                t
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

impl Part {
    fn is_transforms(&self) -> bool {
        self.kind == Kind::Transform && self.many == Many::Spaces
    }
}

impl Property {
    /// The alternative that two computed values are both of.
    fn common(&self, a: &[Token], b: &[Token]) -> Option<&Part> {
        let fits = |p: &&Part, t: &[Token]| p.read(trim(t), Units::default()).is_some();
        let l = self.syntax.as_ref()?;
        let one = |t: &[Token]| l.iter().find(|p| fits(p, t));
        one(a).filter(|p| fits(p, b)).or_else(|| one(b).filter(|p| fits(p, a)))
    }
    fn compute(&self, value: &[Token], units: Units) -> Option<Rc<[Token]>> {
        match &self.syntax {
            None => Some(value.into()),
            Some(l) => l.iter().find_map(|p| p.read(trim(value), units)),
        }
    }
}

/// What a value of a type is, and the values in it.
pub(crate) fn kind_of(kind: &str, value: &[Token]) -> Option<(&'static str, Vec<String>)> {
    Property { syntax: syntax(kind)?, inherits: false, initial: None }.items(value)
}
impl Property {
    fn items(&self, value: &[Token]) -> Option<(&'static str, Vec<String>)> {
        let part = self.common(value, value)?;
        let kind = match part.kind {
            Kind::Color => "color",
            Kind::Transform => "transform",
            Kind::Image => "image",
            Kind::Url => "url",
            Kind::String => "string",
            Kind::Ident | Kind::Word(_) => "ident",
            _ => "number",
        };
        let whole = part.is_transforms() || part.many == Many::One;
        let l = if whole { vec![value.to_vec()] } else { split(value) };
        Some((kind, l.iter().map(|t| cssom::token_text(t)).collect()))
    }
}

impl PropertyRule {
    pub fn inherits(&self) -> bool {
        self.property.inherits
    }
    /// What it says in a document of some size.
    fn settled(&self, viewport: &media::Viewport) -> Rc<Property> {
        let relative = |t: &Token| matches!(t, Token::Dimension(_, u) if u.len() > 1 && u.contains(['v', 'V']));
        match &self.initial {
            Some(v) if self.property.syntax.is_some() && v.iter().any(relative) => {
                let p = &self.property;
                let initial = p.compute(v, Units { viewport: *viewport, ..Units::default() });
                Rc::new(Property { syntax: p.syntax.clone(), inherits: p.inherits, initial })
            }
            _ => self.property.clone(),
        }
    }
    /// Reads a rule from its descriptors.
    pub(crate) fn new(name: &[Token], descriptors: &[crate::parser::Declaration], media: &[Rc<[Token]>], layer: &Option<Rc<str>>) -> Option<PropertyRule> {
        let [Token::Ident(name)] = name else { return None };
        (name.starts_with("--") && name.len() > 2).then_some(())?;
        let get = |n: &str| descriptors.iter().rev().find(|d| &*d.name == n).map(|d| trim(&d.value));
        let [Token::String(text)] = get("syntax")? else { return None };
        let inherits = match get("inherits")? {
            [t] if t.is_ident("true") => true,
            [t] if t.is_ident("false") => false,
            _ => return None,
        };
        let mut p = Property { syntax: syntax(text)?, inherits, initial: None };
        // It must mean the same everywhere.
        let depends = |t: &Token| match t {
            Token::Function(_) => crate::substitute::is_pending(std::slice::from_ref(t)),
            Token::Dimension(_, u) => is_relative(u),
            _ => false,
        };
        p.initial = match get("initial-value") {
            Some(v) if v.iter().any(depends) => return None,
            Some([]) if p.syntax.is_none() => None,
            Some(v) => Some(p.compute(v, Units::default())?),
            None if p.syntax.is_some() => return None,
            None => None,
        };
        Some(PropertyRule { name: name.clone(), media: media.to_vec(), layer: layer.clone(), syntax: text.clone(), initial: get("initial-value").filter(|v| !v.is_empty()).map(Into::into), property: Rc::new(p) })
    }
}

/// What a rule says, for scripts.
pub fn rule_of(name: &str, body: &str) -> Option<PropertyRule> {
    PropertyRule::new(trim(&tokenize(name)), &crate::parser::declaration_list(&tokenize(body)), &[], &None)
}
/// Whether a syntax and an initial value are what scripts can register.
/// The syntax and the value are told apart.
pub fn can_register(kind: &str, initial: Option<&str>) -> Result<(), &'static str> {
    let syntax = syntax(kind).ok_or("The syntax provided is not a valid custom property syntax.")?;
    let Some(v) = initial else {
        return if syntax.is_none() { Ok(()) } else { Err("An initial value must be provided if the syntax is not '*'") };
    };
    let t = tokenize(v);
    let typed = syntax.is_some();
    let p = Property { syntax, inherits: false, initial: None };
    if !crate::functions::is_value(&t) || cssom::is_wide(trim(&t)) || typed && p.compute(&t, Units::default()).is_none() {
        return Err("The initial value provided does not parse for the given syntax.");
    }
    let relative = |t: &Token| matches!(t, Token::Dimension(_, u) if is_relative(u));
    if crate::substitute::is_pending(&t) || typed && t.iter().any(relative) {
        return Err("The initial value provided is not computationally independent.");
    }
    Ok(())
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
        Registry(active.map(|r| (r.name.clone(), r.settled(viewport))).collect(), Rc::default())
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(crate) fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }
    /// Adds rules of shadow trees. Those of the page go first.
    pub(crate) fn extend(&mut self, other: Registry) {
        for (n, p) in other.0 {
            self.0.entry(n).or_insert(p);
        }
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

    /// What a computed value is and the values in it, for scripts.
    pub fn items(&self, name: &str, value: &[Token]) -> Option<(&'static str, Vec<String>)> {
        self.0.get(name)?.items(value)
    }

    /// Whether only values of some type are allowed.
    pub(crate) fn is_typed(&self, name: &str) -> bool {
        self.0.get(name).is_some_and(|p| p.syntax.is_some())
    }

    /// The value between two computed ones, if there are such.
    pub(crate) fn blend(&self, name: &str, a: &[Token], b: &[Token], p: f32) -> Option<Rc<[Token]>> {
        self.combine(name, a, b, 1.0 - p, p)
    }
    /// A value on top of another one, if they can be added.
    pub(crate) fn add(&self, name: &str, under: &[Token], over: &[Token], accumulate: bool) -> Option<Rc<[Token]>> {
        let part = self.0.get(name)?.common(under, over)?;
        if part.is_transforms() && !accumulate {
            return Some([under, &[Token::Whitespace], over].concat().into());
        }
        self.combine(name, under, over, 1.0, 1.0)
    }
    /// `a * x + b * y`.
    fn combine(&self, name: &str, a: &[Token], b: &[Token], x: f32, y: f32) -> Option<Rc<[Token]>> {
        let part = self.0.get(name)?.common(a, b)?;
        let (mut l, mut r) = (split(a), split(b));
        if part.is_transforms() && l.len() != r.len() {
            // What is missing does nothing.
            for i in l.len()..r.len() {
                l.push(idle(&r[i])?);
            }
            for i in r.len()..l.len() {
                r.push(idle(&l[i])?);
            }
        }
        (l.len() == r.len()).then_some(())?;
        let mut out: Vec<Token> = Vec::with_capacity(a.len());
        for (i, (p, q)) in l.iter().zip(&r).enumerate() {
            if i > 0 {
                out.extend((part.many == Many::Commas).then_some(Token::Comma));
                out.push(Token::Whitespace);
            }
            out.extend(part.kind.combine(p, q, x, y)?);
        }
        Some(out.into())
    }
}

/// Works out the arguments of a function.
fn settle(t: &[Token], units: Units) -> Vec<Token> {
    let mut out = vec![t[0].clone()];
    for (i, a) in cssom::commas(&t[1..t.len() - 1]).into_iter().map(trim).enumerate() {
        if i > 0 {
            out.extend([Token::Comma, Token::Whitespace]);
        }
        let one = |k: Kind| {
            let mut c = Cursor::new(a, units);
            k.read(&mut c).filter(|_| c.done())
        };
        let known = matches!(a.first(), Some(Token::Function(_))).then(|| one(Kind::Number).or_else(|| one(Kind::Angle)).or_else(|| one(Kind::LengthPercentage)));
        out.extend(known.flatten().unwrap_or_else(|| a.to_vec()));
    }
    out.push(Token::CloseParen);
    out
}

/// The values of a list.
fn split(t: &[Token]) -> Vec<Vec<Token>> {
    let (mut out, mut i) = (vec![Vec::new()], 0);
    while i < t.len() {
        let end = block_end(t, i).min(t.len() - 1);
        match &t[i] {
            Token::Whitespace | Token::Comma => {
                if out.last().is_some_and(|l| !l.is_empty()) {
                    out.push(Vec::new());
                }
            }
            Token::Function(_) => out.last_mut().unwrap().extend_from_slice(&t[i..=end]),
            one => out.last_mut().unwrap().push(one.clone()),
        }
        i = if matches!(t[i], Token::Function(_)) { end + 1 } else { i + 1 };
    }
    out
}

/// A function that does nothing, of the same kind.
fn idle(t: &[Token]) -> Option<Vec<Token>> {
    let Token::Function(f) = t.first()? else { return None };
    let rest = if f.to_ascii_lowercase().starts_with("scale") { 1.0 } else { 0.0 };
    (!matches!(&*f.to_ascii_lowercase(), "matrix" | "matrix3d" | "perspective" | "rotate3d")).then_some(())?;
    Some(t.iter().map(|t| match t {
        Token::Number(_) => Token::Number(rest),
        Token::Dimension(_, u) => Token::Dimension(0.0, u.clone()),
        Token::Percentage(_) => Token::Percentage(0.0),
        t => t.clone(),
    }).collect())
}

fn plain(a: &Token, b: &Token, x: f32, y: f32) -> Option<Token> {
    Some(match (a, b) {
        (Token::Number(p), Token::Number(q)) => Token::Number(p * x + q * y),
        (Token::Percentage(p), Token::Percentage(q)) => Token::Percentage(p * x + q * y),
        (Token::Dimension(p, u), Token::Dimension(q, v)) if u == v => Token::Dimension(p * x + q * y, u.clone()),
        _ => return None,
    })
}
fn lengths(a: &[Token], b: &[Token], x: f32, y: f32) -> Option<Vec<Token>> {
    if let ([p], [q]) = (a, b) {
        if let Some(t) = plain(p, q, x, y) {
            return Some(vec![t]);
        }
    }
    let read = |t: &[Token]| Cursor::new(t, Units::default()).lp();
    Some(tokenize(&cssom::lp(&read(a)?.blend(&read(b)?, x, y)?)))
}

impl Kind {
    fn combine(&self, a: &[Token], b: &[Token], x: f32, y: f32) -> Option<Vec<Token>> {
        match self {
            Kind::Integer => match plain(a.first()?, b.first()?, x, y)? {
                Token::Number(v) => Some(vec![Token::Number((v + 0.5).floor())]),
                _ => None,
            },
            Kind::LengthPercentage => lengths(a, b, x, y),
            Kind::Color => {
                let read = |t: &[Token]| Cursor::new(t, Units::default()).color()?;
                Some(tokenize(&cssom::color(read(a)?.blend(&read(b)?, x, y)?)))
            }
            Kind::Transform => {
                let (Token::Function(f), Token::Function(g)) = (a.first()?, b.first()?) else { return None };
                (f == g && a.last() == Some(&Token::CloseParen) && b.last() == Some(&Token::CloseParen)).then_some(())?;
                let name = f.to_ascii_lowercase();
                (!matches!(&*name, "matrix" | "matrix3d" | "perspective" | "rotate3d")).then_some(())?;
                let (l, r) = (cssom::commas(&a[1..a.len() - 1]), cssom::commas(&b[1..b.len() - 1]));
                let scale = name.starts_with("scale");
                let mut out = vec![a[0].clone()];
                for i in 0..l.len().max(r.len()) {
                    if i > 0 {
                        out.extend([Token::Comma, Token::Whitespace]);
                    }
                    // A scale without a second factor uses the first twice.
                    let get = |l: &[&[Token]]| match l.get(i) {
                        Some(t) => trim(t).to_vec(),
                        None if scale => trim(l[0]).to_vec(),
                        None => vec![Token::Dimension(0.0, if name.starts_with("skew") { "deg".into() } else { "px".into() })],
                    };
                    let mut v = lengths_or_plain(&get(&l), &get(&r), x, y)?;
                    // Two scales that are added change the size by both.
                    if let ([Token::Number(v)], true) = (&mut v[..], scale) {
                        *v -= x + y - 1.0;
                    }
                    out.extend(v);
                }
                out.push(Token::CloseParen);
                Some(out)
            }
            Kind::Image | Kind::Url | Kind::Ident | Kind::String | Kind::Word(_) => (a == b).then(|| a.to_vec()),
            _ => match (a, b) {
                ([p], [q]) => plain(p, q, x, y).map(|t| vec![t]),
                _ => None,
            },
        }
    }
}
fn lengths_or_plain(a: &[Token], b: &[Token], x: f32, y: f32) -> Option<Vec<Token>> {
    match (a, b) {
        ([p @ (Token::Number(_) | Token::Dimension(..))], [q]) if plain(p, q, x, y).is_some() => plain(p, q, x, y).map(|t| vec![t]),
        _ => lengths(a, b, x, y),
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
        assert_eq!(mid("<length-percentage>", "0px", "100px", "100%").as_deref(), Some("calc(50% + 50px)"));
        assert_eq!(mid("<transform-list>", "scale(1)", "translateX(10px)", "translateX(20px) scale(3)").as_deref(), Some("translatex(15px) scale(2)"));
    }
}
