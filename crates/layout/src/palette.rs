//! The colours of colour fonts, and what pages make of them.

use rustium_css::fonts::{BasePalette, FeatureRule, PaletteRule, FEATURE_KINDS};
use rustium_css::parser::{block_end, trim};
use rustium_css::selector::split_commas;
use rustium_css::tokenizer::Token;
use rustium_css::values::{Cursor, Units};
use rustium_css::Color;
use rustybuzz::ttf_parser;
use std::rc::Rc;

/// The rules of a page that name palettes and values of features.
#[derive(Debug, Default)]
pub struct FontNames {
    pub palettes: Vec<PaletteRule>,
    pub features: Vec<FeatureRule>,
}

impl FontNames {
    pub fn is_empty(&self) -> bool {
        self.palettes.is_empty() && self.features.is_empty()
    }

    /// The features that `font-variant-alternates` stands for in a font.
    pub fn features(&self, family: &str, value: &[Token]) -> Vec<([u8; 4], u32)> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < value.len() {
            let Token::Function(kind) = &value[i] else {
                i += 1;
                continue;
            };
            let end = block_end(value, i);
            let names = value[i + 1..end].iter().filter_map(|t| if let Token::Ident(n) = t { Some(n) } else { None });
            i = end + 1;
            let Some(k) = FEATURE_KINDS.iter().position(|k| kind.eq_ignore_ascii_case(k.0)) else { continue };
            for name in names {
                // The last rule that knows the name counts.
                let rules = self.features.iter().rev().filter(|r| r.families.iter().any(|f| **f == *family));
                let found = rules.flat_map(|r| &r.values).find(|v| v.0 == k && v.1 == *name);
                let Some((_, _, v)) = found else { continue };
                match (FEATURE_KINDS[k].0, &v[..]) {
                    ("swash", [n]) => out.extend([(*b"swsh", *n), (*b"cswh", *n)]),
                    ("stylistic", [n]) => out.push((*b"salt", *n)),
                    ("ornaments", [n]) => out.push((*b"ornm", *n)),
                    ("annotation", [n]) => out.push((*b"nalt", *n)),
                    ("character-variant", [n @ 1..=99, rest @ ..]) => out.push((numbered(b"cv", *n), rest.first().copied().unwrap_or(1))),
                    ("styleset", l) => out.extend(l.iter().filter(|n| (1..=20).contains(*n)).map(|n| (numbered(b"ss", *n), 1))),
                    _ => {}
                }
            }
        }
        out
    }

    /// The colours for a value of `font-palette`; nothing if a font is to use
    /// its own.
    pub fn colors(&self, family: &str, value: &[Token], data: &[u8]) -> Option<Rc<[[u8; 4]]>> {
        let palettes = Palettes::read(data)?;
        self.resolve(family, value, &palettes).map(Into::into)
    }
    fn resolve(&self, family: &str, value: &[Token], of: &Palettes) -> Option<Vec<[u8; 4]>> {
        match trim(value) {
            [Token::Ident(k)] => match &**k {
                "normal" => None,
                "light" => of.usable(1).map(|p| of.colors(p)),
                "dark" => of.usable(2).map(|p| of.colors(p)),
                name => {
                    let known = |r: &&PaletteRule| *r.name == *name && r.families.iter().any(|f| **f == *family);
                    let rule = self.palettes.iter().rev().find(known)?;
                    let base = match rule.base {
                        BasePalette::Number(n) if (n as usize) < of.starts.len() => n as usize,
                        BasePalette::Number(_) => 0,
                        BasePalette::Light => of.usable(1).unwrap_or(0),
                        BasePalette::Dark => of.usable(2).unwrap_or(0),
                    };
                    let mut colors = of.colors(base);
                    for (i, c) in &rule.colors {
                        if let Some(at) = colors.get_mut(*i as usize) {
                            *at = [c.r, c.g, c.b, c.a];
                        }
                    }
                    Some(colors)
                }
            },
            [Token::Function(f), ..] if f.eq_ignore_ascii_case("palette-mix") => {
                let end = block_end(value, 0);
                let mut parts = split_commas(&value[1..end]);
                let space: Vec<Token> = if trim(parts[0]).first().is_some_and(|t| t.is_ident("in")) {
                    trim(parts.remove(0)).to_vec()
                } else {
                    vec![Token::Ident("in".into()), Token::Whitespace, Token::Ident("oklab".into())]
                };
                let count = parts.len();
                let mut mixed: Option<(Vec<[u8; 4]>, f32)> = None;
                for p in parts {
                    let p = trim(p);
                    let share = if let Some(Token::Percentage(p)) = p.last() { Some(*p) } else { None };
                    let p = if share.is_some() { trim(&p[..p.len() - 1]) } else { p };
                    let share = share.unwrap_or(100.0 / count as f32);
                    let colors = self.resolve(family, p, of).unwrap_or_else(|| of.colors(0));
                    mixed = Some(match mixed {
                        None => (colors, share),
                        Some((old, sum)) if sum + share <= 0.0 => (old, sum),
                        Some((old, sum)) => {
                            let part = share / (sum + share) * 100.0;
                            (old.iter().zip(&colors).map(|(a, b)| mix(&space, *a, *b, part)).collect(), sum + share)
                        }
                    });
                }
                mixed.map(|m| m.0)
            }
            _ => None,
        }
    }
}

fn numbered(prefix: &[u8; 2], n: u32) -> [u8; 4] {
    [prefix[0], prefix[1], b'0' + (n / 10) as u8, b'0' + (n % 10) as u8]
}

/// `color-mix()` with a percentage of the second colour.
fn mix(space: &[Token], a: [u8; 4], b: [u8; 4], part: f32) -> [u8; 4] {
    if a == b || part <= 0.0 {
        return a;
    }
    let hash = |c: [u8; 4]| Token::Hash(format!("{:02x}{:02x}{:02x}{:02x}", c[0], c[1], c[2], c[3]).into(), false);
    let mut t = vec![Token::Function("color-mix".into())];
    t.extend_from_slice(space);
    t.extend([Token::Comma, Token::Whitespace, hash(a), Token::Comma, Token::Whitespace, hash(b), Token::Whitespace, Token::Percentage(part), Token::CloseParen]);
    match Cursor::new(&t, Units::default()).color() {
        Some(Some(c)) => [c.r, c.g, c.b, c.a],
        _ => a,
    }
}

/// The `CPAL` table of a font.
struct Palettes<'a> {
    table: &'a [u8],
    count: usize,
    /// Where every palette starts in the list of colours.
    starts: Vec<usize>,
    records: usize,
    types: Vec<u32>,
}

fn u16_at(t: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_be_bytes(t.get(i..i + 2)?.try_into().ok()?) as usize)
}
fn u32_at(t: &[u8], i: usize) -> Option<usize> {
    Some(u32::from_be_bytes(t.get(i..i + 4)?.try_into().ok()?) as usize)
}

impl<'a> Palettes<'a> {
    fn read(data: &'a [u8]) -> Option<Self> {
        let face = ttf_parser::RawFace::parse(data, 0).ok()?;
        let table = face.table(ttf_parser::Tag::from_bytes(b"CPAL"))?;
        let (count, palettes) = (u16_at(table, 2)?, u16_at(table, 4)?);
        let starts: Option<Vec<usize>> = (0..palettes).map(|i| u16_at(table, 12 + 2 * i)).collect();
        let types = (u16_at(table, 0)? > 0).then(|| u32_at(table, 12 + 2 * palettes)).flatten().filter(|o| *o > 0);
        let types = types.map_or(Vec::new(), |o| (0..palettes).filter_map(|i| Some(u32_at(table, o + 4 * i)? as u32)).collect());
        Some(Palettes { table, count, starts: starts?, records: u32_at(table, 8)?, types })
    }
    /// The first palette that is meant for a light (1) or dark (2) background.
    fn usable(&self, flag: u32) -> Option<usize> {
        self.types.iter().position(|t| t & flag != 0)
    }
    fn colors(&self, palette: usize) -> Vec<[u8; 4]> {
        let start = self.starts.get(palette).copied().unwrap_or(0);
        let one = |i: usize| {
            let at = self.records + 4 * (start + i);
            let c = self.table.get(at..at + 4).unwrap_or(&[0, 0, 0, 255]);
            [c[2], c[1], c[0], c[3]]
        };
        (0..self.count).map(one).collect()
    }
}

/// A copy of a font in whose first palette every colour says which one it is.
pub fn numbered_colors(data: &[u8]) -> Option<Vec<u8>> {
    let p = Palettes::read(data)?;
    let table = p.table.as_ptr() as usize - data.as_ptr() as usize;
    let start = table + p.records + 4 * p.starts.first()?;
    let mut out = data.to_vec();
    for i in 0..p.count {
        out.get_mut(start + 4 * i..start + 4 * i + 4)?.copy_from_slice(&[COLOR, i as u8, (i >> 8) as u8, 255]);
    }
    Some(out)
}
/// The blue of numbered colours, and of what stands for the colour of the text.
const COLOR: u8 = 0xaa;
pub const TEXT: [u8; 4] = [255, 255, 0xbb, 255];

/// The colour that a numbered one stands for.
pub fn real_color([r, g, b, a]: [u8; 4], palette: &[[u8; 4]], text: Color) -> [u8; 4] {
    let c = match b {
        COLOR => palette.get((r as usize) << 8 | g as usize).copied().unwrap_or([0, 0, 0, 255]),
        _ => [text.r, text.g, text.b, text.a],
    };
    [c[0], c[1], c[2], (c[3] as u32 * a as u32 / 255) as u8]
}
