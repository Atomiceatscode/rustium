//! Calendars and arithmetic with dates in them.

use super::iso::*;
use super::moon;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cal {
    Iso,
    Gregory,
    Japanese,
    Buddhist,
    Roc,
    Coptic,
    Ethiopic,
    Ethioaa,
    Indian,
    Persian,
    Hebrew,
    Civil,
    Tabular,
    UmmAlQura,
    Chinese,
    Dangi,
}
pub const CALENDARS: [(Cal, &str); 16] = [
    (Cal::Buddhist, "buddhist"),
    (Cal::Chinese, "chinese"),
    (Cal::Coptic, "coptic"),
    (Cal::Dangi, "dangi"),
    (Cal::Ethioaa, "ethioaa"),
    (Cal::Ethiopic, "ethiopic"),
    (Cal::Gregory, "gregory"),
    (Cal::Hebrew, "hebrew"),
    (Cal::Indian, "indian"),
    (Cal::Civil, "islamic-civil"),
    (Cal::Tabular, "islamic-tbla"),
    (Cal::UmmAlQura, "islamic-umalqura"),
    (Cal::Iso, "iso8601"),
    (Cal::Japanese, "japanese"),
    (Cal::Persian, "persian"),
    (Cal::Roc, "roc"),
];

/// The number of a month and whether it is a leap month.
pub type Code = (u8, bool);

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Fields {
    pub year: i64,
    /// From 1, with leap months.
    pub month: i64,
    pub code: Code,
    pub day: i64,
}

/// Years, months, weeks and days.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Span {
    pub years: i64,
    pub months: i64,
    pub weeks: i64,
    pub days: i64,
}
impl Span {
    pub fn sign(self) -> i64 {
        [self.years, self.months, self.weeks, self.days].into_iter().find(|&v| v != 0).map_or(0, i64::signum)
    }
}

pub fn code_text(c: Code) -> String {
    format!("M{:02}{}", c.0, if c.1 { "L" } else { "" })
}
pub fn parse_code(s: &str) -> Option<Code> {
    let b = s.as_bytes();
    let good = matches!(b, [b'M', b'0'..=b'9', b'0'..=b'9'] | [b'M', b'0'..=b'9', b'0'..=b'9', b'L']);
    let n = if good { (b[1] - b'0') * 10 + b[2] - b'0' } else { return None };
    (n > 0 || b.len() == 4).then_some((n, b.len() == 4))
}

/// Days from 1970 to the first day of year 1.
const COPTIC: i64 = 103_605 - 719_163;
const ETHIOPIC: i64 = 2796 - 719_163;
const PERSIAN: i64 = 226_895 - 719_163;
const HEBREW: i64 = -1_373_427 - 719_163;
const CIVIL: i64 = 227_015 - 719_163;

/// How many days there are before a year of the Hebrew calendar.
fn hebrew_days(y: i64) -> i64 {
    let months = (235 * y - 234).div_euclid(19);
    let parts = 12_084 + 13_753 * months;
    let day = 29 * months + parts.div_euclid(25_920);
    day + ((3 * (day + 1)).rem_euclid(7) < 3) as i64
}
fn hebrew_new_year(y: i64) -> i64 {
    let (a, b, c) = (hebrew_days(y - 1), hebrew_days(y), hebrew_days(y + 1));
    let fix = if c - b == 356 { 2 } else { (b - a == 382) as i64 };
    HEBREW + b + fix
}
fn hebrew_leaps(y: i64) -> bool {
    (7 * y + 1).rem_euclid(19) < 7
}

fn eastern(c: Cal, y: i64) -> std::rc::Rc<moon::LunarYear> {
    moon::lunar_year(c == Cal::Dangi, y)
}
/// Months of the calendar of Mecca are known for these years only.
fn is_seen(y: i64) -> bool {
    (1300..=1600).contains(&y)
}
fn tabular(start: i64, y: i64, m: i64) -> i64 {
    start + (y - 1) * 354 + (3 + 11 * y).div_euclid(30) + 29 * (m - 1) + m / 2
}

impl Cal {
    /// Finds a calendar by any of its names.
    pub fn parse(s: &str) -> Option<Cal> {
        let s = s.to_ascii_lowercase();
        let s = match s.as_str() {
            "islamicc" => "islamic-civil",
            "ethiopic-amete-alem" => "ethioaa",
            s => s,
        };
        CALENDARS.iter().find(|c| c.1 == s).map(|c| c.0)
    }
    pub fn id(self) -> &'static str {
        CALENDARS.iter().find(|c| c.0 == self).map_or("", |c| c.1)
    }
    /// How years are counted when months are those of the Gregorian calendar.
    fn shift(self) -> Option<i64> {
        match self {
            Cal::Iso | Cal::Gregory | Cal::Japanese => Some(0),
            Cal::Buddhist => Some(543),
            Cal::Roc => Some(-1911),
            _ => None,
        }
    }

    /// The first day of a month, in days since 1970.
    fn start(self, y: i64, m: i64) -> i64 {
        if let Some(s) = self.shift() {
            return super::super::date::days_from_civil(y - s, m, 1);
        }
        match self {
            Cal::Coptic => COPTIC + 365 * (y - 1) + y.div_euclid(4) + 30 * (m - 1),
            Cal::Ethiopic => ETHIOPIC + 365 * (y - 1) + y.div_euclid(4) + 30 * (m - 1),
            Cal::Ethioaa => Cal::Ethiopic.start(y - 5500, m),
            Cal::Indian => {
                let first = super::super::date::days_from_civil(y + 78, 3, 22 - is_leap(y + 78) as i64);
                first + match m {
                    1 => 0,
                    2..=7 => 30 + is_leap(y + 78) as i64 + 31 * (m - 2),
                    _ => 185 + is_leap(y + 78) as i64 + 30 * (m - 7),
                }
            }
            Cal::Persian => PERSIAN + 365 * (y - 1) + (8 * y + 21).div_euclid(33) + if m <= 7 { 31 * (m - 1) } else { 30 * (m - 1) + 6 },
            Cal::Hebrew => {
                let first = hebrew_new_year(y);
                let long = hebrew_new_year(y + 1) - first;
                let leap = hebrew_leaps(y);
                (1..m).fold(first, |at, m| at + hebrew_month(long, leap, m))
            }
            Cal::Civil => tabular(CIVIL, y, m),
            Cal::Tabular => tabular(CIVIL - 1, y, m),
            Cal::UmmAlQura if is_seen(y) => moon::mecca_month((y - 1300) * 12 + m - 1),
            Cal::UmmAlQura => tabular(CIVIL, y, m),
            _ => eastern(self, y).starts[(m - 1) as usize],
        }
    }
    pub fn months_in_year(self, y: i64) -> i64 {
        match self {
            Cal::Coptic | Cal::Ethiopic | Cal::Ethioaa => 13,
            Cal::Hebrew => 12 + hebrew_leaps(y) as i64,
            Cal::Chinese | Cal::Dangi => eastern(self, y).starts.len() as i64 - 1,
            _ => 12,
        }
    }
    pub fn days_in_month(self, y: i64, m: i64) -> i64 {
        let next = if m < self.months_in_year(y) { self.start(y, m + 1) } else { self.start(y + 1, 1) };
        next - self.start(y, m)
    }
    pub fn days_in_year(self, y: i64) -> i64 {
        self.start(y + 1, 1) - self.start(y, 1)
    }
    pub fn is_leap_year(self, y: i64) -> bool {
        match self {
            Cal::Hebrew | Cal::Chinese | Cal::Dangi => self.months_in_year(y) > 12,
            Cal::Civil | Cal::Tabular | Cal::UmmAlQura => self.days_in_year(y) > 354,
            _ => self.days_in_year(y) > 365,
        }
    }
    pub fn code_of(self, y: i64, m: i64) -> Code {
        let leap = match self {
            Cal::Hebrew if hebrew_leaps(y) => 5,
            Cal::Chinese | Cal::Dangi => match eastern(self, y).leap {
                Some(l) => l as i64,
                None => return (m as u8, false),
            },
            _ => return (m as u8, false),
        };
        // It has the number of the one before it.
        ((m - (m > leap) as i64) as u8, m == leap + 1)
    }
    /// Which month of a year has a code, if there is one.
    pub fn month_of(self, y: i64, c: Code) -> Option<i64> {
        (1..=self.months_in_year(y)).find(|&m| self.code_of(y, m) == c)
    }
    /// Whether any year has a month with that code.
    pub fn has_code(self, c: Code) -> bool {
        let most = if matches!(self, Cal::Coptic | Cal::Ethiopic | Cal::Ethioaa) { 13 } else { 12 };
        match self {
            Cal::Hebrew if c.1 => c.0 == 5,
            Cal::Chinese | Cal::Dangi if c.1 => (1..=12).contains(&c.0),
            _ => !c.1 && (1..=most).contains(&c.0),
        }
    }
    /// The month to use for a code in a year that may not have it.
    fn near_month(self, y: i64, c: Code) -> i64 {
        self.month_of(y, c).or_else(|| self.month_of(y, if self == Cal::Hebrew { (6, false) } else { (c.0, false) })).unwrap_or(1)
    }

    pub fn fields(self, d: Date) -> Fields {
        if let Some(s) = self.shift() {
            return Fields { year: d.year as i64 + s, month: d.month as i64, code: (d.month, false), day: d.day as i64 };
        }
        let n = d.days();
        let mut y = match self {
            Cal::Coptic => (n - COPTIC) * 4 / 1461 + 1,
            Cal::Ethiopic => (n - ETHIOPIC) * 4 / 1461 + 1,
            Cal::Ethioaa => (n - ETHIOPIC) * 4 / 1461 + 5501,
            Cal::Indian => d.year as i64 - 78,
            Cal::Persian => d.year as i64 - 621,
            Cal::Hebrew => d.year as i64 + 3761,
            Cal::Civil | Cal::Tabular | Cal::UmmAlQura => (n - CIVIL) * 30 / 10_631 + 1,
            _ => d.year as i64,
        };
        while self.start(y, 1) > n {
            y -= 1;
        }
        while self.start(y + 1, 1) <= n {
            y += 1;
        }
        let mut month = self.months_in_year(y);
        while self.start(y, month) > n {
            month -= 1;
        }
        Fields { year: y, month, code: self.code_of(y, month), day: n - self.start(y, month) + 1 }
    }
    pub fn date(self, y: i64, m: i64, d: i64) -> Date {
        Date::from_days((self.start(y, m) + d - 1).clamp(-400_000_000, 400_000_000))
    }

    pub fn has_eras(self) -> bool {
        !matches!(self, Cal::Iso | Cal::Chinese | Cal::Dangi)
    }
    pub fn era(self, d: Date) -> Option<(&'static str, i64)> {
        let y = self.fields(d).year;
        let two = |after, before| if y > 0 { (after, y) } else { (before, 1 - y) };
        Some(match self {
            Cal::Japanese => match JAPAN.iter().find(|e| d >= e.1) {
                Some(e) => (e.0, y - e.1.year as i64 + 1 + if e.0 == "meiji" { 5 } else { 0 }),
                None => two("ce", "bce"),
            },
            Cal::Gregory => two("ce", "bce"),
            Cal::Roc => two("roc", "broc"),
            Cal::Buddhist => ("be", y),
            Cal::Coptic | Cal::Hebrew => ("am", y),
            Cal::Ethiopic if y > 0 => ("am", y),
            Cal::Ethiopic => ("aa", y + 5500),
            Cal::Ethioaa => ("aa", y),
            Cal::Indian => ("shaka", y),
            Cal::Persian => ("ap", y),
            Cal::Civil | Cal::Tabular | Cal::UmmAlQura => two("ah", "bh"),
            _ => return None,
        })
    }
    /// The year that an era and a year of it mean.
    pub fn year_in(self, era: &str, y: i64) -> Option<i64> {
        Some(match (self, era) {
            (Cal::Gregory | Cal::Japanese, "ce" | "ad") | (Cal::Roc, "roc" | "minguo") => y,
            (Cal::Gregory | Cal::Japanese, "bce" | "bc") | (Cal::Roc, "broc" | "before-roc" | "minguo-qian") => 1 - y,
            (Cal::Japanese, e) => {
                let e = JAPAN.iter().find(|x| x.0 == e)?;
                y + e.1.year as i64 - 1 - if e.0 == "meiji" { 5 } else { 0 }
            }
            (Cal::Buddhist, "be") | (Cal::Coptic | Cal::Hebrew | Cal::Ethiopic, "am") | (Cal::Ethioaa, "aa") => y,
            (Cal::Ethiopic, "aa") => y - 5500,
            (Cal::Indian, "shaka") | (Cal::Persian, "ap") => y,
            (Cal::Civil | Cal::Tabular | Cal::UmmAlQura, "ah") => y,
            (Cal::Civil | Cal::Tabular | Cal::UmmAlQura, "bh") => 1 - y,
            _ => return None,
        })
    }

    /// A date from its parts. Without `strict`, what is too large becomes the
    /// largest that there is.
    pub fn resolve(self, y: i64, month: Option<i64>, code: Option<Code>, day: i64, strict: bool) -> Maybe<Date> {
        if y.abs() > 400_000 {
            return bad("Year is outside of the supported range");
        }
        let m = match (month, code) {
            (_, Some(c)) => {
                if !self.has_code(c) {
                    return bad(format!("Month code {} is not valid for calendar {}", code_text(c), self.id()));
                }
                let found = self.month_of(y, c);
                if strict && found.is_none() {
                    return bad(format!("There is no month {} in year {y}", code_text(c)));
                }
                let m = found.unwrap_or_else(|| self.near_month(y, c));
                if month.is_some_and(|o| o != m) {
                    return bad("Month and month code must agree");
                }
                m
            }
            (Some(m), None) => {
                let most = self.months_in_year(y);
                if strict && m > most {
                    return bad(format!("There is no month {m} in year {y}"));
                }
                m.min(most)
            }
            _ => return bad("A month is needed"),
        };
        let most = self.days_in_month(y, m);
        if strict && day > most {
            return bad(format!("There is no day {day} in that month"));
        }
        Ok(self.date(y, m, day.min(most)))
    }

    /// Goes some months further.
    fn step(self, mut y: i64, mut m: i64, by: i64) -> (i64, i64) {
        if !matches!(self, Cal::Hebrew | Cal::Chinese | Cal::Dangi) {
            let n = self.months_in_year(y);
            let all = y * n + m - 1 + by;
            return (all.div_euclid(n), all.rem_euclid(n) + 1);
        }
        m += by;
        // Nineteen years always have 235 months.
        if m.abs() > 1000 {
            let k = m / 235;
            (y, m) = (y + k * 19, m - k * 235);
        }
        while m < 1 {
            y -= 1;
            m += self.months_in_year(y);
        }
        while m > self.months_in_year(y) {
            m -= self.months_in_year(y);
            y += 1;
        }
        (y, m)
    }

    pub fn add(self, d: Date, s: Span, strict: bool) -> Maybe<Date> {
        let far = || bad("Date is outside of the supported range");
        if s.years.abs() > 1_000_000 || s.months.abs() > 13_000_000 || s.weeks.abs() > 100_000_000 || s.days.abs() > 600_000_000 {
            return far();
        }
        let mut d = d;
        if s.years != 0 || s.months != 0 {
            let f = self.fields(d);
            let y = f.year + s.years;
            if y.abs() > 400_000 {
                return far();
            }
            let m = match self.month_of(y, f.code) {
                Some(m) => m,
                None if strict => return bad(format!("There is no month {} in year {y}", code_text(f.code))),
                None => self.near_month(y, f.code),
            };
            let (y, m) = self.step(y, m, s.months);
            if y.abs() > 400_000 {
                return far();
            }
            let most = self.days_in_month(y, m);
            if strict && f.day > most {
                return bad(format!("There is no day {} in that month", f.day));
            }
            d = self.date(y, m, f.day.min(most));
        }
        let n = d.days() + s.weeks * 7 + s.days;
        if n.abs() > 200_000_000 {
            return far();
        }
        Date::from_days(n).check()
    }

    /// What has to be added to one date to get another.
    pub fn until(self, a: Date, b: Date, largest: Unit) -> Span {
        let sign = b.cmp(&a) as i64;
        let mut s = Span::default();
        if sign == 0 {
            return s;
        }
        if largest <= Unit::Month {
            let (f, t) = (self.fields(a), self.fields(b));
            let past = |x: (i64, i64, i64), y: (i64, i64, i64)| if sign > 0 { x > y } else { x < y };
            let rank = |c: Code| c.0 as i64 * 2 + c.1 as i64;
            // Whether years and months lead beyond the other date.
            let beyond = |years: i64, months: i64| {
                let y = f.year + years;
                if past((y, rank(f.code), f.day), (t.year, rank(t.code), t.day)) && months == 0 {
                    return true;
                }
                let (y, m) = self.step(y, self.near_month(y, f.code), months);
                past((y, m, f.day), (t.year, t.month, t.day))
            };
            let years = t.year - f.year;
            if largest == Unit::Year {
                s.years = years;
                while s.years != 0 && beyond(s.years, 0) {
                    s.years -= sign;
                }
            } else {
                // Not less than twelve for each full year between.
                s.months = (years.abs() - 1).max(0) * 12 * sign;
            }
            while !beyond(s.years, s.months + sign) {
                s.months += sign;
            }
        }
        let days = match self.add(a, s, false) {
            Ok(d) => b.days() - d.days(),
            Err(_) => 0,
        };
        if largest == Unit::Week {
            s.weeks = days / 7;
        }
        s.days = days - s.weeks * 7;
        s
    }

    /// The date that stands for a month and a day in no particular year: the
    /// last one before 1973, if possible.
    pub fn reference(self, code: Code, day: i64, strict: bool) -> Maybe<Date> {
        if !self.has_code(code) {
            return bad(format!("Month code {} is not valid for calendar {}", code_text(code), self.id()));
        }
        let last = Date { year: 1972, month: 12, day: 31 };
        let lunar = matches!(self, Cal::Chinese | Cal::Dangi);
        // Leap months that are not known to occur, or not with 30 days.
        if lunar && code.1 && (matches!(code.0, 1 | 12) || day > 29 && !(3..=7).contains(&code.0)) {
            return if strict { bad("There is no such day in any year") } else { self.reference((code.0, false), day, false) };
        }
        let top = self.fields(last).year;
        let mut best: Option<(i64, Date)> = None;
        for y in (top - if lunar { 72 } else { 300 }..=top).rev().chain(top + 1..top + 80) {
            let Some(m) = self.month_of(y, code) else { continue };
            let most = self.days_in_month(y, m);
            let d = self.date(y, m, day.min(most));
            if y == top && d > last {
                continue;
            }
            if best.is_none_or(|b| b.0 < day.min(most)) {
                best = Some((day.min(most), d));
            }
            if most >= day {
                break;
            }
        }
        match best {
            Some((n, _)) if strict && n < day => bad("There is no such day in any year"),
            Some((_, d)) => Ok(d),
            None if !strict && code.1 => self.reference((code.0, false), day, strict),
            None => bad("There is no such month"),
        }
    }
}

/// The length of a month in a Hebrew year of some length.
fn hebrew_month(year: i64, leap: bool, m: i64) -> i64 {
    match m {
        2 => 29 + (year % 10 == 5) as i64,
        3 => 30 - (year % 10 == 3) as i64,
        6 if leap => 30,
        _ => {
            let m = if leap && m > 6 { m - 1 } else { m };
            30 - (m % 2 == 0) as i64
        }
    }
}

/// The eras of Japan, the newest first.
const JAPAN: [(&str, Date); 5] = [
    ("reiwa", Date { year: 2019, month: 5, day: 1 }),
    ("heisei", Date { year: 1989, month: 1, day: 8 }),
    ("showa", Date { year: 1926, month: 12, day: 25 }),
    ("taisho", Date { year: 1912, month: 7, day: 30 }),
    ("meiji", Date { year: 1873, month: 1, day: 1 }),
];
