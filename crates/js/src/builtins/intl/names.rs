//! English names of languages, regions, scripts and currencies.
use std::collections::HashMap;

pub(super) struct Currency {
    pub code: &'static str,
    pub symbol: &'static str,
    pub narrow: &'static str,
    pub one: &'static str,
    pub many: &'static str,
    pub title: &'static str,
    pub digits: usize,
    pub listed: bool,
}

struct Names {
    /// By their kind: `L`, `R` and `S`, and in lower case the short ones.
    names: HashMap<(u8, &'static str), &'static str>,
    currencies: Vec<Currency>,
}

fn names() -> &'static Names {
    static NAMES: std::sync::OnceLock<Names> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        let mut n = Names { names: HashMap::new(), currencies: Vec::new() };
        for line in include_str!("names.txt").lines().filter(|l| !l.starts_with('#') && l.len() > 2) {
            let (kind, rest) = (line.as_bytes()[0], &line[2..]);
            if kind == b'C' {
                let f: Vec<&'static str> = rest.split('|').collect();
                if let [code, symbol, narrow, one, many, title, digits, listed] = f[..] {
                    n.currencies.push(Currency { code, symbol, narrow, one, many, title, digits: digits.parse().unwrap_or(2), listed: listed == "1" });
                }
            } else if let Some((code, name)) = rest.split_once(' ') {
                n.names.insert((kind, code), name);
            }
        }
        n
    })
}

/// The name of a language (`L`), region (`R`) or script (`S`).
pub(super) fn name(kind: char, code: &str, short: bool) -> Option<&'static str> {
    let of = |k: char| names().names.get(&(k as u8, code)).copied();
    Some(()).filter(|_| short).and_then(|_| of(kind.to_ascii_lowercase())).or_else(|| of(kind))
}
pub(super) fn currency(code: &str) -> Option<&'static Currency> {
    names().currencies.iter().find(|c| c.code == code)
}
pub(super) fn currencies() -> impl Iterator<Item = &'static str> {
    names().currencies.iter().filter(|c| c.listed).map(|c| c.code)
}
