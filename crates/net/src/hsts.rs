//! Hosts that want to be asked over secure connections only (RFC 6797). They
//! are known until the program exits.

use rustium_url::{Host, Url};
use std::collections::HashMap;
use std::time::{Duration, SystemTime};

/// When each promise ends, and whether it holds for subdomains.
#[derive(Default)]
pub struct Hsts(pub HashMap<String, (SystemTime, bool)>);

const MAX_HOSTS: usize = 10_000;

fn name(url: &Url) -> Option<&str> {
    match &url.host {
        Some(Host::Domain(d)) => Some(d.strip_suffix('.').unwrap_or(d)),
        _ => None,
    }
}

impl Hsts {
    /// Takes the `Strict-Transport-Security` header of a response.
    pub fn note(&mut self, url: &Url, header: &str, now: SystemTime) {
        let Some(host) = name(url).filter(|_| url.scheme == "https") else { return };
        let (mut age, mut all) = (None, false);
        for d in header.split(';') {
            let (k, v) = d.split_once('=').map_or((d, None), |(k, v)| (k, Some(v.trim().trim_matches('"'))));
            match k.trim().to_ascii_lowercase().as_str() {
                "max-age" => {
                    let v = v.unwrap_or("");
                    // No directive can be there twice.
                    if age.is_some() || v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                        return;
                    }
                    age = Some(v.parse::<u64>().unwrap_or(u64::MAX).min(100 * 365 * 86_400));
                }
                "includesubdomains" if all || v.is_some() => return,
                "includesubdomains" => all = true,
                _ => {}
            }
        }
        match age {
            Some(0) => {
                self.0.remove(host);
            }
            Some(s) => {
                if self.0.len() >= MAX_HOSTS {
                    self.0.retain(|_, e| e.0 > now);
                }
                if self.0.len() < MAX_HOSTS || self.0.contains_key(host) {
                    self.0.insert(host.to_string(), (now + Duration::from_secs(s), all));
                }
            }
            None => {}
        }
    }

    /// Makes an address secure if its host wants that.
    pub fn upgrade(&self, url: &mut Url, now: SystemTime) {
        let secure = match &*url.scheme {
            "http" => "https",
            "ws" => "wss",
            _ => return,
        };
        let Some(host) = name(url) else { return };
        // The host itself, then everything it is part of.
        let mut at = Some(host);
        while let Some(h) = at {
            if self.0.get(h).is_some_and(|e| e.0 > now && (e.1 || h == host)) {
                url.scheme = secure.into();
                // What was the usual port stays the usual one.
                url.port = url.port.filter(|&p| p != 443 && p != 80);
                return;
            }
            at = h.split_once('.').map(|h| h.1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promises() {
        let mut h = Hsts::default();
        let now = SystemTime::now();
        let u = |s: &str| Url::parse(s).unwrap();
        h.note(&u("http://plain.com"), "max-age=100", now);
        h.note(&u("https://1.2.3.4"), "max-age=100", now);
        h.note(&u("https://twice.com"), "max-age=100; max-age=1", now);
        h.note(&u("https://a.com"), "Max-Age=\"100\" ; includeSubDomains; preload", now);
        h.note(&u("https://b.com"), "max-age=100;", now);
        let to = |h: &Hsts, s: &str, after: u64| {
            let mut u = u(s);
            h.upgrade(&mut u, now + Duration::from_secs(after));
            u.to_string()
        };
        assert_eq!(to(&h, "http://plain.com/", 0), "http://plain.com/");
        assert_eq!(to(&h, "http://1.2.3.4/", 0), "http://1.2.3.4/");
        assert_eq!(to(&h, "http://twice.com/", 0), "http://twice.com/");
        assert_eq!(to(&h, "http://a.com/x?y", 99), "https://a.com/x?y");
        assert_eq!(to(&h, "http://a.com/", 101), "http://a.com/");
        assert_eq!(to(&h, "http://x.y.a.com:8080/", 0), "https://x.y.a.com:8080/");
        assert_eq!(to(&h, "ws://b.com/", 0), "wss://b.com/");
        assert_eq!(to(&h, "http://x.b.com/", 0), "http://x.b.com/");
        h.note(&u("https://a.com"), "max-age=0", now);
        assert_eq!(to(&h, "http://a.com/", 0), "http://a.com/");
    }
}
