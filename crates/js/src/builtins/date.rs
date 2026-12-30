//! `Date`, with local time from the IANA time zone database.

use super::intl;
use crate::convert::Hint;
use crate::heap::*;
use crate::vm::*;
use chrono::{DateTime, Offset, TimeZone};
use chrono_tz::{OffsetName, Tz};
use std::cell::RefCell;

const DAY: f64 = 86_400_000.0;
const MAX_TIME: f64 = 8.64e15;
pub const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
pub const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December",
];

// ---- time zones -------------------------------------------------------

thread_local! {
    static LOCAL: RefCell<Option<Tz>> = const { RefCell::new(None) };
}

/// The time zone of this computer.
pub fn local_zone() -> Tz {
    LOCAL.with(|l| {
        *l.borrow_mut().get_or_insert_with(|| {
            // Windows is asked once: what it answers with ends with the thread
            // that was first to ask, and is not to be used after that.
            static ZONE: std::sync::OnceLock<Tz> = std::sync::OnceLock::new();
            *ZONE.get_or_init(|| iana_time_zone::get_timezone().ok().and_then(|s| s.parse().ok()).unwrap_or(Tz::UTC))
        })
    })
}
/// Makes programs believe to be somewhere else.
pub fn set_local_zone(name: &str) -> bool {
    let Ok(z) = name.parse() else { return false };
    LOCAL.with(|l| *l.borrow_mut() = Some(z));
    true
}

fn instant(zone: Tz, t: f64) -> DateTime<Tz> {
    let t = t.clamp(-8.2e15, 8.2e15) as i64;
    zone.timestamp_millis_opt(t).single().unwrap_or_else(|| zone.timestamp_nanos(0))
}
/// How far local time is ahead of UTC at some instant, in milliseconds.
pub fn offset_at(zone: Tz, t: f64) -> f64 {
    if zone == Tz::UTC || !t.is_finite() {
        return 0.0;
    }
    instant(zone, t).offset().fix().local_minus_utc() as f64 * 1000.0
}
/// Like `EST`, if the zone has such abbreviations.
pub fn abbreviation(zone: Tz, t: f64) -> Option<String> {
    let d = instant(zone, t);
    let s = d.offset().abbreviation()?.to_string();
    s.chars().all(|c| c.is_ascii_uppercase()).then_some(s)
}
pub fn is_daylight_time(zone: Tz, t: f64) -> bool {
    use chrono_tz::OffsetComponents;
    !instant(zone, t).offset().dst_offset().is_zero()
}

/// The instant of a local time. Times that occur twice mean the first, and
/// those that a clock change skips are read with the offset before it.
pub fn to_utc(zone: Tz, t: f64) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    let before = offset_at(zone, t - DAY);
    let after = offset_at(zone, t + DAY);
    if offset_at(zone, t - before) != before && offset_at(zone, t - after) == after {
        return t - after;
    }
    t - before
}
fn to_local(t: f64) -> f64 {
    t + offset_at(local_zone(), t)
}

// ---- calendar ---------------------------------------------------------

/// Days since 1970 of a date in the Gregorian calendar.
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    // Years start in March, so that leap days come last.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m as u32, (doy - (153 * mp + 2) / 5 + 1) as u32)
}

/// A moment taken apart.
#[derive(Clone, Copy, Debug)]
pub struct Parts {
    pub year: i64,
    /// From 1.
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub ms: u32,
    /// From Sunday, which is 0.
    pub weekday: u32,
}

/// Takes a time apart that is already local.
pub fn parts(t: f64) -> Parts {
    let day = (t / DAY).floor();
    let ms = (t - day * DAY) as u32;
    let (year, month, d) = civil_from_days(day as i64);
    Parts {
        year,
        month,
        day: d,
        hour: ms / 3_600_000,
        minute: ms / 60_000 % 60,
        second: ms / 1000 % 60,
        ms: ms % 1000,
        weekday: (day as i64 + 4).rem_euclid(7) as u32,
    }
}
/// The local time of an instant given in milliseconds since 1970.
pub fn local_parts(t: f64) -> Parts {
    parts(to_local(t))
}

fn make_time(h: f64, m: f64, s: f64, ms: f64) -> f64 {
    h.trunc() * 3_600_000.0 + m.trunc() * 60_000.0 + s.trunc() * 1000.0 + ms.trunc()
}
fn make_day(y: f64, m: f64, d: f64) -> f64 {
    if !(y.is_finite() && m.is_finite() && d.is_finite()) {
        return f64::NAN;
    }
    let (y, m) = (y.trunc(), m.trunc());
    let year = y + (m / 12.0).floor();
    if year.abs() > 400_000.0 {
        return f64::NAN;
    }
    days_from_civil(year as i64, m.rem_euclid(12.0) as i64 + 1, 1) as f64 + d.trunc() - 1.0
}
fn make_date(day: f64, time: f64) -> f64 {
    let t = day * DAY + time;
    if t.is_finite() {
        t
    } else {
        f64::NAN
    }
}
fn clip(t: f64) -> f64 {
    if t.abs() <= MAX_TIME {
        t.trunc() + 0.0
    } else {
        f64::NAN
    }
}
fn full_year(y: f64) -> f64 {
    let n = y.trunc();
    if (0.0..=99.0).contains(&n) {
        1900.0 + n
    } else {
        y
    }
}

pub fn now() -> f64 {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    d.as_millis() as f64
}

// ---- parsing ----------------------------------------------------------

/// The date time string format of ECMAScript (§21.4.1.32).
fn parse_iso(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let mut i = 0;
    let digits = |i: &mut usize, n: usize| -> Option<f64> {
        let part = b.get(*i..*i + n)?;
        if !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        *i += n;
        std::str::from_utf8(part).ok()?.parse().ok()
    };
    let eat = |i: &mut usize, c: u8| {
        let hit = b.get(*i) == Some(&c);
        *i += hit as usize;
        hit
    };
    let y = match b.first()? {
        sign @ (b'+' | b'-') => {
            i = 1;
            let y = digits(&mut i, 6)?;
            if *sign == b'-' {
                if y == 0.0 {
                    return None;
                }
                -y
            } else {
                y
            }
        }
        _ => digits(&mut i, 4)?,
    };
    let (mut m, mut d) = (1.0, 1.0);
    if eat(&mut i, b'-') {
        m = digits(&mut i, 2)?;
        if eat(&mut i, b'-') {
            d = digits(&mut i, 2)?;
        }
    }
    if !(1.0..=12.0).contains(&m) || !(1.0..=31.0).contains(&d) {
        return None;
    }
    let day = make_day(y, m - 1.0, d);
    if i == b.len() {
        return Some(make_date(day, 0.0));
    }
    if !eat(&mut i, b'T') && !eat(&mut i, b't') && !eat(&mut i, b' ') {
        return None;
    }
    let h = digits(&mut i, 2)?;
    if !eat(&mut i, b':') {
        return None;
    }
    let min = digits(&mut i, 2)?;
    let (mut s, mut ms) = (0.0, 0.0);
    if eat(&mut i, b':') {
        s = digits(&mut i, 2)?;
        if eat(&mut i, b'.') || eat(&mut i, b',') {
            let from = i;
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            if i == from {
                return None;
            }
            // More than three digits are cut off.
            let mut three = std::str::from_utf8(&b[from..i.min(from + 3)]).ok()?.to_string();
            while three.len() < 3 {
                three.push('0');
            }
            ms = three.parse().ok()?;
        }
    }
    if h > 24.0 || min > 59.0 || s > 59.0 || h == 24.0 && (min > 0.0 || s > 0.0 || ms > 0.0) {
        return None;
    }
    let t = make_date(day, make_time(h, min, s, ms));
    if i == b.len() {
        return Some(to_utc(local_zone(), t));
    }
    if eat(&mut i, b'Z') || eat(&mut i, b'z') {
        return (i == b.len()).then_some(t);
    }
    let sign = match b[i] {
        b'+' => 1.0,
        b'-' => -1.0,
        _ => return None,
    };
    i += 1;
    let oh = digits(&mut i, 2)?;
    if !eat(&mut i, b':') {
        return None;
    }
    let om = digits(&mut i, 2)?;
    if i != b.len() || oh > 23.0 || om > 59.0 {
        return None;
    }
    Some(t - sign * make_time(oh, om, 0.0, 0.0))
}

/// Everything else people write: `Dec 25, 1995 13:30`, `12/25/1995`,
/// `Mon, 25 Dec 1995 13:30:00 GMT+0430 (Kabul)`.
fn parse_loose(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut month = None;
    let mut numbers: Vec<(f64, usize)> = Vec::new();
    let mut time: Vec<f64> = Vec::new();
    let mut ms = 0.0;
    let mut half = None;
    let mut offset: Option<f64> = None;
    while i < b.len() {
        let c = b[i];
        match c {
            b'(' => {
                let mut depth = 0;
                while i < b.len() {
                    match b[i] {
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => {}
                    }
                    i += 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
            b'0'..=b'9' => {
                let (n, digits) = number(b, &mut i);
                if b.get(i) == Some(&b':') && time.is_empty() {
                    time.push(n);
                    while b.get(i) == Some(&b':') && time.len() < 3 {
                        i += 1;
                        if !b.get(i).is_some_and(u8::is_ascii_digit) {
                            return None;
                        }
                        time.push(number(b, &mut i).0);
                    }
                    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                        let (n, d) = number(b, &mut i);
                        ms = (n / 10f64.powi(d as i32) * 1000.0).floor();
                    }
                } else {
                    numbers.push((n, digits));
                }
            }
            b'+' | b'-' if (!time.is_empty() || offset.is_some()) && b.get(i + 1).is_some_and(u8::is_ascii_digit) => {
                let sign = if c == b'-' { -1.0 } else { 1.0 };
                i += 1;
                let (n, digits) = number(b, &mut i);
                let (h, m) = if b.get(i) == Some(&b':') {
                    i += 1;
                    (n, number(b, &mut i).0)
                } else if digits <= 2 {
                    (n, 0.0)
                } else {
                    ((n / 100.0).floor(), n % 100.0)
                };
                offset = Some(sign * make_time(h, m, 0.0, 0.0));
            }
            b'a'..=b'z' | b'A'..=b'Z' => {
                let from = i;
                while b.get(i).is_some_and(u8::is_ascii_alphabetic) {
                    i += 1;
                }
                let w = s[from..i].to_ascii_lowercase();
                let start = w.get(..3).unwrap_or("");
                if let Some(m) = MONTHS.iter().position(|m| m[..3].eq_ignore_ascii_case(start)) {
                    month = Some(m as f64);
                } else if DAYS.iter().any(|d| d[..3].eq_ignore_ascii_case(start)) {
                } else {
                    match w.as_str() {
                        "am" | "pm" if !time.is_empty() || !numbers.is_empty() => half = Some(w == "pm"),
                        "z" | "gmt" | "ut" | "utc" => offset = Some(0.0),
                        "est" | "cst" | "mst" | "pst" | "edt" | "cdt" | "mdt" | "pdt" => {
                            let zone = match w.as_bytes()[0] {
                                b'e' => -5.0,
                                b'c' => -6.0,
                                b'm' => -7.0,
                                _ => -8.0,
                            };
                            offset = Some((zone + (&w[1..] == "dt") as u8 as f64) * 3_600_000.0);
                        }
                        "t" if !numbers.is_empty() => {}
                        // Words are fine only before the date.
                        _ if !numbers.is_empty() => return None,
                        _ => {}
                    }
                }
            }
            128.. => return None,
            _ => i += 1,
        }
    }
    let year = |(n, digits): (f64, usize)| match n {
        _ if digits > 2 => n,
        0.0..50.0 => 2000.0 + n,
        _ => 1900.0 + n,
    };
    let (y, m, d) = match (month, numbers.as_slice()) {
        (Some(m), [d]) => (2001.0, m, d.0),
        // The larger number is the year if the first cannot be a day.
        (Some(m), [x, y]) if x.0 > 31.0 || x.1 > 2 => (year(*x), m, y.0),
        (Some(m), [d, y]) => (year(*y), m, d.0),
        (None, [m, d]) => (2001.0, m.0 - 1.0, d.0),
        (None, [y, m, d]) if y.0 > 31.0 || y.1 > 2 => (year(*y), m.0 - 1.0, d.0),
        (None, [m, d, y]) => (year(*y), m.0 - 1.0, d.0),
        (None, [n]) if (1.0..=12.0).contains(&n.0) => (2001.0, n.0 - 1.0, 1.0),
        (None, [n]) if n.0 > 31.0 => (year(*n), 0.0, 1.0),
        _ => return None,
    };
    if !(0.0..12.0).contains(&m) || !(1.0..=31.0).contains(&d) {
        return None;
    }
    let mut h = *time.first().unwrap_or(&0.0);
    let (min, sec) = (*time.get(1).unwrap_or(&0.0), *time.get(2).unwrap_or(&0.0));
    if let Some(pm) = half {
        if !(1.0..=12.0).contains(&h) {
            return None;
        }
        h = h % 12.0 + if pm { 12.0 } else { 0.0 };
    }
    if h > 24.0 || min > 59.0 || sec > 59.0 || h == 24.0 && (min > 0.0 || sec > 0.0) {
        return None;
    }
    let t = make_date(make_day(y, m, d), make_time(h, min, sec, ms));
    Some(match offset {
        Some(o) => t - o,
        None => to_utc(local_zone(), t),
    })
}
fn number(b: &[u8], i: &mut usize) -> (f64, usize) {
    let from = *i;
    let mut n = 0.0;
    while let Some(d @ b'0'..=b'9') = b.get(*i) {
        n = n * 10.0 + (d - b'0') as f64;
        *i += 1;
    }
    (n, *i - from)
}

pub fn parse(s: &str) -> f64 {
    let s = s.trim();
    // There is no year minus zero.
    if s.starts_with("-000000") {
        return f64::NAN;
    }
    clip(parse_iso(s).or_else(|| parse_loose(s)).unwrap_or(f64::NAN))
}

// ---- text -------------------------------------------------------------

fn year_text(y: i64) -> String {
    if y < 0 {
        format!("-{:04}", -y)
    } else {
        format!("{y:04}")
    }
}
fn date_text(p: &Parts) -> String {
    format!("{} {} {:02} {}", &DAYS[p.weekday as usize][..3], &MONTHS[p.month as usize - 1][..3], p.day, year_text(p.year))
}
fn time_text(t: f64, p: &Parts) -> String {
    let zone = local_zone();
    let o = (offset_at(zone, t) / 60_000.0).trunc() as i64;
    let sign = if o < 0 { '-' } else { '+' };
    let name = intl::zone_name(zone, t);
    format!("{:02}:{:02}:{:02} GMT{sign}{:02}{:02} ({name})", p.hour, p.minute, p.second, o.abs() / 60, o.abs() % 60)
}
pub fn to_iso(t: f64) -> String {
    let p = parts(t);
    let y = match p.year {
        0..=9999 => format!("{:04}", p.year),
        y if y < 0 => format!("-{:06}", -y),
        y => format!("+{y:06}"),
    };
    format!("{y}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z", p.month, p.day, p.hour, p.minute, p.second, p.ms)
}
pub fn to_text(t: f64) -> String {
    if t.is_nan() {
        return "Invalid Date".into();
    }
    let p = local_parts(t);
    format!("{} {}", date_text(&p), time_text(t, &p))
}

// ---- the class --------------------------------------------------------

pub(super) fn this_time(vm: &mut Vm, this: Value) -> Res<f64> {
    if let Value::Obj(o) = this {
        if let Kind::Date(t) = vm.heap[o].kind {
            return Ok(t);
        }
    }
    Err(vm.type_error("this is not a Date object."))
}
fn set_time(vm: &mut Vm, this: Value, t: f64) -> Res {
    let t = clip(t);
    if let Value::Obj(o) = this {
        vm.heap[o].kind = Kind::Date(t);
    }
    Ok(Value::Num(t))
}

/// Year, month, day, hours, minutes, seconds, milliseconds.
fn from_components(vm: &mut Vm, args: &[Value]) -> Res<f64> {
    let mut v = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    for (v, &a) in v.iter_mut().zip(args) {
        *v = vm.to_number(a)?;
    }
    let [y, m, d, h, min, s, ms] = v;
    Ok(make_date(make_day(full_year(y), m, d), make_time(h, min, s, ms)))
}

fn date(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let Value::Obj(target) = vm.new_target else {
        return Ok(vm.new_str(to_text(now())));
    };
    let t = match args {
        [] => now(),
        [v] => {
            let v = *v;
            let same = v.as_obj().and_then(|o| if let Kind::Date(t) = vm.heap[o].kind { Some(t) } else { None });
            match same {
                Some(t) => t,
                None => match vm.to_primitive(v, Hint::Default)? {
                    s @ Value::Str(_) => parse(&vm.text(s).to_string()),
                    v => clip(vm.to_number(v)?),
                },
            }
        }
        _ => clip(to_utc(local_zone(), from_components(vm, args)?)),
    };
    vm.create_from(target, P::Date, Kind::Date(t)).map(Value::Obj)
}

pub fn install(vm: &mut Vm) {
    let p = vm.new_proto(P::Date, P::Object);
    let c = vm.class("Date", 7, date, P::Date);
    vm.method(c, "now", 0, |_, _, _| Ok(Value::Num(now())));
    vm.method(c, "parse", 1, |vm, _, args| {
        let s = vm.to_text(arg(args, 0))?;
        Ok(Value::Num(parse(&s)))
    });
    vm.method(c, "UTC", 7, |vm, _, args| Ok(Value::Num(clip(from_components(vm, args)?))));

    macro_rules! getters {
        ($($local:literal $utc:literal $f:expr;)*) => { $(
            vm.method(p, $local, 0, |vm, this, _| {
                let t = this_time(vm, this)?;
                let f: fn(&Parts) -> f64 = $f;
                Ok(Value::Num(if t.is_nan() { t } else { f(&local_parts(t)) }))
            });
            vm.method(p, $utc, 0, |vm, this, _| {
                let t = this_time(vm, this)?;
                let f: fn(&Parts) -> f64 = $f;
                Ok(Value::Num(if t.is_nan() { t } else { f(&parts(t)) }))
            });
        )* };
    }
    getters! {
        "getDate" "getUTCDate" |p| p.day as f64;
        "getDay" "getUTCDay" |p| p.weekday as f64;
        "getFullYear" "getUTCFullYear" |p| p.year as f64;
        "getHours" "getUTCHours" |p| p.hour as f64;
        "getMilliseconds" "getUTCMilliseconds" |p| p.ms as f64;
        "getMinutes" "getUTCMinutes" |p| p.minute as f64;
        "getMonth" "getUTCMonth" |p| p.month as f64 - 1.0;
        "getSeconds" "getUTCSeconds" |p| p.second as f64;
    }
    for name in ["getTime", "valueOf"] {
        vm.method(p, name, 0, |vm, this, _| Ok(Value::Num(this_time(vm, this)?)));
    }
    vm.method(p, "getTimezoneOffset", 0, |vm, this, _| {
        let t = this_time(vm, this)?;
        Ok(Value::Num(if t.is_nan() { t } else { -offset_at(local_zone(), t) / 60_000.0 + 0.0 }))
    });
    vm.method(p, "getYear", 0, |vm, this, _| {
        let t = this_time(vm, this)?;
        Ok(Value::Num(if t.is_nan() { t } else { local_parts(t).year as f64 - 1900.0 }))
    });

    macro_rules! setters {
        ($($local:literal $utc:literal $n:literal $first:literal;)*) => { $(
            vm.method(p, $local, $n, |vm, this, args| set(vm, this, args, $first, $n, false));
            vm.method(p, $utc, $n, |vm, this, args| set(vm, this, args, $first, $n, true));
        )* };
    }
    // The first component each sets, and how many.
    setters! {
        "setFullYear" "setUTCFullYear" 3 0;
        "setMonth" "setUTCMonth" 2 1;
        "setDate" "setUTCDate" 1 2;
        "setHours" "setUTCHours" 4 3;
        "setMinutes" "setUTCMinutes" 3 4;
        "setSeconds" "setUTCSeconds" 2 5;
        "setMilliseconds" "setUTCMilliseconds" 1 6;
    }
    vm.method(p, "setTime", 1, |vm, this, args| {
        this_time(vm, this)?;
        let t = vm.to_number(arg(args, 0))?;
        set_time(vm, this, t)
    });
    vm.method(p, "setYear", 1, |vm, this, args| {
        let t = this_time(vm, this)?;
        let y = vm.to_number(arg(args, 0))?;
        if y.is_nan() {
            return set_time(vm, this, y);
        }
        let l = if t.is_nan() { 0.0 } else { to_local(t) };
        let p = parts(l);
        let day = make_day(full_year(y), p.month as f64 - 1.0, p.day as f64);
        set_time(vm, this, to_utc(local_zone(), make_date(day, l.rem_euclid(DAY))))
    });

    macro_rules! texts {
        ($($name:literal $f:expr;)*) => { $(
            vm.method(p, $name, 0, |vm, this, _| {
                let t = this_time(vm, this)?;
                let f: fn(f64) -> String = $f;
                Ok(vm.new_str(if t.is_nan() { "Invalid Date".to_string() } else { f(t) }))
            });
        )* };
    }
    texts! {
        "toString" to_text;
        "toDateString" |t| date_text(&local_parts(t));
        "toTimeString" |t| time_text(t, &local_parts(t));
    }
    let utc = vm.method(p, "toUTCString", 0, |vm, this, _| {
        let t = this_time(vm, this)?;
        if t.is_nan() {
            return Ok(vm.new_str("Invalid Date"));
        }
        let p = parts(t);
        let (d, m) = (&DAYS[p.weekday as usize][..3], &MONTHS[p.month as usize - 1][..3]);
        let time = format!("{:02}:{:02}:{:02}", p.hour, p.minute, p.second);
        Ok(vm.new_str(format!("{d}, {:02} {m} {} {time} GMT", p.day, year_text(p.year))))
    });
    vm.constant(p, "toGMTString", utc, WC);
    vm.method(p, "toISOString", 0, |vm, this, _| {
        let t = this_time(vm, this)?;
        if t.is_nan() {
            return Err(vm.range_error("Invalid time value"));
        }
        Ok(vm.new_str(to_iso(t)))
    });
    vm.method(p, "toJSON", 1, |vm, this, _| {
        let o = vm.to_object(this)?;
        if let Value::Num(n) = vm.to_primitive(Value::Obj(o), Hint::Number)? {
            if !n.is_finite() {
                return Ok(Value::Null);
            }
        }
        let k = vm.heap.key("toISOString");
        vm.invoke(Value::Obj(o), k, &[])
    });
    vm.method(p, "toLocaleString", 0, |vm, this, args| {
        let t = this_time(vm, this)?;
        intl::date_to_locale(vm, t, args, true, true)
    });
    vm.method(p, "toLocaleDateString", 0, |vm, this, args| {
        let t = this_time(vm, this)?;
        intl::date_to_locale(vm, t, args, true, false)
    });
    vm.method(p, "toLocaleTimeString", 0, |vm, this, args| {
        let t = this_time(vm, this)?;
        intl::date_to_locale(vm, t, args, false, true)
    });
    let f = vm.new_native("[Symbol.toPrimitive]", 1, |vm, this, args| {
        let Value::Obj(o) = this else {
            return Err(vm.type_error("Date.prototype[Symbol.toPrimitive] called on non-object"));
        };
        let hint = match arg(args, 0) {
            s @ Value::Str(_) => match vm.text(s).to_string().as_str() {
                "string" | "default" => Some(Hint::String),
                "number" => Some(Hint::Number),
                _ => None,
            },
            _ => None,
        };
        match hint {
            Some(h) => vm.ordinary_to_primitive(o, h),
            None => {
                let what = vm.describe(arg(args, 0));
                Err(vm.type_error(format!("Invalid hint: {what}")))
            }
        }
    });
    vm.put(p, PropKey::Sym(SYM_TO_PRIMITIVE), Value::Obj(f), C);
}

fn set(vm: &mut Vm, this: Value, args: &[Value], first: usize, max: usize, utc: bool) -> Res {
    let t = this_time(vm, this)?;
    let mut new = [f64::NAN; 4];
    let n = args.len().clamp(1, max);
    for (i, v) in new[..n].iter_mut().enumerate() {
        *v = vm.to_number(arg(args, i))?;
    }
    let mut l = if utc { t } else { t + offset_at(local_zone(), t) };
    if t.is_nan() {
        // Only setting the year makes it valid again.
        if first != 0 {
            return Ok(Value::Num(f64::NAN));
        }
        l = 0.0;
    }
    let p = parts(l);
    let mut v = [
        p.year as f64,
        p.month as f64 - 1.0,
        p.day as f64,
        p.hour as f64,
        p.minute as f64,
        p.second as f64,
        p.ms as f64,
    ];
    v[first..first + n].copy_from_slice(&new[..n]);
    let [y, m, d, h, min, s, ms] = v;
    let l = make_date(make_day(y, m, d), make_time(h, min, s, ms));
    set_time(vm, this, if utc { l } else { to_utc(local_zone(), l) })
}
