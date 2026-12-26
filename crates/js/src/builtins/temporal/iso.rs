//! Dates, times and exact time in the ISO 8601 calendar, how they are rounded
//! and how they are read and written.

use super::super::date::days_from_civil;
use std::cmp::Ordering;
use std::fmt::Write;

/// What is wrong with some values. It becomes a `RangeError`.
pub type Maybe<T> = Result<T, String>;

pub fn bad<T>(s: impl Into<String>) -> Maybe<T> {
    Err(s.into())
}

pub const DAY: i128 = 86_400_000_000_000;
/// The last instant that there is, in nanoseconds since 1970.
pub const LIMIT: i128 = 8_640_000_000_000_000_000_000;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct Date {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct Time {
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub ms: u16,
    pub us: u16,
    pub ns: u16,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct DateTime {
    pub date: Date,
    pub time: Time,
}

pub fn is_leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}
pub fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 => 28 + is_leap(y) as i64,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl Date {
    /// Days since 1970.
    pub fn days(self) -> i64 {
        days_from_civil(self.year as i64, self.month as i64, self.day as i64)
    }
    /// The date some days after 1970, as long as its year is sensible.
    pub fn from_days(n: i64) -> Date {
        let (year, month, day) = super::super::date::civil_from_days(n);
        Date { year: year as i32, month: month as u8, day: day as u8 }
    }
    pub fn plus(self, days: i64) -> Date {
        Date::from_days((self.days() + days).clamp(-400_000_000, 400_000_000))
    }
    /// A date from any numbers, if there is such a date.
    pub fn valid(y: f64, m: f64, d: f64) -> Option<Date> {
        if !(-999_999.0..=999_999.0).contains(&y) || !(1.0..=12.0).contains(&m) || d < 1.0 || d > days_in_month(y as i64, m as i64) as f64 {
            return None;
        }
        Some(Date { year: y as i32, month: m as u8, day: d as u8 })
    }
    /// Whether a day has any instant that can be told.
    pub fn is_within(self) -> bool {
        (-100_000_001..=100_000_000).contains(&self.days())
    }
    pub fn check(self) -> Maybe<Date> {
        if self.is_within() { Ok(self) } else { bad("Date is outside of the supported range") }
    }
    pub fn at(self, time: Time) -> DateTime {
        DateTime { date: self, time }
    }
    /// From Monday, which is 1.
    pub fn weekday(self) -> i64 {
        (self.days() + 3).rem_euclid(7) + 1
    }
    pub fn day_of_year(self) -> i64 {
        self.days() - Date { month: 1, day: 1, ..self }.days() + 1
    }
    /// The number of the week and the year that it is in.
    pub fn week(self) -> (i64, i64) {
        // The week is in the year of its Thursday.
        let thursday = self.plus(4 - self.weekday());
        ((thursday.day_of_year() - 1) / 7 + 1, thursday.year as i64)
    }
}

pub const NOON: Time = Time { hour: 12, minute: 0, second: 0, ms: 0, us: 0, ns: 0 };

impl Time {
    pub const MIDNIGHT: Time = Time { hour: 0, minute: 0, second: 0, ms: 0, us: 0, ns: 0 };
    pub fn ns_of_day(self) -> i128 {
        let s = self.hour as i128 * 3600 + self.minute as i128 * 60 + self.second as i128;
        s * 1_000_000_000 + self.ms as i128 * 1_000_000 + self.us as i128 * 1000 + self.ns as i128
    }
    /// The time of day after some nanoseconds, and how many days later.
    pub fn from_ns(n: i128) -> (i64, Time) {
        let r = n.rem_euclid(DAY) as u64;
        let t = Time {
            hour: (r / 3_600_000_000_000) as u8,
            minute: (r / 60_000_000_000 % 60) as u8,
            second: (r / 1_000_000_000 % 60) as u8,
            ms: (r / 1_000_000 % 1000) as u16,
            us: (r / 1000 % 1000) as u16,
            ns: (r % 1000) as u16,
        };
        (n.div_euclid(DAY) as i64, t)
    }
    /// From hours to nanoseconds.
    pub fn valid(v: [f64; 6]) -> Option<Time> {
        let max = [23.0, 59.0, 59.0, 999.0, 999.0, 999.0];
        v.iter().zip(max).all(|(v, m)| (0.0..=m).contains(v)).then(|| Time::made_of(v))
    }
    pub fn constrained(v: [f64; 6]) -> Time {
        let max = [23.0, 59.0, 59.0, 999.0, 999.0, 999.0];
        let mut v = v;
        v.iter_mut().zip(max).for_each(|(v, m)| *v = v.clamp(0.0, m));
        Time::made_of(v)
    }
    fn made_of(v: [f64; 6]) -> Time {
        Time { hour: v[0] as u8, minute: v[1] as u8, second: v[2] as u8, ms: v[3] as u16, us: v[4] as u16, ns: v[5] as u16 }
    }
    pub fn fields(self) -> [f64; 6] {
        [self.hour as f64, self.minute as f64, self.second as f64, self.ms as f64, self.us as f64, self.ns as f64]
    }
}

impl DateTime {
    /// As if it was in UTC.
    pub fn ns(self) -> i128 {
        self.date.days() as i128 * DAY + self.time.ns_of_day()
    }
    pub fn from_ns(n: i128) -> DateTime {
        let (days, time) = Time::from_ns(n);
        Date::from_days(days).at(time)
    }
    pub fn is_within(self) -> bool {
        let n = self.ns();
        n > -LIMIT - DAY && n < LIMIT + DAY
    }
    pub fn check(self) -> Maybe<DateTime> {
        if self.is_within() { Ok(self) } else { bad("Date and time are outside of the supported range") }
    }
}

pub fn check_instant(n: i128) -> Maybe<i128> {
    if n.abs() <= LIMIT { Ok(n) } else { bad("Instant is outside of the supported range") }
}

// ---- units and rounding -----------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Unit {
    Year,
    Month,
    Week,
    Day,
    Hour,
    Minute,
    Second,
    Ms,
    Us,
    Ns,
}
pub const UNITS: [(Unit, &str, &str); 10] = [
    (Unit::Year, "year", "years"),
    (Unit::Month, "month", "months"),
    (Unit::Week, "week", "weeks"),
    (Unit::Day, "day", "days"),
    (Unit::Hour, "hour", "hours"),
    (Unit::Minute, "minute", "minutes"),
    (Unit::Second, "second", "seconds"),
    (Unit::Ms, "millisecond", "milliseconds"),
    (Unit::Us, "microsecond", "microseconds"),
    (Unit::Ns, "nanosecond", "nanoseconds"),
];

impl Unit {
    pub fn larger(self, o: Unit) -> Unit {
        self.min(o)
    }
    /// Years, months and weeks, which are not always equally long.
    pub fn is_calendar(self) -> bool {
        self < Unit::Day
    }
    pub fn is_date(self) -> bool {
        self <= Unit::Day
    }
    pub fn ns(self) -> i128 {
        match self {
            Unit::Hour => 3_600_000_000_000,
            Unit::Minute => 60_000_000_000,
            Unit::Second => 1_000_000_000,
            Unit::Ms => 1_000_000,
            Unit::Us => 1000,
            Unit::Ns => 1,
            _ => DAY,
        }
    }
    /// How many of them are in the next larger one.
    pub fn most(self) -> Option<i128> {
        match self {
            Unit::Hour => Some(24),
            Unit::Minute | Unit::Second => Some(60),
            Unit::Ms | Unit::Us | Unit::Ns => Some(1000),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Ceil,
    Floor,
    Expand,
    Trunc,
    HalfCeil,
    HalfFloor,
    HalfExpand,
    HalfTrunc,
    HalfEven,
}
pub const MODES: [(Mode, &str); 9] = [
    (Mode::Ceil, "ceil"),
    (Mode::Floor, "floor"),
    (Mode::Expand, "expand"),
    (Mode::Trunc, "trunc"),
    (Mode::HalfCeil, "halfCeil"),
    (Mode::HalfFloor, "halfFloor"),
    (Mode::HalfExpand, "halfExpand"),
    (Mode::HalfTrunc, "halfTrunc"),
    (Mode::HalfEven, "halfEven"),
];

impl Mode {
    pub fn negated(self) -> Mode {
        match self {
            Mode::Ceil => Mode::Floor,
            Mode::Floor => Mode::Ceil,
            Mode::HalfCeil => Mode::HalfFloor,
            Mode::HalfFloor => Mode::HalfCeil,
            m => m,
        }
    }
    /// Whether something between two steps goes to the one further from zero.
    /// `rest` tells on which side of the middle it is, and `odd` whether the
    /// nearer step is an odd one.
    pub fn goes_up(self, negative: bool, rest: Ordering, odd: bool) -> bool {
        let half = |up: bool| rest == Ordering::Greater || rest == Ordering::Equal && up;
        match self {
            Mode::Ceil => !negative,
            Mode::Floor => negative,
            Mode::Expand => true,
            Mode::Trunc => false,
            Mode::HalfCeil => half(!negative),
            Mode::HalfFloor => half(negative),
            Mode::HalfExpand => half(true),
            Mode::HalfTrunc => half(false),
            Mode::HalfEven => half(odd),
        }
    }
}

pub fn round(n: i128, step: i128, mode: Mode) -> i128 {
    let (q, r) = (n.abs() / step, n.abs() % step);
    if r == 0 {
        return n;
    }
    let up = mode.goes_up(n < 0, (r * 2).cmp(&step), q % 2 == 1);
    (q + up as i128) * step * n.signum()
}
/// The same, but towards zero means into the past.
pub fn round_as_positive(n: i128, step: i128, mode: Mode) -> i128 {
    let (q, r) = (n.div_euclid(step), n.rem_euclid(step));
    if r == 0 {
        return n;
    }
    (q + mode.goes_up(false, (r * 2).cmp(&step), q.rem_euclid(2) == 1) as i128) * step
}

/// The closest number to a fraction.
pub fn ratio(n: i128, d: i128) -> f64 {
    let negative = (n < 0) != (d < 0);
    let (n, d) = (n.unsigned_abs(), d.unsigned_abs());
    if n == 0 {
        return 0.0;
    }
    let (mut q, mut r) = (n / d, n % d);
    let mut shift = 0;
    while r != 0 && q < 1 << 64 {
        r *= 2;
        q = q * 2 + (r >= d) as u128;
        r %= d;
        shift += 1;
    }
    let v = (q | (r != 0) as u128) as f64 * 2f64.powi(-shift);
    if negative { -v } else { v }
}

// ---- writing ----------------------------------------------------------

/// How many digits come after the seconds.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Digits {
    Minute,
    Auto,
    Fixed(usize),
}

pub fn write_fraction(out: &mut String, ns: u32, digits: Digits) {
    let s = format!("{ns:09}");
    let s = match digits {
        Digits::Auto => s.trim_end_matches('0'),
        Digits::Fixed(n) => &s[..n],
        Digits::Minute => "",
    };
    if !s.is_empty() {
        out.push('.');
        out.push_str(s);
    }
}

impl Date {
    pub fn year_text(self) -> String {
        match self.year {
            y @ 0..=9999 => format!("{y:04}"),
            y => format!("{}{:06}", if y < 0 { '-' } else { '+' }, y.abs()),
        }
    }
    pub fn text(self) -> String {
        format!("{}-{:02}-{:02}", self.year_text(), self.month, self.day)
    }
}
impl Time {
    pub fn text(self, digits: Digits) -> String {
        let mut s = format!("{:02}:{:02}", self.hour, self.minute);
        if digits != Digits::Minute {
            let _ = write!(s, ":{:02}", self.second);
            write_fraction(&mut s, self.ms as u32 * 1_000_000 + self.us as u32 * 1000 + self.ns as u32, digits);
        }
        s
    }
}
impl DateTime {
    pub fn text(self, digits: Digits) -> String {
        format!("{}T{}", self.date.text(), self.time.text(digits))
    }
}
/// `+01:00`, with seconds and parts of them if there are any.
pub fn offset_text(ns: i64) -> String {
    let t = Time::from_ns(ns.unsigned_abs() as i128).1;
    let whole = ns % 60_000_000_000 == 0;
    format!("{}{}", if ns < 0 { '-' } else { '+' }, t.text(if whole { Digits::Minute } else { Digits::Auto }))
}
/// To whole minutes.
pub fn offset_rounded(ns: i64) -> String {
    offset_text(round(ns as i128, 60_000_000_000, Mode::HalfExpand) as i64)
}

// ---- reading ----------------------------------------------------------

/// What an ISO 8601 string (RFC 9557) says.
#[derive(Default, Debug)]
pub struct Parsed {
    /// The year is missing in strings with only a month and a day.
    pub year: Option<i32>,
    pub month: u8,
    pub day: u8,
    /// Without one, the start of the day is meant.
    pub time: Option<Time>,
    pub z: bool,
    /// How far the time is from UTC, and whether that is given in seconds.
    pub offset: Option<(i64, bool)>,
    pub zone: Option<String>,
    pub calendar: Option<String>,
}

impl Parsed {
    pub fn date(&self) -> Date {
        Date { year: self.year.unwrap_or(1972), month: self.month, day: self.day }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Goal {
    /// A date, perhaps with a time.
    DateTime,
    /// The same with a time zone.
    Zoned,
    Instant,
    Time,
    YearMonth,
    MonthDay,
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn eat(&mut self, b: &[u8]) -> Option<u8> {
        let c = *self.0.first()?;
        b.contains(&c).then(|| {
            self.0 = &self.0[1..];
            c
        })
    }
    fn number(&mut self, n: usize) -> Option<i32> {
        let d = self.0.get(..n).filter(|d| d.iter().all(u8::is_ascii_digit))?;
        self.0 = &self.0[n..];
        Some(d.iter().fold(0, |v, d| v * 10 + (d - b'0') as i32))
    }
    fn between(&mut self, lo: i32, hi: i32) -> Option<i32> {
        self.number(2).filter(|v| (lo..=hi).contains(v))
    }
    /// Up to nine digits after a point or comma, in nanoseconds.
    fn fraction(&mut self) -> Option<u32> {
        if self.eat(b".,").is_none() {
            return Some(0);
        }
        let n = self.0.iter().take_while(|b| b.is_ascii_digit()).count();
        if !(1..=9).contains(&n) {
            return None;
        }
        Some(self.number(n)? as u32 * 10u32.pow(9 - n as u32))
    }
    fn year(&mut self) -> Option<i32> {
        let Some(sign) = self.eat(b"+-") else { return self.number(4) };
        let y = self.number(6)?;
        if sign == b'-' { Some(-y).filter(|&y| y != 0) } else { Some(y) }
    }
    fn date(&mut self) -> Option<(i32, u8, u8)> {
        let y = self.year()?;
        let long = self.eat(b"-").is_some();
        let m = self.between(1, 12)?;
        if long {
            self.eat(b"-")?;
        }
        let d = self.between(1, 31)?;
        (d as i64 <= days_in_month(y as i64, m as i64)).then_some((y, m as u8, d as u8))
    }
    /// The time and whether it has seconds. `plain` says that a second may be
    /// the 60th.
    fn time(&mut self, plain: bool) -> Option<(Time, bool)> {
        let mut t = Time { hour: self.between(0, 23)? as u8, ..Time::default() };
        let long = self.eat(b":").is_some();
        if !long && !self.0.first().is_some_and(u8::is_ascii_digit) {
            return Some((t, false));
        }
        t.minute = self.between(0, 59)? as u8;
        let more = if long { self.eat(b":").is_some() } else { self.0.first().is_some_and(u8::is_ascii_digit) };
        if !more {
            return Some((t, false));
        }
        t.second = self.between(0, if plain { 60 } else { 59 })?.min(59) as u8;
        let f = self.fraction()?;
        (t.ms, t.us, t.ns) = ((f / 1_000_000) as u16, (f / 1000 % 1000) as u16, (f % 1000) as u16);
        Some((t, true))
    }
    fn offset(&mut self) -> Option<(i64, bool)> {
        let sign = self.eat(b"+-")?;
        let (t, long) = self.time(false)?;
        let n = t.ns_of_day() as i64;
        Some((if sign == b'-' { -n } else { n }, long))
    }
    /// `[!Europe/Paris][u-ca=hebrew]`
    fn annotations(&mut self, p: &mut Parsed) -> Option<()> {
        let (mut first, mut count, mut critical) = (true, 0, false);
        while self.eat(b"[").is_some() {
            let hard = self.eat(b"!").is_some();
            let end = self.0.iter().position(|&b| b == b']')?;
            let text = std::str::from_utf8(&self.0[..end]).ok()?;
            self.0 = &self.0[end + 1..];
            match text.split_once('=') {
                None if first => {
                    if !is_zone_syntax(text) {
                        return None;
                    }
                    p.zone = Some(text.to_string());
                }
                None => return None,
                Some((k, v)) => {
                    let good = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_';
                    let start = |b: &u8| b.is_ascii_lowercase() || *b == b'_';
                    if !k.as_bytes().first().is_some_and(start) || !k.bytes().all(good) || !is_annotation(v) {
                        return None;
                    }
                    if k == "u-ca" {
                        count += 1;
                        critical |= hard;
                        p.calendar.get_or_insert_with(|| v.to_string());
                    } else if hard {
                        return None;
                    }
                }
            }
            first = false;
        }
        (count < 2 || !critical).then_some(())
    }
}

/// Whether something could be the value of an annotation.
pub fn is_annotation(v: &str) -> bool {
    v.split('-').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}
/// Whether something is written like the name of a zone or `+01:00`.
pub fn is_zone_syntax(s: &str) -> bool {
    if s.starts_with(['+', '-']) {
        return parse_offset(s).is_some_and(|o| !o.1);
    }
    let first = |b: u8| b.is_ascii_alphabetic() || b == b'.' || b == b'_';
    let rest = |b: u8| first(b) || b.is_ascii_digit() || b == b'-' || b == b'+';
    s.split('/').all(|p| p.bytes().next().is_some_and(first) && p.bytes().all(rest))
}
/// `+01:00` in nanoseconds, and whether there are seconds.
pub fn parse_offset(s: &str) -> Option<(i64, bool)> {
    let mut r = Reader(s.as_bytes());
    let o = r.offset()?;
    r.0.is_empty().then_some(o)
}

fn month_day(r: &mut Reader) -> Option<(u8, u8)> {
    if r.0.starts_with(b"--") {
        r.0 = &r.0[2..];
    }
    let m = r.between(1, 12)?;
    r.eat(b"-");
    let d = r.between(1, 31)?;
    (d as i64 <= days_in_month(1972, m as i64)).then_some((m as u8, d as u8))
}
fn year_month(r: &mut Reader) -> Option<(i32, u8)> {
    let y = r.year()?;
    r.eat(b"-");
    Some((y, r.between(1, 12)? as u8))
}
fn date_time(s: &str) -> Option<Parsed> {
    let mut r = Reader(s.as_bytes());
    let (y, month, day) = r.date()?;
    let mut p = Parsed { year: Some(y), month, day, ..Default::default() };
    if r.eat(b"Tt ").is_some() {
        p.time = Some(r.time(true)?.0);
        p.z = r.eat(b"Zz").is_some();
        if !p.z && matches!(r.0.first(), Some(b'+' | b'-')) {
            p.offset = Some(r.offset()?);
        }
    }
    r.annotations(&mut p)?;
    r.0.is_empty().then_some(p)
}

/// Reads a string that can be one of several things.
pub fn parse(s: &str, goals: &[Goal]) -> Option<Parsed> {
    for &g in goals {
        let full = date_time(s);
        let found = match g {
            Goal::DateTime => full,
            Goal::Zoned => full.filter(|p| p.zone.is_some()),
            Goal::Instant => full.filter(|p| p.time.is_some() && (p.z || p.offset.is_some())),
            Goal::Time => full.filter(|p| p.time.is_some() && !p.z).or_else(|| time_only(s)),
            Goal::YearMonth | Goal::MonthDay => full.or_else(|| {
                let mut r = Reader(s.as_bytes());
                let mut p = Parsed { day: 1, ..Default::default() };
                if g == Goal::YearMonth {
                    let (y, m) = year_month(&mut r)?;
                    (p.year, p.month) = (Some(y), m);
                } else {
                    (p.month, p.day) = month_day(&mut r)?;
                }
                r.annotations(&mut p)?;
                // Without a full date only the ISO calendar makes sense.
                let iso = p.calendar.as_ref().is_none_or(|c| c.eq_ignore_ascii_case("iso8601"));
                (r.0.is_empty() && iso).then_some(p)
            }),
        };
        if found.is_some() {
            return found;
        }
    }
    None
}
fn time_only(s: &str) -> Option<Parsed> {
    let mut r = Reader(s.as_bytes());
    let marked = r.eat(b"Tt").is_some();
    let mut p = Parsed { month: 1, day: 1, time: Some(r.time(true)?.0), ..Default::default() };
    if matches!(r.0.first(), Some(b'+' | b'-')) {
        p.offset = Some(r.offset()?);
    }
    if !marked {
        // It must not look like a part of a date.
        let all = &s.as_bytes()[..s.len() - r.0.len()];
        let mut d = Reader(all);
        if month_day(&mut d).is_some() && d.0.is_empty() {
            return None;
        }
        let mut d = Reader(all);
        if year_month(&mut d).is_some() && d.0.is_empty() {
            return None;
        }
    }
    r.annotations(&mut p)?;
    r.0.is_empty().then_some(p)
}

/// `P1Y2M3W4DT5H6M7.8S`, from years to nanoseconds.
pub fn parse_duration(s: &str) -> Option<[f64; 10]> {
    let mut b = s.as_bytes();
    let mut sign = 1.0;
    if let Some(c @ (b'+' | b'-')) = b.first() {
        sign = if *c == b'-' { -1.0 } else { 1.0 };
        b = &b[1..];
    }
    b = b.strip_prefix(b"P").or(b.strip_prefix(b"p"))?;
    let mut out = [0.0; 10];
    let (mut at, mut any, mut time) = (0, false, false);
    while !b.is_empty() {
        if !time && b[0] | 32 == b't' {
            (time, at, any) = (true, 4, false);
            b = &b[1..];
            continue;
        }
        let n = b.iter().take_while(|b| b.is_ascii_digit()).count();
        if n == 0 {
            return None;
        }
        let v: f64 = std::str::from_utf8(&b[..n]).ok()?.parse().ok()?;
        let mut r = Reader(&b[n..]);
        let cut = matches!(r.0.first(), Some(b'.' | b','));
        let f = r.fraction()? as u64;
        let u = *r.0.first()? | 32;
        b = &r.0[1..];
        let units: &[(usize, u8)] = if time { &[(4, b'h'), (5, b'm'), (6, b's')] } else { &[(0, b'y'), (1, b'm'), (2, b'w'), (3, b'd')] };
        let i = units.iter().find(|x| x.1 == u && x.0 >= at)?.0;
        out[i] = v;
        (at, any) = (i + 1, true);
        if cut {
            // Only what comes last can have a fraction, and no date.
            if !time || !b.is_empty() {
                return None;
            }
            let ns = f * [3600, 60, 1][i - 4];
            let parts = [ns / 60_000_000_000, ns / 1_000_000_000 % 60, ns / 1_000_000 % 1000, ns / 1000 % 1000, ns % 1000];
            for (k, p) in parts.into_iter().enumerate().skip(i - 4) {
                out[5 + k] = p as f64;
            }
        }
    }
    if !any {
        return None;
    }
    out.iter_mut().for_each(|v| *v = *v * sign + 0.0);
    Some(out)
}
