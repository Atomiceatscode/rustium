//! Data channels: messages over SCTP inside of DTLS (RFC 8831), and how their
//! sides agree on them (RFC 8832).

use bytes::Bytes;
use sctp_proto::{Association, AssociationHandle, ClientConfig, DatagramEvent, Endpoint, EndpointConfig, Event, Payload, PayloadProtocolIdentifier as Ppi, ReliabilityType, ServerConfig, StreamEvent, TransportConfig};
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

/// How a channel deals with messages that get lost.
#[derive(Clone, Debug, Default)]
pub struct Channel {
    pub label: String,
    pub protocol: String,
    pub unordered: bool,
    pub max_life: Option<u16>,
    pub max_again: Option<u16>,
    /// Both sides have agreed on it by other means.
    pub negotiated: bool,
    pub priority: u16,
}

pub enum Told {
    Open,
    /// The association is gone, with or without an error.
    Lost(bool),
    Channel(u16, Channel),
    ChannelOpen(u16),
    Message(u16, bool, Vec<u8>),
    /// That many bytes are still to be sent.
    Waiting(u16, usize),
    Closed(u16),
}

struct Stream {
    how: Channel,
    ready: bool,
    waiting: VecDeque<(Ppi, Bytes, usize)>,
    queued: usize,
    told: usize,
    closing: bool,
    reset: bool,
}

pub struct Sctp {
    endpoint: Endpoint,
    handle: Option<AssociationHandle>,
    association: Option<Association>,
    streams: HashMap<u16, Stream>,
    is_open: bool,
    pub told: Vec<Told>,
}

fn peer() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 5000))
}
/// How much one stream may hand to SCTP at once.
const ROOM: usize = 1 << 20;

impl Sctp {
    pub fn new(client: bool, ports: (u16, u16), max: u32, now: Instant) -> Sctp {
        let t = TransportConfig::default()
            .with_max_receive_message_size(262_144)
            .with_max_send_message_size(if max == 0 { u32::MAX } else { max })
            .with_max_receive_buffer_size(4 << 20)
            .with_max_init_retransmits(None)
            .with_rto_initial_ms(500)
            .with_rto_min_ms(200)
            .with_rto_max_ms(10_000)
            .with_local_port(ports.0)
            .with_remote_port(ports.1);
        let t = Arc::new(t);
        let mut server = ServerConfig::new();
        server.transport = t.clone();
        let mut endpoint = Endpoint::new(Arc::new(EndpointConfig::new()), Some(Arc::new(server)));
        let mut s = None;
        if client {
            let mut c = ClientConfig::new();
            c.transport = t;
            s = endpoint.connect(now, c, peer()).ok();
        }
        let (handle, association) = s.map_or((None, None), |(h, a)| (Some(h), Some(a)));
        Sctp { endpoint, handle, association, streams: HashMap::new(), is_open: false, told: Vec::new() }
    }

    pub fn receive(&mut self, p: &[u8], now: Instant) {
        match self.endpoint.handle(now, peer(), None, None, Bytes::copy_from_slice(p)) {
            Some((h, DatagramEvent::NewAssociation(a))) if self.association.is_none() => {
                (self.handle, self.association) = (Some(h), Some(a));
            }
            Some((h, DatagramEvent::AssociationEvent(e))) if self.handle == Some(h) => {
                if let Some(a) = &mut self.association {
                    a.handle_event(e);
                }
            }
            _ => {}
        }
    }
    pub fn due(&self) -> Option<Instant> {
        self.association.as_ref()?.poll_timeout()
    }

    pub fn open(&mut self, id: u16, how: Channel) {
        self.streams.insert(id, Stream { how, ready: false, waiting: VecDeque::new(), queued: 0, told: 0, closing: false, reset: false });
        if self.is_open {
            self.start(id);
        }
    }
    fn start(&mut self, id: u16) {
        let (Some(a), Some(s)) = (&mut self.association, self.streams.get_mut(&id)) else { return };
        if s.ready {
            return;
        }
        let _ = a.open_stream(id, Ppi::Binary);
        let Ok(mut stream) = a.stream(id) else { return };
        s.ready = true;
        if !s.how.negotiated {
            // This one is always reliable and in order.
            let (kind, value) = match (s.how.max_again, s.how.max_life) {
                (Some(n), _) => (1, n),
                (_, Some(t)) => (2, t),
                _ => (0, 0),
            };
            let mut p = vec![3, kind | (s.how.unordered as u8) << 7];
            p.extend(s.how.priority.to_be_bytes());
            p.extend((value as u32).to_be_bytes());
            p.extend((s.how.label.len() as u16).to_be_bytes());
            p.extend((s.how.protocol.len() as u16).to_be_bytes());
            p.extend(s.how.label.as_bytes());
            p.extend(s.how.protocol.as_bytes());
            let _ = stream.write_with_ppi(&p, Ppi::Dcep);
        }
        reliability(&mut stream, &s.how);
        self.told.push(Told::ChannelOpen(id));
    }
    pub fn send(&mut self, id: u16, is_text: bool, data: Vec<u8>) {
        let Some(s) = self.streams.get_mut(&id) else { return };
        let n = data.len();
        let (ppi, data) = match (is_text, n) {
            (true, 0) => (Ppi::StringEmpty, vec![0]),
            (false, 0) => (Ppi::BinaryEmpty, vec![0]),
            (true, _) => (Ppi::String, data),
            _ => (Ppi::Binary, data),
        };
        s.queued += n;
        s.told = usize::MAX;
        s.waiting.push_back((ppi, data.into(), n));
    }
    /// Closes a channel when all has been sent.
    pub fn close(&mut self, id: u16) {
        if let Some(s) = self.streams.get_mut(&id) {
            s.closing = true;
        }
        if !self.is_open {
            self.streams.remove(&id);
            self.told.push(Told::Closed(id));
        }
    }
    pub fn shut(&mut self) {
        if let Some(a) = &mut self.association {
            let _ = a.close();
        }
    }

    /// Gets on with what is due, and gives what is to be sent.
    pub fn pump(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let Some(a) = &mut self.association else { return out };
        a.handle_timeout(now);
        loop {
            self.fill();
            let Some(a) = &mut self.association else { return out };
            let mut quiet = true;
            while let Some(t) = a.poll_transmit(now) {
                quiet = false;
                if let Payload::RawEncode(all) = t.payload {
                    out.extend(all.into_iter().map(|b| b.to_vec()));
                }
            }
            while let Some(e) = a.poll_endpoint_event() {
                if let Some(e) = self.handle.and_then(|h| self.endpoint.handle_event(h, e)) {
                    a.handle_event(e);
                }
            }
            while let Some(e) = a.poll() {
                quiet = false;
                self.happened(e);
                let Some(_) = &self.association else { return out };
                break;
            }
            while let Some(t) = self.endpoint.poll_transmit() {
                if let Payload::RawEncode(all) = t.payload {
                    out.extend(all.into_iter().map(|b| b.to_vec()));
                }
            }
            if quiet {
                return out;
            }
        }
    }
    /// Hands SCTP as much as it should have, and closes what is done.
    fn fill(&mut self) {
        let Some(a) = self.association.as_mut().filter(|_| self.is_open) else { return };
        for (&id, s) in &mut self.streams {
            if !s.ready {
                continue;
            }
            let Ok(mut stream) = a.stream(id) else { continue };
            while let Some((ppi, data, n)) = s.waiting.front() {
                if stream.buffered_amount().unwrap_or(0) > ROOM || stream.write_with_ppi(data, *ppi).is_err() {
                    break;
                }
                s.queued -= n;
                s.waiting.pop_front();
            }
            // What fits into the first window has left already, though nobody has
            // said yet that it came.
            let left = s.queued + stream.buffered_amount().ok().filter(|n| *n > 4096).unwrap_or(0);
            if left != s.told {
                s.told = left;
                self.told.push(Told::Waiting(id, left));
            }
            if s.closing && !s.reset && s.waiting.is_empty() {
                s.reset = stream.close().is_ok();
            }
        }
    }
    fn happened(&mut self, e: Event) {
        match e {
            Event::Connected => {
                self.is_open = true;
                self.told.push(Told::Open);
                let mut ids: Vec<u16> = self.streams.keys().copied().collect();
                ids.sort_unstable();
                for id in ids {
                    self.start(id);
                }
            }
            Event::HandshakeFailed { .. } | Event::AssociationLost { .. } => {
                use sctp_proto::AssociationError as E;
                let error = !matches!(&e, Event::AssociationLost { reason: E::ApplicationClosed | E::LocallyClosed | E::AssociationClosed | E::Reset });
                self.is_open = false;
                self.association = None;
                self.told.push(Told::Lost(error));
            }
            Event::Stream(StreamEvent::Readable { id }) => self.read(id),
            Event::Stream(StreamEvent::Opened { .. }) => {
                while let Some(id) = self.association.as_mut().and_then(|a| a.accept_stream().map(|s| s.stream_identifier())) {
                    self.read(id);
                }
            }
            Event::Stream(StreamEvent::Finished { id } | StreamEvent::ResetComplete { id }) | Event::Stream(StreamEvent::ResetFailed { id, .. }) => {
                if let Some(mut s) = self.association.as_mut().and_then(|a| a.stream(id).ok()) {
                    let _ = s.close();
                }
                if self.streams.remove(&id).is_some() {
                    self.told.push(Told::Closed(id));
                }
            }
            _ => {}
        }
    }
    fn read(&mut self, id: u16) {
        loop {
            let Some(a) = &mut self.association else { return };
            let Ok(mut stream) = a.stream(id) else { return };
            let Ok(Some(chunks)) = stream.read_sctp() else { return };
            let mut data = vec![0; chunks.len()];
            let _ = chunks.read(&mut data);
            match chunks.ppi {
                Ppi::Dcep if data.first() == Some(&3) => {
                    let Some(how) = read_open(&data) else { continue };
                    let _ = stream.write_with_ppi(&[2], Ppi::Dcep);
                    reliability(&mut stream, &how);
                    let s = Stream { how: how.clone(), ready: true, waiting: VecDeque::new(), queued: 0, told: 0, closing: false, reset: false };
                    self.streams.insert(id, s);
                    self.told.push(Told::Channel(id, how));
                }
                Ppi::Dcep | Ppi::Unknown => {}
                Ppi::StringEmpty => self.told.push(Told::Message(id, true, Vec::new())),
                Ppi::BinaryEmpty => self.told.push(Told::Message(id, false, Vec::new())),
                p => self.told.push(Told::Message(id, p == Ppi::String, data)),
            }
        }
    }
}
fn reliability(s: &mut sctp_proto::Stream<'_>, how: &Channel) {
    let (kind, value) = match (how.max_again, how.max_life) {
        (Some(n), _) => (ReliabilityType::Rexmit, n),
        (_, Some(t)) => (ReliabilityType::Timed, t),
        _ => (ReliabilityType::Reliable, 0),
    };
    let _ = s.set_reliability_params(how.unordered, kind, value as u32);
}
fn read_open(d: &[u8]) -> Option<Channel> {
    let half = |at: usize| Some(u16::from_be_bytes([*d.get(at)?, *d.get(at + 1)?]));
    let value = u32::from_be_bytes(d.get(4..8)?.try_into().ok()?).min(65535) as u16;
    let (l, p) = (half(8)? as usize, half(10)? as usize);
    let text = |from: usize, n: usize| Some(String::from_utf8_lossy(d.get(from..from + n)?).into_owned());
    let kind = d[1] & 0x7f;
    Some(Channel {
        label: text(12, l)?,
        protocol: text(12 + l, p)?,
        unordered: d[1] & 0x80 != 0,
        max_again: (kind == 1).then_some(value),
        max_life: (kind == 2).then_some(value),
        negotiated: false,
        priority: half(2)?,
    })
}
