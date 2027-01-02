//! The Rustium browser: a window with tabs, and a headless mode whose flags
//! match Chromium's.

// Release builds open without a console window behind the browser.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod dialogs;
mod downloads;
mod headless;
mod profile;
#[cfg(windows)]
mod shut_in;
mod ui;
mod view;
mod window;
#[cfg(feature = "heap")]
mod heap;

use rustium_gate::Gate;
use rustium_url::Url;
use std::alloc::{GlobalAlloc, Layout};
use std::sync::Arc;
use std::process::ExitCode;

/// Pages are made of a great many small pieces, which the system's allocator
/// is slow with.
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;
struct Allocator;
/// Every block is aligned to 8 bytes, and to 16 if it is at least as large,
/// so only rare ones need the slower functions for more.
fn is_plain(layout: &Layout) -> bool {
    layout.align() <= 8 || layout.align() <= 16 && layout.size() >= 16
}
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = if is_plain(&layout) { mi_malloc(layout.size()) } else { mimalloc::MiMalloc.alloc(layout) };
        #[cfg(feature = "heap")]
        heap::taken(p, layout.size());
        p
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = if is_plain(&layout) { mi_zalloc(layout.size()) } else { mimalloc::MiMalloc.alloc_zeroed(layout) };
        #[cfg(feature = "heap")]
        heap::taken(p, layout.size());
        p
    }
    unsafe fn dealloc(&self, block: *mut u8, _: Layout) {
        #[cfg(feature = "heap")]
        heap::given(block);
        mi_free(block)
    }
    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        #[cfg(feature = "heap")]
        heap::given(block);
        let p = if is_plain(&layout) && (layout.align() <= 8 || size >= 16) { mi_realloc(block, size) } else { mimalloc::MiMalloc.realloc(block, layout, size) };
        #[cfg(feature = "heap")]
        heap::taken(p, size);
        p
    }
}
extern "C" {
    fn mi_malloc(size: usize) -> *mut u8;
    fn mi_zalloc(size: usize) -> *mut u8;
    fn mi_realloc(block: *mut u8, size: usize) -> *mut u8;
    fn mi_free(block: *mut u8);
    fn mi_option_set(option: std::ffi::c_int, value: std::ffi::c_long);
    fn mi_collect(force: bool);
}
/// Has threads that use little memory, such as workers, reserve little.
fn tune_allocator() {
    const EAGER_COMMIT: std::ffi::c_int = 3;
    const ARENA_EAGER_COMMIT: std::ffi::c_int = 4;
    const EAGER_COMMIT_DELAY: std::ffi::c_int = 14;
    const PURGE_DELAY: std::ffi::c_int = 15;
    const ARENA_PURGE_MULT: std::ffi::c_int = 24;
    const PAGE_COMMIT_ON_DEMAND: std::ffi::c_int = 40;
    // SAFETY: the allocator lets these change at any time.
    unsafe {
        mi_option_set(EAGER_COMMIT_DELAY, 4);
        // Memory is only taken from the system once it is needed, and soon given back.
        mi_option_set(EAGER_COMMIT, 0);
        mi_option_set(ARENA_EAGER_COMMIT, 0);
        mi_option_set(PURGE_DELAY, 25);
        mi_option_set(ARENA_PURGE_MULT, 2);
        mi_option_set(PAGE_COMMIT_ON_DEMAND, 1);
    }
    // SAFETY: only looks through what this thread has freed.
    rustium_engine::tidy_with(|| unsafe { mi_collect(true) });
}

const HELP: &str = "\
Usage: rustium [options] [url...]

Without --headless, opens a window with each URL in a tab.

Options:
  --headless                    Run without a window
  --screenshot[=FILE]           Save a PNG of the page (default screenshot.png)
  --dump-dom                    Print the parsed document as HTML
  --dump-layout                 Print the position and size of every element
  --window-size=W,H             Window size in CSS pixels (default 800,600)
  --force-device-scale-factor=N Device pixels per CSS pixel
  --force-dark-mode             Prefer dark colour schemes
  --hide-scrollbars             Do not draw scroll bars
  --timeout=MS                  Longest time to wait for a page (default 30000)
  --enable-logging              Print the page's console messages
  --disable-javascript          Do not run scripts
  --evaluate=CODE               Run a script in the loaded page, print the result
  --input-from-console          Let the page play a user: see `Script` in headless.rs
  --use-fake-device-for-media-stream  Pretend that there are a camera and a microphone
  --use-fake-ui-for-media-stream  Let pages use them without asking
  --host-resolver-rules=RULES   Look for hosts elsewhere, as with MAP *.test 127.0.0.1
  --until-console=TEXT          Stop once the page logs a message starting so
  --reftest                     Wait while the root element has the class reftest-wait
  --full-page                   Make the screenshot as tall as the page
  --user-data-dir=PATH          Where to keep cookies and what sites store
  --incognito                   Keep nothing
  --no-sandbox                  Run pages in this process, which can do everything
  --version                     Print the version
  --help                        Print this text
";

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub headless: bool,
    pub screenshot: Option<String>,
    pub dump_dom: bool,
    pub dump_layout: bool,
    pub size: Option<(f32, f32)>,
    pub scale: Option<f32>,
    pub dark: bool,
    pub hide_scrollbars: bool,
    pub timeout_ms: u64,
    pub full_page: bool,
    pub reftest: bool,
    pub logging: bool,
    pub scripting: bool,
    pub evaluate: Vec<String>,
    pub until_console: Option<String>,
    pub input_from_console: bool,
    pub fake_devices: bool,
    pub fake_consent: bool,
    /// Pages run in this process, which can do everything.
    pub open: bool,
    pub incognito: bool,
    pub profile: Option<std::path::PathBuf>,
    pub urls: Vec<Url>,
}

enum Command {
    Run(Options),
    Print(String),
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut o = Options {
        headless: false,
        screenshot: None,
        dump_dom: false,
        dump_layout: false,
        size: None,
        scale: None,
        dark: false,
        hide_scrollbars: false,
        timeout_ms: 30_000,
        full_page: false,
        reftest: false,
        logging: false,
        scripting: true,
        evaluate: Vec::new(),
        until_console: None,
        input_from_console: false,
        fake_devices: false,
        fake_consent: false,
        open: false,
        incognito: false,
        profile: None,
        urls: Vec::new(),
    };
    for a in args {
        let Some(flag) = a.strip_prefix("--") else {
            o.urls.push(parse_location(&a).ok_or_else(|| format!("invalid URL: {a}"))?);
            continue;
        };
        let (name, value) = match flag.split_once('=') {
            Some((n, v)) => (n, Some(v)),
            None => (flag, None),
        };
        let bad = || format!("invalid value for --{name}");
        match name {
            "headless" => o.headless = true,
            "screenshot" => o.screenshot = Some(value.unwrap_or("screenshot.png").to_string()),
            "dump-dom" => o.dump_dom = true,
            "dump-layout" => o.dump_layout = true,
            "window-size" => {
                let (w, h) = value.and_then(|v| v.split_once(',')).ok_or_else(bad)?;
                let parse = |v: &str| v.trim().parse::<f32>().ok().filter(|v| (1.0..=16384.0).contains(v));
                o.size = Some((parse(w).ok_or_else(bad)?, parse(h).ok_or_else(bad)?));
            }
            "force-device-scale-factor" => {
                let k = value.and_then(|v| v.parse::<f32>().ok()).filter(|k| (0.25..=8.0).contains(k));
                o.scale = Some(k.ok_or_else(bad)?);
            }
            "timeout" => o.timeout_ms = value.and_then(|v| v.parse().ok()).ok_or_else(bad)?,
            "force-dark-mode" => o.dark = true,
            "hide-scrollbars" => o.hide_scrollbars = true,
            "reftest" => o.reftest = true,
            "full-page" => o.full_page = true,
            "enable-logging" => o.logging = true,
            "disable-javascript" => o.scripting = false,
            "evaluate" => o.evaluate.push(value.ok_or_else(bad)?.to_string()),
            "input-from-console" => o.input_from_console = true,
            "use-fake-device-for-media-stream" => o.fake_devices = true,
            "use-fake-ui-for-media-stream" => o.fake_consent = true,
            "host-resolver-rules" => rustium_net::map_hosts(value.ok_or_else(bad)?),
            "incognito" => o.incognito = true,
            "user-data-dir" => o.profile = Some(std::path::absolute(value.ok_or_else(bad)?).map_err(|_| bad())?),
            "no-sandbox" => o.open = true,
            #[cfg(windows)]
            shut_in::FLAG => o.open = shut_in::enter(value.unwrap_or("")),
            "until-console" => o.until_console = Some(value.ok_or_else(bad)?.to_string()),
            "version" => return Ok(Command::Print(format!("Rustium {}\n", env!("CARGO_PKG_VERSION")))),
            "help" => return Ok(Command::Print(HELP.into())),
            // Chromium ignores switches it does not know; saying so is kinder.
            _ => eprintln!("rustium: ignoring unknown option --{name}"),
        }
    }
    if o.headless && o.urls.is_empty() {
        return Err("--headless needs a URL".into());
    }
    Ok(Command::Run(o))
}

/// Interprets a command-line argument or address bar entry as a URL.
pub fn parse_location(input: &str) -> Option<Url> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    let b = s.as_bytes();
    let has_drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    if has_drive || (!s.contains(':') && std::path::Path::new(s).exists()) {
        let path = std::path::absolute(s).ok()?;
        let path = path.to_string_lossy().replace('\\', "/");
        let path = rustium_url::percent_encode(&path, |c| matches!(c, '%' | '?' | '#') || !(' '..='~').contains(&c));
        return Url::parse(&format!("file:///{}", path.trim_start_matches('/'))).ok();
    }
    let known = ["about:", "data:", "file:", "http:", "https:"];
    if known.iter().any(|k| s.get(..k.len()).is_some_and(|p| p.eq_ignore_ascii_case(k))) {
        return Url::parse(s).ok();
    }
    let host = s.split(['/', '?', '#']).next().unwrap_or("");
    let name = host.split(':').next().unwrap_or("");
    let local = name.eq_ignore_ascii_case("localhost") || name.parse::<std::net::Ipv4Addr>().is_ok();
    let looks_like_host = !s.contains(char::is_whitespace) && (local || (name.contains('.') && !name.ends_with('.')));
    let scheme = if local { "http" } else { "https" };
    looks_like_host.then(|| Url::parse(&format!("{scheme}://{s}")).ok()).flatten()
}

fn main() -> ExitCode {
    tune_allocator();
    #[cfg(feature = "heap")]
    heap::start();
    attach_console();
    let options = match parse_args(std::env::args().skip(1)) {
        Ok(Command::Run(o)) => o,
        Ok(Command::Print(s)) => {
            print!("{s}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("rustium: {e}");
            return ExitCode::from(2);
        }
    };
    #[cfg(windows)]
    if !options.open {
        if options.headless {
            match shut_in::headless(&options) {
                Ok(code) => {
                    if code > 255 {
                        eprintln!("[error] the page's process ended with {code:#x}");
                    }
                    return ExitCode::from(code.min(255) as u8);
                }
                Err(e) => eprintln!("rustium: pages run without a sandbox: {e}"),
            }
        } else {
            // Pages have cookies and connections in common.
            let client = Arc::new(rustium_net::Client::new());
            let profile = profile::open(&options);
            if let Some(p) = &profile {
                client.keep_in(&p.dir.join("Cookies"));
                client.cache_in(&p.dir.join("Cache"));
            }
            let (o, s) = (options.clone(), shut_in::starter(client.clone(), profile.as_ref().map(|p| p.dir.clone())));
            let r = window::run(&options, move |bell| ui::start(o, bell, s, false));
            client.save();
            client.save_cache();
            return done(r);
        }
    }
    rustium_layout::look_for_fonts();
    rustium_engine::pretend(options.fake_devices, options.fake_consent);
    let result = if options.headless {
        // Layout recurses to the depth of the page.
        let t = std::thread::Builder::new().stack_size(256 << 20).spawn(move || headless::run(&options));
        match t.map(|t| t.join()) {
            Ok(Ok(r)) => r,
            _ => Err("the page crashed the engine".to_string()),
        }
    } else {
        windowed(options)
    };
    done(result)
}

/// Runs pages for the process that started this one, or, if this is the first
/// one, opens the window and has them on another thread.
fn windowed(options: Options) -> Result<(), String> {
    let pages = |o: &Options, g: Arc<Gate>| {
        let (scripting, logging) = (o.scripting, o.logging);
        // Layout recurses to the depth of the page.
        let t = std::thread::Builder::new().stack_size(256 << 20).spawn(move || view::run(scripting, logging, g));
        t.map_err(|e| e.to_string())
    };
    if let Some(g) = rustium_gate::gate() {
        return pages(&options, g.clone())?.join().map_err(|_| "the page crashed the engine".to_string());
    }
    let (own, first) = (options.clone(), options.clone());
    let starter: ui::Starter = Box::new(move |say| {
        let ((a, b), (c, d)) = (std::io::pipe().map_err(|e| e.to_string())?, std::io::pipe().map_err(|e| e.to_string())?);
        let say = Arc::new(say);
        let end = say.clone();
        let near = Gate::new(a, d, move |_, topic, body| {
            if topic == view::TOPIC {
                say(Some(rustium_gate::unpack(body)?));
                return None;
            }
            Some(rustium_gate::pack(&dialogs::show(&rustium_gate::unpack::<dialogs::Asked>(body)?.told())))
        }, || {});
        let t = pages(&own, Gate::new(c, b, |_, _, _| None, || {}))?;
        std::thread::spawn(move || {
            let _ = t.join();
            end(None);
        });
        Ok(ui::Side { gate: near, open: Box::new(|| {}), keep: Box::new(|_| {}), kept: Box::new(()) })
    });
    window::run(&options, move |bell| ui::start(first, bell, starter, true))
}

fn done(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rustium: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Release builds are windowed programs, which start without a console.
/// Joining the parent's makes command-line output visible.
#[cfg(all(windows, not(debug_assertions)))]
fn attach_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process: u32) -> i32;
    }
    const PARENT: u32 = u32::MAX;
    // SAFETY: the function takes a plain integer and only affects this
    // process. Failure means there is no console to join, which is fine.
    unsafe { AttachConsole(PARENT) };
}
#[cfg(not(all(windows, not(debug_assertions))))]
fn attach_console() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locations() {
        let p = |s: &str| parse_location(s).map(|u| u.to_string());
        assert_eq!(p("example.com/a b").as_deref(), None);
        assert_eq!(p("example.com/a?b").as_deref(), Some("https://example.com/a?b"));
        assert_eq!(p("localhost:8080").as_deref(), Some("http://localhost:8080/"));
        assert_eq!(p("HTTP://x.y").as_deref(), Some("http://x.y/"));
        assert_eq!(p("about:blank").as_deref(), Some("about:blank"));
        assert_eq!(p("rust borrow checker"), None);
        if cfg!(windows) {
            assert_eq!(p("C:\\a b\\100%.html").as_deref(), Some("file:///C:/a%20b/100%25.html"));
        }
    }

    #[test]
    fn arguments() {
        let run = |a: &[&str]| match parse_args(a.iter().map(|s| s.to_string())) {
            Ok(Command::Run(o)) => o,
            _ => panic!("expected options"),
        };
        let o = run(&["--headless=new", "--screenshot", "--window-size=1280,720", "https://a.b/"]);
        assert_eq!((o.headless, o.screenshot.as_deref(), o.size), (true, Some("screenshot.png"), Some((1280.0, 720.0))));
        assert!(parse_args(["--window-size=big".to_string()].into_iter()).is_err());
        assert!(parse_args(["--headless".to_string()].into_iter()).is_err());
    }
}
