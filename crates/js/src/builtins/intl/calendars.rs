//! Dates of `Temporal` and of calendars other than the Gregorian one.

use super::super::temporal::calendar::{Cal, Fields};
use super::super::temporal::iso::{Date, NOON};
use super::super::temporal::{self, Temporal};
use super::*;

const COPTIC: [&str; 13] =
    ["Tout", "Baba", "Hator", "Kiahk", "Toba", "Amshir", "Baramhat", "Baramouda", "Bashans", "Paona", "Epep", "Mesra", "Nasie"];
const ETHIOPIC: [&str; 13] =
    ["Meskerem", "Tekemt", "Hedar", "Tahsas", "Ter", "Yekatit", "Megabit", "Miazia", "Genbot", "Sene", "Hamle", "Nehasse", "Pagumen"];
const INDIAN: [&str; 12] =
    ["Chaitra", "Vaisakha", "Jyaistha", "Asadha", "Sravana", "Bhadra", "Asvina", "Kartika", "Agrahayana", "Pausa", "Magha", "Phalguna"];
const PERSIAN: [&str; 12] =
    ["Farvardin", "Ordibehesht", "Khordad", "Tir", "Mordad", "Shahrivar", "Mehr", "Aban", "Azar", "Dey", "Bahman", "Esfand"];
const HEBREW: [&str; 12] = ["Tishri", "Heshvan", "Kislev", "Tevet", "Shevat", "Adar", "Nisan", "Iyar", "Sivan", "Tamuz", "Av", "Elul"];
const ISLAMIC: [(&str, &str); 12] = [
    ("Muharram", "Muh."),
    ("Safar", "Saf."),
    ("Rabiʻ I", "Rab. I"),
    ("Rabiʻ II", "Rab. II"),
    ("Jumada I", "Jum. I"),
    ("Jumada II", "Jum. II"),
    ("Rajab", "Raj."),
    ("Shaʻban", "Sha."),
    ("Ramadan", "Ram."),
    ("Shawwal", "Shaw."),
    ("Dhuʻl-Qiʻdah", "Dhuʻl-Q."),
    ("Dhuʻl-Hijjah", "Dhuʻl-H."),
];
const ORDINAL: [&str; 12] =
    ["First", "Second", "Third", "Fourth", "Fifth", "Sixth", "Seventh", "Eighth", "Ninth", "Tenth", "Eleventh", "Twelfth"];

/// Whether dates look like those of the Gregorian calendar.
pub(super) fn is_usual(c: Cal) -> bool {
    matches!(c, Cal::Iso | Cal::Gregory)
}
/// Whether months only have names.
pub(super) fn is_named(c: Cal) -> bool {
    c == Cal::Hebrew
}

pub(super) fn fields(c: Cal, p: &Parts) -> (Date, Fields) {
    let d = Date { year: p.year as i32, month: p.month as u8, day: p.day as u8 };
    (d, c.fields(d))
}

pub(super) fn month_name(c: Cal, f: &Fields, style: &str) -> String {
    let i = f.code.0.clamp(1, 13) as usize - 1;
    let long = match c {
        Cal::Coptic => COPTIC[i],
        Cal::Ethiopic | Cal::Ethioaa => ETHIOPIC[i],
        Cal::Indian => INDIAN[i],
        Cal::Persian => PERSIAN[i],
        Cal::Hebrew => match f.code {
            (5, true) => "Adar I",
            (6, false) if c.is_leap_year(f.year) => "Adar II",
            _ => HEBREW[i],
        },
        Cal::Civil | Cal::Tabular | Cal::UmmAlQura => return if style == "short" { ISLAMIC[i].1.into() } else { ISLAMIC[i].0.into() },
        Cal::Chinese | Cal::Dangi => {
            let leap = if f.code.1 { "bis" } else { "" };
            if style == "narrow" {
                return format!("{}{}", i + 1, &leap[..leap.len().min(1)]);
            }
            return if style == "short" { format!("Mo{}{leap}", i + 1) } else { format!("{} Month{leap}", ORDINAL[i.min(11)]) };
        }
        _ => {
            let m = MONTHS[i.min(11)];
            return match style {
                "short" => m[..3].into(),
                "narrow" => m[..1].into(),
                _ => m.into(),
            };
        }
    };
    if style == "narrow" { (i + 1).to_string() } else { long.into() }
}
/// The name of a year in the cycle of sixty.
pub(super) fn year_name(y: i64) -> String {
    const STEMS: [&str; 10] = ["jia", "yi", "bing", "ding", "wu", "ji", "geng", "xin", "ren", "gui"];
    const BRANCHES: [&str; 12] = ["zi", "chou", "yin", "mao", "chen", "si", "wu", "wei", "shen", "you", "xu", "hai"];
    let n = (y - 4).rem_euclid(60) as usize;
    format!("{}-{}", STEMS[n % 10], BRANCHES[n % 12])
}

pub(super) fn era_name(c: Cal, d: Date, style: &str) -> String {
    let e = c.era(d).map_or("", |e| e.0);
    let japanese = match e {
        "meiji" => "Meiji",
        "taisho" => "Taishō",
        "showa" => "Shōwa",
        "heisei" => "Heisei",
        "reiwa" => "Reiwa",
        _ => "",
    };
    if !japanese.is_empty() {
        return if style == "narrow" { japanese[..1].into() } else { japanese.into() };
    }
    match (e, c) {
        ("ce", _) => ["AD", "Anno Domini", "A"][(style == "long") as usize + 2 * (style == "narrow") as usize],
        ("bce", _) => ["BC", "Before Christ", "B"][(style == "long") as usize + 2 * (style == "narrow") as usize],
        ("be", _) => "BE",
        ("roc", _) => "Minguo",
        ("broc", _) => "B.R.O.C.",
        ("am", Cal::Coptic) if style == "long" => "Anno Martyrum",
        ("am", _) => "AM",
        ("aa", _) => "AA",
        ("shaka", _) => "Śaka",
        ("ap", _) => "AP",
        ("ah", _) if style == "long" => "Anno Hegirae",
        ("ah", _) => "AH",
        ("bh", _) => "BH",
        _ => "",
    }
    .into()
}

impl DateFormat {
    /// A date in the order of ISO 8601.
    pub(super) fn iso_date(&self, p: &Parts) -> Text {
        let mut out = Text::new();
        let textual = matches!(self.month, "narrow" | "short" | "long");
        let month = match self.month {
            "long" => MONTHS[p.month as usize - 1].to_string(),
            "short" => MONTHS[p.month as usize - 1][..3].to_string(),
            "narrow" => MONTHS[p.month as usize - 1][..1].to_string(),
            _ => format!("{:02}", p.month),
        };
        let alone = self.year.is_empty() && self.month.is_empty();
        let day = if textual || alone { p.day.to_string() } else { format!("{:02}", p.day) };
        for (style, kind, text) in [(self.year, "year", p.year.to_string()), (self.month, "month", month), (self.day, "day", day)] {
            if style.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push(("literal", if textual { " " } else { "-" }.into()));
            }
            out.push((kind, text));
        }
        if !self.weekday.is_empty() {
            let name = DAYS[p.weekday as usize];
            let name = match self.weekday {
                "long" => name,
                "short" => &name[..3],
                _ => &name[..1],
            };
            if !out.is_empty() {
                out.push(("literal", ", ".into()));
            }
            out.push(("weekday", name.into()));
        }
        out
    }

    /// The format and the time that it has to be used with for something of
    /// `Temporal`.
    fn fit(&self, vm: &mut Vm, t: Temporal) -> Res<(DateFormat, f64)> {
        let mut f = self.clone();
        let cal = match t {
            Temporal::Date(_, c) | Temporal::DateTime(_, c) | Temporal::Zoned(.., c) if c != Cal::Iso => Some(c),
            Temporal::YearMonth(_, c) | Temporal::MonthDay(_, c) => Some(c),
            _ => None,
        };
        if let Some(c) = cal.filter(|&c| c != self.calendar) {
            let e = format!("Invalid calendar {} for a formatter with calendar {}", c.id(), self.calendar.id());
            return Err(vm.range_error(e));
        }
        let ms = match t {
            Temporal::Instant(n) | Temporal::Zoned(n, ..) => {
                if f.bare {
                    (f.year, f.month, f.day) = ("numeric", "numeric", "numeric");
                    (f.hour, f.minute, f.second) = ("numeric", "numeric", "numeric");
                }
                return Ok((f, n.div_euclid(1_000_000) as f64));
            }
            Temporal::DateTime(d, _) => d.ns(),
            Temporal::Date(d, _) | Temporal::YearMonth(d, _) | Temporal::MonthDay(d, _) => d.at(NOON).ns(),
            Temporal::Time(t) => t.ns_of_day(),
            Temporal::Duration(_) => return Err(vm.type_error("Durations need Intl.DurationFormat")),
        }
        .div_euclid(1_000_000) as f64;
        f.zone = Zone::Named(Tz::UTC);
        f.zone_name = "";
        // What there is to show: weekday, year, month, day and time.
        let (w, y, m, d, time) = match t {
            Temporal::DateTime(..) => (true, true, true, true, true),
            Temporal::Date(..) => (true, true, true, true, false),
            Temporal::YearMonth(..) => (false, true, true, false, false),
            Temporal::MonthDay(..) => (false, false, true, true, false),
            _ => (false, false, false, false, true),
        };
        if self.bare {
            // Without defaults there may still be an era or a zone.
            let pick = |b: bool| if b { "numeric" } else { "" };
            (f.year, f.month, f.day) = (pick(y), pick(m), pick(d));
            (f.hour, f.minute, f.second) = (pick(time), pick(time), pick(time));
            if !m {
                f.era = "";
            }
            return Ok((f, ms));
        }
        if m && !(w && y && d) && !f.date_style.is_empty() {
            f.month = match f.date_style {
                "full" | "long" => "long",
                "medium" => "short",
                _ => "numeric",
            };
            (f.year, f.day) = (if f.date_style == "short" { "2-digit" } else { "numeric" }, "numeric");
            f.date_style = "";
            f.time_style = "";
        }
        if !m {
            (f.date_style, f.era) = ("", "");
        }
        if !time {
            (f.time_style, f.period, f.hour, f.minute, f.second, f.fraction) = ("", "", "", "", "", 0);
        } else if matches!(f.time_style, "full" | "long") {
            f.time_style = "medium";
        }
        for (keep, field) in [(w, &mut f.weekday), (y, &mut f.year), (m, &mut f.month), (d, &mut f.day)] {
            if !keep {
                *field = "";
            }
        }
        if !y {
            f.era = "";
        }
        let any = [f.date_style, f.time_style, f.weekday, f.year, f.month, f.day, f.period, f.hour, f.minute, f.second];
        if any.iter().all(|s| s.is_empty()) && f.fraction == 0 {
            return Err(vm.type_error("The formatter has nothing that this Temporal object could show"));
        }
        Ok((f, ms))
    }
}

/// What a formatter was given: the format to use and the time.
pub(super) fn formattable(vm: &mut Vm, f: &DateFormat, v: Value) -> Res<(DateFormat, f64)> {
    match temporal::temporal(vm, v) {
        Some(Temporal::Zoned(..)) => Err(vm.type_error("Use toLocaleString() for Temporal.ZonedDateTime")),
        Some(t) => f.fit(vm, t),
        None => Ok((f.clone(), date_arg(vm, v)?)),
    }
}
/// The two ends of a range, which have to be alike.
pub(super) fn formattable_range(vm: &mut Vm, f: &DateFormat, a: Value, b: Value) -> Res<(DateFormat, f64, f64)> {
    let mut v = [a, b];
    for v in &mut v {
        if temporal::temporal(vm, *v).is_none() {
            *v = Value::Num(vm.to_number(*v)?);
        }
    }
    let kind = |vm: &Vm, v: Value| temporal::temporal(vm, v).map(|t| std::mem::discriminant(&t));
    if kind(vm, v[0]) != kind(vm, v[1]) {
        return Err(vm.type_error("Both ends of a range have to be of the same type"));
    }
    let (g, x) = formattable(vm, f, v[0])?;
    let (_, y) = formattable(vm, f, v[1])?;
    Ok((g, x, y))
}

/// `toLocaleString` of everything in `Temporal`.
pub(in super::super) fn temporal_to_locale(vm: &mut Vm, t: Temporal, args: &[Value]) -> Res {
    let (date, time) = match t {
        Temporal::Duration(r) => return duration::to_locale(vm, r, args),
        Temporal::Instant(_) | Temporal::DateTime(..) | Temporal::Zoned(..) => (true, true),
        Temporal::Time(_) => (false, true),
        _ => (true, false),
    };
    let mut options = arg(args, 1);
    let zone = match t {
        Temporal::Zoned(_, z, _) => Some(z),
        _ => None,
    };
    if zone.is_some() && !options.is_undefined() {
        let o = vm.to_object(options)?;
        let k = vm.heap.key("timeZone");
        if !vm.get(o, k)?.is_undefined() {
            return Err(vm.type_error("timeZone option can't be used with Temporal.ZonedDateTime"));
        }
        options = Value::Obj(o);
    }
    let mut f = new_date_format(vm, arg(args, 0), options, date, time, (date, time))?;
    match zone {
        Some(temporal::Zone::Named(z)) => f.zone = Zone::Named(z),
        Some(temporal::Zone::Fixed(m)) => f.zone = Zone::Fixed(m),
        None => {}
    }
    if zone.is_some() && f.bare && f.zone_name.is_empty() {
        f.zone_name = "short";
    }
    let (f, ms) = f.fit(vm, t)?;
    let s = plain(&f.parts(ms));
    Ok(vm.new_str(s))
}
