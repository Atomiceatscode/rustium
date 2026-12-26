//! `Temporal`: dates, times, zones and durations that keep apart what `Date`
//! mixes up (the Temporal proposal).

pub mod calendar;
pub mod duration;
pub mod iso;
mod moon;
pub mod read;
#[cfg(test)]
mod tests;
pub mod zone;

use super::intl;
use crate::bigint::BigInt;
use crate::heap::*;
use crate::vm::*;
pub use calendar::Cal;
use calendar::*;
use duration::{Inner, Origin, Relative, Rounding};
pub use duration::Raw;
use iso::*;
use read::*;
use std::rc::Rc;
pub use zone::Zone;
use zone::*;

/// What the objects of `Temporal` are about.
#[derive(Clone, Copy, Debug)]
pub enum Temporal {
    /// Nanoseconds since 1970.
    Instant(i128),
    Zoned(i128, Zone, Cal),
    DateTime(DateTime, Cal),
    Date(Date, Cal),
    Time(Time),
    /// With the first day of the month.
    YearMonth(Date, Cal),
    /// With some year that has the day.
    MonthDay(Date, Cal),
    Duration(Raw),
}

pub fn temporal(vm: &Vm, v: Value) -> Option<Temporal> {
    match &vm.heap[v.as_obj()?].kind {
        Kind::Temporal(t) => Some(**t),
        _ => None,
    }
}

impl Temporal {
    fn proto(&self) -> P {
        match self {
            Temporal::Instant(_) => P::TemporalInstant,
            Temporal::Zoned(..) => P::TemporalZonedDateTime,
            Temporal::DateTime(..) => P::TemporalPlainDateTime,
            Temporal::Date(..) => P::TemporalPlainDate,
            Temporal::Time(_) => P::TemporalPlainTime,
            Temporal::YearMonth(..) => P::TemporalPlainYearMonth,
            Temporal::MonthDay(..) => P::TemporalPlainMonthDay,
            Temporal::Duration(_) => P::TemporalDuration,
        }
    }
    fn new(self, vm: &mut Vm) -> Res {
        Ok(Value::Obj(vm.new_kind(self.proto(), Kind::Temporal(Box::new(self)))))
    }
    /// The result of a constructor.
    fn create(self, vm: &mut Vm, target: ObjId) -> Res {
        vm.create_from(target, self.proto(), Kind::Temporal(Box::new(self))).map(Value::Obj)
    }
}

/// The value of the object that a method was called on.
macro_rules! this {
    ($name:ident, $t:ty, $class:literal, $p:pat => $out:expr) => {
        fn $name(vm: &mut Vm, this: Value) -> Res<$t> {
            match temporal(vm, this) {
                Some($p) => Ok($out),
                _ => vm.incompatible(concat!("Temporal.", $class, ".prototype"), this),
            }
        }
    };
}
this!(this_instant, i128, "Instant", Temporal::Instant(t) => t);
this!(this_zoned, (i128, Zone, Cal), "ZonedDateTime", Temporal::Zoned(t, z, c) => (t, z, c));
this!(this_date_time, (DateTime, Cal), "PlainDateTime", Temporal::DateTime(d, c) => (d, c));
this!(this_date, (Date, Cal), "PlainDate", Temporal::Date(d, c) => (d, c));
this!(this_time, Time, "PlainTime", Temporal::Time(t) => t);
this!(this_year_month, (Date, Cal), "PlainYearMonth", Temporal::YearMonth(d, c) => (d, c));
this!(this_month_day, (Date, Cal), "PlainMonthDay", Temporal::MonthDay(d, c) => (d, c));
this!(this_duration, Raw, "Duration", Temporal::Duration(r) => r);

fn big(vm: &mut Vm, n: i128) -> Value {
    let b = BigInt::parse(&n.to_string()).unwrap_or_default();
    vm.heap.new_big(Rc::new(b))
}
fn from_big(vm: &mut Vm, v: Value) -> Res<i128> {
    let b = vm.to_bigint(v)?;
    let n = if b.bits() > 100 { i128::MAX } else { b.to_string_radix(10).parse().unwrap_or(i128::MAX) };
    ok(vm, check_instant(n))
}
fn num(n: impl Into<f64>) -> Res {
    Ok(Value::Num(n.into()))
}
fn int(n: i64) -> Res {
    Ok(Value::Num(n as f64))
}

fn class(vm: &mut Vm, all: ObjId, name: &str, length: u32, proto: P, f: Native) -> (ObjId, ObjId) {
    let p = vm.new_proto(proto, P::Object);
    let c = vm.new_native_with(name, length, f, Vec::new(), true);
    vm.link_class(c, p);
    vm.constant(all, name, c, WC);
    vm.tag(p, &format!("Temporal.{name}"));
    vm.method(p, "valueOf", 0, |vm, _, _| wrong(vm, "Temporal objects can't be compared with < or >; use compare()"));
    vm.method(p, "toLocaleString", 0, |vm, this, args| match temporal(vm, this) {
        Some(t) => intl::temporal_to_locale(vm, t, args),
        None => vm.incompatible("Temporal.prototype.toLocaleString", this),
    });
    (c, p)
}

pub fn install(vm: &mut Vm) {
    let all = vm.new_object();
    vm.tag(all, "Temporal");
    let g = vm.global;
    vm.constant(g, "Temporal", all, WC);
    now(vm, all);
    instants(vm, all);
    zoned(vm, all);
    date_times(vm, all);
    dates(vm, all);
    times(vm, all);
    year_months(vm, all);
    month_days(vm, all);
    durations(vm, all);
    let p = vm.p(P::Date);
    vm.method(p, "toTemporalInstant", 0, |vm, this, _| {
        let t = super::date::this_time(vm, this)?;
        if t.is_nan() {
            return fail(vm, "Invalid time value");
        }
        Temporal::Instant(t as i128 * 1_000_000).new(vm)
    });
}

fn now(vm: &mut Vm, all: ObjId) {
    let o = vm.new_object();
    vm.tag(o, "Temporal.Now");
    vm.constant(all, "Now", o, WC);
    fn now() -> i128 {
        super::date::now() as i128 * 1_000_000
    }
    vm.method(o, "timeZoneId", 0, |vm, _, _| Ok(vm.new_str(Zone::local().id())));
    vm.method(o, "instant", 0, |vm, _, _| Temporal::Instant(now()).new(vm));
    vm.method(o, "plainDateTimeISO", 0, |vm, _, args| {
        let z = zone_or_local(vm, arg(args, 0))?;
        Temporal::DateTime(z.local_time(now()), Cal::Iso).new(vm)
    });
    vm.method(o, "zonedDateTimeISO", 0, |vm, _, args| {
        let z = zone_or_local(vm, arg(args, 0))?;
        Temporal::Zoned(now(), z, Cal::Iso).new(vm)
    });
    vm.method(o, "plainDateISO", 0, |vm, _, args| {
        let z = zone_or_local(vm, arg(args, 0))?;
        Temporal::Date(z.local_time(now()).date, Cal::Iso).new(vm)
    });
    vm.method(o, "plainTimeISO", 0, |vm, _, args| {
        let z = zone_or_local(vm, arg(args, 0))?;
        Temporal::Time(z.local_time(now()).time).new(vm)
    });
}

// ---- parts of dates ---------------------------------------------------

/// Getters that several classes share.
macro_rules! getters {
    ($vm:expr, $p:expr, $this:ident => $date:expr, $($name:literal: $f:expr),* $(,)?) => {
        $($vm.getter($p, $name, |vm, this, _| {
            let t = $this(vm, this)?;
            let (d, c) = $date(t);
            let f: fn(&mut Vm, Date, Cal) -> Res = $f;
            f(vm, d, c)
        });)*
    };
}
macro_rules! month_getters {
    ($vm:expr, $p:expr, $this:ident => $date:expr) => {
        getters!($vm, $p, $this => $date,
            "calendarId": |vm, _, c| Ok(vm.new_str(c.id())),
            "era": |vm, d, c| Ok(c.era(d).map_or(Value::Undefined, |e| vm.new_str(e.0))),
            "eraYear": |_, d, c| Ok(c.era(d).map_or(Value::Undefined, |e| Value::Num(e.1 as f64))),
            "year": |_, d, c| int(c.fields(d).year),
            "month": |_, d, c| int(c.fields(d).month),
            "monthCode": |vm, d, c| Ok(vm.new_str(code_text(c.fields(d).code))),
            "daysInYear": |_, d, c| int(c.days_in_year(c.fields(d).year)),
            "daysInMonth": |_, d, c| {
                let f = c.fields(d);
                int(c.days_in_month(f.year, f.month))
            },
            "monthsInYear": |_, d, c| int(c.months_in_year(c.fields(d).year)),
            "inLeapYear": |_, d, c| Ok(c.is_leap_year(c.fields(d).year).into()),
        );
    };
}
macro_rules! date_getters {
    ($vm:expr, $p:expr, $this:ident => $date:expr) => {
        month_getters!($vm, $p, $this => $date);
        getters!($vm, $p, $this => $date,
            "day": |_, d, c| int(c.fields(d).day),
            "dayOfWeek": |_, d, _| int(d.weekday()),
            "dayOfYear": |_, d, c| {
                let f = c.fields(d);
                int(d.days() - c.date(f.year, 1, 1).days() + 1)
            },
            "weekOfYear": |_, d, c| if c == Cal::Iso { int(d.week().0) } else { Ok(Value::Undefined) },
            "yearOfWeek": |_, d, c| if c == Cal::Iso { int(d.week().1) } else { Ok(Value::Undefined) },
            "daysInWeek": |_, _, _| num(7),
        );
    };
}
macro_rules! time_getters {
    ($vm:expr, $p:expr, $this:ident => $time:expr) => {
        time_getters!($vm, $p, $this => $time, "hour" 0, "minute" 1, "second" 2, "millisecond" 3, "microsecond" 4, "nanosecond" 5)
    };
    ($vm:expr, $p:expr, $this:ident => $time:expr, $($name:literal $i:literal),*) => {
        $($vm.getter($p, $name, |vm, this, _| {
            let t = $this(vm, this)?;
            let t: Time = $time(t);
            num(t.fields()[$i])
        });)*
    };
}

fn calendar_note(c: Cal, show: Show) -> String {
    match show {
        Show::Never => String::new(),
        Show::Auto if c == Cal::Iso => String::new(),
        Show::Critical => format!("[!u-ca={}]", c.id()),
        _ => format!("[u-ca={}]", c.id()),
    }
}
fn same_calendar(vm: &mut Vm, a: Cal, b: Cal) -> Res<()> {
    if a != b {
        return fail(vm, format!("Calendars {} and {} are not the same", a.id(), b.id()));
    }
    Ok(())
}
fn new_duration(vm: &mut Vm, d: Maybe<Raw>, since: bool) -> Res {
    let r = ok(vm, d)?;
    Temporal::Duration(if since { duration::negated(r).map(|v| v + 0.0) } else { r }).new(vm)
}
/// The duration for `add` and `subtract`.
fn signed_duration(vm: &mut Vm, v: Value, minus: bool) -> Res<Raw> {
    let r = to_duration(vm, v)?;
    Ok(if minus { duration::negated(r).map(|v| v + 0.0) } else { r })
}
fn ordering(o: std::cmp::Ordering) -> Res {
    int(o as i64)
}
/// Two methods that only differ in the direction.
macro_rules! pair {
    ($vm:expr, $p:expr, $a:literal, $b:literal, $f:ident) => {
        $vm.method($p, $a, 1, |vm, this, args| $f(vm, this, args, false));
        $vm.method($p, $b, 1, |vm, this, args| $f(vm, this, args, true));
    };
}

/// The options of `toString` for the time: digits, step, mode.
fn time_options(vm: &mut Vm, o: Options) -> Res<(Digits, i128, Mode)> {
    let digits = o.digits(vm)?;
    let mode = o.mode(vm, Mode::Trunc)?;
    let unit = o.unit(vm, "smallestUnit")?;
    let (digits, step) = precision(vm, unit, digits)?;
    Ok((digits, step, mode))
}
/// Options of `round`: increment, mode and unit.
fn round_options(vm: &mut Vm, v: Value) -> Res<(i128, Mode, Option<Option<Unit>>)> {
    let o = unit_or_options(vm, v, "smallestUnit")?;
    let step = o.increment(vm)?;
    let mode = o.mode(vm, Mode::HalfExpand)?;
    Ok((step, mode, o.unit(vm, "smallestUnit")?))
}
fn needed(vm: &mut Vm, u: Option<Unit>) -> Res<Unit> {
    match u {
        Some(u) => Ok(u),
        None => fail(vm, "A unit is required"),
    }
}

// ---- instants ---------------------------------------------------------

fn instant_text(t: i128, zone: Option<Zone>, digits: Digits) -> String {
    let z = zone.unwrap_or(Zone::Fixed(0));
    let mut s = z.local_time(t).text(digits);
    match zone {
        Some(z) => s.push_str(&offset_rounded(z.offset(t))),
        None => s.push('Z'),
    }
    s
}

fn instants(vm: &mut Vm, all: ObjId) {
    let (c, p) = class(vm, all, "Instant", 1, P::TemporalInstant, |vm, _, args| {
        let target = vm.need_new("Instant")?;
        let t = from_big(vm, arg(args, 0))?;
        Temporal::Instant(t).create(vm, target)
    });
    vm.method(c, "from", 1, |vm, _, args| {
        let t = to_instant(vm, arg(args, 0))?;
        Temporal::Instant(t).new(vm)
    });
    vm.method(c, "fromEpochMilliseconds", 1, |vm, _, args| {
        let n = vm.to_number(arg(args, 0))?;
        if !n.is_finite() || n.fract() != 0.0 || n.abs() > 8.64e15 {
            return fail(vm, "Invalid number of milliseconds");
        }
        Temporal::Instant(n as i128 * 1_000_000).new(vm)
    });
    vm.method(c, "fromEpochNanoseconds", 1, |vm, _, args| {
        let t = from_big(vm, arg(args, 0))?;
        Temporal::Instant(t).new(vm)
    });
    vm.method(c, "compare", 2, |vm, _, args| {
        let a = to_instant(vm, arg(args, 0))?;
        let b = to_instant(vm, arg(args, 1))?;
        ordering(a.cmp(&b))
    });
    vm.getter(p, "epochMilliseconds", |vm, this, _| {
        let t = this_instant(vm, this)?;
        num(t.div_euclid(1_000_000) as f64)
    });
    vm.getter(p, "epochNanoseconds", |vm, this, _| {
        let t = this_instant(vm, this)?;
        Ok(big(vm, t))
    });
    fn add(vm: &mut Vm, this: Value, args: &[Value], minus: bool) -> Res {
        let t = this_instant(vm, this)?;
        let d = signed_duration(vm, arg(args, 0), minus)?;
        if d[..4].iter().any(|v| *v != 0.0) {
            return fail(vm, "Days and longer units have no fixed length without a time zone");
        }
        let t = ok(vm, check_instant(t + Inner::of(&d).time))?;
        Temporal::Instant(t).new(vm)
    }
    pair!(vm, p, "add", "subtract", add);
    fn until(vm: &mut Vm, this: Value, args: &[Value], since: bool) -> Res {
        let t = this_instant(vm, this)?;
        let o = to_instant(vm, arg(args, 0))?;
        let r = difference_options(vm, arg(args, 1), since, Group::Time, &[], Unit::Ns, Unit::Second)?;
        let time = round(o - t, r.step * r.smallest.ns(), r.mode);
        new_duration(vm, Inner { time, ..Inner::default() }.raw(r.largest), since)
    }
    pair!(vm, p, "until", "since", until);
    vm.method(p, "round", 1, |vm, this, args| {
        let t = this_instant(vm, this)?;
        let (step, mode, unit) = round_options(vm, arg(args, 0))?;
        let unit = unit_in(vm, unit, Group::Time, false)?;
        let unit = needed(vm, unit)?;
        check_step(vm, step, DAY / unit.ns(), true)?;
        Temporal::Instant(round_as_positive(t, step * unit.ns(), mode)).new(vm)
    });
    vm.method(p, "equals", 1, |vm, this, args| {
        let t = this_instant(vm, this)?;
        Ok((t == to_instant(vm, arg(args, 0))?).into())
    });
    vm.method(p, "toString", 0, |vm, this, args| {
        let t = this_instant(vm, this)?;
        let o = Options::new(vm, arg(args, 0))?;
        let digits = o.digits(vm)?;
        let mode = o.mode(vm, Mode::Trunc)?;
        let unit = o.unit(vm, "smallestUnit")?;
        let zone = o.get(vm, "timeZone")?;
        let (digits, step) = precision(vm, unit, digits)?;
        let zone = if zone.is_undefined() { None } else { Some(to_zone(vm, zone)?) };
        Ok(vm.new_str(instant_text(round_as_positive(t, step, mode), zone, digits)))
    });
    vm.method(p, "toJSON", 0, |vm, this, _| {
        let t = this_instant(vm, this)?;
        Ok(vm.new_str(instant_text(t, None, Digits::Auto)))
    });
    vm.method(p, "toZonedDateTimeISO", 1, |vm, this, args| {
        let t = this_instant(vm, this)?;
        let z = to_zone(vm, arg(args, 0))?;
        Temporal::Zoned(t, z, Cal::Iso).new(vm)
    });
}

// ---- dates and times in zones -----------------------------------------

struct Shown {
    calendar: Show,
    offset: bool,
    zone: Show,
    digits: Digits,
}
fn zoned_text((t, z, c): (i128, Zone, Cal), s: Shown) -> String {
    let mut out = z.local_time(t).text(s.digits);
    if s.offset {
        out.push_str(&offset_rounded(z.offset(t)));
    }
    match s.zone {
        Show::Never => {}
        Show::Critical => out.push_str(&format!("[!{}]", z.id())),
        _ => out.push_str(&format!("[{}]", z.id())),
    }
    out + &calendar_note(c, s.calendar)
}

fn zoned(vm: &mut Vm, all: ObjId) {
    let (c, p) = class(vm, all, "ZonedDateTime", 2, P::TemporalZonedDateTime, |vm, _, args| {
        let target = vm.need_new("ZonedDateTime")?;
        let t = from_big(vm, arg(args, 0))?;
        let z = only_string(vm, arg(args, 1))?;
        let z = ok(vm, Zone::parse(&z))?;
        let c = calendar_argument(vm, arg(args, 2))?;
        Temporal::Zoned(t, z, c).create(vm, target)
    });
    fn new(vm: &mut Vm, (t, z, c): (i128, Zone, Cal)) -> Res {
        Temporal::Zoned(t, z, c).new(vm)
    }
    vm.method(c, "from", 1, |vm, _, args| {
        let t = to_zoned(vm, arg(args, 0), arg(args, 1))?;
        new(vm, t)
    });
    vm.method(c, "compare", 2, |vm, _, args| {
        let a = to_zoned(vm, arg(args, 0), Value::Undefined)?;
        let b = to_zoned(vm, arg(args, 1), Value::Undefined)?;
        ordering(a.0.cmp(&b.0))
    });
    type Z = (i128, Zone, Cal);
    date_getters!(vm, p, this_zoned => |t: Z| (t.1.local_time(t.0).date, t.2));
    time_getters!(vm, p, this_zoned => |t: Z| t.1.local_time(t.0).time);
    vm.getter(p, "timeZoneId", |vm, this, _| {
        let t = this_zoned(vm, this)?;
        Ok(vm.new_str(t.1.id()))
    });
    vm.getter(p, "epochMilliseconds", |vm, this, _| {
        let t = this_zoned(vm, this)?;
        num(t.0.div_euclid(1_000_000) as f64)
    });
    vm.getter(p, "epochNanoseconds", |vm, this, _| {
        let t = this_zoned(vm, this)?;
        Ok(big(vm, t.0))
    });
    vm.getter(p, "hoursInDay", |vm, this, _| {
        let (t, z, _) = this_zoned(vm, this)?;
        let d = z.local_time(t).date;
        let from = ok(vm, z.day_start(d))?;
        let to = ok(vm, z.day_start(d.plus(1)))?;
        num(ratio(to - from, Unit::Hour.ns()))
    });
    vm.getter(p, "offsetNanoseconds", |vm, this, _| {
        let t = this_zoned(vm, this)?;
        int(t.1.offset(t.0))
    });
    vm.getter(p, "offset", |vm, this, _| {
        let t = this_zoned(vm, this)?;
        Ok(vm.new_str(offset_text(t.1.offset(t.0))))
    });
    vm.method(p, "with", 1, |vm, this, args| {
        let (t, z, c) = this_zoned(vm, this)?;
        let o = partial_object(vm, arg(args, 0))?;
        let at = z.local_time(t);
        let mut b = Bag::of(c, at.date, DATE);
        b.set_time(at.time);
        b.offset = Some(z.offset(t));
        let more = Bag::read(vm, c, o, DATE | TIME | OFFSET, true)?;
        let b = b.merge(more);
        let o = Options::new(vm, arg(args, 1))?;
        let choice = o.disambiguation(vm)?;
        let offset = o.offset(vm, Offset::Prefer)?;
        let strict = o.strict(vm)?;
        let d = b.date(vm, c, strict)?;
        let time = b.clock(vm, strict)?;
        let known = Known::Offset(b.offset.unwrap_or(0), false);
        let t = ok(vm, find_instant(d, Some(time), known, z, choice, offset))?;
        new(vm, (t, z, c))
    });
    vm.method(p, "withPlainTime", 0, |vm, this, args| {
        let (t, z, c) = this_zoned(vm, this)?;
        let d = z.local_time(t).date;
        let t = match arg(args, 0) {
            Value::Undefined => z.day_start(d),
            v => {
                let time = to_time(vm, v, Value::Undefined)?;
                z.instant(d.at(time), Choice::Compatible)
            }
        };
        let t = ok(vm, t)?;
        new(vm, (t, z, c))
    });
    vm.method(p, "withTimeZone", 1, |vm, this, args| {
        let (t, _, c) = this_zoned(vm, this)?;
        let z = to_zone(vm, arg(args, 0))?;
        new(vm, (t, z, c))
    });
    vm.method(p, "withCalendar", 1, |vm, this, args| {
        let (t, z, _) = this_zoned(vm, this)?;
        let c = to_calendar(vm, arg(args, 0))?;
        new(vm, (t, z, c))
    });
    fn add(vm: &mut Vm, this: Value, args: &[Value], minus: bool) -> Res {
        let (t, z, c) = this_zoned(vm, this)?;
        let d = signed_duration(vm, arg(args, 0), minus)?;
        let s = strict(vm, arg(args, 1))?;
        let t = ok(vm, duration::add_zoned(t, z, c, &Inner::of(&d), s))?;
        new(vm, (t, z, c))
    }
    pair!(vm, p, "add", "subtract", add);
    fn until(vm: &mut Vm, this: Value, args: &[Value], since: bool) -> Res {
        let (t, z, c) = this_zoned(vm, this)?;
        let o = to_zoned(vm, arg(args, 0), Value::Undefined)?;
        same_calendar(vm, c, o.2)?;
        let r = difference_options(vm, arg(args, 1), since, Group::All, &[], Unit::Ns, Unit::Hour)?;
        if r.largest.is_date() && !z.is_same(o.1) {
            return fail(vm, "Time zones must be the same to count in days or longer units");
        }
        if t == o.0 {
            return new_duration(vm, Ok([0.0; 10]), false);
        }
        let d = duration::until_zoned(t, o.0, z, c, &r).and_then(|d| d.raw(if r.largest.is_date() { Unit::Hour } else { r.largest }));
        new_duration(vm, d, since)
    }
    pair!(vm, p, "until", "since", until);
    vm.method(p, "round", 1, |vm, this, args| {
        let (t, z, c) = this_zoned(vm, this)?;
        let (step, mode, unit) = round_options(vm, arg(args, 0))?;
        let unit = day_or_time(vm, unit)?;
        check_step(vm, step, unit.most().unwrap_or(1), false)?;
        if unit == Unit::Ns && step == 1 {
            return new(vm, (t, z, c));
        }
        let at = z.local_time(t);
        let t = if unit == Unit::Day {
            let from = ok(vm, z.day_start(at.date))?;
            let to = ok(vm, z.day_start(at.date.plus(1)))?;
            // Midnight may come twice; what follows still belongs to the day.
            let part = (t - from).min(to - from - 1);
            ok(vm, check_instant(from + round_as_positive(part, to - from, mode)))?
        } else {
            let to = round_time(at, step * unit.ns(), mode);
            let known = Known::Offset(z.offset(t), false);
            ok(vm, find_instant(to.date, Some(to.time), known, z, Choice::Compatible, Offset::Prefer))?
        };
        new(vm, (t, z, c))
    });
    vm.method(p, "equals", 1, |vm, this, args| {
        let (t, z, c) = this_zoned(vm, this)?;
        let o = to_zoned(vm, arg(args, 0), Value::Undefined)?;
        Ok((t == o.0 && z.is_same(o.1) && c == o.2).into())
    });
    vm.method(p, "toString", 0, |vm, this, args| {
        let (t, z, c) = this_zoned(vm, this)?;
        let o = Options::new(vm, arg(args, 0))?;
        let calendar = o.show_calendar(vm)?;
        let digits = o.digits(vm)?;
        let offset = o.choice(vm, "offset", &[(true, "auto"), (false, "never")], true)?;
        let mode = o.mode(vm, Mode::Trunc)?;
        let unit = o.unit(vm, "smallestUnit")?;
        let zone = o.choice(vm, "timeZoneName", &[(Show::Auto, "auto"), (Show::Never, "never"), (Show::Critical, "critical")], Show::Auto)?;
        let (digits, step) = precision(vm, unit, digits)?;
        let t = round_as_positive(t, step, mode);
        Ok(vm.new_str(zoned_text((t, z, c), Shown { calendar, offset, zone, digits })))
    });
    vm.method(p, "toJSON", 0, |vm, this, _| {
        let t = this_zoned(vm, this)?;
        Ok(vm.new_str(zoned_text(t, Shown { calendar: Show::Auto, offset: true, zone: Show::Auto, digits: Digits::Auto })))
    });
    vm.method(p, "startOfDay", 0, |vm, this, _| {
        let (t, z, c) = this_zoned(vm, this)?;
        let t = ok(vm, z.day_start(z.local_time(t).date))?;
        new(vm, (t, z, c))
    });
    vm.method(p, "getTimeZoneTransition", 1, |vm, this, args| {
        let (t, z, c) = this_zoned(vm, this)?;
        let v = arg(args, 0);
        if v.is_undefined() {
            return wrong(vm, "Must specify a direction");
        }
        let o = unit_or_options(vm, v, "direction")?;
        let way = o.choice(vm, "direction", &[(1, "next"), (-1, "previous")], 0)?;
        if way == 0 {
            return fail(vm, "Must specify a direction");
        }
        match z.next(t, way) {
            Some(t) => new(vm, (t, z, c)),
            None => Ok(Value::Null),
        }
    });
    vm.method(p, "toInstant", 0, |vm, this, _| {
        let t = this_zoned(vm, this)?;
        Temporal::Instant(t.0).new(vm)
    });
    vm.method(p, "toPlainDate", 0, |vm, this, _| {
        let (t, z, c) = this_zoned(vm, this)?;
        Temporal::Date(z.local_time(t).date, c).new(vm)
    });
    vm.method(p, "toPlainTime", 0, |vm, this, _| {
        let (t, z, _) = this_zoned(vm, this)?;
        Temporal::Time(z.local_time(t).time).new(vm)
    });
    vm.method(p, "toPlainDateTime", 0, |vm, this, _| {
        let (t, z, c) = this_zoned(vm, this)?;
        Temporal::DateTime(z.local_time(t), c).new(vm)
    });
}

/// The unit that `round` is for: a day or shorter.
fn day_or_time(vm: &mut Vm, u: Option<Option<Unit>>) -> Res<Unit> {
    let u = if u == Some(Some(Unit::Day)) { Some(Unit::Day) } else { unit_in(vm, u, Group::Time, false)? };
    needed(vm, u)
}
fn round_time(d: DateTime, step: i128, mode: Mode) -> DateTime {
    let (days, time) = Time::from_ns(round(d.time.ns_of_day(), step, mode));
    d.date.plus(days).at(time)
}

// ---- dates with times -------------------------------------------------

fn numbers<const N: usize>(vm: &mut Vm, args: &[Value], from: usize, needed: usize) -> Res<[f64; N]> {
    let mut out = [0.0; N];
    for (i, v) in out.iter_mut().enumerate() {
        let a = arg(args, from + i);
        if i < needed || !a.is_undefined() {
            *v = whole(vm, a)?;
        }
    }
    Ok(out)
}

fn date_times(vm: &mut Vm, all: ObjId) {
    fn new(vm: &mut Vm, d: Maybe<DateTime>, c: Cal) -> Res {
        let d = ok(vm, d.and_then(DateTime::check))?;
        Temporal::DateTime(d, c).new(vm)
    }
    let (c, p) = class(vm, all, "PlainDateTime", 3, P::TemporalPlainDateTime, |vm, _, args| {
        let target = vm.need_new("PlainDateTime")?;
        let d: [f64; 3] = numbers(vm, args, 0, 3)?;
        let t: [f64; 6] = numbers(vm, args, 3, 0)?;
        let c = calendar_argument(vm, arg(args, 9))?;
        let (Some(d), Some(t)) = (Date::valid(d[0], d[1], d[2]), Time::valid(t)) else { return fail(vm, "Invalid date or time") };
        let d = ok(vm, d.at(t).check())?;
        Temporal::DateTime(d, c).create(vm, target)
    });
    vm.method(c, "from", 1, |vm, _, args| {
        let (d, c) = to_date_time(vm, arg(args, 0), arg(args, 1))?;
        new(vm, Ok(d), c)
    });
    vm.method(c, "compare", 2, |vm, _, args| {
        let a = to_date_time(vm, arg(args, 0), Value::Undefined)?;
        let b = to_date_time(vm, arg(args, 1), Value::Undefined)?;
        ordering(a.0.ns().cmp(&b.0.ns()))
    });
    date_getters!(vm, p, this_date_time => |t: (DateTime, Cal)| (t.0.date, t.1));
    time_getters!(vm, p, this_date_time => |t: (DateTime, Cal)| t.0.time);
    vm.method(p, "with", 1, |vm, this, args| {
        let (d, c) = this_date_time(vm, this)?;
        let o = partial_object(vm, arg(args, 0))?;
        let mut b = Bag::of(c, d.date, DATE);
        b.set_time(d.time);
        let more = Bag::read(vm, c, o, DATE | TIME, true)?;
        let b = b.merge(more);
        let s = strict(vm, arg(args, 1))?;
        let d = b.date(vm, c, s)?;
        let t = b.clock(vm, s)?;
        new(vm, Ok(d.at(t)), c)
    });
    vm.method(p, "withPlainTime", 0, |vm, this, args| {
        let (d, c) = this_date_time(vm, this)?;
        let t = time_or_midnight(vm, arg(args, 0))?;
        new(vm, Ok(d.date.at(t)), c)
    });
    vm.method(p, "withCalendar", 1, |vm, this, args| {
        let (d, _) = this_date_time(vm, this)?;
        let c = to_calendar(vm, arg(args, 0))?;
        new(vm, Ok(d), c)
    });
    fn add(vm: &mut Vm, this: Value, args: &[Value], minus: bool) -> Res {
        let (d, c) = this_date_time(vm, this)?;
        let r = signed_duration(vm, arg(args, 0), minus)?;
        let s = strict(vm, arg(args, 1))?;
        let i = Inner::of(&r);
        let (days, time) = Time::from_ns(d.time.ns_of_day() + i.time);
        let to = c.add(d.date, Span { days: i.date.days + days, ..i.date }, s);
        new(vm, to.map(|d| d.at(time)), c)
    }
    pair!(vm, p, "add", "subtract", add);
    fn until(vm: &mut Vm, this: Value, args: &[Value], since: bool) -> Res {
        let (d, c) = this_date_time(vm, this)?;
        let (e, o) = to_date_time(vm, arg(args, 0), Value::Undefined)?;
        same_calendar(vm, c, o)?;
        let r = difference_options(vm, arg(args, 1), since, Group::All, &[], Unit::Ns, Unit::Day)?;
        let d = duration::until_plain(d, e, c, &r).and_then(|x| x.raw(r.largest));
        new_duration(vm, d, since)
    }
    pair!(vm, p, "until", "since", until);
    vm.method(p, "round", 1, |vm, this, args| {
        let (d, c) = this_date_time(vm, this)?;
        let (step, mode, unit) = round_options(vm, arg(args, 0))?;
        let unit = day_or_time(vm, unit)?;
        check_step(vm, step, unit.most().unwrap_or(1), false)?;
        new(vm, Ok(round_time(d, step * unit.ns(), mode)), c)
    });
    vm.method(p, "equals", 1, |vm, this, args| {
        let (d, c) = this_date_time(vm, this)?;
        let o = to_date_time(vm, arg(args, 0), Value::Undefined)?;
        Ok((d.ns() == o.0.ns() && c == o.1).into())
    });
    vm.method(p, "toString", 0, |vm, this, args| {
        let (d, c) = this_date_time(vm, this)?;
        let o = Options::new(vm, arg(args, 0))?;
        let show = o.show_calendar(vm)?;
        let (digits, step, mode) = time_options(vm, o)?;
        let d = ok(vm, round_time(d, step, mode).check())?;
        Ok(vm.new_str(d.text(digits) + &calendar_note(c, show)))
    });
    vm.method(p, "toJSON", 0, |vm, this, _| {
        let (d, c) = this_date_time(vm, this)?;
        Ok(vm.new_str(d.text(Digits::Auto) + &calendar_note(c, Show::Auto)))
    });
    vm.method(p, "toZonedDateTime", 1, |vm, this, args| {
        let (d, c) = this_date_time(vm, this)?;
        let z = to_zone(vm, arg(args, 0))?;
        let o = Options::new(vm, arg(args, 1))?;
        let how = o.disambiguation(vm)?;
        let t = ok(vm, z.instant(d, how))?;
        Temporal::Zoned(t, z, c).new(vm)
    });
    vm.method(p, "toPlainDate", 0, |vm, this, _| {
        let (d, c) = this_date_time(vm, this)?;
        Temporal::Date(d.date, c).new(vm)
    });
    vm.method(p, "toPlainTime", 0, |vm, this, _| {
        let (d, _) = this_date_time(vm, this)?;
        Temporal::Time(d.time).new(vm)
    });
}
fn time_or_midnight(vm: &mut Vm, v: Value) -> Res<Time> {
    if v.is_undefined() { Ok(Time::MIDNIGHT) } else { to_time(vm, v, Value::Undefined) }
}

// ---- dates ------------------------------------------------------------

/// The days, with those that hours make up.
fn date_span(r: &Raw) -> Span {
    let i = Inner::of(r);
    Span { days: i.date.days + (i.time / DAY) as i64, ..i.date }
}
/// The difference of two dates.
fn dates_until(a: Date, b: Date, c: Cal, r: &Rounding) -> Maybe<Raw> {
    if a == b {
        return Ok([0.0; 10]);
    }
    let date = c.until(a, b, r.largest);
    let d = Inner { date, time: 0 };
    if r.step == 1 && r.smallest == Unit::Day {
        return d.raw(Unit::Day);
    }
    let (from, to) = (a.at(Time::MIDNIGHT), b.at(Time::MIDNIGHT));
    Origin { at: from, cal: c, zone: None }.round(d, from.ns(), to.ns(), r)?.raw(Unit::Day)
}

fn dates(vm: &mut Vm, all: ObjId) {
    fn new(vm: &mut Vm, d: Maybe<Date>, c: Cal) -> Res {
        let d = ok(vm, d.and_then(Date::check))?;
        Temporal::Date(d, c).new(vm)
    }
    let (c, p) = class(vm, all, "PlainDate", 3, P::TemporalPlainDate, |vm, _, args| {
        let target = vm.need_new("PlainDate")?;
        let d: [f64; 3] = numbers(vm, args, 0, 3)?;
        let c = calendar_argument(vm, arg(args, 3))?;
        let Some(d) = Date::valid(d[0], d[1], d[2]) else { return fail(vm, "Invalid date") };
        let d = ok(vm, d.check())?;
        Temporal::Date(d, c).create(vm, target)
    });
    vm.method(c, "from", 1, |vm, _, args| {
        let (d, c) = to_date(vm, arg(args, 0), arg(args, 1))?;
        new(vm, Ok(d), c)
    });
    vm.method(c, "compare", 2, |vm, _, args| {
        let a = to_date(vm, arg(args, 0), Value::Undefined)?;
        let b = to_date(vm, arg(args, 1), Value::Undefined)?;
        ordering(a.0.cmp(&b.0))
    });
    date_getters!(vm, p, this_date => |t: (Date, Cal)| t);
    vm.method(p, "toPlainYearMonth", 0, |vm, this, _| {
        let (d, c) = this_date(vm, this)?;
        let d = ok(vm, check_month(d))?;
        Temporal::YearMonth(month_start(d, c), c).new(vm)
    });
    vm.method(p, "toPlainMonthDay", 0, |vm, this, _| {
        let (d, c) = this_date(vm, this)?;
        let f = c.fields(d);
        let d = ok(vm, c.reference(f.code, f.day, false))?;
        Temporal::MonthDay(d, c).new(vm)
    });
    fn add(vm: &mut Vm, this: Value, args: &[Value], minus: bool) -> Res {
        let (d, c) = this_date(vm, this)?;
        let r = signed_duration(vm, arg(args, 0), minus)?;
        let s = strict(vm, arg(args, 1))?;
        new(vm, c.add(d, date_span(&r), s), c)
    }
    pair!(vm, p, "add", "subtract", add);
    vm.method(p, "with", 1, |vm, this, args| {
        let (d, c) = this_date(vm, this)?;
        let o = partial_object(vm, arg(args, 0))?;
        let more = Bag::read(vm, c, o, DATE, true)?;
        let b = Bag::of(c, d, DATE).merge(more);
        let s = strict(vm, arg(args, 1))?;
        let d = b.date(vm, c, s)?;
        new(vm, Ok(d), c)
    });
    vm.method(p, "withCalendar", 1, |vm, this, args| {
        let (d, _) = this_date(vm, this)?;
        let c = to_calendar(vm, arg(args, 0))?;
        new(vm, Ok(d), c)
    });
    fn until(vm: &mut Vm, this: Value, args: &[Value], since: bool) -> Res {
        let (d, c) = this_date(vm, this)?;
        let (e, o) = to_date(vm, arg(args, 0), Value::Undefined)?;
        same_calendar(vm, c, o)?;
        let r = difference_options(vm, arg(args, 1), since, Group::Date, &[], Unit::Day, Unit::Day)?;
        new_duration(vm, dates_until(d, e, c, &r), since)
    }
    pair!(vm, p, "until", "since", until);
    vm.method(p, "equals", 1, |vm, this, args| {
        let d = this_date(vm, this)?;
        Ok((d == to_date(vm, arg(args, 0), Value::Undefined)?).into())
    });
    vm.method(p, "toPlainDateTime", 0, |vm, this, args| {
        let (d, c) = this_date(vm, this)?;
        let t = time_or_midnight(vm, arg(args, 0))?;
        let d = ok(vm, d.at(t).check())?;
        Temporal::DateTime(d, c).new(vm)
    });
    vm.method(p, "toZonedDateTime", 1, |vm, this, args| {
        let (d, c) = this_date(vm, this)?;
        let v = arg(args, 0);
        let (z, time) = match v {
            Value::Obj(o) if !matches!(temporal(vm, v), Some(Temporal::Zoned(..))) => {
                let k = vm.heap.key("timeZone");
                match vm.get(o, k)? {
                    Value::Undefined => (to_zone(vm, v)?, Value::Undefined),
                    z => {
                        let z = to_zone(vm, z)?;
                        let k = vm.heap.key("plainTime");
                        (z, vm.get(o, k)?)
                    }
                }
            }
            _ => (to_zone(vm, v)?, Value::Undefined),
        };
        let t = match time {
            Value::Undefined => z.day_start(d),
            v => {
                let t = to_time(vm, v, Value::Undefined)?;
                d.at(t).check().and_then(|d| z.instant(d, Choice::Compatible))
            }
        };
        let t = ok(vm, t)?;
        Temporal::Zoned(t, z, c).new(vm)
    });
    vm.method(p, "toString", 0, |vm, this, args| {
        let (d, c) = this_date(vm, this)?;
        let o = Options::new(vm, arg(args, 0))?;
        let show = o.show_calendar(vm)?;
        Ok(vm.new_str(d.text() + &calendar_note(c, show)))
    });
    vm.method(p, "toJSON", 0, |vm, this, _| {
        let (d, c) = this_date(vm, this)?;
        Ok(vm.new_str(d.text() + &calendar_note(c, Show::Auto)))
    });
}

// ---- times ------------------------------------------------------------

fn times(vm: &mut Vm, all: ObjId) {
    fn new(vm: &mut Vm, t: Time) -> Res {
        Temporal::Time(t).new(vm)
    }
    let (c, p) = class(vm, all, "PlainTime", 0, P::TemporalPlainTime, |vm, _, args| {
        let target = vm.need_new("PlainTime")?;
        let t: [f64; 6] = numbers(vm, args, 0, 0)?;
        match Time::valid(t) {
            Some(t) => Temporal::Time(t).create(vm, target),
            None => fail(vm, "Invalid time"),
        }
    });
    vm.method(c, "from", 1, |vm, _, args| {
        let t = to_time(vm, arg(args, 0), arg(args, 1))?;
        new(vm, t)
    });
    vm.method(c, "compare", 2, |vm, _, args| {
        let a = to_time(vm, arg(args, 0), Value::Undefined)?;
        let b = to_time(vm, arg(args, 1), Value::Undefined)?;
        ordering(a.ns_of_day().cmp(&b.ns_of_day()))
    });
    time_getters!(vm, p, this_time => |t: Time| t);
    fn add(vm: &mut Vm, this: Value, args: &[Value], minus: bool) -> Res {
        let t = this_time(vm, this)?;
        let r = signed_duration(vm, arg(args, 0), minus)?;
        new(vm, Time::from_ns(t.ns_of_day() + Inner::of(&r).time).1)
    }
    pair!(vm, p, "add", "subtract", add);
    vm.method(p, "with", 1, |vm, this, args| {
        let t = this_time(vm, this)?;
        let o = partial_object(vm, arg(args, 0))?;
        let more = Bag::read(vm, Cal::Iso, o, TIME, true)?;
        let mut b = Bag::default();
        b.set_time(t);
        let b = b.merge(more);
        let s = strict(vm, arg(args, 1))?;
        let t = b.clock(vm, s)?;
        new(vm, t)
    });
    fn until(vm: &mut Vm, this: Value, args: &[Value], since: bool) -> Res {
        let t = this_time(vm, this)?;
        let o = to_time(vm, arg(args, 0), Value::Undefined)?;
        let r = difference_options(vm, arg(args, 1), since, Group::Time, &[], Unit::Ns, Unit::Hour)?;
        let time = round(o.ns_of_day() - t.ns_of_day(), r.step * r.smallest.ns(), r.mode);
        new_duration(vm, Inner { time, ..Inner::default() }.raw(r.largest), since)
    }
    pair!(vm, p, "until", "since", until);
    vm.method(p, "round", 1, |vm, this, args| {
        let t = this_time(vm, this)?;
        let (step, mode, unit) = round_options(vm, arg(args, 0))?;
        let unit = unit_in(vm, unit, Group::Time, false)?;
        let unit = needed(vm, unit)?;
        check_step(vm, step, unit.most().unwrap_or(1), false)?;
        new(vm, Time::from_ns(round(t.ns_of_day(), step * unit.ns(), mode)).1)
    });
    vm.method(p, "equals", 1, |vm, this, args| {
        let t = this_time(vm, this)?;
        Ok((t == to_time(vm, arg(args, 0), Value::Undefined)?).into())
    });
    vm.method(p, "toString", 0, |vm, this, args| {
        let t = this_time(vm, this)?;
        let o = Options::new(vm, arg(args, 0))?;
        let (digits, step, mode) = time_options(vm, o)?;
        Ok(vm.new_str(Time::from_ns(round(t.ns_of_day(), step, mode)).1.text(digits)))
    });
    vm.method(p, "toJSON", 0, |vm, this, _| {
        let t = this_time(vm, this)?;
        Ok(vm.new_str(t.text(Digits::Auto)))
    });
}

// ---- months and days --------------------------------------------------

fn year_month_text(d: Date, c: Cal, show: Show) -> String {
    let mut s = d.text();
    if c == Cal::Iso && !matches!(show, Show::Always | Show::Critical) {
        s.truncate(s.len() - 3);
    }
    s + &calendar_note(c, show)
}
fn month_day_text(d: Date, c: Cal, show: Show) -> String {
    let s = d.text();
    let short = c == Cal::Iso && !matches!(show, Show::Always | Show::Critical);
    format!("{}{}", if short { &s[s.len() - 5..] } else { &s }, calendar_note(c, show))
}

fn year_months(vm: &mut Vm, all: ObjId) {
    fn new(vm: &mut Vm, d: Date, c: Cal) -> Res {
        Temporal::YearMonth(d, c).new(vm)
    }
    let (c, p) = class(vm, all, "PlainYearMonth", 2, P::TemporalPlainYearMonth, |vm, _, args| {
        let target = vm.need_new("PlainYearMonth")?;
        let d: [f64; 2] = numbers(vm, args, 0, 2)?;
        let c = calendar_argument(vm, arg(args, 2))?;
        let day = if arg(args, 3).is_undefined() { 1.0 } else { whole(vm, args[3])? };
        let Some(d) = Date::valid(d[0], d[1], day) else { return fail(vm, "Invalid date") };
        let d = ok(vm, check_month(d))?;
        Temporal::YearMonth(d, c).create(vm, target)
    });
    vm.method(c, "from", 1, |vm, _, args| {
        let (d, c) = to_year_month(vm, arg(args, 0), arg(args, 1))?;
        new(vm, d, c)
    });
    vm.method(c, "compare", 2, |vm, _, args| {
        let a = to_year_month(vm, arg(args, 0), Value::Undefined)?;
        let b = to_year_month(vm, arg(args, 1), Value::Undefined)?;
        ordering(a.0.cmp(&b.0))
    });
    month_getters!(vm, p, this_year_month => |t: (Date, Cal)| t);
    vm.method(p, "with", 1, |vm, this, args| {
        let (d, c) = this_year_month(vm, this)?;
        let o = partial_object(vm, arg(args, 0))?;
        let more = Bag::read(vm, c, o, YEAR | MONTH, true)?;
        let b = Bag::of(c, d, YEAR | MONTH).merge(more);
        let s = strict(vm, arg(args, 1))?;
        let d = b.year_month(vm, c, s)?;
        new(vm, d, c)
    });
    fn add(vm: &mut Vm, this: Value, args: &[Value], minus: bool) -> Res {
        let (d, c) = this_year_month(vm, this)?;
        let r = signed_duration(vm, arg(args, 0), minus)?;
        let s = strict(vm, arg(args, 1))?;
        if r[2..].iter().any(|v| *v != 0.0) {
            return fail(vm, "Only years and months can be added to a month");
        }
        let d = month_start(d, c).check().and_then(|d| c.add(d, Inner::of(&r).date, s)).and_then(check_month);
        let d = ok(vm, d)?;
        new(vm, month_start(d, c), c)
    }
    pair!(vm, p, "add", "subtract", add);
    fn until(vm: &mut Vm, this: Value, args: &[Value], since: bool) -> Res {
        let (d, c) = this_year_month(vm, this)?;
        let (e, o) = to_year_month(vm, arg(args, 0), Value::Undefined)?;
        same_calendar(vm, c, o)?;
        let r = difference_options(vm, arg(args, 1), since, Group::Date, &[Unit::Week, Unit::Day], Unit::Month, Unit::Year)?;
        if d == e {
            return new_duration(vm, Ok([0.0; 10]), false);
        }
        let from = ok(vm, month_start(d, c).check())?;
        let to = ok(vm, month_start(e, c).check())?;
        let exact = r.step == 1 && r.smallest == Unit::Month;
        let raw = if exact { Inner { date: c.until(from, to, r.largest), time: 0 }.raw(Unit::Day) } else { dates_until(from, to, c, &r) };
        new_duration(vm, raw, since)
    }
    pair!(vm, p, "until", "since", until);
    vm.method(p, "equals", 1, |vm, this, args| {
        let d = this_year_month(vm, this)?;
        Ok((d == to_year_month(vm, arg(args, 0), Value::Undefined)?).into())
    });
    vm.method(p, "toString", 0, |vm, this, args| {
        let (d, c) = this_year_month(vm, this)?;
        let o = Options::new(vm, arg(args, 0))?;
        let show = o.show_calendar(vm)?;
        Ok(vm.new_str(year_month_text(d, c, show)))
    });
    vm.method(p, "toJSON", 0, |vm, this, _| {
        let (d, c) = this_year_month(vm, this)?;
        Ok(vm.new_str(year_month_text(d, c, Show::Auto)))
    });
    vm.method(p, "toPlainDate", 1, |vm, this, args| {
        let (d, c) = this_year_month(vm, this)?;
        let Value::Obj(o) = arg(args, 0) else { return wrong(vm, "Argument must be an object with a day") };
        let more = Bag::read(vm, c, o, DAYS, false)?;
        let b = Bag::of(c, d, YEAR | MONTH).merge(more);
        let d = b.date(vm, c, false)?;
        Temporal::Date(d, c).new(vm)
    });
}

fn month_days(vm: &mut Vm, all: ObjId) {
    fn new(vm: &mut Vm, d: Date, c: Cal) -> Res {
        Temporal::MonthDay(d, c).new(vm)
    }
    let (c, p) = class(vm, all, "PlainMonthDay", 2, P::TemporalPlainMonthDay, |vm, _, args| {
        let target = vm.need_new("PlainMonthDay")?;
        let d: [f64; 2] = numbers(vm, args, 0, 2)?;
        let c = calendar_argument(vm, arg(args, 2))?;
        let year = if arg(args, 3).is_undefined() { 1972.0 } else { whole(vm, args[3])? };
        let Some(d) = Date::valid(year, d[0], d[1]) else { return fail(vm, "Invalid date") };
        let d = ok(vm, d.check())?;
        Temporal::MonthDay(d, c).create(vm, target)
    });
    vm.method(c, "from", 1, |vm, _, args| {
        let (d, c) = to_month_day(vm, arg(args, 0), arg(args, 1))?;
        new(vm, d, c)
    });
    getters!(vm, p, this_month_day => |t: (Date, Cal)| t,
        "calendarId": |vm, _, c| Ok(vm.new_str(c.id())),
        "monthCode": |vm, d, c| Ok(vm.new_str(code_text(c.fields(d).code))),
        "day": |_, d, c| int(c.fields(d).day),
    );
    vm.method(p, "with", 1, |vm, this, args| {
        let (d, c) = this_month_day(vm, this)?;
        let o = partial_object(vm, arg(args, 0))?;
        let more = Bag::read(vm, c, o, DATE, true)?;
        let b = Bag::of(c, d, MONTH | DAYS).merge(more);
        let s = strict(vm, arg(args, 1))?;
        let d = b.month_day(vm, c, s)?;
        new(vm, d, c)
    });
    vm.method(p, "equals", 1, |vm, this, args| {
        let d = this_month_day(vm, this)?;
        Ok((d == to_month_day(vm, arg(args, 0), Value::Undefined)?).into())
    });
    vm.method(p, "toString", 0, |vm, this, args| {
        let (d, c) = this_month_day(vm, this)?;
        let o = Options::new(vm, arg(args, 0))?;
        let show = o.show_calendar(vm)?;
        Ok(vm.new_str(month_day_text(d, c, show)))
    });
    vm.method(p, "toJSON", 0, |vm, this, _| {
        let (d, c) = this_month_day(vm, this)?;
        Ok(vm.new_str(month_day_text(d, c, Show::Auto)))
    });
    vm.method(p, "toPlainDate", 1, |vm, this, args| {
        let (d, c) = this_month_day(vm, this)?;
        let Value::Obj(o) = arg(args, 0) else { return wrong(vm, "Argument must be an object with a year") };
        let more = Bag::read(vm, c, o, YEAR, false)?;
        let b = Bag::of(c, d, MONTH | DAYS).merge(more);
        let d = b.date(vm, c, false)?;
        Temporal::Date(d, c).new(vm)
    });
}

// ---- durations --------------------------------------------------------

fn durations(vm: &mut Vm, all: ObjId) {
    fn new(vm: &mut Vm, r: Raw) -> Res {
        Temporal::Duration(r).new(vm)
    }
    let (c, p) = class(vm, all, "Duration", 0, P::TemporalDuration, |vm, _, args| {
        let target = vm.need_new("Duration")?;
        let mut r = [0.0; 10];
        for (i, v) in r.iter_mut().enumerate() {
            if !arg(args, i).is_undefined() {
                *v = integral(vm, args[i])?;
            }
        }
        let r = ok(vm, duration::check(r))?;
        Temporal::Duration(r).create(vm, target)
    });
    vm.method(c, "from", 1, |vm, _, args| {
        let r = to_duration(vm, arg(args, 0))?;
        new(vm, r)
    });
    vm.method(c, "compare", 2, |vm, _, args| {
        let a = to_duration(vm, arg(args, 0))?;
        let b = to_duration(vm, arg(args, 1))?;
        let o = Options::new(vm, arg(args, 2))?;
        let r = relative_to(vm, o)?;
        ordering(ok(vm, r.compare(&a, &b))?)
    });
    macro_rules! parts {
        ($($name:literal $i:literal),*) => {
            $(vm.getter(p, $name, |vm, this, _| num(this_duration(vm, this)?[$i]));)*
        };
    }
    parts!("years" 0, "months" 1, "weeks" 2, "days" 3, "hours" 4, "minutes" 5, "seconds" 6, "milliseconds" 7, "microseconds" 8, "nanoseconds" 9);
    vm.getter(p, "sign", |vm, this, _| int(duration::sign(&this_duration(vm, this)?)));
    vm.getter(p, "blank", |vm, this, _| Ok((duration::sign(&this_duration(vm, this)?) == 0).into()));
    vm.method(p, "with", 1, |vm, this, args| {
        let r = this_duration(vm, this)?;
        let Value::Obj(o) = arg(args, 0) else { return wrong(vm, "Argument to with() must be an object") };
        let r = duration_over(vm, o, r)?;
        new(vm, r)
    });
    vm.method(p, "negated", 0, |vm, this, _| {
        let r = this_duration(vm, this)?;
        new(vm, r.map(|v| 0.0 - v))
    });
    vm.method(p, "abs", 0, |vm, this, _| {
        let r = this_duration(vm, this)?;
        new(vm, r.map(f64::abs))
    });
    fn add(vm: &mut Vm, this: Value, args: &[Value], minus: bool) -> Res {
        let a = this_duration(vm, this)?;
        let b = signed_duration(vm, arg(args, 0), minus)?;
        let largest = duration::largest(&a).larger(duration::largest(&b));
        if largest.is_calendar() {
            return fail(vm, "Years, months and weeks can only be added to a date");
        }
        let time = Inner::flat(&a).time + Inner::flat(&b).time;
        new_duration(vm, Inner { time, ..Inner::default() }.raw(largest), false)
    }
    pair!(vm, p, "add", "subtract", add);
    vm.method(p, "round", 1, |vm, this, args| {
        let d = this_duration(vm, this)?;
        let o = unit_or_options(vm, arg(args, 0), "smallestUnit")?;
        let largest = o.unit(vm, "largestUnit")?;
        let relative = relative_to(vm, o)?;
        let step = o.increment(vm)?;
        let mode = o.mode(vm, Mode::HalfExpand)?;
        let smallest = o.unit(vm, "smallestUnit")?;
        let smallest = unit_in(vm, smallest, Group::All, false)?;
        if largest.is_none() && smallest.is_none() {
            return fail(vm, "At least one of smallestUnit or largestUnit is required");
        }
        let smallest = smallest.unwrap_or(Unit::Ns);
        let largest = largest.flatten().unwrap_or(duration::largest(&d).larger(smallest));
        if largest > smallest {
            return fail(vm, "smallestUnit must be smaller than largestUnit");
        }
        if let Some(most) = smallest.most() {
            check_step(vm, step, most, false)?;
        }
        if step > 1 && largest != smallest && smallest.is_date() {
            return fail(vm, "roundingIncrement can't be used with these units");
        }
        new_duration(vm, relative.round(&d, &Rounding { largest, smallest, step, mode }), false)
    });
    vm.method(p, "total", 1, |vm, this, args| {
        let d = this_duration(vm, this)?;
        let o = unit_or_options(vm, arg(args, 0), "unit")?;
        let relative: Relative = relative_to(vm, o)?;
        let unit = o.unit(vm, "unit")?;
        let unit = unit_in(vm, unit, Group::All, false)?;
        let unit = needed(vm, unit)?;
        num(ok(vm, relative.total(&d, unit))?)
    });
    vm.method(p, "toString", 0, |vm, this, args| {
        let d = this_duration(vm, this)?;
        let o = Options::new(vm, arg(args, 0))?;
        let digits = o.digits(vm)?;
        let mode = o.mode(vm, Mode::Trunc)?;
        let unit = o.unit(vm, "smallestUnit")?;
        if unit == Some(Some(Unit::Minute)) {
            return fail(vm, "Invalid unit argument for this method");
        }
        let (digits, step) = precision(vm, unit, digits)?;
        if step == 1 {
            return Ok(vm.new_str(duration::text(&d, digits)));
        }
        let mut i = Inner::of(&d);
        i.time = round(i.time, step, mode);
        let r = ok(vm, i.raw(duration::largest(&d).larger(Unit::Second)))?;
        Ok(vm.new_str(duration::text(&r, digits)))
    });
    vm.method(p, "toJSON", 0, |vm, this, _| {
        let d = this_duration(vm, this)?;
        Ok(vm.new_str(duration::text(&d, Digits::Auto)))
    });
}
