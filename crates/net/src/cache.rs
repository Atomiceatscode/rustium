//! An HTTP cache (RFC 9111), private to one user, in memory and maybe on the
//! disk (`disk.rs`).

use crate::cookies::parse_date;
use crate::disk::{Body, Disk, Key};
use crate::Headers;
use rustium_gate::Pack;
use rustium_url::Url;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// The cache mode of a request, as in the Fetch standard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CacheMode {
    #[default]
    Default,
    /// Neither looks into the cache nor changes it.
    NoStore,
    /// Always asks the server, and keeps the response.
    Reload,
    /// Asks the server whether what is there is still right.
    NoCache,
    /// Takes what is there, however old.
    ForceCache,
    /// The same, but fails if there is nothing.
    OnlyIfCached,
}

/// All bodies and headers together, and the largest single response.
const MAX_SIZE: usize = 128 << 20;
const MAX_ENTRY: usize = MAX_SIZE / 8;
/// The same if there is a disk, and what stays in memory then.
const MAX_DISK: usize = 384 << 20;
const MAX_LOADED: usize = 64 << 20;
const DAY: u64 = 86_400;
const YEAR: Duration = Duration::from_secs(365 * DAY);

/// A stored response, with its body unpacked.
#[derive(Debug, Clone)]
pub struct Entry {
    pub status: u16,
    pub headers: Headers,
    pub body: Arc<Body>,
    /// The request headers that the response depends on.
    vary: Vec<(String, String)>,
    /// When the server made it, as far as we know.
    born: SystemTime,
    lifetime: Duration,
    /// It must not be used without asking.
    ask: bool,
    /// Old copies must not be used even if a request allows it.
    strict: bool,
    /// How long it can still be used while a new one is on its way.
    grace: Duration,
}

pub enum Found {
    /// This can be used as it is.
    Fresh(Arc<Entry>),
    /// The same, but it is time to ask for a new one.
    Late(Arc<Entry>),
    /// This can be used if the server agrees.
    Stale(Arc<Entry>),
    Nothing,
}

#[derive(Default)]
pub struct Cache {
    /// The key is the address, with the sites that see it and a mark for
    /// requests without cookies.
    entries: HashMap<Key, Vec<(Arc<Entry>, u64)>>,
    size: usize,
    clock: u64,
    /// The size of the bodies that are in memory.
    loaded: Arc<AtomicUsize>,
    disk: Option<Disk>,
}

/// The directives of `Cache-Control`, in small letters.
struct Control(Vec<(String, Option<String>)>);

impl Control {
    fn new<'a>(values: impl Iterator<Item = &'a str>) -> Self {
        let mut list = Vec::new();
        for v in values {
            // Commas can be inside of quotes.
            let mut quoted = false;
            let parts = v.split(|c| {
                quoted ^= c == '"';
                c == ',' && !quoted
            });
            for p in parts {
                let (k, v) = p.split_once('=').map_or((p, None), |(k, v)| (k, Some(v.trim().trim_matches('"').to_string())));
                list.push((k.trim().to_ascii_lowercase(), v));
            }
        }
        Control(list)
    }
    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|d| d.0 == name)
    }
    /// The seconds of a directive. A number that makes no sense counts as 0.
    fn seconds(&self, name: &str) -> Option<Duration> {
        let v = self.0.iter().find(|d| d.0 == name)?.1.as_deref().unwrap_or("");
        Some(seconds(v).unwrap_or_default())
    }
}

/// Large numbers mean a very long time.
fn seconds(v: &str) -> Option<Duration> {
    let good = !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit());
    good.then(|| Duration::from_secs(v.parse::<u64>().unwrap_or(u64::MAX).min(1 << 31)))
}

/// All values of a request header, as one.
fn joined(fields: &[(String, String)], name: &str) -> String {
    let all = fields.iter().filter(|f| f.0.eq_ignore_ascii_case(name)).map(|f| f.1.trim());
    all.collect::<Vec<_>>().join(", ")
}

fn all<'a>(h: &'a Headers, name: &'a str) -> impl Iterator<Item = &'a str> {
    h.0.iter().filter(move |h| h.0.eq_ignore_ascii_case(name)).map(|h| &*h.1)
}

impl Entry {
    /// Nothing if it must not be stored. `asked` is when the request began.
    fn new(status: u16, headers: Headers, body: impl FnOnce() -> Arc<Body>, fields: &[(String, String)], asked: SystemTime, now: SystemTime) -> Option<Entry> {
        let control = Control::new(all(&headers, "cache-control"));
        // Parts of a body would have to be put together.
        if control.has("no-store") || status == 206 || status < 200 || Control::new(all_of(fields, "cache-control")).has("no-store") {
            return None;
        }
        let date = headers.get("date").and_then(parse_date);
        // Clocks differ, so only a long distance counts as age.
        let apparent = date.and_then(|d| now.duration_since(d).ok()).unwrap_or_default();
        let apparent = if apparent < Duration::from_secs(60) { Duration::ZERO } else { apparent };
        let told = headers.get("age").and_then(|a| seconds(a.trim())).unwrap_or_default();
        let age = apparent.max(told + now.duration_since(asked).unwrap_or_default());
        let explicit = control.seconds("max-age").or_else(|| {
            // Anything that is no date, such as 0, means the past.
            let e = headers.get("expires")?;
            Some(parse_date(e).and_then(|e| e.duration_since(date.unwrap_or(now)).ok()).unwrap_or_default())
        });
        let usual = matches!(status, 200 | 203 | 204 | 300 | 301 | 308 | 404 | 405 | 410 | 414 | 501);
        let guess = || match status {
            300 | 301 | 308 | 410 => YEAR,
            _ => {
                let changed = headers.get("last-modified").and_then(parse_date);
                let unchanged = changed.and_then(|c| date.unwrap_or(now).duration_since(c).ok()).unwrap_or_default();
                (unchanged / 10).min(Duration::from_secs(7 * DAY))
            }
        };
        if explicit.is_none() && !usual && !control.has("public") {
            return None;
        }
        let mut vary = Vec::new();
        let mut any = false;
        for name in all(&headers, "vary").flat_map(|v| v.split(',')).map(str::trim).filter(|n| !n.is_empty()) {
            any |= name == "*";
            vary.push((name.to_ascii_lowercase(), joined(fields, name)));
        }
        let old = control.0.is_empty() && headers.get("pragma").is_some_and(|p| p.to_ascii_lowercase().contains("no-cache"));
        Some(Entry {
            lifetime: explicit.unwrap_or_else(guess),
            ask: control.has("no-cache") || any || old,
            strict: control.has("must-revalidate"),
            grace: control.seconds("stale-while-revalidate").unwrap_or_default(),
            born: now.checked_sub(age).unwrap_or(SystemTime::UNIX_EPOCH),
            status,
            headers,
            body: body(),
            vary,
        })
    }
    fn matches(&self, fields: &[(String, String)]) -> bool {
        self.vary.iter().all(|(n, v)| n == "*" || joined(fields, n) == *v)
    }
    fn size(&self) -> usize {
        self.headers.0.iter().map(|h| h.0.len() + h.1.len() + 64).sum::<usize>() + self.body.size + 256
    }
    /// The headers that ask whether it is still right.
    pub fn conditions(&self) -> Vec<(String, String)> {
        let pair = |to: &str, from| self.headers.get(from).map(|v| (to.to_string(), v.to_string()));
        pair("If-None-Match", "etag").into_iter().chain(pair("If-Modified-Since", "last-modified")).collect()
    }
}

/// Without the body.
impl Pack for Entry {
    fn put(&self, out: &mut Vec<u8>) {
        (self.status, self.headers.clone(), self.vary.clone()).put(out);
        (self.born, self.lifetime, self.ask, self.strict, self.grace).put(out);
    }
    fn get(from: &mut &[u8]) -> Option<Entry> {
        let (status, headers, vary) = Pack::get(from)?;
        let (born, lifetime, ask, strict, grace) = Pack::get(from)?;
        Some(Entry { status, headers, body: Arc::default(), vary, born, lifetime, ask, strict, grace })
    }
}

fn all_of<'a>(fields: &'a [(String, String)], name: &'a str) -> impl Iterator<Item = &'a str> {
    fields.iter().filter(move |f| f.0.eq_ignore_ascii_case(name)).map(|f| &*f.1)
}

/// `place` says on which sites the answer counts.
pub fn key(url: &Url, anonymous: bool, place: &str) -> Key {
    (anonymous, place.to_string(), url.without_fragment().to_string())
}

impl Cache {
    /// Keeps things in a directory from now on, and takes what is there.
    pub fn open(&mut self, dir: &Path) {
        let Ok((disk, old)) = Disk::open(dir, &self.loaded) else { return };
        for (key, e) in old {
            self.clock += 1;
            self.size += e.size();
            self.entries.entry(key).or_default().push((Arc::new(e), self.clock));
        }
        self.disk = Some(disk);
        self.shrink();
    }
    /// Gives something that waits until all is on the disk.
    pub fn flush(&mut self) -> Option<Receiver<()>> {
        Some(self.disk.as_mut()?.flush())
    }
    /// An entry is not there any more, unless another one has its body.
    fn gone(&mut self, e: &Entry, heir: Option<u64>) {
        self.size -= e.size();
        if let (Some(d), Some(n)) = (&self.disk, e.body.number().filter(|n| Some(*n) != heir)) {
            d.remove(n);
        }
    }

    pub fn find(&mut self, key: &Key, fields: &[(String, String)], mode: CacheMode, now: SystemTime) -> Found {
        if matches!(mode, CacheMode::NoStore | CacheMode::Reload) {
            return Found::Nothing;
        }
        self.clock += 1;
        let list = self.entries.get_mut(key);
        // The newest is last.
        let Some((e, used)) = list.and_then(|l| l.iter_mut().rev().find(|e| e.0.matches(fields))) else { return Found::Nothing };
        *used = self.clock;
        let e = e.clone();
        if let (Some(d), Some(n)) = (&mut self.disk, e.body.number()) {
            d.used(n);
        }
        if matches!(mode, CacheMode::ForceCache | CacheMode::OnlyIfCached) {
            let varies = e.headers.all("vary").is_some_and(|v| v.contains('*'));
            return if varies { Found::Stale(e) } else { Found::Fresh(e) };
        }
        let control = Control::new(all_of(fields, "cache-control"));
        let pragma = control.0.is_empty() && all_of(fields, "pragma").any(|p| p.to_ascii_lowercase().contains("no-cache"));
        let mut age = now.duration_since(e.born).unwrap_or_default();
        let ask = e.ask || mode == CacheMode::NoCache || control.has("no-cache") || pragma;
        let too_old = control.seconds("max-age").is_some_and(|m| age > m || m.is_zero());
        age += control.seconds("min-fresh").unwrap_or_default();
        let mut lifetime = e.lifetime;
        if control.has("max-stale") && !e.strict {
            let unlimited = control.0.iter().any(|d| d.0 == "max-stale" && d.1.is_none());
            lifetime += if unlimited { 100 * YEAR } else { control.seconds("max-stale").unwrap_or_default() };
        }
        if ask || too_old || age >= lifetime {
            let late = !ask && !too_old && !e.strict && age < lifetime + e.grace;
            return if late { Found::Late(e) } else { Found::Stale(e) };
        }
        Found::Fresh(e)
    }

    /// Keeps a response if that is allowed. The time is that of the request.
    #[allow(clippy::too_many_arguments)]
    pub fn store(&mut self, key: Key, fields: &[(String, String)], status: u16, headers: &Headers, body: &[u8], asked: SystemTime, now: SystemTime) {
        let (disk, loaded) = (self.disk.as_ref().filter(|_| body.len() <= MAX_ENTRY), &self.loaded);
        if let Some(e) = Entry::new(status, headers.clone(), || Body::new(body.to_vec(), disk, loaded), fields, asked, now) {
            self.put(key, e, fields);
        }
    }
    fn put(&mut self, key: Key, e: Entry, fields: &[(String, String)]) {
        let size = e.size();
        self.clock += 1;
        let mut list = self.entries.remove(&key).unwrap_or_default();
        // It takes the place of what would have been the answer before.
        let (gone, rest): (Vec<_>, Vec<_>) = list.drain(..).partition(|(old, _)| old.matches(fields));
        list.extend(rest);
        let fits = size <= MAX_ENTRY;
        for (old, _) in gone {
            self.gone(&old, e.body.number().filter(|_| fits));
        }
        if fits {
            if let Some(d) = &self.disk {
                d.put(&key, &e);
            }
            list.push((Arc::new(e), self.clock));
            self.size += size;
        }
        if !list.is_empty() {
            self.entries.insert(key, list);
        }
        self.shrink();
    }
    /// Drops what was not used for the longest time, down to three quarters,
    /// if there is too much.
    fn shrink(&mut self) {
        let most = if self.disk.is_some() { MAX_DISK } else { MAX_SIZE };
        let loaded = self.disk.is_some() && self.loaded.load(Ordering::Relaxed) > MAX_LOADED;
        if loaded {
            let mut all: Vec<&(Arc<Entry>, u64)> = self.entries.values().flatten().filter(|e| e.0.body.is_loaded()).collect();
            all.sort_unstable_by_key(|e| e.1);
            for e in all {
                if self.loaded.load(Ordering::Relaxed) <= MAX_LOADED / 4 * 3 {
                    break;
                }
                e.0.body.unload();
            }
        }
        if self.size <= most {
            return;
        }
        let mut all: Vec<(u64, usize)> = self.entries.values().flatten().map(|e| (e.1, e.0.size())).collect();
        all.sort_unstable();
        let (mut last, mut size) = (0, self.size);
        for (used, n) in all {
            if size <= most / 4 * 3 {
                break;
            }
            size -= n;
            last = used;
        }
        let mut old = Vec::new();
        self.entries.retain(|_, l| {
            l.retain(|e| {
                if e.1 <= last {
                    old.push(e.0.clone());
                }
                e.1 > last
            });
            !l.is_empty()
        });
        old.iter().for_each(|e| self.gone(e, None));
    }

    /// The server says that a stored response is still right. Returns it with
    /// the new headers.
    pub fn refresh(&mut self, key: Key, fields: &[(String, String)], old: &Entry, new: &Headers, asked: SystemTime, now: SystemTime) -> (u16, Headers) {
        let mut headers = old.headers.clone();
        // These describe the stored bytes, not the empty body of the answer.
        const FIXED: [&str; 6] = ["content-length", "content-encoding", "content-type", "content-range", "transfer-encoding", "connection"];
        let of_new: Vec<_> = new.0.iter().filter(|h| !h.0.starts_with(':') && !FIXED.iter().any(|f| h.0.eq_ignore_ascii_case(f))).cloned().collect();
        // An age belongs to one answer only.
        headers.0.retain(|h| !h.0.eq_ignore_ascii_case("age") && !of_new.iter().any(|n| n.0.eq_ignore_ascii_case(&h.0)));
        headers.0.extend(of_new);
        if let Some(e) = Entry::new(old.status, headers.clone(), || old.body.clone(), fields, asked, now) {
            self.put(key, e, fields);
        }
        (old.status, headers)
    }

    /// Something has changed at this address.
    pub fn forget(&mut self, url: &Url, place: &str) {
        for anonymous in [false, true] {
            for e in self.entries.remove(&key(url, anonymous, place)).into_iter().flatten() {
                self.gone(&e.0, None);
            }
        }
    }
    /// Forgets all that an origin has sent.
    pub fn clear(&mut self, origin: &str) {
        let keys: Vec<Key> = self.entries.keys().filter(|k| k.2.strip_prefix(origin).is_some_and(|r| r.starts_with('/'))).cloned().collect();
        for e in keys.iter().filter_map(|k| self.entries.remove(k)).flatten().collect::<Vec<_>>() {
            self.gone(&e.0, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(s: &str) -> Vec<(String, String)> {
        s.lines().filter_map(|l| l.split_once(": ")).map(|(k, v)| (k.into(), v.into())).collect()
    }
    fn at(s: u64) -> SystemTime {
        parse_date("Sun, 06 Nov 1994 08:49:37 GMT").unwrap() + Duration::from_secs(s)
    }
    /// What a cache says after so many seconds: fresh, stale or nothing.
    fn ask(response: &str, request: &str, mode: CacheMode, after: u64) -> char {
        let (mut c, u) = (Cache::default(), Url::parse("https://a.com/x").unwrap());
        c.store(key(&u, false, ""), &[], 200, &Headers(pairs(response)), b"body", at(0), at(0));
        look(&mut c, &u, request, mode, after)
    }
    fn look(c: &mut Cache, u: &Url, request: &str, mode: CacheMode, after: u64) -> char {
        match c.find(&key(u, false, ""), &pairs(request), mode, at(after)) {
            Found::Fresh(_) => 'f',
            Found::Late(_) => 'l',
            Found::Stale(_) => 's',
            Found::Nothing => '-',
        }
    }

    #[test]
    fn freshness() {
        use CacheMode::*;
        for (response, request, mode, after, want) in [
            ("Cache-Control: max-age=60", "", Default, 59, 'f'),
            ("Cache-Control: max-age=60", "", Default, 60, 's'),
            ("Cache-Control: max-age=60\nAge: 50", "", Default, 20, 's'),
            ("Cache-Control: private, MAX-AGE=\"60\"", "", Default, 20, 'f'),
            ("Cache-Control: x=\"a, no-store\", max-age=60", "", Default, 20, 'f'),
            ("Cache-Control: no-store, max-age=60", "", Default, 0, '-'),
            ("Cache-Control: no-cache, max-age=60", "", Default, 0, 's'),
            ("Cache-Control: max-age=0\nExpires: Sun, 06 Nov 2094 08:49:37 GMT", "", Default, 0, 's'),
            ("Date: Sun, 06 Nov 1994 08:49:37 GMT\nExpires: Sun, 06 Nov 1994 08:50:37 GMT", "", Default, 59, 'f'),
            ("Date: Sun, 06 Nov 1994 08:49:37 GMT\nExpires: Sun, 06 Nov 1994 08:50:37 GMT", "", Default, 61, 's'),
            ("Expires: 0", "", Default, 0, 's'),
            ("Date: Sun, 06 Nov 1994 08:49:37 GMT\nLast-Modified: Sun, 06 Nov 1994 08:39:37 GMT", "", Default, 59, 'f'),
            ("Date: Sun, 06 Nov 1994 08:49:37 GMT\nLast-Modified: Sun, 06 Nov 1994 08:39:37 GMT", "", Default, 61, 's'),
            ("Etag: x", "", Default, 0, 's'),
            ("Etag: x", "", ForceCache, 9999, 'f'),
            ("Etag: x", "", OnlyIfCached, 9999, 'f'),
            ("Cache-Control: max-age=60", "", NoCache, 0, 's'),
            ("Cache-Control: max-age=60", "", Reload, 0, '-'),
            ("Cache-Control: max-age=60", "", NoStore, 0, '-'),
            ("Cache-Control: max-age=60", "Cache-Control: no-cache", Default, 0, 's'),
            ("Cache-Control: max-age=60", "Pragma: no-cache", Default, 0, 's'),
            ("Cache-Control: max-age=60", "Cache-Control: max-age=10", Default, 11, 's'),
            ("Cache-Control: max-age=60", "Cache-Control: min-fresh=30", Default, 31, 's'),
            ("Cache-Control: max-age=60", "Cache-Control: max-stale", Default, 9999, 'f'),
            ("Cache-Control: max-age=60", "Cache-Control: max-stale=10", Default, 71, 's'),
            ("Cache-Control: max-age=60, must-revalidate", "Cache-Control: max-stale", Default, 61, 's'),
            ("Cache-Control: max-age=60\nVary: *", "", Default, 0, 's'),
            ("Cache-Control: max-age=60, stale-while-revalidate=5", "", Default, 64, 'l'),
            ("Cache-Control: max-age=60, stale-while-revalidate=5", "", Default, 65, 's'),
        ] {
            assert_eq!(ask(response, request, mode, after), want, "{response} / {request} / {mode:?} after {after}");
        }
    }

    #[test]
    fn variants_refresh_and_invalidation() {
        let (mut c, u) = (Cache::default(), Url::parse("https://a.com/x#f").unwrap());
        let headers = Headers(pairs("Cache-Control: max-age=60\nVary: Accept\nETag: \"1\"\nContent-Length: 4"));
        for a in ["a", "b", "a"] {
            c.store(key(&u, false, ""), &pairs(&format!("Accept: {a}")), 200, &headers, b"body", at(0), at(0));
        }
        assert_eq!(c.entries.values().map(Vec::len).sum::<usize>(), 2);
        assert_eq!(look(&mut c, &u, "accept: a", CacheMode::Default, 1), 'f');
        assert_eq!(look(&mut c, &u, "accept: c", CacheMode::Default, 1), '-');
        let fields = pairs("accept: a");
        let Found::Stale(e) = c.find(&key(&u, false, ""), &fields, CacheMode::Default, at(100)) else { panic!() };
        assert_eq!(e.conditions(), pairs("If-None-Match: \"1\""));
        let new = Headers(pairs("X: y\nCache-Control: max-age=70\nContent-Length: 0"));
        let (status, h) = c.refresh(key(&u, false, ""), &fields, &e, &new, at(100), at(100));
        assert_eq!((status, h.get("x"), h.get("content-length"), &e.body.get().unwrap()[..]), (200, Some("y"), Some("4"), &b"body"[..]));
        assert_eq!(look(&mut c, &u, "accept: a", CacheMode::Default, 165), 'f');
        c.forget(&u, "");
        assert_eq!((look(&mut c, &u, "accept: a", CacheMode::Default, 1), c.size, c.entries.len()), ('-', 0, 0));
    }

    #[test]
    fn size_limit() {
        let mut c = Cache::default();
        let body = vec![0; MAX_ENTRY - 4096];
        let u = |i: usize| Url::parse(&format!("https://a.com/{i}")).unwrap();
        for i in 0..20 {
            c.store(key(&u(i), false, ""), &[], 200, &Headers::default(), &body, at(0), at(0));
            c.find(&key(&u(0), false, ""), &[], CacheMode::ForceCache, at(0));
        }
        assert!(c.size <= MAX_SIZE && c.size == c.entries.values().flatten().map(|e| e.0.size()).sum::<usize>());
        assert_eq!(look(&mut c, &u(0), "", CacheMode::ForceCache, 0), 'f');
        assert_eq!(look(&mut c, &u(1), "", CacheMode::ForceCache, 0), '-');
        assert_eq!(look(&mut c, &u(19), "", CacheMode::ForceCache, 0), 'f');
        c.store(key(&u(30), false, ""), &[], 200, &Headers::default(), &vec![0; MAX_ENTRY + 1], at(0), at(0));
        assert_eq!(look(&mut c, &u(30), "", CacheMode::ForceCache, 0), '-');
    }
}
