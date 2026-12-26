//! Time zones: what the clocks show at some instant, and when they show
//! something.

use super::super::date;
use super::iso::*;
use chrono_tz::Tz;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Zone {
    Named(Tz),
    /// Minutes ahead of UTC.
    Fixed(i32),
}

/// What to do with times that clocks show twice or not at all.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Choice {
    Compatible,
    Earlier,
    Later,
    Reject,
}

/// Older names of zones, each group after the name in use now.
const LINKS: &[&str] = &[
    "Africa/Asmara Africa/Asmera", "Africa/Bamako Africa/Timbuktu", "Africa/Cairo Egypt", "Africa/Tripoli Libya",
    "America/Adak America/Atka US/Aleutian", "America/Anchorage US/Alaska", "America/Argentina/Buenos_Aires America/Buenos_Aires",
    "America/Argentina/Catamarca America/Argentina/ComodRivadavia America/Catamarca",
    "America/Argentina/Cordoba America/Cordoba America/Rosario", "America/Argentina/Jujuy America/Jujuy",
    "America/Argentina/Mendoza America/Mendoza", "America/Atikokan America/Coral_Harbour", "America/Chicago US/Central",
    "America/Denver America/Shiprock Navajo US/Mountain", "America/Detroit US/Michigan",
    "America/Edmonton America/Yellowknife Canada/Mountain", "America/Halifax Canada/Atlantic", "America/Havana Cuba",
    "America/Indiana/Indianapolis America/Fort_Wayne America/Indianapolis US/East-Indiana",
    "America/Indiana/Knox America/Knox_IN US/Indiana-Starke", "America/Iqaluit America/Pangnirtung", "America/Jamaica Jamaica",
    "America/Kentucky/Louisville America/Louisville", "America/Los_Angeles US/Pacific", "America/Manaus Brazil/West",
    "America/Mazatlan Mexico/BajaSur", "America/Mexico_City Mexico/General", "America/New_York US/Eastern",
    "America/Noronha Brazil/DeNoronha", "America/Nuuk America/Godthab", "America/Panama EST", "America/Phoenix MST US/Arizona",
    "America/Regina Canada/Saskatchewan", "America/Rio_Branco America/Porto_Acre Brazil/Acre", "America/Santiago Chile/Continental",
    "America/Sao_Paulo Brazil/East", "America/St_Johns Canada/Newfoundland", "America/St_Thomas America/Virgin",
    "America/Tijuana America/Ensenada America/Santa_Isabel Mexico/BajaNorte",
    "America/Toronto America/Montreal America/Nipigon America/Thunder_Bay Canada/Eastern", "America/Vancouver Canada/Pacific",
    "America/Whitehorse Canada/Yukon", "America/Winnipeg America/Rainy_River Canada/Central", "Antarctica/McMurdo Antarctica/South_Pole",
    "Arctic/Longyearbyen Atlantic/Jan_Mayen", "Asia/Ashgabat Asia/Ashkhabad", "Asia/Dhaka Asia/Dacca", "Asia/Ho_Chi_Minh Asia/Saigon",
    "Asia/Hong_Kong Hongkong", "Asia/Jerusalem Asia/Tel_Aviv Israel", "Asia/Kathmandu Asia/Katmandu", "Asia/Kolkata Asia/Calcutta",
    "Asia/Macau Asia/Macao", "Asia/Makassar Asia/Ujung_Pandang", "Asia/Nicosia Europe/Nicosia", "Asia/Seoul ROK",
    "Asia/Shanghai Asia/Chongqing Asia/Chungking Asia/Harbin PRC", "Asia/Singapore Singapore", "Asia/Taipei ROC", "Asia/Tehran Iran",
    "Asia/Thimphu Asia/Thimbu", "Asia/Tokyo Japan", "Asia/Ulaanbaatar Asia/Choibalsan Asia/Ulan_Bator", "Asia/Urumqi Asia/Kashgar",
    "Asia/Yangon Asia/Rangoon", "Atlantic/Faroe Atlantic/Faeroe", "Atlantic/Reykjavik Iceland", "Australia/Adelaide Australia/South",
    "Australia/Brisbane Australia/Queensland", "Australia/Broken_Hill Australia/Yancowinna", "Australia/Darwin Australia/North",
    "Australia/Hobart Australia/Currie Australia/Tasmania", "Australia/Lord_Howe Australia/LHI", "Australia/Melbourne Australia/Victoria",
    "Australia/Perth Australia/West", "Australia/Sydney Australia/ACT Australia/Canberra Australia/NSW", "Europe/Athens EET",
    "Europe/Brussels CET MET", "Europe/Chisinau Europe/Tiraspol", "Europe/Dublin Eire", "Europe/Istanbul Asia/Istanbul Turkey",
    "Europe/Kyiv Europe/Kiev Europe/Uzhgorod Europe/Zaporozhye", "Europe/Lisbon Portugal WET", "Europe/London Europe/Belfast GB GB-Eire",
    "Europe/Moscow W-SU", "Europe/Warsaw Poland", "Pacific/Auckland NZ", "Pacific/Chatham NZ-CHAT",
    "Pacific/Chuuk Pacific/Truk Pacific/Yap", "Pacific/Easter Chile/EasterIsland", "Pacific/Honolulu HST Pacific/Johnston US/Hawaii",
    "Pacific/Kanton Pacific/Enderbury", "Pacific/Kwajalein Kwajalein", "Pacific/Pago_Pago Pacific/Samoa US/Samoa",
    "Pacific/Pohnpei Pacific/Ponape",
    "UTC Etc/GMT Etc/GMT+0 Etc/GMT-0 Etc/GMT0 Etc/Greenwich Etc/UCT Etc/UTC Etc/Universal Etc/Zulu GMT GMT+0 GMT-0 GMT0 Greenwich UCT Universal Zulu",
];

/// The name in use now for a zone.
fn primary(name: &'static str) -> &'static str {
    LINKS.iter().find(|l| l.split(' ').any(|n| n == name)).and_then(|l| l.split(' ').next()).unwrap_or(name)
}

/// Zones that `Intl` calls by a former name.
const FORMER: &[(&str, &str)] = &[
    ("Africa/Asmara", "Africa/Asmera"),
    ("America/Argentina/Buenos_Aires", "America/Buenos_Aires"),
    ("America/Argentina/Catamarca", "America/Catamarca"),
    ("America/Argentina/Cordoba", "America/Cordoba"),
    ("America/Argentina/Jujuy", "America/Jujuy"),
    ("America/Argentina/Mendoza", "America/Mendoza"),
    ("America/Atikokan", "America/Coral_Harbour"),
    ("America/Indiana/Indianapolis", "America/Indianapolis"),
    ("America/Kentucky/Louisville", "America/Louisville"),
    ("America/Nuuk", "America/Godthab"),
    ("Asia/Ho_Chi_Minh", "Asia/Saigon"),
    ("Asia/Kathmandu", "Asia/Katmandu"),
    ("Asia/Kolkata", "Asia/Calcutta"),
    ("Asia/Yangon", "Asia/Rangoon"),
    ("Atlantic/Faroe", "Atlantic/Faeroe"),
    ("Europe/Kyiv", "Europe/Kiev"),
    ("Pacific/Chuuk", "Pacific/Truk"),
    ("Pacific/Kanton", "Pacific/Enderbury"),
    ("Pacific/Pohnpei", "Pacific/Ponape"),
];
/// The one name that `Intl` has for a zone.
pub fn intl_name(z: Tz) -> &'static str {
    let name = primary(z.name());
    FORMER.iter().find(|f| f.0 == name).map_or(name, |f| f.1)
}
/// The names of all zones that `Intl` lists.
pub fn intl_names() -> Vec<String> {
    let all = chrono_tz::TZ_VARIANTS.iter().filter(|z| {
        let n = z.name();
        n.contains('/') && !n.starts_with("Etc/") && primary(n) == n
    });
    all.map(|&z| intl_name(z).to_string()).collect()
}

impl Zone {
    pub fn local() -> Zone {
        Zone::Named(date::local_zone())
    }
    /// From a name or an offset such as `+01:00`.
    pub fn parse(s: &str) -> Maybe<Zone> {
        if s.starts_with(['+', '-']) {
            return match parse_offset(s) {
                Some((n, false)) => Ok(Zone::Fixed((n / 60_000_000_000) as i32)),
                _ => bad(format!("Invalid time zone: {s}")),
            };
        }
        match chrono_tz::TZ_VARIANTS.iter().find(|z| z.name().eq_ignore_ascii_case(s)) {
            Some(&z) => Ok(Zone::Named(z)),
            None => bad(format!("Invalid time zone: {s}")),
        }
    }
    /// The same from a date with a zone.
    pub fn parse_any(s: &str) -> Maybe<Zone> {
        if is_zone_syntax(s) {
            return Zone::parse(s);
        }
        let Some(p) = parse(s, &[Goal::DateTime, Goal::Time, Goal::MonthDay, Goal::YearMonth]) else { return bad(format!("Invalid time zone: {s}")) };
        match (p.zone, p.z, p.offset) {
            (Some(z), ..) => Zone::parse(&z),
            (_, true, _) => Ok(Zone::Named(Tz::UTC)),
            (.., Some((n, false))) => Ok(Zone::Fixed((n / 60_000_000_000) as i32)),
            _ => bad(format!("Invalid time zone: {s}")),
        }
    }
    pub fn id(self) -> String {
        match self {
            Zone::Named(z) => z.name().to_string(),
            Zone::Fixed(m) => offset_text(m as i64 * 60_000_000_000),
        }
    }
    pub fn is_same(self, o: Zone) -> bool {
        match (self, o) {
            (Zone::Named(a), Zone::Named(b)) => a == b || primary(a.name()) == primary(b.name()),
            _ => self == o,
        }
    }

    /// How far clocks are ahead of UTC, in nanoseconds.
    pub fn offset(self, t: i128) -> i64 {
        match self {
            Zone::Fixed(m) => m as i64 * 60_000_000_000,
            Zone::Named(z) => (date::offset_at(z, t.div_euclid(1_000_000) as f64) * 1e6) as i64,
        }
    }
    pub fn local_time(self, t: i128) -> DateTime {
        DateTime::from_ns(t + self.offset(t) as i128)
    }
    /// All instants at which clocks show a time.
    pub fn instants(self, d: DateTime) -> Maybe<Vec<i128>> {
        let n = d.ns();
        let near = |t: i128| self.offset(t.clamp(-LIMIT, LIMIT)) as i128;
        let mut found: Vec<i128> = Vec::new();
        for o in [near(n - DAY), near(n + DAY), near(n)] {
            let t = n - o;
            if self.offset(t) as i128 == o && !found.contains(&t) {
                found.push(t);
            }
        }
        found.sort();
        found.iter().try_for_each(|&t| check_instant(t).map(|_| ()))?;
        Ok(found)
    }
    /// The instant at which clocks show a time.
    pub fn instant(self, d: DateTime, how: Choice) -> Maybe<i128> {
        let l = self.instants(d)?;
        match (l.len(), how) {
            (1, _) => return Ok(l[0]),
            (2.., Choice::Compatible | Choice::Earlier) => return Ok(l[0]),
            (2.., Choice::Later) => return Ok(l[l.len() - 1]),
            (_, Choice::Reject) => return bad("The clocks show that time twice or not at all"),
            _ => {}
        }
        // The clocks go forward over it.
        let n = d.ns();
        check_instant((n - DAY).clamp(-LIMIT - DAY, LIMIT + DAY)).or_else(|_| check_instant(n))?;
        let (before, after) = (self.offset(n - DAY) as i128, self.offset(n + DAY) as i128);
        check_instant(if how == Choice::Earlier { n - after } else { n - before })
    }
    /// The first instant of a day.
    pub fn day_start(self, d: Date) -> Maybe<i128> {
        let at = d.at(Time::MIDNIGHT);
        if let Some(&t) = self.instants(at)?.first() {
            return Ok(t);
        }
        // Midnight is skipped, so the day starts when the clocks change.
        let n = at.ns();
        let t = self.next(n - DAY, 1).filter(|&t| t < n + DAY).unwrap_or(n);
        check_instant(t)
    }

    /// When the clocks change next (`way` is 1) or last changed (-1).
    pub fn next(self, t: i128, way: i128) -> Option<i128> {
        let Zone::Named(z) = self else { return None };
        if z == Tz::UTC {
            return None;
        }
        // Nothing changes before there were zones.
        let year = |y: i32| Date { year: y, month: 1, day: 1 }.days() as i128 * DAY;
        let first = year(1840);
        let mut at = t;
        if way > 0 {
            at = at.max(first);
        } else if at <= first {
            return None;
        }
        let step = 6 * DAY;
        let last = if way > 0 { at.max(year(2040)) + 800 * DAY } else { first };
        if way < 0 && at > year(2045) {
            // Rules that have ended are not worth looking for from there.
            let o = self.offset(at - 1);
            if (1..130).all(|i| self.offset(at - 1 - i * step) == o) {
                at = year(2045);
            }
        }
        if way < 0 {
            at -= 1;
        }
        let end = |a: i128| if way > 0 { a > last } else { a < last };
        while !end(at) {
            let to = at + way * step;
            if self.offset(at) != self.offset(to) {
                // Somewhere between.
                let (mut a, mut b) = (at.min(to), at.max(to));
                let o = if way > 0 { self.offset(a) } else { self.offset(b) };
                while b - a > 1 {
                    let m = (a + b) / 2;
                    let same = self.offset(m) == o;
                    if same == (way > 0) { a = m } else { b = m }
                }
                return Some(b).filter(|b| b.abs() <= LIMIT);
            }
            at = to;
        }
        None
    }
}
