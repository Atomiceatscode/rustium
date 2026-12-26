//! Things of the computer that pages may use: its battery, gamepads, voices,
//! clipboard, place, and notes in the corner of the screen. Without a window
//! of our own (see `is_silent`) nothing is shown, heard or shared with other
//! programs.

use crate::is_silent;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(windows)]
#[path = "desk_windows.rs"]
mod system;
#[path = "desk_far.rs"]
mod far;
pub use far::Server;
pub(crate) use far::or_ask;
#[cfg(not(windows))]
#[path = "desk_nowhere.rs"]
mod system;

/// How full the battery is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Battery {
    pub charging: bool,
    pub level: f64,
    /// Seconds until it is empty, if known.
    pub left: Option<f64>,
}
pub fn battery() -> Option<Battery> {
    system::battery()
}

/// What is pressed on a gamepad, in the order of the standard mapping.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pad {
    pub buttons: [f32; 17],
    pub axes: [f32; 4],
}
pub fn pads() -> [Option<Pad>; 4] {
    if is_silent() { [None; 4] } else { or_ask("desk pads", &(), [None; 4], system::pads) }
}
pub fn rumble(pad: u32, strong: f32, weak: f32) {
    if !is_silent() {
        or_ask("desk rumble", &(pad, strong, weak), (), || system::rumble(pad, strong, weak));
    }
}

/// Keeps the screen on for as long as somebody wants that.
pub fn keep_awake(on: bool) {
    static WANTED: AtomicU32 = AtomicU32::new(0);
    let before = if on { WANTED.fetch_add(1, Ordering::Relaxed) } else { WANTED.fetch_sub(1, Ordering::Relaxed) };
    if !is_silent() && before == if on { 0 } else { 1 } {
        system::keep_awake(on);
    }
}

/// Milliseconds since the user has last touched anything, and whether the
/// screen is locked.
pub fn idle() -> (f64, bool) {
    if is_silent() { system::idle() } else { or_ask("desk idle", &(), (0.0, false), system::idle) }
}
/// What a key writes, by the place it has on the keyboard.
pub fn key_at(scan: u32) -> Option<char> {
    system::key_at(scan)
}

/// A voice of the system: its number, name and language.
#[derive(Clone, Debug)]
pub struct Voice {
    pub id: String,
    pub name: String,
    pub lang: String,
}
pub fn voices() -> Vec<Voice> {
    if is_silent() { system::voices() } else { or_ask("desk voices", &(), Vec::new(), system::voices) }
}
#[derive(Clone, Debug, Default)]
pub struct Speech {
    pub text: String,
    pub voice: String,
    /// All from -10 to 10, 0 being normal.
    pub rate: i32,
    pub pitch: i32,
    /// From 0 to 100.
    pub volume: u16,
}
/// What is said to somebody who speaks, and what they tell.
#[derive(Default)]
pub struct Talk {
    pub pause: AtomicBool,
    pub stop: AtomicBool,
    pub news: Mutex<Vec<Said>>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Said {
    Start,
    /// Where in the text a word starts, and how long it is.
    Word(u32, u32),
    End,
    Failed,
}
/// Says something, in this thread. Silently that takes a moment per word.
pub fn speak(what: &Speech, talk: &Talk, tell: &dyn Fn()) {
    let say = |s: Said| {
        talk.news.lock().unwrap_or_else(|e| e.into_inner()).push(s);
        tell();
    };
    if !is_silent() {
        return far::speak(what, talk, &say);
    }
    let wait = || {
        std::thread::sleep(std::time::Duration::from_millis(20));
        while talk.pause.load(Ordering::Relaxed) && !talk.stop.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        !talk.stop.load(Ordering::Relaxed)
    };
    if !wait() {
        return;
    }
    say(Said::Start);
    let (mut at, mut start) = (0, None);
    for c in what.text.chars().chain([' ']) {
        match (c.is_alphanumeric() || c == '\'', start) {
            (true, None) => start = Some(at),
            (false, Some(s)) => {
                say(Said::Word(s, at - s));
                start = None;
                if !wait() {
                    return;
                }
            }
            _ => {}
        }
        at += c.len_utf16() as u32;
    }
    say(Said::End);
}

/// Where the computer is: latitude, longitude, how exact, then altitude, how
/// exact that is, heading and speed where they are known.
pub type Place = [Option<f64>; 7];
static PRETENDED: Mutex<Option<Result<Place, bool>>> = Mutex::new(None);
/// Has all think that the computer is somewhere, or that it cannot be found.
pub fn pretend_place(p: Option<Result<Place, bool>>) {
    *PRETENDED.lock().unwrap_or_else(|e| e.into_inner()) = p;
}
/// Asks the system for that. `Err(true)` if it does not allow it.
pub fn locate(exact: bool) -> Result<Place, bool> {
    if let Some(p) = *PRETENDED.lock().unwrap_or_else(|e| e.into_inner()) {
        return p;
    }
    if is_silent() { Err(false) } else { or_ask("desk locate", &exact, Err(false), || system::locate(exact)) }
}

/// What has happened to a note.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Noted {
    Shown,
    Clicked,
    Closed,
}
#[derive(Default)]
pub struct Note {
    pub gone: AtomicBool,
    pub news: Mutex<Vec<Noted>>,
}
/// Shows a note in the corner of the screen until it is gone. Blocks.
pub fn note(title: &str, body: &str, note: &Arc<Note>, tell: &dyn Fn()) {
    let say = |n: Noted| {
        note.news.lock().unwrap_or_else(|e| e.into_inner()).push(n);
        tell();
    };
    if !is_silent() {
        return far::note(title, body, &note.gone, &say);
    }
    say(Noted::Shown);
    while !note.gone.load(Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    say(Noted::Closed);
}

/// What is on the clipboard: MIME types and bytes. Text is UTF-8.
pub type Clip = Vec<(String, Vec<u8>)>;
static OWN: Mutex<Clip> = Mutex::new(Vec::new());
pub fn clip() -> Clip {
    if is_silent() { OWN.lock().unwrap_or_else(|e| e.into_inner()).clone() } else { or_ask("desk clip", &(), None, system::clip).unwrap_or_default() }
}
pub fn set_clip(c: Clip) -> bool {
    if is_silent() {
        *OWN.lock().unwrap_or_else(|e| e.into_inner()) = c;
        return true;
    }
    or_ask("desk set clip", &c, false, || system::set_clip(&c).is_some())
}

/// Things that tests have us take for real, by name: what a sensor tells or
/// how busy the processor is, as JSON.
static MADE_UP: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
pub fn pretend(name: &str, what: Option<String>) {
    let mut l = MADE_UP.lock().unwrap_or_else(|e| e.into_inner());
    l.retain(|(n, _)| n != name);
    l.extend(what.map(|w| (name.to_string(), w)));
}
pub fn pretended(name: &str) -> Option<String> {
    let l = MADE_UP.lock().unwrap_or_else(|e| e.into_inner());
    l.iter().find(|(n, _)| n == name).map(|(_, w)| w.clone())
}

/// How busy the processors have been since this was last asked, from 0 to 1.
pub fn load() -> f64 {
    static LAST: Mutex<(u64, u64, f64)> = Mutex::new((0, 0, 0.0));
    let (idle, all) = system::times();
    let mut l = LAST.lock().unwrap_or_else(|e| e.into_inner());
    // Too short a time says nothing.
    if all.saturating_sub(l.1) > 1_000_000 {
        *l = (idle, all, 1.0 - idle.saturating_sub(l.0) as f64 / (all - l.1) as f64);
    }
    l.2
}

/// A screen, in the pixels that it has: all of it and what is free of bars,
/// each as left, top, width and height.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    pub name: String,
    pub all: [i32; 4],
    pub free: [i32; 4],
    pub scale: f64,
    pub first: bool,
}
pub fn screens() -> Vec<Screen> {
    if is_silent() { Vec::new() } else { or_ask("desk screens", &(), Vec::new(), system::screens) }
}
/// Lets the user pick a pixel anywhere on the screen. Blocks. `None` if they
/// would rather not, or once `stop` is set.
pub fn pixel(stop: &AtomicBool) -> Option<[u8; 3]> {
    if is_silent() {
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        return None;
    }
    far::pixel(stop)
}

/// What the user is asked to pick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pick {
    File,
    Files,
    Folder,
    /// A file to write to, which need not be there.
    Save,
}
#[derive(Clone, Debug)]
pub struct Choice {
    pub what: Pick,
    /// Names of kinds of files with the endings that they have, like `.txt`.
    pub kinds: Vec<(String, Vec<String>)>,
    /// Whether files of other kinds may be picked as well.
    pub all: bool,
    /// The name that is proposed.
    pub name: String,
    pub start: Option<PathBuf>,
}
static PICKED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
/// Has the next question about files answered with these.
pub fn pretend_picked(l: Vec<PathBuf>) {
    *PICKED.lock().unwrap_or_else(|e| e.into_inner()) = l;
}
/// Lets the user pick files. Blocks. Gives nothing if they would rather not.
pub fn pick(c: &Choice) -> Vec<PathBuf> {
    let l = std::mem::take(&mut *PICKED.lock().unwrap_or_else(|e| e.into_inner()));
    if !l.is_empty() || is_silent() { l } else { or_ask("desk pick", c, Vec::new(), || system::pick(c).unwrap_or_default()) }
}
/// Lets the user pick a colour. Blocks.
pub fn colour(now: [u8; 3]) -> Option<[u8; 3]> {
    if is_silent() { None } else { or_ask("desk colour", &now, None, || system::colour(now)) }
}
