//! Saving what sites have told this client for the next time: cookies, and
//! that they want to be asked over safe connections only. Windows encrypts it
//! so that others who can read the file learn nothing.

use crate::{lock, Client};
use rustium_gate::keep::{replace, seal};
use rustium_gate::{pack, unpack};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// Cookies, and hosts with what is known of them.
type Saved = (Vec<u8>, Vec<(String, (SystemTime, bool))>);

impl Client {
    /// Takes what is in a file, and writes there what changes from now on.
    pub fn keep_in(self: &Arc<Self>, file: &Path) {
        if self.saved.set(file.to_path_buf()).is_err() {
            return;
        }
        let old = std::fs::read(file).ok().and_then(|b| seal(&b, true)).and_then(|b| unpack::<Saved>(&b));
        if let Some((cookies, hosts)) = old {
            lock(&self.cookies).load(&cookies);
            let now = SystemTime::now();
            lock(&self.hsts).0.extend(hosts.into_iter().filter(|h| h.1 .0 > now));
        }
        let me = Arc::downgrade(self);
        let work = move || {
            while let Some(c) = { std::thread::sleep(Duration::from_secs(3)); me.upgrade() } {
                c.save();
            }
        };
        let _ = std::thread::Builder::new().name("cookies".into()).spawn(work);
    }
    /// Keeps the cache in a directory from now on.
    pub fn cache_in(&self, dir: &Path) {
        lock(&self.cache).open(dir);
    }
    /// Writes all of the cache, before the end.
    pub fn save_cache(&self) {
        let done = lock(&self.cache).flush();
        if let Some(d) = done {
            let _ = d.recv_timeout(Duration::from_secs(3));
        }
    }
    /// Writes what is new, if there is something.
    pub fn save(&self) {
        let Some(file) = self.saved.get() else { return };
        // Nobody else may write in between.
        let mut jar = lock(&self.cookies);
        if !jar.changed {
            return;
        }
        let hosts = lock(&self.hsts).0.iter().map(|(k, v)| (k.clone(), *v)).collect();
        let all: Saved = (jar.save(), hosts);
        if let Some(b) = seal(&pack(&all), false) {
            let _ = replace(file, &b);
        }
    }
}
