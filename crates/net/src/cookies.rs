//! An in-memory cookie jar (RFC 6265). Cookies last until the program exits.
//! There is no public suffix list, so only single-label domains are refused.

use rustium_url::{Host, Url};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
    expires: Option<SystemTime>,
}

#[derive(Default, Debug)]
pub struct Jar(Vec<Cookie>);

const MAX_COOKIES: usize = 3000;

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

impl Jar {
    pub fn store(&mut self, url: &Url, header: &str) {
        self.store_from(url, header, false);
    }
    /// Scripts can neither make nor replace hidden cookies.
    pub fn store_from(&mut self, url: &Url, header: &str, script: bool) {
        let mut parts = header.split(';');
        let first = parts.next().unwrap_or("");
        let (name, value) = first.split_once('=').unwrap_or(("", first));
        let (name, value) = (name.trim(), value.trim());
        if (name.is_empty() && value.is_empty()) || first.len() > 4096 {
            return;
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
            expires: None,
        };
        let mut max_age = None;
        for p in parts {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            let v = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "domain" => {
                    let d = v.trim_start_matches('.').to_ascii_lowercase();
                    if d.is_empty() || d == host {
                        continue;
                    }
                    let named = matches!(url.host, Some(Host::Domain(_)));
                    if !named || !d.contains('.') || !domain_matches(&host, &d) {
                        return;
                    }
                    (c.domain, c.host_only) = (d, false);
                }
                "path" if v.starts_with('/') => c.path = v.into(),
                "secure" => c.secure = true,
                "httponly" => c.hidden = true,
                "max-age" => max_age = v.parse::<i64>().ok(),
                "expires" => c.expires = parse_date(v).or(c.expires),
                _ => {}
            }
        }
        if c.secure && url.scheme != "https" {
            return;
        }
        // Name prefixes promise how a cookie was set.
        let host_prefix = c.name.starts_with("__Host-") && (!c.secure || !c.host_only || c.path != "/");
        if host_prefix || (c.name.starts_with("__Secure-") && !c.secure) {
            return;
        }
        let same = |o: &Cookie| o.name == c.name && o.domain == c.domain && o.path == c.path;
        if script && (c.hidden || self.0.iter().any(|o| o.hidden && same(o))) {
            return;
        }
        let now = SystemTime::now();
        if let Some(s) = max_age {
            c.expires = Some(if s <= 0 { UNIX_EPOCH } else { now + Duration::from_secs(s.min(400 * 86400) as u64) });
        }
        self.0.retain(|o| !(o.name == c.name && o.domain == c.domain && o.path == c.path));
        if c.expires.is_some_and(|e| e <= now) {
            return;
        }
        if self.0.len() >= MAX_COOKIES {
            self.0.remove(0);
        }
        self.0.push(c);
    }

    /// The `Cookie` header for a request.
    pub fn header(&self, url: &Url, secure: bool, script: bool) -> Option<String> {
        let (host, path, now) = (url.host_str(), url.pathname(), SystemTime::now());
        let mut list: Vec<&Cookie> = self
            .0
            .iter()
            .filter(|c| if c.host_only { c.domain == host } else { domain_matches(&host, &c.domain) })
            .filter(|c| path_matches(&path, &c.path) && (secure || !c.secure))
            .filter(|c| c.expires.is_none_or(|e| e > now) && !(script && c.hidden))
            .collect();
        list.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        let pair = |c: &&Cookie| if c.name.is_empty() { c.value.clone() } else { format!("{}={}", c.name, c.value) };
        (!list.is_empty()).then(|| list.iter().map(pair).collect::<Vec<_>>().join("; "))
    }
}

/// Lenient cookie dates (RFC 6265 §5.1.1).
fn parse_date(s: &str) -> Option<SystemTime> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let (mut time, mut day, mut month, mut year) = (None, None, None, None);
    for t in s.split(|c: char| !(c.is_ascii_alphanumeric() || c == ':')).filter(|t| !t.is_empty()) {
        let lower = t.to_ascii_lowercase();
        if time.is_none() && t.contains(':') {
            let p: Vec<u64> = t.split(':').filter_map(|p| p.parse().ok()).collect();
            if let [h, m, s] = p[..] {
                time = Some(h * 3600 + m * 60 + s);
            }
        } else if day.is_none() && t.len() <= 2 && t.parse::<i64>().is_ok() {
            day = t.parse::<i64>().ok();
        } else if let (None, Some(m)) = (month, MONTHS.iter().position(|m| lower.starts_with(m))) {
            month = Some(m as i64 + 1);
        } else if let (None, Ok(y)) = (year, t.parse::<i64>()) {
            year = Some(match y {
                0..=69 => y + 2000,
                70..=99 => y + 1900,
                _ => y,
            });
        }
    }
    let (y, m, d) = (year?, month?, day?);
    if !(1601..=9999).contains(&y) || !(1..=31).contains(&d) {
        return None;
    }
    // Days since 1970 in the proleptic Gregorian calendar, with years
    // counted from March so that leap days come last.
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    let secs = days * 86400 + time? as i64;
    Some(if secs <= 0 { UNIX_EPOCH } else { UNIX_EPOCH + Duration::from_secs(secs as u64) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn dates() {
        let t = |s| parse_date(s).unwrap().duration_since(UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(t("Sun, 06 Nov 1994 08:49:37 GMT"), 784_111_777);
        assert_eq!(t("Sunday, 06-Nov-94 08:49:37 GMT"), 784_111_777);
        assert_eq!(t("Thu, 29 Feb 2024 00:00:00 GMT"), 1_709_164_800);
        assert_eq!(parse_date("nonsense"), None);
    }

    #[test]
    fn scoping() {
        let mut j = Jar::default();
        let u = url("https://www.example.com/a/b");
        j.store(&u, "one=1");
        j.store(&u, "two=2; Domain=.example.com; Path=/");
        j.store(&u, "three=3; Secure; Path=/a");
        j.store(&u, "bad=1; Domain=other.com");
        j.store(&u, "tld=1; Domain=com");
        j.store(&u, "gone=1; Max-Age=0");
        j.store(&u, "__Host-x=1; Path=/");
        let h = |u: &str| j.header(&url(u), u.starts_with("https"), false);
        assert_eq!(h("https://www.example.com/a/c").as_deref(), Some("one=1; three=3; two=2"));
        assert_eq!(h("http://www.example.com/a/c").as_deref(), Some("one=1; two=2"));
        assert_eq!(h("https://api.example.com/a/").as_deref(), Some("two=2"));
        assert_eq!(h("https://www.example.com/ab").as_deref(), Some("two=2"));
        assert_eq!(h("https://notexample.com/"), None);
    }
}
