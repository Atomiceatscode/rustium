//! Durations: how long they are, and how differences are rounded.

use super::calendar::{Cal, Span};
use super::iso::*;
use super::zone::{Choice, Zone};
use std::cmp::Ordering;
use std::fmt::Write;

/// From years to nanoseconds, all with the same sign.
pub type Raw = [f64; 10];

/// The parts of a date and the rest in nanoseconds.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Inner {
    pub date: Span,
    pub time: i128,
}

/// The longest time that a duration can have, in nanoseconds.
const MOST: i128 = (1 << 53) * 1_000_000_000 - 1;

pub fn sign(r: &Raw) -> i64 {
    r.iter().find(|v| **v != 0.0).map_or(0, |v| v.signum() as i64)
}
fn time_of(r: &Raw) -> i128 {
    let f = |i: usize, k: i128| r[i] as i128 * k;
    f(4, 3_600_000_000_000) + f(5, 60_000_000_000) + f(6, 1_000_000_000) + f(7, 1_000_000) + f(8, 1000) + f(9, 1)
}
pub fn check(r: Raw) -> Maybe<Raw> {
    let s = sign(&r) as f64;
    let good = r.iter().all(|v| v.is_finite() && v.abs() < 1e30 && v * s >= 0.0)
        && r[..3].iter().all(|v| v.abs() < 4_294_967_296.0)
        && (r[3] as i128 * DAY + time_of(&r)).abs() <= MOST;
    if good { Ok(r.map(|v| v + 0.0)) } else { bad("Invalid duration") }
}
pub fn negated(r: Raw) -> Raw {
    r.map(|v| 0.0 - v)
}
/// The largest unit that is not zero.
pub fn largest(r: &Raw) -> Unit {
    r.iter().position(|v| *v != 0.0).map_or(Unit::Ns, |i| UNITS[i].0)
}

impl Inner {
    pub fn of(r: &Raw) -> Inner {
        Inner { date: Span { years: r[0] as i64, months: r[1] as i64, weeks: r[2] as i64, days: r[3] as i64 }, time: time_of(r) }
    }
    /// With days of 24 hours in the time.
    pub fn flat(r: &Raw) -> Inner {
        let i = Inner::of(r);
        Inner { date: Span { days: 0, ..i.date }, time: i.time + i.date.days as i128 * DAY }
    }
    pub fn sign(&self) -> i64 {
        match self.date.sign() {
            0 => self.time.signum() as i64,
            s => s,
        }
    }
    /// Spreads the time over the units up to the largest one.
    pub fn raw(&self, largest: Unit) -> Maybe<Raw> {
        let mut out = [0.0; 10];
        let mut rest = self.time.abs();
        let s = self.time.signum() as f64;
        let mut days = 0;
        if largest.is_date() {
            days = rest / DAY;
            rest %= DAY;
        }
        for i in 4..10 {
            let u = UNITS[i].0;
            if u >= largest {
                out[i] = (rest / u.ns()) as f64 * s;
                rest %= u.ns();
            }
        }
        let d = &self.date;
        (out[0], out[1], out[2]) = (d.years as f64, d.months as f64, d.weeks as f64);
        out[3] = d.days as f64 + days as f64 * s;
        check(out)
    }
}

pub fn text(r: &Raw, digits: Digits) -> String {
    let mut s = String::new();
    if sign(r) < 0 {
        s.push('-');
    }
    s.push('P');
    for (i, u) in "YMWD".chars().enumerate() {
        if r[i] != 0.0 {
            let _ = write!(s, "{}{u}", r[i].abs() as i128);
        }
    }
    let mut t = String::new();
    for (i, u) in [(4, 'H'), (5, 'M')] {
        if r[i] != 0.0 {
            let _ = write!(t, "{}{u}", r[i].abs() as i128);
        }
    }
    let secs = time_of(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, r[6], r[7], r[8], r[9]]).unsigned_abs();
    if secs != 0 || largest(r) >= Unit::Second || digits != Digits::Auto {
        let _ = write!(t, "{}", secs / 1_000_000_000);
        write_fraction(&mut t, (secs % 1_000_000_000) as u32, digits);
        t.push('S');
    }
    if !t.is_empty() {
        s.push('T');
        s += &t;
    }
    s
}

// ---- differences ------------------------------------------------------

/// From where time is counted.
#[derive(Clone, Copy)]
pub struct Origin {
    pub at: DateTime,
    pub cal: Cal,
    /// Without a zone, all days have 24 hours.
    pub zone: Option<Zone>,
}

/// How to round.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rounding {
    pub largest: Unit,
    pub smallest: Unit,
    pub step: i128,
    pub mode: Mode,
}
impl Rounding {
    pub fn is_exact(&self) -> bool {
        self.smallest == Unit::Ns && self.step == 1
    }
}

struct Nudge {
    result: Inner,
    at: i128,
    /// Whether it was rounded away from zero to another unit.
    grown: bool,
    total: f64,
}

pub fn difference(a: DateTime, b: DateTime, cal: Cal, largest: Unit) -> Inner {
    let mut time = b.time.ns_of_day() - a.time.ns_of_day();
    let mut to = b.date;
    let way = a.date.cmp(&to) as i128;
    if time != 0 && time.signum() == way {
        to = to.plus(way as i64);
        time -= way * DAY;
    }
    let mut date = cal.until(a.date, to, largest.larger(Unit::Day));
    if !largest.is_date() {
        time += date.days as i128 * DAY;
        date.days = 0;
    }
    Inner { date, time }
}

pub fn difference_zoned(a: i128, b: i128, zone: Zone, cal: Cal, largest: Unit) -> Maybe<Inner> {
    if a == b {
        return Ok(Inner::default());
    }
    let (from, to) = (zone.local_time(a), zone.local_time(b));
    if from.date == to.date {
        return Ok(Inner { time: b - a, ..Inner::default() });
    }
    let way = (b - a).signum();
    let time = to.time.ns_of_day() - from.time.ns_of_day();
    let first = (time.signum() == -way) as i128;
    for n in first..=if way > 0 { 2 } else { 1 } {
        let day = to.date.plus((-n * way) as i64);
        let at = zone.instant(day.at(from.time), Choice::Compatible)?;
        if (b - at).signum() != -way {
            return Ok(Inner { date: cal.until(from.date, day, largest.larger(Unit::Day)), time: b - at });
        }
    }
    bad("The time zone behaves strangely")
}

impl Origin {
    fn instant(&self, d: Date) -> Maybe<i128> {
        let d = d.at(self.at.time);
        match self.zone {
            Some(z) => z.instant(d, Choice::Compatible),
            None => Ok(d.ns()),
        }
    }
    fn after(&self, s: Span) -> Maybe<i128> {
        self.instant(self.cal.add(self.at.date, s, false)?)
    }

    fn nudge_calendar(&self, way: i64, d: &Inner, from: i128, to: i128, step: i64, unit: Unit, mode: Mode) -> Maybe<Nudge> {
        let trunc = |v: i64| v / step * step;
        let s = d.date;
        let (low, make): (i64, Box<dyn Fn(i64) -> Span>) = match unit {
            Unit::Year => (trunc(s.years), Box::new(|v| Span { years: v, ..Span::default() })),
            Unit::Month => (trunc(s.months), Box::new(move |v| Span { years: s.years, months: v, ..Span::default() })),
            Unit::Week => {
                let a = self.cal.add(self.at.date, Span { weeks: 0, days: 0, ..s }, false)?;
                let more = self.cal.until(a, a.plus(s.days), Unit::Week);
                (trunc(s.weeks + more.weeks), Box::new(move |v| Span { weeks: v, days: 0, ..s }))
            }
            _ => (trunc(s.days), Box::new(move |v| Span { days: v, ..s })),
        };
        let window = |low: i64| -> Maybe<(i64, i64, i128, i128)> {
            let high = low + step * way;
            let start = if make(low).sign() == 0 { from } else { self.after(make(low))? };
            Ok((low, high, start, self.after(make(high))?))
        };
        let mut w = window(low)?;
        let inside = |w: &(i64, i64, i128, i128)| if way > 0 { w.2 <= to && to <= w.3 } else { w.3 <= to && to <= w.2 };
        if !inside(&w) {
            w = window(low + step * way)?;
        }
        let (low, high, start, end) = w;
        if start == end || !inside(&w) {
            return bad("The time zone behaves strangely");
        }
        let (part, all) = ((to - start).abs(), (end - start).abs());
        let total = ratio(low as i128 * all + part * (step * way) as i128, all);
        let up = part == all || part != 0 && mode.goes_up(way < 0, (part * 2).cmp(&all), (low / step) % 2 != 0);
        let (v, at) = if up { (high, end) } else { (low, start) };
        Ok(Nudge { result: Inner { date: make(v), time: 0 }, at, grown: up, total })
    }
    fn nudge_zoned(&self, zone: Zone, way: i64, d: &Inner, r: &Rounding) -> Maybe<Nudge> {
        let start = self.cal.add(self.at.date, d.date, false)?;
        let a = zone.instant(start.at(self.at.time), Choice::Compatible)?;
        let b = zone.instant(start.plus(way).at(self.at.time), Choice::Compatible)?;
        let span = b - a;
        if span.signum() != way as i128 {
            return bad("The time zone behaves strangely");
        }
        let step = r.step * r.smallest.ns();
        let mut time = round(d.time, step, r.mode);
        let over = time - span;
        let grown = over.signum() != -way as i128;
        let mut at = a + time;
        if grown {
            time = round(over, step, r.mode);
            at = b + time;
        }
        let date = Span { days: d.date.days + if grown { way } else { 0 }, ..d.date };
        Ok(Nudge { result: Inner { date, time }, at, grown, total: 0.0 })
    }
    fn nudge_time(d: &Inner, to: i128, r: &Rounding) -> Nudge {
        let time = d.time + d.date.days as i128 * DAY;
        let rounded = round(time, r.step * r.smallest.ns(), r.mode);
        let days = rounded / DAY;
        let grown = (days - time / DAY).signum() == time.signum() && days != time / DAY;
        let (days, left) = if r.largest.is_date() { (days, rounded - days * DAY) } else { (0, rounded) };
        Nudge { result: Inner { date: Span { days: days as i64, ..d.date }, time: left }, at: to + rounded - time, grown, total: 0.0 }
    }

    /// Rounds what lies between two instants.
    pub fn round(&self, d: Inner, from: i128, to: i128, r: &Rounding) -> Maybe<Inner> {
        let way = if d.sign() < 0 { -1 } else { 1 };
        let uneven = r.smallest.is_calendar() || self.zone.is_some() && r.smallest == Unit::Day;
        let n = match self.zone {
            _ if uneven => self.nudge_calendar(way, &d, from, to, r.step as i64, r.smallest, r.mode)?,
            Some(z) => self.nudge_zoned(z, way, &d, r)?,
            None => Origin::nudge_time(&d, to, r),
        };
        let mut out = n.result;
        if n.grown && r.smallest != Unit::Week {
            // Whether it now fills larger units.
            let start = r.smallest.larger(Unit::Day);
            for (unit, ..) in UNITS.iter().take(start as usize).rev() {
                if *unit < r.largest {
                    break;
                }
                if *unit == Unit::Week && r.largest != Unit::Week {
                    continue;
                }
                let s = out.date;
                let more = match unit {
                    Unit::Year => Span { years: s.years + way, ..Span::default() },
                    Unit::Month => Span { years: s.years, months: s.months + way, ..Span::default() },
                    _ => Span { weeks: s.weeks + way, days: 0, ..s },
                };
                if (n.at - self.after(more)?).signum() == -way as i128 {
                    break;
                }
                out = Inner { date: more, time: 0 };
            }
        }
        Ok(out)
    }
    pub fn total(&self, d: &Inner, from: i128, to: i128, unit: Unit) -> Maybe<f64> {
        if unit.is_calendar() || self.zone.is_some() && unit == Unit::Day {
            let way = if d.sign() < 0 { -1 } else { 1 };
            return Ok(self.nudge_calendar(way, d, from, to, 1, unit, Mode::Trunc)?.total);
        }
        Ok(ratio(d.time + d.date.days as i128 * DAY, unit.ns()))
    }
}

pub fn until_plain(a: DateTime, b: DateTime, cal: Cal, r: &Rounding) -> Maybe<Inner> {
    if a == b {
        return Ok(Inner::default());
    }
    let d = difference(a, b, cal, r.largest);
    if r.is_exact() {
        return Ok(d);
    }
    Origin { at: a, cal, zone: None }.round(d, a.ns(), b.ns(), r)
}
pub fn until_zoned(a: i128, b: i128, zone: Zone, cal: Cal, r: &Rounding) -> Maybe<Inner> {
    if !r.largest.is_date() {
        return Ok(Inner { time: round(b - a, r.step * r.smallest.ns(), r.mode), ..Inner::default() });
    }
    let d = difference_zoned(a, b, zone, cal, r.largest)?;
    if r.is_exact() {
        return Ok(d);
    }
    Origin { at: zone.local_time(a), cal, zone: Some(zone) }.round(d, a, b, r)
}

/// An instant some time later, by the clocks of a zone.
pub fn add_zoned(t: i128, zone: Zone, cal: Cal, d: &Inner, strict: bool) -> Maybe<i128> {
    if d.date.sign() == 0 {
        return check_instant(t + d.time);
    }
    let at = zone.local_time(t);
    let date = cal.add(at.date, d.date, strict)?;
    let to = date.at(at.time).check()?;
    check_instant(zone.instant(to, Choice::Compatible)? + d.time)
}

/// What durations are relative to.
#[derive(Clone, Copy)]
pub enum Relative {
    Nothing,
    Plain(Date, Cal),
    Zoned(i128, Zone, Cal),
}

const NEEDS: &str = "A starting point is required for years, months, or weeks arithmetic";

impl Relative {
    /// Where a duration ends that starts on a date.
    fn end(date: Date, cal: Cal, raw: &Raw) -> Maybe<(DateTime, DateTime)> {
        let (days, time) = Time::from_ns(Inner::of(raw).time);
        let s = Inner::of(raw).date;
        let days = s.days.checked_add(days).unwrap_or(i64::MAX);
        let to = cal.add(date, Span { days, ..s }, false)?;
        Ok((date.at(Time::MIDNIGHT), to.at(time)))
    }
    pub fn round(self, raw: &Raw, r: &Rounding) -> Maybe<Raw> {
        match self {
            Relative::Zoned(t, zone, cal) => {
                let to = add_zoned(t, zone, cal, &Inner::of(raw), false)?;
                until_zoned(t, to, zone, cal, r)?.raw(if r.largest.is_date() { Unit::Hour } else { r.largest })
            }
            Relative::Plain(date, cal) => {
                let (a, b) = Relative::end(date, cal, raw)?;
                if a != b {
                    a.check()?;
                    b.check()?;
                }
                until_plain(a, b, cal, r)?.raw(r.largest)
            }
            Relative::Nothing => {
                if largest(raw).is_calendar() || r.largest.is_calendar() {
                    return bad(NEEDS);
                }
                let time = round(Inner::flat(raw).time, r.step * r.smallest.ns(), r.mode);
                Inner { time, ..Inner::default() }.raw(r.largest)
            }
        }
    }
    pub fn total(self, raw: &Raw, unit: Unit) -> Maybe<f64> {
        match self {
            Relative::Zoned(t, zone, cal) => {
                let to = add_zoned(t, zone, cal, &Inner::of(raw), false)?;
                if !unit.is_date() {
                    return Ok(ratio(to - t, unit.ns()));
                }
                let d = difference_zoned(t, to, zone, cal, unit)?;
                Origin { at: zone.local_time(t), cal, zone: Some(zone) }.total(&d, t, to, unit)
            }
            Relative::Plain(date, cal) => {
                let (a, b) = Relative::end(date, cal, raw)?;
                if a == b {
                    return Ok(0.0);
                }
                a.check()?;
                b.check()?;
                Origin { at: a, cal, zone: None }.total(&difference(a, b, cal, unit), a.ns(), b.ns(), unit)
            }
            Relative::Nothing if largest(raw).is_calendar() || unit.is_calendar() => bad(NEEDS),
            Relative::Nothing => Ok(ratio(Inner::flat(raw).time, unit.ns())),
        }
    }
    pub fn compare(self, a: &Raw, b: &Raw) -> Maybe<Ordering> {
        if a == b {
            return Ok(Ordering::Equal);
        }
        let l = largest(a).larger(largest(b));
        if let (Relative::Zoned(t, zone, cal), true) = (self, l.is_date()) {
            let x = add_zoned(t, zone, cal, &Inner::of(a), false)?;
            return Ok(x.cmp(&add_zoned(t, zone, cal, &Inner::of(b), false)?));
        }
        let long = |r: &Raw| {
            let i = Inner::of(r);
            let mut days = i.date.days;
            if l.is_calendar() {
                let Relative::Plain(date, cal) = self else { return bad(NEEDS) };
                days += cal.add(date, Span { days: 0, ..i.date }, false)?.days() - date.days();
            }
            let time = i.time + days as i128 * DAY;
            if time.abs() > MOST { bad("Duration is outside of the supported range") } else { Ok(time) }
        };
        Ok(long(a)?.cmp(&long(b)?))
    }
}
