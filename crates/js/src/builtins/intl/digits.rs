//! Digits of other scripts, and which extensions of a language tag count.

use super::*;

/// Numbering systems with their digit zero.
pub(super) const SYSTEMS: &[(&str, u32)] = &[
    ("latn", 0x30),
    ("adlm", 0x1e950),
    ("ahom", 0x11730),
    ("arab", 0x660),
    ("arabext", 0x6f0),
    ("bali", 0x1b50),
    ("beng", 0x9e6),
    ("bhks", 0x11c50),
    ("brah", 0x11066),
    ("cakm", 0x11136),
    ("cham", 0xaa50),
    ("deva", 0x966),
    ("diak", 0x11950),
    ("fullwide", 0xff10),
    ("gara", 0x10d40),
    ("gong", 0x11da0),
    ("gonm", 0x11d50),
    ("gujr", 0xae6),
    ("gukh", 0x16130),
    ("guru", 0xa66),
    ("hanidec", 0),
    ("hmng", 0x16b50),
    ("hmnp", 0x1e140),
    ("java", 0xa9d0),
    ("kali", 0xa900),
    ("kawi", 0x11f50),
    ("khmr", 0x17e0),
    ("knda", 0xce6),
    ("krai", 0x16d70),
    ("lana", 0x1a80),
    ("lanatham", 0x1a90),
    ("laoo", 0xed0),
    ("lepc", 0x1c40),
    ("limb", 0x1946),
    ("mathbold", 0x1d7ce),
    ("mathdbl", 0x1d7d8),
    ("mathmono", 0x1d7f6),
    ("mathsanb", 0x1d7ec),
    ("mathsans", 0x1d7e2),
    ("mlym", 0xd66),
    ("modi", 0x11650),
    ("mong", 0x1810),
    ("mroo", 0x16a60),
    ("mtei", 0xabf0),
    ("mymr", 0x1040),
    ("mymrepka", 0x116da),
    ("mymrpao", 0x116d0),
    ("mymrshan", 0x1090),
    ("mymrtlng", 0xa9f0),
    ("nagm", 0x1e4f0),
    ("newa", 0x11450),
    ("nkoo", 0x7c0),
    ("olck", 0x1c50),
    ("onao", 0x1e5f1),
    ("orya", 0xb66),
    ("osma", 0x104a0),
    ("outlined", 0x1ccf0),
    ("rohg", 0x10d30),
    ("saur", 0xa8d0),
    ("segment", 0x1fbf0),
    ("shrd", 0x111d0),
    ("sind", 0x112f0),
    ("sinh", 0xde6),
    ("sora", 0x110f0),
    ("sund", 0x1bb0),
    ("sunu", 0x11bf0),
    ("takr", 0x116c0),
    ("talu", 0x19d0),
    ("tamldec", 0xbe6),
    ("telu", 0xc66),
    ("thai", 0xe50),
    ("tibt", 0xf20),
    ("tirh", 0x114d0),
    ("tnsa", 0x16ac0),
    ("tols", 0x11de0),
    ("vaii", 0xa620),
    ("wara", 0x118e0),
    ("wcho", 0x1e2f0),
];

/// Writes the digits of a text with those of a numbering system.
pub(super) fn show(mut t: Text, system: &str) -> Text {
    if system == "latn" {
        return t;
    }
    let zero = SYSTEMS.iter().find(|s| s.0 == system).map_or(0x30, |s| s.1);
    let arabic = matches!(system, "arab" | "arabext");
    for (kind, s) in &mut t {
        let new = match (*kind, arabic) {
            ("group", true) => "٬".into(),
            ("decimal", true) => "٫".into(),
            ("minusSign", true) => if system == "arab" { "\u{61c}-" } else { "\u{200e}-\u{200e}" }.into(),
            ("plusSign", true) => if system == "arab" { "\u{61c}+" } else { "\u{200e}+\u{200e}" }.into(),
            ("percentSign", true) => if system == "arab" { "٪\u{61c}" } else { "٪" }.into(),
            _ => {
                let one = |c: char| match c.to_digit(10) {
                    Some(d) if zero == 0 => ['〇', '一', '二', '三', '四', '五', '六', '七', '八', '九'][d as usize],
                    Some(d) => char::from_u32(zero + d).unwrap_or(c),
                    None => c,
                };
                s.chars().map(one).collect::<String>()
            }
        };
        *s = new;
    }
    t
}

/// Chooses between an option and a keyword of the language tag. The keyword is
/// added to `kept` if it is what is used.
pub(super) fn choose_keyword(tag: &Tag, key: &'static str, option: Option<String>, known: impl Fn(&str) -> Option<&'static str>, kept: &mut String) -> Option<&'static str> {
    let asked = tag.keyword(key).and_then(&known);
    let chosen = option.and_then(|o| known(&o.to_ascii_lowercase())).or(asked);
    if let Some(a) = asked.filter(|a| Some(*a) == chosen) {
        kept.push_str(&format!("-{key}-{a}"));
    }
    chosen
}
/// The name of the locale with the keywords that count.
pub(super) fn with_keywords(locale: &str, kept: &str) -> String {
    if kept.is_empty() { locale.into() } else { format!("{locale}-u{kept}") }
}

/// Reads the option `numberingSystem`.
pub(super) fn numbering(vm: &mut Vm, o: &Options, tag: &Tag, kept: &mut String) -> Res<&'static str> {
    let v = keyword_option(vm, o, "numberingSystem")?;
    let known = |s: &str| SYSTEMS.iter().find(|x| x.0 == s).map(|x| x.0);
    Ok(choose_keyword(tag, "nu", v, known, kept).unwrap_or("latn"))
}
