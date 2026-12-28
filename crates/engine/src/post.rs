//! Message ports. Their two ends can be in different threads, so what they
//! know is kept in one place for the whole program: a port is a number there,
//! with the messages that wait for it. The thread that owns a port is told
//! that something came by an empty reply and then takes it from here.

use crate::fetcher::{Deliver, Kind, LoadId, Payload, Reply};
use std::collections::VecDeque;
use rustium_dom::quick::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};

/// A piece of a value that was taken apart for another world. The boot code
/// knows what they mean (`pack` and `unpack`).
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    /// Text of Latin-1 characters only.
    Latin(Box<[u8]>),
    Text(Box<[u16]>),
    Big(rustium_js::bigint::BigInt),
    Bytes(Vec<u8>),
    /// Memory that is shared, for those of the same process.
    Shared(Shared),
}
/// A shared buffer: its memory, length and maximum, and whether it belongs to
/// WebAssembly.
#[derive(Clone, Debug)]
pub struct Shared(pub std::sync::Arc<rustium_js::shared::Block>, pub usize, pub Option<usize>, pub bool);
impl PartialEq for Shared {
    fn eq(&self, o: &Shared) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &o.0)
    }
}

#[derive(Debug)]
pub(crate) enum Packet {
    Message(Vec<Item>),
    /// The other end is gone.
    Closed,
}

/// Where replies for a page go.
#[derive(Clone)]
pub(crate) struct Address {
    pub deliver: Deliver,
    pub load: LoadId,
}

impl Address {
    pub fn send(&self, kind: Kind, payload: Payload) {
        (self.deliver)(Reply { load: self.load, kind, result: Ok(payload) });
    }
}

#[derive(Default)]
struct Port {
    /// The other end, or 0.
    peer: u64,
    /// The origin and name of a broadcast channel.
    channel: Option<(String, String)>,
    /// Whether messages are handed out yet.
    open: bool,
    owner: Option<Address>,
    queue: VecDeque<Packet>,
}

#[derive(Default)]
struct Office {
    ports: HashMap<u64, Port>,
    last: u64,
}

fn office() -> MutexGuard<'static, Office> {
    static OFFICE: LazyLock<Mutex<Office>> = LazyLock::new(Default::default);
    OFFICE.lock().unwrap_or_else(|e| e.into_inner())
}

impl Office {
    fn add(&mut self, p: Port) -> u64 {
        self.last += 1;
        self.ports.insert(self.last, p);
        self.last
    }
    /// Queues something for a port. Gives whom to tell about it.
    fn queue(&mut self, id: u64, p: Packet) -> Option<Address> {
        let port = self.ports.get_mut(&id)?;
        port.queue.push_back(p);
        port.owner.clone().filter(|_| port.open)
    }
}

/// Makes two ports that are connected.
pub(crate) fn pair() -> (u64, u64) {
    let mut o = office();
    let a = o.add(Port::default());
    let b = o.add(Port { peer: a, ..Port::default() });
    if let Some(p) = o.ports.get_mut(&a) {
        p.peer = b;
    }
    (a, b)
}

/// Joins the broadcast channel with a name.
pub(crate) fn join(origin: String, name: String, owner: Address) -> u64 {
    office().add(Port { channel: Some((origin, name)), open: true, owner: Some(owner), ..Port::default() })
}

/// Gives a port to a page, or takes it from one so that it can move.
pub(crate) fn assign(id: u64, owner: Option<Address>) {
    if let Some(p) = office().ports.get_mut(&id) {
        p.open &= owner.is_some();
        p.owner = owner;
    }
}

/// Starts to hand out the messages of a port.
pub(crate) fn open(id: u64) {
    let (to, n) = {
        let mut o = office();
        let Some(p) = o.ports.get_mut(&id).filter(|p| !p.open) else { return };
        p.open = true;
        (p.owner.clone(), p.queue.len())
    };
    if let Some(to) = to {
        (0..n).for_each(|_| to.send(Kind::Mail(id), Payload::Nothing));
    }
}

/// Sends to the other end, or to all others in the channel.
pub(crate) fn send(from: u64, items: Vec<Item>) {
    let mut o = office();
    let Some(p) = o.ports.get(&from) else { return };
    let to: Vec<u64> = match &p.channel {
        Some(c) => {
            let mut l: Vec<u64> = o.ports.iter().filter(|x| *x.0 != from && x.1.channel.as_ref() == Some(c)).map(|x| *x.0).collect();
            l.sort_unstable();
            l
        }
        None => vec![p.peer],
    };
    let told: Vec<_> = to.into_iter().filter_map(|id| Some((id, o.queue(id, Packet::Message(items.clone()))?))).collect();
    drop(o);
    told.into_iter().for_each(|(id, a)| a.send(Kind::Mail(id), Payload::Nothing));
}

/// The next message for a port, if the page still has it.
pub(crate) fn take(id: u64, load: LoadId) -> Option<Packet> {
    let mut o = office();
    let p = o.ports.get_mut(&id)?;
    if !p.open || p.owner.as_ref().is_none_or(|a| a.load != load) {
        return None;
    }
    let packet = p.queue.pop_front()?;
    if let Packet::Closed = packet {
        o.ports.remove(&id);
    }
    Some(packet)
}

pub(crate) fn close(id: u64) {
    let told = {
        let mut o = office();
        let Some(p) = o.ports.remove(&id) else { return };
        if let Some(other) = o.ports.get_mut(&p.peer) {
            other.peer = 0;
        }
        o.queue(p.peer, Packet::Closed).map(|a| (p.peer, a))
    };
    if let Some((id, a)) = told {
        a.send(Kind::Mail(id), Payload::Nothing);
    }
}

/// The ports of a page, which close with it.
#[derive(Default)]
pub(crate) struct Ports(pub rustium_dom::quick::HashSet<u64>);

impl Drop for Ports {
    fn drop(&mut self) {
        self.0.drain().for_each(close);
    }
}

/// The `blob:` URLs that a page has made, which stop working with it.
#[derive(Default)]
pub(crate) struct BlobUrls(pub rustium_dom::quick::HashSet<String>);

impl Drop for BlobUrls {
    fn drop(&mut self) {
        self.0.drain().for_each(|u| rustium_net::blobs::remove(&u));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver};
    use std::sync::Arc;

    fn page(load: u64) -> (Address, Receiver<Reply>) {
        let (tx, rx) = channel();
        let deliver: Deliver = Arc::new(move |r| drop(tx.send(r)));
        (Address { deliver, load: LoadId(load) }, rx)
    }
    fn number(p: Option<Packet>) -> f64 {
        match p {
            Some(Packet::Message(l)) => match l[0] {
                Item::Num(n) => n,
                _ => -1.0,
            },
            _ => -2.0,
        }
    }

    #[test]
    fn messages_wait_for_the_port_to_open() {
        let (a, b) = pair();
        let (to, rx) = page(1);
        send(a, vec![Item::Num(1.0)]);
        assign(b, Some(to));
        assert!(rx.try_recv().is_err());
        open(b);
        send(a, vec![Item::Num(2.0)]);
        assert_eq!(rx.try_iter().count(), 2);
        assert_eq!(number(take(b, LoadId(1))), 1.0);
        assert_eq!(number(take(b, LoadId(1))), 2.0);
        assert!(take(b, LoadId(1)).is_none());
        close(a);
        assert!(matches!(take(b, LoadId(1)), Some(Packet::Closed)));
    }

    #[test]
    fn a_port_moves_with_its_messages() {
        let (a, b) = pair();
        let (first, _keep) = page(1);
        let (second, rx) = page(2);
        assign(b, Some(first));
        open(b);
        send(a, vec![Item::Num(7.0)]);
        assign(b, None);
        assign(b, Some(second));
        open(b);
        assert!(take(b, LoadId(1)).is_none());
        assert_eq!(rx.try_iter().count(), 1);
        assert_eq!(number(take(b, LoadId(2))), 7.0);
        close(a);
        close(b);
    }

    #[test]
    fn channels_reach_all_others() {
        let (one, _a) = page(1);
        let (two, _b) = page(2);
        let me = join("o".into(), "n".into(), one.clone());
        let other = join("o".into(), "n".into(), two.clone());
        let elsewhere = join("p".into(), "n".into(), two);
        send(me, vec![Item::Num(3.0)]);
        assert!(take(me, LoadId(1)).is_none());
        assert!(take(elsewhere, LoadId(2)).is_none());
        assert_eq!(number(take(other, LoadId(2))), 3.0);
        [me, other, elsewhere].into_iter().for_each(close);
    }
}
