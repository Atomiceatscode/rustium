//! Font selection, metrics and text shaping.
//!
//! Font files come from the system (via `fontdb`) and are shaped with
//! `rustybuzz`. Text is shaped one word at a time and cached.

use rustium_css::style::TextStyle;
use rustybuzz::ttf_parser::OutlineBuilder;
use rustybuzz::{ttf_parser, UnicodeBuffer};
use std::collections::HashMap;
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
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapedText {
    pub glyphs: Vec<Glyph>,
    pub width: f32,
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
}

type FamilyKey = (Rc<[Rc<str>]>, u16, bool);

pub struct FontContext {
    db: fontdb::Database,
    faces: Vec<LoadedFace>,
    by_db_id: HashMap<fontdb::ID, FaceId>,
    families: HashMap<FamilyKey, Rc<[FaceId]>>,
    fallback: HashMap<(char, bool), Option<FaceId>>,
    shaped: HashMap<(FaceId, u32, String), Rc<ShapedText>>,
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

fn generic_families(name: &str) -> Option<&'static [&'static str]> {
    Some(match name.to_ascii_lowercase().as_str() {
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

impl FontContext {
    pub fn new() -> Self {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        Self {
            db,
            faces: Vec::new(),
            by_db_id: HashMap::new(),
            families: HashMap::new(),
            fallback: HashMap::new(),
            shaped: HashMap::new(),
        }
    }

    fn load(&mut self, id: fontdb::ID) -> Option<FaceId> {
        if let Some(&f) = self.by_db_id.get(&id) {
            return Some(f);
        }
        // Faces are kept for the life of the process, so the data is leaked
        // rather than threading a lifetime through every layout structure.
        let (data, index) = self.db.with_face_data(id, |d, i| (d.to_vec(), i))?;
        let data: &'static [u8] = Box::leak(data.into_boxed_slice());
        let face = rustybuzz::Face::from_slice(data, index)?;
        let upem = face.units_per_em() as f32;
        let f = FaceId(self.faces.len() as u16);
        self.faces.push(LoadedFace { face, upem });
        self.by_db_id.insert(id, f);
        Some(f)
    }

    fn query(&mut self, family: &str, weight: u16, italic: bool) -> Option<FaceId> {
        let id = self.db.query(&fontdb::Query {
            families: &[fontdb::Family::Name(family)],
            weight: fontdb::Weight(weight),
            stretch: fontdb::Stretch::Normal,
            style: if italic { fontdb::Style::Italic } else { fontdb::Style::Normal },
        })?;
        self.load(id)
    }

    /// Faces for a `font-family` list, in priority order. Never empty unless
    /// the system has no usable fonts at all.
    fn faces_for(&mut self, s: &TextStyle) -> Rc<[FaceId]> {
        let key = (s.font_family.clone(), s.font_weight, s.italic);
        if let Some(f) = self.families.get(&key) {
            return f.clone();
        }
        let mut out = Vec::new();
        for name in s.font_family.iter() {
            match generic_families(name) {
                Some(g) => out.extend(g.iter().find_map(|n| self.query(n, s.font_weight, s.italic))),
                None => out.extend(self.query(name, s.font_weight, s.italic)),
            }
        }
        if out.is_empty() {
            let last_resort = ["Times New Roman", "Arial", "Liberation Serif", "Noto Sans", "DejaVu Sans"];
            out.extend(last_resort.iter().find_map(|n| self.query(n, s.font_weight, s.italic)));
        }
        if out.is_empty() {
            let any = self.db.faces().next().map(|f| f.id);
            out.extend(any.and_then(|id| self.load(id)));
        }
        out.dedup();
        let out: Rc<[FaceId]> = out.into();
        self.families.insert(key, out.clone());
        out
    }

    fn covers(&self, f: FaceId, c: char) -> bool {
        self.faces[f.0 as usize].face.glyph_index(c).is_some()
    }

    fn face_for_char(&mut self, faces: &[FaceId], c: char, bold: bool) -> Option<FaceId> {
        if let Some(&f) = faces.iter().find(|&&f| self.covers(f, c)) {
            return Some(f);
        }
        if let Some(&f) = self.fallback.get(&(c, bold)) {
            return f;
        }
        let weight = if bold { 700 } else { 400 };
        let mut found = None;
        for name in FALLBACK_FAMILIES {
            if let Some(f) = self.query(name, weight, false).filter(|&f| self.covers(f, c)) {
                found = Some(f);
                break;
            }
        }
        self.fallback.insert((c, bold), found);
        found
    }

    pub fn metrics(&mut self, s: &TextStyle) -> FontMetrics {
        let Some(&f) = self.faces_for(s).first() else {
            let z = s.font_size;
            return FontMetrics { ascent: z * 0.8, descent: z * 0.2, line_gap: 0.0, x_height: z * 0.5 };
        };
        let l = &self.faces[f.0 as usize];
        let k = s.font_size / l.upem;
        FontMetrics {
            // Rounding keeps line boxes on whole pixels.
            ascent: (l.face.ascender() as f32 * k).round(),
            descent: (-l.face.descender() as f32 * k).round(),
            line_gap: (l.face.line_gap() as f32 * k).max(0.0),
            x_height: l.face.x_height().map_or(s.font_size * 0.5, |x| x as f32 * k),
        }
    }

    /// Shapes text that contains no line breaks.
    pub fn shape(&mut self, text: &str, s: &TextStyle) -> ShapedText {
        let mut out = ShapedText::default();
        let faces = self.faces_for(s);
        let bold = s.font_weight >= 600;
        let mut run = String::new();
        let mut run_face: Option<FaceId> = None;
        for c in text.chars() {
            // Joiners, variation selectors and spaces stay with the current run.
            let sticky = matches!(c, ' ' | '\u{200c}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}');
            let face = match run_face {
                Some(f) if sticky => Some(f),
                _ => self.face_for_char(&faces, c, bold).or(faces.first().copied()),
            };
            if face != run_face && !run.is_empty() {
                self.shape_run(&run, run_face, s, &mut out);
                run.clear();
            }
            run_face = face;
            run.push(c);
        }
        if !run.is_empty() {
            self.shape_run(&run, run_face, s, &mut out);
        }
        out
    }

    fn shape_run(&mut self, text: &str, face: Option<FaceId>, s: &TextStyle, out: &mut ShapedText) {
        let Some(face) = face else { return };
        let shaped = self.shape_word(text, face, s.font_size);
        if s.letter_spacing == 0.0 && s.word_spacing == 0.0 {
            let base = out.width;
            out.glyphs.extend(shaped.glyphs.iter().map(|g| Glyph { x: g.x + base, ..*g }));
            out.width += shaped.width;
            return;
        }
        // With extra spacing, shape per character so every cluster gets its gap.
        for c in text.chars() {
            let g = self.shape_word(c.encode_utf8(&mut [0; 4]), face, s.font_size);
            let base = out.width;
            out.glyphs.extend(g.glyphs.iter().map(|g| Glyph { x: g.x + base, ..*g }));
            out.width += g.width + s.letter_spacing + if c == ' ' { s.word_spacing } else { 0.0 };
        }
    }

    fn shape_word(&mut self, text: &str, face: FaceId, size: f32) -> Rc<ShapedText> {
        let key = (face, size.to_bits(), text.to_string());
        if let Some(s) = self.shaped.get(&key) {
            return s.clone();
        }
        let l = &self.faces[face.0 as usize];
        let k = size / l.upem;
        let mut buf = UnicodeBuffer::new();
        buf.push_str(text);
        buf.guess_segment_properties();
        let shaped = rustybuzz::shape(&l.face, &[], buf);
        let mut out = ShapedText::default();
        let mut x = 0;
        for (i, p) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
            out.glyphs.push(Glyph {
                face,
                id: i.glyph_id as u16,
                x: (x + p.x_offset) as f32 * k,
                y: -p.y_offset as f32 * k,
            });
            x += p.x_advance;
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

    pub fn units_per_em(&self, face: FaceId) -> f32 {
        self.faces[face.0 as usize].upem
    }

    /// Feeds a glyph outline to `builder` in font units (y up). Returns the
    /// scale from font units to pixels at the given size.
    pub fn outline(&self, face: FaceId, glyph: u16, size: f32, builder: &mut dyn OutlineBuilder) -> f32 {
        let l = &self.faces[face.0 as usize];
        l.face.outline_glyph(ttf_parser::GlyphId(glyph), builder);
        size / l.upem
    }
}
