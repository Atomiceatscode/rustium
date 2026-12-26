//! Names that stand for addresses of this machine, so that pages do not learn
//! those (mDNS candidates). Others on the same network ask for them by
//! multicast DNS (RFC 6762).

use crate::far;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);

fn known() -> &'static Mutex<HashMap<String, IpAddr>> {
    static ALL: OnceLock<Mutex<HashMap<String, IpAddr>>> = OnceLock::new();
    ALL.get_or_init(Default::default)
}
fn socket() -> Option<UdpSocket> {
    let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None).ok()?;
    s.set_reuse_address(true).ok()?;
    s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, 5353)).into()).ok()?;
    let s: UdpSocket = s.into();
    s.join_multicast_v4(&GROUP, &Ipv4Addr::UNSPECIFIED).ok()?;
    Some(s)
}

/// A name for an address. The same address gets another one each time.
pub fn give(ip: IpAddr) -> String {
    far::or_ask("rtc name", &ip, String::new(), || give_here(ip))
}
fn give_here(ip: IpAddr) -> String {
    let r: [u8; 16] = crate::random();
    let hex: String = r.iter().enumerate().map(|(i, b)| format!("{}{:02x}", if matches!(i, 4 | 6 | 8 | 10) { "-" } else { "" }, if i == 6 { b & 0xf | 0x40 } else if i == 8 { b & 0x3f | 0x80 } else { *b })).collect();
    let name = format!("{hex}.local");
    if let Ok(mut k) = known().lock() {
        k.insert(name.clone(), ip);
    }
    static ANSWERS: OnceLock<()> = OnceLock::new();
    ANSWERS.get_or_init(|| {
        std::thread::spawn(answer);
    });
    name
}
pub fn drop_name(name: &str) {
    if let Some(g) = rustium_gate::gate() {
        return g.tell("rtc drop name", &name.to_string());
    }
    if let Ok(mut k) = known().lock() {
        k.remove(name);
    }
}

/// The name that a packet asks for or tells of, and where what follows begins.
fn read_name(p: &[u8], mut at: usize) -> Option<(String, usize)> {
    let (mut name, mut after, mut jumps) = (String::new(), None, 0);
    loop {
        let n = *p.get(at)? as usize;
        if n == 0 {
            return Some((name, after.unwrap_or(at + 1)));
        }
        if n & 0xc0 == 0xc0 {
            after.get_or_insert(at + 2);
            at = (n & 0x3f) << 8 | *p.get(at + 1)? as usize;
            jumps += 1;
            if jumps > 10 {
                return None;
            }
            continue;
        }
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(&String::from_utf8_lossy(p.get(at + 1..at + 1 + n)?).to_ascii_lowercase());
        at += 1 + n;
    }
}
fn write_name(out: &mut Vec<u8>, name: &str) {
    for l in name.split('.') {
        out.push(l.len().min(63) as u8);
        out.extend(&l.as_bytes()[..l.len().min(63)]);
    }
    out.push(0);
}

/// Answers those who ask for names of this process.
fn answer() {
    let Some(s) = socket() else { return };
    let mut buf = [0; 4096];
    loop {
        let Ok((n, from)) = s.recv_from(&mut buf) else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        let p = &buf[..n];
        if n < 12 || p[2] & 0x80 != 0 {
            continue;
        }
        let (mut at, count) = (12, u16::from_be_bytes([p[4], p[5]]));
        for _ in 0..count.min(20) {
            let Some((name, next)) = read_name(p, at) else { break };
            at = next + 4;
            let ip = known().lock().ok().and_then(|k| k.get(&name).copied());
            let Some(ip) = ip else { continue };
            let mut out = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0];
            write_name(&mut out, &name);
            let data = match ip {
                IpAddr::V4(i) => i.octets().to_vec(),
                IpAddr::V6(i) => i.octets().to_vec(),
            };
            out.extend([0, if ip.is_ipv4() { 1 } else { 28 }, 0x80, 1, 0, 0, 0, 120, 0, data.len() as u8]);
            out.extend(data);
            let _ = s.send_to(&out, SocketAddrV4::new(GROUP, 5353));
            if from.port() != 5353 {
                let _ = s.send_to(&out, from);
            }
        }
    }
}

/// The address behind a name. May take some seconds.
pub fn resolve(name: &str) -> Option<IpAddr> {
    far::or_ask("rtc resolve", &name.to_string(), None, || find(name))
}
fn find(name: &str) -> Option<IpAddr> {
    let name = name.to_ascii_lowercase();
    if let Some(ip) = known().lock().ok().and_then(|k| k.get(&name).copied()) {
        return Some(ip);
    }
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
    let mut q = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    write_name(&mut q, &name);
    q.extend([0, 1, 0x80, 1]);
    let end = Instant::now() + Duration::from_secs(4);
    let mut buf = [0; 4096];
    while Instant::now() < end {
        let _ = s.send_to(&q, SocketAddrV4::new(GROUP, 5353));
        while let Ok((n, _)) = s.recv_from(&mut buf) {
            if let Some(ip) = read_answer(&buf[..n], &name) {
                return Some(ip);
            }
        }
    }
    None
}
fn read_answer(p: &[u8], wanted: &str) -> Option<IpAddr> {
    let count = |i: usize| Some(u16::from_be_bytes([*p.get(i)?, *p.get(i + 1)?]));
    let mut at = 12;
    for _ in 0..count(4)? {
        at = read_name(p, at)?.1 + 4;
    }
    for _ in 0..count(6)? {
        let (name, next) = read_name(p, at)?;
        let (kind, size) = (count(next)?, count(next + 8)? as usize);
        let data = p.get(next + 10..next + 10 + size)?;
        if name == wanted {
            match (kind, size) {
                (1, 4) => return Some(IpAddr::from(<[u8; 4]>::try_from(data).ok()?)),
                (28, 16) => return Some(IpAddr::from(<[u8; 16]>::try_from(data).ok()?)),
                _ => {}
            }
        }
        at = next + 10 + size;
    }
    None
}
