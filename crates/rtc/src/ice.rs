//! Finding a way between two peers: Interactive Connectivity Establishment
//! (RFC 8445), with the help of STUN and TURN servers.
//!
//! Nothing here touches the network or the clock. The agent is told of packets
//! and of the time, and leaves what is to be sent in `out` and what has
//! happened in `news`.

use crate::stun::{self, Class, Id, Message};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Host,
    Mapped,
    Peer,
    Relay,
}
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Host => "host",
            Kind::Mapped => "srflx",
            Kind::Peer => "prflx",
            Kind::Relay => "relay",
        }
    }
    fn preference(self) -> u32 {
        match self {
            Kind::Host => 126,
            Kind::Peer => 110,
            Kind::Mapped => 100,
            Kind::Relay => 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub kind: Kind,
    pub address: SocketAddr,
    /// What is shown in place of the address.
    pub name: Option<String>,
    /// The socket it belongs to, and the relay if it is one.
    socket: usize,
    relay: Option<usize>,
    pub related: Option<SocketAddr>,
    pub priority: u32,
    pub foundation: String,
    pub url: Option<String>,
}
impl Candidate {
    /// What `candidate:` lines say (RFC 8839 §5.1).
    pub fn line(&self, ufrag: &str) -> String {
        let shown = self.name.clone().unwrap_or_else(|| self.address.ip().to_string());
        let mut l = format!("candidate:{} 1 udp {} {} {} typ {}", self.foundation, self.priority, shown, self.address.port(), self.kind.name());
        if let Some(r) = self.related {
            l += &format!(" raddr {} rport {}", r.ip(), r.port());
        }
        l + &format!(" generation 0 ufrag {ufrag} network-cost 999")
    }
}

#[derive(Clone, Debug)]
pub struct Server {
    pub url: String,
    pub address: SocketAddr,
    /// The account at a TURN server.
    pub account: Option<(String, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    New,
    Checking,
    Connected,
    Completed,
    Disconnected,
    Failed,
}
impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::New => "new",
            State::Checking => "checking",
            State::Connected => "connected",
            State::Completed => "completed",
            State::Disconnected => "disconnected",
            State::Failed => "failed",
        }
    }
}

pub enum News {
    Candidate(Candidate),
    Gathered,
    State(State),
    /// Another pair of candidates is used, local and remote.
    Selected(Candidate, Candidate),
    /// A server did not answer or refused: its address, its code and text.
    ServerError(String, u16, String),
    /// The peer had the same role and wins.
    Role(bool),
}

/// Asks for one mapped address or one relay.
struct Asked {
    socket: usize,
    server: Server,
    id: Id,
    sent: u32,
    next: Instant,
    /// What the server wants the account to be proven with.
    realm: Option<(String, Vec<u8>)>,
    done: bool,
}
/// An address on a TURN server that packets can go through.
struct Relay {
    socket: usize,
    server: SocketAddr,
    name: String,
    key: Vec<u8>,
    realm: String,
    nonce: Vec<u8>,
    renew: Instant,
    /// The peers that may send, with when this ends.
    allowed: HashMap<IpAddr, Instant>,
    waiting: VecDeque<(SocketAddr, Vec<u8>)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Check {
    Waiting,
    Running,
    Good,
    Bad,
}
struct Pair {
    local: usize,
    remote: usize,
    state: Check,
    next: Instant,
    sent: u32,
    /// The peer (or this side) has chosen it.
    chosen: bool,
    asked_for: bool,
}
struct Open {
    pair: (usize, usize),
    chosen: bool,
    at: Instant,
    controlling: bool,
}

/// How long an answer to a check may take, and how long all checks may.
const PATIENCE: Duration = Duration::from_secs(15);
const PACE: Duration = Duration::from_millis(5);

#[derive(Default, Clone, Debug)]
pub struct Counts {
    pub sent: u64,
    pub received: u64,
    pub answers_sent: u64,
    pub answers_received: u64,
    pub round_trip: f64,
    pub all_round_trips: f64,
}

pub struct Agent {
    pub ufrag: String,
    pub password: String,
    remote: Option<(String, String)>,
    /// Those from before a restart, which the peer may still use.
    old: Option<(String, String)>,
    pub controlling: bool,
    tie: u64,
    lite: bool,
    relay_only: bool,
    locals: Vec<Candidate>,
    remotes: Vec<Candidate>,
    pairs: Vec<Pair>,
    open: HashMap<Id, Open>,
    asked: Vec<Asked>,
    relays: Vec<Relay>,
    gathering: bool,
    /// How many servers are still being looked up.
    unknown: usize,
    /// Checks that came before the peer's password was known.
    early: Vec<(usize, Option<usize>, SocketAddr, u32, bool)>,
    /// Where packets go: a local and a remote candidate.
    path: Option<(Candidate, Candidate)>,
    path_is_new: bool,
    heard: Instant,
    confirm: Instant,
    pace: Instant,
    since: Option<Instant>,
    no_more: bool,
    pub state: State,
    pub counts: Counts,
    pub out: VecDeque<(usize, SocketAddr, Vec<u8>)>,
    pub news: VecDeque<News>,
}

impl Agent {
    pub fn new(ufrag: String, password: String, now: Instant) -> Agent {
        Agent {
            ufrag,
            password,
            remote: None,
            old: None,
            controlling: true,
            tie: u64::from_be_bytes(crate::random()),
            lite: false,
            relay_only: false,
            locals: Vec::new(),
            remotes: Vec::new(),
            pairs: Vec::new(),
            open: HashMap::new(),
            asked: Vec::new(),
            relays: Vec::new(),
            gathering: false,
            unknown: 0,
            early: Vec::new(),
            path: None,
            path_is_new: false,
            heard: now,
            confirm: now,
            pace: now,
            since: None,
            no_more: false,
            state: State::New,
            counts: Counts::default(),
            out: VecDeque::new(),
            news: VecDeque::new(),
        }
    }

    /// Starts over with other names, while packets go on the old way.
    pub fn restart(&mut self, ufrag: String, password: String) {
        let old = (std::mem::replace(&mut self.ufrag, ufrag), std::mem::replace(&mut self.password, password));
        self.old = Some(old);
        self.remote = None;
        self.remotes.clear();
        self.pairs.clear();
        self.open.clear();
        self.early.clear();
        self.path_is_new = false;
        self.no_more = false;
        self.since = None;
    }

    /// Tells of the addresses of some sockets. That many servers will be asked
    /// for more once it is known where they are.
    pub fn gather(&mut self, sockets: &[(usize, SocketAddr, Option<String>)], servers: usize, relay_only: bool, _: Instant) {
        self.relay_only = relay_only;
        self.gathering = true;
        self.asked.clear();
        self.unknown = servers;
        self.locals.retain(|l| l.kind == Kind::Relay);
        for (i, (socket, address, name)) in sockets.iter().enumerate() {
            let c = self.candidate(Kind::Host, *address, *socket, i, None);
            self.found(Candidate { name: name.clone(), ..c });
        }
        for l in self.locals.clone() {
            if l.kind == Kind::Relay {
                self.news.push_back(News::Candidate(l));
            }
        }
        self.gathered();
    }
    /// A server has been found, or not.
    pub fn server(&mut self, s: Option<Server>, now: Instant) {
        self.unknown = self.unknown.saturating_sub(1);
        if let Some(server) = s {
            let hosts = self.locals.iter().filter(|l| l.kind == Kind::Host && l.address.is_ipv4() == server.address.is_ipv4());
            for socket in hosts.map(|l| l.socket).collect::<Vec<_>>() {
                self.asked.push(Asked { socket, server: server.clone(), id: crate::random(), sent: 0, next: now, realm: None, done: false });
            }
        }
        self.gathered();
    }
    fn candidate(&self, kind: Kind, address: SocketAddr, socket: usize, nth: usize, relay: Option<usize>) -> Candidate {
        let family = if address.is_ipv6() { 40 } else { 30 };
        let local = (family << 8) as u32 | 255 - nth.min(200) as u32;
        let priority = kind.preference() << 24 | local << 8 | 255;
        let of = relay.map_or(address.ip(), |r| self.relays[r].server.ip());
        let foundation = crc32fast::hash(format!("{}{of}", kind.name()).as_bytes()).to_string();
        Candidate { kind, address, name: None, socket, relay, related: None, priority, foundation, url: None }
    }
    fn found(&mut self, c: Candidate) {
        if self.locals.iter().any(|l| l.address == c.address && l.kind == c.kind) {
            return;
        }
        let shown = !self.relay_only || c.kind == Kind::Relay;
        if shown {
            self.news.push_back(News::Candidate(c.clone()));
        }
        // What a router has mapped is reached through the host's own address.
        let used = shown && c.kind != Kind::Mapped;
        self.locals.push(c);
        if used {
            let l = self.locals.len() - 1;
            for r in 0..self.remotes.len() {
                self.pair(l, r);
            }
        }
    }
    fn gathered(&mut self) {
        if self.gathering && self.unknown == 0 && self.asked.iter().all(|a| a.done) {
            self.gathering = false;
            self.news.push_back(News::Gathered);
            self.settle();
        }
    }

    /// The peer's name and password.
    pub fn set_remote(&mut self, ufrag: String, password: String, lite: bool, now: Instant) {
        if self.remote.as_ref().is_some_and(|r| r.0 == ufrag && r.1 == password) {
            return;
        }
        if self.remote.is_some() {
            self.remotes.clear();
            self.pairs.clear();
            self.open.clear();
            self.path_is_new = false;
            self.no_more = false;
        }
        self.lite = lite;
        self.remote = Some((ufrag, password));
        self.since = (!self.remotes.is_empty()).then_some(now);
        for (socket, relay, from, priority, chosen) in std::mem::take(&mut self.early) {
            self.checked(socket, relay, from, priority, chosen, now);
        }
        self.settle();
    }
    pub fn add_remote(&mut self, kind: Kind, address: SocketAddr, priority: u32, now: Instant) {
        if let Some(r) = self.remotes.iter_mut().find(|r| r.address == address) {
            if r.kind == Kind::Peer {
                (r.kind, r.priority) = (kind, priority);
                if let Some((_, p)) = self.path.as_mut().filter(|p| p.1.address == address) {
                    p.kind = kind;
                }
            }
            return;
        }
        self.no_more = false;
        self.since = Some(now);
        self.new_remote(kind, address, priority);
        self.settle();
    }
    fn new_remote(&mut self, kind: Kind, address: SocketAddr, priority: u32) -> usize {
        let c = Candidate { priority, ..self.candidate(kind, address, 0, 0, None) };
        self.remotes.push(c);
        let r = self.remotes.len() - 1;
        for l in 0..self.locals.len() {
            let shown = !self.relay_only || self.locals[l].kind == Kind::Relay;
            if shown && self.locals[l].kind != Kind::Mapped {
                self.pair(l, r);
            }
        }
        r
    }
    pub fn no_more_remotes(&mut self) {
        self.no_more = true;
        self.settle();
    }
    fn pair(&mut self, local: usize, remote: usize) {
        let (l, r) = (&self.locals[local], &self.remotes[remote]);
        if l.address.is_ipv4() != r.address.is_ipv4() || self.pairs.iter().any(|p| (p.local, p.remote) == (local, remote)) {
            return;
        }
        if let (IpAddr::V6(a), IpAddr::V6(b)) = (l.address.ip(), r.address.ip()) {
            if a.is_unicast_link_local() != b.is_unicast_link_local() {
                return;
            }
        }
        self.pairs.push(Pair { local, remote, state: Check::Waiting, next: self.pace, sent: 0, chosen: false, asked_for: false });
    }
    fn weight(&self, p: &Pair) -> u64 {
        let (l, r) = (self.locals[p.local].priority as u64, self.remotes[p.remote].priority as u64);
        let (g, d) = if self.controlling { (l, r) } else { (r, l) };
        (g.min(d) << 32) + 2 * g.max(d) + (g > d) as u64
    }

    /// Does what is due. Returns when to come back.
    pub fn tick(&mut self, now: Instant) -> Instant {
        let far = now + Duration::from_secs(5);
        let mut next = far;
        for i in 0..self.asked.len() {
            if !self.asked[i].done {
                if self.asked[i].next <= now {
                    self.ask(i, now);
                }
                if !self.asked[i].done {
                    next = next.min(self.asked[i].next);
                }
            }
        }
        self.gathered();
        for i in 0..self.relays.len() {
            self.look_after(i, now);
            next = next.min(self.relays[i].renew);
        }
        self.open.retain(|_, o| now - o.at < PATIENCE);
        if let Some((name, _)) = self.remote.clone() {
            if self.pace <= now && !self.lite || self.pace <= now && self.controlling {
                let due = |p: &&Pair| matches!(p.state, Check::Waiting | Check::Running) && p.next <= now || p.asked_for;
                let best = self.pairs.iter().enumerate().filter(|(_, p)| due(p)).max_by_key(|(_, p)| (p.asked_for, p.sent == 0, self.weight(p)));
                if let Some((i, _)) = best {
                    self.check(i, &name, now);
                    self.pace = now + PACE;
                    next = next.min(self.pace);
                }
            } else if self.pace > now {
                next = next.min(self.pace);
            }
            for p in &self.pairs {
                if matches!(p.state, Check::Waiting | Check::Running) {
                    next = next.min(p.next.max(self.pace));
                }
            }
            if let Some((l, r)) = self.path.clone() {
                if self.path_is_new && self.confirm <= now {
                    let at = |c: &Candidate, all: &[Candidate]| all.iter().position(|x| x.address == c.address && x.relay == c.relay);
                    if let (Some(l), Some(r)) = (at(&l, &self.locals), at(&r, &self.remotes)) {
                        self.send_check((l, r), &name, self.controlling, now);
                    }
                    self.confirm = now + Duration::from_millis(if now - self.heard > Duration::from_secs(3) { 500 } else { 2000 });
                }
                next = next.min(self.confirm.max(now + PACE));
            }
        }
        self.judge(now);
        next.max(now)
    }
    /// How things stand.
    fn judge(&mut self, now: Instant) {
        if self.path_is_new {
            let quiet = now - self.heard;
            if quiet > PATIENCE {
                self.set_state(State::Failed);
                self.path = None;
                self.path_is_new = false;
                self.since = None;
                for p in &mut self.pairs {
                    p.state = Check::Bad;
                }
            } else if quiet > Duration::from_secs(5) {
                self.set_state(State::Disconnected);
            } else if self.state == State::Disconnected {
                self.set_state(State::Connected);
                self.settle();
            }
        } else if self.since.is_some_and(|s| now - s > PATIENCE) {
            for p in &mut self.pairs {
                if p.state != Check::Good {
                    p.state = Check::Bad;
                }
            }
            if !self.pairs.iter().any(|p| p.state == Check::Good) {
                self.set_state(State::Failed);
            }
        }
    }
    fn settle(&mut self) {
        let all = |a: &Agent| a.pairs.iter().all(|p| matches!(p.state, Check::Good | Check::Bad));
        match self.state {
            State::New if self.remote.is_some() && !self.remotes.is_empty() => self.set_state(State::Checking),
            State::Connected if self.no_more && !self.gathering && all(self) => self.set_state(State::Completed),
            State::Failed if !self.path_is_new && self.pairs.iter().any(|p| p.state == Check::Waiting) => self.set_state(State::Checking),
            _ => {}
        }
    }
    fn set_state(&mut self, s: State) {
        if self.state != s {
            self.state = s;
            self.news.push_back(News::State(s));
        }
    }

    // ---- checks ----

    fn check(&mut self, i: usize, name: &str, now: Instant) {
        let p = &mut self.pairs[i];
        p.asked_for = false;
        p.sent += 1;
        p.next = now + Duration::from_millis(match p.sent {
            0..=1 => 50,
            2..=4 => 150,
            5..=12 => 400,
            _ => 1000,
        });
        if p.state != Check::Good {
            p.state = Check::Running;
        }
        let chosen = self.controlling && self.pairs[i].state == Check::Good;
        let pair = (self.pairs[i].local, self.pairs[i].remote);
        self.send_check(pair, name, chosen, now);
    }
    fn send_check(&mut self, pair: (usize, usize), name: &str, chosen: bool, now: Instant) {
        let Some((_, password)) = self.remote.clone() else { return };
        let (l, r) = (self.locals[pair.0].clone(), self.remotes[pair.1].address);
        let priority = Kind::Peer.preference() << 24 | l.priority & 0xff_ffff;
        let mut m = Message::request(stun::BINDING).with(stun::USERNAME, format!("{name}:{}", self.ufrag)).with(stun::PRIORITY, priority.to_be_bytes());
        m = m.with(if self.controlling { stun::CONTROLLING } else { stun::CONTROLLED }, self.tie.to_be_bytes());
        if chosen {
            m = m.with(stun::USE_CANDIDATE, []);
        }
        self.open.insert(m.id, Open { pair, chosen, at: now, controlling: self.controlling });
        self.counts.sent += 1;
        self.transmit(&l, r, m.write(Some(password.as_bytes())), now);
    }
    /// Sends something from a local candidate.
    fn transmit(&mut self, l: &Candidate, to: SocketAddr, p: Vec<u8>, now: Instant) {
        match l.relay {
            Some(r) => self.relay(r, to, p, now),
            None => self.out.push_back((l.socket, to, p)),
        }
    }

    /// Deals with a STUN message. Returns what a relay passed on, if that is
    /// something else.
    pub fn receive(&mut self, socket: usize, from: SocketAddr, p: &[u8], now: Instant) -> Option<Vec<u8>> {
        self.receive_by(socket, None, from, p, now)
    }
    fn receive_by(&mut self, socket: usize, relay: Option<usize>, from: SocketAddr, p: &[u8], now: Instant) -> Option<Vec<u8>> {
        let m = Message::read(p)?;
        match (m.method, m.class) {
            (stun::BINDING, Class::Request) => {
                self.answer(socket, relay, from, &m, p, now);
                None
            }
            (stun::BINDING, Class::Success | Class::Error) if self.open.contains_key(&m.id) => {
                self.answered(from, &m, p, now);
                None
            }
            (stun::DATA, Class::Indication) if relay.is_none() => {
                let r = self.relays.iter().position(|r| r.server == from)?;
                let (peer, data) = (m.address(stun::PEER_ADDRESS)?, m.get(stun::PAYLOAD)?);
                if stun::is_stun(data) {
                    return self.receive_by(socket, Some(r), peer, data, now);
                }
                Some(data.to_vec())
            }
            (_, Class::Success | Class::Error) => {
                self.served(from, &m, now);
                None
            }
            _ => None,
        }
    }
    fn answer(&mut self, socket: usize, relay: Option<usize>, from: SocketAddr, m: &Message, p: &[u8], now: Instant) {
        let Some(name) = m.text(stun::USERNAME) else { return };
        let mine = name.split(':').next().unwrap_or_default();
        let known = [Some((self.ufrag.clone(), self.password.clone())), self.old.clone()];
        let Some((ufrag, password)) = known.into_iter().flatten().find(|k| k.0 == mine) else { return };
        if !m.is_signed(p, password.as_bytes()) {
            return;
        }
        self.counts.received += 1;
        let local = self.locals.iter().find(|l| l.relay == relay && l.kind != Kind::Mapped && (relay.is_some() || l.socket == socket)).cloned();
        let Some(local) = local else { return };
        // Both think that they decide.
        let theirs = m.long(stun::CONTROLLING).filter(|_| self.controlling).or_else(|| m.long(stun::CONTROLLED).filter(|_| !self.controlling));
        if let Some(theirs) = theirs {
            if (self.tie >= theirs) == self.controlling {
                let e = Message::new(stun::BINDING, Class::Error, m.id).with(stun::ERROR, [&[0, 0, 4, 87][..], b"Role Conflict"].concat());
                return self.transmit(&local, from, e.write(Some(password.as_bytes())), now);
            }
            self.set_role(!self.controlling);
            self.news.push_back(News::Role(self.controlling));
        }
        let r = Message::new(stun::BINDING, Class::Success, m.id).with_address(stun::MAPPED_ADDRESS, from);
        self.counts.answers_sent += 1;
        self.transmit(&local, from, r.write(Some(password.as_bytes())), now);
        if ufrag != self.ufrag {
            return;
        }
        let (priority, chosen) = (m.number(stun::PRIORITY).unwrap_or(0), m.get(stun::USE_CANDIDATE).is_some());
        if self.remote.is_none() {
            self.early.push((socket, relay, from, priority, chosen));
            return;
        }
        self.checked(socket, relay, from, priority, chosen, now);
    }
    /// The peer has checked a pair, so it is worth a check from here as well.
    fn checked(&mut self, socket: usize, relay: Option<usize>, from: SocketAddr, priority: u32, chosen: bool, now: Instant) {
        let Some(l) = self.locals.iter().position(|l| l.relay == relay && l.kind != Kind::Mapped && (relay.is_some() || l.socket == socket)) else { return };
        let r = match self.remotes.iter().position(|r| r.address == from) {
            Some(r) => r,
            None => {
                self.since.get_or_insert(now);
                self.new_remote(Kind::Peer, from, priority)
            }
        };
        self.pair(l, r);
        let Some(p) = self.pairs.iter_mut().find(|p| (p.local, p.remote) == (l, r)) else { return };
        p.chosen |= chosen && !self.controlling;
        match p.state {
            Check::Good if p.chosen => self.choose(now),
            Check::Good => {}
            _ => {
                p.asked_for = true;
                p.state = Check::Running;
            }
        }
        if self.path.as_ref().is_some_and(|(pl, pr)| pr.address == from && pl.relay == relay) {
            // It is still there, which counts as well as an answer.
            self.heard = now;
        }
        self.settle();
    }
    fn answered(&mut self, from: SocketAddr, m: &Message, p: &[u8], now: Instant) {
        let Some((_, password)) = &self.remote else { return };
        if !m.is_signed(p, password.as_bytes()) {
            return;
        }
        let Some(open) = self.open.remove(&m.id) else { return };
        let Some(i) = self.pairs.iter().position(|p| (p.local, p.remote) == open.pair) else { return };
        if m.class == Class::Error {
            if m.error().is_some_and(|e| e.0 == 487) {
                if self.controlling == open.controlling {
                    self.set_role(!open.controlling);
                    self.news.push_back(News::Role(self.controlling));
                }
                self.pairs[i].asked_for = true;
            } else {
                self.pairs[i].state = Check::Bad;
            }
            return;
        }
        if self.remotes[open.pair.1].address != from {
            return;
        }
        let trip = (now - open.at).as_secs_f64();
        self.counts.answers_received += 1;
        self.counts.round_trip = trip;
        self.counts.all_round_trips += trip;
        if self.path.as_ref().is_some_and(|p| p.1.address == from) {
            self.heard = now;
        }
        let first = self.pairs[i].state != Check::Good;
        self.pairs[i].state = Check::Good;
        if self.controlling {
            if open.chosen {
                self.pairs[i].chosen = true;
            } else if first {
                // The first good way is taken, and better ones later.
                let better = !self.pairs.iter().any(|p| p.chosen && self.weight(p) > self.weight(&self.pairs[i]));
                self.pairs[i].asked_for = better;
            }
        }
        if self.pairs[i].chosen {
            self.choose(now);
        }
        self.settle();
    }
    fn choose(&mut self, now: Instant) {
        let good = self.pairs.iter().filter(|p| p.chosen && p.state == Check::Good).max_by_key(|p| self.weight(p));
        let Some(p) = good else { return };
        let (l, r) = (self.locals[p.local].clone(), self.remotes[p.remote].clone());
        if self.path_is_new && self.path.as_ref().is_some_and(|(a, b)| (a.address, b.address) == (l.address, r.address)) {
            return;
        }
        self.heard = now;
        self.confirm = now + Duration::from_secs(1);
        self.path = Some((l.clone(), r.clone()));
        self.path_is_new = true;
        self.news.push_back(News::Selected(l, r));
        if !matches!(self.state, State::Connected | State::Completed) {
            self.set_state(State::Connected);
        }
        self.settle();
    }
    pub fn set_role(&mut self, controlling: bool) {
        if self.controlling != controlling {
            self.controlling = controlling;
            for p in &mut self.pairs {
                p.chosen = false;
                p.asked_for |= controlling && p.state == Check::Good;
            }
        }
    }
    /// Sends the peer something, if there is a way.
    pub fn send(&mut self, p: Vec<u8>, now: Instant) -> bool {
        let Some((l, r)) = self.path.clone() else { return false };
        self.transmit(&l, r.address, p, now);
        true
    }
    pub fn is_open(&self) -> bool {
        self.path.is_some()
    }

    // ---- servers ----

    fn ask(&mut self, i: usize, now: Instant) {
        let a = &mut self.asked[i];
        if a.sent >= 7 {
            a.done = true;
            let url = a.server.url.clone();
            self.news.push_back(News::ServerError(url, 701, "STUN allocate request timed out.".into()));
            return;
        }
        a.next = now + Duration::from_millis(250 << a.sent.min(4));
        a.sent += 1;
        let m = match &a.server.account {
            None => Message::new(stun::BINDING, Class::Request, a.id),
            Some((name, _)) => {
                let m = Message::new(stun::ALLOCATE, Class::Request, a.id).with(stun::REQUESTED_TRANSPORT, [17, 0, 0, 0]);
                match &a.realm {
                    Some((realm, nonce)) => m.with(stun::USERNAME, name.as_bytes()).with(stun::REALM, realm.as_bytes()).with(stun::NONCE, nonce.clone()),
                    None => m,
                }
            }
        };
        let key = match (&a.server.account, &a.realm) {
            (Some((name, password)), Some((realm, _))) => Some(stun::account_key(name, realm, password)),
            _ => None,
        };
        self.out.push_back((a.socket, a.server.address, m.write(key.as_deref())));
    }
    /// A server has answered.
    fn served(&mut self, from: SocketAddr, m: &Message, now: Instant) {
        let Some(i) = self.asked.iter().position(|a| a.id == m.id && a.server.address == from && !a.done) else {
            return self.kept(from, m);
        };
        let nth = self.locals.iter().filter(|l| l.kind == Kind::Host).position(|l| l.socket == self.asked[i].socket).unwrap_or(0);
        let a = &mut self.asked[i];
        let (socket, url) = (a.socket, Some(a.server.url.clone()));
        if m.class == Class::Error {
            let (code, text) = m.error().unwrap_or((701, String::new()));
            // It wants to know who asks.
            if matches!(code, 401 | 438) && a.server.account.is_some() && a.sent < 6 {
                if let (Some(realm), Some(nonce)) = (m.text(stun::REALM), m.get(stun::NONCE)) {
                    if a.realm.is_none() || code == 438 {
                        a.realm = Some((realm, nonce.to_vec()));
                        a.id = crate::random();
                        a.next = now;
                        return;
                    }
                }
            }
            a.done = true;
            self.news.push_back(News::ServerError(url.unwrap_or_default(), code, text));
            return self.gathered();
        }
        a.done = true;
        let host = self.locals.iter().find(|l| l.kind == Kind::Host && l.socket == socket).cloned();
        let hidden = host.as_ref().is_some_and(|h| h.name.is_some());
        let zero = |a: SocketAddr| if a.is_ipv4() { SocketAddr::from(([0, 0, 0, 0], 0)) } else { SocketAddr::from(([0u16; 8], 0)) };
        if let Some(mapped) = m.mapped() {
            if host.as_ref().is_some_and(|h| h.address != mapped) {
                let related = host.map(|h| if hidden { zero(h.address) } else { h.address });
                let c = self.candidate(Kind::Mapped, mapped, socket, nth, None);
                self.found(Candidate { related, url: url.clone(), ..c });
            }
            let a = &self.asked[i];
            if let (Some(relayed), Some((name, password)), Some((realm, nonce))) = (m.address(stun::RELAYED_ADDRESS), a.server.account.clone(), a.realm.clone()) {
                let life = m.number(stun::LIFETIME).unwrap_or(600) as u64;
                let key = stun::account_key(&name, &realm, &password);
                let server = a.server.address;
                let renew = now + Duration::from_secs(life.saturating_sub(60).max(10));
                self.relays.push(Relay { socket, server, name, key, realm, nonce, renew, allowed: HashMap::new(), waiting: VecDeque::new() });
                let c = self.candidate(Kind::Relay, relayed, socket, nth, Some(self.relays.len() - 1));
                self.found(Candidate { related: Some(if hidden { zero(mapped) } else { mapped }), url, ..c });
            }
        }
        self.gathered();
    }
    /// An answer to a request that keeps a relay going.
    fn kept(&mut self, from: SocketAddr, m: &Message) {
        let Some(r) = self.relays.iter_mut().position(|r| r.server == from) else { return };
        if m.class == Class::Error {
            if let Some(nonce) = m.get(stun::NONCE).filter(|_| m.error().is_some_and(|e| e.0 == 438)) {
                // It is to be asked again with another word.
                self.relays[r].nonce = nonce.to_vec();
                self.relays[r].allowed.clear();
                self.relays[r].renew = Instant::now();
            }
            return;
        }
        if m.method == stun::PERMISSION {
            for (to, p) in std::mem::take(&mut self.relays[r].waiting) {
                self.wrap(r, to, p);
            }
        }
    }
    fn manage(&mut self, i: usize, m: Message) {
        let r = &self.relays[i];
        let m = m.with(stun::USERNAME, r.name.as_bytes()).with(stun::REALM, r.realm.as_bytes()).with(stun::NONCE, r.nonce.clone());
        self.out.push_back((r.socket, r.server, m.write(Some(&r.key))));
    }
    fn look_after(&mut self, i: usize, now: Instant) {
        if self.relays[i].renew <= now {
            self.relays[i].renew = now + Duration::from_secs(300);
            self.manage(i, Message::request(stun::REFRESH).with(stun::LIFETIME, 600u32.to_be_bytes()));
        }
    }
    fn relay(&mut self, i: usize, to: SocketAddr, p: Vec<u8>, now: Instant) {
        let left = self.relays[i].allowed.get(&to.ip()).map(|t| t.saturating_duration_since(now));
        if left.is_none_or(|l| l < Duration::from_secs(60)) {
            self.relays[i].allowed.insert(to.ip(), now + Duration::from_secs(300));
            self.manage(i, Message::request(stun::PERMISSION).with_address(stun::PEER_ADDRESS, to));
        }
        if left.is_none() {
            if self.relays[i].waiting.len() < 50 {
                self.relays[i].waiting.push_back((to, p));
            }
            return;
        }
        self.wrap(i, to, p);
    }
    fn wrap(&mut self, i: usize, to: SocketAddr, p: Vec<u8>) {
        let m = Message::new(stun::SEND, Class::Indication, crate::random()).with_address(stun::PEER_ADDRESS, to).with(stun::PAYLOAD, p);
        self.out.push_back((self.relays[i].socket, self.relays[i].server, m.write(None)));
    }
    /// Gives the addresses on servers back.
    pub fn close(&mut self) {
        for i in 0..self.relays.len() {
            self.manage(i, Message::request(stun::REFRESH).with(stun::LIFETIME, 0u32.to_be_bytes()));
        }
        self.relays.clear();
    }
}
