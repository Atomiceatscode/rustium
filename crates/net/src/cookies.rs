//! The cookie jar (RFC 6265bis). Those cookies that say how long they last can
//! be saved, see `keep.rs`.
//! There is no public suffix list, only the most common ones are known.

use rustium_gate::Pack;
use rustium_url::{Host, Url};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq)]
enum SameSite {
    None,
    Lax,
    Strict,
    /// Not given: almost like `Lax`.
    Unset,
}

#[derive(Debug)]
struct Cookie {
    name: String,
    value: String,
    domain: String,
    host_only: bool,
    path: String,
    secure: bool,
    /// Scripts must not see it.
    hidden: bool,
    same_site: SameSite,
    expires: Option<SystemTime>,
    made: SystemTime,
    /// Counts up with each use.
    used: u64,
    /// In what surroundings alone it exists, or nothing.
    part: String,
}

/// The surroundings in which cookies are wanted.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spot {
    /// The name of the cookies which are only for this place.
    part: String,
    /// Some document around it is of another site.
    cross: bool,
}
impl Spot {
    /// For an address with the sites of the documents around it, the nearest
    /// first, and that of the document that asks.
    pub fn new(url: &Url, around: &[String], asker: Option<&Url>) -> Spot {
        let (own, asker) = (site(url), asker.map(site));
        let top = around.last().or(asker.as_ref()).unwrap_or(&own);
        // Frames without credentials have a jar of their own.
        let nonce = top.find('!');
        let cross = around.iter().chain(&asker).any(|s| s.split('!').next() != Some(&own));
        let part = match nonce {
            Some(i) => top[i..].to_string(),
            None if cross => format!("{top}^"),
            None => top.clone(),
        };
        Spot { part, cross }
    }
    fn is_alone(&self) -> bool {
        self.part.starts_with('!')
    }
    /// Whether cookies of a part are to be seen here.
    fn has(&self, part: &str) -> bool {
        part == self.part || part.is_empty() && !self.is_alone()
    }
}

/// Where a request comes from, which decides about `SameSite` cookies.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum From {
    Script,
    SameSite,
    /// The user follows a link of another site. The flag says whether the
    /// method is a safe one.
    Link(bool),
    OtherSite,
}

/// The cookies in the order in which they were made.
/// Hears the names of cookies that change, until it says that it does not
/// want to any more.
pub type Watcher = Box<dyn Fn(&str, Option<&str>) -> bool + Send>;

#[derive(Default)]
pub struct Jar {
    cookies: Vec<Cookie>,
    pub watchers: Vec<(Url, Spot, Watcher)>,
    clock: u64,
    /// Whether there is something new to save.
    pub changed: bool,
}
rustium_gate::names!(SameSite { None, Lax, Strict, Unset });
rustium_gate::packs!(Cookie { name, value, domain, host_only, path, secure, hidden, same_site, expires, made, used, part });

const MAX_COOKIES: usize = 3000;
const MAX_PER_DOMAIN: usize = 180;
const MAX_AGE: Duration = Duration::from_secs(400 * 86_400);

/// Suffixes of two parts under which anyone can have a name.
const SUFFIXES: &str = " co.uk org.uk ac.uk gov.uk me.uk ltd.uk plc.uk net.uk sch.uk com.au net.au org.au edu.au gov.au id.au \
    co.jp ne.jp or.jp ac.jp go.jp co.nz net.nz org.nz govt.nz ac.nz com.br net.br org.br gov.br com.cn net.cn org.cn gov.cn edu.cn \
    co.in net.in org.in gov.in ac.in co.kr or.kr go.kr ac.kr co.za org.za gov.za com.mx org.mx gob.mx com.ar gob.ar com.tr org.tr \
    gov.tr com.tw org.tw gov.tw com.hk org.hk gov.hk com.sg gov.sg edu.sg com.my co.id go.id or.id co.th or.th go.th com.vn com.ph \
    com.pk com.bd com.eg com.sa com.ua co.il org.il ac.il gov.il com.co com.pe com.ve com.ec com.uy com.pl net.pl org.pl com.ru \
    com.gr com.pt com.es com.cy com.ng co.ke co.tz co.ug com.gh com.qa com.kw com.lb com.np com.lk eu.org us.com uk.com de.com \
    github.io gitlab.io pages.dev workers.dev vercel.app netlify.app web.app firebaseapp.com herokuapp.com appspot.com \
    blogspot.com cloudfront.net azurewebsites.net onrender.com fly.dev surge.sh glitch.me repl.co neocities.org translate.goog \
    r2.dev deno.dev ngrok.io ngrok.app myshopify.com readthedocs.io fastly.net akamaized.net duckdns.org ";

/// Whether anyone can have a name below this one.
pub fn is_suffix(domain: &str) -> bool {
    !domain.contains('.') || SUFFIXES.contains(&format!(" {domain} "))
}

/// Whether a page may give up a part of its host for its origin.
pub fn may_relax(host: &str, to: &str) -> bool {
    host == to || !is_suffix(to) && host.strip_suffix(to).is_some_and(|p| p.ends_with('.')) && host.parse::<std::net::Ipv4Addr>().is_err()
}
/// The part of a host that one owner has: `example.co.uk` for all hosts below.
fn registrable(url: &Url) -> String {
    let host = url.host_str();
    if !matches!(url.host, Some(Host::Domain(_))) {
        return host;
    }
    let mut best = &host[..];
    while !is_suffix(best) {
        let Some((_, up)) = best.split_once('.') else { break };
        if is_suffix(up) {
            break;
        }
        best = up;
    }
    best.to_string()
}

/// Whether two addresses belong to the same site, the scheme included.
pub fn same_site(a: &Url, b: &Url) -> bool {
    // The address of a blob has that of its page inside.
    if a.scheme == "blob" {
        return Url::parse(&a.pathname()).is_ok_and(|a| a.scheme != "blob" && same_site(&a, b));
    }
    a.scheme == b.scheme && registrable(a) == registrable(b)
}

/// What all addresses of a site have in common, and no others. Those that are
/// a site of their own, such as `data:`, have an empty one.
pub fn site(url: &Url) -> String {
    match url.scheme.as_str() {
        "blob" => Url::parse(&url.pathname()).ok().filter(|u| u.scheme != "blob").map_or(String::new(), |u| site(&u)),
        "http" | "https" => format!("{}://{}", url.scheme, registrable(url)),
        "file" => "file:".into(),
        _ => String::new(),
    }
}

fn default_path(url: &Url) -> String {
    let p = url.pathname();
    match p.rfind('/') {
        Some(i) if i > 0 => p[..i].to_string(),
        _ => "/".into(),
    }
}

fn path_matches(request: &str, cookie: &str) -> bool {
    request == cookie
        || request.strip_prefix(cookie).is_some_and(|rest| cookie.ends_with('/') || rest.starts_with('/'))
}

fn domain_matches(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|h| h.ends_with('.'))
}

/// Whether nobody on the way can read or change what is sent.
fn is_safe(url: &Url) -> bool {
    let local = |h: &str| h == "localhost" || h.ends_with(".localhost");
    match &url.host {
        _ if matches!(&*url.scheme, "https" | "wss") => true,
        Some(Host::Domain(d)) => local(d),
        Some(Host::Ipv4(a)) => a >> 24 == 127,
        Some(Host::Ipv6(a)) => *a == [0, 0, 0, 0, 0, 0, 0, 1],
        _ => false,
    }
}

const SPACE: [char; 2] = [' ', '\t'];

impl Jar {
    /// The cookies that outlast the program.
    pub fn save(&mut self) -> Vec<u8> {
        self.changed = false;
        let now = SystemTime::now();
        let mut out = Vec::new();
        for c in self.cookies.iter().filter(|c| !c.part.starts_with('!') && c.expires.is_some_and(|e| e > now)) {
            rustium_gate::pack(c).put(&mut out);
        }
        out
    }
    pub fn load(&mut self, mut from: &[u8]) {
        let now = SystemTime::now();
        while let Some(c) = <Vec<u8> as Pack>::get(&mut from) {
            if let Some(c) = rustium_gate::unpack::<Cookie>(&c).filter(|c| c.expires.is_some_and(|e| e > now)) {
                self.clock = self.clock.max(c.used + 1);
                self.cookies.push(c);
            }
        }
    }
    pub fn clear(&mut self) {
        self.changed = true;
        self.cookies.clear();
    }
    /// Forgets those of all addresses of a site.
    pub fn clear_site(&mut self, url: &Url, spot: &Spot) {
        let site = registrable(url);
        let of_site = |d: &str| d == site || d.strip_suffix(&site).is_some_and(|d| d.ends_with('.'));
        self.cookies.retain(|c| !(of_site(&c.domain) && spot.has(&c.part)));
        self.changed = true;
    }
    /// Takes one `Set-Cookie` header, or what a script gives. Tells whether
    /// that was right.
    pub fn store(&mut self, url: &Url, spot: &Spot, header: &str, from: From) -> bool {
        self.store_at(url, spot, header, from, SystemTime::now())
    }
    fn store_at(&mut self, url: &Url, spot: &Spot, header: &str, from: From, now: SystemTime) -> bool {
        if header.contains(|c: char| c.is_ascii_control() && c != '\t') {
            return false;
        }
        let mut parts = header.split(';');
        let first = parts.next().unwrap_or("");
        let (name, value) = first.split_once('=').unwrap_or(("", first));
        let (name, value) = (name.trim_matches(SPACE), value.trim_matches(SPACE));
        if (name.is_empty() && value.is_empty()) || name.len() + value.len() > 4096 {
            return false;
        }
        let host = url.host_str();
        let mut c = Cookie {
            name: name.into(),
            value: value.into(),
            domain: host.clone(),
            host_only: true,
            path: default_path(url),
            secure: false,
            hidden: false,
            same_site: SameSite::Unset,
            expires: None,
            made: now,
            used: self.clock,
            part: if spot.is_alone() { spot.part.clone() } else { String::new() },
        };
        let mut parted = false;
        let (mut max_age, mut domain, mut rooted) = (None, String::new(), false);
        for p in parts {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            let v = v.trim_matches(SPACE);
            if v.len() > 1024 {
                continue;
            }
            // The last of several counts.
            match k.trim_matches(SPACE).to_ascii_lowercase().as_str() {
                "domain" => domain = v.strip_prefix('.').unwrap_or(v).to_ascii_lowercase(),
                "path" => {
                    rooted = v == "/";
                    c.path = if v.starts_with('/') { v.into() } else { default_path(url) };
                }
                "secure" => c.secure = true,
                "httponly" => c.hidden = true,
                "partitioned" => parted = true,
                "max-age" => {
                    let digits = v.strip_prefix('-').unwrap_or(v);
                    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                        // Numbers that are too large mean as long as possible.
                        max_age = Some(if v.starts_with('-') { 0 } else { v.parse().unwrap_or(u64::MAX) });
                    }
                }
                "expires" => c.expires = parse_date(v).or(c.expires),
                "samesite" => {
                    c.same_site = match v.to_ascii_lowercase().as_str() {
                        "none" => SameSite::None,
                        "lax" => SameSite::Lax,
                        "strict" => SameSite::Strict,
                        _ => SameSite::Unset,
                    }
                }
                _ => {}
            }
        }
        if !domain.is_empty() {
            let named = matches!(url.host, Some(Host::Domain(_)));
            if domain == host {
                // A public suffix or an address can only speak for itself.
                c.host_only = !named || is_suffix(&host);
            } else if !named || is_suffix(&domain) || !domain_matches(&host, &domain) {
                return false;
            } else {
                (c.domain, c.host_only) = (domain.clone(), false);
            }
        }
        if let Some(s) = max_age {
            c.expires = Some(if s == 0 { UNIX_EPOCH } else { now + Duration::from_secs(s).min(MAX_AGE) });
        }
        c.expires = c.expires.map(|e| e.min(now + MAX_AGE));
        if c.secure && !is_safe(url) || c.same_site == SameSite::None && !c.secure {
            return false;
        }
        if parted {
            if !c.secure {
                return false;
            }
            c.part.clone_from(&spot.part);
        }
        // Other sites cannot use a request to plant cookies.
        if (from == From::OtherSite || from == From::Script && spot.cross) && c.same_site != SameSite::None {
            return false;
        }
        // Name prefixes promise how a cookie was set. Without a name, a value
        // that looks like one would be taken for it.
        let label = if c.name.is_empty() { &c.value } else { &c.name }.to_ascii_lowercase();
        let is_host = label.starts_with("__host-");
        let is_http = label.starts_with("__http-") || label.starts_with("__host-http-");
        let marked = is_host || is_http || label.starts_with("__secure-");
        if marked && (c.name.is_empty() || !c.secure)
            || is_host && (!c.host_only || !rooted || !domain.is_empty())
            || is_http && (!c.hidden || from == From::Script)
        {
            return false;
        }
        let script = from == From::Script;
        let same = |o: &Cookie| o.name == c.name && o.domain == c.domain && o.host_only == c.host_only && o.path == c.path && o.part == c.part;
        if script && (c.hidden || self.cookies.iter().any(|o| o.hidden && same(o))) {
            return false;
        }
        // An open connection must not cover a cookie from a secure one.
        let covers = |o: &Cookie| {
            let near = domain_matches(&o.domain, &c.domain) || domain_matches(&c.domain, &o.domain);
            o.secure && o.name == c.name && near && path_matches(&c.path, &o.path)
        };
        if !c.secure && !is_safe(url) && self.cookies.iter().any(covers) {
            return false;
        }
        self.cookies.retain(|o| o.expires.is_none_or(|e| e > now));
        let gone = c.expires.is_some_and(|e| e <= now);
        let news = (c.name.clone(), (!gone).then(|| c.value.clone()));
        let place = self.cookies.iter().position(same);
        let changes = place.map_or(!gone, |i| {
            let o = &self.cookies[i];
            gone || (&o.value, o.secure, o.same_site, o.expires) != (&c.value, c.secure, c.same_site, c.expires)
        });
        if changes && !c.hidden {
            self.watchers.retain(|(u, s, w)| {
                let near = s.has(&c.part) && (!s.cross || c.same_site == SameSite::None);
                let near = near && (if c.host_only { u.host_str() == c.domain } else { domain_matches(&u.host_str(), &c.domain) });
                !(near && path_matches(&u.pathname(), &c.path) && (!c.secure || is_safe(u))) || w(&news.0, news.1.as_deref())
            });
        }
        self.changed |= changes;
        match place {
            Some(i) if gone => {
                self.cookies.remove(i);
            }
            Some(i) => {
                // A new value keeps its place in the order.
                c.made = self.cookies[i].made;
                self.cookies[i] = c;
            }
            None if gone => {}
            None => {
                let (domain, part) = (c.domain.clone(), c.part.clone());
                self.cookies.push(c);
                self.make_room(|o| o.domain == domain && o.part == part, MAX_PER_DOMAIN);
                self.make_room(|_| true, MAX_COOKIES);
            }
        }
        true
    }
    /// Drops the cookie that was not used for the longest time if there are
    /// too many. Secure ones go last.
    fn make_room(&mut self, group: impl Fn(&Cookie) -> bool, max: usize) {
        // The last one is new.
        let old = &self.cookies[..self.cookies.len() - 1];
        if self.cookies.iter().filter(|c| group(c)).count() <= max {
            return;
        }
        let victim = old.iter().enumerate().filter(|(_, c)| group(c)).min_by_key(|(_, c)| (c.secure, c.used));
        if let Some((i, _)) = victim {
            self.cookies.remove(i);
        }
    }

    /// Names and values of what a script sees.
    pub fn list(&mut self, url: &Url, spot: &Spot) -> Vec<(String, String)> {
        self.select(url, spot, From::Script, SystemTime::now()).into_iter().map(|c| (c.name.clone(), c.value.clone())).collect()
    }
    /// The `Cookie` header for a request, or what a script sees.
    pub fn header(&mut self, url: &Url, spot: &Spot, from: From) -> Option<String> {
        self.header_at(url, spot, from, SystemTime::now())
    }
    fn select(&mut self, url: &Url, spot: &Spot, from: From, now: SystemTime) -> Vec<&Cookie> {
        let (host, path, safe) = (url.host_str(), url.pathname(), is_safe(url));
        self.clock += 1;
        let allowed = |c: &Cookie| match from {
            From::Script => !c.hidden && (!spot.cross || c.same_site == SameSite::None),
            From::SameSite => true,
            From::OtherSite => c.same_site == SameSite::None,
            // Some sites log in with a form that comes back at once, so new
            // cookies that say nothing are sent with it.
            From::Link(harmless) => match c.same_site {
                SameSite::None => true,
                SameSite::Lax => harmless,
                SameSite::Unset => harmless || now.duration_since(c.made).is_ok_and(|d| d < Duration::from_secs(120)),
                SameSite::Strict => false,
            },
        };
        let mut list = Vec::new();
        for c in &mut self.cookies {
            let here = if c.host_only { c.domain == host } else { domain_matches(&host, &c.domain) };
            let alive = c.expires.is_none_or(|e| e > now);
            if here && alive && path_matches(&path, &c.path) && (safe || !c.secure) && spot.has(&c.part) && allowed(c) {
                c.used = self.clock;
                list.push(&*c);
            }
        }
        // Longer paths first, then the order in which they were made.
        list.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        list
    }
    fn header_at(&mut self, url: &Url, spot: &Spot, from: From, now: SystemTime) -> Option<String> {
        let list = self.select(url, spot, from, now);
        let pair = |c: &&Cookie| if c.name.is_empty() { c.value.clone() } else { format!("{}={}", c.name, c.value) };
        (!list.is_empty()).then(|| list.iter().map(pair).collect::<Vec<_>>().join("; "))
    }
}

/// Lenient dates (RFC 6265bis §5.1.1), which cover all that HTTP has.
pub fn parse_date(s: &str) -> Option<SystemTime> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    // So many digits at the start, with anything but a digit behind.
    let digits = |t: &str, min: usize, max: usize| -> Option<i64> {
        let n = t.bytes().take_while(u8::is_ascii_digit).count();
        if (min..=max).contains(&n) { t[..n].parse().ok() } else { None }
    };
    let clock = |t: &str| -> Option<i64> {
        let mut p = t.splitn(3, ':');
        let (h, m, s) = (p.next()?, p.next()?, p.next()?);
        let whole = |t: &str| digits(t, 1, 2).filter(|_| t.len() <= 2);
        let (h, m, s) = (whole(h)?, whole(m)?, digits(s, 1, 2)?);
        Some(h * 3600 + m * 60 + s).filter(|_| h < 24 && m < 60 && s < 60)
    };
    let (mut time, mut day, mut month, mut year) = (None, None, None, None);
    let separates = |c: char| matches!(c, '\t' | ' '..='/' | ';'..='@' | '['..='`' | '{'..='~');
    for t in s.split(separates).filter(|t| !t.is_empty()) {
        let start = t.get(..3).unwrap_or("").to_ascii_lowercase();
        if let (None, Some(t)) = (time, clock(t)) {
            time = Some(t);
        } else if let (None, Some(d)) = (day, digits(t, 1, 2)) {
            day = Some(d);
        } else if let (None, Some(m)) = (month, MONTHS.iter().position(|m| *m == start)) {
            month = Some(m as i64 + 1);
        } else if let (None, Some(y)) = (year, digits(t, 2, 4)) {
            year = Some(match y {
                0..=69 => y + 2000,
                70..=99 => y + 1900,
                _ => y,
            });
        }
    }
    let (y, m, d) = (year?, month?, day?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let length = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][m as usize - 1];
    if y < 1601 || !(1..=length).contains(&d) {
        return None;
    }
    // Days since 1970 in the proleptic Gregorian calendar, with years
    // counted from March so that leap days come last.
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    let secs = days * 86400 + time?;
    Some(if secs <= 0 { UNIX_EPOCH } else { UNIX_EPOCH + Duration::from_secs(secs as u64) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }
    fn jar(u: &str, all: &[&str]) -> Jar {
        let mut j = Jar::default();
        all.iter().for_each(|c| { j.store(&url(u), &Spot::default(), c, From::SameSite); });
        j
    }
    fn sent(j: &mut Jar, u: &str) -> String {
        j.header(&url(u), &Spot::default(), From::SameSite).unwrap_or_default()
    }

    #[test]
    fn some_cookies_are_saved() {
        let mut j = jar("https://a.com/", &["a=1; Max-Age=100; HttpOnly; SameSite=Strict", "b=2", "c=3; Max-Age=100", "c=; Max-Age=0"]);
        assert!(j.changed);
        let b = j.save();
        assert!(!j.changed);
        let mut k = Jar::default();
        k.load(&b[..b.len() - 1]);
        assert!(k.cookies.is_empty());
        k.load(&b);
        assert_eq!(sent(&mut k, "https://a.com/"), "a=1");
        assert!(k.cookies[0].hidden && k.cookies[0].same_site == SameSite::Strict);
    }

    #[test]
    fn dates() {
        let t = |s| parse_date(s).unwrap().duration_since(UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(t("Sun, 06 Nov 1994 08:49:37 GMT"), 784_111_777);
        assert_eq!(t("Sunday, 06-Nov-94 08:49:37 GMT"), 784_111_777);
        assert_eq!(t("Sun Nov  6 08:49:37 1994"), 784_111_777);
        assert_eq!(t("Thu, 29 Feb 2024 00:00:00 GMT"), 1_709_164_800);
        for bad in ["nonsense", "0", "", "Fri, 30 Feb 2024 00:00:00 GMT", "06 Nov 1994 24:49:37", "06 Nov 1994", "06 Nov 10000 08:49:37"] {
            assert_eq!(parse_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn scoping() {
        let mut j = jar("https://www.example.com/a/b", &["one=1", "two=2; Domain=.example.com; Path=/", "three=3; Secure; Path=/a",
            "bad=1; Domain=other.com", "tld=1; Domain=com", "gone=1; Max-Age=0", "__Host-x=1; Path=/"]);
        assert_eq!(sent(&mut j, "https://www.example.com/a/c"), "one=1; three=3; two=2");
        assert_eq!(sent(&mut j, "http://www.example.com/a/c"), "one=1; two=2");
        assert_eq!(sent(&mut j, "https://api.example.com/a/"), "two=2");
        assert_eq!(sent(&mut j, "https://www.example.com/ab"), "two=2");
        assert_eq!(sent(&mut j, "https://notexample.com/"), "");
        // A host that names itself means its subdomains, too.
        let mut j = jar("https://example.com/", &["a=1; Domain=example.com", "b=2"]);
        assert_eq!(sent(&mut j, "https://www.example.com/"), "a=1");
        assert_eq!(sent(&mut jar("https://a.co.uk/", &["a=1; Domain=co.uk", "b=1; Domain=a.co.uk"]), "https://x.a.co.uk/"), "b=1");
    }

    #[test]
    fn prefixes() {
        let mut j = jar("https://a.com/", &["__Host-a=1; Secure; Path=/", "__host-b=1; Secure; Path=/x", "__Secure-c=1", "__SECURE-d=1; Secure",
            "__Host-e=1; Secure; Path=/; Domain=a.com", "=__Host-f=1; Secure; Path=/", "__Http-g=1; Secure", "__Http-h=1; Secure; HttpOnly",
            "__Host-Http-i=1; Secure; HttpOnly; Path=/"]);
        assert_eq!(sent(&mut j, "https://a.com/"), "__Host-a=1; __SECURE-d=1; __Http-h=1; __Host-Http-i=1");
        assert_eq!(sent(&mut jar("http://a.com/", &["__Secure-a=1; Secure", "b=1; Secure"]), "https://a.com/"), "");
        assert_eq!(sent(&mut jar("http://localhost/", &["b=1; Secure"]), "http://localhost/"), "b=1");
    }

    #[test]
    fn same_site_rules() {
        let mut j = jar("https://a.com/", &["n=1; SameSite=None; Secure", "bad=1; SameSite=None", "l=1; SameSite=Lax", "s=1; SameSite=strict", "u=1"]);
        let u = url("https://a.com/");
        let mut h = |from| j.header(&u, &Spot::default(), from).unwrap();
        assert_eq!(h(From::SameSite), "n=1; l=1; s=1; u=1");
        assert_eq!(h(From::Link(true)), "n=1; l=1; u=1");
        assert_eq!(h(From::Link(false)), "n=1; u=1");
        assert_eq!(h(From::OtherSite), "n=1");
        assert_eq!(j.header_at(&u, &Spot::default(), From::Link(false), SystemTime::now() + Duration::from_secs(300)).unwrap(), "n=1");
        let mut j = Jar::default();
        for c in ["a=1", "b=1; SameSite=None; Secure"] {
            j.store(&u, &Spot::default(), c, From::OtherSite);
        }
        assert_eq!(sent(&mut j, "https://a.com/"), "b=1");
        let same = |a, b| same_site(&url(a), &url(b));
        assert!(same("https://x.a.com/", "https://a.com:8080/") && same("blob:https://a.com/1-2", "https://a.com/"));
        assert!(!same("http://a.com/", "https://a.com/") && !same("https://a.co.uk/", "https://b.co.uk/") && !same("about:blank", "https://a.com/"));
        assert!(!same("https://1.2.3.4/", "https://9.2.3.4/") && same("https://a.x.co.uk/", "https://b.x.co.uk/"));
    }

    #[test]
    fn order_expiry_and_replacing() {
        let mut j = jar("https://a.com/x/y", &["a=1", "b=1", "c=1; Path=/x/y", "a=2", "b=; Max-Age=-1", "d=1; Max-Age=x", "e=1; Max-Age=99999999999999999999",
            "f=1; Expires=Sun, 06 Nov 1994 08:49:37 GMT", "g=1; Expires=Sun, 06 Nov 1994 08:49:37 GMT; Max-Age=10"]);
        assert_eq!(sent(&mut j, "https://a.com/x/y"), "c=1; a=2; d=1; e=1; g=1");
        let far = SystemTime::now() + MAX_AGE + Duration::from_secs(5);
        assert_eq!(j.header_at(&url("https://a.com/x/y"), &Spot::default(), From::SameSite, far).unwrap(), "c=1; a=2; d=1");
        // Neither a script nor an open connection gets past the marks.
        let mut j = jar("https://a.com/", &["h=1; HttpOnly", "s=1; Secure"]);
        j.store(&url("https://a.com/"), &Spot::default(), "h=2", From::Script);
        j.store(&url("http://a.com/"), &Spot::default(), "s=2", From::SameSite);
        assert_eq!(sent(&mut j, "https://a.com/"), "h=1; s=1");
        assert_eq!(j.header(&url("https://a.com/"), &Spot::default(), From::Script).unwrap(), "s=1");
    }

    #[test]
    fn limits() {
        let long = "x".repeat(4095);
        let mut j = jar("https://a.com/", &[&format!("a={long}"), &format!("bb={long}"), "c=1\0", "d=1; Path=/\x01", &format!("e=1; Path=/{long}")]);
        assert_eq!(sent(&mut j, "https://a.com/"), format!("a={long}; e=1"));
        let u = url("https://a.com/");
        let mut j = jar("https://a.com/", &["first=1; Secure"]);
        for i in 0..500 {
            j.store(&u, &Spot::default(), &format!("c{i}=1"), From::SameSite);
        }
        assert_eq!(j.cookies.len(), MAX_PER_DOMAIN);
        assert!(sent(&mut j, "https://a.com/").starts_with("first=1; c321=1; "));
    }
}
