//! Running pages in a process of their own that may do next to nothing. This
//! side starts it and does things for it, as far as pages may have them.

use crate::ui::{Side, Starter};
use crate::{view, Options};
use rustium_gate::{keep, unpack, Gate, Started};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// The argument that tells the process where it can ask.
pub const FLAG: &str = "shut-in";

#[derive(Default)]
struct Servant {
    net: rustium_net::Server,
    rtc: rustium_engine::Network,
    desk: rustium_engine::desk::Server,
    /// What the site stores.
    keep: keep::Keeper,
    /// Where the picture of the page goes.
    picture: Option<String>,
    /// Who hears what pages say.
    view: Option<Box<dyn Fn(Option<view::Say>) + Send + Sync>>,
}
impl Servant {
    fn handle(&self, g: &Arc<Gate>, topic: &str, body: &[u8]) -> Option<Vec<u8>> {
        match topic.split_once(' ').map_or(topic, |t| t.0) {
            view::TOPIC => {
                (self.view.as_ref()?)(Some(unpack(body)?));
                None
            }
            "net" => self.net.handle(g, topic, body),
            "rtc" => self.rtc.handle(g, topic, body),
            "desk" => self.desk.handle(g, topic, body),
            "keep" => self.keep.handle(topic, body),
            "disk" => rustium_gate::disk::handle(g, topic, body),
            "picture" => {
                let r = std::fs::write(self.picture.as_ref()?, unpack::<Vec<u8>>(body)?);
                Some(rustium_gate::pack(&r.map_err(|e| e.to_string())))
            }
            // A box must not keep the browser from its work.
            "window" => Some(rustium_gate::pack(&crate::dialogs::show(&unpack::<crate::dialogs::Asked>(body)?.told()))),
            _ => None,
        }
    }
}

/// The arguments of such a process, for the same pages. It cannot see whether
/// something is the name of a file.
fn arguments(urls: &[rustium_url::Url]) -> Vec<String> {
    let flags = std::env::args().skip(1).filter(|a| a.starts_with("--"));
    flags.chain(urls.iter().map(|u| u.to_string())).collect()
}
fn servant(o: &Options) -> Servant {
    let s = Servant { picture: o.screenshot.clone(), ..Default::default() };
    s.net.files.store(o.urls.iter().any(|u| u.scheme == "file"), Ordering::Relaxed);
    s
}
fn start(urls: &[rustium_url::Url]) -> Result<Started, String> {
    let e = |e| format!("pages cannot be shut in (--no-sandbox would run them without that): {e}");
    rustium_gate::start(&arguments(urls), FLAG).map_err(e)
}

/// Runs a page without a window in such a process, and returns how it ended.
pub fn headless(o: &Options) -> Result<u32, String> {
    let child = start(&o.urls)?;
    rustium_engine::silence();
    let s = servant(o);
    let (from, to) = child.ways().map_err(|e| e.to_string())?;
    let _gate = Gate::new(from, to, move |g, topic, body| s.handle(g, topic, body), || {});
    Ok(child.wait())
}
/// Starts such processes for the pages in a window.
pub fn starter(client: Arc<rustium_net::Client>, profile: Option<PathBuf>) -> Starter {
    Box::new(move |say| {
        let child = Arc::new(start(&[])?);
        let mut s = Servant { view: Some(say), ..Default::default() };
        s.net.client = client.clone();
        s.net.ask = Some(Box::new(|url| rustium_engine::ask(&format!("Open this file of yours, and those that it links to?\n\n{url}"))));
        let (from, to) = child.ways().map_err(|e| e.to_string())?;
        let s = Arc::new(s);
        let (open, ended, kept, profile) = (s.clone(), s.clone(), s.clone(), profile.clone());
        let keep = move |site: &str| if let Some(p) = &profile {
            // Nobody comes back to a page that has no address.
            if site != "data:" {
                kept.keep.open(&p.join("Sites").join(keep::short(site)));
            }
        };
        let end = move || if let Some(v) = &ended.view { v(None) };
        let gate = Gate::new(from, to, move |g, topic, body| s.handle(g, topic, body), end);
        Ok(Side { gate, open: Box::new(move || open.net.files.store(true, Ordering::Relaxed)), keep: Box::new(keep), kept: Box::new(child) })
    })
}

/// Has this process ask another one, as the argument for it says.
pub fn enter(ways: &str) -> bool {
    let Some((from, to)) = rustium_gate::joined(ways) else { return false };
    // Without the other process there is nothing left to do.
    rustium_gate::enter(Gate::new(from, to, |_, _, _| None, || std::process::exit(1)));
    true
}
