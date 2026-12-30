//! Constraint validation (HTML Standard §4.10.21): why the value of a control
//! is not acceptable, and the states that `:invalid` and its like ask for.

use crate::core::Core;
use crate::forms::{form_of, input_type};
use crate::js::html::control_value;
use rustium_css::selector::state::*;
use rustium_css::Feature;
use rustium_dom::{Document, Namespace, NodeId};
use rustium_js::regex::Regex;
use rustium_js::string::Str;
use rustium_dom::quick::{HashMap, HashSet};
use std::rc::Rc;

// Reasons, in the order of `ValidityState`.
pub const VALUE_MISSING: u32 = 1;
pub const TYPE_MISMATCH: u32 = 1 << 1;
pub const PATTERN_MISMATCH: u32 = 1 << 2;
pub const TOO_LONG: u32 = 1 << 3;
pub const TOO_SHORT: u32 = 1 << 4;
pub const UNDERFLOW: u32 = 1 << 5;
pub const OVERFLOW: u32 = 1 << 6;
pub const STEP_MISMATCH: u32 = 1 << 7;
const BAD_INPUT: u32 = 1 << 8;
const CUSTOM_ERROR: u32 = 1 << 9;

// What scripts note in an element's flags, above the states of selectors.
/// The user has changed the text.
pub const EDITED: u32 = 1 << 16;
/// The user has finished with the control, or tried to send its form.
pub const USED: u32 = 1 << 17;
/// `setCustomValidity()` has given a message.
pub const MESSAGE: u32 = 1 << 18;
/// A custom element that is a form control.
pub use rustium_dom::ASSOCIATED;
/// A file field that has files.
/// Where the reasons given by `ElementInternals.setValidity()` begin.
pub const REASONS: u32 = 20;

/// Compiled `pattern` attributes; nothing for invalid ones.
pub type Patterns = HashMap<String, Option<Rc<Regex>>>;

const DAY: f64 = 86_400_000.0;

fn digits(s: &str) -> Option<f64> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
}

/// Days since 1970 of a day in the Gregorian calendar.
fn days(y: f64, m: f64, d: f64) -> f64 {
    let y = if m <= 2.0 { y - 1.0 } else { y };
    let era = (y / 400.0).floor();
    let of_era = y - era * 400.0;
    let of_year = ((153.0 * (m + if m > 2.0 { -3.0 } else { 9.0 }) + 2.0) / 5.0).floor() + d - 1.0;
    era * 146_097.0 + of_era * 365.0 + (of_era / 4.0).floor() - (of_era / 100.0).floor() + of_year - 719_468.0
}

fn date(s: &str) -> Option<f64> {
    let mut p = s.split('-');
    let (y, m, d) = (digits(p.next()?)?, digits(p.next()?)?, digits(p.next()?)?);
    (p.next().is_none() && (1.0..=12.0).contains(&m) && (1.0..=31.0).contains(&d)).then(|| days(y, m, d) * DAY)
}

fn time(s: &str) -> Option<f64> {
    let mut p = s.split(':');
    let (h, m) = (digits(p.next()?)?, digits(p.next()?)?);
    let sec = p.next().map_or(Some(0.0), |s| s.parse::<f64>().ok())?;
    (p.next().is_none() && h < 24.0 && m < 60.0 && sec < 60.0).then(|| (((h * 60.0 + m) * 60.0 + sec) * 1000.0).round())
}

/// The value of a field with an order as a number.
fn number(ty: &str, s: &str) -> Option<f64> {
    match ty {
        "number" | "range" => {
            let fits = |b: u8| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E');
            let ok = s.bytes().all(fits) && !s.starts_with('+') && !s.ends_with('.');
            s.parse().ok().filter(|n: &f64| ok && n.is_finite())
        }
        "date" => date(s),
        "month" => {
            let (y, m) = s.split_once('-')?;
            let (y, m) = (digits(y)?, digits(m)?);
            (1.0..=12.0).contains(&m).then_some((y - 1970.0) * 12.0 + m - 1.0)
        }
        "week" => {
            let (y, w) = s.split_once("-W")?;
            let (y, w) = (digits(y)?, digits(w)?);
            // The fourth of January is in the first week.
            let fourth = days(y, 1.0, 4.0);
            (1.0..=53.0).contains(&w).then(|| (fourth - (fourth + 3.0).rem_euclid(7.0) + (w - 1.0) * 7.0) * DAY)
        }
        "time" => time(s),
        "datetime-local" => {
            let (d, t) = s.split_once(['T', ' '])?;
            Some(date(d)? + time(t)?)
        }
        _ => None,
    }
}

/// The step that a type of field has without an attribute, and what one is in
/// the numbers of its values.
fn step(ty: &str) -> Option<(f64, f64)> {
    Some(match ty {
        "number" | "range" | "month" => (1.0, 1.0),
        "date" => (1.0, DAY),
        "week" => (1.0, 7.0 * DAY),
        "time" | "datetime-local" => (60.0, 1000.0),
        _ => return None,
    })
}

fn is_email(s: &str) -> bool {
    let Some((name, host)) = s.split_once('@') else { return false };
    let label = |l: &str| {
        (1..=63).contains(&l.len()) && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b".!#$%&'*+/=?^_`{|}~-".contains(&b))
        && host.split('.').all(label)
}

fn fits_pattern(all: &mut Patterns, pattern: &str, values: &[&str]) -> bool {
    let re = all.entry(pattern.to_string()).or_insert_with(|| {
        let new = |p: &str| Regex::new(&Str::from(p), &Str::from("v")).ok();
        // It has to be valid by itself.
        new(pattern)?;
        new(&format!("^(?:{pattern})$")).map(Rc::new)
    });
    re.as_ref().is_none_or(|re| values.iter().all(|v| re.exec(&Str::from(*v), 0, false).is_some()))
}

/// Whether constraint validation leaves an element out.
pub fn is_barred(doc: &Document, n: NodeId) -> bool {
    let Some(e) = doc.element(n) else { return true };
    let ty = e.attr("type").unwrap_or("").to_ascii_lowercase();
    let kind = match e.name.as_str() {
        "input" => matches!(ty.as_str(), "hidden" | "reset" | "button") || e.attr("readonly").is_some(),
        "button" => matches!(ty.as_str(), "reset" | "button"),
        "textarea" => e.attr("readonly").is_some(),
        "select" => false,
        "object" | "output" | "fieldset" => true,
        _ => e.attr("readonly").is_some(),
    };
    kind || rustium_css::selector::is_disabled(doc, n)
        || std::iter::successors(doc.parent(n), |&p| doc.parent(p)).any(|p| doc.is_html(p, "datalist"))
}

/// The reasons why the value of a control is not acceptable.
pub fn problems(core: &mut Core, n: NodeId) -> u32 {
    let mut patterns = std::mem::take(&mut core.patterns);
    let p = find_problems(core, n, &mut patterns);
    core.patterns = patterns;
    p
}

fn find_problems(core: &Core, n: NodeId, patterns: &mut Patterns) -> u32 {
    let doc = &core.doc;
    let Some(e) = doc.element(n) else { return 0 };
    let mut p = e.state.flags >> REASONS & 0x3ff;
    if e.state.flags & MESSAGE != 0 {
        p |= CUSTOM_ERROR;
    }
    if e.ns != Namespace::Html || !matches!(e.name.as_str(), "input" | "textarea" | "select") {
        return p;
    }
    let v = control_value(core, n);
    let ty = if e.name == "input" { input_type(doc, n) } else { e.name.clone() };
    let ty = ty.as_str();
    // Nobody can fill in a field that cannot be changed.
    let text = matches!(ty, "textarea" | "text" | "search" | "url" | "tel" | "email" | "password" | "number") || step(ty).is_some() && ty != "range";
    let fixed = text && (rustium_css::selector::is_disabled(doc, n) || e.attr("readonly").is_some());
    if ty == "radio" {
        let group = radio_group(doc, n);
        let named = doc.attr(n, "name").is_some_and(|s| !s.is_empty());
        let missing = named && group.iter().any(|&r| doc.attr(r, "required").is_some()) && !group.iter().any(|&r| doc.is_checked(r));
        p |= VALUE_MISSING * missing as u32;
    } else if e.attr("required").is_some() && !fixed {
        let missing = match ty {
            "checkbox" => !e.is_checked(),
            "file" => crate::js::html::chosen_files(e).is_empty(),
            "select" => {
                let options = doc.options(n);
                let chosen = doc.chosen_options(n);
                let placeholder = !doc.is_list_box(n) && chosen == options[..options.len().min(1)] && v.is_empty() && !options.first().is_some_and(|&o| doc.option_group(o).is_some());
                chosen.is_empty() || placeholder
            }
            "hidden" | "range" | "color" | "submit" | "reset" | "button" | "image" => false,
            _ => v.is_empty(),
        };
        p |= VALUE_MISSING * missing as u32;
    }
    if v.is_empty() {
        let typed = e.state.value.as_deref().is_some_and(|s| !s.is_empty());
        return p | BAD_INPUT * (ty == "number" && typed && e.state.flags & EDITED != 0) as u32;
    }
    if matches!(ty, "textarea" | "text" | "search" | "url" | "tel" | "email" | "password") {
        if e.state.flags & EDITED != 0 {
            let limit = |name| e.attr(name).and_then(|s| s.trim().parse::<usize>().ok());
            let len = v.encode_utf16().count();
            p |= TOO_LONG * limit("maxlength").is_some_and(|m| len > m) as u32;
            p |= TOO_SHORT * limit("minlength").is_some_and(|m| len < m) as u32;
        }
        if ty == "textarea" {
            return p;
        }
        let multiple = ty == "email" && e.attr("multiple").is_some();
        let each: Vec<&str> = if multiple { v.split(',').map(str::trim).collect() } else { vec![&v] };
        let wrong = ty == "email" && !each.iter().all(|s| is_email(s)) || ty == "url" && rustium_url::Url::parse(v.trim()).is_err();
        p |= TYPE_MISMATCH * wrong as u32;
        if let Some(pattern) = e.attr("pattern") {
            p |= PATTERN_MISMATCH * !fits_pattern(patterns, pattern, &each) as u32;
        }
        return p;
    }
    if let (Some((unit, scale)), Some(x)) = (step(ty), number(ty, &v)) {
        let limit = |name| e.attr(name).and_then(|s| number(ty, s));
        let (min, max) = range(doc, n, ty);
        if let (true, Some(min), Some(max)) = (ty == "time", min, max.filter(|m| min.is_some_and(|n| n > *m))) {
            // It goes over midnight.
            p |= (UNDERFLOW | OVERFLOW) * (x > max && x < min) as u32;
        } else {
            p |= UNDERFLOW * min.is_some_and(|m| x < m) as u32;
            p |= OVERFLOW * max.is_some_and(|m| x > m) as u32;
        }
        let own = e.attr("step").unwrap_or("").trim();
        if !own.eq_ignore_ascii_case("any") {
            let step = own.parse::<f64>().ok().filter(|s| *s > 0.0).unwrap_or(unit) * scale;
            let week = if ty == "week" { -259_200_000.0 } else { 0.0 };
            let base = limit("min").or_else(|| limit("value")).unwrap_or(week);
            let q = (x - base) / step;
            let off = (q - q.round()).abs();
            p |= STEP_MISMATCH * !(off < 1e-9 * q.abs().max(1.0) || off * step < 1e-10) as u32;
        }
    }
    p
}

fn range(doc: &Document, n: NodeId, ty: &str) -> (Option<f64>, Option<f64>) {
    let limit = |name| doc.attr(n, name).and_then(|s| number(ty, s));
    let has = |v: Option<f64>, d| if ty == "range" { v.or(Some(d)) } else { v };
    (has(limit("min"), 0.0), has(limit("max"), 100.0))
}

pub(crate) fn radio_group(doc: &Document, n: NodeId) -> Vec<NodeId> {
    let Some(name) = doc.attr(n, "name").filter(|s| !s.is_empty()) else { return vec![n] };
    let form = form_of(doc, n);
    doc.descendants(doc.root(n))
        .filter(|&o| doc.is_html(o, "input") && input_type(doc, o) == "radio" && doc.attr(o, "name") == Some(name) && form_of(doc, o) == form)
        .collect()
}

impl Core {
    /// Sets some of the flags of an element that selectors or validation ask
    /// for.
    pub(crate) fn set_flags(&mut self, n: NodeId, mask: u32, bits: u32) {
        let Some(e) = self.doc.element_mut(n) else { return };
        let new = e.state.flags & !mask | bits & mask;
        if new != e.state.flags {
            e.state.flags = new;
            self.touch_feature(n, Feature::State);
        }
    }

    /// Brings up to date which controls and forms are valid.
    pub(crate) fn refresh_validity(&mut self) {
        let mut new: HashMap<NodeId, u32> = HashMap::default();
        let (mut groups, mut bad) = (Vec::new(), HashSet::default());
        for n in self.doc.elements().collect::<Vec<_>>() {
            let Some(e) = self.doc.element(n) else { continue };
            match e.name.as_str() {
                "input" | "select" | "textarea" | "button" if e.ns == Namespace::Html => {}
                "form" | "fieldset" if e.ns == Namespace::Html => {
                    groups.push(n);
                    continue;
                }
                _ if e.state.flags & ASSOCIATED != 0 => {}
                _ => {
                    // It may have been one.
                    if e.state.flags & VALIDITY != 0 {
                        new.insert(n, 0);
                    }
                    continue;
                }
            }
            let used = e.state.flags & USED != 0;
            let input = e.name == "input";
            if is_barred(&self.doc, n) {
                new.insert(n, 0);
                continue;
            }
            let p = problems(self, n);
            let mut bits = match (p == 0, used) {
                (true, false) => VALID,
                (true, true) => VALID | USER_VALID,
                (false, false) => INVALID,
                (false, true) => INVALID | USER_INVALID,
            };
            if input {
                let ty = input_type(&self.doc, n);
                if step(&ty).is_some() && range(&self.doc, n, &ty) != (None, None) {
                    bits |= if p & (UNDERFLOW | OVERFLOW) != 0 { OUT_OF_RANGE } else { IN_RANGE };
                }
            }
            new.insert(n, bits);
            if p != 0 {
                bad.extend(form_of(&self.doc, n));
                let up = std::iter::successors(self.doc.parent(n), |&p| self.doc.parent(p));
                bad.extend(up.filter(|&p| self.doc.is_html(p, "fieldset")));
            }
        }
        new.extend(groups.into_iter().map(|g| (g, if bad.contains(&g) { INVALID } else { VALID })));
        for (n, bits) in new {
            self.set_flags(n, VALIDITY, bits);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_numbers() {
        assert_eq!(number("date", "1970-01-02"), Some(DAY));
        assert_eq!(number("date", "2000-03-01"), Some(951_868_800_000.0));
        assert_eq!(number("month", "1971-02"), Some(13.0));
        // The first week of 1970 began on the 29th of December.
        assert_eq!(number("week", "1970-W01"), Some(-3.0 * DAY));
        assert_eq!(number("time", "01:00:00.5"), Some(3_600_500.0));
        assert_eq!(number("number", "1."), None);
    }

    #[test]
    fn addresses() {
        assert!(is_email("a.b+c@example.org"));
        assert!(!is_email("a@-b") && !is_email("a") && !is_email("@b") && !is_email("a@b..c"));
    }
}
