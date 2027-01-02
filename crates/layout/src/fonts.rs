//! Font selection, metrics and text shaping.
//!
//! Font files come from the system (via `fontdb`) and are shaped with
//! `rustybuzz`. Text is shaped one word at a time and cached.

use crate::fallback;
use crate::matching::{face_distance, Offer, Wish};
use crate::palette::{self, FontNames};
use rustium_css::fonts::{is_generic, FaceLook, Slant};
use rustium_css::style::{FontOptions, Kerning, Locale, SmallCaps, TextOrientation, TextStyle};
use rustium_css::tokenizer::Token;
use rustium_css::{FontSizes, FontUnits, QuickMap};
use rustium_css::Color;
use rustybuzz::ttf_parser::OutlineBuilder;
use rustybuzz::{ttf_parser, UnicodeBuffer};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::hash_map::DefaultHasher;
use rustium_dom::quick::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

/// Index into the list of loaded faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FaceId(pub u16);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub face: FaceId,
    pub id: u16,
    /// Offset from the start of the text, on the baseline (y grows downwards).
    pub x: f32,
    pub y: f32,
    /// Offset of the characters it stands for: in bytes in the shaped text,
    /// and once laid out in UTF-16 units in the node.
    pub at: u32,
    /// Font size in pixels, which small capitals reduce.
    pub size: f32,
    /// Stands upright in a vertical line: how far its origin is from the
    /// middle of the line, and from the start of its place there.
    pub upright: Option<(f32, f32)>,
    /// How much room it takes up along the line.
    pub advance: f32,
    /// Where that room starts, from its origin: after space that was cut off.
    pub lead: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapedText {
    pub glyphs: Vec<Glyph>,
    pub width: f32,
}

/// Whether a character only controls in which direction text goes.
pub(crate) fn is_control(c: char) -> bool {
    matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Whether a character stands upright in vertical lines among others that
/// lie on their side (UAX 50, with what turns only a little counted as such).
pub(crate) fn is_upright(c: char) -> bool {
    matches!(c as u32,
        0xa7 | 0xa9 | 0xae | 0xb1 | 0xbc..=0xbe | 0xd7 | 0xf7 | 0x2ea..=0x2eb | 0x1100..=0x11ff | 0x1401..=0x167f | 0x18b0..=0x18ff
        | 0x2016 | 0x2020..=0x2021 | 0x2030..=0x2031 | 0x203b..=0x203c | 0x2042 | 0x2047..=0x2049 | 0x2051 | 0x2065 | 0x20dd..=0x20e0
        | 0x20e2..=0x20e4 | 0x2100..=0x2101 | 0x2103..=0x2109 | 0x210f | 0x2113..=0x2114 | 0x2116..=0x2117 | 0x211e..=0x2123 | 0x2125
        | 0x2127 | 0x2129 | 0x212e | 0x2135..=0x213f | 0x2145..=0x214a | 0x214c..=0x214d | 0x214f..=0x2189 | 0x218c..=0x218f | 0x221e
        | 0x2234..=0x2235 | 0x2300..=0x2307 | 0x230c..=0x231f | 0x2324..=0x2328 | 0x232b | 0x237d..=0x239a | 0x23be..=0x23cd | 0x23cf
        | 0x23d1..=0x23db | 0x23e2..=0x2422 | 0x2424..=0x24ff | 0x25a0..=0x2619 | 0x2620..=0x2767 | 0x2776..=0x2793 | 0x2b12..=0x2b2f
        | 0x2b50..=0x2b59 | 0x2b97 | 0x2bb8..=0x2bd1 | 0x2bd3..=0x2beb | 0x2bf0..=0x2bff | 0x2e50..=0x2e51 | 0x2e80..=0x3007
        | 0x3012..=0x3013 | 0x3020..=0x302f | 0x3031..=0x309f | 0x30a1..=0x30fb | 0x30fd..=0xa4cf | 0xa960..=0xa97f | 0xac00..=0xd7ff
        | 0xe000..=0xfaff | 0xfe10..=0xfe1f | 0xfe30..=0xfe48 | 0xfe50..=0xfe57 | 0xfe5f..=0xfe62 | 0xfe67..=0xfe6f | 0xff01..=0xff07
        | 0xff0a..=0xff0c | 0xff0e..=0xff19 | 0xff1f..=0xff3a | 0xff3c | 0xff3e | 0xff40..=0xff5a | 0xffe0..=0xffe2 | 0xffe4..=0xffe7
        | 0xfff0..=0xfff8 | 0xfffc..=0xfffd | 0x13000..=0x1343f | 0x14400..=0x1467f | 0x16fe0..=0x18aff | 0x1b000..=0x1b2ff
        | 0x1d000..=0x1d1ff | 0x1d2e0..=0x1d37f | 0x1f000..=0x1f7ff | 0x1f900..=0x1faff | 0x20000..=0x3fffd)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    pub x_height: f32,
}

impl FontMetrics {
    pub fn normal_line_height(&self) -> f32 {
        self.ascent + self.descent + self.line_gap
    }
}

struct LoadedFace {
    face: rustybuzz::Face<'static>,
    upem: f32,
    /// Ascent, descent and line gap in font units.
    vertical: (f32, f32, f32),
    /// Code points the face may be used for; empty means all.
    ranges: Rc<[(u32, u32)]>,
    /// How large text is drawn, as a part of the font size.
    scale: f32,
    /// The same font with numbers for colours, if it has a palette.
    numbered: Option<rustybuzz::Face<'static>>,
    of: Instance,
}

/// A font a page brings with it, from an `@font-face` rule.
#[derive(Debug)]
pub struct WebFont {
    /// Lowercased.
    pub family: Rc<str>,
    pub offer: Offer,
    pub look: Rc<FaceLook>,
    pub ranges: Rc<[(u32, u32)]>,
    pub source: WebFontSource,
}

#[derive(Debug)]
pub enum WebFontSource {
    /// Unpacked font data, and an address that identifies it.
    Data(Rc<str>, Rc<[u8]>),
    Local(Rc<str>),
}

/// What sets instances of the same font file apart.
#[derive(Clone, PartialEq, Eq, Hash, Default)]
struct Instance {
    /// Positions on the font's variation axes, as the bits of an `f32`.
    axes: Vec<([u8; 4], u32)>,
    /// The family lacks a bold or italic face, so this one is altered.
    bold: bool,
    oblique: bool,
    /// Features that `@font-face` sets, and those with names.
    features: Vec<([u8; 4], u32)>,
    named: Vec<([u8; 4], u32)>,
    /// What replaces ascent, descent and line gap, and `size-adjust`.
    metrics: [Option<u32>; 3],
    scale: Option<u32>,
    /// What `font-size-adjust` makes equal, and to what part of the font size.
    adjust: Option<(Metric, u32)>,
    palette: Option<Rc<[[u8; 4]]>>,
}

/// A size that `font-size-adjust` can refer to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Metric {
    Ex,
    Cap,
    Ch,
    IcWidth,
    IcHeight,
}

/// The kind of face a style asks for.
struct Want<'a> {
    wish: Wish,
    size: f32,
    options: &'a FontOptions,
    /// Where the rest is, if there is anything special.
    style: Option<&'a TextStyle>,
    adjust: Option<(Metric, u32)>,
}

/// A variation axis: its tag and the ends of its range.
type Axis = ([u8; 4], f32, f32);

impl Want<'_> {
    fn plain(weight: f32, adjust: Option<(Metric, u32)>) -> Want<'static> {
        thread_local! {
            static DEFAULT: &'static FontOptions = Box::leak(Box::default());
        }
        let wish = Wish { weight, stretch: 100.0, slant: Slant::Oblique(0.0, 0.0) };
        Want { wish, size: 16.0, options: DEFAULT.with(|d| *d), style: None, adjust }
    }

    /// Settings for the axes a font has, within what its rule offers.
    fn settings(&self, axes: &[Axis], offer: &Offer, look: &FaceLook) -> Vec<([u8; 4], u32)> {
        let within = |v: f32, r: Option<(f32, f32)>| r.map_or(v, |(lo, hi)| v.clamp(lo, hi));
        let sized = !self.style.is_some_and(|s| s.raw_is("font-optical-sizing", "none"));
        let mut out = Vec::new();
        for &(tag, lo, hi) in axes {
            let chosen = self.options.variations.iter().chain(&look.variations).find(|v| v.0 == tag).map(|v| v.1);
            let v = chosen.or(match &tag {
                b"wght" => Some(within(self.wish.weight, offer.weight)),
                b"wdth" => Some(within(self.wish.stretch, offer.stretch)),
                b"opsz" if sized => Some(self.size),
                b"slnt" => match (self.wish.slant, offer.slant) {
                    // Angles go the other way there.
                    (_, Some(Slant::Italic)) => None,
                    (Slant::Oblique(a, _), Some(Slant::Oblique(lo, hi))) => Some(-a.clamp(lo, hi)),
                    (Slant::Oblique(a, _), None) => Some(-a),
                    (Slant::Italic, Some(Slant::Oblique(lo, hi))) => Some(-(14f32.clamp(lo, hi))),
                    (Slant::Italic, None) if axes.iter().any(|a| a.0 == *b"ital") => None,
                    (Slant::Italic, None) => Some(-14.0),
                },
                b"ital" => Some((self.wish.slant == Slant::Italic && !matches!(offer.slant, Some(Slant::Oblique(..)))) as u8 as f32),
                _ => None,
            });
            out.extend(v.map(|v| (tag, v.clamp(lo, hi.max(lo)).to_bits())));
        }
        out
    }

    /// Whether a face has to be made bold, or slanted, as it is not.
    fn synthesis(&self, axes: &[Axis], heaviest: f32, is_slanted: bool, offered: Option<Slant>) -> (bool, bool) {
        let is = |name, word| self.style.is_some_and(|s| s.raw_is(name, word));
        // An axis is of no use if the rule says that the face is upright.
        let upright = offered == Some(Slant::Oblique(0.0, 0.0));
        let has = |tag: &[u8; 4]| !upright && axes.iter().any(|a| a.0 == *tag);
        let slant = match self.wish.slant {
            Slant::Italic => !has(b"ital") && !is("font-synthesis-style", "oblique-only"),
            Slant::Oblique(a, _) => a != 0.0,
        };
        let bold = self.wish.weight >= 600.0 && heaviest < 600.0 && !is("font-synthesis-weight", "none");
        (bold, slant && !is_slanted && !has(b"slnt") && !is("font-synthesis-style", "none"))
    }
}

type KnownKey = (usize, (u32, u32), (u32, bool), u64, Locale);

#[derive(PartialEq, Eq, Hash)]
struct FamilyKey {
    families: Rc<[Rc<str>]>,
    weight: u32,
    italic: bool,
    extras: u64,
    size: u32,
    stretch: u32,
    variations: Vec<([u8; 4], u32)>,
    locale: Locale,
}

pub struct FontContext {
    db: fontdb::Database,
    /// Installed faces by lowercase family name.
    installed: HashMap<String, Vec<fontdb::ID>>,
    /// Faces by the other names they go by, read when first needed.
    other_names: OnceCell<OtherNames>,
    faces: Vec<LoadedFace>,
    by_db_id: HashMap<(fontdb::ID, Instance), FaceId>,
    by_url: HashMap<(Rc<str>, Instance), Option<FaceId>>,
    /// Whether text that is being shaped goes to the left, if that is known.
    to: Option<bool>,
    /// What the text being shaped joins to, before and after it.
    around: [Option<char>; 2],
    web_data: HashMap<Rc<str>, &'static [u8]>,
    web: Vec<Rc<WebFont>>,
    pub(crate) web_version: u64,
    names: Rc<FontNames>,
    /// The data of installed fonts that are in use, and fonts with numbers for colours.
    installed_data: HashMap<fontdb::ID, (&'static [u8], u32)>,
    numbered: HashMap<*const u8, Option<&'static [u8]>>,
    families: HashMap<FamilyKey, Rc<[FaceId]>>,
    /// The same by the address of the list of families, which is kept here.
    known: QuickMap<KnownKey, (Rc<[Rc<str>]>, Rc<[FaceId]>)>,
    fallback: HashMap<(char, bool, Locale, Option<(Metric, u32)>), Option<FaceId>>,
    shaped: HashMap<(FaceId, u32, u64, String), Rc<ShapedText>>,
    /// Glyphs that ideographs and syllables of the same shape were drawn with.
    square: HashSet<(FaceId, u16)>,
    /// The measures for formulas by font and size.
    pub(crate) math: HashMap<(FaceId, u32), Rc<crate::math::MathConstants>>,
}

/// Fonts tried when nothing in `font-family` covers a character.
const FALLBACK_FAMILIES: &[&str] = &[
    "Segoe UI",
    "Segoe UI Symbol",
    "Segoe UI Emoji",
    "Yu Gothic",
    "Microsoft YaHei",
    "Malgun Gothic",
    "Microsoft JhengHei",
    "Nirmala UI",
    "Leelawadee UI",
    "Ebrima",
    "Arial Unicode MS",
    "Noto Sans",
    "DejaVu Sans",
    "Noto Sans CJK SC",
    "Noto Emoji",
];

/// What the generic families stand for in languages with their own settings.
fn local_families(name: &str, locale: Locale) -> Option<&'static [&'static str]> {
    Some(match (locale, name) {
        (Locale::Japanese, "serif" | "sans-serif") => &["Yu Gothic"],
        (Locale::Japanese, "monospace") => &["MS Gothic"],
        (Locale::Korean, "serif" | "sans-serif" | "monospace" | "cursive") => &["Malgun Gothic"],
        (Locale::SimplifiedChinese, "serif") => &["SimSun"],
        (Locale::SimplifiedChinese, "sans-serif" | "cursive") => &["Microsoft YaHei"],
        (Locale::SimplifiedChinese, "monospace") => &["NSimSun"],
        (Locale::TraditionalChinese, "serif" | "sans-serif" | "monospace" | "cursive") => &["Microsoft JhengHei"],
        (Locale::Arabic | Locale::Urdu, "sans-serif") | (Locale::Urdu, "serif") => &["Segoe UI"],
        (Locale::Devanagari, "serif" | "sans-serif") => &["Nirmala UI"],
        (Locale::Arabic | Locale::Urdu | Locale::Greek, "monospace") => &["Courier New"],
        _ => return None,
    })
}

/// The fonts Chrome was seen to use for characters the page's fonts lack.
fn fallback_families(c: char, locale: Locale) -> &'static [&'static str] {
    if let 0x2e80..=0x30ff | 0x31f0..=0x9fff | 0xf900..=0xfaff | 0xff00..=0xffef | 0x20000..=0x3ffff = c as u32 {
        match locale {
            Locale::Japanese => return &["Yu Gothic", "Microsoft YaHei", "SimSun"],
            Locale::Korean => return &["Malgun Gothic", "Yu Gothic", "Microsoft YaHei", "SimSun"],
            Locale::SimplifiedChinese => return &["Microsoft YaHei", "Yu Gothic", "SimSun"],
            Locale::TraditionalChinese => return &["Microsoft JhengHei", "Microsoft YaHei", "SimSun"],
            _ => {}
        }
    }
    let c = c as u32;
    let at = fallback::RANGES.partition_point(|r| r.1 < c);
    match fallback::RANGES.get(at) {
        Some(&(first, _, font)) if first <= c => std::slice::from_ref(&fallback::FONTS[font as usize]),
        _ => &[],
    }
}

fn generic_families(name: &str, locale: Locale) -> Option<&'static [&'static str]> {
    let mut name = name.to_ascii_lowercase();
    if name == rustium_css::fonts::STANDARD {
        name = "serif".into();
    }
    if let Some(l) = local_families(&name, locale) {
        return Some(l);
    }
    Some(match name.as_str() {
        "serif" | "ui-serif" => &["Times New Roman", "Liberation Serif", "Noto Serif", "DejaVu Serif"],
        "sans-serif" | "ui-sans-serif" => &["Arial", "Liberation Sans", "Noto Sans", "DejaVu Sans"],
        "monospace" | "ui-monospace" => &["Consolas", "Courier New", "Liberation Mono", "DejaVu Sans Mono"],
        "system-ui" | "-apple-system" | "blinkmacsystemfont" | "ui-rounded" => &["Segoe UI", "Cantarell", "Noto Sans"],
        "cursive" => &["Comic Sans MS"],
        "fantasy" => &["Impact"],
        "emoji" => &["Segoe UI Emoji", "Noto Emoji"],
        "math" => &["Cambria Math"],
        // Metric-compatible substitutes for fonts Windows does not ship.
        "helvetica" => &["Helvetica", "Arial", "Liberation Sans"],
        "times" => &["Times", "Times New Roman", "Liberation Serif"],
        "courier" => &["Courier", "Courier New", "Liberation Mono"],
        _ => return None,
    })
}

impl Default for FontContext {
    fn default() -> Self {
        Self::new()
    }
}

/// Looks for the installed fonts on other threads, so that they are known by
/// the time a page needs them.
pub fn look_for_fonts() {
    std::thread::spawn(system_fonts);
}
/// What fonts there are. Each file is opened, which takes a while for hundreds.
fn system_fonts() -> &'static fontdb::Database {
    static ALL: std::sync::OnceLock<fontdb::Database> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        let mut db = fontdb::Database::new();
        if !cfg!(windows) {
            db.load_system_fonts();
            return db;
        }
        let root = std::env::var_os("SYSTEMROOT").unwrap_or_else(|| "C:\\Windows".into());
        let mut dirs = vec![std::path::Path::new(&root).join("Fonts")];
        if let Some(home) = std::env::var_os("USERPROFILE") {
            dirs.extend(["Local", "Roaming"].map(|d| std::path::Path::new(&home).join("AppData").join(d).join("Microsoft\\Windows\\Fonts")));
        }
        let files: Vec<_> = dirs.iter().filter_map(|d| std::fs::read_dir(d).ok()).flat_map(|d| d.flatten().map(|e| e.path())).collect();
        let part = files.len().div_ceil(8).max(1);
        std::thread::scope(|s| {
            let read = |files: &[std::path::PathBuf]| {
                let mut db = fontdb::Database::new();
                for f in files {
                    if f.is_dir() {
                        db.load_fonts_dir(f);
                    } else if f.extension().is_some_and(|e| ["ttf", "ttc", "otf", "otc"].iter().any(|k| e.eq_ignore_ascii_case(k))) {
                        let _ = db.load_font_file(f);
                    }
                }
                db
            };
            let all: Vec<_> = files.chunks(part).map(|f| s.spawn(move || read(f))).collect();
            for found in all.into_iter().filter_map(|t| t.join().ok()) {
                found.faces().for_each(|f| drop(db.push_face_info(f.clone())));
            }
        });
        db
    })
}

impl FontContext {
    pub fn new() -> Self {
        let mut db = system_fonts().clone();
        for f in rustium_gate::disk::fonts() {
            db.load_font_source(fontdb::Source::Binary(f.clone()));
        }
        let mut installed: HashMap<String, Vec<fontdb::ID>> = HashMap::default();
        for f in db.faces() {
            for (n, _) in &f.families {
                let list = installed.entry(n.to_lowercase()).or_default();
                if !list.contains(&f.id) {
                    list.push(f.id);
                }
            }
        }
        // "Arial Black" is also the black face of Arial.
        let named: Vec<_> = installed.iter().map(|(n, l)| (n.clone(), l.clone())).collect();
        for (name, faces) in named {
            if let Some(base) = base_family(&name) {
                installed.entry(base.into()).or_default().extend(faces);
            }
        }
        Self {
            db,
            installed,
            other_names: OnceCell::new(),
            faces: Vec::new(),
            by_db_id: HashMap::default(),
            by_url: HashMap::default(),
            math: HashMap::default(),
            to: None,
            around: [None; 2],
            web_data: HashMap::default(),
            web: Vec::new(),
            web_version: 0,
            names: Rc::default(),
            installed_data: HashMap::default(),
            numbered: HashMap::default(),
            families: HashMap::default(),
            known: QuickMap::default(),
            fallback: HashMap::default(),
            square: HashSet::default(),
            shaped: HashMap::default(),
        }
    }

    /// Sets the fonts of the page about to be laid out. `version` changes
    /// whenever the list does.
    pub fn set_web_fonts(&mut self, version: u64, fonts: &[Rc<WebFont>], names: &Rc<FontNames>) {
        if self.web_version != version {
            self.web_version = version;
            // Most pages have no fonts of their own and share these caches.
            if !(self.web.is_empty() && fonts.is_empty() && self.names.is_empty() && names.is_empty()) {
                self.families.clear();
                self.known.clear();
            }
            self.web = fonts.to_vec();
            self.names = names.clone();
        }
    }

    /// Whether a font with this name is installed, for `src: local()`.
    pub fn has_local(&self, name: &str) -> bool {
        self.local_face(name).is_some()
    }

    /// The installed faces: their PostScript and full names, family and style.
    pub fn local_fonts(&self) -> Vec<[String; 4]> {
        use ttf_parser::name_id::{FULL_NAME, SUBFAMILY, TYPOGRAPHIC_SUBFAMILY};
        let mut out: Vec<[String; 4]> = Vec::new();
        for f in self.db.faces() {
            let family = f.families.first().map(|f| f.0.clone()).unwrap_or_default();
            let (mut full, mut style) = (String::new(), String::new());
            self.db.with_face_data(f.id, |data, index| {
                let Ok(face) = ttf_parser::Face::parse(data, index) else { return };
                // The English names, which come with this number on Windows.
                let name = |id: u16| face.names().into_iter().filter(|n| n.name_id == id && n.language_id == 0x409).find_map(|n| n.to_string());
                full = name(FULL_NAME).unwrap_or_default();
                style = name(TYPOGRAPHIC_SUBFAMILY).or_else(|| name(SUBFAMILY)).unwrap_or_default();
            });
            if full.is_empty() {
                full = f.post_script_name.clone();
            }
            if style.is_empty() {
                style = "Regular".into();
            }
            out.push([f.post_script_name.clone(), full, family, style]);
        }
        out.sort();
        out.dedup_by(|a, b| a[0] == b[0]);
        out
    }
    /// The file of the installed face with a PostScript name.
    pub fn local_file(&self, name: &str) -> Option<Vec<u8>> {
        let id = self.db.faces().find(|f| f.post_script_name == name)?.id;
        self.db.with_face_data(id, |data, _| data.to_vec())
    }

    // Faces are kept for the life of the process, so font data is leaked
    // rather than threading a lifetime through every layout structure.
    fn add_face(
        &mut self,
        data: &'static [u8],
        index: u32,
        instance: Instance,
        ranges: Rc<[(u32, u32)]>,
        installed: bool,
    ) -> Option<FaceId> {
        let mut face = rustybuzz::Face::from_slice(data, index)?;
        if !instance.axes.is_empty() {
            let set = |a: &([u8; 4], u32)| rustybuzz::Variation {
                tag: ttf_parser::Tag::from_bytes(&a.0),
                value: f32::from_bits(a.1),
            };
            face.set_variations(&instance.axes.iter().map(set).collect::<Vec<_>>());
        }
        let upem = face.units_per_em() as f32;
        let (mut a, mut d, mut g) = vertical_metrics(&face, installed);
        let size_adjust = instance.scale.map_or(1.0, f32::from_bits);
        for (to, m) in [&mut a, &mut d, &mut g].into_iter().zip(instance.metrics) {
            *to = m.map_or(*to, |m| f32::from_bits(m) * upem);
        }
        let scale = match instance.adjust {
            Some((metric, to)) => match measure(&face, metric) {
                m if m > 0.0 => f32::from_bits(to) / m,
                _ => size_adjust,
            },
            None => size_adjust,
        };
        let numbered = instance.palette.as_ref().and_then(|_| {
            let data = *self.numbered.entry(data.as_ptr()).or_insert_with(|| Some(&*Box::leak(palette::numbered_colors(data)?.into_boxed_slice())));
            rustybuzz::Face::from_slice(data?, index)
        });
        let f = FaceId(u16::try_from(self.faces.len()).ok()?);
        self.faces.push(LoadedFace { face, upem, vertical: (a, d, g), ranges, scale, numbered, of: instance });
        Some(f)
    }

    /// The face with this full or PostScript name.
    fn local_face(&self, name: &str) -> Option<fontdb::ID> {
        let name = name.to_lowercase();
        self.other_names().full.get(&name).copied()
    }

    fn other_names(&self) -> &OtherNames {
        self.other_names.get_or_init(|| OtherNames::read(&self.db))
    }

    /// The installed face of a family that fits best.
    fn best_face(&mut self, family: &str, want: &Want) -> Option<fontdb::ID> {
        let name = family.to_lowercase();
        if !self.installed.contains_key(&name) {
            // Older names for a single face, such as "Segoe UI Light".
            let old = self.other_names().families.get(&name).cloned();
            let list = old.or_else(|| self.installed.get(base_family(&name)?).cloned());
            self.installed.insert(name.clone(), list.unwrap_or_default());
        }
        let score = |&id: &fontdb::ID| {
            let f = self.db.face(id)?;
            let (weight, stretch) = (f.weight.0 as f32, rustium_css::fonts::WIDTHS[f.stretch.to_number() as usize - 1].1);
            let slant = match f.style {
                fontdb::Style::Normal => Slant::Oblique(0.0, 0.0),
                fontdb::Style::Italic => Slant::Italic,
                fontdb::Style::Oblique => Slant::Oblique(14.0, 14.0),
            };
            let offer = Offer { weight: Some((weight, weight)), stretch: Some((stretch, stretch)), slant: Some(slant) };
            Some(face_distance(&want.wish, &offer))
        };
        self.installed[&name].iter().min_by_key(|id| score(id)).copied()
    }

    fn query(&mut self, family: &str, want: &Want) -> Option<FaceId> {
        let id = self.best_face(family, want)?;
        self.installed_face(id, want, &Offer::default(), &FaceLook::default(), family)
    }

    fn installed_face(&mut self, id: fontdb::ID, want: &Want, offer: &Offer, look: &FaceLook, family: &str) -> Option<FaceId> {
        let (found_weight, found_style) = self.db.face(id).map(|f| (f.weight.0, f.style))?;
        let mut axes = self.db.with_face_data(id, variation_axes).unwrap_or_default();
        // Windows lists the widths of installed fonts as families of their own.
        axes.retain(|a| a.0 != *b"wdth");
        let heaviest = axes.iter().find(|a| a.0 == *b"wght").map_or(found_weight as f32, |a| a.2);
        let (bold, oblique) = want.synthesis(&axes, heaviest, found_style != fontdb::Style::Normal, None);
        let mut instance = Instance { axes: want.settings(&axes, offer, look), bold, oblique, ..Default::default() };
        if want.style.is_some() || *look != FaceLook::default() || want.adjust.is_some() {
            let data = self.data_of(id)?.0;
            self.special(&mut instance, want, look, family, data);
        }
        if let Some(&f) = self.by_db_id.get(&(id, instance.clone())) {
            return Some(f);
        }
        let (data, index) = self.data_of(id)?;
        let f = self.add_face(data, index, instance.clone(), Rc::new([]), true)?;
        self.by_db_id.insert((id, instance), f);
        Some(f)
    }

    fn data_of(&mut self, id: fontdb::ID) -> Option<(&'static [u8], u32)> {
        if let Some(d) = self.installed_data.get(&id) {
            return Some(*d);
        }
        // SAFETY: the file is mapped, and only read. Windows does not let
        // others change it meanwhile; it stays mapped as long as we run.
        let (data, index) = unsafe { self.db.make_shared_face_data(id) }?;
        let data: (&'static [u8], u32) = ((**Box::leak(Box::new(data))).as_ref(), index);
        self.installed_data.insert(id, data);
        Some(data)
    }

    /// Fills in what few faces need.
    fn special(&self, to: &mut Instance, want: &Want, look: &FaceLook, family: &str, data: &[u8]) {
        to.features = look.features.clone();
        to.metrics = look.metrics.map(|m| m.map(f32::to_bits));
        to.scale = look.scale.map(f32::to_bits);
        to.adjust = want.adjust;
        let Some(s) = want.style else { return };
        let family = rustium_css::fonts::bare(family).to_ascii_lowercase();
        if let Some(v) = s.raw_value("font-variant-alternates") {
            to.named = self.names.features(&family, v);
        }
        if let Some(v) = s.raw_value("font-palette") {
            to.palette = self.names.colors(&family, v, data);
        }
    }

    /// The page's own faces for a family that fit best, one for each set of
    /// characters.
    fn web_faces(&mut self, family: &str, want: &Want) -> Vec<FaceId> {
        if is_generic(family) || self.web.is_empty() {
            return Vec::new();
        }
        let family = rustium_css::fonts::bare(family).to_ascii_lowercase();
        // Slanted faces only stand in for italic ones then if there is nothing else.
        let strict = want.wish.slant == Slant::Italic && want.style.is_some_and(|s| s.raw_is("font-synthesis-style", "oblique-only"));
        let fits = |f: &WebFont| !(strict && matches!(f.offer.slant, Some(Slant::Oblique(a, b)) if (a, b) != (0.0, 0.0)));
        let score = |f: &WebFont| (!fits(f), face_distance(&want.wish, &f.offer));
        let candidates: Vec<Rc<WebFont>> = self.web.iter().filter(|f| *f.family == *family).cloned().collect();
        let Some(best) = candidates.iter().map(|f| score(f)).min() else { return Vec::new() };
        let mut out = Vec::new();
        // Later rules win where several cover the same characters.
        for f in candidates.iter().rev().filter(|f| score(f) == best) {
            match &f.source {
                WebFontSource::Local(name) => {
                    out.extend(self.local_face(name).and_then(|id| self.installed_face(id, want, &f.offer, &f.look, &family)))
                }
                WebFontSource::Data(url, data) => {
                    let axes = variation_axes(data, 0);
                    let heaviest = f.offer.weight.map(|w| w.1).or(axes.iter().find(|a| a.0 == *b"wght").map(|a| a.2)).unwrap_or_else(|| own_weight(data));
                    let slanted = !matches!(f.offer.slant, None | Some(Slant::Oblique(0.0, 0.0)));
                    let (bold, oblique) = want.synthesis(&axes, heaviest, slanted, f.offer.slant);
                    let mut instance = Instance { axes: want.settings(&axes, &f.offer, &f.look), bold, oblique, ..Default::default() };
                    self.special(&mut instance, want, &f.look, &family, data);
                    let key = (url.clone(), instance);
                    let face = match self.by_url.get(&key) {
                        Some(f) => *f,
                        None => {
                            let data = *self
                                .web_data
                                .entry(url.clone())
                                .or_insert_with(|| Box::leak(data.to_vec().into_boxed_slice()));
                            let face = self.add_face(data, 0, key.1.clone(), f.ranges.clone(), false);
                            self.by_url.insert(key, face);
                            face
                        }
                    };
                    out.extend(face);
                }
            }
        }
        out
    }

    /// Faces for a `font-family` list, in priority order. Never empty unless
    /// the system has no usable fonts at all.
    fn faces_for(&mut self, s: &TextStyle) -> Rc<[FaceId]> {
        let options = &s.font_options;
        if !options.variations.is_empty() {
            return self.find_faces(s);
        }
        let sizes = (s.font_size.to_bits(), options.stretch.to_bits());
        let kind = (s.font_weight.to_bits(), s.italic);
        let key = (Rc::as_ptr(&s.font_family) as *const u8 as usize, sizes, kind, s.font_extras(), s.locale);
        if let Some(f) = self.known.get(&key) {
            return f.1.clone();
        }
        let out = self.find_faces(s);
        if self.known.len() > 2000 {
            self.known.clear();
        }
        self.known.insert(key, (s.font_family.clone(), out.clone()));
        out
    }

    fn find_faces(&mut self, s: &TextStyle) -> Rc<[FaceId]> {
        let options = &s.font_options;
        let key = FamilyKey {
            families: s.font_family.clone(),
            weight: s.font_weight.to_bits(),
            italic: s.italic,
            extras: s.font_extras(),
            size: s.font_size.to_bits(),
            stretch: options.stretch.to_bits(),
            variations: options.variations.iter().map(|v| (v.0, v.1.to_bits())).collect(),
            locale: s.locale,
        };
        if let Some(f) = self.families.get(&key) {
            return f.clone();
        }
        let wish = Wish { weight: s.font_weight, stretch: options.stretch, slant: s.slant() };
        let mut want = Want { wish, size: s.font_size, options, style: (key.extras != 0).then_some(s), adjust: None };
        let adjust = self.size_adjust(s, &want);
        want.adjust = adjust;
        let want = &want;
        let mut out = self.listed_faces(s, want);
        // The first font that has a space gives the sizes.
        if !out.iter().any(|&f| self.is_meant_for(f, ' ')) {
            let last_resort = ["Times New Roman", "Arial", "Liberation Serif", "Noto Sans", "DejaVu Sans"];
            out.extend(last_resort.iter().find_map(|n| self.query(n, want)));
        }
        if out.is_empty() {
            let any = self.db.faces().find_map(|f| f.families.first().map(|n| n.0.clone()));
            out.extend(any.and_then(|n| self.query(&n, want)));
        }
        out.dedup();
        let out: Rc<[FaceId]> = out.into();
        self.families.insert(key, out.clone());
        out
    }

    /// The value of `font-size-adjust`.
    fn size_adjust(&mut self, s: &TextStyle, want: &Want) -> Option<(Metric, u32)> {
        let v = s.raw_value("font-size-adjust")?;
        let word = |w: &str| v.iter().any(|t| t.is_ident(w));
        let metric = match () {
            _ if word("none") => return None,
            _ if word("cap-height") => Metric::Cap,
            _ if word("ch-width") => Metric::Ch,
            _ if word("ic-width") => Metric::IcWidth,
            _ if word("ic-height") => Metric::IcHeight,
            _ => Metric::Ex,
        };
        let to = match v.last() {
            Some(Token::Number(n)) => *n,
            _ => {
                let faces = self.listed_faces(s, want);
                let f = *faces.iter().find(|&&f| self.is_meant_for(f, ' '))?;
                let l = &self.faces[f.0 as usize];
                measure(&l.face, metric) * l.scale
            }
        };
        Some((metric, to.to_bits()))
    }

    /// The faces that the style names.
    fn listed_faces(&mut self, s: &TextStyle, want: &Want) -> Vec<FaceId> {
        let mut out = Vec::new();
        for name in s.font_family.iter() {
            let web = self.web_faces(name, want);
            if !web.is_empty() {
                out.extend(web);
                continue;
            }
            // A name in quotes is never a generic one.
            let bare = rustium_css::fonts::bare(name);
            match generic_families(name, s.locale) {
                _ if bare.len() < name.len() => out.extend(self.query(bare, want)),
                Some(g) => out.extend(g.iter().find_map(|n| self.query(n, want))),
                None => out.extend(self.query(name, want)),
            }
        }
        out
    }

    /// Whether a face may be used for a character, which it may still lack.
    fn is_meant_for(&self, f: FaceId, c: char) -> bool {
        let ranges = &self.faces[f.0 as usize].ranges;
        ranges.is_empty() || ranges.iter().any(|r| (r.0..=r.1).contains(&(c as u32)))
    }
    fn is_color(&self, f: FaceId) -> bool {
        let t = self.faces[f.0 as usize].face.tables();
        t.colr.is_some() || t.cbdt.is_some() || t.sbix.is_some() || t.svg.is_some()
    }

    pub fn covers(&self, f: FaceId, c: char) -> bool {
        self.is_meant_for(f, c) && self.faces[f.0 as usize].face.glyph_index(c).is_some()
    }

    fn face_for_char(&mut self, faces: &[FaceId], c: char, bold: bool, locale: Locale) -> Option<FaceId> {
        if let Some(&f) = faces.iter().find(|&&f| self.covers(f, c)) {
            return Some(f);
        }
        let adjust = faces.first().and_then(|f| self.faces[f.0 as usize].of.adjust);
        if let Some(&f) = self.fallback.get(&(c, bold, locale, adjust)) {
            return f;
        }
        // Private characters mean nothing in another font.
        if matches!(c as u32, 0xe000..=0xf8ff) {
            return None;
        }
        let want = Want::plain(if bold { 700.0 } else { 400.0 }, adjust);
        let mut found = None;
        for name in fallback_families(c, locale).iter().chain(FALLBACK_FAMILIES) {
            if let Some(f) = self.query(name, &want).filter(|&f| self.covers(f, c)) {
                found = Some(f);
                break;
            }
        }
        self.fallback.insert((c, bold, locale, adjust), found);
        found
    }

    pub fn primary_face(&mut self, s: &TextStyle) -> Option<FaceId> {
        let faces = self.faces_for(s);
        faces.iter().find(|&&f| self.is_meant_for(f, ' ')).or(faces.first()).copied()
    }

    /// Where the hanging and the ideographic baseline are above the usual one,
    /// if the font says so.
    pub fn baselines(&mut self, s: &TextStyle) -> (Option<f32>, Option<f32>) {
        let Some(f) = self.primary_face(s) else { return (None, None) };
        let (face, k) = self.math_face(f, s.font_size);
        let Some(t) = face.raw_face().table(ttf_parser::Tag::from_bytes(b"BASE")) else { return (None, None) };
        let at = |i: usize| t.get(i..i + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as usize);
        let find = |tag: &[u8; 4]| -> Option<f32> {
            let axis = at(4).filter(|&o| o != 0)?;
            let (tags, scripts) = (axis + at(axis)?, axis + at(axis + 2)?);
            let i = (0..at(tags)?).position(|i| t.get(tags + 2 + i * 4..tags + 6 + i * 4) == Some(tag))?;
            let records = (0..at(scripts)?).map(|i| scripts + 2 + i * 6);
            let one = records.clone().find(|&r| matches!(t.get(r..r + 4), Some(b"DFLT" | b"latn"))).or(records.clone().next())?;
            let script = scripts + at(one + 4)?;
            let values = script + at(script)?;
            let coord = values + at(values + 4 + i * 2)?;
            Some(at(coord + 2)? as u16 as i16 as f32 * k)
        };
        (find(b"hang"), find(b"ideo"))
    }

    pub fn metrics(&mut self, s: &TextStyle) -> FontMetrics {
        let Some(f) = self.primary_face(s) else {
            let z = s.font_size;
            return FontMetrics { ascent: z * 0.8, descent: z * 0.2, line_gap: 0.0, x_height: z * 0.5 };
        };
        self.face_metrics(f, s.font_size)
    }

    pub fn face_metrics(&self, f: FaceId, size: f32) -> FontMetrics {
        let l = &self.faces[f.0 as usize];
        let size = font_unit(size) * l.scale;
        let k = size / l.upem;
        // Rounding keeps line boxes on whole pixels.
        let (ascent, descent, gap) = l.vertical;
        FontMetrics {
            ascent: (ascent * k).round(),
            descent: (descent * k).round(),
            line_gap: (gap * k).round(),
            x_height: l
                .face
                .x_height()
                .filter(|h| *h > 0)
                .or_else(|| Some(l.face.glyph_bounding_box(l.face.glyph_index('x')?)?.y_max))
                .map_or(size * 0.5, |x| x as f32 * k),
        }
    }

    /// How much of the font size is above the baseline and below it. This is
    /// what annotations keep clear of.
    pub fn em_box(&mut self, s: &TextStyle) -> (f32, f32) {
        let m = self.metrics(s);
        let Some(f) = self.primary_face(s) else { return (m.ascent, m.descent) };
        let l = &self.faces[f.0 as usize];
        let size = font_unit(s.font_size) * l.scale;
        let typo = l.face.tables().os2.map(|o| (o.typographic_ascender() as f32, -o.typographic_descender() as f32));
        let (a, d) = typo.filter(|t| t.0 + t.1 > 0.0).unwrap_or((l.face.ascender() as f32, -l.face.descender() as f32));
        if a + d <= 0.0 {
            return (m.ascent, m.descent);
        }
        (m.ascent.min((a / (a + d) * size).ceil()), m.descent.min((d / (a + d) * size).ceil()))
    }

    /// How far below the baseline the font wants underlines, and how thick.
    pub fn underline(&mut self, s: &TextStyle) -> Option<(f32, f32)> {
        let f = self.primary_face(s)?;
        let l = &self.faces[f.0 as usize];
        let m = l.face.underline_metrics()?;
        let k = s.font_size * l.scale / l.upem;
        Some((-m.position as f32 * k, m.thickness as f32 * k))
    }

    /// How tall capital letters are.
    pub fn cap_height(&mut self, s: &TextStyle) -> f32 {
        self.unit_sizes(s).cap
    }

    /// The sizes that font-relative CSS units stand for.
    /// A font, and how large its units are.
    pub(crate) fn math_face(&self, f: FaceId, size: f32) -> (&rustybuzz::Face<'static>, f32) {
        let l = &self.faces[f.0 as usize];
        (&l.face, font_unit(size) * l.scale / l.upem)
    }
    pub(crate) fn unit_sizes(&mut self, s: &TextStyle) -> FontSizes {
        let mut out = FontSizes::fallback(s.font_size);
        let Some(f) = self.primary_face(s) else { return out };
        let m = self.face_metrics(f, s.font_size);
        (out.ex, out.line) = (m.x_height, m.normal_line_height());
        out.cap = m.ascent;
        let l = &self.faces[f.0 as usize];
        let k = s.font_size * l.scale / l.upem;
        let advance = |c| Some(l.face.glyph_hor_advance(l.face.glyph_index(c)?)? as f32 * k);
        out.ch = advance('0').unwrap_or(out.ch);
        out.ic = advance('\u{6c34}').unwrap_or(out.ic);
        let upright = s.is_upright();
        let known = [l.face.glyph_index('0'), l.face.glyph_index('\u{6c34}')].map(|g| g.is_some());
        if let Some(h) = l.face.capital_height().filter(|h| *h > 0) {
            out.cap = h as f32 * k;
        }
        // Characters that stand on top of each other advance by their height.
        if known[0] && upright {
            out.ch = self.shape_word("0", f, (s.font_size, true), true, s).width;
        }
        if known[1] && s.is_central() {
            out.ic = self.shape_word("\u{6c34}", f, (s.font_size, true), true, s).width;
        }
        out
    }

    /// The ascent before rounding.
    pub fn exact_ascent(&mut self, s: &TextStyle) -> f32 {
        let Some(f) = self.primary_face(s) else { return s.font_size * 0.8 };
        let l = &self.faces[f.0 as usize];
        l.vertical.0 * s.font_size * l.scale / l.upem
    }

    /// Average and maximum character widths, which size text fields.
    pub fn char_widths(&mut self, s: &TextStyle) -> (f32, f32) {
        let Some(f) = self.primary_face(s) else { return (s.font_size * 0.5, s.font_size) };
        let l = &self.faces[f.0 as usize];
        let k = s.font_size * l.scale / l.upem;
        let x = l.face.glyph_index('x').and_then(|g| l.face.glyph_hor_advance(g)).unwrap_or(0) as f32 * k;
        let bbox = l.face.global_bounding_box();
        (x, (bbox.width() as f32 * k).round())
    }

    /// Shapes text that contains no line breaks.
    /// Shapes text in one direction, or in that which the text suggests.
    pub fn shape_run_to(&mut self, text: &str, s: &TextStyle, rtl: Option<bool>) -> ShapedText {
        self.to = rtl;
        let out = self.shape(text, s);
        self.to = None;
        out
    }

    /// Shapes a part of a word, whose letters have the forms they have in it.
    pub fn shape_within(&mut self, text: &str, around: [Option<char>; 2], s: &TextStyle, rtl: Option<bool>) -> ShapedText {
        self.around = around;
        let out = self.shape_run_to(text, s, rtl);
        self.around = [None; 2];
        out
    }

    pub fn shape(&mut self, text: &str, s: &TextStyle) -> ShapedText {
        let mut out = ShapedText::default();
        let caps = s.font_options.small_caps;
        if caps == SmallCaps::None {
            self.shape_sized(text, s, s.font_size, &mut out);
            return out;
        }
        let face = self.primary_face(s);
        let has = caps.features().last().is_some_and(|tag| face.is_some_and(|f| self.has_feature(f, tag)));
        let plain = caps == SmallCaps::Titling || s.raw_is("font-synthesis-small-caps", "none");
        if plain || has {
            // The font has small capitals of its own.
            self.shape_sized(text, s, s.font_size, &mut out);
            return out;
        }
        // Runs of letters that become small capitals, and everything else.
        let (lower, upper) = (caps != SmallCaps::Unicase, !matches!(caps, SmallCaps::Lower | SmallCaps::Petite));
        let is_small = |c: char| lower && c.is_lowercase() || upper && c.is_uppercase();
        let mut from = 0;
        while from < text.len() {
            let small = text[from..].starts_with(is_small);
            let end = text[from..].find(|c| is_small(c) != small).map_or(text.len(), |i| from + i);
            let first = out.glyphs.len();
            if !small {
                self.shape_sized(&text[from..end], s, s.font_size, &mut out);
                out.glyphs[first..].iter_mut().for_each(|g| g.at += from as u32);
            } else {
                // Offsets refer to the text before capitalisation.
                let (mut upper, mut origin) = (String::new(), Vec::new());
                for (i, c) in text[from..end].char_indices() {
                    upper.extend(c.to_uppercase());
                    origin.resize(upper.len(), (from + i) as u32);
                }
                self.shape_sized(&upper, s, s.font_size * 0.7, &mut out);
                out.glyphs[first..].iter_mut().for_each(|g| g.at = origin[g.at as usize]);
            }
            from = end;
        }
        out
    }

    /// Whether the font of a style has a feature.
    pub(crate) fn offers(&mut self, s: &TextStyle, tag: &[u8; 4]) -> bool {
        self.primary_face(s).is_some_and(|f| self.has_feature(f, tag))
    }
    fn has_feature(&self, f: FaceId, tag: &[u8; 4]) -> bool {
        let tag = ttf_parser::Tag::from_bytes(tag);
        self.faces[f.0 as usize].face.tables().gsub.is_some_and(|g| g.features.find(tag).is_some())
    }

    /// Whether a font says how punctuation can go without the space in it.
    pub fn has_half_forms(&self, f: FaceId, upright: bool) -> bool {
        let tag = ttf_parser::Tag::from_bytes(if upright { b"vhal" } else { b"halt" });
        self.faces[f.0 as usize].face.tables().gpos.is_some_and(|g| g.features.find(tag).is_some())
    }

    fn shape_sized(&mut self, text: &str, s: &TextStyle, size: f32, out: &mut ShapedText) {
        if s.is_central() {
            // Runs of characters that stand upright, and those that lie.
            let all = s.text_orientation == TextOrientation::Upright;
            let mut from = 0;
            let mut last = None;
            for (at, c) in text.char_indices() {
                let sticky = matches!(c, '\u{300}'..='\u{36f}' | '\u{200c}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}');
                // Mongolian is written from the top down as it is.
                let now = last.filter(|_| sticky).unwrap_or(all && !matches!(c, '\u{1800}'..='\u{18af}') || is_upright(c));
                if let Some(l) = last.filter(|&l| l != now) {
                    self.shape_part(&text[from..at], s, size, l, from, out);
                    from = at;
                }
                last = Some(now);
            }
            if let Some(l) = last {
                self.shape_part(&text[from..], s, size, l, from, out);
            }
            return;
        }
        self.shape_part(text, s, size, false, 0, out);
    }

    /// Shapes text of one orientation that starts at `offset`.
    fn shape_part(&mut self, text: &str, s: &TextStyle, size: f32, upright: bool, offset: usize, out: &mut ShapedText) {
        let faces = self.faces_for(s);
        let bold = s.font_weight >= 600.0;
        let mut run = String::new();
        let mut run_face: Option<FaceId> = None;
        let mut start = 0;
        let mut joined = false;
        for (at, c) in text.char_indices() {
            // Joiners and variation selectors stay with the current run.
            let sticky = matches!(c, '\u{200b}' | '\u{2060}' | '\u{feff}' | '\u{200c}' | '\u{200d}' | '\u{ad}' | '\u{fe00}'..='\u{fe0f}') || is_control(c);
            let face = match run_face {
                Some(f) if sticky => Some(f),
                Some(f) if c == ' ' => faces.iter().copied().find(|&f| self.covers(f, c)).or(Some(f)),
                // Parts of one emoji.
                Some(f) if (joined || matches!(c, '\u{1f3fb}'..='\u{1f3ff}' | '\u{20e3}')) && self.covers(f, c) => Some(f),
                _ if !c.is_ascii_alphabetic() && let Some(color) = presentation(c, &text[at + c.len_utf8()..], s) => {
                    let listed = faces.iter().copied().find(|&f| self.covers(f, c) && self.is_color(f) == color);
                    let other = if color { "Segoe UI Emoji" } else { "Segoe UI Symbol" };
                    listed
                        .or_else(|| self.query(other, &Want::plain(400.0, None)).filter(|&f| self.covers(f, c)))
                        .or_else(|| self.face_for_char(&faces, c, bold, s.locale))
                }
                _ => self.face_for_char(&faces, c, bold, s.locale).or(faces.first().copied()),
            };
            if face != run_face && !run.is_empty() {
                self.shape_run(&run, run_face, s, (size, upright), out, offset + start);
                run.clear();
                start = at;
            }
            run_face = face;
            joined = c == '\u{200d}';
            run.push(c);
        }
        if !run.is_empty() {
            self.shape_run(&run, run_face, s, (size, upright), out, offset + start);
        }
    }

    fn shape_run(
        &mut self,
        text: &str,
        face: Option<FaceId>,
        s: &TextStyle,
        (size, upright): (f32, bool),
        out: &mut ShapedText,
        start: usize,
    ) {
        let Some(face) = face else { return };
        let (letters, words) = (s.letter_spacing.resolve(s.font_size), s.word_spacing.resolve(s.font_size));
        let spaced = letters != 0.0;
        let shaped = self.shape_word(text, face, (size, upright), !spaced, s);
        let base = out.width;
        if self.to == Some(true) && !out.glyphs.is_empty() {
            // Text that goes to the left continues there.
            let mut run = ShapedText::default();
            let old = std::mem::take(out);
            self.shape_run(text, Some(face), s, (size, upright), &mut run, start);
            let by = run.width;
            run.glyphs.extend(old.glyphs.into_iter().map(|g| Glyph { x: g.x + by, ..g }));
            run.width += old.width;
            *out = run;
            return;
        }
        if !spaced && words == 0.0 {
            out.glyphs.extend(shaped.glyphs.iter().map(|g| Glyph { x: g.x + base, at: g.at + start as u32, ..*g }));
            out.width += shaped.width;
            return;
        }
        // Every cluster is followed by a gap.
        let mut extra = 0.0;
        let gap = |p: u32| match text[p as usize..].chars().next() {
            Some(' ' | '\u{a0}') => letters + words,
            // Letters that are joined stay so.
            Some(c) if is_joining(c) => 0.0,
            _ => letters,
        };
        let mut previous = None;
        // Characters that cannot be seen get none.
        let unseen = |at: u32| text[at as usize..].starts_with(|c| matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}'));
        for g in shaped.glyphs.iter().filter(|g| !unseen(g.at)) {
            if let Some(p) = previous.filter(|&p| p != g.at) {
                extra += gap(p);
            }
            previous = Some(g.at);
            out.glyphs.push(Glyph { x: g.x + base + extra, at: g.at + start as u32, advance: g.advance + gap(g.at), ..*g });
        }
        if let Some(p) = previous {
            extra += gap(p);
        }
        out.width += shaped.width + extra;
    }

    /// How much closer two characters are than their widths suggest.
    pub fn kerning(&mut self, a: char, b: char, s: &TextStyle, rtl: Option<bool>) -> f32 {
        let mut buf = [0; 4];
        let alone = self.shape_run_to(a.encode_utf8(&mut buf), s, rtl).width + self.shape_run_to(b.encode_utf8(&mut buf), s, rtl).width;
        self.shape_run_to(&String::from_iter([a, b]), s, rtl).width - alone
    }

    fn shape_word(
        &mut self,
        text: &str,
        face: FaceId,
        (size, upright): (f32, bool),
        ligatures: bool,
        s: &TextStyle,
    ) -> Rc<ShapedText> {
        let size = font_unit(size) * self.faces[face.0 as usize].scale;
        let features = features(&s.font_options, &self.faces[face.0 as usize].of, ligatures, upright);
        let language = language(s);
        let mut hash = DefaultHasher::new();
        features.iter().for_each(|f| (f.tag.0, f.value).hash(&mut hash));
        (upright, self.to, self.around, &language).hash(&mut hash);
        let key = (face, size.to_bits(), hash.finish(), text.to_string());
        if let Some(s) = self.shaped.get(&key) {
            return s.clone();
        }
        let l = &self.faces[face.0 as usize];
        let k = size / l.upem;
        let mut buf = UnicodeBuffer::new();
        buf.push_str(text);
        for (i, c) in self.around.iter().enumerate() {
            let mut bytes = [0; 4];
            if let Some(c) = c {
                let c = c.encode_utf8(&mut bytes);
                if i == 0 { buf.set_pre_context(c) } else { buf.set_post_context(c) }
            }
        }
        buf.guess_segment_properties();
        if let Some(rtl) = self.to {
            buf.set_direction(if rtl { rustybuzz::Direction::RightToLeft } else { rustybuzz::Direction::LeftToRight });
        }
        if upright {
            buf.set_direction(rustybuzz::Direction::TopToBottom);
        }
        if let Some(l) = language.and_then(|l| l.parse().ok()) {
            buf.set_language(l);
        }
        let shaped = rustybuzz::shape(&l.face, &features, buf);
        let mut out = ShapedText::default();
        let mut x = 0;
        for (i, p) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
            out.glyphs.push(Glyph {
                face,
                id: i.glyph_id as u16,
                x: if upright { x } else { x + p.x_offset } as f32 * k,
                y: if upright { 0.0 } else { -p.y_offset as f32 * k },
                at: i.cluster,
                size,
                lead: 0.0,
                upright: upright.then(|| (p.x_offset as f32 * k, -p.y_offset as f32 * k)),
                advance: if upright { -p.y_advance } else { p.x_advance } as f32 * k,
            });
            x += if upright { -p.y_advance } else { p.x_advance };
        }
        let is_square = |c: char| matches!(c as u32, 0x2e80..=0x9fff | 0xac00..=0xd7ff | 0xf900..=0xfaff | 0xff00..=0xffef | 0x20000..=0x3fffd);
        if text.contains(is_square) {
            let own = out.glyphs.iter().filter(|g| text[g.at as usize..].starts_with(is_square));
            self.square.extend(own.map(|g| (face, g.id)));
        }
        out.width = x as f32 * k;
        // A simple bound; word shapes are cheap to recompute.
        if self.shaped.len() > 100_000 {
            self.shaped.clear();
        }
        let out = Rc::new(out);
        self.shaped.insert(key, out.clone());
        out
    }

    /// Whether a glyph that was shaped stands for an ideograph or the like.
    pub fn is_ideograph(&self, face: FaceId, glyph: u16) -> bool {
        self.square.contains(&(face, glyph))
    }

    pub fn units_per_em(&self, face: FaceId) -> f32 {
        self.faces[face.0 as usize].upem
    }

    /// The coloured glyphs that a glyph consists of, from the bottom up, if it
    /// is not simply filled with the colour of the text.
    pub fn color_layers(&self, face: FaceId, glyph: u16, text: Color) -> Option<Vec<ColorLayer>> {
        let l = &self.faces[face.0 as usize];
        let id = ttf_parser::GlyphId(glyph);
        if !l.face.is_color_glyph(id) {
            return None;
        }
        let own = text;
        let [r, g, b, a] = if l.numbered.is_some() { palette::TEXT } else { [text.r, text.g, text.b, text.a] };
        let text = ttf_parser::RgbaColor::new(r, g, b, a);
        let colors = l.numbered.as_ref().and(l.of.palette.as_ref()).map(|p| (&p[..], own));
        let mut p = Layers { colors, glyph: None, spaces: vec![[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]], out: Vec::new() };
        l.numbered.as_ref().unwrap_or(&l.face).paint_color_glyph(id, 0, text, &mut p)?;
        Some(p.out)
    }

    /// Feeds a glyph outline to `builder` in font units (y up). Returns the
    /// scale from font units to pixels at the given size.
    pub fn outline(&self, face: FaceId, glyph: u16, size: f32, builder: &mut dyn OutlineBuilder) -> f32 {
        let l = &self.faces[face.0 as usize];
        let id = ttf_parser::GlyphId(glyph);
        if !l.of.bold && !l.of.oblique {
            l.face.outline_glyph(id, builder);
            return size / l.upem;
        }
        // Slanted by 20 degrees; thickened by drawing the outline twice.
        let slant = if l.of.oblique { 0.36 } else { 0.0 };
        let half = if l.of.bold { l.upem / 60.0 } else { 0.0 };
        l.face.outline_glyph(id, &mut Altered { inner: builder, slant, dx: -half });
        if l.of.bold {
            l.face.outline_glyph(id, &mut Altered { inner: builder, slant, dx: half });
        }
        size / l.upem
    }
}

/// A glyph filled with one colour, as a part of another.
pub struct ColorLayer {
    pub glyph: u16,
    pub color: Color,
    /// Applies to font units.
    pub transform: [f32; 6],
}

struct Layers<'a> {
    /// The palette, if colours are numbers, and the colour of the text.
    colors: Option<(&'a [[u8; 4]], Color)>,
    glyph: Option<(u16, [f32; 6])>,
    spaces: Vec<[f32; 6]>,
    out: Vec<ColorLayer>,
}

impl ttf_parser::colr::Painter<'_> for Layers<'_> {
    fn outline_glyph(&mut self, id: ttf_parser::GlyphId) {
        self.glyph = self.spaces.last().map(|&s| (id.0, s));
    }
    fn paint(&mut self, paint: ttf_parser::colr::Paint) {
        use ttf_parser::colr::Paint;
        let real = |c: ttf_parser::RgbaColor| {
            let c = [c.red, c.green, c.blue, c.alpha];
            self.colors.map_or(c, |(p, text)| palette::real_color(c, p, text))
        };
        let mean = |stops: &mut dyn Iterator<Item = ttf_parser::colr::ColorStop>| {
            let (mut sum, mut n) = ([0u32; 4], 0);
            for s in stops {
                real(s.color).iter().zip(&mut sum).for_each(|(&v, t)| *t += v as u32);
                n += 1;
            }
            sum.map(|v| (v / n.max(1)) as u8)
        };
        // Gradients become their average.
        let [r, g, b, a] = match &paint {
            Paint::Solid(c) => real(*c),
            Paint::LinearGradient(l) => mean(&mut l.stops(0, &[])),
            Paint::RadialGradient(l) => mean(&mut l.stops(0, &[])),
            Paint::SweepGradient(l) => mean(&mut l.stops(0, &[])),
        };
        if let Some((glyph, transform)) = self.glyph {
            self.out.push(ColorLayer { glyph, color: Color::rgba(r, g, b, a), transform });
        }
    }
    fn push_clip(&mut self) {}
    fn push_clip_box(&mut self, _: ttf_parser::colr::ClipBox) {}
    fn pop_clip(&mut self) {}
    fn push_layer(&mut self, _: ttf_parser::colr::CompositeMode) {}
    fn pop_layer(&mut self) {}
    fn push_transform(&mut self, t: ttf_parser::Transform) {
        let [a, b, c, d, e, f] = self.spaces[self.spaces.len() - 1];
        self.spaces.push([
            a * t.a + c * t.b,
            b * t.a + d * t.b,
            a * t.c + c * t.d,
            b * t.c + d * t.d,
            a * t.e + c * t.f + e,
            b * t.e + d * t.f + f,
        ]);
    }
    fn pop_transform(&mut self) {
        if self.spaces.len() > 1 {
            self.spaces.pop();
        }
    }
}

/// Names of installed faces other than their family's.
struct OtherNames {
    /// Families from before a family could have more than four faces.
    families: HashMap<String, Vec<fontdb::ID>>,
    full: HashMap<String, fontdb::ID>,
}

impl OtherNames {
    fn read(db: &fontdb::Database) -> Self {
        use ttf_parser::name_id::{FAMILY, FULL_NAME};
        let mut out = OtherNames { families: HashMap::default(), full: HashMap::default() };
        for f in db.faces() {
            out.full.entry(f.post_script_name.to_lowercase()).or_insert(f.id);
            db.with_face_data(f.id, |data, index| {
                let Ok(face) = ttf_parser::Face::parse(data, index) else { return };
                for n in face.names() {
                    let Some(text) = n.to_string().filter(|_| matches!(n.name_id, FAMILY | FULL_NAME)) else { continue };
                    let text = text.to_lowercase();
                    if n.name_id == FULL_NAME {
                        out.full.entry(text).or_insert(f.id);
                        continue;
                    }
                    let list = out.families.entry(text).or_default();
                    if !list.contains(&f.id) {
                        list.push(f.id);
                    }
                }
            });
        }
        out
    }
}

/// A family name without the words that describe one face of the family.
fn base_family(name: &str) -> Option<&str> {
    const STYLES: &[&str] = &[
        "thin", "hairline", "extralight", "ultralight", "light", "semilight", "demilight", "regular", "medium",
        "semibold", "demibold", "demi", "bold", "extrabold", "ultrabold", "black", "heavy", "condensed", "narrow",
        "semicondensed", "extracondensed", "compressed", "expanded", "semiexpanded", "extended", "italic", "oblique",
    ];
    let mut base = name;
    while let Some((rest, word)) = base.rsplit_once(' ') {
        if !STYLES.contains(&word) {
            break;
        }
        base = rest;
    }
    (base != name).then_some(base)
}

/// Installed fonts use the metrics Windows gives them; web fonts have the
/// same ones everywhere.
fn vertical_metrics(face: &ttf_parser::Face, installed: bool) -> (f32, f32, f32) {
    let (a, d, g) = (face.ascender() as f32, -face.descender() as f32, face.line_gap() as f32);
    if installed {
        if let Some(o) = face.tables().os2 {
            // Windows heeds USE_TYPO_METRICS whatever the table's version.
            let selection = face.raw_face().table(ttf_parser::Tag::from_bytes(b"OS/2")).and_then(|t| t.get(63));
            if selection.is_some_and(|b| b & 0x80 != 0) {
                let (a, d, g) = (o.typographic_ascender(), o.typographic_descender(), o.typographic_line_gap());
                return (a as f32, -d as f32, (g as f32).max(0.0));
            }
            let (wa, wd) = (o.windows_ascender() as f32, -o.windows_descender() as f32);
            if wa + wd > 0.0 {
                return (wa, wd, (a + d + g - wa - wd).max(0.0));
            }
        }
    }
    (a, d, g.max(0.0))
}

/// Chrome uses fonts at sizes cut to hundredths of a pixel.
fn font_unit(size: f32) -> f32 {
    (size * 100.0).trunc() / 100.0
}

/// The axes of a variable font.
fn variation_axes(data: &[u8], index: u32) -> Vec<Axis> {
    let Ok(face) = ttf_parser::Face::parse(data, index) else { return Vec::new() };
    face.variation_axes().into_iter().map(|a| (a.tag.to_bytes(), a.min_value, a.max_value)).collect()
}

/// A size of a font as a part of the font size.
/// The weight that a font says it has.
fn own_weight(data: &[u8]) -> f32 {
    ttf_parser::Face::parse(data, 0).map_or(400.0, |f| f.weight().to_number() as f32)
}

fn measure(face: &ttf_parser::Face, metric: Metric) -> f32 {
    let height = |c| Some(face.glyph_bounding_box(face.glyph_index(c)?)?.y_max);
    let v = match metric {
        Metric::Ex => face.x_height().filter(|h| *h > 0).or_else(|| height('x')).map(|h| h as f32),
        Metric::Cap => face.capital_height().filter(|h| *h > 0).or_else(|| height('H')).map(|h| h as f32),
        Metric::Ch => face.glyph_index('0').and_then(|g| face.glyph_hor_advance(g)).map(|h| h as f32),
        Metric::IcWidth => face.glyph_index('\u{6c34}').and_then(|g| face.glyph_hor_advance(g)).map(|h| h as f32).or(Some(face.units_per_em() as f32)),
        Metric::IcHeight => face.glyph_index('\u{6c34}').map(|g| face.glyph_ver_advance(g).map_or(face.units_per_em() as f32, |h| h as f32)).or(Some(face.units_per_em() as f32)),
    };
    v.unwrap_or(0.0) / face.units_per_em() as f32
}

/// Whether a character is to be a colourful picture (or not), if that is said
/// somewhere. `after` is what follows it.
fn presentation(c: char, after: &str, s: &TextStyle) -> Option<bool> {
    use unicode_properties::{EmojiStatus, UnicodeEmoji};
    match after.chars().next() {
        Some('\u{fe0f}') => return Some(true),
        Some('\u{fe0e}') => return Some(false),
        _ => {}
    }
    let v = s.raw_value("font-variant-emoji")?;
    if !c.is_emoji_char() || c.is_ascii() {
        return None;
    }
    match &v[..] {
        [t] if t.is_ident("emoji") => Some(true),
        [t] if t.is_ident("text") => Some(false),
        _ => Some(matches!(
            c.emoji_status(),
            EmojiStatus::EmojiPresentation | EmojiStatus::EmojiPresentationAndModifierBase | EmojiStatus::EmojiPresentationAndEmojiComponent
                | EmojiStatus::EmojiPresentationAndModifierAndEmojiComponent
        )),
    }
}

/// The language that fonts may have special forms for.
fn language(s: &TextStyle) -> Option<String> {
    if let Some(Token::String(tag)) = s.raw_value("font-language-override").and_then(|v| v.first()) {
        // Capitals matter, but the shaper would not mind.
        let known = !tag.contains(|c: char| c.is_ascii_lowercase());
        return Some(if known { format!("x-hbot{tag}") } else { "und".into() });
    }
    if s.language[0] == 0 { None } else { String::from_utf8(s.language.to_vec()).ok() }
}

/// The OpenType features that differ from what shaping does by itself. Later
/// ones win over the same before.
fn features(o: &FontOptions, of: &Instance, ligatures: bool, upright: bool) -> Vec<rustybuzz::Feature> {
    let feature = |tag: &[u8; 4], v| rustybuzz::Feature::new(ttf_parser::Tag::from_bytes(tag), v, ..);
    let mut out: Vec<_> = of.features.iter().map(|(t, v)| feature(t, *v)).collect();
    match o.kerning {
        Kerning::Auto => {}
        k => out.push(feature(if upright { b"vkrn" } else { b"kern" }, (k == Kerning::Normal) as u32)),
    }
    // Fonts without these features ignore them.
    out.extend(o.small_caps.features().iter().map(|t| feature(t, 1)));
    out.extend(o.variants.iter().chain(&of.named).map(|(t, v)| feature(t, *v)));
    if !ligatures {
        out.extend([feature(b"liga", 0), feature(b"clig", 0)]);
    }
    out.extend(o.features.iter().map(|(t, v)| feature(t, *v)));
    out
}

/// Shifts and slants an outline on its way to another builder.
struct Altered<'a> {
    inner: &'a mut dyn OutlineBuilder,
    slant: f32,
    dx: f32,
}

impl Altered<'_> {
    fn x(&self, x: f32, y: f32) -> f32 {
        x + y * self.slant + self.dx
    }
}

impl OutlineBuilder for Altered<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.inner.move_to(self.x(x, y), y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.inner.line_to(self.x(x, y), y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.inner.quad_to(self.x(x1, y1), y1, self.x(x, y), y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.inner.curve_to(self.x(x1, y1), y1, self.x(x2, y2), y2, self.x(x, y), y);
    }
    fn close(&mut self) {
        self.inner.close();
    }
}

/// Lets the cascade use a [`FontContext`], and records whether it did: styles
/// that depend on fonts are out of date once new ones arrive.
pub struct PageUnits<'a> {
    fonts: RefCell<&'a mut FontContext>,
    pub used: Cell<bool>,
    asked: Cell<u32>,
}

impl<'a> PageUnits<'a> {
    pub fn new(fonts: &'a mut FontContext) -> Self {
        PageUnits { fonts: RefCell::new(fonts), used: Cell::new(false), asked: Cell::new(0) }
    }
}

impl FontUnits for PageUnits<'_> {
    fn asked(&self) -> u32 {
        self.asked.get()
    }
    fn sizes(&self, s: &TextStyle) -> FontSizes {
        self.used.set(true);
        self.asked.set(self.asked.get() + 1);
        self.fonts.borrow_mut().unit_sizes(s)
    }
    fn script_scales(&self, s: &TextStyle) -> Option<(f32, f32)> {
        self.used.set(true);
        self.asked.set(self.asked.get() + 1);
        self.fonts.borrow_mut().math_scales(s)
    }
}

/// Whether a letter has other forms next to others, as in Arabic.
pub(crate) fn is_joining(c: char) -> bool {
    matches!(c, '\u{600}'..='\u{8ff}' | '\u{1800}'..='\u{18af}' | '\u{200d}' | '\u{a840}'..='\u{a87f}' | '\u{fb50}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}' | '\u{10ac0}'..='\u{10aff}' | '\u{1e900}'..='\u{1e95f}')
}
