//! Client hints: what requests tell sites about the browser, once a page has
//! asked for it with `Accept-CH`
//! (https://wicg.github.io/client-hints-infrastructure/).

use crate::core::Core;
use rustium_css::media::Viewport;
use rustium_net::Hint;
use std::sync::Mutex;

/// All hints with the feature that rules them. The first ones are always sent.
const HINTS: [(&str, &str); 26] = [
    ("sec-ch-ua", "ch-ua"),
    ("sec-ch-ua-mobile", "ch-ua-mobile"),
    ("sec-ch-ua-platform", "ch-ua-platform"),
    ("sec-ch-ua-arch", "ch-ua-arch"),
    ("sec-ch-ua-bitness", "ch-ua-bitness"),
    ("sec-ch-ua-model", "ch-ua-model"),
    ("sec-ch-ua-full-version", "ch-ua-full-version"),
    ("sec-ch-ua-full-version-list", "ch-ua-full-version-list"),
    ("sec-ch-ua-platform-version", "ch-ua-platform-version"),
    ("sec-ch-ua-wow64", "ch-ua-wow64"),
    ("sec-ch-ua-form-factors", "ch-ua-form-factors"),
    ("sec-ch-prefers-color-scheme", "ch-prefers-color-scheme"),
    ("sec-ch-prefers-reduced-motion", "ch-prefers-reduced-motion"),
    ("sec-ch-prefers-reduced-transparency", "ch-prefers-reduced-transparency"),
    ("sec-ch-device-memory", "ch-device-memory"),
    ("device-memory", "ch-device-memory"),
    ("sec-ch-dpr", "ch-dpr"),
    ("dpr", "ch-dpr"),
    ("sec-ch-viewport-width", "ch-viewport-width"),
    ("viewport-width", "ch-viewport-width"),
    ("sec-ch-viewport-height", "ch-viewport-height"),
    ("rtt", "ch-rtt"),
    ("downlink", "ch-downlink"),
    ("ect", "ch-ect"),
    ("sec-ch-width", "ch-width"),
    ("width", "ch-width"),
];
/// How many of them nobody has to ask for.
const FREE: usize = 3;

/// How the window looks: its width, height and scale, and whether it is dark.
static WINDOW: Mutex<(f32, f32, f32, bool)> = Mutex::new((1280.0, 720.0, 1.0, false));

/// Remembers how a window looks, for what is loaded into it.
pub(crate) fn note_window(v: &Viewport) {
    *WINDOW.lock().unwrap_or_else(|e| e.into_inner()) = (v.width, v.height, v.scale, v.dark);
}

fn value(name: &str, (width, height, scale, dark): (f32, f32, f32, bool)) -> Option<String> {
    let version = rustium_net::USER_AGENT.rsplit_once("Rustium/").map_or("1", |v| v.1);
    let major = version.split('.').next().unwrap_or(version);
    Some(match name {
        "sec-ch-ua" => format!("\"Rustium\";v=\"{major}\", \"Not(A:Brand\";v=\"99\""),
        "sec-ch-ua-full-version-list" => format!("\"Rustium\";v=\"{version}\", \"Not(A:Brand\";v=\"99.0.0.0\""),
        "sec-ch-ua-full-version" => format!("\"{version}\""),
        "sec-ch-ua-mobile" | "sec-ch-ua-wow64" => "?0".into(),
        "sec-ch-ua-platform" => "\"Windows\"".into(),
        "sec-ch-ua-arch" => "\"x86\"".into(),
        "sec-ch-ua-bitness" => "\"64\"".into(),
        "sec-ch-ua-model" => "\"\"".into(),
        "sec-ch-ua-platform-version" => "\"10.0.0\"".into(),
        "sec-ch-ua-form-factors" => "\"Desktop\"".into(),
        "sec-ch-prefers-color-scheme" => if dark { "\"dark\"" } else { "\"light\"" }.into(),
        "sec-ch-prefers-reduced-motion" | "sec-ch-prefers-reduced-transparency" => "\"no-preference\"".into(),
        "sec-ch-device-memory" | "device-memory" => "8".into(),
        "sec-ch-dpr" | "dpr" => scale.to_string(),
        "sec-ch-viewport-width" | "viewport-width" => width.ceil().to_string(),
        "sec-ch-viewport-height" => height.ceil().to_string(),
        "rtt" => "50".into(),
        "downlink" => "10".into(),
        "ect" => "4g".into(),
        // Only pictures have one.
        _ => return None,
    })
}

/// The hints that `Accept-CH` names.
pub(crate) fn named(list: &str) -> Vec<&'static str> {
    let l = rustium_net::hint_names(list);
    HINTS.iter().map(|h| h.0).filter(|h| l.iter().any(|n| n == h)).collect()
}

/// What a new page may be told, if its site has asked for it before.
pub(crate) fn for_window() -> Vec<Hint> {
    let w = *WINDOW.lock().unwrap_or_else(|e| e.into_inner());
    HINTS.iter().filter_map(|h| Some((h.0.to_string(), value(h.0, w)?, Vec::new()))).collect()
}

impl Core {
    /// What the requests of the page say, and to which origins. `list` has the
    /// ones that a feature is there for.
    pub(crate) fn hints(&self, list: impl Fn(&str) -> Vec<String>) -> Vec<Hint> {
        let v = self.viewport();
        let window = (v.width, v.height, v.scale, v.dark);
        let mut out = Vec::new();
        for (i, (name, feature)) in HINTS.iter().enumerate() {
            let free = i < FREE;
            if !free && !self.rules.hints.contains(name) {
                continue;
            }
            let to = list(feature);
            // Without a word about these, everyone gets them.
            if if free { to.iter().any(|o| o == "*") } else { to.is_empty() } {
                continue;
            }
            out.extend(value(name, window).map(|v| (name.to_string(), v, to)));
        }
        out
    }
    /// The hints about the width of a picture.
    pub(crate) fn width_hints(&self, width: f32, list: impl Fn(&str) -> Vec<String>) -> Vec<Hint> {
        let width = (width * self.viewport().scale).ceil().max(0.0).to_string();
        let own = HINTS.iter().filter(|h| h.1 == "ch-width" && self.rules.hints.contains(&h.0));
        own.map(|h| (h.0.to_string(), width.clone(), list(h.1))).collect()
    }
    /// `<meta http-equiv=accept-ch>` and `delegate-ch`, which also says who
    /// else gets them.
    pub(crate) fn read_hints(&mut self, how: &str, content: &str) {
        if !self.around.is_empty() || !self.is_secure() {
            return;
        }
        let mut add = |n: &'static str| {
            if !self.rules.hints.contains(&n) {
                self.rules.hints.push(n);
            }
        };
        if how.eq_ignore_ascii_case("accept-ch") {
            named(content).into_iter().for_each(add);
            return;
        }
        for part in content.split(';') {
            let mut words = part.split_ascii_whitespace();
            let Some(name) = words.next().map(str::to_ascii_lowercase) else { continue };
            let Some((name, feature)) = HINTS.iter().find(|h| h.0 == name) else { continue };
            add(name);
            self.rules.features.delegate(feature, words);
        }
    }
}
