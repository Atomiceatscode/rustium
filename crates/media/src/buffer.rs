//! The packets of one stream that are there to be played (Media Source
//! Extensions §3.5, "track buffers").

use crate::Packet;
use std::cell::RefCell;
use std::collections::BTreeMap;

/// Begin and end of what is there, in order and apart from each other.
pub type Ranges = Vec<(f64, f64)>;

#[derive(Default)]
pub struct Buffer {
    /// By the time of decoding in microseconds.
    packets: BTreeMap<i64, Kept>,
    /// Counts runs of packets that belong together.
    group: u64,
    pub bytes: usize,
    ranges: RefCell<Option<Ranges>>,
}
struct Kept {
    packet: Packet,
    group: u64,
}

fn micros(t: f64) -> i64 {
    (t * 1e6).round() as i64
}
/// How far times can be off from rounding.
const SLACK: f64 = 0.0005;
/// The same for one frame, which may be shorter than that.
fn slack(p: &Packet) -> f64 {
    if p.duration > 0.0 { SLACK.min(p.duration / 4.0) } else { SLACK }
}
/// Frames are shown at most this long after they are decoded.
const REORDER: f64 = 2.0;

impl Buffer {
    /// What comes from now on does not continue what came before.
    pub fn begin_group(&mut self) {
        self.group += 1;
    }

    /// Adds a packet, which replaces what was there at its time.
    pub fn insert(&mut self, p: Packet) {
        let slack = slack(&p);
        let end = p.pts + if p.duration > 0.0 { p.duration } else { 0.001 } - slack;
        let near = micros(p.pts - REORDER)..=micros(end);
        let old = self.packets.range(near).filter(|(_, k)| {
            k.group != self.group && k.packet.pts > p.pts - slack && k.packet.pts < end
        });
        let old: Vec<i64> = old.map(|(t, _)| *t).collect();
        for t in old {
            self.take(t);
            self.take_dependents(t, Some(self.group));
        }
        self.bytes += p.data.len();
        // Some files have several frames that are decoded at the same time.
        let mut at = micros(p.dts);
        while self.packets.get(&at).is_some_and(|k| k.group == self.group && (k.packet.pts - p.pts).abs() > slack) {
            at += 1;
        }
        if let Some(k) = self.packets.insert(at, Kept { group: self.group, packet: p }) {
            self.bytes -= k.packet.data.len();
        }
        self.ranges.replace(None);
    }

    fn take(&mut self, t: i64) {
        if let Some(k) = self.packets.remove(&t) {
            self.bytes -= k.packet.data.len();
            self.ranges.replace(None);
        }
    }
    /// Removes the packets that cannot be decoded without the one at `t`.
    fn take_dependents(&mut self, t: i64, except: Option<u64>) {
        let after = self.packets.range(t + 1..).take_while(|(_, k)| !k.packet.key && Some(k.group) != except);
        let after: Vec<i64> = after.map(|(t, _)| *t).collect();
        after.into_iter().for_each(|t| self.take(t));
    }

    /// Removes what is shown within a time.
    pub fn remove(&mut self, from: f64, to: f64) {
        let inside = |k: &Kept| k.packet.pts >= from - slack(&k.packet) && k.packet.pts < to - slack(&k.packet);
        let gone: Vec<i64> = self.packets.iter().filter(|(_, k)| inside(k)).map(|(t, _)| *t).collect();
        for &t in &gone {
            self.take(t);
        }
        for t in gone {
            self.take_dependents(t, None);
        }
    }
    pub fn clear(&mut self) {
        self.packets.clear();
        self.bytes = 0;
        self.ranges.replace(None);
    }
    pub fn is_empty(&self) -> bool {
        self.packets.is_empty()
    }

    pub fn ranges(&self) -> Ranges {
        self.ranges.borrow_mut().get_or_insert_with(|| self.find_ranges()).clone()
    }
    fn find_ranges(&self) -> Ranges {
        let mut all: Vec<(f64, f64)> = self.packets.values().map(|k| (k.packet.pts, k.packet.pts + k.packet.duration)).collect();
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut out: Ranges = Vec::new();
        for (a, b) in all {
            match out.last_mut() {
                // Small gaps come from rounding and from odd lengths.
                Some(l) if a <= l.1 + (2.0 * (b - a)).max(0.02) => l.1 = l.1.max(b),
                _ => out.push((a.max(0.0), b)),
            }
        }
        out.retain(|r| r.1 > r.0 + 1e-5);
        out
    }
    /// When the last frame is shown.
    pub fn last(&self) -> Option<f64> {
        self.packets.values().rev().take(64).map(|k| k.packet.pts).max_by(f64::total_cmp)
    }
    /// The end of what is there from a time on. Nothing if nothing is.
    pub fn end_after(&self, t: f64) -> Option<f64> {
        // The first frame often begins a little late.
        self.ranges().iter().find(|r| t >= r.0 - 0.1 && t < r.1).map(|r| r.1)
    }

    /// Where decoding has to begin in order to show a time.
    pub fn start_for(&self, t: f64) -> Option<i64> {
        let known = |k: &Kept| k.packet.key && k.packet.pts <= t + SLACK;
        let before = self.packets.range(..=micros(t)).rev().find(|(_, k)| known(k));
        let found = before.or_else(|| self.packets.iter().find(|(_, k)| k.packet.key));
        found.map(|(t, _)| *t)
    }
    /// The packet at a decoding time or the next one after it.
    pub fn from(&self, t: i64) -> Option<(i64, &Packet)> {
        self.packets.range(t..).next().map(|(t, k)| (*t, &k.packet))
    }
}
