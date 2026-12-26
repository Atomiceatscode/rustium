//! The moon and the sun, for calendars that follow them. The formulas are
//! those of Jean Meeus, "Astronomical Algorithms", chapters 25 and 49.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Days since 1970 at the start of 2000, noon in terrestrial time.
const J2000: f64 = 10957.5;
/// Years where the formulas are good. Others get the mean motion.
const GOOD: std::ops::Range<i64> = 1000..3000;

fn year_of(day: f64) -> f64 {
    2000.0 + (day - J2000) / 365.2425
}
/// How far terrestrial time is ahead of universal time, in days.
fn delta_t(day: f64) -> f64 {
    let y = year_of(day);
    let s = match y {
        y if y < 1860.0 => 32.0 * ((y - 1820.0) / 100.0).powi(2) - 5.0,
        y if y < 1900.0 => 7.6 + 0.57 * (y - 1860.0) - 0.0252 * (y - 1860.0).powi(2) - 0.0002 * (y - 1860.0).powi(3),
        y if y < 1920.0 => -2.8 + 1.49 * (y - 1900.0) - 0.06 * (y - 1900.0).powi(2) + 0.0062 * (y - 1900.0).powi(3) - 0.000197 * (y - 1900.0).powi(4),
        y if y < 1941.0 => 21.2 + 0.845 * (y - 1920.0) - 0.0761 * (y - 1920.0).powi(2) + 0.0021 * (y - 1920.0).powi(3),
        y if y < 1961.0 => 29.07 + 0.407 * (y - 1950.0) - (y - 1950.0).powi(2) / 233.0,
        y if y < 1986.0 => 45.45 + 1.067 * (y - 1975.0) - (y - 1975.0).powi(2) / 260.0,
        y if y < 2005.0 => 63.86 + 0.3345 * (y - 2000.0),
        y if y < 2050.0 => 62.92 + 0.32217 * (y - 2000.0) + 0.005589 * (y - 2000.0).powi(2),
        y => -20.0 + 32.0 * ((y - 1820.0) / 100.0).powi(2) - 0.5628 * (2150.0 - y).max(0.0),
    };
    s / 86400.0
}

/// When the moon is new for the `k`-th time since January 2000, in days since
/// 1970 of universal time.
pub fn new_moon(k: i64) -> f64 {
    let k = k as f64;
    // Julian day 2440587.5 is the start of 1970.
    let mean = 2_451_550.097_66 - 2_440_587.5 + 29.530_588_861 * k;
    if !GOOD.contains(&(year_of(mean) as i64)) {
        return mean;
    }
    let t = k / 1236.85;
    let (t2, t3, t4) = (t * t, t.powi(3), t.powi(4));
    let day = mean + 0.000_154_37 * t2 - 0.000_000_15 * t3 + 0.000_000_000_73 * t4;
    let e = 1.0 - 0.002_516 * t - 0.000_007_4 * t2;
    let r = f64::to_radians;
    let m = r(2.5534 + 29.105_356_7 * k - 0.000_001_4 * t2 - 0.000_000_11 * t3);
    let n = r(201.5643 + 385.816_935_28 * k + 0.010_758_2 * t2 + 0.000_012_38 * t3 - 0.000_000_058 * t4);
    let f = r(160.7108 + 390.670_502_84 * k - 0.001_611_8 * t2 - 0.000_002_27 * t3 + 0.000_000_011 * t4);
    let o = r(124.7746 - 1.563_755_88 * k + 0.002_067_2 * t2 + 0.000_002_15 * t3);
    let main = -0.4072 * n.sin()
        + 0.172_41 * e * m.sin()
        + 0.016_08 * (2.0 * n).sin()
        + 0.010_39 * (2.0 * f).sin()
        + 0.007_39 * e * (n - m).sin()
        - 0.005_14 * e * (n + m).sin()
        + 0.002_08 * e * e * (2.0 * m).sin()
        - 0.001_11 * (n - 2.0 * f).sin()
        - 0.000_57 * (n + 2.0 * f).sin()
        + 0.000_56 * e * (2.0 * n + m).sin()
        - 0.000_42 * (3.0 * n).sin()
        + 0.000_42 * e * (m + 2.0 * f).sin()
        + 0.000_38 * e * (m - 2.0 * f).sin()
        - 0.000_24 * e * (2.0 * n - m).sin()
        - 0.000_17 * o.sin()
        - 0.000_07 * (n + 2.0 * m).sin()
        + 0.000_04 * (2.0 * n - 2.0 * f).sin()
        + 0.000_04 * (3.0 * m).sin()
        + 0.000_03 * (n + m - 2.0 * f).sin()
        + 0.000_03 * (2.0 * n + 2.0 * f).sin()
        - 0.000_03 * (n + m + 2.0 * f).sin()
        + 0.000_03 * (n - m + 2.0 * f).sin()
        - 0.000_02 * (n - m - 2.0 * f).sin()
        - 0.000_02 * (3.0 * n + m).sin()
        + 0.000_02 * (4.0 * n).sin();
    const PLANETS: [(f64, f64, f64); 14] = [
        (299.77, 0.107_408, 325e-6),
        (251.88, 0.016_321, 165e-6),
        (251.83, 26.651_886, 164e-6),
        (349.42, 36.412_478, 126e-6),
        (84.66, 18.206_239, 110e-6),
        (141.74, 53.303_771, 62e-6),
        (207.14, 2.453_732, 60e-6),
        (154.84, 7.306_860, 56e-6),
        (34.52, 27.261_239, 47e-6),
        (207.19, 0.121_824, 42e-6),
        (291.34, 1.844_379, 40e-6),
        (161.72, 24.198_154, 37e-6),
        (239.56, 25.513_099, 35e-6),
        (331.55, 3.592_518, 23e-6),
    ];
    let more: f64 = PLANETS.iter().enumerate().map(|(i, p)| p.2 * r(p.0 + p.1 * k - if i == 0 { 0.009_173 * t2 } else { 0.0 }).sin()).sum();
    let day = day + main + more;
    day - delta_t(day)
}
/// The last time that the moon was new before a moment.
fn moon_before(day: f64) -> i64 {
    let mut k = ((day - 10_962.6) / 29.530_588_861).floor() as i64 + 1;
    while new_moon(k) >= day {
        k -= 1;
    }
    k
}

/// Where the sun is among the stars, in degrees from the spring equinox.
fn sun(day: f64) -> f64 {
    let d = day + delta_t(day) - J2000;
    let t = d / 36525.0;
    if !GOOD.contains(&(year_of(day) as i64)) {
        return (280.466_46 + 360.0 / 365.242_19 * d).rem_euclid(360.0);
    }
    let l = 280.466_46 + 36_000.769_83 * t + 0.000_303_2 * t * t;
    let m = (357.529_11 + 35_999.050_29 * t - 0.000_153_7 * t * t).to_radians();
    let c = (1.914_602 - 0.004_817 * t - 0.000_014 * t * t) * m.sin() + (0.019_993 - 0.000_101 * t) * (2.0 * m).sin() + 0.000_289 * (3.0 * m).sin();
    let o = (125.04 - 1934.136 * t).to_radians();
    (l + c - 0.005_69 - 0.004_78 * o.sin()).rem_euclid(360.0)
}
/// When the sun next comes to some place after a moment.
fn sun_reaches(degrees: f64, after: f64) -> f64 {
    let mut at = after + (degrees - sun(after)).rem_euclid(360.0) / 360.0 * 365.242_19;
    for _ in 0..8 {
        let off = (degrees - sun(at) + 180.0).rem_euclid(360.0) - 180.0;
        at += off / 360.0 * 365.242_19;
    }
    at
}

/// A year of twelve or thirteen months that begin when the moon is new.
pub struct LunarYear {
    /// The first days of the months and of the next year.
    pub starts: Vec<i64>,
    /// The number of the month that comes twice, if there is one.
    pub leap: Option<u8>,
}

thread_local! {
    static YEARS: RefCell<HashMap<(bool, i64), Rc<LunarYear>>> = RefCell::default();
}

/// The time in China or Korea, in days ahead of universal time.
fn ahead(korea: bool, year: i64) -> f64 {
    match year {
        ..1912 if korea => 8.5 / 24.0,
        _ if korea => 9.0 / 24.0,
        ..1929 => (7.0 + 45.0 / 60.0 + 40.0 / 3600.0) / 24.0,
        _ => 8.0 / 24.0,
    }
}

/// The year that begins in some year of the Gregorian calendar.
pub fn lunar_year(korea: bool, year: i64) -> Rc<LunarYear> {
    if let Some(y) = YEARS.with(|c| c.borrow().get(&(korea, year)).cloned()) {
        return y;
    }
    let zone = ahead(korea, year);
    let day_of = |t: f64| (t + zone).floor() as i64;
    let january = |y: i64| super::iso::Date { year: y as i32, month: 1, day: 1 }.days() as f64;
    // The eleventh month is the one with the winter solstice.
    let eleventh = |y: i64| {
        let solstice = day_of(sun_reaches(270.0, january(y) + 330.0));
        moon_before((solstice + 1) as f64 - zone)
    };
    // From one eleventh month up to the next: the first days, and which one
    // is a leap month.
    let part = |y: i64| {
        let (a, b) = (eleventh(y - 1), eleventh(y));
        let starts: Vec<i64> = (a..=b).map(|k| day_of(new_moon(k))).collect();
        // It has no point at which the sun enters another sign.
        let sign = |day: i64| (sun(day as f64 - zone) / 30.0).floor();
        let leap = (b - a == 13).then(|| (1..13).find(|&i| sign(starts[i]) == sign(starts[i + 1])).unwrap_or(1));
        (starts, leap)
    };
    let (this, next) = (part(year), part(year + 1));
    let first = |p: &(Vec<i64>, Option<usize>)| if p.1.is_some_and(|l| l <= 2) { 3 } else { 2 };
    let mut starts = this.0[first(&this)..this.0.len() - 1].to_vec();
    let mut leap = this.1.filter(|&l| l > 2).map(|l| l as u8 - 2);
    let end = first(&next);
    starts.extend(&next.0[..=end]);
    if let Some(l) = next.1.filter(|&l| l <= 2) {
        leap = Some(l as u8 + 10);
    }
    let y = Rc::new(LunarYear { starts, leap });
    YEARS.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() > 4000 {
            c.clear();
        }
        c.insert((korea, year), y.clone());
    });
    y
}

/// Which months of the calendar of Mecca have 30 days, for the years from
/// 1300 to 1600: three hexadecimal digits a year, with the first month last.
const MECCA: &str = "\
    5552ab9372b657636cb55aaa95649e95d2ba5b53aab4ba9652e2ad56db5a752f25e8ad16a56ab56b4da9b92b2564ba9b35a6d95d4da5d4aa95536975\
    2f46e96d46a953525d4bd9ba3b4b69b2aa554ada5d2da6d9eaae94d2ac564aea6d56ad55d4aa9352ba5b53a6b5ea9d52d29a554ad56daea6e4ed1da2\
    aaa95a2da5b9bb27646c95552ab4dbaba5b4da9d52aa592d26d8ed2daad5aa5a4b4979372b6975d69d52c9592b25b4db9d55d2da5d4aa9554daad3aa\
    bd2bc4b89a9552d5adb6a6d4dc9d92aa69562ae56d36ab55aaa94d49d95d2ba5b55aad55a9a92e26e55dada6d46a5b27a4d4ad56db5a754f49e92d26\
    a563566b5baab92b2568ba9b55aada5b4da9b52a9a536276575af26d46a95552ad4bd9ba574b69b52a9552da5d4daad96b2e95e2ac9692eaad56ad65\
    d4ad1562bc5b53a6b5db2d64d29a554ad96daea6e8ed1da4d4aa6a2da5b9b72b686d16554ab95b2ba5b5da9d52ca694e46e95d4daad5aaaa4d49b937\
    4b6975d6ad52aa594b2ab55bad95d2dc5d92b25555ab55b4ba97a2745593aab4d69d65d2ba5b4aa954ad15d2dd9da5b45a952d25b8b717656db6aaca\
    a9652b15b2bb5b6daab94d46a8d52da9d55a755749f13e4aa965566b5baab94";

/// The first day of a month in Mecca, counted from the start of 1300.
pub fn mecca_month(n: i64) -> i64 {
    static STARTS: std::sync::OnceLock<Vec<i32>> = std::sync::OnceLock::new();
    let starts = STARTS.get_or_init(|| {
        let mut at = super::iso::Date { year: 1882, month: 11, day: 12 }.days() as i32;
        let mut out = vec![at];
        for y in MECCA.as_bytes().chunks(3) {
            let bits = y.iter().fold(0, |v, &b| v << 4 | (b as char).to_digit(16).unwrap_or(0));
            for m in 0..12 {
                at += 29 + (bits >> m & 1) as i32;
                out.push(at);
            }
        }
        out
    });
    starts[(n as usize).min(starts.len() - 1)] as i64
}
