//! Media streams: what is kept about each that is sent or that comes in, and
//! how frames become packets and packets frames.

use crate::rtcp::{Block, Packet};
use crate::rtp::{self, Format, Header, Place};
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The time as NTP has it: seconds since 1900, with 32 bits after the point.
pub fn ntp() -> u64 {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    (t.as_secs() + 2_208_988_800) << 32 | ((t.subsec_nanos() as u64) << 32) / 1_000_000_000
}

/// A frame, ready to be sent.
#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub data: Vec<u8>,
    /// By the clock of the format.
    pub time: u32,
    pub key: bool,
    pub width: u16,
    pub height: u16,
    /// Sound begins again after a pause.
    pub marker: bool,
    /// How loud sound is, in dB below the loudest, with whether it is speech.
    pub level: Option<u8>,
}

/// How a stream is to be sent.
#[derive(Clone, Debug)]
pub struct Plan {
    pub ssrc: u32,
    pub kind: u8,
    pub format: Format,
    pub clock: u32,
    /// The stream and type for packets that are sent again.
    pub again: Option<(u32, u8)>,
    /// Extensions with the same value in each packet.
    pub extras: Vec<(u8, Vec<u8>)>,
    /// The number of the extension for the loudness.
    pub level: u8,
    /// Its name for the peer.
    pub name: String,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Sent {
    pub packets: u64,
    pub bytes: u64,
    pub heads: u64,
    pub frames: u64,
    pub keys: u64,
    pub again_packets: u64,
    pub again_bytes: u64,
    pub nacks: u64,
    pub plis: u64,
    pub width: u16,
    pub height: u16,
    /// What the peer last said, with the time that a round trip takes.
    pub block: Option<Block>,
    pub trip: Option<f64>,
    pub all_trips: f64,
    pub trips: u64,
    pub reports: u64,
}

pub struct Outgoing {
    pub plan: Plan,
    pub sent: Sent,
    seq: u16,
    again_seq: u16,
    picture: u16,
    kept: VecDeque<(Header, Vec<u8>)>,
    last: Option<(u32, Instant)>,
}

const KEPT: usize = 1000;

impl Outgoing {
    pub fn new(plan: Plan) -> Outgoing {
        let r: [u8; 6] = crate::random();
        let seq = |a: u8, b: u8| u16::from_be_bytes([a & 0x7f, b]);
        Outgoing { plan, sent: Sent::default(), seq: seq(r[0], r[1]), again_seq: seq(r[2], r[3]), picture: seq(r[4], r[5]), kept: VecDeque::new(), last: None }
    }

    pub fn send(&mut self, f: &Frame, now: Instant) -> Vec<Vec<u8>> {
        self.picture = (self.picture + 1) & 0x7fff;
        let at = Place { picture: self.picture, key: f.key, width: f.width, height: f.height };
        let parts = rtp::split(self.plan.format, &f.data, at);
        let (n, whole) = (parts.len(), self.plan.format == Format::Whole);
        self.last = Some((f.time, now));
        self.sent.frames += 1;
        self.sent.keys += f.key as u64;
        if f.width > 0 {
            (self.sent.width, self.sent.height) = (f.width, f.height);
        }
        let mut out = Vec::with_capacity(n);
        for (i, part) in parts.into_iter().enumerate() {
            let mut extras = self.plan.extras.clone();
            if let Some(level) = f.level.filter(|_| self.plan.level != 0) {
                extras.push((self.plan.level, vec![level]));
            }
            let marker = if whole { f.marker } else { i + 1 == n };
            let h = Header { marker, kind: self.plan.kind, seq: self.seq, time: f.time, ssrc: self.plan.ssrc, csrcs: Vec::new(), extras };
            self.seq = self.seq.wrapping_add(1);
            let p = h.write(&part);
            self.sent.packets += 1;
            self.sent.bytes += part.len() as u64;
            self.sent.heads += (p.len() - part.len()) as u64;
            out.push(p);
            if self.plan.again.is_some() {
                self.kept.push_back((h, part));
                if self.kept.len() > KEPT {
                    self.kept.pop_front();
                }
            }
        }
        out
    }
    /// The packets that got lost, once more (RFC 4588).
    pub fn repeat(&mut self, seqs: &[u16]) -> Vec<Vec<u8>> {
        self.sent.nacks += 1;
        let Some((ssrc, kind)) = self.plan.again else { return Vec::new() };
        let mut out = Vec::new();
        for s in seqs {
            let Some((h, part)) = self.kept.iter().find(|k| k.0.seq == *s) else { continue };
            let body = [&s.to_be_bytes()[..], part].concat();
            let p = Header { ssrc, kind, seq: self.again_seq, ..h.clone() }.write(&body);
            self.again_seq = self.again_seq.wrapping_add(1);
            self.sent.again_packets += 1;
            self.sent.again_bytes += part.len() as u64;
            out.push(p);
        }
        out
    }
    pub fn report(&mut self, now: Instant) -> Option<Packet> {
        let (time, at) = self.last?;
        let time = time.wrapping_add(((now - at).as_secs_f64() * self.plan.clock as f64) as u32);
        self.sent.reports += 1;
        Some(Packet::Sender { ssrc: self.plan.ssrc, clock: ntp(), time, packets: self.sent.packets as u32, bytes: self.sent.bytes as u32, blocks: Vec::new() })
    }
    pub fn heard(&mut self, b: Block) {
        if b.report != 0 {
            let trip = ((ntp() >> 16) as u32).wrapping_sub(b.report).wrapping_sub(b.since) as i32 as f64 / 65536.0;
            let trip = trip.max(0.0005);
            self.sent.trip = Some(trip);
            self.sent.all_trips += trip;
            self.sent.trips += 1;
        }
        self.sent.block = Some(b);
    }
}

/// What a kind of packet that comes in carries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coming {
    pub format: Format,
    pub clock: u32,
}

/// A frame that has come in.
#[derive(Clone, Debug)]
pub struct Got {
    pub ssrc: u32,
    pub kind: u8,
    pub time: u32,
    /// The number of its first packet.
    pub seq: u16,
    pub csrcs: Vec<u32>,
    pub level: Option<u8>,
    pub key: bool,
    pub width: u16,
    pub height: u16,
    pub at: Instant,
    /// Frames before it are missing.
    pub gap: bool,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Received {
    pub packets: u64,
    pub bytes: u64,
    pub heads: u64,
    pub lost: i64,
    pub jitter: f64,
    pub frames: u64,
    pub keys: u64,
    pub nacks: u64,
    pub plis: u64,
    pub again_packets: u64,
    pub again_bytes: u64,
    pub discarded: u64,
    /// The last report of the sender: its clock, packets and bytes.
    pub report: Option<(u64, u32, u32)>,
    pub reports: u64,
    /// When the last packet came, in milliseconds since 1970.
    pub last: f64,
}

struct Lost {
    since: Instant,
    asked: Option<Instant>,
}

pub struct Incoming {
    pub ssrc: u32,
    pub got: Received,
    clock: u32,
    is_video: bool,
    /// Packets that are not yet part of a frame, by their number counted on.
    waiting: BTreeMap<i64, (Header, Vec<u8>, Instant)>,
    lost: BTreeMap<i64, Lost>,
    first: Option<i64>,
    highest: i64,
    /// The next packet that is needed.
    next: Option<i64>,
    broken: bool,
    wants_key: Option<Instant>,
    transit: Option<f64>,
    began: Instant,
    /// What was so when the last report was made.
    before: (i64, u64),
    report_at: Option<Instant>,
}

/// How long to wait for a packet that others have overtaken.
const SOUND_WAIT: Duration = Duration::from_millis(60);
const PICTURE_WAIT: Duration = Duration::from_millis(600);

impl Incoming {
    pub fn new(ssrc: u32, coming: Coming, now: Instant) -> Incoming {
        Incoming {
            ssrc,
            got: Received::default(),
            clock: coming.clock,
            is_video: coming.format != Format::Whole,
            waiting: BTreeMap::new(),
            lost: BTreeMap::new(),
            first: None,
            highest: 0,
            next: None,
            broken: true,
            wants_key: None,
            transit: None,
            began: now,
            before: (0, 0),
            report_at: None,
        }
    }
    fn number(&self, seq: u16) -> i64 {
        match self.first {
            None => seq as i64 + 0x1_0000,
            Some(_) => self.highest + seq.wrapping_sub(self.highest as u16) as i16 as i64,
        }
    }

    /// Takes a packet in. `again` says that it was sent once more.
    pub fn take(&mut self, h: Header, payload: &[u8], size: usize, coming: Coming, again: bool, now: Instant) {
        let n = self.number(h.seq);
        if again {
            self.got.again_packets += 1;
            self.got.again_bytes += payload.len() as u64;
        }
        self.got.packets += 1;
        self.got.bytes += payload.len() as u64;
        self.got.heads += (size - payload.len()) as u64;
        self.got.last = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64() * 1000.0;
        if self.clock != coming.clock {
            (self.clock, self.transit) = (coming.clock, None);
        }
        let transit = (now - self.began).as_secs_f64() * self.clock as f64 - h.time as f64;
        if let Some(t) = self.transit.replace(transit).filter(|_| !again) {
            let d = (transit - t).abs();
            if d < self.clock as f64 * 5.0 {
                self.got.jitter += (d - self.got.jitter) / 16.0;
            }
        }
        if self.first.is_none() {
            (self.first, self.highest) = (Some(n), n);
        }
        if n > self.highest {
            if n - self.highest < 500 {
                for m in self.highest + 1..n {
                    self.lost.insert(m, Lost { since: now, asked: None });
                }
            }
            self.highest = n;
        }
        self.lost.remove(&n);
        if self.next.is_some_and(|next| n < next) {
            self.got.discarded += 1;
            return;
        }
        // Empty ones only fill the line.
        self.waiting.entry(n).or_insert((h, payload.to_vec(), now));
        if self.waiting.len() > 3000 {
            self.waiting.clear();
            (self.next, self.broken) = (None, true);
        }
    }

    /// The frames that are complete.
    pub fn frames(&mut self, format: impl Fn(u8) -> Option<Format>, level: u8, now: Instant, out: &mut Vec<Got>) {
        let patience = if self.is_video { PICTURE_WAIT } else { SOUND_WAIT };
        while let Some((&first, (h, p, came))) = self.waiting.first_key_value() {
            let Some(f) = format(h.kind) else {
                self.waiting.remove(&first);
                self.next = Some(first + 1);
                continue;
            };
            let starts = rtp::begins(f, p);
            if self.next.is_some_and(|n| n != first) || self.next.is_none() && !starts {
                if now - *came < patience {
                    return;
                }
                // What is missing will not come any more.
                self.broken |= self.is_video;
                if !starts {
                    self.waiting.remove(&first);
                }
                self.next = Some(first + !starts as i64);
                continue;
            }
            if !starts {
                self.waiting.remove(&first);
                self.next = Some(first + 1);
                self.broken |= self.is_video;
                continue;
            }
            let time = h.time;
            let mut end = None;
            for (i, (&n, (h, ..))) in self.waiting.iter().enumerate() {
                if n != first + i as i64 {
                    break;
                }
                if h.time != time {
                    end = Some(n);
                    break;
                }
                if h.marker || !self.is_video {
                    end = Some(n + 1);
                    break;
                }
            }
            let Some(end) = end else {
                let late = self.waiting.iter().next_back().is_some_and(|(n, _)| n - first >= self.waiting.len() as i64) && now - *came > patience;
                if !late {
                    return;
                }
                // A frame with a hole is lost.
                let gone: Vec<i64> = self.waiting.iter().filter(|(_, (h, ..))| h.time == time).map(|(&n, _)| n).collect();
                for n in &gone {
                    self.waiting.remove(n);
                }
                self.next = None;
                self.broken = true;
                self.got.discarded += gone.len() as u64;
                continue;
            };
            let packets: Vec<(Header, Vec<u8>, Instant)> = (first..end).filter_map(|n| self.waiting.remove(&n)).collect();
            self.next = Some(end);
            let parts: Vec<&[u8]> = packets.iter().map(|p| &p.1[..]).filter(|p| !p.is_empty()).collect();
            let (h, _, at) = &packets[0];
            let Some(joined) = rtp::join(f, &parts).filter(|_| !parts.is_empty()) else { continue };
            if self.is_video && self.broken && !joined.key {
                self.wants_key.get_or_insert(now - Duration::from_secs(1));
                continue;
            }
            let gap = std::mem::replace(&mut self.broken, false);
            self.wants_key = None;
            self.got.frames += 1;
            self.got.keys += joined.key as u64;
            out.push(Got {
                ssrc: self.ssrc,
                kind: h.kind,
                time,
                seq: h.seq,
                csrcs: h.csrcs.clone(),
                level: h.extra(level).and_then(|v| v.first()).copied(),
                key: joined.key,
                width: joined.width,
                height: joined.height,
                at: *at,
                gap,
                data: joined.data,
            });
        }
    }

    /// Asks for a picture that needs no others, when one can be shown.
    pub fn want_key(&mut self, now: Instant) {
        self.wants_key.get_or_insert(now - Duration::from_secs(1));
    }
    /// What the sender should be told now.
    pub fn wishes(&mut self, from: u32, nack: bool, now: Instant, out: &mut Vec<Packet>) {
        if !self.is_video {
            self.lost.retain(|_, l| now - l.since < SOUND_WAIT);
            return;
        }
        let trip = Duration::from_millis(100);
        self.lost.retain(|_, l| now - l.since < PICTURE_WAIT);
        if nack {
            let due = self.lost.iter_mut().filter(|(_, l)| l.asked.map_or(now - l.since >= Duration::from_millis(5), |a| now - a > trip));
            let seqs: Vec<u16> = due.map(|(n, l)| (l.asked = Some(now), *n as u16).1).take(200).collect();
            if !seqs.is_empty() {
                self.got.nacks += 1;
                out.push(Packet::Missing { from, ssrc: self.ssrc, seqs });
            }
        }
        if self.wants_key.is_some_and(|t| now - t >= Duration::from_millis(300)) {
            self.wants_key = Some(now);
            self.got.plis += 1;
            out.push(Packet::Picture { from, ssrc: self.ssrc });
        }
    }
    pub fn heard(&mut self, clock: u64, packets: u32, bytes: u32, now: Instant) {
        self.got.report = Some((clock, packets, bytes));
        self.got.reports += 1;
        self.report_at = Some(now);
    }
    /// When something is to be done even if no packet comes.
    pub fn due(&self, now: Instant) -> Option<Instant> {
        let soon = !self.lost.is_empty() || !self.waiting.is_empty() || self.wants_key.is_some();
        soon.then(|| now + Duration::from_millis(20))
    }
    pub fn block(&mut self, now: Instant) -> Option<Block> {
        let first = self.first?;
        let expected = self.highest - first + 1;
        self.got.lost = expected - self.got.packets as i64;
        let (e, r) = (expected - self.before.0, self.got.packets - self.before.1);
        self.before = (expected, self.got.packets);
        let gone = (e - r as i64).max(0);
        let fraction = if e > 0 { (gone * 256 / e).min(255) as u8 } else { 0 };
        let report = self.got.report.map_or(0, |r| (r.0 >> 16) as u32);
        let since = self.report_at.map_or(0, |t| ((now - t).as_secs_f64() * 65536.0) as u32);
        Some(Block { ssrc: self.ssrc, fraction, lost: self.got.lost as i32, last: self.highest as u32, jitter: self.got.jitter as u32, report, since })
    }
}
