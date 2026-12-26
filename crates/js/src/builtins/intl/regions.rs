//! How English differs by country: the order and width of the parts of a date,
//! the clock, the names of time zones and the marks in numbers.

use super::*;

/// The countries with their own English.
const REGIONS: &str = "001 150 AE AG AI AS AT AU BB BE BI BM BS BW BZ CA CC CH CK CM CX CY CZ DE DG DK DM EE ER ES FI FJ FK FM FR GB GD GE \
    GG GH GI GM GS GU GY HK HU ID IE IL IM IN IO IT JE JM JP KE KI KN KY LC LR LS LT LV MG MH MO MP MS MT MU MV MW MY NA NF NG NL NO NR NU NZ \
    PG PH PK PL PN PR PT PW RO RW SB SC SD SE SG SH SI SK SL SS SX SZ TC TK TO TT TV TZ UA UG UM US VC VG VI VU WS ZA ZM ZW";
/// Those with a clock of 24 hours.
const LONG_DAY: &str = "150 AI AT BE BI BW BZ CC CH CK CM CX CZ DE DG DK EE ES FI FK FR GB GE GG GI GS HU ID IE IL IM IO IT JE JP KE LT LV MG \
    MS MT MU MV NF NG NL NO NR NU PL PN PT RO RW SC SE SH SI SK SX TK TV TZ UA UG ZA ZW";

pub fn is_known(region: &str) -> bool {
    REGIONS.split_whitespace().any(|r| r == region)
}

/// The country of a locale such as `en-GB`.
pub fn region(locale: &str) -> &str {
    locale.strip_prefix("en-").unwrap_or("US")
}

/// Whether the month goes before the day in words.
pub fn is_american(r: &str) -> bool {
    matches!(r, "US" | "AS" | "BI" | "GU" | "MH" | "MP" | "PH" | "PR" | "UM" | "VI")
}
pub fn is_month_first(r: &str) -> bool {
    is_american(r) || matches!(r, "CA" | "JP")
}

pub fn cycle(r: &str) -> &'static str {
    if LONG_DAY.split_whitespace().any(|x| x == r) {
        "h23"
    } else {
        "h12"
    }
}

/// The words for the halves of a day.
pub fn half(r: &str, morning: bool) -> &'static str {
    let i = !morning as usize;
    if is_american(r) || matches!(r, "AE" | "JP") {
        ["AM", "PM"][i]
    } else if matches!(r, "CA" | "IE") {
        ["a.m.", "p.m."][i]
    } else {
        ["am", "pm"][i]
    }
}

/// What stands between hours and minutes.
pub fn time_mark(r: &str) -> &'static str {
    if matches!(r, "DK" | "FI" | "ID") {
        "."
    } else {
        ":"
    }
}

pub fn short_month(r: &str, month: usize, alone: bool) -> &'static str {
    match (month, r) {
        (6, "AU") if !alone => "June",
        (7, "AU") if !alone => "July",
        (9, _) if !is_month_first(r) && r != "AE" => "Sept",
        _ => &MONTHS[month - 1][..3],
    }
}

/// How a date in numbers looks.
pub struct Numeric {
    /// The order of the parts, as in `dmy`.
    pub order: &'static str,
    pub mark: &'static str,
    /// Whether day and month always have two digits.
    pub day: bool,
    pub month: bool,
}

/// The form of a numeric date for the parts in it, with the widths asked for.
pub fn numeric(r: &str, year: &str, month: &str, day: &str, weekday: bool) -> Numeric {
    let mark = match r {
        "CA" => "-",
        "SE" if !year.is_empty() => "-",
        "CH" => ".",
        _ => "/",
    };
    let same = [month, day].iter().all(|s| *s != "2-digit");
    let given = (day == "2-digit", month == "2-digit");
    let (order, (d, m)) = match (year.is_empty(), day.is_empty()) {
        // Only one part, as it was asked for.
        _ if month.is_empty() => ("ymd", given),
        // Month and year.
        (false, true) if is_american(r) => ("my", given),
        (false, true) if matches!(r, "CA" | "SE") => ("ym", (true, true)),
        (false, true) => ("my", (true, true)),
        (true, true) => ("m", given),
        // Month and day.
        (true, false) => {
            let one = is_american(r) || matches!(r, "JP" | "AU" | "BE" | "IE" | "ZW") || r == "NZ" && !weekday;
            let order = match r {
                "ZA" if given != (true, true) => "md",
                "CA" => "md",
                _ if is_american(r) || r == "JP" => "md",
                _ => "dm",
            };
            (order, if r == "ZA" { (true, true) } else if same { (!one, !one) } else { given })
        }
        (false, false) => {
            let full = year == "numeric";
            let usual = match r {
                _ if is_american(r) => (false, false),
                "HK" | "NZ" if weekday => (true, true),
                "BE" | "HK" | "IE" | "IN" | "ZW" => (false, false),
                "AU" | "SG" => (full, full),
                "NZ" => (false, true),
                _ => (true, true),
            };
            let order = match r {
                _ if is_american(r) => "mdy",
                "CA" | "JP" | "SE" | "ZA" => "ymd",
                _ => "dmy",
            };
            let fixed = full && matches!(r, "AU" | "SG" | "BW" | "BZ");
            (order, if same || fixed { usual } else { given })
        }
    };
    Numeric { order, mark, day: d, month: m }
}

/// The parts of the short style: widths of day and month, and of the year.
pub fn short_style(r: &str) -> (&'static str, &'static str) {
    match r {
        _ if is_american(r) => ("numeric", "2-digit"),
        "AU" | "SG" => ("numeric", "2-digit"),
        "BE" | "BW" | "BZ" | "IN" => ("2-digit", "2-digit"),
        "HK" | "ZW" => ("numeric", "numeric"),
        _ => ("2-digit", "numeric"),
    }
}

/// Whether the day has two digits next to the name of a month.
pub fn pads_day(r: &str, weekday: &str, month: &str, year: bool) -> bool {
    match r {
        "BW" | "BZ" | "ZA" | "ZW" => month == "short" || !weekday.is_empty() && !(weekday == "long" && year),
        "MT" => month == "short" && (weekday.is_empty() || weekday == "short" && year),
        _ => false,
    }
}
/// The same for the styles.
pub fn pads_style(r: &str, style: &str) -> bool {
    match style {
        "full" => matches!(r, "BW" | "BZ" | "ZA" | "ZW"),
        "long" => matches!(r, "BW" | "BZ" | "MT" | "ZA" | "ZW"),
        "medium" => matches!(r, "BE" | "BW" | "BZ" | "MT" | "PK" | "ZA" | "ZW"),
        _ => false,
    }
}

/// What stands between the weekday and the rest of a date.
pub fn weekday_mark(r: &str, weekday: &str, month: &str, year: bool) -> &'static str {
    let words = matches!(month, "short" | "long" | "narrow");
    let bare = match r {
        "GB" => !year,
        "AU" => words && (weekday == "long" || month == "long"),
        "IE" => words && year,
        "MV" => words && year && (weekday == "long" || month == "long"),
        _ => false,
    };
    if bare {
        " "
    } else {
        ", "
    }
}

/// The marks in numbers: for groups and for the fraction.
pub fn number_marks(r: &str, currency: bool) -> (&'static str, &'static str) {
    match r {
        "CH" => ("'", "."),
        "AT" if currency => ("\u{a0}", ","),
        "ID" | "ZA" => (if r == "ID" { "." } else { "\u{a0}" }, ","),
        _ if currency => (",", "."),
        "AT" | "BE" | "DE" | "DK" | "ES" | "IT" | "NL" | "PL" | "RO" | "SI" => (".", ","),
        "CZ" | "EE" | "FI" | "FR" | "GE" | "HU" | "LT" | "LV" | "NO" | "PT" | "SE" | "SK" | "UA" => ("\u{a0}", ","),
        _ => (",", "."),
    }
}

// ---- time zones -------------------------------------------------------

/// Standard time, summer time and the place by which a zone is known.
struct Names {
    standard: &'static str,
    summer: &'static str,
    place: &'static str,
}

fn names(zone: &str) -> Option<Names> {
    static ZONES: &str = include_str!("zones.txt");
    for line in ZONES.lines().filter(|l| !l.starts_with('#')) {
        let mut f = line.split('|');
        let (standard, summer, list) = (f.next()?, f.next()?, f.next()?);
        for z in list.split(',') {
            let (id, place) = z.split_once('=').unwrap_or((z, ""));
            if id == zone {
                let place = if place.is_empty() { id.rsplit('/').next()? } else { place };
                return Some(Names { standard, summer: if summer.is_empty() { standard } else { summer }, place });
            }
        }
    }
    None
}

/// The short names, which people know only in some countries.
fn letters(standard: &str, zone: &str, r: &str) -> Option<&'static str> {
    let (s, known) = match standard {
        "Eastern Standard Time" => ("EST", "US CA"),
        "Central Standard Time" => ("CST", "US CA"),
        "Mountain Standard Time" => ("MST", "US CA"),
        "Pacific Standard Time" => ("PST", "US CA"),
        "Alaska Standard Time" => ("AKST", "US CA"),
        "Atlantic Standard Time" => ("AST", "US CA"),
        "Hawaii-Aleutian Standard Time" if zone == "America/Adak" => ("HAST", "US CA"),
        "Hawaii-Aleutian Standard Time" => ("HST", "US CA"),
        "Newfoundland Standard Time" => ("NST", "CA"),
        "St. Pierre & Miquelon Standard Time" => ("PMST", "CA"),
        "Central European Standard Time" => ("CET", "GB"),
        "Eastern European Standard Time" => ("EET", "GB"),
        "Western European Standard Time" => ("WET", "GB"),
        "Gulf Standard Time" => ("GST", "GB IN"),
        "India Standard Time" => ("IST", "IN"),
        "Australian Eastern Standard Time" => ("AEST", "AU NZ"),
        "Australian Central Standard Time" => ("ACST", "AU NZ"),
        "Australian Western Standard Time" => ("AWST", "AU NZ"),
        "Australian Central Western Standard Time" => ("ACWST", "AU NZ"),
        "Lord Howe Standard Time" => ("LHST", "AU NZ"),
        "New Zealand Standard Time" => ("NZST", "AU NZ"),
        "Chatham Standard Time" => ("CHAST", "NZ"),
        "East Africa Time" => ("EAT", "ZA"),
        "West Africa Time" => ("WAT", "ZA"),
        "Central Africa Time" => ("CAT", "ZA"),
        "South Africa Standard Time" => ("SAST", "ZA"),
        _ => return None,
    };
    let own = known.split(' ').any(|k| k == r);
    let american = known.starts_with("US") && matches!(r, "AS" | "BI" | "GU" | "PH" | "PR" | "UM" | "VI");
    (own || american).then_some(s)
}

/// The distance from Greenwich, as in `GMT+5:30`.
fn distance(offset: i32, long: bool) -> String {
    let sign = if offset < 0 { '-' } else { '+' };
    match (offset.abs() / 60, offset.abs() % 60) {
        (h, m) if long => format!("GMT{sign}{h:02}:{m:02}"),
        (h, 0) => format!("GMT{sign}{h}"),
        (h, m) => format!("GMT{sign}{h}:{m:02}"),
    }
}

pub fn zone_text(zone: Zone, t: f64, style: &str, r: &str) -> String {
    let offset = (zone.offset(t) / 60_000.0).trunc() as i32;
    let long = style.starts_with("long");
    let plain = distance(offset, long);
    let Zone::Named(z) = zone else { return plain };
    if style.ends_with("Offset") {
        return plain;
    }
    let generic = style.ends_with("Generic");
    if z == Tz::UTC {
        return match style {
            "long" => "Coordinated Universal Time".into(),
            "short" => "UTC".into(),
            _ => plain,
        };
    }
    let id = crate::builtins::temporal::zone::intl_name(z);
    let Some(n) = names(id) else { return plain };
    let place = || format!("{} Time", n.place.replace('_', " "));
    let greenwich = n.standard == "Greenwich Mean Time";
    if greenwich && n.summer == n.standard {
        return if long { n.standard } else { "GMT" }.into();
    }
    // Ireland has it the other way round in the database.
    let summer = if id == "Europe/Dublin" { offset != 0 } else { date::is_daylight_time(z, t) };
    if generic {
        const HALF_YEAR: f64 = 182.0 * 86_400_000.0;
        let changes = zone.offset(t - HALF_YEAR) != zone.offset(t) || zone.offset(t + HALF_YEAR) != zone.offset(t);
        if greenwich || n.standard.is_empty() {
            return place();
        }
        if long {
            return if changes { n.standard.replace(" Standard", "") } else { n.standard.into() };
        }
        return match letters(n.standard, id, r) {
            Some(s) if changes && s.ends_with("ST") => s.replace("ST", "T"),
            Some(s) => s.into(),
            None => place(),
        };
    }
    if greenwich {
        return match (summer, long) {
            (false, _) => plain,
            (true, true) => n.summer.into(),
            (true, false) if r == "GB" && id == "Europe/London" => "BST".into(),
            (true, false) if r == "IE" && id == "Europe/Dublin" => "IST".into(),
            _ => plain,
        };
    }
    if long {
        return if n.standard.is_empty() { plain } else { if summer { n.summer } else { n.standard }.into() };
    }
    match letters(n.standard, id, r) {
        Some(s) if !summer => s.into(),
        Some(s) if s.ends_with("ET") => s.replace("ET", "EST"),
        Some(s) => s.replace("ST", "DT"),
        None => plain,
    }
}

/// The name of a zone after a date as `toString` writes it.
pub fn full_name(zone: Tz, t: f64) -> String {
    let n = names(crate::builtins::temporal::zone::intl_name(zone));
    if n.is_some_and(|n| n.standard == "Greenwich Mean Time") && date::offset_at(zone, t) == 0.0 {
        return "Greenwich Mean Time".into();
    }
    zone_text(Zone::Named(zone), t, "long", "US")
}
