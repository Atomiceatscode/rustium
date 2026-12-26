//! Talking to other browsers without a server between them: the network half
//! of WebRTC. A `Peer` has a thread of its own that looks after some
//! transports, each with its way through the network (ICE), its encryption
//! (DTLS and SRTP), its data channels (SCTP) and its streams of sound and
//! pictures (RTP).
//!
//! What is offered and agreed on, the page's side of it all and the formats of
//! sound and pictures are dealt with elsewhere.

pub mod certificate;
mod ice;
mod md5;
pub mod names;
pub mod rtcp;
pub mod rtp;
mod sctp;
mod srtp;
pub mod streams;
mod stun;
#[cfg(test)]
mod tests;
mod far;
mod transport;

pub use dimpl::DtlsCertificate as Certificate;
pub use far::Network;
pub use ice::{Counts, State};
pub use sctp::{Channel, Told};
pub use transport::Stats;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Instant;

pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    let _ = aws_lc_rs::rand::fill(&mut b);
    b
}

/// A STUN or TURN server.
#[derive(Clone, Debug)]
pub struct Server {
    pub url: String,
    pub host: String,
    pub port: u16,
    pub account: Option<(String, String)>,
}

/// Who gets the packets of some streams.
#[derive(Clone, Debug, Default)]
pub struct Ear {
    pub id: u32,
    pub mid: String,
    pub ssrcs: Vec<u32>,
    /// Streams of packets that are sent again, with those they belong to.
    pub again: Vec<(u32, u32)>,
    pub kinds: Vec<(u8, streams::Coming)>,
    /// Types of packets that are sent again, with those they stand for.
    pub again_kinds: Vec<(u8, u8)>,
    pub mid_extra: u8,
    pub level_extra: u8,
    pub nack: bool,
}

/// What a transport is to do.
pub enum Do {
    Gather { ufrag: String, password: String, servers: Vec<Server>, relay_only: bool, hide: bool },
    Remote { ufrag: String, password: String, lite: bool },
    /// The peer has told of a candidate, as SDP writes it.
    Candidate(String),
    NoMoreCandidates,
    Role(bool),
    Dtls { client: bool, certificate: Certificate, prints: Vec<(String, String)> },
    Sctp { ports: (u16, u16), max: u32 },
    Open(u16, Channel),
    Say(u16, bool, Vec<u8>),
    Shut(u16),
    /// Begins or changes a stream to the peer, or ends it.
    Stream(Box<streams::Plan>),
    EndStream(u32),
    Frame(u32, Box<streams::Frame>),
    Listen(Vec<Ear>),
    WantKey(u32),
    Stats(u64),
    Stop,
}

pub enum News {
    /// A candidate as SDP writes it, with the server it came from.
    Candidate(String, Option<String>),
    Gathered,
    Ice(State),
    Selected(String, String),
    ServerError(String, u16, String),
    Role(bool),
    Dtls(&'static str),
    Certificate(Vec<u8>),
    Data(Told),
    Frame(u32, Box<streams::Got>),
    /// The first packet for an ear came from this stream.
    Heard(u32, u32),
    KeyWanted(u32),
    /// How many bits a second the peer seems to get.
    Rate(u64),
    Bye(u32),
    Stats(u64, Box<Stats>),
}
pub type Tell = Arc<dyn Fn(u32, News) + Send + Sync>;

enum Job {
    Do(u32, Do),
    Packet(u32, usize, SocketAddr, Vec<u8>),
    /// A name has been looked up, for a server or a candidate.
    Server(u32, u32, Server, Option<SocketAddr>),
    Candidate(u32, String, Option<IpAddr>),
    End,
}

/// One connection, with a thread that ends with it.
pub struct Peer {
    jobs: Sender<Job>,
}
impl Peer {
    pub fn new(tell: Tell) -> Peer {
        let (jobs, todo) = channel();
        let own = jobs.clone();
        let run = move || {
            let mut all: Vec<transport::Transport> = Vec::new();
            let mut wake = Instant::now();
            loop {
                let job = match todo.recv_timeout(wake.saturating_duration_since(Instant::now())) {
                    Ok(Job::End) | Err(RecvTimeoutError::Disconnected) => break,
                    Ok(j) => Some(j),
                    Err(RecvTimeoutError::Timeout) => None,
                };
                let now = Instant::now();
                // Those that wait already are taken together.
                let mut next = job;
                let mut n = 0;
                let mut over = false;
                while let Some(j) = next.take() {
                    let id = match &j {
                        Job::Do(t, _) | Job::Packet(t, ..) | Job::Server(t, ..) | Job::Candidate(t, ..) => *t,
                        Job::End => {
                            over = true;
                            break;
                        }
                    };
                    let i = all.iter().position(|t| t.id == id).unwrap_or_else(|| {
                        all.push(transport::Transport::new(id, tell.clone(), own.clone(), now));
                        all.len() - 1
                    });
                    all[i].take(j, now);
                    n += 1;
                    if n < 64 {
                        next = todo.try_recv().ok();
                    }
                }
                if over {
                    break;
                }
                wake = all.iter_mut().map(|t| t.pump(now)).min().unwrap_or(now + std::time::Duration::from_secs(3600));
            }
            for t in &mut all {
                t.stop();
            }
        };
        let _ = std::thread::Builder::new().name("rtc".into()).spawn(run);
        Peer { jobs }
    }
    pub fn line(&self) -> Line {
        Line(self.jobs.clone())
    }
    pub fn tell(&self, transport: u32, what: Do) {
        let _ = self.jobs.send(Job::Do(transport, what));
    }
}
/// A way for other threads to have a peer do something.
#[derive(Clone)]
pub struct Line(Sender<Job>);
impl Line {
    pub fn tell(&self, transport: u32, what: Do) {
        let _ = self.0.send(Job::Do(transport, what));
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.jobs.send(Job::End);
    }
}

fn look_up(host: &str, port: u16) -> Option<SocketAddr> {
    far::or_ask("rtc look up", &(host.to_string(), port), None, || {
        let all: Vec<SocketAddr> = (host, port).to_socket_addrs().ok()?.collect();
        all.iter().find(|a| a.is_ipv4()).or(all.first()).copied()
    })
}

/// The addresses that this machine reaches others from. Nothing is sent for
/// this.
fn own_addresses() -> Vec<IpAddr> {
    far::or_ask("rtc own", &(), Vec::new(), find_addresses)
}
fn find_addresses() -> Vec<IpAddr> {
    let ask = |from: SocketAddr, to: SocketAddr| {
        let s = UdpSocket::bind(from).ok()?;
        s.connect(to).ok()?;
        Some(s.local_addr().ok()?.ip()).filter(|i| !i.is_unspecified() && !i.is_loopback())
    };
    let four = ask((Ipv4Addr::UNSPECIFIED, 0).into(), (Ipv4Addr::new(192, 0, 2, 1), 9).into());
    let six = ask((Ipv6Addr::UNSPECIFIED, 0).into(), (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1), 9).into());
    let all: Vec<IpAddr> = four.into_iter().chain(six).collect();
    if all.is_empty() { vec![Ipv4Addr::LOCALHOST.into()] } else { all }
}
