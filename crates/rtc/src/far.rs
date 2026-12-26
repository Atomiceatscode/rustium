//! Sockets for packets, which another process has if this one may not (see
//! `rustium_gate`), and the names and addresses that only it can find out.

use crate::names;
use rustium_gate::{gate, pack, unpack, Gate, Pack};
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
/// How long `receive` waits.
const PAUSE: Duration = Duration::from_millis(500);

type Packet = (SocketAddr, Vec<u8>);
pub enum Udp {
    Own(UdpSocket),
    /// What has arrived, and the number that the other process knows it by.
    Far(Arc<Gate>, u32, Mutex<Receiver<Packet>>, SocketAddr),
}
impl Udp {
    pub fn bind(ip: IpAddr) -> io::Result<Udp> {
        let Some(g) = gate() else {
            let s = UdpSocket::bind((ip, 0))?;
            s.set_read_timeout(Some(PAUSE))?;
            let _ = socket2::SockRef::from(&s).set_recv_buffer_size(1 << 20);
            let _ = socket2::SockRef::from(&s).set_send_buffer_size(1 << 20);
            return Ok(Udp::Own(s));
        };
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        let ear = g.hear(move |p: Packet| lock(&tx).send(p).is_ok());
        match g.ask::<Option<SocketAddr>>("rtc bind", &(ip, ear)) {
            Some(Some(at)) => Ok(Udp::Far(g.clone(), ear, Mutex::new(rx), at)),
            _ => {
                g.forget(ear);
                Err(io::ErrorKind::AddrNotAvailable.into())
            }
        }
    }
    pub fn address(&self) -> io::Result<SocketAddr> {
        match self {
            Udp::Own(s) => s.local_addr(),
            Udp::Far(.., at) => Ok(*at),
        }
    }
    pub fn send(&self, p: &[u8], to: SocketAddr) -> io::Result<()> {
        match self {
            Udp::Own(s) => s.send_to(p, to).map(drop),
            Udp::Far(g, id, ..) => {
                g.tell("rtc send", &(*id, to, p.to_vec()));
                Ok(())
            }
        }
    }
    /// Waits for a packet, though not for long.
    pub fn receive(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        match self {
            Udp::Own(s) => s.recv_from(buf),
            Udp::Far(_, _, rx, _) => {
                let (from, p) = lock(rx).recv_timeout(PAUSE).map_err(|_| io::ErrorKind::TimedOut)?;
                let n = p.len().min(buf.len());
                buf[..n].copy_from_slice(&p[..n]);
                Ok((n, from))
            }
        }
    }
}
impl Drop for Udp {
    fn drop(&mut self) {
        if let Udp::Far(g, id, ..) = self {
            g.forget(*id);
            g.tell("rtc close", id);
        }
    }
}

/// Asks the other process, if there is one, and else does it here.
pub fn or_ask<R: Pack>(topic: &str, about: &impl Pack, none: R, here: impl FnOnce() -> R) -> R {
    match gate() {
        Some(g) => g.ask(topic, about).unwrap_or(none),
        None => here(),
    }
}

/// The side that has the network.
#[derive(Default)]
pub struct Network {
    sockets: Mutex<HashMap<u32, Arc<(Udp, AtomicBool)>>>,
}
impl Network {
    /// Does what a message says whose topic begins with `rtc `.
    pub fn handle(&self, g: &Arc<Gate>, topic: &str, body: &[u8]) -> Option<Vec<u8>> {
        match topic {
            "rtc bind" => {
                let (ip, ear): (IpAddr, u32) = unpack(body)?;
                let Ok(s) = Udp::bind(ip) else { return Some(pack(&None::<SocketAddr>)) };
                let at = s.address().ok();
                let s = Arc::new((s, AtomicBool::new(false)));
                lock(&self.sockets).insert(ear, s.clone());
                let g = g.clone();
                std::thread::spawn(move || {
                    let mut buf = vec![0; 65536];
                    while !s.1.load(Ordering::Relaxed) {
                        match s.0.receive(&mut buf) {
                            Ok((n, from)) => g.news(ear, &(from, buf[..n].to_vec())),
                            // Somebody was not there: others still are.
                            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {}
                            Err(_) => std::thread::sleep(Duration::from_millis(1)),
                        }
                    }
                });
                Some(pack(&at))
            }
            "rtc send" => {
                let (id, to, p): (u32, SocketAddr, Vec<u8>) = unpack(body)?;
                let s = lock(&self.sockets).get(&id).cloned()?;
                let _ = s.0.send(&p, to);
                None
            }
            "rtc close" => {
                if let Some(s) = lock(&self.sockets).remove(&unpack(body)?) {
                    s.1.store(true, Ordering::Relaxed);
                }
                None
            }
            "rtc look up" => {
                let (host, port): (String, u16) = unpack(body)?;
                Some(pack(&crate::look_up(&host, port)))
            }
            "rtc own" => Some(pack(&crate::own_addresses())),
            "rtc name" => Some(pack(&names::give(unpack(body)?))),
            "rtc drop name" => {
                names::drop_name(&unpack::<String>(body)?);
                None
            }
            "rtc resolve" => Some(pack(&names::resolve(&unpack::<String>(body)?))),
            _ => None,
        }
    }
}
