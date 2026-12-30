//! What documents may use of the more powerful things, as the `Permissions-Policy`
//! header and the `allow` attribute of frames have it
//! (https://w3c.github.io/webappsec-permissions-policy/).

use rustium_url::Url;

/// All that can be ruled about, with a star where frames of other origins may
/// use it unless they are told otherwise.
const ALL: &str = "accelerometer aria-notify* autoplay bluetooth camera captured-surface-control ch-device-memory ch-downlink ch-dpr ch-ect \
    ch-prefers-color-scheme ch-prefers-reduced-motion ch-prefers-reduced-transparency ch-rtt ch-save-data* ch-ua* ch-ua-arch ch-ua-bitness \
    ch-ua-form-factors ch-ua-full-version ch-ua-full-version-list ch-ua-high-entropy-values* ch-ua-mobile* ch-ua-model ch-ua-platform* \
    ch-ua-platform-version ch-ua-wow64 ch-viewport-height ch-viewport-width ch-width clipboard-read clipboard-write compute-pressure \
    cross-origin-isolated deferred-fetch deferred-fetch-minimal* digital-credentials-create digital-credentials-get display-capture \
    encrypted-media focus-without-user-activation* fullscreen gamepad* geolocation gyroscope hid identity-credentials-get idle-detection \
    keyboard-map language-detector language-model local-fonts local-network local-network-access loopback-network magnetometer \
    media-playback-while-not-visible* microphone midi on-device-speech-recognition otp-credentials payment picture-in-picture* \
    private-state-token-issuance* private-state-token-redemption* publickey-credentials-create publickey-credentials-get screen-wake-lock \
    serial speaker-selection storage-access* summarizer sync-xhr* translator unload usb web-app-installation window-management \
    xr-spatial-tracking";

pub fn all() -> impl Iterator<Item = (&'static str, bool)> {
    ALL.split_ascii_whitespace().map(|w| w.strip_suffix('*').map_or((w, false), |w| (w, true)))
}

/// Who may use something.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct List {
    pub everyone: bool,
    pub own: bool,
    /// The origin that the `src` of a frame leads to.
    src: bool,
    pub origins: Vec<String>,
}
impl List {
    fn has(&self, origin: &str, own: &str) -> bool {
        self.everyone || self.own && origin == own || self.origins.iter().any(|o| o == origin || rustium_net::is_wild_for(o, origin))
    }
}
fn origin_of(s: &str) -> Option<String> {
    if let Some((scheme, rest)) = s.split_once("://*.") {
        // Only one star is allowed, and no path.
        return (!rest.contains(['*', '/']) && scheme.chars().all(|c| c.is_ascii_alphanumeric())).then(|| s.to_ascii_lowercase());
    }
    let u = Url::parse(s).ok()?;
    Some(u.origin()).filter(|o| o != "null" && !o.contains('*'))
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Features {
    /// What the header of the document says.
    declared: Vec<(&'static str, List)>,
    /// Where reports about them go.
    to: Vec<(&'static str, String)>,
    /// What the documents around it do not let it use.
    off: Vec<&'static str>,
}

/// The parts of a header between commas or semicolons, with strings and lists
/// left whole.
fn parts(s: &str, sep: char) -> Vec<&str> {
    let (mut out, mut from, mut depth, mut quoted, mut escaped) = (Vec::new(), 0, 0, false, false);
    for (i, c) in s.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth -= 1,
            _ if c == sep && !quoted && depth == 0 => {
                out.push(&s[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[from..]);
    out
}

impl Features {
    pub fn of_header(text: &str) -> Features {
        let mut f = Features::default();
        for p in parts(text, ',') {
            let p = p.trim();
            if p.is_empty() {
                continue;
            }
            let (name, value) = p.split_once('=').unwrap_or((p, "?1"));
            let ok = name.starts_with(|c: char| c.is_ascii_lowercase() || c == '*') && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-.*".contains(c));
            let mut parts = parts(value, ';').into_iter().map(str::trim);
            let value = parts.next().unwrap_or("");
            let to = parts.find_map(|p| p.strip_prefix("report-to=")).map(|t| t.trim_matches('"').to_string());
            let inner = value.strip_prefix('(');
            // The whole header is lost if it is not well-formed.
            if !ok || value.is_empty() || inner.is_some_and(|v| !v.ends_with(')')) {
                return Features::default();
            }
            let mut l = List::default();
            for w in inner.map_or(value, |v| &v[..v.len() - 1]).split_ascii_whitespace() {
                match w {
                    "*" => l.everyone = true,
                    "self" => l.own = true,
                    w if w.starts_with('"') => {
                        if w.len() < 2 || !w.ends_with('"') {
                            return Features::default();
                        }
                        l.origins.extend(origin_of(&w[1..w.len() - 1]));
                    }
                    _ => {}
                }
            }
            if let Some((name, _)) = all().find(|a| a.0 == name) {
                f.declared.retain(|d| d.0 != name);
                f.to.retain(|d| d.0 != name);
                f.to.extend(to.map(|t| (name, t)));
                f.declared.push((name, l));
            }
        }
        f
    }
    /// Whether an origin may use something in the document, which has the
    /// origin `own`.
    pub fn allows(&self, what: &str, origin: &str, own: &str) -> bool {
        let Some((what, open)) = all().find(|a| a.0 == what) else { return false };
        !self.off.contains(&what)
            && match self.declared.iter().find(|d| d.0 == what) {
                Some((_, l)) => l.has(origin, own),
                None => open || origin == own,
            }
    }
    /// Which endpoint hears of what is against the policy.
    pub fn told(&self, what: &str) -> &str {
        self.to.iter().find(|t| t.0 == what).map_or("", |t| &t.1)
    }
    /// The origins that may use something, as pages are told them.
    pub fn list(&self, what: &str, own: &str) -> Vec<String> {
        let Some((what, open)) = all().find(|a| a.0 == what) else { return Vec::new() };
        if self.off.contains(&what) {
            return Vec::new();
        }
        match self.declared.iter().find(|d| d.0 == what) {
            Some((_, l)) if l.everyone => vec!["*".into()],
            Some((_, l)) => l.own.then(|| own.to_string()).into_iter().chain(l.origins.iter().cloned()).collect(),
            None if open => vec!["*".into()],
            None => vec![own.to_string()],
        }
    }
    /// Lets more origins use something.
    pub fn delegate(&mut self, what: &'static str, origins: std::str::SplitAsciiWhitespace) {
        let open = all().any(|a| a.0 == what && a.1);
        let i = self.declared.iter().position(|d| d.0 == what).unwrap_or_else(|| {
            self.declared.push((what, List { own: true, everyone: open, ..Default::default() }));
            self.declared.len() - 1
        });
        for o in origins {
            self.declared[i].1.everyone |= o == "*";
            self.declared[i].1.origins.extend(origin_of(o));
        }
    }
    /// The origins that may use something in a frame of the document.
    pub fn list_within(&self, what: &str, own: &str, frame: &Frame) -> Vec<String> {
        if !self.allows(what, own, own) {
            return Vec::new();
        }
        let Some((what, _)) = all().find(|a| a.0 == what) else { return Vec::new() };
        let mut l = match frame.rules.iter().find(|r| r.0 == what) {
            Some((_, l)) if l.everyone => vec!["*".to_string()],
            Some((_, l)) => l.own.then(|| own.to_string()).into_iter().chain(l.origins.iter().cloned()).chain(frame.src.clone().filter(|_| l.src)).collect(),
            // Whom the header names gets it in frames as well.
            None => self.list(what, own),
        };
        if let Some((_, d)) = self.declared.iter().find(|d| d.0 == what && !d.1.everyone) {
            match l.iter().any(|o| o == "*") {
                true => l = self.list(what, own),
                false => l.retain(|o| d.has(o, own)),
            }
        }
        l
    }
    /// Takes away what the document around does not hand on to a frame that
    /// has the origin `inner`.
    pub fn enclose(&mut self, outer: &Features, own: &str, inner: &str, frame: &Frame) {
        self.off = all().filter(|(w, open)| !outer.hands_on(w, *open, own, inner, frame)).map(|a| a.0).collect();
    }
    fn hands_on(&self, what: &str, open: bool, own: &str, inner: &str, frame: &Frame) -> bool {
        if !self.allows(what, own, own) {
            return false;
        }
        if let Some((_, l)) = self.declared.iter().find(|d| d.0 == what) {
            if !l.has(inner, own) {
                return false;
            }
        }
        match frame.rules.iter().find(|r| r.0 == what) {
            Some((_, l)) => l.has(inner, own) || l.src && frame.src.as_deref().is_none_or(|s| s == inner),
            None => open || inner == own,
        }
    }
    /// The policy of a frame, for the page around it.
    pub fn within(&self, own: &str, inner: &str, frame: &Frame) -> Features {
        let mut f = Features::default();
        f.enclose(self, own, inner, frame);
        f
    }
}

/// What the attributes of a frame say.
#[derive(Default)]
pub(crate) struct Frame {
    rules: Vec<(&'static str, List)>,
    /// The origin that `src` leads to; nothing if that is whichever the frame
    /// has.
    src: Option<String>,
}
impl Frame {
    /// What it would like to use.
    pub fn wishes(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.rules.iter().filter(|r| r.1 != List::default()).map(|r| r.0)
    }
    pub fn new(allow: Option<&str>, fullscreen: bool, src: Option<String>) -> Frame {
        let mut f = Frame { rules: Vec::new(), src };
        // Commas make several policies of it, of which the first counts.
        for p in allow.unwrap_or("").split([';', ',']) {
            let mut words = p.split_ascii_whitespace();
            let Some(name) = words.next().map(str::to_ascii_lowercase) else { continue };
            let Some((name, _)) = all().find(|a| a.0 == name) else { continue };
            if f.rules.iter().any(|r| r.0 == name) {
                continue;
            }
            let mut l = List { src: p.split_ascii_whitespace().count() == 1, ..Default::default() };
            for w in words {
                match w.to_ascii_lowercase().as_str() {
                    "*" => l.everyone = true,
                    "'self'" => l.own = true,
                    "'src'" => l.src = true,
                    "'none'" => {}
                    _ => l.origins.extend(origin_of(w)),
                }
            }
            f.rules.push((name, l));
        }
        if fullscreen && !f.rules.iter().any(|r| r.0 == "fullscreen") {
            f.rules.push(("fullscreen", List { everyone: true, ..Default::default() }));
        }
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "https://a.test";
    const B: &str = "https://b.test";

    #[test]
    fn headers() {
        let f = Features::of_header("geolocation=(self \"https://b.test\"), camera=(), gamepad=*, midi=(\"https://*.a.test\"), nonsense=*");
        assert!(f.allows("geolocation", A, A) && f.allows("geolocation", B, A) && !f.allows("geolocation", "https://c.test", A));
        assert!(!f.allows("camera", A, A) && f.allows("gamepad", B, A) && !f.allows("nonsense", A, A));
        assert!(f.allows("midi", "https://x.y.a.test", A) && !f.allows("midi", A, A));
        assert_eq!(f.list("geolocation", A), [A, B]);
        // What nothing is said about.
        assert!(f.allows("microphone", A, A) && !f.allows("microphone", B, A) && f.allows("sync-xhr", B, A));
        // One mistake spoils all of it.
        assert!(Features::of_header("camera=(), Geolocation=(").allows("camera", A, A));
    }

    #[test]
    fn frames() {
        let outer = Features::of_header("camera=()");
        let within = |allow: &str, inner: &str| outer.within(A, inner, &Frame::new(Some(allow), false, Some(B.into())));
        assert!(!within("", B).allows("geolocation", B, B) && within("", A).allows("geolocation", A, A));
        assert!(within("geolocation", B).allows("geolocation", B, B) && !within("geolocation", "https://c.test").allows("geolocation", "https://c.test", "https://c.test"));
        assert!(!within("geolocation 'none'", A).allows("geolocation", A, A));
        assert!(!within("camera *", B).allows("camera", B, B));
        assert!(!within("geolocation; geolocation *", "https://c.test").allows("geolocation", "https://c.test", "https://c.test"));
        // What a frame says itself cannot give more.
        let mut f = Features::of_header("geolocation=*");
        f.enclose(&outer, A, B, &Frame::new(None, false, Some(B.into())));
        assert!(!f.allows("geolocation", B, B));
    }
}
