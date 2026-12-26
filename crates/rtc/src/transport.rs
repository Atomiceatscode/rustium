//! One transport: everything that goes over one way through the network.

use crate::ice::{self, Agent, Kind};
use crate::rtcp::{self, Packet};
use crate::rtp::Header;
use crate::sctp::{Sctp, Told};
use crate::srtp::{self, Srtp};
use crate::streams::{Coming, Got, Incoming, Outgoing, Received, Sent};
use crate::{certificate, names, stun, Do, Ear, Job, News, Server, Tell};
use dimpl::{Config, Dtls, Output};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A fatal alert of DTLS without encryption: bad certificate (RFC 8446 §6).
const REFUSED: [u8; 15] = [21, 0xfe, 0xfd, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0, 2, 2, 42];

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub packets_sent: u64,
    pub packets_received: u64,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub ice: ice::Counts,
    pub controlling: bool,
    pub rate: u64,
    pub changes: u32,
    pub version: Option<u16>,
    pub profile: Option<&'static str>,
    /// By stream, and with whose they are for those that come in.
    pub out: Vec<(u32, Sent)>,
    pub back: Vec<(u32, u32, Received)>,
}

struct Shared {
    socket: UdpSocket,
    stop: AtomicBool,
}

pub struct Transport {
    pub id: u32,
    tell: Tell,
    jobs: Sender<Job>,
    agent: Agent,
    sockets: Vec<(Arc<Shared>, SocketAddr, Option<String>)>,
    /// Counts the times that candidates were gathered.
    round: u32,
    dtls: Option<Dtls>,
    prints: Vec<(String, String)>,
    /// Messages of the handshake that came too early.
    early: Vec<Vec<u8>>,
    state: &'static str,
    keys: Option<(Srtp, Srtp)>,
    /// Whether something came that only the other side can have encrypted.
    proved: bool,
    profile: Option<&'static str>,
    sctp: Option<Sctp>,
    /// What to begin with once the encryption is there.
    sctp_plan: Option<((u16, u16), u32)>,
    is_client: bool,
    outgoing: Vec<Outgoing>,
    ears: Vec<Ear>,
    incoming: Vec<(u32, Incoming)>,
    report: Option<Instant>,
    rate: u64,
    cap: Option<u64>,
    stats: Stats,
    stopped: bool,
}

impl Transport {
    pub(crate) fn new(id: u32, tell: Tell, jobs: Sender<Job>, now: Instant) -> Transport {
        Transport {
            id,
            tell,
            jobs,
            agent: Agent::new(String::new(), String::new(), now),
            sockets: Vec::new(),
            round: 0,
            dtls: None,
            prints: Vec::new(),
            early: Vec::new(),
            state: "new",
            keys: None,
            proved: false,
            profile: None,
            sctp: None,
            sctp_plan: None,
            is_client: false,
            outgoing: Vec::new(),
            ears: Vec::new(),
            incoming: Vec::new(),
            report: None,
            rate: 1_000_000,
            cap: None,
            stats: Stats::default(),
            stopped: false,
        }
    }
    fn news(&self, n: News) {
        (self.tell)(self.id, n);
    }

    pub(crate) fn take(&mut self, job: Job, now: Instant) {
        if self.stopped {
            return;
        }
        match job {
            Job::Do(_, what) => self.act(what, now),
            Job::Packet(_, socket, from, p) => self.receive(socket, from, &p, now),
            Job::Server(_, round, s, address) => {
                if round == self.round {
                    let account = s.account.clone();
                    let failed = address.is_none();
                    let found = address.map(|address| ice::Server { url: s.url.clone(), address, account });
                    self.agent.server(found, now);
                    if failed {
                        self.news(News::ServerError(s.url, 701, format!("{} address lookup failed.", if s.account.is_some() { "TURN host" } else { "STUN host" })));
                    }
                }
            }
            Job::Candidate(_, line, ip) => {
                if let (Some(ip), Some(c)) = (ip, read_candidate(&line)) {
                    self.agent.add_remote(c.kind, SocketAddr::new(ip, c.port), c.priority, now);
                }
            }
            Job::End => {}
        }
    }

    fn act(&mut self, what: Do, now: Instant) {
        match what {
            Do::Gather { ufrag, password, servers, relay_only, hide } => {
                if self.agent.ufrag.is_empty() {
                    (self.agent.ufrag, self.agent.password) = (ufrag, password);
                } else if self.agent.ufrag != ufrag {
                    self.agent.restart(ufrag, password);
                }
                self.open_sockets(hide);
                self.round += 1;
                let all: Vec<_> = self.sockets.iter().enumerate().map(|(i, (_, a, n))| (i, *a, n.clone())).collect();
                self.agent.gather(&all, servers.len(), relay_only, now);
                for s in servers {
                    let (jobs, id, round) = (self.jobs.clone(), self.id, self.round);
                    std::thread::spawn(move || {
                        let a = crate::look_up(&s.host, s.port);
                        let _ = jobs.send(Job::Server(id, round, s, a));
                    });
                }
            }
            Do::Remote { ufrag, password, lite } => self.agent.set_remote(ufrag, password, lite, now),
            Do::Candidate(line) => {
                let Some(c) = read_candidate(&line).filter(|c| c.is_udp) else { return };
                match c.host.parse() {
                    Ok(ip) => self.agent.add_remote(c.kind, SocketAddr::new(ip, c.port), c.priority, now),
                    Err(_) => {
                        let (jobs, id) = (self.jobs.clone(), self.id);
                        std::thread::spawn(move || {
                            let ip = if c.host.ends_with(".local") { names::resolve(&c.host) } else { None };
                            let _ = jobs.send(Job::Candidate(id, line, ip));
                        });
                    }
                }
            }
            Do::NoMoreCandidates => self.agent.no_more_remotes(),
            Do::Role(controlling) => self.agent.set_role(controlling),
            Do::Dtls { client, certificate, prints } => {
                self.prints = prints;
                let Ok(config) = Config::builder().mtu(1200).flight_start_rto(Duration::from_millis(100)).flight_retries(10).build() else { return };
                let mut d = Dtls::new_auto(Arc::new(config), certificate, now);
                if client {
                    d.set_active(true);
                }
                if client {
                    let _ = d.handle_timeout(now);
                }
                self.is_client = client;
                self.keys = None;
                self.dtls = Some(d);
                self.set_state("connecting");
                for p in std::mem::take(&mut self.early) {
                    self.shake(&p, now);
                }
            }
            Do::Sctp { ports, max } => {
                self.sctp_plan = Some((ports, max));
                self.begin_sctp(now);
            }
            Do::Open(id, how) => {
                if let Some(s) = &mut self.sctp {
                    s.open(id, how);
                }
            }
            Do::Say(id, is_text, data) => {
                if let Some(s) = &mut self.sctp {
                    s.send(id, is_text, data);
                }
            }
            Do::Shut(id) => {
                if let Some(s) = &mut self.sctp {
                    s.close(id);
                }
            }
            Do::Stream(plan) => match self.outgoing.iter_mut().find(|o| o.plan.ssrc == plan.ssrc) {
                Some(o) => o.plan = *plan,
                None => {
                    self.outgoing.push(Outgoing::new(*plan));
                    self.report = Some(now + Duration::from_millis(300));
                }
            },
            Do::EndStream(ssrc) => {
                if self.outgoing.iter().any(|o| o.plan.ssrc == ssrc && o.sent.packets > 0) {
                    self.send_control(&[Packet::Receiver { ssrc, blocks: Vec::new() }, Packet::Bye(vec![ssrc])], now);
                }
                self.outgoing.retain(|o| o.plan.ssrc != ssrc);
            }
            Do::Frame(ssrc, frame) => {
                if self.keys.is_none() || self.state != "connected" {
                    return;
                }
                let Some(o) = self.outgoing.iter_mut().find(|o| o.plan.ssrc == ssrc) else { return };
                let packets = o.send(&frame, now);
                self.send_media(packets, now);
            }
            Do::Listen(ears) => {
                self.incoming.retain(|(id, _)| ears.iter().any(|e| e.id == *id));
                self.ears = ears;
            }
            Do::WantKey(id) => {
                for (_, i) in self.incoming.iter_mut().filter(|(e, _)| *e == id) {
                    i.want_key(now);
                }
            }
            Do::Stats(ask) => {
                let mut s = self.stats.clone();
                (s.ice, s.controlling, s.rate, s.profile) = (self.agent.counts.clone(), self.agent.controlling, self.rate, self.profile);
                s.version = self.dtls.as_ref().and_then(|d| d.protocol_version()).map(|v| if v == dimpl::ProtocolVersion::DTLS1_3 { 0xfefc } else { 0xfefd });
                s.out = self.outgoing.iter().map(|o| (o.plan.ssrc, o.sent)).collect();
                s.back = self.incoming.iter().map(|(e, i)| (*e, i.ssrc, i.got)).collect();
                self.news(News::Stats(ask, Box::new(s)));
            }
            Do::Stop => self.stop(),
        }
    }

    fn open_sockets(&mut self, hide: bool) {
        if !self.sockets.is_empty() {
            return;
        }
        for ip in crate::own_addresses() {
            let Ok(socket) = UdpSocket::bind((ip, 0)) else { continue };
            let Ok(address) = socket.local_addr() else { continue };
            // So that the reader notices when it is to end.
            let _ = socket.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = socket2::SockRef::from(&socket).set_recv_buffer_size(1 << 20);
            let _ = socket2::SockRef::from(&socket).set_send_buffer_size(1 << 20);
            let shared = Arc::new(Shared { socket, stop: AtomicBool::new(false) });
            let (own, jobs, id, nth) = (shared.clone(), self.jobs.clone(), self.id, self.sockets.len());
            std::thread::spawn(move || {
                let mut buf = vec![0; 65536];
                while !own.stop.load(Ordering::Relaxed) {
                    match own.socket.recv_from(&mut buf) {
                        Ok((n, from)) => {
                            if jobs.send(Job::Packet(id, nth, from, buf[..n].to_vec())).is_err() {
                                return;
                            }
                        }
                        // Someone who is gone makes an error here, which means
                        // nothing for the others.
                        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
                        Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {}
                        Err(_) => std::thread::sleep(Duration::from_millis(5)),
                    }
                }
            });
            self.sockets.push((shared, address, hide.then(|| names::give(ip))));
        }
    }
    pub fn stop(&mut self) {
        if self.stopped {
            return;
        }
        let now = Instant::now();
        let gone: Vec<u32> = self.outgoing.iter().filter(|o| o.sent.packets > 0).map(|o| o.plan.ssrc).collect();
        if !gone.is_empty() {
            self.send_control(&[Packet::Receiver { ssrc: gone[0], blocks: Vec::new() }, Packet::Bye(gone)], now);
        }
        if let Some(s) = &mut self.sctp {
            s.shut();
            self.send_data(now);
        }
        if let Some(d) = &mut self.dtls {
            let _ = d.close();
        }
        self.drain_dtls(now);
        self.agent.close();
        self.flush();
        for (s, _, name) in &self.sockets {
            s.stop.store(true, Ordering::Relaxed);
            if let Some(n) = name {
                names::drop_name(n);
            }
        }
        self.sockets.clear();
        self.stopped = true;
    }

    // ---- packets ----

    fn flush(&mut self) {
        while let Some((socket, to, p)) = self.agent.out.pop_front() {
            if let Some((s, ..)) = self.sockets.get(socket) {
                self.stats.packets_sent += 1;
                self.stats.bytes_sent += p.len() as u64;
                let _ = s.socket.send_to(&p, to);
            }
        }
    }
    fn receive(&mut self, socket: usize, from: SocketAddr, p: &[u8], now: Instant) {
        self.stats.packets_received += 1;
        self.stats.bytes_received += p.len() as u64;
        if stun::is_stun(p) {
            let Some(inner) = self.agent.receive(socket, from, p, now) else { return };
            return self.receive_inner(&inner, now);
        }
        self.receive_inner(p, now);
    }
    fn receive_inner(&mut self, p: &[u8], now: Instant) {
        match p.first() {
            Some(20..=63) if self.dtls.is_none() => {
                if self.early.len() < 20 {
                    self.early.push(p.to_vec());
                }
            }
            Some(20..=63) => self.shake(p, now),
            Some(128..=191) if rtcp::is_rtcp(p) => self.control(p, now),
            Some(128..=191) => self.media(p, now),
            _ => {}
        }
    }

    // ---- encryption ----

    fn set_state(&mut self, s: &'static str) {
        if self.state != s {
            self.state = s;
            self.news(News::Dtls(s));
        }
    }
    fn shake(&mut self, p: &[u8], now: Instant) {
        if (self.state == "connecting" || self.state == "connected" && !self.proved) && p.len() == REFUSED.len() && p[0] == 21 && p[3..5] == [0, 0] && p[13] == 2 {
            self.fail();
            return;
        }
        let Some(d) = &mut self.dtls else { return };
        let _ = d.handle_timeout(now);
        if d.handle_packet(p).is_err() {
            self.fail();
            return;
        }
        self.drain_dtls(now);
    }
    fn fail(&mut self) {
        self.dtls = None;
        self.keys = None;
        self.set_state("failed");
    }
    /// Does what the DTLS engine has to say. Returns when it wants to be
    /// called again.
    fn drain_dtls(&mut self, now: Instant) -> Option<Instant> {
        let mut buf = vec![0; 4096];
        loop {
            let d = self.dtls.as_mut()?;
            match d.poll_output(&mut buf) {
                Output::Packet(p) => {
                    let p = p.to_vec();
                    self.agent.send(p, now);
                }
                Output::BufferTooSmall { needed } => buf.resize(needed, 0),
                Output::Timeout(t) => return Some(t),
                Output::Connected => {
                    self.set_state("connected");
                    self.begin_sctp(now);
                }
                Output::PeerCert(der) => {
                    let der = der.to_vec();
                    let good = self.prints.iter().any(|(m, v)| certificate::fingerprint(m, &der).is_some_and(|f| f.eq_ignore_ascii_case(v)));
                    if !good {
                        let _ = d.close();
                        // Tells the other side, whose keys are not there yet.
                        self.agent.send(REFUSED.to_vec(), now);
                        self.news(News::Dtls("mistaken"));
                        self.drain_closed(now);
                        self.fail();
                        return None;
                    }
                    self.news(News::Certificate(der));
                }
                Output::KeyingMaterial(m, profile) => {
                    self.keys = srtp::pair(profile, &m, self.is_client);
                    self.profile = Some(match profile {
                        dimpl::SrtpProfile::AES128_CM_SHA1_80 => "SRTP_AES128_CM_HMAC_SHA1_80",
                        dimpl::SrtpProfile::AEAD_AES_128_GCM => "SRTP_AEAD_AES_128_GCM",
                        _ => "SRTP_AEAD_AES_256_GCM",
                    });
                }
                Output::ApplicationData(p) => {
                    self.proved = true;
                    let p = p.to_vec();
                    if self.sctp.is_none() {
                        self.begin_sctp(now);
                    }
                    if let Some(s) = &mut self.sctp {
                        s.receive(&p, now);
                    }
                }
                Output::CloseNotify => {
                    self.keys = None;
                    self.set_state("closed");
                    if self.sctp.take().is_some() {
                        self.news(News::Data(Told::Lost(false)));
                    }
                }
                _ => {}
            }
        }
    }
    fn drain_closed(&mut self, now: Instant) {
        let mut buf = vec![0; 4096];
        while let Some(Output::Packet(p)) = self.dtls.as_mut().map(|d| d.poll_output(&mut buf)) {
            self.agent.send(p.to_vec(), now);
        }
    }

    // ---- data ----

    fn begin_sctp(&mut self, now: Instant) {
        match self.sctp_plan {
            Some((ports, max)) if self.sctp.is_none() && self.state == "connected" => self.sctp = Some(Sctp::new(self.is_client, ports, max, now)),
            _ => {}
        }
    }
    fn send_data(&mut self, now: Instant) {
        let Some(s) = &mut self.sctp else { return };
        let packets = s.pump(now);
        let told = std::mem::take(&mut s.told);
        if let Some(d) = &mut self.dtls {
            for p in packets {
                let _ = d.send_application_data(&p);
            }
        }
        for t in told {
            self.news(News::Data(t));
        }
    }

    // ---- media ----

    fn send_media(&mut self, packets: Vec<Vec<u8>>, now: Instant) {
        for p in packets {
            if let Some(p) = self.keys.as_mut().and_then(|k| k.0.protect(p)) {
                self.agent.send(p, now);
            }
        }
    }
    fn send_control(&mut self, packets: &[Packet], now: Instant) {
        if let Some(p) = self.keys.as_mut().and_then(|k| k.0.protect_control(rtcp::write(packets))) {
            self.agent.send(p, now);
        }
    }
    fn media(&mut self, p: &[u8], now: Instant) {
        let Some(p) = self.keys.as_mut().and_then(|k| k.1.unprotect(p)) else { return };
        self.proved = true;
        let Some((mut h, mut payload)) = Header::read(&p) else { return };
        let mid = |e: &Ear| h.extra(e.mid_extra).map(|v| String::from_utf8_lossy(v).into_owned());
        let known = self.incoming.iter().find(|(_, i)| i.ssrc == h.ssrc).map(|(e, _)| *e);
        let ear = self.ears.iter().find(|e| Some(e.id) == known || e.ssrcs.contains(&h.ssrc) || e.again.iter().any(|a| a.0 == h.ssrc));
        let ear = ear.or_else(|| self.ears.iter().find(|e| mid(e).is_some_and(|m| m == e.mid)));
        let takes = |e: &&Ear| e.kinds.iter().any(|k| k.0 == h.kind) || e.again_kinds.iter().any(|k| k.0 == h.kind);
        let Some(ear) = ear.or_else(|| self.ears.iter().find(|e| takes(e) && e.ssrcs.is_empty())).or_else(|| self.ears.iter().find(takes)).cloned() else { return };
        // It may have been sent before.
        let again = ear.again_kinds.iter().find(|k| k.0 == h.kind).copied();
        if let Some((_, kind)) = again {
            let main = ear.again.iter().find(|a| a.0 == h.ssrc).map(|a| a.1).or_else(|| self.incoming.iter().rev().find(|(e, _)| *e == ear.id).map(|(_, i)| i.ssrc));
            let (Some(main), Some((seq, rest))) = (main, payload.split_at_checked(2)) else { return };
            (h.ssrc, h.kind, h.seq) = (main, kind, u16::from_be_bytes([seq[0], seq[1]]));
            payload = rest;
        }
        let Some(coming) = ear.kinds.iter().find(|k| k.0 == h.kind).map(|k| k.1) else { return };
        let at = match self.incoming.iter().position(|(_, i)| i.ssrc == h.ssrc) {
            Some(i) => i,
            None => {
                self.news(News::Heard(ear.id, h.ssrc));
                self.incoming.push((ear.id, Incoming::new(h.ssrc, coming, now)));
                self.report.get_or_insert(now + Duration::from_millis(300));
                self.incoming.len() - 1
            }
        };
        self.incoming[at].1.take(h, payload, p.len(), coming, again.is_some(), now);
        self.deliver(now);
    }
    fn deliver(&mut self, now: Instant) {
        let mut all: Vec<(u32, Got)> = Vec::new();
        for (id, i) in &mut self.incoming {
            let Some(ear) = self.ears.iter().find(|e| e.id == *id) else { continue };
            let mut got = Vec::new();
            let format = |k: u8| ear.kinds.iter().find(|x| x.0 == k).map(|x: &(u8, Coming)| x.1.format);
            i.frames(format, ear.level_extra, now, &mut got);
            all.extend(got.into_iter().map(|g| (*id, g)));
        }
        for (id, g) in all {
            self.news(News::Frame(id, Box::new(g)));
        }
    }
    fn control(&mut self, p: &[u8], now: Instant) {
        let Some(p) = self.keys.as_mut().and_then(|k| k.1.unprotect_control(p)) else { return };
        for p in rtcp::read(&p) {
            match p {
                Packet::Sender { ssrc, clock, packets, bytes, blocks, .. } => {
                    if let Some((_, i)) = self.incoming.iter_mut().find(|(_, i)| i.ssrc == ssrc) {
                        i.heard(clock, packets, bytes, now);
                    }
                    self.reported(&blocks);
                }
                Packet::Receiver { blocks, .. } => self.reported(&blocks),
                Packet::Bye(list) => {
                    for ssrc in list {
                        if let Some(i) = self.incoming.iter().position(|(_, i)| i.ssrc == ssrc) {
                            let (ear, _) = self.incoming.remove(i);
                            self.news(News::Bye(ear));
                        }
                    }
                }
                Packet::Missing { ssrc, seqs, .. } => {
                    let again = self.outgoing.iter_mut().find(|o| o.plan.ssrc == ssrc).map(|o| o.repeat(&seqs));
                    self.send_media(again.unwrap_or_default(), now);
                }
                Packet::Picture { ssrc, .. } => {
                    if let Some(o) = self.outgoing.iter_mut().find(|o| o.plan.ssrc == ssrc) {
                        o.sent.plis += 1;
                        self.news(News::KeyWanted(ssrc));
                    }
                }
                Packet::Room { bits, .. } => {
                    self.cap = Some(bits.max(30_000));
                    self.set_rate(self.rate);
                }
                Packet::Names(_) => {}
            }
        }
    }
    fn reported(&mut self, blocks: &[rtcp::Block]) {
        let mut worst = None;
        for b in blocks {
            if let Some(o) = self.outgoing.iter_mut().find(|o| o.plan.ssrc == b.ssrc) {
                o.heard(*b);
                worst = worst.max(Some(b.fraction));
            }
        }
        // More is tried as long as little is lost, and less if much is.
        match worst {
            Some(f @ 26..) => self.set_rate((self.rate as f64 * (1.0 - f as f64 / 512.0)) as u64),
            Some(0..=5) => self.set_rate(self.rate + self.rate / 12 + 1000),
            _ => {}
        }
    }
    fn set_rate(&mut self, r: u64) {
        let r = r.clamp(30_000, 30_000_000).min(self.cap.unwrap_or(u64::MAX));
        if r != self.rate {
            self.rate = r;
            self.news(News::Rate(r));
        }
    }
    fn reports(&mut self, now: Instant) {
        let blocks: Vec<_> = self.incoming.iter_mut().filter_map(|(_, i)| i.block(now)).collect();
        let mut all: Vec<Packet> = Vec::new();
        let mut who = Vec::new();
        for o in self.outgoing.iter_mut() {
            if let Some(mut r) = o.report(now) {
                if let Packet::Sender { blocks: b, .. } = &mut r {
                    if all.is_empty() {
                        *b = blocks.clone();
                    }
                }
                all.push(r);
                who.push((o.plan.ssrc, o.plan.name.clone()));
            }
        }
        if all.is_empty() {
            if blocks.is_empty() {
                return;
            }
            let ssrc = self.outgoing.first().map_or(1, |o| o.plan.ssrc);
            all.push(Packet::Receiver { ssrc, blocks });
            who.push((ssrc, self.outgoing.first().map_or("-".into(), |o| o.plan.name.clone())));
        }
        all.push(Packet::Names(who));
        self.send_control(&all, now);
    }

    // ---- time ----

    /// Does what is due, and returns when there is more to do.
    pub fn pump(&mut self, now: Instant) -> Instant {
        let mut next = now + Duration::from_secs(5);
        if self.stopped {
            return next;
        }
        if self.agent.is_open() {
            // Nothing can be sent before, and so no time runs out either.
            let failed = self.dtls.as_mut().is_some_and(|d| d.handle_timeout(now).is_err());
            if failed {
                self.fail();
            }
            self.drain_dtls(now);
            self.send_data(now);
            if let Some(t) = self.sctp.as_ref().and_then(|s| s.due()) {
                next = next.min(t);
            }
            if let Some(t) = self.drain_dtls(now) {
                next = next.min(t);
            }
        }
        self.deliver(now);
        let from = self.outgoing.first().map_or(1, |o| o.plan.ssrc);
        let mut wishes = Vec::new();
        for (id, i) in &mut self.incoming {
            let nack = self.ears.iter().any(|e| e.id == *id && e.nack);
            i.wishes(from, nack, now, &mut wishes);
            if let Some(t) = i.due(now) {
                next = next.min(t);
            }
        }
        if !wishes.is_empty() {
            wishes.insert(0, Packet::Receiver { ssrc: from, blocks: Vec::new() });
            self.send_control(&wishes, now);
        }
        if let Some(t) = self.report {
            if t <= now {
                self.reports(now);
                self.report = (!self.outgoing.is_empty() || !self.incoming.is_empty()).then(|| now + Duration::from_millis(1000));
            }
            next = next.min(self.report.unwrap_or(next));
        }
        next = next.min(self.agent.tick(now));
        while let Some(n) = self.agent.news.pop_front() {
            let ufrag = self.agent.ufrag.clone();
            let said = match n {
                ice::News::Candidate(c) => News::Candidate(c.line(&ufrag), c.url),
                ice::News::Gathered => News::Gathered,
                ice::News::State(s) => News::Ice(s),
                ice::News::Selected(l, r) => {
                    self.stats.changes += 1;
                    next = now;
                    News::Selected(l.line(&ufrag), r.line(""))
                }
                ice::News::ServerError(url, code, text) => News::ServerError(url, code, text),
                ice::News::Role(r) => News::Role(r),
            };
            self.news(said);
        }
        self.flush();
        // Never without rest, so that nothing here can take all of a processor.
        next.max(now + Duration::from_millis(1))
    }
}

struct Read {
    kind: Kind,
    is_udp: bool,
    host: String,
    port: u16,
    priority: u32,
}
fn read_candidate(line: &str) -> Option<Read> {
    let line = line.strip_prefix("a=").unwrap_or(line);
    let w: Vec<&str> = line.strip_prefix("candidate:").unwrap_or(line).split_ascii_whitespace().collect();
    let kind = match *w.get(7)? {
        "host" => Kind::Host,
        "srflx" => Kind::Mapped,
        "prflx" => Kind::Peer,
        "relay" => Kind::Relay,
        _ => return None,
    };
    Some(Read { kind, is_udp: w[2].eq_ignore_ascii_case("udp") && w[1] == "1", host: w[4].trim_matches(['[', ']']).to_string(), port: w[5].parse().ok()?, priority: w[3].parse().ok()? })
}
/// Whether a server asks for an account is told by its address.
impl Server {
    pub fn is_relay(&self) -> bool {
        self.url.starts_with("turn")
    }
}
