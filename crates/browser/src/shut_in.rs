//! Running pages in a process of their own that may do next to nothing. This
//! side starts it and does things for it, as far as pages may have them.

use crate::{window, Options};
use rustium_gate::{unpack, Gate, Started};
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// The argument that tells the process where it can ask.
pub const FLAG: &str = "shut-in";

#[derive(Default)]
struct Servant {
    net: rustium_net::Server,
    rtc: rustium_engine::Network,
    desk: rustium_engine::desk::Server,
    /// Where the picture of the page goes.
    picture: Option<String>,
}
impl Servant {
    fn handle(&self, g: &Arc<Gate>, topic: &str, body: &[u8]) -> Option<Vec<u8>> {
        match topic.split_once(' ')?.0 {
            "net" => self.net.handle(g, topic, body),
            "rtc" => self.rtc.handle(g, topic, body),
            "desk" => self.desk.handle(g, topic, body),
            "disk" => rustium_gate::disk::handle(g, topic, body),
            "picture" => {
                let r = std::fs::write(self.picture.as_ref()?, unpack::<Vec<u8>>(body)?);
                Some(rustium_gate::pack(&r.map_err(|e| e.to_string())))
            }
            _ => None,
        }
    }
}

/// The arguments of such a process, for the same pages. It cannot see whether
/// something is the name of a file.
fn arguments(o: &Options) -> Vec<String> {
    let flags = std::env::args().skip(1).filter(|a| a.starts_with("--"));
    flags.chain(o.urls.iter().map(|u| u.to_string())).collect()
}
fn servant(o: &Options) -> Servant {
    let s = Servant { picture: o.screenshot.clone(), ..Default::default() };
    s.net.files.store(o.urls.iter().any(|u| u.scheme == "file"), Ordering::Relaxed);
    s
}
fn start(o: &Options) -> Result<Started, String> {
    let e = |e| format!("pages cannot be shut in (--no-sandbox would run them without that): {e}");
    rustium_gate::start(&arguments(o), FLAG).map_err(e)
}

/// Runs a page without a window in such a process, and returns how it ended.
pub fn headless(o: &Options) -> Result<u32, String> {
    let child = start(o)?;
    rustium_engine::silence();
    let s = servant(o);
    let (from, to) = child.ways().map_err(|e| e.to_string())?;
    let _gate = Gate::new(from, to, move |g, topic, body| s.handle(g, topic, body), || {});
    Ok(child.wait())
}
/// Opens a window for pages in such a process.
pub fn windowed(o: &Options) -> Result<(), String> {
    window::run(o, |bell| {
        let child = start(o)?;
        let mut s = servant(o);
        s.net.ask = Some(Box::new(|url| rustium_engine::ask(&format!("Open this file of yours, and those that it links to?\n\n{url}"))));
        let (from, to) = child.ways().map_err(|e| e.to_string())?;
        let end = bell.clone();
        let gate = Gate::new(from, to, move |g, topic, body| match topic.starts_with("window ") {
            true => bell.handle(topic, body),
            false => s.handle(g, topic, body),
        }, move || end.end());
        Ok((gate, child))
    })
}

/// Has this process ask another one, as the argument for it says.
pub fn enter(ways: &str) -> bool {
    let Some((from, to)) = rustium_gate::joined(ways) else { return false };
    // Without the other process there is nothing left to do.
    rustium_gate::enter(Gate::new(from, to, |_, _, _| None, || std::process::exit(1)));
    true
}
