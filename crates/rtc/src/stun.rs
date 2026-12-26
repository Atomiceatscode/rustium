//! STUN messages (RFC 8489), with what ICE (RFC 8445) and TURN (RFC 8656) add.

use aws_lc_rs::hmac;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

pub const COOKIE: u32 = 0x2112_a442;

pub const BINDING: u16 = 0x001;
pub const ALLOCATE: u16 = 0x003;
pub const REFRESH: u16 = 0x004;
pub const SEND: u16 = 0x006;
pub const DATA: u16 = 0x007;
pub const PERMISSION: u16 = 0x008;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    Request,
    Indication,
    Success,
    Error,
}

pub const USERNAME: u16 = 0x0006;
const INTEGRITY: u16 = 0x0008;
pub const ERROR: u16 = 0x0009;
pub const LIFETIME: u16 = 0x000d;
pub const PEER_ADDRESS: u16 = 0x0012;
pub const PAYLOAD: u16 = 0x0013;
pub const REALM: u16 = 0x0014;
pub const NONCE: u16 = 0x0015;
pub const RELAYED_ADDRESS: u16 = 0x0016;
pub const REQUESTED_TRANSPORT: u16 = 0x0019;
pub const MAPPED_ADDRESS: u16 = 0x0020;
pub const PRIORITY: u16 = 0x0024;
pub const USE_CANDIDATE: u16 = 0x0025;
const OLD_MAPPED_ADDRESS: u16 = 0x0001;
const FINGERPRINT: u16 = 0x8028;
pub const CONTROLLED: u16 = 0x8029;
pub const CONTROLLING: u16 = 0x802a;

pub type Id = [u8; 12];

#[derive(Clone, Debug)]
pub struct Message {
    pub method: u16,
    pub class: Class,
    pub id: Id,
    pub attrs: Vec<(u16, Vec<u8>)>,
    /// How much of the packet the integrity value covers, and that value.
    signed: Option<(usize, [u8; 20])>,
}

/// Whether a packet that came in on a shared socket is a STUN message.
pub fn is_stun(p: &[u8]) -> bool {
    p.len() >= 20 && p[0] < 4 && p[4..8] == COOKIE.to_be_bytes()
}

impl Message {
    pub fn new(method: u16, class: Class, id: Id) -> Message {
        Message { method, class, id, attrs: Vec::new(), signed: None }
    }
    pub fn request(method: u16) -> Message {
        Message::new(method, Class::Request, crate::random())
    }
    pub fn with(mut self, kind: u16, value: impl Into<Vec<u8>>) -> Message {
        self.attrs.push((kind, value.into()));
        self
    }
    pub fn with_address(self, kind: u16, a: SocketAddr) -> Message {
        let v = mixed(a, &self.id);
        self.with(kind, v)
    }
    pub fn get(&self, kind: u16) -> Option<&[u8]> {
        self.attrs.iter().find(|a| a.0 == kind).map(|a| &a.1[..])
    }
    pub fn text(&self, kind: u16) -> Option<String> {
        self.get(kind).map(|v| String::from_utf8_lossy(v).into_owned())
    }
    pub fn number(&self, kind: u16) -> Option<u32> {
        Some(u32::from_be_bytes(self.get(kind)?.get(..4)?.try_into().ok()?))
    }
    pub fn long(&self, kind: u16) -> Option<u64> {
        Some(u64::from_be_bytes(self.get(kind)?.get(..8)?.try_into().ok()?))
    }
    pub fn address(&self, kind: u16) -> Option<SocketAddr> {
        unmixed(self.get(kind)?, &self.id, true)
    }
    /// The address from which a server saw the request come.
    pub fn mapped(&self) -> Option<SocketAddr> {
        self.address(MAPPED_ADDRESS).or_else(|| unmixed(self.get(OLD_MAPPED_ADDRESS)?, &self.id, false))
    }
    /// The code of an error, and what is said about it.
    pub fn error(&self) -> Option<(u16, String)> {
        let v = self.get(ERROR).filter(|v| v.len() >= 4)?;
        Some(((v[2] & 7) as u16 * 100 + v[3] as u16, String::from_utf8_lossy(&v[4..]).into_owned()))
    }

    pub fn read(p: &[u8]) -> Option<Message> {
        if !is_stun(p) {
            return None;
        }
        let kind = u16::from_be_bytes([p[0], p[1]]);
        let class = match (kind >> 4 & 1) | (kind >> 7 & 2) {
            0 => Class::Request,
            1 => Class::Indication,
            2 => Class::Success,
            _ => Class::Error,
        };
        let method = kind & 0xf | kind >> 1 & 0x70 | kind >> 2 & 0xf80;
        let len = u16::from_be_bytes([p[2], p[3]]) as usize;
        let body = p.get(..20 + len)?;
        let mut m = Message::new(method, class, p[8..20].try_into().ok()?);
        let mut at = 20;
        while at + 4 <= body.len() {
            let kind = u16::from_be_bytes([body[at], body[at + 1]]);
            let n = u16::from_be_bytes([body[at + 2], body[at + 3]]) as usize;
            let v = body.get(at + 4..at + 4 + n)?;
            match kind {
                INTEGRITY if m.signed.is_none() => m.signed = Some((at, v.try_into().ok()?)),
                FINGERPRINT if (crc32fast::hash(&body[..at]) ^ 0x5354_554e).to_be_bytes() != *v => return None,
                FINGERPRINT => {}
                // What follows the integrity value is not covered by it.
                _ if m.signed.is_some() => {}
                _ => m.attrs.push((kind, v.to_vec())),
            }
            at += 4 + n.next_multiple_of(4);
        }
        Some(m)
    }
    /// Whether the message, which was read from `p`, was signed with a key.
    pub fn is_signed(&self, p: &[u8], key: &[u8]) -> bool {
        let Some((at, value)) = &self.signed else { return false };
        let mut covered = p[..*at].to_vec();
        covered[2..4].copy_from_slice(&((at + 24 - 20) as u16).to_be_bytes());
        sign(key, &covered) == *value
    }

    pub fn write(&self, key: Option<&[u8]>) -> Vec<u8> {
        let class = match self.class {
            Class::Request => 0,
            Class::Indication => 0x10,
            Class::Success => 0x100,
            Class::Error => 0x110,
        };
        let m = self.method;
        let kind = m & 0xf | (m & 0x70) << 1 | (m & 0xf80) << 2 | class;
        let mut p = Vec::with_capacity(128);
        p.extend(kind.to_be_bytes());
        p.extend([0, 0]);
        p.extend(COOKIE.to_be_bytes());
        p.extend(self.id);
        for (kind, v) in &self.attrs {
            put(&mut p, *kind, v);
        }
        let size = |p: &mut Vec<u8>, more: usize| {
            let n = (p.len() - 20 + more) as u16;
            p[2..4].copy_from_slice(&n.to_be_bytes());
        };
        if let Some(key) = key {
            size(&mut p, 24);
            let s = sign(key, &p);
            put(&mut p, INTEGRITY, &s);
        }
        size(&mut p, 8);
        let crc = crc32fast::hash(&p) ^ 0x5354_554e;
        put(&mut p, FINGERPRINT, &crc.to_be_bytes());
        p
    }
}

fn put(p: &mut Vec<u8>, kind: u16, v: &[u8]) {
    p.extend(kind.to_be_bytes());
    p.extend((v.len() as u16).to_be_bytes());
    p.extend(v);
    p.resize(p.len().next_multiple_of(4), 0);
}
fn sign(key: &[u8], data: &[u8]) -> [u8; 20] {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, key);
    hmac::sign(&key, data).as_ref().try_into().unwrap_or_default()
}
/// The key of an account at a TURN server.
pub fn account_key(name: &str, realm: &str, password: &str) -> Vec<u8> {
    crate::md5::md5(format!("{name}:{realm}:{password}").as_bytes()).to_vec()
}

/// Addresses are mixed with the start of the message, so that routers that
/// rewrite addresses in packets leave them alone.
fn mixed(a: SocketAddr, id: &Id) -> Vec<u8> {
    let mask = mask(id);
    let mut v = vec![0, if a.is_ipv4() { 1 } else { 2 }];
    v.extend((a.port() ^ (COOKIE >> 16) as u16).to_be_bytes());
    match a.ip() {
        IpAddr::V4(i) => v.extend(i.octets().iter().zip(mask).map(|(a, b)| a ^ b)),
        IpAddr::V6(i) => v.extend(i.octets().iter().zip(mask).map(|(a, b)| a ^ b)),
    }
    v
}
fn mask(id: &Id) -> [u8; 16] {
    let mut m = [0; 16];
    m[..4].copy_from_slice(&COOKIE.to_be_bytes());
    m[4..].copy_from_slice(id);
    m
}
fn unmixed(v: &[u8], id: &Id, is_mixed: bool) -> Option<SocketAddr> {
    let mask = if is_mixed { mask(id) } else { [0; 16] };
    let port = u16::from_be_bytes([*v.get(2)?, *v.get(3)?]) ^ u16::from_be_bytes([mask[0], mask[1]]);
    let rest: Vec<u8> = v[4..].iter().zip(mask).map(|(a, b)| a ^ b).collect();
    let ip = match v[1] {
        1 => IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(rest.get(..4)?).ok()?)),
        2 => IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(rest.get(..16)?).ok()?)),
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}
