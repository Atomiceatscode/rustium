//! The gate between a process that runs pages, which may do next to nothing by
//! itself, and the one that started it, which does things for it: load from
//! the network, read files that the user has picked, and so on.

pub mod disk;
pub mod keep;
mod pack;
#[cfg(windows)]
mod cell;
pub use pack::{pack, unpack, Pack};
#[cfg(windows)]
pub use cell::{joined, start, Started};

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a message is. Its number says which question or listener it is for.
const ASK: u8 = 0;
const ANSWER: u8 = 1;
const TELL: u8 = 2;
const NEWS: u8 = 3;
/// No message is longer than this.
const LONGEST: u32 = 1 << 31;

/// Who hears news. It is forgotten once it returns `false`.
type Ear = Arc<dyn Fn(&[u8]) -> bool + Send + Sync>;
type Handler = Arc<dyn Fn(&Arc<Gate>, &str, &[u8]) -> Option<Vec<u8>> + Send + Sync>;

/// One end of the connection.
pub struct Gate {
    out: Mutex<Box<dyn Write + Send>>,
    /// `None` once the other side is gone.
    questions: Mutex<Option<HashMap<u32, SyncSender<Option<Vec<u8>>>>>>,
    ears: Mutex<HashMap<u32, Ear>>,
    next: AtomicU32,
    /// Those who wait for questions to answer.
    helpers: Mutex<Vec<(u32, SyncSender<Question>)>>,
}
type Question = (u32, String, Vec<u8>);

impl Gate {
    /// `handler` gets the topic and the body of what the other side asks, on
    /// threads of its own, or tells, in order and without delay. `end` is
    /// called when the other side is gone.
    pub fn new(from: impl Read + Send + 'static, to: impl Write + Send + 'static, handler: impl Fn(&Arc<Gate>, &str, &[u8]) -> Option<Vec<u8>> + Send + Sync + 'static, end: impl FnOnce() + Send + 'static) -> Arc<Gate> {
        let g = Arc::new(Gate { out: Mutex::new(Box::new(to)), questions: Mutex::new(Some(HashMap::new())), ears: Mutex::default(), next: AtomicU32::new(1), helpers: Mutex::default() });
        let (gate, handler): (_, Handler) = (g.clone(), Arc::new(handler));
        let read = move || {
            // What is wrong with the connection does not matter: it is over.
            let _ = gate.listen_on(from, &handler);
            *lock(&gate.questions) = None;
            lock(&gate.ears).clear();
            end();
        };
        std::thread::Builder::new().name("gate".into()).spawn(read).expect("a thread for the gate");
        g
    }

    fn listen_on(self: &Arc<Self>, from: impl Read, handler: &Handler) -> io::Result<()> {
        let mut from = io::BufReader::with_capacity(1 << 16, from);
        loop {
            let mut head = [0; 9];
            from.read_exact(&mut head)?;
            let (kind, id) = (head[0], u32::from_le_bytes([head[1], head[2], head[3], head[4]]));
            let long = u32::from_le_bytes([head[5], head[6], head[7], head[8]]);
            if long > LONGEST {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut body = Vec::new();
            if (&mut from).take(long as u64).read_to_end(&mut body)? < long as usize {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            match kind {
                ANSWER => {
                    if let Some(q) = lock(&self.questions).as_mut().and_then(|q| q.remove(&id)) {
                        let _ = q.send((body.first() == Some(&1)).then(|| body.split_off(1)));
                    }
                }
                NEWS => {
                    let ear = lock(&self.ears).get(&id).cloned();
                    if ear.is_some_and(|e| !e(&body)) {
                        lock(&self.ears).remove(&id);
                    }
                }
                _ => {
                    let mut b = &body[..];
                    let topic = String::get(&mut b).ok_or(io::ErrorKind::InvalidData)?;
                    if kind == TELL {
                        handler(self, &topic, b);
                    } else {
                        self.help((id, topic, b.to_vec()), handler);
                    }
                }
            }
        }
    }
    /// Has a question answered by a thread that has nothing to do.
    fn help(self: &Arc<Self>, mut q: Question, handler: &Handler) {
        while let Some((_, h)) = { lock(&self.helpers).pop() } {
            match h.try_send(q) {
                Ok(()) => return,
                Err(std::sync::mpsc::TrySendError::Full(back) | std::sync::mpsc::TrySendError::Disconnected(back)) => q = back,
            }
        }
        let (gate, handler) = (self.clone(), handler.clone());
        let work = move || {
            let (tx, rx) = sync_channel(1);
            let me = gate.next.fetch_add(1, Ordering::Relaxed);
            let mut now = Some(q);
            while let Some((id, topic, body)) = now {
                // Not even a mistake of ours may leave them waiting.
                let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(&gate, &topic, &body))).unwrap_or(None);
                let head = [done.is_some() as u8];
                gate.write(ANSWER, id, &[&head, done.as_deref().unwrap_or_default()]);
                lock(&gate.helpers).push((me, tx.clone()));
                now = rx.recv_timeout(std::time::Duration::from_secs(20)).ok();
                if now.is_none() {
                    let mut all = lock(&gate.helpers);
                    let before = all.len();
                    all.retain(|h| h.0 != me);
                    // If it is not there, somebody has chosen it just now.
                    if all.len() == before {
                        drop(all);
                        now = rx.recv().ok();
                    }
                }
            }
        };
        let _ = std::thread::Builder::new().name("gate help".into()).spawn(work);
    }
    fn write(&self, kind: u8, id: u32, parts: &[&[u8]]) {
        let long: usize = parts.iter().map(|p| p.len()).sum();
        let mut all = Vec::with_capacity(long + 9);
        all.push(kind);
        all.extend_from_slice(&id.to_le_bytes());
        all.extend_from_slice(&(long as u32).to_le_bytes());
        for p in parts {
            all.extend_from_slice(p);
        }
        if lock(&self.out).write_all(&all).is_err() {
            *lock(&self.questions) = None;
        }
    }

    /// Asks for something and waits for the answer. `None` if there is none.
    pub fn ask<R: Pack>(&self, topic: &str, about: &impl Pack) -> Option<R> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = sync_channel(1);
        lock(&self.questions).as_mut()?.insert(id, tx);
        self.write(ASK, id, &[&pack(&topic.to_string()), &pack(about)]);
        unpack(&rx.recv().ok()??)
    }
    /// Says something that needs no answer.
    pub fn tell(&self, topic: &str, about: &impl Pack) {
        self.write(TELL, 0, &[&pack(&topic.to_string()), &pack(about)]);
    }
    /// A number under which the other side can send news, until `f` returns
    /// `false`.
    pub fn hear<T: Pack>(&self, f: impl Fn(T) -> bool + Send + Sync + 'static) -> u32 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.ears).insert(id, Arc::new(move |b| unpack(b).is_some_and(&f)));
        id
    }
    /// Hears no more under that number.
    pub fn forget(&self, id: u32) {
        lock(&self.ears).remove(&id);
    }
    /// Sends news to somebody who listens on the other side.
    pub fn news(&self, id: u32, what: &impl Pack) {
        self.write(NEWS, id, &[&pack(what)]);
    }
}

static GATE: OnceLock<Arc<Gate>> = OnceLock::new();
/// The way out, if this process is one that may do nothing by itself.
pub fn gate() -> Option<&'static Arc<Gate>> {
    GATE.get()
}
/// Has everything go through a gate from now on.
pub fn enter(g: Arc<Gate>) {
    let _ = GATE.set(g);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (a, l.accept().unwrap().0)
    }

    #[test]
    fn talk() {
        let (a, b) = pair();
        let (ended, end) = sync_channel(1);
        let far = Gate::new(b.try_clone().unwrap(), b.try_clone().unwrap(), |g, topic, b| match topic {
            "add" => unpack::<(u32, u32)>(b).map(|(x, y)| pack(&(x + y))),
            "slow" => {
                std::thread::sleep(std::time::Duration::from_millis(50));
                Some(pack(&1u8))
            }
            "count" => {
                for i in 0..3u32 {
                    g.news(unpack(b)?, &i);
                }
                None
            }
            _ => panic!("nobody knows of this"),
        }, move || ended.send(()).unwrap());
        let near = Gate::new(a.try_clone().unwrap(), a.try_clone().unwrap(), |_, _, _| None, || {});
        std::thread::scope(|s| {
            let slow = s.spawn(|| near.ask::<u8>("slow", &()));
            for i in 0..100 {
                assert_eq!(near.ask::<u32>("add", &(i, 2u32)), Some(i + 2));
            }
            assert_eq!(slow.join().unwrap(), Some(1));
        });
        assert_eq!(near.ask::<u32>("add", &1u8), None);
        assert_eq!(near.ask::<u32>("other", &()), None);
        let (tx, rx) = sync_channel(9);
        let ear = near.hear(move |i: u32| {
            tx.send(i).unwrap();
            i < 1
        });
        near.tell("count", &ear);
        assert_eq!(rx.iter().collect::<Vec<_>>(), [0, 1]);
        a.shutdown(std::net::Shutdown::Both).unwrap();
        end.recv().unwrap();
        assert_eq!(near.ask::<u32>("add", &(1u32, 2u32)), None);
        drop(far);
    }

    #[test]
    fn bytes() {
        type All = (Vec<u8>, Option<String>, Result<bool, char>, [i32; 2], std::net::SocketAddr, Vec<(u16, f64)>);
        let v: All = (vec![1, 2, 3], Some("gr\u{fc}n".into()), Err('x'), [-1, 5], "[::1]:80".parse().unwrap(), vec![(1, 0.5)]);
        let b = pack(&v);
        assert_eq!(unpack::<All>(&b), Some(v));
        for n in 0..b.len() {
            assert_eq!(unpack::<All>(&b[..n]), None);
        }
        assert_eq!(unpack::<Vec<u64>>(&pack(&u64::MAX)), None);
        let now = std::time::Instant::now();
        assert_eq!(unpack(&pack(&now)), Some(now));
    }
}
