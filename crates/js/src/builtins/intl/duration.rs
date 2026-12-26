//! `Intl.DurationFormat`.

use super::super::temporal::{read, Raw, Temporal};
use super::*;

/// Units with the option that says how to write each.
const PARTS: [(&str, &str, &str); 10] = [
    ("years", "yearsDisplay", "year"),
    ("months", "monthsDisplay", "month"),
    ("weeks", "weeksDisplay", "week"),
    ("days", "daysDisplay", "day"),
    ("hours", "hoursDisplay", "hour"),
    ("minutes", "minutesDisplay", "minute"),
    ("seconds", "secondsDisplay", "second"),
    ("milliseconds", "millisecondsDisplay", "millisecond"),
    ("microseconds", "microsecondsDisplay", "microsecond"),
    ("nanoseconds", "nanosecondsDisplay", "nanosecond"),
];

#[derive(Clone)]
pub(super) struct DurationFormat {
    locale: String,
    /// The locale with its keywords, and the numbering system.
    name: String,
    system: &'static str,
    style: &'static str,
    /// The style of each unit, and whether it is shown when zero. A unit with
    /// the style `fractional` is a part of the unit before.
    units: [(&'static str, bool); 10],
    digits: Option<usize>,
}

fn is_numeric(s: &str) -> bool {
    matches!(s, "numeric" | "2-digit" | "fractional")
}

fn new_format(vm: &mut Vm, locales: Value, options: Value) -> Res<DurationFormat> {
    let list = locale_list(vm, locales)?;
    let o = Options::new(vm, options, false)?;
    o.one_of(vm, "localeMatcher", &["lookup", "best fit"])?;
    let (locale, tag) = choose(&list);
    let mut kept = String::new();
    let system = numbering(vm, &o, &tag, &mut kept)?;
    let name = with_keywords(&locale, &kept);
    let style = o.one_of(vm, "style", &["long", "short", "narrow", "digital"])?.unwrap_or("short");
    let mut f = DurationFormat { locale, name, system, style, units: [("", false); 10], digits: None };
    let mut before = "";
    for (i, (name, display, _)) in PARTS.into_iter().enumerate() {
        let allowed: &[&'static str] = match i {
            0..4 => &["narrow", "short", "long"],
            4..7 => &["narrow", "short", "long", "numeric", "2-digit"],
            _ => &["narrow", "short", "long", "numeric"],
        };
        let mut always = true;
        let mut s = match o.one_of(vm, name, allowed)? {
            Some(s) => s,
            None if style == "digital" => {
                always = (4..7).contains(&i);
                if i < 4 { "short" } else { "numeric" }
            }
            None if is_numeric(before) => {
                always = i == 5 || i == 6;
                "numeric"
            }
            None => {
                always = false;
                style
            }
        };
        if s == "numeric" && i > 6 {
            (s, always) = ("fractional", false);
        }
        let always = o.one_of(vm, display, &["auto", "always"])?.map_or(always, |d| d == "always");
        let wrong = always && s == "fractional"
            || before == "fractional" && s != "fractional"
            || is_numeric(before) && !is_numeric(s);
        if wrong {
            return Err(vm.range_error(format!("Invalid style for {name}")));
        }
        if matches!(i, 5 | 6) && is_numeric(before) {
            s = "2-digit";
        }
        f.units[i] = (s, always);
        if i > 3 {
            before = s;
        }
    }
    f.digits = o.number(vm, "fractionalDigits", 0.0, 9.0)?;
    Ok(f)
}

/// Seconds and what is smaller, from some unit on, as a decimal number.
fn exact(r: &Raw, i: usize) -> Decimal {
    let mut n = 0i128;
    for v in &r[i..] {
        n = n * 1000 + *v as i128;
    }
    let mut d = Decimal::parse(&n.to_string());
    if !d.is_zero() {
        d.exp -= (9 - i as i32) * 3;
    }
    d
}

impl DurationFormat {
    /// The text, with the unit that each part belongs to.
    fn parts(&self, r: &Raw) -> (Text, Vec<&'static str>) {
        let mut groups: Vec<Vec<(&'static str, String, &'static str)>> = Vec::new();
        let mut joined = false;
        let mut first = true;
        let negative = r.iter().any(|v| *v < 0.0);
        for (i, &(_, _, unit)) in PARTS.iter().enumerate() {
            let (style, always) = self.units[i];
            let mut f = NumberFormat { system: self.system, ..NumberFormat::simple(&self.locale) };
            let mut last = false;
            let mut n = Decimal::parse(&format!("{:.0}", r[i]));
            if (6..9).contains(&i) && self.units[i + 1].0 == "fractional" {
                n = exact(r, i);
                (f.max_frac, f.min_frac, f.rounding) = (self.digits.unwrap_or(9), self.digits.unwrap_or(0), "trunc");
                last = true;
            }
            // Minutes stay between hours and seconds.
            let needed = i == 5 && joined && (self.units[6].1 || r[6..].iter().any(|v| *v != 0.0));
            if !n.is_zero() || always || needed {
                n.neg = first && negative;
                if !first {
                    f.sign = "never";
                }
                first = false;
                if style == "2-digit" {
                    f.min_int = 2;
                }
                if is_numeric(style) {
                    f.grouping = "false";
                } else {
                    (f.style, f.unit, f.unit_display) = ("unit", unit.into(), style);
                }
                let text = f.parts(Amount::Finite(n)).into_iter().map(|(k, t)| (k, t, unit));
                match groups.last_mut().filter(|_| joined) {
                    Some(g) => {
                        g.push(("literal", ":".into(), ""));
                        g.extend(text);
                    }
                    None => {
                        groups.push(text.collect());
                        joined = is_numeric(style);
                    }
                }
            }
            if last {
                break;
            }
        }
        let names = groups.iter().map(|g| g.iter().map(|p| p.1.as_str()).collect()).collect();
        let style = if self.style == "digital" { "short" } else { self.style };
        let mut out = Text::new();
        let mut units = Vec::new();
        let mut groups = groups.into_iter();
        for (kind, text) in list_parts(names, "unit", style, &self.locale) {
            if kind != "element" {
                out.push((kind, text));
                units.push("");
                continue;
            }
            for (k, t, u) in groups.next().into_iter().flatten() {
                out.push((k, t));
                units.push(u);
            }
        }
        (out, units)
    }
}

/// `toLocaleString` of durations.
pub(super) fn to_locale(vm: &mut Vm, r: Raw, args: &[Value]) -> Res {
    let f = new_format(vm, arg(args, 0), arg(args, 1))?;
    let s = plain(&f.parts(&r).0);
    Ok(vm.new_str(s))
}

pub(super) fn install(vm: &mut Vm, intl: ObjId) {
    let (_, p) = class(vm, intl, "DurationFormat", 0, P::IntlDurationFormat, |vm, _, args| {
        vm.need_new("Intl.DurationFormat")?;
        let f = new_format(vm, arg(args, 0), arg(args, 1))?;
        make(vm, P::IntlDurationFormat, Data::Duration(Box::new(f)))
    });
    fn format(vm: &mut Vm, this: Value, args: &[Value]) -> Res<(Text, Vec<&'static str>)> {
        let f = this!(vm, this, "Intl.DurationFormat.prototype.format()", Data::Duration(f) => f.clone());
        let v = arg(args, 0);
        let r = match super::super::temporal::temporal(vm, v) {
            Some(Temporal::Duration(r)) => r,
            _ => read::to_duration(vm, v)?,
        };
        Ok(f.parts(&r))
    }
    vm.method(p, "format", 1, |vm, this, args| {
        let (t, _) = format(vm, this, args)?;
        Ok(vm.new_str(plain(&t)))
    });
    vm.method(p, "formatToParts", 1, |vm, this, args| {
        let (t, u) = format(vm, this, args)?;
        Ok(part_objects(vm, t, Some(("unit", u))))
    });
    vm.method(p, "resolvedOptions", 0, |vm, this, _| {
        let f = this!(vm, this, "Intl.DurationFormat.prototype.resolvedOptions()", Data::Duration(f) => f.clone());
        let mut out = vec![("locale", vm.new_str(f.name)), ("numberingSystem", vm.new_str(f.system)), ("style", vm.new_str(f.style))];
        for (i, (name, display, _)) in PARTS.into_iter().enumerate() {
            let (s, always) = f.units[i];
            out.push((name, vm.new_str(if s == "fractional" { "numeric" } else { s })));
            out.push((display, vm.new_str(if always { "always" } else { "auto" })));
        }
        if let Some(n) = f.digits {
            out.push(("fractionalDigits", Value::Num(n as f64)));
        }
        Ok(record(vm, &out))
    });
}
