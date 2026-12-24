//! Changes to letters that `text-transform` asks for (CSS Text 4 §2.1).

use rustium_css::style::*;
use std::iter::once;
use unicode_normalization::char::{compose, is_combining_mark};
use unicode_normalization::UnicodeNormalization;

/// Whether a letter after this text would not begin a word.
pub fn in_word(text: &str) -> bool {
    text.chars().rev().find_map(|c| if passes(c) { None } else { Some(is_letter(c)) }).unwrap_or(false)
}

/// Whether a letter after this one, too, is within a word.
pub fn stays_in_word(c: char, before: bool) -> bool {
    if passes(c) {
        before
    } else {
        is_letter(c)
    }
}

fn is_letter(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || is_combining_mark(c)
}

/// Characters that words go on after, but do not begin with.
fn passes(c: char) -> bool {
    matches!(c, '\'' | '\u{2019}' | '\u{b7}' | '\u{ad}' | '\u{200c}' | '\u{200d}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}')
}

/// The last letter of a text, without its marks.
fn last_letter(text: &str) -> Option<char> {
    text.chars().rev().find(|c| !is_combining_mark(*c) && *c != '\u{ad}')
}

/// What is shown for a character with the given text around it, if it is not
/// itself.
pub fn changed(c: char, before: &str, after: &str, in_word: bool, s: &TextStyle) -> Option<String> {
    let t = s.text_transform;
    if t == TextTransform::default() {
        return None;
    }
    if t.math {
        let alone = before.trim().is_empty() && after.trim().is_empty();
        return italic(c).filter(|_| alone).map(String::from);
    }
    let mut out = match t.case {
        Case::None => String::from(c),
        Case::Uppercase => upper(c, before, after, s.casing),
        Case::Lowercase => lower(c, before, after, s.casing),
        Case::Capitalize => {
            let second = s.casing == Casing::Dutch && c == 'j' && before.strip_suffix('i').is_some_and(|b| !self::in_word(b));
            if second {
                "J".into()
            } else if in_word || passes(c) {
                String::from(c)
            } else {
                title(c, s.casing)
            }
        }
    };
    if t.full_width {
        out = out.chars().map(full_width).collect();
    }
    if t.full_size_kana {
        out = out.chars().map(full_size).collect();
    }
    Some(out)
}

fn upper(c: char, before: &str, after: &str, casing: Casing) -> String {
    match (casing, c) {
        (Casing::Turkic, 'i') => return "\u{130}".into(),
        (Casing::Armenian, '\u{587}') => return "\u{535}\u{54e}".into(),
        (Casing::Lithuanian, '\u{307}') if matches!(last_letter(before), Some('i' | 'j' | '\u{12f}')) => return String::new(),
        (Casing::Greek, _) => {
            if let Some(s) = greek_upper(c, before, after) {
                return s;
            }
        }
        _ => {}
    }
    c.to_uppercase().collect()
}

/// Greek capitals have no accents, except when a word is a single one.
fn greek_upper(c: char, before: &str, after: &str) -> Option<String> {
    let greek = |c: char| matches!(c, '\u{370}'..='\u{3ff}' | '\u{1f00}'..='\u{1fff}');
    let accent = |c: char| matches!(c, '\u{300}' | '\u{301}' | '\u{313}' | '\u{314}' | '\u{342}' | '\u{304}' | '\u{306}');
    if accent(c) && last_letter(before).is_some_and(greek) {
        return Some(String::new());
    }
    if !greek(c) {
        return None;
    }
    if c == '\u{3ae}' && !in_word(before) && !after.chars().next().is_some_and(is_letter) {
        return Some("\u{389}".into());
    }
    let mut parts = once(c).nfd();
    let base = parts.next()?;
    let marks: Vec<char> = parts.collect();
    let mut out: String = base.to_uppercase().collect();
    // An accent on the first of two vowels also said that they are apart.
    let apart = matches!(base, '\u{3b9}' | '\u{3c5}') && !marks.iter().any(|m| accent(*m)) && {
        let previous: Vec<char> = before.chars().next_back().into_iter().nfd().collect();
        previous.first().is_some_and(|c| matches!(c, 'α' | 'ε' | 'η' | 'ι' | 'ο' | 'υ' | 'ω'))
            && previous[1..].iter().any(|m| accent(*m))
            && !previous.contains(&'\u{308}')
    };
    if marks.contains(&'\u{308}') || apart {
        let last = out.pop()?;
        match compose(last, '\u{308}') {
            Some(c) => out.push(c),
            None => out.extend([last, '\u{308}']),
        }
    }
    if marks.contains(&'\u{345}') {
        out.push('\u{399}');
    }
    Some(out)
}

fn lower(c: char, before: &str, after: &str, casing: Casing) -> String {
    let next = after.chars().next();
    match (casing, c) {
        (_, '\u{3a3}') => {
            let follows = last_letter(before).is_some_and(char::is_alphabetic);
            let ends = !after.chars().find(|c| !is_combining_mark(*c)).is_some_and(char::is_alphabetic);
            return if follows && ends { "\u{3c2}" } else { "\u{3c3}" }.into();
        }
        (Casing::Turkic, 'I') => return if next == Some('\u{307}') { "i" } else { "\u{131}" }.into(),
        (Casing::Turkic, '\u{130}') => return "i".into(),
        (Casing::Turkic, '\u{307}') if before.ends_with('I') => return String::new(),
        // The dot stays below accents.
        (Casing::Lithuanian, 'I' | 'J' | '\u{12e}') if matches!(next, Some('\u{300}' | '\u{301}' | '\u{303}')) => {
            return c.to_lowercase().chain(once('\u{307}')).collect();
        }
        (Casing::Lithuanian, '\u{cc}') => return "i\u{307}\u{300}".into(),
        (Casing::Lithuanian, '\u{cd}') => return "i\u{307}\u{301}".into(),
        (Casing::Lithuanian, '\u{128}') => return "i\u{307}\u{303}".into(),
        _ => {}
    }
    c.to_lowercase().collect()
}

/// The form of a letter that begins a word.
fn title(c: char, casing: Casing) -> String {
    match c {
        'i' if casing == Casing::Turkic => "\u{130}".into(),
        // Letters in circles are not letters, and Georgian has no capitals.
        '\u{24d0}'..='\u{24e9}' | '\u{10d0}'..='\u{10ff}' => c.into(),
        '\u{1c4}'..='\u{1c6}' => "\u{1c5}".into(),
        '\u{1c7}'..='\u{1c9}' => "\u{1c8}".into(),
        '\u{1ca}'..='\u{1cc}' => "\u{1cb}".into(),
        '\u{1f1}'..='\u{1f3}' => "\u{1f2}".into(),
        '\u{149}' => "\u{2bc}N".into(),
        '\u{1f80}'..='\u{1faf}' => char::from_u32(c as u32 | 8).unwrap_or(c).into(),
        '\u{1fb3}' => "\u{1fbc}".into(),
        '\u{1fc3}' => "\u{1fcc}".into(),
        '\u{1ff3}' => "\u{1ffc}".into(),
        _ => {
            let mut capitals = c.to_uppercase();
            capitals.next().into_iter().chain(capitals.flat_map(char::to_lowercase)).collect()
        }
    }
}

fn full_width(c: char) -> char {
    const HANGUL: [(u32, u32, u32); 4] = [(0xffc2, 0xffc7, 0x314f), (0xffca, 0xffcf, 0x3155), (0xffd2, 0xffd7, 0x315b), (0xffda, 0xffdc, 0x3161)];
    let n = c as u32;
    let new = match n {
        0x20 => 0x3000,
        0x21..=0x7e => n + 0xfee0,
        0xa2 => 0xffe0,
        0xa3 => 0xffe1,
        0xac => 0xffe2,
        0xaf => 0xffe3,
        0xa6 => 0xffe4,
        0xa5 => 0xffe5,
        0x20a9 => 0xffe6,
        0x2985 => 0xff5f,
        0x2986 => 0xff60,
        0xff61..=0xff9f => return once(c).nfkc().next().unwrap_or(c),
        0xffa0 => 0x3164,
        0xffa1..=0xffbe => n - 0xffa1 + 0x3131,
        0xffc2..=0xffdc => HANGUL.iter().find(|h| (h.0..=h.1).contains(&n)).map_or(n, |h| n - h.0 + h.2),
        0xffe8 => 0x2502,
        0xffe9..=0xffec => n - 0xffe9 + 0x2190,
        0xffed => 0x25a0,
        0xffee => 0x25cb,
        _ => n,
    };
    char::from_u32(new).unwrap_or(c)
}

fn full_size(c: char) -> char {
    const SMALL: &str = "ぁぃぅぇぉゕゖっゃゅょゎァィゥェォヵヶッャュョヮㇰㇱㇲㇳㇴㇵㇶㇷㇸㇹㇺㇻㇼㇽㇾㇿｧｨｩｪｫｯｬｭｮ\u{1b132}\u{1b150}\u{1b151}\u{1b152}\u{1b155}\u{1b164}\u{1b165}\u{1b166}\u{1b167}";
    const LARGE: &str = "あいうえおかけつやゆよわアイウエオカケツヤユヨワクシストヌハヒフヘホムラリルレロｱｲｳｴｵﾂﾔﾕﾖこゐゑをコヰヱヲン";
    if c < '\u{3041}' {
        return c;
    }
    SMALL.chars().zip(LARGE.chars()).find(|p| p.0 == c).map_or(c, |p| p.1)
}

/// The italic letter for a variable in a formula.
fn italic(c: char) -> Option<char> {
    let n = c as u32;
    char::from_u32(match c {
        'h' => 0x210e,
        'A'..='Z' => 0x1d434 + n - 0x41,
        'a'..='z' => 0x1d44e + n - 0x61,
        '\u{131}' => 0x1d6a4,
        '\u{237}' => 0x1d6a5,
        '\u{3f4}' => 0x1d6f3,
        '\u{391}'..='\u{3a9}' => 0x1d6e2 + n - 0x391,
        '\u{2207}' => 0x1d6fb,
        '\u{3b1}'..='\u{3c9}' => 0x1d6fc + n - 0x3b1,
        '\u{2202}' => 0x1d715,
        '\u{3f5}' => 0x1d716,
        '\u{3d1}' => 0x1d717,
        '\u{3f0}' => 0x1d718,
        '\u{3d5}' => 0x1d719,
        '\u{3f1}' => 0x1d71a,
        '\u{3d6}' => 0x1d71b,
        _ => return None,
    })
}

/// A text as it is shown, after others.
pub fn transform(text: &str, before: &str, s: &TextStyle) -> String {
    let mut within = in_word(before);
    let mut out = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        match changed(c, &text[..i], &text[i + c.len_utf8()..], within, s) {
            Some(s) => out.push_str(&s),
            None => out.push(c),
        }
        within = stays_in_word(c, within);
    }
    out
}
