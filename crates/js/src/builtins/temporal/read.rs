//! Reading options, fields and everything else that programs pass.

use super::calendar::*;
use super::duration::{self, Raw, Relative, Rounding};
use super::iso::*;
use super::zone::*;
use super::{temporal, Temporal};
use crate::convert::Hint;
use crate::heap::*;
use crate::string::Str;
use crate::vm::*;

/// Turns a failure into a `RangeError`.
pub fn ok<T>(vm: &mut Vm, r: Maybe<T>) -> Res<T> {
    r.map_err(|m| vm.range_error(m))
}
pub fn fail<T>(vm: &mut Vm, m: impl Into<Str>) -> Res<T> {
    Err(vm.range_error(m))
}
pub fn wrong<T>(vm: &mut Vm, m: impl Into<Str>) -> Res<T> {
    Err(vm.type_error(m))
}

// ---- options ----------------------------------------------------------

/// An object with options, or nothing.
#[derive(Clone, Copy)]
pub struct Options(Option<ObjId>);

impl Options {
    pub fn new(vm: &mut Vm, v: Value) -> Res<Options> {
        match v {
            Value::Undefined => Ok(Options(None)),
            Value::Obj(o) => Ok(Options(Some(o))),
            _ => wrong(vm, "Options must be an object"),
        }
    }
    pub fn get(self, vm: &mut Vm, name: &str) -> Res {
        let Some(o) = self.0 else { return Ok(Value::Undefined) };
        let k = vm.heap.key(name);
        vm.get(o, k)
    }
    fn text(self, vm: &mut Vm, name: &str) -> Res<Option<String>> {
        match self.get(vm, name)? {
            Value::Undefined => Ok(None),
            v => vm.to_text(v).map(Some),
        }
    }
    pub fn choice<T: Copy>(self, vm: &mut Vm, name: &str, all: &[(T, &str)], default: T) -> Res<T> {
        let Some(s) = self.text(vm, name)? else { return Ok(default) };
        match all.iter().find(|a| a.1 == s) {
            Some(a) => Ok(a.0),
            None => fail(vm, format!("Value {s} out of range for Temporal options property {name}")),
        }
    }
    /// Whether what doesn't exist is an error.
    pub fn strict(self, vm: &mut Vm) -> Res<bool> {
        self.choice(vm, "overflow", &[(false, "constrain"), (true, "reject")], false)
    }
    pub fn disambiguation(self, vm: &mut Vm) -> Res<Choice> {
        let all = [(Choice::Compatible, "compatible"), (Choice::Earlier, "earlier"), (Choice::Later, "later"), (Choice::Reject, "reject")];
        self.choice(vm, "disambiguation", &all, Choice::Compatible)
    }
    pub fn offset(self, vm: &mut Vm, default: Offset) -> Res<Offset> {
        let all = [(Offset::Prefer, "prefer"), (Offset::Use, "use"), (Offset::Ignore, "ignore"), (Offset::Reject, "reject")];
        self.choice(vm, "offset", &all, default)
    }
    pub fn show_calendar(self, vm: &mut Vm) -> Res<Show> {
        let all = [(Show::Auto, "auto"), (Show::Always, "always"), (Show::Never, "never"), (Show::Critical, "critical")];
        self.choice(vm, "calendarName", &all, Show::Auto)
    }
    pub fn mode(self, vm: &mut Vm, default: Mode) -> Res<Mode> {
        self.choice(vm, "roundingMode", &MODES, default)
    }
    pub fn increment(self, vm: &mut Vm) -> Res<i128> {
        let v = self.get(vm, "roundingIncrement")?;
        if v.is_undefined() {
            return Ok(1);
        }
        let n = whole(vm, v)?;
        if !(1.0..=1e9).contains(&n) {
            return fail(vm, "roundingIncrement value is out of range.");
        }
        Ok(n as i128)
    }
    /// How many digits of a second to show.
    pub fn digits(self, vm: &mut Vm) -> Res<Digits> {
        let v = self.get(vm, "fractionalSecondDigits")?;
        let n = match v {
            Value::Undefined => return Ok(Digits::Auto),
            Value::Num(n) => n.floor(),
            _ => {
                if vm.to_text(v)? == "auto" {
                    return Ok(Digits::Auto);
                }
                f64::NAN
            }
        };
        if !(0.0..=9.0).contains(&n) {
            return fail(vm, "fractionalSecondDigits value is out of range.");
        }
        Ok(Digits::Fixed(n as usize))
    }
    /// A unit; `Some(None)` is `auto`.
    pub fn unit(self, vm: &mut Vm, name: &str) -> Res<Option<Option<Unit>>> {
        let Some(s) = self.text(vm, name)? else { return Ok(None) };
        if s == "auto" {
            return Ok(Some(None));
        }
        match UNITS.iter().find(|u| u.1 == s || u.2 == s) {
            Some(u) => Ok(Some(Some(u.0))),
            None => fail(vm, format!("Value {s} out of range for Temporal options property {name}")),
        }
    }
}

/// The options of a method that also takes just the name of a unit.
pub fn unit_or_options(vm: &mut Vm, v: Value, name: &str) -> Res<Options> {
    match v {
        Value::Undefined => wrong(vm, "Must specify a roundTo parameter."),
        Value::Str(_) => {
            let o = vm.new_with(None, Kind::Ordinary);
            let k = vm.heap.key(name);
            vm.put(o, k, v, WEC);
            Ok(Options(Some(o)))
        }
        _ => Options::new(vm, v),
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Offset {
    Prefer,
    Use,
    Ignore,
    Reject,
}
#[derive(Clone, Copy, PartialEq)]
pub enum Show {
    Auto,
    Always,
    Never,
    Critical,
}

/// Which units a method takes.
#[derive(Clone, Copy, PartialEq)]
pub enum Group {
    Date,
    Time,
    All,
}

/// Checks a unit that was asked for. Outside `None` is one not given.
pub fn unit_in(vm: &mut Vm, u: Option<Option<Unit>>, group: Group, auto: bool) -> Res<Option<Unit>> {
    let good = match u {
        None => return Ok(None),
        Some(None) => auto,
        Some(Some(u)) => group == Group::All || u.is_date() == (group == Group::Date),
    };
    if good { Ok(u.flatten()) } else { fail(vm, "Invalid unit argument for this method") }
}
pub fn check_step(vm: &mut Vm, step: i128, most: i128, inclusive: bool) -> Res<()> {
    let max = if inclusive || most == 1 { most } else { most - 1 };
    if step > max || most % step != 0 {
        return fail(vm, "roundingIncrement value is out of range.");
    }
    Ok(())
}

/// The options of `since` and `until`.
pub fn difference_options(vm: &mut Vm, v: Value, since: bool, group: Group, no: &[Unit], fallback: Unit, usual: Unit) -> Res<Rounding> {
    let o = Options::new(vm, v)?;
    let largest = o.unit(vm, "largestUnit")?;
    let step = o.increment(vm)?;
    let mode = o.mode(vm, Mode::Trunc)?;
    let smallest = o.unit(vm, "smallestUnit")?;
    let largest = unit_in(vm, largest, group, true)?;
    let smallest = unit_in(vm, smallest, group, false)?.unwrap_or(fallback);
    if largest.is_some_and(|u| no.contains(&u)) || no.contains(&smallest) {
        return fail(vm, "Invalid unit argument for this method");
    }
    let largest = largest.unwrap_or(usual.larger(smallest));
    if largest > smallest {
        return fail(vm, "smallestUnit must be smaller than largestUnit");
    }
    if let Some(most) = smallest.most() {
        check_step(vm, step, most, false)?;
    }
    Ok(Rounding { largest, smallest, step, mode: if since { mode.negated() } else { mode } })
}

/// How to write the time: the digits, and what to round to in nanoseconds.
pub fn precision(vm: &mut Vm, unit: Option<Option<Unit>>, digits: Digits) -> Res<(Digits, i128)> {
    let unit = unit_in(vm, unit, Group::Time, false)?;
    Ok(match unit {
        Some(Unit::Hour) => return fail(vm, "Invalid unit argument for this method"),
        Some(Unit::Minute) => (Digits::Minute, 60_000_000_000),
        Some(Unit::Second) => (Digits::Fixed(0), 1_000_000_000),
        Some(Unit::Ms) => (Digits::Fixed(3), 1_000_000),
        Some(Unit::Us) => (Digits::Fixed(6), 1000),
        Some(_) => (Digits::Fixed(9), 1),
        None => match digits {
            Digits::Fixed(n) => (digits, 10i128.pow(9 - n as u32)),
            _ => (Digits::Auto, 1),
        },
    })
}

// ---- numbers and strings ----------------------------------------------

/// A finite number without its fraction.
pub fn whole(vm: &mut Vm, v: Value) -> Res<f64> {
    let n = vm.to_number(v)?;
    if !n.is_finite() {
        return fail(vm, "Expected finite integer");
    }
    Ok(n.trunc() + 0.0)
}
fn positive(vm: &mut Vm, v: Value) -> Res<f64> {
    let n = whole(vm, v)?;
    if n < 1.0 {
        return fail(vm, "Expected positive integer");
    }
    Ok(n)
}
/// A number that must not have a fraction.
pub fn integral(vm: &mut Vm, v: Value) -> Res<f64> {
    let n = vm.to_number(v)?;
    if !n.is_finite() || n.fract() != 0.0 {
        return fail(vm, "Expected finite integer");
    }
    Ok(n + 0.0)
}
/// A string, or an object that stands for one, but nothing else.
fn string(vm: &mut Vm, v: Value) -> Res<String> {
    let p = vm.to_primitive(v, Hint::String)?;
    only_string(vm, p)
}
pub fn only_string(vm: &mut Vm, v: Value) -> Res<String> {
    match v {
        Value::Str(_) => Ok(vm.text(v).to_string()),
        _ => {
            let what = vm.describe(v);
            wrong(vm, format!("{what} is not a string"))
        }
    }
}

// ---- calendars and zones ----------------------------------------------

/// The calendar of a string from outside, which may be a whole date.
fn calendar_text(vm: &mut Vm, s: &str) -> Res<Cal> {
    let all = [Goal::DateTime, Goal::Instant, Goal::Time, Goal::MonthDay, Goal::YearMonth];
    let id = match parse(s, &all) {
        Some(p) => p.calendar.unwrap_or("iso8601".into()),
        None => s.to_string(),
    };
    known_calendar(vm, &id)
}
fn known_calendar(vm: &mut Vm, id: &str) -> Res<Cal> {
    match Cal::parse(id) {
        Some(c) => Ok(c),
        None => fail(vm, format!("Invalid calendar: {id}")),
    }
}
fn calendar_in(vm: &Vm, v: Value) -> Option<Cal> {
    match temporal(vm, v)? {
        Temporal::Zoned(.., c) | Temporal::DateTime(_, c) | Temporal::Date(_, c) | Temporal::YearMonth(_, c) | Temporal::MonthDay(_, c) => Some(c),
        _ => None,
    }
}
pub fn to_calendar(vm: &mut Vm, v: Value) -> Res<Cal> {
    if let Some(c) = calendar_in(vm, v) {
        return Ok(c);
    }
    let s = only_string(vm, v)?;
    calendar_text(vm, &s)
}
/// The last argument of constructors.
pub fn calendar_argument(vm: &mut Vm, v: Value) -> Res<Cal> {
    if v.is_undefined() {
        return Ok(Cal::Iso);
    }
    let s = only_string(vm, v)?;
    known_calendar(vm, &s)
}
fn calendar_of(vm: &mut Vm, o: ObjId) -> Res<Cal> {
    if let Some(c) = calendar_in(vm, Value::Obj(o)) {
        return Ok(c);
    }
    let k = vm.heap.key("calendar");
    match vm.get(o, k)? {
        Value::Undefined => Ok(Cal::Iso),
        v => to_calendar(vm, v),
    }
}
fn parsed_calendar(vm: &mut Vm, p: &Parsed) -> Res<Cal> {
    match &p.calendar {
        Some(c) => known_calendar(vm, c),
        None => Ok(Cal::Iso),
    }
}
pub fn to_zone(vm: &mut Vm, v: Value) -> Res<Zone> {
    if let Some(Temporal::Zoned(_, z, _)) = temporal(vm, v) {
        return Ok(z);
    }
    let s = only_string(vm, v)?;
    ok(vm, Zone::parse_any(&s))
}
pub fn zone_or_local(vm: &mut Vm, v: Value) -> Res<Zone> {
    if v.is_undefined() { Ok(Zone::local()) } else { to_zone(vm, v) }
}

// ---- fields -----------------------------------------------------------

/// The properties of an object that describe a date or time.
#[derive(Default, Clone)]
pub struct Bag {
    pub day: Option<f64>,
    pub era: Option<String>,
    pub era_year: Option<f64>,
    pub month: Option<f64>,
    pub code: Option<Code>,
    pub year: Option<f64>,
    /// From hours to nanoseconds.
    pub time: [Option<f64>; 6],
    pub offset: Option<i64>,
    pub zone: Option<Zone>,
}

pub const YEAR: u32 = 1;
pub const MONTH: u32 = 2;
pub const DAYS: u32 = 4;
pub const TIME: u32 = 8;
pub const OFFSET: u32 = 16;
pub const ZONE: u32 = 32;
pub const DATE: u32 = YEAR | MONTH | DAYS;

const PARTS: [(&str, usize); 6] = [("hour", 0), ("minute", 1), ("second", 2), ("millisecond", 3), ("microsecond", 4), ("nanosecond", 5)];

impl Bag {
    /// Reads the properties in alphabetical order. With `partial`, at least one
    /// has to be there.
    pub fn read(vm: &mut Vm, cal: Cal, o: ObjId, what: u32, partial: bool) -> Res<Bag> {
        let mut b = Bag::default();
        let mut any = false;
        let names = [
            ("day", DAYS),
            ("era", YEAR),
            ("eraYear", YEAR),
            ("hour", TIME),
            ("microsecond", TIME),
            ("millisecond", TIME),
            ("minute", TIME),
            ("month", MONTH),
            ("monthCode", MONTH),
            ("nanosecond", TIME),
            ("offset", OFFSET),
            ("second", TIME),
            ("timeZone", ZONE),
            ("year", YEAR),
        ];
        for (name, kind) in names {
            if what & kind == 0 || name.starts_with("era") && !cal.has_eras() {
                continue;
            }
            let k = vm.heap.key(name);
            let v = vm.get(o, k)?;
            if v.is_undefined() {
                if name == "timeZone" {
                    if !partial && what & REQUIRED != 0 {
                        return wrong(vm, "Required property timeZone is missing or undefined");
                    }
                }
                continue;
            }
            any = true;
            match name {
                "day" => b.day = Some(positive(vm, v)?),
                "month" => b.month = Some(positive(vm, v)?),
                "year" => b.year = Some(whole(vm, v)?),
                "eraYear" => b.era_year = Some(whole(vm, v)?),
                "era" => b.era = Some(vm.to_text(v)?),
                "monthCode" => {
                    let s = string(vm, v)?;
                    match parse_code(&s) {
                        Some(c) => b.code = Some(c),
                        None => return fail(vm, format!("Invalid month code: {s}")),
                    }
                }
                "offset" => {
                    let s = string(vm, v)?;
                    match parse_offset(&s) {
                        Some((n, _)) => b.offset = Some(n),
                        None => return fail(vm, format!("Invalid offset: {s}")),
                    }
                }
                "timeZone" => b.zone = Some(to_zone(vm, v)?),
                _ => {
                    let n = whole(vm, v)?;
                    let i = PARTS.iter().find(|p| p.0 == name).map_or(0, |p| p.1);
                    b.time[i] = Some(n);
                }
            }
        }
        if partial && !any {
            return wrong(vm, "At least one property of a Temporal object is needed");
        }
        Ok(b)
    }
    /// The parts of a date, for others to be put over them.
    pub fn of(cal: Cal, d: Date, what: u32) -> Bag {
        let f = cal.fields(d);
        Bag {
            year: (what & YEAR != 0).then_some(f.year as f64),
            code: (what & MONTH != 0).then_some(f.code),
            day: (what & DAYS != 0).then_some(f.day as f64),
            ..Bag::default()
        }
    }
    pub fn merge(mut self, o: Bag) -> Bag {
        if o.year.is_some() || o.era.is_some() || o.era_year.is_some() {
            (self.year, self.era, self.era_year) = (o.year, o.era, o.era_year);
        }
        if o.month.is_some() || o.code.is_some() {
            (self.month, self.code) = (o.month, o.code);
        }
        self.day = o.day.or(self.day);
        for i in 0..6 {
            self.time[i] = o.time[i].or(self.time[i]);
        }
        self.offset = o.offset.or(self.offset);
        self
    }
    pub fn set_time(&mut self, t: Time) {
        self.time = t.fields().map(Some);
    }

    fn missing<T>(vm: &mut Vm, name: &str) -> Res<T> {
        wrong(vm, format!("Required property {name} is missing or undefined"))
    }
    /// The year, from that of an era if need be.
    fn year(&self, vm: &mut Vm, needed: bool) -> Res<Option<i64>> {
        let year = self.year.map(|y| y.clamp(-1e9, 1e9) as i64);
        if self.era.is_some() != self.era_year.is_some() {
            return Bag::missing(vm, if self.era.is_some() { "eraYear" } else { "era" });
        }
        if needed && year.is_none() && self.era.is_none() {
            return Bag::missing(vm, "year");
        }
        Ok(year)
    }
    fn agreed(&self, vm: &mut Vm, cal: Cal, year: Option<i64>) -> Res<Option<i64>> {
        let (Some(e), Some(y)) = (&self.era, self.era_year) else { return Ok(year) };
        match cal.year_in(e, y.clamp(-1e9, 1e9) as i64) {
            None => fail(vm, format!("Invalid era: {e}")),
            Some(y) if year.is_some_and(|o| o != y) => fail(vm, "Year and era year must agree"),
            y => Ok(y),
        }
    }
    fn month(&self) -> Option<i64> {
        self.month.map(|m| m.min(1e9) as i64)
    }
    fn day(&self) -> Option<i64> {
        self.day.map(|d| d.min(1e9) as i64)
    }
    /// The date that is described.
    pub fn date(&self, vm: &mut Vm, cal: Cal, strict: bool) -> Res<Date> {
        let year = self.year(vm, true)?;
        let Some(day) = self.day() else { return Bag::missing(vm, "day") };
        if self.month.is_none() && self.code.is_none() {
            return Bag::missing(vm, "month");
        }
        let year = self.agreed(vm, cal, year)?.unwrap_or(0);
        let d = cal.resolve(year, self.month(), self.code, day, strict).and_then(Date::check);
        ok(vm, d)
    }
    /// The first day of the month that is described.
    pub fn year_month(&self, vm: &mut Vm, cal: Cal, strict: bool) -> Res<Date> {
        let year = self.year(vm, true)?;
        if self.month.is_none() && self.code.is_none() {
            return Bag::missing(vm, "month");
        }
        let year = self.agreed(vm, cal, year)?.unwrap_or(0);
        let d = cal.resolve(year, self.month(), self.code, 1, strict).and_then(check_month);
        ok(vm, d)
    }
    pub fn month_day(&self, vm: &mut Vm, cal: Cal, strict: bool) -> Res<Date> {
        let year = self.year(vm, false)?;
        let Some(day) = self.day() else { return Bag::missing(vm, "day") };
        if self.month.is_none() && self.code.is_none() {
            return Bag::missing(vm, "month");
        }
        let has_year = year.is_some() || self.era.is_some();
        if cal != Cal::Iso && self.month.is_some() && !has_year {
            return Bag::missing(vm, "year");
        }
        let year = self.agreed(vm, cal, year)?;
        let d = match (year, self.code) {
            (None, Some(c)) if self.month.is_none() => cal.reference(c, day, strict),
            _ => {
                let y = match year {
                    // Only leap years matter.
                    Some(_) if cal == Cal::Iso => 2000 + self.year.map_or(0, |y| y.rem_euclid(400.0) as i64),
                    Some(y) => y,
                    None => 1972,
                };
                cal.resolve(y, self.month(), self.code, day, strict).and_then(|d| {
                    if cal != Cal::Iso {
                        d.check()?;
                    }
                    let f = cal.fields(d);
                    cal.reference(f.code, f.day, strict)
                })
            }
        };
        ok(vm, d)
    }
    pub fn clock(&self, vm: &mut Vm, strict: bool) -> Res<Time> {
        let v = self.time.map(|t| t.unwrap_or(0.0));
        if !strict {
            return Ok(Time::constrained(v));
        }
        match Time::valid(v) {
            Some(t) => Ok(t),
            None => fail(vm, "Invalid time"),
        }
    }
}
/// With `ZONE`: there has to be one.
pub const REQUIRED: u32 = 64;

/// Months have to touch the range of dates.
pub fn check_month(d: Date) -> Maybe<Date> {
    let m = d.year as i64 * 12 + d.month as i64;
    if m < -271821 * 12 + 4 || m > 275760 * 12 + 9 { bad("Month is outside of the supported range") } else { Ok(d) }
}

/// The object that `with` got: a plain one without a calendar or zone.
pub fn partial_object(vm: &mut Vm, v: Value) -> Res<ObjId> {
    let Value::Obj(o) = v else { return wrong(vm, "Argument to with() must be an object") };
    if temporal(vm, v).is_some_and(|t| !matches!(t, Temporal::Duration(_) | Temporal::Instant(_))) {
        return wrong(vm, "Argument to with() must not be a Temporal object");
    }
    for name in ["calendar", "timeZone"] {
        let k = vm.heap.key(name);
        if !vm.get(o, k)?.is_undefined() {
            return wrong(vm, format!("Argument to with() must not have a property {name}"));
        }
    }
    Ok(o)
}

// ---- values -----------------------------------------------------------

/// Reads `overflow` from options that aren't an object yet.
pub fn strict(vm: &mut Vm, options: Value) -> Res<bool> {
    let o = Options::new(vm, options)?;
    o.strict(vm)
}
fn parsed(vm: &mut Vm, v: Value, goals: &[Goal]) -> Res<Parsed> {
    let s = only_string(vm, v)?;
    match parse(&s, goals) {
        // Only instants can be in UTC.
        Some(p) if !p.z || goals.iter().any(|g| matches!(g, Goal::Zoned | Goal::Instant)) => Ok(p),
        _ => fail(vm, format!("Invalid time value: {s}")),
    }
}

pub fn to_instant(vm: &mut Vm, v: Value) -> Res<i128> {
    let v = match temporal(vm, v) {
        Some(Temporal::Instant(t) | Temporal::Zoned(t, ..)) => return Ok(t),
        _ => vm.to_primitive(v, Hint::String)?,
    };
    let p = parsed(vm, v, &[Goal::Instant])?;
    let n = p.date().at(p.time.unwrap_or_default()).ns() - p.offset.map_or(0, |o| o.0) as i128;
    ok(vm, check_instant(n))
}
pub fn to_date(vm: &mut Vm, v: Value, options: Value) -> Res<(Date, Cal)> {
    if let Value::Obj(o) = v {
        let same = match temporal(vm, v) {
            Some(Temporal::Date(d, c)) => Some((d, c)),
            Some(Temporal::DateTime(d, c)) => Some((d.date, c)),
            Some(Temporal::Zoned(t, z, c)) => Some((z.local_time(t).date, c)),
            _ => None,
        };
        if let Some(d) = same {
            strict(vm, options)?;
            return Ok(d);
        }
        let cal = calendar_of(vm, o)?;
        let b = Bag::read(vm, cal, o, DATE, false)?;
        let s = strict(vm, options)?;
        return Ok((b.date(vm, cal, s)?, cal));
    }
    let p = parsed(vm, v, &[Goal::DateTime])?;
    let cal = parsed_calendar(vm, &p)?;
    strict(vm, options)?;
    Ok((ok(vm, p.date().check())?, cal))
}
pub fn to_date_time(vm: &mut Vm, v: Value, options: Value) -> Res<(DateTime, Cal)> {
    if let Value::Obj(o) = v {
        let same = match temporal(vm, v) {
            Some(Temporal::Date(d, c)) => Some((d.at(Time::MIDNIGHT), c)),
            Some(Temporal::DateTime(d, c)) => Some((d, c)),
            Some(Temporal::Zoned(t, z, c)) => Some((z.local_time(t), c)),
            _ => None,
        };
        if let Some((d, c)) = same {
            strict(vm, options)?;
            return Ok((ok(vm, d.check())?, c));
        }
        let cal = calendar_of(vm, o)?;
        let b = Bag::read(vm, cal, o, DATE | TIME, false)?;
        let s = strict(vm, options)?;
        let d = b.date(vm, cal, s)?;
        let t = b.clock(vm, s)?;
        return Ok((ok(vm, d.at(t).check())?, cal));
    }
    let p = parsed(vm, v, &[Goal::DateTime])?;
    let cal = parsed_calendar(vm, &p)?;
    strict(vm, options)?;
    Ok((ok(vm, p.date().at(p.time.unwrap_or_default()).check())?, cal))
}
pub fn to_time(vm: &mut Vm, v: Value, options: Value) -> Res<Time> {
    if let Value::Obj(o) = v {
        let same = match temporal(vm, v) {
            Some(Temporal::Time(t)) => Some(t),
            Some(Temporal::DateTime(d, _)) => Some(d.time),
            Some(Temporal::Zoned(t, z, _)) => Some(z.local_time(t).time),
            _ => None,
        };
        if let Some(t) = same {
            strict(vm, options)?;
            return Ok(t);
        }
        let b = Bag::read(vm, Cal::Iso, o, TIME, true)?;
        let s = strict(vm, options)?;
        return b.clock(vm, s);
    }
    let p = parsed(vm, v, &[Goal::Time])?;
    strict(vm, options)?;
    Ok(p.time.unwrap_or_default())
}
pub fn to_year_month(vm: &mut Vm, v: Value, options: Value) -> Res<(Date, Cal)> {
    if let Value::Obj(o) = v {
        if let Some(Temporal::YearMonth(d, c)) = temporal(vm, v) {
            strict(vm, options)?;
            return Ok((d, c));
        }
        let cal = calendar_of(vm, o)?;
        let b = Bag::read(vm, cal, o, YEAR | MONTH, false)?;
        let s = strict(vm, options)?;
        return Ok((b.year_month(vm, cal, s)?, cal));
    }
    let p = parsed(vm, v, &[Goal::YearMonth])?;
    let cal = parsed_calendar(vm, &p)?;
    strict(vm, options)?;
    let d = ok(vm, check_month(p.date()))?;
    Ok((month_start(d, cal), cal))
}
/// The first day of the month of a date.
pub fn month_start(d: Date, cal: Cal) -> Date {
    if cal == Cal::Iso { Date { day: 1, ..d } } else { d.plus(1 - cal.fields(d).day) }
}
pub fn to_month_day(vm: &mut Vm, v: Value, options: Value) -> Res<(Date, Cal)> {
    if let Value::Obj(o) = v {
        if let Some(Temporal::MonthDay(d, c)) = temporal(vm, v) {
            strict(vm, options)?;
            return Ok((d, c));
        }
        let cal = calendar_of(vm, o)?;
        let b = Bag::read(vm, cal, o, DATE, false)?;
        let s = strict(vm, options)?;
        return Ok((b.month_day(vm, cal, s)?, cal));
    }
    let p = parsed(vm, v, &[Goal::MonthDay])?;
    let cal = parsed_calendar(vm, &p)?;
    strict(vm, options)?;
    if cal == Cal::Iso {
        return Ok((Date { year: 1972, ..p.date() }, cal));
    }
    let d = ok(vm, p.date().check())?;
    let f = cal.fields(d);
    Ok((ok(vm, cal.reference(f.code, f.day, false))?, cal))
}

/// What is known about how far a time is from UTC.
#[derive(Clone, Copy, PartialEq)]
pub enum Known {
    /// Nothing: only the zone tells.
    Wall,
    /// It is given in UTC.
    Exact,
    /// The offset, and whether it may be rounded to minutes.
    Offset(i64, bool),
}

/// The instant of a time in a zone. Without a time, the day starts there.
pub fn find_instant(d: Date, t: Option<Time>, known: Known, zone: Zone, choice: Choice, offset: Offset) -> Maybe<i128> {
    let Some(t) = t else { return zone.day_start(d) };
    let at = d.at(t);
    let n = match known {
        Known::Offset(..) if offset == Offset::Ignore => None,
        Known::Wall => None,
        Known::Exact => return check_instant(at.ns()),
        Known::Offset(n, _) if offset == Offset::Use => return check_instant(at.ns() - n as i128),
        Known::Offset(n, minutes) => Some((n, minutes)),
    };
    let Some((n, minutes)) = n else { return zone.instant(at, choice) };
    if d.days().abs() > 100_000_000 {
        return bad("Date is outside of the supported range");
    }
    const MINUTE: i128 = 60_000_000_000;
    for i in zone.instants(at)? {
        let o = at.ns() - i;
        if o == n as i128 || minutes && round(o, MINUTE, Mode::HalfExpand) == n as i128 {
            return Ok(i);
        }
    }
    if offset == Offset::Reject {
        return bad("The offset is not one that the time zone has at that time");
    }
    zone.instant(at, choice)
}
fn known(p: &Parsed) -> Known {
    match p.offset {
        _ if p.z => Known::Exact,
        Some((n, seconds)) => Known::Offset(n, !seconds),
        None => Known::Wall,
    }
}
pub fn to_zoned(vm: &mut Vm, v: Value, options: Value) -> Res<(i128, Zone, Cal)> {
    fn read(vm: &mut Vm, options: Value) -> Res<(Choice, Offset, bool)> {
        let o = Options::new(vm, options)?;
        Ok((o.disambiguation(vm)?, o.offset(vm, Offset::Reject)?, o.strict(vm)?))
    }
    if let Value::Obj(o) = v {
        if let Some(Temporal::Zoned(t, z, c)) = temporal(vm, v) {
            read(vm, options)?;
            return Ok((t, z, c));
        }
        let cal = calendar_of(vm, o)?;
        let b = Bag::read(vm, cal, o, DATE | TIME | OFFSET | ZONE | REQUIRED, false)?;
        let zone = b.zone.unwrap_or(Zone::Fixed(0));
        let (choice, offset, s) = read(vm, options)?;
        let d = b.date(vm, cal, s)?;
        let t = b.clock(vm, s)?;
        let k = b.offset.map_or(Known::Wall, |n| Known::Offset(n, false));
        return Ok((ok(vm, find_instant(d, Some(t), k, zone, choice, offset))?, zone, cal));
    }
    let p = parsed(vm, v, &[Goal::Zoned])?;
    let zone = ok(vm, Zone::parse_any(p.zone.as_deref().unwrap_or("")))?;
    let cal = parsed_calendar(vm, &p)?;
    let (choice, offset, _) = read(vm, options)?;
    Ok((ok(vm, find_instant(p.date(), p.time, known(&p), zone, choice, offset))?, zone, cal))
}

const PIECES: [(&str, usize); 10] = [
    ("days", 3),
    ("hours", 4),
    ("microseconds", 8),
    ("milliseconds", 7),
    ("minutes", 5),
    ("months", 1),
    ("nanoseconds", 9),
    ("seconds", 6),
    ("weeks", 2),
    ("years", 0),
];
/// Puts the properties of an object over those of a duration.
pub fn duration_over(vm: &mut Vm, o: ObjId, mut r: Raw) -> Res<Raw> {
    let mut any = false;
    for (name, i) in PIECES {
        let k = vm.heap.key(name);
        let v = vm.get(o, k)?;
        if !v.is_undefined() {
            r[i] = integral(vm, v)?;
            any = true;
        }
    }
    if !any {
        return wrong(vm, "At least one property of a duration is needed");
    }
    ok(vm, duration::check(r))
}
pub fn to_duration(vm: &mut Vm, v: Value) -> Res<Raw> {
    if let Value::Obj(o) = v {
        return match temporal(vm, v) {
            Some(Temporal::Duration(r)) => Ok(r),
            _ => duration_over(vm, o, [0.0; 10]),
        };
    }
    let s = only_string(vm, v)?;
    match parse_duration(&s) {
        Some(r) => ok(vm, duration::check(r)),
        None => fail(vm, format!("Invalid duration: {s}")),
    }
}

/// The option `relativeTo`.
pub fn relative_to(vm: &mut Vm, o: Options) -> Res<Relative> {
    let v = o.get(vm, "relativeTo")?;
    if v.is_undefined() {
        return Ok(Relative::Nothing);
    }
    if let Value::Obj(o) = v {
        match temporal(vm, v) {
            Some(Temporal::Zoned(t, z, c)) => return Ok(Relative::Zoned(t, z, c)),
            Some(Temporal::Date(d, c)) => return Ok(Relative::Plain(d, c)),
            Some(Temporal::DateTime(d, c)) => return Ok(Relative::Plain(d.date, c)),
            _ => {}
        }
        let cal = calendar_of(vm, o)?;
        let b = Bag::read(vm, cal, o, DATE | TIME | OFFSET | ZONE, false)?;
        let d = b.date(vm, cal, false)?;
        let t = b.clock(vm, false)?;
        let Some(zone) = b.zone else { return Ok(Relative::Plain(d, cal)) };
        let k = b.offset.map_or(Known::Wall, |n| Known::Offset(n, false));
        let n = ok(vm, find_instant(d, Some(t), k, zone, Choice::Compatible, Offset::Reject))?;
        return Ok(Relative::Zoned(n, zone, cal));
    }
    let p = parsed(vm, v, &[Goal::Zoned, Goal::DateTime])?;
    let cal = parsed_calendar(vm, &p)?;
    let Some(z) = &p.zone else {
        if p.z {
            return fail(vm, "A time in UTC needs a time zone in brackets");
        }
        return Ok(Relative::Plain(ok(vm, p.date().check())?, cal));
    };
    let zone = ok(vm, Zone::parse_any(z))?;
    let n = ok(vm, find_instant(p.date(), p.time, known(&p), zone, Choice::Compatible, Offset::Reject))?;
    Ok(Relative::Zoned(n, zone, cal))
}
